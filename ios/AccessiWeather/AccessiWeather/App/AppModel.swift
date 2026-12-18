import Foundation
import Combine
import SwiftUI
import UserNotifications

/// Shared app state: the selected location, its latest report, and loading/error status.
@MainActor
final class AppModel: ObservableObject {
    let settings: SettingsStore
    let locationStore: LocationStore
    let weatherService: WeatherService
    let sounds: SoundManager
    let radio: RadioPlayer
    let radioStations: RadioStationDirectory
    let eventLog: EventLog

    @Published internal(set) var report: WeatherReport?
    @Published private(set) var isLoading = false
    @Published private(set) var errorMessage: String?
    @Published var hasOpenRouterKey = !KeychainStore.read(.openRouter).isEmpty

    @Published var alertToOpen: AlertOpenRequest?
    @Published var forecasterRoute: ForecasterNotesRoute?
    var notificationState: NotificationState
    let notificationStateURL: URL
    var autoRefreshTask: Task<Void, Never>?
    private var previousAlertsByLocation: [UUID: [String: WeatherAlert]] = [:]
    private var autoTunePlaybackOwnership: RadioAutoTunePlaybackOwnership?
    private var autoTuneStopTask: Task<Void, Never>?
    private var radioGenerationCancellable: AnyCancellable?
    private var radioAutoTuneSettingCancellable: AnyCancellable?
    private var hasPlayedStartupSound = false

    init(
        settings: SettingsStore? = nil,
        locationStore: LocationStore? = nil,
        weatherService: WeatherService = WeatherService(),
        eventLog: EventLog? = nil,
        notificationStateURL: URL = NotificationState.defaultURL
    ) {
        self.notificationStateURL = notificationStateURL
        notificationState = NotificationState.load(from: notificationStateURL)
        self.settings = settings ?? SettingsStore()
        self.locationStore = locationStore ?? LocationStore()
        self.weatherService = weatherService
        sounds = SoundManager(settings: self.settings)
        radio = RadioPlayer()
        radioStations = RadioStationDirectory()
        self.eventLog = eventLog ?? EventLog()
        radioGenerationCancellable = radio.$playbackGeneration
            .dropFirst()
            .sink { [weak self] generation in
                Task { @MainActor in self?.radioPlaybackGenerationDidChange(generation) }
            }
        radioAutoTuneSettingCancellable = self.settings.$radioAutoTuneEnabled
            .dropFirst()
            .sink { [weak self] enabled in
                guard !enabled else { return }
                Task { @MainActor in self?.stopAutoTunedPlaybackIfOwned() }
            }
    }

    var selectedLocation: SavedLocation? {
        locationStore.location(withID: settings.selectedLocationID) ?? locationStore.locations.first
    }

    func select(_ location: SavedLocation) {
        settings.selectedLocationID = location.id
        report = nil
        errorMessage = nil
        Task { await refresh() }
    }

    func addLocation(_ location: SavedLocation) {
        locationStore.add(location)
        if locationStore.locations.count == 1 || settings.selectedLocationID == nil {
            select(location)
        } else {
            Task { await syncPush() }
        }
    }

    func removeLocations(atOffsets offsets: IndexSet) {
        let removedIDs = offsets.map { locationStore.locations[$0].id }
        locationStore.remove(atOffsets: offsets)
        if let selected = settings.selectedLocationID, removedIDs.contains(selected) {
            settings.selectedLocationID = locationStore.locations.first?.id
            report = nil
            if selectedLocation != nil {
                Task { await refresh() }
            }
        }
        Task { await syncPush() }
    }

    func handleForegroundActive() {
        sounds.installNotificationSounds()
        if !hasPlayedStartupSound {
            hasPlayedStartupSound = true
            sounds.play(.startup)
        }
    }

    func refreshKeyStatus() {
        hasOpenRouterKey = !KeychainStore.read(.openRouter).isEmpty
    }

    func recordDiscussionIssuance(_ issuanceTime: Date, officeID: String, locationName: String) {
        let key = "lastAFDIssuanceTime.\(officeID.uppercased())"
        let defaults = UserDefaults.standard
        if let previous = defaults.object(forKey: key) as? Date, previous != issuanceTime {
            eventLog.record(
                kind: .discussionUpdated,
                locationName: locationName,
                title: "Area Forecast Discussion",
                detail: "A new discussion was issued by the \(officeID) office."
            )
        }
        defaults.set(issuanceTime, forKey: key)
    }

    /// Fetches weather for the selected location. Announces completion to VoiceOver.
    func refresh(force: Bool = false, announce: Bool = true) async {
        guard let location = selectedLocation else {
            report = nil
            return
        }
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }
        do {
            let fresh = try await weatherService.report(
                for: location,
                source: settings.weatherSource,
                forceRefresh: force,
                pirateWeatherKey: KeychainStore.read(.pirateWeather)
            )
            if fresh.alertsAreCurrent,
               let ownership = autoTunePlaybackOwnership,
               ownership.locationID == location.id,
               !fresh.alerts.contains(where: { $0.id == ownership.alertID }) {
                stopAutoTunedPlaybackIfOwned()
            }
            let hadReport = report?.location.id == location.id
            let previousAlerts = previousAlertsByLocation[location.id].map { Array($0.values) }
                ?? (hadReport ? report?.alerts ?? [] : [])
            let changes = fresh.alertsAreCurrent
                ? EventLog.diff(previous: previousAlerts, current: fresh.alerts)
                : AlertChanges(new: [], updated: [], ended: [])
            let newAlertIDs = Set(changes.new.map(\.id))
            var alertToTune: WeatherAlert?
            var stationToTune: RadioStation?
            let tunableAlerts = changes.new.filter {
                ["extreme", "severe"].contains($0.severity.lowercased()) && $0.wouldWakeSAMERadio
            }
            if hadReport, settings.radioAutoTuneEnabled, !radio.isPlaying, !tunableAlerts.isEmpty {
                let sameCountyCodes = Array(Set(tunableAlerts.flatMap(\.sameCountyCodes))).sorted()
                if let coverage = await radioStations.nearestCoveringStation(
                    latitude: location.latitude,
                    longitude: location.longitude,
                    sameCountyCodes: sameCountyCodes
                ) {
                    alertToTune = tunableAlerts.first {
                        !Set($0.sameCountyCodes).isDisjoint(with: coverage.matchedCountyCodes)
                    }
                    if alertToTune != nil {
                        stationToTune = coverage.station
                    }
                }
            }
            var additionalDetails: [String: String] = [:]
            if let alertToTune, let stationToTune {
                additionalDetails[alertToTune.id] = "NOAA Weather Radio tuned to \(stationToTune.callSign)."
            }
            if fresh.alertsAreCurrent {
                _ = eventLog.recordAlertChanges(
                    previous: previousAlerts,
                    current: fresh.alerts,
                    locationName: location.name,
                    additionalDetails: additionalDetails
                )
                previousAlertsByLocation[location.id] = Dictionary(
                    uniqueKeysWithValues: fresh.alerts.map { ($0.id, $0) }
                )
            }
            report = fresh
            let notifiedAlertIDs = await checkAlerts(selectedReport: fresh)
            if hadReport, let strongest = fresh.alerts.first(where: { newAlertIDs.contains($0.id) }) {
                // The notification already plays this alert's cue.
                if !notifiedAlertIDs.contains(strongest.id) {
                    sounds.playAlert(event: strongest.event, severity: strongest.severity)
                }
            } else if hadReport, let updated = changes.updated.first {
                if !notifiedAlertIDs.contains(updated.id) {
                    sounds.play(.alertUpdated)
                }
            } else {
                sounds.play(.dataUpdated)
            }
            if let alertToTune, let stationToTune {
                radio.play(stationToTune)
                startAutoTuneStopTimer(
                    alertID: alertToTune.id,
                    locationID: location.id,
                    durationMinutes: settings.radioAutoTuneDurationMinutes
                )
                AccessibilityNotification.Announcement(
                    "Tuning NOAA Weather Radio \(stationToTune.callSign) for \(alertToTune.event)"
                ).post()
            }
            if announce {
                let summary = fresh.current.description.map { ", \($0)" } ?? ""
                AccessibilityNotification.Announcement("Weather updated for \(location.name)\(summary)").post()
            }
            await checkEvents(for: location, report: fresh)
        } catch {
            errorMessage = error.localizedDescription
            sounds.play(.fetchError)
            if announce {
                AccessibilityNotification.Announcement("Weather update failed. \(error.localizedDescription)").post()
            }
        }
    }

    private func startAutoTuneStopTimer(alertID: String, locationID: UUID, durationMinutes: Int) {
        autoTuneStopTask?.cancel()
        let ownership = RadioAutoTunePlaybackOwnership(
            generation: radio.playbackGeneration,
            alertID: alertID,
            locationID: locationID
        )
        autoTunePlaybackOwnership = ownership
        autoTuneStopTask = Task { [weak self] in
            do {
                try await Task.sleep(nanoseconds: UInt64(durationMinutes) * 60 * 1_000_000_000)
            } catch {
                return
            }
            guard let self, self.autoTunePlaybackOwnership == ownership else { return }
            self.stopAutoTunedPlaybackIfOwned()
        }
    }

    private func stopAutoTunedPlaybackIfOwned() {
        guard let ownership = autoTunePlaybackOwnership else {
            autoTuneStopTask?.cancel()
            autoTuneStopTask = nil
            return
        }
        autoTuneStopTask?.cancel()
        autoTuneStopTask = nil
        autoTunePlaybackOwnership = nil
        if ownership.ownsPlayback(generation: radio.playbackGeneration) {
            radio.stop()
        }
    }

    private func radioPlaybackGenerationDidChange(_ generation: Int) {
        guard let ownership = autoTunePlaybackOwnership,
              !ownership.ownsPlayback(generation: generation) else {
            return
        }
        autoTuneStopTask?.cancel()
        autoTuneStopTask = nil
        autoTunePlaybackOwnership = nil
    }

    // MARK: - Notifications

    nonisolated static func notificationAuthorizationOptions(includeCriticalAlerts: Bool) -> UNAuthorizationOptions {
        includeCriticalAlerts ? [.alert, .sound, .badge, .criticalAlert] : [.alert, .sound, .badge]
    }

    /// Asks for notification permission (including Critical Alerts) the first time the app opens,
    /// and turns on alert notifications and Critical Alerts if allowed.
    func requestNotificationsOnFirstLaunch() async {
        guard !ProcessInfo.processInfo.arguments.contains("-skipNotificationPrompt") else { return }
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        guard status == .notDetermined else { return }
        if await requestNotificationPermission(includeCriticalAlerts: true) {
            settings.alertNotificationsEnabled = true
            settings.criticalAlertsEnabled = await criticalAlertsAuthorized()
        }
    }

    func requestNotificationPermission(includeCriticalAlerts: Bool = false) async -> Bool {
        let center = UNUserNotificationCenter.current()
        do {
            return try await center.requestAuthorization(
                options: Self.notificationAuthorizationOptions(includeCriticalAlerts: includeCriticalAlerts)
            )
        } catch {
            return false
        }
    }

    func requestCriticalAlertPermission() async -> Bool {
        let center = UNUserNotificationCenter.current()
        do {
            _ = try await center.requestAuthorization(
                options: Self.notificationAuthorizationOptions(includeCriticalAlerts: true)
            )
            return await criticalAlertsAuthorized()
        } catch {
            return false
        }
    }

    func criticalAlertsAuthorized() async -> Bool {
        let notificationSettings = await UNUserNotificationCenter.current().notificationSettings()
        return notificationSettings.criticalAlertSetting == .enabled
    }
}

struct RadioAutoTunePlaybackOwnership: Equatable {
    let generation: Int
    let alertID: String
    let locationID: UUID

    func ownsPlayback(generation currentGeneration: Int) -> Bool {
        generation == currentGeneration
    }
}
