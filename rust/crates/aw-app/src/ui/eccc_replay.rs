//! Data Source: Environment and Climate Change Canada. GeoMet GetFeatureInfo,
//! 2026-12-30 14:06 UTC, 11x11 CRS:84 window +/-0.05 degrees, center pixel.
//! WCS returned an HTTP 200 OGC exception. No network or playback in this test.
use super::*;
use aw_providers::http::{HttpClient, HttpError};
use aw_providers::radar::shared::{Clock, ScanCache};

struct Capture(&'static str);
impl HttpClient for Capture {
    fn get_json(&self, url: &str) -> Result<serde_json::Value, HttpError> {
        Err(HttpError::MissingFixture(url.into()))
    }
    fn get_binary(&self, url: &str, _: usize) -> Result<Vec<u8>, HttpError> {
        assert!(url.ends_with("&TIME=2026-12-30T14:06:00Z"));
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/eccc-20261230T1406Z.json"
        ))
        .unwrap();
        if url.contains("SERVICE=WCS") {
            return Ok(data["wcs"].as_str().unwrap().as_bytes().to_vec());
        }
        assert!(url.contains("REQUEST=GetFeatureInfo"));
        let layers = [
            "RADAR_1KM_RRAI",
            "RADAR_1KM_RSNO",
            "Radar_1km_SfcPrecipType",
            "RADAR_COVERAGE_RRAI",
            "Radar-Coverage_SfcPrecipType",
            "RADAR_COVERAGE_RSNO",
        ];
        let bbox = url
            .split("&BBOX=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let coords: Vec<f64> = bbox.split(',').map(|v| v.parse().unwrap()).collect();
        let (lon, lat) = match self.0 {
            "Toronto" => (-79.38, 43.65),
            "Yellowknife" => (-114.37, 62.45),
            "Halifax" => (-63.57, 44.65),
            "Quebec" => (-71.21, 46.81),
            _ => unreachable!(),
        };
        assert!(((coords[0] + coords[2]) / 2. - lon).abs() < 1e-6);
        assert!(((coords[1] + coords[3]) / 2. - lat).abs() < 1e-6);
        assert!(url.contains("&CRS=CRS:84&") && url.contains("&WIDTH=11&HEIGHT=11&I=5&J=5&"));
        let i = layers
            .iter()
            .position(|layer| url.contains(&format!("&LAYERS={layer}&QUERY_LAYERS={layer}&")))
            .unwrap();
        Ok(data[self.0][i].as_str().unwrap().as_bytes().to_vec())
    }
}

#[test]
fn canadian_point_replay() {
    let clock = Clock::Archived("2026-12-30T14:06:00Z".parse().unwrap());
    for (name, lat, lon, expected) in [
        ("Toronto", 43.65, -79.38, "No precipitation detected here"),
        ("Yellowknife", 62.45, -114.37, "No radar coverage"),
        ("Halifax", 44.65, -63.57, "8.7 millimeters per hour"),
        ("Quebec", 46.81, -71.21, "0.3 centimeters of snow per hour"),
    ] {
        let mut place = aw_core::Location::new(name, lat, lon);
        place.country_code = Some("CA".into());
        place.timezone = Some(
            match name {
                "Halifax" => "America/Halifax",
                "Yellowknife" => "America/Edmonton",
                _ => "America/Toronto",
            }
            .into(),
        );
        let snapshot = super::super::local_radar::load(
            &Capture(name),
            &place,
            clock,
            &ScanCache::default(),
            &AtomicBool::new(false),
        );
        let (_, radar, _) = snapshot.broadcast(&place, false, clock);
        assert!(
            radar.contains(expected) && radar.contains("not live"),
            "{name}: {radar}"
        );
        assert!(
            !radar.contains("heaviest") && !radar.contains("within"),
            "{radar}"
        );
        assert_eq!(
            radar.contains(
                "Radar information about nearby precipitation and its movement is unavailable."
            ),
            name == "Toronto",
            "{name}: {radar}"
        );
        assert_eq!(
            radar.contains("No precipitation detected here"),
            name == "Toronto"
        );
        let report = Report {
            forecast: format!("{name}. Archived radar replay."),
            radar: Some(radar),
            commentary: None,
        };
        let text = report.text();
        assert!(text.find(expected).unwrap() < text.find(CLOSING).unwrap());
        assert!(text.ends_with(CLOSING));
        println!("{text}");
    }
}
