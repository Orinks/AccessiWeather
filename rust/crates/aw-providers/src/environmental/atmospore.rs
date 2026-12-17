//! Global and U.S. pollen forecasts from the Atmospore API
//! (<https://atmospore.com/api-docs>).
//!
//! The API key travels in the `x-api-key` header and is never logged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aw_core::model::{Location, Timestamp};
use aw_core::py;
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::airnow::error_kind;
use super::pollen_category;
use crate::http::{build_url, HttpClient, HttpError};

pub const ENDPOINT: &str = "https://pollenapi.com/v1/pollen";
/// Free plan allows 100 calls/day and daily data updates once per day; reuse answers for an hour.
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
/// Washington, DC: reliably inside Atmospore coverage for key validation.
pub const VALIDATION_COORDINATES: (f64, f64) = (38.8977, -77.0365);

/// Normalized daily pollen reading from Atmospore (grains/m³).
#[derive(Debug, Clone, PartialEq)]
pub struct AtmosporeReading {
    pub index: f64,
    pub category: String,
    pub tree_index: Option<f64>,
    pub grass_index: Option<f64>,
    pub weed_index: Option<f64>,
    pub primary_allergen: Option<String>,
    pub generated_at: Option<Timestamp>,
}

/// Map Atmospore's lowercase risk level (`"none"`, `"low"`, `"moderate"`,
/// `"high"`, `"very_high"`, `"extreme"`) to the app's canonical labels.
pub fn normalize_risk(risk: &str) -> Option<&'static str> {
    Some(match risk.trim().to_ascii_lowercase().as_str() {
        "none" => "None",
        "very_low" | "very low" => "Very Low",
        "low" => "Low",
        "moderate" => "Moderate",
        "high" => "High",
        "very_high" | "very high" => "Very High",
        "extreme" => "Extreme",
        _ => return None,
    })
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Parse the first day of an Atmospore `/v1/pollen` JSON payload.
pub fn parse_forecast(payload: &Value) -> Option<AtmosporeReading> {
    let day = payload.get("data")?.as_array()?.first()?;
    let species = day.get("species")?.as_object()?;

    let mut tree_index = species
        .get("tree_tot")
        .and_then(|v| py::as_float(v.get("value")))
        .filter(|v| v.is_finite() && *v >= 0.0);
    let mut grass_index = species
        .get("grass_tot")
        .and_then(|v| py::as_float(v.get("value")))
        .filter(|v| v.is_finite() && *v >= 0.0);
    let mut weed_index = species
        .get("weed_tot")
        .and_then(|v| py::as_float(v.get("value")))
        .filter(|v| v.is_finite() && *v >= 0.0);

    // If individual species are returned instead of `*_tot`, aggregate by category.
    let mut tree_sum: Option<f64> = None;
    let mut grass_sum: Option<f64> = None;
    let mut weed_sum: Option<f64> = None;
    let mut best_species: Option<(f64, String)> = None;

    for (code, entry) in species {
        if matches!(code.as_str(), "tree_tot" | "grass_tot" | "weed_tot") {
            continue;
        }
        let Some(value) = py::as_float(entry.get("value")).filter(|v| v.is_finite() && *v >= 0.0)
        else {
            continue;
        };
        match non_empty_str(entry.get("category"))
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("tree") => *tree_sum.get_or_insert(0.0) += value,
            Some("grass") => *grass_sum.get_or_insert(0.0) += value,
            Some("weed") => *weed_sum.get_or_insert(0.0) += value,
            _ => continue,
        }
        if value > 0.0 {
            if let Some(name) = non_empty_str(entry.get("display_name")) {
                if best_species.as_ref().is_none_or(|(v, _)| value > *v) {
                    best_species = Some((value, name.to_string()));
                }
            }
        }
    }

    tree_index = tree_index.or(tree_sum);
    grass_index = grass_index.or(grass_sum);
    weed_index = weed_index.or(weed_sum);

    let mut best_value = -1.0_f64;
    let mut best_group: Option<&'static str> = None;
    for (label, value) in [
        ("Tree", tree_index),
        ("Grass", grass_index),
        ("Weed", weed_index),
    ] {
        let Some(v) = value else {
            continue;
        };
        if v > best_value {
            best_value = v;
            best_group = Some(label);
        }
    }

    if best_value < 0.0 {
        return None;
    }

    let category = non_empty_str(day.get("overall_risk"))
        .and_then(normalize_risk)
        .unwrap_or_else(|| pollen_category(best_value))
        .to_string();

    let primary_allergen = best_species.map(|(_, name)| name).or_else(|| {
        (best_value > 0.0)
            .then_some(best_group)
            .flatten()
            .map(str::to_string)
    });

    let generated_at = payload
        .get("meta")
        .and_then(|m| non_empty_str(m.get("generated_at")))
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok());

    Some(AtmosporeReading {
        index: best_value,
        category,
        tree_index,
        grass_index,
        weed_index,
        primary_allergen,
        generated_at,
    })
}

pub struct AtmosporeClient {
    http: Arc<dyn HttpClient>,
    api_key: String,
    pub user_agent: String,
    ttl: Duration,
    cache: Mutex<HashMap<String, (Instant, Option<AtmosporeReading>)>>,
}

impl AtmosporeClient {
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

    fn cache_key(lat: f64, lon: f64, date: &str) -> String {
        format!("{lat:.3},{lon:.3},{date}")
    }

    fn get(&self, url: &str) -> Result<Value, HttpError> {
        self.http.get_json_with_headers(
            url,
            &[
                ("User-Agent", &self.user_agent),
                ("Accept", "application/json"),
                ("x-api-key", &self.api_key),
            ],
        )
    }

    fn lookup_url(lat: f64, lon: f64, date: &str) -> String {
        build_url(
            ENDPOINT,
            &[
                ("lon", py::float_repr(lon)),
                ("lat", py::float_repr(lat)),
                ("dt", date.to_string()),
                ("forecast_days", "1".into()),
                ("species", "tree_tot,grass_tot,weed_tot".into()),
            ],
        )
    }

    /// Fetch today's pollen reading for `location`. Returns `Ok(None)` when no
    /// key is configured or the response holds no usable pollen data.
    pub fn fetch(
        &self,
        location: &Location,
        now: Timestamp,
    ) -> Result<Option<AtmosporeReading>, HttpError> {
        if self.api_key.is_empty() {
            return Ok(None);
        }
        let date = now.with_timezone(&Utc).format("%Y-%m-%d").to_string();
        let key = Self::cache_key(location.latitude, location.longitude, &date);
        if let Some((at, reading)) = self.cache.lock().unwrap().get(&key) {
            if at.elapsed() < self.ttl {
                return Ok(reading.clone());
            }
        }
        let url = Self::lookup_url(location.latitude, location.longitude, &date);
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
        let date = Utc::now().format("%Y-%m-%d").to_string();
        let url = Self::lookup_url(lat, lon, &date);
        match self.get(&url) {
            Ok(Value::Object(o)) if o.get("data").is_some_and(Value::is_array) => (true, None),
            Ok(_) | Err(HttpError::Json { .. }) => {
                (false, Some("Unexpected response from Atmospore".into()))
            }
            Err(e) => match e.status() {
                Some(401 | 403) => (false, Some("Invalid API key".into())),
                Some(429) => (
                    false,
                    Some("Daily quota exceeded, but key appears valid".into()),
                ),
                Some(status) => (false, Some(format!("Atmospore returned HTTP {status}"))),
                None => (
                    false,
                    Some(format!("Could not reach Atmospore ({})", error_kind(&e))),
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

    fn now() -> Timestamp {
        DateTime::parse_from_rfc3339("2026-04-15T14:00:00-04:00").unwrap()
    }

    fn sample_totals_payload() -> Value {
        json!({
            "meta": {
                "location": {"lat": 38.8977, "lon": -77.0365},
                "units": "grains/m³",
                "generated_at": "2026-04-15T07:11:00Z"
            },
            "data": [{
                "date": "2026-04-15",
                "overall_risk": "high",
                "species": {
                    "tree_tot": {"value": 85.4, "risk_level": "high", "display_name": "Tree Pollen (Total)", "category": "tree"},
                    "grass_tot": {"value": 12.0, "risk_level": "low", "display_name": "Grass Pollen (Total)", "category": "grass"},
                    "weed_tot": {"value": 0.0, "risk_level": "none", "display_name": "Weed Pollen (Total)", "category": "weed"}
                }
            }]
        })
    }

    #[test]
    fn parses_totals_and_overall_risk() {
        let reading = parse_forecast(&sample_totals_payload()).unwrap();
        assert_eq!(reading.index, 85.4);
        assert_eq!(reading.category, "High");
        assert_eq!(reading.tree_index, Some(85.4));
        assert_eq!(reading.grass_index, Some(12.0));
        assert_eq!(reading.weed_index, Some(0.0));
        assert_eq!(reading.primary_allergen.as_deref(), Some("Tree"));
        assert!(reading.generated_at.is_some());
    }

    #[test]
    fn aggregates_individual_species_when_totals_absent() {
        let payload = json!({
            "data": [{
                "date": "2026-04-15",
                "overall_risk": "very_high",
                "species": {
                    "birch": {"value": 40.0, "display_name": "Birch", "category": "tree"},
                    "oak": {"value": 90.0, "display_name": "Oak", "category": "tree"},
                    "timothy": {"value": 5.0, "display_name": "Timothy Grass", "category": "grass"}
                }
            }]
        });
        let reading = parse_forecast(&payload).unwrap();
        assert_eq!(reading.tree_index, Some(130.0));
        assert_eq!(reading.grass_index, Some(5.0));
        assert_eq!(reading.weed_index, None);
        assert_eq!(reading.index, 130.0);
        assert_eq!(reading.category, "Very High");
        assert_eq!(reading.primary_allergen.as_deref(), Some("Oak"));
    }

    #[test]
    fn sends_header_and_caches_results() {
        let http = Arc::new(FixtureClient::new().with(ENDPOINT, sample_totals_payload()));
        let client = AtmosporeClient::new(http.clone(), "ak_test", "AccessiWeather/2.0");
        let dc = Location::new("DC", 38.8977, -77.0365).with_country("US");
        let first = client.fetch(&dc, now()).unwrap().unwrap();
        let second = client.fetch(&dc, now()).unwrap().unwrap();
        assert_eq!(first, second);
        assert_eq!(http.request_log().len(), 1);
        assert!(http.request_log()[0].contains("dt=2026-04-15"));
        assert!(http.header_log()[0].contains(&("x-api-key".into(), "ak_test".into())));
    }

    #[test]
    fn formats_request_date_in_utc() {
        let http = Arc::new(FixtureClient::new().with(ENDPOINT, sample_totals_payload()));
        let client = AtmosporeClient::new(http.clone(), "ak_test", "AccessiWeather/2.0");
        let dc = Location::new("DC", 38.8977, -77.0365).with_country("US");
        let late_local = DateTime::parse_from_rfc3339("2026-04-15T22:00:00-05:00").unwrap();
        let _ = client.fetch(&dc, late_local).unwrap();
        assert!(http.request_log()[0].contains("dt=2026-04-16"));
    }

    #[test]
    fn validates_key_statuses() {
        let ok_http = Arc::new(FixtureClient::new().with(ENDPOINT, sample_totals_payload()));
        assert_eq!(
            AtmosporeClient::new(ok_http, "ak_1", "UA").validate_api_key(),
            (true, None)
        );
        let bad_http = Arc::new(FixtureClient::new().with_status(ENDPOINT, 403));
        assert_eq!(
            AtmosporeClient::new(bad_http, "ak_1", "UA").validate_api_key(),
            (false, Some("Invalid API key".into()))
        );
        let quota_http = Arc::new(FixtureClient::new().with_status(ENDPOINT, 429));
        let (ok, err) = AtmosporeClient::new(quota_http, "ak_1", "UA").validate_api_key();
        assert!(!ok);
        assert!(err.unwrap().contains("quota"));
    }
}
