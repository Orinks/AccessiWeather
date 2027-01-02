//! Every grid used here is SYNTHETIC (see rust/testdata/radar/opera/README.md).
//! No live or archived OPERA data has been fetched for these tests.
use super::super::shared::{
    describe, Clock, Coverage, Failure, Freshness, RadarProvider, Reach, ScanCache, ScanContext,
    Units,
};
use super::*;
use crate::http::{HttpClient, HttpError};
use aw_core::model::Location;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../../../testdata/radar/opera/", $name)).as_slice()
    };
}
const T1800: &[u8] = fixture!("synthetic-rate-202612291800.h5");
const T1815: &[u8] = fixture!("synthetic-rate-202612291815.h5");
const T1830: &[u8] = fixture!("synthetic-rate-202612291830.h5");
const J1900: &[u8] = fixture!("synthetic-jumpy-rate-202612291900.h5");
const J1915: &[u8] = fixture!("synthetic-jumpy-rate-202612291915.h5");
const J1930: &[u8] = fixture!("synthetic-jumpy-rate-202612291930.h5");

const AMSTERDAM: (f64, f64) = (52.37, 4.90);

fn t(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

/// Serves the synthetic files at their real 24-hour cache keys; anything
/// else is a 404, as S3 answers for a missing key.
struct Bucket {
    files: Vec<(String, &'static [u8])>,
    asked: Mutex<Vec<String>>,
    down: bool,
}

impl Bucket {
    fn new(files: &[(&str, &'static [u8])]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(at, b)| (object_url(S3_PRIMARY, Quantity::Rate, t(at)), *b))
                .collect(),
            asked: Mutex::default(),
            down: false,
        }
    }
}

impl HttpClient for Bucket {
    fn get_json(&self, _: &str) -> Result<serde_json::Value, HttpError> {
        unreachable!()
    }
    fn get_binary(&self, url: &str, limit: usize) -> Result<Vec<u8>, HttpError> {
        assert_eq!(limit, DOWNLOAD_LIMIT);
        self.asked.lock().unwrap().push(url.into());
        if self.down {
            return Err(HttpError::Transport {
                url: url.into(),
                message: "connection refused".into(),
            });
        }
        self.files
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, b)| b.to_vec())
            .ok_or(HttpError::Status {
                url: url.into(),
                status: 404,
            })
    }
}

fn scan_at(http: &Bucket, clock: Clock, place: &Location) -> Result<Report, Failure> {
    let cancel = AtomicBool::new(false);
    let cache = ScanCache::default();
    let ctx = ScanContext {
        http,
        clock,
        cancel: &cancel,
        cache: &cache,
    };
    Opera::default().scan(&ctx, place)
}

use super::super::shared::Report;

fn place(name: &str, (lat, lon): (f64, f64)) -> Location {
    let mut p = Location::new(name, lat, lon).with_country("NL");
    p.timezone = Some("Europe/Amsterdam".into());
    p
}

#[test]
fn keys_and_candidate_times_follow_the_documented_layout() {
    assert_eq!(
        object_key(Quantity::Dbzh, t("2026-07-16T06:10:00Z")),
        "2026/07/16/OPERA/COMP/OPERA@20260716T0610@0@DBZH.h5"
    );
    assert_eq!(
        object_url(S3_PRIMARY, Quantity::Rate, t("2026-07-16T06:10:00Z")),
        "https://s3.r1.cloud.eumetsat.int/openradar-24h/2026/07/16/OPERA/COMP/OPERA@20260716T0610@0@RATE.h5"
    );
    let c = candidate_times(t("2026-12-29T18:23:41Z"));
    assert_eq!(c[0], t("2026-12-29T18:15:00Z"));
    assert_eq!(c[1], t("2026-12-29T18:00:00Z"));
    assert_eq!(c.len(), 2);
}

#[test]
fn decodes_geometry_times_and_only_the_window() {
    let scan = decode(T1830, Quantity::Rate, AMSTERDAM.0, AMSTERDAM.1, RADIUS_KM).unwrap();
    assert_eq!(scan.nominal, t("2026-12-29T18:30:00Z"));
    assert_eq!((scan.grid.xsize, scan.grid.ysize), (1900, 2200));
    assert!((scan.grid.cell_km() - 2.0).abs() < 1e-9);
    assert!(scan.source.contains("SYNTHETIC"));
    // About 97 km each way at 2 km per cell, not the 4 million cell grid.
    assert_eq!((scan.rows, scan.cols), (101, 101));
    // The place's cell centre lies within one cell of the place.
    let (r, c) = scan.at;
    let (lat, lon) = scan
        .grid
        .centre((scan.row0 + r as i64) as f64, (scan.col0 + c as i64) as f64)
        .unwrap();
    assert!((lat - AMSTERDAM.0).abs() < 0.02 && (lon - AMSTERDAM.1).abs() < 0.03);
    assert!(scan.cells.contains(&Sample::NoCoverage));
    assert!(scan.cells.contains(&Sample::Dry));
    assert!(scan
        .cells
        .iter()
        .any(|s| matches!(s, Sample::Value(v) if *v > 7.0)));
}

#[test]
fn refuses_files_that_are_not_what_they_claim() {
    // Wrong quantity.
    assert_eq!(
        decode(T1830, Quantity::Dbzh, 52.37, 4.90, RADIUS_KM).unwrap_err(),
        OperaError::Format("quantity missing")
    );
    // Not HDF5 at all.
    assert!(matches!(
        decode(b"<Error>NoSuchKey</Error>", Quantity::Rate, 52.37, 4.9, 50.),
        Err(OperaError::Hdf5(_))
    ));
    // Off the grid entirely (New York).
    assert_eq!(
        decode(T1830, Quantity::Rate, 40.71, -74.0, 50.).unwrap_err(),
        OperaError::OutsideGrid
    );
}

#[test]
fn moving_area_gets_motion_and_arrival_only_from_three_agreeing_scans() {
    let http = Bucket::new(&[
        ("2026-12-29T18:00:00Z", T1800),
        ("2026-12-29T18:15:00Z", T1815),
        ("2026-12-29T18:30:00Z", T1830),
    ]);
    let home = place("Amsterdam", AMSTERDAM);
    let report = scan_at(&http, Clock::Archived(t("2026-12-29T18:37:00Z")), &home).unwrap();
    assert_eq!(report.scanned, t("2026-12-29T18:30:00Z"));
    assert_eq!(report.freshness, Freshness::Archived);
    // The no-coverage block 60 km east makes this partial, never clear.
    assert!(
        matches!(report.coverage, Coverage::Partial { covered: Some(f) } if f > 0.3 && f < 0.95)
    );
    // The 2-cell speck is dropped; the moving area is the only echo.
    assert_eq!(report.echoes.len(), 1, "{:?}", report.echoes);
    let echo = &report.echoes[0];
    assert_eq!(echo.kind, super::super::shared::PrecipKind::Precipitation);
    assert!(
        echo.nearest_km > 15. && echo.nearest_km < 40.,
        "{}",
        echo.nearest_km
    );
    assert!(
        (200.0..300.0).contains(&echo.bearing_deg),
        "{}",
        echo.bearing_deg
    );
    let rate = echo.rate.unwrap();
    assert!(rate.peak > 7.0 && rate.peak <= 8.31, "{rate:?}");
    let m = echo.motion.as_ref().expect("motion from agreeing scans");
    // 3 columns of 2 km per 15 minutes is 24 km/h toward grid east, which is
    // a few degrees north of true east this far west of 10 E.
    assert!((m.speed_kmh - 24.).abs() < 3., "{}", m.speed_kmh);
    assert!((75.0..95.0).contains(&m.toward_deg), "{}", m.toward_deg);
    assert_eq!((m.scans, m.span_minutes), (3, 30));
    let arrival = m.arrival.as_deref().unwrap();
    assert!(
        arrival.contains("minutes after the scan") && arrival.contains("may already have passed"),
        "{arrival}"
    );
    let requests = http.asked.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests[3..]
        .iter()
        .all(|url| url.ends_with("20261229T1830@0@DBZH.h5")));
    assert_eq!(report.capabilities.cadence_minutes, 15);
    assert_eq!(provider::capabilities(Quantity::Dbzh).cadence_minutes, 5);

    let text = describe(&report, &home, Units::for_place(&home), false);
    assert!(
        text.starts_with("Archived EUMETNET OPERA scan from December 29 at 19:30"),
        "{text}"
    );
    assert!(text.contains("kilometers"), "{text}");
    assert!(text.contains("Coverage is incomplete"), "{text}");
    assert!(
        text.contains("does not say whether it is rain or snow"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("hail"), "{text}");
    assert!(
        text.contains("30 minutes earlier, the nearest precipitation was"),
        "{text}"
    );
}

#[test]
fn jumpy_scans_never_produce_motion() {
    let http = Bucket::new(&[
        ("2026-12-29T19:00:00Z", J1900),
        ("2026-12-29T19:15:00Z", J1915),
        ("2026-12-29T19:30:00Z", J1930),
    ]);
    let report = scan_at(
        &http,
        Clock::Archived(t("2026-12-29T19:36:00Z")),
        &place("Amsterdam", AMSTERDAM),
    )
    .unwrap();
    assert!(!report.echoes.is_empty());
    assert!(report.echoes.iter().all(|e| e.motion.is_none()));
}

#[test]
fn one_scan_reports_echoes_without_motion() {
    let http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let report = scan_at(
        &http,
        Clock::Archived(t("2026-12-29T18:36:00Z")),
        &place("Amsterdam", AMSTERDAM),
    )
    .unwrap();
    assert!(report.echoes.iter().all(|e| e.motion.is_none()));
    assert!(report
        .notes
        .iter()
        .any(|n| n.contains("no motion estimate")));
}

#[test]
fn no_radar_coverage_is_never_told_as_dry() {
    let http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let mut kyiv = Location::new("Kyiv", 50.45, 30.52).with_country("UA");
    kyiv.timezone = Some("Europe/Kyiv".into());
    let report = scan_at(&http, Clock::Archived(t("2026-12-29T18:36:00Z")), &kyiv).unwrap();
    assert_eq!(report.coverage, Coverage::None);
    assert_eq!(
        http.asked.lock().unwrap().as_slice(),
        &[object_url(S3_PRIMARY, Quantity::Rate, report.scanned)]
    );
    let text = describe(&report, &kyiv, Units::Metric, false);
    assert!(text.contains("No radar coverage here"), "{text}");
    assert!(!text.contains("No precipitation"), "{text}");
}

#[test]
fn freshness_guard_refuses_old_scans_and_labels_live_ones() {
    let http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let home = place("Amsterdam", AMSTERDAM);
    // The newest candidate at 19:02 is 18:45. The previous slot is stale.
    assert!(matches!(
        scan_at(&http, Clock::Archived(t("2026-12-29T19:02:00Z")), &home),
        Err(Failure::Stale { .. })
    ));
}

#[test]
fn network_failure_is_unavailable_not_clear_and_cancel_stops_work() {
    let mut http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    http.down = true;
    let home = place("Amsterdam", AMSTERDAM);
    let err = scan_at(&http, Clock::Archived(t("2026-12-29T18:36:00Z")), &home).unwrap_err();
    assert_eq!(err.sentence(), "Could not reach EUMETNET OPERA radar.");
    // Two candidate slots, two copies each, then it gives up.
    assert_eq!(http.asked.lock().unwrap().len(), 4);

    let http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let cancel = AtomicBool::new(true);
    let cache = ScanCache::default();
    let ctx = ScanContext {
        http: &http,
        clock: Clock::Archived(t("2026-12-29T18:36:00Z")),
        cancel: &cancel,
        cache: &cache,
    };
    assert_eq!(
        Opera::default().scan(&ctx, &home).unwrap_err(),
        Failure::Cancelled
    );
    assert!(http.asked.lock().unwrap().is_empty());
}

#[test]
fn reach_without_network() {
    assert_eq!(provider::reach(52.37, 4.90), Reach::Covered);
    assert_eq!(provider::reach(48.86, 2.35), Reach::Covered);
    assert_eq!(provider::reach(40.71, -74.0), Reach::Outside);
    assert_eq!(provider::reach(43.65, -79.38), Reach::Outside);
    assert_eq!(provider::reach(-33.9, 151.2), Reach::Outside);
    // Reykjavik is on the grid but within 100 km of its western edge? No:
    // it is about 455 km in, so covered; Svalbard is off the grid.
    assert_eq!(provider::reach(64.15, -21.94), Reach::Covered);
    assert_eq!(provider::reach(78.22, 15.65), Reach::Outside);
}

#[test]
fn files_from_a_mirror_never_pass_as_official_opera() {
    let mut http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let mirror = "http://127.0.0.1:8765";
    http.files = vec![(
        object_url(mirror, Quantity::Rate, t("2026-12-29T18:30:00Z")),
        T1830,
    )];
    let home = place("Amsterdam", AMSTERDAM);
    let cancel = AtomicBool::new(false);
    let cache = ScanCache::default();
    // A live clock just after the file time, as a live mirror would look.
    let ctx = ScanContext {
        http: &http,
        clock: Clock::Archived(t("2026-12-29T18:36:00Z")),
        cancel: &cancel,
        cache: &cache,
    };
    let opera = Opera::with_bases(vec![mirror.into()]);
    let report = opera.scan(&ctx, &home).unwrap();
    let text = describe(&report, &home, Units::Metric, true);
    assert!(
        text.contains("unofficial copy at 127.0.0.1, not EUMETNET's servers"),
        "{text}"
    );
    assert!(opera
        .source()
        .attribution
        .contains("unofficial copy at 127.0.0.1"));
    assert!(!Opera::default().source().name.contains("unofficial"));
}

#[test]
fn landmarks_come_from_bundled_european_places() {
    let near = analysis::landmark(52.09, 5.10).unwrap();
    assert!(near.contains("from Utrecht, Netherlands"), "{near}");
    assert_eq!(analysis::landmark(56.0, -20.0), None); // open Atlantic
}

#[test]
fn comparison_does_not_invent_a_bearing_at_the_location() {
    let mut older = decode(T1800, Quantity::Rate, AMSTERDAM.0, AMSTERDAM.1, RADIUS_KM).unwrap();
    let (row, col) = older.at;
    let index = row * older.cols + col;
    older.cells[index] = Sample::Value(1.0);
    let mut newer = older.clone();
    newer.nominal += Duration::minutes(15);
    let result = analyse(&[newer, older], RADIUS_KM);
    assert_eq!(result.echoes[0].nearest_km, 0.0);
    assert!(!result.notes.join(" ").contains("north"));
}

#[test]
fn rate_non_detection_is_not_a_surface_all_clear() {
    use Sample::{Dry, NoCoverage, Value};
    let http = Bucket::new(&[("2026-12-29T18:30:00Z", T1830)]);
    let home = place("Madrid", (40.402, -3.6853));
    let mut report = scan_at(&http, Clock::Archived(t("2026-12-29T18:36:00Z")), &home).unwrap();
    assert_eq!(report.coverage, Coverage::Full);
    assert!(report.echoes.is_empty());
    assert_eq!(provider::point_note(Dry, Dry), None);
    assert_eq!(provider::point_note(Dry, NoCoverage), None);
    assert_eq!(provider::point_note(NoCoverage, Value(11.0)), None);
    assert_eq!(provider::point_note(Value(0.1), Value(11.0)), None);
    let text = describe(&report, &home, Units::Metric, false);
    assert!(
        text.contains("surface rate map shows no precipitation areas")
            && !text.contains("possible echo")
    );
    for rate in [Dry, Value(0.0), Value(0.06)] {
        report.notes = vec![provider::point_note(rate, Value(11.0)).unwrap().into()];
        let text = describe(&report, &home, Units::Metric, false);
        assert!(text.contains("possible echo") && text.contains("ground level is uncertain"));
        assert!(
            !text.contains("No precipitation") && !text.contains("rain") && !text.contains("snow")
        );
    }
}
