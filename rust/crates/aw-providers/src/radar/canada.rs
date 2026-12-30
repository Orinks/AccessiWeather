//! Environment and Climate Change Canada (ECCC) North American radar
//! composite, 1 km, as a shared [`RadarProvider`].
//!
//! Sources, from ECCC's own documentation (MSC Open Data, readme_radar,
//! readme_radar_geomet, readme_radar-composite-datamart and
//! readme_radar-sptp-datamart):
//! - Rain rate in mm/h (`RADAR_1KM_RRAI`) and snow rate in cm/h
//!   (`RADAR_1KM_RSNO`), from DPQPE for Canadian S-band radars and NOAA MRMS
//!   reflectivity for US radars, converted with ECCC's formulas. Both rates
//!   cover the same echoes: they are two conversions, not a type
//!   classification.
//! - Surface precipitation type (`Radar_1km_SfcPrecipType`), coded 110 to 520
//!   (snow, mixed rain/snow, rain, hail or rain, freezing rain, each with an
//!   intensity class). Range 240 km for Canadian radars and 230 km for US
//!   radars.
//! - Every 6 minutes, available about 8 minutes after the valid time.
//! - GeoMet WCS 2.0.1 returns a GeoTIFF subset of any layer at an exact TIME,
//!   so one scan here is a few hundred kilobytes, not the whole continent.
//!   The Datamart keeps the full GeoTIFF files for 30 days, by date.
//! - Licence: ECCC Data Servers End-use Licence, with attribution
//!   "Data Source: Environment and Climate Change Canada".
//!
//! Not yet verified against a real file, because the ECCC hosts are blocked
//! from the build container: the GeoTIFF CRS of a WCS response (requested as
//! EPSG:4326 here), that WCS serves these layers as numeric GeoTIFF, which
//! value means "no precipitation" in the type product (0 is assumed), the
//! values of the coverage layers (positive is assumed to mean covered), and
//! the Datamart directories. Each of those fails safe: an unexpected CRS is
//! refused, a dry cell counts as covered only where the coverage layer says
//! so (otherwise coverage is partial), and an unknown type code is treated as
//! missing rather than dry.
#[path = "canada/geotiff.rs"]
mod geotiff;

use super::shared::{
    freshness, Basis, Capabilities, Clock, Coverage, Echo, Failure, Freshness, Intensity,
    PrecipKind, RadarProvider, Rate, RateMeasure, Reach, Report, ScanContext, SourceInfo,
    KM_PER_MILE,
};
use super::{bearing, distance, DateTime, Location, Utc, RADIUS_MILES};
use chrono::{Duration, DurationRound, Timelike};
use geotiff::GeoTiff;
use std::{collections::BTreeMap, sync::LazyLock};

pub const GEOMET: &str = "https://geo.weather.gc.ca/geomet";
pub const HPFX: &str = "https://hpfx.collab.science.gc.ca";
/// One WCS subset is far smaller; this only stops a runaway response.
const SUBSET_LIMIT: usize = 8 * 1024 * 1024;
/// Scans tried, newest first, before giving up as unavailable.
const TRIES: i64 = 3;
/// A connected area with fewer cells than this, and not at the location, is
/// counted but not listed.
const MIN_CELLS: usize = 3;
/// Composite extent, from the ECCC catalogue record.
const EXTENT: (f64, f64, f64, f64) = (-170.32, -50.0, 16.93, 67.19);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Rain,
    Snow,
    Type,
    /// Where the rain composite has radar coverage at this time.
    RainCoverage,
    /// Where the precipitation type product has coverage (240 km from
    /// Canadian radars, 230 km from US radars).
    TypeCoverage,
}

impl Layer {
    pub fn coverage_id(self) -> &'static str {
        match self {
            Layer::Rain => "RADAR_1KM_RRAI",
            Layer::Snow => "RADAR_1KM_RSNO",
            Layer::Type => "Radar_1km_SfcPrecipType",
            Layer::RainCoverage => "RADAR_COVERAGE_RRAI",
            Layer::TypeCoverage => "Radar-Coverage_SfcPrecipType",
        }
    }
    /// Datamart file name, as documented.
    pub fn file_name(self, at: DateTime<Utc>) -> String {
        let t = at.format("%Y%m%dT%H%MZ");
        match self {
            Layer::Rain => format!("{t}_MSC_Radar-Composite_MMHR_1km.tif"),
            Layer::Snow => format!("{t}_MSC_Radar-Composite_CMHR_1km.tif"),
            Layer::Type => format!("{t}_MSC_Radar-Composite_SfcPrecipType_1km.tif"),
            // Coverage is only documented as a GeoMet layer.
            Layer::RainCoverage | Layer::TypeCoverage => String::new(),
        }
    }
}

/// A bounded WCS GetCoverage request for the box around a place.
pub fn wcs_url(layer: Layer, at: DateTime<Utc>, place: &Location, radius_km: f64) -> String {
    let (w, e, s, n) = bbox(place, radius_km);
    format!(
        "{GEOMET}?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID={}\
         &SUBSETTINGCRS=EPSG:4326&OUTPUTCRS=EPSG:4326\
         &SUBSET=x({w:.3},{e:.3})&SUBSET=y({s:.3},{n:.3})\
         &INTERPOLATION=NEAREST&FORMAT=image/tiff&TIME={}",
        layer.coverage_id(),
        at.format("%Y-%m-%dT%H:%M:00Z")
    )
}

/// The full Datamart file on the HPFX mirror, at the documented directory
/// (`{YYYYMMDD}/radar/composite` and `/radar/sptp`). Not fetched yet: kept
/// for archived replays beyond GeoMet's 3 hours once checked against the
/// live server. `None` for layers the Datamart doesn't carry.
pub fn datamart_url(layer: Layer, at: DateTime<Utc>) -> Option<String> {
    let dir = match layer {
        Layer::Type => "sptp",
        Layer::Rain | Layer::Snow => "composite",
        Layer::RainCoverage | Layer::TypeCoverage => return None,
    };
    Some(format!(
        "{HPFX}/{}/radar/{dir}/{}",
        at.format("%Y%m%d"),
        layer.file_name(at)
    ))
}

fn bbox(place: &Location, radius_km: f64) -> (f64, f64, f64, f64) {
    let dlat = radius_km / 111.2 + 0.02;
    let dlon = (radius_km / (111.32 * place.latitude.to_radians().cos().max(0.2)) + 0.02).min(20.);
    (
        place.longitude - dlon,
        place.longitude + dlon,
        place.latitude - dlat,
        place.latitude + dlat,
    )
}

/// The newest scan that should exist at `now`: a 6-minute step at least 8
/// minutes old.
pub fn expected_scan(now: DateTime<Utc>) -> DateTime<Utc> {
    let t = (now - Duration::minutes(8))
        .duration_trunc(Duration::minutes(6))
        .unwrap_or(now);
    t.with_second(0).unwrap_or(t)
}

pub fn source() -> SourceInfo {
    SourceInfo {
        id: "eccc-composite",
        name: "Environment Canada radar".into(),
        attribution: "Data Source: Environment and Climate Change Canada. North American radar composite, 1 km, including US radars processed by ECCC.".into(),
        licence: "Environment and Climate Change Canada Data Servers End-use Licence".into(),
        info_url: "https://eccc-msc.github.io/open-data/msc-data/obs_radar/readme_radar_en/".into(),
    }
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        basis: Basis::RadarDerived,
        precipitation_type: true,
        rate: true,
        reflectivity: false,
        motion: false,
        radial_velocity: false,
        resolution_km: 1.,
        cadence_minutes: 6,
        // About 8 minutes of production delay plus one missed scan.
        max_age_minutes: 20,
    }
}

#[derive(Default)]
pub struct Eccc;

impl RadarProvider for Eccc {
    fn source(&self) -> SourceInfo {
        source()
    }
    fn capabilities(&self) -> Capabilities {
        capabilities()
    }
    fn reach(&self, place: &Location) -> Reach {
        reach(place)
    }
    fn scan(&self, ctx: &ScanContext<'_>, place: &Location) -> Result<Report, Failure> {
        if reach(place) == Reach::Outside {
            return Err(Failure::OutsideCoverage);
        }
        let radius_km = RADIUS_MILES * KM_PER_MILE;
        let newest = match ctx.clock {
            Clock::Live => expected_scan(Utc::now()),
            // A replay asks for the scan valid at the archived time.
            Clock::Archived(at) => at.duration_trunc(Duration::minutes(6)).unwrap_or(at),
        };
        let mut last = Failure::Unavailable("Environment Canada radar is unavailable.".into());
        let tries = if ctx.clock.is_archived() { 1 } else { TRIES };
        for back in 0..tries {
            let at = newest - Duration::minutes(6 * back);
            let fresh = match freshness(at, ctx.clock, &capabilities()) {
                Ok(f) => f,
                // An older step past the age limit: report why the newer
                // scans failed, not that this one would be stale.
                Err(_) if back > 0 => break,
                Err(e) => return Err(e),
            };
            match scan_at(ctx, place, at, radius_km) {
                Ok(grids) => return report(place, at, fresh, radius_km, &grids),
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

pub fn reach(place: &Location) -> Reach {
    let (w, e, s, n) = EXTENT;
    if !place.valid_coordinates()
        || !(s..n).contains(&place.latitude)
        || !(w..e).contains(&place.longitude)
    {
        return Reach::Outside;
    }
    let canadian = match place.country_code.as_deref().filter(|c| !c.is_empty()) {
        Some(code) => code.eq_ignore_ascii_case("CA"),
        None => {
            !super::shared::is_us(place)
                && (41.6..84.).contains(&place.latitude)
                && (-141.5..-52.).contains(&place.longitude)
        }
    };
    if !canadian {
        // NOAA MRMS covers the contiguous US directly. ECCC's composite also
        // takes in MRMS's Alaska and Hawaii domains, which the CONUS MRMS
        // provider doesn't read, so offer those as edge coverage.
        if super::shared::is_us(place) && place.longitude < -130. {
            Reach::Edge
        } else {
            Reach::Outside
        }
    } else if place.latitude > 61. {
        // Few radars in the far north; Iqaluit and Whitehorse lie outside range.
        Reach::Edge
    } else {
        Reach::Covered
    }
}

/// The downloaded grids for one scan time.
pub struct Grids {
    rain: Vec<u8>,
    snow: Option<Vec<u8>>,
    kind: Option<Vec<u8>>,
    coverage: Option<Vec<u8>>,
}

fn scan_at(
    ctx: &ScanContext<'_>,
    place: &Location,
    at: DateTime<Utc>,
    radius_km: f64,
) -> Result<Grids, Failure> {
    let get = |layer| {
        ctx.get(&wcs_url(layer, at, place, radius_km), SUBSET_LIMIT)
            .map(|b| b.as_ref().clone())
    };
    // The rain rate is the one layer everything else needs.
    let rain = get(Layer::Rain).map_err(|e| match e {
        Failure::Unavailable(detail) => {
            tracing::warn!("ECCC radar request failed: {detail}");
            Failure::Unavailable("Could not reach Environment Canada radar.".into())
        }
        other => other,
    })?;
    GeoTiff::parse(&rain).map_err(|e| {
        Failure::Invalid(format!(
            "Environment Canada radar grid could not be read: {e}."
        ))
    })?;
    let kind = match get(Layer::Type) {
        Err(Failure::Cancelled) => return Err(Failure::Cancelled),
        r => r.ok(),
    };
    let snow = match get(Layer::Snow) {
        Err(Failure::Cancelled) => return Err(Failure::Cancelled),
        r => r.ok(),
    };
    // Coverage for whichever grid decides wet or dry.
    let coverage = match get(if kind.is_some() {
        Layer::TypeCoverage
    } else {
        Layer::RainCoverage
    }) {
        Err(Failure::Cancelled) => return Err(Failure::Cancelled),
        r => r.ok(),
    };
    Ok(Grids {
        rain,
        snow,
        kind,
        coverage,
    })
}

/// One cell as the source states it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell {
    /// Outside the grid, or marked as no data.
    Missing,
    Dry,
    Wet(PrecipKind, Option<Intensity>),
    /// A type code ECCC doesn't document.
    Unknown,
}

/// ECCC surface precipitation type codes, readme_radar-sptp-datamart.
fn classify(code: f64) -> Cell {
    use Intensity::*;
    use PrecipKind::*;
    let wet = |k, i| Cell::Wet(k, Some(i));
    match code.round() as i64 {
        0 => Cell::Dry,
        110 => wet(Snow, Light),
        120 => wet(Snow, Moderate),
        130 => wet(Snow, Heavy),
        210 => wet(Mixed, Light),
        220 => wet(Mixed, Moderate),
        230 => wet(Mixed, Heavy),
        310 => wet(Rain, Light),
        320 => wet(Rain, Moderate),
        330 => wet(Rain, Heavy),
        // "Hail or rain": the product does not separate the two, and gives
        // no intensity class.
        410 => Cell::Wet(HailIndication, None),
        510 => wet(FreezingRain, Light),
        // "Moderate/heavy freezing rain" is one class; say the lower one.
        520 => wet(FreezingRain, Moderate),
        _ => Cell::Unknown,
    }
}

/// A grid window around the place, sampled by latitude and longitude.
struct Window {
    georef: geotiff::Georef,
    col0: i64,
    row0: i64,
    cols: usize,
    rows: usize,
    values: Vec<Option<f64>>,
    nodata: Option<f64>,
    scale: f64,
    offset: f64,
}

impl Window {
    fn read(bytes: &[u8], place: &Location, radius_km: f64) -> Result<Self, geotiff::Error> {
        let tiff = GeoTiff::parse(bytes)?;
        let g = tiff.georef;
        let (w, e, s, n) = bbox(place, radius_km);
        let col0 = ((w - g.west) / g.dx).floor() as i64;
        let row0 = ((g.north - n) / g.dy).floor() as i64;
        let cols = ((e - w) / g.dx).ceil() as usize + 1;
        let rows = ((n - s) / g.dy).ceil() as usize + 1;
        let values = tiff.window(col0, row0, cols, rows)?;
        Ok(Self {
            georef: g,
            col0,
            row0,
            cols,
            rows,
            values,
            nodata: tiff.nodata,
            scale: tiff.scale,
            offset: tiff.offset,
        })
    }
    /// The value at a point: `None` outside the grid or for no-data cells.
    fn at(&self, lat: f64, lon: f64) -> Option<f64> {
        let col = ((lon - self.georef.west) / self.georef.dx).floor() as i64 - self.col0;
        let row = ((self.georef.north - lat) / self.georef.dy).floor() as i64 - self.row0;
        if col < 0 || row < 0 || col as usize >= self.cols || row as usize >= self.rows {
            return None;
        }
        let v = self.values[row as usize * self.cols + col as usize]?;
        let missing = !v.is_finite()
            || self
                .nodata
                .is_some_and(|nd| (v - nd).abs() < 1e-6 || (nd.is_nan() && v.is_nan()));
        (!missing).then_some(v * self.scale + self.offset)
    }
    fn centre(&self, i: usize) -> (f64, f64) {
        let col = self.col0 + (i % self.cols) as i64;
        let row = self.row0 + (i / self.cols) as i64;
        (
            self.georef.north - (row as f64 + 0.5) * self.georef.dy,
            self.georef.west + (col as f64 + 0.5) * self.georef.dx,
        )
    }
}

/// Canadian reference places from Natural Earth 10m populated places
/// (public domain), 255 towns and cities. Far sparser than the US Census
/// gazetteer, so many echoes get no landmark.
#[derive(Default, serde::Deserialize)]
struct Gazetteer {
    places: BTreeMap<String, Vec<(String, f64, f64)>>,
}
static PLACES: LazyLock<Gazetteer> = LazyLock::new(|| {
    let bytes = include_bytes!("ca-places-naturalearth.json.gz");
    serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[..])).unwrap_or_default()
});
/// A town is named only when it is this close to the echo's nearest edge.
const LANDMARK_KM: f64 = 20.;

/// "about 8 kilometres from Barrie, Ontario", for the point `km` toward
/// `bearing_deg` from the place. Offline; nothing is sent anywhere.
pub fn landmark(place: &Location, km: f64, bearing_deg: f64) -> Option<String> {
    let r = 6371.0088;
    let (lat1, lon1) = (place.latitude.to_radians(), place.longitude.to_radians());
    let (a, b) = (km / r, bearing_deg.to_radians());
    let lat2 = (lat1.sin() * a.cos() + lat1.cos() * a.sin() * b.cos()).asin();
    let lon2 = lon1 + (b.sin() * a.sin() * lat1.cos()).atan2(a.cos() - lat1.sin() * lat2.sin());
    let (lat, lon) = (lat2.to_degrees(), lon2.to_degrees());
    PLACES
        .places
        .iter()
        .flat_map(|(province, towns)| towns.iter().map(move |t| (province, t)))
        .filter(|(_, (_, tlat, _))| (tlat - lat).abs() < 0.3)
        .map(|(province, (name, tlat, tlon))| {
            (
                distance(lat, lon, *tlat, *tlon) * KM_PER_MILE,
                name,
                province,
            )
        })
        .filter(|(d, _, _)| *d <= LANDMARK_KM)
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(d, name, province)| {
            let d = match d.round() as i64 {
                0 => "less than a kilometer".to_string(),
                1 => "about 1 kilometer".to_string(),
                n => format!("about {n} kilometers"),
            };
            format!("{d} from {name}, {province}")
        })
}

/// A connected echo before conversion to the shared [`Echo`].
#[derive(Debug, Clone)]
pub struct Area {
    pub kind: PrecipKind,
    pub intensity: Option<Intensity>,
    pub nearest_km: f64,
    pub bearing_deg: f64,
    pub farthest_km: f64,
    pub cells: usize,
    pub peak_rain_mm_hr: Option<f64>,
    pub rain_complete: bool,
    pub peak_snow_cm_hr: Option<f64>,
    pub snow_complete: bool,
    /// Cells as ids on a global lattice of the grid's own spacing, stable
    /// across refreshes for the same place.
    pub footprint: Vec<u32>,
}

fn max_intensity(a: Option<Intensity>, b: Option<Intensity>) -> Option<Intensity> {
    let rank = |i: Option<Intensity>| match i {
        None => 0,
        Some(Intensity::Light) => 1,
        Some(Intensity::Moderate) => 2,
        Some(Intensity::Heavy) => 3,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

pub struct Decoded {
    pub areas: Vec<Area>,
    /// Rain (mm/h) and snow (cm/h) rate at the location's own cell.
    pub here: (Option<f64>, Option<f64>),
    /// The location's id on the same lattice as [`Area::footprint`].
    pub here_id: Option<u32>,
    pub coverage: Coverage,
    /// Areas too small to list.
    pub specks: usize,
    pub typed: bool,
    pub unknown_codes: bool,
}

/// A cell's id on a global lattice with the grid's own spacing.
fn lattice_id(g: &geotiff::Georef, lat: f64, lon: f64) -> u32 {
    let col = ((lon + 180.) / g.dx).floor().max(0.) as u32;
    let row = ((90. - lat) / g.dy).floor().max(0.) as u32;
    row.saturating_mul((360. / g.dx).ceil() as u32)
        .saturating_add(col)
}

/// A cell with its distance (km), bearing and centre.
type Placed = (Cell, f64, f64, (f64, f64));

/// Group the grids for one scan into areas around `place`.
/// The GeoTIFFs of one scan. Only `rain` is required.
#[derive(Clone, Copy, Default)]
pub struct Layers<'a> {
    pub rain: &'a [u8],
    pub snow: Option<&'a [u8]>,
    pub kind: Option<&'a [u8]>,
    /// The coverage layer matching `kind` when present, else the rain one.
    pub coverage: Option<&'a [u8]>,
}

pub fn decode(layers: Layers<'_>, place: &Location, radius_km: f64) -> Result<Decoded, Failure> {
    let Layers {
        rain,
        snow,
        kind,
        coverage,
    } = layers;
    let bad = |e: geotiff::Error| {
        Failure::Invalid(format!(
            "Environment Canada radar grid could not be read: {e}."
        ))
    };
    let rain = Window::read(rain, place, radius_km).map_err(bad)?;
    // A broken secondary layer only loses its detail.
    let snow = snow.and_then(|b| Window::read(b, place, radius_km).ok());
    let kind = kind.and_then(|b| Window::read(b, place, radius_km).ok());
    let master = kind.as_ref().unwrap_or(&rain);
    // ECCC's coverage layer. Assumed: a positive value means covered. Not yet
    // checked against a real file, so anything else counts as not covered.
    let coverage = coverage.and_then(|b| Window::read(b, place, radius_km).ok());
    let n = master.cols * master.rows;
    let mut cells: Vec<Option<Placed>> = vec![None; n];
    let (mut inside, mut wet_or_confirmed, mut dry_unconfirmed, mut unknown) =
        (0usize, 0usize, 0usize, false);
    for (i, slot) in cells.iter_mut().enumerate() {
        let (lat, lon) = master.centre(i);
        let d = distance(place.latitude, place.longitude, lat, lon) * KM_PER_MILE;
        if d > radius_km {
            continue;
        }
        inside += 1;
        let cell = match &kind {
            Some(k) => k.at(lat, lon).map_or(Cell::Missing, classify),
            None => match rain.at(lat, lon) {
                None => Cell::Missing,
                Some(r) if r > 0. => Cell::Wet(PrecipKind::Precipitation, None),
                Some(0.) => Cell::Dry,
                Some(_) => Cell::Missing,
            },
        };
        match cell {
            Cell::Missing => continue,
            Cell::Unknown => {
                unknown = true;
                continue;
            }
            Cell::Dry => match &coverage {
                Some(c) if c.at(lat, lon).is_some_and(|v| v > 0.) => wet_or_confirmed += 1,
                Some(_) => continue,
                None => dry_unconfirmed += 1,
            },
            Cell::Wet(..) => wet_or_confirmed += 1,
        }
        let b = bearing(place.latitude, place.longitude, lat, lon);
        *slot = Some((cell, d, b, (lat, lon)));
    }
    // A dry cell counts as covered only where the coverage layer says so.
    // A zero alone may lie outside radar range.
    let coverage = match coverage {
        Some(_) if wet_or_confirmed == 0 => Coverage::None,
        Some(_) if wet_or_confirmed < inside || unknown => Coverage::Partial {
            covered: Some(wet_or_confirmed as f64 / inside as f64),
        },
        Some(_) => Coverage::Full,
        None if wet_or_confirmed + dry_unconfirmed == 0 => Coverage::None,
        None => Coverage::Partial { covered: None },
    };
    let cols = master.cols;
    let mut areas = Vec::new();
    let mut specks = 0;
    for start in 0..n {
        let Some((Cell::Wet(k, intensity), d, b, at)) = cells[start] else {
            continue;
        };
        cells[start] = None;
        let mut area = Area {
            kind: k,
            intensity,
            nearest_km: d,
            bearing_deg: b,
            farthest_km: d,
            cells: 0,
            peak_rain_mm_hr: None,
            rain_complete: true,
            peak_snow_cm_hr: None,
            snow_complete: true,
            footprint: Vec::new(),
        };
        let mut stack = vec![(start, at)];
        while let Some((i, (lat, lon))) = stack.pop() {
            area.cells += 1;
            let g = master.georef;
            let col = ((lon + 180.) / g.dx).floor().max(0.) as u32;
            let row = ((90. - lat) / g.dy).floor().max(0.) as u32;
            area.footprint.push(
                row.saturating_mul((360. / g.dx).ceil() as u32)
                    .saturating_add(col),
            );
            let rates = (
                rain.at(lat, lon),
                snow.as_ref().and_then(|s| s.at(lat, lon)),
            );
            match k {
                PrecipKind::Snow => match rates.1.filter(|s| (0.0..=100.).contains(s)) {
                    Some(s) => {
                        area.peak_snow_cm_hr = Some(area.peak_snow_cm_hr.map_or(s, |p| p.max(s)))
                    }
                    None => area.snow_complete = false,
                },
                PrecipKind::Precipitation => {}
                _ => match rates.0.filter(|r| (0.0..=1000.).contains(r)) {
                    Some(r) => {
                        area.peak_rain_mm_hr = Some(area.peak_rain_mm_hr.map_or(r, |p| p.max(r)))
                    }
                    None => area.rain_complete = false,
                },
            }
            let (row, col) = (i / cols, i % cols);
            for r in row.saturating_sub(1)..=(row + 1).min(n / cols - 1) {
                for c in col.saturating_sub(1)..=(col + 1).min(cols - 1) {
                    let j = r * cols + c;
                    if let Some((Cell::Wet(other, level), d, b, at)) = cells[j] {
                        if other != k {
                            continue;
                        }
                        cells[j] = None;
                        area.intensity = max_intensity(area.intensity, level);
                        if d < area.nearest_km {
                            area.nearest_km = d;
                            area.bearing_deg = b;
                        }
                        area.farthest_km = area.farthest_km.max(d);
                        stack.push((j, at));
                    }
                }
            }
        }
        if area.cells < MIN_CELLS && area.nearest_km > 2. {
            specks += 1;
        } else {
            areas.push(area);
        }
    }
    areas.sort_by(|a, b| a.nearest_km.total_cmp(&b.nearest_km));
    let here = (
        rain.at(place.latitude, place.longitude)
            .filter(|r| (0.0..=1000.).contains(r)),
        snow.as_ref()
            .and_then(|s| s.at(place.latitude, place.longitude))
            .filter(|s| (0.0..=100.).contains(s)),
    );
    Ok(Decoded {
        areas,
        here,
        here_id: Some(lattice_id(&master.georef, place.latitude, place.longitude)),
        coverage,
        specks,
        typed: kind.is_some(),
        unknown_codes: unknown,
    })
}

fn report(
    place: &Location,
    at: DateTime<Utc>,
    fresh: Freshness,
    radius_km: f64,
    grids: &Grids,
) -> Result<Report, Failure> {
    let d = decode(
        Layers {
            rain: &grids.rain,
            snow: grids.snow.as_deref(),
            kind: grids.kind.as_deref(),
            coverage: grids.coverage.as_deref(),
        },
        place,
        radius_km,
    )?;
    Ok(to_report(&d, place, at, fresh, radius_km))
}

pub fn to_report(
    d: &Decoded,
    place: &Location,
    at: DateTime<Utc>,
    fresh: Freshness,
    radius_km: f64,
) -> Report {
    let mut caps = capabilities();
    caps.precipitation_type = d.typed;
    let mut notes = Vec::new();
    if !d.typed {
        notes.push("Precipitation type unavailable for this scan.".to_string());
    }
    if d.specks > 0 {
        notes.push(format!(
            "{} very small {} not listed.",
            d.specks,
            if d.specks == 1 { "echo" } else { "echoes" }
        ));
    }
    if d.unknown_codes {
        notes.push("Some grid values were not recognised and are treated as missing.".into());
    }
    let echoes = d
        .areas
        .iter()
        .map(|a| Echo {
            kind: a.kind,
            nearest_km: a.nearest_km,
            bearing_deg: a.bearing_deg,
            farthest_km: a.farthest_km,
            points: a.cells,
            footprint: a.footprint.clone(),
            landmark: landmark(place, a.nearest_km, a.bearing_deg),
            rate: {
                let inside = d.here_id.is_some_and(|id| a.footprint.contains(&id));
                match a.kind {
                    PrecipKind::Snow => a.peak_snow_cm_hr.map(|peak| Rate {
                        peak,
                        here: d.here.1.filter(|_| inside),
                        measure: RateMeasure::SnowDepth,
                        complete: a.snow_complete,
                    }),
                    _ => a.peak_rain_mm_hr.map(|peak| Rate {
                        peak,
                        here: d.here.0.filter(|_| inside),
                        measure: RateMeasure::Rainfall,
                        complete: a.rain_complete,
                    }),
                }
            },
            // ECCC gives no per-cell quality index in these layers.
            quality: None,
            intensity: a.intensity,
            max_dbz: None,
            motion: None,
            radial: None,
        })
        .collect();
    Report {
        source: source(),
        capabilities: caps,
        scanned: at,
        freshness: fresh,
        coverage: d.coverage.clone(),
        radius_km,
        echoes,
        notes,
    }
}

#[cfg(test)]
mod tests {
    //! Every grid here is synthetic, written by `geotiff::testing`. None of it
    //! is ECCC data, and no test touches the network.
    use super::super::shared::{describe, ScanCache, Units};
    use super::geotiff::testing::{write, Spec};
    use super::*;
    use crate::http::{HttpClient, HttpError};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    const STEP: f64 = 0.01;

    fn toronto() -> Location {
        let mut l = Location::new("Toronto", 43.65, -79.38);
        l.country_code = Some("CA".into());
        l
    }

    /// A 0.01 degree grid around Toronto with `fill(lat, lon)` values.
    fn grid(place: &Location, nodata: Option<&str>, fill: impl Fn(f64, f64) -> f32) -> Vec<u8> {
        let (w, h) = (500u32, 240u32);
        let west = place.longitude - 2.5;
        let north = place.latitude + 1.2;
        let values: Vec<f32> = (0..w * h)
            .map(|i| {
                let (row, col) = (i / w, i % w);
                fill(
                    north - (f64::from(row) + 0.5) * STEP,
                    west + (f64::from(col) + 0.5) * STEP,
                )
            })
            .collect();
        write(&Spec {
            width: w,
            height: h,
            west,
            north,
            step: STEP,
            values: &values,
            nodata,
            deflate: true,
            geographic: true,
            tile: Some(64),
        })
    }

    /// Rain band 30-40 km west, snow 50 km north, freezing rain at the
    /// location's east edge, no data south of 43.2.
    fn scene(p: &Location) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let west = |lat: f64, lon: f64| {
            (p.longitude - 0.5..p.longitude - 0.37).contains(&lon) && (lat - p.latitude).abs() < 0.1
        };
        let north = |lat: f64, lon: f64| {
            (p.latitude + 0.45..p.latitude + 0.5).contains(&lat) && (lon - p.longitude).abs() < 0.1
        };
        let east = |lat: f64, lon: f64| {
            (p.longitude + 0.2..p.longitude + 0.25).contains(&lon)
                && (lat - p.latitude).abs() < 0.05
        };
        let speck = |lat: f64, lon: f64| {
            (lat - (p.latitude - 0.3)).abs() < 0.008 && (lon - (p.longitude + 0.605)).abs() < 0.003
        };
        let nodata = |lat: f64| lat < 43.2;
        let kind = grid(p, Some("-1"), |lat, lon| {
            if nodata(lat) {
                -1.
            } else if west(lat, lon) {
                if lon > p.longitude - 0.4 {
                    330.
                } else {
                    310.
                }
            } else if north(lat, lon) {
                120.
            } else if east(lat, lon) {
                510.
            } else if speck(lat, lon) {
                310.
            } else {
                0.
            }
        });
        let rain = grid(p, Some("-1"), |lat, lon| {
            if nodata(lat) {
                -1.
            } else if west(lat, lon) {
                if lon > p.longitude - 0.4 {
                    32.5
                } else {
                    2.0
                }
            } else if east(lat, lon) || speck(lat, lon) || north(lat, lon) {
                1.5
            } else {
                0.
            }
        });
        let snow = grid(p, Some("-1"), |lat, lon| {
            if nodata(lat) {
                -1.
            } else if north(lat, lon) {
                1.8
            } else {
                0.
            }
        });
        let coverage = grid(p, Some("-1"), |lat, _| if nodata(lat) { 0. } else { 1. });
        (rain, snow, kind, coverage)
    }

    #[test]
    fn synthetic_scene_gives_type_distance_rate_and_partial_coverage() {
        let p = toronto();
        let (rain, snow, kind, coverage) = scene(&p);
        let radius = RADIUS_MILES * KM_PER_MILE;
        let d = decode(
            Layers {
                rain: &rain,
                snow: Some(&snow),
                kind: Some(&kind),
                coverage: Some(&coverage),
            },
            &p,
            radius,
        )
        .unwrap();
        assert_eq!(d.specks, 1);
        assert!(
            matches!(d.coverage, Coverage::Partial { covered: Some(f) } if f > 0.5 && f < 0.95)
        );
        let kinds: Vec<_> = d.areas.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [PrecipKind::FreezingRain, PrecipKind::Rain, PrecipKind::Snow]
        );
        let east = &d.areas[0];
        assert!(
            (15.0..18.0).contains(&east.nearest_km),
            "{}",
            east.nearest_km
        );
        assert!((80.0..100.0).contains(&east.bearing_deg));
        let rain_area = &d.areas[1];
        assert_eq!(rain_area.intensity, Some(Intensity::Heavy));
        assert_eq!(rain_area.peak_rain_mm_hr, Some(32.5));
        assert!(
            (28.0..32.0).contains(&rain_area.nearest_km),
            "{}",
            rain_area.nearest_km
        );
        assert!((260.0..280.0).contains(&rain_area.bearing_deg));
        let snow_area = &d.areas[2];
        assert_eq!(snow_area.peak_rain_mm_hr, None, "no rain rate for snow");
        assert_eq!(snow_area.footprint.len(), snow_area.cells);
        let again = decode(
            Layers {
                rain: &rain,
                snow: Some(&snow),
                kind: Some(&kind),
                coverage: Some(&coverage),
            },
            &p,
            radius,
        )
        .unwrap();
        assert_eq!(again.areas[2].footprint, snow_area.footprint, "stable ids");
        assert!((snow_area.peak_snow_cm_hr.unwrap() - 1.8).abs() < 1e-6);
        assert!((49.0..52.0).contains(&snow_area.nearest_km));

        let at: DateTime<Utc> = "2026-12-29T23:30:00Z".parse().unwrap();
        let r = to_report(&d, &p, at, Freshness::Archived, radius);
        let text = describe(&r, &p, Units::Metric, false);
        assert!(
            text.starts_with("Archived Environment Canada radar scan"),
            "{text}"
        );
        assert!(text.contains("Light freezing rain"), "{text}");
        assert!(text.contains("about 30 kilometers west"), "{text}");
        assert!(text.contains("32.5 millimeters per hour"), "{text}");
        assert!(text.contains("1.8 centimeters of snow per hour"), "{text}");
        assert!(
            text.contains("Coverage is incomplete") && text.contains("1 very small echo"),
            "{text}"
        );
    }

    #[test]
    fn missing_data_is_never_reported_as_dry() {
        let p = toronto();
        let radius = 50.;
        let typed = |kind: &[u8], coverage: Option<&[u8]>| {
            decode(
                Layers {
                    rain: kind,
                    snow: None,
                    kind: Some(kind),
                    coverage,
                },
                &p,
                radius,
            )
            .unwrap()
        };
        let covered = grid(&p, Some("-1"), |_, _| 1.);
        let empty = grid(&p, Some("-1"), |_, _| -1.);
        assert_eq!(typed(&empty, Some(&covered)).coverage, Coverage::None);
        assert_eq!(typed(&empty, None).coverage, Coverage::None);
        let dry = grid(&p, Some("-1"), |_, _| 0.);
        let d = typed(&dry, Some(&covered));
        assert_eq!(d.coverage, Coverage::Full);
        assert!(d.areas.is_empty());
        // Without the coverage layer a zero may lie outside radar range, even
        // with a no-data marker.
        assert_eq!(
            typed(&dry, None).coverage,
            Coverage::Partial { covered: None }
        );
        let unmarked = grid(&p, None, |_, _| 0.);
        assert_eq!(
            typed(&unmarked, None).coverage,
            Coverage::Partial { covered: None }
        );
        // Review repro: zeros in a quarter that the coverage layer leaves out.
        let quarter = grid(&p, Some("-1"), |lat, lon| {
            if lat > p.latitude && lon > p.longitude {
                0.
            } else {
                1.
            }
        });
        let d = typed(&dry, Some(&quarter));
        assert!(
            matches!(d.coverage, Coverage::Partial { covered: Some(f) } if (0.7..0.8).contains(&f)),
            "{:?}",
            d.coverage
        );
        // Undocumented type codes are not dry either.
        let odd = grid(&p, Some("-1"), |_, _| 999.);
        assert_eq!(typed(&odd, Some(&covered)).coverage, Coverage::None);
        // A grid that stops short of the radius is partial.
        let half = grid(
            &p,
            Some("-1"),
            |_, lon| if lon < p.longitude { -1. } else { 0. },
        );
        let d = typed(&half, Some(&covered));
        assert!(
            matches!(d.coverage, Coverage::Partial { covered: Some(f) } if (0.4..0.6).contains(&f))
        );
    }

    #[test]
    fn rate_at_the_location_only_when_inside_the_echo() {
        let p = toronto();
        let kind = grid(&p, Some("-1"), |_, lon| {
            if lon < p.longitude + 0.3 {
                320.
            } else {
                0.
            }
        });
        let rain = grid(&p, Some("-1"), |_, lon| {
            if lon < p.longitude + 0.3 {
                7.5
            } else {
                0.
            }
        });
        let covered = grid(&p, Some("-1"), |_, _| 1.);
        let at: DateTime<Utc> = "2026-12-29T23:30:00Z".parse().unwrap();
        let layers = Layers {
            rain: &rain,
            snow: None,
            kind: Some(&kind),
            coverage: Some(&covered),
        };
        let d = decode(layers, &p, 50.).unwrap();
        let r = to_report(&d, &p, at, Freshness::Archived, 50.);
        let rate = r.echoes[0].rate.unwrap();
        assert_eq!((rate.peak, rate.here), (7.5, Some(7.5)));
        assert_eq!(r.echoes[0].quality, None);
        // Moved 40 km east, the place is outside the echo.
        let mut east = p.clone();
        east.longitude += 0.5;
        let d = decode(layers, &east, 50.).unwrap();
        let r = to_report(&d, &east, at, Freshness::Archived, 50.);
        assert_eq!(r.echoes[0].rate.unwrap().here, None);
    }

    #[test]
    fn without_type_grid_echoes_are_untyped_and_have_no_rate() {
        let p = toronto();
        let (rain, _, _, _) = scene(&p);
        let d = decode(
            Layers {
                rain: &rain,
                ..Default::default()
            },
            &p,
            97.,
        )
        .unwrap();
        assert!(!d.typed);
        assert!(d.areas.iter().all(|a| a.kind == PrecipKind::Precipitation));
        assert!(d.areas.iter().all(|a| a.peak_rain_mm_hr.is_none()));
        let r = to_report(&d, &p, Utc::now(), Freshness::Live { age_minutes: 9 }, 97.);
        assert!(!r.capabilities.precipitation_type);
        assert!(r.notes.iter().any(|n| n.contains("type unavailable")));
    }

    #[test]
    fn landmarks_come_from_the_bundled_canadian_places() {
        let p = toronto();
        assert_eq!(
            landmark(&p, 0.5, 0.),
            Some("about 6 kilometers from Toronto, Ontario".into())
        );
        let barrie = landmark(&p, 80., 340.).unwrap();
        assert!(barrie.ends_with("from Barrie, Ontario"), "{barrie}");
        // Open water, nothing within 20 km.
        assert_eq!(landmark(&p, 60., 150.), None);
        assert!(PLACES.places.values().map(Vec::len).sum::<usize>() > 200);
    }

    #[test]
    fn reach_is_canada_and_leaves_us_places_to_mrms() {
        assert_eq!(reach(&toronto()), Reach::Covered);
        let mut iqaluit = Location::new("Iqaluit", 63.75, -68.52);
        iqaluit.country_code = Some("CA".into());
        assert_eq!(reach(&iqaluit), Reach::Edge);
        let mut alert = Location::new("Alert", 82.5, -62.3);
        alert.country_code = Some("CA".into());
        assert_eq!(reach(&alert), Reach::Outside);
        let mut nyc = Location::new("New York", 40.71, -74.0);
        nyc.country_code = Some("US".into());
        assert_eq!(reach(&nyc), Reach::Outside);
        assert_eq!(reach(&Location::new("Paris", 48.85, 2.35)), Reach::Outside);
        // No country code: Michigan is US even north of 43 degrees.
        assert_eq!(
            reach(&Location::new("Grayling", 44.465, -85.055)),
            Reach::Outside
        );
        assert_eq!(
            reach(&Location::new("Ottawa", 45.42, -75.70)),
            Reach::Covered
        );
        for (name, lat, lon) in [("Anchorage", 61.22, -149.9), ("Honolulu", 21.31, -157.86)] {
            let mut l = Location::new(name, lat, lon);
            l.country_code = Some("US".into());
            assert_eq!(reach(&l), Reach::Edge, "{name}");
        }
        let mut utqiagvik = Location::new("Utqiagvik", 71.29, -156.79);
        utqiagvik.country_code = Some("US".into());
        assert_eq!(reach(&utqiagvik), Reach::Outside, "north of the composite");
        assert_eq!(
            reach(&Location::new("Vancouver", 49.28, -123.12)),
            Reach::Covered
        );
    }

    #[test]
    fn urls_follow_the_documented_names() {
        let at: DateTime<Utc> = "2024-01-10T00:30:00Z".parse().unwrap();
        assert_eq!(
            Layer::Rain.file_name(at),
            "20240110T0030Z_MSC_Radar-Composite_MMHR_1km.tif"
        );
        assert_eq!(
            Layer::Type.file_name(at),
            "20240110T0030Z_MSC_Radar-Composite_SfcPrecipType_1km.tif"
        );
        assert_eq!(
            datamart_url(Layer::Type, at).as_deref(),
            Some("https://hpfx.collab.science.gc.ca/20240110/radar/sptp/20240110T0030Z_MSC_Radar-Composite_SfcPrecipType_1km.tif")
        );
        assert_eq!(datamart_url(Layer::TypeCoverage, at), None);
        assert!(wcs_url(Layer::TypeCoverage, at, &toronto(), 97.)
            .contains("COVERAGEID=Radar-Coverage_SfcPrecipType&"));
        let url = wcs_url(Layer::Snow, at, &toronto(), 97.);
        assert!(url.starts_with("https://geo.weather.gc.ca/geomet?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID=RADAR_1KM_RSNO"));
        assert!(url.contains("&TIME=2024-01-10T00:30:00Z") && url.contains("FORMAT=image/tiff"));
        assert!(url.contains("SUBSET=y(42.758,44.542)"), "{url}");
        assert_eq!(
            expected_scan("2026-12-29T23:50:29Z".parse().unwrap()),
            "2026-12-29T23:42:00Z".parse::<DateTime<Utc>>().unwrap()
        );
    }

    struct Fake {
        asked: Mutex<Vec<String>>,
        files: Vec<(String, Vec<u8>)>,
    }
    impl HttpClient for Fake {
        fn get_json(&self, url: &str) -> Result<serde_json::Value, HttpError> {
            Err(HttpError::MissingFixture(url.into()))
        }
        fn get_binary(&self, url: &str, _: usize) -> Result<Vec<u8>, HttpError> {
            self.asked.lock().unwrap().push(url.into());
            self.files
                .iter()
                .find(|(k, _)| k.split('|').all(|part| url.contains(part)))
                .map(|(_, v)| v.clone())
                .ok_or_else(|| HttpError::MissingFixture(url.into()))
        }
    }

    #[test]
    fn scan_tries_older_steps_and_respects_cancel_and_age() {
        let p = toronto();
        let (rain, snow, kind, coverage) = scene(&p);
        // An archived clock at 23:20 asks for the 23:18 scan only.
        let tag = |l: Layer| format!("COVERAGEID={}&", l.coverage_id());
        let at = "TIME=2026-12-29T23:18";
        let files = vec![
            (tag(Layer::Rain), rain.clone()),
            (tag(Layer::Snow), snow.clone()),
            (tag(Layer::Type), kind.clone()),
            (tag(Layer::TypeCoverage), coverage.clone()),
        ];
        let http = Fake {
            asked: Mutex::default(),
            files: files.into_iter().collect(),
        };
        let cancel = AtomicBool::new(false);
        let cache = ScanCache::default();
        let archived: DateTime<Utc> = "2026-12-29T23:20:00Z".parse().unwrap();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Archived(archived),
            cancel: &cancel,
            cache: &cache,
        };
        let r = Eccc.scan(&ctx, &p).unwrap();
        assert_eq!(r.freshness, Freshness::Archived);
        assert_eq!(
            r.scanned,
            "2026-12-29T23:18:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(http.asked.lock().unwrap().len(), 4);
        assert!(http.asked.lock().unwrap().iter().all(|u| u.contains(at)));
        // Again: served from the shared cache.
        Eccc.scan(&ctx, &p).unwrap();
        assert_eq!(http.asked.lock().unwrap().len(), 4);

        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(Eccc.scan(&ctx, &p).unwrap_err(), Failure::Cancelled);
        cancel.store(false, std::sync::atomic::Ordering::Release);

        let empty = Fake {
            asked: Mutex::default(),
            files: vec![],
        };
        let fresh_cache = ScanCache::default();
        let ctx = ScanContext {
            http: &empty,
            cache: &fresh_cache,
            ..ctx
        };
        assert!(matches!(Eccc.scan(&ctx, &p), Err(Failure::Unavailable(_))));
        let mut nyc = Location::new("New York", 40.71, -74.0);
        nyc.country_code = Some("US".into());
        assert_eq!(Eccc.scan(&ctx, &nyc).unwrap_err(), Failure::OutsideCoverage);
        assert_eq!(
            empty.asked.lock().unwrap().len(),
            1,
            "one try when archived"
        );

        // Live: the expected scan is missing, the one before it is served.
        let older = expected_scan(Utc::now()) - Duration::minutes(6);
        let time = format!("TIME={}", older.format("%Y-%m-%dT%H:%M"));
        let http = Fake {
            asked: Mutex::default(),
            files: vec![(format!("{}|{time}", tag(Layer::Rain)), rain)],
        };
        let cache = ScanCache::default();
        let ctx = ScanContext {
            http: &http,
            clock: Clock::Live,
            cancel: &cancel,
            cache: &cache,
        };
        let r = Eccc.scan(&ctx, &p).unwrap();
        assert_eq!(r.scanned, older);
        assert!(matches!(
            r.freshness,
            Freshness::Live { .. } | Freshness::Delayed { .. }
        ));
        assert!(
            !r.capabilities.precipitation_type,
            "type layer missing at that time"
        );
    }
}
