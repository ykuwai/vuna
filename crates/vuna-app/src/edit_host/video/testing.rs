//! What the editor's tests share: an editor on a video that is not there, and one on a
//! temporary video whose edit is remembered next to it.

use super::{EDITS_FILE, Editor, Load};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_videoedit::{CancelFlag, EditStore};

/// An editor on `path`, `duration` seconds long, whose index is still being read.
pub(super) fn editor_on(path: impl Into<PathBuf>, duration: f64) -> Editor {
    let load = (Arc::new(Mutex::new(Load::Reading)), CancelFlag::new());
    Editor::with_load(1, path.into(), duration, None, load)
}

/// An editor on a minute of a video that is not there.
pub(super) fn editor() -> Editor {
    editor_on("/nowhere/clip.mp4", 60.0)
}

/// An editor on a real (temporary) video in `dir`, `duration` seconds long, whose edit is
/// remembered in `dir` (saved at once by `flush`, never by the debounce).
pub(super) fn remembering_for(dir: &Path, duration: f64) -> (Editor, PathBuf) {
    let video = dir.join("clip.mp4");
    std::fs::write(&video, b"video").unwrap();
    let store: &'static EditStore = Box::leak(Box::new(EditStore::with_debounce(
        dir.join("data").join(EDITS_FILE),
        Duration::from_secs(3600),
    )));
    let mut e = editor_on(video.clone(), duration);
    e.store = Some(store);
    (e, video)
}

/// [`remembering_for`] a minute long.
pub(super) fn remembering(dir: &Path) -> (Editor, PathBuf) {
    remembering_for(dir, 60.0)
}

/// The index of a video of one 1280x720 picture stream (no packets).
pub(super) fn video_index() -> vuna_videoedit::MediaIndex {
    vuna_videoedit::MediaIndex {
        streams: vec![vuna_videoedit::StreamInfo {
            index: 0,
            kind: Some(vuna_videoedit::StreamKind::Video),
            codec: "h264".into(),
            time_base: vuna_videoedit::TimeBase::new(1, 30000),
            width: Some(1280),
            height: Some(720),
            ..Default::default()
        }],
        packets: vec![Vec::new()],
        ..Default::default()
    }
}

/// Every text of the editor's windows has Japanese under the component (or global) it is in: the
/// catalogue is by component, so a text moved to another one would show in English.
#[test]
fn every_text_of_the_editor_has_japanese_under_its_component() {
    let po = include_str!("../../../../../locales/ja/LC_MESSAGES/vuna-app.po");
    let files = [
        include_str!("../../../../vuna-ui/ui/videoedit.slint"),
        include_str!("../../../../vuna-ui/ui/videosound.slint"),
        include_str!("../../../../vuna-ui/ui/videotracks.slint"),
        include_str!("../../../../vuna-ui/ui/videotail.slint"),
        include_str!("../../../../vuna-ui/ui/masks.slint"),
        include_str!("../../../../vuna-ui/ui/overlays.slint"),
        include_str!("../../../../vuna-ui/ui/stills.slint"),
        include_str!("../../../../vuna-ui/ui/videolanes.slint"),
        include_str!("../../../../vuna-ui/ui/videoedits.slint"),
        include_str!("../../../../vuna-ui/ui/videoeditkeep.slint"),
        // Shared with the editor's pages since the toolbars and the confirm sheet became one.
        include_str!("../../../../vuna-ui/ui/listtoolbar.slint"),
        include_str!("../../../../vuna-ui/ui/modal.slint"),
        include_str!("../../../../vuna-ui/ui/duplicates.slint"),
    ];
    let mut seen = 0;
    for text in files {
        let mut component = "";
        for line in text.lines() {
            let t = line.strip_prefix("export ").unwrap_or(line);
            if let Some(rest) = t
                .strip_prefix("component ")
                .or_else(|| t.strip_prefix("global "))
            {
                component = rest.split_whitespace().next().unwrap();
            }
            for part in line.split("@tr(\"").skip(1) {
                let msgid = part.split('"').next().unwrap();
                let entry = format!("msgctxt \"{component}\"\nmsgid \"{msgid}\"\n");
                let at = po
                    .find(&entry)
                    .unwrap_or_else(|| panic!("no entry for {component} / {msgid}"));
                let rest = &po[at + entry.len()..];
                // A plural's first form stands for the others.
                let rest = rest
                    .find("msgstr")
                    .map(|i| &rest[i..])
                    .and_then(|r| r.split_once('"'))
                    .map_or("\"", |(_, r)| r);
                assert!(
                    !rest.starts_with('"'),
                    "{component} / {msgid} is not translated"
                );
                seen += 1;
            }
        }
    }
    assert!(seen > 200, "only {seen} texts found");
}
