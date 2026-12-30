//! `level2_grid FILE`: velocity readings on a coarse grid around the radar.
use aw_providers::nexrad_level2::{decode, velocity};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let v = decode::decode(
        &std::fs::read(&path).unwrap(),
        &decode::DecodeLimits::default(),
    )
    .unwrap();
    let s = v.site.unwrap();
    for dy in -6..=6 {
        for dx in -8..=8 {
            let lat = s.latitude + dy as f64 * 0.25;
            let lon = s.longitude + dx as f64 * 0.33;
            if let velocity::Lookup::Report(r) = velocity::analyse(&v, lat, lon) {
                let tag = match r.reading {
                    velocity::Reading::Consistent { median_ms, .. } => format!("C{median_ms:+.0}"),
                    velocity::Reading::Mixed { .. } => "MIX".into(),
                    velocity::Reading::NoEchoes => ".".into(),
                    velocity::Reading::RangeFolded => "RF".into(),
                };
                if tag != "." {
                    println!(
                        "{lat:.2},{lon:.2} {tag} precip {}/{}",
                        r.gates.precipitation, r.gates.valid
                    );
                }
            }
        }
    }
}
