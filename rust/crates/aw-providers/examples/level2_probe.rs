//! `level2_probe FILE LAT LON`: prints the velocity reading for a place.
use aw_providers::nexrad_level2::{decode, velocity};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&a[1]).expect("read");
    let v = decode::decode(&bytes, &decode::DecodeLimits::default()).expect("decode");
    let (lat, lon): (f64, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    match velocity::analyse(&v, lat, lon) {
        velocity::Lookup::Report(r) => {
            println!("{:?}\n{:?}", r.gates, r.reading);
            println!(
                "{}",
                r.summary(&r.scanned.format("%H:%M UTC").to_string(), r.scanned)
            );
        }
        other => println!("{other:?}"),
    }
}
