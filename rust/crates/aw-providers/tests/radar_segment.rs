//! Review tests for the Local Broadcast radar segment.
//!
//! The fixtures follow the live shape of the Iowa Environmental Mesonet feed
//! (`generated_at`, `count`, string `meso` ranks, `azimuth`, `range`, `vil`),
//! not only the trimmed shape the unit tests use. Tests marked `#[ignore]`
//! describe behavior still open on PR #873 head 949e03f; run them with
//! `-- --ignored`.

use aw_core::model::Location;
use aw_providers::http::{HttpClient, HttpError};
use aw_providers::radar::{cells_near, local_report, report, STORM_ATTRIBUTES_URL};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

// Place at 40N 90W; 0.29 degrees of longitude is about 15 miles here.
const LAT: f64 = 40.0;
const LON: f64 = -90.0;

fn now() -> DateTime<Utc> {
    "2026-06-01T20:10:00Z".parse().unwrap()
}

fn stamp(minutes_ago: i64) -> String {
    (now() - Duration::minutes(minutes_ago))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// One feature with every property the live feed carries.
fn live_feature(radar: &str, id: &str, lon: f64, lat: f64, extra: Value) -> Value {
    let mut p = json!({
        "nexrad": radar, "storm_id": id, "azimuth": 137, "range": 33,
        "tvs": "NONE", "meso": "NONE", "posh": 0, "poh": 0, "max_size": 0.0,
        "vil": 0, "max_dbz": 45, "max_dbz_height": 1.3, "top": 20.0,
        "drct": 270, "sknt": 26, "valid": stamp(5)
    });
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    json!({"type": "Feature", "id": 0, "properties": p,
           "geometry": {"type": "Point", "coordinates": [lon, lat]}})
}

fn feed(features: Vec<Value>) -> Value {
    json!({"type": "FeatureCollection", "generated_at": stamp(1),
           "count": features.len(), "features": features})
}

fn segment(json: &Value) -> String {
    report(&cells_near(json, LAT, LON, now()), now())
}

/// Plain words only: nothing a speech engine reads as letters or symbols.
fn assert_speakable(text: &str) {
    for bad in [
        "mph", "dBZ", "kt", "NaN", "inf", "-0", "  ", "..", "°", "km",
    ] {
        assert!(!text.contains(bad), "{bad:?} in {text}");
    }
}

#[test]
fn live_feed_shape_parses_string_meso_and_calm_cells() {
    let json = feed(vec![live_feature(
        "EAX",
        "C0",
        LON - 0.29,
        LAT,
        json!({"meso": "3", "drct": 0, "sknt": 0, "max_dbz": 38, "top": 1.2}),
    )]);
    let cells = cells_near(&json, LAT, LON, now());
    assert_eq!(cells.len(), 1);
    assert_eq!(cells[0].rotation_rank, 3);
    assert_eq!(cells[0].heading, None);
    let text = report(&cells, now());
    assert!(
        text.contains("A light storm about 15 miles west of the selected location."),
        "{text}"
    );
    assert!(text.contains("Nearly stationary."), "{text}");
    // Rank 3 is below the rank the segment calls rotation.
    assert!(!text.contains("rotation"), "{text}");
    assert!(!text.contains("Tops near"), "{text}");
    assert_speakable(&text);
}

#[test]
fn thirty_minutes_old_is_kept_and_thirty_one_is_dropped() {
    let json = feed(vec![
        live_feature("ILX", "A1", LON - 0.29, LAT, json!({"valid": stamp(30)})),
        live_feature("ILX", "B1", LON + 0.29, LAT, json!({"valid": stamp(31)})),
    ]);
    let cells = cells_near(&json, LAT, LON, now());
    assert_eq!(cells.len(), 1, "{cells:?}");
    assert_eq!(cells[0].id, "A1");
    assert!(segment(&json).contains("scanned 30 minutes ago"));
}

#[test]
fn a_scan_stamped_slightly_ahead_of_the_clock_reads_as_just_now() {
    let ahead = (now() + Duration::seconds(45))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let json = feed(vec![live_feature(
        "ILX",
        "A1",
        LON - 0.29,
        LAT,
        json!({"valid": ahead}),
    )]);
    let text = segment(&json);
    assert!(text.contains("scanned just now"), "{text}");
    assert!(!text.contains("-"), "{text}");
}

#[test]
fn more_than_four_storms_tells_the_nearest_four_and_counts_the_rest() {
    // Six storms spread around the compass, 10 to 35 miles out.
    let features = (0..6)
        .map(|i| {
            let miles = 10.0 + 5.0 * i as f64;
            let angle = (i as f64 * 60.0_f64).to_radians();
            let dlat = miles * angle.cos() / 69.0;
            let dlon = miles * angle.sin() / (69.0 * LAT.to_radians().cos());
            live_feature("ILX", &format!("S{i}"), LON + dlon, LAT + dlat, json!({}))
        })
        .collect();
    let json = feed(features);
    let cells = cells_near(&json, LAT, LON, now());
    assert_eq!(cells.len(), 6);
    assert!(cells
        .windows(2)
        .all(|w| w[0].distance_miles <= w[1].distance_miles));
    let text = segment(&json);
    assert!(
        text.contains("The feed lists 6 storm cells within 60 miles."),
        "{text}"
    );
    assert_eq!(text.matches(" storm about ").count(), 4, "{text}");
    assert!(text.contains("2 more farther away."), "{text}");
    assert!(
        text.contains("about 10 miles north of the selected location"),
        "{text}"
    );
    assert!(!text.contains("about 35 miles"), "{text}");
    assert_speakable(&text);
}

#[test]
fn malformed_features_are_skipped_without_failing_the_segment() {
    let mut no_time = live_feature("ILX", "X1", LON - 0.1, LAT, json!({}));
    no_time["properties"]["valid"] = Value::Null;
    let mut bad_time = live_feature("ILX", "X2", LON - 0.2, LAT, json!({}));
    bad_time["properties"]["valid"] = json!("not a time");
    let mut no_point = live_feature("ILX", "X3", LON - 0.2, LAT, json!({}));
    no_point["geometry"] = Value::Null;
    let good = live_feature("ILX", "OK", LON - 0.29, LAT, json!({}));
    let json = feed(vec![no_time, bad_time, no_point, good]);
    let cells = cells_near(&json, LAT, LON, now());
    assert_eq!(
        cells.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["OK"]
    );
}

#[test]
fn storm_heading_beside_the_place_passes_by_instead_of_arriving() {
    // 15 miles west and 5 miles north, moving due east.
    let json = feed(vec![live_feature(
        "ILX",
        "P1",
        LON - 0.29,
        LAT + 5.0 / 69.0,
        json!({}),
    )]);
    let text = segment(&json);
    assert!(
        text.contains("may pass about 5 miles from the selected location in about 25 minutes"),
        "{text}"
    );
    assert!(!text.contains("pass near"), "{text}");
}

#[test]
fn every_told_phrase_is_plain_speech() {
    let json = feed(vec![live_feature(
        "ILX",
        "Z9",
        LON - 0.29,
        LAT,
        json!({"tvs": "TVS", "meso": "10", "posh": 45, "poh": 90,
               "max_size": 2.5, "max_dbz": 71, "top": 52.4, "sknt": 41}),
    )]);
    let text = segment(&json);
    assert!(text.contains("An intense storm"), "{text}");
    assert!(text.contains("Moving east at 45 miles an hour."), "{text}");
    assert!(text.contains("up to about 2.5 inches"), "{text}");
    assert!(text.contains("Tops near 52,000 feet."), "{text}");
    assert_speakable(&text);
}

/// Records the URL asked for and answers with a fixed result.
struct OneShot {
    asked: Mutex<Vec<String>>,
    answer: Result<Value, HttpError>,
}

impl HttpClient for OneShot {
    fn get_json(&self, url: &str) -> Result<Value, HttpError> {
        self.asked.lock().unwrap().push(url.to_owned());
        self.answer.clone()
    }
}

#[test]
fn us_location_without_a_country_code_still_gets_radar() {
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(feed(vec![])),
    };
    let place = Location::new("Lawrence", 38.97, -95.24);
    let text = local_report(&http, &place, now(), &AtomicBool::new(false))
        .unwrap()
        .unwrap();
    assert_eq!(*http.asked.lock().unwrap(), [STORM_ATTRIBUTES_URL]);
    assert!(
        text.contains("No recent storm cells reported within 60 miles"),
        "{text}"
    );
}

#[test]
fn a_failed_request_is_an_error_not_a_quiet_radar() {
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Err(HttpError::Status {
            url: STORM_ATTRIBUTES_URL.into(),
            status: 503,
        }),
    };
    let place = Location::new("Lawrence", 38.97, -95.24);
    assert!(local_report(&http, &place, now(), &AtomicBool::new(false)).is_err());
}

// ---- Behavior the review flagged on 52ff5c2, fixed on 21f268d. ----

#[test]
// Flagged on 52ff5c2 and fixed by 21f268d: a feed without a features array reads as a quiet radar.
fn a_feed_without_features_is_not_reported_as_quiet() {
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(json!({"type": "FeatureCollection", "error": "backend down"})),
    };
    let place = Location::new("Lawrence", 38.97, -95.24);
    let result = local_report(&http, &place, now(), &AtomicBool::new(false));
    assert!(
        !matches!(&result, Ok(Some(t)) if t.contains("No recent storm cells")),
        "{result:?}"
    );
}

#[test]
// Flagged on 52ff5c2 and fixed by 21f268d: when every nearby radar is stale the segment still says no storms.
fn a_stale_feed_is_not_reported_as_quiet() {
    // The feed stopped updating an hour ago, with a storm 15 miles west.
    let mut json = feed(vec![live_feature(
        "ILX",
        "A1",
        LON - 0.29,
        LAT,
        json!({"valid": stamp(65), "max_dbz": 62}),
    )]);
    json["generated_at"] = json!(stamp(60));
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(json),
    };
    let place = Location::new("Lawrence", LAT, LON).with_country("US");
    let result = local_report(&http, &place, now(), &AtomicBool::new(false));
    assert!(result.is_err(), "{result:?}");
}

#[test]
// Flagged on 52ff5c2 and fixed by 21f268d: a storm 1.5 to 2 miles out is told as about 2 miles and overhead.
fn overhead_wording_does_not_contradict_the_distance() {
    // About 1.7 miles west.
    let json = feed(vec![live_feature("ILX", "O1", LON - 0.033, LAT, json!({}))]);
    let text = segment(&json);
    assert!(
        !(text.contains("about 2 miles from you, overhead")),
        "{text}"
    );
}

#[test]
// Flagged on 52ff5c2 and fixed by 21f268d: only the newest scan's age is told, even when a described cell is much older.
fn an_older_cell_is_not_presented_with_the_newest_scan_time() {
    let json = feed(vec![
        live_feature("ILX", "NEW", LON - 0.29, LAT, json!({"valid": stamp(1)})),
        live_feature("DVN", "OLD", LON + 0.29, LAT, json!({"valid": stamp(28)})),
    ]);
    let text = segment(&json);
    // The 28-minute-old cell needs its own age, or the header must give the oldest.
    assert!(text.contains("28 minutes"), "{text}");
}

// ---- Checked on PR #873 head 949e03f. Ignored tests are still open; run with `-- --ignored`. ----

#[test]
fn radar_check_time_is_spoken_in_the_location_time_zone() {
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(feed(vec![])),
    };
    let mut place = Location::new("Lawrence", LAT, LON).with_country("US");
    place.timezone = Some("America/Chicago".into());
    let text = local_report(&http, &place, now(), &AtomicBool::new(false))
        .unwrap()
        .unwrap();
    assert!(text.contains("checked Jun 01 at 15:10 CDT"), "{text}");
    assert!(!text.contains("UTC"), "{text}");
}

#[test]
#[ignore = "finding P2b: a location without a saved time zone still hears UTC"]
fn radar_check_time_without_a_saved_zone_is_not_utc() {
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(feed(vec![])),
    };
    let place = Location::new("Lawrence", LAT, LON).with_country("US");
    let text = local_report(&http, &place, now(), &AtomicBool::new(false))
        .unwrap()
        .unwrap();
    assert!(!text.contains("UTC"), "{text}");
}

#[test]
// Open on 21f268d, fixed by 949e03f: a computer clock three minutes slow failed the whole segment.
fn a_slightly_slow_computer_clock_still_gets_radar() {
    // IEM stamped the feed and scan one minute ago by its clock; this
    // computer's clock runs three minutes slow, so both look two minutes ahead.
    let slow_now = now() - Duration::minutes(3);
    let http = OneShot {
        asked: Mutex::new(vec![]),
        answer: Ok(feed(vec![live_feature(
            "ILX",
            "A1",
            LON - 0.29,
            LAT,
            json!({"valid": stamp(1)}),
        )])),
    };
    let place = Location::new("Lawrence", LAT, LON).with_country("US");
    let result = local_report(&http, &place, slow_now, &AtomicBool::new(false));
    assert!(matches!(result, Ok(Some(_))), "{result:?}");
}
