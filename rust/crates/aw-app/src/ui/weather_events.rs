//! The one place weather data reaches notifications, sounds and the tray.
//!
//! Ported from the notification half of `_on_weather_data_received`
//! (`ui/main_window_refresh.py`), `on_notification_event_data_received` and
//! `process_notification_events` (`ui/main_window_notification_events.py`),
//! the refresh/error sounds (`ui/main_window_display.py`), the Forecaster
//! Notes daily climate check (`forecast_products_dialog.py`), the immediate
//! alert popups (`app_activation.py`) and the notifier and alert parts of
//! `refresh_runtime_settings` (`app_lifecycle.py`).
//!
//! [`Notifications`] makes every decision with the clock passed in and hands
//! the results to a [`Sinks`]: the app's shows toasts, plays sounds, opens
//! dialogs, tunes the radio and writes the Event Center; the golden test
//! records them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use aw_core::model::EnvironmentalConditions;
use aw_core::model::{Location, TextProduct, WeatherAlert, WeatherData};
use aw_core::settings::AppSettings;
use aw_notify::events::window::{
    process_discussion_poll, process_notification_events, CachedProducts, EventCenterEntry,
    EventDispatch, EVENT_TOAST_TIMEOUT_SECONDS,
};
use aw_notify::{
    sound, AirQualityAlertTracker, AlertDispatch, AlertManager, AlertNotificationSystem,
    AlertSettings, NotificationEventManager, PressureAlertTracker, RuntimeState, Toast,
};
use aw_providers::products::{ForecastProductService, ProductResult};
use chrono::{DateTime, FixedOffset, Local, Utc};

use super::main_window as mw;
use crate::app::{post_to_ui, with_state};

/// Where the data came from; Python treats the two differently.
pub(crate) enum WeatherUpdate<'a> {
    /// `_on_weather_data_received`: a full refresh, or cached data shown
    /// while switching locations (`play_refresh_sound` false). The caller
    /// has already updated the tray tooltip.
    Displayed {
        weather_data: &'a WeatherData,
        location_name: &'a str,
        play_refresh_sound: bool,
    },
    /// `on_notification_event_data_received`: the 60 s lightweight poll
    /// (`WeatherClient::get_notification_event_data`, which also owns the
    /// minutely polling cadence and the NWS cancel confirmation). Processes
    /// alerts, their lifecycle changes, and the selected location's discussion.
    EventPoll { weather_data: &'a WeatherData },
    /// Alerts for the other saved locations, polled with `EventPoll` when
    /// `alert_notifications_all_locations` is on. Each carries the
    /// location's air quality in `environmental` when air quality alerts
    /// are on too.
    OtherLocationsPoll { polls: &'a [WeatherData] },
}

// ---------------------------------------------------------------------------
// Decisions
// ---------------------------------------------------------------------------

/// A sound the notifier or the window asks the audio layer for, with muted
/// events already removed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SoundCue {
    /// `play_notification_sound(event, pack)`.
    Event { pack: String, event: String },
    /// `play_notification_sound_candidates`: the first key the pack has.
    Candidates { pack: String, keys: Vec<String> },
}

/// `_show_immediate_alert_popup`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Popup {
    Details(Box<WeatherAlert>),
    Summary(Vec<WeatherAlert>),
}

/// What the notification flow asks the app to do.
pub(crate) trait Sinks {
    fn toast(&mut self, toast: &Toast);
    fn sound(&mut self, cue: SoundCue);
    fn popup(&mut self, popup: Popup);
    fn auto_tune(&mut self, alerts: &[WeatherAlert]);
    fn event_center(&mut self, entry: &EventCenterEntry);
}

/// The sound settings `app._notifier` holds; only `refresh_runtime_settings`
/// changes them.
struct NotifierSound {
    enabled: bool,
    pack: String,
    muted: Vec<String>,
}

impl NotifierSound {
    fn from_settings(settings: &AppSettings) -> Self {
        Self {
            enabled: settings.sound_enabled,
            pack: settings.sound_pack.clone(),
            muted: settings.muted_sound_events.clone(),
        }
    }
}

/// `app.alert_notification_system`, `app._notifier`'s sound settings and the
/// main window's notification event manager.
pub(crate) struct Notifications {
    alerts: AlertNotificationSystem,
    events: NotificationEventManager,
    /// Which locations are at or above their air quality alert level.
    air_quality: AirQualityAlertTracker,
    /// Which locations have an active rapid barometric pressure change alert.
    pressure: PressureAlertTracker,
    notifier: NotifierSound,
    /// `_suppress_startup_text_product_notifications`: the first refresh
    /// only sets discussion/HWO/SPS/CLI baselines.
    suppress_startup: bool,
}

impl Notifications {
    /// Both managers share one handle to the runtime-state file. (Python
    /// gives the event manager its own, and the two caches overwrite each
    /// other's sections on save.)
    pub(crate) fn new(
        store: RuntimeState,
        settings: &AppSettings,
        soundpacks_dir: Option<PathBuf>,
        now: DateTime<Utc>,
    ) -> Self {
        let manager = AlertManager::new(
            store.clone(),
            AlertSettings::from_app_settings(settings),
            now,
        );
        Self {
            alerts: AlertNotificationSystem::new(manager, settings.clone(), soundpacks_dir),
            events: NotificationEventManager::new(Some(store.clone()), now),
            air_quality: AirQualityAlertTracker::new(store.clone()),
            pressure: PressureAlertTracker::new(store),
            notifier: NotifierSound::from_settings(settings),
            suppress_startup: true,
        }
    }

    /// `_notifier.sound_enabled / soundpack / muted_sound_events = ...`.
    pub(crate) fn refresh_notifier_settings(&mut self, settings: &AppSettings) {
        self.notifier = NotifierSound::from_settings(settings);
    }

    /// `alert_notification_system.settings = settings` and
    /// `update_settings(settings.to_alert_settings())`.
    pub(crate) fn refresh_alert_settings(&mut self, settings: &AppSettings) {
        self.alerts.update_settings(settings.clone());
    }

    /// `notifier.send_notification`: the sound (when the notifier's sound is
    /// on and the toast wants one), then the toast.
    fn send(&self, sinks: &mut dyn Sinks, toast: &Toast) {
        if self.notifier.enabled && toast.play_sound {
            let candidates = toast.sound_candidates.as_deref().filter(|c| !c.is_empty());
            if let Some(mut keys) = sound::sound_keys_to_try(
                toast.sound_event.as_deref(),
                candidates,
                &self.notifier.muted,
            ) {
                let pack = self.notifier.pack.clone();
                sinks.sound(match candidates {
                    Some(_) => SoundCue::Candidates { pack, keys },
                    None => SoundCue::Event {
                        pack,
                        event: keys.swap_remove(0),
                    },
                });
            }
        }
        sinks.toast(toast);
    }

    /// The rest of `process_and_notify` / `notify_lifecycle_changes`: the
    /// popup, the radio, then the toasts.
    fn deliver_alerts(&self, sinks: &mut dyn Sinks, dispatch: AlertDispatch) {
        let AlertDispatch {
            toasts,
            mut popup_alerts,
            radio_auto_tune_alerts,
        } = dispatch;
        match popup_alerts.len() {
            0 => {}
            1 => sinks.popup(Popup::Details(Box::new(popup_alerts.remove(0)))),
            _ => sinks.popup(Popup::Summary(popup_alerts)),
        }
        if !radio_auto_tune_alerts.is_empty() {
            sinks.auto_tune(&radio_auto_tune_alerts);
        }
        for toast in &toasts {
            self.send(sinks, toast);
        }
    }

    /// `_on_weather_data_received` from the alert processing on: alert
    /// toasts, the event checks, then the `data_updated` sound. `settings`
    /// and `location` are the live ones; `now` is local wall-clock time.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn displayed(
        &mut self,
        sinks: &mut dyn Sinks,
        weather_data: &WeatherData,
        settings: &AppSettings,
        location: Option<&Location>,
        products: CachedProducts<'_>,
        play_refresh_sound: bool,
        now: DateTime<FixedOffset>,
    ) {
        let now_utc = now.with_timezone(&Utc);
        if let Some(alerts) = weather_data.alerts.as_ref().filter(|a| a.has_alerts()) {
            tracing::info!(
                "[notify-ui] full refresh scheduling alert processing for {} active alert(s)",
                alerts.active(now_utc).len()
            );
            let dispatch =
                self.alerts
                    .process_and_notify_at(alerts, Some(&weather_data.location), now_utc);
            self.deliver_alerts(sinks, dispatch);
        }
        // SPS statements already shown as alerts are not repeated.
        let active: Vec<WeatherAlert> = weather_data
            .alerts
            .as_ref()
            .map(|a| a.active(now_utc).into_iter().cloned().collect())
            .unwrap_or_default();
        let events = process_notification_events(
            &mut self.events,
            weather_data,
            settings,
            location,
            products,
            &active,
            &mut self.suppress_startup,
            now,
        );
        self.deliver_events(sinks, events);
        let location_name = location.map_or(weather_data.location.name.as_str(), |l| &l.name);
        self.check_air_quality(
            sinks,
            location_name,
            weather_data.environmental.as_ref(),
            now_utc,
        );
        self.check_pressure_change(sinks, weather_data, location_name, now_utc);
        if play_refresh_sound {
            window_sound(sinks, settings, "data_updated");
        }
    }

    fn deliver_events(&self, sinks: &mut dyn Sinks, events: EventDispatch) {
        for entry in &events.event_center {
            sinks.event_center(entry);
        }
        for toast in &events.toasts {
            self.send(sinks, toast);
        }
    }

    /// `on_notification_event_data_received`.
    pub(crate) fn event_poll(
        &mut self,
        sinks: &mut dyn Sinks,
        weather_data: &WeatherData,
        settings: &AppSettings,
        location: Option<&Location>,
        now: DateTime<Utc>,
    ) {
        if let Some(alerts) = weather_data.alerts.as_ref().filter(|a| a.has_alerts()) {
            tracing::info!(
                "[notify-ui] lightweight poll scheduling alert processing for {} active alert(s)",
                alerts.active(now).len()
            );
        }
        let dispatch = self.alerts.on_event_poll(weather_data, now);
        self.deliver_alerts(sinks, dispatch);
        if location.is_some_and(|location| {
            let polled = &weather_data.location;
            location.name == polled.name
                && location.latitude == polled.latitude
                && location.longitude == polled.longitude
        }) {
            let events = process_discussion_poll(
                &mut self.events,
                weather_data,
                settings,
                self.suppress_startup,
                now,
            );
            self.deliver_events(sinks, events);
        }
    }

    /// Air quality alert for one location: an Event Center line, then the
    /// toast. Nothing happens while air quality alerts are off.
    fn check_air_quality(
        &mut self,
        sinks: &mut dyn Sinks,
        location_name: &str,
        env: Option<&EnvironmentalConditions>,
        now: DateTime<Utc>,
    ) {
        if let Some(n) =
            self.alerts
                .air_quality_notification(&mut self.air_quality, location_name, env, now)
        {
            sinks.event_center(&n.event_center);
            self.send(sinks, &n.toast);
        }
    }

    /// Rapid barometric pressure change alert for one location: an Event Center
    /// line, then the toast. Nothing happens while pressure alerts are off.
    fn check_pressure_change(
        &mut self,
        sinks: &mut dyn Sinks,
        weather_data: &WeatherData,
        location_name: &str,
        now: DateTime<Utc>,
    ) {
        if let Some(n) = self.alerts.pressure_change_notification(
            &mut self.pressure,
            weather_data,
            location_name,
            now,
        ) {
            sinks.event_center(&n.event_center);
            self.send(sinks, &n.toast);
        }
    }

    /// Alerts for saved locations other than the selected one: `event_poll`'s
    /// processing, with the location name leading each toast title, then
    /// the air quality check (its title already names the location). Radio
    /// auto-tune stays with the selected location.
    pub(crate) fn other_locations_poll(
        &mut self,
        sinks: &mut dyn Sinks,
        polls: &[WeatherData],
        now: DateTime<Utc>,
    ) {
        for data in polls {
            let mut dispatch = self.alerts.on_event_poll(data, now);
            dispatch.radio_auto_tune_alerts.clear();
            for toast in &mut dispatch.toasts {
                toast.title = format!("{}: {}", data.location.name, toast.title);
            }
            self.deliver_alerts(sinks, dispatch);
            self.check_air_quality(sinks, &data.location.name, data.environmental.as_ref(), now);
            self.check_pressure_change(sinks, data, &data.location.name, now);
        }
    }

    /// `_check_daily_climate_notification`, after Forecaster Notes loads a
    /// report: unlike the refresh-time check, no Event Center line and no
    /// click action.
    pub(crate) fn daily_climate_from_dialog(
        &mut self,
        sinks: &mut dyn Sinks,
        product: &TextProduct,
        settings: &AppSettings,
        location_name: &str,
        now: DateTime<Utc>,
    ) {
        if !settings.notify_daily_climate_report_update {
            return;
        }
        let Some(event) =
            self.events
                .check_daily_climate_report(Some(product), settings, location_name, now)
        else {
            return;
        };
        let toast = Toast {
            title: event.title,
            message: event.message,
            timeout: EVENT_TOAST_TIMEOUT_SECONDS,
            sound_event: Some(event.sound_event),
            sound_candidates: None,
            play_sound: settings.sound_enabled,
            activation: None,
        };
        self.send(sinks, &toast);
    }
}

/// `play_data_updated_sound` / `play_fetch_error_sound`: the window reads
/// the live settings, not the notifier's.
fn window_sound(sinks: &mut dyn Sinks, settings: &AppSettings, event: &str) {
    if settings.sound_enabled && !sound::is_sound_event_muted(event, &settings.muted_sound_events) {
        sinks.sound(SoundCue::Event {
            pack: settings.sound_pack.clone(),
            event: event.into(),
        });
    }
}

// ---------------------------------------------------------------------------
// The app's side
// ---------------------------------------------------------------------------

thread_local! {
    static NOTIFICATIONS: RefCell<Option<Notifications>> = const { RefCell::new(None) };
}

/// What the flow reads from the app state, copied out so no borrow is held
/// while the sinks run (the radio reads the state).
struct AppContext {
    settings: AppSettings,
    location: Option<Location>,
    products: Arc<ForecastProductService>,
    state_root: PathBuf,
}

fn app_context() -> Option<AppContext> {
    let state = with_state()?;
    let st = state.borrow();
    Some(AppContext {
        settings: st.config.settings.clone(),
        location: st.config.current_location.clone(),
        products: st.products.clone(),
        // Sample-data runs keep their alert history out of the user's.
        state_root: if st.offline {
            std::env::temp_dir().join("accessiweather-offline-state")
        } else {
            st.paths.config_dir.clone()
        },
    })
}

/// Run `f` on the app's [`Notifications`], built on first use.
fn with_notifications<R>(app: &AppContext, f: impl FnOnce(&mut Notifications) -> R) -> R {
    NOTIFICATIONS.with(|n| {
        let mut n = n.borrow_mut();
        let n = n.get_or_insert_with(|| {
            Notifications::new(
                RuntimeState::open(&app.state_root),
                &app.settings,
                Some(aw_audio::player().soundpacks_dir().to_path_buf()),
                Utc::now(),
            )
        });
        f(n)
    })
}

fn invalidate_cached_discussion(products: &ForecastProductService, weather_data: &WeatherData) {
    if let (Some(office), Some(issuance)) = (
        weather_data.location.cwa_office.as_deref(),
        weather_data.discussion_issuance_time,
    ) {
        products.invalidate_older_discussion(office, issuance);
    }
}

/// The text products the refresh pre-warmed for the current location
/// (`_check_hwo_from_cache`, `_check_sps_from_cache`,
/// `_check_daily_climate_from_cache`).
#[derive(Default)]
struct CachedTextProducts {
    hwo: Option<ProductResult>,
    sps: Option<Vec<TextProduct>>,
    daily_climate: Option<TextProduct>,
    spc_mcd: Option<TextProduct>,
    wpc_mpd: Option<TextProduct>,
    spc_outlook: Option<TextProduct>,
    wpc_ero: Option<TextProduct>,
}

impl CachedTextProducts {
    fn peek(service: &ForecastProductService, location: Option<&Location>) -> Self {
        let Some(location) = location else {
            return Self::default();
        };
        let cwa = location.cwa_office.as_deref().filter(|c| !c.is_empty());
        let lat = location.latitude;
        let lon = location.longitude;
        Self {
            hwo: cwa.and_then(|c| service.peek("HWO", c)),
            sps: cwa
                .and_then(|c| service.peek("SPS", c))
                .map(ProductResult::into_products),
            daily_climate: ForecastProductService::daily_climate_station_candidates(location)
                .iter()
                .find_map(|station| service.peek_daily_climate_report(station)),
            spc_mcd: service.peek_iem_spc_mcds(lat, lon),
            wpc_mpd: service.peek_iem_wpc_mpds(lat, lon),
            spc_outlook: service.peek_iem_spc_outlook(lat, lon),
            wpc_ero: service.peek_iem_wpc_outlook(lat, lon),
        }
    }

    fn as_cached(&self) -> CachedProducts<'_> {
        CachedProducts {
            hwo: self.hwo.as_ref().and_then(ProductResult::first),
            sps: self.sps.as_deref(),
            daily_climate: self.daily_climate.as_ref(),
            spc_mcd: self.spc_mcd.as_ref(),
            wpc_mpd: self.wpc_mpd.as_ref(),
            spc_outlook: self.spc_outlook.as_ref(),
            wpc_ero: self.wpc_ero.as_ref(),
        }
    }
}

/// Delivers to the desktop: toasts through the app notifier, sounds through
/// the audio layer, dialogs after the current event, the radio auto-tuner
/// and the main window's Event Center.
struct AppSinks;

impl Sinks for AppSinks {
    fn toast(&mut self, toast: &Toast) {
        aw_audio::soundscape::quiet_for(std::time::Duration::from_secs(8));
        if !crate::lifecycle::with_notifier(|n| n.send(toast)) {
            tracing::warn!(
                "[notify] notifier.send_notification returned False: {:?}",
                toast.title
            );
        }
    }

    fn sound(&mut self, cue: SoundCue) {
        let player = aw_audio::player();
        match cue {
            SoundCue::Event { pack, event } => player.play_event::<&str>(&pack, &event, &[]),
            SoundCue::Candidates { pack, keys } => {
                player.play_candidates::<&str>(&keys, &pack, None, &[])
            }
        }
    }

    fn popup(&mut self, popup: Popup) {
        aw_audio::soundscape::quiet_for(std::time::Duration::from_secs(8));
        // `wx.CallAfter`: the dialogs are modal.
        post_to_ui(move || match popup {
            Popup::Details(alert) => super::show_alert_details(&alert),
            Popup::Summary(alerts) => super::show_alerts_summary(&alerts),
        });
    }

    fn auto_tune(&mut self, alerts: &[WeatherAlert]) {
        if let Some(tuner) = crate::radio::auto_tuner() {
            tuner.tune_for_alerts(alerts);
        }
    }

    fn event_center(&mut self, entry: &EventCenterEntry) {
        mw::append_event_center_entry(&entry.text, Some(&entry.category));
    }
}

/// Called on the UI thread after the main window shows new data and after
/// every lightweight event poll.
pub(crate) fn weather_updated(update: WeatherUpdate<'_>) {
    let Some(app) = app_context() else { return };
    match update {
        WeatherUpdate::Displayed {
            weather_data,
            location_name,
            play_refresh_sound,
        } => {
            super::broadcast::weather_update(weather_data, true);
            tracing::debug!("Weather shown for {location_name}");
            invalidate_cached_discussion(&app.products, weather_data);
            let products = CachedTextProducts::peek(&app.products, app.location.as_ref());
            with_notifications(&app, |n| {
                n.displayed(
                    &mut AppSinks,
                    weather_data,
                    &app.settings,
                    app.location.as_ref(),
                    products.as_cached(),
                    play_refresh_sound,
                    Local::now().fixed_offset(),
                )
            });
        }
        WeatherUpdate::EventPoll { weather_data } => {
            super::broadcast::weather_update(weather_data, false);
            invalidate_cached_discussion(&app.products, weather_data);
            with_notifications(&app, |n| {
                n.event_poll(
                    &mut AppSinks,
                    weather_data,
                    &app.settings,
                    app.location.as_ref(),
                    Utc::now(),
                )
            });
        }
        WeatherUpdate::OtherLocationsPoll { polls } => {
            for poll in polls {
                super::broadcast::weather_update(poll, false);
            }
            with_notifications(&app, |n| {
                n.other_locations_poll(&mut AppSinks, polls, Utc::now())
            });
        }
    }
}

/// `_on_weather_error`'s `fetch_error` sound.
pub(crate) fn on_fetch_error() {
    if let Some(app) = app_context() {
        window_sound(&mut AppSinks, &app.settings, "fetch_error");
    }
}

/// Forecaster Notes loaded `product` as the daily climate report for
/// `location_name` (any thread).
pub(crate) fn on_daily_climate_report_loaded(product: TextProduct, location_name: String) {
    post_to_ui(move || {
        let Some(app) = app_context() else { return };
        with_notifications(&app, |n| {
            n.daily_climate_from_dialog(
                &mut AppSinks,
                &product,
                &app.settings,
                &location_name,
                Utc::now(),
            )
        });
    });
}

/// `refresh_runtime_settings`: the notifier's sound pack and mutes.
pub(crate) fn refresh_notifier_settings() {
    if let Some(app) = app_context() {
        with_notifications(&app, |n| n.refresh_notifier_settings(&app.settings));
    }
}

/// `refresh_runtime_settings`: the alert thresholds, cooldowns and popups.
pub(crate) fn refresh_alert_notification_settings() {
    if let Some(app) = app_context() {
        with_notifications(&app, |n| n.refresh_alert_settings(&app.settings));
    }
}

#[cfg(test)]
mod tests {
    //! Replays `rust/tools/golden/notifywire.py`: the Python main-window
    //! glue over sequences of refreshes, polls, errors, settings saves and
    //! a restart, recording every toast, sound, popup, auto-tune and Event
    //! Center line.

    use super::*;
    use serde_json::{json, Value};

    #[derive(Default)]
    struct Recorded {
        toasts: Vec<Value>,
        sounds: Vec<Value>,
        popups: Vec<Value>,
        radio: Vec<Value>,
        event_center: Vec<Value>,
    }

    fn ids(alerts: &[WeatherAlert]) -> Vec<String> {
        alerts.iter().map(WeatherAlert::unique_id).collect()
    }

    impl Sinks for Recorded {
        fn toast(&mut self, t: &Toast) {
            self.toasts.push(json!({
                "title": t.title,
                "message": t.message,
                "timeout": t.timeout,
                "sound_event": t.sound_event,
                "sound_candidates": t.sound_candidates,
                "play_sound": t.play_sound,
                "activation_arguments": t.activation_arguments(),
            }));
        }

        fn sound(&mut self, cue: SoundCue) {
            self.sounds.push(match cue {
                SoundCue::Event { pack, event } => json!({"event": event, "pack": pack}),
                SoundCue::Candidates { pack, keys } => json!({"candidates": keys, "pack": pack}),
            });
        }

        fn popup(&mut self, popup: Popup) {
            self.popups.push(match popup {
                Popup::Details(a) => json!({"details": a.unique_id()}),
                Popup::Summary(a) => json!({"summary": ids(&a)}),
            });
        }

        fn auto_tune(&mut self, alerts: &[WeatherAlert]) {
            self.radio.push(json!(ids(alerts)));
        }

        fn event_center(&mut self, e: &EventCenterEntry) {
            self.event_center
                .push(json!({"category": e.category, "text": e.text}));
        }
    }

    fn from<T: serde::de::DeserializeOwned>(v: &Value) -> T {
        serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{e}: {v}"))
    }

    fn time(v: &Value) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap()
    }

    /// The cache `_pre_warm_products_for_location` left for this step.
    fn products(step: &Value) -> CachedTextProducts {
        let one = |v: &Value| (!v.is_null()).then(|| from::<TextProduct>(v));
        let stations = step["cli_stations"].as_array().cloned().unwrap_or_default();
        CachedTextProducts {
            hwo: step.get("hwo").map(|v| ProductResult::One(one(v))),
            sps: step.get("sps").map(from),
            daily_climate: stations
                .iter()
                .find_map(|s| one(&step["cli_cache"][s.as_str().unwrap()])),
            ..CachedTextProducts::default()
        }
    }

    #[test]
    fn notification_sequences_match_python() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/golden/notifywire/sequences.json");
        let scenarios: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for sc in scenarios.as_array().unwrap() {
            let dir = tempfile::tempdir().unwrap();
            let mut settings: AppSettings = from(&sc["settings"]);
            let home: Location = from(&sc["location"]);
            let steps = sc["steps"].as_array().unwrap();
            let open = |settings: &AppSettings, now: &Value| {
                Notifications::new(
                    RuntimeState::open(dir.path()),
                    settings,
                    None,
                    time(now).with_timezone(&Utc),
                )
            };
            let mut n = open(&settings, &steps[0]["now"]);
            let results = sc["results"].as_array().unwrap();
            assert_eq!(results.len(), steps.len());
            for (i, (step, expected)) in steps.iter().zip(results).enumerate() {
                let now = time(&step["now"]).with_timezone(&Utc);
                let mut rec = Recorded::default();
                match step["kind"].as_str().unwrap() {
                    "restart" => n = open(&settings, &step["now"]),
                    "settings" => {
                        settings = from(&step["settings"]);
                        n.refresh_notifier_settings(&settings);
                        n.refresh_alert_settings(&settings);
                    }
                    "displayed" => {
                        let location: Option<Location> = from(&step["location"]);
                        let cached = products(step);
                        n.displayed(
                            &mut rec,
                            &from(&step["weather"]),
                            &settings,
                            location.as_ref(),
                            cached.as_cached(),
                            step["play_refresh_sound"].as_bool().unwrap(),
                            time(&expected["local_now"]),
                        );
                    }
                    "poll" => n.event_poll(
                        &mut rec,
                        &from(&step["weather"]),
                        &settings,
                        Some(&home),
                        now,
                    ),
                    "error" => window_sound(&mut rec, &settings, "fetch_error"),
                    "climate_dialog" => n.daily_climate_from_dialog(
                        &mut rec,
                        &from(&step["product"]),
                        &settings,
                        &home.name,
                        now,
                    ),
                    other => panic!("unknown step kind {other}"),
                }
                let ctx = format!("{} step {i} ({})", sc["name"], step["kind"]);
                for (key, got) in [
                    ("toasts", rec.toasts),
                    ("sounds", rec.sounds),
                    ("popups", rec.popups),
                    ("radio", rec.radio),
                    ("event_center", rec.event_center),
                ] {
                    assert_eq!(Value::Array(got), expected[key], "{ctx}: {key}");
                }
            }
        }
    }

    #[test]
    fn nws_reissues_share_notification_state_across_poll_and_refresh() {
        use aw_core::alert_lifecycle::diff_alerts;
        use aw_core::model::WeatherAlerts;

        let location = Location::new("Home", 39.0, -75.0);
        let start: DateTime<Utc> = "2026-10-20T14:00:00Z".parse().unwrap();
        let later = start + chrono::Duration::minutes(10);
        let settings = AppSettings::default();
        for (changed, poll_first) in [(true, true), (true, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let mut notifications =
                Notifications::new(RuntimeState::open(dir.path()), &settings, None, start);
            let mut original = WeatherAlert::new("Flood Watch", "Initial description");
            original.id = Some("https://api.weather.gov/alerts/urn:a".into());
            original.source = Some("NWS".into());
            original.severity = "Moderate".into();
            original.event = Some("Flood Watch".into());
            original.sent = Some(start.fixed_offset());
            original.expires = Some((later + chrono::Duration::hours(1)).fixed_offset());
            let initial = WeatherAlerts {
                alerts: vec![original.clone()],
            };
            let mut data = WeatherData::new(location.clone());
            let display = |n: &mut Notifications,
                           rec: &mut Recorded,
                           data: &WeatherData,
                           now: DateTime<Utc>| {
                n.displayed(
                    rec,
                    data,
                    &settings,
                    Some(&location),
                    CachedProducts::default(),
                    false,
                    now.fixed_offset(),
                );
            };
            let poll = |n: &mut Notifications,
                        rec: &mut Recorded,
                        data: &WeatherData,
                        now: DateTime<Utc>| {
                n.event_poll(rec, data, &settings, Some(&location), now);
            };
            data.alerts = Some(initial.clone());
            let mut rec = Recorded::default();
            display(&mut notifications, &mut rec, &data, start);
            assert_eq!(rec.toasts.len(), 1);
            rec.toasts.clear();

            let mut update = original;
            update.id = Some("urn:b".into());
            update.message_type = Some("Update".into());
            update.sent = Some(later.fixed_offset());
            update.references = vec!["urn:a".into()];
            update
                .reference_sent_times
                .insert("urn:a".into(), start.fixed_offset());
            update.expires = update
                .expires
                .map(|time| time + chrono::Duration::minutes(15));
            if changed {
                update.description = "Changed description".into();
            }
            data.alerts = Some(WeatherAlerts {
                alerts: vec![update],
            });
            let diff = diff_alerts(Some(&initial), data.alerts.as_ref(), None, later);
            assert!(diff.new_alerts.is_empty());
            assert_eq!(diff.updated_alerts.len(), usize::from(changed));
            assert!(diff.extended_alerts.is_empty());
            data.alert_lifecycle_diff = Some(diff);
            if poll_first {
                poll(&mut notifications, &mut rec, &data, later);
                display(&mut notifications, &mut rec, &data, later);
            } else {
                display(&mut notifications, &mut rec, &data, later);
                poll(&mut notifications, &mut rec, &data, later);
            }
            assert_eq!(rec.toasts.len(), usize::from(changed));
            if changed {
                assert_eq!(rec.toasts[0]["title"], "UPDATED MODERATE: Flood Watch");
                assert_eq!(
                    rec.toasts[0]["activation_arguments"],
                    "accessiweather-toast:kind=alert_details&alert_id=urn%3Ab"
                );
            }
            let previous = data.alerts.clone();
            let cancellation = &mut data.alerts.as_mut().unwrap().alerts[0];
            cancellation.id = Some("urn:cancel".into());
            cancellation.message_type = Some("Cancel".into());
            cancellation.description = "Cancelled".into();
            let cancelled = ["urn:b".into()].into_iter().collect();
            let cancel_time = later + chrono::Duration::minutes(10);
            data.alert_lifecycle_diff = Some(diff_alerts(
                previous.as_ref(),
                data.alerts.as_ref(),
                Some(&cancelled),
                cancel_time,
            ));
            rec.toasts.clear();
            poll(&mut notifications, &mut rec, &data, cancel_time);
            assert_eq!(rec.toasts.len(), 1);
            assert_eq!(rec.toasts[0]["title"], "CANCELLED: Flood Watch");
        }
    }

    #[test]
    fn discussion_poll_notifies_before_full_refresh_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = AppSettings {
            notify_discussion_update: true,
            sound_enabled: false,
            ..AppSettings::default()
        };
        let location = Location::new("Home", 39.0, -75.0);
        let first: DateTime<FixedOffset> = "2026-10-20T14:35:00+00:00".parse().unwrap();
        let mut n = Notifications::new(
            RuntimeState::open(dir.path()),
            &settings,
            None,
            first.with_timezone(&Utc),
        );
        let mut rec = Recorded::default();
        let mut data = WeatherData::new(location.clone());
        data.discussion_issuance_time = Some(first);
        data.discussion = Some("Initial forecast discussion.".into());
        n.displayed(
            &mut rec,
            &data,
            &settings,
            Some(&location),
            CachedProducts::default(),
            false,
            first,
        );
        assert!(rec.toasts.is_empty());
        assert!(rec.event_center.is_empty());

        let next = first + chrono::Duration::minutes(1);
        data.discussion_issuance_time = Some(next);
        data.discussion = Some("An updated forecast discussion.".into());
        settings.notify_discussion_update = false;
        n.event_poll(
            &mut rec,
            &data,
            &settings,
            Some(&location),
            next.with_timezone(&Utc),
        );
        assert!(rec.toasts.is_empty());
        assert!(rec.event_center.is_empty());

        settings.notify_discussion_update = true;
        n.event_poll(
            &mut rec,
            &data,
            &settings,
            Some(&location),
            next.with_timezone(&Utc),
        );
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.toasts[0]["title"], "Forecast Discussion Updated");
        assert_eq!(rec.toasts[0]["sound_event"], "discussion_update");
        assert_eq!(rec.event_center.len(), 1);
        assert_eq!(
            rec.event_center[0]["category"],
            "Forecast Discussion Updated"
        );

        n.displayed(
            &mut rec,
            &data,
            &settings,
            Some(&location),
            CachedProducts::default(),
            false,
            next + chrono::Duration::minutes(1),
        );
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.event_center.len(), 1);
    }

    fn poor_air(location: &str) -> WeatherData {
        let mut data = WeatherData::new(Location::new(location, 48.8566, 2.3522));
        data.environmental = Some(EnvironmentalConditions {
            air_quality_index: Some(65.0),
            air_quality_category: Some("Poor".into()),
            air_quality_index_standard: Some(aw_core::model::AqiStandard::European),
            ..EnvironmentalConditions::default()
        });
        data
    }

    fn air_quality_settings() -> AppSettings {
        AppSettings {
            air_quality_alerts_enabled: true,
            air_quality_alert_threshold_european: "poor".into(),
            ..AppSettings::default()
        }
    }

    #[test]
    fn displayed_air_quality_reaching_the_level_notifies_once() {
        let dir = tempfile::tempdir().unwrap();
        let settings = air_quality_settings();
        let now: DateTime<FixedOffset> = "2026-10-20T14:00:00+02:00".parse().unwrap();
        let mut n = Notifications::new(
            RuntimeState::open(dir.path()),
            &settings,
            None,
            now.with_timezone(&Utc),
        );
        let data = poor_air("Paris");
        let location = data.location.clone();
        let mut rec = Recorded::default();
        let show = |rec: &mut Recorded, n: &mut Notifications, at| {
            n.displayed(
                rec,
                &data,
                &settings,
                Some(&location),
                CachedProducts::default(),
                false,
                at,
            )
        };
        show(&mut rec, &mut n, now);
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.toasts[0]["title"], "Air quality alert: Paris");
        assert_eq!(
            rec.toasts[0]["message"],
            "European AQI 65 (Poor) in Paris, at or above your alert level of Poor."
        );
        assert_eq!(
            rec.toasts[0]["sound_candidates"],
            json!(["air_quality_alert", "air_quality"])
        );
        assert_eq!(
            rec.sounds,
            [json!({"candidates": ["air_quality_alert", "air_quality"], "pack": "default"})]
        );
        assert_eq!(rec.event_center[0]["category"], "Air quality alert: Paris");

        // Still Poor on the next refresh: quiet.
        let mut rec = Recorded::default();
        show(&mut rec, &mut n, now + chrono::Duration::minutes(30));
        assert!(rec.toasts.is_empty());

        // Turned off: nothing at all.
        let off = AppSettings::default();
        let mut quiet = Notifications::new(
            RuntimeState::open(tempfile::tempdir().unwrap().path()),
            &off,
            None,
            now.with_timezone(&Utc),
        );
        let mut rec = Recorded::default();
        quiet.displayed(
            &mut rec,
            &poor_air("Lyon"),
            &off,
            None,
            CachedProducts::default(),
            false,
            now,
        );
        assert!(rec.toasts.is_empty() && rec.event_center.is_empty());
    }

    #[test]
    fn other_locations_poll_checks_air_quality() {
        let dir = tempfile::tempdir().unwrap();
        let settings = air_quality_settings();
        let now: DateTime<Utc> = "2026-10-20T12:00:00Z".parse().unwrap();
        let mut n = Notifications::new(RuntimeState::open(dir.path()), &settings, None, now);
        let mut rec = Recorded::default();
        let mut lyon = poor_air("Lyon");
        lyon.alerts = Some(aw_core::model::WeatherAlerts::default());
        n.other_locations_poll(&mut rec, &[lyon], now);
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.toasts[0]["title"], "Air quality alert: Lyon");
    }

    #[test]
    fn unchanged_reissue_notifies_newly_affected_saved_location_once() {
        use aw_core::model::WeatherAlerts;

        let dir = tempfile::tempdir().unwrap();
        let now: DateTime<Utc> = "2026-10-20T14:00:00Z".parse().unwrap();
        let settings = AppSettings {
            alert_notifications_all_locations: true,
            ..Default::default()
        };
        let mut notifications =
            Notifications::new(RuntimeState::open(dir.path()), &settings, None, now);
        let mut original = WeatherAlert::new("Flood Watch", "Flooding possible");
        original.id = Some("urn:a".into());
        original.source = Some("NWS".into());
        original.event = Some("Flood Watch".into());
        original.severity = "Moderate".into();
        original.sent = Some(now.fixed_offset());
        let home = Location::new("Home", 39.0, -75.0);
        let mut data = WeatherData::new(home.clone());
        data.alerts = Some(WeatherAlerts {
            alerts: vec![original.clone()],
        });
        let mut rec = Recorded::default();
        notifications.event_poll(&mut rec, &data, &settings, Some(&home), now);
        assert_eq!(rec.toasts.len(), 1);

        let later = now + chrono::Duration::minutes(10);
        let mut notifications =
            Notifications::new(RuntimeState::open(dir.path()), &settings, None, later);
        let mut reissue = original;
        reissue.id = Some("urn:b".into());
        reissue.references = vec!["urn:a".into()];
        reissue.sent = Some(later.fixed_offset());
        data.alerts = Some(WeatherAlerts {
            alerts: vec![reissue],
        });
        rec.toasts.clear();
        notifications.event_poll(&mut rec, &data, &settings, Some(&home), later);
        assert!(rec.toasts.is_empty());
        data.location = Location::new("Work", 40.0, -75.0);
        notifications.other_locations_poll(&mut rec, std::slice::from_ref(&data), later);
        notifications.other_locations_poll(
            &mut rec,
            &[data],
            later + chrono::Duration::minutes(10),
        );
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.toasts[0]["title"], "Work: MODERATE ALERT: Flood Watch");
    }

    #[test]
    fn other_locations_poll_names_the_location_and_skips_auto_tune() {
        // "session" step 2: a poll issues a Tornado Warning with auto-tune.
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/golden/notifywire/sequences.json");
        let scenarios: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let sc = scenarios
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "session")
            .unwrap();
        let (steps, results) = (&sc["steps"], &sc["results"]);
        let dir = tempfile::tempdir().unwrap();
        let settings: AppSettings = from(&sc["settings"]);
        let start = time(&steps[0]["now"]).with_timezone(&Utc);
        let mut n = Notifications::new(RuntimeState::open(dir.path()), &settings, None, start);
        let location: Option<Location> = from(&steps[0]["location"]);
        let cached = products(&steps[0]);
        n.displayed(
            &mut Recorded::default(),
            &from(&steps[0]["weather"]),
            &settings,
            location.as_ref(),
            cached.as_cached(),
            false,
            time(&results[0]["local_now"]),
        );

        let poll_now = time(&steps[1]["now"]).with_timezone(&Utc);
        n.event_poll(
            &mut Recorded::default(),
            &from(&steps[1]["weather"]),
            &settings,
            location.as_ref(),
            poll_now,
        );

        let weather: WeatherData = from(&steps[2]["weather"]);
        let mut rec = Recorded::default();
        let now = time(&steps[2]["now"]).with_timezone(&Utc);
        n.other_locations_poll(&mut rec, std::slice::from_ref(&weather), now);

        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(
            rec.toasts[0]["title"],
            format!("{}: EXTREME ALERT: Tornado Warning", weather.location.name)
        );
        assert!(rec.radio.is_empty());
    }

    #[test]
    fn displayed_rapid_pressure_change_notifies_once() {
        let dir = tempfile::tempdir().unwrap();
        let settings = AppSettings {
            pressure_change_alerts_enabled: true,
            pressure_change_alert_direction: "falling".into(),
            pressure_change_alert_threshold_mb: 4.0,
            pressure_change_alert_hours: 3,
            temperature_unit: "c".into(),
            ..AppSettings::default()
        };
        let now: DateTime<FixedOffset> = "2026-10-20T14:00:00+02:00".parse().unwrap();
        let mut n = Notifications::new(
            RuntimeState::open(dir.path()),
            &settings,
            None,
            now.with_timezone(&Utc),
        );
        let loc = Location {
            name: "Paris".into(),
            latitude: 48.8566,
            longitude: 2.3522,
            country_code: Some("FR".into()),
            ..Location::default()
        };
        let mut p3 = aw_core::model::HourlyForecastPeriod::new(now + chrono::Duration::hours(3));
        p3.pressure_mb = Some(1009.0);
        let data = WeatherData {
            location: loc.clone(),
            current: Some(aw_core::model::CurrentConditions {
                pressure_mb: Some(1015.0),
                ..aw_core::model::CurrentConditions::default()
            }),
            hourly_forecast: Some(aw_core::model::HourlyForecast {
                periods: vec![p3],
                generated_at: None,
                summary: None,
            }),
            ..WeatherData::default()
        };
        let mut rec = Recorded::default();
        n.displayed(
            &mut rec,
            &data,
            &settings,
            Some(&loc),
            CachedProducts::default(),
            false,
            now,
        );
        assert_eq!(rec.toasts.len(), 1);
        assert_eq!(rec.toasts[0]["title"], "Pressure falling fast: Paris");
        assert_eq!(
            rec.toasts[0]["message"],
            "Air pressure in Paris is forecast to fall 6.0 hPa over the next 3 hours (1015.0 to 1009.0 hPa)."
        );
        assert_eq!(
            rec.toasts[0]["sound_candidates"],
            json!(["pressure_alert", "notify"])
        );
        assert_eq!(
            rec.event_center[0]["category"],
            "Pressure falling fast: Paris"
        );

        // Next refresh still falling: stays quiet.
        let mut rec = Recorded::default();
        n.displayed(
            &mut rec,
            &data,
            &settings,
            Some(&loc),
            CachedProducts::default(),
            false,
            now + chrono::Duration::minutes(15),
        );
        assert!(rec.toasts.is_empty());
    }
}
