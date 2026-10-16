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

/// The file's content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    #[serde(default = "first_version")]
    pub version: u32,
    #[serde(default)]
    pub state: EditState,
    /// Unix seconds of the last change.
    #[serde(default)]
    pub modified: u64,
    /// The length of the video the segments cover, seconds.
    pub duration: f64,
    pub segments: Vec<Segment>,
    /// The file the last export made, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported: Option<String>,
    /// The sound: the original's mute and gain and the clips on the timeline. Absent when the
    /// sound is untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioTimeline>,
    /// What the picture shows after the end of the video while a clip runs on (`"hold"`, the
    /// default, or `"black"`). Absent in files from before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<TailMode>,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn first_version() -> u32 {
    1
}

fn audio_of(edl: &EditList) -> Option<AudioTimeline> {
    edl.audio().has_content().then(|| edl.audio().clone())
}

/// The folder of `video`'s own files (recorded takes): `.<video file name>.vuna-edit` next to
/// it. Hidden (a leading dot), so folder pages and the sidebar never list it.
pub fn files_dir(video: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(video.file_name().unwrap_or_default());
    name.push(".vuna-edit");
    video.with_file_name(name)
}

/// Where takes recorded for `video` are written.
pub fn takes_dir(video: &Path) -> PathBuf {
    files_dir(video).join("takes")
}

/// Removes the takes recorded for `video` (the `.wav` files vuna wrote in [`takes_dir`]), then
/// the folders if nothing else is in them. Nothing else is touched.
pub fn remove_takes(video: &Path) -> io::Result<()> {
    let dir = takes_dir(video);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let is_wav = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav"));
        if is_wav && entry.file_type().is_ok_and(|t| t.is_file()) {
            std::fs::remove_file(&p)?;
        }
    }
    // Only empty folders go.
    let _ = std::fs::remove_dir(&dir);
    let _ = std::fs::remove_dir(files_dir(video));
    Ok(())
}

/// Seconds since 1970.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The sidecar of `video`: its name with [`SUFFIX`], in the same folder.
pub fn path_for(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(SUFFIX);
    video.with_file_name(name)
}

/// Whether `path` names a sidecar (for code that lists folders).
pub fn is_sidecar(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(SUFFIX))
}

impl Sidecar {
    /// A sidecar for `edl`, changed now.
    pub fn new(edl: &EditList, state: EditState) -> Sidecar {
        let mut extra = Map::new();
        crate::overlay::write_extra(&mut extra, edl.overlays());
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
        }
    }

    /// This sidecar with the content of `edl` and `state`, changed now. Fields this build does not
    /// know are kept, and so is the version when it is newer than this build's.
    pub fn updated(&self, edl: &EditList, state: EditState) -> Sidecar {
        let mut extra = self.extra.clone();
        crate::overlay::write_extra(&mut extra, edl.overlays());
        Sidecar {
            version: self.version.max(VERSION),
            state,
            modified: now_secs(),
            duration: edl.duration(),
            segments: edl.segments().to_vec(),
            exported: self.exported.clone(),
            audio: audio_of(edl),
            tail: Some(edl.tail_mode()),
            extra,
        }
    }

    /// The edit list with its sound and the videos over its picture, or `None` when the segments
    /// are not a valid cover of the duration.
    pub fn edit_list(&self) -> Option<EditList> {
        EditList::from_segments(self.duration, self.segments.clone()).map(|e| {
            e.with_audio(self.audio.clone().unwrap_or_default())
                .with_overlays(crate::overlay::read_extra(&self.extra))
                .with_tail_mode(self.tail.unwrap_or_default())
        })
    }

    /// The length of the result, seconds: the kept parts and the tail after the end of the
    /// video, when a clip or an overlay runs on past it.
    pub fn kept_secs(&self) -> f64 {
        let audio = self.audio.clone().unwrap_or_default();
        let overlays = crate::overlay::read_extra(&self.extra);
        let tail = crate::tail::tail_secs_with(&audio, &overlays, self.duration);
        self.segments
            .iter()
            .filter(|s| s.kept)
            .map(|s| s.end - s.start)
            .sum::<f64>()
            + tail
    }
}

/// Reads the sidecar of `video`: `Ok(None)` when there is none, an error when it cannot be read
/// or is not a sidecar.
pub fn read(video: &Path) -> io::Result<Option<Sidecar>> {
    let bytes = match std::fs::read(path_for(video)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Writes the sidecar of `video`, replacing the one there.
pub fn write(video: &Path, sidecar: &Sidecar) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(io::Error::other)?;
    vuna_edit::replace_file_atomic(&path_for(video), &bytes)
}

/// Removes the sidecar of `video`. Nothing there is not an error.
pub fn remove(video: &Path) -> io::Result<()> {
    match std::fs::remove_file(path_for(video)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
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
    fn the_name_is_the_video_name_plus_the_suffix_in_its_folder() {
        assert_eq!(
            path_for(Path::new("/a/b/clip.mp4")),
            PathBuf::from("/a/b/clip.mp4.vuna-edit.json")
        );
        assert!(is_sidecar(Path::new("/a/clip.mp4.vuna-edit.json")));
        assert!(!is_sidecar(Path::new("/a/clip.mp4")));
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
        let mut sc = Sidecar::new(&e, EditState::Editing);
        let m = Mask::new(
            1,
            MaskKind::Mosaic { block: 20.0 },
            1.0,
            3.0,
            Rect::new(0.1, 0.1, 0.2, 0.2),
        );
        crate::mask::write(&mut sc, std::slice::from_ref(&m));
        write(&video, &sc).unwrap();
        // A later save of the cuts and the sound keeps the masks, and the other way round.
        let back = read(&video).unwrap().unwrap();
        let mut again = back.updated(&e, EditState::Editing);
        assert_eq!(crate::mask::read(&again).len(), 1);
        crate::mask::write(&mut again, &[]);
        write(&video, &again).unwrap();
        let back = read(&video).unwrap().unwrap();
        assert!(crate::mask::read(&back).is_empty());
        assert_eq!(back.edit_list().unwrap().audio().clips.len(), 1);
    }

    #[test]
    fn the_sound_is_remembered_with_the_cuts() {
        use crate::audio::{AudioClip, ClipKind};
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let mut e = cut();
        e.edit_audio(|a| {
            a.add(AudioClip::new(
                ".clip.mp4.vuna-edit/takes/1.wav",
                2.0,
                3.0,
                ClipKind::Recording,
            ));
            true
        });
        let sc = Sidecar::new(&e, EditState::Editing);
        assert_eq!(sc.version, VERSION);
        write(&video, &sc).unwrap();
        let back = read(&video).unwrap().unwrap();
        let list = back.edit_list().unwrap();
        assert_eq!(list.audio().clips.len(), 1);
        assert_eq!(list.audio(), e.audio());
        // Untouched sound is not written at all, so a version 1 reader sees what it knows.
        let plain = Sidecar::new(&cut(), EditState::Editing);
        let text = serde_json::to_string(&plain).unwrap();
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
        std::fs::write(takes_dir(&video).join("1.wav"), b"RIFF").unwrap();
        remove_takes(&video).unwrap();
        assert!(!files_dir(&video).exists());
        // A file vuna did not write keeps its folder.
        std::fs::create_dir_all(takes_dir(&video)).unwrap();
        std::fs::write(takes_dir(&video).join("2.wav"), b"RIFF").unwrap();
        std::fs::write(takes_dir(&video).join("notes.txt"), b"mine").unwrap();
        remove_takes(&video).unwrap();
        assert!(takes_dir(&video).join("notes.txt").exists());
        assert!(!takes_dir(&video).join("2.wav").exists());
        remove_takes(&dir.path().join("other.mp4")).unwrap();
    }

    #[test]
    fn a_file_that_is_not_a_sidecar_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        std::fs::write(path_for(&video), b"not json").unwrap();
        assert!(read(&video).is_err());
    }
}
