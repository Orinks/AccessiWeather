//! Independent keyboard view of the selected location's two radar layers.
use super::{forecast_products as worker, main_window};
use crate::{app::with_state, screen_reader::announce};
use aw_core::Location;
use aw_providers::{
    http::HttpClient,
    radar::{
        self,
        shared::{self, Clock, Echo, PrecipKind, Report, ScanCache, ScanContext, Units},
        Scan,
    },
};
use chrono::{DateTime, Utc};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use wxdragon::{prelude::*, timer::Timer};

type Layer<T> = Result<T, String>;
pub(super) struct Snapshot {
    storms: Layer<Scan>,
    precipitation: Layer<Report>,
    /// NEXRAD Level II reflectivity and radial velocity from the nearest US
    /// radar, alongside the precipitation layer rather than instead of it.
    doppler: Layer<Report>,
}

/// Both radar layers for `place`. Storm cells come from the live IEM table
/// only; an archived replay leaves them out rather than mix times.
pub(super) fn load(
    http: &dyn HttpClient,
    place: &Location,
    clock: Clock,
    cache: &ScanCache,
    cancel: &AtomicBool,
) -> Snapshot {
    std::thread::scope(|scope| {
        let grid = scope.spawn(|| precipitation(http, place, clock, cache, cancel));
        let velocity = scope.spawn(|| doppler(http, place, clock, cache, cancel));
        let mut storms = if clock.is_archived() {
            Err("Storm tracking is live only, so it is left out of this archived replay.".into())
        } else {
            match radar::local_scan(http, place, Utc::now(), cancel) {
                Ok(Some(scan)) => Ok(scan),
                Ok(None) => Err("Storm tracking unavailable.".into()),
                Err(aw_providers::http::HttpError::Json { .. }) => {
                    Err("Storm tracking data was invalid or out of date.".into())
                }
                Err(_) => Err("Storm tracking could not be reached.".into()),
            }
        };
        let precipitation = grid.join().unwrap_or_else(|_| {
            Err(shared::Failure::Unavailable(
                "Precipitation radar unavailable.".into(),
            ))
        });
        if !cancel.load(Ordering::Acquire) {
            radar::add_landmarks(place, storms.as_mut().ok(), None);
        }
        let doppler = velocity
            .join()
            .unwrap_or_else(|_| Err("Doppler velocity unavailable.".into()));
        Snapshot::from_layers(storms, precipitation, doppler)
    })
}

fn doppler(
    http: &dyn HttpClient,
    place: &Location,
    clock: Clock,
    cache: &ScanCache,
    cancel: &AtomicBool,
) -> Layer<Report> {
    use shared::RadarProvider;
    let provider = aw_providers::nexrad_level2::shared_provider();
    if provider.reach(place) == shared::Reach::Outside {
        // Outside the US the line would be noise; say nothing.
        return Err(if shared::is_us(place) {
            "Doppler velocity comes from US NEXRAD radars, and none is in range here.".into()
        } else {
            String::new()
        });
    }
    let ctx = ScanContext {
        http,
        clock,
        cancel,
        cache,
    };
    provider
        .scan(&ctx, place)
        .map_err(|e| format!("Doppler velocity: {}", e.sentence()))
}

/// Whether any precipitation radar source covers `place`.
pub(super) fn covered(place: &Location) -> bool {
    shared::select(&radar::providers(), place).is_some()
}

fn precipitation(
    http: &dyn HttpClient,
    place: &Location,
    clock: Clock,
    cache: &ScanCache,
    cancel: &AtomicBool,
) -> Result<Report, shared::Failure> {
    let providers = radar::providers();
    let provider = shared::select(&providers, place).ok_or(shared::Failure::OutsideCoverage)?;
    let ctx = ScanContext {
        http,
        clock,
        cancel,
        cache,
    };
    provider.scan(&ctx, place)
}

/// When a report stops being shown, by the source's own age limit.
fn expired(report: &Report, now: DateTime<Utc>) -> bool {
    now - report.scanned
        >= chrono::Duration::minutes(i64::from(report.capabilities.max_age_minutes))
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
    let echo = |kind, km: f64, bearing, far: f64, points| Echo {
        kind,
        nearest_km: km,
        bearing_deg: bearing,
        farthest_km: far,
        points,
        footprint: vec![],
        landmark: None,
        rate: None,
        quality: None,
        intensity: None,
        max_dbz: None,
        motion: None,
        radial: None,
    };
    let mut rain = echo(PrecipKind::Rain, 7. * shared::KM_PER_MILE, 315., 19., 16);
    rain.rate = Some(shared::Rate {
        peak: 3.2,
        here: None,
        measure: shared::RateMeasure::Rainfall,
        complete: true,
    });
    let snow = echo(PrecipKind::Snow, 33. * shared::KM_PER_MILE, 0., 72., 75);
    let mut report = radar::precipitation::provider::report(
        &radar::precipitation::Mosaic {
            scanned: time,
            partial: true,
            areas: vec![],
        },
        shared::Freshness::Live { age_minutes: 3 },
        String::new(),
    );
    report.echoes = vec![rain, snow];
    Snapshot {
        storms: Ok(Scan {
            checked: Utc::now(),
            cells: vec![cell, second],
            incomplete: false,
        }),
        precipitation: Ok(report),
        doppler: Err("The sample has no Doppler velocity.".into()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RowKey {
    Overview,
    Storm(String, String),
    // Restore a spatial selection, without assuming a persistent track.
    Area(PrecipKind, Vec<u32>),
    Isolated(PrecipKind),
    Doppler(String),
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

fn precipitation_rows(report: &Report, units: Units) -> Vec<PrecipRow> {
    let mut rows = Vec::new();
    let mut grouped = Vec::new();
    for echo in &report.echoes {
        let caps = &report.capabilities;
        if echo.is_small(caps) && matches!(echo.kind, PrecipKind::Rain | PrecipKind::Snow) {
            if grouped.contains(&echo.kind) {
                continue;
            }
            let singles: Vec<_> = report
                .echoes
                .iter()
                .filter(|e| e.kind == echo.kind && e.is_small(caps))
                .collect();
            if singles.len() > 1 {
                grouped.push(echo.kind);
                let mut label = format!(
                    "{} small patches under {:.0} square {}. Nearest is {}",
                    singles.len(),
                    if units == Units::Imperial {
                        shared::SMALL_KM2 / 2.59
                    } else {
                        shared::SMALL_KM2
                    },
                    if units == Units::Imperial {
                        "miles"
                    } else {
                        "kilometers"
                    },
                    echo.label(units)
                );
                if let Some(rate) = singles
                    .iter()
                    .filter_map(|e| e.rate.as_ref())
                    .max_by(|a, b| a.peak.total_cmp(&b.peak))
                {
                    label += &format!(
                        ". Highest available estimate in this group is {}",
                        rate.phrase()
                    );
                }
                let mut details = format!(
                    "{label}. {}. Small patches may be noise. No reliable motion or arrival estimate. All patches by distance follow.\n",
                    report.source.name
                );
                for (i, e) in singles.iter().enumerate() {
                    details += &format!("\n{}. {}.\n", i + 1, e.label(units));
                }
                rows.push(PrecipRow {
                    key: RowKey::Isolated(echo.kind),
                    label,
                    details,
                });
                continue;
            }
        }
        rows.push(PrecipRow {
            key: RowKey::Area(echo.kind, echo.footprint.clone()),
            label: echo.label(units),
            details: echo.details(report, units),
        });
    }
    rows
}

struct Radar {
    id: u64,
    place: Location,
    twelve: bool,
    units: Units,
    access: crate::app::RadarAccess,
    list: ListBox,
    details: TextCtrl,
    status: StaticText,
    pending: RefCell<Option<Arc<AtomicBool>>>,
    rows: RefCell<Vec<String>>,
    keys: RefCell<Vec<RowKey>>,
    previous: RefCell<Option<Scan>>,
    saved: Vec<Location>,
    last: RefCell<Option<Snapshot>>,
}

impl Radar {
    fn sample(&self) -> bool {
        self.access.http.is_none()
    }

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
        let access = self.access.clone();
        worker::in_background::<Self, _>(
            self.id,
            move || match &access.http {
                None => sample(),
                Some(http) => load(&**http, &place, access.clock, &access.cache, &cancel),
            },
            |ui, snap| {
                ui.pending.take();
                if let Some(Ok(scan)) = ui.last.replace(Some(snap)).map(|s| s.storms) {
                    ui.previous.replace(Some(scan));
                }
                ui.render();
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
        let now = self.access.clock.now();
        let prefix = if self.sample() {
            "Sample radar. Not real weather. "
        } else if self.access.clock.is_archived() {
            "Archived radar replay. Not live. "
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
                        old.as_ref().filter(|_| !self.sample()),
                        &self.place,
                        self.twelve,
                    );
                    let nearby = if self.sample() {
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
            Ok(report) if !expired(report, now) => {
                overview += &shared::describe(report, &self.place, self.units, self.twelve);
                for item in precipitation_rows(report, self.units) {
                    keys.push(item.key);
                    labels.push(item.label);
                    rows.push(format!(
                        "{prefix}Scan from {}. {}{}\n\nSource: {}. {}.",
                        radar::local_time(report.scanned, &self.place, self.twelve),
                        item.details,
                        if matches!(report.coverage, shared::Coverage::Partial { .. }) {
                            " Coverage is incomplete."
                        } else {
                            ""
                        },
                        report.source.attribution,
                        report.source.licence
                    ));
                }
            }
            Ok(_) => overview += "Precipitation scan expired. Refresh radar.",
            Err(msg) => overview += msg,
        }
        if !matches!(&snapshot.doppler, Err(msg) if msg.is_empty()) {
            overview += "\n\n";
        }
        match &snapshot.doppler {
            Ok(report) if !expired(report, now) => {
                overview += &shared::describe(report, &self.place, self.units, self.twelve);
                for echo in &report.echoes {
                    let radar = echo
                        .radial
                        .as_ref()
                        .map(|r| r.radar.clone())
                        .unwrap_or_default();
                    keys.push(RowKey::Doppler(radar));
                    labels.push(format!("Doppler: {}", echo.label(self.units)));
                    rows.push(format!(
                        "{prefix}Doppler scan from {}. {}\n\nSource: {}. {}. {}",
                        radar::local_time(report.scanned, &self.place, self.twelve),
                        echo.details(report, self.units),
                        report.source.attribution,
                        report.source.licence,
                        "Radial velocity is not a surface wind reading or a warning. Check official Weather Alerts."
                    ));
                }
            }
            Ok(_) => overview += "Doppler scan expired. Refresh radar.",
            Err(msg) => overview += msg,
        }
        let full = matches!(
            &snapshot.precipitation,
            Ok(r) if r.coverage == shared::Coverage::Full
        ) && snapshot.storms.as_ref().map_or(true, |s| !s.incomplete);
        let coverage = if full {
            ""
        } else {
            " Coverage may be incomplete."
        };
        rows[0] = format!(
            "{prefix}{overview}\n\nTimes and distances refer to this snapshot.{coverage} \
            Check official Weather Alerts. Use arrows, Home or End to choose a detection, \
            Enter for details, F5 to refresh."
        );
        let mut summary = format!(
            "{prefix}{} radar {}. {}",
            rows.len() - 1,
            if rows.len() == 2 { "item" } else { "items" },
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
    let current = st.config.current_location.clone().filter(|p| {
        p.valid_coordinates() && !main_window::window_state(|s| s.all_locations_active)
    });
    let refusal = match &current {
        None => Some("Select one location to explore local radar.".to_owned()),
        Some(p) if !covered(p) => Some(format!(
            "Local Radar has no radar source covering {}.",
            p.name
        )),
        Some(_) => None,
    };
    let (Some(place), None) = (current, refusal.as_ref()) else {
        drop(st);
        main_window::message_box(
            &w.frame,
            refusal.as_deref().unwrap_or_default(),
            "Local Radar",
            MessageDialogStyle::OK,
        );
        return;
    };
    let access = st.radar.clone();
    let offline = access.http.is_none();
    let archived = access.clock.is_archived();
    let twelve = st.config.settings.time_format_12hour;
    let units = Units::for_place(&place);
    let saved = st.config.locations.clone();
    drop(st);
    let dialog = Dialog::builder(
        &w.frame,
        &format!(
            "Local Radar - {}{}",
            place.name,
            if offline {
                " (sample)"
            } else if archived {
                " (archived replay)"
            } else {
                ""
            }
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
    let close = Button::builder(&panel).with_label("&Close").build();
    s.add(&refresh, 0, flags, 4);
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
        units,
        access,
        list,
        details,
        status,
        pending: Default::default(),
        rows: Default::default(),
        keys: Default::default(),
        previous: Default::default(),
        saved,
        last: Default::default(),
    });
    worker::register(id, ui.clone());
    let view = ui.clone();
    list.on_selection_changed(move |_| view.select());
    list.on_item_double_clicked(move |_| details.set_focus());
    let view = ui.clone();
    refresh.on_click(move |_| view.refresh());
    close.on_click(move |_| dialog.end_modal(ID_CLOSE));
    let view = ui.clone();
    dialog.bind_internal(EventType::CHAR_HOOK, move |e: Event| {
        match e.get_key_code() {
            Some(WXK_ESCAPE) => dialog.end_modal(ID_CLOSE),
            Some(WXK_F5) => view.refresh(),
            Some(WXK_RETURN) if !refresh.has_focus() && !close.has_focus() => details.set_focus(),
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
        let now = view.access.clock.now();
        let changed = view
            .last
            .borrow_mut()
            .as_mut()
            .is_some_and(|snapshot| snapshot.expire_layers(now));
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
    /// The Local Broadcast radar segment: the same words as the Local Radar
    /// overview, from the same report.
    pub(super) fn broadcast(
        &self,
        place: &Location,
        twelve: bool,
        clock: Clock,
    ) -> (DateTime<Utc>, String, &'static str) {
        let now = clock.now();
        let mut time = now;
        // A scan can reach its age limit while the other layers load.
        let doppler = self.doppler.as_ref().ok().filter(|r| !expired(r, now));
        let mut text = match &self.storms {
            Ok(scan) => {
                time = time.min(scan.checked);
                scan.summary(place, twelve)
            }
            Err(e) => format!("Local radar. {e} Check official alerts for warnings."),
        };
        text += "\n";
        let msg = match (&self.storms, &self.precipitation, doppler) {
            (Ok(_), Ok(_), _) => "Local radar added.",
            (Err(_), Err(_), None) => "Radar unavailable. Forecast still available.",
            (Err(_), Err(_), Some(_)) if clock.is_archived() => "Archived Doppler replay only.",
            (Err(_), Err(_), Some(_)) => "Partial radar data. Doppler only.",
            (Err(_), Ok(_), _) if clock.is_archived() => "Archived radar replay added.",
            _ => "Partial radar data. Check Local Radar for details.",
        };
        match &self.precipitation {
            Ok(report) => {
                time = time.min(report.scanned);
                text += &shared::describe(report, place, Units::for_place(place), twelve);
            }
            Err(e) => text += e,
        }
        if let Some(report) = doppler {
            time = time.min(report.scanned);
            text += "\n";
            text += &shared::describe(report, place, Units::for_place(place), twelve);
        }
        (time, text, msg)
    }

    /// Scope a failed map download to its layer in both the overview and the
    /// broadcast. A general radar failure would contradict the Doppler scan.
    fn from_layers(
        storms: Layer<Scan>,
        precipitation: Result<Report, shared::Failure>,
        doppler: Layer<Report>,
    ) -> Self {
        let precipitation = precipitation.map_err(|failure| match failure {
            shared::Failure::Unavailable(_) if doppler.is_ok() => {
                "The precipitation map is unavailable.".into()
            }
            shared::Failure::Stale { .. } if doppler.is_ok() => {
                "The precipitation map is out of date.".into()
            }
            other => other.sentence(),
        });
        Self {
            storms,
            precipitation,
            doppler,
        }
    }

    /// True only when a layer crossed its age limit and the view needs a redraw.
    fn expire_layers(&mut self, now: DateTime<Utc>) -> bool {
        let mut changed = false;
        if self
            .storms
            .as_ref()
            .is_ok_and(|scan| now - scan.checked >= chrono::Duration::minutes(15))
        {
            self.storms = Err("Storm snapshot expired. Refresh radar.".into());
            changed = true;
        }
        for (layer, name) in [
            (&mut self.precipitation, "Precipitation"),
            (&mut self.doppler, "Doppler"),
        ] {
            if layer.as_ref().is_ok_and(|report| expired(report, now)) {
                *layer = Err(format!("{name} scan expired. Refresh radar."));
                changed = true;
            }
        }
        changed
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
            RowKey::Area(PrecipKind::Snow, vec![3, 4, 5]),
        ];
        assert_eq!(selection(&keys, Some(&keys[1])), 1);
        assert_eq!(
            selection(&keys, Some(&RowKey::Storm("KY".into(), "A1".into()))),
            0
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area(PrecipKind::Snow, vec![2, 3, 4]))),
            2
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area(PrecipKind::Snow, vec![1, 2, 3]))),
            0
        );
        assert_eq!(
            selection(&keys, Some(&RowKey::Area(PrecipKind::Rain, vec![3, 4, 5]))),
            0
        );
    }

    #[test]
    fn single_pixel_group_keeps_every_rate_and_hail_stays_separate() {
        let mut report = sample().precipitation.unwrap();
        let base = report.echoes[0].clone();
        let single = |kind, rate: Option<f64>| Echo {
            kind,
            points: 1,
            rate: rate.map(|peak| shared::Rate {
                peak,
                here: None,
                measure: shared::RateMeasure::Rainfall,
                complete: true,
            }),
            ..base.clone()
        };
        report.echoes = vec![
            single(PrecipKind::Rain, Some(1.)),
            single(PrecipKind::Rain, Some(42.)),
            single(PrecipKind::HailIndication, None),
            single(PrecipKind::HailIndication, None),
            single(PrecipKind::Snow, None),
        ];
        let rows = precipitation_rows(&report, Units::Imperial);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].key, RowKey::Isolated(PrecipKind::Rain));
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
        let (_, text, _) = snapshot.broadcast(&place, true, Clock::Live);
        assert!(text.contains("No recent storm cells reported"));
        assert!(text.contains("Rain, nearest edge about 7 miles northwest, heaviest estimated rate in this area 3.2 millimeters per hour"));
        assert!(text.contains("Snow, nearest edge about 33 miles north"));
        assert!(!text.contains("No precipitation"));
    }
    #[test]
    fn local_radar_layers_fail_independently_without_a_false_clear() {
        let place = Location::new("Home", 40., -90.).with_country("US");
        let mut snapshot = sample();
        snapshot.storms = Err("Storm table unavailable.".into());
        let (_, text, msg) = snapshot.broadcast(&place, true, Clock::Live);
        assert!(
            text.contains("Rain")
                && text.contains("Snow")
                && text.contains("unavailable")
                && msg.contains("Partial")
        );
        snapshot.precipitation = Err("Grid unavailable.".into());
        let (_, text, msg) = snapshot.broadcast(&place, false, Clock::Live);
        assert!(
            msg.contains("unavailable")
                && !text.contains("No recent")
                && !text.contains("No precipitation")
        );
        snapshot.storms = sample().storms;
        let (_, text, msg) = snapshot.broadcast(&place, true, Clock::Live);
        assert!(
            msg.contains("Partial") && text.contains("hail") && text.contains("Grid unavailable")
        );
    }

    fn battle_creek_doppler() -> (Location, Report) {
        use aw_providers::nexrad_level2::{decode, provider};
        let bytes = include_bytes!(
            "../../../../testdata/radar/level2/KGRR20240508_000303_V06_doppler05.ar2"
        );
        let volume = decode::decode(bytes, &decode::DecodeLimits::default()).unwrap();
        let mut place = Location::new("Battle Creek", 42.3212, -85.1797).with_country("US");
        place.timezone = Some("America/Detroit".into());
        let at: DateTime<Utc> = "2024-05-08T00:05:00Z".parse().unwrap();
        let report = provider::build_report(&volume, &place, Clock::Archived(at)).unwrap();
        (place, report)
    }

    #[test]
    fn idle_doppler_only_expires_on_the_first_tick_at_its_limit() {
        let (place, report) = battle_creek_doppler();
        let limit = report.scanned + chrono::Duration::minutes(15);
        let mut snapshot = Snapshot::from_layers(
            Err("Storm tracking unavailable.".into()),
            Err(shared::Failure::Stale {
                scanned: report.scanned - chrono::Duration::minutes(5),
            }),
            Ok(report),
        );
        assert_eq!(
            snapshot.precipitation.as_ref().unwrap_err(),
            "The precipitation map is out of date."
        );
        assert!(!snapshot.expire_layers(limit - chrono::Duration::seconds(1)));
        assert_eq!(snapshot.doppler.as_ref().unwrap().echoes.len(), 1);
        assert!(snapshot.expire_layers(limit));
        assert!(snapshot.doppler.as_ref().unwrap_err().contains("expired"));
        let later = limit + chrono::Duration::seconds(30);
        assert!(!snapshot.expire_layers(later));
        let (_, text, status) = snapshot.broadcast(&place, true, Clock::Archived(later));
        assert!(status.contains("unavailable"));
        assert!(!text.contains("KGRR") && !text.contains("No precipitation"));
    }

    #[test]
    fn idle_layers_expire_independently_in_scan_order() {
        let (_, report) = battle_creek_doppler();
        let at = report.scanned;
        let mut snapshot = sample();
        snapshot.storms.as_mut().unwrap().checked = at + chrono::Duration::minutes(5);
        snapshot.precipitation.as_mut().unwrap().scanned = at + chrono::Duration::minutes(3);
        snapshot.doppler = Ok(report);
        assert!(snapshot.expire_layers(at + chrono::Duration::minutes(16)));
        assert!(snapshot.doppler.is_err());
        assert!(snapshot.storms.is_ok() && snapshot.precipitation.is_ok());
        assert!(snapshot.expire_layers(at + chrono::Duration::minutes(18)));
        assert!(snapshot.precipitation.is_err() && snapshot.storms.is_ok());
        assert!(snapshot.expire_layers(at + chrono::Duration::minutes(20)));
        assert!(snapshot.storms.is_err());
    }

    #[test]
    fn doppler_only_broadcast_reports_partial_coverage_and_skips_expired_velocity() {
        let (place, report) = battle_creek_doppler();
        let at = report.scanned;
        let mut snapshot = Snapshot::from_layers(
            Err("Storm tracking unavailable.".into()),
            Err(shared::Failure::Unavailable(
                "Radar data could not be downloaded.".into(),
            )),
            Ok(report),
        );
        let (time, text, status) = snapshot.broadcast(&place, true, Clock::Archived(at));
        assert_eq!(time, at);
        assert!(
            status.contains("Archived") && status.contains("Doppler"),
            "{status}"
        );
        assert!(
            text.contains("KGRR") && text.contains("not total wind"),
            "{text}"
        );
        assert!(
            text.contains("precipitation map is unavailable") && !text.contains("No precipitation")
        );
        let later = at + chrono::Duration::minutes(15);
        let (_, text, status) = snapshot.broadcast(&place, true, Clock::Archived(later));
        assert!(status.contains("unavailable") && !text.contains("KGRR"));
        let report = snapshot.doppler.as_mut().unwrap();
        report.scanned = Utc::now();
        report.freshness = shared::Freshness::Live { age_minutes: 0 };
        report.notes.clear();
        let (_, text, status) = snapshot.broadcast(&place, true, Clock::Live);
        assert!(
            status.contains("Partial") && status.contains("Doppler"),
            "{status}"
        );
        assert!(text.contains("KGRR") && !text.contains("No recent storm cells"));
    }

    #[test]
    fn broadcast_adds_doppler_after_precipitation_and_skips_it_when_missing() {
        let (place, report) = battle_creek_doppler();
        let at = report.scanned + chrono::Duration::minutes(1);
        let mut snapshot = sample();
        snapshot.doppler = Ok(report);
        let (time, text, _) = snapshot.broadcast(&place, true, Clock::Archived(at));
        let grid = text.find("Rain").unwrap();
        let doppler = text
            .find("Archived NOAA NEXRAD Doppler radar scan")
            .unwrap();
        assert!(grid < doppler, "{text}");
        assert!(
            text.contains("not total wind") && text.contains("KGRR"),
            "{text}"
        );
        assert!(time < "2024-05-08T00:03:45Z".parse::<DateTime<Utc>>().unwrap());
        snapshot.doppler = Err("Doppler velocity: Radar check stopped.".into());
        let (_, text, _) = snapshot.broadcast(&place, true, Clock::Live);
        assert!(!text.contains("Doppler"), "{text}");
    }

    #[test]
    fn doppler_is_silent_outside_the_us_and_says_why_inside() {
        let http = aw_providers::http::FixtureClient::new();
        let cache = ScanCache::default();
        let cancel = AtomicBool::new(false);
        let london = Location::new("London", 51.5, -0.12).with_country("GB");
        assert_eq!(
            doppler(&http, &london, Clock::Live, &cache, &cancel),
            Err(String::new())
        );
        // Far from every NEXRAD but in the US: say so.
        let pacific = Location::new("Wake Island", 19.28, 166.65).with_country("US");
        let msg = doppler(&http, &pacific, Clock::Live, &cache, &cancel).unwrap_err();
        assert!(msg.contains("none is in range"), "{msg}");
        assert!(http.request_log().is_empty());
    }

    #[test]
    fn places_without_a_radar_source_are_refused_up_front() {
        assert!(covered(
            &Location::new("New York", 40.71, -74.01).with_country("US")
        ));
        assert!(!covered(
            &Location::new("Sydney", -33.87, 151.21).with_country("AU")
        ));
    }
}
