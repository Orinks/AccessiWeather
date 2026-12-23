//! Storm cells near a place, read from the NEXRAD storm attribute table the
//! Iowa Environmental Mesonet republishes as GeoJSON. Each US radar's own
//! Level III storm tracking, hail and rotation detections are merged there and
//! refreshed with each scan, so the words below report what the radar
//! detected, never a warning.

use aw_core::model::Location;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::http::{HttpClient, HttpError};

pub const STORM_ATTRIBUTES_URL: &str =
    "https://mesonet.agron.iastate.edu/geojson/nexrad_attr.geojson";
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
    pub speed_mph: f64,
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
) -> Result<Option<String>, HttpError> {
    if !aw_core::is_us_location(location) {
        return Ok(None);
    }
    let json = http.get_json(STORM_ATTRIBUTES_URL)?;
    Ok(Some(report(
        &cells_near(&json, location.latitude, location.longitude, now),
        now,
    )))
}

/// Fresh cells within the radius, nearest first, one per storm.
pub fn cells_near(json: &Value, lat: f64, lon: f64, now: DateTime<Utc>) -> Vec<StormCell> {
    let mut cells: Vec<StormCell> = json["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| cell(f, lat, lon))
        .filter(|c| c.distance_miles <= RADIUS_MILES)
        .filter(|c| (now - c.scanned).num_minutes() <= STALE_MINUTES)
        .collect();
    cells.sort_by(|a, b| a.distance_miles.total_cmp(&b.distance_miles));
    let mut kept: Vec<StormCell> = vec![];
    for c in cells {
        if !kept.iter().any(|k| apart(k, &c) < SAME_STORM_MILES) {
            kept.push(c);
        }
    }
    kept
}

fn cell(feature: &Value, lat: f64, lon: f64) -> Option<StormCell> {
    let p = &feature["properties"];
    let point = feature["geometry"]["coordinates"].as_array()?;
    let (slon, slat) = (point.first()?.as_f64()?, point.get(1)?.as_f64()?);
    let num = |k: &str| p[k].as_f64().unwrap_or(0.0);
    let knots = num("sknt");
    let detected = |k: &str| {
        p[k].as_str()
            .is_some_and(|v| !v.eq_ignore_ascii_case("NONE"))
    };
    Some(StormCell {
        radar: p["nexrad"].as_str().unwrap_or_default().into(),
        id: p["storm_id"].as_str().unwrap_or_default().into(),
        distance_miles: distance(lat, lon, slat, slon),
        bearing: bearing(lat, lon, slat, slon),
        // The table gives the direction the storm comes from.
        heading: (knots >= 3.0).then(|| (num("drct") + 180.0) % 360.0),
        speed_mph: knots * 1.150_78,
        max_dbz: num("max_dbz"),
        top_feet: num("top") * 1000.0,
        severe_hail_percent: num("posh"),
        hail_percent: num("poh"),
        hail_inches: num("max_size"),
        rotation_rank: p["meso"].as_str().and_then(|m| m.parse().ok()).unwrap_or(0),
        tornado_signature: detected("tvs"),
        scanned: p["valid"].as_str()?.parse().ok()?,
    })
}

pub fn report(cells: &[StormCell], now: DateTime<Utc>) -> String {
    if cells.is_empty() {
        return "Local radar. The radar shows no storm cells within 60 miles. \
                Light rain and snow are not tracked as storm cells."
            .into();
    }
    let newest = cells.iter().map(|c| c.scanned).max().unwrap_or(now);
    let count = match cells.len() {
        1 => "one storm cell".to_string(),
        n => format!("{n} storm cells"),
    };
    let mut lines = vec![format!(
        "Local radar, {}. The radar shows {count} within 60 miles.",
        age(newest, now)
    )];
    lines.extend(cells.iter().take(MAX_TOLD).map(describe));
    if cells.len() > MAX_TOLD {
        lines.push(format!("{} more farther away.", cells.len() - MAX_TOLD));
    }
    lines.join("\n")
}

fn describe(c: &StormCell) -> String {
    let strength = match c.max_dbz {
        d if d >= 60.0 => "An intense",
        d if d >= 50.0 => "A strong",
        d if d >= 40.0 => "A moderate",
        _ => "A light",
    };
    let mut s = format!(
        "{strength} storm {} {}.",
        miles(c.distance_miles),
        if c.distance_miles < 2.0 {
            "from you, overhead or nearly so".to_string()
        } else {
            format!("{} of you", compass(c.bearing))
        }
    );
    match c.heading {
        Some(h) => {
            s += &format!(
                " Moving {} at {} miles an hour.",
                compass(h),
                (c.speed_mph / 5.0).round() * 5.0
            );
            if let Some(path) = toward(c, h) {
                s += &path;
            }
        }
        None => s += " Nearly stationary.",
    }
    if c.tornado_signature {
        s += " The radar shows very tight rotation, a tornado vortex signature.";
    } else if c.rotation_rank >= 7 {
        s += " The radar shows strong rotation.";
    } else if c.rotation_rank >= 5 {
        s += " The radar shows rotation.";
    }
    if c.severe_hail_percent >= 30.0 {
        s += &format!(
            " Severe hail possible, {:.0} percent chance",
            c.severe_hail_percent
        );
        if c.hail_inches >= 0.25 {
            s += &format!(", up to about {:.1} inches", c.hail_inches);
        }
        s += ".";
    } else if c.hail_percent >= 50.0 {
        s += " Small hail possible.";
    }
    if c.top_feet >= 30_000.0 {
        s += &format!(" Tops near {:.0},000 feet.", c.top_feet / 1000.0);
    }
    s
}

/// When the storm's path passes near the place, how near and how soon.
fn toward(c: &StormCell, heading: f64) -> Option<String> {
    if c.distance_miles < 2.0 || c.speed_mph < 3.0 {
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
    let minutes = match along / c.speed_mph * 60.0 {
        m if m < 10.0 => m.round().max(1.0),
        m => (m / 5.0).round() * 5.0,
    };
    Some(if past < 3.0 {
        format!(" On this path it reaches you in about {minutes:.0} minutes.")
    } else {
        format!(
            " On this path it passes {} from you in about {minutes:.0} minutes.",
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
    fn storm_west_moving_east_reaches_place() {
        let json = json!({"features": [feature("ILX", -90.29, 40.0, json!({}))]});
        let text = report(&cells_near(&json, 40.0, -90.0, now()), now());
        assert!(text.contains("scanned 5 minutes ago"), "{text}");
        assert!(
            text.contains("A moderate storm about 15 miles west of you."),
            "{text}"
        );
        assert!(text.contains("Moving east at 30 miles an hour."), "{text}");
        assert!(text.contains("reaches you in about 30 minutes"), "{text}");
    }

    #[test]
    fn storm_moving_away_has_no_arrival() {
        let json = json!({"features": [feature("ILX", -90.29, 40.0, json!({"drct": 90}))]});
        let text = report(&cells_near(&json, 40.0, -90.0, now()), now());
        assert!(
            text.contains("Moving west") && !text.contains("this path"),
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
        assert!(text.contains("no storm cells within 60 miles") && text.contains("snow"));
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
        assert_eq!(local_report(&NoNetwork, &place, now()).unwrap(), None);
    }
}
