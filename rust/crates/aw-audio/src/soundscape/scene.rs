//! Map a live observation to independent sound layers. Forecasts, weather
//! alerts, severe risk and lying snow are deliberately absent from this API.

use aw_core::model::{CurrentConditions, WindDirection};
use chrono::{DateTime, Duration, Utc};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Layers {
    pub day: f32,
    pub night: f32,
    pub wind: f32,
    pub rain: f32,
    pub snow: f32,
    pub ice: f32,
    pub thunder: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scene {
    pub(super) layers: Layers,
    /// Degrees clockwise from north, the bearing the wind comes *from*.
    pub(super) wind_from: Option<f32>,
}

fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v > 0.0)
}

const POINTS: [&str; 16] = [
    "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW",
    "NNW",
];

fn bearing(direction: &WindDirection) -> Option<f32> {
    match direction {
        WindDirection::Degrees(d) if (0.0..=360.0).contains(d) => Some(*d as f32 % 360.0),
        WindDirection::Degrees(_) => None,
        WindDirection::Text(s) => POINTS
            .iter()
            .position(|p| p.eq_ignore_ascii_case(s.trim()))
            .map(|i| i as f32 * 22.5),
    }
}

fn daylight(c: &CurrentConditions, now: DateTime<Utc>) -> Option<bool> {
    let (rise, set) = (c.sunrise_time?, c.sunset_time?);
    let local = now.with_timezone(rise.offset());
    if rise >= set
        || rise.date_naive() != local.date_naive()
        || set.with_timezone(rise.offset()).date_naive() != local.date_naive()
    {
        return None;
    }
    Some(local >= rise && local < set)
}

impl Scene {
    /// Receives only a successful live fetch from WeatherClient::current_snapshot.
    /// The model has no universal station timestamp. Limit the lifetime of the
    /// fetch as well, including when automatic refresh is turned down.
    pub fn from_current(
        c: &CurrentConditions,
        fetched: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        if !(Duration::zero()..Duration::minutes(30)).contains(&(now - fetched)) {
            return None;
        }
        let mut layers = Layers::default();
        let mut wind_from = None;
        let mph = c
            .wind_speed_mph
            .or_else(|| c.wind_speed_kph.map(|v| v / 1.609344));
        if let Some(speed) = positive(mph) {
            layers.wind = (speed / 38.0).min(1.0).sqrt() as f32;
            wind_from = c.wind_direction.as_ref().and_then(bearing);
        }

        let description = c
            .condition
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let words: Vec<_> = description
            .split(|ch: char| !ch.is_ascii_alphabetic())
            .filter(|word| !word.is_empty())
            .collect();
        let has = |tokens: &[&str]| words.iter().any(|word| tokens.contains(word));
        // Use positive present-tense reports, never a "chance of", "nearby",
        // past weather, risk or warning. Treat unknown vocabulary conservatively.
        const OBSERVATION_WORDS: &[&str] = &[
            "a",
            "and",
            "with",
            "in",
            "the",
            "at",
            "station",
            "mixed",
            "mix",
            "of",
            "very",
            "light",
            "slight",
            "moderate",
            "dense",
            "heavy",
            "violent",
            "rain",
            "drizzle",
            "shower",
            "showers",
            "snow",
            "grains",
            "fall",
            "snowfall",
            "flurries",
            "freezing",
            "sleet",
            "ice",
            "pellets",
            "hail",
            "thunder",
            "thunderstorm",
            "thunderstorms",
            "thundersnow",
            "fog",
            "mist",
            "haze",
            "windy",
            "breezy",
            "overcast",
            "cloudy",
            "partly",
            "mostly",
            "mainly",
            "clear",
            "sky",
            "sunny",
            "fair",
        ];
        let observed = words.iter().all(|w| OBSERVATION_WORDS.contains(w));
        let amount = positive(
            c.precipitation_mm
                .or_else(|| c.precipitation_in.map(|v| v * 25.4)),
        );
        let snow_rate = positive(c.snowfall_rate_in);
        let reported_type = |kind: &str| {
            amount.is_some()
                && c.precipitation_type
                    .iter()
                    .flatten()
                    .any(|t| t.trim().eq_ignore_ascii_case(kind))
        };
        let frozen = observed
            && (has(&["sleet", "hail"])
                || description.contains("ice pellets")
                || (has(&["freezing"]) && has(&["rain", "drizzle"])));
        let snow = snow_rate.is_some()
            || reported_type("snow")
            || (observed && has(&["snow", "snowfall", "flurries", "thundersnow"]));
        let rain = (reported_type("rain") || (observed && has(&["rain", "drizzle"])))
            && !(observed && has(&["freezing"]));
        let light = observed && has(&["slight", "light", "drizzle", "flurries"]);
        let heavy = observed && has(&["heavy", "violent", "dense"]);
        // Amounts are provider-dependent current accumulations. Map to a
        // bounded relative texture, never present these as a measured rate.
        let strength = |amount: Option<f64>, full: f64| {
            if heavy {
                1.0
            } else if light {
                0.28
            } else {
                amount.map_or(0.58, |v| (0.18 + 0.82 * (v / full).min(1.0).sqrt()) as f32)
            }
        };
        if rain {
            layers.rain = strength(amount, 9.0);
        }
        if snow {
            layers.snow = strength(snow_rate, 1.2);
        }
        if frozen || reported_type("sleet") || reported_type("ice") || reported_type("hail") {
            layers.ice = strength(amount, 7.0);
        }
        if observed && has(&["thunder", "thunderstorm", "thunderstorms", "thundersnow"]) {
            layers.thunder = 1.0;
        }
        if observed
            && has(&["clear", "fair", "sunny", "cloudy", "overcast"])
            && layers.rain + layers.snow + layers.ice + layers.thunder == 0.0
        {
            match daylight(c, now) {
                Some(true) => layers.day = 1.0,
                Some(false) => layers.night = 1.0,
                None => {}
            }
        }
        (layers != Layers::default()).then_some(Self { layers, wind_from })
    }

    /// Accessible text equivalent of the active layers, not a new forecast.
    pub fn description(self) -> String {
        let l = self.layers;
        let wind = self.wind_from.map_or_else(
            || "wind".to_owned(),
            |degrees| {
                format!(
                    "wind from {}",
                    POINTS[(degrees / 22.5).round() as usize % POINTS.len()]
                )
            },
        );
        [
            (l.day, "day ambience"),
            (l.night, "night ambience"),
            (l.wind, wind.as_str()),
            (l.rain, "rain"),
            (l.snow, "snow"),
            (l.ice, "ice"),
            (l.thunder, "distant thunder"),
        ]
        .into_iter()
        .filter_map(|(value, name)| (value > 0.0).then_some(name))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 29, 15, 0, 0).unwrap()
    }

    fn scene(c: &CurrentConditions) -> Option<Scene> {
        Scene::from_current(c, now(), now())
    }

    fn weather(text: &str) -> CurrentConditions {
        CurrentConditions {
            condition: Some(text.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn no_weather_inferred_from_risk_depth_unknown_or_old_data() {
        for text in [
            "",
            "Unknown",
            "Partly cloudy",
            "Thunderstorm watch",
            "No rain",
            "Chance of thunderstorms",
            "Thunder in the vicinity",
            "Blowing snow",
            "Freezing fog",
            "Ice fog",
            "Rain tomorrow",
        ] {
            let mut c = weather(text);
            c.snow_depth_cm = Some(20.0);
            c.severe_weather_risk = Some(100);
            c.precipitation_mm = Some(9.0);
            c.wind_speed_mph = Some(f64::NAN);
            assert_eq!(scene(&c), None, "{text}");
        }
        let c = weather("Heavy rain");
        for age in [-1, 30, 180] {
            assert!(Scene::from_current(&c, now() - Duration::minutes(age), now()).is_none());
        }
    }

    #[test]
    fn day_night_use_location_offset_and_require_todays_pair() {
        let mut c = weather("Clear sky");
        c.sunrise_time = Some("2026-12-30T05:30:00+11:00".parse().unwrap());
        c.sunset_time = Some("2026-12-30T19:30:00+11:00".parse().unwrap());
        assert_eq!(scene(&c).unwrap().description(), "night ambience");
        let day = now() + Duration::hours(5);
        assert_eq!(
            Scene::from_current(&c, day, day).unwrap().description(),
            "day ambience"
        );
        let tomorrow = day + Duration::days(1);
        assert!(Scene::from_current(&c, tomorrow, tomorrow).is_none());
        c.sunset_time = None;
        assert!(scene(&c).is_none());
    }

    #[test]
    fn rain_snow_ice_and_thunder_are_independent() {
        let layers = |text| scene(&weather(text)).unwrap().layers;
        assert!(layers("Light drizzle").rain < layers("Moderate rain").rain);
        assert!(layers("Moderate rain").rain < layers("Heavy rain").rain);
        assert_eq!(layers("Freezing rain").rain, 0.0);
        assert!(layers("Ice pellets").ice > 0.0);
        assert!(layers("Heavy snow showers").snow > layers("Slight snow fall").snow);
        assert_eq!(layers("Thunderstorm").rain, 0.0);
        assert_eq!(layers("Thunderstorm with heavy hail").thunder, 1.0);
        assert_eq!(layers("Thunderstorm with heavy hail").ice, 1.0);
        assert_eq!(layers("Heavy rain").thunder, 0.0);
        let mut c = weather("Rain");
        c.precipitation_in = Some(0.01);
        let low = scene(&c).unwrap().layers.rain;
        c.precipitation_mm = Some(8.0);
        c.snowfall_rate_in = Some(0.5);
        let high = scene(&c).unwrap().layers;
        assert!(high.rain > low && high.snow > 0.0);
        let mut c = CurrentConditions {
            precipitation_type: Some(vec!["rain".into()]),
            ..Default::default()
        };
        assert!(scene(&c).is_none());
        c.precipitation_mm = Some(2.0);
        assert!(scene(&c).unwrap().layers.rain > 0.0);
    }

    #[test]
    fn wind_uses_explicit_units_and_never_guesses_direction() {
        let mut c = CurrentConditions {
            wind_speed_kph: Some(16.09344),
            wind_direction: Some("ene".into()),
            ..Default::default()
        };
        let east = scene(&c).unwrap();
        assert_eq!(east.wind_from, Some(67.5));
        c.wind_speed_mph = Some(28.0);
        c.wind_direction = Some(WindDirection::Degrees(270.0));
        let west = scene(&c).unwrap();
        assert_eq!(west.wind_from, Some(270.0));
        assert_eq!(west.description(), "wind from W");
        assert!(east.layers.wind < west.layers.wind);
        c.wind_direction = Some("variable".into());
        assert_eq!(scene(&c).unwrap().wind_from, None);
        c.wind_speed_mph = Some(0.0);
        assert!(scene(&c).is_none());
    }
}
