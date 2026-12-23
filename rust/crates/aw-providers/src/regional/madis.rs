//! Nearby personal and mesonet weather stations from NOAA MADIS: Citizen
//! Weather Observer Program (CWOP) backyard stations and state or private
//! mesonets, found by searching a box around the location.
//!
//! MADIS's public surface viewer needs no account and returns only
//! "Public - Full distribution" (category 3) data, which may be shown to
//! anyone; CWOP is in that category. Every reading names its network and
//! MADIS as the source, and readings that MADIS's quality checks rejected
//! or questioned are left out.
//!
//! The viewer's text output lists one block per variable. Each station row
//! is whitespace separated and ends with the variable's label:
//!
//! ```text
//! NJ64 59.00 40.35233 -74.7750 0.000 0.000 20261223_1410 NJWxNet 282.038879 V 123 0 V-T
//! ```
//!
//! (station, elevation, latitude, longitude, grid I, grid J, observation
//! time, provider, value, QC descriptor, QC applied, QC results, label).
//!
//! Requests are kept light: one location's readings are reused for
//! [`CACHE_TTL`], and MADIS is asked at most once per [`MIN_REQUEST_GAP`]
//! across the whole app.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aw_core::weather_client_parsers::degrees_to_cardinal;
use aw_core::Location;
use chrono::{DateTime, FixedOffset, NaiveDateTime};

use super::{
    celsius, distance_km, kmh, Coverage, LocalReading, ReadingKind, ReadingTime, RegionalError,
    RegionalSource,
};
use crate::http::{build_url, HttpClient};

/// The public (no login) MADIS surface Text/XML viewer.
pub const MADIS_PUBLIC_URL: &str =
    "https://madis-data.ncep.noaa.gov/madisPublic1/cgi-bin/madisXmlPublicDir";
pub const SOURCE_NAME: &str = "Nearby weather stations (NOAA MADIS)";

/// Search box half-height in degrees of latitude (about 28 km).
const SEARCH_HALF_LAT: f64 = 0.25;
/// Stations farther than this are left out.
const MAX_DISTANCE_KM: f64 = 25.0;
/// How many stations are listed, nearest first.
const MAX_STATIONS: usize = 3;
/// How long one location's readings are reused before MADIS is asked again.
pub const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// The shortest gap between two MADIS requests from this app.
pub const MIN_REQUEST_GAP: Duration = Duration::from_secs(30);

/// Airport reports: the "Nearest airport" source already covers these.
const AIRPORT_PROVIDERS: [&str; 4] = ["ASOS", "AWOS", "OTHER-MTR", "HFMETAR"];
/// MADIS's provider name for CWOP.
const CWOP_PROVIDER: &str = "APRSWXNET";

/// Values at or below this are MADIS's missing-data flag (-99999).
const MISSING_BELOW: f64 = -9999.0;

/// Remembers recent answers and when MADIS was last asked.
#[derive(Debug, Default)]
pub struct RequestGate {
    state: Mutex<GateState>,
}

#[derive(Debug, Default)]
struct GateState {
    last_request: Option<Instant>,
    cache: HashMap<String, (Instant, Vec<LocalReading>)>,
}

/// The gate every [`MadisNearby::default`] shares.
static SHARED_GATE: LazyLock<Arc<RequestGate>> = LazyLock::new(Arc::default);

/// The MADIS nearby-stations source; covers every location.
#[derive(Debug, Clone)]
pub struct MadisNearby {
    pub url: String,
    pub gate: Arc<RequestGate>,
}

impl Default for MadisNearby {
    fn default() -> Self {
        Self {
            url: MADIS_PUBLIC_URL.into(),
            gate: SHARED_GATE.clone(),
        }
    }
}

impl RegionalSource for MadisNearby {
    fn name(&self) -> &'static str {
        SOURCE_NAME
    }

    fn covers(&self, _location: &Location) -> bool {
        true
    }

    fn fetch(
        &self,
        http: &dyn HttpClient,
        location: &Location,
    ) -> Result<Vec<LocalReading>, RegionalError> {
        self.fetch_at(http, location, Instant::now())
    }
}

/// Cache key: the location rounded to about 1 km.
fn cache_key(location: &Location) -> String {
    format!("{:.2},{:.2}", location.latitude, location.longitude)
}

impl MadisNearby {
    /// [`RegionalSource::fetch`] with an explicit clock for the cache and
    /// the request gap.
    pub fn fetch_at(
        &self,
        http: &dyn HttpClient,
        location: &Location,
        now: Instant,
    ) -> Result<Vec<LocalReading>, RegionalError> {
        let key = cache_key(location);
        {
            let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .cache
                .retain(|_, (at, _)| now.saturating_duration_since(*at) < CACHE_TTL);
            if let Some((_, readings)) = state.cache.get(&key) {
                return Ok(readings.clone());
            }
            if let Some(last) = state.last_request {
                let since = now.saturating_duration_since(last);
                if since < MIN_REQUEST_GAP {
                    let wait = (MIN_REQUEST_GAP - since).as_secs().max(1);
                    return Err(RegionalError::Data(format!(
                        "MADIS was asked a moment ago; try again in {wait} seconds"
                    )));
                }
            }
            state.last_request = Some(now);
        }
        let body = http.get_text(&self.request_url(location))?;
        let readings = readings_near(&parse_rows(&body), location);
        let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cache.insert(key, (now, readings.clone()));
        Ok(readings)
    }

    /// The viewer query: the last hour, the newest report per station, the
    /// standard variables, every QC result (filtered here), as text.
    pub fn request_url(&self, location: &Location) -> String {
        let lat = location.latitude;
        let half_lon = SEARCH_HALF_LAT / lat.to_radians().cos().max(0.2);
        let f = |v: f64| format!("{v:.3}");
        build_url(
            &self.url,
            &[
                ("time", "0".into()),
                ("minbck", "-59".into()),
                ("minfwd", "0".into()),
                ("recwin", "3".into()),
                ("dfltrsel", "1".into()),
                ("latll", f((lat - SEARCH_HALF_LAT).max(-90.0))),
                ("lonll", f((location.longitude - half_lon).max(-180.0))),
                ("latur", f((lat + SEARCH_HALF_LAT).min(90.0))),
                ("lonur", f((location.longitude + half_lon).min(180.0))),
                ("stasel", "0".into()),
                ("pvdrsel", "0".into()),
                ("varsel", "2".into()),
                ("qcsel", "0".into()),
                ("xml", "0".into()),
            ],
        )
    }
}

/// One station's value for one variable.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub station: String,
    pub lat: f64,
    pub lon: f64,
    pub observed: DateTime<FixedOffset>,
    pub provider: String,
    /// "T", "TD", "RH", "DD", "FF", "FFGUST", "ALTSE".
    pub variable: String,
    pub value: f64,
    /// MADIS QC descriptor: V, S, C, G, Z, Q, X, B or T.
    pub qcd: String,
}

fn obs_time(token: &str) -> Option<DateTime<FixedOffset>> {
    NaiveDateTime::parse_from_str(token, "%Y%m%d_%H%M")
        .ok()
        .map(|t| t.and_utc().fixed_offset())
}

/// Every station row in a viewer text response. Tags are ignored and the
/// body is read as one token stream, so line breaks don't matter; header
/// lines fail to parse and are skipped.
pub fn parse_rows(body: &str) -> Vec<Row> {
    let mut text = String::with_capacity(body.len());
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut rows = Vec::new();
    for (i, label) in tokens.iter().enumerate() {
        let Some(variable) = label.strip_prefix("V-") else {
            continue;
        };
        if variable.is_empty() || i < 12 {
            continue;
        }
        // Value and QC fields sit just before the label.
        let (value, qcd) = (tokens[i - 4], tokens[i - 3]);
        // The observation time is a few tokens back (a subprovider may
        // follow the provider); station fields come right before it.
        let Some(t) = (i.saturating_sub(8)..i - 4)
            .rev()
            .find(|&j| obs_time(tokens[j]).is_some())
        else {
            continue;
        };
        if t < 6 {
            continue;
        }
        let parsed = (|| {
            Some(Row {
                station: tokens[t - 6].to_string(),
                lat: tokens[t - 4].parse().ok()?,
                lon: tokens[t - 3].parse().ok()?,
                observed: obs_time(tokens[t])?,
                provider: tokens.get(t + 1)?.to_string(),
                variable: variable.to_string(),
                value: value.parse().ok()?,
                qcd: qcd.to_string(),
            })
        })();
        if let Some(row) = parsed.filter(|r| r.value > MISSING_BELOW && r.value.is_finite()) {
            rows.push(row);
        }
    }
    rows
}

/// QC results that keep a value out: rejected, questioned, judged bad.
fn failed_qc(qcd: &str) -> bool {
    matches!(qcd, "X" | "Q" | "B")
}

/// A note for values MADIS hasn't fully checked.
fn qc_note(qcd: &str) -> Option<String> {
    match qcd {
        "Z" => Some("not yet quality checked".into()),
        "C" => Some("passed basic quality checks only".into()),
        _ => None,
    }
}

fn station_description(station: &str, provider: &str) -> String {
    if provider.eq_ignore_ascii_case(CWOP_PROVIDER) {
        format!("{station} personal weather station (CWOP)")
    } else {
        format!("{station} {provider} station")
    }
}

fn network_name(provider: &str) -> &str {
    if provider.eq_ignore_ascii_case(CWOP_PROVIDER) {
        "CWOP"
    } else {
        provider
    }
}

fn kelvin_to_c(k: f64) -> f64 {
    k - 273.15
}

/// m/s to km/h.
fn ms_to_kmh(ms: f64) -> f64 {
    ms * 3.6
}

/// The nearest few non-airport stations' readings, nearest station first
/// within each kind.
pub fn readings_near(rows: &[Row], location: &Location) -> Vec<LocalReading> {
    // Group by station, keeping first-seen order.
    let mut stations: Vec<(&str, Vec<&Row>)> = Vec::new();
    for row in rows {
        if AIRPORT_PROVIDERS
            .iter()
            .any(|p| row.provider.eq_ignore_ascii_case(p))
        {
            continue;
        }
        match stations.iter_mut().find(|(id, _)| *id == row.station) {
            Some((_, list)) => list.push(row),
            None => stations.push((&row.station, vec![row])),
        }
    }
    let mut ranked: Vec<(f64, Vec<&Row>)> = stations
        .into_iter()
        .filter_map(|(_, list)| {
            let first = list.first()?;
            let km = distance_km(location.latitude, location.longitude, first.lat, first.lon);
            (km.is_finite() && km <= MAX_DISTANCE_KM).then_some((km, list))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = Vec::new();
    for (km, list) in ranked {
        let station = station_readings(&list, km);
        if !station.is_empty() {
            out.extend(station);
            if out
                .iter()
                .map(|r: &LocalReading| &r.coverage.name)
                .collect::<std::collections::HashSet<_>>()
                .len()
                >= MAX_STATIONS
            {
                break;
            }
        }
    }
    out
}

fn station_readings(rows: &[&Row], km: f64) -> Vec<LocalReading> {
    let Some(first) = rows.first() else {
        return Vec::new();
    };
    let get = |var: &str| {
        rows.iter()
            .find(|r| r.variable == var && !failed_qc(&r.qcd))
            .copied()
    };
    let coverage = Coverage::new(
        station_description(&first.station, &first.provider),
        Some(km),
    );
    let source = format!("{} via NOAA MADIS", network_name(&first.provider));
    let reading = |kind, label: &str, value: String, row: &Row| LocalReading {
        kind,
        label: label.into(),
        value,
        detail: qc_note(&row.qcd),
        period: None,
        coverage: coverage.clone(),
        time: ReadingTime::Observed(row.observed),
        source: source.clone(),
    };

    let mut out = Vec::new();
    if let Some(r) = get("T") {
        out.push(reading(
            ReadingKind::Temperature,
            "Temperature",
            celsius(kelvin_to_c(r.value)),
            r,
        ));
    }
    if let Some(r) = get("TD") {
        out.push(reading(
            ReadingKind::DewPoint,
            "Dew point",
            celsius(kelvin_to_c(r.value)),
            r,
        ));
    }
    if let Some(r) = get("RH").filter(|r| (0.0..=100.5).contains(&r.value)) {
        out.push(reading(
            ReadingKind::Humidity,
            "Humidity",
            format!("{:.0}%", r.value.min(100.0)),
            r,
        ));
    }
    if let Some(speed) = get("FF").filter(|r| r.value >= 0.0) {
        let value = if speed.value < 0.5 {
            "Calm".to_string()
        } else {
            let mut text = match get("DD").filter(|d| (0.0..=360.0).contains(&d.value)) {
                Some(d) => format!(
                    "{} {}",
                    degrees_to_cardinal(Some(d.value)).unwrap_or_default(),
                    kmh(ms_to_kmh(speed.value))
                )
                .trim()
                .to_string(),
                None => kmh(ms_to_kmh(speed.value)),
            };
            if let Some(g) = get("FFGUST").filter(|g| g.value > speed.value) {
                text.push_str(&format!(", gusting to {}", kmh(ms_to_kmh(g.value))));
            }
            text
        };
        out.push(reading(ReadingKind::Wind, "Wind", value, speed));
    }
    if let Some(r) = get("ALTSE").filter(|r| (80_000.0..=110_000.0).contains(&r.value)) {
        let hpa = r.value / 100.0;
        out.push(reading(
            ReadingKind::Pressure,
            "Pressure",
            format!("{hpa:.0} hPa ({:.2} inHg)", hpa / 33.8639),
            r,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FixtureClient;
    use crate::regional::{fetch_local_readings, TimeStyle};
    use chrono::{TimeZone, Utc};

    /// A viewer response for a box near Princeton, NJ, laid out like the
    /// live text output (one block per variable, rows ending in the label).
    const BODY: &str = "<HTML><HEAD><TITLE>Results</TITLE></HEAD><BODY><PRE>
var T total stns 4 # non-missing obs 4
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider T QCD QCA QCR V-T
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 280.372223 V 123 0 V-T
NJ64 59.00 40.35233 -74.7750 0.000 0.000 20261223_1410 NJWxNet 282.038879 V 123 0 V-T
G5569 40.00 40.30867 -74.7233 0.000 0.000 20261223_1400 APRSWXNET 295.000000 Q 123 4 V-T
KTTN 65.00 40.27670 -74.8160 0.000 0.000 20261223_1353 ASOS 281.000000 V 123 0 V-T
var RH total stns 2 # non-missing obs 1
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider RH QCD QCA QCR V-RH
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 81.000000 Z 0 0 V-RH
NJ64 59.00 40.35233 -74.7750 0.000 0.000 20261223_1410 NJWxNet -99999.000000 Z 0 0 V-RH
var DD total stns 1 # non-missing obs 1
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider DD QCD QCA QCR V-DD
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 270.000000 V 115 0 V-DD
var FF total stns 2 # non-missing obs 2
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider FF QCD QCA QCR V-FF
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 4.000000 V 115 0 V-FF
NJ64 59.00 40.35233 -74.7750 0.000 0.000 20261223_1410 NJWxNet 0.000000 V 115 0 V-FF
var FFGUST total stns 1 # non-missing obs 1
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider FFGUST QCD QCA QCR V-FFGUST
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 7.000000 V 115 0 V-FFGUST
var ALTSE total stns 1 # non-missing obs 1
Station Elev(m) Lat(N) Lon(E) Grid I Grid J ObTime Provider ALTSE QCD QCA QCR V-ALTSE
E7502 30.00 40.35283 -74.7197 0.000 0.000 20261223_1400 APRSWXNET 101600.000000 C 115 0 V-ALTSE
</PRE></BODY></HTML>";

    fn princeton() -> Location {
        Location::new("Princeton", 40.35, -74.70)
    }

    fn source() -> MadisNearby {
        MadisNearby {
            url: MADIS_PUBLIC_URL.into(),
            gate: Arc::default(),
        }
    }

    #[test]
    fn rows_parse_from_text_output_and_skip_headers_and_missing() {
        let rows = parse_rows(BODY);
        // 4 T + 1 RH (one missing) + DD + 2 FF + FFGUST + ALTSE.
        assert_eq!(rows.len(), 10);
        let first = &rows[0];
        assert_eq!(first.station, "E7502");
        assert_eq!(first.provider, "APRSWXNET");
        assert_eq!(first.variable, "T");
        assert_eq!((first.lat, first.lon), (40.35283, -74.7197));
        assert_eq!(
            first.observed,
            Utc.with_ymd_and_hms(2026, 12, 23, 14, 0, 0)
                .unwrap()
                .fixed_offset()
        );
        assert_eq!(first.qcd, "V");
    }

    #[test]
    fn rows_parse_without_line_breaks() {
        let flat = BODY.replace('\n', " ");
        assert_eq!(parse_rows(&flat), parse_rows(BODY));
    }

    #[test]
    fn readings_skip_airports_and_failed_qc_and_name_the_network() {
        let readings = readings_near(&parse_rows(BODY), &princeton());
        assert!(readings.iter().all(|r| !r.coverage.name.contains("KTTN")));
        // G5569's only value was questioned, so it has no readings.
        assert!(readings.iter().all(|r| !r.coverage.name.contains("G5569")));

        let cwop: Vec<_> = readings
            .iter()
            .filter(|r| r.coverage.name.starts_with("E7502"))
            .collect();
        assert_eq!(
            cwop[0].coverage.name,
            "E7502 personal weather station (CWOP)"
        );
        assert_eq!(cwop[0].source, "CWOP via NOAA MADIS");
        let value = |label: &str| {
            cwop.iter()
                .find(|r| r.label == label)
                .map(|r| (r.value.clone(), r.detail.clone()))
        };
        assert_eq!(value("Temperature"), Some(("7.2°C (45.0°F)".into(), None)));
        assert_eq!(
            value("Humidity"),
            Some(("81%".into(), Some("not yet quality checked".into())))
        );
        assert_eq!(
            value("Wind"),
            Some((
                "W 14 km/h (9 mph), gusting to 25 km/h (16 mph)".into(),
                None
            ))
        );
        assert_eq!(
            value("Pressure"),
            Some((
                "1016 hPa (30.00 inHg)".into(),
                Some("passed basic quality checks only".into())
            ))
        );

        let mesonet: Vec<_> = readings
            .iter()
            .filter(|r| r.coverage.name.starts_with("NJ64"))
            .collect();
        assert_eq!(mesonet[0].coverage.name, "NJ64 NJWxNet station");
        assert_eq!(mesonet[0].source, "NJWxNet via NOAA MADIS");
        assert!(mesonet
            .iter()
            .any(|r| r.label == "Wind" && r.value == "Calm"));
        assert!(mesonet.iter().all(|r| r.label != "Humidity"));
    }

    #[test]
    fn nearest_station_comes_first_and_far_ones_are_dropped() {
        let readings = readings_near(&parse_rows(BODY), &princeton());
        // E7502 is about 1.7 km away, NJ64 about 6.4 km.
        assert!(readings[0].coverage.name.starts_with("E7502"));
        let km = readings[0].coverage.distance_km.unwrap();
        assert!((1.0..3.0).contains(&km), "{km}");
        let far = Location::new("Far", 41.5, -74.70);
        assert!(readings_near(&parse_rows(BODY), &far).is_empty());
    }

    #[test]
    fn request_asks_for_a_box_around_the_location_as_text() {
        let url = source().request_url(&princeton());
        assert!(url.starts_with(MADIS_PUBLIC_URL), "{url}");
        for part in [
            "dfltrsel=1",
            "latll=40.100",
            "latur=40.600",
            "varsel=2",
            "xml=0",
            "minbck=-59",
        ] {
            assert!(url.contains(part), "{part} missing from {url}");
        }
    }

    #[test]
    fn answers_are_cached_and_requests_are_spaced_out() {
        let http =
            FixtureClient::new().with(MADIS_PUBLIC_URL, serde_json::Value::String(BODY.into()));
        let src = source();
        let t0 = Instant::now();
        let first = src.fetch_at(&http, &princeton(), t0).unwrap();
        assert!(!first.is_empty());
        // Same place within the cache window: no new request.
        let again = src
            .fetch_at(&http, &princeton(), t0 + Duration::from_secs(5))
            .unwrap();
        assert_eq!(again, first);
        assert_eq!(http.requests.lock().unwrap().len(), 1);
        // Another place too soon: refused without asking MADIS.
        let elsewhere = Location::new("Trenton", 40.22, -74.76);
        let err = src
            .fetch_at(&http, &elsewhere, t0 + Duration::from_secs(10))
            .unwrap_err();
        assert!(err.to_string().contains("try again in 20 seconds"), "{err}");
        assert_eq!(http.requests.lock().unwrap().len(), 1);
        // After the gap it goes through; after the TTL the cache refreshes.
        src.fetch_at(&http, &elsewhere, t0 + MIN_REQUEST_GAP)
            .unwrap();
        src.fetch_at(&http, &princeton(), t0 + CACHE_TTL + MIN_REQUEST_GAP)
            .unwrap();
        assert_eq!(http.requests.lock().unwrap().len(), 3);
    }

    #[test]
    fn lines_read_with_station_type_distance_and_source() {
        let http =
            FixtureClient::new().with(MADIS_PUBLIC_URL, serde_json::Value::String(BODY.into()));
        let sources: Vec<Box<dyn RegionalSource>> = vec![Box::new(source())];
        let report = fetch_local_readings(&http, &princeton(), &sources);
        let style = TimeStyle {
            timezone: Some("America/New_York"),
            twelve_hour: true,
            now: Utc.with_ymd_and_hms(2026, 12, 23, 14, 12, 0).unwrap(),
        };
        let first = report.readings[0].to_line(&style);
        assert_eq!(
            first,
            "Temperature: 7.2°C (45.0°F). E7502 personal weather station (CWOP), 1.7 km away. \
             Observed 9:00 AM, 12 minutes ago. Source: CWOP via NOAA MADIS."
        );
    }
}
