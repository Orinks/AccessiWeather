import AVFoundation
import Foundation
import UserNotifications

/// Plays short in-app cue sounds from the selected pack and mirrors the selected pack's clips into
/// `Library/Sounds` so both local `UNNotificationSound(named:)` and remote APNs pushes use them.
///
/// Uses the ambient category so cues mix with VoiceOver speech and any playing radio stream,
/// and respect the silent switch.
@MainActor
final class SoundManager: ObservableObject {
    let packs: [SoundPack]
    private let settings: SettingsStore
    private let soundsDirectory: URL
    private var players: [AVAudioPlayer] = []

    /// iOS refuses custom notification sounds longer than this.
    static let maxNotificationSoundSeconds: Double = 30

    init(
        settings: SettingsStore,
        packs: [SoundPack] = SoundPack.bundledPacks(),
        soundsDirectory: URL? = nil
    ) {
        self.settings = settings
        self.packs = packs
        self.soundsDirectory = soundsDirectory ?? Self.librarySoundsDirectory()
        if !packs.contains(where: { $0.id == settings.soundPackID }), let first = packs.first {
            settings.soundPackID = first.id
        }
        installNotificationSounds()
    }

    var selectedPack: SoundPack? {
        packs.first { $0.id == settings.soundPackID } ?? packs.first
    }

    func pack(withID id: String) -> SoundPack? {
        packs.first { $0.id == id }
    }

    /// Plays the cue for `event` unless sounds are off or the event is muted.
    func play(_ event: SoundEvent) {
        guard settings.soundEnabled, !settings.mutedSoundEvents.contains(event.rawValue) else { return }
        guard let url = selectedPack?.url(for: event) else { return }
        playClip(at: url)
    }

    /// Plays a per-hazard alert cue (falling back to severity) unless sounds are off or that severity is muted.
    func playAlert(event alertEvent: String, severity: String) {
        let severityEvent = SoundEvent.forSeverity(severity)
        guard settings.soundEnabled, !settings.mutedSoundEvents.contains(severityEvent.rawValue) else { return }
        guard let url = selectedPack?.url(forAlertEvent: alertEvent, severity: severity) else { return }
        playClip(at: url)
    }

    /// Resolves the sample clip used to preview a sound pack — matches desktop's
    /// `aw_audio::player().play_sample`, which plays the pack's `alert` event.
    static func previewURL(for pack: SoundPack) -> URL? {
        pack.url(for: .alert) ?? pack.url(for: .severe) ?? pack.url(for: .alertUpdated)
    }

    /// Plays a pack's sample cue regardless of mute settings, for the preview button in Settings.
    func preview(_ pack: SoundPack) {
        guard let url = Self.previewURL(for: pack) else { return }
        playClip(at: url)
    }

    /// Plays a specific clip regardless of mute settings.
    func previewClip(at url: URL) {
        playClip(at: url)
    }

    private func playClip(at url: URL) {
        let session = AVAudioSession.sharedInstance()
        if session.category != .playback {
            try? session.setCategory(.ambient, mode: .default, options: [.mixWithOthers])
            try? session.setActive(true)
        }
        guard let player = try? AVAudioPlayer(contentsOf: url) else { return }
        players.removeAll { !$0.isPlaying }
        players.append(player)
        player.play()
    }

    // MARK: - Notification sounds

    /// Name passed to `UNNotificationSound(named:)` for `event`, or nil to fall back to the
    /// system default (sounds off, event muted, or clip missing/too long).
    func notificationSoundName(for event: SoundEvent) -> String? {
        guard settings.soundEnabled, !settings.mutedSoundEvents.contains(event.rawValue) else { return nil }
        let name = event.canonicalNotificationFilename
        let installed = soundsDirectory.appendingPathComponent(name)
        return FileManager.default.fileExists(atPath: installed.path) ? name : nil
    }

    /// Name passed to `UNNotificationSound(named:)` for an alert of `severity`, or nil to fall back
    /// to the system default.
    func notificationSoundName(forSeverity severity: String) -> String? {
        notificationSoundName(for: SoundEvent.forSeverity(severity))
    }

    /// Name passed to `UNNotificationSound(named:)` for a specific alert hazard (falling back to
    /// its severity canonical sound), or nil to fall back to the system default.
    func notificationSoundName(forAlertEvent alertEvent: String, severity: String) -> String? {
        let severityEvent = SoundEvent.forSeverity(severity)
        guard settings.soundEnabled, !settings.mutedSoundEvents.contains(severityEvent.rawValue),
              let pack = selectedPack else { return nil }
        if let source = pack.url(forAlertEvent: alertEvent, severity: severity) {
            let hazardName = Self.installedName(pack: pack, source: source)
            let hazardInstalled = soundsDirectory.appendingPathComponent(hazardName)
            if FileManager.default.fileExists(atPath: hazardInstalled.path) {
                return hazardName
            }
        }
        return notificationSoundName(for: severityEvent)
    }

    /// Mirrors the selected pack's notification clips into `Library/Sounds`:
    /// - Canonical `aw-*.caf` files for both remote APNs pushes and local notifications
    /// - Per-hazard `<pack>-<clip>.caf` files for local alert notifications
    /// Marks the directory and copied files with `FileProtectionType.none` so iOS can read them
    /// while the device is locked, and skips clips over the 30 second iOS limit.
    func installNotificationSounds() {
        let fm = FileManager.default
        try? fm.createDirectory(
            at: soundsDirectory,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.none]
        )
        try? fm.setAttributes([.protectionKey: FileProtectionType.none], ofItemAtPath: soundsDirectory.path)

        for event in SoundEvent.notificationEvents {
            let destination = soundsDirectory.appendingPathComponent(event.canonicalNotificationFilename)
            guard settings.soundEnabled, !settings.mutedSoundEvents.contains(event.rawValue) else {
                // Write a silent override into Library/Sounds so remote pushes referencing this
                // canonical filename stay muted instead of falling through to the main-bundle clip.
                writeSilentNotificationClip(to: destination)
                continue
            }
            guard let source = selectedPack?.url(for: event),
                  isValidNotificationClip(source) else { continue }
            try? fm.removeItem(at: destination)
            if (try? fm.copyItem(at: source, to: destination)) != nil {
                try? fm.setAttributes([.protectionKey: FileProtectionType.none], ofItemAtPath: destination.path)
            }
        }

        guard settings.soundEnabled, let pack = selectedPack else { return }
        let uniqueFiles = Set(pack.sounds.values)
        for file in uniqueFiles {
            let source = pack.directory.appendingPathComponent(file)
            guard fm.fileExists(atPath: source.path) else { continue }
            let destination = soundsDirectory.appendingPathComponent(Self.installedName(pack: pack, source: source))
            if fm.fileExists(atPath: destination.path) {
                try? fm.setAttributes([.protectionKey: FileProtectionType.none], ofItemAtPath: destination.path)
                continue
            }
            guard isValidNotificationClip(source) else { continue }
            if (try? fm.copyItem(at: source, to: destination)) != nil {
                try? fm.setAttributes([.protectionKey: FileProtectionType.none], ofItemAtPath: destination.path)
            }
        }
    }

    private func writeSilentNotificationClip(to destination: URL) {
        let fm = FileManager.default
        try? fm.removeItem(at: destination)
        let sampleRate: Double = 44_100
        let frameCount: AVAudioFrameCount = 4_410 // 0.1s of silence
        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatInt16,
            sampleRate: sampleRate,
            channels: 1,
            interleaved: true
        ),
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frameCount) else { return }
        buffer.frameLength = frameCount
        if let channelData = buffer.int16ChannelData {
            memset(channelData[0], 0, Int(frameCount) * MemoryLayout<Int16>.size)
        }
        do {
            let file = try AVAudioFile(
                forWriting: destination,
                settings: format.settings,
                commonFormat: .pcmFormatInt16,
                interleaved: true
            )
            try file.write(from: buffer)
            try? fm.setAttributes([.protectionKey: FileProtectionType.none], ofItemAtPath: destination.path)
        } catch {
            try? fm.removeItem(at: destination)
        }
    }

    private func isValidNotificationClip(_ url: URL) -> Bool {
        guard let file = try? AVAudioFile(forReading: url),
              file.processingFormat.sampleRate > 0 else { return false }
        let duration = Double(file.length) / file.processingFormat.sampleRate
        return duration > 0 && duration <= Self.maxNotificationSoundSeconds
    }

    private static func installedName(pack: SoundPack, source: URL) -> String {
        "\(pack.id)-\(source.lastPathComponent)"
    }

    private static func librarySoundsDirectory() -> URL {
        FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Sounds", isDirectory: true)
    }
}
