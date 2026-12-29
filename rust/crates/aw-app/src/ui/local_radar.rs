//! Independent keyboard view of the selected location's two radar layers.
use super::{forecast_products as worker, main_window};
use crate::{app::with_state, screen_reader::announce};
use aw_core::Location;
use aw_providers::{
    http::HttpClient,
    radar::{
        self,
        precipitation::{self, Mosaic},
        Scan,
    },
};
use chrono::Utc;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use wxdragon::{prelude::*, timer::Timer};

type Layer<T> = Result<T, &'static str>;
pub(super) struct Snapshot {
    storms: Layer<Scan>,
    precipitation: Layer<Mosaic>,
}

pub(super) fn load(http: &dyn HttpClient, place: &Location, cancel: &AtomicBool) -> Snapshot {
    std::thread::scope(|scope| {
        let grid = scope.spawn(|| precipitation::fetch(http, place, cancel));
        let mut storms = match radar::local_scan(http, place, Utc::now(), cancel) {
            Ok(Some(scan)) => Ok(scan),
            Ok(None) => Err("Storm tracking unavailable."),
            Err(aw_providers::http::HttpError::Json { .. }) => {
                Err("Storm table invalid or out of date.")
            }
            Err(_) => Err("Storm table request failed."),
        };
        let mut precipitation = grid
            .join()
            .unwrap_or(Err("Precipitation grid unavailable."));
        if !cancel.load(Ordering::Acquire) {
            radar::add_landmarks(place, storms.as_mut().ok(), precipitation.as_mut().ok());
        }
        Snapshot {
            storms,
            precipitation,
        }
    })
}

// --offline uses the same views and controls with clearly labelled samples.
fn sample() -> Snapshot {
    let time = Utc::now() - chrono::Duration::minutes(3);
    let cell = radar::StormCell {
        radar: "SAMPLE".into(),
        landmark: None,
        id: "A1".into(),
        distance_miles: 16.,
        bearing: 270.,
        heading: Some(90.),
        speed_mph: Some(32.),
        max_dbz: 54.,
        top_feet: 32000.,
        severe_hail_percent: 40.,
        hail_percent: 60.,
        hail_inches: 1.,
        rotation_rank: 0,
        tornado_signature: false,
        scanned: time,
    };
    let second = radar::StormCell {
        id: "B2".into(),
        bearing: 90.,
        distance_miles: 9.,
        severe_hail_percent: 0.,
        hail_percent: 0.,
        hail_inches: 0.,
        max_dbz: 42.,
        ..cell.clone()
    };
    Snapshot {
        storms: Ok(Scan {
            checked: Utc::now(),
            cells: vec![cell, second],
            incomplete: false,
        }),
        precipitation: Ok(Mosaic {
            scanned: time,
            partial: true,
            areas: vec![
                precipitation::Area {
                    kind: "Rain",
                    distance: 7.,
                    bearing: 315.,
                    farthest: 12.,
                    points: 16,
                    peak_mm_hr: Some(3.2),
                    ..Default::default()
                },
                precipitation::Area {
                    kind: "Snow",
                    distance: 33.,
                    bearing: 0.,
                    farthest: 45.,
                    points: 75,
                    ..Default::default()
                },
            ],
        }),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RowKey {
    Overview,
    Storm(String, String),
    // Restore a spatial selection, without assuming a persistent track.
    Area(&'static str, Vec<u16>),
    Isolated(&'static str),
}

fn selection(keys: &[RowKey], previous: Option<&RowKey>) -> usize {
    let Some(previous) = previous else { return 0 };
    if let Some(index) = keys.iter().position(|key| key == previous) {
        return index;
    }
    if let RowKey::Area(kind, old) = previous {
        let points: std::collections::HashSet<_> = old.iter().collect();
        // Require majority overlap in both directions. A split or merger
        // should not silently move the user to a different detection.
        for (index, key) in keys.iter().enumerate() {
            if let RowKey::Area(next, cells) = key {
                if kind == next
                    && 2 * cells.iter().filter(|c| points.contains(*c)).count()
                        > cells.len().max(old.len())
                {
                    return index;
                }
            }
        }
    }
    0
}

struct PrecipRow {
    key: RowKey,
    label: String,
    details: String,
}

fn precipitation_rows(grid: &Mosaic) -> Vec<PrecipRow> {
    let mut rows = Vec::new();
    let mut grouped = Vec::new();
    for area in &grid.areas {
        if area.points == 1 && matches!(area.kind, "Rain" | "Snow") {
            if grouped.contains(&area.kind) {
                continue;
            }
            let singles: Vec<_> = grid
                .areas
                .iter()
                .filter(|a| a.kind == area.kind && a.points == 1)
                .collect();
            if singles.len() > 1 {
                grouped.push(area.kind);
                let mut label = format!(
                    "{} isolated single points. Nearest is {}",
                    singles.len(),
                    area.label()
                );
                if let Some(rate) = singles
                    .iter()
                    .filter_map(|a| a.peak_mm_hr)
                    .max_by(f64::total_cmp)
                {
                    label += &format!(". Highest available estimate in this group is {rate:.1} millimeters per hour");
                }
                let mut details = format!(
                    "{label}. NOAA MRMS. Isolated points may be noise. No reliable motion or arrival estimate. All points by distance follow.\n"
                );
                for (i, a) in singles.iter().enumerate() {
                    details += &format!("\n{}. {}.\n", i + 1, a.label());
                }
                rows.push(PrecipRow {
                    key: RowKey::Isolated(area.kind),
                    label,
                    details,
                });
                continue;
            }
        }
        rows.push(PrecipRow {
            key: RowKey::Area(area.kind, area.footprint.clone()),
            label: area.label(),
            details: area.details(),
        });
    }
    rows
}

struct Radar {
    id: u64,
    place: Location,
    twelve: bool,
    offline: bool,
    http: Arc<dyn HttpClient>,
    list: ListBox,
    details: TextCtrl,
    status: StaticText,
    pending: RefCell<Option<Arc<AtomicBool>>>,
    rows: RefCell<Vec<String>>,
    keys: RefCell<Vec<RowKey>>,
    previous: RefCell<Option<Scan>>,
    history: RefCell<precipitation::History>,
    saved: Vec<Location>,
    last: RefCell<Option<Snapshot>>,
}

impl Radar {
    fn refresh(&self) {
        if self.pending.borrow().is_some() {
            announce("Radar is already refreshing.");
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending.replace(Some(cancel.clone()));
        self.status
            .set_label("Refreshing radar. Previous results may be out of date.");
        let place = self.place.clone();
        let http = self.http.clone();
        let offline = self.offline;
        worker::in_background::<Self, _>(
            self.id,
            move || {
                if offline {
                    sample()
                } else {
                    load(&*http, &place, &cancel)
                }
            },
            |ui, mut snap| {
                if !ui.offline {
                    if let Ok(grid) = &mut snap.precipitation {
                        ui.history.borrow_mut().track(grid, &ui.place);
                    }
                }
                ui.pending.take();
                if let Some(Ok(scan)) = ui.last.replace(Some(snap)).map(|s| s.storms) {
                    ui.previous.replace(Some(scan));
                }
                ui.render();
            },
        );
    }

    fn compare(&self) {
        if self.offline || self.pending.borrow().is_some() {
            announce("Scan comparison unavailable while offline or refreshing.");
            return;
        }
        let Some(latest) = self
            .last
            .borrow()
            .as_ref()
            .and_then(|s| s.precipitation.as_ref().ok())
            .filter(|g| !g.partial && Utc::now() - g.scanned < chrono::Duration::minutes(15))
            .map(|g| g.scanned)
        else {
            announce("Comparison needs a current scan with complete precipitation coverage. Try refreshing radar.");
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending.replace(Some(cancel.clone()));
        let http = self.http.clone();
        let place = self.place.clone();
        let msg = "Checking precipitation scans from 4, 8 and 30 minutes earlier.";
        self.status.set_label(msg);
        announce(msg);
        worker::in_background::<Self, _>(
            self.id,
            move || precipitation::prior_scans(&*http, &place, latest, &cancel),
            move |ui, (mut history, count)| {
                ui.pending.take();
                let mut result =
                    "Earlier scans unavailable or incomplete. Current data unchanged.".to_owned();
                if let Some(grid) = ui
                    .last
                    .borrow_mut()
                    .as_mut()
                    .and_then(|s| s.precipitation.as_mut().ok())
                {
                    if count > 0
                        && grid.scanned == latest
                        && !grid.partial
                        && Utc::now() - latest < chrono::Duration::minutes(15)
                    {
                        history.track(grid, &ui.place);
                        ui.history.replace(history);
                        result = format!("Compared {count} of 3 earlier precipitation scans. Read the overview and area details.");
                    }
                } else {
                    result = "Precipitation scan expired. Refresh radar.".into();
                }
                ui.render();
                ui.status.set_label(&result);
                announce(&result);
            },
        );
    }

    fn render(&self) {
        let last = self.last.borrow();
        let Some(snapshot) = last.as_ref() else {
            return;
        };
        let mut labels = vec!["Radar overview".to_owned()];
        let mut rows = vec![String::new()];
        let mut keys = vec![RowKey::Overview];
        let mut overview = String::new();
        let now = Utc::now();
        let prefix = if self.offline {
            "Sample radar. Not real weather. "
        } else {
            ""
        };
        match &snapshot.storms {
            Ok(scan) if now - scan.checked < chrono::Duration::minutes(15) => {
                overview += &scan.summary(&self.place, self.twelve);
                let old = self.previous.borrow();
                for c in &scan.cells {
                    keys.push(RowKey::Storm(c.radar.clone(), c.id.clone()));
                    labels.push(c.label());
                    let checked = radar::local_time(scan.checked, &self.place, self.twelve);
                    let detail = c.details(
                        scan,
                        old.as_ref().filter(|_| !self.offline),
                        &self.place,
                        self.twelve,
                    );
                    let nearby = if self.offline {
                        String::new()
                    } else {
                        c.nearby(&self.place, &self.saved)
                    };
                    rows.push(format!(
                        "{prefix}Checked {checked}.\n\n{detail}{nearby}\n\n\
                        Radar estimates from NEXRAD via Iowa Environmental Mesonet. Check official Weather Alerts."
                    ));
                }
            }
            Ok(_) => overview += "Storm snapshot expired. Refresh radar.",
            Err(msg) => overview += msg,
        }
        overview += "\n\n";
        match &snapshot.precipitation {
            Ok(grid) if now - grid.scanned < chrono::Duration::minutes(15) => {
                overview += &grid.summary(&self.place, self.twelve);
                if !self.offline {
                    overview += &self.history.borrow_mut().record(grid);
                }
                for item in precipitation_rows(grid) {
                    keys.push(item.key);
                    labels.push(item.label);
                    rows.push(format!(
                        "{prefix}Scan from {}. {}{}",
                        radar::local_time(grid.scanned, &self.place, self.twelve),
                        item.details,
                        if grid.partial {
                            " Coverage is incomplete."
                        } else {
                            ""
                        }
                    ));
                }
            }
            Ok(_) => overview += "Precipitation scan expired. Refresh radar.",
            Err(msg) => overview += msg,
        }
        rows[0] = format!(
            "{prefix}{overview}\n\nTimes and distances refer to this snapshot. Coverage may be incomplete. \
            Check official Weather Alerts. Use arrows, Home or End to choose a detection, \
            Enter for details, F5 to refresh."
        );
        let mut summary = format!(
            "{prefix}{} radar items. {}",
            rows.len() - 1,
            if labels.len() == 1 {
                "Read overview for coverage."
            } else {
                "Arrows to explore. Enter for details."
            }
        );
        let old = self.keys.replace(keys);
        let previous = self.list.get_selection().and_then(|i| old.get(i as usize));
        let selected = selection(&self.keys.borrow(), previous);
        if selected == 0 && previous.is_some_and(|key| key != &RowKey::Overview) {
            summary += " Previous selection unavailable. Showing overview.";
        }
        self.rows.replace(rows);
        self.list
            .set_items(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        self.list.set_selection(selected as u32, true);
        self.select();
        self.status.set_label(&summary);
        announce(&summary);
    }
    fn select(&self) {
        if let Some(i) = self.list.get_selection() {
            if let Some(text) = self.rows.borrow().get(i as usize) {
                self.details.set_value(text);
                self.details.set_insertion_point(0);
            }
        }
    }
}

pub(super) fn show() {
    let (Some(w), Some(state)) = (main_window::window(), with_state()) else {
        return;
    };
    let st = state.borrow();
    let Some(place) = st.config.current_location.clone().filter(|p| {
        p.valid_coordinates()
            && aw_core::is_us_location(p)
            && !main_window::window_state(|s| s.all_locations_active)
    }) else {
        drop(st);
        main_window::message_box(
            &w.frame,
            "Select one US location to explore local radar.",
            "Local Radar",
            MessageDialogStyle::OK,
        );
        return;
    };
    let offline = st.offline;
    let twelve = st.config.settings.time_format_12hour;
    let http = st.http.clone();
    let saved = st.config.locations.clone();
    drop(st);
    let dialog = Dialog::builder(
        &w.frame,
        &format!(
            "Local Radar - {}{}",
            place.name,
            if offline { " (sample)" } else { "" }
        ),
    )
    .with_size(790, 580)
    .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
    .build();
    let panel = Panel::builder(&dialog).build();
    let s = BoxSizer::builder(Orientation::Vertical).build();
    let flags = SizerFlag::Expand | SizerFlag::All;
    let status = StaticText::builder(&panel)
        .with_label("Checking radar.")
        .build();
    s.add(&status, 0, flags, 6);
    s.add(
        &StaticText::builder(&panel)
            .with_label("Radar &items, storms by urgency then precipitation by distance:")
            .build(),
        0,
        flags,
        4,
    );
    let list = ListBox::builder(&panel).build();
    list.set_name("Radar items");
    list.append("Radar overview");
    list.set_selection(0, true);
    s.add(&list, 1, flags, 5);
    s.add(
        &StaticText::builder(&panel)
            .with_label("&Details at scan time:")
            .build(),
        0,
        flags,
        4,
    );
    let details = TextCtrl::builder(&panel)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::Rich2)
        .build();
    details.set_name("Radar details");
    s.add(&details, 2, flags, 5);
    let refresh = Button::builder(&panel)
        .with_label("&Refresh radar (F5)")
        .build();
    let compare = Button::builder(&panel)
        .with_label("Compare &earlier precipitation scans")
        .build();
    compare.enable(!offline);
    let close = Button::builder(&panel).with_label("&Close").build();
    s.add(&refresh, 0, flags, 4);
    s.add(&compare, 0, flags, 4);
    s.add(&close, 0, flags, 4);
    panel.set_sizer(s, true);
    let layout = BoxSizer::builder(Orientation::Vertical).build();
    layout.add(&panel, 1, SizerFlag::Expand, 0);
    dialog.set_sizer(layout, true);
    let id = worker::next_id();
    let ui = Rc::new(Radar {
        id,
        place,
        twelve,
        offline,
        http,
        list,
        details,
        status,
        pending: Default::default(),
        rows: Default::default(),
        keys: Default::default(),
        previous: Default::default(),
        history: Default::default(),
        saved,
        last: Default::default(),
    });
    worker::register(id, ui.clone());
    let view = ui.clone();
    list.on_selection_changed(move |_| view.select());
    list.on_item_double_clicked(move |_| details.set_focus());
    let view = ui.clone();
    refresh.on_click(move |_| view.refresh());
    let view = ui.clone();
    compare.on_click(move |_| view.compare());
    close.on_click(move |_| dialog.end_modal(ID_CLOSE));
    let view = ui.clone();
    dialog.bind_internal(EventType::CHAR_HOOK, move |e: Event| {
        match e.get_key_code() {
            Some(WXK_ESCAPE) => dialog.end_modal(ID_CLOSE),
            Some(WXK_F5) => view.refresh(),
            Some(WXK_RETURN)
                if !refresh.has_focus() && !compare.has_focus() && !close.has_focus() =>
            {
                details.set_focus()
            }
            Some(k) if e.alt_down() && k == 'I' as i32 => list.set_focus(),
            Some(k) if e.alt_down() && k == 'D' as i32 => details.set_focus(),
            _ => {
                e.skip(true);
                return;
            }
        }
        e.skip(false);
    });
    let expiry = Timer::new(&dialog);
    let view = ui.clone();
    expiry.on_tick(move |_| {
        let now = Utc::now();
        let mut changed = false;
        if let Some(s) = view.last.borrow_mut().as_mut() {
            if s.storms
                .as_ref()
                .is_ok_and(|scan| now - scan.checked >= chrono::Duration::minutes(15))
            {
                s.storms = Err("Storm snapshot expired. Refresh radar.");
                changed = true;
            }
            if s.precipitation
                .as_ref()
                .is_ok_and(|g| now - g.scanned >= chrono::Duration::minutes(15))
            {
                s.precipitation = Err("Precipitation scan expired. Refresh radar.");
                changed = true;
            }
        }
        if changed {
            view.render();
        }
    });
    expiry.start(30000, false);
    ui.refresh();
    list.set_focus();
    dialog.show_modal();
    expiry.stop();
    worker::unregister(id);
    if let Some(cancel) = ui.pending.take() {
        cancel.store(true, Ordering::Release);
    }
    dialog.destroy();
}

impl Snapshot {
    pub(super) fn broadcast(
        &mut self,
        place: &Location,
        twelve: bool,
        history: &mut precipitation::History,
    ) -> (chrono::DateTime<Utc>, String, &'static str) {
        let mut time = Utc::now();
        let mut text = match &self.storms {
            Ok(scan) => {
                time = time.min(scan.checked);
                scan.summary(place, twelve)
            }
            Err(e) => format!("Local radar. {e} Check official alerts for warnings."),
        };
        text += "\n";
        let msg = match (&self.storms, &self.precipitation) {
            (Ok(_), Ok(_)) => "Local radar added.",
            (Err(_), Err(_)) => "Radar unavailable. Forecast still available.",
            _ => "Partial radar data. Check Local Radar for details.",
        };
        match &mut self.precipitation {
            Ok(g) => {
                history.track(g, place);
                time = time.min(g.scanned);
                text += &g.summary(place, twelve);
                text += &history.record(g);
            }
            Err(e) => text += e,
        }
        (time, text, msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_restores_tracks_and_overlapping_areas_only() {
        let keys = [
            RowKey::Overview,
            RowKey::Storm("KX".into(), "A1".into()),
            RowKey::Area("Snow", vec![3, 4, 5]),
        ];
        assert_eq!(selection(&keys, Some(&keys[1])), 1);
        assert_eq!(
            selection(&keys, Some(&RowKey::Storm("KY".into(), "A1".into()))),
            0
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area("Snow", vec![2, 3, 4]))),
            2
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area("Snow", vec![1, 2, 3]))),
            0
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area("Rain", vec![3, 4, 5]))),
            0
        );
    }

    #[test]
    fn single_pixel_group_keeps_every_rate_and_hail_stays_separate() {
        let mut grid = sample().precipitation.unwrap();
        let single = |kind, rate| precipitation::Area {
            kind,
            peak_mm_hr: rate,
            points: 1,
            ..Default::default()
        };
        grid.areas = vec![
            single("Rain", Some(1.)),
            single("Rain", Some(42.)),
            single("Hail indication", None),
            single("Hail indication", None),
            single("Snow", None),
        ];
        let rows = precipitation_rows(&grid);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].key, RowKey::Isolated("Rain"));
        assert!(rows[0].details.contains("1.0 millimeters"));
        assert!(rows[0].details.contains("42.0 millimeters"));
        assert!(rows[0].label.contains("42.0 millimeters"));
        assert!(rows[1].label.contains("Hail") && rows[2].label.contains("Hail"));
        assert!(rows[3].label.contains("Snow"));
    }

    #[test]
    fn zero_tracked_storms_preserves_ordinary_rain_and_snow() {
        let mut snapshot = sample();
        snapshot.storms.as_mut().unwrap().cells.clear();
        let place = Location::new("Home", 40., -90.).with_country("US");
        let (_, text, _) = snapshot.broadcast(&place, true, &mut precipitation::History::default());
        assert!(text.contains("No recent storm cells reported"));
        assert!(text.contains("3.2 millimeters per hour, nearest edge about 7 miles northwest"));
        assert!(text.contains("Snow, nearest edge about 33 miles north"));
        assert!(!text.contains("No precipitation"));
    }
    #[test]
    fn local_radar_layers_fail_independently_without_a_false_clear() {
        let place = Location::new("Home", 40., -90.).with_country("US");
        let mut snapshot = sample();
        let mut history = precipitation::History::default();
        snapshot.storms = Err("Storm table unavailable.");
        let (_, text, msg) = snapshot.broadcast(&place, true, &mut history);
        assert!(
            text.contains("Rain")
                && text.contains("Snow")
                && text.contains("unavailable")
                && msg.contains("Partial")
        );
        snapshot.precipitation = Err("Grid unavailable.");
        let (_, text, msg) = snapshot.broadcast(&place, false, &mut history);
        assert!(
            msg.contains("unavailable")
                && !text.contains("No recent")
                && !text.contains("No precipitation")
        );
        snapshot.storms = sample().storms;
        let (_, text, msg) = snapshot.broadcast(&place, true, &mut history);
        assert!(
            msg.contains("Partial") && text.contains("hail") && text.contains("Grid unavailable")
        );
    }
}
