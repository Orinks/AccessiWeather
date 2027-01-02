//! NOAA MRMS CONUS surface precipitation type and radar rate.
//! See https://www.nssl.noaa.gov/projects/mrms/operational/tables.php
//! (209/6/0 and 209/6/1). Accept only the observed regular lat/lon, PNG-packed template.
mod movement;
pub mod provider;
use super::{
    bearing, compass, distance, local_time, miles, DateTime, HttpClient, Location, Utc,
    RADIUS_MILES,
};
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};

pub const URL: &str = "https://mrms.ncep.noaa.gov/2D/PrecipFlag/MRMS_PrecipFlag.latest.grib2.gz";
const W: usize = 321;
const WIDTH: usize = 7000;
const HEIGHT: usize = 3500;
const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Area {
    pub kind: &'static str,
    pub distance: f64,
    pub bearing: f64,
    pub farthest: f64,
    pub points: usize,
    /// Indices in the local 321 by 181 crop. At most 58,101 cells.
    pub footprint: Vec<u16>,
    pub peak_mm_hr: Option<f64>,
    /// Rate at the location's own grid point, when it is inside this area.
    pub here_mm_hr: Option<f64>,
    pub rate_incomplete: bool,
    /// Share of the area's points with radar quality index 0.5 or more.
    pub quality: Option<f64>,
    pub motion: Option<String>,
    /// Structured form of `motion`, for the shared radar model.
    pub track: Option<Track>,
    pub landmark: Option<String>,
}

/// Echo translation agreed by three consecutive scans.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub toward_deg: f64,
    pub mph: f64,
    pub scans: u8,
    pub span_minutes: i64,
    /// Pass or arrival and rate-change sentences, if any.
    pub extra: Option<String>,
}

impl Area {
    pub fn label(&self) -> String {
        let kind = match self.peak_mm_hr {
            Some(rate) => format!("Rain, estimated peak rate {rate:.1} millimeters per hour"),
            None => self.kind.into(),
        };
        let mut label = if self.distance < 0.6 {
            format!("{kind} at or near the location")
        } else {
            format!(
                "{}, nearest edge {} {}",
                kind,
                miles(self.distance),
                compass(self.bearing)
            )
        };
        if let Some(near) = &self.landmark {
            label += &format!(", {near}");
        }
        if let Some(motion) = &self.motion {
            label.push_str(". ");
            label.push_str(motion.trim_end_matches('.'));
        }
        label
    }
    pub fn details(&self) -> String {
        let label = self.label();
        let points = self.points;
        let extent = miles(self.farthest);
        let tracking = if self.motion.is_none() {
            " No reliable motion or arrival estimate."
        } else {
            ""
        };
        let rate = match (self.kind, self.peak_mm_hr) {
            ("Rain", None) => "Matching rainfall rate unavailable.",
            ("Rain", Some(_)) => {
                "Rate is the peak over the covered part of this area at scan time."
            }
            ("Snow", _) => "Snowfall rate unavailable.",
            _ => "Precipitation rate unavailable.",
        };
        format!(
            "{label}. Grid points in the search area, {points}. The farthest is {extent} away. \
            NOAA MRMS estimates precipitation type on a roughly one kilometer grid. \
            {rate}{tracking}"
        )
    }
}

#[derive(Debug, Clone)]
pub struct Mosaic {
    pub scanned: DateTime<Utc>,
    pub areas: Vec<Area>,
    pub partial: bool,
}

/// Per-window history of the nearest classified edge of each kind. Never
/// assume two connected regions in separate mosaics are the same storm.
#[derive(Default)]
pub struct History {
    edges: std::collections::VecDeque<(DateTime<Utc>, Vec<Area>)>,
    tracker: movement::Tracker,
}

impl History {
    pub fn track(&mut self, grid: &mut Mosaic, place: &Location) {
        self.tracker.update(grid, place);
    }
    pub fn record(&mut self, grid: &Mosaic) -> String {
        if grid.partial {
            return " Precipitation comparison unavailable with incomplete coverage.".into();
        }
        if self
            .edges
            .back()
            .is_some_and(|(time, _)| *time > grid.scanned)
        {
            return " Older grid received. No comparison available.".into();
        }
        self.edges
            .retain(|(time, _)| grid.scanned - *time <= chrono::Duration::minutes(60));
        let nearest = grid.nearest();
        let mut text = String::new();
        if let Some((time, prior)) = self.edges.front() {
            let minutes = (grid.scanned - *time).num_minutes();
            if minutes >= 1 {
                for area in &nearest {
                    if let Some(old) = prior.iter().find(|old| old.kind == area.kind) {
                        let kind = area.kind.to_lowercase();
                        let kind = kind.trim_end_matches(" indication");
                        let (before, now) = (miles(old.distance), miles(area.distance));
                        if old.distance < 0.6 && area.distance < 0.6 {
                            text += &format!(
                                " {} was also at or near the location {minutes} minutes earlier.",
                                area.kind
                            );
                        } else if before == now && compass(old.bearing) == compass(area.bearing) {
                            text += &format!(
                                " The closest {kind} indication was in about the same place {minutes} minutes earlier, {now} {}.",
                                compass(area.bearing)
                            );
                        } else {
                            text += &format!(
                                " {minutes} minutes earlier, the closest {kind} indication was {before} {}. Now it is {now} {}.",
                                compass(old.bearing), compass(area.bearing)
                            );
                        }
                    }
                }
                if !text.is_empty() {
                    text += " These may be different areas.";
                }
                for kind in ["Rain", "Snow", "Convection", "Hail indication"] {
                    let before = prior.iter().any(|a| a.kind == kind);
                    let after = nearest.iter().any(|a| a.kind == kind);
                    if before != after {
                        let when = if before {
                            "only on the earlier grid"
                        } else {
                            "only on the current grid"
                        };
                        text+=&format!(" Comparing with {minutes} minutes earlier, {kind} was classified {when}.");
                    }
                }
                if prior.is_empty() && nearest.is_empty() {
                    text+=&format!(" No precipitation classified on the grid {minutes} minutes earlier either.");
                }
            }
        }
        if self
            .edges
            .back()
            .is_none_or(|(time, _)| *time < grid.scanned)
        {
            self.edges.push_back((grid.scanned, nearest));
        }
        text
    }
}

impl Mosaic {
    fn nearest(&self) -> Vec<Area> {
        let mut nearest = Vec::new();
        for a in &self.areas {
            if !nearest.iter().any(|other: &Area| other.kind == a.kind) {
                nearest.push(a.clone());
            }
        }
        nearest
    }

    pub fn summary(&self, place: &Location, twelve: bool) -> String {
        let mut s = format!(
            "NOAA MRMS precipitation type, {}. ",
            local_time(self.scanned, place, twelve)
        );
        if !self.areas.is_empty() {
            s += &format!(
                "{} precipitation {} within 60 miles. {}.",
                self.areas.len(),
                if self.areas.len() == 1 {
                    "area"
                } else {
                    "areas"
                },
                self.nearest()
                    .iter()
                    .map(Area::label)
                    .collect::<Vec<_>>()
                    .join(". ")
            );
        } else {
            s += "No precipitation classified in the covered grid within 60 miles.";
        }
        if self.partial {
            s += " Coverage is incomplete.";
        }
        s
    }
}

/// Seed comparisons only from historical scans with exactly the requested
/// timestamps. Never substitute an archived grid for the current display.
pub fn prior_scans(
    http: &dyn HttpClient,
    place: &Location,
    latest: DateTime<Utc>,
    cancel: &AtomicBool,
) -> (History, usize) {
    let mut history = History::default();
    let mut used = 0;
    for minutes in [30, 8, 4] {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let Some(at) = latest.checked_sub_signed(chrono::Duration::minutes(minutes)) else {
            continue;
        };
        let url = format!(
            "https://mrms.ncep.noaa.gov/2D/PrecipFlag/MRMS_PrecipFlag_00.00_{}.grib2.gz",
            at.format("%Y%m%d-%H%M%S")
        );
        let Ok(bytes) = http.get_binary(&url, LIMIT) else {
            continue;
        };
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let Ok(mut grid) = decode(&bytes, place, at) else {
            continue;
        };
        if grid.scanned != at || grid.partial {
            continue;
        }
        if minutes != 30 {
            history.track(&mut grid, place);
        }
        history.record(&grid);
        used += 1;
    }
    (history, used)
}

pub fn fetch(
    http: &dyn HttpClient,
    place: &Location,
    cancel: &AtomicBool,
) -> Result<Mosaic, &'static str> {
    if !super::shared::is_us(place)
        || !(20.0..55.).contains(&place.latitude)
        || !(-130.0..-60.).contains(&place.longitude)
    {
        return Err("Precipitation grid unavailable outside the contiguous US.");
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Radar check stopped.");
    }
    let bytes = http
        .get_binary(URL, LIMIT)
        .map_err(|_| "Could not retrieve NOAA precipitation data.")?;
    let mut mosaic = decode(&bytes, place, Utc::now())?;
    if !cancel.load(Ordering::Acquire) && mosaic.areas.iter().any(|a| a.kind == "Rain") {
        // A different latest scan could be minutes ahead or behind. Request
        // the matching timestamp and check it again in the GRIB2 header.
        let url = format!(
            "https://mrms.ncep.noaa.gov/2D/PrecipRate/MRMS_PrecipRate_00.00_{}.grib2.gz",
            mosaic.scanned.format("%Y%m%d-%H%M%S")
        );
        if let Ok(bytes) = http.get_binary(&url, LIMIT) {
            if let Some((time, rates)) = field(&bytes, Product::Rate) {
                mosaic.apply_rates(time, &rates, place);
            }
        }
    }
    Ok(mosaic)
}

fn origin(place: &Location) -> (i32, i32) {
    (
        ((place.longitude + 129.995) * 100.).round() as i32,
        ((54.995 - place.latitude) * 100.).round() as i32,
    )
}

impl Mosaic {
    fn apply_rates(&mut self, time: DateTime<Utc>, rates: &[u8], place: &Location) {
        if self.scanned != time {
            return;
        }
        let (x, y) = origin(place);
        let center = (90 * W + 160) as u16;
        for area in self.areas.iter_mut().filter(|a| a.kind == "Rain") {
            if area.footprint.contains(&center) {
                let offset = (y as usize * WIDTH + x as usize) * 2;
                area.here_mm_hr = rates
                    .get(offset..offset + 2)
                    .map(|b| (f64::from(u16::from_be_bytes([b[0], b[1]])) - 30.) / 10.)
                    .filter(|r| (0.0..=1000.).contains(r));
            }
            let mut covered = 0;
            area.peak_mm_hr = area
                .footprint
                .iter()
                .filter_map(|&index| {
                    let i = x + i32::from(index) % W as i32 - 160;
                    let j = y + i32::from(index) / W as i32 - 90;
                    if !(0..WIDTH as i32).contains(&i) || !(0..HEIGHT as i32).contains(&j) {
                        return None;
                    }
                    let offset = (j as usize * WIDTH + i as usize) * 2;
                    let sample =
                        u16::from_be_bytes(rates.get(offset..offset + 2)?.try_into().ok()?);
                    // Reference -30, binary scale 0, decimal scale 1. Missing and
                    // outside-coverage flags are negative and never become zero.
                    let rate = (f64::from(sample) - 30.) / 10.;
                    (0.0..=1000.).contains(&rate).then_some(rate)
                })
                .inspect(|_| covered += 1)
                .max_by(f64::total_cmp);
            area.rate_incomplete = covered < area.footprint.len();
        }
    }
}

impl Mosaic {
    /// Mark each area with the share of its points where MRMS rates radar
    /// quality at least 0.5. Only a quality grid from the same scan time.
    fn apply_quality(&mut self, time: DateTime<Utc>, quality: &[u8], place: &Location) {
        if self.scanned != time {
            return;
        }
        let (x, y) = origin(place);
        for area in &mut self.areas {
            let good = area
                .footprint
                .iter()
                .filter(|&&index| {
                    let i = x + i32::from(index) % W as i32 - 160;
                    let j = y + i32::from(index) / W as i32 - 90;
                    (0..WIDTH as i32).contains(&i)
                        && (0..HEIGHT as i32).contains(&j)
                        && quality
                            .get(j as usize * WIDTH + i as usize)
                            .is_some_and(|&q| q >= 35)
                })
                .count();
            area.quality = Some(good as f64 / area.footprint.len().max(1) as f64);
        }
    }
}

#[derive(Clone, Copy)]
enum Product {
    Flag,
    Rate,
    /// MRMS RadarQualityIndex (209/8/0), 0 to 1 in steps of 0.1.
    Quality,
}
fn section<'a>(buf: &mut &'a [u8], id: u8) -> Option<&'a [u8]> {
    let size = u32::from_be_bytes(buf.get(..4)?.try_into().ok()?) as usize;
    let (part, tail) = buf.split_at_checked(size)?;
    *buf = tail;
    (part.get(4) == Some(&id)).then_some(part)
}

fn unpack(buf: &[u8], expected: Product) -> Option<(DateTime<Utc>, Vec<u8>)> {
    if buf.get(..8)? != b"GRIB\0\0\xd1\x02"
        || u64::from_be_bytes(buf.get(8..16)?.try_into().ok()?) != buf.len() as u64
    {
        return None;
    }
    let mut rest = &buf[16..];
    let time = section(&mut rest, 1)?;
    let grid = section(&mut rest, 3)?;
    let product = section(&mut rest, 4)?;
    let packing = section(&mut rest, 5)?;
    let bitmap = section(&mut rest, 6)?;
    let image = section(&mut rest, 7)?;
    let (code, layout, depth, stride) = match expected {
        Product::Quality => (
            [8, 0],
            [0, 41, 0xc1, 0xf0, 0, 0, 0, 0, 0, 1, 8],
            png::BitDepth::Eight,
            1,
        ),
        Product::Flag => (
            [6, 0],
            [0, 41, 0xc0, 0x40, 0, 0, 0, 0, 0, 0, 8],
            png::BitDepth::Eight,
            1,
        ),
        Product::Rate => (
            [6, 1],
            [0, 41, 0xc1, 0xf0, 0, 0, 0, 0, 0, 1, 16],
            png::BitDepth::Sixteen,
            2,
        ),
    };
    let number = |i| Some(u32::from_be_bytes(grid.get(i..i + 4)?.try_into().ok()?));
    // North to south, 0.01 degrees, centers at 54.995 N, 129.995 W.
    if rest != b"7777"
        || time.len() != 21
        || grid.len() != 72
        || grid[12..14] != [0, 0]
        || number(6)? != 24_500_000
        || number(30)? != 7000
        || number(34)? != 3500
        || number(38)? != 1
        || number(42)? != 1_000_000
        || number(46)? != 54_995_000
        || number(50)? != 230_005_000
        || number(63)? != 10_000
        || number(67)? != 10_000
        || grid[71] != 0
        || product.get(7..11)? != [0, 0, code[0], code[1]]
        || product.get(18..22)? != [0; 4]
        || bitmap.get(5) != Some(&255)
        || packing.len() != 21
        || packing[5..9] != grid[6..10]
        || packing[9..20] != layout
    {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(
        u16::from_be_bytes([time[12], time[13]]) as i32,
        time[14].into(),
        time[15].into(),
    )?;
    let scanned = date
        .and_hms_opt(time[16].into(), time[17].into(), time[18].into())?
        .and_utc();
    let mut reader = png::Decoder::new(Cursor::new(&image[5..]))
        .read_info()
        .ok()?;
    let info = reader.info();
    if info.width != WIDTH as u32
        || info.height != HEIGHT as u32
        || info.color_type != png::ColorType::Grayscale
        || info.bit_depth != depth
        || info.animation_control.is_some()
    {
        return None;
    }
    let mut pixels = vec![0; WIDTH * HEIGHT * stride];
    reader.next_frame(&mut pixels).ok()?;
    reader.finish().ok()?;
    Some((scanned, pixels))
}

fn field(bytes: &[u8], expected: Product) -> Option<(DateTime<Utc>, Vec<u8>)> {
    if bytes.len() > LIMIT {
        return None;
    }
    let mut data = Vec::new();
    let raw = if bytes.starts_with(b"GRIB") {
        bytes
    } else {
        flate2::read::GzDecoder::new(bytes)
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > LIMIT {
            return None;
        }
        &data
    };
    unpack(raw, expected)
}

pub fn decode(bytes: &[u8], place: &Location, now: DateTime<Utc>) -> Result<Mosaic, &'static str> {
    let bad = "Invalid or unsupported NOAA precipitation grid.";
    if !place.valid_coordinates() {
        return Err(bad);
    }
    let (scanned, pixels) = field(bytes, Product::Flag).ok_or(bad)?;
    if scanned < now - chrono::Duration::minutes(15) || scanned > now + chrono::Duration::minutes(5)
    {
        return Err("NOAA precipitation scan is stale or the clock is incorrect.");
    }
    decode_pixels(scanned, &pixels, place)
}

fn decode_pixels(
    scanned: DateTime<Utc>,
    pixels: &[u8],
    place: &Location,
) -> Result<Mosaic, &'static str> {
    // Crop before grouping. Even at 55 degrees north 60 miles is <1.6 degrees.
    let (x, y) = origin(place);
    regions(scanned, |dx, dy| {
        let (i, j) = (x + dx, y + dy);
        let value = if (0..WIDTH as i32).contains(&i) && (0..HEIGHT as i32).contains(&j) {
            pixels[j as usize * WIDTH + i as usize]
        } else {
            0
        };
        let lat = 54.995 - j as f64 / 100.;
        let lon = i as f64 / 100. - 129.995;
        (
            value,
            distance(place.latitude, place.longitude, lat, lon),
            bearing(place.latitude, place.longitude, lat, lon),
        )
    })
}

fn regions(
    scanned: DateTime<Utc>,
    point: impl Fn(i32, i32) -> (u8, f64, f64),
) -> Result<Mosaic, &'static str> {
    let mut cells = vec![None; W * 181];
    let mut partial = false;
    let mut covered = false;
    for (i, slot) in cells.iter_mut().enumerate() {
        let (value, d, b) = point((i % W) as i32 - 160, (i / W) as i32 - 90);
        if d > RADIUS_MILES {
            continue;
        }
        // Template 5.41 reference -3, both scale factors zero.
        let kind = match value as i16 - 3 {
            0 => {
                covered = true;
                continue;
            }
            1 | 10 | 91 | 96 => "Rain",
            3 => "Snow",
            6 => "Convection",
            7 => "Hail indication",
            _ => {
                partial = true;
                continue;
            }
        };
        covered = true;
        *slot = Some((kind, d, b));
    }
    if !covered {
        return Err("No usable NOAA precipitation coverage within 60 miles.");
    }
    let mut areas = Vec::new();
    for i in 0..cells.len() {
        let Some((kind, d, b)) = cells[i].take() else {
            continue;
        };
        let mut area = Area {
            kind,
            distance: d,
            bearing: b,
            farthest: d,
            ..Default::default()
        };
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            area.points += 1;
            area.footprint.push(k as u16);
            for row in (k / W).saturating_sub(1)..=(k / W + 1).min(180) {
                for col in (k % W).saturating_sub(1)..=(k % W + 1).min(W - 1) {
                    let n = row * W + col;
                    if let Some((other, d, b)) = cells[n] {
                        if other != kind {
                            continue;
                        }
                        cells[n] = None;
                        stack.push(n);
                        if d < area.distance {
                            area.distance = d;
                            area.bearing = b;
                        }
                        area.farthest = area.farthest.max(d);
                    }
                }
            }
        }
        areas.push(area);
    }
    areas.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    Ok(Mosaic {
        scanned,
        areas,
        partial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archived_rate_requires_same_time_and_rain() {
        let bytes = include_bytes!(
            "../../../../testdata/radar/MRMS_PrecipRate_00.00_20250601-005800.grib2.gz"
        );
        let (time, rates) = field(bytes, Product::Rate).unwrap();
        assert_eq!(
            time,
            "2025-06-01T00:58:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert!(field(bytes, Product::Flag).is_none());
        assert!(field(GRID, Product::Rate).is_none());
        let place = Location::new("Sample", 38.255, -106.105);
        assert_eq!(origin(&place), (2389, 1674));
        let mut grid =
            regions(time, |x, y| (if x == 0 && y == 0 { 4 } else { 3 }, 0., 0.)).unwrap();
        grid.apply_rates(time + chrono::Duration::minutes(2), &rates, &place);
        assert_eq!(grid.areas[0].peak_mm_hr, None);
        grid.areas[0].kind = "Snow";
        grid.apply_rates(time, &rates, &place);
        assert_eq!(grid.areas[0].peak_mm_hr, None);
        grid.areas[0].kind = "Rain";
        grid.apply_rates(time, &rates, &place);
        assert_eq!(grid.areas[0].peak_mm_hr, Some(27.));
        assert!(grid
            .summary(&place, true)
            .contains("27.0 millimeters per hour"));
    }

    #[test]
    fn historical_lookup_checks_exact_times_and_cancellation() {
        use crate::http::HttpError;
        use std::sync::Mutex;
        struct Archive(Mutex<Vec<String>>);
        impl HttpClient for Archive {
            fn get_json(&self, _: &str) -> Result<serde_json::Value, HttpError> {
                unreachable!()
            }
            fn get_binary(&self, url: &str, limit: usize) -> Result<Vec<u8>, HttpError> {
                assert_eq!(limit, LIMIT);
                self.0.lock().unwrap().push(url.into());
                // Simulate a cache returning a duplicate scan for all requests.
                Ok(GRID.to_vec())
            }
        }
        let http = Archive(Mutex::default());
        let place = Location::new("Sample", 40., -90.);
        let latest = "2026-11-28T18:48:00Z".parse().unwrap();
        let cancel = AtomicBool::new(true);
        assert_eq!(prior_scans(&http, &place, latest, &cancel).1, 0);
        assert!(http.0.lock().unwrap().is_empty());
        cancel.store(false, Ordering::Release);
        let (history, count) = prior_scans(&http, &place, latest, &cancel);
        assert_eq!(count, 1);
        assert_eq!(history.edges[0].0, latest - chrono::Duration::minutes(4));
        let calls = http.0.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for (url, stamp) in calls.iter().zip(["181800", "184000", "184400"]) {
            assert_eq!(*url,format!("https://mrms.ncep.noaa.gov/2D/PrecipFlag/MRMS_PrecipFlag_00.00_20261128-{stamp}.grib2.gz"));
        }
    }

    /// Survey archived scans for areas the tracker can follow. Run with
    /// AW_SURVEY_DIR holding three PrecipFlag files 4 minutes apart:
    /// cargo test -p aw-providers survey_motion -- --ignored --nocapture
    #[test]
    #[ignore]
    fn survey_motion() {
        let Some(dir) = std::env::var_os("AW_SURVEY_DIR") else {
            return;
        };
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.to_string_lossy().contains("PrecipFlag"))
            .collect();
        files.sort();
        let grids: Vec<_> = files
            .iter()
            .map(|f| field(&std::fs::read(f).unwrap(), Product::Flag).unwrap())
            .collect();
        let step = std::env::var("AW_SURVEY_STEP")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.0);
        let mut lat = 25.0;
        while lat < 49.0 {
            let mut lon = -124.0;
            while lon < -67.0 {
                let place = Location::new("Survey", lat, lon).with_country("US");
                let mut history = History::default();
                let mut last = None;
                for (time, pixels) in &grids {
                    if let Ok(mut grid) = decode_pixels(*time, pixels, &place) {
                        history.track(&mut grid, &place);
                        last = Some(grid);
                    }
                }
                if let Some(grid) = last {
                    for a in grid.areas.iter().filter(|a| a.track.is_some()) {
                        let t = a.track.as_ref().unwrap();
                        println!(
                            "MOTION {lat:.2},{lon:.2} {} nearest {:.1} mi bearing {:.0} points {} toward {:.0} deg {:.1} mph | {}",
                            a.kind, a.distance, a.bearing, a.points, t.toward_deg, t.mph,
                            a.motion.as_deref().unwrap_or("")
                        );
                    }
                }
                lon += step;
            }
            lat += step;
        }
    }

    const GRID: &[u8] =
        include_bytes!("../../../../testdata/radar/MRMS_PrecipFlag_00.00_20261128-184400.grib2.gz");

    #[test]
    fn archived_radar_grid_distinguishes_rain_snow_stale_and_corruption() {
        let now = "2026-11-28T18:44:00Z".parse().unwrap();
        for (lat, lon, kind) in [(43.605, -105.225, "Snow"), (44.465, -85.055, "Rain")] {
            let place = Location::new("Example", lat, lon);
            let grid = decode(GRID, &place, now).unwrap();
            assert_eq!(grid.scanned, now);
            assert_eq!(grid.areas[0].kind, kind);
            assert!(grid.areas[0].distance < 0.01);
        }
        let place = Location::new("Example", 40., -75.);
        assert!(decode(GRID, &place, now + chrono::Duration::minutes(16))
            .unwrap_err()
            .contains("stale"));
        assert!(decode(&GRID[..GRID.len() - 5], &place, now).is_err());
        assert!(decode(b"GRIB", &place, now).is_err());
    }

    #[test]
    fn history_needs_distinct_grids_and_expires_after_one_hour() {
        let mut history = History::default();
        let mut g = Mosaic {
            scanned: Utc::now(),
            partial: false,
            areas: vec![Area {
                kind: "Rain",
                distance: 32.,
                bearing: 90.,
                points: 1,
                farthest: 32.,
                ..Default::default()
            }],
        };
        assert!(history.record(&g).is_empty());
        assert!(history.record(&g).is_empty());
        g.scanned += chrono::Duration::minutes(40);
        g.areas[0].distance = 12.;
        let s = history.record(&g);
        assert!(
            s.contains("40 minutes earlier")
                && s.contains("32 miles east")
                && s.contains("12 miles east")
        );
        g.scanned += chrono::Duration::minutes(61);
        assert!(history.record(&g).is_empty());
        g.partial = true;
        assert!(history.record(&g).contains("unavailable"));
    }

    #[test]
    fn missing_coverage_is_not_a_dry_classification() {
        let now = Utc::now();
        assert!(regions(now, |_, _| (0, 1., 0.)).is_err());
        let grid = regions(now, |x, y| match (x, y) {
            (1, 0) => (6, 1., 90.),
            (2, 1) => (6, 2., 110.),
            (3, 1) => (4, 3., 100.),
            (4, 1) => (10, 61., 100.),
            _ => (0, 5., 20.),
        })
        .unwrap();
        assert!(grid.partial);
        assert_eq!(grid.areas.len(), 2);
        assert_eq!(grid.areas[0].points, 2);
        assert_eq!(grid.areas[1].kind, "Rain");
        assert!(grid.areas[0].label().contains("east"));
        let dry = regions(now, |_, _| (3, 1., 0.)).unwrap();
        assert!(dry.areas.is_empty() && !dry.partial);
    }
}
