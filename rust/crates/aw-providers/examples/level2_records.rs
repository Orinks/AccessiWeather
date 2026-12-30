//! `level2_records FILE`: lists each LDM record's byte range and the
//! elevations it holds, so a fixture can keep whole, unmodified records.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut pos = if bytes.starts_with(b"AR2V") { 24 } else { 0 };
    let mut index = 0;
    while pos + 4 <= bytes.len() {
        let len = i32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()).unsigned_abs() as usize;
        let end = pos + 4 + len;
        let mut one = 0i32.to_be_bytes().to_vec();
        one.clear();
        one.extend_from_slice(&bytes[pos..end.min(bytes.len())]);
        let elevs = match decode(&one, &DecodeLimits::default()) {
            Ok(v) => v.sweeps.iter().map(|s| format!("{}:{}", s.elevation_number, s.radials.len())).collect::<Vec<_>>().join(" "),
            Err(e) => e.to_string(),
        };
        println!("record {index} bytes {pos}..{end} ({len}) {elevs}");
        pos = end;
        index += 1;
    }
}
