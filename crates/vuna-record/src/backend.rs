//! The seam between the pure recording logic and an audio system. [`crate::system::SystemAudio`]
//! implements it with cpal; [`crate::fake::FakeBackend`] implements it with threads and
//! synthetic signals for tests.

use crate::error::RecordError;
use crate::rt::{BeepRenderer, InputSink};

/// An input device as the settings list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice {
    /// Stable across runs and reboots where the system allows (cpal's `DeviceId`, host
    /// included); what the settings store.
    pub id: String,
    /// For people, and the fallback when the id changed (some systems renumber devices).
    pub name: String,
    pub is_default: bool,
}

/// Which input to record from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DeviceChoice {
    /// The system's default input at the moment of recording.
    #[default]
    Default,
    /// A device chosen earlier: matched by id, then by name.
    Saved { id: String, name: String },
}

/// The device to use from `devices` for `choice`.
pub fn resolve<'a>(
    devices: &'a [InputDevice],
    choice: &DeviceChoice,
) -> Result<&'a InputDevice, RecordError> {
    if devices.is_empty() {
        return Err(RecordError::NoInputDevice);
    }
    match choice {
        DeviceChoice::Default => Ok(devices.iter().find(|d| d.is_default).unwrap_or(&devices[0])),
        DeviceChoice::Saved { id, name } => devices
            .iter()
            .find(|d| &d.id == id)
            .or_else(|| devices.iter().find(|d| &d.name == name))
            .ok_or_else(|| RecordError::DeviceNotFound(name.clone())),
    }
}

/// The format the input stream runs at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    /// The device's sample type, for diagnostics ("f32", "i16", ...).
    pub sample_format: String,
}

/// A running stream. Dropping it stops the stream; after the drop returns, its callback no
/// longer runs.
pub trait RunningStream: Send {
    /// The first fatal error the stream reported (device unplugged, ...), if any.
    fn error(&self) -> Option<RecordError>;
}

pub struct OpenedInput {
    pub stream: Box<dyn RunningStream>,
    pub device: InputDevice,
    pub format: InputFormat,
}

pub trait AudioBackend {
    fn input_devices(&self) -> Result<Vec<InputDevice>, RecordError>;

    /// Opens and starts the input. The backend calls `sink.prepare` with the stream's format,
    /// then hands every block to `sink.push` from its callback.
    fn open_input(
        &self,
        choice: &DeviceChoice,
        sink: InputSink,
    ) -> Result<OpenedInput, RecordError>;

    /// Opens and starts the default output for the count-in. The backend calls
    /// `renderer.prepare` with the output's rate, then per block `begin_block` with the instant
    /// the block's first frame is heard and `next_sample` for each frame (the same sample on
    /// every channel).
    fn open_output(&self, renderer: BeepRenderer) -> Result<Box<dyn RunningStream>, RecordError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, name: &str, is_default: bool) -> InputDevice {
        InputDevice {
            id: id.into(),
            name: name.into(),
            is_default,
        }
    }

    #[test]
    fn devices_are_found_by_id_then_name() {
        let list = [
            dev("coreaudio:1", "Built-in Microphone", true),
            dev("coreaudio:7", "USB Mic", false),
        ];
        assert_eq!(
            resolve(&list, &DeviceChoice::Default).unwrap().id,
            "coreaudio:1"
        );
        let saved = |id: &str, name: &str| DeviceChoice::Saved {
            id: id.into(),
            name: name.into(),
        };
        assert_eq!(
            resolve(&list, &saved("coreaudio:7", "x")).unwrap().name,
            "USB Mic"
        );
        assert_eq!(
            resolve(&list, &saved("coreaudio:9", "USB Mic")).unwrap().id,
            "coreaudio:7"
        );
        assert!(matches!(
            resolve(&list, &saved("coreaudio:9", "Headset")),
            Err(RecordError::DeviceNotFound(n)) if n == "Headset"
        ));
        assert!(matches!(
            resolve(&[], &DeviceChoice::Default),
            Err(RecordError::NoInputDevice)
        ));
        // No device marked default: the first one.
        let list = [dev("a", "A", false), dev("b", "B", false)];
        assert_eq!(resolve(&list, &DeviceChoice::Default).unwrap().id, "a");
    }
}
