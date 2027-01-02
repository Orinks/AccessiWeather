use super::*;
pub(super) fn spoken_units(text: &str) -> String {
    // Use word boundaries so a unit such as mi cannot change "midnight".
    static UNITS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(-?\d+(?:\.\d+)?)\s*(%|(?:°F|°C|mph|km/h|kph|m/s|inHg|hPa|kPa|mi|km)\b)",
        )
        .unwrap()
    });
    UNITS
        .replace_all(text, |m: &regex::Captures<'_>| {
            let value = m[1].strip_suffix(".0").unwrap_or(&m[1]);
            let unit = match m[2].to_lowercase().as_str() {
                "°f" => "degrees Fahrenheit",
                "°c" => "degrees Celsius",
                "mph" => "miles per hour",
                "km/h" | "kph" => "kilometers per hour",
                "m/s" => "meters per second",
                "inhg" => "inches of mercury",
                "hpa" => "hectopascals",
                "kpa" => "kilopascals",
                "mi" => "miles",
                "km" => "kilometers",
                _ => "percent",
            };
            format!("{value} {unit}")
        })
        .into_owned()
}

pub(super) fn measurement(label: &str, value: &str) -> String {
    let value = spoken_units(value)
        .replace(" (feels like ", ", and it feels like ")
        .replace(" (", ", or ")
        .replace(')', "");
    match label {
        "Temperature" => format!("The temperature is {value}."),
        "Wind" if value == "Calm" => "Winds are calm.".into(),
        "Wind" => {
            if let Some((dir, speed)) = value.split_once(" at ") {
                let full = match dir {
                    "N" => "north",
                    "NNE" => "north-northeast",
                    "NE" => "northeast",
                    "ENE" => "east-northeast",
                    "E" => "east",
                    "ESE" => "east-southeast",
                    "SE" => "southeast",
                    "SSE" => "south-southeast",
                    "S" => "south",
                    "SSW" => "south-southwest",
                    "SW" => "southwest",
                    "WSW" => "west-southwest",
                    "W" => "west",
                    "WNW" => "west-northwest",
                    "NW" => "northwest",
                    "NNW" => "north-northwest",
                    _ => dir,
                };
                let direction = if matches!(full, "VRB" | "Variable") {
                    "variable".into()
                } else {
                    format!("from the {full}")
                };
                if speed == "N/A" {
                    format!("Winds are {direction}.")
                } else {
                    format!("Winds are {direction} at {speed}.")
                }
            } else {
                format!("Wind speed is {value}.")
            }
        }
        "Wind gusts" => format!("Winds are gusting to {value}."),
        "Humidity" => format!("Relative humidity is {value}."),
        "Pressure" => format!("Barometric pressure is {value}."),
        _ => format!("Visibility is {value}."),
    }
}
pub(super) fn period_temperature(value: &str) -> String {
    let value = spoken_units(value);
    if let Some((hi, lo)) = value.split_once(" / ") {
        format!("A high of {hi} and a low of {lo}.")
    } else {
        format!("{value}.")
    }
}

pub(super) fn script(
    data: &WeatherData,
    settings: &AppSettings,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    bulletin(data, settings, now).text()
}
pub(super) fn bulletin(
    data: &WeatherData,
    settings: &AppSettings,
    now: chrono::DateTime<chrono::Utc>,
) -> Bulletin {
    let mut parts = Bulletin::default();
    let time = aw_providers::radar::local_time(now, &data.location, settings.time_format_12hour);
    parts.put(
        Slot::Opening,
        vec![format!("{}. {time}.", data.location.name)],
        None,
    );
    if data.current.is_none() && data.forecast.is_none() {
        parts.put(
            Slot::Observations,
            vec!["Local conditions and forecast are unavailable. Waiting for an update.".into()],
            None,
        );
    }
    let mut lines = Vec::new();
    let mut alert_end = None;
    if data.stale {
        lines.push("This is a saved report. Conditions may have changed.".into());
    }
    parts.put(Slot::Status, std::mem::take(&mut lines), None);
    if let Some(alerts) = &data.alerts {
        let mut active = alerts.active(now);
        active.retain(|a| !a.is_nws_cancellation());
        active.sort_by_key(|a| std::cmp::Reverse(a.severity_priority()));
        let mut names = Vec::new();
        alert_end = active
            .iter()
            .filter_map(|a| a.expires.map(|e| e.to_utc()))
            .min();
        for alert in active {
            let name = [
                alert.event.as_deref(),
                Some(alert.title.as_str()),
                alert.headline.as_deref(),
            ]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|name| !name.is_empty())
            .unwrap_or("Weather alert");
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if !names.is_empty() {
            let label = if data.stale {
                "Alerts in the saved report"
            } else {
                "Active weather alerts"
            };
            lines.push(format!(
                "{label}: {}. Check Weather Alerts for full official information.",
                names.join(". ")
            ));
        }
    }
    parts.put(Slot::Alerts, std::mem::take(&mut lines), alert_end);
    if let Some(sources) = data
        .source_attribution
        .as_ref()
        .filter(|s| !s.contributing_sources.is_empty())
    {
        lines.push(format!(
            "Weather sources: {}.",
            sources
                .contributing_sources
                .iter()
                .map(|name| aw_core::forecast_confidence::source_display_name(name))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    parts.put(Slot::Sources, std::mem::take(&mut lines), None);
    if let Some(t) = data.forecast.as_ref().and_then(|f| f.generated_at) {
        lines.push(format!(
            "Forecast generated {}.",
            aw_providers::radar::local_time(
                t.coerce_utc(),
                &data.location,
                settings.time_format_12hour
            )
        ));
    }
    parts.put(Slot::Outlook, std::mem::take(&mut lines), None);
    if let Some(current) = WeatherPresenter::new(settings).present_current(
        data.current.as_ref(),
        &data.location,
        data.environmental.as_ref(),
        &data.trend_insights,
        data.hourly_forecast.as_ref(),
        data.alerts.as_ref(),
    ) {
        lines.push(format!(
            "{}, {}.",
            if data.stale {
                "Saved conditions"
            } else {
                "Current conditions"
            },
            current.description.trim_end_matches('.')
        ));
        for label in [
            "Temperature",
            "Wind",
            "Wind gusts",
            "Humidity",
            "Visibility",
            "Pressure",
        ] {
            if let Some(metric) = current
                .metrics
                .iter()
                .find(|m| m.label == label && m.value != "N/A")
            {
                lines.push(measurement(label, &metric.value));
            }
        }
    }
    if lines.is_empty() && !parts.0.contains_key(&Slot::Observations) {
        lines.push("Local observations are unavailable.".into());
    }
    parts.put(Slot::Observations, std::mem::take(&mut lines), None);
    let units =
        resolve_temperature_unit_preference(&settings.temperature_unit, Some(&data.location));
    if let Some(f) = &data.forecast {
        for (index, p) in f
            .periods
            .iter()
            .enumerate()
            .filter(|(_, p)| p.end_time.is_none_or(|t| t > now))
            .take(6)
        {
            if let Some(detail) = p
                .detailed_forecast
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(p.short_forecast.as_deref())
                .filter(|s| !s.trim().is_empty())
            {
                lines.push(format!("{}. {}", p.name, spoken_units(detail.trim())));
                if p.detailed_forecast
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    if let Some(temp) = format_forecast_temperature(p, units, 0) {
                        lines.push(period_temperature(&temp));
                    }
                    if let Some(chance) = p
                        .precipitation_probability
                        .filter(|x| (0.0..=100.0).contains(x))
                    {
                        lines.push(format!("The chance of precipitation is {chance} percent."));
                    }
                }
            } else if let Some(temp) = format_forecast_temperature(p, units, 0) {
                lines.push(format!("{}. {}", p.name, period_temperature(&temp)));
            }
            parts.put(
                Slot::Period(index),
                std::mem::take(&mut lines),
                p.end_time.map(|t| t.to_utc()),
            );
        }
    }
    if (data.current.is_some() || data.forecast.is_some())
        && !parts.0.keys().any(|s| matches!(s, Slot::Period(_)))
    {
        parts.put(
            Slot::Period(0),
            vec!["No unexpired forecast periods are available.".into()],
            None,
        );
    }
    parts
}

/// A location change may still have the previous town on screen while the
/// background fetch is pending. Never carry its observations or warnings over.
pub(super) fn initial_weather(
    place: &aw_core::Location,
    latest: Option<&WeatherData>,
) -> WeatherData {
    let mut data = latest
        .filter(|d| {
            d.location.name == place.name
                && d.location.latitude == place.latitude
                && d.location.longitude == place.longitude
        })
        .cloned()
        .unwrap_or_else(|| WeatherData::new(place.clone()));
    if place.timezone.is_some() {
        data.location.timezone.clone_from(&place.timezone);
    }
    data
}
