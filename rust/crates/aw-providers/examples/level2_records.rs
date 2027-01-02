//! `level2_records FILE`: each LDM record's byte range, elevations and
//! azimuth span, so a fixture can keep whole, unmodified records.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut pos = if bytes.starts_with(b"AR2V") { 24 } else { 0 };
    let mut index = 0;
    while pos + 4 <= bytes.len() {
        let len =
            i32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()).unsigned_abs() as usize;
        let end = (pos + 4 + len).min(bytes.len());
        let what = match decode(&bytes[pos..end], &DecodeLimits::default()) {
            Ok(v) => v
                .sweeps
                .iter()
                .map(|s| {
                    format!(
                        "elev {} radials {} az {:.1}..{:.1}",
                        s.elevation_number,
                        s.radials.len(),
                        s.radials[0].azimuth_deg,
                        s.radials.last().unwrap().azimuth_deg
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
            Err(e) => e.to_string(),
        };
        println!("record {index} bytes {pos}..{end} ({len}) {what}");
        pos = end;
        index += 1;
        if index > 14 {
            break;
        }
    }
}
