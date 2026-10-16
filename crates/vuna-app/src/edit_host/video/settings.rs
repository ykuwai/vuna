//! The editor's settings, kept for every video in `video-edit.json` of the config folder: the
//! ffmpeg to use, the microphone and how takes are made, the band's layout, the picture after the
//! end. One typed struct: a key this build does not know is kept as it is, and a value of the
//! wrong type reads as unset (the others stay).

use super::record::DELAY_OFFSET_RANGE;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::{Path, PathBuf};
use vuna_record::DeviceChoice;
use vuna_videoedit::TailMode;

/// The pre-roll when none is set, seconds.
const DEFAULT_PRE_ROLL: f64 = 2.0;

/// A field that reads as unset when its value is not of its type.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

/// The microphone chosen, by its id and (when the id changed) its name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Mic {
    id: String,
    name: String,
}

/// What `video-edit.json` holds. Unset fields are left out of the file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Settings {
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    ffmpeg: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    mic: Option<Mic>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pre_roll: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    hear_video: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    take_replace: Option<bool>,
    /// `"loudest"`: a take is the loudest input channel (else the mean of all of them).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    input_channel: Option<String>,
    /// The user's "Audio delay for recording", milliseconds added to the player's delay.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    audio_delay_ms: Option<f64>,
    /// The divider between the picture and the sound, and the track headers' column, px.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    strip_split: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    head_w: Option<f64>,
    /// What the picture shows after the end of the video (`TailMode::as_str`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    tail: Option<String>,
    /// Keys of a newer vuna, kept as they are.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// A length in px, or `None` for the default (0 or less, not a number).
fn length(px: Option<f64>) -> Option<f64> {
    px.filter(|v| v.is_finite() && *v > 0.0)
}

impl Settings {
    /// The settings in `text` (the defaults when it is not a JSON object).
    pub fn parse(text: &str) -> Settings {
        serde_json::from_str(text).unwrap_or_default()
    }

    fn read(file: &Path) -> Settings {
        std::fs::read_to_string(file)
            .map(|t| Settings::parse(&t))
            .unwrap_or_default()
    }

    /// The settings as they are now (the defaults without a config folder or file).
    pub fn load() -> Settings {
        super::settings_file()
            .map(|f| Settings::read(&f))
            .unwrap_or_default()
    }

    /// Changes the settings in the file, keeping what `change` leaves alone.
    pub fn change(change: impl FnOnce(&mut Settings)) {
        let Some(file) = super::settings_file() else {
            return;
        };
        let mut s = Settings::read(&file);
        change(&mut s);
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = serde_json::to_string(&s).unwrap_or_default();
        if let Err(e) = vuna_edit::replace_file_atomic(&file, text.as_bytes()) {
            tracing::warn!("video editor settings not saved: {e}");
        }
    }

    /// The ffmpeg chosen by the user, if any.
    pub fn ffmpeg(&self) -> Option<PathBuf> {
        let path = self.ffmpeg.as_deref()?.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    pub fn set_ffmpeg(&mut self, path: &str) {
        self.ffmpeg = Some(path.trim().to_string());
    }

    pub fn mic(&self) -> DeviceChoice {
        match &self.mic {
            Some(Mic { id, name }) if !id.is_empty() || !name.is_empty() => DeviceChoice::Saved {
                id: id.clone(),
                name: name.clone(),
            },
            _ => DeviceChoice::Default,
        }
    }

    /// The microphone by its id and name, or `None` for the system's default one.
    pub fn set_mic(&mut self, mic: Option<(String, String)>) {
        self.mic = mic.map(|(id, name)| Mic { id, name });
    }

    /// Seconds of video played before a take, 0 to 10.
    pub fn pre_roll(&self) -> f64 {
        self.pre_roll
            .filter(|p| p.is_finite())
            .map_or(DEFAULT_PRE_ROLL, |p| p.clamp(0.0, 10.0))
    }

    pub fn set_pre_roll(&mut self, secs: f64) {
        self.pre_roll = Some(secs.clamp(0.0, 10.0));
    }

    /// The video's own sound plays during a take.
    pub fn hear_video(&self) -> bool {
        self.hear_video.unwrap_or(true)
    }

    pub fn set_hear_video(&mut self, on: bool) {
        self.hear_video = Some(on);
    }

    /// A take replaces the original sound where it is (else it is layered on top).
    pub fn take_replace(&self) -> bool {
        self.take_replace.unwrap_or(true)
    }

    pub fn set_take_replace(&mut self, on: bool) {
        self.take_replace = Some(on);
    }

    pub fn loudest(&self) -> bool {
        self.input_channel.as_deref() == Some("loudest")
    }

    pub fn set_loudest(&mut self, on: bool) {
        self.input_channel = on.then(|| "loudest".to_string());
    }

    /// Whole milliseconds within [`DELAY_OFFSET_RANGE`], 0 when unset.
    pub fn delay_ms(&self) -> f64 {
        self.audio_delay_ms
            .filter(|d| d.is_finite())
            .map_or(0.0, |d| {
                d.round().clamp(DELAY_OFFSET_RANGE.0, DELAY_OFFSET_RANGE.1)
            })
    }

    pub fn set_delay_ms(&mut self, ms: f64) {
        let ms = ms.round().clamp(DELAY_OFFSET_RANGE.0, DELAY_OFFSET_RANGE.1);
        self.audio_delay_ms = (ms != 0.0).then_some(ms);
    }

    /// The picture's height above the sound, px (0: the default).
    pub fn strip_split(&self) -> f64 {
        length(self.strip_split).unwrap_or(0.0)
    }

    pub fn set_strip_split(&mut self, px: f64) {
        self.strip_split = length(Some(px.round()));
    }

    /// The track headers' width, px (0: the default).
    pub fn head_w(&self) -> f64 {
        length(self.head_w).unwrap_or(0.0)
    }

    pub fn set_head_w(&mut self, px: f64) {
        self.head_w = length(Some(px.round()));
    }

    pub fn tail(&self) -> TailMode {
        self.tail
            .as_deref()
            .map_or(TailMode::Hold, TailMode::from_name)
    }

    pub fn set_tail(&mut self, mode: TailMode) {
        self.tail = Some(mode.as_str().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_back_and_keep_what_they_do_not_know() {
        let s = Settings::parse(
            r#"{"ffmpeg": "/opt/ffmpeg", "mic": {"id": "coreaudio:7", "name": "USB Mic"},
                "pre_roll": 3.5, "hear_video": false, "newer": [1, 2]}"#,
        );
        assert_eq!(s.ffmpeg(), Some(PathBuf::from("/opt/ffmpeg")));
        assert_eq!(
            s.mic(),
            DeviceChoice::Saved {
                id: "coreaudio:7".into(),
                name: "USB Mic".into()
            }
        );
        assert_eq!(s.pre_roll(), 3.5);
        assert!(!s.hear_video());
        // Written again: the same, with the key of a newer vuna still there.
        let again = Settings::parse(&serde_json::to_string(&s).unwrap());
        assert_eq!(again, s);
        assert!(
            serde_json::to_string(&s)
                .unwrap()
                .contains("\"newer\":[1,2]")
        );
    }

    #[test]
    fn unset_or_odd_values_are_the_defaults() {
        // Nothing set: the default microphone, two seconds, the video's sound on, a take
        // replaces the original, no delay, the default layout, the last frame held.
        let none = Settings::parse("{}");
        assert_eq!(none, Settings::default());
        assert_eq!(none.mic(), DeviceChoice::Default);
        assert_eq!(none.pre_roll(), 2.0);
        assert!(none.hear_video() && none.take_replace() && !none.loudest());
        assert_eq!(
            (none.delay_ms(), none.strip_split(), none.head_w()),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(none.tail(), TailMode::Hold);
        assert_eq!(Settings::parse("not json"), Settings::default());
        // Out of range: clamped. Of the wrong type: unset, the other keys still read.
        let odd = Settings::parse(
            r#"{"pre_roll": 99, "mic": {"id": ""}, "take_replace": "no", "audio_delay_ms": -9000,
                "head_w": -4, "tail": "black"}"#,
        );
        assert_eq!(odd.pre_roll(), 10.0);
        assert_eq!(odd.mic(), DeviceChoice::Default);
        assert!(odd.take_replace());
        assert_eq!(odd.delay_ms(), DELAY_OFFSET_RANGE.0);
        assert_eq!(odd.head_w(), 0.0);
        assert_eq!(odd.tail(), TailMode::Black);
        assert_eq!(
            Settings::parse(r#"{"audio_delay_ms": 120.4}"#).delay_ms(),
            120.0
        );
    }

    #[test]
    fn setting_back_to_the_default_leaves_the_key_out() {
        let mut s = Settings::default();
        s.set_delay_ms(120.0);
        s.set_loudest(true);
        s.set_head_w(240.4);
        assert_eq!(
            (s.delay_ms(), s.loudest(), s.head_w()),
            (120.0, true, 240.0)
        );
        s.set_delay_ms(0.0);
        s.set_loudest(false);
        s.set_head_w(0.0);
        s.set_mic(None);
        assert_eq!(serde_json::to_string(&s).unwrap(), "{}");
    }
}
