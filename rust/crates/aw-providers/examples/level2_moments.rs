//! `level2_moments FILE`: moment names in each sweep's first radial.
use aw_providers::nexrad_level2::decode::{decode, DecodeLimits, MomentName::*};
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let l = DecodeLimits {
        moments: vec![
            Reflectivity,
            Velocity,
            SpectrumWidth,
            DifferentialReflectivity,
            DifferentialPhase,
            CorrelationCoefficient,
            ClutterFilterPower,
        ],
        max_elevation_number: Some(4),
        ..Default::default()
    };
    let v = decode(&std::fs::read(&path).unwrap(), &l).unwrap();
    for s in &v.sweeps {
        println!(
            "{} {:?}",
            s.elevation_number,
            s.radials[0]
                .moments
                .iter()
                .map(|m| m.name)
                .collect::<Vec<_>>()
        );
    }
}
