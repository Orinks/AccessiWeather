//! All Locations uses one bounded refresh lane and one speech queue. No
//! operation changes the main window's location or notification history.
use super::*;
use aw_core::Location;
use aw_providers::client::WeatherClient;
use chrono::{DateTime, Duration as Span, Utc};
use station::Phrase;
use std::collections::VecDeque;

struct Channel {
    id: u64,
    place: Location,
    speech: Station,
}
#[derive(Default)]
pub(super) struct Playlist {
    channels: VecDeque<Channel>,
    current: Option<u64>,
    count: usize,
    twelve: bool,
    sample: bool,
    introduce_rotation: bool,
}
impl Playlist {
    fn set(&mut self, id: u64, place: &Location, mut b: Bulletin) {
        b.0.remove(&Slot::Opening);
        if !self.channels.iter().any(|c| c.id == id) {
            self.channels.push_back(Channel {
                id,
                place: place.clone(),
                speech: Station::default(),
            });
        }
        self.channels
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
            .speech
            .update(b);
    }
    pub(super) fn next(&mut self, now: DateTime<Utc>) -> Option<Phrase> {
        // Start a new turn after a bounded number of phrases, even if the
        // current town is getting frequent updates.
        if self.count >= 18 && self.channels.iter().skip(1).any(|c| c.speech.ready(now)) {
            self.channels.rotate_left(1);
            self.current = None;
            self.count = 0;
        }
        for _ in 0..self.channels.len() {
            let c = self.channels.front_mut()?;
            if c.speech.ready(now) {
                if self.current != Some(c.id) {
                    self.current = Some(c.id);
                    self.count = 0;
                    let time = aw_providers::radar::local_time(now, &c.place, self.twelve);
                    let qualifier = if self.sample {
                        " Sample weather. Not current conditions."
                    } else {
                        ""
                    };
                    let intro = if std::mem::take(&mut self.introduce_rotation) {
                        "All Locations. "
                    } else {
                        ""
                    };
                    return Some(Phrase::heading(
                        c.id,
                        format!("{intro}{}. {time}.{qualifier}", c.place.name),
                    ));
                }
                if let Some(mut p) = c.speech.next(now) {
                    // Give other towns a turn after the observations or map,
                    // without cutting a normal radar description in half.
                    self.count = if c.speech.finished_topic(&p) {
                        18
                    } else {
                        self.count + 1
                    };
                    p.channel = Some(c.id);
                    return Some(p);
                }
            }
            self.channels.rotate_left(1);
        }
        self.current = None;
        self.count = 0;
        None
    }
    pub(super) fn valid(&self, p: &Phrase, now: DateTime<Utc>) -> bool {
        self.channels
            .iter()
            .any(|c| Some(c.id) == p.channel && (p.is_heading() || c.speech.valid(p, now)))
    }
}
impl Job {
    pub(super) fn enable_rotation(&self) {
        *self.rotation.lock().unwrap() = Some(Playlist {
            introduce_rotation: true,
            ..Default::default()
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Request {
    Weather,
    Radar,
    Alerts,
}
struct Site {
    id: u64,
    place: Location,
    data: Option<WeatherData>,
    received: Option<DateTime<Utc>>,
    radar: Option<(String, DateTime<Utc>)>,
    warnings: Option<Vec<(String, String)>>,
    due: [DateTime<Utc>; 3],
}
fn same(a: &Location, b: &Location) -> bool {
    a.name == b.name && a.latitude == b.latitude && a.longitude == b.longitude
}
impl Site {
    fn accept(&mut self, data: &WeatherData, full: bool, now: DateTime<Utc>) -> Option<String> {
        let mut warning = None;
        if !data.stale && data.alerts.is_some() {
            let current = urgent(data, now);
            if let Some(old) = self.warnings.replace(current.clone()) {
                warning = current.iter().find(|v| !old.contains(v)).map(|v| {
                    format!(
                        "Broadcast stopped for {} in {}. Check Weather Alerts.",
                        v.1, self.place.name
                    )
                });
            }
            self.due[2] = now + Span::minutes(1);
        }
        if full {
            self.data = Some(initial_weather(&self.place, Some(data)));
            self.received = Some(now);
        } else if data.alerts.is_some() {
            let d = self
                .data
                .get_or_insert_with(|| WeatherData::new(self.place.clone()));
            d.alerts.clone_from(&data.alerts);
        }
        warning
    }
    fn report(
        &self,
        settings: &AppSettings,
        now: DateTime<Utc>,
        archived: bool,
    ) -> Option<Bulletin> {
        let data = self.data.as_ref()?;
        let mut b = bulletin(data, settings, now);
        let until = self.received.map(|t| t + Span::minutes(30));
        if data.stale || until.is_none_or(|t| now >= t) {
            b.0.retain(|k, _| matches!(k, Slot::Opening | Slot::Alerts));
            if data.stale {
                b.0.remove(&Slot::Alerts);
            }
            b.put(
                Slot::Status,
                vec!["Fresh conditions and forecast are unavailable.".into()],
                None,
            );
        } else if let Some(limit) = until {
            for (k, (_, deadline)) in &mut b.0 {
                if !matches!(k, Slot::Opening | Slot::Alerts) {
                    *deadline = Some(deadline.map_or(limit, |t| t.min(limit)));
                }
            }
        }
        match &self.radar {
            Some((text, expires)) if archived || *expires > now => b.put(
                Slot::Radar,
                vec![text.clone()],
                (!archived).then_some(*expires),
            ),
            Some(_) => b.put(
                Slot::Radar,
                vec!["The radar scan has expired.".into()],
                None,
            ),
            None => {}
        }
        Some(b)
    }
}
#[derive(Default)]
pub(super) struct Roster {
    sites: VecDeque<Site>,
    serial: u64,
    pending: Option<Arc<AtomicBool>>,
}
impl Roster {
    fn sync(&mut self, places: &[Location], now: DateTime<Utc>) {
        self.sites.retain(|s| places.contains(&s.place));
        for p in places.iter().filter(|p| p.valid_coordinates()) {
            if !self.sites.iter().any(|s| same(&s.place, p)) {
                self.serial += 1;
                self.sites.push_back(Site {
                    id: self.serial,
                    place: p.clone(),
                    data: None,
                    received: None,
                    radar: None,
                    warnings: None,
                    due: [now, now, now + Span::minutes(1)],
                });
            }
        }
    }
    fn request(
        &mut self,
        now: DateTime<Utc>,
        minutes: i64,
        paused: bool,
    ) -> Option<(u64, Location, Request)> {
        if self.pending.is_some() {
            return None;
        }
        for _ in 0..self.sites.len() {
            self.sites.rotate_left(1);
            let site = self.sites.back_mut()?;
            let slot = (0..3)
                .filter(|&i| site.due[i] <= now && (!paused || i == 2))
                .min_by_key(|&i| site.due[i]);
            if let Some(i) = slot {
                site.due[i] = now + Span::minutes([minutes, 2, 1][i]);
                return Some((
                    site.id,
                    site.place.clone(),
                    [Request::Weather, Request::Radar, Request::Alerts][i],
                ));
            }
        }
        None
    }
}
enum ResultData {
    Weather(Box<WeatherData>),
    Radar(String, DateTime<Utc>),
}

impl Broadcast {
    pub(super) fn cancel_all(&self) {
        if let Some(all) = &self.all {
            if let Some(cancel) = all.borrow_mut().pending.take() {
                cancel.store(true, Ordering::Release);
            }
        }
    }
    pub(super) fn accept_location(&self, data: &WeatherData, full: bool) {
        let Some(all) = &self.all else {
            return;
        };
        let warning = all
            .borrow_mut()
            .sites
            .iter_mut()
            .find(|s| same(&s.place, &data.location))
            .and_then(|s| s.accept(data, full, Utc::now()));
        if let Some(message) = warning.filter(|_| self.playing()) {
            self.stop();
            status(self.label(), &message);
        }
        self.update_all();
    }
    pub(super) fn update_all(&self) {
        let Some(all) = &self.all else {
            return;
        };
        let roster = all.borrow();
        let now = Utc::now();
        let job = self.active.borrow().clone();
        let mut rotation = job.as_ref().map(|job| job.rotation.lock().unwrap());
        let mut playlist = rotation.as_mut().and_then(|guard| guard.as_mut());
        if let Some(list) = playlist.as_mut() {
            list.channels
                .retain(|c| roster.sites.iter().any(|s| s.id == c.id));
            list.sample = self.offline;
            list.twelve = self.settings.time_format_12hour;
        }
        let mut text = Vec::new();
        // The request cursor rotates. Keep the transcript in a stable order.
        let mut sites: Vec<_> = roster.sites.iter().collect();
        sites.sort_by_key(|s| s.id);
        for site in sites {
            if let Some(b) = site.report(&self.settings, now, self.radar_access.clock.is_archived())
            {
                if self.controls.get().is_some() {
                    text.push(b.text());
                }
                if let Some(list) = playlist.as_mut() {
                    list.set(site.id, &site.place, b);
                }
            }
        }
        drop(rotation);
        if self.controls.get().is_none() {
            return;
        }
        if text.is_empty() {
            text.push("Checking saved locations.".into());
        }
        if self.offline {
            text.insert(0, "Sample weather. Not current conditions.".into());
        }
        self.report.borrow_mut().forecast = text.join("\n\n");
        self.render();
    }
    pub(super) fn poll_all(&self) {
        let (Some(all), Some(state)) = (&self.all, with_state()) else {
            return;
        };
        let now = Utc::now();
        let st = state.borrow();
        let mut roster = all.borrow_mut();
        roster.sync(&st.config.locations, now);
        if roster.sites.is_empty() {
            drop(roster);
            drop(st);
            self.stop();
            status(self.label(), "Broadcast stopped. No saved locations.");
            return;
        }
        let paused = self
            .active
            .borrow()
            .as_ref()
            .is_some_and(|j| j.paused.load(Ordering::Acquire));
        let next = roster.request(
            now,
            st.config.settings.update_interval_minutes() as i64,
            paused,
        );
        drop(roster);
        self.update_all();
        let Some((id, place, request)) = next else {
            return;
        };
        let cfg = st.config.settings.clone();
        let twelve = cfg.time_format_12hour;
        // A station poll must never consume the notification client's alert diff.
        let client = WeatherClient::new(st.live.sources(&cfg), cfg.clone(), &cfg.data_source, None);
        drop(st);
        let access = self.radar_access.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        all.borrow_mut().pending = Some(cancel.clone());
        self.radar_message("All Locations. Rotating through saved locations. Storm-cell tracking is US only. Radar maps may show movement separately.");
        worker::in_background::<Broadcast, _>(
            self.id,
            move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match request {
                        Request::Weather => {
                            ResultData::Weather(Box::new(client.get_weather_data(&place, false)))
                        }
                        Request::Alerts => {
                            ResultData::Weather(Box::new(client.get_alert_poll_data(&place)))
                        }
                        Request::Radar => {
                            if let Some(http) = access
                                .http
                                .as_ref()
                                .filter(|_| crate::ui::local_radar::covered(&place))
                            {
                                let snap = crate::ui::local_radar::load(
                                    &**http,
                                    &place,
                                    access.clock,
                                    &access.cache,
                                    &cancel,
                                );
                                let (time, text, _) = snap.broadcast(&place, twelve, access.clock);
                                ResultData::Radar(text, snap.broadcast_expiry(time))
                            } else {
                                ResultData::Radar(
                                    "Local radar unavailable for this location.".into(),
                                    Utc::now() + Span::minutes(3),
                                )
                            }
                        }
                    }))
                    .ok();
                (cancel, result)
            },
            move |ui, (cancel, result)| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let Some(all) = &ui.all else {
                    return;
                };
                let mut roster = all.borrow_mut();
                roster.pending.take();
                let Some(site) = roster.sites.iter_mut().find(|s| s.id == id) else {
                    return;
                };
                if !with_state().is_some_and(|s| s.borrow().config.locations.contains(&site.place))
                {
                    return;
                }
                match result {
                    Some(ResultData::Weather(data)) => {
                        drop(roster);
                        ui.accept_location(&data, request == Request::Weather);
                        return;
                    }
                    Some(ResultData::Radar(text, until)) => site.radar = Some((text, until)),
                    None => {
                        ui.radar_message("Location update unavailable.");
                    }
                }
                drop(roster);
                ui.update_all();
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sites() -> Vec<Location> {
        vec![
            Location::new("Halifax", 44.65, -63.57),
            Location::new("Toronto", 43.65, -79.38),
        ]
    }
    fn facts(text: &str) -> Bulletin {
        let mut b = Bulletin::default();
        b.put(Slot::Observations, vec![text.into()], None);
        b
    }
    #[test]
    fn five_saved_locations_are_named_once_in_order_with_one_introduction() {
        let job = Job::default();
        job.enable_rotation();
        let mut rotation = job.rotation.lock().unwrap();
        let q = rotation.as_mut().unwrap();
        let towns = [
            "Fort McMurray",
            "Halifax",
            "Toronto",
            "Amsterdam",
            "Battle Creek",
        ];
        let now = Utc::now();
        for (i, name) in towns.iter().enumerate() {
            q.set(
                i as u64,
                &Location::new(*name, 44., -63.),
                facts("Overcast."),
            );
        }
        for (i, name) in towns.iter().enumerate() {
            let h = q.next(now).unwrap();
            assert_eq!(h.text.starts_with("All Locations."), i == 0);
            assert!(h.text.contains(*name));
            assert_eq!(q.next(now).unwrap().text, "Overcast.");
        }
        assert!(q.next(now).is_none());
    }
    #[test]
    fn one_voice_rotates_labels_and_waits_for_real_changes() {
        let mut q = Playlist::default();
        let cities = sites();
        let now = Utc::now();
        for (i, p) in cities.iter().enumerate() {
            q.set(i as u64, p, facts("Cloudy."));
        }
        for city in &cities {
            let heading = q.next(now).unwrap();
            assert!(heading.text.starts_with(&city.name) && heading.text.contains("UTC"));
            assert_eq!(q.next(now).unwrap().text, "Cloudy.");
        }
        q.set(0, &cities[0], facts("Cloudy."));
        assert!(q.next(now).is_none());
        q.set(1, &cities[1], facts("Snow."));
        assert!(q.next(now).unwrap().text.starts_with("Toronto."));
        let snow = q.next(now).unwrap();
        assert_eq!(snow.text, "Snow.");
        q.channels.retain(|c| c.id != 1);
        assert!(!q.valid(&snow, now));
        assert!(q.next(now).is_none());
    }
    #[test]
    fn other_towns_get_conditions_before_a_long_map() {
        let mut q = Playlist::default();
        let cities = sites();
        let now = Utc::now();
        let mut first = facts("Cold.");
        first.put(Slot::Radar, vec!["Snow nearby.".into()], None);
        q.set(1, &cities[0], first);
        q.set(2, &cities[1], facts("Warm."));
        for expected in [
            "Halifax.",
            "Cold.",
            "Toronto.",
            "Warm.",
            "Halifax.",
            "Snow nearby.",
        ] {
            assert!(q.next(now).unwrap().text.starts_with(expected));
        }
        assert!(q.next(now).is_none());
    }
    #[test]
    fn long_bulletin_yields_to_another_town() {
        let mut q = Playlist::default();
        let cities = sites();
        let now = Utc::now();
        q.set(1, &cities[0], facts(&"Details.\n".repeat(32)));
        q.set(2, &cities[1], facts("Dry."));
        assert!(q.next(now).unwrap().text.starts_with("Halifax."));
        for _ in 0..18 {
            assert_eq!(q.next(now).unwrap().text, "Details.");
        }
        assert!(q.next(now).unwrap().text.starts_with("Toronto."));
        assert_eq!(q.next(now).unwrap().text, "Dry.");
        assert!(q.next(now).unwrap().text.starts_with("Halifax."));
    }
    #[test]
    fn requests_are_serial_fair_and_respect_pause_and_removal() {
        let cities = sites();
        let mut r = Roster::default();
        let now = Utc::now();
        r.sync(&cities, now);
        for kind in [Request::Weather, Request::Radar] {
            for c in &cities {
                let (_, place, k) = r.request(now, 10, false).unwrap();
                assert_eq!((&place, k), (c, kind));
            }
        }
        assert!(r.request(now, 10, false).is_none());
        r.pending = Some(Arc::new(AtomicBool::new(false)));
        assert!(r.request(now + Span::minutes(1), 10, false).is_none());
        r.pending.take();
        r.sync(&cities[1..], now);
        let (_, place, k) = r.request(now + Span::minutes(3), 10, true).unwrap();
        assert_eq!((place, k), (cities[1].clone(), Request::Alerts));
        r.sync(&[], now);
        assert!(r.request(now + Span::minutes(20), 10, false).is_none());
    }
    #[test]
    fn expired_map_and_stale_weather_never_reenter_rotation() {
        let now = Utc::now();
        let mut r = Roster::default();
        r.sync(&sites(), now);
        let site = r.sites.front_mut().unwrap();
        let data = WeatherData::new(site.place.clone());
        site.accept(&data, true, now);
        site.radar = Some(("Do not replay".into(), now));
        let text = site
            .report(&AppSettings::default(), now + Span::minutes(30), false)
            .unwrap()
            .text();
        assert!(
            text.contains("expired")
                && text.contains("unavailable")
                && !text.contains("Do not replay")
        );
    }
    #[test]
    fn urgent_update_is_named_once_for_the_correct_town() {
        use aw_core::model::{WeatherAlert, WeatherAlerts};
        let now = Utc::now();
        let mut r = Roster::default();
        r.sync(&sites(), now);
        let site = r.sites.back_mut().unwrap();
        let mut data = WeatherData::new(site.place.clone());
        data.alerts = Some(WeatherAlerts::default());
        assert!(site.accept(&data, true, now).is_none());
        let mut w = WeatherAlert::new("County", "");
        w.event = Some("Winter Storm Warning".into());
        data.alerts.as_mut().unwrap().alerts.push(w);
        let msg = site.accept(&data, false, now).unwrap();
        assert!(msg.contains("Toronto") && msg.contains("Winter Storm Warning"));
        assert!(site.accept(&data, false, now).is_none());
        assert!(r.sites.front().unwrap().warnings.is_none());
    }
}
