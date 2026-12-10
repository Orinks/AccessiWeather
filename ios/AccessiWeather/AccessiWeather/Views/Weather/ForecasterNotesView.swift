import SwiftUI

enum ForecasterProductCategory: String, CaseIterable, Identifiable {
    case core = "Core Discussions"
    case summaries = "Local Summaries & Reports"
    case specialized = "Fire, Hydrology & Marine"

    var id: String { rawValue }
    var title: String { rawValue }

    var products: [ForecasterProduct] {
        ForecasterProduct.allCases.filter { $0.category == self }
    }
}

enum ForecasterProduct: String, CaseIterable, Identifiable {
    // Core Discussions
    case afd = "AFD"
    case hwo = "HWO"
    case sps = "SPS"

    // Local Summaries & Reports
    case now = "NOW"
    case rws = "RWS"
    case pns = "PNS"
    case lsr = "LSR"
    case cli = "CLI"

    // Fire, Hydrology & Marine
    case fwf = "FWF"
    case esf = "ESF"
    case srf = "SRF"
    case cwf = "CWF"
    case mws = "MWS"
    case hls = "HLS"
    case dgt = "DGT"

    var id: String { rawValue }

    var category: ForecasterProductCategory {
        switch self {
        case .afd, .hwo, .sps:
            return .core
        case .now, .rws, .pns, .lsr, .cli:
            return .summaries
        case .fwf, .esf, .srf, .cwf, .mws, .hls, .dgt:
            return .specialized
        }
    }

    var fullName: String {
        switch self {
        case .afd: return "Area Forecast Discussion"
        case .hwo: return "Hazardous Weather Outlook"
        case .sps: return "Special Weather Statement"
        case .now: return "Short Term Forecast"
        case .rws: return "Regional Weather Summary"
        case .pns: return "Public Information Statement"
        case .lsr: return "Local Storm Report"
        case .cli: return "Daily Climate Report"
        case .fwf: return "Fire Weather Forecast"
        case .esf: return "Hydrologic Outlook"
        case .srf: return "Surf Zone Forecast"
        case .cwf: return "Coastal Waters Forecast"
        case .mws: return "Marine Weather Statement"
        case .hls: return "Hurricane Local Statement"
        case .dgt: return "Drought Information Statement"
        }
    }
}

private struct ForecasterProductIdentity: Equatable {
    let productType: String
    let officeID: String
    let issuanceTime: Date?

    init(productType: String, officeID: String, issuanceTime: Date?) {
        self.productType = productType.uppercased()
        self.officeID = officeID.uppercased()
        self.issuanceTime = issuanceTime
    }
}

private struct WeatherReportIdentity: Equatable {
    let locationID: UUID
    let fetchedAt: Date
}

struct ForecasterNotesView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var settings: SettingsStore
    let location: SavedLocation?
    let openedFromNotification: Bool
    let onDismiss: (() -> Void)?

    @State private var resolvedOfficeID: String?
    @State private var selectedProduct: ForecasterProduct
    @State private var productResponse: NWSClient.ProductResponse?
    @State private var noProduct = false
    @State private var errorMessage: String?
    @State private var productSummary: String?
    @State private var summaryError: String?
    @State private var isLoading = true
    @State private var isSummarizing = false
    @State private var summaryCache: [String: String] = [:]

    init(
        officeID: String? = nil,
        location: SavedLocation? = nil,
        initialProduct: ForecasterProduct = .afd,
        openedFromNotification: Bool = false,
        onDismiss: (() -> Void)? = nil
    ) {
        self.location = location
        self.openedFromNotification = openedFromNotification
        self.onDismiss = onDismiss
        _resolvedOfficeID = State(initialValue: officeID)
        _selectedProduct = State(initialValue: initialProduct)
    }

    private var hasOpenRouterKey: Bool {
        !KeychainStore.read(.openRouter).isEmpty
    }

    private var currentExplanationIdentity: ForecasterProductIdentity? {
        guard let productResponse, let officeID = resolvedOfficeID else { return nil }
        return ForecasterProductIdentity(
            productType: selectedProduct.rawValue,
            officeID: officeID,
            issuanceTime: productResponse.issuanceTime
        )
    }

    var body: some View {
        List {
            Section {
                Picker("Discussion", selection: $selectedProduct) {
                    ForEach(ForecasterProductCategory.allCases) { category in
                        Section(category.title) {
                            ForEach(category.products) { product in
                                Text("\(product.fullName) (\(product.rawValue))")
                                    .accessibilityLabel(product.fullName)
                                    .tag(product)
                            }
                        }
                    }
                }
                .pickerStyle(.menu)
                .accessibilityLabel("Local Forecaster Product")
                NavigationLink {
                    NationalProductsView()
                } label: {
                    Label("National Center Discussions", systemImage: "map")
                }
                .accessibilityHint("Browse WPC, CPC, SPC, NHC, and OPC national forecast discussions")
            } header: {
                SectionHeader("Forecaster Product")
            }

            if isLoading {
                ProgressView("Loading \(selectedProduct.fullName)…")
                    .accessibilityElement(children: .combine)
            } else if let errorMessage {
                ContentUnavailableView(
                    "Product Unavailable",
                    systemImage: "exclamationmark.triangle",
                    description: Text(errorMessage)
                )
            } else if noProduct {
                Text(noProductMessage)
                    .accessibilityElement(children: .combine)
            } else if let productResponse {
                if let productSummary {
                    Section {
                        Text(productSummary)
                            .textSelection(.enabled)
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel(productSummary)
                    } header: {
                        SectionHeader("Plain Language Summary")
                    }
                }
                if hasOpenRouterKey {
                    Section {
                        if isSummarizing {
                            ProgressView("Preparing summary…")
                                .accessibilityElement(children: .combine)
                        } else if let summaryError {
                            Text(summaryError)
                                .foregroundStyle(.secondary)
                            Button("Try Again") { Task { await explain(product: productResponse) } }
                                .accessibilityHint("Requests a new plain-language product summary")
                        } else if productSummary == nil {
                            Button("Explain This Product") { Task { await explain(product: productResponse) } }
                                .accessibilityHint("Summarizes this National Weather Service product")
                        }
                    }
                }
                Section {
                    Text(productResponse.productText)
                        .font(.body.monospaced())
                        .textSelection(.enabled)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(productResponse.productText)
                } header: {
                    SectionHeader(selectedProduct.fullName)
                }
            }
        }
        .navigationTitle("Forecaster Notes")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let onDismiss {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Done", action: onDismiss)
                        .accessibilityHint("Closes Forecaster Notes")
                }
            }
        }
        .accessibilityAction(.escape) {
            onDismiss?()
        }
        .onAppear {
            if openedFromNotification {
                AccessibilityNotification.ScreenChanged(nil).post()
            }
        }
        .onChange(of: currentExplanationIdentity) { _, _ in
            productSummary = nil
            summaryError = nil
            isSummarizing = false
        }
        .task(id: selectedProduct) {
            isLoading = true
            productResponse = nil
            noProduct = false
            errorMessage = nil
            productSummary = nil
            summaryError = nil
            do {
                var activeOfficeID = resolvedOfficeID
                if activeOfficeID == nil, let location {
                    if model.report?.location.id == location.id, let reportOffice = model.report?.forecastOfficeID {
                        activeOfficeID = reportOffice
                    } else if location.isInUnitedStates {
                        activeOfficeID = try await model.weatherService.forecastOfficeID(for: location)
                    }
                    resolvedOfficeID = activeOfficeID
                }
                guard let activeOfficeID else {
                    noProduct = true
                    isLoading = false
                    return
                }
                if selectedProduct == .cli {
                    productResponse = try await model.weatherService.latestDailyClimateReport(
                        for: location ?? model.report?.location,
                        officeID: activeOfficeID
                    )
                } else {
                    productResponse = try await model.weatherService.latestProduct(
                        type: selectedProduct.rawValue,
                        officeID: activeOfficeID
                    )
                }
                noProduct = productResponse == nil
                if selectedProduct == .afd, productResponse != nil {
                    model.sounds.play(.discussionUpdate)
                    if let issuanceTime = productResponse?.issuanceTime {
                        model.recordDiscussionIssuance(
                            issuanceTime,
                            officeID: activeOfficeID,
                            locationName: location?.name ?? model.report?.location.name ?? activeOfficeID
                        )
                    }
                }
            } catch {
                model.sounds.play(.fetchError)
                errorMessage = error.localizedDescription
            }
            isLoading = false
        }
    }

    private var noProductMessage: String {
        if let officeID = resolvedOfficeID {
            return "No \(selectedProduct.fullName) is currently available from the \(officeID) office."
        }
        let place = location?.name ?? "this location"
        return "No \(selectedProduct.fullName) is available for \(place)."
    }

    @MainActor
    private func explain(product: NWSClient.ProductResponse) async {
        guard let officeID = resolvedOfficeID else { return }
        let identity = ForecasterProductIdentity(
            productType: selectedProduct.rawValue,
            officeID: officeID,
            issuanceTime: product.issuanceTime
        )
        guard currentExplanationIdentity == identity else { return }
        let key = KeychainStore.read(.openRouter)
        guard !key.isEmpty else {
            summaryError = "Add an OpenRouter API key in Settings > AI to explain this product."
            return
        }
        let modelName = settings.aiModel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "openrouter/free"
            : settings.aiModel
        let cacheKey = "\(identity.productType)|\(identity.officeID)|\(identity.issuanceTime?.timeIntervalSince1970 ?? 0)|\(product.id)|\(settings.aiExplanationStyle.rawValue)|\(modelName)|\(product.productText)"
        if let cached = summaryCache[cacheKey] {
            productSummary = cached
            summaryError = nil
            return
        }
        isSummarizing = true
        summaryError = nil
        defer {
            if currentExplanationIdentity == identity {
                isSummarizing = false
            }
        }
        do {
            let response = try await OpenRouterClient().complete(
                system: "\(WeatherExplainer.defaultSystemPrompt)\n\n\(settings.aiExplanationStyle.systemInstruction)",
                user: WeatherExplainer.textProductPrompt(
                    text: product.productText,
                    productType: selectedProduct.rawValue,
                    locationName: model.report?.location.name ?? "this location",
                    style: settings.aiExplanationStyle
                ),
                model: modelName,
                key: key
            )
            guard currentExplanationIdentity == identity else { return }
            let plainText = WeatherExplainer.stripMarkdown(response)
            productSummary = plainText
            summaryCache[cacheKey] = plainText
            AccessibilityNotification.Announcement("Explanation ready").post()
        } catch {
            guard currentExplanationIdentity == identity else { return }
            summaryError = error.localizedDescription
        }
    }
}

struct ExplainConditionsView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var settings: SettingsStore
    @State private var explanation: String?
    @State private var errorMessage: String?
    @State private var isLoading = false

    private var reportIdentity: WeatherReportIdentity? {
        guard let report = model.report else { return nil }
        return WeatherReportIdentity(locationID: report.location.id, fetchedAt: report.fetchedAt)
    }

    var body: some View {
        List {
            Section {
                if isLoading {
                    ProgressView("Preparing your explanation…")
                        .accessibilityElement(children: .combine)
                } else if let explanation {
                    Text(explanation)
                        .textSelection(.enabled)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(explanation)
                } else if let errorMessage {
                    Text(errorMessage)
                        .foregroundStyle(.secondary)
                    Button("Try Again") { Task { await explain() } }
                        .accessibilityHint("Requests a new weather explanation")
                } else {
                    Button("Explain") { Task { await explain() } }
                        .accessibilityHint("Requests a plain-language explanation of the current weather")
                }
            } header: {
                SectionHeader("Weather Explanation")
            }
        }
        .navigationTitle("Explain Conditions")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: reportIdentity) { _, _ in
            explanation = nil
            errorMessage = nil
            isLoading = false
        }
    }

    @MainActor
    private func explain() async {
        guard let report = model.report else {
            errorMessage = "Weather data is not available yet. Refresh and try again."
            return
        }
        let identity = WeatherReportIdentity(locationID: report.location.id, fetchedAt: report.fetchedAt)
        let key = KeychainStore.read(.openRouter)
        guard !key.isEmpty else {
            errorMessage = "Add an OpenRouter API key in Settings > AI to explain weather."
            return
        }
        let modelName = settings.aiModel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "openrouter/free"
            : settings.aiModel
        if let cached = WeatherExplanationCache.shared.value(
            locationID: report.location.id,
            fetchedAt: report.fetchedAt,
            style: settings.aiExplanationStyle,
            model: modelName,
            temperatureUnit: settings.temperatureUnit,
            windSpeedUnit: settings.windSpeedUnit
        ) {
            explanation = cached
            errorMessage = nil
            return
        }
        isLoading = true
        errorMessage = nil
        defer {
            if reportIdentity == identity {
                isLoading = false
            }
        }
        do {
            let formatter = WeatherFormatter(settings: settings, timeZone: report.timeZone)
            let messages = WeatherExplainer.messages(
                report: report,
                style: settings.aiExplanationStyle,
                formatter: formatter
            )
            let response = try await OpenRouterClient().complete(
                system: messages[0].content,
                user: messages[1].content,
                model: modelName,
                key: key
            )
            guard reportIdentity == identity else { return }
            let plainText = WeatherExplainer.stripMarkdown(response)
            explanation = plainText
            WeatherExplanationCache.shared.store(
                plainText,
                locationID: report.location.id,
                fetchedAt: report.fetchedAt,
                style: settings.aiExplanationStyle,
                model: modelName,
                temperatureUnit: settings.temperatureUnit,
                windSpeedUnit: settings.windSpeedUnit
            )
            AccessibilityNotification.Announcement("Explanation ready").post()
        } catch {
            guard reportIdentity == identity else { return }
            errorMessage = error.localizedDescription
        }
    }
}
