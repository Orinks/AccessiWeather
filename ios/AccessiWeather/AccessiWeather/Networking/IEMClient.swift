import Foundation

/// Parsed point-based SPC/WPC summary from IEM JSON endpoints, matching Rust `products::iem`.
struct IEMPointSummary: Equatable {
    let productID: String
    let center: String
    let title: String
    let text: String
    let issuedAt: Date?
    let expiresAt: Date?
    let isActive: Bool

    init(
        productID: String,
        center: String,
        title: String,
        text: String,
        issuedAt: Date?,
        expiresAt: Date? = nil,
        isActive: Bool
    ) {
        self.productID = productID
        self.center = center
        self.title = title
        self.text = text
        self.issuedAt = issuedAt
        self.expiresAt = expiresAt
        self.isActive = isActive
    }
}

/// National AFOS text products and point-based SPC/WPC summaries from the Iowa Environmental Mesonet,
/// as in Rust `products::iem`.
struct IEMClient {
    static let baseURL = "https://mesonet.agron.iastate.edu"
    private static let inactivePrefixes = [
        "No active ",
        "No matching ",
        "No structured data returned.",
    ]

    var http = HTTPClient.shared

    /// The latest issuance of an AFOS product (`retrieve.py?pil=…&fmt=text&limit=1&order=desc`).
    func latestText(pil: String) async throws -> String {
        let productID = pil.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        var components = URLComponents(string: "\(Self.baseURL)/cgi-bin/afos/retrieve.py")!
        components.queryItems = [
            URLQueryItem(name: "pil", value: productID),
            URLQueryItem(name: "fmt", value: "text"),
            URLQueryItem(name: "limit", value: "1"),
            URLQueryItem(name: "order", value: "desc"),
        ]
        let data = try await http.data(from: components.url!, serviceName: "IEM AFOS")
        return try Self.productText(String(decoding: data, as: UTF8.self), productID: productID)
    }

    /// Point-based SPC convective outlook summary (`spcoutlook.py`).
    func spcOutlook(
        latitude: Double,
        longitude: Double,
        day: Int = 1,
        maxItems: Int? = 3
    ) async throws -> IEMPointSummary {
        let clampedDay = min(max(day, 1), 8)
        let data = try await pointJSON(
            endpoint: "spcoutlook.py",
            queryItems: [
                URLQueryItem(name: "lat", value: Self.formatCoordinate(latitude)),
                URLQueryItem(name: "lon", value: Self.formatCoordinate(longitude)),
                URLQueryItem(name: "day", value: String(clampedDay)),
                URLQueryItem(name: "fmt", value: "json"),
                URLQueryItem(name: "current", value: "1"),
            ],
            serviceName: "IEM SPC outlook"
        )
        return try Self.parseSPCOutlook(data, day: clampedDay, maxItems: maxItems)
    }

    /// Point-based SPC mesoscale discussions (`spcmcd.py`).
    func spcMCDs(
        latitude: Double,
        longitude: Double,
        activeAt: Date = Date(),
        maxItems: Int? = 3
    ) async throws -> IEMPointSummary {
        let data = try await pointJSON(
            endpoint: "spcmcd.py",
            queryItems: Self.pointQueryItems(latitude: latitude, longitude: longitude),
            serviceName: "IEM SPC MCD"
        )
        return try Self.parseSPCMCDs(data, activeAt: activeAt, maxItems: maxItems)
    }

    /// Point-based SPC watches valid at `activeAt` (`spcwatch.py`).
    func spcWatches(
        latitude: Double,
        longitude: Double,
        activeAt: Date = Date(),
        maxItems: Int? = 3
    ) async throws -> IEMPointSummary {
        let data = try await pointJSON(
            endpoint: "spcwatch.py",
            queryItems: [
                URLQueryItem(name: "lat", value: Self.formatCoordinate(latitude)),
                URLQueryItem(name: "lon", value: Self.formatCoordinate(longitude)),
                URLQueryItem(name: "ts", value: Self.utcTimestampString(activeAt)),
            ],
            serviceName: "IEM SPC watches"
        )
        return try Self.parseSPCWatches(data, activeAt: activeAt, maxItems: maxItems)
    }

    /// Point-based WPC excessive rainfall outlook (`wpcoutlook.py`).
    func wpcOutlook(
        latitude: Double,
        longitude: Double,
        day: Int = 1,
        activeAt: Date = Date(),
        limit: Int = 1,
        maxItems: Int? = 3
    ) async throws -> IEMPointSummary {
        let clampedDay = min(max(day, 1), 8)
        let data = try await pointJSON(
            endpoint: "wpcoutlook.py",
            queryItems: [
                URLQueryItem(name: "lat", value: Self.formatCoordinate(latitude)),
                URLQueryItem(name: "lon", value: Self.formatCoordinate(longitude)),
                URLQueryItem(name: "day", value: String(clampedDay)),
                URLQueryItem(name: "fmt", value: "json"),
                URLQueryItem(name: "last", value: String(max(limit, 1))),
                URLQueryItem(name: "time", value: "current"),
            ],
            serviceName: "IEM WPC outlook"
        )
        return try Self.parseWPCOutlook(data, day: clampedDay, activeAt: activeAt, maxItems: maxItems)
    }

    /// Point-based WPC mesoscale precipitation discussions (`wpcmpd.py`).
    func wpcMPDs(
        latitude: Double,
        longitude: Double,
        activeAt: Date = Date(),
        maxItems: Int? = 3
    ) async throws -> IEMPointSummary {
        let data = try await pointJSON(
            endpoint: "wpcmpd.py",
            queryItems: Self.pointQueryItems(latitude: latitude, longitude: longitude),
            serviceName: "IEM WPC MPD"
        )
        return try Self.parseWPCMPDs(data, activeAt: activeAt, maxItems: maxItems)
    }

    private func pointJSON(
        endpoint: String,
        queryItems: [URLQueryItem],
        serviceName: String
    ) async throws -> Data {
        var components = URLComponents(string: "\(Self.baseURL)/json/\(endpoint)")!
        components.queryItems = queryItems
        return try await http.data(from: components.url!, accept: "application/json", serviceName: serviceName)
    }

    private static func pointQueryItems(latitude: Double, longitude: Double) -> [URLQueryItem] {
        [
            URLQueryItem(name: "lat", value: formatCoordinate(latitude)),
            URLQueryItem(name: "lon", value: formatCoordinate(longitude)),
            URLQueryItem(name: "fmt", value: "json"),
        ]
    }

    private static func formatCoordinate(_ value: Double) -> String {
        String(format: "%.4f", locale: Locale(identifier: "en_US_POSIX"), value)
    }

    private static func utcTimestampString(_ date: Date) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyyMMddHHmm"
        return formatter.string(from: date)
    }

    // MARK: - Point-based JSON parsers (matching Rust `products::iem`)

    static func isActiveSummary(_ text: String) -> Bool {
        let lines = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty && !$0.hasPrefix("Generated:") }
        return !lines.contains { line in
            inactivePrefixes.contains { line.hasPrefix($0) }
        }
    }

    static func parseSPCOutlook(_ data: Data, day: Int = 1, maxItems: Int? = 3) throws -> IEMPointSummary {
        let object = try JSONSerialization.jsonObject(with: data)
        let title = "SPC Day \(day) Convective Outlook"
        let (lines, expiresAt) = summaryLines(
            title: title,
            payload: object,
            itemKeys: ["outlooks", "outlook", "features"],
            activeAt: nil,
            startKeys: [],
            endKeys: ["utc_expire", "expire", "expires", "valid_end"],
            maxItems: maxItems
        )
        let text = lines.joined(separator: "\n")
        return IEMPointSummary(
            productID: "SPC_OUTLOOK_DAY\(day)",
            center: "SPC",
            title: title,
            text: text,
            issuedAt: generatedAt(object),
            expiresAt: expiresAt,
            isActive: isActiveSummary(text)
        )
    }

    static func parseSPCMCDs(_ data: Data, activeAt: Date = Date(), maxItems: Int? = 3) throws -> IEMPointSummary {
        let object = try JSONSerialization.jsonObject(with: data)
        let title = "SPC Mesoscale Discussions"
        let (lines, expiresAt) = summaryLines(
            title: title,
            payload: object,
            itemKeys: ["mcds", "features"],
            activeAt: activeAt,
            startKeys: ["utc_issue", "product_issue", "issue", "valid"],
            endKeys: ["utc_expire", "product_expire", "expire", "expires"],
            maxItems: maxItems
        )
        let text = lines.joined(separator: "\n")
        return IEMPointSummary(
            productID: "SPC_MCD",
            center: "SPC",
            title: title,
            text: text,
            issuedAt: generatedAt(object),
            expiresAt: expiresAt,
            isActive: isActiveSummary(text)
        )
    }

    static func parseSPCWatches(_ data: Data, activeAt: Date = Date(), maxItems: Int? = 3) throws -> IEMPointSummary {
        let object = try JSONSerialization.jsonObject(with: data)
        let title = "SPC Watches"
        guard let payload = object as? [String: Any] else {
            let text = [title, "", "No structured data returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "SPC_WATCHES", center: "SPC", title: title, text: text, issuedAt: nil, isActive: false)
        }
        guard let rawFeatures = payload["features"] as? [Any], !rawFeatures.isEmpty else {
            let text = [title, "", "No matching watches were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "SPC_WATCHES", center: "SPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        let filtered = activeItems(
            rawFeatures,
            validAt: activeAt,
            startKeys: ["issue", "utc_issue", "product_issue", "valid"],
            endKeys: ["expire", "utc_expire", "product_expire", "expires"]
        )
        guard !filtered.isEmpty else {
            let text = [title, "", "No active watches were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "SPC_WATCHES", center: "SPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        var lines = [title, ""]
        let (visible, omitted) = limitedItems(filtered, maxItems: maxItems)
        for (index, feature) in visible.enumerated() {
            guard let dict = feature as? [String: Any],
                  let props = dict["properties"] as? [String: Any] else { continue }
            lines.append("Watch \(index + 1):")
            appendFields(&lines, item: props, fields: [
                ("SEL", "sel"),
                ("Type", "type"),
                ("Number", "number"),
                ("Issued", "issue"),
                ("Expires", "expire"),
                ("PDS", "is_pds"),
                ("Max hail size", "max_hail_size"),
                ("Max wind gust knots", "max_wind_gust_knots"),
            ])
            lines.append("")
        }
        appendOmittedCount(&lines, omitted: omitted)
        let text = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return IEMPointSummary(
            productID: "SPC_WATCHES",
            center: "SPC",
            title: title,
            text: text,
            issuedAt: generatedAt(object),
            expiresAt: earliestExpirationDate(in: filtered, endKeys: ["expire", "utc_expire", "product_expire", "expires"]),
            isActive: isActiveSummary(text)
        )
    }

    static func parseWPCOutlook(
        _ data: Data,
        day: Int = 1,
        activeAt: Date = Date(),
        maxItems: Int? = 3
    ) throws -> IEMPointSummary {
        let object = try JSONSerialization.jsonObject(with: data)
        let title = "WPC Day \(day) Excessive Rainfall Outlook"
        guard let payload = object as? [String: Any] else {
            let text = [title, "", "No structured data returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_ERO_DAY\(day)", center: "WPC", title: title, text: text, issuedAt: nil, isActive: false)
        }
        var lines = [title, ""]
        appendGeneratedLines(&lines, payload: payload)
        let rawOutlooks = payloadItems(payload, itemKeys: ["outlooks", "outlook"])
        guard !rawOutlooks.isEmpty else {
            let text = [title, "", "No matching outlooks were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_ERO_DAY\(day)", center: "WPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        let filtered = activeItems(
            rawOutlooks,
            validAt: activeAt,
            startKeys: ["utc_issue", "issue", "valid", "valid_begin"],
            endKeys: ["utc_expire", "expire", "expires", "valid_end"]
        )
        guard !filtered.isEmpty else {
            let text = [title, "", "No active outlooks were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_ERO_DAY\(day)", center: "WPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        let (visible, omitted) = limitedItems(filtered, maxItems: maxItems)
        for (index, item) in visible.enumerated() {
            guard let outlook = item as? [String: Any] else { continue }
            lines.append("Outlook \(index + 1):")
            appendFields(&lines, item: outlook, fields: [
                ("Day", "day"),
                ("Category", "category"),
                ("Threshold", "threshold"),
                ("Product issued", "utc_product_issue"),
                ("Valid begins", "utc_issue"),
                ("Valid expires", "utc_expire"),
            ])
            lines.append("")
        }
        appendOmittedCount(&lines, omitted: omitted)
        let text = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return IEMPointSummary(
            productID: "WPC_ERO_DAY\(day)",
            center: "WPC",
            title: title,
            text: text,
            issuedAt: generatedAt(object),
            expiresAt: earliestExpirationDate(in: filtered, endKeys: ["utc_expire", "expire", "expires", "valid_end"]),
            isActive: isActiveSummary(text)
        )
    }

    static func parseWPCMPDs(_ data: Data, activeAt: Date = Date(), maxItems: Int? = 3) throws -> IEMPointSummary {
        let object = try JSONSerialization.jsonObject(with: data)
        let title = "WPC Mesoscale Precipitation Discussions"
        guard let payload = object as? [String: Any] else {
            let text = [title, "", "No structured data returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_MPD", center: "WPC", title: title, text: text, issuedAt: nil, isActive: false)
        }
        guard let rawMPDs = payload["mpds"] as? [Any], !rawMPDs.isEmpty else {
            let text = [title, "", "No matching discussions were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_MPD", center: "WPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        let filtered = activeItems(
            rawMPDs,
            validAt: activeAt,
            startKeys: ["utc_issue", "issue", "product_issue"],
            endKeys: ["utc_expire", "expire", "product_expire", "expires"]
        )
        guard !filtered.isEmpty else {
            let text = [title, "", "No active discussions were returned."].joined(separator: "\n")
            return IEMPointSummary(productID: "WPC_MPD", center: "WPC", title: title, text: text, issuedAt: generatedAt(object), isActive: false)
        }
        var lines = [title, ""]
        let (visible, omitted) = limitedItems(filtered, maxItems: maxItems)
        for (index, item) in visible.enumerated() {
            guard let mpd = item as? [String: Any] else { continue }
            lines.append("Discussion \(index + 1):")
            appendFields(&lines, item: mpd, fields: [
                ("Number", "product_num"),
                ("Product ID", "product_id"),
                ("Issued", "utc_issue"),
                ("Expires", "utc_expire"),
                ("Concerning", "concerning"),
                ("Link", "product_href"),
            ])
            lines.append("")
        }
        appendOmittedCount(&lines, omitted: omitted)
        let text = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return IEMPointSummary(
            productID: "WPC_MPD",
            center: "WPC",
            title: title,
            text: text,
            issuedAt: generatedAt(object),
            expiresAt: earliestExpirationDate(in: filtered, endKeys: ["utc_expire", "expire", "product_expire", "expires"]),
            isActive: isActiveSummary(text)
        )
    }

    private static func summaryLines(
        title: String,
        payload object: Any,
        itemKeys: [String],
        activeAt: Date?,
        startKeys: [String],
        endKeys: [String],
        maxItems: Int?
    ) -> ([String], Date?) {
        guard let payload = object as? [String: Any] else {
            return ([title, "", "No structured data returned."], nil)
        }
        var lines = [title, ""]
        appendGeneratedLines(&lines, payload: payload)
        var items = payloadItems(payload, itemKeys: itemKeys)
        let filtersActive = !(startKeys.isEmpty && endKeys.isEmpty)
        if let activeAt, filtersActive {
            items = activeItems(items, validAt: activeAt, startKeys: startKeys, endKeys: endKeys)
        }
        guard !items.isEmpty else {
            lines.append(
                activeAt != nil && filtersActive
                    ? "No active point-based products were returned for this location."
                    : "No matching point-based products were returned for this location."
            )
            return (lines, nil)
        }
        let expiresAt = earliestExpirationDate(in: items, endKeys: endKeys)
        let (visible, omitted) = limitedItems(items, maxItems: maxItems)
        for (index, rawItem) in visible.enumerated() {
            guard let item = itemData(rawItem) else { continue }
            lines.append("Product \(index + 1):")
            appendFirstAvailableFields(&lines, item: item, fields: [
                ("Number", ["product_num", "mdnum"]),
                ("Product ID", ["product_id"]),
                ("Category", ["category"]),
                ("Threshold", ["threshold"]),
                ("Product issued", ["utc_product_issue", "product_issue"]),
                ("Valid", ["utc_issue", "valid", "issue"]),
                ("Expires", ["utc_expire", "expire", "product_expire", "expires"]),
                ("Concerning", ["concerning"]),
                ("Watch probability", ["watch_confidence", "watch_prob"]),
                ("Link", ["spcurl", "product_href"]),
            ])
            lines.append("")
        }
        appendOmittedCount(&lines, omitted: omitted)
        return (lines, expiresAt)
    }

    private static func earliestExpirationDate(in items: [Any], endKeys: [String]) -> Date? {
        guard !endKeys.isEmpty else { return nil }
        return items.compactMap { rawItem -> Date? in
            guard let data = itemData(rawItem) else { return nil }
            return itemDate(data, keys: endKeys)
        }.min()
    }

    private static func payloadItems(_ payload: [String: Any], itemKeys: [String]) -> [Any] {
        for key in itemKeys {
            if let array = payload[key] as? [Any] {
                return array
            }
            if let dict = payload[key] as? [String: Any], !dict.isEmpty {
                return [dict]
            }
        }
        return []
    }

    private static func itemData(_ rawItem: Any) -> [String: Any]? {
        guard let dict = rawItem as? [String: Any] else { return nil }
        if let properties = dict["properties"] as? [String: Any] {
            return properties
        }
        return dict
    }

    private static func activeItems(
        _ items: [Any],
        validAt: Date,
        startKeys: [String],
        endKeys: [String]
    ) -> [Any] {
        items.filter { rawItem in
            guard let data = itemData(rawItem) else { return true }
            let starts = itemDate(data, keys: startKeys)
            let ends = itemDate(data, keys: endKeys)
            if let starts, starts > validAt { return false }
            if let ends, ends <= validAt { return false }
            return true
        }
    }

    private static func itemDate(_ dict: [String: Any], keys: [String]) -> Date? {
        for key in keys {
            if let date = parseDate(dict[key]) {
                return date
            }
        }
        return nil
    }

    private static func generatedAt(_ object: Any) -> Date? {
        guard let payload = object as? [String: Any] else { return nil }
        return parseDate(payload["generated_at"]) ?? parseDate(payload["generated"])
    }

    private static func parseDate(_ raw: Any?) -> Date? {
        guard let text = (raw as? String)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !text.isEmpty else { return nil }
        let isoFractional = ISO8601DateFormatter()
        isoFractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = isoFractional.date(from: text) { return date }

        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]
        if let date = iso.date(from: text) { return date }

        // Naive ISO strings (no timezone suffix) are treated as UTC, matching Rust `py::parse_iso_utc`.
        let naiveFormats = [
            "yyyy-MM-dd'T'HH:mm:ss.SSSSSS",
            "yyyy-MM-dd'T'HH:mm:ss",
            "yyyy-MM-dd HH:mm:ss",
            "yyyy-MM-dd'T'HH:mm",
        ]
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        for format in naiveFormats {
            formatter.dateFormat = format
            if let date = formatter.date(from: text) { return date }
        }
        return nil
    }

    private static func limitedItems(_ items: [Any], maxItems: Int?) -> ([Any], Int) {
        if let maxItems, maxItems > 0, items.count > maxItems {
            return (Array(items.prefix(maxItems)), items.count - maxItems)
        }
        return (items, 0)
    }

    private static func appendOmittedCount(_ lines: inout [String], omitted: Int) {
        if omitted > 0 {
            lines.append("\(omitted) older matches omitted.")
        }
    }

    private static func appendGeneratedLines(_ lines: inout [String], payload: [String: Any]) {
        if let generated = stringValue(payload["generated_at"]) ?? stringValue(payload["generated"]) {
            lines.append("Generated: \(generated)")
            lines.append("")
        }
    }

    private static func appendFields(_ lines: inout [String], item: [String: Any], fields: [(String, String)]) {
        for (label, key) in fields {
            if let value = stringValue(item[key]) {
                lines.append("\(label): \(value)")
            }
        }
    }

    private static func appendFirstAvailableFields(
        _ lines: inout [String],
        item: [String: Any],
        fields: [(String, [String])]
    ) {
        for (label, keys) in fields {
            for key in keys {
                if let value = stringValue(item[key]) {
                    lines.append("\(label): \(value)")
                    break
                }
            }
        }
    }

    private static func stringValue(_ raw: Any?) -> String? {
        guard let raw, !(raw is NSNull) else { return nil }
        if let text = raw as? String {
            return text.isEmpty ? nil : text
        }
        if let number = raw as? NSNumber {
            if CFGetTypeID(number) == CFBooleanGetTypeID() {
                return number.boolValue ? "Yes" : "No"
            }
            return number.stringValue
        }
        return String(describing: raw)
    }

    /// `clean_iem_text` plus the empty and in-body `ERROR:` checks from Rust `afos_text`.
    static func productText(_ body: String, productID: String) throws -> String {
        let kept = String(String.UnicodeScalarView(body.unicodeScalars.filter {
            $0 == "\n" || $0 == "\r" || $0 == "\t" || $0.value >= 32
        }))
        let text = kept.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else {
            throw WeatherError.unsupported("IEM AFOS returned no text for \(productID)")
        }
        let firstLine = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty } ?? ""
        if firstLine.uppercased().hasPrefix("ERROR:") {
            throw WeatherError.unsupported(firstLine)
        }
        return text
    }
}

/// Grouping for national center discussions, matching NWS issuing centers.
enum NationalProductCenter: String, CaseIterable, Identifiable {
    case wpc = "Weather Prediction Center (WPC)"
    case cpc = "Climate Prediction Center (CPC)"
    case spc = "Storm Prediction Center (SPC)"
    case nhc = "National Hurricane Center (NHC)"
    case opc = "Ocean Prediction Center (OPC)"
    case nwc = "National Water Center (NWC)"

    var id: String { rawValue }
    var title: String { rawValue }

    var products: [NationalProduct] {
        NationalProduct.allCases.filter { $0.center == self }
    }

    func products(includeOffSeason: Bool, on date: Date = Date()) -> [NationalProduct] {
        products.filter { includeOffSeason || $0.isInSeason(on: date) }
    }
}

/// `NATIONAL_TABS`, in the desktop National Products dialog's order.
enum NationalProduct: String, CaseIterable, Identifiable {
    // Weather Prediction Center (WPC)
    case wpcShortRange = "PMDSPD"
    case wpcMediumRange = "PMDEPD"
    case wpcExtended = "PMDET4"
    case wpcQPF = "QPFPFD"
    case wpcExcessiveRainfall = "QPFERD"
    case wpcHeavySnow = "QPFHSD"
    case wpcMesoscalePrecip = "FFGMPD"
    case wpcCaribbean = "PMDCA"
    case wpcSouthAmerica = "PMDSA"

    // Climate Prediction Center (CPC)
    case cpcOutlook = "PMDMRD"
    case cpcHazards = "PMDTHR"
    case cpc30Day = "PMD30D"
    case cpc90Day = "PMD90D"

    // Storm Prediction Center (SPC)
    case spcDay1 = "SWODY1"
    case spcDay2 = "SWODY2"
    case spcDay3 = "SWODY3"
    case spcDay4To8 = "SWOD48"
    case spcMesoscale = "SWOMCD"
    case spcPublicSevere = "PWOSPC"
    case spcFireDay1 = "FWDDY1"
    case spcFireDay2 = "FWDDY2"
    case spcFireDay3To8 = "FWDD38"

    // National Hurricane Center (NHC)
    case nhcAtlantic = "TWOAT"
    case nhcEastPacific = "TWOEP"
    case nhcCentralPacific = "TWOCP"
    case nhcAtlanticDiscussion = "TWDAT"
    case nhcEastPacificDiscussion = "TWDEP"

    // Ocean Prediction Center (OPC)
    case opcAtlanticHighSeas = "HSFAT1"
    case opcPacificHighSeas = "HSFEP1"

    // National Water Center (NWC)
    case nwcAreaHydrologic = "AHDNWC"

    var id: String { rawValue }

    /// Matches desktop's `is_product_in_season`:
    /// - Atlantic & Central Pacific Tropical Weather Outlooks (`TWOAT`, `TWOCP`): June 1–November 30 (UTC)
    /// - East Pacific Tropical Weather Outlook (`TWOEP`): May 15–November 30 (UTC)
    /// - WPC Heavy Snow & Icing (`QPFHSD`): September 15–May 15 (UTC)
    /// - Tropical Weather Discussions (`TWDAT`, `TWDEP`) and all other products run year-round.
    func isInSeason(on date: Date = Date()) -> Bool {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let month = calendar.component(.month, from: date)
        let day = calendar.component(.day, from: date)
        switch self {
        case .nhcAtlantic, .nhcCentralPacific:
            return (6...11).contains(month)
        case .nhcEastPacific:
            return (month == 5 && day >= 15) || (6...11).contains(month)
        case .wpcHeavySnow:
            return (month == 9 && day >= 15) || month >= 10 || month <= 4 || (month == 5 && day <= 15)
        default:
            return true
        }
    }

    var center: NationalProductCenter {
        switch self {
        case .wpcShortRange, .wpcMediumRange, .wpcExtended,
             .wpcQPF, .wpcExcessiveRainfall, .wpcHeavySnow, .wpcMesoscalePrecip,
             .wpcCaribbean, .wpcSouthAmerica:
            return .wpc
        case .cpcOutlook, .cpcHazards, .cpc30Day, .cpc90Day:
            return .cpc
        case .spcDay1, .spcDay2, .spcDay3, .spcDay4To8, .spcMesoscale,
             .spcPublicSevere, .spcFireDay1, .spcFireDay2, .spcFireDay3To8:
            return .spc
        case .nhcAtlantic, .nhcEastPacific, .nhcCentralPacific,
             .nhcAtlanticDiscussion, .nhcEastPacificDiscussion:
            return .nhc
        case .opcAtlanticHighSeas, .opcPacificHighSeas:
            return .opc
        case .nwcAreaHydrologic:
            return .nwc
        }
    }

    var label: String {
        switch self {
        case .wpcShortRange: return "WPC Short Range"
        case .wpcMediumRange: return "WPC Medium Range"
        case .wpcExtended: return "WPC Extended"
        case .wpcQPF: return "WPC QPF Discussion"
        case .wpcExcessiveRainfall: return "WPC Excessive Rainfall"
        case .wpcHeavySnow: return "WPC Heavy Snow & Icing"
        case .wpcMesoscalePrecip: return "WPC Mesoscale Precipitation"
        case .wpcCaribbean: return "WPC Tropical/Caribbean"
        case .wpcSouthAmerica: return "WPC South America"
        case .cpcOutlook: return "CPC Outlook"
        case .cpcHazards: return "CPC U.S. Hazards"
        case .cpc30Day: return "CPC 30-Day Outlook"
        case .cpc90Day: return "CPC 90-Day Outlook"
        case .spcDay1: return "SPC Day 1 Outlook"
        case .spcDay2: return "SPC Day 2 Outlook"
        case .spcDay3: return "SPC Day 3 Outlook"
        case .spcDay4To8: return "SPC Day 4-8 Outlook"
        case .spcMesoscale: return "SPC Mesoscale Discussion"
        case .spcPublicSevere: return "SPC Public Severe Outlook"
        case .spcFireDay1: return "SPC Day 1 Fire Weather"
        case .spcFireDay2: return "SPC Day 2 Fire Weather"
        case .spcFireDay3To8: return "SPC Day 3-8 Fire Weather"
        case .nhcAtlantic: return "NHC Atlantic Outlook"
        case .nhcEastPacific: return "NHC East Pacific Outlook"
        case .nhcCentralPacific: return "NHC Central Pacific Outlook"
        case .nhcAtlanticDiscussion: return "NHC Atlantic Discussion"
        case .nhcEastPacificDiscussion: return "NHC East Pacific Discussion"
        case .opcAtlanticHighSeas: return "OPC Atlantic High Seas"
        case .opcPacificHighSeas: return "OPC Pacific High Seas"
        case .nwcAreaHydrologic: return "NWC Area Hydrologic Discussion"
        }
    }
}
