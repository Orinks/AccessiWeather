import UserNotifications
import XCTest
@testable import AccessiWeather

final class CriticalAlertsTests: XCTestCase {
    private func makeNotice(severity: String, event: String = "Tornado Warning", reason: AlertNoticeReason = .new) -> AlertNotice {
        AlertNotice(
            alert: WeatherAlert(
                id: "alert-1",
                event: event,
                severity: severity,
                headline: "\(event) issued"
            ),
            locationID: UUID(),
            locationName: "Norman, OK",
            reason: reason
        )
    }

    func testNotificationAuthorizationOptionsIncludeCriticalAlertWhenRequested() {
        let standard = AppModel.notificationAuthorizationOptions(includeCriticalAlerts: false)
        XCTAssertEqual(standard, [.alert, .sound, .badge])
        XCTAssertFalse(standard.contains(.criticalAlert))

        let critical = AppModel.notificationAuthorizationOptions(includeCriticalAlerts: true)
        XCTAssertEqual(critical, [.alert, .sound, .badge, .criticalAlert])
        XCTAssertTrue(critical.contains(.criticalAlert))
    }

    func testCriticalEligibleSeverities() {
        XCTAssertTrue(AppModel.isCriticalEligibleSeverity("Extreme"))
        XCTAssertTrue(AppModel.isCriticalEligibleSeverity("extreme"))
        XCTAssertTrue(AppModel.isCriticalEligibleSeverity("Severe"))
        XCTAssertTrue(AppModel.isCriticalEligibleSeverity("severe"))
        XCTAssertFalse(AppModel.isCriticalEligibleSeverity("Moderate"))
        XCTAssertFalse(AppModel.isCriticalEligibleSeverity("Minor"))
        XCTAssertFalse(AppModel.isCriticalEligibleSeverity("Unknown"))
    }

    func testExtremeAndSevereUseCriticalDeliveryWhenEnabled() {
        for severity in ["Extreme", "Severe"] {
            let notice = makeNotice(severity: severity)
            let custom = AppModel.alertNotificationContent(
                for: notice,
                soundName: "aw-extreme.caf",
                criticalAlertsEnabled: true
            )
            XCTAssertEqual(custom.interruptionLevel, .critical)
            XCTAssertEqual(custom.sound, .criticalSoundNamed(UNNotificationSoundName("aw-extreme.caf")))

            let fallback = AppModel.alertNotificationContent(
                for: notice,
                soundName: nil,
                criticalAlertsEnabled: true
            )
            XCTAssertEqual(fallback.interruptionLevel, .critical)
            XCTAssertEqual(fallback.sound, .defaultCritical)
        }
    }

    func testExtremeAndSevereFallBackToTimeSensitiveWhenCriticalDisabled() {
        for severity in ["Extreme", "Severe"] {
            let notice = makeNotice(severity: severity)
            let custom = AppModel.alertNotificationContent(
                for: notice,
                soundName: "aw-severe.caf",
                criticalAlertsEnabled: false
            )
            XCTAssertEqual(custom.interruptionLevel, .timeSensitive)
            XCTAssertEqual(custom.sound, UNNotificationSound(named: UNNotificationSoundName("aw-severe.caf")))

            let fallback = AppModel.alertNotificationContent(
                for: notice,
                soundName: nil,
                criticalAlertsEnabled: false
            )
            XCTAssertEqual(fallback.interruptionLevel, .timeSensitive)
            XCTAssertEqual(fallback.sound, .default)
        }
    }

    func testModerateAndLowerNeverUseCriticalDelivery() {
        for severity in ["Moderate", "Minor", "Unknown"] {
            let notice = makeNotice(severity: severity, event: "Wind Advisory")
            let content = AppModel.alertNotificationContent(
                for: notice,
                soundName: "aw-moderate.caf",
                criticalAlertsEnabled: true
            )
            XCTAssertEqual(content.interruptionLevel, .active)
            XCTAssertEqual(content.sound, UNNotificationSound(named: UNNotificationSoundName("aw-moderate.caf")))
        }
    }

    @MainActor
    func testSettingsStorePersistsCriticalAlertsAndGatesPushFlag() throws {
        let suite = "CriticalAlertsTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let settings = SettingsStore(defaults: defaults)
        XCTAssertFalse(settings.criticalAlertsEnabled)
        XCTAssertFalse(settings.pushCriticalAlerts)

        settings.criticalAlertsEnabled = true
        XCTAssertFalse(settings.pushCriticalAlerts, "Critical alerts push flag requires alert notifications enabled")

        settings.alertNotificationsEnabled = true
        XCTAssertTrue(settings.pushCriticalAlerts)

        let reloaded = SettingsStore(defaults: defaults)
        XCTAssertTrue(reloaded.criticalAlertsEnabled)
        XCTAssertTrue(reloaded.pushCriticalAlerts)
    }
}
