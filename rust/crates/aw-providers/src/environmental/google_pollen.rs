//! Daily pollen forecasts from the Google Maps Platform Pollen API
//! (<https://developers.google.com/maps/documentation/pollen>).
//!
//! The API key travels in the `X-Goog-Api-Key` header and is never logged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aw_core::model::Location;
use aw_core::py;
use serde_json::Value;

use super::airnow::error_kind;
use crate::http::{build_url, HttpClient, HttpError};

pub const ENDPOINT: &str = "https://pollen.googleapis.com/v1/forecast:lookup";
/// Daily pollen changes slowly; reuse answers to protect the user's monthly quota.
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
/// Washington, DC: reliably inside Google Pollen API coverage for key validation.
pub const VALIDATION_COORDINATES: (f64, f64) = (38.8977, -77.0365);

/// Normalized daily pollen reading from Google Pollen API (Universal Pollen Index 0-5).
#[derive(Debug, Clone, PartialEq)]
pub struct GooglePollenReading {
    pub index: f64,
    pub category: String,
    pub tree_index: Option<f64>,
    pub grass_index: Option<f64>,
    pub weed_index: Option<f64>,
    pub primary_allergen: Option<String>,
}

/// Google Universal Pollen Index (UPI 0-5) category name.
pub fn upi_category(value: f64) -> &'static str {
    if value <= 0.0 {
        "None"
    } else if value <= 1.0 {
        "Very Low"
    } else if value <= 2.0 {
        "Low"
    } else if value <= 3.0 {
        "Moderate"
    } else if value <= 4.0 {
        "High"
    } else {
        "Very High"
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_index_info(item: &Value) -> Option<(f64, String)> {
    let info = item.get("indexInfo").and_then(Value::as_object)?;
    let value = py::as_float(info.get("value")).filter(|v| v.is_finite() && *v >= 0.0)?;
    let category = non_empty_str(info.get("category"))
        .map(str::to_string)
        .unwrap_or_else(|| upi_category(value).to_string());
    Some((value, category))
}

/// Parse the first day of a `forecast:lookup` JSON payload.
pub fn parse_forecast(payload: &Value) -> Option<GooglePollenReading> {
    let day = payload.get("dailyInfo")?.as_array()?.first()?;
    let types = day.get("pollenTypeInfo")?.as_array()?;

    let mut tree_index = None;
    let mut grass_index = None;
    let mut weed_index = None;

    let mut best_value = -1.0_f64;
    let mut best_category: Option<String> = None;
    let mut best_type_name: Option<String> = None;

    for item in types {
        let Some(code) = non_empty_str(item.get("code")) else {
            continue;
        };
        let (value, category) = match parse_index_info(item) {
            Some(pair) => pair,
            // Google omits `indexInfo` when a pollen type is out of season.
            None if item.get("inSeason").and_then(Value::as_bool) == Some(false) => {
                (0.0, "None".to_string())
            }
            None => continue,
        };
        let label = match code.to_ascii_uppercase().as_str() {
            "TREE" => {
                tree_index = Some(value);
                "Tree"
            }
            "GRASS" => {
                grass_index = Some(value);
                "Grass"
            }
            "WEED" => {
                weed_index = Some(value);
                "Weed"
            }
            _ => continue,
        };
        if value > best_value {
            best_value = value;
            best_category = Some(category);
            best_type_name = Some(
                non_empty_str(item.get("displayName"))
                    .unwrap_or(label)
                    .to_string(),
            );
        }
    }

    if best_value < 0.0 {
        return None;
    }

    // Prefer the highest in-season plant name when available (e.g. "Oak").
    let mut best_plant: Option<(f64, String)> = None;
    if let Some(plants) = day.get("plantInfo").and_then(Value::as_array) {
        for plant in plants {
            if plant.get("inSeason").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let Some((value, _)) = parse_index_info(plant) else {
                continue;
            };
            if value <= 0.0 {
                continue;
            }
            let Some(name) = non_empty_str(plant.get("displayName")) else {
                continue;
            };
            if best_plant.as_ref().is_none_or(|(v, _)| value > *v) {
                best_plant = Some((value, name.to_string()));
            }
        }
    }

    let primary_allergen = best_plant
        .map(|(_, name)| name)
        .or_else(|| (best_value > 0.0).then_some(best_type_name).flatten());

    Some(GooglePollenReading {
        index: best_value,
        category: best_category.unwrap_or_else(|| upi_category(best_value).to_string()),
        tree_index,
        grass_index,
        weed_index,
        primary_allergen,
    })
}

pub struct GooglePollenClient {
    http: Arc<dyn HttpClient>,
    api_key: String,
    pub user_agent: String,
    ttl: Duration,
    cache: Mutex<HashMap<String, (Instant, Option<GooglePollenReading>)>>,
}

impl GooglePollenClient {
    pub fn new(http: Arc<dyn HttpClient>, api_key: &str, user_agent: &str) -> Self {
        Self {
            http,
            api_key: api_key.trim().to_string(),
            user_agent: user_agent.to_string(),
            ttl: DEFAULT_CACHE_TTL,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    fn cache_key(lat: f64, lon: f64) -> String {
        format!("{lat:.3},{lon:.3}")
    }

    fn get(&self, url: &str) -> Result<Value, HttpError> {
        self.http.get_json_with_headers(
            url,
            &[
                ("User-Agent", &self.user_agent),
                ("Accept", "application/json"),
                ("X-Goog-Api-Key", &self.api_key),
            ],
        )
    }

    fn lookup_url(lat: f64, lon: f64) -> String {
        build_url(
            ENDPOINT,
            &[
                ("location.latitude", py::float_repr(lat)),
                ("location.longitude", py::float_repr(lon)),
                ("days", "1".into()),
                ("plantsDescription", "false".into()),
                ("languageCode", "en".into()),
            ],
        )
    }

    /// Fetch today's pollen reading for `location`. Returns `Ok(None)` when no
    /// key is configured or the response holds no usable pollen data.
    pub fn fetch(&self, location: &Location) -> Result<Option<GooglePollenReading>, HttpError> {
        if self.api_key.is_empty() {
            return Ok(None);
        }
        let key = Self::cache_key(location.latitude, location.longitude);
        if let Some((at, reading)) = self.cache.lock().unwrap().get(&key) {
            if at.elapsed() < self.ttl {
                return Ok(reading.clone());
            }
        }
        let url = Self::lookup_url(location.latitude, location.longitude);
        let payload = self.get(&url)?;
        let reading = parse_forecast(&payload);
        self.cache
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), reading.clone()));
        Ok(reading)
    }

    /// Check the key against the live API: `(true, None)` or `(false, reason)`.
    pub fn validate_api_key(&self) -> (bool, Option<String>) {
        if self.api_key.is_empty() {
            return (false, Some("No API key provided".into()));
        }
        let (lat, lon) = VALIDATION_COORDINATES;
        let url = Self::lookup_url(lat, lon);
        match self.get(&url) {
            Ok(Value::Object(o)) if o.get("dailyInfo").is_some_and(Value::is_array) => (true, None),
            Ok(_) | Err(HttpError::Json { .. }) => {
                (false, Some("Unexpected response from Google Pollen".into()))
            }
            Err(e) => match e.status() {
                Some(400 | 401) => (false, Some("Invalid API key".into())),
                Some(403) => (
                    false,
                    Some(
                        "Invalid API key, or the Pollen API / billing is not enabled on this Google Cloud project"
                            .into(),
                    ),
                ),
                Some(429) => (
                    false,
                    Some("Rate limit exceeded, but key appears valid".into()),
                ),
                Some(status) => (false, Some(format!("Google Pollen returned HTTP {status}"))),
                None => (
                    false,
                    Some(format!("Could not reach Google Pollen ({})", error_kind(&e))),
                ),
            },
        }
    }

    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FixtureClient;
    use serde_json::json;

    fn sample_payload() -> Value {
        json!({
            "regionCode": "US",
            "dailyInfo": [{
                "date": {"year": 2026, "month": 4, "day": 15},
                "pollenTypeInfo": [
                    {
                        "code": "GRASS",
                        "displayName": "Grass",
                        "inSeason": true,
                        "indexInfo": {"code": "UPI", "value": 2, "category": "Low"}
                    },
                    {
                        "code": "TREE",
                        "displayName": "Tree",
                        "inSeason": true,
                        "indexInfo": {"code": "UPI", "value": 4, "category": "High"}
                    },
                    {
                        "code": "WEED",
                        "displayName": "Weed",
                        "inSeason": false
                    }
                ],
                "plantInfo": [
                    {
                        "code": "BIRCH",
                        "displayName": "Birch",
                        "inSeason": true,
                        "indexInfo": {"code": "UPI", "value": 2, "category": "Low"}
                    },
                    {
                        "code": "OAK",
                        "displayName": "Oak",
                        "inSeason": true,
                        "indexInfo": {"code": "UPI", "value": 4, "category": "High"}
                    }
                ]
            }]
        })
    }

    #[test]
    fn parses_types_out_of_season_and_primary_plant() {
        let reading = parse_forecast(&sample_payload()).unwrap();
        assert_eq!(reading.index, 4.0);
        assert_eq!(reading.category, "High");
        assert_eq!(reading.tree_index, Some(4.0));
        assert_eq!(reading.grass_index, Some(2.0));
        assert_eq!(reading.weed_index, Some(0.0));
        assert_eq!(reading.primary_allergen.as_deref(), Some("Oak"));
    }

    #[test]
    fn falls_back_to_type_name_when_no_plants_reported() {
        let payload = json!({
            "regionCode": "US",
            "dailyInfo": [{
                "pollenTypeInfo": [
                    {"code": "GRASS", "displayName": "Grass", "inSeason": true,
                     "indexInfo": {"value": 3, "category": "Moderate"}},
                    {"code": "TREE", "displayName": "Tree", "inSeason": false}
                ]
            }]
        });
        let reading = parse_forecast(&payload).unwrap();
        assert_eq!(reading.index, 3.0);
        assert_eq!(reading.category, "Moderate");
        assert_eq!(reading.primary_allergen.as_deref(), Some("Grass"));
    }

    #[test]
    fn skips_out_of_season_plants_for_primary_allergen() {
        let payload = json!({
            "regionCode": "US",
            "dailyInfo": [{
                "pollenTypeInfo": [
                    {"code": "TREE", "displayName": "Tree", "inSeason": true,
                     "indexInfo": {"value": 3, "category": "Moderate"}}
                ],
                "plantInfo": [
                    {"code": "MAPLE", "displayName": "Maple", "inSeason": false,
                     "indexInfo": {"value": 5, "category": "Very High"}},
                    {"code": "OAK", "displayName": "Oak", "inSeason": true,
                     "indexInfo": {"value": 3, "category": "Moderate"}}
                ]
            }]
        });
        let reading = parse_forecast(&payload).unwrap();
        assert_eq!(reading.primary_allergen.as_deref(), Some("Oak"));
    }

    #[test]
    fn sends_header_and_caches_results() {
        let http = Arc::new(FixtureClient::new().with(ENDPOINT, sample_payload()));
        let client = GooglePollenClient::new(http.clone(), "gkey-123", "AccessiWeather/2.0");
        let dc = Location::new("DC", 38.8977, -77.0365).with_country("US");
        let first = client.fetch(&dc).unwrap().unwrap();
        let second = client.fetch(&dc).unwrap().unwrap();
        assert_eq!(first, second);
        assert_eq!(http.request_log().len(), 1);
        assert!(!http.request_log()[0].contains("gkey-123"));
        assert!(http.header_log()[0].contains(&("X-Goog-Api-Key".into(), "gkey-123".into())));
    }

    #[test]
    fn validates_key_statuses() {
        let ok_http = Arc::new(FixtureClient::new().with(ENDPOINT, sample_payload()));
        assert_eq!(
            GooglePollenClient::new(ok_http, "k", "UA").validate_api_key(),
            (true, None)
        );
        let bad_http = Arc::new(FixtureClient::new().with_status(ENDPOINT, 403));
        let (ok, err) = GooglePollenClient::new(bad_http, "k", "UA").validate_api_key();
        assert!(!ok);
        assert!(err.unwrap().contains("billing"));
        assert_eq!(
            GooglePollenClient::new(Arc::new(FixtureClient::new()), "", "UA").validate_api_key(),
            (false, Some("No API key provided".into()))
        );
    }
}
