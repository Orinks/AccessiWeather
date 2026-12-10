import XCTest
@testable import AccessiWeather

final class IEMClientTests: XCTestCase {
    func testStripsControlCharactersAndTrims() throws {
        let body = "\u{1}\n000\r\nFXUS01 KWBC 161200\nPMDSPD\u{3}\n\n"
        XCTAssertEqual(try IEMClient.productText(body, productID: "PMDSPD"), "000\r\nFXUS01 KWBC 161200\nPMDSPD")
    }

    func testEmptyBodyIsAnError() {
        XCTAssertThrowsError(try IEMClient.productText(" \n\u{1}", productID: "SWODY1")) { error in
            XCTAssertEqual(error.localizedDescription, "IEM AFOS returned no text for SWODY1")
        }
    }

    func testInBodyErrorReportsFirstLine() {
        XCTAssertThrowsError(try IEMClient.productText("\n  ERROR: No products found\nmore", productID: "TWOAT")) { error in
            XCTAssertEqual(error.localizedDescription, "ERROR: No products found")
        }
    }

    func testNationalProductsMatchDesktopTabs() {
        XCTAssertEqual(NationalProduct.allCases.map(\.rawValue), [
            "PMDSPD", "PMDEPD", "PMDET4",
            "QPFPFD", "QPFERD", "QPFHSD", "FFGMPD",
            "PMDCA", "PMDSA",
            "PMDMRD", "PMDTHR", "PMD30D", "PMD90D",
            "SWODY1", "SWODY2", "SWODY3", "SWOD48", "SWOMCD", "PWOSPC",
            "FWDDY1", "FWDDY2", "FWDD38",
            "TWOAT", "TWOEP", "TWOCP", "TWDAT", "TWDEP",
            "HSFAT1", "HSFEP1",
            "AHDNWC",
        ])
        for center in NationalProductCenter.allCases {
            XCTAssertFalse(center.products.isEmpty, "center \(center.title) should have products")
        }
        XCTAssertEqual(
            NationalProductCenter.allCases.flatMap(\.products),
            NationalProduct.allCases
        )
    }

    func testForecasterProductsCoverAllCategories() {
        XCTAssertEqual(ForecasterProduct.allCases.count, 15)
        XCTAssertEqual(ForecasterProduct.allCases.prefix(3), [.afd, .hwo, .sps])
        XCTAssertEqual(
            ForecasterProductCategory.allCases.flatMap(\.products),
            ForecasterProduct.allCases
        )
    }

    func testNormalizeClimateStationStripsUSICAOPrefix() {
        XCTAssertEqual(NWSClient.normalizeClimateStation("KPHL"), "PHL")
        XCTAssertEqual(NWSClient.normalizeClimateStation(" knyc "), "NYC")
        XCTAssertEqual(NWSClient.normalizeClimateStation("PHNL"), "HNL")
        XCTAssertEqual(NWSClient.normalizeClimateStation("PANC"), "ANC")
        XCTAssertEqual(NWSClient.normalizeClimateStation("PHL"), "PHL")
    }

    func testSeasonalRelevanceFilteringMatchesDesktop() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let december = calendar.date(from: DateComponents(year: 2026, month: 12, day: 10))!
        let august = calendar.date(from: DateComponents(year: 2026, month: 8, day: 15))!

        XCTAssertFalse(NationalProduct.nhcAtlantic.isInSeason(on: december))
        XCTAssertTrue(NationalProduct.nhcAtlantic.isInSeason(on: august))
        XCTAssertTrue(NationalProduct.wpcHeavySnow.isInSeason(on: december))
        XCTAssertFalse(NationalProduct.wpcHeavySnow.isInSeason(on: august))
        XCTAssertFalse(ForecasterProduct.hls.isInSeason(on: december))
        XCTAssertTrue(ForecasterProduct.hls.isInSeason(on: august))
        XCTAssertTrue(ForecasterProduct.afd.isInSeason(on: december))
    }
}
