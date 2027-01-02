//! A small, bounded GeoTIFF reader for single-band radar grids.
//!
//! Only what the ECCC radar composites need: classic TIFF (not BigTIFF), one
//! sample per pixel, strips or tiles, no compression, LZW or Deflate, with or
//! without the horizontal or floating-point predictor. Georeferencing comes
//! from ModelPixelScale plus ModelTiepoint, or a ModelTransformation without
//! rotation, and the CRS from the GeoKey directory. Only a geographic
//! (latitude/longitude) model is accepted: a projected file is reported as
//! unsupported rather than read with the wrong coordinates.
//!
//! Every allocation is bounded by the window asked for, never by sizes the
//! file claims, and only the strips or tiles that cross the window are
//! decompressed.

use std::io::Read;

/// Largest window, in cells, that one read may return.
pub const MAX_WINDOW_CELLS: usize = 1_000_000;
/// Largest decompressed strip or tile.
const MAX_BLOCK_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotTiff,
    BigTiff,
    Truncated,
    Unsupported(&'static str),
    NoGeoreference,
    Projected,
    Corrupt,
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotTiff => f.write_str("not a TIFF file"),
            Error::BigTiff => f.write_str("BigTIFF is not supported"),
            Error::Truncated => f.write_str("file is truncated"),
            Error::Unsupported(what) => write!(f, "unsupported TIFF feature: {what}"),
            Error::NoGeoreference => f.write_str("no georeferencing"),
            Error::Projected => f.write_str("projected CRS is not supported"),
            Error::Corrupt => f.write_str("compressed data is corrupt"),
            Error::TooLarge => f.write_str("window is too large"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sample {
    U8,
    U16,
    I16,
    U32,
    I32,
    F32,
    F64,
}

impl Sample {
    fn bytes(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::U16 | Sample::I16 => 2,
            Sample::U32 | Sample::I32 | Sample::F32 => 4,
            Sample::F64 => 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Compression {
    None,
    Lzw,
    Deflate,
}

/// Pixel-is-area georeferencing: cell (col, row) covers longitudes
/// `west + col * dx .. west + (col + 1) * dx` and latitudes
/// `north - row * dy .. north - (row + 1) * dy`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Georef {
    pub west: f64,
    pub north: f64,
    pub dx: f64,
    pub dy: f64,
}

impl Georef {
    /// The cell holding a point, or `None` outside the grid.
    #[cfg(test)]
    pub fn cell(&self, width: usize, height: usize, lat: f64, lon: f64) -> Option<(usize, usize)> {
        let col = ((lon - self.west) / self.dx).floor();
        let row = ((self.north - lat) / self.dy).floor();
        if col < 0.0 || row < 0.0 || col >= width as f64 || row >= height as f64 {
            return None;
        }
        Some((col as usize, row as usize))
    }
    /// The centre of a cell.
    #[cfg(test)]
    pub fn centre(&self, col: usize, row: usize) -> (f64, f64) {
        (
            self.north - (row as f64 + 0.5) * self.dy,
            self.west + (col as f64 + 0.5) * self.dx,
        )
    }
}

#[derive(Debug, Clone)]
pub struct GeoTiff<'a> {
    data: &'a [u8],
    big_endian: bool,
    pub width: usize,
    pub height: usize,
    sample: Sample,
    compression: Compression,
    predictor: u16,
    /// Strip or tile size in pixels; a strip is `width` by `rows_per_strip`.
    block_w: usize,
    block_h: usize,
    offsets: Vec<u64>,
    counts: Vec<u64>,
    pub georef: Georef,
    /// GDAL_NODATA, the value that marks cells without data.
    pub nodata: Option<f64>,
    /// GDAL band scale and offset from GDAL_METADATA: a stored value `v`
    /// means `v * scale + offset`. No-data is compared before scaling.
    pub scale: f64,
    pub offset: f64,
}

/// The value of `<Item name="NAME" ...>value</Item>` in GDAL_METADATA.
fn gdal_item(xml: &str, name: &str) -> Option<f64> {
    let at = xml.find(&format!("name=\"{name}\""))?;
    let rest = &xml[at..];
    let start = rest.find('>')? + 1;
    let end = rest[start..].find('<')? + start;
    rest[start..end].trim().parse().ok()
}

struct Reader<'a> {
    data: &'a [u8],
    big: bool,
}

impl Reader<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8], Error> {
        self.data
            .get(at..at.checked_add(n).ok_or(Error::Truncated)?)
            .ok_or(Error::Truncated)
    }
    fn u16(&self, at: usize) -> Result<u16, Error> {
        let b: [u8; 2] = self.bytes(at, 2)?.try_into().unwrap();
        Ok(if self.big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }
    fn u32(&self, at: usize) -> Result<u32, Error> {
        let b: [u8; 4] = self.bytes(at, 4)?.try_into().unwrap();
        Ok(if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }
    fn f64(&self, at: usize) -> Result<f64, Error> {
        let b: [u8; 8] = self.bytes(at, 8)?.try_into().unwrap();
        Ok(if self.big {
            f64::from_be_bytes(b)
        } else {
            f64::from_le_bytes(b)
        })
    }
}

#[derive(Default)]
struct Entry {
    kind: u16,
    count: usize,
    /// Offset of the value bytes (inline or out of line).
    at: usize,
}

const MAX_VALUES: usize = 4_000_000;

impl Entry {
    fn size(&self) -> Option<usize> {
        let unit = match self.kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        self.count.checked_mul(unit)
    }
    fn uints(&self, r: &Reader) -> Result<Vec<u64>, Error> {
        if self.count > MAX_VALUES {
            return Err(Error::TooLarge);
        }
        (0..self.count)
            .map(|i| match self.kind {
                1 => Ok(u64::from(r.bytes(self.at + i, 1)?[0])),
                3 => Ok(u64::from(r.u16(self.at + 2 * i)?)),
                4 => Ok(u64::from(r.u32(self.at + 4 * i)?)),
                _ => Err(Error::Unsupported("tag type")),
            })
            .collect()
    }
    fn uint(&self, r: &Reader) -> Result<u64, Error> {
        self.uints(r)?.first().copied().ok_or(Error::Truncated)
    }
    fn doubles(&self, r: &Reader) -> Result<Vec<f64>, Error> {
        if self.kind != 12 {
            return Err(Error::Unsupported("tag type"));
        }
        if self.count > MAX_VALUES {
            return Err(Error::TooLarge);
        }
        (0..self.count).map(|i| r.f64(self.at + 8 * i)).collect()
    }
    fn ascii(&self, r: &Reader) -> Result<String, Error> {
        let raw = r.bytes(self.at, self.count)?;
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        Ok(String::from_utf8_lossy(&raw[..end]).trim().to_string())
    }
}

impl<'a> GeoTiff<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let big = match data.get(..2) {
            Some(b"II") => false,
            Some(b"MM") => true,
            _ => return Err(Error::NotTiff),
        };
        let r = Reader { data, big };
        match r.u16(2)? {
            42 => {}
            43 => return Err(Error::BigTiff),
            _ => return Err(Error::NotTiff),
        }
        let ifd = r.u32(4)? as usize;
        let n = r.u16(ifd)? as usize;
        let mut tags = std::collections::HashMap::new();
        for i in 0..n {
            let at = ifd + 2 + 12 * i;
            let tag = r.u16(at)?;
            let mut e = Entry {
                kind: r.u16(at + 2)?,
                count: r.u32(at + 4)? as usize,
                at: at + 8,
            };
            match e.size() {
                Some(s) if s > 4 => e.at = r.u32(at + 8)? as usize,
                Some(_) => {}
                None => continue,
            }
            tags.insert(tag, e);
        }
        let get = |t: u16| {
            tags.get(&t)
                .ok_or(Error::Unsupported("missing required tag"))
        };
        let width = get(256)?.uint(&r)? as usize;
        let height = get(257)?.uint(&r)? as usize;
        if width == 0 || height == 0 || width > 1 << 20 || height > 1 << 20 {
            return Err(Error::Unsupported("image size"));
        }
        if tags.get(&277).map(|e| e.uint(&r)).transpose()?.unwrap_or(1) != 1 {
            return Err(Error::Unsupported("more than one sample per pixel"));
        }
        let bits = tags.get(&258).map(|e| e.uint(&r)).transpose()?.unwrap_or(1);
        let format = tags.get(&339).map(|e| e.uint(&r)).transpose()?.unwrap_or(1);
        let sample = match (format, bits) {
            (1, 8) => Sample::U8,
            (1, 16) => Sample::U16,
            (2, 16) => Sample::I16,
            (1, 32) => Sample::U32,
            (2, 32) => Sample::I32,
            (3, 32) => Sample::F32,
            (3, 64) => Sample::F64,
            _ => return Err(Error::Unsupported("sample format")),
        };
        let compression = match tags.get(&259).map(|e| e.uint(&r)).transpose()?.unwrap_or(1) {
            1 => Compression::None,
            5 => Compression::Lzw,
            8 | 32946 => Compression::Deflate,
            _ => return Err(Error::Unsupported("compression")),
        };
        let predictor = tags.get(&317).map(|e| e.uint(&r)).transpose()?.unwrap_or(1) as u16;
        if !matches!(predictor, 1..=3)
            || (predictor == 3 && !matches!(sample, Sample::F32 | Sample::F64))
        {
            return Err(Error::Unsupported("predictor"));
        }
        let (block_w, block_h, offsets, counts) = if let Some(tw) = tags.get(&322) {
            let tw = tw.uint(&r)? as usize;
            let th = get(323)?.uint(&r)? as usize;
            (tw, th, get(324)?.uints(&r)?, get(325)?.uints(&r)?)
        } else {
            let rows = tags
                .get(&278)
                .map(|e| e.uint(&r))
                .transpose()?
                .map_or(height, |v| (v as usize).min(height));
            (width, rows, get(273)?.uints(&r)?, get(279)?.uints(&r)?)
        };
        if block_w == 0 || block_h == 0 {
            return Err(Error::Unsupported("block size"));
        }
        let blocks = width.div_ceil(block_w) * height.div_ceil(block_h);
        if offsets.len() < blocks || counts.len() < blocks {
            return Err(Error::Truncated);
        }
        if block_w
            .saturating_mul(block_h)
            .saturating_mul(sample.bytes())
            > MAX_BLOCK_BYTES
        {
            return Err(Error::TooLarge);
        }

        // GeoKeys: 1024 GTModelType (1 projected, 2 geographic), 2048
        // GeographicType, 3072 ProjectedCSType. EPSG 4326 may be given either way.
        let mut model = None;
        let mut projected = None;
        if let Some(dir) = tags.get(&34735) {
            let keys = dir.uints(&r)?;
            if keys.len() >= 4 {
                for k in keys[4..].as_chunks::<4>().0 {
                    match (k[0], k[1]) {
                        (1024, 0) => model = Some(k[3]),
                        (3072, 0) => projected = Some(k[3]),
                        _ => {}
                    }
                }
            }
        }
        let geographic = match (model, projected) {
            (Some(2), _) => true,
            (_, Some(4326)) => true,
            (Some(1), _) | (_, Some(_)) => false,
            (None, None) | (Some(_), None) => return Err(Error::NoGeoreference),
        };
        if !geographic {
            return Err(Error::Projected);
        }
        let georef = if let (Some(scale), Some(tie)) = (tags.get(&33550), tags.get(&33922)) {
            let s = scale.doubles(&r)?;
            let t = tie.doubles(&r)?;
            if s.len() < 2 || t.len() < 6 {
                return Err(Error::NoGeoreference);
            }
            Georef {
                west: t[3] - t[0] * s[0],
                north: t[4] + t[1] * s[1],
                dx: s[0],
                dy: s[1],
            }
        } else if let Some(m) = tags.get(&34264) {
            let m = m.doubles(&r)?;
            if m.len() < 16 || m[1] != 0.0 || m[4] != 0.0 {
                return Err(Error::Unsupported("rotated grid"));
            }
            Georef {
                west: m[3],
                north: m[7],
                dx: m[0],
                dy: -m[5],
            }
        } else {
            return Err(Error::NoGeoreference);
        };
        if !(georef.dx > 0.0
            && georef.dy > 0.0
            && georef.west.is_finite()
            && georef.north.is_finite())
        {
            return Err(Error::NoGeoreference);
        }
        let nodata = tags
            .get(&42113)
            .map(|e| e.ascii(&r))
            .transpose()?
            .and_then(|s| s.parse::<f64>().ok());
        let metadata = tags.get(&42112).map(|e| e.ascii(&r)).transpose()?;
        let item = |name| metadata.as_deref().and_then(|m| gdal_item(m, name));
        let scale = item("SCALE")
            .filter(|s: &f64| s.is_finite() && *s != 0.0)
            .unwrap_or(1.0);
        let offset = item("OFFSET")
            .filter(|o: &f64| o.is_finite())
            .unwrap_or(0.0);
        Ok(GeoTiff {
            data,
            big_endian: big,
            width,
            height,
            sample,
            compression,
            predictor,
            block_w,
            block_h,
            offsets,
            counts,
            georef,
            nodata,
            scale,
            offset,
        })
    }

    fn block(&self, index: usize) -> Result<Vec<u8>, Error> {
        let at = self.offsets[index] as usize;
        let n = self.counts[index] as usize;
        let raw = self
            .data
            .get(at..at.checked_add(n).ok_or(Error::Truncated)?)
            .ok_or(Error::Truncated)?;
        let expected = self.block_w * self.block_h * self.sample.bytes();
        let mut out = match self.compression {
            Compression::None => raw.to_vec(),
            Compression::Deflate => {
                let mut out = Vec::with_capacity(expected.min(MAX_BLOCK_BYTES));
                flate2::read::ZlibDecoder::new(raw)
                    .take(expected as u64)
                    .read_to_end(&mut out)
                    .map_err(|_| Error::Corrupt)?;
                out
            }
            Compression::Lzw => lzw(raw, expected)?,
        };
        // A short final strip is allowed; pad so indexing stays in bounds.
        if out.len() > expected {
            out.truncate(expected);
        }
        let rows = out.len() / (self.block_w * self.sample.bytes());
        out.resize(expected, 0);
        self.unpredict(&mut out, rows);
        Ok(out)
    }

    fn unpredict(&self, buf: &mut [u8], rows: usize) {
        let size = self.sample.bytes();
        let row_bytes = self.block_w * size;
        for row in buf.chunks_exact_mut(row_bytes).take(rows) {
            match self.predictor {
                2 => match size {
                    1 => {
                        for i in 1..row.len() {
                            row[i] = row[i].wrapping_add(row[i - 1]);
                        }
                    }
                    2 => {
                        let mut prev = 0u16;
                        for c in row.as_chunks_mut::<2>().0 {
                            let v = self.u16(c).wrapping_add(prev);
                            prev = v;
                            c.copy_from_slice(&if self.big_endian {
                                v.to_be_bytes()
                            } else {
                                v.to_le_bytes()
                            });
                        }
                    }
                    _ => {
                        let mut prev = 0u32;
                        for c in row.as_chunks_mut::<4>().0 {
                            let v = self.u32(c).wrapping_add(prev);
                            prev = v;
                            c.copy_from_slice(&if self.big_endian {
                                v.to_be_bytes()
                            } else {
                                v.to_le_bytes()
                            });
                        }
                    }
                },
                3 => {
                    // Byte-wise differencing, then the bytes of each value are
                    // stored most significant first in planes.
                    for i in 1..row.len() {
                        row[i] = row[i].wrapping_add(row[i - 1]);
                    }
                    let n = self.block_w;
                    let planes = row.to_vec();
                    for col in 0..n {
                        for b in 0..size {
                            let byte = planes[b * n + col];
                            let dest = if self.big_endian { b } else { size - 1 - b };
                            row[col * size + dest] = byte;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn u16(&self, b: &[u8]) -> u16 {
        let b = [b[0], b[1]];
        if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    }
    fn u32(&self, b: &[u8]) -> u32 {
        let b = [b[0], b[1], b[2], b[3]];
        if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    }

    fn value(&self, b: &[u8]) -> f64 {
        let e = self.big_endian;
        match self.sample {
            Sample::U8 => f64::from(b[0]),
            Sample::U16 => f64::from(self.u16(b)),
            Sample::I16 => f64::from(self.u16(b) as i16),
            Sample::U32 => f64::from(self.u32(b)),
            Sample::I32 => f64::from(self.u32(b) as i32),
            Sample::F32 => f64::from(f32::from_bits(self.u32(b))),
            Sample::F64 => {
                let a: [u8; 8] = b[..8].try_into().unwrap();
                if e {
                    f64::from_be_bytes(a)
                } else {
                    f64::from_le_bytes(a)
                }
            }
        }
    }

    /// Cells `cols` wide and `rows` high from (col0, row0), row-major. Cells
    /// past the grid edge are `None`, so the caller can tell them from data.
    pub fn window(
        &self,
        col0: i64,
        row0: i64,
        cols: usize,
        rows: usize,
    ) -> Result<Vec<Option<f64>>, Error> {
        if cols.checked_mul(rows).is_none_or(|n| n > MAX_WINDOW_CELLS) {
            return Err(Error::TooLarge);
        }
        let mut out = vec![None; cols * rows];
        let (w, h) = (self.width as i64, self.height as i64);
        let c0 = col0.clamp(0, w);
        let c1 = (col0 + cols as i64).clamp(0, w);
        let r0 = row0.clamp(0, h);
        let r1 = (row0 + rows as i64).clamp(0, h);
        if c0 >= c1 || r0 >= r1 {
            return Ok(out);
        }
        let across = self.width.div_ceil(self.block_w);
        let size = self.sample.bytes();
        for br in (r0 as usize / self.block_h)..=((r1 as usize - 1) / self.block_h) {
            for bc in (c0 as usize / self.block_w)..=((c1 as usize - 1) / self.block_w) {
                let block = self.block(br * across + bc)?;
                for row in
                    (br * self.block_h).max(r0 as usize)..((br + 1) * self.block_h).min(r1 as usize)
                {
                    for col in (bc * self.block_w).max(c0 as usize)
                        ..((bc + 1) * self.block_w).min(c1 as usize)
                    {
                        let at = ((row - br * self.block_h) * self.block_w
                            + (col - bc * self.block_w))
                            * size;
                        let v = self.value(&block[at..at + size]);
                        let i = (row as i64 - row0) as usize * cols + (col as i64 - col0) as usize;
                        out[i] = Some(v);
                    }
                }
            }
        }
        Ok(out)
    }
}

/// TIFF LZW: MSB-first codes, 9 to 12 bits, with the early code-width change.
fn lzw(input: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    let mut table: Vec<(usize, u8, usize)> = Vec::with_capacity(4096); // (prefix, last byte, len)
    let reset = |t: &mut Vec<(usize, u8, usize)>| {
        t.clear();
        for b in 0..256 {
            t.push((usize::MAX, b as u8, 1));
        }
        t.push((0, 0, 0));
        t.push((0, 0, 0));
    };
    reset(&mut table);
    let mut out = Vec::with_capacity(limit.min(MAX_BLOCK_BYTES));
    let (mut bitbuf, mut bits, mut pos) = (0u32, 0u32, 0usize);
    let mut width = 9;
    let mut prev: Option<usize> = None;
    let emit = |table: &[(usize, u8, usize)], code: usize, out: &mut Vec<u8>| -> u8 {
        let start = out.len();
        let len = table[code].2;
        out.resize(start + len, 0);
        let mut c = code;
        for i in (0..len).rev() {
            out[start + i] = table[c].1;
            c = table[c].0;
        }
        out[start]
    };
    loop {
        while bits < width {
            let Some(&b) = input.get(pos) else {
                return Ok(out);
            };
            bitbuf = (bitbuf << 8) | u32::from(b);
            bits += 8;
            pos += 1;
        }
        let code = ((bitbuf >> (bits - width)) & ((1 << width) - 1)) as usize;
        bits -= width;
        match code {
            CLEAR => {
                reset(&mut table);
                width = 9;
                prev = None;
                continue;
            }
            END => return Ok(out),
            _ => {}
        }
        match prev {
            None => {
                if code >= 256 {
                    return Err(Error::Corrupt);
                }
                out.push(code as u8);
            }
            Some(p) => {
                let first = if code < table.len() {
                    emit(&table, code, &mut out)
                } else if code == table.len() {
                    let first = emit(&table, p, &mut out);
                    out.push(first);
                    first
                } else {
                    return Err(Error::Corrupt);
                };
                if table.len() < 4096 {
                    let len = table[p].2 + 1;
                    table.push((p, first, len));
                }
            }
        }
        if out.len() >= limit {
            out.truncate(limit);
            return Ok(out);
        }
        prev = Some(code);
        width = match table.len() + 1 {
            n if n >= 2048 => 12,
            n if n >= 1024 => 11,
            n if n >= 512 => 10,
            _ => 9,
        };
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Writes small synthetic GeoTIFFs for tests. Nothing here is ECCC data.

    pub struct Spec<'a> {
        pub width: u32,
        pub height: u32,
        pub west: f64,
        pub north: f64,
        pub step: f64,
        pub values: &'a [f32],
        pub nodata: Option<&'a str>,
        pub deflate: bool,
        pub geographic: bool,
        /// Tile size; strips of one row when `None`.
        pub tile: Option<u32>,
    }

    pub fn write(spec: &Spec) -> Vec<u8> {
        let (w, h) = (spec.width as usize, spec.height as usize);
        let (bw, bh) = spec.tile.map_or((w, 1), |t| (t as usize, t as usize));
        let mut blocks = Vec::new();
        for br in 0..h.div_ceil(bh) {
            for bc in 0..w.div_ceil(bw) {
                let mut raw = Vec::new();
                for r in 0..bh {
                    for c in 0..bw {
                        let (row, col) = (br * bh + r, bc * bw + c);
                        let v = if row < h && col < w {
                            spec.values[row * w + col]
                        } else {
                            0.0
                        };
                        raw.extend_from_slice(&v.to_le_bytes());
                    }
                }
                if spec.deflate {
                    use std::io::Write;
                    let mut e =
                        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    e.write_all(&raw).unwrap();
                    raw = e.finish().unwrap();
                }
                blocks.push(raw);
            }
        }
        let mut file = b"II*\0\0\0\0\0".to_vec();
        let mut offsets = Vec::new();
        for b in &blocks {
            offsets.push(file.len() as u32);
            file.extend_from_slice(b);
        }
        let mut extra: Vec<u8> = Vec::new();
        let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
        let u16s = |v: &[u16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let u32s = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        entries.push((256, 4, 1, u32s(&[spec.width])));
        entries.push((257, 4, 1, u32s(&[spec.height])));
        entries.push((258, 3, 1, u16s(&[32])));
        entries.push((259, 3, 1, u16s(&[if spec.deflate { 8 } else { 1 }])));
        entries.push((277, 3, 1, u16s(&[1])));
        let counts: Vec<u32> = blocks.iter().map(|b| b.len() as u32).collect();
        if let Some(t) = spec.tile {
            entries.push((322, 4, 1, u32s(&[t])));
            entries.push((323, 4, 1, u32s(&[t])));
            entries.push((324, 4, offsets.len() as u32, u32s(&offsets)));
            entries.push((325, 4, counts.len() as u32, u32s(&counts)));
        } else {
            entries.push((273, 4, offsets.len() as u32, u32s(&offsets)));
            entries.push((278, 4, 1, u32s(&[1])));
            entries.push((279, 4, counts.len() as u32, u32s(&counts)));
        }
        entries.push((339, 3, 1, u16s(&[3])));
        entries.push((33550, 12, 3, f64s(&[spec.step, spec.step, 0.0])));
        entries.push((
            33922,
            12,
            6,
            f64s(&[0.0, 0.0, 0.0, spec.west, spec.north, 0.0]),
        ));
        let keys: Vec<u16> = if spec.geographic {
            vec![1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326]
        } else {
            vec![1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 3857]
        };
        entries.push((34735, 3, keys.len() as u32, u16s(&keys)));
        if let Some(n) = spec.nodata {
            let mut s = n.as_bytes().to_vec();
            s.push(0);
            entries.push((42113, 2, s.len() as u32, s));
        }
        entries.sort_by_key(|e| e.0);
        let ifd = file.len() + extra.len();
        let data_start = ifd + 2 + entries.len() * 12 + 4;
        let mut ifd_bytes = (entries.len() as u16).to_le_bytes().to_vec();
        for (tag, kind, count, value) in &entries {
            ifd_bytes.extend_from_slice(&tag.to_le_bytes());
            ifd_bytes.extend_from_slice(&kind.to_le_bytes());
            ifd_bytes.extend_from_slice(&count.to_le_bytes());
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                ifd_bytes.extend_from_slice(&v);
            } else {
                let at = (data_start + extra.len()) as u32;
                ifd_bytes.extend_from_slice(&at.to_le_bytes());
                extra.extend_from_slice(value);
                if extra.len() % 2 == 1 {
                    extra.push(0);
                }
            }
        }
        ifd_bytes.extend_from_slice(&0u32.to_le_bytes());
        file[4..8].copy_from_slice(&(ifd as u32).to_le_bytes());
        file.extend_from_slice(&ifd_bytes);
        file.extend_from_slice(&extra);
        file
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{write, Spec};
    use super::*;

    fn grid(w: u32, h: u32) -> Vec<f32> {
        (0..w * h).map(|i| i as f32).collect()
    }

    #[test]
    fn reads_strips_and_tiles_compressed_or_not() {
        let values = grid(37, 23);
        for (deflate, tile) in [
            (false, None),
            (true, None),
            (false, Some(16)),
            (true, Some(16)),
        ] {
            let file = write(&Spec {
                width: 37,
                height: 23,
                west: -80.0,
                north: 50.0,
                step: 0.01,
                values: &values,
                nodata: Some("-999"),
                deflate,
                geographic: true,
                tile,
            });
            let tiff = GeoTiff::parse(&file).unwrap();
            assert_eq!((tiff.width, tiff.height), (37, 23));
            assert_eq!(tiff.nodata, Some(-999.0));
            let win = tiff.window(30, 18, 10, 10).unwrap();
            assert_eq!(win[0], Some(f64::from(18 * 37 + 30)));
            assert_eq!(win[6], Some(f64::from(18 * 37 + 36)));
            assert_eq!(win[7], None, "past the east edge");
            assert_eq!(win[5 * 10], None, "past the south edge");
            let before = tiff.window(-2, -1, 3, 2).unwrap();
            assert_eq!(before, vec![None, None, None, None, None, Some(0.0)]);
        }
    }

    #[test]
    fn georeference_maps_points_to_cells() {
        let values = grid(100, 50);
        let file = write(&Spec {
            width: 100,
            height: 50,
            west: -80.0,
            north: 50.0,
            step: 0.01,
            values: &values,
            nodata: None,
            deflate: true,
            geographic: true,
            tile: None,
        });
        let g = GeoTiff::parse(&file).unwrap().georef;
        assert_eq!(g.cell(100, 50, 49.995, -79.995), Some((0, 0)));
        assert_eq!(g.cell(100, 50, 49.705, -79.105), Some((89, 29)));
        assert_eq!(g.cell(100, 50, 50.001, -79.5), None);
        assert_eq!(g.cell(100, 50, 49.6, -78.99), None);
        let (lat, lon) = g.centre(89, 29);
        assert!((lat - 49.705).abs() < 1e-9 && (lon + 79.105).abs() < 1e-9);
    }

    #[test]
    fn refuses_projected_truncated_and_oversized() {
        let values = grid(4, 4);
        let mut spec = Spec {
            width: 4,
            height: 4,
            west: 0.0,
            north: 0.0,
            step: 1000.0,
            values: &values,
            nodata: None,
            deflate: false,
            geographic: false,
            tile: None,
        };
        assert_eq!(GeoTiff::parse(&write(&spec)).unwrap_err(), Error::Projected);
        spec.geographic = true;
        spec.step = 0.01;
        let file = write(&spec);
        assert!(GeoTiff::parse(&file[..file.len() - 20]).is_err());
        assert_eq!(GeoTiff::parse(b"GIF89a").unwrap_err(), Error::NotTiff);
        let tiff = GeoTiff::parse(&file).unwrap();
        assert_eq!(tiff.window(0, 0, 2000, 2000).unwrap_err(), Error::TooLarge);
    }

    #[test]
    fn reads_gdal_scale_and_offset() {
        let xml = r#"<GDALMetadata><Item name="OFFSET" sample="0" role="offset">-30</Item><Item name="SCALE" sample="0" role="scale">0.1</Item></GDALMetadata>"#;
        assert_eq!(gdal_item(xml, "SCALE"), Some(0.1));
        assert_eq!(gdal_item(xml, "OFFSET"), Some(-30.0));
        assert_eq!(gdal_item(xml, "UNITS"), None);
    }

    #[test]
    fn lzw_round_trip_with_known_stream() {
        // "ABABABA" packed by hand: 256 (clear) 65 66 258 260 257 (end), 9-bit MSB-first.
        let codes = [256u16, 65, 66, 258, 260, 257];
        let mut bits = 0u64;
        let mut n = 0;
        let mut out = Vec::new();
        for c in codes {
            bits = (bits << 9) | u64::from(c);
            n += 9;
            while n >= 8 {
                out.push((bits >> (n - 8)) as u8);
                n -= 8;
            }
        }
        if n > 0 {
            out.push((bits << (8 - n)) as u8);
        }
        assert_eq!(lzw(&out, 100).unwrap(), b"ABABABA");
    }
}
