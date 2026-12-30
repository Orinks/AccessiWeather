//! One transcript per playback cycle. Background completions cannot update a reopened dialog.
mod music;
use super::{
    forecast_products::{self as worker, ai_summary},
    main_window::window,
};
use crate::{app::with_state, screen_reader::announce};
use aw_core::{
    display::{
        measurement::format_forecast_temperature, units::resolve_temperature_unit_preference,
        WeatherPresenter,
    },
    model::WeatherData,
    settings::AppSettings,
};
use local_tts_core::{catalog, kokoro::Kokoro, Language, SynthesisRequest, Synthesizer};
use music::{Music, TRACKS};
use rodio::Player;
use std::{
    cell::RefCell,
    path::Path,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};
use wxdragon::prelude::*;

const PACKAGE: &str = "kokoro-en-q8";
const VOICES: [(&str, &str); 4] = [
    ("Heart, US", "af_heart"),
    ("Michael, US", "am_michael"),
    ("Emma, UK", "bf_emma"),
    ("George, UK", "bm_george"),
];

fn spoken_units(text: &str) -> String {
    // Use word boundaries so a unit such as mi cannot change "midnight".
    static UNITS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(-?\d+(?:\.\d+)?)\s*(%|(?:°F|°C|mph|km/h|kph|m/s|inHg|hPa|mi|km)\b)",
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
                "mi" => "miles",
                "km" => "kilometers",
                _ => "percent",
            };
            format!("{value} {unit}")
        })
        .into_owned()
}

fn measurement(label: &str, value: &str) -> String {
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
fn period_temperature(value: &str) -> String {
    let value = spoken_units(value);
    if let Some((hi, lo)) = value.split_once(" / ") {
        format!("A high of {hi} and a low of {lo}.")
    } else {
        format!("{value}.")
    }
}

fn script(
    data: &WeatherData,
    settings: &AppSettings,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let mut lines = vec![format!(
        "AccessiWeather. Local forecast for {}.",
        data.location.name
    )];
    if data.stale {
        lines.push("This is a saved report. Conditions may have changed.".into());
    }
    if let Some(alerts) = &data.alerts {
        let mut active = alerts.active(now);
        active.retain(|a| !a.is_nws_cancellation());
        active.sort_by_key(|a| std::cmp::Reverse(a.severity_priority()));
        let mut names = Vec::new();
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
    if let Some(current) = WeatherPresenter::new(settings).present_current(
        data.current.as_ref(),
        &data.location,
        data.environmental.as_ref(),
        &data.trend_insights,
        data.hourly_forecast.as_ref(),
        data.alerts.as_ref(),
    ) {
        lines.push(format!(
            "Current conditions, {}.",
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
    let units =
        resolve_temperature_unit_preference(&settings.temperature_unit, Some(&data.location));
    if let Some(f) = &data.forecast {
        for p in f
            .periods
            .iter()
            .filter(|p| p.end_time.is_none_or(|t| t > now))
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
        }
    }
    lines.join("\n\n")
}

const CLOSING: &str = "That's your local forecast from AccessiWeather.";
const COMMENTARY: &str = "\n\nAI commentary. Check official forecasts for details.\n\n";

#[derive(Default)]
struct Report {
    forecast: String,
    radar: Option<String>,
    commentary: Option<String>,
}
impl Report {
    fn text(&self) -> String {
        let mut text = self.forecast.clone();
        if let Some(radar) = &self.radar {
            text.push_str("\n\n");
            text.push_str(radar);
        }
        text.push_str("\n\n");
        text.push_str(CLOSING);
        if let Some(ai) = &self.commentary {
            text.push_str(COMMENTARY);
            text.push_str(ai);
        }
        text
    }
}

const PREFS: &str = "local_broadcast";

#[derive(Clone, Copy, Debug, PartialEq)]
struct Preferences {
    narrator: usize,
    track: usize,
    voice: u8,
    music: u8,
}
impl Preferences {
    fn read(v: &serde_json::Value) -> Self {
        let percent = |key: &str, default| {
            v[key]
                .as_u64()
                .filter(|&n| n <= 100)
                .map_or(default, |n| n as u8)
        };
        Self {
            narrator: VOICES
                .iter()
                .position(|(_, id)| v["narrator"] == *id)
                .unwrap_or(0),
            track: TRACKS
                .iter()
                .position(|track| v["track"] == track.id)
                .unwrap_or(0),
            voice: percent("voice", 90),
            music: percent("music", 0),
        }
    }
    fn value(self) -> serde_json::Value {
        serde_json::json!({
            "narrator": VOICES[self.narrator].1,
            "track": TRACKS[self.track].id,
            "voice": self.voice,
            "music": self.music
        })
    }
}

fn phrases(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let mut phrase = String::new();
        for word in line.split_whitespace() {
            if !phrase.is_empty()
                && (phrase.len() + 1 + word.len() > 200
                    || phrase.ends_with(['.', '!', '?']) && phrase.len() > 65)
            {
                out.push(std::mem::take(&mut phrase));
            }
            if !phrase.is_empty() {
                phrase.push(' ');
            }
            for ch in word.chars() {
                if phrase.len() + ch.len_utf8() > 200 {
                    out.push(std::mem::take(&mut phrase));
                }
                phrase.push(ch);
            }
        }
        if !phrase.is_empty() {
            out.push(phrase);
        }
    }
    out
}

#[derive(Default)]
struct Job {
    stop: AtomicBool,
    playback: bool,
    // Only an actual spoken cycle owns a fixed transcript.
    narration: bool,
    continuous: bool,
    track: AtomicU8,
    voice: AtomicU8,
    music: AtomicU8,
    paused: AtomicBool,
    ai: aw_ai::CancelToken,
}
impl Job {
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.ai.cancel();
    }
    fn update_players(&self, voice: &Player, bed: &mut Music, level: f32) -> Result<bool, String> {
        let paused = self.paused.load(Ordering::Acquire);
        voice.set_volume(f32::from(self.voice.load(Ordering::Relaxed)) / 100.0);
        if paused {
            voice.pause();
        } else {
            voice.play();
        }
        bed.update(
            self.track.load(Ordering::Relaxed) as usize,
            self.music.load(Ordering::Relaxed),
            level,
            paused,
        )?;
        Ok(!paused)
    }

    fn interrupt<'a>(
        &self,
        old: &[(String, String)],
        current: &'a [(String, String)],
    ) -> Option<&'a str> {
        if !self.playback {
            return None;
        }
        let (_, name) = current.iter().find(|item| !old.contains(item))?;
        self.cancel();
        Some(name)
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

thread_local! {
    static OPEN:RefCell<std::rc::Weak<Broadcast>>=RefCell::default();
}

fn urgent(data: &WeatherData, now: chrono::DateTime<chrono::Utc>) -> Vec<(String, String)> {
    data.alerts
        .iter()
        .flat_map(|a| a.active(now))
        .filter(|a| {
            !a.is_nws_cancellation()
                && (a.severity_priority() >= 4
                    || a.urgency.eq_ignore_ascii_case("immediate")
                    || a.event.as_deref().is_some_and(|n| n.ends_with(" Warning")))
        })
        .map(|a| {
            (
                a.unique_id(),
                a.event.clone().unwrap_or_else(|| a.title.clone()),
            )
        })
        .collect()
}

// Called before the usual display, popup, radio and notification paths.
pub(super) fn weather_update(data: &WeatherData, full: bool) {
    let Some(ui) = OPEN.with(|o| o.borrow().upgrade()) else {
        return;
    };
    if !ui.matches(&data.location) {
        return;
    }
    if full {
        ui.weather.replace(data.clone());
        ui.received.set(std::time::Instant::now());
    } else if data.alerts.is_some() {
        ui.weather.borrow_mut().alerts.clone_from(&data.alerts);
    } else {
        return;
    }
    if !ui.speaking() {
        ui.rebuild();
    }
    let current = urgent(data, chrono::Utc::now());
    let old = ui.warnings.replace(current.clone());
    let active = ui.active.borrow().clone();
    if let Some(job) = active {
        if let Some(name) = job.interrupt(&old, &current) {
            ui.stop();
            ui.rebuild();
            status(
                ui.label,
                &format!("Broadcast stopped for {name}. Check Weather Alerts."),
            );
        }
    }
}

struct Broadcast {
    weather: RefCell<WeatherData>,
    warnings: RefCell<Vec<(String, String)>>,
    received: std::cell::Cell<std::time::Instant>,
    place: aw_core::Location,
    offline: bool,
    settings: AppSettings,
    dir: std::path::PathBuf,
    radar_access: crate::app::RadarAccess,
    radar_checked: std::cell::Cell<Option<chrono::DateTime<chrono::Utc>>>,

    id: u64,
    report: RefCell<Report>,
    transcript: TextCtrl,
    label: StaticText,
    radar_status: StaticText,
    radar: RefCell<Option<Arc<AtomicBool>>>,
    active: RefCell<Option<Arc<Job>>>,
    choice: Choice,
    track: Choice,
    music_toggle: Button,
    voice: SpinCtrl,
    music: SpinCtrl,
}

fn status(label: StaticText, msg: &str) {
    label.set_label(msg);
    announce(msg);
}
enum Task {
    Playback(bool),
    Download,
    Commentary,
}

impl Broadcast {
    fn speaking(&self) -> bool {
        self.active.borrow().as_ref().is_some_and(|j| j.narration)
    }

    fn matches(&self, place: &aw_core::Location) -> bool {
        self.place.name == place.name
            && self.place.latitude == place.latitude
            && self.place.longitude == place.longitude
    }

    fn rebuild(&self) {
        let now = chrono::Utc::now();
        let data = self.weather.borrow();
        let mut forecast = script(&data, &self.settings, now);
        if self.offline {
            forecast.insert_str(0, "Sample weather. Not current conditions.\n\n");
        } else if self.received.get().elapsed() >= Duration::from_secs(1800) {
            forecast.insert_str(
                0,
                "No weather update has arrived in this window for at least 30 minutes.\n\n",
            );
        }
        let mut report = self.report.borrow_mut();
        if report.forecast != forecast {
            report.forecast = forecast;
            report.commentary = None;
        }
        let radar_now = self.radar_access.clock.now();
        if self
            .radar_checked
            .get()
            .is_some_and(|t| radar_now - t >= chrono::Duration::minutes(15))
        {
            report.radar = Some("Radar snapshot expired. Check Local Radar.".into());
        }
        drop(report);
        self.render();
    }

    fn next_text(&self) -> Option<String> {
        if !with_state().is_some_and(|s| {
            s.borrow()
                .config
                .current_location
                .as_ref()
                .is_some_and(|l| self.matches(l))
        }) {
            self.stop();
            status(self.label, "Location changed. Reopen the broadcast.");
            return None;
        }
        self.rebuild();
        if self
            .radar_checked
            .get()
            .is_none_or(|t| self.radar_access.clock.now() - t >= chrono::Duration::minutes(15))
        {
            self.check_radar();
        }
        Some(self.report.borrow().text())
    }

    fn start(&self, continuous: bool, selection: bool) {
        if self.active.borrow().is_some() {
            announce("Stop the current task first.");
            return;
        }
        let prefs = self.preferences();
        if prefs.voice == 0 && prefs.music == 0 {
            status(
                self.label,
                "Both volumes are muted. Raise a volume to play.",
            );
            return;
        }
        let selected = selection.then(|| {
            (
                self.transcript.get_value(),
                self.transcript.get_string_selection(),
            )
        });
        let Some(mut text) = self.next_text() else {
            return;
        };
        if let Some((before, part)) = selected {
            if before != self.transcript.get_value() {
                status(self.label, "Report updated. Select the text again.");
                return;
            }
            if part.trim().is_empty() || prefs.voice == 0 {
                status(
                    self.label,
                    "Select transcript text and raise voice volume to play a selection.",
                );
                return;
            }
            text = part;
        }
        let speaker = VOICES[prefs.narrator].1;
        let dir = self.dir.clone();
        let id = self.id;
        self.run(Task::Playback(continuous), move |job| {
            if prefs.voice == 0 {
                music_only(job)?;
            } else {
                play(&dir, &text, speaker, job, id)?;
            }
            Ok(("Broadcast finished.", None))
        });
    }

    fn check_radar(&self) {
        let Some(http) = self.radar_access.http.clone() else {
            self.radar_status
                .set_label("Sample mode. Live radar, downloads and AI are off.");
            return;
        };
        if !super::local_radar::covered(&self.place) {
            self.radar_status
                .set_label("No radar source covers this location.");
            return;
        }
        if self.radar.borrow().is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.radar.replace(Some(cancel.clone()));
        let place = self.place.clone();
        let twelve = self.settings.time_format_12hour;
        let access = self.radar_access.clone();
        worker::in_background::<Broadcast, _>(
            self.id,
            move || {
                let snapshot =
                    super::local_radar::load(&*http, &place, access.clock, &access.cache, &cancel);
                (cancel, snapshot)
            },
            move |ui, (cancel, snapshot)| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let (time, radar, msg) =
                    snapshot.broadcast(&ui.place, twelve, ui.radar_access.clock);
                ui.radar.take();
                ui.radar_checked.set(Some(time));
                ui.report.borrow_mut().radar = Some(radar);
                if ui.speaking() {
                    ui.radar_status
                        .set_label(&format!("{msg} Changes apply next play."));
                } else {
                    ui.render();
                    status(ui.radar_status, msg);
                }
            },
        );
    }
    fn preferences(&self) -> Preferences {
        Preferences {
            narrator: self
                .choice
                .get_selection()
                .map(|n| n as usize)
                .filter(|&i| i < VOICES.len())
                .unwrap_or(0),
            track: self
                .track
                .get_selection()
                .map(|n| n as usize)
                .filter(|&i| i < TRACKS.len())
                .unwrap_or(0),
            voice: self.voice.value().clamp(0, 100) as u8,
            music: self.music.value().clamp(0, 100) as u8,
        }
    }

    fn apply_audio(&self) {
        let prefs = self.preferences();
        self.music_toggle.set_label(&music_button(prefs.music));
        if let Some(job) = self.active.borrow().as_ref() {
            job.track.store(prefs.track as u8, Ordering::Relaxed);
            job.voice.store(prefs.voice, Ordering::Relaxed);
            job.music.store(prefs.music, Ordering::Relaxed);
        }
    }

    fn render(&self) {
        let text = self.report.borrow().text();
        if self.transcript.get_value() != text {
            let (from, to) = self.transcript.get_selection();
            self.transcript.set_value(&text);
            self.transcript.set_selection(from, to);
        }
    }

    fn stop(&self) {
        if let Some(job) = self.active.take() {
            job.cancel();
        }
        if let Some(cancel) = self.radar.take() {
            cancel.store(true, Ordering::Release);
            self.radar_status.set_label("Radar check stopped.");
        }
    }

    fn run(
        &self,
        task: Task,
        work: impl FnOnce(&Arc<Job>) -> Result<(&'static str, Option<String>), String> + Send + 'static,
    ) {
        if self.active.borrow().is_some() {
            announce("Stop the current task first.");
            return;
        }
        let prefs = self.preferences();
        let job = Arc::new(Job {
            playback: matches!(task, Task::Playback(_)),
            narration: matches!(task, Task::Playback(_)) && prefs.voice > 0,
            continuous: matches!(task, Task::Playback(true)),
            track: AtomicU8::new(prefs.track as u8),
            voice: AtomicU8::new(prefs.voice),
            music: AtomicU8::new(prefs.music),
            ..Default::default()
        });
        let original =
            matches!(task, Task::Commentary).then(|| self.report.borrow().forecast.clone());
        self.active.replace(Some(job.clone()));
        status(
            self.label,
            match task {
                Task::Playback(_) if prefs.voice == 0 => {
                    "Music only. Raise voice and restart to hear narration."
                }
                Task::Playback(true) => "Preparing continuous broadcast.",
                Task::Playback(false) => "Preparing narration.",
                Task::Download => "Downloading voices.",
                Task::Commentary => "Requesting commentary.",
            },
        );
        let running = job.clone();
        worker::in_background::<Self, _>(
            self.id,
            move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&running)))
                    .unwrap_or_else(|_| Err("Broadcast task failed. Please try again.".into()))
            },
            move |ui, result| {
                if job.stopped() {
                    return;
                }
                ui.active.take();
                ui.rebuild();
                match result {
                    Ok((msg, summary)) => {
                        if let Some(summary) = summary {
                            if original.as_ref() != Some(&ui.report.borrow().forecast) {
                                status(ui.label, "Forecast changed. Earlier commentary discarded.");
                                return;
                            }
                            ui.report.borrow_mut().commentary = Some(summary);
                            ui.render();
                        }
                        status(ui.label, msg);
                    }
                    Err(e) => status(ui.label, &e),
                }
            },
        );
    }
}
const ENABLE_LEVEL: u8 = 70;

fn music_button(volume: u8) -> String {
    if volume == 0 {
        format!("Music off. &Enable at {ENABLE_LEVEL}%")
    } else {
        format!("Music at {volume}%. Mut&e music")
    }
}

fn music_only(job: &Job) -> Result<(), String> {
    let device = aw_audio::output::open_sink()
        .map_err(|_| "No audio output available. Check your playback device and retry.")?;
    let voice = Player::connect_new(device.mixer());
    let mut bed = Music::new(device.mixer(), job.continuous);
    while !job.stopped() && !bed.finished() {
        if !job.continuous && !bed.ready() && job.music.load(Ordering::Relaxed) == 0 {
            break;
        }
        job.update_players(&voice, &mut bed, music::FULL)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    bed.stop();
    Ok(())
}

fn play(dir: &Path, text: &str, speaker: &str, job: &Arc<Job>, id: u64) -> Result<(), String> {
    if !dir.join("model.onnx").is_file() {
        return Err("Download the English voice pack first.".into());
    }
    if job.stopped() {
        return Ok(());
    }
    let mut engine = Kokoro::load(dir)
        .map_err(|_| "Cannot load the English voice pack. Check the installation.")?;
    engine
        .set_fallback(true)
        .map_err(|_| "Could not prepare English pronunciation.")?;
    if job.stopped() {
        return Ok(());
    }
    let device = aw_audio::output::open_sink()
        .map_err(|_| "No audio output available. Check your playback device and retry.")?;
    let voice = Player::connect_new(device.mixer());
    let mut bed = Music::new(device.mixer(), true);
    let mut level = 0.0_f32;
    let mut script = text.to_owned();
    let mut cycle = 1u64;
    loop {
        let engine = &mut engine;
        let text = script.as_str();
        // Keep only one upcoming phrase in memory. Audio controls remain responsive
        // while Kokoro prepares the next phrase.
        std::thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::sync_channel(1);
            scope.spawn(move || {
                for part in phrases(text) {
                    if job.stopped() {
                        break;
                    }
                    let result = engine
                        .synthesize(&SynthesisRequest {
                            text: &part,
                            language: Language::En,
                            speaker,
                            duration_scale: 1.0,
                        })
                        .map_err(|_| {
                            "Narration failed. Try another voice or read the transcript.".to_owned()
                        });
                    let failed = result.is_err();
                    if send.send(result).is_err() || failed {
                        break;
                    }
                }
            });
            let mut intro = if job.music.load(Ordering::Relaxed) > 0 {
                60
            } else {
                0
            };
            let mut first = true;
            let mut ending = false;

            loop {
                if job.stopped() {
                    // Scope exit waits for any in-flight Kokoro call. Silence
                    // both sinks first, especially on an urgent alert.
                    voice.stop();
                    bed.stop();
                    break;
                }
                if !job.update_players(&voice, &mut bed, level)?
                    || (intro > 0 && job.music.load(Ordering::Relaxed) > 0 && !bed.ready())
                {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                if intro > 0 {
                    intro -= 1;
                } else if voice.empty() && !ending {
                    match receive.try_recv() {
                        Ok(result) => {
                            let audio = result?;
                            if first {
                                first = false;
                                let current = job.clone();
                                worker::post_to::<Broadcast>(id, move |ui| {
                                    if !current.stopped()
                                        && !current.paused.load(Ordering::Acquire)
                                        && ui
                                            .active
                                            .borrow()
                                            .as_ref()
                                            .is_some_and(|a| Arc::ptr_eq(a, &current))
                                    {
                                        if current.continuous {
                                            ui.label.set_label(&format!(
                                                "Playing continuous broadcast. Cycle {cycle}."
                                            ));
                                        } else {
                                            ui.label.set_label("Playing local broadcast.");
                                        }
                                    }
                                });
                            }
                            voice.append(rodio::buffer::SamplesBuffer::new(
                                1.try_into().unwrap(),
                                audio
                                    .sample_rate
                                    .try_into()
                                    .map_err(|_| "Invalid sample rate")?,
                                audio.samples,
                            ));
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) if job.continuous => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => ending = true,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    }
                }
                let target = if ending {
                    0.0
                } else if intro > 10
                    || job.voice.load(Ordering::Relaxed) == 0
                    || voice.empty() && intro == 0
                {
                    music::FULL
                } else {
                    music::DUCKED
                };
                level += (target - level).clamp(if ending { -0.004 } else { -0.022 }, 0.012);
                if ending && (job.music.load(Ordering::Relaxed) == 0 || level <= 0.001) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok::<(), String>(())
        })?;
        if job.stopped() || !job.continuous {
            break;
        }
        // Only the UI thread reads the latest weather. Request it after the
        // last spoken phrase, keeping the engine, output and music alive.
        let (send, receive) = std::sync::mpsc::channel();
        let current = job.clone();
        worker::post_to::<Broadcast>(id, move |ui| {
            if !current.stopped() {
                if let Some(next) = ui.next_text() {
                    let _ = send.send(next);
                }
            }
        });
        loop {
            if job.stopped() {
                return Ok(());
            }
            job.update_players(&voice, &mut bed, level)?;
            match receive.recv_timeout(Duration::from_millis(20)) {
                Ok(next) => {
                    script = next;
                    cycle += 1;
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
    voice.stop();
    bed.stop();
    Ok(())
}
pub(super) fn show() {
    let (Some(w), Some(state)) = (window(), with_state()) else {
        return;
    };
    let st = state.borrow();
    let Some(data) = st.current_weather_data.as_ref().filter(|d| {
        !super::main_window::window_state(|s| s.all_locations_active)
            && st.config.current_location.as_ref().is_some_and(|l| {
                l.name == d.location.name
                    && l.latitude == d.location.latitude
                    && l.longitude == d.location.longitude
            })
            && (d.current.as_ref().is_some_and(|c| c.has_data())
                || d.forecast.as_ref().is_some_and(|f| !f.periods.is_empty()))
    }) else {
        drop(st);
        super::main_window::message_box(
            &w.frame,
            "Load weather for a location first.",
            "Local Broadcast",
            MessageDialogStyle::OK,
        );
        return;
    };
    let weather = data.clone();
    let name = data.location.name.clone();
    let mut place = data.location.clone();
    // Sample weather is recorded for New York and carries its time zone.
    // Radar times follow the saved location's own zone when it has one.
    if let Some(zone) = st
        .config
        .current_location
        .as_ref()
        .filter(|l| st.offline && l.name == place.name)
        .and_then(|l| l.timezone.clone())
    {
        place.timezone = Some(zone);
    }
    let mut forecast = script(data, &st.config.settings, chrono::Utc::now());
    let offline = st.offline;
    if offline {
        forecast.insert_str(0, "Sample weather. Not current conditions.\n\n");
    }
    let report = Report {
        forecast,
        ..Default::default()
    };
    let radar_access = st.radar.clone();
    let prefs = Preferences::read(
        st.config
            .settings
            .extra
            .get(PREFS)
            .unwrap_or(&serde_json::Value::Null),
    );
    let settings = st.config.settings.clone();
    let cache = st.ai_explanation_cache.clone();
    let voices = st.paths.config_dir.join("voices");
    drop(st);
    let dialog = Dialog::builder(&w.frame, &format!("Local Broadcast - {name}"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(790, 710)
        .build();
    let panel = Panel::builder(&dialog).build();
    let s = BoxSizer::builder(Orientation::Vertical).build();
    let title = StaticText::builder(&panel)
        .with_label("Broadcast &transcript:")
        .build();
    s.add(&title, 0, SizerFlag::Left, 5);
    let transcript = TextCtrl::builder(&panel)
        .with_value(&report.text())
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::Rich2)
        .build();
    transcript.set_name("Broadcast transcript");
    s.add(&transcript, 1, SizerFlag::Expand | SizerFlag::All, 8);
    let options = BoxSizer::builder(Orientation::Horizontal).build();
    let chooser = |title: &str, names: Vec<String>, selected: usize| {
        let column = BoxSizer::builder(Orientation::Vertical).build();
        let label = StaticText::builder(&panel).with_label(title).build();
        column.add(&label, 0, SizerFlag::Left, 5);
        let list = Choice::builder(&panel).with_choices(names).build();
        list.set_name(&title.replace('&', ""));
        list.set_selection(selected as u32);
        column.add(&list, 0, SizerFlag::Expand | SizerFlag::All, 4);
        options.add_sizer(&column, 1, SizerFlag::Expand, 0);
        list
    };
    let choice = chooser(
        "English &narrator:",
        VOICES.iter().map(|v| v.0.to_owned()).collect(),
        prefs.narrator,
    );
    let track = chooser(
        "Music &bed:",
        TRACKS.iter().map(|t| t.name.to_owned()).collect(),
        prefs.track,
    );
    s.add_sizer(&options, 0, SizerFlag::Expand | SizerFlag::All, 3);
    let levels = BoxSizer::builder(Orientation::Horizontal).build();
    let volume = |name: &str, value: u8| {
        let column = BoxSizer::builder(Orientation::Vertical).build();
        let title = StaticText::builder(&panel).with_label(name).build();
        column.add(&title, 0, SizerFlag::Left, 5);
        let control = SpinCtrl::builder(&panel)
            .with_initial_value(value.into())
            .with_range(0, 100)
            .build();
        control.set_name(&name.replace('&', ""));
        column.add(&control, 0, SizerFlag::Expand | SizerFlag::All, 3);
        levels.add_sizer(&column, 1, SizerFlag::Expand, 0);
        control
    };
    let voice = volume("&Voice volume (0 for music only)", prefs.voice);
    let music = volume("Background &music volume (0–100%)", prefs.music);
    let music_toggle = Button::builder(&panel)
        .with_label(&music_button(prefs.music))
        .build();
    levels.add(
        &music_toggle,
        0,
        SizerFlag::AlignCenterVertical | SizerFlag::All,
        3,
    );
    s.add_sizer(&levels, 0, SizerFlag::Expand | SizerFlag::All, 3);
    let radar_status = StaticText::builder(&panel)
        .with_label("Checking local radar.")
        .build();
    s.add(&radar_status, 0, SizerFlag::Expand | SizerFlag::All, 3);
    let installed = catalog::installed(&voices).contains(&PACKAGE);
    let label = StaticText::builder(&panel)
        .with_label(if installed {
            "Ready. Play reads the transcript offline."
        } else {
            "Read the transcript or download English voices to listen."
        })
        .build();
    s.add(&label, 0, SizerFlag::Expand | SizerFlag::All, 3);
    let id = worker::next_id();
    let ui = Rc::new(Broadcast {
        warnings: RefCell::new(urgent(&weather, chrono::Utc::now())),
        weather: RefCell::new(weather),
        received: std::cell::Cell::new(std::time::Instant::now()),
        place,
        offline,
        settings: settings.clone(),
        dir: voices.join(PACKAGE),
        radar_access,
        radar_checked: Default::default(),
        id,
        report: RefCell::new(report),
        transcript,
        label,
        radar_status,
        radar: RefCell::default(),
        active: RefCell::default(),
        choice,
        track,
        music_toggle,
        voice,
        music,
    });
    worker::register(id, ui.clone());
    OPEN.with(|o| o.replace(Rc::downgrade(&ui)));
    for volume in [voice, music] {
        for event in [EventType::SPINCTRL, EventType::TEXT] {
            let ui = ui.clone();
            volume.bind_internal(event, move |e: Event| {
                ui.apply_audio();
                e.skip(true);
            });
        }
    }
    let selection_ui = ui.clone();
    track.on_selection_changed(move |_| {
        selection_ui.apply_audio();
        if music.value() == 0 {
            announce(&format!(
                "{}. Music is off. Press Alt+E to enable it.",
                TRACKS[selection_ui.preferences().track].name
            ));
        }
    });
    let toggle_ui = ui.clone();
    music_toggle.on_click(move |_| {
        let level = if music.value() == 0 { ENABLE_LEVEL } else { 0 };
        music.set_value(level.into());
        toggle_ui.apply_audio();
        if level == 0 {
            announce("Music muted.");
        } else {
            announce(&format!(
                "{}. Music at {level} percent.",
                TRACKS[toggle_ui.preferences().track].name
            ));
        }
    });
    ui.check_radar();
    let timer = wxdragon::timer::Timer::new(&dialog);
    let view = ui.clone();
    timer.on_tick(move |_| {
        if !view.speaking() {
            view.rebuild();
        }
        if view
            .active
            .borrow()
            .as_ref()
            .is_some_and(|j| j.continuous && !j.paused.load(Ordering::Acquire))
        {
            view.check_radar();
        }
    });
    timer.start(120000, false);
    let button = |title: &str| {
        let b = Button::builder(&panel).with_label(title).build();
        s.add(&b, 0, SizerFlag::Expand | SizerFlag::All, 3);
        b
    };
    for (name, continuous, selection) in [
        ("&Play from start", false, false),
        ("Start &continuous broadcast", true, false),
        ("Pla&y selection", false, true),
    ] {
        let play_ui = ui.clone();
        let start = button(name);
        start.on_click(move |_| {
            // Commit any typed spin-control value before reading percentages.
            start.set_focus();
            play_ui.start(continuous, selection);
        });
    }
    let pause_ui = ui.clone();
    button("Pa&use or resume").on_click(move |_| {
        let job = pause_ui.active.borrow().clone();
        if let Some(job) = job.filter(|j| j.playback) {
            let paused = job.paused.fetch_xor(true, Ordering::AcqRel);
            status(label, if paused { "Resumed." } else { "Paused." });
        } else {
            announce("No broadcast playing.");
        }
    });
    let stop_ui = ui.clone();
    button("&Stop").on_click(move |_| {
        stop_ui.stop();
        stop_ui.rebuild();
        status(label, "Stopped.");
    });
    let download_ui = ui.clone();
    let mb = catalog::package(PACKAGE).map_or(0, |p| p.download_bytes().div_ceil(1_000_000));
    let download = button(&format!("&Download Kokoro English voices ({mb} MB)"));
    download.enable(!offline);
    download.on_click(move |_| {
        let voices = voices.clone();
        download_ui.run(Task::Download, move |job| {
            let mut last = 0;
            catalog::install(
                PACKAGE,
                &voices,
                None,
                &mut |done, total| {
                    let percent = done.saturating_mul(100) / total.max(1);
                    if percent >= last + 10 {
                        last = percent;
                        let running = job.clone();
                        worker::post_to::<Broadcast>(id, move |ui| {
                            if ui
                                .active
                                .borrow()
                                .as_ref()
                                .is_some_and(|a| Arc::ptr_eq(a, &running))
                            {
                                status(
                                    ui.label,
                                    &format!("Downloading voices, {percent} percent."),
                                );
                            }
                        });
                    }
                },
                &job.stop,
            )
            .map_err(|_| "Voice download failed. Check connection and disk space, then retry.")?;
            Ok(("Voices installed. Choose Play.", None))
        });
    });
    let ai_ui = ui.clone();
    let ai = button("Send forecast and location to configured &AI for commentary");
    ai.enable(!offline);
    ai.on_click(move |_| {
        if !ai_summary::has_selected_key(&settings) {
            status(label, ai_summary::NOT_CONFIGURED);
            return;
        }
        let forecast = ai_ui.report.borrow().forecast.clone();
        let (settings, cache, name) = (settings.clone(), cache.clone(), name.clone());
        ai_ui.run(Task::Commentary, move |job| {
            let summary = ai_summary::explain_text_product(
                &settings,
                cache,
                false,
                &forecast,
                "Local forecast",
                &name,
                &|_| {},
                &job.ai,
            )
            .map_err(|_| "Commentary unavailable. Check AI settings and try again.")?;
            if summary.text.trim().is_empty() {
                return Err("AI returned no commentary.".into());
            }
            Ok(("AI commentary added to transcript.", Some(summary.text)))
        });
    });
    button("C&lose").on_click(move |_| dialog.end_modal(ID_CLOSE));
    panel.set_sizer(s, true);
    let layout = BoxSizer::builder(Orientation::Vertical).build();
    layout.add(&panel, 1, SizerFlag::Expand, 0);
    dialog.set_sizer(layout, true);
    dialog.bind_internal(EventType::CHAR_HOOK, move |e: Event| {
        let key = e.get_key_code();
        if e.alt_down() && !e.control_down() && !e.shift_down() {
            match key
                .and_then(|k| char::from_u32(k as u32))
                .map(|c| c.to_ascii_lowercase())
            {
                Some('t') => transcript.set_focus(),
                Some('n') => choice.set_focus(),
                Some('b') => track.set_focus(),
                Some('v') => voice.set_focus(),
                Some('m') => music.set_focus(),
                _ => {
                    e.skip(true);
                    return;
                }
            }
            e.skip(false);
        } else if key == Some(WXK_ESCAPE) {
            e.skip(false);
            dialog.end_modal(ID_CLOSE);
        } else {
            e.skip(true);
        }
    });
    transcript.set_insertion_point(0);
    transcript.set_focus();
    dialog.show_modal();
    timer.stop();
    OPEN.with(|o| o.take());
    worker::unregister(id);
    ui.stop();
    let changed = ui.preferences();
    if !offline && changed != prefs {
        let mut st = state.borrow_mut();
        st.config
            .settings
            .extra
            .insert(PREFS.into(), changed.value());
        if crate::app::save(&st).is_err() {
            announce("Broadcast preferences could not be saved.");
        }
    }
    dialog.destroy();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_script(data: &WeatherData) -> String {
        let settings = AppSettings {
            time_format_12hour: false,
            temperature_unit: "fahrenheit".into(),
            ..Default::default()
        };
        script(data, &settings, "2026-07-04T02:00:00Z".parse().unwrap())
    }

    #[test]
    fn new_urgent_warning_stops_continuous_playback_even_when_paused() {
        use aw_core::model::{WeatherAlert, WeatherAlerts};
        let now = "2026-07-04T02:00:00Z".parse().unwrap();
        let mut data = WeatherData::new(aw_core::Location::new("Home", 40., -90.));
        let mut warning = WeatherAlert::new("County", "");
        warning.event = Some("Tornado Warning".into());
        let mut expired = WeatherAlert::new("Expired", "");
        expired.severity = "Extreme".into();
        expired.expires = Some("2020-01-01T00:00:00Z".parse().unwrap());
        data.alerts = Some(WeatherAlerts {
            alerts: vec![warning, expired, WeatherAlert::new("Light rain", "")],
        });
        let current = urgent(&data, now);
        assert_eq!(current.len(), 1);
        let job = Job {
            playback: true,
            narration: true,
            continuous: true,
            paused: AtomicBool::new(true),
            ..Default::default()
        };
        assert_eq!(job.interrupt(&current, &current), None);
        assert!(!job.stopped());
        assert_eq!(job.interrupt(&[], &current), Some("Tornado Warning"));
        assert!(job.stopped());
        let music = Job {
            playback: true,
            continuous: true,
            ..Job::default()
        };
        assert!(!music.narration);
        assert_eq!(music.interrupt(&[], &current), Some("Tornado Warning"));
        assert!(music.stopped());
        let download = Job::default();
        assert_eq!(download.interrupt(&[], &current), None);
        assert!(!download.stopped());
    }

    #[test]
    fn spoken_measurements_preserve_ranges_uncertainty_and_direction() {
        assert_eq!(
            measurement("Wind", "N at 12 mph, gusting to 30 mph"),
            "Winds are from the north at 12 miles per hour, gusting to 30 miles per hour."
        );
        assert_eq!(
            measurement("Wind", "NE at N/A"),
            "Winds are from the northeast."
        );
        assert_eq!(
            measurement("Pressure", "30.1 inHg"),
            "Barometric pressure is 30.1 inches of mercury."
        );
        assert_eq!(
            spoken_units("A 20% chance of rain by midnight. Wind 3 to 9 km/h."),
            "A 20 percent chance of rain by midnight. Wind 3 to 9 kilometers per hour."
        );
        assert_eq!(
            period_temperature("3°C / -4°C"),
            "A high of 3 degrees Celsius and a low of -4 degrees Celsius."
        );
    }

    #[test]
    fn review_alert_names_follow_severity_and_skip_expired() {
        use aw_core::model::{WeatherAlert, WeatherAlerts};
        let mut data = WeatherData::new(aw_core::Location::new("Home", 40., -90.));
        let mut warning = WeatherAlert::new("Warning for the county", "");
        warning.event = Some("Tornado Warning".into());
        warning.severity = "Extreme".into();
        let mut expired = WeatherAlert::new("Expired flood watch", "");
        expired.expires = Some("2020-01-01T00:00:00Z".parse().unwrap());
        data.alerts = Some(WeatherAlerts {
            alerts: vec![WeatherAlert::new("Wind Advisory", ""), expired, warning],
        });
        let text = fixture_script(&data);
        assert!(
            text.contains("Tornado Warning")
                && text.contains("Wind Advisory")
                && !text.contains("Expired flood watch"),
            "{text}"
        );
        assert!(text.find("Tornado Warning") < text.find("Wind Advisory"));
    }

    #[test]
    fn review_structured_conditions_keep_wind_and_humidity_in_celsius() {
        use aw_core::model::CurrentConditions;
        let mut data = WeatherData::new(aw_core::Location::new("Home", 40., -90.));
        data.current = Some(CurrentConditions {
            temperature_f: Some(68.),
            temperature_c: Some(20.),
            condition: Some("Sunny".into()),
            humidity: Some(53),
            wind_speed_mph: Some(12.),
            wind_speed_kph: Some(19.3),
            dewpoint_f: Some(35.),
            wind_chill_f: Some(58.),
            feels_like_f: Some(58.),
            pressure_mb: Some(1000.),
            visibility_miles: Some(8.),
            ..Default::default()
        });
        let settings = aw_core::settings::AppSettings {
            temperature_unit: "celsius".into(),
            round_values: true,
            ..Default::default()
        };
        let text = script(&data, &settings, "2026-07-04T02:00:00Z".parse().unwrap());
        assert!(
            text.contains("Sunny")
                && text.contains("20 degrees Celsius")
                && !text.contains("Fahrenheit")
                && text.contains("Wind speed is")
                && text.contains("humidity is 53 percent"),
            "{text}"
        );
    }

    #[test]
    fn review_local_forecast_time_uses_location_dst() {
        use aw_core::model::{Forecast, PyTimestamp};
        let mut data = WeatherData::new(aw_core::Location::new("Home", 40., -90.));
        data.location.timezone = Some("America/Chicago".into());
        data.forecast = Some(Forecast {
            generated_at: Some(PyTimestamp::Aware("2026-07-04T01:15:00Z".parse().unwrap())),
            ..Default::default()
        });
        let text = fixture_script(&data);
        assert!(text.contains("July 3 at 20:15 CDT"), "{text}");
    }

    #[test]
    fn preferences_are_bounded_and_do_not_save_weather_or_credentials() {
        let prefs = Preferences::read(
            &serde_json::json!({"voice":-3,"music":255,"narrator":"invalid","api_key":"secret"}),
        );
        assert_eq!(
            prefs.value(),
            serde_json::json!({"voice":90,"music":0,"narrator":"af_heart","track":"breaks-in-the-clouds"})
        );
        for narrator in 0..VOICES.len() {
            for track in 0..TRACKS.len() {
                let chosen = Preferences {
                    narrator,
                    track,
                    voice: 75,
                    music: 18,
                };
                assert_eq!(Preferences::read(&chosen.value()), chosen);
            }
        }
    }

    #[test]
    fn preferences_round_trip_through_real_config_without_touching_other_audio() {
        use aw_core::settings::AppConfig;
        let mut config = AppConfig::from_json(
            r#"{"settings":{"audio_output_device":"chosen","future_flag":true}}"#,
        )
        .unwrap();
        let prefs = Preferences {
            narrator: 3,
            track: 2,
            voice: 44,
            music: 20,
        };
        config.settings.extra.insert(PREFS.into(), prefs.value());
        let restored = AppConfig::from_json(&config.to_json().unwrap())
            .unwrap()
            .settings;
        assert_eq!(Preferences::read(&restored.extra[PREFS]), prefs);
        assert_eq!(restored.audio_output_device, "chosen");
        assert_eq!(restored.extra["future_flag"], true);
    }

    #[test]
    fn commentary_and_radar_complete_independently() {
        let mut report = Report {
            forecast: "Today. Sunny.".into(),
            ..Default::default()
        };
        let playing = report.text();
        report.radar = Some("Recent scans.".into());
        report.commentary = Some("First.".into());
        report.commentary = Some("Second.".into());
        assert_eq!(playing, format!("Today. Sunny.\n\n{CLOSING}"));
        assert_eq!(
            report.text(),
            format!("Today. Sunny.\n\nRecent scans.\n\n{CLOSING}{COMMENTARY}Second.")
        );
    }

    #[test]
    fn forecast_names_sources_and_skips_expired_periods() {
        use aw_core::model::{Forecast, ForecastPeriod, PyTimestamp, SourceAttribution};
        let mut data = WeatherData::new(aw_core::Location::new("Home", 40., -90.));
        data.source_attribution = Some(SourceAttribution {
            contributing_sources: ["NWS".to_string()].into(),
            ..Default::default()
        });
        data.forecast = Some(Forecast {
            generated_at: Some(PyTimestamp::Aware(
                "2020-03-01T03:00:00-05:00".parse().unwrap(),
            )),
            periods: vec![
                ForecastPeriod {
                    name: "Past".into(),
                    short_forecast: Some("Snow".into()),
                    end_time: Some("2020-03-01T09:00:00Z".parse().unwrap()),
                    ..Default::default()
                },
                ForecastPeriod {
                    name: "Today".into(),
                    temperature: Some(60.),
                    temperature_unit: "F".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let text = fixture_script(&data);
        assert!(
            text.contains("NWS")
                && text.contains("08:00 UTC")
                && text.contains("60 degrees Fahrenheit")
                && !text.contains("Snow"),
            "{text}"
        );
    }

    #[test]
    fn no_pack_is_actionable_without_opening_audio_device() {
        let dir = tempfile::tempdir().unwrap();
        let error = play(
            dir.path(),
            "Forecast",
            "af_heart",
            &Arc::new(Job::default()),
            0,
        )
        .unwrap_err();
        assert!(error.contains("Download"));
    }

    #[test]
    fn old_preferences_and_track_changes_preserve_explicit_mute() {
        for saved in [
            serde_json::Value::Null,
            serde_json::json!({"music":0}),
            serde_json::json!({"track":"unknown","music":0}),
        ] {
            let prefs = Preferences::read(&saved);
            assert_eq!((prefs.track, prefs.music), (0, 0));
            assert!(music_button(prefs.music).contains("off"));
            let changed = Preferences { track: 3, ..prefs };
            assert_eq!(Preferences::read(&changed.value()), changed);
        }
        let prev = Preferences::read(&serde_json::json!({"voice":0,"music":63}));
        assert_eq!((prev.track, prev.voice, prev.music), (0, 0, 63));
    }

    #[test]
    fn forecast_prefers_detail_and_falls_back_to_short() {
        use aw_core::model::{Forecast, ForecastPeriod};
        let mut data = WeatherData::new(aw_core::Location::new("Salem", 44.9, -123.0));
        data.forecast = Some(Forecast {
            periods: vec![
                ForecastPeriod {
                    name: "Today".into(),
                    short_forecast: Some("Rain".into()),
                    detailed_forecast: Some("Showers by noon.".into()),
                    ..Default::default()
                },
                ForecastPeriod {
                    name: "Tonight".into(),
                    short_forecast: Some("Clear".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let t = fixture_script(&data);
        assert!(
            t.contains("Today. Showers by noon.")
                && t.contains("Tonight. Clear")
                && !t.contains("Rain")
        );
    }
    #[test]
    fn stale_snapshot_names_location_before_forecast() {
        let mut data = WeatherData::new(aw_core::Location::new("Salem", 44.9, -123.0));
        data.stale = true;
        let report = fixture_script(&data);
        assert!(report.contains("Salem") && report.contains("saved report"));
        assert!(!report.contains("Current conditions"));
    }
    /// Serves NOAA's archived MRMS files from testdata by file name, the
    /// way the archive bucket would. Anything else is missing.
    struct NoaaArchive;
    impl aw_providers::http::HttpClient for NoaaArchive {
        fn get_json(&self, url: &str) -> Result<serde_json::Value, aw_providers::http::HttpError> {
            Err(aw_providers::http::HttpError::MissingFixture(url.into()))
        }
        fn get_binary(
            &self,
            url: &str,
            _: usize,
        ) -> Result<Vec<u8>, aw_providers::http::HttpError> {
            let missing = || aw_providers::http::HttpError::MissingFixture(url.into());
            let path = url
                .strip_prefix(aw_providers::radar::precipitation::provider::ARCHIVE)
                .ok_or_else(missing)?;
            let name = path.rsplit('/').next().ok_or_else(missing)?;
            let root =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/radar");
            ["", "archive-20261128", "archive-20260715"]
                .iter()
                .find_map(|dir| std::fs::read(root.join(dir).join(name)).ok())
                .ok_or_else(missing)
        }
    }

    /// Real motion from three archived NOAA scans 4 minutes apart. Checked
    /// against later scans: the edge came within about 1.5 km of the point
    /// from 21:08 to 21:20 UTC, passing just north of it, then moved away.
    #[test]
    fn archived_noaa_motion_and_near_pass_from_real_consecutive_scans() {
        use aw_providers::radar::shared::{Clock, ScanCache};
        let at: chrono::DateTime<chrono::Utc> = "2026-07-15T21:00:00Z".parse().unwrap();
        let mut place =
            aw_core::Location::new("Alabama motion point", 32.0, -86.0).with_country("US");
        place.timezone = Some("America/Chicago".into());
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let snapshot = super::super::local_radar::load(
            &NoaaArchive,
            &place,
            Clock::Archived(at),
            &cache,
            &cancel,
        );
        let (_, radar, _) = snapshot.broadcast(&place, true, Clock::Archived(at));
        assert!(
            radar.contains("July 15 at 4:00 PM CDT, 21:00 UTC, not live"),
            "{radar}"
        );
        assert!(
            radar.contains("Rain, nearest edge about 2 miles north-northwest")
                && radar.contains("3 scans over 8 minutes suggest movement roughly toward the east at about 10 miles per hour")
                && radar.contains("its edge may pass near the location about 15 minutes after the scan"),
            "{radar}"
        );
        if let Some(dir) = std::env::var_os("AW_TRANSCRIPT_DIR") {
            std::fs::write(
                std::path::Path::new(&dir).join("archived-motion-alabama.txt"),
                &radar,
            )
            .unwrap();
        }
    }

    /// Milestone check: the radar words come from the archived NOAA grid,
    /// not from the forecast. One neutral forecast, with and without radar.
    #[test]
    fn archived_noaa_replay_adds_map_rain_and_snow_to_an_identical_neutral_forecast() {
        use aw_core::model::{Forecast, ForecastPeriod};
        use aw_providers::radar::shared::{Clock, ScanCache};
        let at: chrono::DateTime<chrono::Utc> = "2026-11-28T18:44:00Z".parse().unwrap();
        let settings = AppSettings {
            time_format_12hour: true,
            temperature_unit: "fahrenheit".into(),
            ..Default::default()
        };
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let neutral = Forecast {
            periods: vec![ForecastPeriod {
                name: "This Afternoon".into(),
                detailed_forecast: Some("Cloudy, with a high near 38. Light west wind.".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        for (name, lat, lon, zone, want, other) in [
            (
                "Michigan fixture point",
                44.465,
                -85.055,
                "America/Detroit",
                "Rain",
                "Snow",
            ),
            (
                "Wyoming fixture point",
                43.605,
                -105.225,
                "America/Denver",
                "Snow",
                "Freezing",
            ),
        ] {
            let mut place = aw_core::Location::new(name, lat, lon).with_country("US");
            place.timezone = Some(zone.into());
            let mut data = WeatherData::new(place.clone());
            data.forecast = Some(neutral.clone());
            let forecast = script(&data, &settings, at);
            let without = Report {
                forecast: forecast.clone(),
                ..Default::default()
            };
            let snapshot = super::super::local_radar::load(
                &NoaaArchive,
                &place,
                Clock::Archived(at),
                &cache,
                &cancel,
            );
            let (time, radar, msg) = snapshot.broadcast(&place, true, Clock::Archived(at));
            assert_eq!(time, at);
            assert_eq!(msg, "Archived radar replay added.");
            let with = Report {
                forecast: script(&data, &settings, at),
                radar: Some(radar.clone()),
                ..Default::default()
            };
            assert_eq!(with.forecast, without.forecast, "forecast must not change");
            let plain = without.text();
            for word in ["rain", "snow", "precipitation"] {
                assert!(!plain.to_lowercase().contains(word), "{word} in {plain}");
            }
            let spoken = with.text();
            assert!(spoken.starts_with(&forecast));
            assert!(
                radar.contains(&format!(". {want} at or near the location")),
                "{radar}"
            );
            assert!(
                radar.contains("Archived NOAA MRMS scan from November 28")
                    && radar.contains("18:44 UTC, not live"),
                "{radar}"
            );
            assert!(radar.contains("not live") && radar.contains("archived replay"));
            assert!(!radar.contains(&format!("{other} at or near")));
            // MRMS RadarQualityIndex is 1.0 at the Michigan point and 0.0 at
            // the Wyoming point, so only Wyoming carries the caveat.
            let caveat = "Snow at or near the location. Radar quality is low here";
            assert_eq!(radar.contains(caveat), want == "Snow", "{radar}");
            if want == "Rain" {
                // Timestamp-matched 18:44 rate grid from the same archive.
                assert!(radar.contains("Rain at or near the location, estimated rate here 1.9 millimeters per hour, heaviest in this area 9.8 millimeters per hour"), "{radar}");
            }
            // AW_TRANSCRIPT_DIR=dir saves both transcripts for review.
            if let Some(dir) = std::env::var_os("AW_TRANSCRIPT_DIR") {
                let path = std::path::Path::new(&dir)
                    .join(format!("archived-broadcast-{}.txt", want.to_lowercase()));
                std::fs::write(path, &spoken).unwrap();
            }
        }
        // The production guard still refuses the same scan on a live clock.
        let place =
            aw_core::Location::new("Michigan fixture point", 44.465, -85.055).with_country("US");
        let live =
            super::super::local_radar::load(&NoaaArchive, &place, Clock::Live, &cache, &cancel);
        let (_, text, _) = live.broadcast(&place, true, Clock::Live);
        assert!(!text.contains("Rain at or near"), "{text}");
    }

    #[test]
    fn radar_goes_before_sign_off_and_keeps_commentary() {
        let data = WeatherData::new(aw_core::Location::new("Salem", 44.9, -123.0));
        let mut report = Report {
            forecast: fixture_script(&data),
            commentary: Some("Breezy.".into()),
            ..Default::default()
        };
        report.radar = Some("Local radar. Quiet.".into());
        let t = report.text();
        assert!(t.contains(&format!(
            "Local radar. Quiet.\n\n{CLOSING}{COMMENTARY}Breezy."
        )));
    }
    #[test]
    fn speech_chunks_keep_word_order() {
        let text = "A short sentence. ".repeat(40);
        let parts = phrases(&text);
        assert!(parts.len() > 1 && parts.iter().all(|s| s.len() <= 200));
        assert_eq!(parts.join(" "), text.trim());
    }
    #[test]
    fn stop_cancels_both_engines() {
        let job = Job::default();
        job.cancel();
        job.cancel();
        assert!(job.stopped() && job.ai.is_cancelled());
    }
    #[test]
    #[ignore = "requires AW_KOKORO_DIR pointing at an installed voice pack"]
    fn narrator_preview() {
        let mut engine = Kokoro::load(Path::new(&std::env::var("AW_KOKORO_DIR").unwrap())).unwrap();
        engine.set_fallback(true).unwrap();
        for (_, speaker) in VOICES {
            let audio = engine
                .synthesize(&SynthesisRequest {
                    text: "AccessiWeather. Here's your local forecast.",
                    speaker,
                    language: Language::En,
                    duration_scale: 1.0,
                })
                .unwrap();
            assert!(audio.samples.iter().any(|s| s.abs() > 0.01));
            if let Ok(dir) = std::env::var("AW_PREVIEW_DIR") {
                audio
                    .write_wav(&Path::new(&dir).join(format!("{speaker}.wav")))
                    .unwrap();
            }
        }
    }
}

#[cfg(test)]
#[path = "eccc_replay.rs"]
mod eccc_replay;
