use super::*;

#[test]
fn command_respects_saved_audio_and_missing_voice() {
    assert_eq!(entry(90, 0, true), Entry::Continuous);
    assert_eq!(entry(57, 42, true), Entry::Continuous);
    assert_eq!(entry(0, 42, false), Entry::Continuous);
    assert_eq!(entry(0, 0, true), Entry::Muted);
    assert_eq!(entry(90, 42, false), Entry::MissingVoice);
}

#[test]
fn refreshed_radar_cannot_extend_a_paused_script() {
    let now = chrono::Utc::now();
    let first = now + chrono::Duration::minutes(2);
    let newer = now + chrono::Duration::minutes(8);
    let queued = cycle_deadline(now, Some(first));
    assert_eq!(cycle_deadline(first, Some(newer)), newer);
    assert_eq!(queued, first);
    assert_eq!(
        cycle_deadline(now, None),
        now + chrono::Duration::minutes(30)
    );
}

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
    let mut config =
        AppConfig::from_json(r#"{"settings":{"audio_output_device":"chosen","future_flag":true}}"#)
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
    fn get_binary(&self, url: &str, _: usize) -> Result<Vec<u8>, aw_providers::http::HttpError> {
        let missing = || aw_providers::http::HttpError::MissingFixture(url.into());
        let path = url
            .strip_prefix(aw_providers::radar::precipitation::provider::ARCHIVE)
            .ok_or_else(missing)?;
        let name = path.rsplit('/').next().ok_or_else(missing)?;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/radar");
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
    let mut place = aw_core::Location::new("Alabama motion point", 32.0, -86.0).with_country("US");
    place.timezone = Some("America/Chicago".into());
    let cache = ScanCache::default();
    let cancel = AtomicBool::new(false);
    let snapshot =
        super::super::local_radar::load(&NoaaArchive, &place, Clock::Archived(at), &cache, &cancel);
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
    let live = super::super::local_radar::load(&NoaaArchive, &place, Clock::Live, &cache, &cancel);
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
                text: "Here are the local conditions.",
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
#[test]
fn live_queue_discards_replaced_and_expired_work_and_waits_for_changes() {
    let now = chrono::Utc::now();
    let mut station = Station::default();
    let end = now + chrono::Duration::seconds(10);
    let update = |text: &str| {
        let mut b = Bulletin::default();
        b.put(Slot::Radar, vec![text.into()], Some(end));
        b.put(Slot::Period(0), vec!["Tonight. Cloudy.".into()], None);
        b
    };
    station.update(update("First scan."));
    let old = station.next(now).unwrap();
    station.update(update("Next scan."));
    assert!(!station.valid(&old, now));
    let new = station.next(now).unwrap();
    assert_eq!(new.text, "Next scan.");
    assert!(station.valid(&new, now));
    assert!(!station.valid(&new, end));
    assert_eq!(station.next(now).unwrap().text, "Tonight. Cloudy.");
    station.update(update("Next scan."));
    assert!(station.next(now).is_none());
    station.update(update("Expired."));
    assert!(station.next(end).is_none());
}

#[test]
fn live_station_has_one_local_opening_and_only_changed_weather_returns() {
    use aw_core::model::CurrentConditions;
    let now = chrono::Utc::now();
    let mut data = WeatherData::new(aw_core::Location::new("Halifax", 44.65, -63.57));
    data.current = Some(CurrentConditions {
        condition: Some("Cloudy".into()),
        temperature_c: Some(5.),
        ..Default::default()
    });
    let mut station = Station::default();
    let settings = AppSettings::default();
    station.update(bulletin(&data, &settings, now));
    let read = |station: &mut Station| {
        std::iter::from_fn(|| station.next(now).map(|p| p.text))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let first = read(&mut station);
    assert!(
        first.starts_with("Halifax.") && first.contains("Cloudy"),
        "{first}"
    );
    assert!(!first.to_lowercase().contains("accessiweather"));
    assert!(!Report {
        forecast: first,
        ..Default::default()
    }
    .text()
    .to_lowercase()
    .contains("accessiweather"));
    station.update(bulletin(
        &data,
        &settings,
        now + chrono::Duration::minutes(5),
    ));
    assert!(read(&mut station).is_empty());
    data.current.as_mut().unwrap().condition = Some("Snow".into());
    station.update(bulletin(
        &data,
        &settings,
        now + chrono::Duration::minutes(6),
    ));
    let update = read(&mut station);
    assert!(
        update.contains("Snow") && !update.contains("Halifax") && !update.contains("forecast"),
        "{update}"
    );
}

#[test]
fn paused_refresh_cannot_resume_old_words_or_leak_to_reopened_station() {
    let job = Job {
        continuous: true,
        narration: true,
        voice: AtomicU8::new(50),
        ..Default::default()
    };
    let put = |job: &Job, text: &str| {
        let mut b = Bulletin::default();
        b.put(Slot::Radar, vec![text.into()], None);
        job.station.lock().unwrap().update(b);
    };
    put(&job, "Old radar.");
    let pending = job.next_phrase().unwrap();
    job.paused.store(true, Ordering::Release);
    put(&job, "New radar.");
    assert!(!job.valid(&pending));
    job.paused.store(false, Ordering::Release);
    let next = job.next_phrase().unwrap();
    assert_eq!(next.text, "New radar.");
    job.cancel();
    assert!(!job.valid(&next) && job.next_phrase().is_none());
    let reopened = Job::default();
    assert!(
        !reopened.stopped()
            && reopened
                .station
                .lock()
                .unwrap()
                .next(chrono::Utc::now())
                .is_none()
    );
}

#[test]
fn idle_station_releases_producer_if_output_fails() {
    let job = Job::default();
    job.output_closed.store(true, Ordering::Release);
    assert!(job.next_phrase().is_none());
    assert!(!job.stopped(), "the error must still reach the dialog");
}

#[test]
fn tune_in_during_location_change_waits_without_reading_previous_town() {
    let selected = aw_core::Location::new("Halifax", 44.65, -63.57);
    let previous = WeatherData::new(aw_core::Location::new("Toronto", 43.65, -79.38));
    let initial = initial_weather(&selected, Some(&previous));
    let text = fixture_script(&initial);
    assert!(
        text.starts_with("Halifax.")
            && text.contains("Waiting for an update")
            && !text.contains("Toronto"),
        "{text}"
    );
    assert!(!text.contains("No unexpired"), "{text}");
}

#[test]
fn canadian_pressure_is_pronounced_in_full() {
    assert_eq!(spoken_units("101.1 kPa"), "101.1 kilopascals");
}

#[test]
fn new_station_has_a_bed_but_saved_levels_win() {
    use serde_json::json;
    for fresh in [json!(null), json!({}), json!({"voice":70})] {
        assert_eq!(Preferences::read(&fresh).music, 35);
    }
    for volume in [0, 1, 42, 100] {
        let prefs = Preferences::read(&json!({"music":volume,"voice":0}));
        assert_eq!((prefs.voice, prefs.music), (0, volume));
        assert_eq!(Preferences::read(&prefs.value()), prefs);
    }
}
