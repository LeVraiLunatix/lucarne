import AVFoundation
import Observation
import UIKit

/// Ties the camera, the link and the settings together. Used from the main thread only.
@Observable
final class Model {
    var settings = Settings.load() {
        didSet {
            guard settings != oldValue else { return }
            settings.save()
            if connected != nil {
                camera.apply(settings)
                UIApplication.shared.isIdleTimerDisabled = settings.keepAwake
                sendState()
            }
        }
    }
    private(set) var connected: String?
    private(set) var stopped = false
    private(set) var warning: String?
    var error: String?
    var lastPC = UserDefaults.standard.string(forKey: "lastPC")

    @ObservationIgnored let camera = Camera()
    @ObservationIgnored private let link = Link()
    @ObservationIgnored private var timer: Timer?
    /// The Wi-Fi PC to come back to after a cut.
    @ObservationIgnored private var target: URL?

    init() {
        UIDevice.current.isBatteryMonitoringEnabled = true
        // About 70 ms of pictures may be on their way.
        camera.canSend = { [link = self.link] fps in !link.congested(window: max(3, fps / 15)) }
        camera.onFrame = { [link = self.link] in link.send(video: $0) }
        link.onEvent = { [weak self] in self?.handle($0) }
        // Ask now: a permission prompt during a connection would stall it.
        AVCaptureDevice.requestAccess(for: .video) { _ in }
        link.listenUSB()
    }

    /// Text from the QR code: lucarne://address:port/code
    func connect(_ text: String) {
        guard let url = URL(string: text), url.scheme == "lucarne", url.host() != nil else {
            error = "Ce code ne vient pas de Lucarne."
            return
        }
        guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
            error = "Autorise la caméra dans Réglages > Lucarne."
            return
        }
        error = nil
        target = url
        lastPC = text
        UserDefaults.standard.set(text, forKey: "lastPC")
        resume()
        dial()
    }

    func forgetPC() {
        lastPC = nil
        target = nil
        UserDefaults.standard.removeObject(forKey: "lastPC")
    }

    func stop() {
        stopped = true
        target = nil
        link.paused = true
        link.close()
    }

    func resume() {
        stopped = false
        link.paused = false
    }

    func background() {
        link.shutDown()
    }

    func foreground() {
        link.listenUSB()
        if settings.autoReconnect { dial() }
    }

    private func dial() {
        guard connected == nil, let target, let host = target.host(), let port = target.port else { return }
        link.connect(host: host, port: UInt16(clamping: port), code: target.lastPathComponent)
    }

    private func handle(_ event: Link.Event) {
        switch event {
        case .ready(let via):
            connected = via
            error = nil
            camera.apply(settings)
            camera.requestKeyframe()
            UIApplication.shared.isIdleTimerDisabled = settings.keepAwake
            sendState()
            timer?.invalidate()
            timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in self?.sendState() }
        case .message(let message):
            receive(message)
        case .closed(let via):
            connected = nil
            warning = nil
            timer?.invalidate()
            camera.stop()
            UIApplication.shared.isIdleTimerDisabled = false
            if via == "Wi-Fi", settings.autoReconnect, target != nil {
                DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
                    if UIApplication.shared.applicationState == .active { self?.dial() }
                }
            }
        }
    }

    private func receive(_ message: [String: Any]) {
        switch message["t"] as? String {
        case "set" where settings.remoteAllowed:
            if let key = message["key"] as? String, let value = message["value"],
               let changed = settings.setting(key, to: value) {
                settings = changed
            }
        case "reset" where settings.remoteAllowed:
            settings = settings.reset()
        case "focus" where settings.remoteAllowed:
            if let x = message["x"] as? Double, let y = message["y"] as? Double,
               (0...1).contains(x), (0...1).contains(y) {
                camera.focus(x: x, y: y)
            }
        case "keyframe":
            camera.requestKeyframe()
        case "stop":
            stop()
        case "error":
            error = message["message"] as? String
            target = nil
        default:
            break
        }
    }

    private func sendState() {
        let level = UIDevice.current.batteryLevel
        let battery = level < 0 ? nil : Int(level * 100)
        let hot = ProcessInfo.processInfo.thermalState.rawValue >= ProcessInfo.ThermalState.serious.rawValue

        if hot, settings.thermalAlert {
            warning = "L’iPhone chauffe : baisse la qualité."
        } else if let battery, battery <= 20, UIDevice.current.batteryState == .unplugged, settings.batteryAlert {
            warning = "Batterie faible : branche l’iPhone."
        } else {
            warning = nil
        }

        var state: [String: Any] = [
            "t": "state",
            "settings": settings.dictionary,
            "caps": [
                "lenses": Camera.lenses,
                "zoomMax": 10,
                "modes": Camera.modes(for: settings.lens),
                "torch": settings.lens != "front" && Camera.device(for: settings.lens)?.hasTorch == true,
            ],
            "hot": hot,
        ]
        if let battery { state["battery"] = battery }
        link.send(json: state)
    }
}
