import Foundation

/// A sound event the app can play. Raw values match the desktop app's `pack.json` keys
/// and `SOUND_EVENT_SECTIONS` in `rust/crates/aw-audio/src/events.rs`.
enum SoundEvent: String, CaseIterable, Identifiable {
    // Core notifications
    case alert
    case notify
    case error
    case success
    case dataUpdated = "data_updated"
    case fetchError = "fetch_error"
    case discussionUpdate = "discussion_update"
    case severeRisk = "severe_risk"
    case alertUpdated = "alert_updated"

    // App lifecycle
    case startup
    case exit

    // Alert severities
    case extreme
    case severe
    case moderate
    case minor
    case unknown

    var id: String { rawValue }

    var title: String {
        switch self {
        case .alert: return "General alert"
        case .notify: return "General notification"
        case .error: return "General error"
        case .success: return "General success"
        case .dataUpdated: return "Weather refresh completed"
        case .fetchError: return "Weather refresh failed"
        case .discussionUpdate: return "Forecast discussion updated"
        case .severeRisk: return "Severe weather risk changed"
        case .alertUpdated: return "Weather alert updated"
        case .startup: return "App startup"
        case .exit: return "App exit"
        case .extreme: return "Extreme severity alert"
        case .severe: return "Severe severity alert"
        case .moderate: return "Moderate severity alert"
        case .minor: return "Minor severity alert"
        case .unknown: return "Unknown severity alert"
        }
    }

    /// Canonical filename installed in `Library/Sounds/` for the currently selected pack.
    /// Both local notifications and remote APNs pushes from `push-server` reference these names.
    var canonicalNotificationFilename: String {
        switch self {
        case .alertUpdated: return "aw-alert-updated.caf"
        case .discussionUpdate: return "aw-discussion.caf"
        case .severeRisk: return "aw-severe-risk.caf"
        default: return "aw-\(rawValue).caf"
        }
    }

    static let coreEvents: [SoundEvent] = [
        .alert, .notify, .error, .success,
        .dataUpdated, .fetchError, .discussionUpdate, .severeRisk, .alertUpdated,
    ]
    static let lifecycleEvents: [SoundEvent] = [.startup, .exit]
    static let alertEvents: [SoundEvent] = [.extreme, .severe, .moderate, .minor, .unknown]

    /// Events whose clips are mirrored into `Library/Sounds/aw-*.caf` for local and remote notifications.
    static let notificationEvents: [SoundEvent] = [
        .extreme, .severe, .moderate, .minor, .unknown,
        .alertUpdated, .discussionUpdate, .severeRisk, .notify, .alert,
    ]

    /// Same default as the desktop app's `DEFAULT_MUTED_SOUND_EVENTS`.
    static let defaultMuted: Set<String> = [SoundEvent.dataUpdated.rawValue]

    static func forSeverity(_ severity: String) -> SoundEvent {
        SoundEvent(rawValue: severity.lowercased()) ?? .unknown
    }

    static func forNotificationEventKind(_ kind: String) -> SoundEvent {
        switch kind {
        case "discussion_update", "spc_mcd", "wpc_mpd": return .discussionUpdate
        case "hwo_update", "spc_outlook_upgrade", "wpc_ero_upgrade": return .severeRisk
        case "sps_issued": return .alert
        case "minutely_precipitation_start", "minutely_precipitation_stop": return .notify
        default: return .notify
        }
    }
}

/// A bundled sound pack in the desktop `soundpacks/<id>/pack.json` format.
struct SoundPack: Identifiable, Hashable {
    let id: String
    let name: String
    let author: String
    let description: String
    let version: String
    let directory: URL
    let sounds: [String: String]

    private struct Manifest: Decodable {
        let name: String
        let author: String?
        let description: String?
        let version: String?
        let sounds: [String: String]
    }

    init?(directory: URL) {
        let manifestURL = directory.appendingPathComponent("pack.json")
        guard let data = try? Data(contentsOf: manifestURL),
              let manifest = try? JSONDecoder().decode(Manifest.self, from: data) else { return nil }
        id = directory.lastPathComponent
        name = manifest.name
        author = manifest.author ?? ""
        description = manifest.description ?? ""
        version = manifest.version ?? ""
        self.directory = directory
        sounds = manifest.sounds
    }

    /// Resolves the clip for an event, falling back through the desktop app's generic keys.
    func url(for event: SoundEvent) -> URL? {
        let fallbacks: [String]
        switch event {
        case .alert: fallbacks = ["warning", "notify"]
        case .notify: fallbacks = ["alert"]
        case .error: fallbacks = ["fetch_error", "alert"]
        case .success: fallbacks = ["data_updated", "notify"]
        case .dataUpdated: fallbacks = ["success", "notify"]
        case .fetchError: fallbacks = ["error", "alert"]
        case .discussionUpdate, .alertUpdated: fallbacks = ["notify", "alert"]
        case .severeRisk: fallbacks = ["severe", "warning", "alert"]
        case .startup, .exit: fallbacks = ["notify"]
        case .extreme, .severe: fallbacks = ["warning", "alert"]
        case .moderate: fallbacks = ["watch", "alert"]
        case .minor: fallbacks = ["advisory", "notify"]
        case .unknown: fallbacks = ["notify", "alert"]
        }
        return firstExistingURL(forKeys: [event.rawValue] + fallbacks)
    }

    /// Resolves a per-hazard alert clip (e.g. `"Tornado Warning"` -> `tornado_warning`),
    /// falling back to the severity event clip just like the desktop app.
    func url(forAlertEvent alertEvent: String, severity: String) -> URL? {
        let normalized = Self.normalizeEventKey(alertEvent)
        var candidates: [String] = []
        if !normalized.isEmpty {
            candidates.append(normalized)
            if normalized == "severe_thunderstorm_warning" {
                candidates.append("thunderstorm_warning")
            }
        }
        if let specific = firstExistingURL(forKeys: candidates) {
            return specific
        }
        return url(for: SoundEvent.forSeverity(severity))
    }

    static func normalizeEventKey(_ event: String) -> String {
        let lowered = event.lowercased()
        var result = ""
        var lastWasUnderscore = false
        for scalar in lowered.unicodeScalars {
            if CharacterSet.alphanumerics.contains(scalar) {
                result.unicodeScalars.append(scalar)
                lastWasUnderscore = false
            } else if !lastWasUnderscore, !result.isEmpty {
                result.append("_")
                lastWasUnderscore = true
            }
        }
        while result.hasSuffix("_") {
            result.removeLast()
        }
        return result
    }

    private func firstExistingURL(forKeys keys: [String]) -> URL? {
        for key in keys {
            if let file = sounds[key] {
                let url = directory.appendingPathComponent(file)
                if FileManager.default.fileExists(atPath: url.path) { return url }
            }
        }
        return nil
    }

    /// All packs bundled under `Resources/SoundPacks`, sorted with "default" first.
    static func bundledPacks(bundle: Bundle = .main) -> [SoundPack] {
        guard let root = bundle.url(forResource: "SoundPacks", withExtension: nil),
              let children = try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil) else {
            return []
        }
        return children.compactMap(SoundPack.init(directory:)).sorted {
            if $0.id == "default" { return true }
            if $1.id == "default" { return false }
            return $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending
        }
    }
}
