//! Tools > Weather Soundscape. A single, explicitly started session may
//! outlive the mixer. No playback state is saved to disk.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use aw_audio::soundscape::{Levels, Playback, Scene, Status, CREDITS};
use aw_core::{settings::AppConfig, Location};
use chrono::Utc;
use wxdragon::prelude::*;

use super::main_window as mw;
use crate::app::{save, with_state};

const PREFS: &str = "weather_soundscape_levels";
const TITLE: &str = "Weather Soundscape";
const UNAVAILABLE: &str = "No supported fresh conditions. Refresh the weather and try again.";

struct Session {
    audio: Playback,
    location: Location,
    all: bool,
    levels: Levels,
    scene: Scene,
    status: Status,
    /// With All Locations, the time the next saved place takes over.
    rotate_at: Option<Instant>,
}

/// How long each place plays when rotating through All Locations.
const ROTATE_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Mixer {
    location: Choice,
    play: Button,
    stop: Button,
    background: Button,
    rotate: CheckBox,
    volumes: [SpinCtrl; 8],
    status: TextCtrl,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static MIXER: Cell<Option<Mixer>> = const { Cell::new(None) };
    static TIMER: RefCell<Option<Timer<Frame>>> = const { RefCell::new(None) };
    static MENU_DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn all_locations() -> bool {
    mw::window_state(|w| w.all_locations_active)
}

fn suspended() -> bool {
    MENU_DEPTH.get() > 0
        || crate::radio::radio().is_some_and(|r| r.ctx.session.is_playing())
        || MIXER.get().map_or_else(
            || mw::main_frame().is_none_or(|frame| !frame.is_enabled()),
            |m| !m.status.is_enabled(),
        )
}

/// Hold the soundscape for the full lifetime of other modal menu commands,
/// including narration. Nested wx event loops still dispatch our timer.
pub(super) struct MenuHold;

pub(super) fn hold_for_menu() -> MenuHold {
    MENU_DEPTH.set(MENU_DEPTH.get() + 1);
    SESSION.with_borrow(|s| {
        if let Some(s) = s {
            s.audio.update(s.scene, s.levels, true);
        }
    });
    MenuHold
}

impl Drop for MenuHold {
    fn drop(&mut self) {
        MENU_DEPTH.set(MENU_DEPTH.get() - 1);
    }
}

fn current_scene(location: &Location) -> Option<Scene> {
    let state = with_state()?;
    let (fetched, current) = state.borrow().client.current_snapshot(location)?;
    Scene::from_current(&current, fetched, Utc::now())
}

/// The next saved place after `current`, in display order, with fresh
/// supported conditions. Places without them are skipped, never guessed.
fn next_in_rotation<'a>(
    places: &'a [Location],
    current: &Location,
    fresh: impl Fn(&Location) -> Option<Scene>,
) -> Option<(&'a Location, Scene)> {
    let start = places
        .iter()
        .position(|l| l.name == current.name)
        .map_or(0, |i| i + 1);
    (0..places.len())
        .map(|k| &places[(start + k) % places.len()])
        .filter(|l| l.name != current.name)
        .find_map(|l| fresh(l).map(|scene| (l, scene)))
}

/// Move the session to the next fresh place. Returns false when no other
/// place has fresh supported conditions.
fn rotate() -> bool {
    let Some(current) = SESSION.with_borrow(|s| s.as_ref().map(|s| s.location.clone())) else {
        return false;
    };
    let places = mw::ordered_saved_locations();
    let Some((next, scene)) = next_in_rotation(&places, &current, current_scene) else {
        return false;
    };
    let next = next.clone();
    let pause = suspended();
    let message = SESSION.with_borrow_mut(|slot| {
        let s = slot.as_mut()?;
        s.audio.update(scene, s.levels, pause);
        s.location = next.clone();
        s.scene = scene;
        s.status = s.audio.status();
        s.rotate_at = Some(Instant::now() + ROTATE_EVERY);
        Some(format!(
            "Now playing {} — {}.",
            next.name,
            scene.description()
        ))
    });
    if let Some(mixer) = MIXER.get() {
        if let Some(i) = places.iter().position(|l| l.name == next.name) {
            mixer.location.set_selection(i as u32);
        }
    }
    if let Some(message) = message {
        display(&message, true);
    }
    true
}

fn still_selected(location: &Location, all: bool) -> bool {
    let Some(state) = with_state() else {
        return false;
    };
    all == all_locations() && matches_selection(&state.borrow().config, location, all)
}

fn matches_selection(config: &AppConfig, location: &Location, all: bool) -> bool {
    config
        .find_location(&location.name)
        .is_some_and(|l| l.latitude == location.latitude && l.longitude == location.longitude)
        && (all
            || config
                .current_location
                .as_ref()
                .is_some_and(|l| l.name == location.name))
}

fn display(message: &str, announce: bool) {
    if let Some(mixer) = MIXER.get() {
        mixer.status.change_value(message);
        if announce {
            crate::screen_reader::announce(message);
        }
    } else if announce {
        mw::set_status(message);
    }
}

fn stop(reason: &str) {
    let was_playing = SESSION.with_borrow_mut(Option::take).is_some();
    TIMER.with_borrow(|timer| {
        if let Some(timer) = timer {
            timer.stop();
        }
    });
    if let Some(mixer) = MIXER.get() {
        mixer.buttons(false);
    }
    if was_playing || MIXER.get().is_some() {
        display(reason, was_playing);
    }
}

pub(super) fn stop_playing() {
    stop("Weather Soundscape stopped.");
}

pub(super) fn shutdown() {
    SESSION.with_borrow_mut(Option::take);
    TIMER.with_borrow_mut(Option::take);
    MIXER.set(None);
}

fn status_text(location: &Location, scene: Scene, status: &Status) -> String {
    let action = match status {
        Status::Starting => "Starting",
        Status::Playing => "Playing",
        Status::Paused => {
            return format!(
                "Paused for foreground audio. {} — {}.",
                location.name,
                scene.description()
            )
        }
        Status::Failed(e) => return format!("Soundscape stopped. {e}"),
    };
    format!("{action} for {} — {}.", location.name, scene.description())
}

/// Refresh just the current observation, never the weather service itself.
fn tick() {
    let target = SESSION.with_borrow(|s| s.as_ref().map(|s| (s.location.clone(), s.all)));
    let Some((location, all)) = target else {
        return;
    };
    if !still_selected(&location, all) {
        stop("Weather Soundscape stopped after the location changed.");
        return;
    }
    let pause = suspended();
    let rotating = SESSION.with_borrow(|s| s.as_ref().and_then(|s| s.rotate_at));
    let Some(scene) = current_scene(&location) else {
        // A stale place hands over to the next fresh one instead of
        // continuing on old conditions.
        if rotating.is_none() || !rotate() {
            stop(&format!("Weather Soundscape stopped. {UNAVAILABLE}"));
        }
        return;
    };
    if let Some(due) = rotating {
        if pause {
            // Paused time doesn't count toward a place's turn.
            SESSION.with_borrow_mut(|slot| {
                if let Some(s) = slot.as_mut() {
                    s.rotate_at = Some(due.max(Instant::now() + Duration::from_secs(5)));
                }
            });
        } else if Instant::now() >= due && rotate() {
            return;
        } else if Instant::now() >= due {
            // No other fresh place. Keep this one and look again later.
            SESSION.with_borrow_mut(|slot| {
                if let Some(s) = slot.as_mut() {
                    s.rotate_at = Some(Instant::now() + ROTATE_EVERY);
                }
            });
        }
    }
    let changed = SESSION.with_borrow_mut(|slot| {
        let s = slot.as_mut()?;
        if let Some(mixer) = MIXER.get() {
            s.levels = mixer.levels();
        }
        s.audio.update(scene, s.levels, pause);
        let status = s.audio.status();
        if s.scene == scene && s.status == status {
            return None;
        }
        s.scene = scene;
        s.status = status.clone();
        Some(status)
    });
    if let Some(status) = changed {
        let message = status_text(&location, scene, &status);
        if matches!(status, Status::Failed(_)) {
            stop(&message);
        } else {
            display(&message, false);
        }
    }
}

impl Mixer {
    fn buttons(self, playing: bool) {
        self.play.enable(!playing);
        self.stop.enable(playing);
        self.background.enable(playing);
        self.rotate.enable(!playing && all_locations());
    }

    fn levels(self) -> Levels {
        Levels::from_percent(
            self.volumes
                .map(|control| control.value().clamp(0, 100) as u8),
        )
    }

    fn start(self) {
        let (Some(state), Some(name), Some(frame)) = (
            with_state(),
            self.location.get_string_selection(),
            mw::main_frame(),
        ) else {
            return;
        };
        let Some(location) = state.borrow().config.find_location(&name).cloned() else {
            return;
        };
        let all = all_locations();
        let Some(scene) = current_scene(&location).filter(|_| still_selected(&location, all))
        else {
            display(&format!("{name}. {UNAVAILABLE}"), true);
            return;
        };
        let levels = self.levels();
        let audio = match Playback::start(scene, levels, suspended()) {
            Ok(audio) => audio,
            Err(e) => {
                display(&format!("Could not start the soundscape. {e}"), true);
                return;
            }
        };
        let started = TIMER.with_borrow_mut(|slot| {
            let timer = slot.get_or_insert_with(|| {
                let timer = Timer::new(&frame);
                timer.on_tick(|_| tick());
                timer
            });
            timer.start(200, false)
        });
        if !started {
            display("Could not start the weather update timer.", true);
            return;
        }
        let status = Status::Starting;
        let mut message = status_text(&location, scene, &status);
        let rotate_at = (all && self.rotate.is_checked()).then(|| Instant::now() + ROTATE_EVERY);
        if rotate_at.is_some() {
            message += " Rotating through saved locations every minute.";
        }
        SESSION.set(Some(Session {
            audio,
            location,
            all,
            levels,
            scene,
            status,
            rotate_at,
        }));
        self.buttons(true);
        self.stop.set_focus();
        display(&message, true);
    }
}

/// Give a control a name that screen readers announce on every desktop.
/// wxWidgets sets it on Windows and macOS and does nothing on GTK, where the
/// control's ATK object is named directly.
fn accessible_name(control: &impl WxWidget, name: &str) {
    control.set_accessibility_label(name);
    #[cfg(target_os = "linux")]
    gtk_accessible_name(control.get_handle(), name);
}

#[cfg(target_os = "linux")]
fn gtk_accessible_name(widget: *mut std::ffi::c_void, name: &str) {
    use std::ffi::{c_char, c_void, CString};
    #[link(name = "gtk-3")]
    unsafe extern "C" {
        fn gtk_widget_get_accessible(widget: *mut c_void) -> *mut c_void;
    }
    #[link(name = "atk-1.0")]
    unsafe extern "C" {
        fn atk_object_set_name(accessible: *mut c_void, name: *const c_char);
    }
    let Ok(name) = CString::new(name) else {
        return;
    };
    if widget.is_null() {
        return;
    }
    // SAFETY: wxGTK returns the control's live GtkWidget, and GTK owns the
    // returned AtkObject. ATK copies the name.
    unsafe {
        let accessible = gtk_widget_get_accessible(widget);
        if !accessible.is_null() {
            atk_object_set_name(accessible, name.as_ptr());
        }
    }
}

fn credits(parent: &Dialog) {
    let dialog = Dialog::builder(parent, "Weather Soundscape audio credits")
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let text = TextCtrl::builder(&dialog)
        .with_style(TextCtrlStyle::ReadOnly | TextCtrlStyle::MultiLine)
        .with_value(CREDITS)
        .build();
    text.set_accessibility_label("Audio credits and licenses");
    text.set_insertion_point(0);
    sizer.add(&text, 1, SizerFlag::All | SizerFlag::Expand, 8);
    let close = Button::builder(&dialog)
        .with_id(ID_CANCEL)
        .with_label("&Close")
        .build();
    sizer.add(&close, 0, SizerFlag::All | SizerFlag::AlignRight, 8);
    dialog.set_sizer(sizer, true);
    dialog.set_size(Size::new(540, 380));
    text.set_focus();
    dialog.show_modal();
    dialog.destroy();
}

pub(super) fn show() {
    let (Some(frame), Some(state)) = (mw::main_frame(), with_state()) else {
        return;
    };
    let all = all_locations();
    let names: Vec<_> = if all {
        mw::ordered_saved_locations()
            .into_iter()
            .map(|l| l.name)
            .collect()
    } else {
        state
            .borrow()
            .config
            .current_location
            .iter()
            .map(|l| l.name.clone())
            .collect()
    };
    if names.is_empty() {
        mw::message_box(
            &frame,
            "Add a saved location first.",
            TITLE,
            MessageDialogStyle::OK,
        );
        return;
    }
    let levels: Levels = state
        .borrow()
        .config
        .settings
        .extra
        .get(PREFS)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let active = SESSION.with_borrow(|s| {
        s.as_ref().map(|s| {
            (
                s.location.name.clone(),
                status_text(&s.location, s.scene, &s.status),
            )
        })
    });
    let selection = active
        .as_ref()
        .and_then(|(name, _)| names.iter().position(|n| n == name))
        .unwrap_or(0);
    let title = if state.borrow().offline {
        "Weather Soundscape (sample weather)"
    } else {
        TITLE
    };
    let heading = if all {
        format!("{title} — All Locations")
    } else {
        format!("{title} — {}", names[0])
    };
    let dialog = Dialog::builder(&frame, &heading)
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let wide = SizerFlag::Expand | SizerFlag::Top | SizerFlag::Left | SizerFlag::Right;
    let label = |s: &str| StaticText::builder(&dialog).with_label(s).build();
    sizer.add(&label("With headphones, north is ahead and east is on your right.\nThese sounds illustrate current weather. Use Weather Alerts for warnings."), 0, wide, 8);
    sizer.add(&label("Soundscape &location"), 0, wide, 8);
    let location = Choice::builder(&dialog).with_choices(names).build();
    accessible_name(&location, "Soundscape location");
    location.set_selection(selection as u32);
    location.enable(all);
    sizer.add(&location, 0, wide, 8);
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let button = |text: &str| {
        let b = Button::builder(&dialog).with_label(text).build();
        buttons.add(&b, 0, SizerFlag::Right, 8);
        b
    };
    let play = button("&Play");
    let stop = button("&Stop");
    let background = button("Keep playing in &background");
    sizer.add_sizer(&buttons, 0, wide, 8);
    let rotate = CheckBox::builder(&dialog)
        .with_label("&Rotate through saved locations, one at a time, every minute")
        .build();
    rotate.set_value(SESSION.with_borrow(|s| s.as_ref().is_some_and(|s| s.rotate_at.is_some())));
    sizer.add(&rotate, 0, wide, 8);
    sizer.add(&label("Stat&us"), 0, wide, 6);
    let status = TextCtrl::builder(&dialog)
        .with_style(TextCtrlStyle::ReadOnly | TextCtrlStyle::MultiLine)
        .build();
    status.set_accessibility_label("Soundscape status");
    status.set_min_size(Size::new(-1, 52));
    status.change_value(
        active
            .as_ref()
            .map_or("Stopped. Choose Play to start.", |(_, s)| s.as_str()),
    );
    sizer.add(&status, 1, wide, 8);
    sizer.add(&label("Volume in percent. Zero mutes a layer."), 0, wide, 8);
    // Windows and macOS take explicit names. GTK gets them through ATK
    // because an adjacent StaticText isn't linked to the control there.
    let labels = [
        "&Master",
        "&Day ambience",
        "&Night ambience",
        "&Wind",
        "&Rain",
        "Sn&ow",
        "&Ice",
        "Distant &thunder",
    ];
    // Two label/control pairs per row keep the footer in reach on smaller
    // desktops. Native creation order is also keyboard traversal order.
    let grid = FlexGridSizer::builder(0, 4)
        .with_hgap(10)
        .with_vgap(6)
        .build();
    grid.add_growable_col(1, 1);
    grid.add_growable_col(3, 1);
    let volumes = std::array::from_fn(|i| {
        let name = labels[i].replace('&', "");
        let initial = levels.percent()[i];
        let text = label(labels[i]);
        grid.add(&text, 0, SizerFlag::AlignCenterVertical, 0);
        let control = SpinCtrl::builder(&dialog)
            .with_range(0, 100)
            .with_initial_value(i32::from(initial))
            .build();
        accessible_name(&control, &format!("{name} volume, percent"));
        control.set_tooltip(&format!("{name} volume, 0 to 100 percent"));
        grid.add(&control, 0, SizerFlag::Expand, 0);
        control
    });
    sizer.add_sizer(&grid, 0, wide, 8);
    let mixer = Mixer {
        location,
        play,
        stop,
        background,
        rotate,
        volumes,
        status,
    };
    mixer.buttons(active.is_some());
    sizer.add(
        &label("Close or Escape stops playback. Use Tools to stop background playback."),
        0,
        wide,
        8,
    );
    let footer = BoxSizer::builder(Orientation::Horizontal).build();
    let about = Button::builder(&dialog)
        .with_label("&Audio credits")
        .build();
    footer.add(&about, 0, SizerFlag::Right, 8);
    let close = Button::builder(&dialog)
        .with_id(ID_CANCEL)
        .with_label("&Close")
        .build();
    footer.add(&close, 0, SizerFlag::empty(), 0);
    sizer.add_sizer(&footer, 0, SizerFlag::All | SizerFlag::AlignRight, 8);
    dialog.set_sizer(sizer, true);
    dialog.fit();
    dialog.centre();

    location.on_selection_changed(move |_| stop_playing());
    play.on_click(move |_| mixer.start());
    stop.on_click(move |_| {
        stop_playing();
        play.set_focus();
    });
    background.on_click(move |_| dialog.end_modal(ID_OK));
    about.on_click(move |_| credits(&dialog));
    MIXER.set(Some(mixer));
    if active.is_some() {
        stop.set_focus();
    } else if all {
        location.set_focus();
    } else {
        play.set_focus();
    }
    let keep = dialog.show_modal() == ID_OK && SESSION.with_borrow(Option::is_some);
    let new_levels = mixer.levels();
    if keep {
        SESSION.with_borrow_mut(|slot| {
            if let Some(s) = slot {
                s.levels = new_levels;
            }
        });
    }
    MIXER.set(None);
    if !keep {
        stop_playing();
    }
    dialog.destroy();
    if new_levels != levels {
        let mut st = state.borrow_mut();
        st.config
            .settings
            .extra
            .insert(PREFS.into(), serde_json::json!(new_levels));
        if save(&st).is_err() {
            mw::set_status("Could not save soundscape levels.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_offline_client_supplies_both_us_and_international_scenes() {
        use aw_providers::client::{live::Live, WeatherClient};
        use chrono::TimeZone;
        use std::sync::Arc;

        let now = Utc.with_ymd_and_hms(2026, 12, 29, 15, 30, 0).unwrap();
        let live = Live::new(crate::fixtures::offline_client(now));
        let settings = aw_core::settings::AppSettings::default();
        let client = WeatherClient::new(live.sources(&settings), settings, "auto", None)
            .with_clock(Arc::new(move || now));
        let locations = [
            Location::new("Philadelphia", 39.9526, -75.1652).with_country("US"),
            Location::new("London", 51.5, -0.1).with_country("GB"),
        ];
        for l in &locations {
            assert!(client.current_snapshot(l).is_none());
            let _ = client.get_weather_data(l, false);
        }
        let scenes = locations.map(|l| {
            let (when, current) = client.current_snapshot(&l).unwrap();
            Scene::from_current(&current, when, now).unwrap()
        });
        assert_ne!(scenes[0], scenes[1]);
    }

    #[test]
    fn rotation_takes_the_next_fresh_place_and_never_a_stale_one() {
        use chrono::TimeZone;
        let places = ["A", "B", "C"].map(|n| Location::new(n, 40.0, -90.0));
        let now = Utc.with_ymd_and_hms(2026, 12, 29, 15, 30, 0).unwrap();
        let c = aw_core::model::CurrentConditions {
            condition: Some("Light rain".into()),
            ..Default::default()
        };
        let rain = Scene::from_current(&c, now, now).unwrap();
        let fresh = |stale: &'static [&'static str]| {
            move |l: &Location| (!stale.contains(&l.name.as_str())).then_some(rain)
        };
        let next = |current: usize, stale| {
            next_in_rotation(&places, &places[current], fresh(stale)).map(|(l, _)| l.name.clone())
        };
        assert_eq!(next(0, &[]).as_deref(), Some("B"));
        assert_eq!(next(2, &[]).as_deref(), Some("A"));
        assert_eq!(next(0, &["B"]).as_deref(), Some("C"));
        assert_eq!(next(0, &["B", "C"]), None);
        let gone = Location::new("Removed", 1.0, 1.0);
        assert_eq!(
            next_in_rotation(&places, &gone, fresh(&[]))
                .map(|(l, _)| l.name.clone())
                .as_deref(),
            Some("A")
        );
    }

    #[test]
    fn all_allows_one_other_saved_place_and_stops_on_edits_or_removal() {
        let london = Location::new("London", 51.5, -0.1);
        let seattle = Location::new("Seattle", 47.6, -122.3);
        let mut config = AppConfig {
            current_location: Some(london.clone()),
            locations: vec![london.clone(), seattle.clone()],
            ..Default::default()
        };
        assert!(matches_selection(&config, &london, false));
        assert!(!matches_selection(&config, &seattle, false));
        assert!(matches_selection(&config, &seattle, true));
        config.locations[1].latitude += 1.0;
        assert!(!matches_selection(&config, &seattle, true));
        config.locations.remove(0);
        assert!(!matches_selection(&config, &london, false));
        assert!(!matches_selection(&config, &london, true));
    }
}
