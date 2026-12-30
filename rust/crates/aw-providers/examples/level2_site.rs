//! `level2_site FILE`: prints "ICAO,lat,lon,antenna_m,vcp,start" from a (partial) Level II file.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let limits = DecodeLimits {
        max_elevation_number: Some(1),
        max_range_km: 1.0,
        ..Default::default()
    };
    match decode(&bytes, &limits) {
        Ok(v) => match v.site {
            Some(s) => println!(
                "{},{:.4},{:.4},{:.0},{},{}",
                v.icao,
                s.latitude,
                s.longitude,
                s.antenna_height_m,
                v.vcp.unwrap_or(0),
                v.start.map(|t| t.to_rfc3339()).unwrap_or_default()
            ),
            None => eprintln!("{path}: no VOL block"),
        },
        Err(e) => eprintln!("{path}: {e}"),
    }
}
