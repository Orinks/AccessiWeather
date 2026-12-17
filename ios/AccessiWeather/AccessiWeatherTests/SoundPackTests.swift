import AVFoundation
import XCTest
@testable import AccessiWeather

@MainActor
final class SoundPackTests: XCTestCase {
    private var tempSoundsDir: URL!

    override func setUp() {
        super.setUp()
        tempSoundsDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("SoundPackTests-\(UUID().uuidString)", isDirectory: true)
    }

    override func tearDown() {
        if let tempSoundsDir {
            try? FileManager.default.removeItem(at: tempSoundsDir)
        }
        super.tearDown()
    }

    private func makeSettings(suite: String = UUID().uuidString) -> SettingsStore {
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        return SettingsStore(defaults: defaults)
    }

    func testBundledPacksIncludeDefaultClassicAndNature() {
        let packs = SoundPack.bundledPacks()
        let ids = packs.map(\.id)
        XCTAssertEqual(ids.first, "default")
        XCTAssertTrue(ids.contains("classic-default"))
        XCTAssertTrue(ids.contains("nature-sounds"))
    }

    func testEveryDesktopSoundEventResolvesInAllBundledPacks() {
        let packs = SoundPack.bundledPacks()
        XCTAssertEqual(packs.count, 3)
        for pack in packs {
            for event in SoundEvent.allCases {
                let url = pack.url(for: event)
                XCTAssertNotNil(url, "Missing clip for \(event.rawValue) in pack \(pack.id)")
            }
        }
    }

    func testPerHazardAlertResolutionMatchesDesktopPackKeys() {
        let packs = SoundPack.bundledPacks()
        let nature = packs.first { $0.id == "nature-sounds" }
        let classic = packs.first { $0.id == "classic-default" }

        XCTAssertEqual(
            nature?.url(forAlertEvent: "Tornado Warning", severity: "Extreme")?.lastPathComponent,
            "wind_tornado.caf"
        )
        XCTAssertEqual(
            nature?.url(forAlertEvent: "Severe Thunderstorm Warning", severity: "Severe")?.lastPathComponent,
            "thunder_heavy.caf"
        )
        XCTAssertEqual(
            classic?.url(forAlertEvent: "Blizzard Warning", severity: "Severe")?.lastPathComponent,
            "blizzard_warning.caf"
        )
        XCTAssertEqual(
            nature?.url(forAlertEvent: "Unmapped Custom Hazard", severity: "Minor")?.lastPathComponent,
            "breeze_gentle.caf"
        )
    }

    func testInstallNotificationSoundsMirrorsCanonicalFilesAndTracksChanges() throws {
        let settings = makeSettings()
        let manager = SoundManager(settings: settings, soundsDirectory: tempSoundsDir)

        // Default pack installs canonical notification clips for alerts and events.
        XCTAssertEqual(manager.notificationSoundName(for: .severe), "aw-severe.caf")
        XCTAssertEqual(manager.notificationSoundName(for: .discussionUpdate), "aw-discussion.caf")
        XCTAssertEqual(manager.notificationSoundName(for: .alertUpdated), "aw-alert-updated.caf")
        XCTAssertEqual(manager.notificationSoundName(for: .severeRisk), "aw-severe-risk.caf")
        XCTAssertEqual(manager.notificationSoundName(for: .alert), "aw-alert.caf")
        XCTAssertEqual(manager.notificationSoundName(for: .notify), "aw-notify.caf")

        let defaultDiscussionData = try Data(
            contentsOf: tempSoundsDir.appendingPathComponent("aw-discussion.caf")
        )

        // Switching to nature-sounds replaces canonical files with the nature clips.
        settings.soundPackID = "nature-sounds"
        manager.installNotificationSounds()
        let natureDiscussionData = try Data(
            contentsOf: tempSoundsDir.appendingPathComponent("aw-discussion.caf")
        )
        XCTAssertNotEqual(defaultDiscussionData, natureDiscussionData)
        XCTAssertEqual(
            manager.notificationSoundName(forAlertEvent: "Tornado Warning", severity: "Extreme"),
            "nature-sounds-wind_tornado.caf"
        )

        // Muting an event replaces its canonical clip with a silent override so remote pushes
        // do not fall through to the bundled fallback clip.
        settings.setMuted(true, for: .discussionUpdate)
        manager.installNotificationSounds()
        XCTAssertNil(manager.notificationSoundName(for: .discussionUpdate))
        let mutedDiscussionURL = tempSoundsDir.appendingPathComponent("aw-discussion.caf")
        XCTAssertTrue(FileManager.default.fileExists(atPath: mutedDiscussionURL.path))
        XCTAssertTrue(try isSilentAudioFile(at: mutedDiscussionURL))

        // Disabling sounds replaces all canonical clips with silent overrides.
        settings.soundEnabled = false
        manager.installNotificationSounds()
        XCTAssertNil(manager.notificationSoundName(for: .severe))
        let mutedSevereURL = tempSoundsDir.appendingPathComponent("aw-severe.caf")
        XCTAssertTrue(FileManager.default.fileExists(atPath: mutedSevereURL.path))
        XCTAssertTrue(try isSilentAudioFile(at: mutedSevereURL))
    }

    private func isSilentAudioFile(at url: URL) throws -> Bool {
        let file = try AVAudioFile(forReading: url)
        let frameCount = AVAudioFrameCount(file.length)
        guard frameCount > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: frameCount) else {
            return false
        }
        try file.read(into: buffer)
        guard let samples = buffer.floatChannelData else { return false }
        let channels = Int(buffer.format.channelCount)
        let count = Int(buffer.frameLength)
        for ch in 0..<channels {
            for i in 0..<count where samples[ch][i] != 0 {
                return false
            }
        }
        return true
    }

    func testNotificationEventKindMappingMatchesPushServer() {
        XCTAssertEqual(
            SoundEvent.forNotificationEventKind("discussion_update").canonicalNotificationFilename,
            "aw-discussion.caf"
        )
        XCTAssertEqual(
            SoundEvent.forNotificationEventKind("hwo_update").canonicalNotificationFilename,
            "aw-severe-risk.caf"
        )
        XCTAssertEqual(
            SoundEvent.forNotificationEventKind("sps_issued").canonicalNotificationFilename,
            "aw-alert.caf"
        )
        XCTAssertEqual(
            SoundEvent.forNotificationEventKind("minutely_precipitation_start").canonicalNotificationFilename,
            "aw-notify.caf"
        )
    }

    func testCanonicalNotificationSoundsAreBundledInMainBundleRoot() {
        for event in SoundEvent.notificationEvents {
            let stem = (event.canonicalNotificationFilename as NSString).deletingPathExtension
            let ext = (event.canonicalNotificationFilename as NSString).pathExtension
            let url = Bundle.main.url(forResource: stem, withExtension: ext)
            XCTAssertNotNil(url, "Missing bundle-root fallback for \(event.canonicalNotificationFilename)")
        }
    }

    @MainActor
    func testPreviewUsesAlertSampleLikeDesktop() {
        let packs = SoundPack.bundledPacks()
        XCTAssertFalse(packs.isEmpty)
        for pack in packs {
            let expected = pack.url(for: .alert)
            XCTAssertNotNil(expected, "Pack \(pack.id) should define an alert sample")
            XCTAssertEqual(
                SoundManager.previewURL(for: pack),
                expected,
                "Pack \(pack.id) preview should match desktop's alert sample sound"
            )
        }
    }
}
