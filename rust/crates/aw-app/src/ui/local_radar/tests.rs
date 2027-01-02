use super::*;
#[test]
fn broadcast_respects_grid_age_without_extending_storm_lifetime() {
    let mut snapshot = sample();
    let report = snapshot.precipitation.as_mut().unwrap();
    report.capabilities.max_age_minutes = 30;
    let at = report.scanned;
    assert_eq!(
        snapshot.broadcast_expiry(at),
        at + chrono::Duration::minutes(15)
    );
    snapshot.storms = Err("Unavailable".into());
    assert_eq!(
        snapshot.broadcast_expiry(at),
        at + chrono::Duration::minutes(30)
    );
}

#[test]
fn refresh_restores_tracks_and_overlapping_areas_only() {
    let keys = [
        RowKey::Overview,
        RowKey::Storm("KX".into(), "A1".into()),
        RowKey::Area(PrecipKind::Snow, vec![3, 4, 5]),
    ];
    assert_eq!(selection(&keys, Some(&keys[1])), 1);
    assert_eq!(
        selection(&keys, Some(&RowKey::Storm("KY".into(), "A1".into()))),
        0
    );
    assert_eq!(
        selection(&keys, Some(&RowKey::Area(PrecipKind::Snow, vec![2, 3, 4]))),
        2
    );
    assert_eq!(
        selection(&keys, Some(&RowKey::Area(PrecipKind::Snow, vec![1, 2, 3]))),
        0
    );
    assert_eq!(
        selection(&keys, Some(&RowKey::Area(PrecipKind::Rain, vec![3, 4, 5]))),
        0
    );
}

#[test]
fn single_pixel_group_keeps_every_rate_and_hail_stays_separate() {
    let mut report = sample().precipitation.unwrap();
    let base = report.echoes[0].clone();
    let single = |kind, rate: Option<f64>| Echo {
        kind,
        points: 1,
        rate: rate.map(|peak| shared::Rate {
            peak,
            here: None,
            measure: shared::RateMeasure::Rainfall,
            complete: true,
        }),
        ..base.clone()
    };
    report.echoes = vec![
        single(PrecipKind::Rain, Some(1.)),
        single(PrecipKind::Rain, Some(42.)),
        single(PrecipKind::HailIndication, None),
        single(PrecipKind::HailIndication, None),
        single(PrecipKind::Snow, None),
    ];
    let rows = precipitation_rows(&report, Units::Imperial);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].key, RowKey::Isolated(PrecipKind::Rain));
    assert!(rows[0].details.contains("1.0 millimeters"));
    assert!(rows[0].details.contains("42.0 millimeters"));
    assert!(rows[0].label.contains("42.0 millimeters"));
    assert!(rows[1].label.contains("Hail") && rows[2].label.contains("Hail"));
    assert!(rows[3].label.contains("Snow"));
}

#[test]
fn zero_tracked_storms_preserves_ordinary_rain_and_snow() {
    let mut snapshot = sample();
    snapshot.storms.as_mut().unwrap().cells.clear();
    let place = Location::new("Home", 40., -90.).with_country("US");
    let (_, text, _) = snapshot.broadcast(&place, true, Clock::Live);
    assert!(text.contains("No recent storm cells reported"));
    assert!(text.contains("Rain, nearest edge about 7 miles northwest, heaviest estimated rate in this area 3.2 millimeters per hour"));
    assert!(text.contains("Snow, nearest edge about 33 miles north"));
    assert!(!text.contains("No precipitation"));
}
#[test]
fn local_radar_layers_fail_independently_without_a_false_clear() {
    let place = Location::new("Home", 40., -90.).with_country("US");
    let mut snapshot = sample();
    snapshot.storms = Err("Storm table unavailable.".into());
    let (_, text, msg) = snapshot.broadcast(&place, true, Clock::Live);
    assert!(
        text.contains("Rain")
            && text.contains("Snow")
            && text.contains("unavailable")
            && msg.contains("Partial")
    );
    snapshot.precipitation = Err("Grid unavailable.".into());
    let (_, text, msg) = snapshot.broadcast(&place, false, Clock::Live);
    assert!(
        msg.contains("unavailable")
            && !text.contains("No recent")
            && !text.contains("No precipitation")
    );
    snapshot.storms = sample().storms;
    let (_, text, msg) = snapshot.broadcast(&place, true, Clock::Live);
    assert!(msg.contains("Partial") && text.contains("hail") && text.contains("Grid unavailable"));
}

fn battle_creek_doppler() -> (Location, Report) {
    use aw_providers::nexrad_level2::{decode, provider};
    let bytes = include_bytes!(
        "../../../../../testdata/radar/level2/KGRR20240508_000303_V06_doppler05.ar2"
    );
    let volume = decode::decode(bytes, &decode::DecodeLimits::default()).unwrap();
    let mut place = Location::new("Battle Creek", 42.3212, -85.1797).with_country("US");
    place.timezone = Some("America/Detroit".into());
    let at: DateTime<Utc> = "2024-05-08T00:05:00Z".parse().unwrap();
    let report = provider::build_report(&volume, &place, Clock::Archived(at)).unwrap();
    (place, report)
}

#[test]
fn expired_precipitation_does_not_hide_fresh_doppler() {
    let (place, velocity) = battle_creek_doppler();
    let now = velocity.scanned + chrono::Duration::minutes(1);
    let mut snapshot = sample();
    snapshot.storms = Err("Storm tracking unavailable.".into());
    snapshot.precipitation.as_mut().unwrap().scanned = now - chrono::Duration::minutes(15);
    snapshot.doppler = Ok(velocity);
    let (checked, text, _) = snapshot.broadcast(&place, true, Clock::Archived(now));
    assert!(text.contains("KGRR") && !text.contains("Rain"), "{text}");
    assert!(snapshot.broadcast_expiry(checked) > now);
}

#[test]
fn idle_doppler_only_expires_on_the_first_tick_at_its_limit() {
    let (place, report) = battle_creek_doppler();
    let limit = report.scanned + chrono::Duration::minutes(15);
    let mut snapshot = Snapshot::from_layers(
        Err("Storm tracking unavailable.".into()),
        Err(shared::Failure::Stale {
            scanned: report.scanned - chrono::Duration::minutes(5),
        }),
        Ok(report),
    );
    assert_eq!(
        snapshot.precipitation.as_ref().unwrap_err(),
        "The precipitation map is out of date."
    );
    assert!(!snapshot.expire_layers(limit - chrono::Duration::seconds(1)));
    assert_eq!(snapshot.doppler.as_ref().unwrap().echoes.len(), 1);
    assert!(snapshot.expire_layers(limit));
    assert!(snapshot.doppler.as_ref().unwrap_err().contains("expired"));
    let later = limit + chrono::Duration::seconds(30);
    assert!(!snapshot.expire_layers(later));
    let (_, text, status) = snapshot.broadcast(&place, true, Clock::Archived(later));
    assert!(status.contains("unavailable"));
    assert!(!text.contains("KGRR") && !text.contains("No precipitation"));
}

#[test]
fn idle_layers_expire_independently_in_scan_order() {
    let (_, report) = battle_creek_doppler();
    let at = report.scanned;
    let mut snapshot = sample();
    snapshot.storms.as_mut().unwrap().checked = at + chrono::Duration::minutes(5);
    snapshot.precipitation.as_mut().unwrap().scanned = at + chrono::Duration::minutes(3);
    snapshot.doppler = Ok(report);
    assert!(snapshot.expire_layers(at + chrono::Duration::minutes(16)));
    assert!(snapshot.doppler.is_err());
    assert!(snapshot.storms.is_ok() && snapshot.precipitation.is_ok());
    assert!(snapshot.expire_layers(at + chrono::Duration::minutes(18)));
    assert!(snapshot.precipitation.is_err() && snapshot.storms.is_ok());
    assert!(snapshot.expire_layers(at + chrono::Duration::minutes(20)));
    assert!(snapshot.storms.is_err());
}

#[test]
fn doppler_only_broadcast_reports_partial_coverage_and_skips_expired_velocity() {
    let (place, report) = battle_creek_doppler();
    let at = report.scanned;
    let mut snapshot = Snapshot::from_layers(
        Err("Storm tracking unavailable.".into()),
        Err(shared::Failure::Unavailable(
            "Radar data could not be downloaded.".into(),
        )),
        Ok(report),
    );
    let (time, text, status) = snapshot.broadcast(&place, true, Clock::Archived(at));
    assert_eq!(time, at);
    assert!(
        status.contains("Archived") && status.contains("Doppler"),
        "{status}"
    );
    assert!(
        text.contains("KGRR") && text.contains("not total wind"),
        "{text}"
    );
    assert!(
        text.contains("precipitation map is unavailable") && !text.contains("No precipitation")
    );
    let later = at + chrono::Duration::minutes(15);
    let (_, text, status) = snapshot.broadcast(&place, true, Clock::Archived(later));
    assert!(status.contains("unavailable") && !text.contains("KGRR"));
    let report = snapshot.doppler.as_mut().unwrap();
    report.scanned = Utc::now();
    report.freshness = shared::Freshness::Live { age_minutes: 0 };
    report.notes.clear();
    let (_, text, status) = snapshot.broadcast(&place, true, Clock::Live);
    assert!(
        status.contains("Partial") && status.contains("Doppler"),
        "{status}"
    );
    assert!(text.contains("KGRR") && !text.contains("No recent storm cells"));
}

#[test]
fn broadcast_adds_doppler_after_precipitation_and_skips_it_when_missing() {
    let (place, report) = battle_creek_doppler();
    let at = report.scanned + chrono::Duration::minutes(1);
    let mut snapshot = sample();
    snapshot.doppler = Ok(report);
    let (time, text, _) = snapshot.broadcast(&place, true, Clock::Archived(at));
    let grid = text.find("Rain").unwrap();
    let doppler = text
        .find("Archived NOAA NEXRAD Doppler radar scan")
        .unwrap();
    assert!(grid < doppler, "{text}");
    assert!(
        text.contains("not total wind") && text.contains("KGRR"),
        "{text}"
    );
    assert!(time < "2024-05-08T00:03:45Z".parse::<DateTime<Utc>>().unwrap());
    snapshot.doppler = Err("Doppler velocity: Radar check stopped.".into());
    let (_, text, _) = snapshot.broadcast(&place, true, Clock::Live);
    assert!(!text.contains("Doppler"), "{text}");
}

#[test]
fn doppler_is_silent_outside_the_us_and_says_why_inside() {
    let http = aw_providers::http::FixtureClient::new();
    let cache = ScanCache::default();
    let cancel = AtomicBool::new(false);
    let london = Location::new("London", 51.5, -0.12).with_country("GB");
    assert_eq!(
        doppler(&http, &london, Clock::Live, &cache, &cancel),
        Err(String::new())
    );
    // Far from every NEXRAD but in the US: say so.
    let pacific = Location::new("Wake Island", 19.28, 166.65).with_country("US");
    let msg = doppler(&http, &pacific, Clock::Live, &cache, &cancel).unwrap_err();
    assert!(msg.contains("none is in range"), "{msg}");
    assert!(http.request_log().is_empty());
}

#[test]
fn places_without_a_radar_source_are_refused_up_front() {
    assert!(covered(
        &Location::new("New York", 40.71, -74.01).with_country("US")
    ));
    assert!(!covered(
        &Location::new("Sydney", -33.87, 151.21).with_country("AU")
    ));
}

#[test]
fn regional_maps_skip_us_cell_errors_but_keep_map_limits() {
    for place in [
        Location::new("Halifax", 44.65, -63.57).with_country("CA"),
        Location::new("Amsterdam", 52.37, 4.9).with_country("NL"),
    ] {
        let mut snap = sample();
        snap.storms = Err(String::new());
        let (_, text, status) = snap.broadcast(&place, true, Clock::Live);
        assert!(
            text.contains(&place.name) && text.contains("Rain") && !text.contains("Storm tracking")
        );
        assert!(status.contains("US only") && !status.contains("Partial"));
        snap.precipitation = Err("No coverage here.".into());
        let (_, text, status) = snap.broadcast(&place, true, Clock::Live);
        assert!(
            text.contains("No coverage")
                && !text.contains("No recent")
                && status.contains("unavailable")
        );
    }
}
#[test]
fn missing_or_expired_us_cells_do_not_erase_the_map_or_suggest_zero_cells() {
    let place = Location::new("San Diego", 32.7157, -117.1611).with_country("US");
    let mut snap = sample();
    snap.storms.as_mut().unwrap().checked = Utc::now() - chrono::Duration::minutes(16);
    let (_, text, status) = snap.broadcast(&place, true, Clock::Live);
    assert!(
        text.contains("San Diego")
            && text.contains("expired")
            && text.contains("Rain")
            && status.contains("Partial")
    );
    snap.storms = Err("Storm tracking could not be reached.".into());
    let (_, text, _) = snap.broadcast(&place, true, Clock::Live);
    assert!(
        text.contains("San Diego")
            && text.contains("could not be reached")
            && !text.contains("No recent")
    );
}
