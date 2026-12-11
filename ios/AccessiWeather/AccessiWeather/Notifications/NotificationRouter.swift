import Foundation
import SwiftUI
import UserNotifications

struct AlertOpenRequest: Equatable {
    var alertID: String
    var locationID: UUID
}

struct ForecasterProductOpenRequest: Equatable {
    var product: ForecasterProduct
    var locationID: UUID?
    var officeID: String?
}

struct ForecasterNotesRoute: Hashable {
    var id = UUID()
    var officeID: String?
    var location: SavedLocation?
    var product: ForecasterProduct
}

enum NotificationRoute: Equatable {
    case alert(AlertOpenRequest)
    case forecasterProduct(ForecasterProductOpenRequest)
}

/// The notification center delegate. Shows banners while the app is open and turns tapped
/// alert or forecaster-product notifications into routes that the root view opens.
/// Installed at launch so taps that cold-start the app aren't lost.
@MainActor
final class NotificationRouter: NSObject, ObservableObject, UNUserNotificationCenterDelegate {
    static let shared = NotificationRouter()

    nonisolated static let alertIDKey = "alertID"
    nonisolated static let locationIDKey = "locationID"
    nonisolated static let eventKindKey = "eventKind"

    @Published var pendingAlert: AlertOpenRequest?

    func install() {
        UNUserNotificationCenter.current().delegate = self
    }

    // Use the completion-handler delegate methods instead of `nonisolated ... async` overloads:
    // Swift's synthesized async Obj-C thunks invoke UIKit's completionHandler on a background
    // cooperative thread, triggering an NSInternalInconsistencyException in UIApplication on iOS.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        let options: UNNotificationPresentationOptions = [.banner, .list, .sound]
        if Thread.isMainThread {
            completionHandler(options)
        } else {
            DispatchQueue.main.async {
                completionHandler(options)
            }
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let content = response.notification.request.content
        let route = Self.parseRoute(
            actionIdentifier: response.actionIdentifier,
            identifier: response.notification.request.identifier,
            userInfo: content.userInfo,
            title: content.title,
            threadIdentifier: content.threadIdentifier
        )
        if Thread.isMainThread {
            MainActor.assumeIsolated {
                self.apply(route)
            }
            completionHandler()
        } else {
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.apply(route)
                }
                completionHandler()
            }
        }
    }

    private func apply(_ route: NotificationRoute?) {
        switch route {
        case .alert(let request):
            pendingAlert = request
        case .forecasterProduct(let request):
            var transaction = Transaction()
            transaction.disablesAnimations = true
            withTransaction(transaction) {
                _ = AppModel.shared.openForecasterProductImmediately(request)
            }
        case nil:
            break
        }
    }

    nonisolated static func parseRoute(
        actionIdentifier: String,
        identifier: String,
        userInfo: [AnyHashable: Any],
        title: String,
        threadIdentifier: String
    ) -> NotificationRoute? {
        guard actionIdentifier == UNNotificationDefaultActionIdentifier else { return nil }
        let locationID = (userInfo[locationIDKey] as? String).flatMap(UUID.init(uuidString:))
            ?? UUID(uuidString: threadIdentifier)

        if let alertID = userInfo[alertIDKey] as? String, let locationID {
            return .alert(AlertOpenRequest(alertID: alertID, locationID: locationID))
        }

        if let product = forecasterProduct(
            userInfo: userInfo,
            identifier: identifier,
            title: title
        ) {
            return .forecasterProduct(ForecasterProductOpenRequest(product: product, locationID: locationID))
        }

        return nil
    }

    nonisolated private static func forecasterProduct(
        userInfo: [AnyHashable: Any],
        identifier: String,
        title: String
    ) -> ForecasterProduct? {
        if let kind = userInfo[eventKindKey] as? String,
           let product = forecasterProduct(forEventKind: kind) {
            return product
        }
        if let kind = identifier.split(separator: "-", maxSplits: 1).first.map(String.init),
           let product = forecasterProduct(forEventKind: kind) {
            return product
        }
        if let aps = userInfo["aps"] as? [AnyHashable: Any],
           let sound = aps["sound"] as? String {
            switch sound {
            case SoundEvent.discussionUpdate.canonicalNotificationFilename: return .afd
            case SoundEvent.severeRisk.canonicalNotificationFilename: return .hwo
            case SoundEvent.alert.canonicalNotificationFilename: return .sps
            default: break
            }
        }
        let lowerTitle = title.lowercased()
        if lowerTitle.contains("forecast discussion") { return .afd }
        if lowerTitle.contains("hazardous weather outlook") { return .hwo }
        if lowerTitle.contains("special weather statement") { return .sps }
        if lowerTitle.contains("mesoscale discussion") { return .spcMCD }
        if lowerTitle.contains("precipitation discussion") { return .wpcMPD }
        if lowerTitle.contains("convective outlook") || lowerTitle.contains("spc outlook") { return .spcOutlook }
        if lowerTitle.contains("excessive rainfall outlook") { return .wpcERO }
        return nil
    }

    nonisolated private static func forecasterProduct(forEventKind kind: String) -> ForecasterProduct? {
        switch kind {
        case "discussion_update": return .afd
        case "hwo_update": return .hwo
        case "sps_issued": return .sps
        case "spc_mcd": return .spcMCD
        case "wpc_mpd": return .wpcMPD
        case "spc_outlook_upgrade": return .spcOutlook
        case "wpc_ero_upgrade": return .wpcERO
        default: return nil
        }
    }
}

/// Alert gate and per-location event baselines, saved as JSON in Application Support so
/// relaunches and background wake-ups don't repeat notifications.
struct NotificationState: Codable, Equatable {
    var alerts = AlertNotificationGate()
    var events: [UUID: NotificationEventState] = [:]

    static var defaultURL: URL {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        return support.appendingPathComponent("AccessiWeather", isDirectory: true)
            .appendingPathComponent("notification_state.json")
    }

    static func load(from url: URL = defaultURL) -> NotificationState {
        guard let data = try? Data(contentsOf: url),
              let state = try? JSONDecoder().decode(NotificationState.self, from: data) else { return NotificationState() }
        return state
    }

    func save(to url: URL = defaultURL) {
        try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        guard let data = try? JSONEncoder().encode(self) else { return }
        try? data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
}
