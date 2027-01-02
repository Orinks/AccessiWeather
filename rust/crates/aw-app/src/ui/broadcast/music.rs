//! Background music. Only the playback worker owns the players. Changing
//! the selection never opens a second device or blocks narration on decoding.
use rodio::{buffer::SamplesBuffer, mixer::Mixer, Player, Source};
use std::thread::JoinHandle;

pub(super) struct Track {
    pub id: &'static str,
    pub name: &'static str,
    ogg: &'static [u8],
}

pub(super) const TRACKS: &[Track] = &[
    Track {
        id: "breaks-in-the-clouds",
        name: "Breaks in the Clouds (original)",
        ogg: include_bytes!("../../../breaks-in-the-clouds.ogg"),
    },
    Track {
        id: "harbor-walk",
        name: "Harbor Walk (electric piano and percussion)",
        ogg: include_bytes!("../../../broadcast-music/harbor-walk.ogg"),
    },
    Track {
        id: "blue-hour",
        name: "Blue Hour (quiet pads and bells)",
        ogg: include_bytes!("../../../broadcast-music/blue-hour.ogg"),
    },
    Track {
        id: "signal-path",
        name: "Signal Path (electronic groove)",
        ogg: include_bytes!("../../../broadcast-music/signal-path.ogg"),
    },
];

pub(super) const FULL: f32 = 0.28;
pub(super) const DUCKED: f32 = 0.115;
const ERROR: &str =
    "Cannot decode the music. Choose a different track or set music volume to zero.";

// Symphonia can start on an empty span. Loop decoded PCM, never the decoder.
fn decode(index: usize) -> Result<SamplesBuffer, String> {
    let track = TRACKS.get(index).ok_or(ERROR)?;
    let source = rodio::Decoder::try_from(std::io::Cursor::new(track.ogg)).map_err(|_| ERROR)?;
    let (channels, rate) = (source.channels(), source.sample_rate());
    let mut samples: Vec<_> = source.collect();
    let width = channels.get() as usize;
    // A short ramp on either side of the join suppresses waveform steps,
    // including on the original track, without modifying the source file.
    let frames = rate.get() as usize / 250;
    if samples.len() < 2 * frames * width || !samples.iter().any(|x| x.abs() > 0.001) {
        return Err(ERROR.into());
    }
    let end = samples.len();
    for i in 0..frames * width {
        let gain = (i / width) as f32 / frames as f32;
        samples[i] *= gain;
        samples[end - i - 1] *= gain;
    }
    Ok(SamplesBuffer::new(channels, rate, samples))
}

struct Load {
    index: usize,
    worker: JoinHandle<Result<SamplesBuffer, String>>,
}

pub(super) struct Music {
    mixer: Mixer,
    looped: bool,
    current: Option<(usize, Player)>,
    previous: Option<Player>,
    pending: Option<Load>,
    fade: f32,
}

impl Music {
    pub fn new(mixer: &Mixer, looped: bool) -> Self {
        Self {
            mixer: mixer.clone(),
            looped,
            current: None,
            previous: None,
            pending: None,
            fade: 1.,
        }
    }

    pub fn ready(&self) -> bool {
        self.current.is_some()
    }

    pub fn finished(&self) -> bool {
        self.pending.is_none() && self.current.as_ref().is_some_and(|(_, p)| p.empty())
    }

    fn install(&mut self, index: usize, samples: SamplesBuffer) {
        let player = Player::connect_new(&self.mixer);
        player.set_volume(0.);
        if self.looped {
            player.append(samples.repeat_infinite());
        } else {
            player.append(samples);
        }
        self.previous = self.current.replace((index, player)).map(|(_, p)| p);
        self.fade = if self.previous.is_some() { 0. } else { 1. };
    }

    pub fn update(
        &mut self,
        index: usize,
        volume: u8,
        level: f32,
        paused: bool,
    ) -> Result<(), String> {
        if paused {
            for player in self.players() {
                player.pause();
            }
            return Ok(());
        }
        // A rapid series of arrow keys must not spawn unbounded decoders
        // or cause an abandoned selection to be heard later.
        if self
            .pending
            .as_ref()
            .is_some_and(|load| load.worker.is_finished())
        {
            let load = self.pending.take().unwrap();
            let result = load.worker.join();
            if index == load.index && volume > 0 {
                self.install(index, result.map_err(|_| ERROR)??);
            }
        }
        if volume > 0
            && self.pending.is_none()
            && self.previous.is_none()
            && self.current.as_ref().is_none_or(|(id, _)| *id != index)
        {
            self.pending = Some(Load {
                index,
                worker: std::thread::spawn(move || decode(index)),
            });
        }
        let gain = level * f32::from(volume) / 100.;
        // Approximately half a second at the 20 ms playback control interval.
        self.fade = (self.fade + 0.04).min(1.);
        if let Some(player) = &self.previous {
            player.set_volume(gain * (1. - self.fade).sqrt());
            player.play();
            if self.fade >= 1. {
                player.stop();
                self.previous = None;
            }
        }
        if let Some((_, player)) = &self.current {
            player.set_volume(gain * self.fade.sqrt());
            player.play();
        }
        Ok(())
    }

    fn players(&self) -> impl Iterator<Item = &Player> {
        self.current.iter().map(|(_, p)| p).chain(&self.previous)
    }

    pub fn stop(&self) {
        for player in self.players() {
            player.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Job;
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn review_loop_plays_music_through_the_mixer() {
        for (index, track) in TRACKS.iter().enumerate() {
            let samples = decode(index).unwrap();
            let length = samples.clone().count();
            let channels = samples.channels();
            let rate = samples.sample_rate();
            let second = channels.get() as usize * rate.get() as usize;
            assert!(length > 30 * second, "{}", track.id);
            assert_eq!(samples.clone().next(), Some(0.));
            assert_eq!(samples.clone().last(), Some(0.));

            let (mixer, mut output) = rodio::mixer::mixer(channels, rate);
            let mut bed = Music::new(&mixer, true);
            bed.install(index, samples);
            bed.update(index, 100, FULL, false).unwrap();
            let peak = |out: &mut rodio::mixer::MixerSource| {
                out.take(second).map(f32::abs).fold(0., f32::max)
            };
            let intro = peak(&mut output);
            assert!(intro > 0.001, "silent intro in {}", track.id);
            bed.update(index, 100, DUCKED, false).unwrap();
            output.by_ref().take(length - second).for_each(drop);
            let replay = peak(&mut output);
            assert!(
                (replay / intro - DUCKED / FULL).abs() < 0.02,
                "{}: intro {intro}, ducked repeat {replay}",
                track.id
            );
            // The same decoded track continues through silence between reports.
            bed.update(index, 100, FULL, false).unwrap();
            output.by_ref().take(length - second).for_each(drop);
            let recovered = peak(&mut output);
            assert!(
                (recovered / intro - 1.).abs() < 0.02,
                "{}: {recovered} vs {intro}",
                track.id
            );
            assert!(!bed.finished());
            bed.stop();
            output.by_ref().take(second / 10).for_each(drop);
            assert_eq!(
                peak(&mut output),
                0.,
                "{} kept playing after stop",
                track.id
            );
        }
    }

    fn test_buffer() -> SamplesBuffer {
        SamplesBuffer::new(
            1.try_into().unwrap(),
            8000.try_into().unwrap(),
            vec![0.2; 8000],
        )
    }

    #[test]
    fn independent_live_levels_and_shared_pause() {
        let (mixer, _out) = rodio::mixer::mixer(1.try_into().unwrap(), 8000.try_into().unwrap());
        let mut bed = Music::new(&mixer, true);
        let voice = Player::connect_new(&mixer);
        let job = Job::default();
        job.voice.store(85, Ordering::Relaxed);
        assert!(job.update_players(&voice, &mut bed, FULL).unwrap());
        assert_eq!(voice.volume(), 0.85);
        assert!(bed.pending.is_none() && !bed.ready());
        bed.install(0, test_buffer());
        job.music.store(50, Ordering::Relaxed);
        job.update_players(&voice, &mut bed, FULL).unwrap();
        assert_eq!(bed.current.as_ref().unwrap().1.volume(), FULL / 2.);
        // Pause holds the transition, and mute applies to both sides.
        bed.install(1, test_buffer());
        job.track.store(1, Ordering::Relaxed);
        job.paused.store(true, Ordering::Relaxed);
        assert!(!job.update_players(&voice, &mut bed, FULL).unwrap());
        assert!(voice.is_paused() && bed.players().all(Player::is_paused));
        assert_eq!(bed.fade, 0.);
        job.paused.store(false, Ordering::Relaxed);
        for _ in 0..12 {
            assert!(job.update_players(&voice, &mut bed, DUCKED).unwrap());
        }
        assert!(!voice.is_paused());
        assert_eq!(bed.players().count(), 2);
        assert!(bed
            .players()
            .all(|p| p.volume() > 0. && p.volume() < DUCKED / 2.));
        job.music.store(0, Ordering::Relaxed);
        job.update_players(&voice, &mut bed, FULL).unwrap();
        assert!(bed.players().all(|p| p.volume() == 0.));
        assert_eq!(voice.volume(), 0.85);
        job.music.store(50, Ordering::Relaxed);
        for _ in 0..15 {
            job.update_players(&voice, &mut bed, DUCKED).unwrap();
        }
        assert!(bed.previous.is_none());
        assert_eq!(bed.current.as_ref().unwrap().1.volume(), DUCKED / 2.);
    }

    #[test]
    fn abandoned_selection_cannot_replace_the_current_bed() {
        let (mixer, _out) = rodio::mixer::mixer(1.try_into().unwrap(), 8000.try_into().unwrap());
        let mut bed = Music::new(&mixer, true);
        bed.install(0, test_buffer());
        let worker = std::thread::spawn(|| Ok(test_buffer()));
        while !worker.is_finished() {
            std::thread::yield_now();
        }
        bed.pending = Some(Load { index: 1, worker });
        bed.update(0, 70, FULL, false).unwrap();
        assert!(bed.pending.is_none());
        assert!(bed.previous.is_none());
        assert_eq!(bed.current.unwrap().0, 0);
    }
}
