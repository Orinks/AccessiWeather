//! `level2_coverage FILE`: share of 0.5 degree gates within 150 km at 20 dBZ or more.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits, Gate, MomentName};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let limits = DecodeLimits {
        max_elevation_number: Some(2),
        max_range_km: 150.0,
        ..Default::default()
    };
    let v = decode(&bytes, &limits).unwrap();
    let s = &v.sweeps[0];
    let (mut n, mut wet) = (0, 0);
    for r in &s.radials {
        if let Some(m) = r.moment(MomentName::Reflectivity) {
            for i in 0..m.raw.len() {
                n += 1;
                if let Some(Gate::Value(d)) = m.gate(i) {
                    if d >= 20.0 {
                        wet += 1;
                    }
                }
            }
        }
    }
    println!(
        "{} {:.1}% wet",
        v.icao,
        100.0 * wet as f64 / n.max(1) as f64
    );
}
