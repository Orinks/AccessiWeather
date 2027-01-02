//! Local Broadcast dialog. Continuous narration follows live provider updates.
mod background;
mod dialog;
mod rotation;
mod station;
pub(super) use background::{selection_changed, shutdown};
pub(super) use dialog::show;
use station::{Bulletin, Slot, Station};
use std::cell::Cell;
mod bulletin;
use bulletin::{bulletin, initial_weather, script};
#[cfg(test)]
use bulletin::{measurement, period_temperature, spoken_units};
mod playback;
use playback::{music_only, play, Job};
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

const CLOSING: &str = "Check Weather Alerts for official updates.";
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
            music: percent(
                "music",
                if v.get("music").is_none() {
                    DEFAULT_MUSIC
                } else {
                    0
                },
            ),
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

#[cfg(test)]
use playback::phrases;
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
    if ui.all.is_some() {
        ui.accept_location(data, full);
        return;
    }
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
    let current = urgent(data, chrono::Utc::now());
    if data.alerts.is_none() || data.stale {
        ui.rebuild();
        return;
    }
    let old = ui.warnings.replace(current.clone());
    let active = ui.active.borrow().clone();
    if let Some(job) = active {
        if let Some(name) = job.interrupt(&old, &current) {
            ui.stop();
            ui.rebuild();
            status(
                ui.label(),
                &format!(
                    "Broadcast stopped for {name} in {}. Check Weather Alerts.",
                    data.location.name
                ),
            );
            return;
        }
    }
    if !ui.speaking() || ui.live() {
        ui.rebuild();
    }
}

// Called only by the explicit View > Local Broadcast command.
#[derive(Debug, PartialEq)]
enum Entry {
    Continuous,
    Muted,
    MissingVoice,
}

fn entry(voice: u8, music: u8, model_available: bool) -> Entry {
    match (voice, music) {
        (0, 0) => Entry::Muted,
        (0, _) => Entry::Continuous,
        _ if !model_available => Entry::MissingVoice,
        _ => Entry::Continuous,
    }
}

// The queued script has its own deadline. Background refreshes may replace
// the next report while the player still owns the previous recording.
fn cycle_deadline(
    now: chrono::DateTime<chrono::Utc>,
    radar: Option<chrono::DateTime<chrono::Utc>>,
) -> chrono::DateTime<chrono::Utc> {
    let limit = now + chrono::Duration::minutes(30);
    radar
        .filter(|at| *at > now)
        .map_or(limit, |at| at.min(limit))
}

struct Broadcast {
    cycle_until: std::cell::Cell<Option<chrono::DateTime<chrono::Utc>>>,
    weather: RefCell<WeatherData>,
    warnings: RefCell<Vec<(String, String)>>,
    received: std::cell::Cell<std::time::Instant>,
    place: aw_core::Location,
    offline: bool,
    settings: AppSettings,
    dir: std::path::PathBuf,
    radar_access: crate::app::RadarAccess,
    radar_expires: std::cell::Cell<Option<chrono::DateTime<chrono::Utc>>>,

    id: u64,
    report: RefCell<Report>,
    radar: RefCell<Option<Arc<AtomicBool>>>,
    active: RefCell<Option<Arc<Job>>>,
    controls: Cell<Option<Controls>>,
    saved: Cell<Preferences>,
    all: Option<RefCell<rotation::Roster>>,
    timer: RefCell<Option<wxdragon::timer::Timer<Frame>>>,
    radar_note: RefCell<String>,
    last_tick: Cell<chrono::DateTime<chrono::Utc>>,
}

#[derive(Clone, Copy)]
struct Controls {
    transcript: TextCtrl,
    label: StaticText,
    radar_status: StaticText,
    choice: Choice,
    track: Choice,
    music_toggle: Button,
    voice: SpinCtrl,
    music: SpinCtrl,
}
fn status(label: impl Into<Option<StaticText>>, msg: &str) {
    if let Some(label) = label.into() {
        label.set_label(msg);
    }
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
        if self.all.is_some() {
            self.update_all();
            return;
        }
        let now = chrono::Utc::now();
        let facts = bulletin(&self.weather.borrow(), &self.settings, now);
        let mut forecast = facts.text();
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
        if self.radar_expires.get().is_some_and(|t| radar_now >= t) {
            report.radar = Some("Radar snapshot expired. Check Local Radar.".into());
        }
        drop(report);
        if let Some(job) = self
            .active
            .borrow()
            .as_ref()
            .filter(|j| j.narration && j.continuous)
        {
            self.publish(job, facts);
        }
        self.render();
    }

    fn next_text(&self) -> Option<String> {
        if self.all.is_none()
            && !with_state().is_some_and(|s| {
                s.borrow()
                    .config
                    .current_location
                    .as_ref()
                    .is_some_and(|l| self.matches(l))
            })
        {
            self.stop();
            status(self.label(), "Location changed. Reopen the broadcast.");
            return None;
        }
        self.rebuild();
        if self
            .radar_expires
            .get()
            .is_none_or(|t| self.radar_access.clock.now() >= t)
        {
            self.check_radar();
        }
        self.cycle_until.set(Some(cycle_deadline(
            chrono::Utc::now(),
            if self.radar_access.clock.is_archived() {
                None
            } else {
                self.radar_expires.get()
            },
        )));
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
                self.label(),
                "Both volumes are muted. Raise a volume to play.",
            );
            return;
        }
        let Some(controls) = self.controls.get() else {
            return;
        };
        let selected = selection.then(|| {
            (
                controls.transcript.get_value(),
                controls.transcript.get_string_selection(),
            )
        });
        let mut text = if continuous {
            if self
                .radar_expires
                .get()
                .is_none_or(|t| self.radar_access.clock.now() >= t)
            {
                self.check_radar();
            }
            String::new()
        } else if let Some(text) = self.next_text() {
            text
        } else {
            return;
        };
        if let Some((before, part)) = selected {
            if before != controls.transcript.get_value() {
                status(self.label(), "Report updated. Select the text again.");
                return;
            }
            if part.trim().is_empty() || prefs.voice == 0 {
                status(
                    self.label(),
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
        if self.all.is_some() {
            return;
        }
        let Some(http) = self.radar_access.http.clone() else {
            self.radar_message("Sample mode. Live radar, downloads and AI are off.");
            return;
        };
        if !super::local_radar::covered(&self.place) {
            self.radar_message("No radar source covers this location.");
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
                ui.radar_expires.set(Some(snapshot.broadcast_expiry(time)));
                ui.report.borrow_mut().radar = Some(radar);
                if ui.live() {
                    ui.rebuild();
                    ui.radar_message(msg);
                } else if ui.speaking() {
                    ui.radar_message(&format!("{msg} Changes apply next play."));
                } else {
                    ui.render();
                    ui.radar_message(msg);
                    if ui.controls.get().is_some() {
                        announce(msg);
                    }
                }
            },
        );
    }
    fn preferences(&self) -> Preferences {
        let Some(controls) = self.controls.get() else {
            return self.saved.get();
        };
        Preferences {
            narrator: controls
                .choice
                .get_selection()
                .map(|n| n as usize)
                .filter(|&i| i < VOICES.len())
                .unwrap_or(0),
            track: controls
                .track
                .get_selection()
                .map(|n| n as usize)
                .filter(|&i| i < TRACKS.len())
                .unwrap_or(0),
            voice: controls.voice.value().clamp(0, 100) as u8,
            music: controls.music.value().clamp(0, 100) as u8,
        }
    }

    fn apply_audio(&self) {
        let prefs = self.preferences();
        if let Some(controls) = self.controls.get() {
            controls.music_toggle.set_label(&music_button(prefs.music));
        }
        if let Some(job) = self.active.borrow().as_ref() {
            job.track.store(prefs.track as u8, Ordering::Relaxed);
            job.voice.store(prefs.voice, Ordering::Relaxed);
            job.music.store(prefs.music, Ordering::Relaxed);
        }
    }

    fn render(&self) {
        let Some(controls) = self.controls.get() else {
            return;
        };
        let text = self.report.borrow().text();
        if controls.transcript.get_value() != text {
            let (from, to) = controls.transcript.get_selection();
            controls.transcript.set_value(&text);
            controls.transcript.set_selection(from, to);
        }
    }

    fn stop(&self) {
        if let Some(job) = self.active.take() {
            job.cancel();
        }
        if let Some(cancel) = self.radar.take() {
            cancel.store(true, Ordering::Release);
            self.radar_message("Radar check stopped.");
        }
        self.cancel_all();
        self.retire_if_idle();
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
        if job.continuous && job.narration && self.all.is_none() {
            let facts = bulletin(&self.weather.borrow(), &self.settings, chrono::Utc::now());
            self.publish(&job, facts);
        }
        self.active.replace(Some(job.clone()));
        if self.all.is_some() && job.continuous {
            job.enable_rotation();
            self.poll_all();
            if job.stopped() {
                return;
            }
        }
        status(
            self.label(),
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
                // A rapid Stop/reopen cannot overlap output while the last
                // in-flight Kokoro phrase is finishing.
                static OUTPUT: std::sync::Mutex<()> = std::sync::Mutex::new(());
                let _guard = running
                    .playback
                    .then(|| OUTPUT.lock().unwrap_or_else(|e| e.into_inner()));
                if running.stopped() {
                    return Ok(("Stopped.", None));
                }
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&running)))
                    .unwrap_or_else(|_| Err("Broadcast task failed. Please try again.".into()))
            },
            move |ui, result| {
                if job.stopped() {
                    return;
                }
                ui.active.take();
                ui.retire_if_idle();
                ui.rebuild();
                match result {
                    Ok((msg, summary)) => {
                        if let Some(summary) = summary {
                            if original.as_ref() != Some(&ui.report.borrow().forecast) {
                                status(
                                    ui.label(),
                                    "Forecast changed. Earlier commentary discarded.",
                                );
                                return;
                            }
                            ui.report.borrow_mut().commentary = Some(summary);
                            ui.render();
                        }
                        status(ui.label(), msg);
                    }
                    Err(e) => status(ui.label(), &e),
                }
            },
        );
    }
}
const DEFAULT_MUSIC: u8 = 35;
const ENABLE_LEVEL: u8 = DEFAULT_MUSIC;

fn music_button(volume: u8) -> String {
    if volume == 0 {
        format!("Music off. &Enable at {ENABLE_LEVEL}%")
    } else {
        format!("Music at {volume}%. Mut&e music")
    }
}

#[cfg(test)]
#[path = "eccc_replay.rs"]
mod eccc_replay;
#[cfg(test)]
mod tests;
