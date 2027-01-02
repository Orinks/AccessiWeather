//! Only changed sections enter the live queue. The synthesizer holds at most
//! one future phrase, never a second recording of the whole bulletin.
use super::*;
use chrono::{DateTime, Utc};
use playback::phrases;
use std::collections::BTreeMap;

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
pub(super) enum Slot {
    Opening,
    Status,
    Alerts,
    Observations,
    Radar,
    Sources,
    Outlook,
    Period(usize),
}

#[derive(Default)]
pub(super) struct Bulletin(pub BTreeMap<Slot, (String, Option<DateTime<Utc>>)>);

impl Bulletin {
    pub fn put(&mut self, slot: Slot, lines: Vec<String>, until: Option<DateTime<Utc>>) {
        if !lines.is_empty() {
            self.0.insert(slot, (lines.join("\n\n"), until));
        }
    }
    pub fn text(&self) -> String {
        self.0
            .values()
            .map(|(s, _)| s.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

struct Section {
    text: String,
    until: Option<DateTime<Utc>>,
    revision: u64,
    pending: Option<std::collections::VecDeque<String>>,
}
#[derive(Default)]
pub(super) struct Station {
    revision: u64,
    sections: BTreeMap<Slot, Section>,
}
#[derive(Debug)]
pub(super) struct Phrase {
    pub(super) channel: Option<u64>,
    slot: Slot,
    revision: u64,
    pub text: String,
}
impl Phrase {
    pub(super) fn heading(id: u64, text: String) -> Self {
        Self {
            channel: Some(id),
            slot: Slot::Opening,
            revision: 0,
            text,
        }
    }
    pub(super) fn is_heading(&self) -> bool {
        self.slot == Slot::Opening
    }
}
impl Station {
    pub(super) fn finished_topic(&self, p: &Phrase) -> bool {
        matches!(p.slot, Slot::Observations | Slot::Radar)
            && self
                .sections
                .get(&p.slot)
                .and_then(|s| s.pending.as_ref())
                .is_some_and(|q| q.is_empty())
    }
    pub(super) fn ready(&self, now: DateTime<Utc>) -> bool {
        self.sections.values().any(|s| {
            s.until.is_none_or(|t| t > now) && s.pending.as_ref().is_none_or(|q| !q.is_empty())
        })
    }
    pub fn update(&mut self, mut bulletin: Bulletin) {
        // Opening identifies the location and local time once, on tuning in.
        if self.sections.contains_key(&Slot::Opening) {
            bulletin.0.remove(&Slot::Opening);
        }
        self.sections
            .retain(|k, _| *k == Slot::Opening || bulletin.0.contains_key(k));
        // Some providers stamp every poll with its retrieval time. A changed
        // timestamp alone is not another forecast to announce.
        let new_forecast = bulletin.0.iter().any(|(slot, (text, _))| {
            matches!(slot, Slot::Period(_))
                && self.sections.get(slot).is_none_or(|old| old.text != *text)
        });
        for (slot, (text, until)) in bulletin.0 {
            if slot == Slot::Outlook && !new_forecast && self.sections.contains_key(&slot) {
                continue;
            }
            if let Some(old) = self.sections.get_mut(&slot) {
                if old.text == text {
                    old.until = until;
                    continue;
                }
            }
            self.revision += 1;
            self.sections.insert(
                slot,
                Section {
                    pending: None,
                    text,
                    revision: self.revision,
                    until,
                },
            );
        }
    }
    pub fn next(&mut self, now: DateTime<Utc>) -> Option<Phrase> {
        for (&slot, item) in &mut self.sections {
            if item.until.is_some_and(|t| t <= now) {
                continue;
            }
            // Split only the section about to air. Replacements discard the remaining words.
            let pending = item
                .pending
                .get_or_insert_with(|| phrases(&item.text).into());
            if let Some(text) = pending.pop_front() {
                return Some(Phrase {
                    channel: None,
                    slot,
                    revision: item.revision,
                    text,
                });
            }
        }
        None
    }
    pub fn valid(&self, part: &Phrase, now: DateTime<Utc>) -> bool {
        self.sections
            .get(&part.slot)
            .is_some_and(|s| s.revision == part.revision && s.until.is_none_or(|t| t > now))
    }
}
impl Job {
    pub(super) fn next_phrase(&self) -> Option<Phrase> {
        while !self.stopped() && !self.output_closed.load(Ordering::Acquire) {
            if !self.paused.load(Ordering::Acquire) && self.voice.load(Ordering::Acquire) > 0 {
                let mut rotation = self.rotation.lock().unwrap();
                let next = match rotation.as_mut() {
                    Some(list) => list.next(Utc::now()),
                    None => self.station.lock().unwrap().next(Utc::now()),
                };
                if let Some(p) = next {
                    return Some(p);
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        None
    }
    pub(super) fn valid(&self, phrase: &Phrase) -> bool {
        if self.stopped() {
            return false;
        }
        if phrase.channel.is_some() {
            return self
                .rotation
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|l| l.valid(phrase, Utc::now()));
        }
        self.station.lock().unwrap().valid(phrase, Utc::now())
    }
}
impl Broadcast {
    pub(super) fn live(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|j| j.continuous && j.narration)
    }
    pub(super) fn publish(&self, job: &Job, mut b: Bulletin) {
        let now = Utc::now();
        let elapsed = self.received.get().elapsed();
        if self.offline {
            b.put(
                Slot::Opening,
                vec![format!(
                    "{}. Sample weather. Not current conditions.",
                    self.place.name
                )],
                None,
            );
        } else if elapsed >= Duration::from_secs(1800) {
            b.0.retain(|slot, _| matches!(slot, Slot::Opening | Slot::Alerts));
            b.put(
                Slot::Status,
                vec!["Weather updates are overdue. Check the latest official report.".into()],
                None,
            );
        } else {
            let until =
                now + chrono::Duration::from_std(Duration::from_secs(1800) - elapsed).unwrap();
            for (slot, (_, deadline)) in &mut b.0 {
                if !matches!(slot, Slot::Opening | Slot::Alerts) {
                    *deadline = Some(deadline.map_or(until, |d| d.min(until)));
                }
            }
        }
        if let Some(radar) = self.report.borrow().radar.clone() {
            let expiry = self
                .radar_expires
                .get()
                .filter(|_| !self.radar_access.clock.is_archived());
            if expiry.is_some_and(|t| now >= t) {
                b.put(
                    Slot::Radar,
                    vec!["The radar scan has expired. Waiting for an update.".into()],
                    None,
                );
            } else {
                b.put(Slot::Radar, vec![radar], expiry);
            }
        }
        job.station.lock().unwrap().update(b);
    }
}
