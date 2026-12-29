//! Screen reader announcements through prism, like the Python app's
//! `ScreenReaderAnnouncer`: the best backend is acquired once, used only when
//! it reports `IS_SUPPORTED_AT_RUNTIME`, and speech follows the caller's
//! interruption preference. Everything runs on the UI thread.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};

use aw_core::scheduled_reading::{ScheduledSpeech, ScheduledSpeechOutput, ScheduledVoice};
use prismer::{Backend, BackendId, Features, Prism, Voice};

thread_local! {
    static BACKEND: RefCell<Option<Backend<'static>>> = const { RefCell::new(None) };
    static PRISM: Cell<Option<&'static Prism>> = const { Cell::new(None) };
    /// The system voice, used for scheduled readings when no screen reader runs.
    static VOICE: RefCell<Option<Backend<'static>>> = const { RefCell::new(None) };
    static READING_VOICE: RefCell<ReadingVoiceSlot> =
        const { RefCell::new(ReadingVoiceSlot::Ready(None)) };
}

#[cfg(windows)]
pub(crate) const SYSTEM_READING_LABEL: &str = "SAPI5";
#[cfg(not(windows))]
pub(crate) const SYSTEM_READING_LABEL: &str = "System speech";

#[cfg(windows)]
const READING_BACKEND: BackendId = BackendId::SAPI;
#[cfg(target_os = "macos")]
const READING_BACKEND: BackendId = BackendId::AV_SPEECH;
#[cfg(not(any(windows, target_os = "macos")))]
const READING_BACKEND: BackendId = BackendId::SPEECH_DISPATCHER;

/// Speech queue for announcements and the fallback system voice; each
/// [`SystemReadingVoice`] gets its own so stopping one leaves the others.
const SHARED_SPEECH: u64 = 0;
static NEXT_SPEECH: AtomicU64 = AtomicU64::new(SHARED_SPEECH + 1);

/// System text-to-speech engines, best first, for when no screen reader runs.
#[cfg(windows)]
const SYSTEM_VOICES: [&str; 2] = ["OneCore", "SAPI"];
#[cfg(target_os = "macos")]
const SYSTEM_VOICES: [&str; 1] = ["AVSpeech"];
#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM_VOICES: [&str; 1] = ["SpeechDispatcher"];

/// What prism calls those engines' backends once created.
#[cfg(windows)]
const SYSTEM_VOICE_NAMES: [&str; 2] = ["OneCore", "SAPI"];
#[cfg(target_os = "macos")]
const SYSTEM_VOICE_NAMES: [&str; 1] = ["AVSpeech"];
#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM_VOICE_NAMES: [&str; 1] = ["Speech Dispatcher"];

fn prism() -> Option<&'static Prism> {
    if let Some(prism) = PRISM.with(Cell::get) {
        return Some(prism);
    }
    // The context lives for the whole process, as it does in the Python app.
    let prism: &'static Prism = match Prism::new() {
        Ok(p) => Box::leak(Box::new(p)),
        Err(e) => {
            tracing::debug!("prism not available; announcer will be a no-op: {e}");
            return None;
        }
    };
    PRISM.with(|p| p.set(Some(prism)));
    Some(prism)
}

/// Acquire the best screen reader backend for this (UI) thread.
pub fn init() {
    let Some(prism) = prism() else { return };
    let backend = match prism.acquire_best() {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("Failed to acquire screen reader backend: {e}");
            return;
        }
    };
    if !is_running(&backend) {
        tracing::debug!(
            "Screen reader backend found ({}) but not running at runtime",
            backend.name()
        );
        return;
    }
    let name = backend.name();
    if BACKEND
        .with(|b| b.borrow().as_ref().map(Backend::name))
        .as_ref()
        != Some(&name)
    {
        tracing::info!("Screen reader backend active: {name}");
    }
    BACKEND.with(|b| *b.borrow_mut() = Some(backend));
}

fn is_running(backend: &Backend) -> bool {
    backend
        .features()
        .contains(Features::IS_SUPPORTED_AT_RUNTIME)
}

/// Look for a screen reader again when none was found, the one found has
/// stopped, or only a system voice was: VoiceOver can't be acquired before
/// the first window opens, and screen readers start and stop while the app
/// runs.
fn refresh() {
    let (found, stopped) = BACKEND.with(|b| match b.borrow().as_ref() {
        None => (false, false),
        Some(backend) if !is_running(backend) => (false, true),
        Some(backend) => (
            !SYSTEM_VOICE_NAMES.contains(&backend.name().as_str()),
            false,
        ),
    });
    if found {
        return;
    }
    if stopped {
        BACKEND.with(|b| b.borrow_mut().take());
    }
    init();
}

/// Speak `text` through the screen reader. No-op when none is available.
pub fn announce(text: &str) {
    announce_with_interrupt(text, false);
}

/// Speak `text` through the screen reader, interrupting queued speech.
#[cfg(target_os = "macos")]
pub fn announce_interrupt(text: &str) {
    announce_with_interrupt(text, true);
}

fn announce_with_interrupt(text: &str, interrupt: bool) {
    if text.trim().is_empty() {
        return;
    }
    refresh();
    BACKEND.with(|b| {
        if let Some(backend) = b.borrow().as_ref() {
            if let Err(e) = speak(backend, SHARED_SPEECH, text, interrupt) {
                tracing::warn!("Failed to announce text: {e}");
            }
        }
    });
}

/// Speak through `backend`. On Windows a speech engine (SAPI5, OneCore)
/// renders to memory and plays through the app's audio output, so speech
/// uses the same device as app sounds (Settings > Audio > Output device);
/// prism's own player only ever uses the system default device.
#[cfg_attr(not(windows), allow(unused_variables))]
fn speak(backend: &Backend, queue: u64, text: &str, interrupt: bool) -> prismer::Result<()> {
    // External screen readers do not report speech completion to the mixer.
    let words = text.split_whitespace().count() as u64;
    aw_audio::soundscape::quiet_for(std::time::Duration::from_millis(400 + 350 * words));
    #[cfg(windows)]
    if backend.supports(Features::IS_SPEECH_ENGINE) && backend.supports(Features::SPEAK_TO_MEMORY) {
        match render(backend, text) {
            Ok(None) => return Ok(()),
            Ok(Some((samples, channels, rate))) => {
                if aw_audio::player().play_speech(queue, samples, channels, rate, interrupt) {
                    return Ok(());
                }
                tracing::debug!("App audio output unavailable; speaking through prism");
            }
            Err(e) => tracing::debug!("Speech rendering failed ({e}); speaking through prism"),
        }
    }
    backend.speak(text, interrupt)
}

/// Interleaved samples with their channel count and sample rate, or `None`
/// when the engine produced no audio.
#[cfg(windows)]
fn render(backend: &Backend, text: &str) -> prismer::Result<Option<(Vec<f32>, u16, u32)>> {
    let mut samples = Vec::new();
    let mut format = None;
    backend.speak_to_memory(text, |chunk, channels, rate| {
        samples.extend_from_slice(chunk);
        format.get_or_insert((channels, rate));
    })?;
    Ok(format.and_then(|(channels, rate)| {
        let channels = u16::try_from(channels).ok()?;
        let rate = u32::try_from(rate).ok()?;
        (!samples.is_empty()).then_some((samples, channels, rate))
    }))
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn stop(backend: &Backend, queue: u64) {
    let _ = backend.stop();
    #[cfg(windows)]
    aw_audio::player().stop_speech(queue);
}

fn system_voice(prism: &'static Prism) -> Option<Backend<'static>> {
    SYSTEM_VOICES.iter().find_map(|name| {
        let id = prism.backend_id_by_name(name).ok()?;
        let backend = prism.create(id).ok()?;
        match backend.initialize() {
            Ok(()) => {
                tracing::info!("System voice for scheduled readings: {name}");
                Some(backend)
            }
            Err(e) => {
                tracing::debug!("System voice {name} unavailable: {e}");
                None
            }
        }
    })
}

pub(crate) struct SystemReadingVoice {
    backend: Backend<'static>,
    queue: u64,
    voices: Vec<Voice>,
    selected_voice: Option<usize>,
}

impl SystemReadingVoice {
    pub(crate) fn new() -> Option<Self> {
        Self::try_new()
            .inspect_err(|e| tracing::debug!("{SYSTEM_READING_LABEL} unavailable: {e}"))
            .ok()
    }

    fn try_new() -> prismer::Result<Self> {
        let backend = prism()
            .ok_or(prismer::Error::BackendNotAvailable)?
            .create(READING_BACKEND)?;
        backend.initialize()?;
        let voices = backend.voices().unwrap_or_default();
        Ok(Self {
            backend,
            queue: NEXT_SPEECH.fetch_add(1, Ordering::Relaxed),
            voices,
            selected_voice: None,
        })
    }

    pub(crate) fn voice_choices(&self) -> impl Iterator<Item = ScheduledVoice> + '_ {
        self.voices.iter().map(|voice| ScheduledVoice {
            name: voice.name.clone(),
            language: voice.language.clone(),
        })
    }

    pub(crate) fn speak(
        &mut self,
        text: &str,
        settings: &ScheduledSpeech,
        interrupt: bool,
    ) -> prismer::Result<()> {
        let selected = voice_id(&self.voices, settings.voice.as_ref());
        match voice_update(self.selected_voice, selected) {
            VoiceUpdate::Keep => {}
            VoiceUpdate::Select(id) => {
                self.backend.set_voice(id)?;
                self.selected_voice = Some(id);
            }
            VoiceUpdate::ResetBackend => {
                let queue = self.queue;
                *self = Self::try_new()?;
                self.queue = queue;
            }
        }
        self.backend
            .set_rate(settings.rate.clamp(0, 100) as f32 / 100.0)?;
        self.backend
            .set_pitch(settings.pitch.clamp(0, 100) as f32 / 100.0)?;
        speak(&self.backend, self.queue, text, interrupt)
    }

    pub(crate) fn stop(&self) {
        stop(&self.backend, self.queue);
    }
}

fn voice_id(voices: &[Voice], choice: Option<&ScheduledVoice>) -> Option<usize> {
    let choice = choice?;
    voices
        .iter()
        .find(|voice| voice.name == choice.name && voice.language == choice.language)
        .map(|voice| voice.id)
}

#[derive(Debug, PartialEq, Eq)]
enum VoiceUpdate {
    Keep,
    Select(usize),
    ResetBackend,
}

fn voice_update(current: Option<usize>, selected: Option<usize>) -> VoiceUpdate {
    match selected {
        _ if current == selected => VoiceUpdate::Keep,
        Some(id) => VoiceUpdate::Select(id),
        None => VoiceUpdate::ResetBackend,
    }
}

enum ReadingVoiceSlot {
    Ready(Option<SystemReadingVoice>),
    InUse,
}

fn with_reading_voice<T>(
    slot: &RefCell<ReadingVoiceSlot>,
    speak: impl FnOnce(&mut Option<SystemReadingVoice>) -> T,
) -> Option<T> {
    let mut voice = {
        let mut slot = slot.try_borrow_mut().ok()?;
        match std::mem::replace(&mut *slot, ReadingVoiceSlot::InUse) {
            ReadingVoiceSlot::Ready(voice) => voice,
            ReadingVoiceSlot::InUse => return None,
        }
    };
    let spoken = speak(&mut voice);
    *slot.try_borrow_mut().ok()? = ReadingVoiceSlot::Ready(voice);
    Some(spoken)
}

/// Read using the saved scheduled-reading output. Only Automatic falls back.
pub(crate) fn speak_aloud(text: &str, settings: &ScheduledSpeech) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if settings.output == ScheduledSpeechOutput::System {
        let result = READING_VOICE.with(|slot| {
            with_reading_voice(slot, |voice| {
                if voice.is_none() {
                    *voice = SystemReadingVoice::new();
                }
                voice.as_mut().is_some_and(|voice| {
                    voice
                        .speak(text, settings, false)
                        .inspect_err(|e| {
                            tracing::warn!("{SYSTEM_READING_LABEL} failed to read aloud: {e}");
                        })
                        .is_ok()
                })
            })
        });
        if result.is_none() {
            tracing::debug!("Skipping reentrant scheduled system speech");
        }
        return result.unwrap_or(false);
    }
    refresh();
    let spoken = BACKEND.with(|b| {
        b.borrow().as_ref().is_some_and(|backend| {
            (settings.output == ScheduledSpeechOutput::Automatic
                || backend.supports(Features::IS_SCREEN_READER))
                && speak(backend, SHARED_SPEECH, text, false).is_ok()
        })
    });
    if spoken || settings.output == ScheduledSpeechOutput::ScreenReader {
        return spoken;
    }
    let Some(prism) = prism() else { return false };
    VOICE.with(|v| {
        let mut voice = v.borrow_mut();
        if voice.is_none() {
            *voice = system_voice(prism);
        }
        match voice
            .as_ref()
            .map(|backend| speak(backend, SHARED_SPEECH, text, false))
        {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                tracing::warn!("System voice failed to speak: {e}");
                false
            }
            None => {
                tracing::warn!("No screen reader or system voice available to read aloud");
                false
            }
        }
    })
}

/// Release the backends before the UI thread winds down.
pub fn shutdown() {
    BACKEND.with(|b| b.borrow_mut().take());
    VOICE.with(|v| v.borrow_mut().take());
    READING_VOICE.with(|v| drop(v.replace(ReadingVoiceSlot::Ready(None))));
}

#[cfg(test)]
#[test]
fn reentrant_reading_never_borrows_or_builds_a_second_voice() {
    let slot = RefCell::new(ReadingVoiceSlot::Ready(None));
    let borrowed = slot.borrow_mut();
    assert_eq!(with_reading_voice(&slot, |_| true), None);
    drop(borrowed);

    assert_eq!(
        with_reading_voice(&slot, |_| {
            assert!(slot.try_borrow_mut().is_ok());
            assert_eq!(with_reading_voice(&slot, |_| true), None);
            true
        }),
        Some(true)
    );
    assert_eq!(with_reading_voice(&slot, |_| true), Some(true));
}

#[cfg(test)]
#[test]
fn returning_to_system_default_resets_even_after_selecting_voice_zero() {
    assert_eq!(voice_update(None, None), VoiceUpdate::Keep);
    assert_eq!(voice_update(None, Some(0)), VoiceUpdate::Select(0));
    assert_eq!(voice_update(Some(0), Some(0)), VoiceUpdate::Keep);
    assert_eq!(voice_update(Some(0), None), VoiceUpdate::ResetBackend);
}

#[cfg(test)]
#[test]
fn scheduled_voice_selection_uses_name_and_language_not_index() {
    let voices = [
        Voice {
            id: 4,
            name: "Sample".into(),
            language: Some("en-GB".into()),
        },
        Voice {
            id: 7,
            name: "Sample".into(),
            language: Some("en-US".into()),
        },
    ];
    let mut selected = ScheduledVoice {
        name: "Sample".into(),
        language: Some("en-US".into()),
    };
    assert_eq!(voice_id(&voices, Some(&selected)), Some(7));
    selected.name = "Uninstalled".into();
    assert_eq!(voice_id(&voices, Some(&selected)), None);
    assert_eq!(voice_id(&voices, None), None);
}

// prism's macOS backends (AVSpeech, VoiceOver) marshal onto the main thread
// unless they are already on it. The app calls them from the main thread;
// cargo runs tests on worker threads while the main thread just waits, so
// on macOS these would deadlock.
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    /// Every backend must initialise or fail cleanly, including those whose
    /// DLLs are absent (prism's delay-load hook substitutes stubs).
    #[test]
    fn every_backend_initialises_or_fails_cleanly() {
        let prism = prismer::Prism::new().unwrap();
        for id in prism.backend_ids() {
            if let Ok(backend) = prism.create(id) {
                let _ = backend.initialize();
            }
        }
    }

    #[test]
    fn init_and_shutdown_never_panic() {
        super::init();
        super::shutdown();
    }
}
