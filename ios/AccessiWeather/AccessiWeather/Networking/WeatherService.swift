import Foundation

/// Fetches and merges weather data. Automatic mode fuses NWS (US only), Open-Meteo and Pirate Weather (with a key);
/// Open-Meteo always supplies air quality, UV, sunrise and sunset because NWS does not offer them.
actor WeatherService {
    static let cacheLifetime: TimeInterval = 5 * 60

    private let nws: NWSClient
    private let openMeteo: OpenMeteoClient
    private let pirateWeather: PirateWeatherClient
    private let aviationWeatherClient: AviationWeatherClient

    private struct CacheEntry {
        var report: WeatherReport
        var storedAt: Date
    }

    private var reportCache: [String: CacheEntry] = [:]
    private var productCache: [String: (product: NWSClient.ProductResponse?, storedAt: Date)] = [:]
    private var aviationCache: [String: (weather: AviationWeather, storedAt: Date)] = [:]

    init(
        nws: NWSClient = NWSClient(),
        openMeteo: OpenMeteoClient = OpenMeteoClient(),
        pirateWeather: PirateWeatherClient = PirateWeatherClient(),
        aviationWeatherClient: AviationWeatherClient = AviationWeatherClient()
    ) {
        self.nws = nws
        self.openMeteo = openMeteo
        self.pirateWeather = pirateWeather
        self.aviationWeatherClient = aviationWeatherClient
    }

    private func cacheKey(_ location: SavedLocation, source: WeatherSource) -> String {
        "\(source.rawValue)|\(NWSClient.pointPath(latitude: location.latitude, longitude: location.longitude))|\(location.marineMode)"
    }

    func invalidate(location: SavedLocation) {
        for source in WeatherSource.allCases {
            reportCache[cacheKey(location, source: source)] = nil
        }
    }

    func report(
        for location: SavedLocation,
        source: WeatherSource,
        forceRefresh: Bool = false,
        pirateWeatherKey: String = ""
    ) async throws -> WeatherReport {
        let key = cacheKey(location, source: source)
        if !forceRefresh, let entry = reportCache[key], Date().timeIntervalSince(entry.storedAt) < WeatherService.cacheLifetime {
            return entry.report
        }

        let resolved: WeatherSource
        switch source {
        case .automatic:
            resolved = .automatic
        case .nws:
            guard location.isInUnitedStates else {
                throw WeatherError.unsupported("The National Weather Service only covers United States locations. Choose Automatic or Open-Meteo in Settings for this location.")
            }
            resolved = .nws
        case .openMeteo:
            resolved = .openMeteo
        case .pirateWeather:
            guard !pirateWeatherKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw WeatherError.unsupported("Add a Pirate Weather API key in Settings to use Pirate Weather.")
            }
            resolved = .pirateWeather
        }

        var report: WeatherReport
        switch resolved {
        case .nws:
            report = try await fetchNWS(location: location)
        case .pirateWeather:
            let response = try await pirateWeather.forecast(
                latitude: location.latitude,
                longitude: location.longitude,
                key: pirateWeatherKey
            )
            report = PirateWeatherClient.report(from: response, location: location)
        case .automatic:
            report = try await fetchAutomatic(location: location, pirateWeatherKey: pirateWeatherKey)
        default:
            report = try await fetchOpenMeteo(location: location)
        }

        if resolved == .nws {
            // Supplement NWS with Open-Meteo extras. Failures here are not fatal.
            if let extras = try? await openMeteo.forecast(latitude: location.latitude, longitude: location.longitude, days: 1) {
                WeatherService.applyOpenMeteoExtras(extras, to: &report)
            }
        }
        if let aq = try? await openMeteo.airQuality(latitude: location.latitude, longitude: location.longitude),
           let current = aq.current, let aqi = current.us_aqi {
            let timeZone = aq.timezone.flatMap(TimeZone.init(identifier:)) ?? report.timeZone
            let now = Date()
            var hourly: [AirQualityHour] = []
            if let responseHourly = aq.hourly {
                for index in responseHourly.time.indices {
                    guard let time = OpenMeteoClient.date(from: responseHourly.time[index], in: timeZone),
                          time.addingTimeInterval(3600) > now,
                          let hourlyAQI = responseHourly.us_aqi?[safe: index] ?? nil else {
                        continue
                    }
                    hourly.append(AirQualityHour(time: time, aqi: hourlyAQI))
                }
            }
            report.current.airQuality = AirQuality(
                aqi: aqi,
                dominantPollutant: OpenMeteoClient.dominantPollutant(current),
                pollutantLevels: AirQualityPollutantLevels(
                    pm25: current.pm2_5,
                    pm10: current.pm10,
                    ozone: current.ozone
                ),
                hourly: Array(hourly.prefix(12))
            )
        }

        let airNowKey = KeychainStore.read(.airNow)
        if location.isInUnitedStates, !airNowKey.isEmpty,
           let observation = try? await AirNowClient().current(latitude: location.latitude, longitude: location.longitude, key: airNowKey) {
            var airQuality = report.current.airQuality ?? AirQuality(aqi: observation.aqi)
            airQuality.aqi = observation.aqi
            airQuality.dominantPollutant = observation.pollutant
            airQuality.reportingArea = observation.reportingArea
            airQuality.source = AirNowClient.source
            report.current.airQuality = airQuality
        }

        reportCache[key] = CacheEntry(report: report, storedAt: Date())
        return report
    }

    private var cliLocationsCache: (locations: Set<String>, storedAt: Date)?
    private var officeProductTypesCache: [String: (types: Set<String>, storedAt: Date)] = [:]

    /// Product codes published by `officeID`, cached for 1 hour. Returns `nil` on fetch failure.
    func availableProductTypes(for officeID: String) async -> Set<String>? {
        let key = officeID.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        guard !key.isEmpty else { return nil }
        if let cached = officeProductTypesCache[key], Date().timeIntervalSince(cached.storedAt) < 3600 {
            return cached.types
        }
        guard let fetched = try? await nws.officeProductTypes(officeID: key), !fetched.isEmpty else {
            return nil
        }
        officeProductTypesCache[key] = (fetched, Date())
        return fetched
    }

    private let iem = IEMClient()
    private var pointProductCache: [String: (summary: IEMPointSummary, storedAt: Date)] = [:]

    static func isCachedPointSummaryValid(
        _ summary: IEMPointSummary,
        storedAt: Date,
        now: Date = Date()
    ) -> Bool {
        guard now.timeIntervalSince(storedAt) < 300 else { return false }
        if let expiresAt = summary.expiresAt, now >= expiresAt {
            return false
        }
        return true
    }

    /// Fetches a point-based SPC or WPC outlook/discussion/watch for `location`'s exact coordinates,
    /// cached for up to 5 minutes (matching desktop's `DEFAULT_TTL = 300`) or until the active
    /// product's expiration time, whichever comes first.
    func pointBasedProduct(
        _ product: ForecasterProduct,
        for location: SavedLocation
    ) async throws -> IEMPointSummary {
        let coordKey = String(format: "%.4f,%.4f", locale: Locale(identifier: "en_US_POSIX"), location.latitude, location.longitude)
        let key = "\(product.rawValue)|\(coordKey)"
        let now = Date()
        if let cached = pointProductCache[key],
           Self.isCachedPointSummaryValid(cached.summary, storedAt: cached.storedAt, now: now) {
            return cached.summary
        }
        let summary: IEMPointSummary
        switch product {
        case .spcOutlook:
            summary = try await iem.spcOutlook(latitude: location.latitude, longitude: location.longitude)
        case .spcMCD:
            summary = try await iem.spcMCDs(latitude: location.latitude, longitude: location.longitude)
        case .spcWatches:
            summary = try await iem.spcWatches(latitude: location.latitude, longitude: location.longitude)
        case .wpcERO:
            summary = try await iem.wpcOutlook(latitude: location.latitude, longitude: location.longitude)
        case .wpcMPD:
            summary = try await iem.wpcMPDs(latitude: location.latitude, longitude: location.longitude)
        default:
            throw WeatherError.unsupported("\(product.fullName) is not a point-based IEM product.")
        }
        pointProductCache[key] = (summary, Date())
        return summary
    }

    /// Checks all 5 point-based SPC/WPC IEM products concurrently for `location`'s exact coordinates
    /// and returns those currently active (matching desktop's `resolve_active_iem_tabs`).
    func activePointBasedProducts(for location: SavedLocation) async -> Set<ForecasterProduct> {
        guard location.isInUnitedStates else { return [] }
        let candidates = ForecasterProduct.pointBasedProducts
        return await withTaskGroup(of: (ForecasterProduct, Bool).self) { group in
            for product in candidates {
                group.addTask {
                    let isActive = (try? await self.pointBasedProduct(product, for: location).isActive) ?? false
                    return (product, isActive)
                }
            }
            var active: Set<ForecasterProduct> = []
            for await (product, isActive) in group where isActive {
                active.insert(product)
            }
            return active
        }
    }

    func latestProduct(type: String, officeID: String) async throws -> NWSClient.ProductResponse? {
        let key = "\(type.uppercased())|\(officeID.uppercased())"
        if let cached = productCache[key], Date().timeIntervalSince(cached.storedAt) < WeatherService.cacheLifetime {
            return cached.product
        }
        let product = try await nws.latestProduct(type: type, officeID: officeID)
        productCache[key] = (product, Date())
        return product
    }

    /// Resolves the nearest NWS climate reporting station for `CLI` (e.g. `KPHL` -> `PHL`
    /// rather than WFO `PHI`), matching desktop's `get_daily_climate_report_for_location`.
    func latestDailyClimateReport(for location: SavedLocation?, officeID: String) async throws -> NWSClient.ProductResponse? {
        var candidates: [String] = []
        var seen: Set<String> = []
        func appendCandidate(_ raw: String) {
            let normalized = NWSClient.normalizeClimateStation(raw)
            if !normalized.isEmpty, seen.insert(normalized).inserted {
                candidates.append(normalized)
            }
        }

        if let location, location.isInUnitedStates,
           let point = try? await nws.point(latitude: location.latitude, longitude: location.longitude),
           let stationsURL = point.observationStations,
           let stations = try? await nws.stations(url: stationsURL) {
            for station in stations {
                appendCandidate(station.stationIdentifier)
            }
        }
        appendCandidate(officeID)

        let cliLocations: Set<String>
        if let cached = cliLocationsCache, Date().timeIntervalSince(cached.storedAt) < 3600 {
            cliLocations = cached.locations
        } else if let fetched = try? await nws.productLocations(type: "CLI") {
            cliLocationsCache = (fetched, Date())
            cliLocations = fetched
        } else {
            cliLocations = []
        }

        let ordered: [String]
        if !cliLocations.isEmpty {
            let matching = candidates.filter { cliLocations.contains($0) }
            ordered = matching.isEmpty ? Array(candidates.prefix(3)) : matching
        } else {
            ordered = Array(candidates.prefix(3))
        }

        for station in ordered {
            if let product = try await latestProduct(type: "CLI", officeID: station) {
                return product
            }
        }
        return nil
    }

    private var officeCache: [String: String] = [:]

    /// Active NWS alerts only, for background checks of every saved location.
    func activeAlerts(for location: SavedLocation) async throws -> [WeatherAlert] {
        guard location.isInUnitedStates else { return [] }
        return try await nws.activeAlerts(latitude: location.latitude, longitude: location.longitude)
            .map(NWSClient.weatherAlert(from:))
    }

    /// The NWS forecast office (CWA) for a US location, cached for the life of the process.
    func forecastOfficeID(for location: SavedLocation) async throws -> String? {
        guard location.isInUnitedStates else { return nil }
        let key = NWSClient.pointPath(latitude: location.latitude, longitude: location.longitude)
        if let cached = officeCache[key] { return cached }
        let point = try await nws.point(latitude: location.latitude, longitude: location.longitude)
        guard let office = point.cwa ?? point.gridId else { return nil }
        officeCache[key] = office
        return office
    }

    func productItems(type: String, officeID: String) async throws -> [NWSClient.ProductListItem] {
        try await nws.productList(type: type, officeID: officeID)
    }

    func product(id: String) async throws -> NWSClient.ProductResponse {
        try await nws.product(id: id)
    }

    func minutely(for location: SavedLocation, pirateWeatherKey: String) async throws -> [MinutelyPoint]? {
        try await report(for: location, source: .pirateWeather, pirateWeatherKey: pirateWeatherKey).minutely
    }

    func aviationWeather(icao: String) async throws -> AviationWeather {
        let code = ICAOCodeValidation.normalized(icao)
        if let cached = aviationCache[code],
           Date().timeIntervalSince(cached.storedAt) < WeatherService.cacheLifetime {
            return cached.weather
        }
        async let metarResult = captureAviationProduct {
            try await aviationWeatherClient.metars(icao: code)
        }
        async let tafResult = captureAviationProduct {
            try await aviationWeatherClient.tafs(icao: code)
        }
        async let advisoriesResult = nws.aviationAdvisories(icao: code)
        let (metars, metarError) = await metarResult
        var (tafs, tafError) = await tafResult
        var tafSummary: String?
        let avwxKey = KeychainStore.read(.avwx)
        if !AviationAdvisories.isUSStation(code), !avwxKey.isEmpty,
           let avwx = try? await AVWXClient().taf(icao: code, key: avwxKey) {
            tafs = [TAFProduct(rawTAF: avwx.raw, fcsts: nil)]
            tafError = nil
            tafSummary = avwx.speech
        }
        let advisories = await advisoriesResult
        if let metarError, let tafError {
            throw WeatherError.unsupported("METAR and TAF requests failed. \(metarError) \(tafError)")
        }
        let weather = AviationWeather(
            metars: metars ?? [],
            tafs: tafs ?? [],
            metarError: metarError,
            tafError: tafError,
            tafSummary: tafSummary,
            sigmets: advisories.sigmets,
            cwas: advisories.cwas
        )
        if metarError == nil, tafError == nil {
            aviationCache[code] = (weather, Date())
        }
        return weather
    }

    func history(for report: WeatherReport, temperatureUnit: TemperatureUnit) async throws -> WeatherHistory {
        let response = try await openMeteo.history(
            latitude: report.location.latitude,
            longitude: report.location.longitude
        )
        guard let daily = response.daily else {
            throw WeatherError.noData("weather history")
        }
        let timeZone = TimeZone(identifier: response.timezone) ?? report.timeZone
        let todayFormatter = DateFormatter()
        todayFormatter.locale = Locale(identifier: "en_US_POSIX")
        todayFormatter.timeZone = timeZone
        todayFormatter.dateFormat = "yyyy-MM-dd"
        let today = todayFormatter.string(from: Date())
        let days = daily.time.indices.compactMap { index -> WeatherHistoryDay? in
            let dateString = daily.time[index]
            guard dateString < today,
                  let date = OpenMeteoClient.date(from: dateString, in: timeZone) else {
                return nil
            }
            return WeatherHistoryDay(
                date: date,
                highC: daily.temperature_2m_max[safe: index] ?? nil,
                lowC: daily.temperature_2m_min[safe: index] ?? nil,
                meanC: daily.temperature_2m_mean?[safe: index] ?? nil,
                condition: OpenMeteoClient.condition(forCode: daily.weather_code[safe: index] ?? nil)
            )
        }
        let calendar = Calendar(identifier: .gregorian)
        var localCalendar = calendar
        localCalendar.timeZone = timeZone
        let now = Date()
        func day(from date: Date, daysAgo: Int) -> WeatherHistoryDay? {
            guard let target = localCalendar.date(byAdding: .day, value: -daysAgo, to: localCalendar.startOfDay(for: date)) else {
                return nil
            }
            return days.first { localCalendar.isDate($0.date, inSameDayAs: target) }
        }
        return WeatherHistory(
            days: days.sorted { $0.date > $1.date },
            yesterdayComparison: WeatherHistory.comparison(
                currentTemperatureC: report.current.temperatureC,
                currentCondition: report.current.description,
                historicalDay: day(from: now, daysAgo: 1),
                daysAgo: 1,
                unit: temperatureUnit
            ),
            lastWeekComparison: WeatherHistory.comparison(
                currentTemperatureC: report.current.temperatureC,
                currentCondition: report.current.description,
                historicalDay: day(from: now, daysAgo: 7),
                daysAgo: 7,
                unit: temperatureUnit
            )
        )
    }

    // MARK: - NWS

    /// Fetches every available source at once and fuses them; any one source failing is not fatal.
    private func fetchAutomatic(location: SavedLocation, pirateWeatherKey: String) async throws -> WeatherReport {
        let key = pirateWeatherKey.trimmingCharacters(in: .whitespacesAndNewlines)
        let pirateWeather = pirateWeather
        async let nwsResult: Result<WeatherReport, Error>? = location.isInUnitedStates
            ? await WeatherService.capture { try await self.fetchNWS(location: location) }
            : nil
        async let openMeteoResult = WeatherService.capture { try await self.fetchOpenMeteo(location: location) }
        async let pirateResult: Result<WeatherReport, Error>? = key.isEmpty ? nil : await WeatherService.capture {
            let response = try await pirateWeather.forecast(latitude: location.latitude, longitude: location.longitude, key: key)
            return PirateWeatherClient.report(from: response, location: location)
        }
        let (nws, openMeteo, pirate) = await (nwsResult, openMeteoResult, pirateResult)
        if let fused = DataFusion.merge(
            location: location,
            nws: try? nws?.get(),
            openMeteo: try? openMeteo.get(),
            pirateWeather: try? pirate?.get(),
            pirateWeatherConfigured: !key.isEmpty
        ) {
            return fused
        }
        if let nws { _ = try nws.get() }
        _ = try openMeteo.get()
        throw WeatherError.noData("weather")
    }

    private static func capture<T>(_ body: () async throws -> T) async -> Result<T, Error> {
        do { return .success(try await body()) } catch { return .failure(error) }
    }

    private func fetchNWS(location: SavedLocation) async throws -> WeatherReport {
        let point = try await nws.point(latitude: location.latitude, longitude: location.longitude)
        guard let forecastURL = point.forecast, let hourlyURL = point.forecastHourly else {
            throw WeatherError.noData("NWS forecast")
        }
        let timeZone = point.timeZone.flatMap(TimeZone.init(identifier:)) ?? .current

        async let dailyTask = nws.forecast(url: forecastURL)
        async let hourlyTask = nws.forecast(url: hourlyURL)
        async let alertsTask = nws.activeAlerts(latitude: location.latitude, longitude: location.longitude)
        async let observationTask: (stationID: String, observation: NWSClient.ObservationProperties)? = {
            guard let stationsURL = point.observationStations else { return nil }
            let stations = try await nws.stations(url: stationsURL)
            for station in stations.prefix(3) {
                if let observation = try? await nws.latestObservation(stationID: station.stationIdentifier),
                   observation.temperature?.value != nil || observation.textDescription != nil {
                    return (station.stationIdentifier, observation)
                }
            }
            return nil
        }()

        let dailyPeriods = try await dailyTask
        let hourlyPeriods = try await hourlyTask
        let alertsResult = try? await alertsTask
        let alerts = alertsResult ?? []
        let observationResult = try? await observationTask
        let observation = observationResult?.observation

        let now = Date()
        let hourly: [HourlyPeriod] = hourlyPeriods
            .filter { $0.endTime > now }
            .map { period in
                HourlyPeriod(
                    time: period.startTime,
                    temperatureC: NWSClient.celsius(period.temperature, unit: period.temperatureUnit),
                    condition: period.shortForecast,
                    windSpeedKph: NWSClient.windSpeedKph(from: period.windSpeed),
                    windDirectionDegrees: NWSClient.degrees(fromCompass: period.windDirection),
                    precipitationChance: period.probabilityOfPrecipitation?.value.map { Int($0.rounded()) }
                )
            }

        let daily: [DailyPeriod] = dailyPeriods.map { period in
            let temperature = NWSClient.celsius(period.temperature, unit: period.temperatureUnit)
            return DailyPeriod(
                id: "nws-\(period.number)",
                name: period.name,
                date: period.startTime,
                isDaytime: period.isDaytime,
                highC: period.isDaytime ? temperature : nil,
                lowC: period.isDaytime ? nil : temperature,
                condition: period.shortForecast,
                detailedForecast: period.detailedForecast,
                windSpeedKph: NWSClient.windSpeedKph(from: period.windSpeed),
                windDirectionDegrees: NWSClient.degrees(fromCompass: period.windDirection),
                windText: [period.windDirection, period.windSpeed].compactMap { $0 }.joined(separator: " "),
                precipitationChance: period.probabilityOfPrecipitation?.value.map { Int($0.rounded()) }
            )
        }

        var current = CurrentConditions()
        if let observation {
            current.description = observation.textDescription
            current.temperatureC = NWSClient.celsius(observation.temperature)
            current.dewpointC = NWSClient.celsius(observation.dewpoint)
            current.humidityPercent = observation.relativeHumidity?.value
            current.windSpeedKph = NWSClient.kph(observation.windSpeed)
            current.windDirectionDegrees = observation.windDirection?.value
            current.pressureHpa = NWSClient.hPa(observation.barometricPressure)
            current.visibilityKm = NWSClient.km(observation.visibility)
            current.observedAt = observation.timestamp
        }
        if current.description == nil, let first = hourly.first {
            current.description = first.condition
            current.temperatureC = current.temperatureC ?? first.temperatureC
        }

        var mappedAlerts = alerts.map(NWSClient.weatherAlert(from:))
        var marine: MarineForecast?
        if location.marineMode,
           let result = try? await nws.marine(latitude: location.latitude, longitude: location.longitude) {
            marine = result.forecast
            for alert in result.alerts.map(NWSClient.weatherAlert(from:)) where !mappedAlerts.contains(where: { $0.id == alert.id }) {
                mappedAlerts.append(alert)
            }
        }

        return WeatherReport(
            location: location,
            current: current,
            hourly: hourly,
            daily: daily,
            alerts: mappedAlerts,
            sourceDescription: "National Weather Service",
            timeZone: timeZone,
            fetchedAt: Date(),
            forecastOfficeID: point.cwa ?? point.gridId,
            observationStationID: observationResult?.stationID,
            alertSource: .nws,
            alertsAreCurrent: alertsResult != nil,
            marine: marine
        )
    }

    // MARK: - Open-Meteo

    private func fetchOpenMeteo(location: SavedLocation) async throws -> WeatherReport {
        let response = try await openMeteo.forecast(latitude: location.latitude, longitude: location.longitude, days: 7)
        let timeZone = TimeZone(identifier: response.timezone) ?? .current

        var current = CurrentConditions()
        if let c = response.current {
            current.description = OpenMeteoClient.condition(forCode: c.weather_code)
            current.temperatureC = c.temperature_2m
            current.dewpointC = c.dew_point_2m
            current.humidityPercent = c.relative_humidity_2m
            current.windSpeedKph = c.wind_speed_10m
            current.windDirectionDegrees = c.wind_direction_10m
            current.pressureHpa = c.surface_pressure
            current.observedAt = OpenMeteoClient.date(from: c.time, in: timeZone)
        }

        var hourly: [HourlyPeriod] = []
        let now = Date()
        if let h = response.hourly {
            for index in h.time.indices {
                guard let time = OpenMeteoClient.date(from: h.time[index], in: timeZone), time.addingTimeInterval(3600) > now else { continue }
                hourly.append(HourlyPeriod(
                    time: time,
                    temperatureC: h.temperature_2m[safe: index] ?? nil,
                    condition: OpenMeteoClient.condition(forCode: h.weather_code[safe: index] ?? nil),
                    windSpeedKph: h.wind_speed_10m?[safe: index] ?? nil,
                    windDirectionDegrees: h.wind_direction_10m?[safe: index] ?? nil,
                    precipitationChance: h.precipitation_probability?[safe: index] ?? nil,
                    uvIndex: h.uv_index?[safe: index] ?? nil
                ))
            }
        }

        var daily: [DailyPeriod] = []
        if let d = response.daily {
            let formatter = DateFormatter()
            formatter.timeZone = timeZone
            formatter.dateFormat = "EEEE"
            for index in d.time.indices {
                guard let date = OpenMeteoClient.date(from: d.time[index], in: timeZone) else { continue }
                let isToday = Calendar.current.isDate(date, inSameDayAs: now)
                let windKph = d.wind_speed_10m_max?[safe: index] ?? nil
                let windDeg = d.wind_direction_10m_dominant?[safe: index] ?? nil
                daily.append(DailyPeriod(
                    id: "om-\(d.time[index])",
                    name: isToday ? "Today" : formatter.string(from: date),
                    date: date,
                    isDaytime: true,
                    highC: d.temperature_2m_max[safe: index] ?? nil,
                    lowC: d.temperature_2m_min[safe: index] ?? nil,
                    condition: OpenMeteoClient.condition(forCode: d.weather_code[safe: index] ?? nil),
                    detailedForecast: nil,
                    windSpeedKph: windKph,
                    windDirectionDegrees: windDeg,
                    windText: nil,
                    precipitationChance: d.precipitation_probability_max?[safe: index] ?? nil
                ))
            }
        }

        var report = WeatherReport(
            location: location,
            current: current,
            hourly: hourly,
            daily: daily,
            alerts: [],
            sourceDescription: "Open-Meteo",
            timeZone: timeZone,
            fetchedAt: Date(),
            forecastOfficeID: nil,
            alertsAreCurrent: false
        )
        WeatherService.applyOpenMeteoExtras(response, to: &report)
        return report
    }

    /// Copies UV, visibility, sunrise and sunset from an Open-Meteo response into the report.
    private static func applyOpenMeteoExtras(_ response: OpenMeteoClient.ForecastResponse, to report: inout WeatherReport) {
        let timeZone = TimeZone(identifier: response.timezone) ?? report.timeZone
        let now = Date()
        if let h = response.hourly {
            // Pick the hourly row covering the current hour.
            var bestIndex: Int?
            for index in h.time.indices {
                guard let time = OpenMeteoClient.date(from: h.time[index], in: timeZone) else { continue }
                if time <= now { bestIndex = index } else { break }
            }
            if let index = bestIndex {
                if report.current.uvIndex == nil { report.current.uvIndex = h.uv_index?[safe: index] ?? nil }
                if report.current.visibilityKm == nil, let meters = h.visibility?[safe: index] ?? nil {
                    report.current.visibilityKm = meters / 1000
                }
            }
            for index in report.hourly.indices {
                guard let sourceIndex = h.time.indices.first(where: { sourceIndex in
                    guard let date = OpenMeteoClient.date(from: h.time[sourceIndex], in: timeZone) else { return false }
                    return abs(date.timeIntervalSince(report.hourly[index].time)) < 1800
                }) else {
                    continue
                }
                report.hourly[index].uvIndex = h.uv_index?[safe: sourceIndex] ?? nil
            }
        }
        if let d = response.daily, let sunrise = d.sunrise?.first, let sunset = d.sunset?.first {
            report.current.sunrise = OpenMeteoClient.date(from: sunrise, in: timeZone)
            report.current.sunset = OpenMeteoClient.date(from: sunset, in: timeZone)
        }
    }
}

private func captureAviationProduct<Value>(
    _ operation: () async throws -> Value
) async -> (value: Value?, error: String?) {
    do {
        return (try await operation(), nil)
    } catch {
        return (nil, error.localizedDescription)
    }
}

extension Array {
    subscript(safe index: Int) -> Element? {
        indices.contains(index) ? self[index] : nil
    }
}
