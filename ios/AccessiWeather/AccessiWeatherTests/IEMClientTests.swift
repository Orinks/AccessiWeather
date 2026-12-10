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
        XCTAssertEqual(ForecasterProduct.allCases.count, 20)
        XCTAssertEqual(ForecasterProduct.pointBasedProducts.count, 5)
        XCTAssertEqual(ForecasterProduct.allCases.prefix(3), [.afd, .hwo, .sps])
        XCTAssertEqual(
            ForecasterProductCategory.allCases.flatMap(\.products),
            ForecasterProduct.allCases
        )
    }

    func testNormalizeClimateStationStripsUSICAOPrefix() {
        XCTAssertEqual(NWSClient.normalizeClimateStation("KPHL"), "PHL")
        XCTAssertEqual(NWSClient.normalizeClimateStation(" knyc "), "NYC")
        XCTAssertEqual(NWSClient.normalizeClimateStation("PHL"), "PHL")
        XCTAssertEqual(NWSClient.normalizeClimateStation("PABE"), "PABE")
    }

    func testSeasonalRelevanceFilteringMatchesDesktop() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let december = calendar.date(from: DateComponents(year: 2026, month: 12, day: 10))!
        let may20 = calendar.date(from: DateComponents(year: 2026, month: 5, day: 20))!
        let august = calendar.date(from: DateComponents(year: 2026, month: 8, day: 15))!
        let sep20 = calendar.date(from: DateComponents(year: 2026, month: 9, day: 20))!

        XCTAssertFalse(NationalProduct.nhcAtlantic.isInSeason(on: may20))
        XCTAssertTrue(NationalProduct.nhcEastPacific.isInSeason(on: may20))
        XCTAssertTrue(NationalProduct.nhcAtlanticDiscussion.isInSeason(on: december))
        XCTAssertTrue(NationalProduct.nhcEastPacificDiscussion.isInSeason(on: december))
        XCTAssertTrue(NationalProduct.wpcHeavySnow.isInSeason(on: sep20))
        XCTAssertTrue(NationalProduct.wpcHeavySnow.isInSeason(on: december))
        XCTAssertFalse(NationalProduct.wpcHeavySnow.isInSeason(on: august))
        XCTAssertFalse(ForecasterProduct.hls.isInSeason(on: december))
        XCTAssertTrue(ForecasterProduct.hls.isInSeason(on: august))
        XCTAssertTrue(ForecasterProduct.afd.isInSeason(on: december))
    }

    func testParseSPCOutlookActiveAndEmpty() throws {
        let activeJSON = """
        {
          "generated_at": "2026-06-15T16:30:00Z",
          "outlooks": [
            {
              "category": "CATEGORICAL",
              "threshold": "SLGT",
              "valid": "2026-06-15T16:30:00Z",
              "product_issue": "2026-06-15T16:28:00Z"
            }
          ]
        }
        """.data(using: .utf8)!
        let active = try IEMClient.parseSPCOutlook(activeJSON)
        XCTAssertTrue(active.isActive)
        XCTAssertEqual(active.center, "SPC")
        XCTAssertTrue(active.text.contains("Category: CATEGORICAL"))
        XCTAssertTrue(active.text.contains("Threshold: SLGT"))

        let emptyJSON = """
        {"generated_at": "2026-12-10T23:13:50Z", "outlook": {}}
        """.data(using: .utf8)!
        let empty = try IEMClient.parseSPCOutlook(emptyJSON)
        XCTAssertFalse(empty.isActive)
        XCTAssertTrue(empty.text.contains("No matching point-based products"))
    }

    func testParseWPCOutlookActiveAndExpired() throws {
        let json = """
        {
          "generated_at": "2026-07-01T12:00:00Z",
          "outlooks": [
            {
              "day": 1,
              "category": "E",
              "threshold": "MRGL",
              "utc_product_issue": "2026-07-01T08:00:00Z",
              "utc_issue": "2026-07-01T12:00:00Z",
              "utc_expire": "2026-07-02T12:00:00Z"
            }
          ]
        }
        """.data(using: .utf8)!
        let iso = ISO8601DateFormatter()
        let during = iso.date(from: "2026-07-01T18:00:00Z")!
        let after = iso.date(from: "2026-07-02T13:00:00Z")!

        let active = try IEMClient.parseWPCOutlook(json, day: 1, activeAt: during)
        XCTAssertTrue(active.isActive)
        XCTAssertEqual(active.center, "WPC")
        XCTAssertTrue(active.text.contains("Threshold: MRGL"))

        let expired = try IEMClient.parseWPCOutlook(json, day: 1, activeAt: after)
        XCTAssertFalse(expired.isActive)
        XCTAssertTrue(expired.text.contains("No active outlooks"))
    }

    func testParseSPCMCDWatchesAndWPCMPD() throws {
        let iso = ISO8601DateFormatter()
        let now = iso.date(from: "2026-05-10T20:00:00Z")!

        let mcdJSON = """
        {
          "mcds": [
            {
              "mdnum": 412,
              "utc_issue": "2026-05-10T19:00:00Z",
              "utc_expire": "2026-05-10T22:00:00Z",
              "concerning": "Severe potential...Watch likely",
              "watch_prob": "80%"
            }
          ]
        }
        """.data(using: .utf8)!
        let mcd = try IEMClient.parseSPCMCDs(mcdJSON, activeAt: now)
        XCTAssertTrue(mcd.isActive)
        XCTAssertTrue(mcd.text.contains("Number: 412"))
        XCTAssertTrue(mcd.text.contains("Watch probability: 80%"))

        let watchJSON = """
        {
          "features": [
            {
              "properties": {
                "type": "TOR",
                "number": 215,
                "issue": "2026-05-10T18:00:00Z",
                "expire": "2026-05-11T01:00:00Z",
                "is_pds": true
              }
            }
          ]
        }
        """.data(using: .utf8)!
        let watch = try IEMClient.parseSPCWatches(watchJSON, activeAt: now)
        XCTAssertTrue(watch.isActive)
        XCTAssertTrue(watch.text.contains("Type: TOR"))
        XCTAssertTrue(watch.text.contains("PDS: Yes"))

        let mpdJSON = """
        {
          "mpds": [
            {
              "product_num": 199,
              "product_id": "202605101930-KWBC-ACUS11-FFGMPD",
              "utc_issue": "2026-05-10T19:30:00Z",
              "utc_expire": "2026-05-11T00:30:00Z",
              "concerning": "Heavy rainfall...Flash flooding possible"
            }
          ]
        }
        """.data(using: .utf8)!
        let mpd = try IEMClient.parseWPCMPDs(mpdJSON, activeAt: now)
        XCTAssertTrue(mpd.isActive)
        XCTAssertTrue(mpd.text.contains("Number: 199"))
        XCTAssertTrue(mpd.text.contains("Concerning: Heavy rainfall"))
    }

    func testPointProductCacheInvalidatesOnceProductExpires() throws {
        let storedAt = ISO8601DateFormatter().date(from: "2026-05-10T20:58:00Z")!
        let watchJSON = """
        {
          "features": [
            {
              "properties": {
                "type": "SVR",
                "number": 512,
                "issue": "2026-05-10T18:00:00Z",
                "expire": "2026-05-10T21:00:00Z"
              }
            }
          ]
        }
        """.data(using: .utf8)!
        let watch = try IEMClient.parseSPCWatches(watchJSON, activeAt: storedAt)
        XCTAssertTrue(watch.isActive)
        XCTAssertNotNil(watch.expiresAt)

        // 1 minute later (still before expiration): cache entry is valid.
        XCTAssertTrue(
            WeatherService.isCachedPointSummaryValid(
                watch,
                storedAt: storedAt,
                now: storedAt.addingTimeInterval(60)
            )
        )
        // 2 minutes later (at expiration, still within 5-minute TTL): cache entry must invalidate.
        XCTAssertFalse(
            WeatherService.isCachedPointSummaryValid(
                watch,
                storedAt: storedAt,
                now: storedAt.addingTimeInterval(120)
            )
        )
    }

    func testParseLiveIEMSPCOutlookAndMCDFieldNames() throws {
        let outlookJSON = """
        {
          "generated_at": "2026-12-03T14:00:00Z",
          "outlooks": [
            {
              "day": 1,
              "category": "CATEGORICAL",
              "threshold": "SLGT",
              "utc_product_issue": "2026-12-03T05:48:00Z",
              "utc_issue": "2026-12-03T12:00:00Z",
              "utc_expire": "2026-12-04T12:00:00Z"
            }
          ]
        }
        """.data(using: .utf8)!
        let outlook = try IEMClient.parseSPCOutlook(outlookJSON)
        XCTAssertTrue(outlook.isActive)
        XCTAssertTrue(outlook.text.contains("Product issued: 2026-12-03T05:48:00Z"))
        XCTAssertTrue(outlook.text.contains("Valid: 2026-12-03T12:00:00Z"))
        XCTAssertTrue(outlook.text.contains("Expires: 2026-12-04T12:00:00Z"))
        XCTAssertNotNil(outlook.expiresAt)

        let now = ISO8601DateFormatter().date(from: "2026-12-06T01:00:00Z")!
        let mcdJSON = """
        {
          "mcds": [
            {
              "product_num": 2496,
              "product_id": "202612060037-KWNS-ACUS11-SWOMCD",
              "utc_issue": "2026-12-06T00:37:00Z",
              "utc_expire": "2026-12-06T01:30:00Z",
              "concerning": "TORNADO WATCH 708",
              "watch_confidence": "95%",
              "spcurl": "https://www.spc.noaa.gov/products/md/2026/md2496.html"
            }
          ]
        }
        """.data(using: .utf8)!
        let mcd = try IEMClient.parseSPCMCDs(mcdJSON, activeAt: now)
        XCTAssertTrue(mcd.isActive)
        XCTAssertTrue(mcd.text.contains("Number: 2496"))
        XCTAssertTrue(mcd.text.contains("Valid: 2026-12-06T00:37:00Z"))
        XCTAssertTrue(mcd.text.contains("Expires: 2026-12-06T01:30:00Z"))
        XCTAssertTrue(mcd.text.contains("Watch probability: 95%"))
        XCTAssertTrue(mcd.text.contains("Link: https://www.spc.noaa.gov/products/md/2026/md2496.html"))
        XCTAssertNotNil(mcd.expiresAt)
    }
}
