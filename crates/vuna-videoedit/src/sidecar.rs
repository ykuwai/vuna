//! The edit of one video, remembered in a small file next to it: `<video file name>.vuna-edit.json`.
//!
//! The file holds the edit list's segments, the state of the work (editing, exported, archived)
//! and when it last changed. The video itself is never modified. It is a plain JSON object with a
//! `version`; a reader ignores fields it does not know and a writer keeps them (`extra`), so a
//! newer vuna's fields survive being saved by an older one. The file is replaced atomically, and
//! its name is not a media file name, so folder listings do not show it.

use crate::audio::AudioTimeline;
use crate::edl::{EditList, Segment};
use crate::tail::TailMode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What is appended to the video's file name.
pub const SUFFIX: &str = ".vuna-edit.json";

/// The format this build writes. A file with a larger number is still read, field by field.
/// 2 added `audio` (an older build keeps it as an unknown field); 3 added its `tracks` (a
/// clip's `track`, the original's `solo`). A version 2 file's clips are read onto a first track.
pub const VERSION: u32 = 3;

/// Where the work on a video stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditState {
    /// The cut was exported.
    Exported,
    /// Put away by the user: kept, but out of the way.
    Archived,
    /// Being worked on (also what a state this build does not know reads as).
    #[default]
    #[serde(other)]
    Editing,
}

/// The file's content (written and read as `RawSidecar`: a reader ignores fields it does not
/// know and a writer keeps them, a missing `version` is 1, `audio`, `tail` and `exported` are
/// left out when they are not there).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawSidecar", into = "RawSidecar")]
pub struct Sidecar {
    pub version: u32,
    pub state: EditState,
    /// Unix seconds of the last change.
    pub modified: u64,
    /// The length of the video the segments cover, seconds.
    pub duration: f64,
    pub segments: Vec<Segment>,
    /// The file the last export made, when there was one.
    pub exported: Option<String>,
    /// The sound: the original's mute and gain and the clips on the timeline. Absent when the
    /// sound is untouched.
    pub audio: Option<AudioTimeline>,
    /// What the picture shows after the end of the video while a clip runs on (`"hold"`, the
    /// default, or `"black"`). Absent in files from before it existed.
    pub tail: Option<TailMode>,
    /// Fields written by a newer vuna, kept as they are.
    pub extra: Map<String, Value>,
    /// Fields of single segments written by a newer vuna, by the segment's `(start, end)`: put
    /// back on a segment with the same ends when the file is written again.
    pub segment_extra: Vec<SegmentExtra>,
}

/// The fields a newer vuna wrote on one segment.
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentExtra {
    pub start: f64,
    pub end: f64,
    pub extra: Map<String, Value>,
}

/// One segment as the file has it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RawSegment {
    #[serde(flatten)]
    seg: Segment,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// The file as written: [`Sidecar`] with its segments' own unknown fields in place.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RawSidecar {
    #[serde(default = "first_version")]
    version: u32,
    #[serde(default)]
    state: EditState,
    #[serde(default)]
    modified: u64,
    duration: f64,
    segments: Vec<RawSegment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exported: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio: Option<AudioTimeline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tail: Option<TailMode>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl From<RawSidecar> for Sidecar {
    fn from(r: RawSidecar) -> Sidecar {
        let segment_extra = r
            .segments
            .iter()
            .filter(|s| !s.extra.is_empty())
            .map(|s| SegmentExtra {
                start: s.seg.start,
                end: s.seg.end,
                extra: s.extra.clone(),
            })
            .collect();
        Sidecar {
            version: r.version,
            state: r.state,
            modified: r.modified,
            duration: r.duration,
            segments: r.segments.into_iter().map(|s| s.seg).collect(),
            exported: r.exported,
            audio: r.audio,
            tail: r.tail,
            extra: r.extra,
            segment_extra,
        }
    }
}

impl From<Sidecar> for RawSidecar {
    fn from(s: Sidecar) -> RawSidecar {
        let same = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let segments = s
            .segments
            .iter()
            .map(|seg| RawSegment {
                seg: *seg,
                extra: s
                    .segment_extra
                    .iter()
                    .find(|x| same(x.start, seg.start) && same(x.end, seg.end))
                    .map(|x| x.extra.clone())
                    .unwrap_or_default(),
            })
            .collect();
        RawSidecar {
            version: s.version,
            state: s.state,
            modified: s.modified,
            duration: s.duration,
            segments,
            exported: s.exported,
            audio: s.audio,
            tail: s.tail,
            extra: s.extra,
        }
    }
}

fn first_version() -> u32 {
    1
}

// ---- blocks of items (masks, overlays): `{"version": 1, "items": [...]}` under a key ----

/// The items of the block under `key` in a sidecar's fields (none when there is no such block).
pub(crate) fn block_items<'a>(extra: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    extra
        .get(key)
        .and_then(|b| b.get("items"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Writes `items` as the block under `key`, followed by the items there that this build cannot
/// use (`unknown`, kept as they are), keeping the block's other fields and a newer version. No
/// items and nothing kept removes the key; a value under it that is no block is left alone when
/// there is nothing to write.
pub(crate) fn write_block(
    extra: &mut Map<String, Value>,
    key: &str,
    version: u32,
    mut items: Vec<Value>,
    unknown: impl Fn(&Value) -> bool,
) {
    let mut block = match extra.get(key) {
        Some(Value::Object(m)) => m.clone(),
        Some(_) if items.is_empty() => return,
        _ => Map::new(),
    };
    let kept: Vec<Value> = block_items(extra, key)
        .iter()
        .filter(|v| unknown(v))
        .cloned()
        .collect();
    if items.is_empty() && kept.is_empty() {
        extra.remove(key);
        return;
    }
    items.extend(kept);
    let version = block
        .get("version")
        .and_then(Value::as_u64)
        .map_or(version, |v| (v as u32).max(version));
    block.insert("version".into(), Value::from(version));
    block.insert("items".into(), Value::Array(items));
    extra.insert(key.into(), Value::Object(block));
}

fn audio_of(edl: &EditList) -> Option<AudioTimeline> {
    edl.audio().has_content().then(|| edl.audio().clone())
}

/// The blocks of the videos over the picture and of the masks, written into `extra`.
fn write_layers(extra: &mut Map<String, Value>, edl: &EditList) {
    crate::overlay::write(extra, edl.overlays());
    crate::mask::write(extra, edl.masks());
    crate::speed::write(extra, edl.speeds());
    // How long the last picture is held; left out when it is not.
    if edl.hold() > 0.0 {
        extra.insert(HOLD_KEY.to_string(), Value::from(edl.hold()));
    } else {
        extra.remove(HOLD_KEY);
    }
    match edl.transition() {
        Some(t) => {
            extra.insert(
                TRANSITION_KEY.to_string(),
                serde_json::to_value(t).unwrap_or(Value::Null),
            );
        }
        None => {
            extra.remove(TRANSITION_KEY);
        }
    }
}

/// The sidecar's key for what is made at the joins of kept parts.
const TRANSITION_KEY: &str = "transition";

/// The transition under [`TRANSITION_KEY`], its length put within range (`None` when there is
/// none or it cannot be read).
fn read_transition(extra: &Map<String, Value>) -> Option<crate::transition::Transition> {
    let t: crate::transition::Transition =
        serde_json::from_value(extra.get(TRANSITION_KEY)?.clone()).ok()?;
    Some(crate::transition::Transition::new(t.kind, t.secs))
}

/// The sidecar's key for how long the last picture is held after the end of the video, seconds.
const HOLD_KEY: &str = "hold";

/// The hold under [`HOLD_KEY`] (0 when there is none or it is no number).
fn read_hold(extra: &Map<String, Value>) -> f64 {
    crate::edl::clean_hold(extra.get(HOLD_KEY).and_then(Value::as_f64).unwrap_or(0.0))
}

/// The folder of `video`'s own files (recorded takes): `.<video file name>.vuna-edit` next to
/// it. Hidden (a leading dot), so folder pages and the sidebar never list it.
///
/// A video whose name is too long for that (see [`MAX_NAME`]) gets a shorter one: the start of
/// its name and a hash of all of it.
/// A folder under the plain name that is already there (made by an earlier build) is used.
pub fn files_dir(video: &Path) -> PathBuf {
    let mut plain = std::ffi::OsString::from(".");
    plain.push(video.file_name().unwrap_or_default());
    plain.push(".vuna-edit");
    let plain = video.with_file_name(plain);
    let mut name = std::ffi::OsString::from(".");
    name.push(fitted_name(video, ".vuna-edit".len() + 1));
    name.push(".vuna-edit");
    let fitted = video.with_file_name(name);
    if fitted != plain && plain.symlink_metadata().is_ok() {
        return plain;
    }
    fitted
}

/// The longest file name (bytes) made here, with room left for a temporary name made from it
/// (`.<name>.vuna-tmp-<pid>-<n>`, about 30 bytes more); most file systems allow 255.
pub const MAX_NAME: usize = 200;

/// The video's file name, or, when it and `extra` bytes more would be longer than [`MAX_NAME`],
/// its first bytes (whole characters), `~` and 16 hex digits of a hash of the whole name.
fn fitted_name(video: &Path, extra: usize) -> std::ffi::OsString {
    let name = video.file_name().unwrap_or_default();
    if name.len() + extra <= MAX_NAME {
        return name.to_os_string();
    }
    let text = name.to_string_lossy();
    let keep = MAX_NAME.saturating_sub(extra + 17).min(120);
    let mut cut = keep.min(text.len());
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}~{:016x}", &text[..cut], fnv1a(name.as_encoded_bytes())).into()
}

/// FNV-1a, 64 bits: a hash that is the same in every build and on every system.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Where takes recorded for `video` are written.
pub fn takes_dir(video: &Path) -> PathBuf {
    files_dir(video).join("takes")
}

/// Whether `name` is a take vuna recorded (`take-....wav`) or a temporary file vuna left
/// (`.<name>.vuna-tmp-<pid>-<n>`, a take that was being written when vuna stopped).
fn is_ours(name: &str) -> bool {
    let wav = name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".wav");
    (name.starts_with("take-") && wav) || crate::leftovers::temp_name(name).is_some()
}

/// Whether `p` is a real folder (not a link to one somewhere else).
fn real_dir(p: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(m.file_type().is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Removes the takes recorded for `video` (`take-*.wav` files vuna wrote in [`takes_dir`], and
/// temporary takes left behind), then the folders if nothing else is in them. Nothing else is
/// touched: other files stay (a `.wav` the user put there too), a folder that is a link to
/// somewhere else is not followed (an error), and a file that cannot be removed (still open on
/// Windows) does not stop the others: the first error is returned at the end.
pub fn remove_takes(video: &Path) -> io::Result<()> {
    let files = files_dir(video);
    let dir = takes_dir(video);
    for d in [&files, &dir] {
        if std::fs::symlink_metadata(d).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(io::Error::other(format!(
                "{} is a link, not followed",
                d.display()
            )));
        }
    }
    if !real_dir(&dir)? {
        let _ = std::fs::remove_dir(&files);
        return Ok(());
    }
    let mut first_error: Option<io::Error> = None;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_ours(name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Err(e) = std::fs::remove_file(entry.path()) {
            tracing::warn!("take {} not removed: {e}", entry.path().display());
            first_error.get_or_insert(e);
        }
    }
    // Only empty folders go.
    let _ = std::fs::remove_dir(&dir);
    let _ = std::fs::remove_dir(&files);
    first_error.map_or(Ok(()), Err)
}

/// A take found half written by a vuna that stopped (crashed, killed) while recording, made
/// whole by [`recover_takes`].
#[derive(Clone, Debug, PartialEq)]
pub struct RecoveredTake {
    /// The take, now under a `take-....wav` name in [`takes_dir`].
    pub path: PathBuf,
    /// Its length, seconds.
    pub secs: f64,
}

/// Finds the takes of `video` that a vuna no longer running was writing (temporary files of
/// a dead process in [`takes_dir`]), makes each a whole WAV file (the sizes in its header are
/// set from what is in the file: a crash leaves them at 0 or unknown) and gives it a free
/// `take-....wav` name. Returns them, for the editor to offer as clips; a file that is not a
/// WAV it can mend is left alone. Temporary files of a running vuna (this one included) are not
/// touched.
pub fn recover_takes(video: &Path) -> io::Result<Vec<RecoveredTake>> {
    let dir = takes_dir(video);
    if !real_dir(&dir)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((base, pid)) = temp_take(name) else {
            continue;
        };
        if pid == std::process::id() || crate::leftovers::pid_alive(pid) {
            continue;
        }
        let path = entry.path();
        let Ok(secs) = crate::wav::mend(&path) else {
            continue;
        };
        let stem = base.trim_end_matches(".wav").trim_end_matches(".WAV");
        for n in 1..1000 {
            let dest = if n == 1 {
                dir.join(format!("{stem}.wav"))
            } else {
                dir.join(format!("{stem}-r{n}.wav"))
            };
            match vuna_edit::publish_new_file(&path, &dest) {
                Ok(()) => {
                    out.push(RecoveredTake { path: dest, secs });
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(out)
}

/// `(take name, pid)` of a temporary take `.take-....wav.vuna-tmp-<pid>-<n>`.
fn temp_take(name: &str) -> Option<(&str, u32)> {
    crate::leftovers::temp_name(name).filter(|(base, _)| base.starts_with("take-"))
}

/// Hides `dir` in Explorer on Windows (its leading dot hides it elsewhere): call it on
/// [`files_dir`] after creating it. Does nothing on other systems.
pub fn hide_dir(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
        };
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is a NUL terminated UTF-16 path that lives across both calls.
        unsafe {
            let now = GetFileAttributesW(wide.as_ptr());
            if now == INVALID_FILE_ATTRIBUTES {
                return Err(io::Error::last_os_error());
            }
            if SetFileAttributesW(wide.as_ptr(), now | FILE_ATTRIBUTE_HIDDEN) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Seconds since 1970.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The sidecar of `video`: its name with [`SUFFIX`], in the same folder. A name too long for
/// that is shortened (its start and a hash of all of it, see [`MAX_NAME`]); [`read`] also looks
/// under the plain name.
pub fn path_for(video: &Path) -> PathBuf {
    let mut name = fitted_name(video, SUFFIX.len());
    name.push(SUFFIX);
    video.with_file_name(name)
}

/// The sidecar's plain name (the video's name and [`SUFFIX`]) whatever its length.
fn plain_path_for(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(SUFFIX);
    video.with_file_name(name)
}

impl Sidecar {
    /// A sidecar for `edl`, changed now.
    pub fn new(edl: &EditList, state: EditState) -> Sidecar {
        let mut extra = Map::new();
        write_layers(&mut extra, edl);
        Sidecar {
            version: VERSION,
            state,
            modified: now_secs(),
            duration: edl.duration(),
            segments: edl.segments().to_vec(),
            exported: None,
            audio: audio_of(edl),
            tail: Some(edl.tail_mode()),
            extra,
            segment_extra: Vec::new(),
        }
    }

    /// This sidecar with the content of `edl` and `state`, changed now. Fields this build does not
    /// know are kept, and so is the version when it is newer than this build's.
    ///
    /// When this sidecar's own segments are no edit list this build can read
    /// ([`Sidecar::edit_list`] is `None`), `edl` cannot have come from them: its segments and
    /// sound are not written over the ones kept here (which would lose them); only the state
    /// changes. Use [`Sidecar::try_updated`] to be told.
    pub fn updated(&self, edl: &EditList, state: EditState) -> Sidecar {
        match self.try_updated(edl, state) {
            Ok(sc) => sc,
            Err(_) => Sidecar {
                state,
                modified: now_secs(),
                ..self.clone()
            },
        }
    }

    /// [`Sidecar::updated`], or an error when this sidecar's segments are no edit list this
    /// build can read (the caller should set the file aside with [`quarantine`] before it
    /// writes anything else there).
    pub fn try_updated(&self, edl: &EditList, state: EditState) -> Result<Sidecar, ReadError> {
        if self.edit_list().is_none() {
            return Err(ReadError::Unadoptable);
        }
        let mut extra = self.extra.clone();
        write_layers(&mut extra, edl);
        Ok(Sidecar {
            version: self.version.max(VERSION),
            state,
            modified: now_secs(),
            duration: edl.duration(),
            segments: edl.segments().to_vec(),
            exported: self.exported.clone(),
            audio: audio_of(edl),
            tail: Some(edl.tail_mode()),
            extra,
            segment_extra: self.segment_extra.clone(),
        })
    }

    /// Whether this sidecar holds nothing worth keeping: one kept segment over the video (or
    /// all kept), the sound untouched, nothing exported, and no other field but empty blocks of
    /// masks and overlays. A sidecar with fields of a newer vuna is never empty: deleting it
    /// when this build's edit goes back to nothing would lose them.
    pub fn is_empty_edit(&self) -> bool {
        let empty_block = |v: &Value| {
            v.get("items")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
        };
        self.segments.iter().all(|s| s.kept)
            && self.audio.as_ref().is_none_or(|a| !a.has_content())
            && self.exported.is_none()
            && self.segment_extra.is_empty()
            && self
                .extra
                .iter()
                .all(|(k, v)| (k == crate::mask::KEY || k == crate::overlay::KEY) && empty_block(v))
    }

    /// The edit list with its sound, the videos over its picture and its masks, or `None` when
    /// the segments are not a valid cover of the duration.
    pub fn edit_list(&self) -> Option<EditList> {
        EditList::from_segments(self.duration, self.segments.clone()).map(|e| {
            e.with_audio(self.audio.clone().unwrap_or_default())
                .with_overlays(crate::overlay::read(&self.extra))
                .with_masks(crate::mask::read(&self.extra))
                .with_tail_mode(self.tail.unwrap_or_default())
                .with_hold(read_hold(&self.extra))
                .with_transition(read_transition(&self.extra))
                .with_speeds(crate::speed::read(&self.extra))
        })
    }

    /// The length of the result, seconds: the kept parts and the tail after the end of the
    /// video, when a clip or an overlay runs on past it.
    pub fn kept_secs(&self) -> f64 {
        if let Some(e) = self.edit_list() {
            return e.output_duration();
        }
        let audio = self.audio.clone().unwrap_or_default();
        let overlays = crate::overlay::read(&self.extra);
        let tail = crate::tail::tail_secs(&audio, &overlays, self.duration, read_hold(&self.extra));
        self.segments
            .iter()
            .filter(|s| s.kept)
            .map(|s| s.end - s.start)
            .sum::<f64>()
            + tail
    }
}

/// Why a sidecar could not be read or used.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The file is there but could not be read (permissions, a disk error).
    #[error("the edit file could not be read: {0}")]
    Unreadable(io::Error),
    /// The file is not a sidecar this build can read (damaged, cut short).
    #[error("the edit file is not valid: {0}")]
    Invalid(serde_json::Error),
    /// The file was written by a newer vuna in a form this build cannot read.
    #[error("the edit file was written by a newer vuna (version {version})")]
    TooNew { version: u64 },
    /// The file was read but its segments are no edit list this build can use.
    #[error("the edit file's cuts cannot be used")]
    Unadoptable,
}

impl From<ReadError> for io::Error {
    fn from(e: ReadError) -> io::Error {
        match e {
            ReadError::Unreadable(e) => e,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        }
    }
}

/// Reads the sidecar of `video`: `Ok(None)` when there is none, an error saying why when it
/// cannot be read or is not a sidecar this build can read. Never overwrite a sidecar that gave
/// an error: set it aside with [`quarantine`] first.
pub fn read(video: &Path) -> Result<Option<Sidecar>, ReadError> {
    let mut found = None;
    for p in [path_for(video), plain_path_for(video)] {
        match std::fs::read(&p) {
            Ok(b) => {
                found = Some(b);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            // A name too long for this file system is no file.
            Err(e) if e.kind() == io::ErrorKind::InvalidFilename => continue,
            Err(e) => return Err(ReadError::Unreadable(e)),
        }
    }
    let Some(bytes) = found else { return Ok(None) };
    match serde_json::from_slice(&bytes) {
        Ok(sc) => Ok(Some(sc)),
        Err(e) => {
            let version = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v.get("version").and_then(Value::as_u64));
            match version {
                Some(v) if v > u64::from(VERSION) => Err(ReadError::TooNew { version: v }),
                _ => Err(ReadError::Invalid(e)),
            }
        }
    }
}

/// Sets the sidecar of `video` aside, renamed to `<its name>.bad-<unix seconds>` (with `-<n>`
/// when that is taken), so nothing written later replaces what could not be read. Returns the
/// new name. No sidecar is an error of kind `NotFound`.
pub fn quarantine(video: &Path) -> io::Result<PathBuf> {
    let path = [path_for(video), plain_path_for(video)]
        .into_iter()
        .find(|p| p.symlink_metadata().is_ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no edit file"))?;
    set_aside(&path)
}

/// Renames `path` to `<its name>.bad-<unix seconds>` (with `-<n>` when that is taken), never
/// over another file, and returns the new name.
pub(crate) fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let stamp = now_secs();
    for n in 0..1000 {
        let mut name = path.as_os_str().to_os_string();
        name.push(if n == 0 {
            format!(".bad-{stamp}")
        } else {
            format!(".bad-{stamp}-{n}")
        });
        let dest = PathBuf::from(name);
        if dest.symlink_metadata().is_ok() {
            continue;
        }
        std::fs::rename(path, &dest)?;
        return Ok(dest);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name to set the file aside",
    ))
}

/// Writes the sidecar of `video`, replacing the one there.
pub fn write(video: &Path, sidecar: &Sidecar) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(io::Error::other)?;
    vuna_edit::replace_file_atomic(&path_for(video), &bytes)
}

/// Removes the sidecar of `video`. Nothing there is not an error.
pub fn remove(video: &Path) -> io::Result<()> {
    for p in [path_for(video), plain_path_for(video)] {
        match std::fs::remove_file(p) {
            Err(e)
                if e.kind() != io::ErrorKind::NotFound
                    && e.kind() != io::ErrorKind::InvalidFilename =>
            {
                return Err(e);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut() -> EditList {
        let mut e = EditList::new(100.0);
        e.split(20.0);
        e.split(40.0);
        e.set_kept(1, false);
        e
    }

    #[test]
    fn a_sidecar_is_read_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"video").unwrap();
        assert!(read(&video).unwrap().is_none());

        let sc = Sidecar::new(&cut(), EditState::Exported);
        write(&video, &sc).unwrap();
        let back = read(&video).unwrap().unwrap();
        assert_eq!(back, sc);
        assert_eq!(back.edit_list().unwrap().kept_ranges(), cut().kept_ranges());
        assert!((back.kept_secs() - 80.0).abs() < 1e-9);
        // The video is untouched and no temporary file is left.
        assert_eq!(std::fs::read(&video).unwrap(), b"video");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");

        // A second write replaces the first.
        let mut e = cut();
        e.set_kept(1, true);
        write(&video, &sc.updated(&e, EditState::Editing)).unwrap();
        assert_eq!(read(&video).unwrap().unwrap().state, EditState::Editing);

        remove(&video).unwrap();
        remove(&video).unwrap();
        assert!(read(&video).unwrap().is_none());
    }

    #[test]
    fn unknown_fields_and_states_are_ignored_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let text = r#"{
            "version": 7, "state": "polished", "modified": 5, "duration": 10.0,
            "segments": [{"start": 0.0, "end": 4.0, "kept": true, "label": "x"},
                         {"start": 4.0, "end": 10.0, "kept": false}],
            "stickers": [{"gain": 2}]
        }"#;
        std::fs::write(path_for(&video), text).unwrap();
        let sc = read(&video).unwrap().unwrap();
        assert_eq!(sc.version, 7);
        assert_eq!(sc.state, EditState::Editing);
        assert_eq!(sc.edit_list().unwrap().kept_ranges(), vec![(0.0, 4.0)]);

        // Saving after an edit keeps the newer fields and version.
        let mut e = sc.edit_list().unwrap();
        e.set_kept(1, true);
        let saved = sc.updated(&e, EditState::Archived);
        write(&video, &saved).unwrap();
        let value: Value =
            serde_json::from_slice(&std::fs::read(path_for(&video)).unwrap()).unwrap();
        assert_eq!(value["version"], 7);
        assert_eq!(value["state"], "archived");
        assert_eq!(value["stickers"][0]["gain"], 2);
        // A segment's own fields stay with it; the one whose kept flipped has none to keep.
        assert_eq!(value["segments"][0]["label"], "x");
        assert!(value["segments"][1].get("label").is_none());
        assert_eq!(value["segments"][1]["kept"], true);
    }

    #[test]
    fn a_missing_version_is_the_first_and_a_new_file_has_the_current_one() {
        let text = r#"{"duration": 5.0, "segments": [{"start": 0.0, "end": 5.0, "kept": true}]}"#;
        let sc: Sidecar = serde_json::from_str(text).unwrap();
        assert_eq!(sc.version, 1);
        assert_eq!(sc.state, EditState::Editing);
        assert_eq!(
            Sidecar::new(&EditList::new(5.0), EditState::Editing).version,
            VERSION
        );
    }

    #[test]
    fn segments_that_do_not_cover_the_video_give_no_edit_list() {
        let seg = |start, end, kept| Segment { start, end, kept };
        let base = |segments| Sidecar {
            duration: 10.0,
            segments,
            ..Sidecar::new(&EditList::new(10.0), EditState::Editing)
        };
        assert!(base(vec![seg(0.0, 10.0, true)]).edit_list().is_some());
        assert!(base(vec![]).edit_list().is_none());
        assert!(
            base(vec![seg(0.0, 4.0, true), seg(5.0, 10.0, true)])
                .edit_list()
                .is_none()
        );
        assert!(
            base(vec![seg(0.0, 4.0, true), seg(3.0, 10.0, true)])
                .edit_list()
                .is_none()
        );
        assert!(base(vec![seg(1.0, 10.0, true)]).edit_list().is_none());
        assert!(base(vec![seg(0.0, 9.0, true)]).edit_list().is_none());
        assert!(base(vec![seg(0.0, f64::NAN, true)]).edit_list().is_none());
    }

    #[test]
    fn masks_and_sound_live_side_by_side() {
        use crate::audio::{AudioClip, ClipKind};
        use crate::mask::{Mask, MaskKind, Rect};
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let mut e = cut();
        e.edit_audio(|a| {
            a.add(AudioClip::new("t.wav", 1.0, 2.0, ClipKind::Recording));
            true
        });
        let m = Mask::new(
            1,
            MaskKind::Mosaic { block: 20.0 },
            1.0,
            3.0,
            Rect::new(0.1, 0.1, 0.2, 0.2),
        );
        e.edit(|l| {
            l.masks.push(m);
            true
        });
        write(&video, &Sidecar::new(&e, EditState::Editing)).unwrap();
        let back = read(&video).unwrap().unwrap();
        let mut e = back.edit_list().unwrap();
        assert_eq!((e.masks().len(), e.audio().clips.len()), (1, 1));
        // Taken away again, the block goes and the sound stays.
        e.edit(|l| l.masks.pop().is_some());
        write(&video, &back.updated(&e, EditState::Editing)).unwrap();
        let back = read(&video).unwrap().unwrap();
        assert!(!back.extra.contains_key(crate::mask::KEY));
        assert_eq!(
            back.edit_list().unwrap().audio(),
            e.audio(),
            "the sound as it was"
        );
        assert_eq!(back.version, VERSION);
        // Untouched sound is not written at all, so a version 1 reader sees what it knows.
        let text = serde_json::to_string(&Sidecar::new(&cut(), EditState::Editing)).unwrap();
        assert!(!text.contains("audio"), "{text}");
    }

    #[test]
    fn a_version_2_file_reads_its_clips_onto_a_first_track_and_tracks_are_kept() {
        let text = r#"{"version": 2, "duration": 10.0,
            "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
            "audio": {"original": {"muted": false, "gain_db": 0.0},
                      "clips": [{"id": 1, "file": "t1.wav", "source_in": 0.0, "source_out": 2.0,
                                 "at": 3.0, "kind": "recording", "mode": "replace"},
                                {"id": 2, "file": "t2.wav", "source_in": 0.0, "source_out": 2.0,
                                 "at": 3.5, "kind": "recording", "mode": "replace"}]}}"#;
        let sc: Sidecar = serde_json::from_str(text).unwrap();
        let mut e = sc.edit_list().unwrap();
        let a = e.audio();
        assert_eq!(a.tracks.len(), 1);
        assert!(a.clips.iter().all(|c| c.track == a.tracks[0].id));
        // Saved again: version 3 with the track; a second track and a solo survive the trip.
        e.edit_audio(|a| {
            let t = a.add_track(crate::audio::TrackKind::Audio, 1);
            a.set_clip_track(2, t) && a.set_track_solo(t, true)
        });
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        write(&video, &sc.updated(&e, EditState::Editing)).unwrap();
        let back = read(&video).unwrap().unwrap();
        assert_eq!(back.version, VERSION);
        let list = back.edit_list().unwrap();
        assert_eq!(list.audio(), e.audio());
        assert!(list.audio().tracks[1].solo);
    }

    #[test]
    fn the_picture_after_the_end_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let e = cut().with_tail_mode(TailMode::Black);
        write(&video, &Sidecar::new(&e, EditState::Editing)).unwrap();
        let back = read(&video).unwrap().unwrap();
        assert_eq!(back.tail, Some(TailMode::Black));
        let mut long = cut();
        long.edit_audio(|a| {
            a.add(crate::audio::AudioClip::new(
                "t.wav",
                5.0,
                98.0,
                crate::audio::ClipKind::Recording,
            ));
            true
        });
        assert!((Sidecar::new(&long, EditState::Editing).kept_secs() - 83.0).abs() < 1e-9);
        assert_eq!(back.edit_list().unwrap().tail_mode(), TailMode::Black);
        // A file from before has none, and reads as the default.
        let text = r#"{"duration": 5.0, "segments": [{"start": 0.0, "end": 5.0, "kept": true}]}"#;
        let old: Sidecar = serde_json::from_str(text).unwrap();
        assert_eq!(old.tail, None);
        assert_eq!(old.edit_list().unwrap().tail_mode(), TailMode::Hold);
    }

    #[test]
    fn takes_live_in_a_hidden_folder_and_go_with_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        assert_eq!(
            takes_dir(&video),
            dir.path().join(".clip.mp4.vuna-edit").join("takes")
        );
        std::fs::create_dir_all(takes_dir(&video)).unwrap();
        std::fs::write(takes_dir(&video).join("take-1.wav"), b"RIFF").unwrap();
        std::fs::write(
            takes_dir(&video).join(".take-2.wav.vuna-tmp-99999999-0"),
            b"RIFF",
        )
        .unwrap();
        remove_takes(&video).unwrap();
        assert!(!files_dir(&video).exists());
        // Files vuna did not write stay, a .wav of the user's too, and keep their folder.
        std::fs::create_dir_all(takes_dir(&video)).unwrap();
        std::fs::write(takes_dir(&video).join("take-3.WAV"), b"RIFF").unwrap();
        std::fs::write(takes_dir(&video).join("my narration backup.WAV"), b"RIFF").unwrap();
        std::fs::write(takes_dir(&video).join("notes.txt"), b"mine").unwrap();
        remove_takes(&video).unwrap();
        assert!(takes_dir(&video).join("notes.txt").exists());
        assert!(takes_dir(&video).join("my narration backup.WAV").exists());
        assert!(!takes_dir(&video).join("take-3.WAV").exists());
        remove_takes(&dir.path().join("other.mp4")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_takes_folder_that_is_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("my recordings");
        std::fs::create_dir(&mine).unwrap();
        std::fs::write(mine.join("take-1.wav"), b"RIFF").unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::create_dir_all(files_dir(&video)).unwrap();
        std::os::unix::fs::symlink(&mine, takes_dir(&video)).unwrap();
        assert!(remove_takes(&video).is_err());
        assert!(mine.join("take-1.wav").exists());
        // The whole folder a link: the same.
        let video2 = dir.path().join("clip2.mp4");
        std::os::unix::fs::symlink(dir.path(), files_dir(&video2)).unwrap();
        assert!(remove_takes(&video2).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_take_of_a_vuna_that_stopped_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let takes = takes_dir(&video);
        std::fs::create_dir_all(&takes).unwrap();
        // A torn 16-bit mono 8 kHz WAV of half a second, from a process that is gone.
        let mut wav = Vec::new();
        wav.extend(b"RIFF\0\0\0\0WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8000u32.to_le_bytes());
        wav.extend(16000u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data\0\0\0\0");
        wav.extend(vec![1u8; 8000]);
        let dead = takes.join(".take-20261016-120000.wav.vuna-tmp-99999999-3");
        std::fs::write(&dead, &wav).unwrap();
        // One of this process: left alone.
        let mine = takes.join(format!(
            ".take-20261016-130000.wav.vuna-tmp-{}-0",
            std::process::id()
        ));
        std::fs::write(&mine, &wav).unwrap();
        let got = recover_takes(&video).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, takes.join("take-20261016-120000.wav"));
        assert!((got[0].secs - 0.5).abs() < 1e-9);
        assert!(!dead.exists() && mine.exists());
        let b = std::fs::read(&got[0].path).unwrap();
        assert_eq!(u32::from_le_bytes([b[40], b[41], b[42], b[43]]), 8000);
    }

    #[test]
    fn a_damaged_or_newer_file_is_an_error_that_says_so_and_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::write(path_for(&video), br#"{"duration": 10.0, "segm"#).unwrap();
        assert!(matches!(read(&video), Err(ReadError::Invalid(_))));
        std::fs::write(path_for(&video), br#"{"version": 99, "duration": "long"}"#).unwrap();
        let err = read(&video).unwrap_err();
        assert!(matches!(err, ReadError::TooNew { version: 99 }), "{err}");
        let bad = quarantine(&video).unwrap();
        assert!(
            bad.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".vuna-edit.json.bad-")
        );
        assert!(read(&video).unwrap().is_none());
        assert_eq!(
            std::fs::read(&bad).unwrap(),
            br#"{"version": 99, "duration": "long"}"#
        );
        // A second one is set aside next to it, not over it.
        std::fs::write(path_for(&video), b"x").unwrap();
        let bad2 = quarantine(&video).unwrap();
        assert_ne!(bad, bad2);
        assert!(bad.exists() && bad2.exists());
    }

    #[test]
    fn cuts_that_cannot_be_read_are_not_written_over() {
        let text = r#"{"version": 3, "duration": 10.0,
            "segments": [{"start": 0.0, "end": 4.0, "kept": true}],
            "audio": {"original": {"muted": true, "gain_db": 0.0}, "clips": []}}"#;
        let sc: Sidecar = serde_json::from_str(text).unwrap();
        assert!(sc.edit_list().is_none());
        let fresh = cut();
        assert!(matches!(
            sc.try_updated(&fresh, EditState::Editing),
            Err(ReadError::Unadoptable)
        ));
        let kept = sc.updated(&fresh, EditState::Exported);
        assert_eq!(kept.segments, sc.segments);
        assert_eq!(kept.audio, sc.audio);
        assert_eq!(kept.state, EditState::Exported);
    }

    /// An `audio` block whose only content is what a newer vuna wrote (on the timeline, the
    /// Original or a track) is kept on save, and the edit is not empty (the sidecar is not
    /// deleted).
    #[test]
    fn an_audio_block_of_newer_fields_only_is_kept() {
        for audio in [
            r#"{"reverb": {"room": 2}}"#,
            r#"{"original": {"pan": 0.5}}"#,
            r#"{"tracks": [{"id": 1, "colour": "red"}]}"#,
        ] {
            let text = format!(
                r#"{{"version": 7, "duration": 10.0,
                "segments": [{{"start": 0.0, "end": 10.0, "kept": true}}], "audio": {audio}}}"#
            );
            let sc: Sidecar = serde_json::from_str(&text).unwrap();
            assert!(sc.audio.is_some(), "{audio}");
            assert!(!sc.is_empty_edit(), "{audio}");
            let e = sc.edit_list().unwrap();
            assert!(e.has_work(), "{audio}");
            let saved = sc.updated(&e, EditState::Editing);
            assert!(!saved.is_empty_edit(), "{audio}");
            let v = serde_json::to_value(&saved).unwrap();
            let want: Value = serde_json::from_str(audio).unwrap();
            for (k, val) in want.as_object().unwrap() {
                match k.as_str() {
                    "tracks" => assert_eq!(v["audio"]["tracks"][0]["colour"], "red"),
                    "original" => assert_eq!(v["audio"]["original"]["pan"], 0.5),
                    _ => assert_eq!(&v["audio"][k], val, "{audio}"),
                }
            }
            let fresh = Sidecar::new(&e, EditState::Editing);
            assert_eq!(fresh.audio, saved.audio, "{audio}");
        }
    }

    #[test]
    fn an_edit_back_to_nothing_is_empty_unless_it_holds_more() {
        let mut sc = Sidecar::new(&EditList::new(10.0), EditState::Editing);
        assert!(sc.is_empty_edit());
        crate::mask::write(&mut sc.extra, &[]);
        assert!(sc.is_empty_edit());
        sc.extra.insert(
            crate::mask::KEY.into(),
            serde_json::json!({"version": 1, "items": []}),
        );
        assert!(sc.is_empty_edit(), "an empty masks block");
        sc.extra.insert("stickers".into(), serde_json::json!([1]));
        assert!(!sc.is_empty_edit(), "a newer vuna's field");
        let mut sc = Sidecar::new(&EditList::new(10.0), EditState::Editing);
        sc.exported = Some("clip edit.mp4".into());
        assert!(!sc.is_empty_edit());
        assert!(!Sidecar::new(&cut(), EditState::Editing).is_empty_edit());
    }

    #[test]
    fn a_long_name_gets_a_short_sidecar_and_files_folder() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("{}.mp4", "動画".repeat(40)); // 240 bytes
        let video = dir.path().join(&name);
        let sc_path = path_for(&video);
        let n = sc_path.file_name().unwrap().len();
        assert!(n <= MAX_NAME, "{n}");
        assert!(sc_path.to_string_lossy().ends_with(SUFFIX));
        assert!(files_dir(&video).file_name().unwrap().len() <= MAX_NAME);
        // Written, read, removed.
        write(&video, &Sidecar::new(&cut(), EditState::Editing)).unwrap();
        assert!(read(&video).unwrap().is_some());
        remove(&video).unwrap();
        assert!(read(&video).unwrap().is_none());
        // A short name stays as it is.
        assert_eq!(
            path_for(Path::new("/a/clip.mp4")),
            PathBuf::from("/a/clip.mp4.vuna-edit.json")
        );
    }

    #[test]
    fn a_take_path_written_on_windows_reads_everywhere() {
        let text = r#"{"version": 3, "duration": 10.0,
            "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
            "audio": {"original": {"muted": false, "gain_db": 0.0},
                      "clips": [{"id": 1, "file": ".clip.mp4.vuna-edit\\takes\\take-1.wav",
                                 "source_in": 0.0, "source_out": 2.0, "at": 3.0,
                                 "kind": "recording", "mode": "replace"}]}}"#;
        let sc: Sidecar = serde_json::from_str(text).unwrap();
        let list = sc.edit_list().unwrap();
        let clip = &list.audio().clips[0];
        assert_eq!(clip.file.file_name().unwrap(), "take-1.wav");
        let v = serde_json::to_value(&sc).unwrap();
        assert_eq!(
            v["audio"]["clips"][0]["file"],
            ".clip.mp4.vuna-edit/takes/take-1.wav"
        );
    }

    /// A file with every kind of block, and things only a newer vuna knows in each, read and
    /// saved again as the editor does: the result is pinned byte for byte (but `modified`).
    #[test]
    fn a_full_edit_file_survives_a_save_exactly() {
        let input = r#"{
          "version": 9, "state": "exported", "modified": 5, "duration": 20.0,
          "segments": [{"start": 0.0, "end": 8.0, "kept": true, "label": "intro"},
                       {"start": 8.0, "end": 20.0, "kept": false}],
          "exported": "clip edit.mp4",
          "audio": {"original": {"gain_db": -3.0, "muted": false, "eq": "warm"},
                    "tracks": [{"id": 1, "kind": "voice", "number": 1, "muted": false,
                                "solo": false, "gain_db": 0.0, "colour": "red"}],
                    "clips": [{"id": 1, "file": ".clip.mp4.vuna-edit/takes/take-1.wav",
                               "source_in": 0.0, "source_out": 2.0, "at": 3.0, "gain_db": 0.0,
                               "muted": false, "fade_in": 0.0, "fade_out": 0.0,
                               "kind": "recording", "mode": "replace", "file_secs": 2.0,
                               "track": 1, "pan": -0.5},
                              {"id": 2, "file": "/m/a.mp3", "source_in": 0.0,
                               "source_out": 4.0, "at": 1.0, "gain_db": 0.0, "muted": false,
                               "fade_in": 0.0, "fade_out": 0.0, "kind": "imported",
                               "mode": "mix", "file_secs": 4.0, "track": 1}],
                    "bus": 2},
          "tail": "hold",
          "masks": {"version": 3, "note": "x", "items": [
            {"id": 1, "kind": {"type": "mosaic", "block": 20.0}, "shape": "ellipse",
             "start": 1.0, "end": 3.0, "feather": 2.0, "glow": true,
             "keyframes": [{"t": 1.0, "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2},
                           {"t": 2.0, "x": 0.3, "y": 0.1, "w": 0.2, "h": 0.2}]},
            {"id": 2, "kind": {"type": "pixelsort"}, "start": 4.0, "end": 5.0,
             "keyframes": [{"t": 4.0, "x": 0.5, "y": 0.5, "w": 0.1, "h": 0.1}]},
            {"id": 3, "kind": {"type": "sticker"}, "start": 6.0, "end": 7.0}]},
          "overlays": {"version": 1, "items": [
            {"id": 1, "file": "/rec/screen.mov", "source_in": 1.0, "source_out": 5.0,
             "at": 5.0, "lane": 0, "motion": false, "fit": "contain", "opacity": 1.0,
             "radius": 0.0, "audio": 2,
             "keyframes": [{"t": 5.0, "x": 0.6, "y": 0.5, "w": 0.3, "h": 0.4}],
             "media": {"width": 886, "height": 1920, "rotation": 0.0, "duration": 30.0,
                       "start": 0.0, "has_audio": true, "audio_offset": 0.0},
             "shadow": 3},
            {"id": 9, "kind": "hologram"}]},
          "stickers": [1, 2]
        }"#;
        let sc: Sidecar = serde_json::from_str(input).unwrap();
        let edl = sc.edit_list().unwrap();
        assert_eq!(edl.masks().len(), 2, "the readable one and a stand-in");
        assert_eq!(crate::mask::undrawable(&sc.extra), 1);
        assert_eq!(edl.overlays().len(), 1);
        let mut saved = sc.updated(&edl, sc.state);
        saved.modified = 5;
        let got: Value = serde_json::to_value(&saved).unwrap();
        let want: Value = serde_json::from_str(input).unwrap();
        assert_eq!(got, want);
    }

    /// A file as the build before one undo history wrote it (masks on lanes kept in their own
    /// fields, a stand-in, overlays on lanes, two tracks, a tail): read and saved again it is the
    /// same file, and the lanes are where they were.
    #[test]
    fn a_file_of_the_previous_build_reads_and_saves_unchanged() {
        let input = include_str!("testdata/sidecar-v3.json");
        let sc: Sidecar = serde_json::from_str(input).unwrap();
        let edl = sc.edit_list().unwrap();
        assert_eq!(edl.overlays().len(), 2);
        assert_eq!(edl.audio().tracks.len(), 2);
        assert_eq!(edl.tail_mode(), TailMode::Black);
        // In drawing order: lane by lane, by start within a lane; the stand-in on its lane.
        let lanes: Vec<(u64, u32)> = edl.masks().iter().map(|m| (m.id, m.lane)).collect();
        assert_eq!(lanes, vec![(1, 0), (4, 0), (3, 1), (2, 2)]);
        assert!(edl.masks().iter().all(|m| m.extra.get("lane").is_none()));
        let saved = sc.updated(&edl, sc.state);
        let got: Value = serde_json::to_value(&saved).unwrap();
        let mut want: Value = serde_json::from_str(input).unwrap();
        want["modified"] = got["modified"].clone();
        assert_eq!(got, want);
    }

    #[test]
    fn a_hold_is_remembered_and_left_out_when_there_is_none() {
        let mut e = cut().with_hold(5.5);
        let sc = Sidecar::new(&e, EditState::Editing);
        assert!(!sc.is_empty_edit());
        let back: Sidecar = serde_json::from_str(&serde_json::to_string(&sc).unwrap()).unwrap();
        assert_eq!(back.edit_list().unwrap().hold(), 5.5);
        assert!((back.kept_secs() - sc.kept_secs()).abs() < 1e-9);
        e = e.with_hold(0.0);
        let none = sc.updated(&e, EditState::Editing);
        assert!(!serde_json::to_string(&none).unwrap().contains("\"hold\":"));
        assert_eq!(none.edit_list().unwrap().hold(), 0.0);
    }

    #[test]
    fn a_transition_is_remembered_shortens_the_result_and_is_left_out_when_there_is_none() {
        use crate::transition::{Kind, Transition};
        let mut e = cut();
        let plain = Sidecar::new(&e, EditState::Editing).kept_secs();
        assert!(e.set_transition(Some(Transition::new(Kind::WipeLeft, 1.0))));
        assert!(
            !e.set_transition(Some(Transition::new(Kind::WipeLeft, 1.0))),
            "no change"
        );
        let sc = Sidecar::new(&e, EditState::Editing);
        let back: Sidecar = serde_json::from_str(&serde_json::to_string(&sc).unwrap()).unwrap();
        assert_eq!(
            back.edit_list().unwrap().transition(),
            Some(Transition::new(Kind::WipeLeft, 1.0))
        );
        // Two joins... one: 0-20 and 40-100 are kept.
        assert!((sc.kept_secs() - (plain - 1.0)).abs() < 1e-9);
        assert!(e.undo());
        assert_eq!(e.transition(), None);
        let none = sc.updated(&e, EditState::Editing);
        assert!(
            !serde_json::to_string(&none)
                .unwrap()
                .contains("\"transition\"")
        );
    }
}
