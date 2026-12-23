//! One snapshot per dialog. Background completions cannot update a reopened dialog.
use super::{forecast_products::ai_summary, location_dialog::in_background, main_window::window};
use crate::{app::with_state, screen_reader::announce};
use aw_core::model::WeatherData;
use local_tts_core::{catalog, kokoro::Kokoro, Language, SynthesisRequest, Synthesizer};
use rodio::{DeviceSinkBuilder, Player};
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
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

fn script(data: &WeatherData, current: &str) -> String {
    let mut lines = vec![format!(
        "AccessiWeather. Local forecast for {}.",
        data.location.name
    )];
    if data.stale {
        lines.push("This is a saved report. Conditions may have changed.".into());
    }
    if data.alerts.as_ref().is_some_and(|a| a.has_alerts()) {
        lines.push(
            "Weather alerts are listed. Check Weather Alerts for the full official information."
                .into(),
        );
    }
    if data.current.is_some() {
        lines.extend(
            current
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(6)
                .map(str::to_owned),
        );
    }
    if let Some(f) = &data.forecast {
        for p in f.periods.iter().take(6) {
            if let Some(detail) = p
                .detailed_forecast
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(p.short_forecast.as_deref())
                .filter(|s| !s.trim().is_empty())
            {
                lines.push(format!("{}. {}", p.name, detail.trim()));
            }
        }
    }
    lines.push(CLOSING.into());
    lines.join("\n\n")
}

const CLOSING: &str = "That's your local forecast from AccessiWeather.";
const COMMENTARY: &str = "\n\nAI commentary. Check official forecasts for details.\n\n";

/// The radar segment goes just before the sign-off, keeping any commentary after it.
fn with_radar(transcript: &str, radar: &str) -> String {
    transcript.replacen(CLOSING, &format!("{radar}\n\n{CLOSING}"), 1)
}

fn phrases(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let mut phrase = String::new();
        for word in line.split_whitespace() {
            if !phrase.is_empty() && phrase.len() + word.len() > 200 {
                out.push(std::mem::take(&mut phrase));
            }
            if !phrase.is_empty() {
                phrase.push(' ');
            }
            phrase.push_str(word);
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
    narration: bool,
    paused: AtomicBool,
    ai: aw_ai::CancelToken,
}
impl Job {
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.ai.cancel();
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}
thread_local! { static ACTIVE:RefCell<Option<Arc<Job>>>=const{RefCell::new(None)}; }
fn stop() {
    ACTIVE.with(|slot| {
        if let Some(job) = slot.take() {
            job.cancel();
        }
    });
}
fn status(label: StaticText, msg: &str) {
    label.set_label(msg);
    announce(msg);
}
enum Task {
    Playback,
    Download,
    Commentary,
}
fn run(
    label: StaticText,
    transcript: TextCtrl,
    task: Task,
    work: impl FnOnce(&Job) -> Result<(&'static str, Option<String>), String> + Send + 'static,
) {
    if ACTIVE.with(|s| s.borrow().is_some()) {
        announce("Stop the current task first.");
        return;
    }
    let job = Arc::new(Job {
        narration: matches!(task, Task::Playback),
        ..Default::default()
    });
    ACTIVE.with(|s| s.replace(Some(job.clone())));
    status(
        label,
        match task {
            Task::Playback => "Preparing narration.",
            Task::Download => "Downloading voices.",
            Task::Commentary => "Requesting commentary.",
        },
    );
    let worker = job.clone();
    in_background(
        move |_| work(&worker),
        move |result| {
            if job.stopped() {
                return;
            }
            ACTIVE.with(|s| s.take());
            match result {
                Ok((msg, new_text)) => {
                    if let Some(t) = new_text {
                        transcript.set_value(&t);
                    }
                    status(label, msg);
                }
                Err(e) => status(label, &e),
            }
        },
    );
}

const MUSIC: &[u8] = include_bytes!("../../breaks-in-the-clouds.ogg");

fn play(dir: &Path, text: &str, speaker: &str, job: &Job, music: bool) -> Result<(), String> {
    if !dir.join("model.onnx").is_file() {
        return Err("Download the English voice pack first.".into());
    }
    if job.stopped() {
        return Ok(());
    }
    let mut engine = Kokoro::load(dir).map_err(|e| e.to_string())?;
    engine.set_fallback(true).map_err(|e| e.to_string())?;
    if job.stopped() {
        return Ok(());
    }
    let device = DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
    let voice = Player::connect_new(device.mixer());
    let bed = Player::connect_new(device.mixer());
    if music {
        use rodio::Source;
        let source =
            rodio::Decoder::try_from(std::io::Cursor::new(MUSIC)).map_err(|e| e.to_string())?;
        bed.set_volume(0.0);
        bed.append(source.repeat_infinite());
    }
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
                    .map_err(|e| e.to_string());
                if send.send(result).is_err() {
                    break;
                }
            }
        });
        let mut intro = if music { 60 } else { 0 };
        let mut ending = false;
        let mut level = 0.0_f32;
        loop {
            if job.stopped() {
                break;
            }
            if job.paused.load(Ordering::Acquire) {
                voice.pause();
                bed.pause();
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            bed.play();
            voice.play();
            if intro > 0 {
                intro -= 1;
            } else if voice.empty() && !ending {
                match receive.try_recv() {
                    Ok(result) => {
                        let audio = result?;
                        voice.append(rodio::buffer::SamplesBuffer::new(
                            1.try_into().unwrap(),
                            audio
                                .sample_rate
                                .try_into()
                                .map_err(|_| "Invalid sample rate")?,
                            audio.samples,
                        ));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => ending = true,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
            let target = if ending {
                0.0
            } else if intro > 10 || voice.empty() && intro == 0 {
                0.28
            } else {
                0.085
            };
            level += (target - level).clamp(if ending { -0.004 } else { -0.022 }, 0.012);
            bed.set_volume(level);
            if ending && (!music || level <= 0.001) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        voice.stop();
        bed.stop();
        Ok(())
    })
}
pub(super) fn show() {
    let (Some(w), Some(state)) = (window(), with_state()) else {
        return;
    };
    let st = state.borrow();
    let Some(data) = st.current_weather_data.as_ref().filter(|d| {
        d.current.is_some() || d.forecast.as_ref().is_some_and(|f| !f.periods.is_empty())
    }) else {
        super::main_window::message_box(
            &w.frame,
            "Load weather for a location first.",
            "Local Broadcast",
            MessageDialogStyle::OK,
        );
        return;
    };
    let name = data.location.name.clone();
    let place = data.location.clone();
    let report = script(data, &w.current_conditions.get_value());
    let settings = st.config.settings.clone();
    let cache = st.ai_explanation_cache.clone();
    let voices = st.paths.config_dir.join("voices");
    drop(st);
    let dialog = Dialog::builder(&w.frame, &format!("Local Broadcast - {name}"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(760, 590)
        .build();
    let panel = Panel::builder(&dialog).build();
    let s = BoxSizer::builder(Orientation::Vertical).build();
    let title = StaticText::builder(&panel)
        .with_label("Broadcast &transcript:")
        .build();
    s.add(&title, 0, SizerFlag::Left, 5);
    let transcript = TextCtrl::builder(&panel)
        .with_value(&report)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::Rich2)
        .build();
    transcript.set_name("Broadcast transcript");
    s.add(&transcript, 1, SizerFlag::Expand | SizerFlag::All, 8);
    let narrator = StaticText::builder(&panel)
        .with_label("English &narrator:")
        .build();
    s.add(&narrator, 0, SizerFlag::Left, 5);
    let choice = Choice::builder(&panel)
        .with_choices(VOICES.iter().map(|v| v.0.to_string()).collect())
        .build();
    choice.set_name("English narrator");
    choice.set_selection(0);
    s.add(&choice, 0, SizerFlag::Expand | SizerFlag::All, 5);
    let speech_only = CheckBox::builder(&panel)
        .with_label("Speech only, no &music")
        .build();
    s.add(&speech_only, 0, SizerFlag::All, 5);
    let label = StaticText::builder(&panel)
        .with_label("Checking local radar. Play reads the transcript offline.")
        .build();
    label.set_name("Broadcast status");
    s.add(&label, 0, SizerFlag::Expand | SizerFlag::All, 5);
    // Not a Job: the radar check must not block Play, and closing ends it.
    let closed = Arc::new(AtomicBool::new(false));
    let open = closed.clone();
    in_background(
        move |http| aw_providers::radar::local_report(http, &place, chrono::Utc::now()),
        move |result| {
            if open.load(Ordering::Acquire) {
                return;
            }
            label.set_label(match result {
                Ok(Some(radar)) => {
                    transcript.set_value(&with_radar(&transcript.get_value(), &radar));
                    "Local radar added. Play reads the transcript offline."
                }
                Ok(None) => "Ready. Local radar covers US locations only.",
                Err(_) => "Local radar is unavailable right now. Play reads the forecast.",
            });
        },
    );
    let button = |title: &str| {
        let b = Button::builder(&panel).with_label(title).build();
        s.add(&b, 0, SizerFlag::Expand | SizerFlag::All, 3);
        b
    };
    let dir = voices.join(PACKAGE);
    button("&Play from start").on_click(move |_| {
        let text = transcript.get_value();
        let music = !speech_only.is_checked();
        let speaker = VOICES[choice.get_selection().unwrap_or(0) as usize].1;
        let dir = dir.clone();
        run(label, transcript, Task::Playback, move |job| {
            play(&dir, &text, speaker, job, music)?;
            Ok(("Broadcast finished.", None))
        });
    });
    button("Pa&use or resume").on_click(move |_| {
        ACTIVE.with(|s| {
            if let Some(job) = s.borrow().as_ref().filter(|j| j.narration) {
                let was_paused = job.paused.fetch_xor(true, Ordering::AcqRel);
                status(label, if was_paused { "Resumed." } else { "Paused." });
            }
        })
    });
    button("&Stop").on_click(move |_| {
        stop();
        status(label, "Stop requested.");
    });
    button("&Download Kokoro English voices").on_click(move |_| {
        let voices = voices.clone();
        run(label, transcript, Task::Download, move |job| {
            catalog::install(PACKAGE, &voices, None, &mut |_, _| {}, &job.stop)?;
            Ok(("Voices installed. Choose Play.", None))
        });
    });
    button("Send forecast and location to configured &AI for commentary").on_click(move |_| {
        if !ai_summary::has_selected_key(&settings) {
            status(label, ai_summary::NOT_CONFIGURED);
            return;
        }
        let current = transcript.get_value();
        let report = current
            .split(COMMENTARY)
            .next()
            .unwrap_or(&current)
            .to_owned();
        let (settings, cache, name) = (settings.clone(), cache.clone(), name.clone());
        run(label, transcript, Task::Commentary, move |job| {
            let summary = ai_summary::explain_text_product(
                &settings,
                cache,
                false,
                &report,
                "Local forecast",
                &name,
                &|_| {},
                &job.ai,
            )?;
            Ok((
                "AI commentary added to transcript.",
                Some(format!("{report}{COMMENTARY}{}", summary.text)),
            ))
        });
    });
    button("&Close").on_click(move |_| dialog.end_modal(ID_CLOSE));
    panel.set_sizer(s, true);
    let layout = BoxSizer::builder(Orientation::Vertical).build();
    layout.add(&panel, 1, SizerFlag::Expand, 0);
    dialog.set_sizer(layout, true);
    dialog.bind_internal(EventType::CHAR_HOOK, move |e: Event| {
        if e.get_key_code() == Some(WXK_ESCAPE) {
            e.skip(false);
            dialog.end_modal(ID_CLOSE);
        } else {
            e.skip(true);
        }
    });
    choice.set_focus();
    dialog.show_modal();
    closed.store(true, Ordering::Release);
    stop();
    dialog.destroy();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_music_decodes() {
        let mut source = rodio::Decoder::try_from(std::io::Cursor::new(MUSIC)).unwrap();
        assert!(source.by_ref().take(96000).any(|s| s.abs() > 0.005));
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
        let t = script(&data, "");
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
        let report = script(&data, "unrelated current conditions");
        assert!(report.contains("Salem") && report.contains("saved report"));
        assert!(!report.contains("unrelated"));
    }
    #[test]
    fn radar_goes_before_sign_off_and_keeps_commentary() {
        let data = WeatherData::new(aw_core::Location::new("Salem", 44.9, -123.0));
        let t = format!("{}{COMMENTARY}Breezy.", script(&data, ""));
        let t = with_radar(&t, "Local radar. Quiet.");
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
