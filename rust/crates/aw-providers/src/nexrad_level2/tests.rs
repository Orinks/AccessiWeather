//! Tests on genuine NOAA NEXRAD Level II data; see
//! `testdata/radar/level2/README.md` for provenance. Tests marked synthetic
//! build radials by hand to reach cases the archive files don't show.

use super::decode::{
    decode, DecodeLimits, Gate, Moment, MomentName, Radial, SiteLocation, Sweep, Volume,
};
use super::velocity::{analyse, Direction, Lookup, Reading, VelocityReport};
use chrono::{Duration, TimeZone, Utc};

pub(crate) const ARCHIVED: &[u8] =
    include_bytes!("../../../../testdata/radar/level2/KGRR20240508_000303_V06_doppler05.ar2");
pub(crate) const LIVE_CHUNKS: &[u8] =
    include_bytes!("../../../../testdata/radar/level2/KGRR_431_20261229-235222_chunks.bin");
/// Census interior points (2024 Gazetteer, rounded).
pub(crate) const JACKSON_MI: (f64, f64) = (42.2459, -84.4013);
pub(crate) const BATTLE_CREEK_MI: (f64, f64) = (42.3212, -85.1797);
pub(crate) const GRAND_RAPIDS_MI: (f64, f64) = (42.9615, -85.6557);

fn report(volume: &Volume, at: (f64, f64)) -> VelocityReport {
    match analyse(volume, at.0, at.1) {
        Lookup::Report(r) => *r,
        other => panic!("expected a report, got {other:?}"),
    }
}

#[test]
fn archived_volume_decodes_with_site_and_doppler_sweep() {
    let v = decode(ARCHIVED, &DecodeLimits::default()).unwrap();
    assert_eq!(v.icao, "KGRR");
    assert_eq!(
        v.start,
        Some(Utc.with_ymd_and_hms(2024, 5, 8, 0, 3, 3).unwrap() + Duration::milliseconds(270))
    );
    assert_eq!(v.vcp, Some(212));
    let site = v.site.unwrap();
    assert!((site.latitude - 42.8939).abs() < 1e-3 && (site.longitude + 85.5449).abs() < 1e-3);
    // Surveillance cut (dual-pol, no velocity) then the Doppler cut, each
    // 240 of 720 radials: the fixture keeps two whole records of each.
    assert_eq!(v.sweeps.len(), 2);
    assert!(
        v.sweeps[0].has(MomentName::CorrelationCoefficient)
            && !v.sweeps[0].has(MomentName::Velocity)
    );
    let s = &v.sweeps[1];
    assert_eq!((s.elevation_number, s.radials.len()), (2, 240));
    assert!(s.has(MomentName::Velocity) && s.has(MomentName::Reflectivity));
    let r = &s.radials[0];
    assert_eq!(r.nyquist_ms, Some(25.6));
    assert!(v.has_complete_velocity_sweep());
    let vel = r.moment(MomentName::Velocity).unwrap();
    assert_eq!(
        (vel.first_gate_m, vel.gate_spacing_m, vel.raw.len()),
        (2125.0, 250.0, 1192)
    );
    assert!(!v.truncated);
}

#[test]
fn archived_rain_near_jackson_moves_away_from_the_radar() {
    let v = decode(ARCHIVED, &DecodeLimits::default()).unwrap();
    let r = report(&v, JACKSON_MI);
    assert!(r.sweep_complete);
    assert!((r.range_km - 117.0).abs() < 2.0, "{}", r.range_km);
    let Reading::Consistent {
        median_ms,
        possibly_aliased,
        ..
    } = r.reading
    else {
        panic!("{:?}", r.reading)
    };
    assert!((4.0..5.0).contains(&median_ms), "{median_ms}");
    assert!(!possibly_aliased);
    assert_eq!(r.direction(), Some(Direction::AwayFromRadar));
    assert!(r.gates.precipitation * 2 >= r.gates.valid);
    assert!(r.dual_pol_checked);
    let at = r.scanned;
    let text = r.summary("8:03 PM EDT", at);
    assert!(text.contains("73 miles northwest of you"), "{text}");
    assert!(
        text.contains("moving away from the radar at about 10 miles per hour"),
        "{text}"
    );
    assert!(text.contains("pointing southeast"), "{text}");
    assert!(
        text.contains("not a surface wind reading and not a warning"),
        "{text}"
    );
    assert!(!text.contains("minutes old"));
    assert!(r
        .summary("x", at + Duration::minutes(20))
        .contains("20 minutes old"));
}

#[test]
fn live_clear_air_chunks_are_no_echoes_never_dry() {
    let v = decode(LIVE_CHUNKS, &DecodeLimits::default()).unwrap();
    assert_eq!(
        v.start.unwrap().format("%Y%m%d%H%M%S").to_string(),
        "20261229235222"
    );
    assert_eq!(v.vcp, Some(35));
    let r = report(&v, GRAND_RAPIDS_MI);
    assert_eq!(r.reading, Reading::NoEchoes);
    assert!(r.dual_pol_checked);
    let text = r.summary("6:53 PM EST", r.scanned);
    assert!(text.contains("does not mean it is dry"), "{text}");
    assert!(!text.contains("moving"));
}

#[test]
fn far_places_are_out_of_range() {
    let v = decode(ARCHIVED, &DecodeLimits::default()).unwrap();
    // Denver.
    assert!(matches!(
        analyse(&v, 39.74, -104.99),
        Lookup::OutOfRange { .. }
    ));
}

#[test]
fn a_cut_off_download_keeps_what_arrived_and_says_incomplete() {
    let cut = &ARCHIVED[..ARCHIVED.len() - 50_000];
    let v = decode(cut, &DecodeLimits::default()).unwrap();
    assert!(v.truncated);
    assert!(v.sweeps[1].radials.len() < 240);
    let r = report(&v, JACKSON_MI);
    assert!(!r.sweep_complete);
    assert!(r.summary("x", r.scanned).contains("still incomplete"));
    // Not even one record: an error, not an empty volume.
    assert!(decode(&ARCHIVED[..4000], &DecodeLimits::default()).is_err());
}

#[test]
fn limits_bound_range_and_decompression() {
    let small = DecodeLimits {
        max_range_km: 50.0,
        ..Default::default()
    };
    let v = decode(ARCHIVED, &small).unwrap();
    let vel = v.sweeps[1].radials[0].moment(MomentName::Velocity).unwrap();
    assert!(vel.range_m(vel.raw.len() - 1) <= 50_000.0);
    let tight = DecodeLimits {
        max_record_bytes: 100_000,
        ..Default::default()
    };
    assert!(decode(ARCHIVED, &tight).is_err());
    let first = DecodeLimits {
        max_elevation_number: Some(1),
        ..Default::default()
    };
    let v = decode(ARCHIVED, &first).unwrap();
    assert!(v.sweeps.iter().all(|s| s.elevation_number == 1));
    assert!(matches!(
        analyse(&v, JACKSON_MI.0, JACKSON_MI.1),
        Lookup::NoVelocity { .. }
    ));
}

/// Synthetic: one sweep of 360 one-degree radials, every gate `v(azimuth, range)`.
fn synthetic(v: impl Fn(f32, f32) -> u16, nyquist: f32) -> Volume {
    let time = Utc.with_ymd_and_hms(2026, 12, 30, 0, 0, 0).unwrap();
    let radials = (0..360)
        .map(|az| {
            let moment = |name, f: &dyn Fn(f32) -> u16| Moment {
                name,
                first_gate_m: 2125.0,
                gate_spacing_m: 250.0,
                scale: 2.0,
                offset: 129.0,
                raw: (0..600).map(|i| f(2125.0 + 250.0 * i as f32)).collect(),
            };
            Radial {
                time,
                azimuth_deg: az as f32 + 0.5,
                azimuth_spacing_deg: 1.0,
                elevation_deg: 0.5,
                elevation_number: 2,
                status: if az == 359 { 2 } else { 1 },
                nyquist_ms: Some(nyquist),
                unambiguous_range_km: Some(466.0),
                moments: vec![
                    moment(MomentName::Velocity, &|r| v(az as f32, r)),
                    // 30 dBZ everywhere (raw = dbz*2 + 66).
                    moment(MomentName::Reflectivity, &|_| 126),
                ],
            }
        })
        .collect();
    Volume {
        icao: "KTST".into(),
        start: Some(time),
        vcp: Some(212),
        site: Some(SiteLocation {
            latitude: 40.0,
            longitude: -90.0,
            antenna_height_m: 200.0,
        }),
        sweeps: vec![Sweep {
            elevation_number: 2,
            radials,
        }],
        decompressed_bytes: 0,
        truncated: false,
    }
}

fn raw(ms: f32) -> u16 {
    (ms * 2.0 + 129.0).round() as u16
}

#[test]
fn synthetic_side_by_side_inbound_and_outbound_is_mixed_not_interpreted() {
    // A place 50 km due east; azimuths north of 90 degrees inbound, south outbound.
    let v = synthetic(|az, _| if az < 90.0 { raw(-20.0) } else { raw(20.0) }, 30.0);
    let r = report(&v, (40.0, -90.0 + 50.0 / 85.0));
    assert!(
        matches!(r.reading, Reading::Mixed { .. }),
        "{:?}",
        r.reading
    );
    let text = r.summary("x", r.scanned);
    assert!(
        text.contains("no single direction") && text.contains("official warnings"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("tornado") && !text.contains("rotation"));
    assert!(r.toward_p90_ms.is_some() && r.away_p90_ms.is_some());
}

#[test]
fn synthetic_values_near_nyquist_are_flagged_as_possibly_folded() {
    let v = synthetic(|_, _| raw(-24.0), 25.0);
    let r = report(&v, (40.0, -90.0 + 50.0 / 85.0));
    assert!(matches!(
        r.reading,
        Reading::Consistent {
            possibly_aliased: true,
            ..
        }
    ));
    assert_eq!(r.direction(), Some(Direction::TowardRadar));
    let text = r.summary("x", r.scanned);
    assert!(
        text.contains("toward the radar")
            && text.contains("pointing west")
            && text.contains("may be folded"),
        "{text}"
    );
}

#[test]
fn synthetic_range_folded_area_is_unknown() {
    let v = synthetic(|_, _| 1, 25.0);
    let r = report(&v, (40.0, -89.4));
    assert_eq!(r.reading, Reading::RangeFolded);
    assert!(r
        .summary("x", r.scanned)
        .contains("motion there is unknown"));
    assert_eq!(
        super::decode::Gate::RangeFolded,
        v.sweeps[0].radials[0]
            .moment(MomentName::Velocity)
            .unwrap()
            .gate(0)
            .unwrap()
    );
    let _ = Gate::BelowThreshold;
}
