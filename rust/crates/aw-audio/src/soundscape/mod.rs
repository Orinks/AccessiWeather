//! Opt-in weather soundscape. The real device and offline audition both use
//! this renderer. No sound pack events, voice queues or radio streams are
//! started or stopped here.

mod hrtf;
mod playback;
mod scene;
mod synth;

use hrtf::{Field, BLOCK};
use scene::Layers;
use serde::{Deserialize, Serialize};
use synth::Synth;

pub use playback::{quiet_for, Playback, Status};
pub use scene::Scene;

pub const RATE: u32 = 44_100;
pub const CREDITS: &str = concat!(
    "Headphone processing adapted from Hearken, hearken-audio.\n",
    "MIT KEMAR measurements by Bill Gardner and Keith Martin, MIT Media Lab, 1994.\n",
    "SOFA conversion by Piotr Majdak and the SOFA conventions project.\n\n",
    include_str!("hrtf/HEARKEN-LICENSE-MIT"),
    "\nsofar\n",
    include_str!("hrtf/SOFAR-LICENSE-MIT"),
    "\n",
    include_str!("hrtf/SOFAR-NOTICE"),
    "\nlibmysofa, from which sofar is derived\n",
    include_str!("hrtf/LIBMYSOFA-LICENSE-BSD-3"),
    "\nkdtree, used by libmysofa\n",
    include_str!("hrtf/KDTREE-LICENSE-BSD-3"),
);

/// Only levels persist. Never store a playing flag or infer consent from
/// whether notification sounds are enabled.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Levels {
    master: f32,
    day: f32,
    night: f32,
    wind: f32,
    rain: f32,
    snow: f32,
    ice: f32,
    thunder: f32,
}

impl Default for Levels {
    fn default() -> Self {
        Self::from_percent([35, 85, 80, 70, 85, 90, 70, 55])
    }
}

impl Levels {
    pub fn from_percent(values: [u8; 8]) -> Self {
        let [master, day, night, wind, rain, snow, ice, thunder] =
            values.map(|v| v.min(100) as f32 / 100.0);
        Self {
            master,
            day,
            night,
            wind,
            rain,
            snow,
            ice,
            thunder,
        }
    }

    pub fn percent(self) -> [u8; 8] {
        [
            self.master,
            self.day,
            self.night,
            self.wind,
            self.rain,
            self.snow,
            self.ice,
            self.thunder,
        ]
        .map(|v| (v * 100.0).round() as u8)
        .map(|v| v.min(100))
    }

    fn approach(&mut self, target: Self) {
        // A 40 ms full-scale volume ramp, independent of weather transitions.
        let step = 1.0 / (0.04 * RATE as f32);
        approach(&mut self.master, target.master, step);
        approach(&mut self.day, target.day, step);
        approach(&mut self.night, target.night, step);
        approach(&mut self.wind, target.wind, step);
        approach(&mut self.rain, target.rain, step);
        approach(&mut self.snow, target.snow, step);
        approach(&mut self.ice, target.ice, step);
        approach(&mut self.thunder, target.thunder, step);
    }
}

fn approach(value: &mut f32, target: f32, step: f32) {
    *value += (target - *value).clamp(-step, step);
}

impl Layers {
    fn approach(&mut self, target: Self) {
        let step = 1.0 / (1.8 * RATE as f32);
        approach(&mut self.day, target.day, step);
        approach(&mut self.night, target.night, step);
        approach(&mut self.wind, target.wind, step);
        approach(&mut self.rain, target.rain, step);
        approach(&mut self.snow, target.snow, step);
        approach(&mut self.ice, target.ice, step);
        // Quickly retire a rumble when a new report no longer supports it.
        approach(
            &mut self.thunder,
            target.thunder,
            1.0 / (0.12 * RATE as f32),
        );
    }
}

/// Stateful synthesis and HRTF processing. The block size is fixed so every
/// call preserves filter history and timing across scene changes.
pub struct Renderer {
    field: Field,
    synth: Synth,
    layers: Layers,
    levels: Levels,
    target: Scene,
    mix: Levels,
}

impl Renderer {
    pub const FRAMES: usize = BLOCK;

    pub fn new() -> Result<Self, String> {
        Ok(Self {
            field: Field::new()?,
            synth: Synth::new(),
            layers: Layers::default(),
            levels: Levels::default(),
            target: Scene::default(),
            mix: Levels::default(),
        })
    }

    pub fn update(&mut self, scene: Scene, levels: Levels) -> Result<(), String> {
        self.field.aim_wind(scene.wind_from)?;
        self.mix = Levels::from_percent(levels.percent());
        if self.layers == Layers::default() && self.target == Scene::default() {
            // Starting with a muted layer must never leak the default gain.
            self.levels = self.mix;
        }
        self.target = scene;
        Ok(())
    }

    pub fn render(&mut self) -> Result<[[f32; 2]; BLOCK], String> {
        let mut input = [[0.0; BLOCK]; 4];
        let mut gain = [0.0; BLOCK];
        for (i, g) in gain.iter_mut().enumerate() {
            if self.layers != self.target.layers {
                self.layers.approach(self.target.layers);
            }
            if self.levels != self.mix {
                self.levels.approach(self.mix);
            }
            *g = self.levels.master;
            let buses = self.synth.next(self.layers, self.levels);
            for (channel, sample) in input.iter_mut().zip(buses) {
                channel[i] = sample;
            }
        }
        let [l, r] = self.field.render(input)?;
        Ok(std::array::from_fn(|i| {
            // Linked gain keeps the interaural level difference intact.
            let scale = gain[i] / 1.0f32.max(l[i].abs().max(r[i].abs()) / 0.95);
            [l[i] * scale, r[i] * scale]
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_reproduce_the_bsd_notices_for_libmysofa_and_kdtree() {
        for notice in [
            "Copyright (c) 2016-2017, Symonics GmbH, Christian Hoene",
            "Copyright (C) 2007-2011 John Tsiombikas",
            "Redistributions in binary form must reproduce the above copyright",
        ] {
            assert!(CREDITS.contains(notice), "{notice}");
        }
    }

    #[test]
    fn mixed_output_crossfades_and_respects_initial_and_live_mutes() {
        let mut renderer = Renderer::new().unwrap();
        let rain = Scene {
            layers: Layers {
                rain: 1.0,
                ..Default::default()
            },
            wind_from: None,
        };
        let snow = Scene {
            layers: Layers {
                snow: 1.0,
                ..Default::default()
            },
            wind_from: None,
        };
        let muted = Levels {
            master: 0.0,
            ..Default::default()
        };
        renderer.update(rain, muted).unwrap();
        for _ in 0..100 {
            assert_eq!(renderer.render().unwrap(), [[0.0; 2]; BLOCK]);
        }
        renderer.update(rain, Levels::default()).unwrap();
        let measure = |renderer: &mut Renderer| {
            let frame = renderer.render().unwrap();
            assert!(frame
                .iter()
                .flatten()
                .all(|x| x.is_finite() && x.abs() <= 0.95001));
            frame.iter().flatten().map(|x| x * x).sum::<f32>()
        };
        for _ in 0..1300 {
            measure(&mut renderer);
        }
        assert_eq!(renderer.layers.rain, 1.0);
        renderer.update(snow, Levels::default()).unwrap();
        for _ in 0..620 {
            assert!(measure(&mut renderer) > 0.0);
        }
        for layer in [renderer.layers.rain, renderer.layers.snow] {
            assert!((layer - 0.5).abs() < 0.01);
        }
        for _ in 0..640 {
            assert!(measure(&mut renderer) > 0.0);
        }
        assert_eq!(renderer.layers, snow.layers);
        let no_snow = Levels {
            snow: 0.0,
            ..Default::default()
        };
        renderer.update(snow, no_snow).unwrap();
        for _ in 0..48 {
            measure(&mut renderer);
        }
        assert_eq!(measure(&mut renderer), 0.0);
    }

    #[test]
    fn stored_levels_are_bounded_and_have_no_playback_state() {
        let levels: Levels =
            serde_json::from_str(r#"{"master":2.0,"rain":-1,"playing":true}"#).unwrap();
        assert_eq!(levels.percent(), [100, 85, 80, 70, 0, 90, 70, 55]);
        assert!(serde_json::to_value(levels)
            .unwrap()
            .get("playing")
            .is_none());
    }
}
