//! NOAA MRMS as a shared [`RadarProvider`]. The live feed is NOAA's MRMS web
//! server. The same files are mirrored to the NOAA Open Data Dissemination
//! bucket on AWS (`noaa-mrms-pds`), which serves both as a fallback for the
//! live feed and as the source for archived replays at an exact timestamp.
use super::super::shared::{
    freshness, Basis, Capabilities, Clock, Coverage, Echo, Failure, Motion, PrecipKind,
    RadarProvider, Rate, RateMeasure, Reach, Report, ScanContext, SourceInfo, KM_PER_MILE,
};
use super::{
    decode_pixels, field, Area, DateTime, History, Location, Mosaic, Product, Utc, LIMIT,
    RADIUS_MILES,
};
use chrono::Duration;

pub const LIVE: &str = "https://mrms.ncep.noaa.gov/2D";
pub const ARCHIVE: &str = "https://noaa-mrms-pds.s3.amazonaws.com";
const LIST_LIMIT: usize = 512 * 1024;
/// Earlier scans used for comparison and motion, in minutes before the scan.
const PRIORS: [i64; 3] = [30, 8, 4];

#[derive(Clone, Copy)]
enum Kind {
    Flag,
    Rate,
    Quality,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Flag => "PrecipFlag",
            Kind::Rate => "PrecipRate",
            Kind::Quality => "RadarQualityIndex",
        }
    }
}

fn live_url(kind: Kind, at: DateTime<Utc>) -> String {
    let k = kind.name();
    format!(
        "{LIVE}/{k}/MRMS_{k}_00.00_{}.grib2.gz",
        at.format("%Y%m%d-%H%M%S")
    )
}

pub fn archive_url(rate: bool, at: DateTime<Utc>) -> String {
    archive(if rate { Kind::Rate } else { Kind::Flag }, at)
}

fn archive(kind: Kind, at: DateTime<Utc>) -> String {
    let k = kind.name();
    format!(
        "{ARCHIVE}/CONUS/{k}_00.00/{}/MRMS_{k}_00.00_{}.grib2.gz",
        at.format("%Y%m%d"),
        at.format("%Y%m%d-%H%M%S")
    )
}

/// One scan's downloads. Remembers when the main MRMS server has failed so
/// the remaining files come straight from the mirror.
struct Fetch<'a, 'b> {
    ctx: &'a ScanContext<'b>,
    live: std::cell::Cell<bool>,
}

impl<'b> std::ops::Deref for Fetch<'_, 'b> {
    type Target = ScanContext<'b>;
    fn deref(&self) -> &ScanContext<'b> {
        self.ctx
    }
}

/// NOAA MRMS surface precipitation type and rate for the contiguous US.
#[derive(Default)]
pub struct Mrms;

pub fn source() -> SourceInfo {
    SourceInfo {
        id: "noaa-mrms",
        name: "NOAA MRMS".into(),
        attribution: "NOAA/NSSL Multi-Radar Multi-Sensor (MRMS), via NOAA and the NOAA Open Data Dissemination program".into(),
        licence: "US government public domain".into(),
        info_url: "https://www.nssl.noaa.gov/projects/mrms/".into(),
    }
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        basis: Basis::RadarDerived,
        precipitation_type: true,
        rate: true,
        reflectivity: false,
        motion: true,
        radial_velocity: false,
        resolution_km: 1.,
        cadence_minutes: 2,
        max_age_minutes: 15,
    }
}

impl RadarProvider for Mrms {
    fn source(&self) -> SourceInfo {
        source()
    }
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }
    fn reach(&self, place: &Location) -> Reach {
        if !place.valid_coordinates()
            || !super::super::shared::is_us(place)
            || !(20.0..55.).contains(&place.latitude)
            || !(-130.0..-60.).contains(&place.longitude)
        {
            Reach::Outside
        } else if place.latitude > 49.5 || place.latitude < 24. || place.longitude > -67. {
            Reach::Edge
        } else {
            Reach::Covered
        }
    }
    fn scan(&self, ctx: &ScanContext<'_>, place: &Location) -> Result<Report, Failure> {
        if self.reach(place) == Reach::Outside {
            return Err(Failure::OutsideCoverage);
        }
        let ctx = &Fetch {
            ctx,
            live: std::cell::Cell::new(true),
        };
        let (scanned, pixels) = latest_flag(ctx)?;
        let caps = capabilities();
        let fresh = freshness(scanned, ctx.clock, &caps)?;
        let mut mosaic = match decode_pixels(scanned, &pixels, place) {
            Ok(m) => m,
            Err(_) => return Ok(no_coverage(scanned, fresh)),
        };
        drop(pixels);
        if mosaic.areas.iter().any(|a| a.kind == "Rain") {
            if let Some((time, rates)) = exact(ctx, Kind::Rate, scanned) {
                mosaic.apply_rates(time, &rates, place);
            }
        }
        if !mosaic.areas.is_empty() {
            if let Some((time, quality)) = exact(ctx, Kind::Quality, scanned) {
                mosaic.apply_quality(time, &quality, place);
            }
        }
        let mut history = priors(ctx, place, scanned);
        if ctx.cancelled() {
            return Err(Failure::Cancelled);
        }
        history.track(&mut mosaic, place);
        let comparison = history.record(&mosaic);
        super::super::add_landmarks(place, None, Some(&mut mosaic));
        Ok(report(&mosaic, fresh, comparison))
    }
}

fn no_coverage(scanned: DateTime<Utc>, freshness: super::super::shared::Freshness) -> Report {
    Report {
        source: source(),
        capabilities: capabilities(),
        scanned,
        freshness,
        coverage: Coverage::None,
        radius_km: RADIUS_MILES * KM_PER_MILE,
        echoes: vec![],
        notes: vec![],
    }
}

/// Convert a decoded mosaic. Public so the existing views can share wording.
pub fn report(
    mosaic: &Mosaic,
    freshness: super::super::shared::Freshness,
    comparison: String,
) -> Report {
    let echoes = mosaic.areas.iter().map(echo).collect();
    let mut notes = Vec::new();
    if !comparison.trim().is_empty() {
        notes.push(comparison.trim().to_string());
    }
    Report {
        source: source(),
        capabilities: capabilities(),
        scanned: mosaic.scanned,
        freshness,
        coverage: if mosaic.partial {
            Coverage::Partial { covered: None }
        } else {
            Coverage::Full
        },
        radius_km: RADIUS_MILES * KM_PER_MILE,
        echoes,
        notes,
    }
}

fn echo(a: &Area) -> Echo {
    Echo {
        kind: match a.kind {
            "Rain" => PrecipKind::Rain,
            "Snow" => PrecipKind::Snow,
            "Convection" => PrecipKind::Convective,
            "Hail indication" => PrecipKind::HailIndication,
            _ => PrecipKind::Precipitation,
        },
        nearest_km: a.distance * KM_PER_MILE,
        bearing_deg: a.bearing,
        farthest_km: a.farthest * KM_PER_MILE,
        points: a.points,
        footprint: a.footprint.iter().map(|&i| u32::from(i)).collect(),
        landmark: a.landmark.clone(),
        quality: a.quality,
        rate: a.peak_mm_hr.map(|peak| Rate {
            peak,
            here: a.here_mm_hr,
            measure: RateMeasure::Rainfall,
            complete: !a.rate_incomplete,
        }),
        intensity: None,
        max_dbz: None,
        motion: a.track.as_ref().map(|t| Motion {
            toward_deg: t.toward_deg,
            speed_kmh: t.mph * KM_PER_MILE,
            scans: t.scans,
            span_minutes: t.span_minutes,
            arrival: t.extra.clone(),
        }),
        radial: None,
    }
}

fn unpack(bytes: &[u8], kind: Kind) -> Option<(DateTime<Utc>, Vec<u8>)> {
    field(
        bytes,
        match kind {
            Kind::Flag => Product::Flag,
            Kind::Rate => Product::Rate,
            Kind::Quality => Product::Quality,
        },
    )
}

/// The scan at exactly `at`, from the live server or the archive, checked
/// against the timestamp inside the file.
fn exact(ctx: &Fetch<'_, '_>, kind: Kind, at: DateTime<Utc>) -> Option<(DateTime<Utc>, Vec<u8>)> {
    let urls = match ctx.clock {
        Clock::Live if ctx.live.get() => vec![live_url(kind, at), archive(kind, at)],
        Clock::Live => vec![archive(kind, at)],
        Clock::Archived(_) => vec![archive(kind, at)],
    };
    for url in urls {
        if ctx.cancelled() {
            return None;
        }
        match ctx.get(&url, LIMIT) {
            Ok(bytes) => {
                if let Some((time, data)) = unpack(&bytes, kind).filter(|(t, _)| *t == at) {
                    return Some((time, data));
                }
            }
            // A transport failure on the main server: use the mirror for
            // the rest of this scan instead of trying it for every file.
            Err(Failure::Unavailable(_)) if url.starts_with(LIVE) => ctx.live.set(false),
            Err(_) => {}
        }
    }
    None
}

fn latest_flag(ctx: &Fetch<'_, '_>) -> Result<(DateTime<Utc>, Vec<u8>), Failure> {
    let bad = || Failure::Invalid("Invalid or unsupported NOAA precipitation grid.".into());
    match ctx.clock {
        Clock::Archived(at) => {
            let bytes = ctx.get(&archive_url(false, at), LIMIT)?;
            unpack(&bytes, Kind::Flag).ok_or_else(bad)
        }
        Clock::Live => {
            let first = ctx
                .get_latest(super::URL, LIMIT)
                .and_then(|b| unpack(&b, Kind::Flag).ok_or_else(bad));
            match first {
                Ok(found) => Ok(found),
                Err(Failure::Cancelled) => Err(Failure::Cancelled),
                Err(first) => {
                    ctx.live.set(false);
                    let Some(at) = newest_archived(ctx, Utc::now()) else {
                        return Err(first);
                    };
                    exact(ctx, Kind::Flag, at).ok_or(first)
                }
            }
        }
    }
}

/// The newest flag timestamp in the archive bucket, looking at this hour and
/// the previous one. One small listing request each, not cached.
fn newest_archived(ctx: &Fetch<'_, '_>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    for back in [0, 1] {
        if ctx.cancelled() {
            return None;
        }
        let hour = now - Duration::hours(back);
        let prefix = format!(
            "CONUS/PrecipFlag_00.00/{}/MRMS_PrecipFlag_00.00_{}",
            hour.format("%Y%m%d"),
            hour.format("%Y%m%d-%H")
        );
        let url = format!("{ARCHIVE}/?list-type=2&max-keys=100&prefix={prefix}");
        let Ok(xml) = ctx.http.get_binary(&url, LIST_LIMIT) else {
            continue;
        };
        if let Some(at) = newest_key(&String::from_utf8_lossy(&xml)) {
            return Some(at);
        }
    }
    None
}

fn newest_key(xml: &str) -> Option<DateTime<Utc>> {
    xml.split("<Key>")
        .skip(1)
        .filter_map(|k| {
            let key = k.split('<').next()?;
            let stamp = key.strip_suffix(".grib2.gz")?.rsplit('_').next()?;
            chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S")
                .ok()
                .map(|t| t.and_utc())
        })
        .max()
}

/// Comparison history from exact earlier scans. A missing scan is skipped,
/// never replaced by a different time.
fn priors(ctx: &Fetch<'_, '_>, place: &Location, latest: DateTime<Utc>) -> History {
    let mut history = History::default();
    for minutes in PRIORS {
        if ctx.cancelled() {
            break;
        }
        let at = latest - Duration::minutes(minutes);
        let Some((time, pixels)) = exact(ctx, Kind::Flag, at) else {
            continue;
        };
        let Ok(mut grid) = decode_pixels(time, &pixels, place) else {
            continue;
        };
        if grid.partial {
            continue;
        }
        if minutes != 30 {
            history.track(&mut grid, place);
        }
        history.record(&grid);
    }
    history
}

#[cfg(test)]
mod tests {
    use super::super::super::shared::{describe, Freshness, ScanCache, Units};
    use super::*;
    use crate::http::{HttpClient, HttpError};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    const FLAG: &[u8] = include_bytes!(
        "../../../../../testdata/radar/MRMS_PrecipFlag_00.00_20261128-184400.grib2.gz"
    );

    /// Serves only the archived 18:44 flag grid at its archive URL. Every
    /// other URL is missing, as an incomplete archive would be.
    struct Archive(Mutex<Vec<String>>);
    impl HttpClient for Archive {
        fn get_json(&self, _: &str) -> Result<serde_json::Value, HttpError> {
            unreachable!()
        }
        fn get_binary(&self, url: &str, _: usize) -> Result<Vec<u8>, HttpError> {
            self.0.lock().unwrap().push(url.into());
            if url == archive_url(false, at()) {
                Ok(FLAG.to_vec())
            } else {
                Err(HttpError::MissingFixture(url.into()))
            }
        }
    }

    fn at() -> DateTime<Utc> {
        "2026-11-28T18:44:00Z".parse().unwrap()
    }

    #[test]
    fn archived_replay_reports_michigan_rain_and_wyoming_snow_as_archived() {
        let http = Archive(Mutex::default());
        let cancel = AtomicBool::new(false);
        let cache = ScanCache::default();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(at()),
            cancel: &cancel,
            cache: &cache,
        };
        for (lat, lon, kind) in [
            (44.465, -85.055, PrecipKind::Rain),
            (43.605, -105.225, PrecipKind::Snow),
        ] {
            let place = Location::new("Fixture", lat, lon).with_country("US");
            let report = Mrms.scan(&ctx, &place).unwrap();
            assert_eq!(report.freshness, Freshness::Archived);
            assert_eq!(report.scanned, at());
            assert_eq!(report.echoes[0].kind, kind);
            assert!(report.echoes[0].nearest_km < 1.);
            // Only one grid, so no rate and no motion are claimed.
            assert!(report.echoes.iter().all(|e| e.motion.is_none()));
            let text = describe(&report, &place, Units::Imperial, true);
            assert!(
                text.starts_with("Archived NOAA MRMS scan from November 28"),
                "{text}"
            );
            assert!(text.contains("not live"));
        }
        // One flag download shared by both places, from the archive only.
        let calls = http.0.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|u| **u == archive_url(false, at()))
                .count(),
            1
        );
        assert!(calls.iter().all(|u| u.starts_with(ARCHIVE)));
    }

    #[test]
    fn live_clock_refuses_the_archived_grid() {
        struct Latest;
        impl HttpClient for Latest {
            fn get_json(&self, _: &str) -> Result<serde_json::Value, HttpError> {
                unreachable!()
            }
            fn get_binary(&self, url: &str, _: usize) -> Result<Vec<u8>, HttpError> {
                // Any flag URL gets the 18:44 grid, like a stale mirror.
                if url.contains("PrecipFlag_") || url == super::super::URL {
                    Ok(FLAG.to_vec())
                } else {
                    Err(HttpError::MissingFixture(url.into()))
                }
            }
        }
        let cancel = AtomicBool::new(false);
        let cache = ScanCache::default();
        let ctx = ScanContext {
            http: &Latest,
            clock: Clock::Live,
            cancel: &cancel,
            cache: &cache,
        };
        let place = Location::new("Fixture", 44.465, -85.055).with_country("US");
        assert_eq!(
            Mrms.scan(&ctx, &place),
            Err(Failure::Stale { scanned: at() })
        );
        let ctx = ScanContext {
            clock: Clock::Archived(at() + Duration::minutes(16)),
            ..ctx
        };
        assert!(matches!(
            Mrms.scan(&ctx, &place),
            Err(Failure::Stale { .. })
        ));
    }

    #[test]
    fn cancel_stops_before_any_request_and_outside_us_is_not_scanned() {
        let http = Archive(Mutex::default());
        let cancel = AtomicBool::new(true);
        let cache = ScanCache::default();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(at()),
            cancel: &cancel,
            cache: &cache,
        };
        let place = Location::new("Fixture", 44.465, -85.055).with_country("US");
        assert_eq!(Mrms.scan(&ctx, &place), Err(Failure::Cancelled));
        let toronto = Location::new("Toronto", 43.65, -79.38);
        assert_eq!(Mrms.reach(&toronto), Reach::Outside);
        // No country code: northern Michigan is still the US, Toronto isn't.
        let michigan = Location::new("Grayling", 44.465, -85.055);
        assert_eq!(Mrms.reach(&michigan), Reach::Covered);
        assert_eq!(
            Mrms.reach(&Location::new("Toronto", 43.65, -79.38)),
            Reach::Outside
        );
        assert!(http.0.lock().unwrap().is_empty());
        assert_eq!(
            Mrms.reach(&Location::new("New York", 40.71, -74.01)),
            Reach::Covered
        );
    }

    #[test]
    fn archive_listing_picks_the_newest_key() {
        let xml = "<Key>CONUS/PrecipFlag_00.00/20261229/MRMS_PrecipFlag_00.00_20261229-230000.grib2.gz</Key>\
                   <Key>CONUS/PrecipFlag_00.00/20261229/MRMS_PrecipFlag_00.00_20261229-235200.grib2.gz</Key>";
        assert_eq!(
            newest_key(xml),
            Some("2026-12-29T23:52:00Z".parse().unwrap())
        );
        assert_eq!(newest_key("<ListBucketResult/>"), None);
        assert_eq!(
            archive_url(true, at()),
            "https://noaa-mrms-pds.s3.amazonaws.com/CONUS/PrecipRate_00.00/20261128/MRMS_PrecipRate_00.00_20261128-184400.grib2.gz"
        );
    }
}
