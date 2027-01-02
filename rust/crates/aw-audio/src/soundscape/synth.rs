//! Live mono sources for the spatial renderer. All buffers are allocated at
//! startup. The filtered ambience and decaying noise bursts follow Hearken's
//! hearken-synth/src/builtin.rs. The bandpass uses the transposed biquad from
//! hearken-audio/src/acoustic/filters.rs (orinks-games/hearken at
//! 6ca2067b8fbbb7f355601f67735e3a58202d4f97, MIT, Joshua Tubbs).
//! Each source keeps running under mixer changes. Only the observed weather
//! controls event density, spectral balance, and whether a source is active.

use super::{Layers, Levels, RATE};
use std::f32::consts::TAU;

const HZ: f32 = RATE as f32;

struct Random(u64);

impl Random {
    fn unit(&mut self) -> f32 {
        // xorshift64*, high 24 bits. The initial seed must be nonzero.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(2_685_821_657_736_338_717) >> 40) as f32 / 16_777_216.0
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + self.unit() * (max - min)
    }

    fn noise(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

/// Bandpass with optional low-pass damping. Before damping, uniform [-1, 1]
/// noise gives unit RMS regardless of the band center or resonance.
struct Band {
    gain: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
    damping: f32,
    damped: f32,
}

impl Band {
    fn new(hz: f32, q: f32) -> Self {
        let (sin, cos) = (TAU * hz / HZ).sin_cos();
        let alpha = sin / (2.0 * q);
        let norm = 1.0 / (1.0 + alpha);
        Self {
            gain: (3.0 * alpha * norm).sqrt(),
            a1: 2.0 * cos * norm,
            a2: (alpha - 1.0) * norm,
            z1: 0.0,
            z2: 0.0,
            damping: 1.0,
            damped: 0.0,
        }
    }

    fn low_pass(mut self, cutoff: f32) -> Self {
        self.damping = 1.0 - (-TAU * cutoff / HZ).exp();
        self
    }

    fn tick(&mut self, input: f32) -> f32 {
        let x = self.gain * input;
        let y = x + self.z1;
        self.z1 = self.a1 * y + self.z2;
        self.z2 = self.a2 * y - x;
        self.damped += self.damping * (y - self.damped);
        self.damped
    }
}

/// Slow, independent fluctuations without a repeating oscillator.
#[derive(Default)]
struct Drift {
    value: f32,
    step: f32,
    left: u32,
}

impl Drift {
    fn tick(&mut self, rng: &mut Random, seconds: f32) -> f32 {
        if self.left == 0 {
            self.left = (HZ * seconds * rng.range(0.5, 1.5)) as u32;
            self.step = (rng.noise() - self.value) / self.left as f32;
        }
        self.left -= 1;
        self.value += self.step;
        self.value
    }
}

/// Bird and cricket calls are groups of short, tapered sweeps. Vary the
/// spacing, pitch contour and breath noise of each group independently.
struct Calls {
    wait: u32,
    notes: u32,
    pitch: f32,
    bend: f32,
    progress: f32,
    step: f32,
    phase: f32,
    breath: Band,
    reflections: Box<[f32; 2048]>,
    cursor: usize,
}

impl Calls {
    fn new(delay: f32) -> Self {
        Self {
            wait: (delay * HZ) as u32,
            notes: 0,
            pitch: 0.0,
            bend: 0.0,
            progress: 1.0,
            step: 0.0,
            phase: 0.0,
            breath: Band::new(3850.0, 2.2),
            reflections: Box::new([0.0; 2048]),
            cursor: 0,
        }
    }

    fn tick(&mut self, rng: &mut Random, insects: bool) -> f32 {
        // Quiet, early outdoor reflections. Apply before the mixer so a muted
        // source leaves no sound behind.
        let direct = self.call(rng, insects);
        let at = self.cursor;
        let len = self.reflections.len();
        let reflected = self.reflections[at] * 0.16
            + self.reflections[(at + 701) % len] * 0.24
            + self.reflections[(at + 1361) % len] * 0.34;
        self.reflections[at] = direct;
        self.cursor = (at + 1) % len;
        direct + reflected
    }

    fn call(&mut self, rng: &mut Random, insects: bool) -> f32 {
        if self.wait > 0 {
            self.wait -= 1;
            return 0.0;
        }
        if self.progress >= 1.0 {
            if self.notes == 0 {
                self.notes = (if insects {
                    rng.range(3.0, 10.0)
                } else {
                    rng.range(2.0, 5.0)
                }) as u32;
                self.pitch = if insects {
                    rng.range(3400.0, 4350.0)
                } else {
                    rng.range(1900.0, 3100.0)
                };
                self.bend = if insects { 0.04 } else { rng.range(0.22, 0.60) };
            }
            self.progress = 0.0;
            let length = if insects {
                rng.range(0.011, 0.026)
            } else {
                rng.range(0.055, 0.16)
            };
            self.step = 1.0 / (HZ * length);
        }
        let p = self.progress;
        let arc = 4.0 * p * (1.0 - p);
        let breath = self.breath.tick(rng.noise());
        let trill = if insects {
            0.0
        } else {
            0.027 * (p * TAU * 3.5).sin()
        };
        let hz = self.pitch * (1.0 + self.bend * (arc - p) + trill + 0.016 * breath);
        self.phase = (self.phase + hz / HZ).fract();
        self.progress += self.step;
        if self.progress >= 1.0 {
            self.notes -= 1;
            let gap = match (insects, self.notes == 0) {
                (true, true) => rng.range(0.16, 0.9),
                (true, false) => rng.range(0.004, 0.016),
                (false, true) => rng.range(7.5, 17.0),
                (false, false) => rng.range(0.017, 0.25),
            };
            self.wait = (gap * HZ) as u32;
            if !insects {
                self.pitch *= rng.range(0.91, 1.10);
                self.bend *= rng.range(-0.92, 0.98);
            }
        }
        let level = if insects { 0.009 } else { 0.027 };
        level * arc * arc * ((TAU * self.phase).sin() + 0.35 * breath)
    }
}

#[derive(Clone, Copy)]
enum Surface {
    Rain,
    Snow,
    Ice,
}

/// Each impact excites a different short-lived resonance in the diffuse bed.
/// Dry pellets can rebound. Flakes have a much slower, softer leading edge.
struct Impacts {
    bed: Band,
    hit: Band,
    pulse: f32,
    envelope: f32,
    decay: f32,
    rebound: u32,
}

impl Impacts {
    fn new(hz: f32, cutoff: f32) -> Self {
        Self {
            bed: Band::new(hz, 0.59).low_pass(cutoff),
            hit: Band::new(hz, 1.0),
            pulse: 0.0,
            envelope: 0.0,
            decay: 0.0,
            rebound: 0,
        }
    }

    fn tick(&mut self, rng: &mut Random, kind: Surface, strength: f32) -> f32 {
        if strength == 0.0 {
            return 0.0;
        }
        let (per_second, wash, attack, level) = match kind {
            Surface::Rain => (
                2.0 + 105.0 * strength * strength,
                0.009 + 0.026 * strength * strength,
                0.19,
                0.096 - 0.022 * strength,
            ),
            Surface::Snow => (12.0 + 25.0 * strength, 0.022, 0.003, 0.013),
            Surface::Ice => (4.0 + 31.0 * strength, 0.012, 0.99, 0.160),
        };
        let mut pellet = 0.0;
        if self.rebound != 0 {
            self.rebound -= 1;
            if self.rebound == 0 {
                self.pulse += 0.42;
                pellet = 4.0;
            }
        }
        if rng.unit() < per_second / HZ {
            let (hz, q, seconds) = match kind {
                Surface::Rain => (
                    rng.range(700.0, 3400.0),
                    rng.range(0.9, 4.8),
                    rng.range(0.003, 0.012),
                ),
                Surface::Snow => (rng.range(1400.0, 4600.0), 0.52, rng.range(0.0015, 0.007)),
                Surface::Ice => {
                    self.rebound = (rng.range(0.012, 0.041) * HZ) as u32;
                    pellet = 4.0;
                    (
                        rng.range(1010.0, 2700.0),
                        rng.range(6.5, 12.0),
                        rng.range(0.0010, 0.0020),
                    )
                }
            };
            self.hit = Band::new(hz, q);
            self.pulse = rng.range(0.2, 1.0);
            self.decay = 1.0 - 1.0 / (HZ * seconds);
        }
        self.envelope += attack * (self.pulse - self.envelope);
        self.pulse *= self.decay;
        if self.pulse < 1e-12 {
            self.pulse = 0.0;
            self.envelope = 0.0;
        }
        let impact = self.hit.tick(rng.noise() + pellet);
        let impact = if matches!(kind, Surface::Ice) {
            0.68 * impact + 0.49 * rng.noise() + 0.29 * pellet
        } else {
            impact
        };
        let gain = strength * (1.6 - 0.6 * strength);
        // The downpour adds many overlapping impacts. Leave the rumble and
        // softer ambient beds room in the headphone mix as density rises.
        let trim = if matches!(kind, Surface::Rain) {
            0.96 - 0.57 * strength
        } else {
            1.0
        };
        trim * gain * (wash * self.bed.tick(rng.noise()) + level * impact * self.envelope)
    }
}

/// The three diffuse HRTF directions share gusts and thunder. Each has its
/// own calls, impacts and noise, so the sources stay spatially distinct.
struct Field {
    air: Band,
    foliage: Band,
    breeze: Drift,
    birds: Calls,
    insects: Calls,
    rain: Impacts,
    snow: Impacts,
    ice: Impacts,
    rumble: Band,
    roll: Band,
    echo: Drift,
}

impl Field {
    fn new(index: f32) -> Self {
        Self {
            air: Band::new(245.0 + 73.0 * index, 0.55).low_pass(690.0),
            foliage: Band::new(1950.0 + index * 380.0, 0.65).low_pass(2920.0),
            breeze: Drift::default(),
            birds: Calls::new(0.75 + 2.5 * index),
            insects: Calls::new(0.14 + 0.27 * index),
            rain: Impacts::new(1200.0 + 470.0 * index, 8500.0),
            snow: Impacts::new(295.0 + 155.0 * index, 1250.0),
            ice: Impacts::new(1200.0 + 320.0 * index, 4200.0),
            rumble: Band::new(59.0 + index * 13.0, 1.7).low_pass(151.0),
            roll: Band::new(148.0 + index * 33.0, 0.88).low_pass(550.0),
            echo: Drift::default(),
        }
    }

    fn tick(&mut self, rng: &mut Random, w: Layers, l: Levels, gust: f32, thunder: f32) -> f32 {
        let mut sample = 0.0;
        if w.day + w.night + w.wind > 0.0 {
            let motion = self.breeze.tick(rng, 0.75);
            let air = self.air.tick(rng.noise());
            let leaves = self.foliage.tick(rng.noise());
            if w.day > 0.0 {
                let bed = (0.016 * air + 0.0036 * leaves) * (1.0 + 0.34 * motion);
                sample += 1.33 * w.day * l.day * (bed + self.birds.tick(rng, false));
            }
            if w.night > 0.0 {
                let bed = 0.013 * air + 0.0028 * leaves * (1.0 + 0.35 * motion);
                sample += 1.50 * w.night * l.night * (bed + self.insects.tick(rng, true));
            }
            sample += gust * l.wind * (0.015 * air + 0.005 * leaves) * (1.0 + 0.5 * motion);
        }
        sample += l.rain * self.rain.tick(rng, Surface::Rain, w.rain);
        sample += l.ice * self.ice.tick(rng, Surface::Ice, w.ice);
        sample += l.snow * self.snow.tick(rng, Surface::Snow, w.snow);
        if thunder > 0.0 {
            let echo = 1.0 + 0.86 * self.echo.tick(rng, 0.145);
            let bass = self.rumble.tick(rng.noise());
            let roll = self.roll.tick(rng.noise());
            sample +=
                thunder * l.thunder * echo * (0.067 * bass + (0.008 + 0.044 * thunder) * roll);
        }
        sample
    }
}

#[derive(Default)]
struct Thunder {
    elapsed: u32,
    start: u32,
    length: u32,
}

impl Thunder {
    fn tick(&mut self, rng: &mut Random, strength: f32) -> f32 {
        if strength == 0.0 {
            *self = Self::default();
            return 0.0;
        }
        if self.start == 0 {
            self.start = (rng.range(2.0, 3.5) * HZ) as u32;
            self.length = (rng.range(5.0, 8.0) * HZ) as u32;
        }
        self.elapsed += 1;
        if self.elapsed <= self.start {
            return 0.0;
        }
        let progress = (self.elapsed - self.start) as f32 / self.length as f32;
        if progress >= 1.0 {
            self.elapsed = 0;
            self.start = (rng.range(35.0, 90.0) * HZ) as u32;
            self.length = (rng.range(5.0, 8.0) * HZ) as u32;
            return 0.0;
        }
        let attack = (progress * 42.0).min(1.0);
        strength * attack * (1.0 - progress).powi(2)
    }
}

pub(super) struct Synth {
    rng: Random,
    fields: [Field; 3],
    gust: Drift,
    turbulence: Drift,
    wind: Band,
    brush: Band,
    thunder: Thunder,
}

impl Synth {
    pub(super) fn new() -> Self {
        Self {
            rng: Random(0x3160_7799_12d9_8fd5),
            fields: std::array::from_fn(|i| Field::new(i as f32)),
            gust: Drift::default(),
            turbulence: Drift::default(),
            wind: Band::new(158.0, 0.90).low_pass(460.0),
            brush: Band::new(485.0, 2.3).low_pass(1940.0),
            thunder: Thunder::default(),
        }
    }

    /// Left, right, above/behind, then the directional wind source.
    pub(super) fn next(&mut self, weather: Layers, levels: Levels) -> [f32; 4] {
        let mut out = [0.0; 4];
        let mut gust = 0.0;
        if weather.wind > 0.0 {
            let swell = self.gust.tick(&mut self.rng, 2.9);
            let flutter = self.turbulence.tick(&mut self.rng, 0.31);
            gust = weather.wind * (0.94 + 0.56 * swell + 0.19 * flutter);
            let body = 0.051 * self.wind.tick(self.rng.noise());
            let brush = 0.018 * self.brush.tick(self.rng.noise());
            out[3] = 1.25 * levels.wind * gust * (body + gust * brush);
        }
        let thunder = self.thunder.tick(&mut self.rng, weather.thunder);
        for (field, sample) in self.fields.iter_mut().zip(&mut out[..3]) {
            *sample = field.tick(&mut self.rng, weather, levels, gust, thunder);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Levels {
        Levels::from_percent([100; 8])
    }

    /// Return the mean square and first-difference energy of one second.
    fn measure(weather: Layers) -> (f32, f32) {
        let mut synth = Synth::new();
        let mut previous = [0.0; 4];
        let mut power = 0.0;
        let mut change = 0.0;
        for _ in 0..RATE {
            let frame = synth.next(weather, full());
            for (x, last) in frame.iter().zip(previous) {
                assert!(x.abs() < 0.85);
                power += x * x;
                change += (x - last).powi(2);
            }
            previous = frame;
        }
        (power / HZ, change / HZ)
    }

    #[test]
    fn rain_power_increases_and_ice_has_a_sharper_attack_than_snow() {
        let off = Layers::default();
        let rain = |rain| measure(Layers { rain, ..off }).0;
        let moderate = rain(0.58);
        assert!(rain(0.28) < moderate && moderate < rain(1.0));
        let snow = measure(Layers { snow: 1.0, ..off });
        let ice = measure(Layers { ice: 1.0, ..off });
        assert!(snow.0 > 0.0 && ice.0 > 0.0);
        assert!(ice.1 / ice.0 > 4.0 * snow.1 / snow.0);
    }

    #[test]
    fn a_downpour_adds_impacts() {
        let hits = |strength| {
            let mut drops = Impacts::new(1200.0, 8500.0);
            let mut rng = Random(37);
            let mut count = 0;
            for _ in 0..RATE {
                let last = drops.pulse;
                drops.tick(&mut rng, Surface::Rain, strength);
                // Between arrivals the pulse can only decay.
                if drops.pulse > last {
                    count += 1;
                }
            }
            count
        };
        let light = hits(0.28);
        assert!(light > 0 && hits(1.0) > 3 * light);
    }

    #[test]
    fn day_and_night_are_audible_and_distinct() {
        let off = Layers::default();
        let day = measure(Layers { day: 1.0, ..off });
        let night = measure(Layers { night: 1.0, ..off });
        assert!(day.0 > 0.0 && night.0 > 0.0);
        assert_ne!(day, night);
        assert_eq!(measure(off), (0.0, 0.0));
    }

    #[test]
    fn rain_level_changes_gain_without_retiming_the_drops() {
        let weather = Layers {
            rain: 0.7,
            ..Layers::default()
        };
        let (mut reference, mut mixed) = (Synth::new(), Synth::new());
        for i in 0..RATE {
            let gain = if i < RATE / 2 { 0.0 } else { 0.5 };
            let expected = reference.next(weather, full());
            let actual = mixed.next(
                weather,
                Levels {
                    rain: gain,
                    ..full()
                },
            );
            assert_eq!(actual, expected.map(|x| x * gain));
        }
    }

    #[test]
    fn only_wind_uses_the_directional_bus_and_it_carries_most_wind_energy() {
        let mut synth = Synth::new();
        let mut power = [0.0; 4];
        for _ in 0..RATE {
            let frame = synth.next(
                Layers {
                    wind: 1.0,
                    ..Layers::default()
                },
                full(),
            );
            for (sum, sample) in power.iter_mut().zip(frame) {
                *sum += sample * sample;
            }
        }
        assert!(power.iter().all(|p| *p > 0.0));
        assert!(power[3] > power[..3].iter().sum::<f32>());
        let rain = Layers {
            rain: 1.0,
            ..Layers::default()
        };
        assert_eq!(synth.next(rain, full())[3], 0.0);
    }

    #[test]
    fn thunder_is_delayed_and_cancels_when_the_report_clears() {
        let mut synth = Synth::new();
        let storm = Layers {
            thunder: 1.0,
            ..Layers::default()
        };
        let silent = [0.0; 4];
        for _ in 0..2 * RATE {
            assert_eq!(synth.next(storm, full()), silent);
        }
        assert!((0..2 * RATE).any(|_| synth.next(storm, full()) != silent));
        assert_eq!(synth.next(Layers::default(), full()), silent);
        for _ in 0..RATE {
            assert_eq!(synth.next(storm, full()), silent);
        }
    }
}
