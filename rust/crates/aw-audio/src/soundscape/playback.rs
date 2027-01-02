//! One cancellable stream. Synthesis, SOFA lookups and device discovery run
//! off the UI and device callback threads. Only this stream is ever muted.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ringbuf::{traits::*, HeapCons, HeapRb};
use rodio::{cpal::ErrorKind, Source};

use super::{approach, Levels, Renderer, Scene, RATE};
use crate::output;

static QUIET_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// Give an app announcement or toast time to speak even when its audio is
/// delivered by an external screen reader. Overlapping holds only extend it.
pub fn quiet_for(duration: Duration) {
    let mut until = QUIET_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    let end = Instant::now() + duration.min(Duration::from_secs(300));
    *until = Some(until.map_or(end, |old| old.max(end)));
}

fn foreground_busy() -> bool {
    QUIET_UNTIL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|end| Instant::now() < end)
        || crate::player().foreground_playing()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Starting,
    Playing,
    Paused,
    Failed(String),
}

#[derive(Default)]
struct Gate {
    stop: AtomicBool,
    quiet: AtomicBool,
    suspended: AtomicBool,
}

#[derive(Clone, Copy)]
struct Request {
    scene: Scene,
    levels: Levels,
    updated: Instant,
}

struct Shared {
    gate: Arc<Gate>,
    request: Mutex<Request>,
    status: Mutex<Status>,
}

impl Shared {
    fn publish(&self, status: Status) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }
}

/// Owned by the UI only while playback is explicitly requested. Dropping the
/// handle also cancels a start still waiting for the SOFA set or device.
pub struct Playback(Arc<Shared>);

impl Playback {
    pub fn start(scene: Scene, levels: Levels, suspended: bool) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            gate: Arc::new(Gate {
                suspended: AtomicBool::new(suspended),
                ..Default::default()
            }),
            request: Mutex::new(Request {
                scene,
                levels,
                updated: Instant::now(),
            }),
            status: Mutex::new(Status::Starting),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("aw-weather-soundscape".into())
            .spawn(move || {
                if let Err(e) = run(&worker) {
                    worker.gate.stop.store(true, Ordering::Release);
                    tracing::warn!("Weather Soundscape stopped: {e}");
                    worker.publish(Status::Failed(e));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self(shared))
    }

    /// Refresh the scene and the UI's permission to keep playing. The worker
    /// stops if the window disappears or the event loop stalls.
    pub fn update(&self, scene: Scene, levels: Levels, suspended: bool) {
        *self.0.request.lock().unwrap_or_else(|e| e.into_inner()) = Request {
            scene,
            levels,
            updated: Instant::now(),
        };
        self.0.gate.suspended.store(suspended, Ordering::Release);
    }

    pub fn status(&self) -> Status {
        self.0
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.0.gate.stop.store(true, Ordering::Release);
    }
}

fn interrupted(kind: ErrorKind) -> bool {
    // CPAL recovers underruns, continues if realtime priority is unavailable,
    // and reports some automatic route changes as informational events.
    !matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

fn run(shared: &Shared) -> Result<(), String> {
    let mut renderer = Renderer::new()?;
    let mut last = None;
    while !shared.gate.stop.load(Ordering::Acquire) {
        let device_id = output::target_device_id();
        let failed = Arc::new(AtomicBool::new(false));
        let error = failed.clone();
        let mut sink = output::sink_builder()?
            .with_error_callback(move |event| {
                if interrupted(event.kind()) {
                    error.store(true, Ordering::Release);
                }
            })
            .open_sink_or_fallback()
            .map_err(|e| e.to_string())?;
        sink.log_on_drop(false);
        let (mut producer, consumer) = HeapRb::new(4096).split();
        let mut source = Some(Stream::new(consumer, shared.gate.clone()));
        let mut check_device = Instant::now();
        let mut progress = Instant::now();
        'device: while !shared.gate.stop.load(Ordering::Acquire) {
            let request = *shared.request.lock().unwrap_or_else(|e| e.into_inner());
            if request.updated.elapsed() > Duration::from_secs(5) {
                return Err("Window stopped responding".into());
            }
            let interrupted =
                failed.load(Ordering::Acquire) || progress.elapsed() > Duration::from_secs(2);
            if interrupted || check_device.elapsed() >= Duration::from_secs(1) {
                if device_id != output::target_device_id() {
                    break;
                }
                check_device = Instant::now();
            }
            if interrupted {
                return Err(
                    "Audio output interrupted. Check Settings, Audio and try again.".into(),
                );
            }
            let quiet = foreground_busy();
            shared.gate.quiet.store(quiet, Ordering::Release);
            if last != Some((request.scene, request.levels)) {
                renderer.update(request.scene, request.levels)?;
                last = Some((request.scene, request.levels));
            }
            // One producer and one consumer. The callback only increases the
            // free space. Check for cancellation even with a stalled device.
            for _ in 0..producer.vacant_len() / Renderer::FRAMES {
                if shared.gate.stop.load(Ordering::Acquire) {
                    break 'device;
                }
                producer.push_slice(&renderer.render()?);
                progress = Instant::now();
            }
            if let Some(stream) = source.take() {
                sink.mixer().add(stream);
            }
            shared.publish(if quiet || shared.gate.suspended.load(Ordering::Acquire) {
                Status::Paused
            } else {
                Status::Playing
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        // Close the old sink before opening a changed output. Keep the DSP
        // history but discard any audio still queued on the old route.
        if shared.gate.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(12));
        }
    }
    Ok(())
}

/// Stereo frames are indivisible, including during a device underrun.
struct Stream {
    frames: HeapCons<[f32; 2]>,
    gate: Arc<Gate>,
    right: Option<f32>,
    gain: f32,
}

impl Stream {
    fn new(frames: HeapCons<[f32; 2]>, gate: Arc<Gate>) -> Self {
        Self {
            frames,
            gate,
            right: None,
            gain: 0.0,
        }
    }
}

impl Iterator for Stream {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.right.take() {
            return Some(right);
        }
        let stop = self.gate.stop.load(Ordering::Acquire);
        if stop && self.gain == 0.0 {
            return None;
        }
        if stop
            || self.gate.quiet.load(Ordering::Acquire)
            || self.gate.suspended.load(Ordering::Acquire)
        {
            approach(&mut self.gain, 0.0, 1.0 / 220.0);
        } else {
            approach(&mut self.gain, 1.0, 1.0 / 4410.0);
        }
        let [l, r] = self.frames.try_pop().unwrap_or_default();
        self.right = Some(r * self.gain);
        Some(l * self.gain)
    }
}

impl Source for Stream {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(2).unwrap()
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recoverable_device_notifications_allow_the_stream_to_continue() {
        for kind in [
            ErrorKind::Xrun,
            ErrorKind::DeviceChanged,
            ErrorKind::RealtimeDenied,
        ] {
            assert!(!interrupted(kind));
        }
        assert!(interrupted(ErrorKind::DeviceNotAvailable));
        assert!(interrupted(ErrorKind::StreamInvalidated));
    }

    #[test]
    fn notification_priority_and_cancellation_reach_the_rodio_mixer() {
        let (mut producer, consumer) = HeapRb::new(16_384).split();
        producer.push_iter(std::iter::repeat_n([0.5, -0.5], 16_384));
        let gate = Arc::new(Gate::default());
        let stream = Stream::new(consumer, gate.clone());
        let (mixer, mut output) = rodio::mixer::mixer(stream.channels(), stream.sample_rate());
        mixer.add(stream);
        assert_eq!(output.nth(9000), Some(0.5));
        gate.quiet.store(true, Ordering::Release);
        assert_eq!(output.nth(600), Some(0.0));
        gate.quiet.store(false, Ordering::Release);
        assert_eq!(output.nth(9000), Some(0.5));
        gate.stop.store(true, Ordering::Release);
        assert!(output.take(500).count() < 500);
    }

    #[test]
    fn stop_during_start_cannot_emit_a_late_sample() {
        let (mut producer, consumer) = HeapRb::new(1).split();
        producer.try_push([0.5, 0.8]).unwrap();
        let gate = Arc::new(Gate::default());
        gate.stop.store(true, Ordering::Release);
        assert_eq!(Stream::new(consumer, gate).next(), None);
    }
}
