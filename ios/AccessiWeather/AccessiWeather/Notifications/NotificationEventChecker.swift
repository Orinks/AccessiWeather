import CryptoKit
import Foundation

struct NotificationEvent: Equatable {
    var kind: String
    var title: String
    var body: String
}

struct EventNotificationSettings: Equatable {
    var discussionUpdates: Bool
    var hazardousWeatherOutlook: Bool
    var specialWeatherStatements: Bool
    var spcMcd: Bool = false
    var wpcMpd: Bool = false
    var spcOutlookUpgrade: Bool = false
    var wpcEroUpgrade: Bool = false
    var precipitationStart: Bool
    var precipitationStop: Bool
}

/// Text product and minute-by-minute precipitation change detection, ported from the desktop
/// `NotificationEventManager`. Every check stores a baseline the first time it sees a value and
/// never notifies on that first sighting.
struct NotificationEventState: Codable, Equatable {
    var discussionIssuance: Date?
    var discussionText: String?
    var hwoIssuance: Date?
    var hwoHash: String?
    var hwoText: String?
    var spsProductIDs: [String]?
    var spcMCDIDs: [String]?
    var wpcMPDIDs: [String]?
    var spcOutlookRank: Int?
    var spcOutlookThreshold: String?
    var wpcERORank: Int?
    var wpcEROThreshold: String?
    var minutelySignature: String?
    var lastHWONotified: Date?
    var lastSPSNotified: Date?

    static let productRateLimit: TimeInterval = 30 * 60
    static let transitionLeadMinutes = 10
    static let wetIntensityThreshold = 0.01

    mutating func checkDiscussion(issuance: Date?, text: String?, locationName: String, enabled: Bool) -> NotificationEvent? {
        guard let issuance else { return nil }
        guard let last = discussionIssuance else {
            discussionIssuance = issuance
            discussionText = text
            return nil
        }
        guard issuance > last else {
            discussionText = text
            return nil
        }
        let summary = Self.summarizeChange(previous: discussionText, current: text)
        discussionIssuance = issuance
        discussionText = text
        guard enabled else { return nil }
        if summary == nil, Self.isNoChangeSummary(Self.section(text ?? "", start: ".WHAT HAS CHANGED")) {
            return nil
        }
        var body = "The Area Forecast Discussion for \(locationName) was updated by the National Weather Service."
        if let summary, !summary.isEmpty { body += " \(summary)" }
        return NotificationEvent(kind: "discussion_update", title: "Forecast Discussion Updated", body: body)
    }

    mutating func checkHWO(issuance: Date?, text: String, officeID: String, enabled: Bool, now: Date = Date()) -> NotificationEvent? {
        let hash = Self.sha256(text.trimmingCharacters(in: .whitespacesAndNewlines))
        guard hwoIssuance != nil || hwoHash != nil else {
            hwoIssuance = issuance
            hwoHash = hash
            hwoText = text
            return nil
        }
        if hwoIssuance == issuance && hwoHash == hash { return nil }
        let previous = hwoText
        hwoIssuance = issuance
        hwoHash = hash
        hwoText = text
        guard enabled, lastHWONotified.map({ now.timeIntervalSince($0) >= Self.productRateLimit }) ?? true else { return nil }
        lastHWONotified = now
        let summary = Self.summarizeChange(previous: previous, current: text)?.trimmingCharacters(in: .whitespaces)
        let body = (summary?.count ?? 0) > 20
            ? summary!
            : "Hazardous Weather Outlook updated for \(officeID). Open Forecaster Notes to read it."
        return NotificationEvent(kind: "hwo_update", title: "Hazardous Weather Outlook Updated", body: body)
    }

    /// `productIDs` are the office's current SPS product IDs, newest first. `textFor` loads one.
    mutating func checkSPS(
        productIDs: [String],
        coveredByAlert: Bool,
        enabled: Bool,
        now: Date = Date(),
        textFor: (String) async -> String?
    ) async -> NotificationEvent? {
        guard let known = spsProductIDs else {
            spsProductIDs = productIDs
            return nil
        }
        let current = Set(productIDs)
        let kept = known.filter { current.contains($0) }
        let fresh = productIDs.filter { !kept.contains($0) }
        spsProductIDs = kept + fresh
        guard let newest = fresh.first, enabled, !coveredByAlert,
              lastSPSNotified.map({ now.timeIntervalSince($0) >= Self.productRateLimit }) ?? true,
              let text = await textFor(newest) else { return nil }
        lastSPSNotified = now
        return NotificationEvent(kind: "sps_issued", title: "Special Weather Statement", body: Self.spsBody(text))
    }

    mutating func checkMinutely(_ points: [MinutelyPoint]?, locationName: String, settings: EventNotificationSettings, now: Date = Date()) -> NotificationEvent? {
        guard let points = points?.filter({ $0.time.addingTimeInterval(60) > now }), let first = points.first else { return nil }
        let wetNow = Self.isWet(first)
        let changeIndex = points.firstIndex { Self.isWet($0) != wetNow }
        guard let changeIndex else {
            minutelySignature = "none"
            return nil
        }
        let change = points[changeIndex]
        let starting = !wetNow
        let type = starting ? "starting" : "stopping"
        let precipType = (starting ? change : first).precipitationType
        let signature = "\(type):\(precipType ?? "")"
        let minutes = max(1, Int((change.time.timeIntervalSince(now) / 60).rounded()))
        if minutes > Self.transitionLeadMinutes {
            if minutelySignature == nil { minutelySignature = "none" }
            return nil
        }
        guard let last = minutelySignature else {
            minutelySignature = signature
            return nil
        }
        guard last != signature else { return nil }
        minutelySignature = signature
        guard starting ? settings.precipitationStart : settings.precipitationStop else { return nil }
        let unit = minutes == 1 ? "minute" : "minutes"
        let title = "\(Self.precipitationLabel(precipType)) \(type) in \(minutes) \(unit)"
        return NotificationEvent(kind: starting ? "minutely_precipitation_start" : "minutely_precipitation_stop", title: title, body: "\(title) for \(locationName).")
    }

    // MARK: - Point-based IEM Discussions & Outlooks

    private struct ParsedIEMBlock {
        var number: String?
        var productID: String?
        var category: String?
        var threshold: String?
        var valid: String?
        var issued: String?
        var concerning: String?
        var watchProb: String?

        var discussionID: String? { productID ?? number ?? issued ?? valid }
    }

    private static func parseIEMBlocks(_ text: String) -> [ParsedIEMBlock] {
        var blocks: [ParsedIEMBlock] = []
        var current: ParsedIEMBlock?
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.isEmpty {
                if let block = current {
                    blocks.append(block)
                    current = nil
                }
                continue
            }
            if (line.hasPrefix("Product ") || line.hasPrefix("Discussion ") || line.hasPrefix("Outlook ")) && line.hasSuffix(":") {
                if let block = current { blocks.append(block) }
                current = ParsedIEMBlock()
                continue
            }
            guard current != nil, let colon = line.firstIndex(of: ":") else { continue }
            let key = line[..<colon].trimmingCharacters(in: .whitespaces)
            let val = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            guard !val.isEmpty else { continue }
            switch key {
            case "Number": current?.number = val
            case "Product ID": current?.productID = val
            case "Category": current?.category = val
            case "Threshold": current?.threshold = val
            case "Valid": current?.valid = val
            case "Issued": current?.issued = val
            case "Concerning": current?.concerning = val
            case "Watch probability": current?.watchProb = val
            default: break
            }
        }
        if let block = current { blocks.append(block) }
        return blocks
    }

    private static func spcOutlookRankInfo(_ threshold: String) -> (rank: Int, label: String)? {
        switch threshold.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() {
        case "TSTM": return (1, "General Thunderstorms")
        case "MRGL": return (2, "Marginal Risk")
        case "SLGT": return (3, "Slight Risk")
        case "ENH": return (4, "Enhanced Risk")
        case "MDT": return (5, "Moderate Risk")
        case "HIGH": return (6, "High Risk")
        default: return nil
        }
    }

    private static func wpcERORankInfo(_ threshold: String) -> (rank: Int, label: String)? {
        switch threshold.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() {
        case "MRGL": return (1, "Marginal Risk")
        case "SLGT": return (2, "Slight Risk")
        case "MDT": return (3, "Moderate Risk")
        case "HIGH": return (4, "High Risk")
        default: return nil
        }
    }

    mutating func checkSPCMCD(summary: IEMPointSummary, locationName: String, enabled: Bool) -> NotificationEvent? {
        let blocks = summary.isActive ? Self.parseIEMBlocks(summary.text) : []
        let activeIDs = Array(Set(blocks.compactMap(\.discussionID))).sorted()
        guard let prevIDs = spcMCDIDs else {
            spcMCDIDs = activeIDs
            return nil
        }
        let prevSet = Set(prevIDs)
        let fresh = blocks.filter { block in
            guard let id = block.discussionID else { return false }
            return !prevSet.contains(id)
        }
        spcMCDIDs = activeIDs
        guard enabled, let first = fresh.first else { return nil }
        let label = first.number.map { "SPC Mesoscale Discussion #\($0)" } ?? "SPC Mesoscale Discussion"
        var detail: [String] = []
        if let concerning = first.concerning { detail.append(concerning) }
        if let prob = first.watchProb { detail.append("Watch probability: \(prob)") }
        let body = detail.isEmpty
            ? "\(label) issued for \(locationName)."
            : "\(label) for \(locationName): \(detail.joined(separator: ". "))."
        return NotificationEvent(kind: "spc_mcd", title: "SPC Mesoscale Discussion", body: body)
    }

    mutating func checkWPCMPD(summary: IEMPointSummary, locationName: String, enabled: Bool) -> NotificationEvent? {
        let blocks = summary.isActive ? Self.parseIEMBlocks(summary.text) : []
        let activeIDs = Array(Set(blocks.compactMap(\.discussionID))).sorted()
        guard let prevIDs = wpcMPDIDs else {
            wpcMPDIDs = activeIDs
            return nil
        }
        let prevSet = Set(prevIDs)
        let fresh = blocks.filter { block in
            guard let id = block.discussionID else { return false }
            return !prevSet.contains(id)
        }
        wpcMPDIDs = activeIDs
        guard enabled, let first = fresh.first else { return nil }
        let label = first.number.map { "WPC Mesoscale Precipitation Discussion #\($0)" } ?? "WPC Mesoscale Precipitation Discussion"
        let body = first.concerning.map { "\(label) for \(locationName): \($0)." }
            ?? "\(label) issued for \(locationName)."
        return NotificationEvent(kind: "wpc_mpd", title: "WPC Precipitation Discussion", body: body)
    }

    mutating func checkSPCOutlookUpgrade(summary: IEMPointSummary, locationName: String, enabled: Bool) -> NotificationEvent? {
        let blocks = summary.isActive ? Self.parseIEMBlocks(summary.text) : []
        let best = blocks
            .filter { $0.category == nil || $0.category?.caseInsensitiveCompare("CATEGORICAL") == .orderedSame }
            .compactMap { block -> (rank: Int, threshold: String, label: String)? in
                guard let raw = block.threshold, let info = Self.spcOutlookRankInfo(raw) else { return nil }
                return (info.rank, raw.uppercased(), info.label)
            }
            .max(by: { $0.rank < $1.rank })

        let curRank = best?.rank ?? 0
        let curThreshold = best?.threshold
        guard let prevRank = spcOutlookRank else {
            spcOutlookRank = curRank
            spcOutlookThreshold = curThreshold
            return nil
        }
        let prevThreshold = spcOutlookThreshold
        spcOutlookRank = curRank
        spcOutlookThreshold = curThreshold
        guard enabled, let best, best.rank > prevRank, best.rank >= 2 else { return nil }
        let body: String
        if let prevThreshold, let prevInfo = Self.spcOutlookRankInfo(prevThreshold), prevInfo.rank > 0 {
            body = "SPC Day 1 Convective Outlook for \(locationName) upgraded from \(prevInfo.label) to \(best.label) (\(best.threshold))."
        } else {
            body = "SPC Day 1 Convective Outlook for \(locationName) upgraded to \(best.label) (\(best.threshold))."
        }
        return NotificationEvent(kind: "spc_outlook_upgrade", title: "SPC Convective Outlook Upgraded", body: body)
    }

    mutating func checkWPCEROUpgrade(summary: IEMPointSummary, locationName: String, enabled: Bool) -> NotificationEvent? {
        let blocks = summary.isActive ? Self.parseIEMBlocks(summary.text) : []
        let best = blocks
            .compactMap { block -> (rank: Int, threshold: String, label: String)? in
                guard let raw = block.threshold, let info = Self.wpcERORankInfo(raw) else { return nil }
                return (info.rank, raw.uppercased(), info.label)
            }
            .max(by: { $0.rank < $1.rank })

        let curRank = best?.rank ?? 0
        let curThreshold = best?.threshold
        guard let prevRank = wpcERORank else {
            wpcERORank = curRank
            wpcEROThreshold = curThreshold
            return nil
        }
        let prevThreshold = wpcEROThreshold
        wpcERORank = curRank
        wpcEROThreshold = curThreshold
        guard enabled, let best, best.rank > prevRank, best.rank >= 1 else { return nil }
        let body: String
        if let prevThreshold, let prevInfo = Self.wpcERORankInfo(prevThreshold), prevInfo.rank > 0 {
            body = "WPC Day 1 Excessive Rainfall Outlook for \(locationName) upgraded from \(prevInfo.label) to \(best.label) (\(best.threshold))."
        } else {
            body = "WPC Day 1 Excessive Rainfall Outlook for \(locationName) upgraded to \(best.label) (\(best.threshold))."
        }
        return NotificationEvent(kind: "wpc_ero_upgrade", title: "Excessive Rainfall Outlook Upgraded", body: body)
    }

    // MARK: - Helpers

    static func isWet(_ point: MinutelyPoint) -> Bool {
        if let intensity = point.precipitationIntensity { return intensity >= wetIntensityThreshold }
        return (point.precipitationProbability ?? 0) >= 0.5
    }

    static func precipitationLabel(_ type: String?) -> String {
        switch type?.lowercased() {
        case "rain": return "Rain"
        case "snow": return "Snow"
        case "sleet": return "Sleet"
        case "hail": return "Hail"
        default: return "Precipitation"
        }
    }

    static func sha256(_ text: String) -> String {
        SHA256.hash(data: Data(text.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    static func section(_ text: String, start: String) -> String? {
        var inSection = false
        var body: [String] = []
        for line in text.components(separatedBy: .newlines) {
            let stripped = line.trimmingCharacters(in: .whitespaces)
            if !inSection {
                if stripped.uppercased().hasPrefix(start.uppercased()) { inSection = true }
                continue
            }
            if stripped.hasPrefix(".") || stripped.hasPrefix("&&") { break }
            if !stripped.isEmpty { body.append(stripped) }
        }
        guard inSection, !body.isEmpty else { return nil }
        return body.joined(separator: " ")
    }

    static func normalized(_ text: String?) -> String {
        (text ?? "").split(whereSeparator: \.isWhitespace).joined(separator: " ")
            .lowercased().trimmingCharacters(in: CharacterSet(charactersIn: " .!"))
    }

    static func isNoChangeSummary(_ text: String?) -> Bool {
        [
            "no change", "no changes", "no significant change", "no significant changes",
            "no significant changes made to forecast", "no significant changes made to the forecast",
        ].contains(normalized(text))
    }

    static func truncated(_ text: String, _ limit: Int = 300) -> String {
        text.count > limit ? String(text.prefix(limit)) : text
    }

    /// `summarize_discussion_change`: the "What has changed" section, else changed key messages,
    /// else the first line that wasn't in the previous text.
    static func summarizeChange(previous: String?, current: String?) -> String? {
        guard let current, !current.isEmpty else { return nil }
        let whatChanged = section(current, start: ".WHAT HAS CHANGED")
        let noChanges = isNoChangeSummary(whatChanged)
        if let whatChanged, !noChanges { return truncated(whatChanged) }
        if let keyMessages = section(current, start: ".KEY MESSAGES") {
            let previousMessages = section(previous ?? "", start: ".KEY MESSAGES")
            if previousMessages.map({ normalized($0) != normalized(keyMessages) }) ?? true {
                return truncated(keyMessages)
            }
            if noChanges { return nil }
        }
        if noChanges { return nil }
        let previousLines = Set((previous ?? "").components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty && !$0.hasPrefix("$") })
        return current.components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty && !$0.hasPrefix("$") && !previousLines.contains($0) }
            .map { truncated($0) }
    }

    /// The statement's first prose paragraph after the header block, at most 160 characters.
    static func spsBody(_ text: String) -> String {
        let paragraphs = text.components(separatedBy: "\n\n")
            .map { $0.split(whereSeparator: \.isNewline).joined(separator: " ").trimmingCharacters(in: .whitespaces) }
            .filter { paragraph in
                let letters = paragraph.filter(\.isLetter)
                return letters.count > 40 && letters.contains(where: \.isLowercase)
            }
        let body = paragraphs.first ?? "A Special Weather Statement was issued. Open Forecaster Notes to read it."
        return body.count > 160 ? String(body.prefix(157)) + "..." : body
    }
}
