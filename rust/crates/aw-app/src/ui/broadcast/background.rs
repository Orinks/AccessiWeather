//! The application registry owns playback. Dialogs attach disposable controls.
use super::*;
pub(super) fn current() -> Option<Rc<Broadcast>> {
    OPEN.with(|o| o.borrow().upgrade())
}

fn selection_matches(all: bool, name: &str, selected: &str) -> bool {
    if selected == crate::ui::display::ALL_LOCATIONS_SENTINEL {
        all
    } else {
        !all && name == selected
    }
}

pub(in crate::ui) fn selection_changed(selected: &str) {
    if let Some(ui) = current() {
        // The All Locations view deliberately keeps the last single location in
        // config. Compare against the actual selection before reconnecting.
        if !selection_matches(ui.all.is_some(), &ui.place.name, selected) {
            ui.stop();
            announce(&format!(
                "Broadcast stopped. Press Alt+V then B to start for {selected}."
            ));
        }
    }
}

pub(in crate::ui) fn shutdown() {
    if let Some(ui) = current() {
        ui.controls.set(None);
        ui.stop();
    }
}

impl Broadcast {
    pub(super) fn label(&self) -> Option<StaticText> {
        self.controls.get().map(|c| c.label)
    }
    pub(super) fn set_status(&self, msg: &str) {
        if let Some(label) = self.label() {
            label.set_label(msg);
        }
    }
    pub(super) fn radar_message(&self, msg: &str) {
        self.radar_note.replace(msg.into());
        if let Some(c) = self.controls.get() {
            c.radar_status.set_label(msg);
        }
    }
    pub(super) fn playing(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|j| j.playback && !j.stopped())
    }
    fn paused(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|j| j.paused.load(Ordering::Acquire))
    }
    pub(super) fn playback_status(&self) -> &'static str {
        if self.paused() {
            "Broadcast paused. Alt+U resumes."
        } else if self.speaking() {
            "Broadcast active. Close controls to keep listening."
        } else {
            "Broadcast music playing."
        }
    }
    pub(super) fn toggle_pause(&self) {
        let active = self.active.borrow().clone();
        let Some(job) = active.filter(|j| j.playback) else {
            announce("No broadcast playing.");
            return;
        };
        if self.paused() {
            if job.narration
                && !job.continuous
                && self
                    .cycle_until
                    .get()
                    .is_some_and(|d| chrono::Utc::now() >= d)
            {
                self.stop();
                status(
                    self.label(),
                    "Paused report expired. Open Local Broadcast for updates.",
                );
                return;
            }
            if job.continuous {
                self.rebuild();
                self.check_radar();
            }
        }
        let resumed = job.paused.fetch_xor(true, Ordering::AcqRel);
        status(
            self.label(),
            if resumed {
                "Broadcast resumed."
            } else {
                "Broadcast paused."
            },
        );
    }
    pub(super) fn retire_if_idle(&self) {
        if self.controls.get().is_some() || self.active.borrow().is_some() {
            return;
        }
        if let Some(timer) = self.timer.borrow().as_ref() {
            timer.stop();
        }
        if let Some(cancel) = self.radar.take() {
            cancel.store(true, Ordering::Release);
        }
        self.cancel_all();
        worker::unregister(self.id);
        OPEN.with(|o| {
            o.take();
        });
    }
    pub(super) fn start_timer(self: &Rc<Self>, frame: &Frame) {
        let timer = wxdragon::timer::Timer::new(frame);
        let owner = Rc::downgrade(self);
        let ticks = Cell::new(0);
        timer.on_tick(move |_| {
            let Some(ui) = owner.upgrade() else {
                return;
            };
            let now = chrono::Utc::now();
            let gap = now - ui.last_tick.replace(now);
            if gap > chrono::Duration::seconds(45) && ui.playing() && !ui.paused() {
                ui.toggle_pause();
                status(
                    ui.label(),
                    "Broadcast paused after inactivity. Open Local Broadcast and press Alt+U to resume.",
                );
            }
            if ui.all.is_some() {
                if ui.playing() {
                    ui.poll_all();
                }
                return;
            }
            if ui.playing()
                && !with_state().is_some_and(|s| {
                    s.borrow()
                        .config
                        .current_location
                        .as_ref()
                        .is_some_and(|l| ui.matches(l))
                })
            {
                ui.stop();
                status(
                    ui.label(),
                    "Location changed. Open Local Broadcast for this location.",
                );
                return;
            }
            if ui.live() {
                ui.rebuild();
            }
            ticks.set(ticks.get() + 1);
            if ticks.get() >= 24 {
                ticks.set(0);
                if !ui.speaking() {
                    ui.rebuild();
                }
                if ui
                    .active
                    .borrow()
                    .as_ref()
                    .is_some_and(|j| j.continuous && !j.paused.load(Ordering::Acquire))
                {
                    ui.check_radar();
                }
            }
        });
        timer.start(5000, false);
        self.timer.replace(Some(timer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_is_a_distinct_selection_even_when_it_starts_with_the_same_city() {
        let all = crate::ui::display::ALL_LOCATIONS_SENTINEL;
        let city = "Fort McMurray";
        assert!(!selection_matches(false, city, all));
        assert!(!selection_matches(true, city, city));
        assert!(selection_matches(true, city, all));
        assert!(selection_matches(false, city, city));
        assert!(!selection_matches(false, city, "Amsterdam"));
    }
}
