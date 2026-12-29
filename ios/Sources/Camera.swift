import AVFoundation
import os
import VideoToolbox

/// Captures the camera, applies the settings and produces H.264 (Annex B) frames.
final class Camera: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    let session = AVCaptureSession()
    var onFrame: ((Data) -> Void)?
    /// Given the rate, says whether the PC is keeping up.
    var canSend: (Int) -> Bool = { _ in true }

    private let queue = DispatchQueue(label: "lucarne.camera")
    private let output = AVCaptureVideoDataOutput()
    private var device: AVCaptureDevice?
    private var format = ""
    private var settings = Settings()
    private var encoder: VTCompressionSession?
    private var encoderKey = ""
    private var forceKeyframe = true
    private let next = OSAllocatedUnfairLock<Settings?>(initialState: nil)

    static func device(for lens: String) -> AVCaptureDevice? {
        let type: AVCaptureDevice.DeviceType = switch lens {
        case "ultra": .builtInUltraWideCamera
        case "tele": .builtInTelephotoCamera
        default: .builtInWideAngleCamera
        }
        return AVCaptureDevice.default(type, for: .video, position: lens == "front" ? .front : .back)
    }

    static let lenses = ["ultra", "wide", "tele", "front"].filter { Camera.device(for: $0) != nil }

    static let sizes: [String: (width: Int32, height: Int32)] = ["720p": (1280, 720), "1080p": (1920, 1080), "4k": (3840, 2160)]

    private static func formats(_ device: AVCaptureDevice, _ resolution: String, fps: Int) -> [AVCaptureDevice.Format] {
        let wanted = sizes[resolution] ?? (1920, 1080)
        return device.formats.filter {
            let size = CMVideoFormatDescriptionGetDimensions($0.formatDescription)
            return size.width == wanted.width && size.height == wanted.height
                && CMFormatDescriptionGetMediaSubType($0.formatDescription) == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
                && $0.videoSupportedFrameRateRanges.contains { $0.minFrameRate <= Double(fps) && Double(fps) <= $0.maxFrameRate }
        }
    }

    private static var knownModes: [String: [String: [Int]]] = [:]

    /// The rates each resolution can do with this lens. Main thread only.
    static func modes(for lens: String) -> [String: [Int]] {
        if let known = knownModes[lens] { return known }
        var modes: [String: [Int]] = [:]
        if let device = device(for: lens) {
            for resolution in sizes.keys {
                // The H.264 encoder stops at 60 in 4K.
                let rates = [24, 30, 60, 120].filter { (resolution != "4k" || $0 <= 60) && !formats(device, resolution, fps: $0).isEmpty }
                if !rates.isEmpty { modes[resolution] = rates }
            }
        }
        knownModes[lens] = modes
        return modes
    }

    /// Changes arriving faster than the camera takes them are merged: only the last one counts.
    func apply(_ settings: Settings) {
        let scheduled = next.withLock { waiting in
            defer { waiting = settings }
            return waiting != nil
        }
        guard !scheduled else { return }
        queue.async {
            guard let new = self.next.withLock({ waiting in
                defer { waiting = nil }
                return waiting
            }) else { return }
            self.update(new)
        }
    }

    private func update(_ new: Settings) {
        let old = settings
        settings = new
        // Rebuilding the session freezes the picture: not for a zoom or an exposure change.
        if !session.isRunning || device == nil || new.lens != old.lens || new.resolution != old.resolution
            || new.fps != old.fps || new.rotation != old.rotation || new.mirror != old.mirror
            || new.stabilization != old.stabilization {
            configure()
        } else if let device {
            configureDevice(device, changedFrom: old)
        }
        if !session.isRunning { session.startRunning() }
    }

    func stop() {
        queue.async {
            if self.session.isRunning { self.session.stopRunning() }
            if let encoder = self.encoder { VTCompressionSessionInvalidate(encoder) }
            self.encoder = nil
            self.encoderKey = ""
        }
    }

    func requestKeyframe() {
        queue.async { self.forceKeyframe = true }
    }

    /// x and y are in the picture as sent to the PC, from 0 to 1.
    func focus(x: Double, y: Double) {
        queue.async {
            guard let device = self.device, (try? device.lockForConfiguration()) != nil else { return }
            defer { device.unlockForConfiguration() }
            // Undo mirror and rotation to get sensor coordinates.
            var point = CGPoint(x: self.settings.mirror ? 1 - x : x, y: y)
            switch self.settings.rotation {
            case 90: point = CGPoint(x: point.y, y: 1 - point.x)
            case 180: point = CGPoint(x: 1 - point.x, y: 1 - point.y)
            case 270: point = CGPoint(x: 1 - point.y, y: point.x)
            default: break
            }
            if device.isFocusPointOfInterestSupported, device.isFocusModeSupported(.continuousAutoFocus) {
                device.focusPointOfInterest = point
                device.focusMode = .continuousAutoFocus
            }
            if !self.settings.exposureLocked, device.isExposurePointOfInterestSupported {
                device.exposurePointOfInterest = point
                device.exposureMode = .continuousAutoExposure
            }
        }
    }

    private func configure() {
        session.beginConfiguration()
        defer { session.commitConfiguration() }

        guard let wanted = Self.device(for: settings.lens) ?? Self.device(for: "wide") else { return }
        if wanted != device {
            session.inputs.forEach(session.removeInput)
            guard let input = try? AVCaptureDeviceInput(device: wanted), session.canAddInput(input) else { return }
            session.addInput(input)
            device = wanted
            format = ""
        }
        if session.outputs.isEmpty, session.canAddOutput(output) {
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(self, queue: queue)
            session.addOutput(output)
        }
        configureDevice(wanted, changedFrom: nil)
        configureConnection()
    }

    /// With `old`, only what differs from it is touched: setting the focus or the white
    /// balance again, even to the same value, makes the picture hunt.
    private func configureDevice(_ device: AVCaptureDevice, changedFrom old: Settings?) {
        guard (try? device.lockForConfiguration()) != nil else { return }
        defer { device.unlockForConfiguration() }

        // Fall back when this lens cannot do what was asked.
        let resolution = Self.formats(device, settings.resolution, fps: 30).isEmpty ? "1080p" : settings.resolution
        let wanted = [24, 30, 60, 120].contains(settings.fps) && (resolution != "4k" || settings.fps <= 60) ? settings.fps : 30
        let rate = Self.formats(device, resolution, fps: wanted).isEmpty ? 30 : wanted
        let wantedFormat = "\(resolution)-\(rate)"
        if wantedFormat != format {
            let found = Self.formats(device, resolution, fps: rate)
            if let best = found.first(where: { !$0.isVideoBinned }) ?? found.first {
                device.activeFormat = best
                device.activeVideoMinFrameDuration = CMTime(value: 1, timescale: CMTimeScale(rate))
                device.activeVideoMaxFrameDuration = CMTime(value: 1, timescale: CMTimeScale(rate))
                format = wantedFormat
            }
        }

        let maxZoom = min(device.maxAvailableVideoZoomFactor, 10)
        let zoom = min(max(settings.zoom, device.minAvailableVideoZoomFactor), maxZoom)
        if old == nil {
            device.videoZoomFactor = zoom
        } else if settings.zoom != old?.zoom {
            // Glides to the new value; the rate is in doublings per second.
            device.ramp(toVideoZoomFactor: zoom, withRate: 8)
        }

        if old == nil || settings.focusMode != old?.focusMode || settings.focus != old?.focus {
            if settings.focusMode == "manual", device.isLockingFocusWithCustomLensPositionSupported {
                device.setFocusModeLocked(lensPosition: Float(min(max(settings.focus, 0), 1)), completionHandler: nil)
            } else if device.isFocusModeSupported(.continuousAutoFocus) {
                device.focusMode = .continuousAutoFocus
            }
        }

        if old == nil || settings.exposureLocked != old?.exposureLocked {
            let exposure: AVCaptureDevice.ExposureMode = settings.exposureLocked ? .locked : .continuousAutoExposure
            if device.isExposureModeSupported(exposure) { device.exposureMode = exposure }
        }
        if old == nil || settings.exposureBias != old?.exposureBias {
            let bias = Float(min(max(settings.exposureBias, -3), 3))
            device.setExposureTargetBias(min(max(bias, device.minExposureTargetBias), device.maxExposureTargetBias), completionHandler: nil)
        }

        if old == nil || settings.wbMode != old?.wbMode || settings.temperature != old?.temperature {
            if settings.wbMode == "manual", device.isLockingWhiteBalanceWithCustomDeviceGainsSupported {
                let kelvin = Float(min(max(settings.temperature, 2500), 8000))
                var gains = device.deviceWhiteBalanceGains(for: .init(temperature: kelvin, tint: 0))
                let limit = device.maxWhiteBalanceGain
                gains.redGain = min(max(gains.redGain, 1), limit)
                gains.greenGain = min(max(gains.greenGain, 1), limit)
                gains.blueGain = min(max(gains.blueGain, 1), limit)
                device.setWhiteBalanceModeLocked(with: gains, completionHandler: nil)
            } else if device.isWhiteBalanceModeSupported(.continuousAutoWhiteBalance) {
                device.whiteBalanceMode = .continuousAutoWhiteBalance
            }
        }

        if device.hasTorch, old == nil || settings.torch != old?.torch {
            let level = Float(min(max(settings.torch, 0), 1))
            if level > 0, device.isTorchAvailable {
                try? device.setTorchModeOn(level: level)
            } else {
                device.torchMode = .off
            }
        }
    }

    private func configureConnection() {
        guard let connection = output.connection(with: .video) else { return }
        let angle = CGFloat(settings.rotation)
        if connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
        if connection.isVideoMirroringSupported {
            connection.automaticallyAdjustsVideoMirroring = false
            connection.isVideoMirrored = settings.mirror
        }
        if connection.isVideoStabilizationSupported {
            connection.preferredVideoStabilizationMode = switch settings.stabilization {
            case "off": .off
            case "cinema": .cinematic
            default: .standard
            }
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard canSend(settings.fps), let picture = CMSampleBufferGetImageBuffer(sample) else { return }
        guard let encoder = encoder(width: CVPixelBufferGetWidth(picture), height: CVPixelBufferGetHeight(picture)) else { return }
        let properties = forceKeyframe ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        forceKeyframe = false
        VTCompressionSessionEncodeFrame(
            encoder, imageBuffer: picture,
            presentationTimeStamp: CMSampleBufferGetPresentationTimeStamp(sample),
            duration: .invalid, frameProperties: properties, infoFlagsOut: nil
        ) { [weak self] status, _, encoded in
            guard status == noErr, let encoded, let data = Self.annexB(encoded) else { return }
            self?.onFrame?(data)
        }
    }

    /// One encoder per size, rate and quality.
    private func encoder(width: Int, height: Int) -> VTCompressionSession? {
        let key = "\(width)x\(height) \(settings.fps) \(settings.quality)"
        if key == encoderKey { return encoder }
        if let encoder { VTCompressionSessionInvalidate(encoder) }
        encoder = nil
        // Low latency rate control: no picture is held back in the encoder.
        for specification in [[kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary, nil] where encoder == nil {
            VTCompressionSessionCreate(
                allocator: nil, width: Int32(width), height: Int32(height), codecType: kCMVideoCodecType_H264,
                encoderSpecification: specification, imageBufferAttributes: nil, compressedDataAllocator: nil,
                outputCallback: nil, refcon: nil, compressionSessionOut: &encoder)
        }
        guard let encoder else { return nil }
        // Bits per second for 1080p at 30, then scaled with the size and the rate.
        let base: Double = ["eco": 4e6, "medium": 8e6, "high": 16e6, "max": 30e6][settings.quality] ?? 16e6
        let size = min(width, height) <= 720 ? 0.5 : min(width, height) >= 2160 ? 2.5 : 1
        let rate = settings.fps >= 120 ? 2 : settings.fps >= 60 ? 1.5 : 1
        let properties: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            // The PC decoder is happiest with baseline and no reordering.
            kVTCompressionPropertyKey_ProfileLevel: kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_ExpectedFrameRate: settings.fps,
            kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: true,
            kVTCompressionPropertyKey_MaxKeyFrameInterval: settings.fps * 2,
            kVTCompressionPropertyKey_AverageBitRate: Int(min(base * size * rate, 80e6)),
        ]
        // One by one: a property this iPhone refuses must not drop the others.
        for (property, value) in properties {
            VTSessionSetProperty(encoder, key: property, value: value as CFTypeRef)
        }
        encoderKey = key
        forceKeyframe = true
        return encoder
    }

    /// VideoToolbox gives length-prefixed units; the PC expects start codes.
    private static func annexB(_ sample: CMSampleBuffer) -> Data? {
        guard let block = CMSampleBufferGetDataBuffer(sample),
              let description = CMSampleBufferGetFormatDescription(sample)
        else { return nil }
        let start = Data([0, 0, 0, 1])
        var result = Data()

        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
        if attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true {
            for index in 0..<2 {
                var pointer: UnsafePointer<UInt8>?
                var size = 0
                let status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    description, parameterSetIndex: index, parameterSetPointerOut: &pointer,
                    parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                guard status == noErr, let pointer else { return nil }
                result.append(start)
                result.append(pointer, count: size)
            }
        }

        let length = CMBlockBufferGetDataLength(block)
        var bytes = [UInt8](repeating: 0, count: length)
        guard CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: &bytes) == noErr else { return nil }
        var offset = 0
        while offset + 4 <= length {
            let size = bytes[offset..<offset + 4].reduce(0) { $0 << 8 | Int($1) }
            offset += 4
            guard size <= length - offset else { return nil }
            result.append(start)
            result.append(contentsOf: bytes[offset..<offset + size])
            offset += size
        }
        return result
    }
}
