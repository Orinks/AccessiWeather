//! Turn decoded OPERA windows into shared radar echoes: coverage, connected
//! precipitation areas, and motion only where consecutive scans agree.
use super::super::shared::{Coverage, Echo, Motion, PrecipKind, Rate, RateMeasure, Units};
use super::{Composite, Quantity, Sample};
use chrono::Duration;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Areas smaller than this are left out unless they touch the place.
const MIN_AREA_KM2: f64 = 16.0;
const MAX_ECHOES: usize = 6;
/// Fastest echo motion searched for.
const MAX_SPEED_KMH: f64 = 150.0;
/// Two estimates must agree this closely to count as motion.
const AGREE_FRACTION: f64 = 0.35;
const AGREE_FLOOR_KMH: f64 = 8.0;
/// Slower than this, echoes are told as nearly stationary.
const STATIONARY_KMH: f64 = 5.0;
/// Arrival is only projected this far ahead.
const ARRIVAL_HORIZON_MIN: f64 = 90.0;
/// Cells needed in an echo before its motion is estimated.
const MOTION_MIN_CELLS: usize = 12;

/// European reference places from Natural Earth 10m populated places
/// (public domain), the 967 inside the OPERA grid, grouped by country. Sparse,
/// so many echoes get no landmark. Provenance: rust/testdata/radar/opera/README.md.
#[derive(Default, serde::Deserialize)]
struct Gazetteer {
    places: BTreeMap<String, Vec<(String, f64, f64)>>,
}
static PLACES: LazyLock<Gazetteer> = LazyLock::new(|| {
    let bytes = include_bytes!("eu-places-naturalearth.json.gz");
    serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[..])).unwrap_or_default()
});
/// A town is named only when it is this close to the echo's nearest edge.
const LANDMARK_KM: f64 = 25.0;

/// "about 8 kilometers from Utrecht, Netherlands" for a point. Offline.
pub fn landmark(lat: f64, lon: f64) -> Option<String> {
    PLACES
        .places
        .iter()
        .flat_map(|(country, towns)| towns.iter().map(move |t| (country, t)))
        .filter(|(_, (_, tlat, _))| (tlat - lat).abs() < 0.3)
        .map(|(country, (name, tlat, tlon))| {
            (
                super::super::distance(lat, lon, *tlat, *tlon) * super::super::shared::KM_PER_MILE,
                name,
                country,
            )
        })
        .filter(|(d, _, _)| *d <= LANDMARK_KM)
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(d, name, country)| format!("{} from {name}, {country}", Units::Metric.distance(d)))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub coverage: Coverage,
    /// Nearest first.
    pub echoes: Vec<Echo>,
    pub notes: Vec<String>,
}

struct Geometry {
    /// Kilometres from the place, east and north, per window cell.
    east: Vec<f64>,
    north: Vec<f64>,
    dist: Vec<f64>,
}

fn geometry(scan: &Composite) -> Geometry {
    let (lat0, lon0) = scan.place;
    let n = scan.rows * scan.cols;
    let (mut east, mut north, mut dist) = (vec![0.0; n], vec![0.0; n], vec![f64::INFINITY; n]);
    for r in 0..scan.rows {
        for c in 0..scan.cols {
            let i = r * scan.cols + c;
            let Some((lat, lon)) = scan
                .grid
                .centre((scan.row0 + r as i64) as f64, (scan.col0 + c as i64) as f64)
            else {
                continue;
            };
            let d =
                super::super::distance(lat0, lon0, lat, lon) * super::super::shared::KM_PER_MILE;
            let b = super::super::bearing(lat0, lon0, lat, lon).to_radians();
            dist[i] = d;
            east[i] = d * b.sin();
            north[i] = d * b.cos();
        }
    }
    if let Some(i) = Some(scan.at.0 * scan.cols + scan.at.1).filter(|&i| i < n) {
        // The place's own cell is distance zero.
        dist[i] = 0.0;
        east[i] = 0.0;
        north[i] = 0.0;
    }
    Geometry { east, north, dist }
}

fn bearing_of(east: f64, north: f64) -> f64 {
    east.atan2(north).to_degrees().rem_euclid(360.0)
}

fn wet(scan: &Composite, s: Sample) -> Option<f32> {
    match s {
        Sample::Value(v) if v >= scan.quantity.wet_threshold() => Some(v),
        _ => None,
    }
}

/// Everything below assumes `scans[0]` is the newest and the rest are earlier
/// scans of the same product around the same place.
pub fn analyse(scans: &[Composite], radius_km: f64) -> Analysis {
    let Some(scan) = scans.first() else {
        return Analysis {
            coverage: Coverage::None,
            echoes: vec![],
            notes: vec![],
        };
    };
    let geo = geometry(scan);
    let inside: Vec<bool> = geo.dist.iter().map(|&d| d <= radius_km).collect();
    let total = inside.iter().filter(|&&b| b).count();
    let covered = scan
        .cells
        .iter()
        .zip(&inside)
        .filter(|(s, &i)| i && **s != Sample::NoCoverage)
        .count();
    let fraction = if total == 0 {
        0.0
    } else {
        covered as f64 / total as f64
    };
    let place_covered = scan.get(scan.at.0, scan.at.1) != Sample::NoCoverage;
    let coverage = if covered == 0 {
        Coverage::None
    } else if fraction >= 0.995 && place_covered {
        Coverage::Full
    } else {
        Coverage::Partial {
            covered: Some(fraction),
        }
    };
    let mut notes = Vec::new();
    if !place_covered && covered > 0 {
        notes.push("The location itself is outside radar coverage.".into());
    }
    if coverage == Coverage::None {
        return Analysis {
            coverage,
            echoes: vec![],
            notes,
        };
    }

    let regions = components(scan, &inside);
    let cell_km2 = scan.grid.cell_km().powi(2);
    let mut echoes = Vec::new();
    for cells in &regions {
        let (nearest_i, nearest) = cells
            .iter()
            .map(|&i| (i, geo.dist[i]))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, f64::INFINITY));
        if (cells.len() as f64) * cell_km2 < MIN_AREA_KM2 && nearest > scan.grid.cell_km() * 1.5 {
            continue;
        }
        let farthest = cells.iter().map(|&i| geo.dist[i]).fold(0.0, f64::max);
        let peak = cells
            .iter()
            .filter_map(|&i| wet(scan, scan.cells[i]))
            .fold(f32::MIN, f32::max) as f64;
        let (rate, max_dbz) = match scan.quantity {
            Quantity::Rate => (
                Some(Rate {
                    peak,
                    here: cells
                        .contains(&(scan.at.0 * scan.cols + scan.at.1))
                        .then(|| wet(scan, scan.get(scan.at.0, scan.at.1)))
                        .flatten()
                        .map(f64::from),
                    measure: RateMeasure::Rainfall,
                    complete: true,
                }),
                None,
            ),
            Quantity::Dbzh => (None, Some(peak)),
            Quantity::Acrr => (None, None),
        };
        let nearest = if nearest <= scan.grid.cell_km() * 0.75 {
            0.0
        } else {
            nearest
        };
        echoes.push((
            cells.clone(),
            Echo {
                kind: PrecipKind::Precipitation,
                nearest_km: nearest,
                bearing_deg: bearing_of(geo.east[nearest_i], geo.north[nearest_i]),
                farthest_km: farthest,
                points: cells.len(),
                landmark: (nearest > 1.0)
                    .then(|| {
                        let (r, c) = (nearest_i / scan.cols, nearest_i % scan.cols);
                        scan.grid
                            .centre((scan.row0 + r as i64) as f64, (scan.col0 + c as i64) as f64)
                    })
                    .flatten()
                    .and_then(|(lat, lon)| landmark(lat, lon)),
                // Absolute grid cells, stable between refreshes of the same grid.
                footprint: cells
                    .iter()
                    .map(|&i| {
                        let r = scan.row0 + (i / scan.cols) as i64;
                        let c = scan.col0 + (i % scan.cols) as i64;
                        (r * scan.grid.xsize as i64 + c) as u32
                    })
                    .collect(),
                rate,
                intensity: None,
                // OPERA's per-cell quality fields are not read yet; check a
                // real CIRRUS file for a usable quality group first.
                quality: None,
                max_dbz,
                motion: None,
                radial: None,
            },
        ));
    }
    echoes.sort_by(|a, b| a.1.nearest_km.total_cmp(&b.1.nearest_km));
    echoes.truncate(MAX_ECHOES);

    let mut stationary = false;
    for (cells, echo) in &mut echoes {
        match motion_of(scans, cells, &geo) {
            Some(Track::Moving(m)) => {
                let arrival = arrival(cells, &geo, &m, echo.nearest_km, scan.grid.cell_km());
                echo.motion = Some(Motion { arrival, ..m });
            }
            Some(Track::Stationary) => stationary = true,
            None => {}
        }
    }
    if stationary {
        notes.push("Some precipitation has barely moved over the last scans.".into());
    }
    if let Some(note) = comparison(scans, radius_km, echoes.first().map(|e| &e.1)) {
        notes.push(note);
    }
    if scan.quantity == Quantity::Rate && !echoes.is_empty() {
        notes.push(
            "OPERA estimates rate from reflectivity as if it were rain and does not say whether it is rain or snow."
                .into(),
        );
    }
    Analysis {
        coverage,
        echoes: echoes.into_iter().map(|(_, e)| e).collect(),
        notes,
    }
}

/// 8-connected wet regions inside the radius, as window cell indices.
fn components(scan: &Composite, inside: &[bool]) -> Vec<Vec<usize>> {
    let n = scan.rows * scan.cols;
    let mut seen = vec![false; n];
    let mut out = Vec::new();
    for start in 0..n {
        if seen[start] || !inside[start] || wet(scan, scan.cells[start]).is_none() {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let mut cells = Vec::new();
        while let Some(i) = stack.pop() {
            cells.push(i);
            let (r, c) = ((i / scan.cols) as i64, (i % scan.cols) as i64);
            for dr in -1..=1 {
                for dc in -1..=1 {
                    let (nr, nc) = (r + dr, c + dc);
                    if nr < 0 || nc < 0 || nr >= scan.rows as i64 || nc >= scan.cols as i64 {
                        continue;
                    }
                    let j = nr as usize * scan.cols + nc as usize;
                    if !seen[j] && inside[j] && wet(scan, scan.cells[j]).is_some() {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.push(cells);
    }
    out
}

enum Track {
    Moving(Motion),
    Stationary,
}

/// Cells moved between an older and a newer scan, found by the shift with
/// the smallest mean difference over the echo's neighbourhood.
fn displacement(
    older: &Composite,
    newer: &Composite,
    cells: &[usize],
    max_shift: i64,
) -> Option<(i64, i64)> {
    if older.rows != newer.rows
        || older.cols != newer.cols
        || older.row0 != newer.row0
        || older.col0 != newer.col0
        || older.grid != newer.grid
    {
        return None;
    }
    let cols = newer.cols as i64;
    let (mut r_lo, mut r_hi, mut c_lo, mut c_hi) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
    for &i in cells {
        let (r, c) = (i as i64 / cols, i as i64 % cols);
        r_lo = r_lo.min(r);
        r_hi = r_hi.max(r);
        c_lo = c_lo.min(c);
        c_hi = c_hi.max(c);
    }
    let margin = 2 * max_shift;
    let (r_lo, r_hi) = (
        (r_lo - margin).max(0),
        (r_hi + margin).min(newer.rows as i64 - 1),
    );
    let (c_lo, c_hi) = ((c_lo - margin).max(0), (c_hi + margin).min(cols - 1));
    let level = |scan: &Composite, r: i64, c: i64| -> Option<f32> {
        if r < 0 || c < 0 || r >= scan.rows as i64 || c >= cols {
            return None;
        }
        match scan.get(r as usize, c as usize) {
            Sample::NoCoverage => None,
            Sample::Dry => Some(0.0),
            Sample::Value(v) if v < scan.quantity.wet_threshold() => Some(0.0),
            Sample::Value(v) => Some(match scan.quantity {
                Quantity::Dbzh => v / 10.0,
                _ => (1.0 + v).ln() + 0.5,
            }),
        }
    };
    let mut scores = Vec::new();
    for dr in -max_shift..=max_shift {
        for dc in -max_shift..=max_shift {
            let (mut sum, mut count, mut lost) = (0.0f64, 0usize, 0usize);
            for r in r_lo..=r_hi {
                for c in c_lo..=c_hi {
                    let Some(now) = level(newer, r, c) else {
                        continue;
                    };
                    let Some(then) = level(older, r - dr, c - dc) else {
                        if now > 0.0 {
                            lost += 1;
                        }
                        continue;
                    };
                    if now > 0.0 || then > 0.0 {
                        sum += f64::from((now - then).abs());
                        count += 1;
                    }
                }
            }
            // A shift that drags the echo onto missing data proves nothing.
            if count >= MOTION_MIN_CELLS && lost * 5 < count {
                scores.push(((dr, dc), sum / count as f64));
            }
        }
    }
    if scores.len() < 9 {
        return None;
    }
    let (best, best_score) = scores.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1))?;
    let mut sorted: Vec<f64> = scores.iter().map(|s| s.1).collect();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    // The best shift must clearly beat a typical one and not sit on the edge
    // of the search, where the true shift may lie beyond it.
    if best_score > 0.7 * median || best.0.abs() == max_shift || best.1.abs() == max_shift {
        return None;
    }
    Some(best)
}

fn motion_of(scans: &[Composite], cells: &[usize], geo: &Geometry) -> Option<Track> {
    if scans.len() < 3 || cells.len() < MOTION_MIN_CELLS {
        return None;
    }
    let newest = &scans[0];
    let cell_km = newest.grid.cell_km();
    let mut vectors = Vec::new();
    for pair in scans.windows(2).take(2) {
        let (newer, older) = (&pair[0], &pair[1]);
        let minutes = (newer.nominal - older.nominal).num_minutes();
        if !(5..=30).contains(&minutes) {
            return None;
        }
        let hours = minutes as f64 / 60.0;
        let max_shift = ((MAX_SPEED_KMH * hours) / cell_km).ceil() as i64 + 1;
        let (dr, dc) = displacement(older, newer, cells, max_shift)?;
        vectors.push((dr, dc, hours));
    }
    // Convert grid shifts to kilometers east and north at the echo, using the
    // projected positions of the echo's centre cell and the shifted cell.
    let centre = cells[cells.len() / 2];
    let (r, c) = ((centre / newest.cols) as i64, (centre % newest.cols) as i64);
    let mut kmh = Vec::new();
    for (dr, dc, hours) in vectors {
        let (r2, c2) = (r - dr, c - dc);
        if r2 < 0 || c2 < 0 || r2 >= newest.rows as i64 || c2 >= newest.cols as i64 {
            return None;
        }
        let j = r2 as usize * newest.cols + c2 as usize;
        let east = (geo.east[centre] - geo.east[j]) / hours;
        let north = (geo.north[centre] - geo.north[j]) / hours;
        if !east.is_finite() || !north.is_finite() {
            return None;
        }
        kmh.push((east, north));
    }
    let (a, b) = (kmh[0], kmh[1]);
    let speed = |v: (f64, f64)| (v.0 * v.0 + v.1 * v.1).sqrt();
    let mean = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let gap = speed((a.0 - b.0, a.1 - b.1));
    if gap > (AGREE_FRACTION * speed(mean)).max(AGREE_FLOOR_KMH) {
        return None;
    }
    if speed(mean) < STATIONARY_KMH {
        return Some(Track::Stationary);
    }
    let span = (scans[0].nominal - scans[2].nominal).num_minutes();
    Some(Track::Moving(Motion {
        toward_deg: bearing_of(mean.0, mean.1),
        speed_kmh: speed(mean),
        scans: 3,
        span_minutes: span,
        arrival: None,
    }))
}

/// Straight-line projection of the echo's cells at the measured motion.
fn arrival(
    cells: &[usize],
    geo: &Geometry,
    motion: &Motion,
    nearest_km: f64,
    cell_km: f64,
) -> Option<String> {
    if nearest_km < 1.0 {
        return None;
    }
    let heading = motion.toward_deg.to_radians();
    let v = (
        motion.speed_kmh * heading.sin(),
        motion.speed_kmh * heading.cos(),
    );
    let vv = v.0 * v.0 + v.1 * v.1;
    let reach = cell_km.max(1.0);
    let mut first: Option<f64> = None;
    let mut closest: Option<(f64, f64, f64)> = None; // distance, east, north
    for &i in cells {
        let p = (geo.east[i], geo.north[i]);
        let t = -(p.0 * v.0 + p.1 * v.1) / vv;
        if t <= 0.0 {
            continue;
        }
        let q = (p.0 + v.0 * t, p.1 + v.1 * t);
        let d = (q.0 * q.0 + q.1 * q.1).sqrt();
        if d <= reach {
            let enter = t - ((reach * reach - d * d).max(0.0)).sqrt() / vv.sqrt();
            first = Some(first.map_or(enter, |f| f.min(enter)));
        }
        if closest.is_none_or(|c| d < c.0) {
            closest = Some((d, q.0, q.1));
        }
    }
    if let Some(hours) = first {
        let minutes = (hours * 60.0).max(0.0);
        if minutes <= ARRIVAL_HORIZON_MIN {
            let rounded = ((minutes / 5.0).round() * 5.0).max(5.0);
            return Some(format!(
                "If the area stayed together on that track, it could reach the location about {rounded:.0} minutes after the scan. That time may already have passed"
            ));
        }
        return None;
    }
    let (d, east, north) = closest?;
    if d > 3.0 * nearest_km.max(10.0) {
        return None;
    }
    Some(format!(
        "On this track it would pass about {:.0} kilometers to the {} of the location",
        d,
        super::super::compass(bearing_of(east, north))
    ))
}

/// How the nearest precipitation moved relative to the earliest usable scan.
fn comparison(scans: &[Composite], radius_km: f64, nearest: Option<&Echo>) -> Option<String> {
    let oldest = scans.last().filter(|_| scans.len() > 1)?;
    let minutes = (scans[0].nominal - oldest.nominal).num_minutes();
    if minutes < 5 || scans[0].nominal - oldest.nominal > Duration::minutes(60) {
        return None;
    }
    let before = analyse(std::slice::from_ref(oldest), radius_km);
    if matches!(before.coverage, Coverage::None) {
        return None;
    }
    let position = |echo: &Echo| {
        if echo.nearest_km == 0.0 {
            "at or near the location".to_owned()
        } else {
            format!(
                "{} {}",
                Units::Metric.distance(echo.nearest_km),
                super::super::compass(echo.bearing_deg)
            )
        }
    };
    match (before.echoes.first(), nearest) {
        (Some(old), Some(now)) if old.nearest_km == 0.0 && now.nearest_km == 0.0 => None,
        (Some(old), Some(now)) => Some(format!(
            "{minutes} minutes earlier, the nearest precipitation was {}. On the latest scan it was {}. These may be different areas.",
            position(old), position(now)
        )),
        (None, Some(_)) => Some(format!(
            "{minutes} minutes earlier, the map showed no precipitation areas nearby."
        )),
        (Some(_), None) => Some(format!(
            "{minutes} minutes earlier, the map showed precipitation nearby."
        )),
        (None, None) => None,
    }
}
