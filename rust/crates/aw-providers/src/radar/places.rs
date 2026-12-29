//! Nearby reference points from the public-domain 2024 US Census Gazetteer.
//! A place's interior point is a landmark, not a boundary or impact forecast.
use super::{bearing, distance, miles, precipitation::Mosaic, Location, Scan, EARTH_RADIUS_MILES};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Default, Deserialize)]
struct Gazetteer {
    places: BTreeMap<String, Vec<(String, f64, f64)>>,
}
static PLACES: LazyLock<Gazetteer> = LazyLock::new(|| {
    let bytes = include_bytes!("us-places-2024.json.gz");
    serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[..])).unwrap_or_default()
});

/// Run on the fetch thread. Never send a place name or location to a service.
pub fn add_landmarks(place: &Location, storms: Option<&mut Scan>, grid: Option<&mut Mosaic>) {
    let mut local = Vec::new();
    for (state, places) in &PLACES.places {
        for (name, lat, lon) in places {
            if (lat - place.latitude).abs() > 1.1 {
                continue;
            }
            let d = distance(place.latitude, place.longitude, *lat, *lon);
            if d > 69. {
                continue;
            }
            local.push((
                name,
                state,
                d,
                bearing(place.latitude, place.longitude, *lat, *lon),
            ));
        }
    }
    let nearest = |range: f64, direction: f64| {
        local
            .iter()
            .filter_map(|(name, state, d, b)| {
                if (range - d).abs() > 8. {
                    return None;
                }
                let a = range / EARTH_RADIUS_MILES;
                let c = d / EARTH_RADIUS_MILES;
                let separation = (a.cos() * c.cos()
                    + a.sin() * c.sin() * (direction - b).to_radians().cos())
                .clamp(-1., 1.)
                .acos()
                    * EARTH_RADIUS_MILES;
                (separation <= 8.).then_some((separation, name, state))
            })
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(d, name, state)| format!("{} from {name}, {state}", miles(d)))
    };
    if let Some(scan) = storms {
        for cell in &mut scan.cells {
            cell.landmark = nearest(cell.distance_miles, cell.bearing);
        }
    }
    if let Some(grid) = grid {
        for area in &mut grid.areas {
            area.landmark = nearest(area.distance, area.bearing);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radar::precipitation::Area;
    #[test]
    fn nearby_census_reference_for_edge_without_remote_geocoding() {
        assert_eq!(PLACES.places.values().map(Vec::len).sum::<usize>(), 32057);
        let place = Location::new("Home", 40.009, -75.133);
        let mut grid = Mosaic {
            areas: vec![Area {
                kind: "Snow",
                ..Default::default()
            }],
            partial: false,
            scanned: chrono::Utc::now(),
        };
        add_landmarks(&place, None, Some(&mut grid));
        assert!(grid.areas[0].label().contains("Philadelphia, PA"));
        add_landmarks(&Location::new("Ocean", 30., -50.), None, Some(&mut grid));
        assert!(grid.areas[0].landmark.is_none());
    }
}
