import Foundation

/// National AFOS text products from the Iowa Environmental Mesonet, as in Rust `products::iem`.
struct IEMClient {
    static let baseURL = "https://mesonet.agron.iastate.edu"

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
