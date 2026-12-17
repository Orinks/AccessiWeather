//! The sound card AccessiWeather plays through. App sounds, the weather
//! radio and system speech all open their output here, so choosing a device
//! in Settings > Audio moves all of them together. With no choice, or when
//! the chosen device is unplugged, they follow the system default.

use std::sync::{PoisonError, RwLock};

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::cpal::{Device, DeviceId};
use rodio::{DeviceSinkBuilder, MixerDeviceSink};

/// An output device as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// cpal's stable id (`"wasapi:{...}"` on Windows); what the setting saves.
    pub id: String,
    pub name: String,
}

static PREFERRED: RwLock<Option<String>> = RwLock::new(None);

/// Use the device saved as `id`; `None` (or an empty id) follows the system
/// default. Outputs already open move on their next sound.
pub fn set_preferred_device(id: Option<&str>) {
    let id = id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    let mut preferred = PREFERRED.write().unwrap_or_else(PoisonError::into_inner);
    if *preferred != id {
        tracing::info!(
            "Audio output device: {}",
            id.as_deref().unwrap_or("system default")
        );
        *preferred = id;
    }
}

pub fn preferred_device() -> Option<String> {
    PREFERRED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The output devices present now, in the order the system lists them.
pub fn output_devices() -> Vec<OutputDevice> {
    let Ok(devices) = rodio::cpal::default_host().output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let name = device
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| id.clone());
            Some(OutputDevice { id, name })
        })
        .collect()
}

fn preferred_present() -> Option<Device> {
    let id: DeviceId = preferred_device()?.parse().ok()?;
    rodio::cpal::default_host().device_by_id(&id)
}

/// The device the next output opens on: the chosen one when it is present,
/// otherwise the system default.
pub fn target_device() -> Option<Device> {
    preferred_present().or_else(|| rodio::cpal::default_host().default_output_device())
}

/// The id of [`target_device`]; an open output whose id differs is stale.
pub fn target_device_id() -> Option<String> {
    target_device()?.id().ok().map(|id| id.to_string())
}

/// A sink builder for [`target_device`].
pub fn sink_builder() -> Result<DeviceSinkBuilder, String> {
    let device = target_device().ok_or("no audio output device")?;
    DeviceSinkBuilder::from_device(device).map_err(|e| e.to_string())
}

/// Open [`target_device`], falling back to the system default.
pub fn open_sink() -> Result<MixerDeviceSink, String> {
    sink_builder()
        .and_then(|builder| builder.open_sink_or_fallback().map_err(|e| e.to_string()))
        .or_else(|_| DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_choice_follows_the_system_default() {
        set_preferred_device(Some("  "));
        assert_eq!(preferred_device(), None);
        set_preferred_device(Some("wasapi:missing"));
        assert_eq!(preferred_device().as_deref(), Some("wasapi:missing"));
        // A device that isn't present never blocks playback.
        assert!(preferred_present().is_none());
        set_preferred_device(None);
        assert_eq!(preferred_device(), None);
    }
}
