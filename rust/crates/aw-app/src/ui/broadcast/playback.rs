use super::*;
use station::Phrase;
type Prepared = (Option<Phrase>, Result<local_tts_core::Audio, String>);

fn produce(
    engine: &mut Kokoro,
    text: &str,
    speaker: &str,
    job: &Job,
    send: std::sync::mpsc::SyncSender<Prepared>,
) {
    let mut manual = if job.continuous {
        vec![]
    } else {
        phrases(text)
    }
    .into_iter();
    while !job.stopped() {
        let part = if job.continuous {
            job.next_phrase()
        } else {
            None
        };
        let selected;
        let words = if let Some(p) = &part {
            &p.text
        } else if let Some(line) = manual.next() {
            selected = line;
            &selected
        } else {
            break;
        };
        let result = engine
            .synthesize(&SynthesisRequest {
                text: words,
                language: Language::En,
                speaker,
                duration_scale: 1.0,
            })
            .map_err(|_| "Narration failed. Try another voice or read the transcript.".to_owned());
        let failed = result.is_err();
        if job.stopped() || send.send((part, result)).is_err() || failed {
            break;
        }
    }
}

pub(super) fn music_only(job: &Job) -> Result<(), String> {
    let device = aw_audio::output::open_sink()
        .map_err(|_| "No audio output available. Check your playback device and retry.")?;
    let voice = Player::connect_new(device.mixer());
    let mut bed = Music::new(device.mixer(), job.continuous);
    while !job.stopped() && !bed.finished() {
        if !job.continuous && !bed.ready() && job.music.load(Ordering::Relaxed) == 0 {
            break;
        }
        job.update_players(&voice, &mut bed, music::FULL)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    bed.stop();
    Ok(())
}

pub(super) fn play(
    dir: &Path,
    text: &str,
    speaker: &str,
    job: &Arc<Job>,
    id: u64,
) -> Result<(), String> {
    if !dir.join("model.onnx").is_file() {
        return Err("Download the English voice pack first.".into());
    }
    if job.stopped() {
        return Ok(());
    }
    let mut engine = Kokoro::load(dir)
        .map_err(|_| "Cannot load the English voice pack. Check the installation.")?;
    engine
        .set_fallback(true)
        .map_err(|_| "Could not prepare English pronunciation.")?;
    if job.stopped() {
        return Ok(());
    }
    let device = aw_audio::output::open_sink()
        .map_err(|_| "No audio output available. Check your playback device and retry.")?;
    let voice = Player::connect_new(device.mixer());
    let mut bed = Music::new(device.mixer(), true);
    let mut level = 0.0_f32;
    std::thread::scope(|scope| {
        // An output error must also release an idle producer before scope joins.
        struct CloseOutput<'a>(&'a AtomicBool);
        impl Drop for CloseOutput<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _close = CloseOutput(&job.output_closed);
        // Rendezvous: at most one synthesized phrase ahead of the player.
        let (send, receive) = std::sync::mpsc::sync_channel(0);
        scope.spawn(move || produce(&mut engine, text, speaker, job, send));
        let mut playing = None;
        let mut intro = if job.music.load(Ordering::Relaxed) > 0 {
            60
        } else {
            0
        };
        let mut first = true;
        let mut ending = false;

        loop {
            if job.stopped() {
                // Scope exit waits for any in-flight Kokoro call. Silence
                // both sinks first, especially on an urgent alert.
                voice.stop();
                bed.stop();
                break;
            }
            if playing.as_ref().is_some_and(|p| !job.valid(p)) {
                if !voice.empty() {
                    voice.skip_one();
                }
                playing = None;
            }
            if !job.update_players(&voice, &mut bed, level)?
                || (intro > 0 && job.music.load(Ordering::Relaxed) > 0 && !bed.ready())
            {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            if intro > 0 {
                intro -= 1;
            } else if voice.empty() && !ending {
                match receive.try_recv() {
                    Ok((part, result)) => {
                        if part.as_ref().is_some_and(|p| !job.valid(p)) {
                            continue;
                        }
                        playing = part;
                        let audio = result?;
                        if first {
                            first = false;
                            let current = job.clone();
                            worker::post_to::<Broadcast>(id, move |ui| {
                                if !current.stopped()
                                    && !current.paused.load(Ordering::Acquire)
                                    && ui
                                        .active
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|a| Arc::ptr_eq(a, &current))
                                {
                                    if current.continuous {
                                        ui.set_status(
                                            "Continuous broadcast. Listening for updates.",
                                        );
                                    } else {
                                        ui.set_status("Playing local broadcast.");
                                    }
                                }
                            });
                        }
                        voice.append(rodio::buffer::SamplesBuffer::new(
                            1.try_into().unwrap(),
                            audio
                                .sample_rate
                                .try_into()
                                .map_err(|_| "Invalid sample rate")?,
                            audio.samples,
                        ));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) if job.continuous => {
                        return Err("Broadcast stopped.".into())
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => ending = true,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
            let target = if ending {
                0.0
            } else if intro > 10
                || job.voice.load(Ordering::Relaxed) == 0
                || voice.empty() && intro == 0
            {
                music::FULL
            } else {
                music::DUCKED
            };
            level += (target - level).clamp(if ending { -0.004 } else { -0.022 }, 0.012);
            if ending && (job.music.load(Ordering::Relaxed) == 0 || level <= 0.001) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok::<(), String>(())
    })?;
    voice.stop();
    bed.stop();
    Ok(())
}

pub(super) fn phrases(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let mut phrase = String::new();
        for word in line.split_whitespace() {
            if !phrase.is_empty()
                && (phrase.len() + 1 + word.len() > 200
                    || phrase.ends_with(['.', '!', '?']) && phrase.len() > 65)
            {
                out.push(std::mem::take(&mut phrase));
            }
            if !phrase.is_empty() {
                phrase.push(' ');
            }
            for ch in word.chars() {
                if phrase.len() + ch.len_utf8() > 200 {
                    out.push(std::mem::take(&mut phrase));
                }
                phrase.push(ch);
            }
        }
        if !phrase.is_empty() {
            out.push(phrase);
        }
    }
    out
}

#[derive(Default)]
pub(super) struct Job {
    pub(super) rotation: std::sync::Mutex<Option<rotation::Playlist>>,
    pub(super) station: std::sync::Mutex<Station>,
    pub(super) stop: AtomicBool,
    pub(super) output_closed: AtomicBool,
    pub(super) playback: bool,
    // A manual reading keeps its original selection.
    pub(super) narration: bool,
    pub(super) continuous: bool,
    pub(super) track: AtomicU8,
    pub(super) voice: AtomicU8,
    pub(super) music: AtomicU8,
    pub(super) paused: AtomicBool,
    pub(super) ai: aw_ai::CancelToken,
}
impl Job {
    pub(super) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.ai.cancel();
    }
    pub(super) fn update_players(
        &self,
        voice: &Player,
        bed: &mut Music,
        level: f32,
    ) -> Result<bool, String> {
        let paused = self.paused.load(Ordering::Acquire);
        voice.set_volume(f32::from(self.voice.load(Ordering::Relaxed)) / 100.0);
        if paused {
            voice.pause();
        } else {
            voice.play();
        }
        bed.update(
            self.track.load(Ordering::Relaxed) as usize,
            self.music.load(Ordering::Relaxed),
            level,
            paused,
        )?;
        Ok(!paused)
    }

    pub(super) fn interrupt<'a>(
        &self,
        old: &[(String, String)],
        current: &'a [(String, String)],
    ) -> Option<&'a str> {
        if !self.playback {
            return None;
        }
        let (_, name) = current.iter().find(|item| !old.contains(item))?;
        self.cancel();
        Some(name)
    }

    pub(super) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}
