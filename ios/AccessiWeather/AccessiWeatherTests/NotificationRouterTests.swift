import UserNotifications
import XCTest
@testable import AccessiWeather

final class NotificationRouterTests: XCTestCase {
    func testDelegateImplementsCompletionHandlerSelectors() async {
        let router = await MainActor.run { NotificationRouter() }
        XCTAssertTrue(
            router.responds(to: #selector(
                UNUserNotificationCenterDelegate.userNotificationCenter(_:willPresent:withCompletionHandler:)
            ))
        )
        XCTAssertTrue(
            router.responds(to: #selector(
                UNUserNotificationCenterDelegate.userNotificationCenter(_:didReceive:withCompletionHandler:)
            ))
        )
    }

    func testParseRouteHandlesAlertPayload() {
        let locationID = UUID()
        let route = NotificationRouter.parseRoute(
            actionIdentifier: UNNotificationDefaultActionIdentifier,
            identifier: "alert-123",
            userInfo: [
                NotificationRouter.alertIDKey: "urn:oid:2.49.0.1.840.0.123",
                NotificationRouter.locationIDKey: locationID.uuidString,
            ],
            title: "Severe Thunderstorm Warning",
            threadIdentifier: locationID.uuidString
        )
        XCTAssertEqual(
            route,
            .alert(AlertOpenRequest(alertID: "urn:oid:2.49.0.1.840.0.123", locationID: locationID))
        )
    }

    func testParseRouteHandlesRemoteDiscussionPushPayload() {
        let locationID = UUID()
        let route = NotificationRouter.parseRoute(
            actionIdentifier: UNNotificationDefaultActionIdentifier,
            identifier: "apns-uuid",
            userInfo: [
                "aps": [
                    "alert": ["title": "Forecast Discussion Updated"],
                    "sound": "aw-discussion.caf",
                    "thread-id": locationID.uuidString,
                ],
                NotificationRouter.locationIDKey: locationID.uuidString,
            ],
            title: "Forecast Discussion Updated",
            threadIdentifier: locationID.uuidString
        )
        XCTAssertEqual(
            route,
            .forecasterProduct(ForecasterProductOpenRequest(product: .afd, locationID: locationID))
        )
    }

    func testParseRouteHandlesLocalEventNotifications() {
        let locationID = UUID()
        let hwo = NotificationRouter.parseRoute(
            actionIdentifier: UNNotificationDefaultActionIdentifier,
            identifier: "hwo_update-\(locationID.uuidString)",
            userInfo: [
                NotificationRouter.locationIDKey: locationID.uuidString,
                NotificationRouter.eventKindKey: "hwo_update",
            ],
            title: "Hazardous Weather Outlook Updated",
            threadIdentifier: locationID.uuidString
        )
        XCTAssertEqual(
            hwo,
            .forecasterProduct(ForecasterProductOpenRequest(product: .hwo, locationID: locationID))
        )

        let sps = NotificationRouter.parseRoute(
            actionIdentifier: UNNotificationDefaultActionIdentifier,
            identifier: "sps_issued-\(locationID.uuidString)",
            userInfo: [:],
            title: "Special Weather Statement",
            threadIdentifier: locationID.uuidString
        )
        XCTAssertEqual(
            sps,
            .forecasterProduct(ForecasterProductOpenRequest(product: .sps, locationID: locationID))
        )
    }

    func testParseRouteIgnoresDismissAction() {
        let locationID = UUID()
        let route = NotificationRouter.parseRoute(
            actionIdentifier: UNNotificationDismissActionIdentifier,
            identifier: "discussion_update-\(locationID.uuidString)",
            userInfo: [NotificationRouter.locationIDKey: locationID.uuidString],
            title: "Forecast Discussion Updated",
            threadIdentifier: locationID.uuidString
        )
        XCTAssertNil(route)
    }
}
