//! NOAA MRMS CONUS surface precipitation type. This is a classification,
//! not a rate. See https://www.nssl.noaa.gov/projects/mrms/operational/tables.php
//! (209/6/0). Accept only the observed regular lat/lon, PNG-packed template.
use super::{
    bearing, compass, distance, local_time, miles, DateTime, HttpClient, Location, Utc,
    RADIUS_MILES,
};
use std::io::{Cursor, Read};

pub const URL: &str = "https://mrms.ncep.noaa.gov/2D/PrecipFlag/MRMS_PrecipFlag.latest.grib2.gz";
const WIDTH: usize = 7000;
const HEIGHT: usize = 3500;
const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Area {
    pub kind: &'static str,
    pub distance: f64,
    pub bearing: f64,
    pub farthest: f64,
    pub points: usize,
}

impl Area {
    pub fn label(&self) -> String {
        if self.distance < 0.6 {
            format!("{} at or near the location", self.kind)
        } else {
            format!(
                "{}, nearest edge {} {}",
                self.kind,
                miles(self.distance),
                compass(self.bearing)
            )
        }
    }
    pub fn details(&self) -> String {
        let label = self.label();
        let points = self.points;
        let extent = miles(self.farthest);
        format!(
            "{label}. Grid points in the search area, {points}. The farthest is {extent} away. \
            NOAA MRMS estimates precipitation type on a roughly one kilometer grid. \
            Intensity, motion and arrival are unavailable from this layer."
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
pub struct History(std::collections::VecDeque<(DateTime<Utc>, Vec<Area>)>);

impl History {
    pub fn record(&mut self, grid: &Mosaic) -> String {
        if grid.partial {
            return " Precipitation comparison unavailable with incomplete coverage.".into();
        }
        if self.0.back().is_some_and(|(time, _)| *time > grid.scanned) {
            return " Older grid received. No comparison available.".into();
        }
        self.0
            .retain(|(time, _)| grid.scanned - *time <= chrono::Duration::minutes(60));
        let nearest = grid.nearest();
        let mut text = String::new();
        if let Some((time, prior)) = self.0.front() {
            let minutes = (grid.scanned - *time).num_minutes();
            if minutes >= 1 {
                for area in &nearest {
                    if let Some(old) = prior.iter().find(|old| old.kind == area.kind) {
                        let kind = area.kind.to_lowercase();
                        text += &format!(
                            " {minutes} minutes earlier, the closest {kind} indication was {} {}. Now it is {} {}.",
                            miles(old.distance), compass(old.bearing), miles(area.distance), compass(area.bearing)
                        );
                    }
                }
                if !text.is_empty() {
                    text += " These may be different areas.";
                }
            }
        }
        if self.0.back().is_none_or(|(time, _)| *time < grid.scanned) {
            self.0.push_back((grid.scanned, nearest));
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

pub fn fetch(http: &dyn HttpClient, place: &Location) -> Result<Mosaic, &'static str> {
    if !aw_core::is_us_location(place)
        || !(20.0..55.).contains(&place.latitude)
        || !(-130.0..-60.).contains(&place.longitude)
    {
        return Err("Precipitation grid unavailable outside the contiguous US.");
    }
    let bytes = http
        .get_binary(URL, LIMIT)
        .map_err(|_| "Could not retrieve NOAA precipitation data.")?;
    decode(&bytes, place, Utc::now())
}

fn section<'a>(buf: &mut &'a [u8], id: u8) -> Option<&'a [u8]> {
    let size = u32::from_be_bytes(buf.get(..4)?.try_into().ok()?) as usize;
    let (part, tail) = buf.split_at_checked(size)?;
    *buf = tail;
    (part.get(4) == Some(&id)).then_some(part)
}

fn unpack(buf: &[u8]) -> Option<(DateTime<Utc>, Vec<u8>)> {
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
        || product.get(7..11)? != [0, 0, 6, 0]
        || product.get(18..22)? != [0; 4]
        || bitmap.get(5) != Some(&255)
        || packing.len() != 21
        || packing[5..9] != grid[6..10]
        || packing[9..20] != [0, 41, 0xc0, 0x40, 0, 0, 0, 0, 0, 0, 8]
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
        || info.bit_depth != png::BitDepth::Eight
        || info.animation_control.is_some()
    {
        return None;
    }
    let mut pixels = vec![0; WIDTH * HEIGHT];
    reader.next_frame(&mut pixels).ok()?;
    reader.finish().ok()?;
    Some((scanned, pixels))
}

pub fn decode(bytes: &[u8], place: &Location, now: DateTime<Utc>) -> Result<Mosaic, &'static str> {
    let bad = "Invalid or unsupported NOAA precipitation grid.";
    if bytes.len() > LIMIT || !place.valid_coordinates() {
        return Err(bad);
    }
    let mut data = Vec::new();
    let raw = if bytes.starts_with(b"GRIB") {
        bytes
    } else {
        flate2::read::GzDecoder::new(bytes)
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| bad)?;
        if data.len() > LIMIT {
            return Err(bad);
        }
        &data
    };
    let (scanned, pixels) = unpack(raw).ok_or(bad)?;
    if scanned < now - chrono::Duration::minutes(15) || scanned > now + chrono::Duration::minutes(5)
    {
        return Err("NOAA precipitation scan is stale or the clock is incorrect.");
    }
    // Crop before grouping. Even at 55 degrees north 60 miles is <1.6 degrees.
    let x = ((place.longitude + 129.995) * 100.).round() as i32;
    let y = ((54.995 - place.latitude) * 100.).round() as i32;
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
    const W: usize = 321;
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
            points: 0,
        };
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            area.points += 1;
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
