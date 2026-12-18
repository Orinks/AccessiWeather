import BackgroundTasks
import Foundation
import SwiftUI
import UserNotifications

enum BackgroundRefresh {
    static let taskIdentifier = "net.orinks.AccessiWeather.refresh"
    /// iOS rarely wakes apps more often than this, whatever we ask for.
    static let minimumMinutes = 15

    static func schedule(afterMinutes minutes: Int) {
        let request = BGAppRefreshTaskRequest(identifier: taskIdentifier)
        request.earliestBeginDate = Date(timeIntervalSinceNow: Double(max(minimumMinutes, minutes)) * 60)
        try? BGTaskScheduler.shared.submit(request)
    }
}

extension AppModel {
    // MARK: - Lifecycle

    /// Refreshes on the user's update interval while the app is in the foreground.
    func startAutoRefresh() {
        autoRefreshTask?.cancel()
        let interval = TimeInterval(max(5, settings.updateIntervalMinutes)) * 60
        if let report, Date().timeIntervalSince(report.fetchedAt) >= interval, !isLoading {
            Task { await refresh(announce: false) }
        }
        autoRefreshTask = Task { [weak self] in
            while !Task.isCancelled {
                let minutes = self?.settings.updateIntervalMinutes ?? 10
                try? await Task.sleep(for: .seconds(Double(max(5, minutes)) * 60))
                guard !Task.isCancelled, let self else { return }
                if !self.isLoading {
                    await self.refresh(announce: false)
                }
            }
        }
    }

    func didEnterBackground() {
        sounds.play(.exit)
        autoRefreshTask?.cancel()
        autoRefreshTask = nil
        if settings.anyNotificationsEnabled {
            BackgroundRefresh.schedule(afterMinutes: settings.updateIntervalMinutes)
        }
    }

    /// Runs when iOS wakes the app for Background App Refresh.
    func handleBackgroundRefresh() async {
        guard settings.anyNotificationsEnabled else { return }
        BackgroundRefresh.schedule(afterMinutes: settings.updateIntervalMinutes)
        _ = await checkAlerts(selectedReport: nil)
        if let location = selectedLocation {
            await checkEvents(for: location, report: nil)
        }
    }

    /// Selects the notified alert's location, refreshes if needed and asks the Alerts tab to open it.
    func openAlert(_ request: AlertOpenRequest) async {
        if selectedLocation?.id != request.locationID, let location = locationStore.location(withID: request.locationID) {
            settings.selectedLocationID = location.id
            report = nil
        }
        if report?.location.id != request.locationID || !(report?.alerts.contains { $0.id == request.alertID } ?? false) {
            await refresh(announce: false)
        }
        alertToOpen = request
    }

    /// Synchronously selects the notified product's location and sets `forecasterRoute` so
    /// `ForecasterNotesView` opens immediately without flashing or focusing the main Weather screen.
    /// Any missing NWS office ID or weather refresh happens inside/behind the destination view.
    @discardableResult
    func openForecasterProductImmediately(_ request: ForecasterProductOpenRequest) -> Bool {
        let targetLocation: SavedLocation?
        if let locationID = request.locationID {
            guard let location = locationStore.location(withID: locationID) else { return false }
            targetLocation = location
            if selectedLocation?.id != location.id {
                settings.selectedLocationID = location.id
                report = nil
                Task { await refresh(announce: false) }
            }
        } else {
            targetLocation = selectedLocation
        }
        let cachedOfficeID = request.officeID
            ?? (report?.location.id == targetLocation?.id ? report?.forecastOfficeID : nil)
        guard cachedOfficeID != nil || targetLocation != nil else { return false }
        forecasterRoute = ForecasterNotesRoute(
            officeID: cachedOfficeID,
            location: targetLocation,
            product: request.product
        )
        return true
    }

    // MARK: - Checks

    private func notificationsAuthorized() async -> Bool {
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        return status == .authorized || status == .provisional || status == .ephemeral
    }

    /// Checks alerts for the selected location, plus every other saved location when
    /// `alertsForAllLocations` is on (reusing the selected location's fresh report), and
    /// posts notifications for new, updated and escalated alerts. Returns the selected location's
    /// notified alert IDs.
    func checkAlerts(selectedReport: WeatherReport?) async -> Set<String> {
        await syncPush()
        // The push server checks alerts for every source while this device is registered.
        guard !PushRegistration.shared.isActive else { return [] }
        guard settings.alertNotificationsEnabled, await notificationsAuthorized() else { return [] }
        let service = weatherService
        let others = settings.alertsForAllLocations
            ? locationStore.locations.filter { $0.id != selectedReport?.location.id }
            : []
        var fetched: [UUID: [WeatherAlert]] = [:]
        await withTaskGroup(of: (UUID, [WeatherAlert]?).self) { group in
            for location in others {
                group.addTask { (location.id, try? await service.activeAlerts(for: location)) }
            }
            for await (id, alerts) in group {
                fetched[id] = alerts
            }
        }
        var batches: [(location: SavedLocation, alerts: [WeatherAlert])] = []
        if let selectedReport, selectedReport.alertsAreCurrent {
            batches.append((selectedReport.location, selectedReport.alerts))
        }
        for location in others {
            if let alerts = fetched[location.id] ?? nil {
                batches.append((location, alerts))
            }
        }
        let notices = notificationState.alerts.process(batches, settings: settings.alertGateSettings)
        notificationState.save(to: notificationStateURL)
        for notice in notices {
            await post(notice)
        }
        return Set(notices.filter { $0.locationID == selectedReport?.location.id }.map(\.alert.id))
    }

    /// Keeps the push server's copy of this device's alert settings and locations current.
    func syncPush() async {
        let push = PushRegistration.shared
        guard push.serverURL != nil else { return }
        push.onTokenChange = { [weak self] in Task { await self?.syncPush() } }
        push.requestToken()
        let authorized = await notificationsAuthorized()
        let criticalAuthorized = await criticalAlertsAuthorized()
        let locations = settings.pushLocations(all: locationStore.locations, selected: selectedLocation)
        await push.sync(
            enabled: authorized && settings.anyNotificationsEnabled,
            severities: settings.pushSeverities,
            notifyUnknown: settings.pushNotifyUnknown,
            criticalAlerts: criticalAuthorized && settings.pushCriticalAlerts,
            events: settings.eventNotificationSettings,
            pirateWeatherKey: KeychainStore.read(.pirateWeather),
            locations: locations
        )
    }

    /// Forecast product and precipitation event notifications for one location.
    func checkEvents(for location: SavedLocation, report: WeatherReport?) async {
        guard !PushRegistration.shared.isActive else { return }
        let wanted = settings.eventNotificationSettings
        let wantsProducts = wanted.discussionUpdates || wanted.hazardousWeatherOutlook || wanted.specialWeatherStatements
        let wantsPointProducts = wanted.spcMcd || wanted.wpcMpd || wanted.spcOutlookUpgrade || wanted.wpcEroUpgrade
        let wantsMinutely = wanted.precipitationStart || wanted.precipitationStop
        guard wantsProducts || wantsPointProducts || wantsMinutely, await notificationsAuthorized() else { return }
        let service = weatherService
        var state = notificationState.events[location.id] ?? NotificationEventState()
        var events: [NotificationEvent] = []

        var office = report?.forecastOfficeID
        if office == nil, wantsProducts, location.isInUnitedStates {
            office = try? await service.forecastOfficeID(for: location)
        }
        if wantsProducts, location.isInUnitedStates, let office {
            if wanted.discussionUpdates,
               let latest = try? await service.productItems(type: "AFD", officeID: office).first,
               latest.issuanceTime != state.discussionIssuance {
                let text = try? await service.product(id: latest.id).productText
                if let event = state.checkDiscussion(issuance: latest.issuanceTime, text: text, locationName: location.name, enabled: true) {
                    events.append(event)
                }
            }
            if wanted.hazardousWeatherOutlook,
               let latest = try? await service.productItems(type: "HWO", officeID: office).first,
               latest.issuanceTime != state.hwoIssuance || state.hwoHash == nil,
               let text = try? await service.product(id: latest.id).productText,
               let event = state.checkHWO(issuance: latest.issuanceTime, text: text, officeID: office, enabled: true) {
                events.append(event)
            }
            if wanted.specialWeatherStatements,
               let items = try? await service.productItems(type: "SPS", officeID: office) {
                var alerts = report?.alerts ?? []
                if report == nil {
                    alerts = (try? await service.activeAlerts(for: location)) ?? []
                }
                let covered = alerts.contains { $0.event.caseInsensitiveCompare("Special Weather Statement") == .orderedSame }
                if let event = await state.checkSPS(
                    productIDs: items.prefix(10).map(\.id),
                    coveredByAlert: covered,
                    enabled: true,
                    textFor: { id in try? await service.product(id: id).productText }
                ) {
                    events.append(event)
                }
            }
        }

        if wantsPointProducts, location.isInUnitedStates {
            let iem = IEMClient()
            if wanted.spcMcd,
               let summary = try? await iem.spcMCDs(latitude: location.latitude, longitude: location.longitude),
               let event = state.checkSPCMCD(summary: summary, locationName: location.name, enabled: true) {
                events.append(event)
            }
            if wanted.wpcMpd,
               let summary = try? await iem.wpcMPDs(latitude: location.latitude, longitude: location.longitude),
               let event = state.checkWPCMPD(summary: summary, locationName: location.name, enabled: true) {
                events.append(event)
            }
            if wanted.spcOutlookUpgrade,
               let summary = try? await iem.spcOutlook(latitude: location.latitude, longitude: location.longitude, day: 1),
               let event = state.checkSPCOutlookUpgrade(summary: summary, locationName: location.name, enabled: true) {
                events.append(event)
            }
            if wanted.wpcEroUpgrade,
               let summary = try? await iem.wpcOutlook(latitude: location.latitude, longitude: location.longitude, day: 1),
               let event = state.checkWPCEROUpgrade(summary: summary, locationName: location.name, enabled: true) {
                events.append(event)
            }
        }

        let pirateKey = KeychainStore.read(.pirateWeather)
        if wantsMinutely, !pirateKey.isEmpty {
            var points = report?.minutely
            if points == nil {
                points = (try? await service.minutely(for: location, pirateWeatherKey: pirateKey)) ?? nil
            }
            if let event = state.checkMinutely(points, locationName: location.name, settings: wanted) {
                events.append(event)
            }
        }

        notificationState.events[location.id] = state
        notificationState.save(to: notificationStateURL)
        for event in events {
            await post(event, location: location)
        }
    }

    // MARK: - Posting

    nonisolated static func isCriticalEligibleSeverity(_ severity: String) -> Bool {
        ["extreme", "severe"].contains(severity.lowercased())
    }

    nonisolated static func alertNotificationContent(
        for notice: AlertNotice,
        soundName: String?,
        criticalAlertsEnabled: Bool
    ) -> UNMutableNotificationContent {
        let alert = notice.alert
        let content = UNMutableNotificationContent()
        switch notice.reason {
        case .new: content.title = "\(alert.severity) alert: \(alert.event)"
        case .updated: content.title = "Updated alert: \(alert.event)"
        case .escalated: content.title = "Escalated to \(alert.severity): \(alert.event)"
        }
        content.subtitle = notice.locationName
        content.body = alert.headline ?? alert.areaDescription ?? notice.locationName
        content.threadIdentifier = notice.locationID.uuidString
        content.userInfo = [
            NotificationRouter.alertIDKey: alert.id,
            NotificationRouter.locationIDKey: notice.locationID.uuidString,
        ]
        let isHighSeverity = isCriticalEligibleSeverity(alert.severity)
        if criticalAlertsEnabled && isHighSeverity {
            content.interruptionLevel = .critical
            if let soundName {
                content.sound = .criticalSoundNamed(UNNotificationSoundName(soundName))
            } else {
                content.sound = .defaultCritical
            }
        } else {
            if isHighSeverity {
                content.interruptionLevel = .timeSensitive
            }
            if let soundName {
                content.sound = UNNotificationSound(named: UNNotificationSoundName(soundName))
            } else {
                content.sound = .default
            }
        }
        return content
    }

    private func post(_ notice: AlertNotice) async {
        let alert = notice.alert
        let soundName: String? = switch notice.reason {
        case .updated:
            sounds.notificationSoundName(for: .alertUpdated)
        case .new, .escalated:
            sounds.notificationSoundName(forAlertEvent: alert.event, severity: alert.severity)
        }
        let criticalEnabled: Bool
        if settings.criticalAlertsEnabled {
            criticalEnabled = await criticalAlertsAuthorized()
        } else {
            criticalEnabled = false
        }
        let content = Self.alertNotificationContent(
            for: notice,
            soundName: soundName,
            criticalAlertsEnabled: criticalEnabled
        )
        let request = UNNotificationRequest(identifier: "alert-\(alert.id)", content: content, trigger: nil)
        try? await UNUserNotificationCenter.current().add(request)
    }

    private func post(_ event: NotificationEvent, location: SavedLocation) async {
        let content = UNMutableNotificationContent()
        content.title = event.title
        content.subtitle = location.name
        content.body = event.body
        content.threadIdentifier = location.id.uuidString
        content.userInfo = [
            NotificationRouter.locationIDKey: location.id.uuidString,
            NotificationRouter.eventKindKey: event.kind,
        ]
        let soundEvent = SoundEvent.forNotificationEventKind(event.kind)
        if let soundName = sounds.notificationSoundName(for: soundEvent) {
            content.sound = UNNotificationSound(named: UNNotificationSoundName(soundName))
        } else {
            content.sound = .default
        }
        let request = UNNotificationRequest(identifier: "\(event.kind)-\(location.id.uuidString)", content: content, trigger: nil)
        try? await UNUserNotificationCenter.current().add(request)
    }
}
