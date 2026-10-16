//! A video renamed in vuna takes its edit along: the sidecar, the hidden folder of its takes
//! (`.<name>.vuna-edit`) and its row on the "Video editing" page move to the new name, and the
//! clips that point into that folder are rewritten to the new folder's name.
//!
//! Moved to the trash, a video keeps its edit where it was (nothing is deleted with it): put
//! back, it finds its cuts and takes again; while it is away its row on the page says the video
//! is missing, and "Discard" there removes the edit for good.

use super::*;
use std::ffi::OsString;
use std::io;

/// The first part of a clip's relative path that is the video's own folder, for `video`.
fn files_dir_name(video: &Path) -> OsString {
    sidecar::files_dir(video)
        .file_name()
        .map(OsString::from)
        .unwrap_or_default()
}

/// `sc` with every clip that lives in `old`'s folder of takes pointed at `new`'s instead.
/// Clips elsewhere (dropped files, absolute paths) stay as they are. `true` when one changed.
pub(super) fn rewrite_clips(sc: &mut Sidecar, old: &Path, new: &Path) -> bool {
    let (from, to) = (files_dir_name(old), files_dir_name(new));
    if from.is_empty() || from == to {
        return false;
    }
    let Some(audio) = sc.audio.as_mut() else {
        return false;
    };
    let mut changed = false;
    for c in &mut audio.clips {
        if c.file.is_absolute() {
            continue;
        }
        let mut parts = c.file.components();
        if parts.next().is_some_and(|first| first.as_os_str() == from) {
            c.file = Path::new(&to).join(parts.as_path());
            changed = true;
        }
    }
    changed
}

/// Moves the edit of `old` to `new` (the video itself was just renamed): the sidecar, the
/// folder of takes and, when the video is on the list, its row. Nothing is replaced: when `new`
/// already has an edit or a folder of its own, that part stays with `old`. `Ok(false)` when
/// `old` had no edit.
pub(super) fn move_edit(store: Option<&EditStore>, old: &Path, new: &Path) -> io::Result<bool> {
    // A save still waiting for the old name is written first, so it is not lost (or written
    // after the move, under the old name).
    if let Some(store) = store {
        store.flush_one(old);
    }
    let sc = sidecar::read(old)?;
    if sc.is_some() && sidecar::read(new).ok().flatten().is_some() {
        tracing::warn!(
            "{} has an edit already; the edit of {} stays",
            new.display(),
            old.display()
        );
        return Ok(false);
    }
    let folder = sidecar::files_dir(old);
    let moved_folder = folder.is_dir()
        && !sidecar::files_dir(new).exists()
        && std::fs::rename(&folder, sidecar::files_dir(new)).is_ok();
    let Some(mut sc) = sc else {
        return Ok(moved_folder);
    };
    if moved_folder {
        rewrite_clips(&mut sc, old, new);
    }
    let listed = store.is_some_and(|s| s.contains(old));
    match store {
        Some(store) if listed => {
            store.forget(old);
            store.save_now(new, sc);
            if sidecar::read(new).ok().flatten().is_none() {
                return Err(io::Error::other("the edit could not be written"));
            }
        }
        _ => sidecar::write(new, &sc)?,
    }
    sidecar::remove(old)?;
    Ok(true)
}

impl App {
    /// Before `old` is renamed: an export of it refuses (it reads the file and names its result
    /// after it); an editor open on it settles and closes (its edit is written under the old
    /// name and moved with the video). `Err` with the words to show when the rename must wait.
    /// `Ok(true)` when the editor was open in front (it opens again after).
    pub fn video_edit_before_rename(
        &mut self,
        old: &Path,
        old_real: &Path,
    ) -> Result<bool, String> {
        let on = |e: &Editor| e.path == old || e.path == old_real;
        if self
            .slot()
            .editor
            .as_ref()
            .is_some_and(|e| on(e) && e.exporting())
        {
            let ui = self.ui();
            return Err(ui.global::<crate::Strings>().get_export_busy_edit().into());
        }
        if !self.slot().editor.as_ref().is_some_and(on) {
            return Ok(false);
        }
        let in_front = self.front_editor().is_some();
        self.stash_editor();
        let ui = self.ui();
        ui.global::<VideoEditState>().set_open(false);
        ui.global::<VideoEditState>().set_sheet_open(false);
        Ok(in_front)
    }

    /// After `old` was renamed to `new`: its edit moves along, the lists kept in memory under
    /// the old name are dropped (the sidecar has the edit), and an editor that was open in
    /// front opens again on the new name.
    pub fn video_edit_after_rename(
        &mut self,
        old: &Path,
        old_real: &Path,
        new: &Path,
        reopen: bool,
    ) {
        let new_real = crate::folder::canonical(new);
        let store = edit_store();
        for (from, to) in [(old, new), (old_real, new_real.as_path())] {
            // Not renamed after all (the rename failed): only the editor opens again.
            if from == to {
                continue;
            }
            match move_edit(store, from, to) {
                Ok(_) => {}
                Err(e) => tracing::warn!("edit of {} not moved: {e}", from.display()),
            }
        }
        for p in [old, old_real] {
            self.drop_kept(p);
            crate::windows::each_other_app(|a| a.drop_kept(p));
        }
        if let Some((want, _)) = self.slot_mut().want_edit.as_mut()
            && (want == old || want == old_real)
        {
            *want = new_real.clone();
        }
        if reopen {
            self.video_edit_open();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_videoedit::{AudioClip, ClipKind};

    #[test]
    fn a_renamed_video_takes_its_edit_its_takes_and_its_row_along() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("trip.mp4");
        let new = dir.path().join("holiday.mp4");
        std::fs::write(&old, b"video").unwrap();
        let store: &'static EditStore = Box::leak(Box::new(EditStore::with_debounce(
            dir.path().join("data").join(EDITS_FILE),
            Duration::from_secs(3600),
        )));
        // An edit with a take in the hidden folder and a dropped file beside the video.
        let (take, rel) = super::super::record::take_path(&old, "20261016-120000");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        std::fs::write(&take, b"RIFF").unwrap();
        let mut edl = EditList::new(60.0);
        edl.split(20.0);
        edl.edit_audio(|a| {
            a.add(AudioClip::new(rel.clone(), 1.0, 5.0, ClipKind::Recording));
            a.add(AudioClip::new("music.wav", 3.0, 30.0, ClipKind::Imported));
            true
        });
        let mut sc = Sidecar::new(&edl, EditState::Editing);
        sc.exported = Some("x".into());
        // A save still waiting under the old name.
        store.schedule(&old, sc);
        assert!(sidecar::read(&old).unwrap().is_none(), "not written yet");

        std::fs::rename(&old, &new).unwrap();
        assert!(move_edit(Some(store), &old, &new).unwrap());

        assert!(
            sidecar::read(&old).unwrap().is_none(),
            "nothing left under the old name"
        );
        assert!(!sidecar::files_dir(&old).exists());
        let moved = sidecar::read(&new).unwrap().expect("the edit moved");
        assert_eq!(moved.exported.as_deref(), Some("x"));
        let list = moved.edit_list().unwrap();
        assert_eq!(list.kept_ranges(), vec![(0.0, 60.0)]);
        assert_eq!(list.segments().len(), 2);
        let clips = &list.audio().clips;
        let take_clip = clips
            .iter()
            .find(|c| c.kind == ClipKind::Recording)
            .unwrap();
        assert_eq!(
            take_clip.file,
            PathBuf::from(".holiday.mp4.vuna-edit/takes/take-20261016-120000.wav")
        );
        assert!(
            dir.path().join(&take_clip.file).is_file(),
            "the take is there"
        );
        let music = clips.iter().find(|c| c.kind == ClipKind::Imported).unwrap();
        assert_eq!(music.file, PathBuf::from("music.wav"), "other files stay");
        // The row moved too.
        assert!(store.contains(&new) && !store.contains(&old));
        // A video without an edit has nothing to move.
        let plain = dir.path().join("plain.mp4");
        assert!(!move_edit(Some(store), &plain, &dir.path().join("p2.mp4")).unwrap());
    }

    #[test]
    fn an_edit_already_under_the_new_name_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("a.mp4"), dir.path().join("b.mp4"));
        let mut edl = EditList::new(10.0);
        edl.split(5.0);
        sidecar::write(&old, &Sidecar::new(&edl, EditState::Editing)).unwrap();
        let theirs = Sidecar::new(&EditList::new(20.0), EditState::Archived);
        sidecar::write(&new, &theirs).unwrap();
        assert!(!move_edit(None, &old, &new).unwrap());
        assert_eq!(
            sidecar::read(&new).unwrap().unwrap().state,
            EditState::Archived
        );
        assert!(sidecar::read(&old).unwrap().is_some(), "kept where it was");
    }

    #[test]
    fn only_clips_in_the_videos_own_folder_are_pointed_elsewhere() {
        let mut edl = EditList::new(10.0);
        edl.edit_audio(|a| {
            a.add(AudioClip::new(
                ".a.mp4.vuna-edit/takes/t.wav",
                1.0,
                0.0,
                ClipKind::Recording,
            ));
            a.add(AudioClip::new(
                ".a.mp4.vuna-edit2/x.wav",
                1.0,
                2.0,
                ClipKind::Imported,
            ));
            a.add(AudioClip::new(
                "/abs/.a.mp4.vuna-edit/y.wav",
                1.0,
                4.0,
                ClipKind::Imported,
            ));
            true
        });
        let mut sc = Sidecar::new(&edl, EditState::Editing);
        assert!(rewrite_clips(
            &mut sc,
            Path::new("/v/a.mp4"),
            Path::new("/v/b.mp4")
        ));
        let files: Vec<PathBuf> = sc
            .audio
            .unwrap()
            .clips
            .into_iter()
            .map(|c| c.file)
            .collect();
        assert_eq!(
            files,
            vec![
                PathBuf::from(".b.mp4.vuna-edit/takes/t.wav"),
                PathBuf::from(".a.mp4.vuna-edit2/x.wav"),
                PathBuf::from("/abs/.a.mp4.vuna-edit/y.wav"),
            ]
        );
    }
}
