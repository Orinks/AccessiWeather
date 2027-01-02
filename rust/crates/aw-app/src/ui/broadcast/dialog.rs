use super::*;

pub(in crate::ui) fn show() {
    let (Some(w), Some(state)) = (window(), with_state()) else {
        return;
    };
    let existing = background::current();
    if existing
        .as_ref()
        .is_some_and(|s| s.controls.get().is_some())
    {
        return;
    }
    let reconnect = existing.is_some();
    let st = state.borrow();
    let all = existing.as_ref().map_or_else(
        || crate::ui::main_window::window_state(|s| s.all_locations_active),
        |s| s.all.is_some(),
    );
    let selected = existing.as_ref().map(|s| s.place.clone()).or_else(|| {
        if all {
            st.config
                .locations
                .iter()
                .find(|p| p.valid_coordinates())
                .cloned()
        } else {
            st.config
                .current_location
                .clone()
                .filter(|p| p.valid_coordinates())
        }
    });
    let Some(place) = selected else {
        drop(st);
        crate::ui::main_window::message_box(
            &w.frame,
            "Save a location before starting Local Broadcast.",
            "Local Broadcast",
            MessageDialogStyle::OK,
        );
        return;
    };
    let name = if all {
        format!("All Locations ({} saved)", st.config.locations.len())
    } else {
        place.name.clone()
    };
    let weather = initial_weather(&place, st.current_weather_data.as_ref());
    let refresh = !reconnect
        && !all
        && !st.is_updating
        && weather.current.is_none()
        && weather.forecast.is_none();
    let offline = st.offline;
    let mut forecast = if all {
        "Checking saved locations.".into()
    } else {
        script(&weather, &st.config.settings, chrono::Utc::now())
    };
    if offline {
        forecast.insert_str(0, "Sample weather. Not current conditions.\n\n");
    }
    let report = Report {
        forecast,
        ..Default::default()
    };
    let radar_access = st.radar.clone();
    let prefs = existing.as_ref().map_or_else(
        || {
            Preferences::read(
                st.config
                    .settings
                    .extra
                    .get(PREFS)
                    .unwrap_or(&serde_json::Value::Null),
            )
        },
        |s| s.saved.get(),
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
    // Make the first tab stop short even if the platform resets focus on show.
    let pause = Button::builder(&panel)
        .with_label("Pa&use or resume")
        .build();
    s.add(&pause, 0, SizerFlag::Expand | SizerFlag::All, 3);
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
    let label = StaticText::builder(&panel)
        .with_label("Opening local broadcast.")
        .build();
    s.add(&label, 0, SizerFlag::Expand | SizerFlag::All, 3);
    let id = existing.as_ref().map_or_else(worker::next_id, |s| s.id);
    let ui = existing.unwrap_or_else(|| {
        Rc::new(Broadcast {
            cycle_until: Default::default(),
            warnings: RefCell::new(urgent(&weather, chrono::Utc::now())),
            weather: RefCell::new(weather),
            received: std::cell::Cell::new(std::time::Instant::now()),
            place,
            offline,
            settings: settings.clone(),
            dir: voices.join(PACKAGE),
            radar_access,
            radar_expires: Default::default(),
            id,
            report: RefCell::new(report),
            radar: RefCell::default(),
            active: RefCell::default(),
            controls: Cell::new(None),
            saved: Cell::new(prefs),
            all: all.then(RefCell::default),
            timer: RefCell::default(),
            radar_note: RefCell::new("Checking radar.".into()),
            last_tick: Cell::new(chrono::Utc::now()),
        })
    });
    ui.controls.set(Some(Controls {
        transcript,
        label,
        radar_status,
        choice,
        track,
        music_toggle,
        voice,
        music,
    }));
    if !reconnect {
        worker::register(id, ui.clone());
        OPEN.with(|o| o.replace(Rc::downgrade(&ui)));
        ui.start_timer(&w.frame);
    } else {
        ui.rebuild();
        radar_status.set_label(&ui.radar_note.borrow());
        label.set_label(ui.playback_status());
    }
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
    if refresh {
        crate::ui::refresh::refresh_weather_async(false);
    }
    if !reconnect {
        ui.check_radar();
    }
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
    pause.on_click(move |_| pause_ui.toggle_pause());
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
                                    ui.label(),
                                    &format!("Downloading voices, {percent} percent."),
                                );
                            }
                        });
                    }
                },
                &job.stop,
            )
            .map_err(|_| "Voice download failed. Check connection and disk space, then retry.")?;
            Ok((
                "Voices installed. Press Alt+C to start continuous playback.",
                None,
            ))
        });
    });
    let ai_ui = ui.clone();
    let ai = button("Send forecast and location to configured &AI for commentary");
    ai.enable(!offline && !all);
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
    button("C&lose controls").on_click(move |_| dialog.end_modal(ID_CLOSE));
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
    pause.set_focus();
    if !reconnect {
        match entry(
            prefs.voice,
            prefs.music,
            ui.dir.join("model.onnx").is_file(),
        ) {
            Entry::Continuous => ui.start(true, false),
            Entry::Muted => {
                voice.set_focus();
                status(
                    label,
                    "Both volumes are muted. Raise a volume and press Alt+C to start.",
                );
            }
            Entry::MissingVoice if offline => {
                voice.set_focus();
                status(label, "English voices are unavailable in this sample profile. Alt+T opens the transcript.");
            }
            Entry::MissingVoice => {
                download.set_focus();
                status(
                    label,
                    "Download English voices with Alt+D, then press Alt+C to start.",
                );
            }
        }
    }
    dialog.show_modal();
    let changed = ui.preferences();
    ui.saved.set(changed);
    ui.controls.set(None);
    if !ui.playing() {
        ui.stop();
    }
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
