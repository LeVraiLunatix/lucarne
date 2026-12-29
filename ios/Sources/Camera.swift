import AVFoundation
import VideoToolbox

/// Captures the camera, applies the settings and produces H.264 (Annex B) frames.
final class Camera: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    let session = AVCaptureSession()
    var onFrame: ((Data) -> Void)?
    var canSend: () -> Bool = { true }

    private let queue = DispatchQueue(label: "lucarne.camera")
    private let output = AVCaptureVideoDataOutput()
    private var device: AVCaptureDevice?
    private var format = ""
    private var settings = Settings()
    private var encoder: VTCompressionSession?
    private var encoderKey = ""
    private var forceKeyframe = true

    static func device(for lens: String) -> AVCaptureDevice? {
        let type: AVCaptureDevice.DeviceType = switch lens {
        case "ultra": .builtInUltraWideCamera
        case "tele": .builtInTelephotoCamera
        default: .builtInWideAngleCamera
        }
        return AVCaptureDevice.default(type, for: .video, position: lens == "front" ? .front : .back)
    }

    static let lenses = ["ultra", "wide", "tele", "front"].filter { Camera.device(for: $0) != nil }

    func apply(_ settings: Settings) {
        queue.async {
            self.settings = settings
            self.configure()
            if !self.session.isRunning { self.session.startRunning() }
        }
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
        configureDevice(wanted)
        configureConnection()
    }

    private func configureDevice(_ device: AVCaptureDevice) {
        guard (try? device.lockForConfiguration()) != nil else { return }
        defer { device.unlockForConfiguration() }

        let fps = [24, 30, 60].contains(settings.fps) ? settings.fps : 30
        let wantedFormat = "\(settings.resolution)-\(fps)"
        if wantedFormat != format {
            let width: Int32 = settings.resolution == "720p" ? 1280 : 1920
            let height: Int32 = settings.resolution == "720p" ? 720 : 1080
            let sized = device.formats.filter {
                let size = CMVideoFormatDescriptionGetDimensions($0.formatDescription)
                return size.width == width && size.height == height
            }
            let supports = { (format: AVCaptureDevice.Format, rate: Int) in
                format.videoSupportedFrameRateRanges.contains { $0.minFrameRate <= Double(rate) && Double(rate) <= $0.maxFrameRate }
            }
            // Fall back to 30 fps when this lens cannot do the asked rate.
            let rate = sized.contains { supports($0, fps) } ? fps : 30
            if let best = sized.first(where: { supports($0, rate) }) {
                device.activeFormat = best
                device.activeVideoMinFrameDuration = CMTime(value: 1, timescale: CMTimeScale(rate))
                device.activeVideoMaxFrameDuration = CMTime(value: 1, timescale: CMTimeScale(rate))
                format = wantedFormat
            }
        }

        let maxZoom = min(device.maxAvailableVideoZoomFactor, 10)
        device.videoZoomFactor = min(max(settings.zoom, device.minAvailableVideoZoomFactor), maxZoom)

        if settings.focusMode == "manual", device.isLockingFocusWithCustomLensPositionSupported {
            device.setFocusModeLocked(lensPosition: Float(min(max(settings.focus, 0), 1)), completionHandler: nil)
        } else if device.isFocusModeSupported(.continuousAutoFocus) {
            device.focusMode = .continuousAutoFocus
        }

        let exposure: AVCaptureDevice.ExposureMode = settings.exposureLocked ? .locked : .continuousAutoExposure
        if device.isExposureModeSupported(exposure) { device.exposureMode = exposure }
        let bias = Float(min(max(settings.exposureBias, -3), 3))
        device.setExposureTargetBias(min(max(bias, device.minExposureTargetBias), device.maxExposureTargetBias), completionHandler: nil)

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

        if device.hasTorch {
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
        guard canSend(), let picture = CMSampleBufferGetImageBuffer(sample) else { return }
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
        VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: kCMVideoCodecType_H264,
            encoderSpecification: nil, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &encoder)
        guard let encoder else { return nil }
        var bitrate = settings.quality == "eco" ? 3_000_000 : settings.quality == "medium" ? 6_000_000 : 12_000_000
        if min(width, height) <= 720 { bitrate /= 2 }
        let properties: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            // The PC decoder is happiest with baseline and no reordering.
            kVTCompressionPropertyKey_ProfileLevel: kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_MaxKeyFrameInterval: settings.fps * 2,
            kVTCompressionPropertyKey_AverageBitRate: bitrate,
        ]
        VTSessionSetProperties(encoder, propertyDictionary: properties as CFDictionary)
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
