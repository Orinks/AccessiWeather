import SwiftUI

struct SettingsView: View {
    @Environment(\.openURL) private var openURL
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var settings: SettingsStore

    @State private var pirateWeatherKey = KeychainStore.read(.pirateWeather)
    @State private var airNowKey = KeychainStore.read(.airNow)
    @State private var avwxKey = KeychainStore.read(.avwx)
    @State private var openRouterKey = KeychainStore.read(.openRouter)
    @State private var notificationPermissionDenied = false
    @State private var criticalAlertPermissionDenied = false
    @State private var isShowingSoundEvents = false

    private var appVersion: String {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0"
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "0"
        return "\(version) (\(build))"
    }

    var body: some View {
        NavigationStack {
            Form {
                unitsSection
                forecastSection
                displaySection
                alertsSection
                eventNotificationsSection
                soundsSection
                aiSection
                dataSourcesSection
                aboutSection
            }
            .navigationTitle("Settings")
            .navigationDestination(isPresented: $isShowingSoundEvents) {
                SoundEventsView()
            }
            .onChange(of: settings.weatherSource) { _, _ in
                Task { await model.refresh(force: true) }
            }
            .alert("Notifications Are Off", isPresented: $notificationPermissionDenied) {
                Button("OK", role: .cancel) {}
            } message: {
                Text("Allow notifications for AccessiWeather in the Settings app to be told about new weather alerts.")
            }
            .alert("Critical Alerts Are Off", isPresented: $criticalAlertPermissionDenied) {
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openSettingsURLString) {
                        openURL(url)
                    }
                }
                Button("OK", role: .cancel) {}
            } message: {
                Text("Allow Critical Alerts for AccessiWeather in the Settings app so Extreme and Severe warnings can bypass Mute and Focus.")
            }
        }
    }

    private var unitsSection: some View {
        Section {
            Picker("Temperature", selection: $settings.temperatureUnit) {
                ForEach(TemperatureUnit.allCases) { unit in
                    Text(unit.title).tag(unit)
                }
            }
            Picker("Wind speed", selection: $settings.windSpeedUnit) {
                ForEach(WindSpeedUnit.allCases) { unit in
                    Text(unit.title).tag(unit)
                }
            }
        } header: {
            SectionHeader("Units")
        }
    }

    private var forecastSection: some View {
        Section {
            Stepper(value: $settings.hourlyForecastHours, in: 1...48) {
                LabeledContent("Hourly forecast hours", value: "\(settings.hourlyForecastHours)")
            }
            .accessibilityValue("\(settings.hourlyForecastHours) hours")
            Stepper(value: $settings.dailyForecastDays, in: 1...14) {
                LabeledContent("Daily forecast days", value: "\(settings.dailyForecastDays)")
            }
            .accessibilityValue("\(settings.dailyForecastDays) days")
            Toggle("24-hour time", isOn: $settings.use24HourTime)
        } header: {
            SectionHeader("Forecast")
        }
    }

    private var displaySection: some View {
        Section {
            Toggle("Show dewpoint", isOn: $settings.showDewpoint)
            Toggle("Show pressure", isOn: $settings.showPressure)
            Toggle("Show visibility", isOn: $settings.showVisibility)
            Toggle("Show UV index", isOn: $settings.showUVIndex)
            Toggle("Show air quality", isOn: $settings.showAirQuality)
            Toggle("Round values to whole numbers", isOn: $settings.roundValues)
        } header: {
            SectionHeader("Display")
        }
    }

    private var alertsSection: some View {
        Section {
            Toggle("Notify me about new alerts", isOn: $settings.alertNotificationsEnabled)
                .onChange(of: settings.alertNotificationsEnabled) { _, enabled in
                    guard enabled else {
                        Task { await model.syncPush() }
                        return
                    }
                    Task {
                        let granted = await model.requestNotificationPermission(
                            includeCriticalAlerts: settings.criticalAlertsEnabled
                        )
                        if !granted {
                            settings.alertNotificationsEnabled = false
                            notificationPermissionDenied = true
                        } else if settings.criticalAlertsEnabled, !(await model.criticalAlertsAuthorized()) {
                            settings.criticalAlertsEnabled = false
                        }
                        await model.syncPush()
                    }
                }
            Group {
                Toggle("Critical alerts for Extreme and Severe warnings", isOn: criticalAlertsToggle)
                    .accessibilityHint("Plays Extreme and Severe alert notifications even when muted or in Do Not Disturb")
                Picker("Notify for", selection: $settings.alertsForAllLocations) {
                    Text("All saved locations").tag(true)
                    Text("Selected location only").tag(false)
                }
                Toggle("Extreme alerts", isOn: $settings.notifyExtreme)
                Toggle("Severe alerts", isOn: $settings.notifySevere)
                Toggle("Moderate alerts", isOn: $settings.notifyModerate)
                Toggle("Minor alerts", isOn: $settings.notifyMinor)
                Toggle("Alerts with unknown severity", isOn: $settings.notifyUnknown)
            }
            .disabled(!settings.alertNotificationsEnabled)
            .onChange(of: alertPushSettingsKey) { _, _ in
                Task { await model.syncPush() }
            }
            Stepper(value: $settings.updateIntervalMinutes, in: 5...120, step: 5) {
                LabeledContent("Check for updates every", value: "\(settings.updateIntervalMinutes) minutes")
            }
            .accessibilityValue("\(settings.updateIntervalMinutes) minutes")
            Toggle("Tune NOAA Weather Radio for new warnings", isOn: $settings.radioAutoTuneEnabled)
            Stepper(
                "Stop weather radio after \(settings.radioAutoTuneDurationMinutes) minutes",
                value: $settings.radioAutoTuneDurationMinutes,
                in: 1...60
            )
            .disabled(!settings.radioAutoTuneEnabled)
        } header: {
            SectionHeader("Alerts")
        } footer: {
            Text("Alerts for the locations chosen in Notify for are checked on this schedule while AccessiWeather is open. In the background, iOS decides when to check, usually every 15 to 60 minutes; it won't check after you close the app from the app switcher or when Background App Refresh is off. Critical alerts bypass Mute and Focus for Extreme and Severe warnings when enabled here and in iOS Settings. Notifications play the selected sound pack's alert cue when Sounds are on.")
        }
    }

    private var eventNotificationsSection: some View {
        Section {
            Toggle("Area Forecast Discussion updates", isOn: notificationToggle($settings.notifyDiscussionUpdates))
            Toggle("Hazardous Weather Outlook updates", isOn: notificationToggle($settings.notifyHazardousWeatherOutlook))
            Toggle("New Special Weather Statements", isOn: notificationToggle($settings.notifySpecialWeatherStatements))
            Toggle("SPC Mesoscale Discussions (MCD)", isOn: notificationToggle($settings.notifySpcMcd))
            Toggle("WPC Mesoscale Precipitation Discussions (MPD)", isOn: notificationToggle($settings.notifyWpcMpd))
            Toggle("SPC Convective Outlook upgrades", isOn: notificationToggle($settings.notifySpcOutlookUpgrade))
            Toggle("WPC Excessive Rainfall Outlook upgrades", isOn: notificationToggle($settings.notifyWpcEroUpgrade))
            Toggle("Precipitation starting soon", isOn: notificationToggle($settings.notifyPrecipitationStart))
            Toggle("Precipitation stopping soon", isOn: notificationToggle($settings.notifyPrecipitationStop))
        } header: {
            SectionHeader("Event Notifications")
        } footer: {
            Text("Event notifications are for the selected location. Forecast products come from the National Weather Service for US locations. Precipitation starting or stopping within the next 10 minutes needs a Pirate Weather API key.")
        }
    }

    private var alertPushSettingsKey: [Bool] {
        [
            settings.alertsForAllLocations,
            settings.notifyExtreme,
            settings.notifySevere,
            settings.notifyModerate,
            settings.notifyMinor,
            settings.notifyUnknown,
        ]
    }

    /// A toggle binding that asks for Critical Alerts permission when switched on.
    private var criticalAlertsToggle: Binding<Bool> {
        Binding(
            get: { settings.criticalAlertsEnabled },
            set: { enabled in
                settings.criticalAlertsEnabled = enabled
                guard enabled else {
                    Task { await model.syncPush() }
                    return
                }
                Task {
                    let granted = await model.requestCriticalAlertPermission()
                    if !granted {
                        settings.criticalAlertsEnabled = false
                        criticalAlertPermissionDenied = true
                    }
                    await model.syncPush()
                }
            }
        )
    }

    /// A toggle binding that asks for notification permission when switched on.
    private func notificationToggle(_ binding: Binding<Bool>) -> Binding<Bool> {
        Binding(
            get: { binding.wrappedValue },
            set: { enabled in
                binding.wrappedValue = enabled
                guard enabled else {
                    Task { await model.syncPush() }
                    return
                }
                Task {
                    if !(await model.requestNotificationPermission()) {
                        binding.wrappedValue = false
                        notificationPermissionDenied = true
                    }
                    await model.syncPush()
                }
            }
        )
    }

    private var soundsSection: some View {
        Section {
            Toggle("Play sounds", isOn: Binding(
                get: { settings.soundEnabled },
                set: { enabled in
                    settings.soundEnabled = enabled
                    model.sounds.installNotificationSounds()
                }
            ))
            Button {
                isShowingSoundEvents = true
            } label: {
                HStack {
                    Text("Muted events")
                    Spacer()
                    Text("\(settings.mutedSoundEvents.count)")
                        .foregroundStyle(.secondary)
                }
            }
            .accessibilityLabel("Muted events")
            .accessibilityValue("\(settings.mutedSoundEvents.count)")
            .accessibilityHint("Choose which events play a sound")
            .disabled(!settings.soundEnabled)
            ForEach(model.sounds.packs) { pack in
                soundPackRow(pack)
            }
        } header: {
            SectionHeader("Sounds")
        } footer: {
            Text("Sounds mix with VoiceOver and follow the silent switch. Notification sounds come from the selected pack; iOS only allows notification clips shorter than 30 seconds.")
        }
    }

    private func soundPackRow(_ pack: SoundPack) -> some View {
        let isSelected = settings.soundPackID == pack.id
        return HStack {
            Button {
                settings.soundPackID = pack.id
                model.sounds.installNotificationSounds()
            } label: {
                HStack {
                    VStack(alignment: .leading) {
                        Text(pack.name)
                        if !pack.description.isEmpty {
                            Text(pack.description)
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer()
                    if isSelected {
                        Image(systemName: "checkmark")
                            .accessibilityHidden(true)
                    }
                }
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(pack.name) sound pack")
            .accessibilityValue(isSelected ? "Selected" : "")
            .accessibilityHint("Uses this pack for app sounds and alert notifications")
            .accessibilityAddTraits(isSelected ? [.isSelected] : [])
            Button {
                model.sounds.preview(pack)
            } label: {
                Image(systemName: "play.circle")
                    .imageScale(.large)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Preview \(pack.name)")
            .accessibilityHint("Plays this pack's alert sound")
        }
    }

    private var dataSourcesSection: some View {
        Section {
            Picker("Weather source", selection: $settings.weatherSource) {
                ForEach(WeatherSource.allCases) { source in
                    Text(source.displayName).tag(source)
                }
            }
            apiKeyField("Pirate Weather API key", text: $pirateWeatherKey, key: .pirateWeather)
            apiKeyField("AirNow API key", text: $airNowKey, key: .airNow)
            apiKeyField("AVWX API key", text: $avwxKey, key: .avwx)
        } header: {
            SectionHeader("Data Sources")
        } footer: {
            Text("Automatic combines the National Weather Service (United States only), Open-Meteo and, when you add a key, Pirate Weather, using the best available value from each. API keys are stored in the iOS Keychain. With an AirNow key, US air quality comes from EPA AirNow. With an AVWX key, airports outside the US get TAFs from AVWX.")
        }
    }

    private var aiSection: some View {
        Section {
            apiKeyField("OpenRouter API key", text: $openRouterKey, key: .openRouter)
            LabeledContent("Model") {
                TextField("openrouter/free", text: $settings.aiModel)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityLabel("Model")
                    .accessibilityHint("OpenRouter model identifier; defaults to openrouter/free")
            }
            Picker("Explanation length", selection: $settings.aiExplanationStyle) {
                ForEach(ExplanationStyle.allCases) { style in
                    Text(style.rawValue).tag(style)
                }
            }
        } header: {
            SectionHeader("AI")
        } footer: {
            Text("Get a free OpenRouter API key at openrouter.ai/keys.")
        }
    }

    private func apiKeyField(_ title: String, text: Binding<String>, key: KeychainStore.Key) -> some View {
        SecureField(title, text: text)
            .textContentType(.password)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .accessibilityLabel(title)
            .accessibilityHint("Stored securely in the Keychain")
            .onChange(of: text.wrappedValue) { _, newValue in
                KeychainStore.write(newValue, for: key)
                if key == .openRouter {
                    model.refreshKeyStatus()
                } else if key == .pirateWeather {
                    Task { await model.syncPush() }
                }
            }
    }

    private var aboutSection: some View {
        Section {
            LabeledContent("Version", value: appVersion)
            Link(destination: URL(string: "https://github.com/Orinks/AccessiWeather/blob/main/docs/user_manual.md")!) {
                Label("User Manual", systemImage: "book")
            }
            .accessibilityHint("Opens the user manual in Safari")
            Link(destination: URL(string: "https://github.com/Orinks/AccessiWeather")!) {
                Label("AccessiWeather on GitHub", systemImage: "link")
            }
            .accessibilityHint("Opens the project page in Safari")
            Link(destination: URL(string: "https://github.com/Orinks/AccessiWeather/issues/new")!) {
                Label("Report an Issue", systemImage: "exclamationmark.bubble")
            }
            .accessibilityHint("Opens a new GitHub issue in Safari")
        } header: {
            SectionHeader("About")
        } footer: {
            Text("Weather data from the National Weather Service and Open-Meteo. Geocoding by OpenStreetMap Nominatim.")
        }
    }
}
