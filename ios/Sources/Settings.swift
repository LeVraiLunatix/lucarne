import Foundation

/// Every setting, shared with the PC under the same key names (see PROTOCOL.md).
struct Settings: Codable, Equatable {
    var lens = "wide"
    var zoom = 1.0
    var resolution = "1080p"
    var fps = 30
    var quality = "high"
    // Off by default: stabilisation holds pictures back, which adds delay.
    var stabilization = "off"
    var rotation = 0
    var focusMode = "auto"
    var focus = 0.5
    var exposureLocked = false
    var exposureBias = 0.0
    var wbMode = "auto"
    var temperature = 5000.0
    var torch = 0.0
    var mirror = false
    var grid = false
    var blackScreen = false
    // Only the iPhone may change these.
    var remoteAllowed = true
    var autoBlack = false
    var autoReconnect = true
    var keepAwake = true
    var batteryAlert = true
    var thermalAlert = true

    static let phoneOnly: Set<String> = [
        "remoteAllowed", "autoBlack", "autoReconnect", "keepAwake", "batteryAlert", "thermalAlert",
    ]

    var dictionary: [String: Any] {
        guard let data = try? JSONEncoder().encode(self),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return [:] }
        return object
    }

    /// A change asked by the PC; nil if the key or the type is wrong.
    func setting(_ key: String, to value: Any) -> Settings? {
        var object = dictionary
        guard !Self.phoneOnly.contains(key), object[key] != nil else { return nil }
        object[key] = value
        guard JSONSerialization.isValidJSONObject(object),
              let data = try? JSONSerialization.data(withJSONObject: object)
        else { return nil }
        return try? JSONDecoder().decode(Settings.self, from: data)
    }

    /// Picture settings back to default, iPhone preferences kept.
    func reset() -> Settings {
        var fresh = Settings()
        fresh.remoteAllowed = remoteAllowed
        fresh.autoBlack = autoBlack
        fresh.autoReconnect = autoReconnect
        fresh.keepAwake = keepAwake
        fresh.batteryAlert = batteryAlert
        fresh.thermalAlert = thermalAlert
        return fresh
    }

    static func load() -> Settings {
        guard let data = UserDefaults.standard.data(forKey: "settings2"),
              let saved = try? JSONDecoder().decode(Settings.self, from: data)
        else { return Settings() }
        return saved
    }

    func save() {
        UserDefaults.standard.set(try? JSONEncoder().encode(self), forKey: "settings2")
    }
}
