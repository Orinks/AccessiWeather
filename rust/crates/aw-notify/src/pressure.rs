//! Rapid barometric pressure change alerts: one notification when air pressure
//! is forecast (or observed) to fall or rise by at least the user's threshold
//! within their chosen time window.
//!
//! [`PressureAlertTracker`] remembers which locations are currently in a rapid
//! pressure move (in the `pressure_alerts` runtime-state section), so a
//! location notifies once per move and notifies again only after pressure
//! stabilizes or flips direction. [`AlertNotificationSystem::pressure_change_notification`]
//! turns an event into a toast through the weather-alert rate limits.

use std::collections::BTreeMap;

use aw_core::display::units::{
    resolve_display_unit_system, resolve_temperature_unit_preference, DisplayUnitSystem,
    TemperatureUnit,
};
use aw_core::model::{HourlyForecastPeriod, Location, WeatherData};
use aw_core::settings::AppSettings;
use aw_core::trends::pressure_change_is_implausible;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::alert_notifications::AlertNotificationSystem;
use crate::events::window::{EventCenterEntry, EVENT_TOAST_TIMEOUT_SECONDS};
use crate::py;
use crate::runtime_state::{RuntimeState, Section};
use crate::Toast;

const HPA_PER_INHG: f64 = 33.8639;
const MAX_HISTORY_HOURS: i64 = 24;
/// 24 hours at `MIN_HISTORY_SPACING_MINUTES` (10 min) is 144 samples.
const MAX_HISTORY_SAMPLES: usize = 150;
const MIN_HISTORY_SPACING_MINUTES: i64 = 10;
const MIN_OBSERVED_SPAN_MINUTES: i64 = 15;
const FORECAST_BOUNDARY_GRACE_MINUTES: i64 = 30;

/// Sound keys tried in order; packs without a dedicated pressure key fall back
/// to `notify`.
pub const PRESSURE_SOUND_CANDIDATES: [&str; 2] = ["pressure_alert", "notify"];

/// Direction of a rapid pressure change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PressureDirection {
    Falling,
    Rising,
}

/// Whether the rapid pressure change comes from the hourly forecast or from
/// recent observed readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureChangeSource {
    Forecast,
    Observed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PressureSample {
    time: String,
    pressure_mb: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct LocationPressureState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_direction: Option<PressureDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: Vec<PressureSample>,
}

/// One rapid barometric pressure change for a location.
#[derive(Debug, Clone, PartialEq)]
pub struct PressureAlertEvent {
    pub location: String,
    pub direction: PressureDirection,
    pub source: PressureChangeSource,
    /// Signed change in hPa/mb (negative for falling, positive for rising).
    pub delta_mb: f64,
    pub from_mb: f64,
    pub to_mb: f64,
    pub hours: i64,
}

impl PressureAlertEvent {
    pub fn title(&self) -> String {
        match self.direction {
            PressureDirection::Falling => format!("Pressure falling fast: {}", self.location),
            PressureDirection::Rising => format!("Pressure rising fast: {}", self.location),
        }
    }

    pub fn message(&self, settings: &AppSettings, location: Option<&Location>) -> String {
        let unit_pref = resolve_temperature_unit_preference(&settings.temperature_unit, location);
        let unit_system = resolve_display_unit_system(&settings.temperature_unit, location);
        let amount = format_delta(self.delta_mb.abs(), unit_pref, unit_system);
        let range = format_range(self.from_mb, self.to_mb, unit_pref, unit_system);
        let hours_label = if self.hours == 1 {
            "1 hour".to_string()
        } else {
            format!("{} hours", self.hours)
        };
        match (self.source, self.direction) {
            (PressureChangeSource::Forecast, PressureDirection::Falling) => format!(
                "Air pressure in {} is forecast to fall {} over the next {} ({}).",
                self.location, amount, hours_label, range
            ),
            (PressureChangeSource::Forecast, PressureDirection::Rising) => format!(
                "Air pressure in {} is forecast to rise {} over the next {} ({}).",
                self.location, amount, hours_label, range
            ),
            (PressureChangeSource::Observed, PressureDirection::Falling) => format!(
                "Air pressure in {} fell {} over the past {} ({}).",
                self.location, amount, hours_label, range
            ),
            (PressureChangeSource::Observed, PressureDirection::Rising) => format!(
                "Air pressure in {} rose {} over the past {} ({}).",
                self.location, amount, hours_label, range
            ),
        }
    }
}

/// A toast plus its Event Center line.
#[derive(Debug, Clone, PartialEq)]
pub struct PressureAlertNotification {
    pub toast: Toast,
    pub event_center: EventCenterEntry,
}

fn format_delta(
    abs_mb: f64,
    unit_pref: TemperatureUnit,
    unit_system: Option<DisplayUnitSystem>,
) -> String {
    let inhg = abs_mb / HPA_PER_INHG;
    match unit_system {
        Some(DisplayUnitSystem::Us) => return format!("{inhg:.2} inHg"),
        Some(DisplayUnitSystem::Ca) => return format!("{:.2} kPa", abs_mb / 10.0),
        Some(DisplayUnitSystem::Uk | DisplayUnitSystem::Si) => return format!("{abs_mb:.1} hPa"),
        None => {}
    }
    match unit_pref {
        TemperatureUnit::Fahrenheit => format!("{inhg:.2} inHg"),
        TemperatureUnit::Celsius => format!("{abs_mb:.1} hPa"),
        TemperatureUnit::Both => format!("{inhg:.2} inHg ({abs_mb:.1} hPa)"),
    }
}

fn format_range(
    from_mb: f64,
    to_mb: f64,
    unit_pref: TemperatureUnit,
    unit_system: Option<DisplayUnitSystem>,
) -> String {
    let from_in = from_mb / HPA_PER_INHG;
    let to_in = to_mb / HPA_PER_INHG;
    match unit_system {
        Some(DisplayUnitSystem::Us) => return format!("{from_in:.2} to {to_in:.2} inHg"),
        Some(DisplayUnitSystem::Ca) => {
            return format!("{:.1} to {:.1} kPa", from_mb / 10.0, to_mb / 10.0)
        }
        Some(DisplayUnitSystem::Uk | DisplayUnitSystem::Si) => {
            return format!("{from_mb:.1} to {to_mb:.1} hPa")
        }
        None => {}
    }
    match unit_pref {
        TemperatureUnit::Fahrenheit => format!("{from_in:.2} to {to_in:.2} inHg"),
        TemperatureUnit::Celsius => format!("{from_mb:.1} to {to_mb:.1} hPa"),
        TemperatureUnit::Both => {
            format!("{from_in:.2} to {to_in:.2} inHg ({from_mb:.1} to {to_mb:.1} hPa)")
        }
    }
}

fn to_mb(mb: Option<f64>, inhg: Option<f64>) -> Option<f64> {
    mb.or_else(|| inhg.map(|i| i * HPA_PER_INHG))
        .filter(|v| v.is_finite())
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    direction: PressureDirection,
    delta_mb: f64,
    from_mb: f64,
    to_mb: f64,
    hours: i64,
}

fn pick_candidate(
    min_drop: Option<Candidate>,
    max_rise: Option<Candidate>,
    direction_pref: &str,
    threshold_mb: f64,
) -> Option<Candidate> {
    let allow_falling = direction_pref != "rising";
    let allow_rising = direction_pref != "falling";
    let falling = min_drop.filter(|c| allow_falling && c.delta_mb <= -threshold_mb);
    let rising = max_rise.filter(|c| allow_rising && c.delta_mb >= threshold_mb);
    match (falling, rising) {
        (Some(f), Some(r)) => {
            if r.delta_mb.abs() > f.delta_mb.abs() {
                Some(r)
            } else {
                Some(f)
            }
        }
        (Some(f), None) => Some(f),
        (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

fn scan_forecast_against_base(
    base_mb: f64,
    periods: &[(DateTime<Utc>, f64)],
    window_hours: i64,
    now: DateTime<Utc>,
) -> (Option<Candidate>, Option<Candidate>, usize) {
    let mut min_drop: Option<Candidate> = None;
    let mut max_rise: Option<Candidate> = None;
    let mut plausible_count = 0usize;

    for &(period_time, target_mb) in periods {
        let delta_mb = target_mb - base_mb;
        if pressure_change_is_implausible(delta_mb, "mb", window_hours) {
            continue;
        }
        plausible_count += 1;
        let minutes = (period_time - now).num_minutes().max(60);
        let hours = ((minutes as f64 / 60.0).round() as i64).clamp(1, window_hours);

        if delta_mb < 0.0 && min_drop.is_none_or(|best| delta_mb < best.delta_mb) {
            min_drop = Some(Candidate {
                direction: PressureDirection::Falling,
                delta_mb,
                from_mb: base_mb,
                to_mb: target_mb,
                hours,
            });
        }
        if delta_mb > 0.0 && max_rise.is_none_or(|best| delta_mb > best.delta_mb) {
            max_rise = Some(Candidate {
                direction: PressureDirection::Rising,
                delta_mb,
                from_mb: base_mb,
                to_mb: target_mb,
                hours,
            });
        }
    }

    (min_drop, max_rise, plausible_count)
}

/// Returns the hourly forecast's own baseline at or just before `now` (from the
/// same provider and pressure reference level as the future hourly periods).
/// Never picks a future period (`t > now`), so imminent changes into the next
/// hour are never compared against themselves.
fn current_hour_pressure_at_now(
    periods: &[HourlyForecastPeriod],
    now: DateTime<Utc>,
) -> Option<f64> {
    let max_past = Duration::minutes(90);
    periods
        .iter()
        .filter_map(|p| {
            let mb = to_mb(p.pressure_mb, p.pressure_in)?;
            let age = now - p.start_time.with_timezone(&Utc);
            if age < Duration::zero() || age > max_past {
                return None;
            }
            Some((age, mb))
        })
        .min_by_key(|(age, _)| *age)
        .map(|(_, mb)| mb)
}

fn nearest_hourly_pressure_at_now(
    periods: &[HourlyForecastPeriod],
    now: DateTime<Utc>,
) -> Option<f64> {
    let max_delta = Duration::minutes(90);
    periods
        .iter()
        .filter_map(|p| {
            let mb = to_mb(p.pressure_mb, p.pressure_in)?;
            let delta = (p.start_time.with_timezone(&Utc) - now).abs();
            (delta <= max_delta).then_some((delta, mb))
        })
        .min_by_key(|(delta, _)| *delta)
        .map(|(_, mb)| mb)
}

/// Evaluates forecast pressure change across the user's window.
/// Returns `Some(Ok(candidate))` when a rapid change was found, `Some(Err(()))`
/// when usable hourly pressure data existed and was within bounds (no rapid
/// change), or `None` when no usable hourly pressure data was available.
fn evaluate_forecast(
    weather: &WeatherData,
    current_mb: Option<f64>,
    direction_pref: &str,
    threshold_mb: f64,
    window_hours: i64,
    now: DateTime<Utc>,
) -> Option<Result<Candidate, ()>> {
    let hourly = weather.hourly_forecast.as_ref()?;
    let max_time =
        now + Duration::hours(window_hours) + Duration::minutes(FORECAST_BOUNDARY_GRACE_MINUTES);
    let future_periods: Vec<(DateTime<Utc>, f64)> = hourly
        .periods
        .iter()
        .filter_map(|p| {
            let t = p.start_time.with_timezone(&Utc);
            if t <= now || t > max_time {
                return None;
            }
            let mb = to_mb(p.pressure_mb, p.pressure_in)?;
            Some((t, mb))
        })
        .collect();
    if future_periods.is_empty() {
        return None;
    }

    // Prefer the hourly forecast's own current-hour reading so both ends of the
    // comparison come from the same provider and pressure reference level (avoids
    // false alerts when Automatic mode mixes station and sea-level pressures).
    let primary_base = current_hour_pressure_at_now(&hourly.periods, now).or(current_mb);
    let (mut min_drop, mut max_rise, mut plausible) = match primary_base {
        Some(base) => scan_forecast_against_base(base, &future_periods, window_hours, now),
        None => (None, None, 0),
    };

    // If current vs hourly had zero plausible points (usually mixed station vs
    // sea-level pressure across sources) or current pressure was absent, try
    // comparing the hourly period nearest `now` against future hourly periods.
    if plausible == 0 {
        if let Some(hourly_base) = nearest_hourly_pressure_at_now(&hourly.periods, now) {
            (min_drop, max_rise, plausible) =
                scan_forecast_against_base(hourly_base, &future_periods, window_hours, now);
        }
    }

    if plausible == 0 {
        return None;
    }

    match pick_candidate(min_drop, max_rise, direction_pref, threshold_mb) {
        Some(c) => Some(Ok(c)),
        None => Some(Err(())),
    }
}

fn evaluate_observed(
    history: &[PressureSample],
    current_mb: f64,
    direction_pref: &str,
    threshold_mb: f64,
    window_hours: i64,
    now: DateTime<Utc>,
) -> Option<Result<Candidate, ()>> {
    let oldest = now - Duration::hours(window_hours);
    let newest = now - Duration::minutes(MIN_OBSERVED_SPAN_MINUTES);
    let mut min_drop: Option<Candidate> = None;
    let mut max_rise: Option<Candidate> = None;
    let mut plausible = 0usize;

    for sample in history {
        let Ok(sample_time) = sample.time.parse::<DateTime<Utc>>() else {
            continue;
        };
        if sample_time < oldest || sample_time > newest {
            continue;
        }
        let delta_mb = current_mb - sample.pressure_mb;
        if pressure_change_is_implausible(delta_mb, "mb", window_hours) {
            continue;
        }
        plausible += 1;
        let minutes = (now - sample_time).num_minutes().max(60);
        let hours = ((minutes as f64 / 60.0).round() as i64).clamp(1, window_hours);

        if delta_mb < 0.0 && min_drop.is_none_or(|best| delta_mb < best.delta_mb) {
            min_drop = Some(Candidate {
                direction: PressureDirection::Falling,
                delta_mb,
                from_mb: sample.pressure_mb,
                to_mb: current_mb,
                hours,
            });
        }
        if delta_mb > 0.0 && max_rise.is_none_or(|best| delta_mb > best.delta_mb) {
            max_rise = Some(Candidate {
                direction: PressureDirection::Rising,
                delta_mb,
                from_mb: sample.pressure_mb,
                to_mb: current_mb,
                hours,
            });
        }
    }

    if plausible == 0 {
        return None;
    }

    match pick_candidate(min_drop, max_rise, direction_pref, threshold_mb) {
        Some(c) => Some(Ok(c)),
        None => Some(Err(())),
    }
}

/// Tracks active rapid pressure alerts and recent observed pressure samples per
/// location.
pub struct PressureAlertTracker {
    store: RuntimeState,
    locations: Option<BTreeMap<String, LocationPressureState>>,
}

impl PressureAlertTracker {
    pub fn new(store: RuntimeState) -> Self {
        Self {
            store,
            locations: None,
        }
    }

    fn states(&mut self, now: DateTime<Utc>) -> &mut BTreeMap<String, LocationPressureState> {
        if self.locations.is_none() {
            let data = self.store.load_section(Section::PressureAlerts, now);
            let locations = data
                .get("locations")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            self.locations = Some(locations);
        }
        self.locations.as_mut().expect("loaded pressure states")
    }

    fn save(&mut self, now: DateTime<Utc>) {
        let locations = serde_json::to_value(self.states(now)).unwrap_or(Value::Null);
        let mut data = Map::new();
        data.insert("schema_version".into(), Value::from(1));
        data.insert("locations".into(), locations);
        if !self
            .store
            .save_section(Section::PressureAlerts, &data, None, now)
        {
            tracing::error!("Failed to save pressure alert state");
        }
    }

    /// Which direction (if any) `location` is currently remembered as alerting on.
    pub fn active_direction(
        &mut self,
        location: &str,
        now: DateTime<Utc>,
    ) -> Option<PressureDirection> {
        self.states(now)
            .get(location)
            .and_then(|s| s.active_direction)
    }

    /// Check `weather` for a rapid pressure change at `location_name`.
    ///
    /// Nothing happens (and nothing is written) while rapid pressure alerts are
    /// off. The location is only marked as alerted once [`Self::mark_notified`]
    /// runs.
    pub fn check(
        &mut self,
        weather: &WeatherData,
        location_name: &str,
        settings: &AppSettings,
        now: DateTime<Utc>,
    ) -> Option<PressureAlertEvent> {
        if !settings.pressure_change_alerts_enabled || weather.stale_since.is_some() {
            return None;
        }

        let current_mb = weather
            .current
            .as_ref()
            .and_then(|c| to_mb(c.pressure_mb, c.pressure_in));
        let threshold_mb = settings.pressure_change_alert_threshold_mb.clamp(1.0, 20.0);
        let window_hours = settings.pressure_change_alert_hours.clamp(1, 24);
        let direction_pref = settings.pressure_change_alert_direction.as_str();

        let forecast_result = evaluate_forecast(
            weather,
            current_mb,
            direction_pref,
            threshold_mb,
            window_hours,
            now,
        );

        let mut dirty = false;
        let observed_result = if forecast_result.is_none() {
            current_mb.and_then(|mb| {
                let history = self
                    .states(now)
                    .get(location_name)
                    .map(|s| s.history.as_slice())
                    .unwrap_or(&[]);
                evaluate_observed(history, mb, direction_pref, threshold_mb, window_hours, now)
            })
        } else {
            None
        };

        // Record observed pressure sample for the fallback path.
        if let Some(mb) = current_mb {
            let entry = self
                .states(now)
                .entry(location_name.to_string())
                .or_default();
            let cutoff = now - Duration::hours(MAX_HISTORY_HOURS);
            let before_len = entry.history.len();
            entry.history.retain(|s| {
                s.time
                    .parse::<DateTime<Utc>>()
                    .is_ok_and(|t| t >= cutoff && t <= now)
            });
            if entry.history.len() != before_len {
                dirty = true;
            }
            let should_append = entry
                .history
                .last()
                .and_then(|s| s.time.parse::<DateTime<Utc>>().ok())
                .is_none_or(|last| now - last >= Duration::minutes(MIN_HISTORY_SPACING_MINUTES));
            if should_append {
                entry.history.push(PressureSample {
                    time: py::isoformat_utc(&now),
                    pressure_mb: mb,
                });
                if entry.history.len() > MAX_HISTORY_SAMPLES {
                    let drop_count = entry.history.len() - MAX_HISTORY_SAMPLES;
                    entry.history.drain(0..drop_count);
                }
                dirty = true;
            }
        }

        let detected = match (forecast_result, observed_result) {
            (Some(Ok(c)), _) => Some((PressureChangeSource::Forecast, c)),
            (Some(Err(())), _) => None,
            (None, Some(Ok(c))) => Some((PressureChangeSource::Observed, c)),
            (None, Some(Err(()))) | (None, None) => None,
        };

        let Some((source, candidate)) = detected else {
            // Only clear an active alert when we actually had usable pressure
            // data showing conditions are back within bounds.
            let had_usable_data = forecast_result.is_some() || observed_result.is_some();
            if had_usable_data {
                if let Some(entry) = self.states(now).get_mut(location_name) {
                    if entry.active_direction.is_some() {
                        entry.active_direction = None;
                        entry.since = None;
                        dirty = true;
                    }
                }
            }
            if dirty {
                self.save(now);
            }
            return None;
        };

        let already_active = self
            .states(now)
            .get(location_name)
            .and_then(|s| s.active_direction)
            == Some(candidate.direction);
        if dirty {
            self.save(now);
        }
        if already_active {
            return None;
        }

        Some(PressureAlertEvent {
            location: location_name.to_string(),
            direction: candidate.direction,
            source,
            delta_mb: candidate.delta_mb,
            from_mb: candidate.from_mb,
            to_mb: candidate.to_mb,
            hours: candidate.hours,
        })
    }

    /// Remember that `event`'s location was notified for this direction so it
    /// stays quiet until pressure stabilizes or reverses.
    pub fn mark_notified(&mut self, event: &PressureAlertEvent, now: DateTime<Utc>) {
        let entry = self.states(now).entry(event.location.clone()).or_default();
        entry.active_direction = Some(event.direction);
        entry.since = Some(py::isoformat_utc(&now));
        self.save(now);
    }
}

impl AlertNotificationSystem {
    /// Check one location for a rapid pressure change and build its
    /// notification. Shares the weather alerts' master switch, hourly cap and
    /// global cooldown; when those hold it back, the location is not marked,
    /// so the next check tries again.
    pub fn pressure_change_notification(
        &mut self,
        tracker: &mut PressureAlertTracker,
        weather: &WeatherData,
        location_name: &str,
        now: DateTime<Utc>,
    ) -> Option<PressureAlertNotification> {
        let event = tracker.check(weather, location_name, &self.settings, now)?;
        if !self.manager.settings.notifications_enabled {
            tracing::info!("[pressure] Skipping {location_name}: notifications disabled");
            return None;
        }
        if let Err(reason) = self.manager.reserve_notification(now) {
            tracing::info!("[pressure] Skipping {location_name}: {reason}");
            return None;
        }
        tracker.mark_notified(&event, now);
        let title = event.title();
        let message = event.message(&self.settings, Some(&weather.location));
        Some(PressureAlertNotification {
            event_center: EventCenterEntry {
                category: title.clone(),
                text: message.clone(),
            },
            toast: Toast {
                title,
                message,
                timeout: EVENT_TOAST_TIMEOUT_SECONDS,
                sound_event: None,
                sound_candidates: Some(
                    PRESSURE_SOUND_CANDIDATES
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                ),
                play_sound: self.settings.sound_enabled,
                activation: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alert_manager::{AlertManager, AlertSettings};
    use aw_core::model::{CurrentConditions, HourlyForecast};

    fn now() -> DateTime<Utc> {
        "2026-10-20T12:00:00Z".parse().unwrap()
    }

    fn settings(enabled: bool) -> AppSettings {
        AppSettings {
            pressure_change_alerts_enabled: enabled,
            pressure_change_alert_direction: "both".into(),
            pressure_change_alert_threshold_mb: 4.0,
            pressure_change_alert_hours: 3,
            temperature_unit: "c".into(),
            ..AppSettings::default()
        }
    }

    fn location(name: &str, country: Option<&str>) -> Location {
        Location {
            name: name.into(),
            latitude: 40.0,
            longitude: -75.0,
            country_code: country.map(str::to_string),
            ..Location::default()
        }
    }

    fn weather_with_hourly(
        loc: Location,
        current_mb: Option<f64>,
        hourly_mb: &[(i64, f64)],
        at: DateTime<Utc>,
    ) -> WeatherData {
        let current = current_mb.map(|mb| CurrentConditions {
            pressure_mb: Some(mb),
            pressure_in: Some(mb / HPA_PER_INHG),
            ..CurrentConditions::default()
        });
        let periods = hourly_mb
            .iter()
            .map(|&(h, mb)| {
                let mut p = HourlyForecastPeriod::new((at + Duration::hours(h)).fixed_offset());
                p.pressure_mb = Some(mb);
                p.pressure_in = Some(mb / HPA_PER_INHG);
                p
            })
            .collect();
        WeatherData {
            location: loc,
            current,
            hourly_forecast: if hourly_mb.is_empty() {
                None
            } else {
                Some(HourlyForecast {
                    periods,
                    generated_at: None,
                    summary: None,
                })
            },
            ..WeatherData::default()
        }
    }

    fn step(
        t: &mut PressureAlertTracker,
        w: &WeatherData,
        s: &AppSettings,
        at: DateTime<Utc>,
    ) -> Option<PressureAlertEvent> {
        let event = t.check(w, &w.location.name, s, at)?;
        t.mark_notified(&event, at);
        Some(event)
    }

    #[test]
    fn notifies_once_per_rapid_fall_and_resets_when_steady() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Paris", Some("FR"));

        // Steady pressure: no alert.
        let steady = weather_with_hourly(
            loc.clone(),
            Some(1015.0),
            &[(1, 1014.5), (3, 1013.5)],
            now(),
        );
        assert!(step(&mut t, &steady, &s, now()).is_none());

        // Falling 5.0 hPa in 3 hours: triggers alert.
        let falling = weather_with_hourly(
            loc.clone(),
            Some(1015.0),
            &[(1, 1013.0), (2, 1011.5), (3, 1010.0)],
            now(),
        );
        let event = step(&mut t, &falling, &s, now()).unwrap();
        assert_eq!(event.direction, PressureDirection::Falling);
        assert_eq!(event.source, PressureChangeSource::Forecast);
        assert_eq!(event.hours, 3);
        assert_eq!(event.title(), "Pressure falling fast: Paris");
        assert_eq!(
            event.message(&s, Some(&loc)),
            "Air pressure in Paris is forecast to fall 5.0 hPa over the next 3 hours (1015.0 to 1010.0 hPa)."
        );

        // Still falling on next refresh: stays quiet.
        let still_falling = weather_with_hourly(
            loc.clone(),
            Some(1014.0),
            &[(3, 1008.5)],
            now() + Duration::minutes(15),
        );
        assert!(step(&mut t, &still_falling, &s, now() + Duration::minutes(15)).is_none());

        // Reverses to rising fast: notifies immediately on the new direction.
        let rising = weather_with_hourly(
            loc.clone(),
            Some(1008.0),
            &[(2, 1013.0)],
            now() + Duration::minutes(30),
        );
        let rise_event = step(&mut t, &rising, &s, now() + Duration::minutes(30)).unwrap();
        assert_eq!(rise_event.direction, PressureDirection::Rising);
        assert_eq!(rise_event.title(), "Pressure rising fast: Paris");

        // Stabilizes, then rises again: notifies again.
        let calm = weather_with_hourly(
            loc.clone(),
            Some(1013.0),
            &[(3, 1013.5)],
            now() + Duration::hours(1),
        );
        assert!(step(&mut t, &calm, &s, now() + Duration::hours(1)).is_none());
        assert_eq!(
            t.active_direction("Paris", now() + Duration::hours(1)),
            None
        );

        let rising_again = weather_with_hourly(
            loc.clone(),
            Some(1013.0),
            &[(3, 1018.0)],
            now() + Duration::hours(2),
        );
        assert!(step(&mut t, &rising_again, &s, now() + Duration::hours(2)).is_some());
    }

    #[test]
    fn respects_direction_threshold_and_window_hours() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let loc = location("Boston", Some("US"));

        let mut s = settings(true);
        s.pressure_change_alert_direction = "falling".into();
        s.pressure_change_alert_threshold_mb = 6.0;
        s.pressure_change_alert_hours = 3;

        // Rising 7 hPa ignored when direction is "falling".
        let rising = weather_with_hourly(loc.clone(), Some(1010.0), &[(3, 1017.0)], now());
        assert!(step(&mut t, &rising, &s, now()).is_none());

        // Falling 7 hPa at +5h is outside the 3h window.
        let late_drop = weather_with_hourly(loc.clone(), Some(1010.0), &[(5, 1003.0)], now());
        assert!(step(&mut t, &late_drop, &s, now()).is_none());

        // Widening the window to 6h catches it.
        s.pressure_change_alert_hours = 6;
        let event = step(&mut t, &late_drop, &s, now()).unwrap();
        assert_eq!(event.direction, PressureDirection::Falling);
        assert_eq!(event.hours, 5);
    }

    #[test]
    fn mixed_reference_level_falls_back_to_hourly_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Denver", Some("US"));

        // Current is station pressure (840 hPa), hourly is sea-level (1016 -> 1011 hPa).
        let mixed = weather_with_hourly(
            loc.clone(),
            Some(840.0),
            &[(0, 1016.0), (1, 1014.0), (3, 1011.0)],
            now(),
        );
        let event = step(&mut t, &mixed, &s, now()).unwrap();
        assert_eq!(event.direction, PressureDirection::Falling);
        assert!((event.delta_mb - (-5.0)).abs() < 1e-6);
        assert_eq!(event.from_mb, 1016.0);
        assert_eq!(event.to_mb, 1011.0);
    }

    #[test]
    fn observed_history_fallback_when_hourly_pressure_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Chicago", Some("US"));

        // First observation records baseline; no alert.
        let obs1 = weather_with_hourly(loc.clone(), Some(1020.0), &[], now());
        assert!(step(&mut t, &obs1, &s, now()).is_none());

        // Two hours later, observed pressure has dropped 5 hPa.
        let later = now() + Duration::hours(2);
        let obs2 = weather_with_hourly(loc.clone(), Some(1015.0), &[], later);
        let event = step(&mut t, &obs2, &s, later).unwrap();
        assert_eq!(event.source, PressureChangeSource::Observed);
        assert_eq!(event.direction, PressureDirection::Falling);
        assert_eq!(event.hours, 2);
        assert_eq!(
            event.message(&s, Some(&loc)),
            "Air pressure in Chicago fell 5.0 hPa over the past 2 hours (1020.0 to 1015.0 hPa)."
        );
    }

    #[test]
    fn disabled_writes_nothing_and_state_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let rs = RuntimeState::open(dir.path());
        let mut t = PressureAlertTracker::new(rs.clone());
        let loc = location("Seattle", Some("US"));
        let drop = weather_with_hourly(loc.clone(), Some(1015.0), &[(3, 1009.0)], now());

        assert!(step(&mut t, &drop, &settings(false), now()).is_none());
        assert!(!rs.state_file().exists());

        let s = settings(true);
        assert!(step(&mut t, &drop, &s, now()).is_some());

        let mut reopened = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        assert_eq!(
            reopened.active_direction("Seattle", now()),
            Some(PressureDirection::Falling)
        );
        assert!(step(&mut reopened, &drop, &s, now()).is_none());
    }

    #[test]
    fn formats_units_for_us_ca_and_both() {
        let event = PressureAlertEvent {
            location: "New York".into(),
            direction: PressureDirection::Falling,
            source: PressureChangeSource::Forecast,
            delta_mb: -5.0,
            from_mb: 1015.0,
            to_mb: 1010.0,
            hours: 1,
        };
        let us_loc = location("New York", Some("US"));
        let mut us = settings(true);
        us.temperature_unit = "auto".into();
        let us_msg = event.message(&us, Some(&us_loc));
        assert!(us_msg.contains("0.15 inHg"), "{us_msg}");
        assert!(us_msg.contains("over the next 1 hour ("), "{us_msg}");

        let ca_loc = location("Toronto", Some("CA"));
        let ca_msg = event.message(&us, Some(&ca_loc));
        assert!(ca_msg.contains("0.50 kPa"), "{ca_msg}");

        let mut both = settings(true);
        both.temperature_unit = "both".into();
        let both_msg = event.message(&both, Some(&us_loc));
        assert!(both_msg.contains("inHg (5.0 hPa)"), "{both_msg}");
    }

    fn system(dir: &std::path::Path, settings: AppSettings) -> AlertNotificationSystem {
        let manager = AlertManager::new(
            RuntimeState::open(dir),
            AlertSettings::from_app_settings(&settings),
            now(),
        );
        AlertNotificationSystem::new(manager, settings, None)
    }

    #[test]
    fn notification_respects_rate_limits_and_master_switch() {
        let dir = tempfile::tempdir().unwrap();
        let rs = RuntimeState::open(dir.path());
        let mut sys = system(dir.path(), settings(true));
        let mut t = PressureAlertTracker::new(rs);

        let paris = weather_with_hourly(
            location("Paris", Some("FR")),
            Some(1015.0),
            &[(3, 1010.0)],
            now(),
        );
        let lyon = weather_with_hourly(
            location("Lyon", Some("FR")),
            Some(1015.0),
            &[(3, 1010.0)],
            now(),
        );

        let n = sys
            .pressure_change_notification(&mut t, &paris, "Paris", now())
            .unwrap();
        assert_eq!(n.toast.title, "Pressure falling fast: Paris");
        assert_eq!(
            n.toast.sound_candidates.as_deref().unwrap(),
            ["pressure_alert", "notify"]
        );
        assert_eq!(n.event_center.category, "Pressure falling fast: Paris");

        // Second location inside global cooldown is held back and left unmarked.
        let later = now() + Duration::minutes(1);
        assert!(sys
            .pressure_change_notification(&mut t, &lyon, "Lyon", later)
            .is_none());
        assert_eq!(t.active_direction("Lyon", later), None);

        let after = now() + Duration::minutes(6);
        assert!(sys
            .pressure_change_notification(&mut t, &lyon, "Lyon", after)
            .is_some());

        // Master switch off sends nothing.
        let dir2 = tempfile::tempdir().unwrap();
        let mut off = settings(true);
        off.alert_notifications_enabled = false;
        let mut sys2 = system(dir2.path(), off);
        let mut t2 = PressureAlertTracker::new(RuntimeState::open(dir2.path()));
        assert!(sys2
            .pressure_change_notification(&mut t2, &paris, "Paris", now())
            .is_none());
        assert_eq!(t2.active_direction("Paris", now()), None);
    }

    #[test]
    fn flat_forecast_ignores_mixed_current_pressure_offset() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Denver", Some("US"));

        // Current station pressure is 6 hPa lower than the flat sea-level hourly
        // series (below the plausibility cap); must not trigger a false alert.
        let flat = weather_with_hourly(
            loc,
            Some(1009.0),
            &[(0, 1015.0), (1, 1015.0), (2, 1015.0), (3, 1015.0)],
            now(),
        );
        assert!(step(&mut t, &flat, &s, now()).is_none());
    }

    #[test]
    fn observed_history_retains_full_24h_at_ten_minute_interval() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let mut s = settings(true);
        s.pressure_change_alert_hours = 24;
        s.pressure_change_alert_threshold_mb = 5.0;
        let loc = location("Boston", Some("US"));

        // 120 samples every 10 minutes (= 20 hours) slowly dropping 5.5 hPa total
        // (~0.046 hPa per step, so no 8h sub-window reaches 5.0 hPa).
        let start = now();
        let mut triggered = None;
        for i in 0..=120 {
            let at = start + Duration::minutes(i * 10);
            let mb = 1020.0 - (i as f64) * (5.5 / 120.0);
            let w = weather_with_hourly(loc.clone(), Some(mb), &[], at);
            if let Some(ev) = step(&mut t, &w, &s, at) {
                triggered = Some(ev);
                break;
            }
        }
        let ev = triggered.expect("24h observed drop should trigger after >48 samples");
        assert_eq!(ev.direction, PressureDirection::Falling);
        assert_eq!(ev.source, PressureChangeSource::Observed);
    }

    #[test]
    fn stale_cached_weather_is_ignored_and_not_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Seattle", Some("US"));

        let mut cached = weather_with_hourly(loc.clone(), Some(1020.0), &[], now());
        cached.stale_since = Some((now() - Duration::hours(6)).fixed_offset());
        assert!(step(&mut t, &cached, &s, now()).is_none());

        // A live reading 30 minutes later at 1012.0 must not compare against the
        // ignored stale cached reading.
        let live = weather_with_hourly(loc, Some(1012.0), &[], now() + Duration::minutes(30));
        assert!(step(&mut t, &live, &s, now() + Duration::minutes(30)).is_none());
    }

    #[test]
    fn late_in_hour_uses_current_hour_not_next_hour_as_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = PressureAlertTracker::new(RuntimeState::open(dir.path()));
        let s = settings(true);
        let loc = location("Chicago", Some("US"));

        // Forecast starts on the hour (14:00 = 1015, 15:00 = 1010, 16:00 = 1010).
        // Checking at 14:40 must use 14:00 as baseline, not 15:00.
        let hour_start = now();
        let late_now = hour_start + Duration::minutes(40);
        let w = weather_with_hourly(
            loc,
            Some(1015.0),
            &[(0, 1015.0), (1, 1010.0), (2, 1010.0)],
            hour_start,
        );
        let ev = step(&mut t, &w, &s, late_now).expect("imminent drop into next hour should alert");
        assert_eq!(ev.direction, PressureDirection::Falling);
        assert_eq!(ev.from_mb, 1015.0);
        assert_eq!(ev.to_mb, 1010.0);
    }
}
