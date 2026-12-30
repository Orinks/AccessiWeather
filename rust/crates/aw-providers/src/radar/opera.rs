//! EUMETNET OPERA pan-European radar composites read from the Open Radar Data 24-hour S3 cache.
//!
//! Source and terms: https://eumetnet.github.io/openradardata-documentation/
//! The composites are CC BY 4.0. Files are ODIM HDF5 (`object` COMP) on a
//! Lambert azimuthal equal-area grid that each file describes in `/where`.
//! OPERA reports reflectivity (DBZH), a radar-derived surface rate (RATE) and
//! one-hour accumulation (ACRR). It carries no precipitation type, so nothing
//! here ever says rain, snow or hail.
pub mod analysis;
mod laea;
pub mod provider;

pub use analysis::{analyse, Analysis};
pub use laea::Laea;
pub use provider::Opera;

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Timelike, Utc};
use hdf5_reader::{Datatype, Hdf5File, SliceInfo, SliceInfoElem};

/// Primary anonymous S3 endpoint of the 24-hour cache.
pub const S3_PRIMARY: &str = "https://s3.r1.cloud.eumetsat.int/openradar-24h";
/// Backup endpoint named in the same documentation.
pub const S3_BACKUP: &str = "https://object-store.os-api.cci1.ecmwf.int/openradar-24h-backup";
pub const ATTRIBUTION: &str = "EUMETNET OPERA radar composite, CC BY 4.0";
pub const LICENSE_URL: &str = "https://creativecommons.org/licenses/by/4.0/";
/// The 2026-12-30 OPERA/COMP listing has NIMBUS RATE on quarter hours.
/// CIRRUS DBZH is a different product with five-minute slots.
pub const CADENCE_MINUTES: i64 = 15;
/// Minimum publication lag before trying a RATE slot.
const NEWEST_LAG_MINUTES: i64 = 5;
/// How far back to walk when the newest slots are not published yet.
const SEARCH_SLOTS: i64 = 2;
/// Ceiling for one download. A 2 km RATE grid is 1900 by 2200 cells.
pub const DOWNLOAD_LIMIT: usize = 24 * 1024 * 1024;
/// Older than this, a scan is refused as stale.
pub const MAX_AGE_MINUTES: u32 = 30;
/// Search radius around a place, the same 60 miles the US radar uses.
pub const RADIUS_KM: f64 = 60.0 * super::shared::KM_PER_MILE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quantity {
    /// Maximum reflectivity, dBZ.
    Dbzh,
    /// Instantaneous surface rate, mm/h.
    Rate,
    /// One-hour accumulation, mm.
    Acrr,
}

impl Quantity {
    pub fn odim(self) -> &'static str {
        match self {
            Quantity::Dbzh => "DBZH",
            Quantity::Rate => "RATE",
            Quantity::Acrr => "ACRR",
        }
    }
    /// Values at or above this are precipitation for area finding.
    pub fn wet_threshold(self) -> f32 {
        match self {
            // Weak echoes below about 7 dBZ are mostly clutter, insects and
            // drizzle that rate products also drop.
            Quantity::Dbzh => 7.0,
            Quantity::Rate => 0.1,
            Quantity::Acrr => 0.1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperaError {
    NotPublished,
    Download(String),
    Cancelled,
    Hdf5(String),
    Format(&'static str),
    OutsideGrid,
}

impl std::fmt::Display for OperaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OperaError::NotPublished => write!(f, "No recent OPERA composite was available."),
            OperaError::Download(e) => write!(f, "Could not retrieve OPERA radar data: {e}"),
            OperaError::Cancelled => write!(f, "Radar check stopped."),
            OperaError::Hdf5(e) => write!(f, "OPERA file could not be read: {e}"),
            OperaError::Format(e) => write!(f, "OPERA file not understood: {e}"),
            OperaError::OutsideGrid => write!(f, "This location is outside the OPERA radar grid."),
        }
    }
}

/// Object key in the 24-hour cache, for example
/// `2026/07/16/OPERA/COMP/OPERA@20260716T0610@0@DBZH.h5`.
/// For ACRR the key carries the end of the accumulation hour.
pub fn object_key(quantity: Quantity, nominal: DateTime<Utc>) -> String {
    format!(
        "{}/OPERA/COMP/OPERA@{}@0@{}.h5",
        nominal.format("%Y/%m/%d"),
        nominal.format("%Y%m%dT%H%M"),
        quantity.odim()
    )
}

pub fn object_url(base: &str, quantity: Quantity, nominal: DateTime<Utc>) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        object_key(quantity, nominal)
    )
}

/// RATE nominal times to try, newest first, starting at the last slot that could
/// be published by `now`.
pub fn candidate_times(now: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let latest = now - Duration::minutes(NEWEST_LAG_MINUTES);
    let floored = latest
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .map(|t| t - Duration::minutes(i64::from(t.minute()) % CADENCE_MINUTES))
        .unwrap_or(latest);
    (0..SEARCH_SLOTS)
        .map(|i| floored - Duration::minutes(i * CADENCE_MINUTES))
        .collect()
}

/// Grid geometry exactly as the file states it, checked against its own
/// projection before any cell is used.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub proj: Laea,
    pub projdef: String,
    pub xsize: usize,
    pub ysize: usize,
    pub xscale: f64,
    pub yscale: f64,
    /// Projected coordinates of the outer upper-left corner.
    pub ul_x: f64,
    pub ul_y: f64,
}

impl Grid {
    /// Row and column of the cell containing a point, if on the grid.
    pub fn cell(&self, lat: f64, lon: f64) -> Option<(usize, usize)> {
        let (x, y) = self.proj.forward(lat, lon)?;
        let col = ((x - self.ul_x) / self.xscale).floor();
        let row = ((self.ul_y - y) / self.yscale).floor();
        ((0.0..self.xsize as f64).contains(&col) && (0.0..self.ysize as f64).contains(&row))
            .then_some((row as usize, col as usize))
    }
    /// Centre of a cell in degrees. Rows and columns may lie off the grid.
    pub fn centre(&self, row: f64, col: f64) -> Option<(f64, f64)> {
        self.proj.inverse(
            self.ul_x + (col + 0.5) * self.xscale,
            self.ul_y - (row + 0.5) * self.yscale,
        )
    }
    pub fn cell_km(&self) -> f64 {
        (self.xscale * self.yscale).sqrt() / 1000.0
    }
}

/// One cell of a composite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sample {
    /// No radar sees this cell (ODIM `nodata`), or it lies off the grid.
    NoCoverage,
    /// Covered but undetected in this quantity (ODIM `undetect`). A RATE
    /// non-detection does not rule out reflectivity or surface precipitation.
    Dry,
    Value(f32),
}

/// The part of a composite around one place.
#[derive(Debug, Clone)]
pub struct Composite {
    pub quantity: Quantity,
    /// Nominal product time from `/what`.
    pub nominal: DateTime<Utc>,
    /// Data window from `/dataset1/what`, when given.
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    /// `/what/source`, e.g. `ORG:247,CMT:...`.
    pub source: String,
    pub grid: Grid,
    /// Grid row and column of the window's first cell; may be negative when
    /// the window runs off the grid.
    pub row0: i64,
    pub col0: i64,
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Sample>,
    pub place: (f64, f64),
    /// Row and column of the place inside the window.
    pub at: (usize, usize),
}

impl Composite {
    pub fn get(&self, r: usize, c: usize) -> Sample {
        self.cells[r * self.cols + c]
    }
}

fn attr_text(file: &Hdf5File, group: &str, name: &str) -> Option<String> {
    let a = file.group(group).ok()?.attribute(name).ok()?;
    a.read_string()
        .ok()
        .map(|s| s.trim_end_matches('\0').trim().to_string())
}

fn attr_num(file: &Hdf5File, group: &str, name: &str) -> Option<f64> {
    let a = file.group(group).ok()?.attribute(name).ok()?;
    a.read_as_f64().ok().or_else(|| {
        a.read_string()
            .ok()?
            .trim_end_matches('\0')
            .trim()
            .parse()
            .ok()
    })
}

fn stamp(date: Option<String>, time: Option<String>) -> Option<DateTime<Utc>> {
    let text = format!("{}{}", date?, time?);
    NaiveDateTime::parse_from_str(&text, "%Y%m%d%H%M%S")
        .ok()
        .map(|t| Utc.from_utc_datetime(&t))
}

/// Find the dataset carrying `quantity`. CIRRUS files (ODIM 2.4) put it in
/// `datasetN/dataM/what`; older ODYSSEY files in `datasetN/what`.
fn locate(file: &Hdf5File, quantity: Quantity) -> Option<(String, String)> {
    for n in 1..=8 {
        let set = format!("/dataset{n}");
        if file.group(&set).is_err() {
            break;
        }
        let set_quantity = attr_text(file, &format!("{set}/what"), "quantity");
        for m in 1..=16 {
            let data = format!("{set}/data{m}");
            if file.group(&data).is_err() {
                break;
            }
            let q = attr_text(file, &format!("{data}/what"), "quantity").or(set_quantity.clone());
            if q.as_deref() == Some(quantity.odim()) {
                let what = if file.group(&format!("{data}/what")).is_ok() {
                    format!("{data}/what")
                } else {
                    format!("{set}/what")
                };
                return Some((format!("{data}/data"), what));
            }
        }
    }
    None
}

fn read_grid(file: &Hdf5File) -> Result<Grid, OperaError> {
    let projdef = attr_text(file, "/where", "projdef").ok_or(OperaError::Format("no projdef"))?;
    let proj = Laea::from_projdef(&projdef)
        .ok_or(OperaError::Format("projection is not a supported LAEA"))?;
    let num = |n: &str| attr_num(file, "/where", n).ok_or(OperaError::Format("incomplete /where"));
    let (xsize, ysize) = (num("xsize")?, num("ysize")?);
    let (xscale, yscale) = (num("xscale")?, num("yscale")?);
    if !(1.0..=20_000.0).contains(&xsize)
        || !(1.0..=20_000.0).contains(&ysize)
        || !(100.0..=20_000.0).contains(&xscale)
        || !(100.0..=20_000.0).contains(&yscale)
    {
        return Err(OperaError::Format("implausible grid size"));
    }
    let (ul_x, ul_y) = proj
        .forward(num("UL_lat")?, num("UL_lon")?)
        .ok_or(OperaError::Format("corner off projection"))?;
    let grid = Grid {
        proj,
        projdef,
        xsize: xsize as usize,
        ysize: ysize as usize,
        xscale,
        yscale,
        ul_x,
        ul_y,
    };
    // Every corner the file states must sit where the grid puts it.
    for (name, cx, cy) in [
        ("UR", grid.xsize as f64, 0.0),
        ("LL", 0.0, grid.ysize as f64),
        ("LR", grid.xsize as f64, grid.ysize as f64),
    ] {
        let lat = num(&format!("{name}_lat"))?;
        let lon = num(&format!("{name}_lon"))?;
        let (x, y) = grid
            .proj
            .forward(lat, lon)
            .ok_or(OperaError::Format("corner off projection"))?;
        let (ex, ey) = (ul_x + cx * xscale, ul_y - cy * yscale);
        if (x - ex).abs() > xscale || (y - ey).abs() > yscale {
            return Err(OperaError::Format(
                "corner coordinates disagree with projection",
            ));
        }
    }
    Ok(grid)
}

/// Decode the cells within `radius_km` of a place. Only the needed rows and
/// columns are decompressed.
pub fn decode(
    bytes: &[u8],
    quantity: Quantity,
    lat: f64,
    lon: f64,
    radius_km: f64,
) -> Result<Composite, OperaError> {
    let file = Hdf5File::from_bytes(bytes).map_err(|e| OperaError::Hdf5(e.to_string()))?;
    if attr_text(&file, "/what", "object").as_deref() != Some("COMP") {
        return Err(OperaError::Format("not a composite"));
    }
    let nominal = stamp(
        attr_text(&file, "/what", "date"),
        attr_text(&file, "/what", "time"),
    )
    .ok_or(OperaError::Format("no product time"))?;
    let source = attr_text(&file, "/what", "source").unwrap_or_default();
    let grid = read_grid(&file)?;
    let (data_path, what) =
        locate(&file, quantity).ok_or(OperaError::Format("quantity missing"))?;
    let set = data_path.split('/').take(2).collect::<Vec<_>>().join("/");
    let start = stamp(
        attr_text(&file, &format!("{set}/what"), "startdate"),
        attr_text(&file, &format!("{set}/what"), "starttime"),
    );
    let end = stamp(
        attr_text(&file, &format!("{set}/what"), "enddate"),
        attr_text(&file, &format!("{set}/what"), "endtime"),
    );
    let gain = attr_num(&file, &what, "gain").unwrap_or(1.0);
    let offset = attr_num(&file, &what, "offset").unwrap_or(0.0);
    let nodata = attr_num(&file, &what, "nodata").ok_or(OperaError::Format("no nodata"))?;
    let undetect = attr_num(&file, &what, "undetect").ok_or(OperaError::Format("no undetect"))?;
    if gain == 0.0 || !gain.is_finite() || !offset.is_finite() {
        return Err(OperaError::Format("bad scaling"));
    }

    let (row, col) = grid.cell(lat, lon).ok_or(OperaError::OutsideGrid)?;
    let half_rows = (radius_km * 1000.0 / grid.yscale).ceil() as i64 + 1;
    let half_cols = (radius_km * 1000.0 / grid.xscale).ceil() as i64 + 1;
    let (row0, col0) = (row as i64 - half_rows, col as i64 - half_cols);
    let (rows, cols) = (2 * half_rows as usize + 1, 2 * half_cols as usize + 1);
    let r_lo = row0.max(0) as u64;
    let r_hi = (row0 + rows as i64).min(grid.ysize as i64) as u64;
    let c_lo = col0.max(0) as u64;
    let c_hi = (col0 + cols as i64).min(grid.xsize as i64) as u64;

    let dataset = file
        .dataset(&data_path)
        .map_err(|e| OperaError::Hdf5(e.to_string()))?;
    if dataset.shape() != [grid.ysize as u64, grid.xsize as u64] {
        return Err(OperaError::Format("data shape disagrees with /where"));
    }
    let selection = SliceInfo {
        selections: vec![
            SliceInfoElem::Slice {
                start: r_lo,
                end: r_hi,
                step: 1,
            },
            SliceInfoElem::Slice {
                start: c_lo,
                end: c_hi,
                step: 1,
            },
        ],
    };
    let raw = read_as_f64(&dataset, &selection)?;
    let width = (c_hi - c_lo) as usize;
    let mut cells = vec![Sample::NoCoverage; rows * cols];
    for (i, &v) in raw.iter().enumerate() {
        let r = (r_lo as i64 + (i / width) as i64 - row0) as usize;
        let c = (c_lo as i64 + (i % width) as i64 - col0) as usize;
        cells[r * cols + c] = if v == nodata || !v.is_finite() {
            Sample::NoCoverage
        } else if v == undetect {
            Sample::Dry
        } else {
            let value = v * gain + offset;
            match quantity {
                // A negative rate or accumulation is not a measurement.
                Quantity::Rate | Quantity::Acrr if value < 0.0 => Sample::NoCoverage,
                Quantity::Rate | Quantity::Acrr if value > 1000.0 => Sample::NoCoverage,
                _ => Sample::Value(value as f32),
            }
        };
    }
    Ok(Composite {
        quantity,
        nominal,
        start,
        end,
        source,
        grid,
        row0,
        col0,
        rows,
        cols,
        cells,
        place: (lat, lon),
        at: (half_rows as usize, half_cols as usize),
    })
}

fn read_as_f64(
    dataset: &hdf5_reader::Dataset,
    selection: &SliceInfo,
) -> Result<Vec<f64>, OperaError> {
    let err = |e: hdf5_reader::error::Error| OperaError::Hdf5(e.to_string());
    macro_rules! read {
        ($t:ty) => {
            dataset
                .read_slice::<$t>(selection)
                .map_err(err)?
                .iter()
                .map(|&v| v as f64)
                .collect()
        };
    }
    Ok(match dataset.dtype() {
        Datatype::FloatingPoint { size: 4, .. } => read!(f32),
        Datatype::FloatingPoint { size: 8, .. } => read!(f64),
        Datatype::FixedPoint {
            size: 1,
            signed: false,
            ..
        } => read!(u8),
        Datatype::FixedPoint {
            size: 1,
            signed: true,
            ..
        } => read!(i8),
        Datatype::FixedPoint {
            size: 2,
            signed: false,
            ..
        } => read!(u16),
        Datatype::FixedPoint {
            size: 2,
            signed: true,
            ..
        } => read!(i16),
        Datatype::FixedPoint {
            size: 4,
            signed: false,
            ..
        } => read!(u32),
        Datatype::FixedPoint {
            size: 4,
            signed: true,
            ..
        } => read!(i32),
        _ => return Err(OperaError::Format("unsupported data type")),
    })
}

#[cfg(test)]
mod tests;
