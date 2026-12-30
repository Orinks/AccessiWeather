//! Reader for NEXRAD Archive II (Level II) volumes and real-time chunks.
//!
//! Layout follows the NOAA ROC Interface Control Document for the
//! RDA/RPG (ICD 2620002) and the Archive II/User ICD (2620010): a 24-byte
//! volume header, then LDM records that are each a 4-byte big-endian length
//! and a bzip2 stream of 2432-byte message segments. Message 31 carries one
//! radial with its generic data moments.
//!
//! Every length and offset read from the file is checked, so a truncated or
//! corrupt download is an error, never a panic, and the caller's limits bound
//! how much is decompressed and kept.

use std::io::Read;

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};

/// Message segments other than type 31 are padded to this size.
const SEGMENT_BYTES: usize = 2432;
const CTM_BYTES: usize = 12;
const MESSAGE_HEADER_BYTES: usize = 16;
const VOLUME_HEADER_BYTES: usize = 24;
/// The ICD allows nine moments plus the three constant blocks.
const MAX_BLOCK_POINTERS: usize = 10;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DecodeError {
    #[error("not a NEXRAD Level II volume")]
    NotLevel2,
    #[error("Level II data ends early at byte {0}")]
    Truncated(usize),
    #[error("Level II record {index} would decompress past the {limit}-byte limit")]
    TooLarge { index: usize, limit: usize },
    #[error("Level II record {0} is not valid bzip2 data")]
    Bzip2(usize),
    #[error("Level II data has no radials")]
    NoRadials,
}

/// What to keep while decoding. The defaults keep reflectivity, velocity,
/// spectrum width and correlation coefficient from every sweep, out to the whole Doppler range.
#[derive(Debug, Clone)]
pub struct DecodeLimits {
    /// Most bytes any one LDM record may decompress to.
    pub max_record_bytes: usize,
    /// Most bytes all records together may decompress to.
    pub max_total_bytes: usize,
    /// Moments to keep, by their three-letter ICD names.
    pub moments: Vec<MomentName>,
    /// Gates past this range are dropped, kilometres.
    pub max_range_km: f32,
    /// Stop after this elevation number; `None` keeps the whole volume.
    pub max_elevation_number: Option<u8>,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            // A full super-resolution VCP 212 record is about 12 MB raw.
            max_record_bytes: 32 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
            moments: vec![
                MomentName::Reflectivity,
                MomentName::Velocity,
                MomentName::SpectrumWidth,
                MomentName::CorrelationCoefficient,
            ],
            max_range_km: 460.0,
            max_elevation_number: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MomentName {
    Reflectivity,
    Velocity,
    SpectrumWidth,
    DifferentialReflectivity,
    DifferentialPhase,
    CorrelationCoefficient,
    ClutterFilterPower,
}

impl MomentName {
    fn from_code(code: &[u8]) -> Option<Self> {
        Some(match code {
            b"REF" => Self::Reflectivity,
            b"VEL" => Self::Velocity,
            b"SW " => Self::SpectrumWidth,
            b"ZDR" => Self::DifferentialReflectivity,
            b"PHI" => Self::DifferentialPhase,
            b"RHO" => Self::CorrelationCoefficient,
            b"CFP" => Self::ClutterFilterPower,
            _ => return None,
        })
    }
}

/// One gate value after the ICD's two reserved codes are taken out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gate {
    /// Code 0: the return is below the signal-to-noise threshold.
    BelowThreshold,
    /// Code 1: the return is range folded, so its value is unknown.
    RangeFolded,
    Value(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Moment {
    pub name: MomentName,
    /// Centre of the first gate, metres from the radar.
    pub first_gate_m: f32,
    pub gate_spacing_m: f32,
    pub scale: f32,
    pub offset: f32,
    /// Raw gate codes, 8-bit words widened.
    pub raw: Vec<u16>,
}

impl Moment {
    pub fn gate(&self, index: usize) -> Option<Gate> {
        let raw = *self.raw.get(index)?;
        Some(match raw {
            0 => Gate::BelowThreshold,
            1 => Gate::RangeFolded,
            _ => Gate::Value((f32::from(raw) - self.offset) / self.scale),
        })
    }

    /// The gate whose centre is nearest `range_m`, if the moment reaches it.
    pub fn gate_at(&self, range_m: f32) -> Option<Gate> {
        let index = ((range_m - self.first_gate_m) / self.gate_spacing_m).round();
        if index < 0.0 {
            return None;
        }
        self.gate(index as usize)
    }

    /// Range of gate `index`'s centre, metres.
    pub fn range_m(&self, index: usize) -> f32 {
        self.first_gate_m + self.gate_spacing_m * index as f32
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Radial {
    pub time: DateTime<Utc>,
    pub azimuth_deg: f32,
    /// Width of the radial, 0.5 or 1 degree.
    pub azimuth_spacing_deg: f32,
    pub elevation_deg: f32,
    pub elevation_number: u8,
    pub status: u8,
    /// Unambiguous velocity, m/s, from the RAD block.
    pub nyquist_ms: Option<f32>,
    pub unambiguous_range_km: Option<f32>,
    pub moments: Vec<Moment>,
}

impl Radial {
    pub fn moment(&self, name: MomentName) -> Option<&Moment> {
        self.moments.iter().find(|m| m.name == name)
    }
}

/// The radar's position as the VOL block reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteLocation {
    pub latitude: f64,
    pub longitude: f64,
    /// Site elevation above sea level plus feedhorn height, metres.
    pub antenna_height_m: f64,
}

/// One elevation scan, its radials in collection order.
#[derive(Debug, Clone, PartialEq)]
pub struct Sweep {
    pub elevation_number: u8,
    pub radials: Vec<Radial>,
}

impl Sweep {
    pub fn has(&self, name: MomentName) -> bool {
        self.radials.iter().any(|r| r.moment(name).is_some())
    }

    /// Mean elevation angle of the radials, degrees.
    pub fn elevation_deg(&self) -> f32 {
        let sum: f32 = self.radials.iter().map(|r| r.elevation_deg).sum();
        sum / self.radials.len().max(1) as f32
    }

    pub fn start(&self) -> Option<DateTime<Utc>> {
        self.radials.iter().map(|r| r.time).min()
    }

    pub fn end(&self) -> Option<DateTime<Utc>> {
        self.radials.iter().map(|r| r.time).max()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    /// ICAO from the volume header, or from the radials in a mid-volume chunk.
    pub icao: String,
    /// Volume start from the header; `None` for a chunk without one.
    pub start: Option<DateTime<Utc>>,
    pub vcp: Option<u16>,
    pub site: Option<SiteLocation>,
    pub sweeps: Vec<Sweep>,
    /// Bytes decompressed, for bandwidth and memory reporting.
    pub decompressed_bytes: usize,
    /// The data stopped inside a record: a ranged download or a cut-off
    /// transfer. Sweeps read before that point are kept.
    pub truncated: bool,
}

impl Volume {
    /// True once a sweep with velocity has received its end-of-elevation
    /// radial, so the first Doppler cut is complete.
    pub fn has_complete_velocity_sweep(&self) -> bool {
        self.sweeps.iter().any(|s| {
            s.has(MomentName::Velocity)
                && s.radials.last().is_some_and(|r| matches!(r.status, 2 | 4))
        })
    }

    /// Adds the radials of a later chunk of the same volume.
    pub fn merge(&mut self, later: Volume) {
        if self.icao.is_empty() {
            self.icao = later.icao;
        }
        self.start = self.start.or(later.start);
        self.vcp = self.vcp.or(later.vcp);
        self.site = self.site.or(later.site);
        self.decompressed_bytes += later.decompressed_bytes;
        self.truncated |= later.truncated;
        for sweep in later.sweeps {
            for radial in sweep.radials {
                push_radial(self, radial);
            }
        }
    }
}

/// Decodes one Archive II file, or the bytes of real-time chunks appended in
/// order. Records past `limits.max_elevation_number` are not decompressed.
pub fn decode(bytes: &[u8], limits: &DecodeLimits) -> Result<Volume, DecodeError> {
    let mut volume = Volume {
        icao: String::new(),
        start: None,
        vcp: None,
        site: None,
        sweeps: Vec::new(),
        decompressed_bytes: 0,
        truncated: false,
    };
    let mut pos = 0;
    if bytes.starts_with(b"AR2V") {
        if bytes.len() < VOLUME_HEADER_BYTES {
            return Err(DecodeError::Truncated(bytes.len()));
        }
        let days = be_u32(bytes, 12).ok_or(DecodeError::Truncated(12))?;
        let ms = be_u32(bytes, 16).ok_or(DecodeError::Truncated(16))?;
        volume.start = julian_time(days, ms);
        volume.icao = ascii(&bytes[20..24]);
        pos = VOLUME_HEADER_BYTES;
    }
    if pos >= bytes.len() {
        return Err(DecodeError::NoRadials);
    }
    let compressed = bytes.len() >= pos + 7 && &bytes[pos + 4..pos + 7] == b"BZh";
    if !compressed {
        // Archives before 2008 stored messages without LDM compression.
        if pos == 0 && !looks_like_messages(bytes) {
            return Err(DecodeError::NotLevel2);
        }
        let done = read_messages(&bytes[pos..], limits, &mut volume);
        volume.decompressed_bytes = bytes.len() - pos;
        let _ = done;
    } else {
        let mut index = 0;
        while pos + 4 <= bytes.len() {
            let size = be_i32(bytes, pos).ok_or(DecodeError::Truncated(pos))?;
            let len = size.unsigned_abs() as usize;
            pos += 4;
            if len == 0 {
                continue;
            }
            let end = pos.checked_add(len).ok_or(DecodeError::Truncated(pos))?;
            if end > bytes.len() {
                if volume.sweeps.is_empty() {
                    return Err(DecodeError::Truncated(bytes.len()));
                }
                volume.truncated = true;
                break;
            }
            let raw = bunzip(&bytes[pos..end], index, limits, volume.decompressed_bytes)?;
            volume.decompressed_bytes += raw.len();
            let done = read_messages(&raw, limits, &mut volume);
            pos = end;
            index += 1;
            if done {
                break;
            }
            // Real-time chunks often hold several records; a following chunk
            // can start with its own size word, so just carry on.
        }
    }
    if volume.sweeps.is_empty() {
        return Err(DecodeError::NoRadials);
    }
    Ok(volume)
}

fn bunzip(
    data: &[u8],
    index: usize,
    limits: &DecodeLimits,
    used: usize,
) -> Result<Vec<u8>, DecodeError> {
    let limit = limits
        .max_record_bytes
        .min(limits.max_total_bytes.saturating_sub(used));
    let mut out = Vec::new();
    let mut reader = bzip2::read::MultiBzDecoder::new(data).take(limit as u64 + 1);
    reader
        .read_to_end(&mut out)
        .map_err(|_| DecodeError::Bzip2(index))?;
    if out.len() > limit {
        return Err(DecodeError::TooLarge { index, limit });
    }
    Ok(out)
}

fn looks_like_messages(bytes: &[u8]) -> bool {
    bytes.len() >= CTM_BYTES + MESSAGE_HEADER_BYTES
        && matches!(bytes[CTM_BYTES + 3], 1 | 2 | 3 | 5 | 13 | 15 | 18 | 31)
}

/// Reads messages from one decompressed record. Returns true once the
/// elevation limit is passed, so the caller can stop decompressing.
fn read_messages(data: &[u8], limits: &DecodeLimits, volume: &mut Volume) -> bool {
    let mut pos = 0;
    while pos + CTM_BYTES + MESSAGE_HEADER_BYTES <= data.len() {
        let header = pos + CTM_BYTES;
        let halfwords = usize::from(be_u16(data, header).unwrap_or(0));
        let kind = data[header + 3];
        if kind == 31 {
            let len = halfwords * 2;
            if len < MESSAGE_HEADER_BYTES {
                // A zero length would loop forever; skip a segment instead.
                pos += SEGMENT_BYTES;
                continue;
            }
            let end = (header + len).min(data.len());
            let body = &data[header + MESSAGE_HEADER_BYTES..end];
            if let Some(radial) = read_radial(body, limits, volume) {
                if limits
                    .max_elevation_number
                    .is_some_and(|max| radial.elevation_number > max)
                {
                    return true;
                }
                push_radial(volume, radial);
            }
            pos = header + len;
        } else {
            pos += SEGMENT_BYTES;
        }
    }
    false
}

fn push_radial(volume: &mut Volume, radial: Radial) {
    match volume.sweeps.last_mut() {
        Some(sweep) if sweep.elevation_number == radial.elevation_number => {
            sweep.radials.push(radial)
        }
        _ => volume.sweeps.push(Sweep {
            elevation_number: radial.elevation_number,
            radials: vec![radial],
        }),
    }
}

fn read_radial(body: &[u8], limits: &DecodeLimits, volume: &mut Volume) -> Option<Radial> {
    if body.len() < 32 {
        return None;
    }
    if volume.icao.is_empty() {
        volume.icao = ascii(&body[0..4]);
    }
    let ms = be_u32(body, 4)?;
    let days = u32::from(be_u16(body, 8)?);
    let azimuth_deg = be_f32(body, 12)?;
    let azimuth_spacing_deg = if body[20] == 1 { 0.5 } else { 1.0 };
    let status = body[21];
    let elevation_number = body[22];
    let elevation_deg = be_f32(body, 24)?;
    let count = usize::from(be_u16(body, 30)?).min(MAX_BLOCK_POINTERS);
    if !azimuth_deg.is_finite() || !elevation_deg.is_finite() {
        return None;
    }
    let mut radial = Radial {
        time: julian_time(days, ms)?,
        azimuth_deg,
        azimuth_spacing_deg,
        elevation_deg,
        elevation_number,
        status,
        nyquist_ms: None,
        unambiguous_range_km: None,
        moments: Vec::new(),
    };
    for i in 0..count {
        let pointer = be_u32(body, 32 + i * 4)? as usize;
        if pointer == 0 || pointer + 4 > body.len() {
            continue;
        }
        let block = &body[pointer..];
        match (block[0], &block[1..4]) {
            (b'R', b"VOL") if block.len() >= 44 => {
                let lat = be_f32(block, 8)?;
                let lon = be_f32(block, 12)?;
                let height = be_i16(block, 16)?;
                let feedhorn = be_u16(block, 18)?;
                if volume.site.is_none() && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                    volume.site = Some(SiteLocation {
                        latitude: f64::from(lat),
                        longitude: f64::from(lon),
                        antenna_height_m: f64::from(height) + f64::from(feedhorn),
                    });
                }
                if volume.vcp.is_none() {
                    volume.vcp = be_u16(block, 40).filter(|v| *v != 0);
                }
            }
            (b'R', b"RAD") if block.len() >= 18 => {
                radial.unambiguous_range_km = be_u16(block, 6).map(|v| f32::from(v) / 10.0);
                radial.nyquist_ms = be_u16(block, 16)
                    .filter(|v| *v != 0)
                    .map(|v| f32::from(v) / 100.0);
            }
            (b'D', code) => {
                if let Some(moment) = read_moment(block, code, limits) {
                    radial.moments.push(moment);
                }
            }
            _ => {}
        }
    }
    Some(radial)
}

fn read_moment(block: &[u8], code: &[u8], limits: &DecodeLimits) -> Option<Moment> {
    let name = MomentName::from_code(code)?;
    if !limits.moments.contains(&name) || block.len() < 28 {
        return None;
    }
    let gates = usize::from(be_u16(block, 8)?);
    let first_gate_m = f32::from(be_u16(block, 10)?);
    let gate_spacing_m = f32::from(be_u16(block, 12)?);
    let word = block[19];
    let scale = be_f32(block, 20)?;
    let offset = be_f32(block, 24)?;
    if gate_spacing_m <= 0.0 || !scale.is_finite() || scale == 0.0 || !offset.is_finite() {
        return None;
    }
    let reach = ((limits.max_range_km * 1000.0 - first_gate_m) / gate_spacing_m).floor();
    let keep = gates.min(reach.max(0.0) as usize + 1);
    let data = &block[28..];
    let raw: Vec<u16> = match word {
        8 => data.get(..keep)?.iter().map(|b| u16::from(*b)).collect(),
        16 => data
            .get(..keep * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect(),
        _ => return None,
    };
    Some(Moment {
        name,
        first_gate_m,
        gate_spacing_m,
        scale,
        offset,
        raw,
    })
}

/// NEXRAD dates count days from 1 January 1970 as day 1.
fn julian_time(days: u32, ms: u32) -> Option<DateTime<Utc>> {
    if days == 0 || ms > 86_400_000 {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(1970, 1, 1)?
        .checked_add_days(chrono::Days::new(u64::from(days) - 1))?;
    let midnight = Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0)?);
    Some(midnight + Duration::milliseconds(i64::from(ms)))
}

fn ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| char::from(*b))
        .collect()
}

fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be_i16(b: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be_i32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be_f32(b: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn julian_day_one_is_new_year_1970() {
        assert_eq!(
            julian_time(1, 0).unwrap(),
            Utc.with_ymd_and_hms(1970, 1, 1, 0, 0, 0).unwrap()
        );
        assert_eq!(julian_time(0, 0), None);
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        assert_eq!(
            decode(b"hello", &DecodeLimits::default()),
            Err(DecodeError::NotLevel2)
        );
        let mut header = b"AR2V0006.001".to_vec();
        header.extend_from_slice(&[0; 8]);
        header.extend_from_slice(b"KGRR");
        assert_eq!(
            decode(&header, &DecodeLimits::default()),
            Err(DecodeError::NoRadials)
        );
        let mut bad = header.clone();
        bad.extend_from_slice(&100i32.to_be_bytes());
        bad.extend_from_slice(b"BZh9");
        assert_eq!(
            decode(&bad, &DecodeLimits::default()),
            Err(DecodeError::Truncated(bad.len()))
        );
    }

    #[test]
    fn reserved_codes_are_not_values() {
        let m = Moment {
            name: MomentName::Velocity,
            first_gate_m: 2125.0,
            gate_spacing_m: 250.0,
            scale: 2.0,
            offset: 129.0,
            raw: vec![0, 1, 129, 169],
        };
        assert_eq!(m.gate(0), Some(Gate::BelowThreshold));
        assert_eq!(m.gate(1), Some(Gate::RangeFolded));
        assert_eq!(m.gate(2), Some(Gate::Value(0.0)));
        assert_eq!(m.gate(3), Some(Gate::Value(20.0)));
        assert_eq!(m.gate_at(2125.0 + 750.0), Some(Gate::Value(20.0)));
        assert_eq!(m.gate_at(0.0), None);
    }
}
