//! The editor's settings, kept for every video in `video-edit.json` of the config folder: the
//! ffmpeg to use, the microphone and how takes are made, the band's layout, the picture after the
//! end, how the last mask and the last overlay were set up. One typed struct: a key this build
//! does not know is kept as it is, and a value of the wrong type reads as unset (the others
//! stay).

use super::record::DELAY_OFFSET_RANGE;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::{Path, PathBuf};
use vuna_record::DeviceChoice;
use vuna_videoedit::TailMode;
use vuna_videoedit::mask::MaskShape;
use vuna_videoedit::overlay::{Fit, Preset, TextSpec};

/// A value that reads as unset when the file holds something else than its type.
#[derive(Clone, Debug, PartialEq)]
struct Lenient<T>(Option<T>);

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Lenient(None)
    }
}

impl<T: Serialize> Serialize for Lenient<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Lenient(
            serde_json::from_value(serde_json::Value::deserialize(d)?).ok(),
        ))
    }
}

/// The microphone chosen, by its id and (when the id changed) its name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Mic {
    id: String,
    name: String,
}

/// The mask last set up, as the next new one starts: its kind (`"mosaic"`, `"blur"`,
/// `"solid"`), shape, the strength of each kind as the slider has it (0 to 1, so it fits a
/// picture of any size), and the colour with its opacity.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct MaskLast {
    pub kind: Option<String>,
    pub shape: Option<MaskShape>,
    pub mosaic: Option<f64>,
    pub blur: Option<f64>,
    pub rgba: Option<[u8; 4]>,
}

/// The overlay last set up, as the next new one starts: how its picture fills its rectangle,
/// its corner radius as the slider has it (0 to 1), its opacity (0 to 1) and the place it was
/// last put (the inspector's preset code, `Preset::from_code`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct OverlayLast {
    pub fit: Option<Fit>,
    pub radius: Option<f64>,
    pub opacity: Option<f64>,
    pub preset: Option<i32>,
}

/// What `video-edit.json` holds. Unset fields are left out of the file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    ffmpeg: Lenient<String>,
    mic: Lenient<Mic>,
    // (`pre_roll`, the run-up a take had as a setting before it was fixed, is now one of the
    // keys kept as they are in `other`: a file that has it still reads.)
    hear_video: Lenient<bool>,
    take_replace: Lenient<bool>,
    /// `"loudest"`: a take is the loudest input channel (else the mean of all of them).
    input_channel: Lenient<String>,
    /// The user's "Audio delay for recording", milliseconds added to the player's delay.
    audio_delay_ms: Lenient<f64>,
    /// The divider between the picture and the sound, and the track headers' column, px.
    strip_split: Lenient<f64>,
    head_w: Lenient<f64>,
    /// The speed a held `.` plays at in the editor.
    hold_speed: Lenient<f64>,
    /// What the picture shows after the end of the video (`TailMode::as_str`).
    tail: Lenient<String>,
    /// The folder an export was last saved to when it was not the original's ("Use the last
    /// folder"), and the one the original was last moved to after an export.
    export_dir: Lenient<String>,
    move_dir: Lenient<String>,
    /// Whether the original is moved after an export: the next export starts the same way.
    move_on: Lenient<bool>,
    /// `false`: the original is moved at once after an export, with no window asking first.
    move_ask: Lenient<bool>,
    /// The export's picture quality (0 as it is, 1 high, 2 standard, 3 small) and the height it is
    /// scaled down to (0: the size it has).
    export_quality: Lenient<u8>,
    export_height: Lenient<u32>,
    /// The original goes to the trash after an export (instead of another folder).
    trash_original: Lenient<bool>,
    /// `false`: the new file is not opened after an export (it is by default).
    open_result: Lenient<bool>,
    /// The mask last set up ([`MaskLast`]).
    mask: Lenient<MaskLast>,
    /// The overlay last set up ([`OverlayLast`]).
    overlay: Lenient<OverlayLast>,
    /// The text last set up (its look; the next new text has other words).
    text: Lenient<TextSpec>,
    /// Keys of a newer vuna, kept as they are.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// A folder kept as text, `None` when empty.
fn folder(text: Option<&str>) -> Option<PathBuf> {
    text.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(PathBuf::from)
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
        let text = s.to_text();
        if let Err(e) = vuna_edit::replace_file_atomic(&file, text.as_bytes()) {
            tracing::warn!("video editor settings not saved: {e}");
        }
    }

    /// The file's text: the unset fields left out (a newer vuna's keys stay, also as null).
    fn to_text(&self) -> String {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let Some(all) = v.as_object_mut() {
            all.retain(|k, v| !v.is_null() || self.other.contains_key(k));
        }
        v.to_string()
    }

    /// The ffmpeg chosen by the user, if any.
    pub fn ffmpeg(&self) -> Option<PathBuf> {
        let path = self.ffmpeg.0.as_deref()?.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    pub fn set_ffmpeg(&mut self, path: &str) {
        self.ffmpeg.0 = Some(path.trim().to_string());
    }

    pub fn mic(&self) -> DeviceChoice {
        match &self.mic.0 {
            Some(Mic { id, name }) if !id.is_empty() || !name.is_empty() => DeviceChoice::Saved {
                id: id.clone(),
                name: name.clone(),
            },
            _ => DeviceChoice::Default,
        }
    }

    /// The microphone by its id and name, or `None` for the system's default one.
    pub fn set_mic(&mut self, mic: Option<(String, String)>) {
        self.mic.0 = mic.map(|(id, name)| Mic { id, name });
    }

    /// The video's own sound plays during a take.
    pub fn hear_video(&self) -> bool {
        self.hear_video.0.unwrap_or(true)
    }

    pub fn set_hear_video(&mut self, on: bool) {
        self.hear_video.0 = Some(on);
    }

    /// A take replaces the original sound where it is (else it is layered on top).
    pub fn take_replace(&self) -> bool {
        self.take_replace.0.unwrap_or(true)
    }

    pub fn set_take_replace(&mut self, on: bool) {
        self.take_replace.0 = Some(on);
    }

    pub fn loudest(&self) -> bool {
        self.input_channel.0.as_deref() == Some("loudest")
    }

    pub fn set_loudest(&mut self, on: bool) {
        self.input_channel.0 = on.then(|| "loudest".to_string());
    }

    /// Whole milliseconds within [`DELAY_OFFSET_RANGE`], 0 when unset.
    pub fn delay_ms(&self) -> f64 {
        self.audio_delay_ms
            .0
            .filter(|d| d.is_finite())
            .map_or(0.0, |d| {
                d.round().clamp(DELAY_OFFSET_RANGE.0, DELAY_OFFSET_RANGE.1)
            })
    }

    pub fn set_delay_ms(&mut self, ms: f64) {
        let ms = ms.round().clamp(DELAY_OFFSET_RANGE.0, DELAY_OFFSET_RANGE.1);
        self.audio_delay_ms.0 = (ms != 0.0).then_some(ms);
    }

    /// The speed a held `.` plays at (one of `hold::HOLD_SPEEDS`; 1 when unset).
    pub fn hold_speed(&self) -> f64 {
        self.hold_speed
            .0
            .filter(|s| s.is_finite() && (0.1..=4.0).contains(s))
            .unwrap_or(super::hold::HOLD_DEFAULT)
    }

    pub fn set_hold_speed(&mut self, speed: f64) {
        self.hold_speed.0 = (speed != super::hold::HOLD_DEFAULT).then_some(speed);
    }

    /// The picture's height above the sound, px (0: the default).
    pub fn strip_split(&self) -> f64 {
        length(self.strip_split.0).unwrap_or(0.0)
    }

    pub fn set_strip_split(&mut self, px: f64) {
        self.strip_split.0 = length(Some(px.round()));
    }

    /// The track headers' width, px (0: the default).
    pub fn head_w(&self) -> f64 {
        length(self.head_w.0).unwrap_or(0.0)
    }

    pub fn set_head_w(&mut self, px: f64) {
        self.head_w.0 = length(Some(px.round()));
    }

    pub fn tail(&self) -> TailMode {
        self.tail
            .0
            .as_deref()
            .map_or(TailMode::Hold, TailMode::from_name)
    }

    pub fn set_tail(&mut self, mode: TailMode) {
        self.tail.0 = Some(mode.as_str().to_string());
    }

    /// The mask last set up (the defaults when none was).
    pub fn mask_last(&self) -> MaskLast {
        let mut m = self.mask.0.clone().unwrap_or_default();
        let unit = |v: Option<f64>| v.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
        m.mosaic = unit(m.mosaic);
        m.blur = unit(m.blur);
        m
    }

    pub fn set_mask_last(&mut self, m: MaskLast) {
        self.mask.0 = Some(m);
    }

    /// The overlay last set up (the defaults when none was): the values kept within their
    /// ranges, a place this build does not have left out.
    pub fn overlay_last(&self) -> OverlayLast {
        let mut o = self.overlay.0.clone().unwrap_or_default();
        let unit = |v: Option<f64>| v.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
        o.radius = unit(o.radius);
        o.opacity = unit(o.opacity);
        o.preset = o.preset.filter(|&p| Preset::from_code(p).is_some());
        o
    }

    pub fn set_overlay_last(&mut self, o: OverlayLast) {
        self.overlay.0 = Some(o);
    }

    /// The look of the text last set up, if one was (its words are left empty).
    pub fn text_last(&self) -> Option<TextSpec> {
        let mut t = self.text.0.clone()?;
        t.normalise();
        t.text.clear();
        Some(t)
    }

    pub fn set_text_last(&mut self, mut t: TextSpec) {
        t.text.clear();
        self.text.0 = Some(t);
    }

    /// The last folder an export went to (other than the original's), if any.
    pub fn export_dir(&self) -> Option<PathBuf> {
        folder(self.export_dir.0.as_deref())
    }

    pub fn set_export_dir(&mut self, dir: &Path) {
        self.export_dir.0 = Some(dir.to_string_lossy().into_owned());
    }

    /// The last folder the original was moved to after an export, if any.
    pub fn move_dir(&self) -> Option<PathBuf> {
        folder(self.move_dir.0.as_deref())
    }

    pub fn set_move_dir(&mut self, dir: &Path) {
        self.move_dir.0 = Some(dir.to_string_lossy().into_owned());
    }

    /// Whether the last export moved the original afterwards (off when never chosen).
    pub fn move_on(&self) -> bool {
        self.move_on.0.unwrap_or(false)
    }

    /// Whether the move of the original is asked about first (yes when unset).
    pub fn export_quality(&self) -> u8 {
        self.export_quality.0.filter(|q| *q <= 3).unwrap_or(0)
    }

    pub fn export_height(&self) -> u32 {
        self.export_height
            .0
            .filter(|h| (2..=8640).contains(h))
            .unwrap_or(0)
    }

    pub fn set_export_look(&mut self, quality: u8, height: u32) {
        self.export_quality.0 = (quality != 0).then_some(quality.min(3));
        self.export_height.0 = (height != 0).then_some(height);
    }

    pub fn move_ask(&self) -> bool {
        self.move_ask.0.unwrap_or(true)
    }

    pub fn set_move_ask(&mut self, ask: bool) {
        self.move_ask.0 = (!ask).then_some(false);
    }

    /// Whether the original goes to the trash after an export.
    pub fn trash_original(&self) -> bool {
        self.trash_original.0.unwrap_or(false)
    }

    pub fn set_trash_original(&mut self, on: bool) {
        self.trash_original.0 = on.then_some(true);
        if on {
            self.move_on.0 = Some(false);
        }
    }

    /// Whether the new file is opened after an export (yes when unset).
    pub fn open_result(&self) -> bool {
        self.open_result.0.unwrap_or(true)
    }

    pub fn set_open_result(&mut self, on: bool) {
        self.open_result.0 = (!on).then_some(false);
    }

    pub fn set_move_on(&mut self, on: bool) {
        if on {
            self.trash_original.0 = None;
        }
        self.move_on.0 = Some(on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_back_and_keep_what_they_do_not_know() {
        let s = Settings::parse(
            r#"{"ffmpeg": "/opt/ffmpeg", "mic": {"id": "coreaudio:7", "name": "USB Mic"},
                "pre_roll": 3.5, "hear_video": false, "newer": [1, 2], "newest": null}"#,
        );
        assert_eq!(s.ffmpeg(), Some(PathBuf::from("/opt/ffmpeg")));
        assert_eq!(
            s.mic(),
            DeviceChoice::Saved {
                id: "coreaudio:7".into(),
                name: "USB Mic".into()
            }
        );
        assert!(!s.hear_video());
        // The run-up that used to be a setting is kept as it is, harmlessly.
        assert!(s.to_text().contains("\"pre_roll\":3.5"));
        // Written again: the same, with the key of a newer vuna still there.
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert!(s.to_text().contains("\"newer\":[1,2]"));
        assert!(s.to_text().contains("\"newest\":null"));
    }

    #[test]
    fn unset_or_odd_values_are_the_defaults() {
        // Nothing set: the default microphone, the video's sound on, a take
        // replaces the original, no delay, the default layout, the last frame held.
        let none = Settings::parse("{}");
        assert_eq!(none, Settings::default());
        assert_eq!(none.mic(), DeviceChoice::Default);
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
    fn the_last_mask_is_remembered() {
        let mut s = Settings::default();
        assert_eq!(s.mask_last(), MaskLast::default());
        s.set_mask_last(MaskLast {
            kind: Some("blur".into()),
            shape: Some(MaskShape::Ellipse),
            mosaic: Some(0.3),
            blur: Some(7.0),
            rgba: Some([1, 2, 3, 200]),
        });
        let back = Settings::parse(&s.to_text()).mask_last();
        assert_eq!(back.kind.as_deref(), Some("blur"));
        assert_eq!(back.shape, Some(MaskShape::Ellipse));
        assert_eq!(
            (back.mosaic, back.blur),
            (Some(0.3), Some(1.0)),
            "kept within 0 to 1"
        );
        assert_eq!(back.rgba, Some([1, 2, 3, 200]));
        // Of the wrong type: unset, the rest still read.
        let odd = Settings::parse(r#"{"mask": {"kind": 3, "shape": "rounded"}}"#);
        assert_eq!(odd.mask_last(), MaskLast::default());
    }

    #[test]
    fn the_last_overlay_is_remembered() {
        let mut s = Settings::default();
        assert_eq!(s.overlay_last(), OverlayLast::default());
        s.set_overlay_last(OverlayLast {
            fit: Some(Fit::Cover),
            radius: Some(0.4),
            opacity: Some(3.0),
            preset: Some(6),
        });
        let back = Settings::parse(&s.to_text()).overlay_last();
        assert_eq!(back.fit, Some(Fit::Cover));
        assert_eq!(
            (back.radius, back.opacity),
            (Some(0.4), Some(1.0)),
            "kept within 0 to 1"
        );
        assert_eq!(back.preset, Some(6));
        // A place this build does not have, or a field of the wrong type: left out or unset.
        let odd = Settings::parse(r#"{"overlay": {"preset": 42, "fit": "zoom"}}"#);
        assert_eq!(odd.overlay_last().preset, None);
        assert_eq!(odd.overlay_last().fit, Some(Fit::Contain));
        let wrong = Settings::parse(r#"{"overlay": {"opacity": "half"}}"#);
        assert_eq!(wrong.overlay_last(), OverlayLast::default());
    }

    #[test]
    fn the_trash_and_the_folder_are_each_others_choice_and_the_new_file_opens_by_default() {
        let mut s = Settings::default();
        assert!(!s.trash_original() && s.open_result() && s.move_ask());
        s.set_move_on(true);
        s.set_trash_original(true);
        assert!(s.trash_original() && !s.move_on());
        s.set_move_on(true);
        assert!(s.move_on() && !s.trash_original());
        s.set_open_result(false);
        s.set_move_ask(false);
        let back = Settings::parse(&s.to_text());
        assert!(!back.open_result() && !back.move_ask());
        // Unset again, they are not written at all.
        let mut s = back;
        s.set_open_result(true);
        s.set_move_ask(true);
        assert!(!s.to_text().contains("open_result") && !s.to_text().contains("move_ask"));
    }

    #[test]
    fn the_export_folders_are_remembered() {
        let mut s = Settings::default();
        assert_eq!((s.export_dir(), s.move_dir()), (None, None));
        s.set_export_dir(Path::new("/media/out"));
        s.set_move_dir(Path::new("/media/done"));
        assert!(!s.move_on());
        s.set_move_on(true);
        let back = Settings::parse(&s.to_text());
        assert_eq!(back.export_dir(), Some(PathBuf::from("/media/out")));
        assert_eq!(back.move_dir(), Some(PathBuf::from("/media/done")));
        assert!(back.move_on());
        assert!(!Settings::parse(r#"{"move_on": "yes"}"#).move_on());
        assert_eq!(
            Settings::parse(r#"{"export_dir": "  ", "move_dir": 3}"#).export_dir(),
            None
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
        assert_eq!(s.to_text(), "{}");
    }
}
