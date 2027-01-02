//! Fixed-rate adaptation of Hearken's hearken-audio/src/acoustic/hrtf.rs
//! (6ca2067b8fbbb7f355601f67735e3a58202d4f97), MIT. See hrtf/ for notices.
//! The same SOFA set, listener coordinates, 64-frame convolution and two-block
//! filter transitions run entirely on the rendering worker. There is no game
//! thread publishing filters to a separate Kira callback in this host.

use sofar::reader::{Filter, OpenOptions, Sofar};
use sofar::render::{FilterTransition, Renderer, RendererPlan};

use super::RATE;

const KEMAR: &[u8] = include_bytes!("hrtf/mit_kemar_normal_pinna.sofa");
pub(super) const BLOCK: usize = 64;

pub(super) struct Field {
    sofa: Sofar,
    filter: Filter,
    voices: [Renderer; 4],
    wind: Option<f32>,
    directional: f32,
}

impl Field {
    pub(super) fn new() -> Result<Self, String> {
        // Only the checked-in, unmodified MIT KEMAR file at its native rate.
        let sofa = OpenOptions::new()
            .sample_rate(RATE as f32)
            .normalized(true)
            .open_data(KEMAR)
            .map_err(|e| e.to_string())?;
        if sofa.sample_rate() != RATE as f32 {
            return Err("Unexpected KEMAR sample rate".into());
        }
        let plan = RendererPlan::builder(sofa.filter_len())
            .with_sample_rate(RATE as f32)
            .with_partition_len(BLOCK)
            .build()
            .map_err(|e| e.to_string())?;
        let voice = || {
            Renderer::builder(&plan)
                .with_filter_transition(FilterTransition::crossfade(BLOCK * 2))
                .build()
                .map_err(|e| e.to_string())
        };
        let mut field = Self {
            filter: Filter::new(sofa.filter_len()),
            sofa,
            voices: [voice()?, voice()?, voice()?, voice()?],
            wind: None,
            directional: 0.0,
        };
        field.aim(0, -62.0, 15.0)?;
        field.aim(1, 58.0, 10.0)?;
        field.aim(2, 168.0, 45.0)?;
        Ok(field)
    }

    fn aim(&mut self, voice: usize, bearing: f32, elevation: f32) -> Result<(), String> {
        let (right, ahead) = bearing.to_radians().sin_cos();
        let (up, horizontal) = elevation.to_radians().sin_cos();
        // Hearken listener x right, y ahead, z up. SOFA x ahead, y left, z up.
        self.sofa.filter(
            ahead * horizontal,
            -right * horizontal,
            up,
            &mut self.filter,
        );
        let mut values = self.filter.left.iter().chain(self.filter.right.iter());
        if !values.clone().all(|v| v.is_finite()) || !values.any(|v| *v != 0.0) {
            return Err("KEMAR filter empty or not finite".into());
        }
        self.voices[voice]
            .set_filter(&self.filter)
            .map_err(|e| e.to_string())
    }

    pub(super) fn aim_wind(&mut self, from: Option<f32>) -> Result<(), String> {
        if let Some(bearing) = from {
            if self.wind != from {
                self.aim(3, bearing, 0.0)?;
            }
        }
        self.wind = from;
        Ok(())
    }

    pub(super) fn render(
        &mut self,
        mut input: [[f32; BLOCK]; 4],
    ) -> Result<[[f32; BLOCK]; 2], String> {
        let mut left = [0.0; BLOCK];
        let mut right = [0.0; BLOCK];
        // Fade between directional and diffuse wind if a provider starts or
        // stops reporting a bearing. Keep feeding the old FIR until it decays.
        let target = if self.wind.is_some() { 1.0 } else { 0.0 };
        for i in 0..BLOCK {
            super::approach(&mut self.directional, target, 1.0 / (0.2 * RATE as f32));
            let diffuse = 0.6 * (1.0 - self.directional) * input[3][i];
            input[0][i] += diffuse;
            input[1][i] += diffuse;
            input[3][i] *= self.directional;
        }
        for (voice, channel) in self.voices.iter_mut().zip(input) {
            voice
                .process_block_add(&channel, &mut left, &mut right)
                .map_err(|e| e.to_string())?;
        }
        Ok([left, right])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lateral_impulses_arrive_at_different_times_and_energies() {
        for (bearing, near) in [(90.0, 1usize), (270.0, 0)] {
            let mut field = Field::new().unwrap();
            field.aim_wind(Some(bearing)).unwrap();
            for _ in 0..150 {
                field.render([[0.0; BLOCK]; 4]).unwrap();
            }
            let mut samples = [Vec::new(), Vec::new()];
            for block in 0..10 {
                let mut bus = [[0.0; BLOCK]; 4];
                if block == 0 {
                    bus[3][0] = 1.0;
                }
                let out = field.render(bus).unwrap();
                for ear in 0..2 {
                    samples[ear].extend_from_slice(&out[ear]);
                }
            }
            let energy = |ear: usize| samples[ear].iter().map(|s| s * s).sum::<f32>();
            let onset = |ear: usize| samples[ear].iter().position(|s| s.abs() > 0.015).unwrap();
            assert!(energy(near) > energy(1 - near) * 4.0);
            // A gain-only pan would have identical impulse timing.
            assert!(onset(near) + 10 < onset(1 - near));
        }
    }
}
