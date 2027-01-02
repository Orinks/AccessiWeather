//! Prints the sweeps of a Level II file: `cargo run -p aw-providers --example level2_dump FILE`.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits, MomentName};

fn main() {
    let path = std::env::args().nth(1).expect("path to a Level II file");
    let bytes = std::fs::read(&path).expect("read file");
    let t = std::time::Instant::now();
    let v = decode(&bytes, &DecodeLimits::default()).expect("decode");
    println!(
        "{} start {:?} vcp {:?} site {:?} decompressed {} bytes in {:?}",
        v.icao,
        v.start,
        v.vcp,
        v.site,
        v.decompressed_bytes,
        t.elapsed()
    );
    for s in &v.sweeps {
        let r0 = &s.radials[0];
        let vel = r0.moment(MomentName::Velocity);
        println!(
            "elev#{:>2} {:5.2}deg radials {:>3} {:?}..{:?} REF {} VEL {} nyq {:?} vel gates {:?} first {:?} spacing {:?}",
            s.elevation_number,
            s.elevation_deg(),
            s.radials.len(),
            s.start().map(|t| t.format("%H:%M:%S").to_string()),
            s.end().map(|t| t.format("%H:%M:%S").to_string()),
            s.has(MomentName::Reflectivity),
            s.has(MomentName::Velocity),
            r0.nyquist_ms,
            vel.map(|m| m.raw.len()),
            vel.map(|m| m.first_gate_m),
            vel.map(|m| m.gate_spacing_m),
        );
    }
}
