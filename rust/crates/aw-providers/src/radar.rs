//! Storm cells near a place, read from the NEXRAD storm attribute table the
//! Iowa Environmental Mesonet republishes as GeoJSON. Each US radar's own
//! Level III storm tracking, hail and rotation detections are merged there and
//! refreshed with each scan, so the words below report what the radar
//! detected, never a warning.

use aw_core::model::Location;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::http::{HttpClient, HttpError, HttpRequest};
use std::sync::atomic::{AtomicBool, Ordering};

pub const STORM_ATTRIBUTES_URL: &str = "https://mesonet.agron.iastate.edu/geojson/nexrad_attr.py";
const RADIUS_MILES: f64 = 60.0;
/// Several radars see one storm; cells this close are told once.
const SAME_STORM_MILES: f64 = 5.0;
const MAX_TOLD: usize = 4;
/// A radar that stops scanning keeps its last cells in the table.
const STALE_MINUTES: i64 = 30;
/// Only a storm whose path passes this close is told as heading for the place.
const PATH_MILES: f64 = 10.0;
const EARTH_RADIUS_MILES: f64 = 3958.7613;
const COMPASS: [&str; 16] = [
    "north",
    "north-northeast",
    "northeast",
    "east-northeast",
    "east",
    "east-southeast",
    "southeast",
    "south-southeast",
    "south",
    "south-southwest",
    "southwest",
    "west-southwest",
    "west",
    "west-northwest",
    "northwest",
    "north-northwest",
];

#[derive(Debug, Clone, PartialEq)]
pub struct StormCell {
    pub radar: String,
    pub id: String,
    pub distance_miles: f64,
    /// From the place to the storm, degrees clockwise from north.
    pub bearing: f64,
    /// Where the storm is heading, degrees; `None` when nearly stationary.
    pub heading: Option<f64>,
    pub speed_mph: Option<f64>,
    pub max_dbz: f64,
    pub top_feet: f64,
    pub severe_hail_percent: f64,
    pub hail_percent: f64,
    pub hail_inches: f64,
    /// Mesocyclone strength rank, 0 when none.
    pub rotation_rank: u8,
    pub tornado_signature: bool,
    pub scanned: DateTime<Utc>,
}

/// The radar segment for `location`, or `None` outside the US radar network.
pub fn local_report(
    http: &dyn HttpClient,
    location: &Location,
    now: DateTime<Utc>,
    cancel: &AtomicBool,
) -> Result<Option<String>, HttpError> {
    if !location.valid_coordinates() || !aw_core::is_us_location(location) {
        return Ok(None);
    }
    let request = HttpRequest::new(STORM_ATTRIBUTES_URL)
        .header("Accept", "application/geo+json, application/json");
    let mut retries = 0;
    let json = loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let response = http.send(&request);
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        match response.and_then(|r| r.error_for_status()?.json()) {
            Err(e) if retries < 2 && e.is_retryable() => {
                retries += 1;
                for _ in 0..5 * retries {
                    if cancel.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            result => break result?,
        }
    };
    let invalid = |message: &str| HttpError::Json {
        url: STORM_ATTRIBUTES_URL.into(),
        message: message.into(),
    };
    let features = json["features"]
        .as_array()
        .ok_or_else(|| invalid("Missing radar features"))?;
    if json["type"] != "FeatureCollection" {
        return Err(invalid("Invalid radar feed"));
    }
    // IEM timestamps both the table and the scans. Correct a modestly slow
    // client clock only against that table time. Never rewind a fast clock or
    // extend the 30-minute scan lifetime.
    let now = match json.get("generated_at") {
        Some(stamp) => {
            let generated: DateTime<Utc> = stamp
                .as_str()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| invalid("Invalid radar timestamp"))?;
            if generated < now - chrono::Duration::minutes(STALE_MINUTES)
                || generated > now + chrono::Duration::minutes(5)
            {
                return Err(invalid("Expired or future radar feed"));
            }
            now.max(generated)
        }
        None if features.is_empty() => return Err(invalid("Missing radar timestamp")),
        None => now,
    };
    if !features.is_empty()
        && !features
            .iter()
            .filter_map(|f| cell(f, location.latitude, location.longitude))
            .any(|c| fresh(c.scanned, now))
    {
        return Err(invalid("No usable recent scans"));
    }
    let zone = aw_core::display::time::location_zone(location.timezone.as_deref())
        .unwrap_or(chrono_tz::UTC);
    let checked = now
        .with_timezone(&zone)
        .format("%b %d at %H:%M %Z")
        .to_string();
    Ok(Some(report_at(
        &cells_near(&json, location.latitude, location.longitude, now),
        now,
        Some(&checked),
    )))
}

fn fresh(t: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    (now - chrono::Duration::minutes(STALE_MINUTES)..=now + chrono::Duration::seconds(60))
        .contains(&t)
}

/// Fresh cells within the radius, nearest first, one per storm.
pub fn cells_near(json: &Value, lat: f64, lon: f64, now: DateTime<Utc>) -> Vec<StormCell> {
    let mut cells: Vec<StormCell> = json["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| cell(f, lat, lon))
        .filter(|c| fresh(c.scanned, now))
        .collect();
    // Multiple scans can include the same track at different positions.
    cells.sort_by_key(|c| std::cmp::Reverse(c.scanned));
    let mut seen = std::collections::HashSet::new();
    cells.retain(|c| {
        seen.insert((c.radar.clone(), c.id.clone())) && c.distance_miles <= RADIUS_MILES
    });
    let mut kept: Vec<StormCell> = vec![];
    for c in cells {
        if !kept
            .iter()
            .any(|k| k.radar != c.radar && apart(k, &c) < SAME_STORM_MILES)
        {
            kept.push(c);
        }
    }
    kept.sort_by(|a, b| a.distance_miles.total_cmp(&b.distance_miles));
    kept
}

fn cell(feature: &Value, lat: f64, lon: f64) -> Option<StormCell> {
    let p = &feature["properties"];
    let point = feature["geometry"]["coordinates"].as_array()?;
    let (slon, slat) = (point.first()?.as_f64()?, point.get(1)?.as_f64()?);
    if !(-90.0..=90.0).contains(&slat) || !(-180.0..=180.0).contains(&slon) {
        return None;
    }
    let num = |k: &str| p[k].as_f64().unwrap_or(0.0);
    let knots = p["sknt"].as_f64().filter(|k| (0.0..=200.0).contains(k));
    let code = |k: &str| {
        p[k].as_str()
            .filter(|id| {
                (1..=8).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric())
            })
            .map(str::to_owned)
    };
    Some(StormCell {
        radar: code("nexrad")?,
        id: code("storm_id")?,
        distance_miles: distance(lat, lon, slat, slon),
        bearing: bearing(lat, lon, slat, slon),
        // The table gives the direction the storm comes from.
        heading: p["drct"]
            .as_f64()
            .filter(|d| (0.0..=360.0).contains(d) && knots.is_some_and(|k| k >= 3.0))
            .map(|d| (d + 180.0) % 360.0),
        speed_mph: knots.map(|value| value * 1.150_78),
        max_dbz: p["max_dbz"]
            .as_f64()
            .filter(|x| (0.0..=100.0).contains(x))?,
        top_feet: num("top") * 1000.0,
        severe_hail_percent: num("posh"),
        hail_percent: num("poh"),
        hail_inches: num("max_size"),
        rotation_rank: p["meso"].as_str().and_then(|m| m.parse().ok()).unwrap_or(0),
        tornado_signature: matches!(p["tvs"].as_str().map(str::trim), Some("TVS" | "ETVS")),
        scanned: p["valid"].as_str()?.parse().ok()?,
    })
}

pub fn report(cells: &[StormCell], now: DateTime<Utc>) -> String {
    report_at(cells, now, None)
}

fn report_at(cells: &[StormCell], now: DateTime<Utc>, checked: Option<&str>) -> String {
    let time = checked
        .map(|t| format!(", checked {t}"))
        .unwrap_or_default();
    let source = format!("Local radar. NEXRAD via Iowa Environmental Mesonet{time}. Check official alerts for warnings.");
    if cells.is_empty() {
        return format!(
            "{source} No recent storm cells reported within 60 miles. Coverage may be incomplete. \
                Light rain and snow are not tracked as storm cells."
        );
    }

    let count = match cells.len() {
        1 => "one storm cell".to_string(),
        n => format!("{n} storm cells"),
    };
    let mut lines = vec![format!("{source} The feed lists {count} within 60 miles.")];
    lines.extend(cells.iter().take(MAX_TOLD).map(|c| describe(c, now)));
    if cells.len() > MAX_TOLD {
        lines.push(format!("{} more farther away.", cells.len() - MAX_TOLD));
    }
    lines.join("\n")
}

fn describe(c: &StormCell, now: DateTime<Utc>) -> String {
    let strength = match c.max_dbz {
        d if d >= 60.0 => "An intense",
        d if d >= 50.0 => "A strong",
        d if d >= 40.0 => "A moderate",
        _ => "A light",
    };
    let mut s = format!(
        "{} radar, {}. {strength} storm {} {}.",
        c.radar,
        age(c.scanned, now),
        miles(c.distance_miles),
        if c.distance_miles < 2.0 {
            "from the selected location".to_string()
        } else {
            format!("{} of the selected location", compass(c.bearing))
        }
    );
    match (c.heading, c.speed_mph) {
        (Some(h), Some(speed)) => {
            s += &format!(
                " Moving {} at {} miles an hour.",
                compass(h),
                (speed / 5.0).round() * 5.0
            );
            if let Some(path) = toward(c, h, now) {
                s += &path;
            }
        }
        (_, Some(speed)) if speed < 3.0 * 1.150_78 => s += " Nearly stationary.",
        _ => s += " Motion unavailable.",
    }
    if c.tornado_signature {
        s += " The radar shows very tight rotation, a tornado vortex signature.";
    } else if c.rotation_rank >= 7 {
        s += " The radar shows strong rotation.";
    } else if c.rotation_rank >= 5 {
        s += " The radar shows rotation.";
    }
    if (30.0..=100.0).contains(&c.severe_hail_percent) {
        s += &format!(
            " Severe hail possible, {:.0} percent chance",
            c.severe_hail_percent
        );
        if (0.25..=12.0).contains(&c.hail_inches) {
            s += &format!(", up to about {:.1} inches", c.hail_inches);
        }
        s += ".";
    } else if (50.0..=100.0).contains(&c.hail_percent) {
        s += " Small hail possible.";
    }
    if (30_000.0..=100_000.0).contains(&c.top_feet) {
        s += &format!(" Tops near {:.0},000 feet.", c.top_feet / 1000.0);
    }
    s
}

/// When the storm's path passes near the place, how near and how soon.
fn toward(c: &StormCell, heading: f64, now: DateTime<Utc>) -> Option<String> {
    let speed = c.speed_mph?;
    if c.distance_miles < 2.0 || speed < 3.0 {
        return None;
    }
    let to_place = (c.bearing + 180.0) % 360.0;
    let off = (heading - to_place).to_radians();
    let along = c.distance_miles * off.cos();
    let past = c.distance_miles * off.sin().abs();
    if along <= 0.0 || past > PATH_MILES {
        return None;
    }
    // A tracked motion is not precise enough to promise a minute.
    let remaining = along / speed * 60.0 - (now - c.scanned).num_seconds().max(0) as f64 / 60.0;
    if !(2.0..=60.0).contains(&remaining) {
        return None;
    }
    let minutes = match remaining {
        m if m < 10.0 => m.round().max(1.0),
        m => (m / 5.0).round() * 5.0,
    };
    Some(if past < 3.0 {
        format!(" If motion holds, it may pass near the selected location in about {minutes:.0} minutes.")
    } else {
        format!(
            " If motion holds, it may pass {} from the selected location in about {minutes:.0} minutes.",
            miles(past)
        )
    })
}

fn age(scanned: DateTime<Utc>, now: DateTime<Utc>) -> String {
    match (now - scanned).num_minutes() {
        m if m <= 1 => "scanned just now".into(),
        m => format!("scanned {m} minutes ago"),
    }
}

fn miles(m: f64) -> String {
    match m.round() as i64 {
        0 => "less than a mile".into(),
        1 => "about 1 mile".into(),
        n => format!("about {n} miles"),
    }
}

fn compass(deg: f64) -> &'static str {
    COMPASS[((deg.rem_euclid(360.0) / 22.5).round() as usize) % 16]
}

fn apart(a: &StormCell, b: &StormCell) -> f64 {
    // Both measured from the same place: the law of cosines is enough here.
    let angle = (a.bearing - b.bearing).to_radians();
    (a.distance_miles.powi(2) + b.distance_miles.powi(2)
        - 2.0 * a.distance_miles * b.distance_miles * angle.cos())
    .max(0.0)
    .sqrt()
}

fn distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dlat = p2 - p1;
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dlon / 2.0).sin().powi(2);
    EARTH_RADIUS_MILES * 2.0 * a.sqrt().atan2((1.0 - a).max(0.0).sqrt())
}

fn bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dlon.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        "2026-06-01T20:10:00Z".parse().unwrap()
    }

    fn feature(radar: &str, lon: f64, lat: f64, extra: Value) -> Value {
        let mut p = json!({"nexrad": radar, "storm_id": "Q4", "tvs": "NONE", "meso": "NONE",
            "posh": 0, "poh": 0, "max_size": 0.0, "max_dbz": 45, "top": 20.0,
            "drct": 270, "sknt": 26, "valid": "2026-06-01T20:05:00Z"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        json!({"properties": p, "geometry": {"coordinates": [lon, lat]}})
    }

    // Place at 40N 90W; 0.29 degrees of longitude is about 15 miles here.
    #[test]
    fn review_slow_clock_uses_feed_time_without_reviving_old_scans() {
        let mut place = Location::new("Home", 40., -90.).with_country("US");
        place.timezone = Some("America/Chicago".into());
        let check = |valid: &str, generated_at: &str| {
            let client = crate::http::FixtureClient::new().with(
                STORM_ATTRIBUTES_URL,
                json!({
                    "type":"FeatureCollection","generated_at":generated_at,
                    "features":[feature("ILX",-90.29,40.0,json!({"valid":valid}))]
                }),
            );
            local_report(&client, &place, now(), &AtomicBool::new(false))
        };
        let ahead = "2026-06-01T20:12:00Z";
        let text = check(ahead, ahead).unwrap().unwrap();
        assert!(
            text.contains("scanned just now") && text.contains("15:12 CDT"),
            "{text}"
        );
        assert!(check("2026-06-01T19:41:00Z", ahead).is_err());
        assert!(check("2026-06-01T20:18:00Z", "2026-06-01T20:18:00Z").is_err());
    }

    #[test]
    fn storm_west_moving_east_reaches_place() {
        let json = json!({"features": [feature("ILX", -90.29, 40.0, json!({}))]});
        let text = report(&cells_near(&json, 40.0, -90.0, now()), now());
        assert!(text.contains("scanned 5 minutes ago"), "{text}");
        assert!(
            text.contains("A moderate storm about 15 miles west of the selected location."),
            "{text}"
        );
        assert!(text.contains("Moving east at 30 miles an hour."), "{text}");
        assert!(
            text.contains("selected location in about 25 minutes"),
            "{text}"
        );
    }

    #[test]
    fn storm_moving_away_has_no_arrival() {
        let json = json!({"features": [feature("ILX", -90.29, 40.0, json!({"drct": 90}))]});
        let text = report(&cells_near(&json, 40.0, -90.0, now()), now());
        assert!(
            text.contains("Moving west") && !text.contains("motion holds"),
            "{text}"
        );
    }

    #[test]
    fn one_storm_seen_by_two_radars_is_told_once_and_stale_or_far_cells_dropped() {
        let json = json!({"features": [
            feature("ILX", -90.29, 40.0, json!({})),
            feature("LSX", -90.30, 40.01, json!({})),
            feature("DVN", -90.0, 40.5, json!({"valid": "2026-06-01T19:00:00Z"})),
            feature("EAX", -93.0, 40.0, json!({})),
        ]});
        let cells = cells_near(&json, 40.0, -90.0, now());
        assert_eq!(cells.len(), 1);
        assert!(report(&cells, now()).contains("one storm cell"));
    }

    #[test]
    fn rotation_and_hail_are_told_in_plain_words() {
        let json = json!({"features": [feature("ILX", -90.29, 40.0, json!({
            "tvs": "TVS", "meso": "8", "posh": 60, "poh": 100, "max_size": 1.75,
            "max_dbz": 65, "top": 48.0}))]});
        let text = report(&cells_near(&json, 40.0, -90.0, now()), now());
        assert!(text.contains("An intense storm"), "{text}");
        assert!(text.contains("tornado vortex signature"), "{text}");
        assert!(
            text.contains("60 percent chance, up to about 1.8 inches"),
            "{text}"
        );
        assert!(text.contains("Tops near 48,000 feet."), "{text}");
    }

    #[test]
    fn quiet_radar_says_so_and_names_its_limit() {
        let text = report(
            &cells_near(&json!({"features": []}), 40.0, -90.0, now()),
            now(),
        );
        assert!(
            text.contains("No recent storm cells reported within 60 miles")
                && text.contains("snow")
        );
    }

    #[test]
    fn fixture_report_checks_source_and_never_sends_location() {
        let place = Location::new("Private home", 40.0, -90.0).with_country("US");
        let client=crate::http::FixtureClient::new().with(STORM_ATTRIBUTES_URL,json!({
            "type":"FeatureCollection","generated_at":now(),"features":[feature("ILX",-90.29,40.0,json!({}))]
        }));
        let report = local_report(&client, &place, now(), &AtomicBool::new(false))
            .unwrap()
            .unwrap();
        assert!(
            report.contains("Iowa Environmental Mesonet")
                && report.contains("ILX")
                && report.contains("UTC")
        );
        assert_eq!(client.request_log(), [STORM_ATTRIBUTES_URL]);
    }

    #[test]
    fn invalid_or_expired_feed_never_reports_quiet_weather() {
        let place = Location::new("Private home", 40.0, -90.0).with_country("US");
        for feed in [
            json!({"error":"service down"}),
            json!({"type":"FeatureCollection","features":[{}]}),
            json!({"type":"FeatureCollection","features":[],"generated_at":"2026-06-01T19:00:00Z"}),
            json!({"type":"FeatureCollection","features":[feature("ILX",-90.29,40.0,json!({"valid":"2026-06-01T20:30:00Z"}))]}),
            json!({"type":"FeatureCollection","features":[feature("ILX",-90.29,40.0,json!({"valid":"2026-06-01T19:39:59Z"}))]}),
        ] {
            let client = crate::http::FixtureClient::new().with(STORM_ATTRIBUTES_URL, feed);
            assert!(matches!(
                local_report(&client, &place, now(), &AtomicBool::new(false)),
                Err(HttpError::Json { .. })
            ));
        }
    }

    #[test]
    fn temporary_errors_retry_but_permanent_failures_do_not() {
        let place = Location::new("Home", 40.0, -90.0).with_country("US");
        for (code, expected) in [(503, 3), (403, 1)] {
            let client = crate::http::FixtureClient::new().with_status(STORM_ATTRIBUTES_URL, code);
            let result = local_report(&client, &place, now(), &AtomicBool::new(false));
            assert_eq!(result.unwrap_err().status(), Some(code));
            assert_eq!(client.request_log().len(), expected);
        }
    }

    #[test]
    fn cancelled_radar_skips_request_and_drops_in_flight_reply() {
        struct CancelOnFetch(AtomicBool);
        impl HttpClient for CancelOnFetch {
            fn get_json(&self, _: &str) -> Result<Value, HttpError> {
                assert!(!self.0.swap(true, Ordering::AcqRel), "retried after stop");
                Err(HttpError::Status {
                    url: STORM_ATTRIBUTES_URL.into(),
                    status: 503,
                })
            }
        }
        let place = Location::new("Home", 40.0, -90.0).with_country("US");
        let client = CancelOnFetch(AtomicBool::new(false));
        for _ in 0..2 {
            assert!(local_report(&client, &place, now(), &client.0)
                .unwrap()
                .is_none());
        }
        assert!(client.0.load(Ordering::Acquire));
    }

    #[test]
    fn latest_track_wins_and_missing_motion_is_unknown() {
        let data = json!({"features":[
            feature("ILX",-90.1,40.0,json!({"valid":"2026-06-01T20:00:00Z"})),
            feature("ILX",-90.4,40.0,json!({"drct":null,"tvs":"unknown"})),
            feature("ILX",-90.41,40.0,json!({"storm_id":"B1","sknt":null})),
        ]});
        let cells = cells_near(&data, 40.0, -90.0, now());
        assert_eq!(cells.len(), 2);
        let text = report(&cells, now());
        assert_eq!(text.matches("Motion unavailable").count(), 2);
        assert!(!text.contains("tornado") && !text.contains("stationary"));
    }

    #[test]
    fn outside_the_us_there_is_no_radar_segment() {
        struct NoNetwork;
        impl HttpClient for NoNetwork {
            fn get_json(&self, url: &str) -> Result<Value, HttpError> {
                Err(HttpError::MissingFixture(url.into()))
            }
        }
        let mut place = Location::new("Toronto", 43.7, -79.4);
        place.country_code = Some("CA".into());
        assert_eq!(
            local_report(&NoNetwork, &place, now(), &AtomicBool::new(false)).unwrap(),
            None
        );
    }
}
