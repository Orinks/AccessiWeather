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
        let mut storms = if !shared::is_us(place) {
            // IEM is a US-only layer. Regional map coverage and motion are independent.
            Err(String::new())
        } else if clock.is_archived() {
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
            label: if report.radius_km == 0. {
                echo.point_label(units)
            } else {
                echo.label(units)
            },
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
            Err(_) if !shared::is_us(&self.place) => overview += "Storm-cell tracking is US only. Map movement is reported separately when available.",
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
    /// A grid-only report uses the same expiry as Local Radar. A storm
    /// snapshot or failed check keeps the existing 15-minute limit.
    pub(super) fn broadcast_expiry(&self, checked: DateTime<Utc>) -> DateTime<Utc> {
        let minutes = match (&self.storms, &self.precipitation) {
            (Err(_), Ok(report)) => report.capabilities.max_age_minutes,
            _ => 15,
        };
        checked + chrono::Duration::minutes(i64::from(minutes))
    }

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
        let precipitation = match &self.precipitation {
            Ok(report) if expired(report, now) => Err("Precipitation scan expired. Refresh radar."),
            layer => layer.as_ref().map_err(String::as_str),
        };
        let doppler = self.doppler.as_ref().ok().filter(|r| !expired(r, now));
        let regional = !shared::is_us(place);
        let mut text = match &self.storms {
            Err(_) if regional => format!("Local radar for {}.", place.name),
            Ok(scan) if now - scan.checked >= chrono::Duration::minutes(15) => format!(
                "Local radar for {}. Storm-cell data expired. Check official alerts for warnings.",
                place.name
            ),
            Ok(scan) => {
                time = time.min(scan.checked);
                scan.summary(place, twelve)
            }
            Err(e) => format!(
                "Local radar for {}. {e} Check official alerts for warnings.",
                place.name
            ),
        };
        text += "\n";
        let msg = match (&self.storms, precipitation, doppler) {
            (Ok(scan), Ok(_), _) if now - scan.checked < chrono::Duration::minutes(15) => {
                "Local radar added."
            }
            (Err(_), Err(_), None) => "Radar unavailable. Forecast still available.",
            (Err(_), Err(_), Some(_)) if clock.is_archived() => "Archived Doppler replay only.",
            (Err(_), Err(_), Some(_)) => "Partial radar data. Doppler only.",
            (Err(_), Ok(_), _) if clock.is_archived() => "Archived radar replay added.",
            (Err(_), Ok(_), _) if regional => "Radar map added. Storm-cell tracking is US only.",
            _ => "Partial radar data. Check Local Radar for details.",
        };
        match precipitation {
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
mod tests;
