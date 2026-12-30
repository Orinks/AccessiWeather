//! Data Source: Environment and Climate Change Canada. GeoMet GetFeatureInfo,
//! 2026-12-30 14:06 UTC, 11x11 CRS:84 window +/-0.05 degrees, center pixel.
//! Regional fixtures add 41x41 SfcPrecipType_Dis and BlueFill GetMap responses
//! from the same scan. East is an unnamed point east of Halifax. Its type
//! query returned a remote feature, although both local rates were zero.
//! WCS returned an HTTP 200 OGC exception. No network or playback in this test.
use super::*;
use aw_providers::http::{HttpClient, HttpError};
use aw_providers::radar::shared::{Clock, ScanCache};

struct Capture(&'static str, bool);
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
        if url.contains("REQUEST=GetMap") {
            if !self.1 {
                return Err(HttpError::MissingFixture(url.into()));
            }
            assert!(
                url.contains("&CRS=CRS:84&")
                    && url.contains("&WIDTH=41&HEIGHT=41&FORMAT=image/png&TRANSPARENT=TRUE")
            );
            let bbox = match self.0 {
                "Halifax" => "-63.829343,44.465500,-63.310657,44.834500",
                "Quebec" => "-71.479571,46.625500,-70.940429,46.994500",
                "Toronto" => "-79.634986,43.465500,-79.125014,43.834500",
                "Yellowknife" => "-114.768900,62.265500,-113.971100,62.634500",
                "East" => "-63.489746,44.555500,-62.970254,44.924500",
                _ => unreachable!(),
            };
            assert!(url.contains(&format!("&BBOX={bbox}&")));
            let id = if url.contains("&LAYERS=Radar_1km_SfcPrecipType&STYLES=SfcPrecipType_Dis&") {
                2
            } else {
                assert!(url.contains(
                    "&LAYERS=Radar-Coverage_SfcPrecipType&STYLES=Radar-Coverage_BlueFill&"
                ));
                4
            };
            let site = if self.0 == "Halifax" {
                "HalifaxGrid"
            } else {
                self.0
            };
            let file = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../testdata/eccc-region/{site}{id}.png"));
            return Ok(std::fs::read(file).unwrap());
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
            "East" => (-63.23, 44.74),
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
        if self.0 == "East" {
            let values: Vec<String> =
                serde_json::from_str(include_str!("../../../../testdata/eccc-region/east.json"))
                    .unwrap();
            return Ok(values[i].as_bytes().to_vec());
        }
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
            &Capture(name, false),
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

#[test]
fn canadian_regional_replay() {
    let clock = Clock::Archived("2026-12-30T14:06:00Z".parse().unwrap());
    for (name, lat, lon, expected) in [
        (
            "Toronto",
            43.65,
            -79.38,
            "Blank pixels do not confirm dry conditions",
        ),
        ("Yellowknife", 62.45, -114.37, "No radar coverage"),
        ("Halifax", 44.65, -63.57, "8.7 millimeters per hour"),
        ("Quebec", 46.81, -71.21, "0.3 centimeters of snow per hour"),
        ("East", 44.74, -63.23, "about 12 kilometers west-northwest"),
    ] {
        let mut place = aw_core::Location::new(name, lat, lon);
        place.country_code = Some("CA".into());
        place.timezone = Some(
            match name {
                "Halifax" | "East" => "America/Halifax",
                "Yellowknife" => "America/Edmonton",
                _ => "America/Toronto",
            }
            .into(),
        );
        let snap = super::super::local_radar::load(
            &Capture(name, true),
            &place,
            clock,
            &ScanCache::default(),
            &AtomicBool::new(false),
        );
        let (_, radar, _) = snap.broadcast(&place, false, clock);
        println!("{name}. {radar}");
        assert!(
            radar.contains(expected) && radar.contains("not live"),
            "{radar}"
        );
        assert!(!radar.contains("heaviest") && !radar.contains("Selected location only"));
        if name != "Yellowknife" {
            assert!(radar.contains("20 kilometers") && radar.contains("Movement is unknown"));
        }
        if name == "East" {
            assert!(radar.contains("No precipitation detected at the selected location"));
            assert!(radar.contains("120 square kilometers") && radar.contains("map edge"));
            assert!(!radar.contains("per hour"));
        }
    }
}
