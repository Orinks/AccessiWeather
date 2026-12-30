//! NEXRAD Level II as a shared [`RadarProvider`]: reflectivity and Doppler
//! radial velocity from the nearest WSR-88D's lowest sweep.
//!
//! Live scans come from the real-time chunk bucket, where each chunk of a
//! volume appears seconds after the radar sends it. Only the chunks up to the
//! end of the first 0.5 degree Doppler cut are downloaded (about 0.5 MB in
//! clear air, a few MB in widespread rain). Archived replays read the start of
//! the archived volume by HTTP range request, where the lowest cuts are.
//! Both are NOAA Open Data Dissemination buckets, free, without credentials.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, LazyLock};

use aw_core::model::Location;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};

use super::decode::{decode, DecodeLimits, Gate, MomentName, Volume};
use super::velocity::{
    analyse, angle_between, distance_km, lowest_velocity_sweep, DualPol, Lookup, Reading,
    VelocityReport, MAX_RANGE_KM, WEATHER_CC, WINDOW_KM,
};
use crate::radar::shared::{
    freshness, Basis, Capabilities, Clock, Coverage, Echo, Failure, PrecipKind, RadarProvider,
    RadialMotion, Reach, Report, ScanContext, SourceInfo,
};

pub const ARCHIVE: &str = "https://unidata-nexrad-level2.s3.amazonaws.com";
pub const CHUNKS: &str = "https://unidata-nexrad-level2-chunks.s3.amazonaws.com";
const LIST_LIMIT: usize = 1024 * 1024;
const CHUNK_LIMIT: usize = 4 * 1024 * 1024;
/// A first Doppler cut is about 12 chunks; give up well past that.
const MAX_CHUNKS: usize = 30;
const MAX_LIVE_BYTES: usize = 20 * 1024 * 1024;
/// Archived prefixes tried in turn: most first Doppler cuts end within 3 MB.
const ARCHIVE_PREFIXES: [usize; 2] = [3 * 1024 * 1024, 8 * 1024 * 1024];
/// Places within this distance of a radar are well covered.
const COVERED_KM: f64 = 150.0;
/// Echoes are listed out to this distance from the place.
pub const ECHO_RADIUS_KM: f64 = 25.0;
pub const ECHO_DBZ: f32 = 15.0;
/// Echoes this strong count as weather down to [`HEAVY_CC`].
const HEAVY_DBZ: f32 = 45.0;
const HEAVY_CC: f32 = 0.8;
/// At least this share of the gates in the radius must look like weather.
const MIN_QUALITY: f64 = 0.5;
/// Above this the lowest beam overshoots shallow precipitation.
const OVERSHOOT_M: f64 = 3000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub icao: String,
    pub latitude: f64,
    pub longitude: f64,
}

static SITES: LazyLock<Vec<Site>> = LazyLock::new(|| {
    include_str!("sites.csv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split(',');
            Some(Site {
                icao: f.next()?.to_string(),
                latitude: f.next()?.parse().ok()?,
                longitude: f.next()?.parse().ok()?,
            })
        })
        .collect()
});

pub fn sites() -> &'static [Site] {
    &SITES
}

/// The nearest radar and its distance, in kilometres.
pub fn nearest_site(latitude: f64, longitude: f64) -> Option<(&'static Site, f64)> {
    sites()
        .iter()
        .map(|s| (s, distance_km(s.latitude, s.longitude, latitude, longitude)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

pub fn source() -> SourceInfo {
    SourceInfo {
        id: "nexrad-level2",
        name: "NOAA NEXRAD Doppler radar".into(),
        attribution: "NOAA National Weather Service WSR-88D Level II data, via the NOAA Open Data Dissemination program (Unidata buckets on AWS)".into(),
        licence: "US government public domain".into(),
        info_url: "https://www.roc.noaa.gov/level-two-data-types.php".into(),
    }
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        basis: Basis::Observed,
        precipitation_type: false,
        rate: false,
        reflectivity: true,
        motion: false,
        radial_velocity: true,
        resolution_km: 0.25,
        cadence_minutes: 6,
        max_age_minutes: super::velocity::STALE_MINUTES as u32,
    }
}

/// Remembers the newest real-time volume directory, so later scans need one
/// or two listings instead of a search. Directories run 1 to 999 and wrap.
#[derive(Default)]
pub struct Level2 {
    hint: AtomicU16,
    hint_site: std::sync::Mutex<String>,
}

impl RadarProvider for Level2 {
    fn source(&self) -> SourceInfo {
        source()
    }
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }
    fn reach(&self, place: &Location) -> Reach {
        match place
            .valid_coordinates()
            .then(|| nearest_site(place.latitude, place.longitude))
            .flatten()
        {
            Some((_, km)) if km <= COVERED_KM => Reach::Covered,
            Some((_, km)) if km <= MAX_RANGE_KM => Reach::Edge,
            _ => Reach::Outside,
        }
    }
    fn scan(&self, ctx: &ScanContext<'_>, place: &Location) -> Result<Report, Failure> {
        if self.reach(place) == Reach::Outside {
            return Err(Failure::OutsideCoverage);
        }
        let (site, _) =
            nearest_site(place.latitude, place.longitude).ok_or(Failure::OutsideCoverage)?;
        let bytes = match ctx.clock {
            Clock::Live => self.live(ctx, &site.icao)?,
            Clock::Archived(at) => archived(ctx, &site.icao, at)?,
        };
        let volume = decode(&bytes, &limits()).map_err(|e| Failure::Invalid(e.to_string()))?;
        drop(bytes);
        build_report(&volume, place, ctx.clock)
    }
}

fn limits() -> DecodeLimits {
    DecodeLimits {
        max_range_km: (MAX_RANGE_KM + ECHO_RADIUS_KM + WINDOW_KM) as f32,
        ..Default::default()
    }
}

fn list(ctx: &ScanContext<'_>, url: &str) -> Result<Vec<String>, Failure> {
    if ctx.cancelled() {
        return Err(Failure::Cancelled);
    }
    let xml = ctx
        .http
        .get_binary_until(url, LIST_LIMIT, ctx.cancel)
        .map_err(|e| download_failed(ctx, e))?;
    Ok(keys(&String::from_utf8_lossy(&xml)))
}

/// URLs go to the log, not to the words a user hears. A transfer stopped
/// because the view closed is a cancellation, not a failure.
fn download_failed(ctx: &ScanContext<'_>, e: crate::http::HttpError) -> Failure {
    if ctx.cancelled() {
        tracing::info!("NEXRAD Level II download stopped: {e}");
        return Failure::Cancelled;
    }
    tracing::warn!("NEXRAD Level II download failed: {e}");
    Failure::Unavailable("Radar data could not be downloaded.".into())
}

fn keys(xml: &str) -> Vec<String> {
    xml.split("<Key>")
        .skip(1)
        .filter_map(|part| part.split("</Key>").next())
        .map(str::to_string)
        .collect()
}

fn wrap(n: i32) -> u16 {
    ((n - 1).rem_euclid(999) + 1) as u16
}

impl Level2 {
    fn first_key(
        &self,
        ctx: &ScanContext<'_>,
        icao: &str,
        dir: u16,
    ) -> Result<Option<String>, Failure> {
        let url = format!("{CHUNKS}/?list-type=2&max-keys=1&prefix={icao}/{dir}/");
        // Keys are ICAO/dir/YYYYMMDD-HHMMSS-NNN-X: compare by the time part.
        Ok(list(ctx, &url)?.into_iter().next().and_then(|k| {
            k.split('/')
                .nth(2)
                .map(|t| t.get(..15).unwrap_or(t).to_string())
        }))
    }

    /// The newest volume directory: from the hint if it is still current,
    /// otherwise by sampling every 100th directory and a binary search.
    fn latest_dir(&self, ctx: &ScanContext<'_>, icao: &str) -> Result<u16, Failure> {
        let same_site = *self.hint_site.lock().unwrap_or_else(|e| e.into_inner()) == icao;
        let hint = self.hint.load(Ordering::Relaxed);
        let mut best = None;
        if same_site && hint != 0 {
            if let Some(t) = self.first_key(ctx, icao, hint)? {
                best = Some((hint, t));
            }
        }
        if best.is_none() {
            let mut sampled = Vec::new();
            for dir in (1..=999).step_by(100).chain([999]) {
                if let Some(t) = self.first_key(ctx, icao, dir)? {
                    sampled.push((dir, t));
                }
            }
            best = sampled.into_iter().max_by(|a, b| a.1.cmp(&b.1));
        }
        let (mut dir, start) = best.ok_or_else(|| {
            Failure::Unavailable(format!("No real-time data from radar {icao} right now."))
        })?;
        // Directories after the newest are empty or from an older cycle.
        let (mut lo, mut hi) = (0i32, 100i32);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            let probe = wrap(i32::from(dir) + mid);
            match self.first_key(ctx, icao, probe)? {
                Some(t) if t >= start => lo = mid,
                _ => hi = mid,
            }
        }
        dir = wrap(i32::from(dir) + lo);
        self.hint.store(dir, Ordering::Relaxed);
        *self.hint_site.lock().unwrap_or_else(|e| e.into_inner()) = icao.to_string();
        Ok(dir)
    }

    /// Chunks from the volume header to the end of the first Doppler cut,
    /// from the newest volume if that cut is in, otherwise the one before.
    fn live(&self, ctx: &ScanContext<'_>, icao: &str) -> Result<Arc<Vec<u8>>, Failure> {
        let newest = self.latest_dir(ctx, icao)?;
        for dir in [newest, wrap(i32::from(newest) - 1)] {
            let mut names = list(ctx, &format!("{CHUNKS}/?list-type=2&prefix={icao}/{dir}/"))?;
            names.sort();
            let Some(first) = names.first() else { continue };
            if !first.ends_with("-S") {
                continue;
            }
            // One cache entry per volume's first Doppler cut: shared by
            // every view and place near this radar until the TTL expires.
            let key = format!("{CHUNKS}/{first}#first-doppler-cut");
            let cut = ctx.cache.get_or_fetch(&key, true, || {
                let mut all = Vec::new();
                let mut seen: Option<Volume> = None;
                for name in names.iter().take(MAX_CHUNKS) {
                    if ctx.cancelled() {
                        return Err(Failure::Cancelled);
                    }
                    let chunk = ctx
                        .http
                        .get_binary_until(&format!("{CHUNKS}/{name}"), CHUNK_LIMIT, ctx.cancel)
                        .map_err(|e| download_failed(ctx, e))?;
                    if all.len() + chunk.len() > MAX_LIVE_BYTES {
                        break;
                    }
                    all.extend_from_slice(&chunk);
                    if !name.ends_with("-S") {
                        if let Ok(part) = decode(&chunk, &limits()) {
                            match seen.as_mut() {
                                Some(v) => v.merge(part),
                                None => seen = Some(part),
                            }
                        }
                    }
                    if seen
                        .as_ref()
                        .is_some_and(Volume::has_complete_velocity_sweep)
                    {
                        return Ok(all);
                    }
                }
                Err(Failure::Unavailable("incomplete".into()))
            });
            match cut {
                Ok(bytes) => return Ok(bytes),
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(_) => continue,
            }
        }
        Err(Failure::Unavailable(format!(
            "Radar {icao} has not sent a complete Doppler scan yet."
        )))
    }
}

/// The newest archived volume whose first Doppler cut was finished by `at`.
/// A replay never looks past its own clock: a volume that started before
/// `at` but was still scanning then is passed over for the one before it.
fn archived(ctx: &ScanContext<'_>, icao: &str, at: DateTime<Utc>) -> Result<Arc<Vec<u8>>, Failure> {
    let mut starts: Vec<(NaiveDateTime, String)> = Vec::new();
    for day in [at, at - Duration::days(1)] {
        let prefix = format!(
            "{}/{icao}/{icao}{}_",
            day.format("%Y/%m/%d"),
            day.format("%Y%m%d")
        );
        for key in list(ctx, &format!("{ARCHIVE}/?list-type=2&prefix={prefix}"))? {
            let Some(name) = key.rsplit('/').next() else {
                continue;
            };
            if !name.ends_with("_V06") && !name.ends_with("_V07") && !name.ends_with("_V08") {
                continue;
            }
            let Some(stamp) = name.get(4..19) else {
                continue;
            };
            let Ok(t) = NaiveDateTime::parse_from_str(stamp, "%Y%m%d_%H%M%S") else {
                continue;
            };
            if t.and_utc() <= at {
                starts.push((t, key));
            }
        }
        if !starts.is_empty() {
            break;
        }
    }
    starts.sort_by_key(|s| std::cmp::Reverse(s.0));
    if starts.is_empty() {
        return Err(Failure::Unavailable(format!(
            "No archived volume from radar {icao} before that time."
        )));
    }
    for (_, key) in starts.iter().take(2) {
        let bytes = prefix(ctx, &format!("{ARCHIVE}/{key}"))?;
        let finished = decode(&bytes, &limits())
            .ok()
            .and_then(|v| lowest_velocity_sweep(&v).and_then(|s| s.end()))
            .is_some_and(|end| end <= at);
        if finished {
            return Ok(bytes);
        }
    }
    Err(Failure::Unavailable(format!(
        "No archived Doppler scan from radar {icao} finished by that time."
    )))
}

/// The start of an archived volume, where its lowest sweeps are.
fn prefix(ctx: &ScanContext<'_>, url: &str) -> Result<Arc<Vec<u8>>, Failure> {
    for len in ARCHIVE_PREFIXES {
        if ctx.cancelled() {
            return Err(Failure::Cancelled);
        }
        let bytes = ctx
            .cache
            .get_or_fetch(&format!("{url}#bytes=0-{len}"), true, || {
                ctx.http
                    .get_binary_prefix(url, len, ctx.cancel)
                    .map_err(|e| download_failed(ctx, e))
            })?;
        let done = decode(&bytes, &limits()).is_ok_and(|v| v.has_complete_velocity_sweep());
        if done || bytes.len() < len {
            return Ok(bytes);
        }
    }
    Err(Failure::Unavailable(format!(
        "The archived volume had no complete Doppler scan in its first {} MB.",
        ARCHIVE_PREFIXES[1] / (1024 * 1024)
    )))
}

/// Turns a decoded volume into the shared report for `place`.
pub fn build_report(volume: &Volume, place: &Location, clock: Clock) -> Result<Report, Failure> {
    let caps = capabilities();
    let sweep = lowest_velocity_sweep(volume)
        .ok_or_else(|| Failure::Unavailable("This radar volume has no Doppler scan.".into()))?;
    let scanned = sweep
        .end()
        .ok_or_else(|| Failure::Invalid("Radar scan has no time.".into()))?;
    let fresh = freshness(scanned, clock, &caps)?;
    let here = match analyse(volume, place.latitude, place.longitude) {
        Lookup::Report(r) => *r,
        Lookup::OutOfRange { .. } => return Err(Failure::OutsideCoverage),
        Lookup::NoVelocity { .. } => {
            return Err(Failure::Unavailable(
                "This radar volume has no Doppler scan.".into(),
            ))
        }
    };
    let echo = nearest_echo(volume, &here);
    let mut notes = Vec::new();
    if let Clock::Archived(at) = clock {
        let minutes = (at - scanned).num_minutes();
        notes.push(match minutes {
            0 => "This Doppler scan ended less than a minute before the replay time.".into(),
            1 => "This Doppler scan ended 1 minute before the replay time.".into(),
            n => format!("This Doppler scan ended {n} minutes before the replay time."),
        });
    }
    let mut echoes = Vec::new();
    if let Some(mut e) = echo {
        // Velocity where the echo is: at the place, or at its nearest edge.
        let at = if e.nearest_km <= WINDOW_KM {
            here.clone()
        } else {
            let (lat, lon) =
                destination(place.latitude, place.longitude, e.bearing_deg, e.nearest_km);
            match analyse(volume, lat, lon) {
                Lookup::Report(r) => *r,
                _ => here.clone(),
            }
        };
        e.radial = Some(radial_motion(&at, e.nearest_km <= WINDOW_KM));
        echoes.push(e);
        notes.push(format!(
            "The Doppler layer counts every echo within {} as one area, and its strongest return is the highest anywhere in it.",
            crate::radar::shared::Units::for_place(place)
                .distance(ECHO_RADIUS_KM)
                .trim_start_matches("about ")
        ));
    } else if !matches!(here.reading, Reading::NoEchoes) {
        // Weak or non-precipitation echoes still carry velocity. The echo
        // layer found no precipitation, so the words must not claim any.
        let mut quiet = here.clone();
        quiet.gates.precipitation = 0;
        notes.push(quiet.summary(&crate::radar::local_time(scanned, place, true), clock.now()));
    }
    // A ranged download ends inside a later sweep; only this sweep counts.
    let coverage = if !here.sweep_complete {
        Coverage::Partial {
            covered: Some((sweep.radials.len() as f64 / 720.0).min(1.0)),
        }
    } else if here.beam_height_m > OVERSHOOT_M {
        Coverage::Partial { covered: None }
    } else {
        Coverage::Full
    };
    if here.beam_height_m > OVERSHOOT_M || echoes.is_empty() {
        notes.push(format!(
            "The lowest {} beam is about {} feet above the radar here, so shallow precipitation below it can be missed.",
            volume.icao,
            thousands(here.beam_height_feet())
        ));
    }
    Ok(Report {
        source: source(),
        capabilities: caps,
        scanned,
        freshness: fresh,
        coverage,
        radius_km: ECHO_RADIUS_KM,
        echoes,
        notes,
    })
}

fn radial_motion(r: &VelocityReport, at_place: bool) -> RadialMotion {
    let mut caveats = Vec::new();
    match &r.reading {
        Reading::Consistent {
            possibly_aliased, ..
        } => {
            if let Some(m) = r.motion_phrase() {
                caveats.push(if at_place {
                    m
                } else {
                    m.replacen("Near you", "At the nearest edge", 1)
                });
            }
            if *possibly_aliased {
                caveats.push("Some values are near the radar's velocity limit and may be folded, so the direction is less certain".into());
            }
        }
        Reading::Mixed {
            possibly_aliased, ..
        } => {
            caveats.push("Strong motion toward and away from the radar sits close together, so there is no single direction. Check official warnings for what this means".into());
            if *possibly_aliased {
                caveats.push("Some values may be folded".into());
            }
        }
        Reading::RangeFolded => caveats.push("Velocity there is hidden by range folding".into()),
        Reading::NoEchoes => caveats.push("Too few velocity returns there to say".into()),
    }
    caveats.push(format!(
        "Measured about {} feet above the radar, not at the ground",
        thousands(r.beam_height_feet())
    ));
    if !r.sweep_complete {
        caveats.push("The scan was incomplete".into());
    }
    if !r.dual_pol_checked {
        caveats.push("Echo type was not checked, so some of it may be clutter or birds".into());
    }
    RadialMotion {
        radar: r.radar.clone(),
        toward_radar_ms: r.toward_p90_ms,
        away_from_radar_ms: r.away_p90_ms,
        elevation_deg: r.elevation_deg,
        usable_fraction: r.gates.valid as f64 / r.gates.sampled.max(1) as f64,
        caveats,
    }
}

/// The reflectivity echo nearest the place within [`ECHO_RADIUS_KM`].
fn nearest_echo(volume: &Volume, here: &VelocityReport) -> Option<Echo> {
    let sweep = lowest_velocity_sweep(volume)?;
    let (rp, azp) = (here.range_km, here.azimuth_from_radar);
    let half = if rp > ECHO_RADIUS_KM {
        (ECHO_RADIUS_KM / rp).asin().to_degrees()
    } else {
        180.0
    };
    let (px, py) = (rp * azp.to_radians().sin(), rp * azp.to_radians().cos());
    let mut nearest: Option<(f64, f64)> = None;
    let (mut farthest, mut points, mut max_dbz) = (0.0_f64, 0usize, f32::NEG_INFINITY);
    let dual = DualPol::for_sweep(volume, sweep);
    // Reflectivity from the same-angle surveillance cut when there is one:
    // it is the cut NWS reflectivity products use, more sensitive and free
    // of range folding. The Doppler cut's own reflectivity otherwise.
    let refl_sweep = dual.as_ref().map_or(sweep, DualPol::sweep);
    let mut rejected = 0usize;
    for radial in &refl_sweep.radials {
        let az = f64::from(radial.azimuth_deg);
        if angle_between(az, azp) > half {
            continue;
        }
        let Some(refl) = radial.moment(MomentName::Reflectivity) else {
            continue;
        };
        let (s, c) = (az.to_radians().sin(), az.to_radians().cos());
        for i in 0..refl.raw.len() {
            let Some(Gate::Value(dbz)) = refl.gate(i) else {
                continue;
            };
            if dbz < ECHO_DBZ {
                continue;
            }
            let rg = f64::from(refl.range_m(i)) / 1000.0;
            if (rg - rp).abs() > ECHO_RADIUS_KM {
                continue;
            }
            // Flat offsets are fine within the 25 km radius.
            let (dx, dy) = (rg * s - px, rg * c - py);
            let d = dx.hypot(dy);
            if d > ECHO_RADIUS_KM {
                continue;
            }
            // Clutter, birds and insects: not precipitation. Hail and heavy
            // rain cores can sit a little below the usual 0.85.
            let floor = if dbz >= HEAVY_DBZ {
                HEAVY_CC
            } else {
                WEATHER_CC
            };
            if dual.as_ref().is_some_and(|dp| {
                dp.cc(radial.azimuth_deg, refl.range_m(i))
                    .is_none_or(|cc| cc < floor)
            }) {
                rejected += 1;
                continue;
            }
            points += 1;
            max_dbz = max_dbz.max(dbz);
            farthest = farthest.max(d);
            if nearest.is_none_or(|n| d < n.0) {
                nearest = Some((d, dx.atan2(dy).to_degrees().rem_euclid(360.0)));
            }
        }
    }
    // Share of gates of at least ECHO_DBZ within the radius that passed the
    // dual-pol weather check. A handful of gates is a speck, not an area.
    let quality = points as f64 / (points + rejected).max(1) as f64;
    // A few scattered passes among mostly clutter or birds are not rain.
    let (nearest_km, bearing_deg) = nearest.filter(|_| points >= 8 && quality >= MIN_QUALITY)?;
    Some(Echo {
        kind: PrecipKind::Precipitation,
        nearest_km,
        bearing_deg,
        farthest_km: farthest,
        points,
        landmark: None,
        footprint: vec![],
        rate: None,
        intensity: None,
        quality: Some(quality),
        max_dbz: Some(f64::from(max_dbz).round()),
        motion: None,
        radial: None,
    })
}

fn destination(lat: f64, lon: f64, bearing_deg: f64, km: f64) -> (f64, f64) {
    let d = km / 6371.0;
    let (p1, l1, b) = (lat.to_radians(), lon.to_radians(), bearing_deg.to_radians());
    let p2 = (p1.sin() * d.cos() + p1.cos() * d.sin() * b.cos()).asin();
    let l2 = l1 + (b.sin() * d.sin() * p1.cos()).atan2(d.cos() - p1.sin() * p2.sin());
    (p2.to_degrees(), l2.to_degrees())
}

fn thousands(value: f64) -> String {
    let n = value.round() as i64;
    if n >= 1000 {
        format!("{},{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpClient, HttpError};
    use crate::nexrad_level2::tests::{
        ARCHIVED, BATTLE_CREEK_MI, GRAND_RAPIDS_MI, JACKSON_MI, LIVE_CHUNKS,
    };
    use crate::radar::shared::{describe, ScanCache, Units};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    /// Serves listings and fixture bytes; records every URL asked for.
    #[derive(Default)]
    struct Fake {
        binaries: Vec<(String, Vec<u8>)>,
        prefixes: Vec<(String, Vec<u8>)>,
        log: Mutex<Vec<String>>,
        cancel_after: Option<(usize, &'static AtomicBool)>,
    }

    impl HttpClient for Fake {
        fn get_json(&self, url: &str) -> Result<serde_json::Value, HttpError> {
            Err(HttpError::MissingFixture(url.into()))
        }
        fn get_binary(&self, url: &str, limit: usize) -> Result<Vec<u8>, HttpError> {
            let mut log = self.log.lock().unwrap();
            log.push(url.into());
            if let Some((n, flag)) = self.cancel_after {
                if log.len() >= n {
                    flag.store(true, Ordering::Release);
                }
            }
            let body = self
                .binaries
                .iter()
                .find(|(u, _)| u == url)
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| b"<ListBucketResult></ListBucketResult>".to_vec());
            assert!(body.len() <= limit);
            Ok(body)
        }
        fn get_binary_prefix(
            &self,
            url: &str,
            len: usize,
            _cancel: &AtomicBool,
        ) -> Result<Vec<u8>, HttpError> {
            self.log.lock().unwrap().push(format!("{url} prefix {len}"));
            let b = &self
                .prefixes
                .iter()
                .find(|(u, _)| u == url)
                .ok_or(HttpError::MissingFixture(url.into()))?
                .1;
            Ok(b[..b.len().min(len)].to_vec())
        }
    }

    fn listing(keys: &[&str]) -> Vec<u8> {
        let mut x = String::from("<ListBucketResult>");
        for k in keys {
            x += &format!("<Contents><Key>{k}</Key></Contents>");
        }
        (x + "</ListBucketResult>").into_bytes()
    }

    fn place(name: &str, at: (f64, f64)) -> Location {
        let mut p = Location::new(name, at.0, at.1).with_country("US");
        p.timezone = Some("America/Detroit".into());
        p
    }

    fn archived_fake() -> Fake {
        let day = format!("{ARCHIVE}/?list-type=2&prefix=2024/05/08/KGRR/KGRR20240508_");
        Fake {
            binaries: vec![(
                day,
                listing(&[
                    "2024/05/08/KGRR/KGRR20240508_000303_V06",
                    "2024/05/08/KGRR/KGRR20240508_000303_V06_MDM",
                    "2024/05/08/KGRR/KGRR20240508_000920_V06",
                ]),
            )],
            prefixes: vec![(
                format!("{ARCHIVE}/2024/05/08/KGRR/KGRR20240508_000303_V06"),
                ARCHIVED.to_vec(),
            )],
            ..Default::default()
        }
    }

    #[test]
    fn archived_replay_reports_rain_and_radial_motion_labelled_archived() {
        let http = archived_fake();
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let at: DateTime<Utc> = "2024-05-08T00:05:00Z".parse().unwrap();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(at),
            cancel: &cancel,
            cache: &cache,
        };
        let jackson = place("Battle Creek", BATTLE_CREEK_MI);
        let report = Level2::default().scan(&ctx, &jackson).unwrap();
        assert_eq!(report.freshness, crate::radar::shared::Freshness::Archived);
        assert_eq!(report.scanned.format("%H:%M:%S").to_string(), "00:03:44");
        assert_eq!(report.echoes.len(), 1);
        let e = &report.echoes[0];
        assert!(e.nearest_km < 1.0 && e.max_dbz.unwrap() >= 30.0, "{e:?}");
        let r = e.radial.as_ref().unwrap();
        assert_eq!(r.radar, "KGRR");
        assert!(r.usable_fraction > 0.9, "{r:?}");
        let text = describe(&report, &jackson, Units::Imperial, true);
        assert!(
            text.starts_with(
                "Archived NOAA NEXRAD Doppler radar scan from May 7 at 8:03 PM EDT, 00:03 UTC, not live."
            ),
            "{text}"
        );
        assert!(text.contains("not total wind"), "{text}");
        assert!(
            text.contains("Precipitation at or near the location, strongest return 60 dBZ"),
            "{text}"
        );
        assert!(
            text.contains("Little motion toward or away from the radar near you"),
            "{text}"
        );
        assert!(text.contains("not at the ground"), "{text}");
        assert!(
            text.contains("ended 1 minute before the replay time"),
            "{text}"
        );
        // The later 00:09 volume was not used, and only one 3 MB prefix was read.
        let log = http.log.lock().unwrap().clone();
        assert!(
            log.iter().any(|u| u.ends_with("000303_V06 prefix 3145728")),
            "{log:?}"
        );
        assert!(!log.iter().any(|u| u.contains("000920")));
        // A second view of the same scan reuses the download.
        Level2::default().scan(&ctx, &jackson).unwrap();
        assert_eq!(
            http.log
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.contains(" prefix "))
                .count(),
            1
        );
    }

    #[test]
    fn archived_replay_never_uses_a_scan_from_after_its_clock() {
        let http = archived_fake();
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let jackson = place("Battle Creek", BATTLE_CREEK_MI);
        // Three seconds before the 00:03:03 volume: nothing earlier is served.
        let before: DateTime<Utc> = "2024-05-08T00:03:00Z".parse().unwrap();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(before),
            cancel: &cancel,
            cache: &cache,
        };
        assert!(Level2::default().scan(&ctx, &jackson).is_err());
        // Mid-scan: the volume has started but its Doppler cut ends 00:03:44.
        let during: DateTime<Utc> = "2024-05-08T00:03:30Z".parse().unwrap();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(during),
            cancel: &cancel,
            cache: &cache,
        };
        assert!(Level2::default().scan(&ctx, &jackson).is_err());
        let after: DateTime<Utc> = "2024-05-08T00:03:45Z".parse().unwrap();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(after),
            cancel: &cancel,
            cache: &cache,
        };
        assert!(Level2::default().scan(&ctx, &jackson).is_ok());
    }

    #[test]
    fn archived_replay_too_late_for_the_scan_is_stale() {
        let http = archived_fake();
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        // The 00:09 volume is not served, so the 00:03 scan is 26 minutes old.
        let at: DateTime<Utc> = "2024-05-08T00:30:00Z".parse().unwrap();
        let mut fake = http;
        fake.binaries[0].1 = listing(&["2024/05/08/KGRR/KGRR20240508_000303_V06"]);
        let ctx = ScanContext {
            http: &fake,
            clock: Clock::Archived(at),
            cancel: &cancel,
            cache: &cache,
        };
        assert!(matches!(
            Level2::default().scan(&ctx, &place("Battle Creek", BATTLE_CREEK_MI)),
            Err(Failure::Stale { .. })
        ));
    }

    /// The captured live chunks split back into the files the bucket served.
    fn live_fake() -> Fake {
        let sizes = [
            ("001-S", 2388),
            ("002-I", 53233),
            ("003-I", 52564),
            ("004-I", 52443),
            ("005-I", 68533),
            ("006-I", 76248),
            ("007-I", 63018),
            ("008-I", 10544),
            ("009-I", 10752),
            ("010-I", 12015),
            ("011-I", 14252),
            ("012-I", 14720),
            ("013-I", 11992),
        ];
        let mut at = 0;
        let mut binaries = Vec::new();
        let mut names = Vec::new();
        for (suffix, len) in sizes {
            let name = format!("KGRR/431/20261229-235222-{suffix}");
            binaries.push((
                format!("{CHUNKS}/{name}"),
                LIVE_CHUNKS[at..at + len].to_vec(),
            ));
            names.push(name);
            at += len;
        }
        assert_eq!(at, LIVE_CHUNKS.len());
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        binaries.push((
            format!("{CHUNKS}/?list-type=2&prefix=KGRR/431/"),
            listing(&refs),
        ));
        // Directories 401 to 431 hold this cycle's volumes, 2 minutes apart.
        for dir in 401u32..=431 {
            let key = if dir == 431 {
                names[0].clone()
            } else {
                let m: u32 = (dir - 401) * 2;
                format!(
                    "KGRR/{dir}/20261229-{:02}{:02}00-001-S",
                    22 + m / 60,
                    m % 60
                )
            };
            binaries.push((
                format!("{CHUNKS}/?list-type=2&max-keys=1&prefix=KGRR/{dir}/"),
                listing(&[&key]),
            ));
        }
        Fake {
            binaries,
            ..Default::default()
        }
    }

    #[test]
    fn live_chunks_find_the_newest_volume_and_stop_after_the_doppler_cut() {
        let http = live_fake();
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Live,
            cancel: &cancel,
            cache: &cache,
        };
        let provider = Level2::default();
        let bytes = provider.live(&ctx, "KGRR").unwrap();
        assert_eq!(bytes.len(), LIVE_CHUNKS.len());
        let volume = decode(&bytes, &limits()).unwrap();
        // Judged as if it were 23:56 UTC, three minutes after the scan.
        let now: DateTime<Utc> = "2026-12-29T23:56:00Z".parse().unwrap();
        let gr = place("Grand Rapids", GRAND_RAPIDS_MI);
        let report = build_report(&volume, &gr, Clock::Archived(now)).unwrap();
        assert!(report.echoes.is_empty());
        let text = describe(&report, &gr, Units::Imperial, true);
        assert!(text.contains("No precipitation detected"), "{text}");
        assert!(
            text.contains("shallow precipitation below it can be missed"),
            "{text}"
        );
        let searches = http
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.contains("max-keys=1"))
            .count();
        assert!(searches <= 20, "{searches}");
        // With the hint, the next scan needs two small listings, not a search.
        http.log.lock().unwrap().clear();
        provider.live(&ctx, "KGRR").unwrap();
        let again = http
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.contains("max-keys=1"))
            .count();
        assert!(again <= 8, "{again}");
    }

    #[test]
    fn cancelling_mid_download_stops_with_cancelled() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let mut http = live_fake();
        http.cancel_after = Some((3, &FLAG));
        let cache = ScanCache::default();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Live,
            cancel: &FLAG,
            cache: &cache,
        };
        assert_eq!(
            Level2::default().scan(&ctx, &place("Grand Rapids", GRAND_RAPIDS_MI)),
            Err(Failure::Cancelled)
        );
        assert!(http.log.lock().unwrap().len() <= 4);
    }

    #[test]
    fn reach_follows_radar_range_not_borders() {
        let p = Level2::default();
        assert_eq!(p.reach(&place("Jackson", JACKSON_MI)), Reach::Covered);
        // Jackson is nearer Detroit's radar than Grand Rapids'.
        assert_eq!(
            nearest_site(JACKSON_MI.0, JACKSON_MI.1).unwrap().0.icao,
            "KDTX"
        );
        assert_eq!(
            nearest_site(BATTLE_CREEK_MI.0, BATTLE_CREEK_MI.1)
                .unwrap()
                .0
                .icao,
            "KGRR"
        );
        // Toronto is about 100 km from KBUF.
        assert_eq!(
            p.reach(&Location::new("Toronto", 43.65, -79.38)),
            Reach::Covered
        );
        assert_eq!(
            p.reach(&Location::new("London", 51.5, -0.12)),
            Reach::Outside
        );
        assert_eq!(
            p.reach(&Location::new("Paris", 48.85, 2.35)),
            Reach::Outside
        );
        assert_eq!(sites().len(), 157);
        assert_eq!(nearest_site(40.71, -74.0).unwrap().0.icao, "KDIX");
    }
}
