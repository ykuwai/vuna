//! Renaming a video or photo file from the UI.

use super::*;

impl App {
    /// The words for why a rename failed, in the user's language.
    pub fn rename_error_text(&self, error: &RenameError) -> String {
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        match error {
            RenameError::Invalid => strings.get_name_invalid().to_string(),
            RenameError::Reserved => strings.get_name_reserved().to_string(),
            RenameError::TooLong => strings.get_name_too_long().to_string(),
            RenameError::Exists => strings.get_name_exists().to_string(),
            RenameError::Missing => strings.get_rename_missing().to_string(),
            RenameError::Denied => strings.get_rename_denied().to_string(),
            RenameError::InUse => strings.get_folder_in_use().to_string(),
            RenameError::Io(e) => e.clone(),
        }
    }

    /// [`App::rename_file`], telling the user in the center of the window when it can't be done.
    /// True when the file was renamed.
    pub fn rename_file_or_explain(&mut self, old: &Path, new_name: &str) -> bool {
        match self.rename_file(old, new_name) {
            Ok(_) => true,
            Err(e) => {
                let message = self.rename_error_text(&e);
                self.note_error(message);
                false
            }
        }
    }

    /// Renames a video or photo file from inside vuna. Tabs showing it keep playing; the
    /// library, the folder list and Home follow the new name. On Windows an open file can't be
    /// renamed, so those tabs briefly close the file and reopen it at the same position.
    /// A file that already has the new name is never replaced.
    pub fn rename_file(&mut self, old: &Path, new_name: &str) -> Result<PathBuf, RenameError> {
        let new_name = renamed_file_name(old, new_name, cfg!(windows))?;
        let new = old.with_file_name(&new_name);
        if new == old {
            return Ok(new);
        }
        let result = self.move_file(old, &new)?;
        if rename_sidecars(old, &new) {
            self.note_error(
                self.ui()
                    .global::<crate::Strings>()
                    .get_sidecars_not_renamed(),
            );
        }
        Ok(result)
    }

    /// Renames the folder `old` to `typed` (a name without a path), in the same place. Nothing is
    /// replaced; a folder with a video open from it is left alone (an open file would keep a
    /// system from renaming it, and the tab would lose its file). The library, the saved folders,
    /// the pages of the tabs and the lists follow.
    pub fn rename_folder(&mut self, old: &Path, typed: &str) -> Result<PathBuf, RenameError> {
        let name = folder_name(typed)?;
        let new = old.with_file_name(&name);
        if new == old {
            return Ok(new);
        }
        // Only a change of case may name what is there already.
        let same_place =
            new.to_string_lossy().to_lowercase() == old.to_string_lossy().to_lowercase();
        if !same_place && std::fs::symlink_metadata(&new).is_ok() {
            return Err(RenameError::Exists);
        }
        let old_real = crate::folder::canonical(old);
        let inside = |p: &Path| p.starts_with(old) || p.starts_with(&old_real);
        let open = self.tabs.iter().any(|t| {
            t.path.as_deref().is_some_and(&inside) || t.mpv_path.as_deref().is_some_and(&inside)
        }) || self
            .overlay_video
            .as_ref()
            .and_then(|ov| ov.tab.path.as_deref())
            .is_some_and(&inside);
        if open {
            return Err(RenameError::InUse);
        }
        if let Err(e) = std::fs::rename(old, &new) {
            return Err(RenameError::from_io(&e));
        }
        if let Some(lib) = &self.library {
            let new_real = crate::folder::canonical(&new);
            for (from, to) in [
                (old, new.as_path()),
                (old_real.as_path(), new_real.as_path()),
            ] {
                if let Err(e) = lib.rename_folder(from, to) {
                    tracing::warn!("rename_folder: {e}");
                }
            }
        }
        for tab in &mut self.browse {
            tab.folder_renamed(old, &new);
        }
        if let crate::home::Page::Folder(p) = &mut self.page
            && let Ok(rest) = p.strip_prefix(old)
        {
            *p = new.join(rest);
        }
        crate::folder::media_tree::shared().forget_under(old);
        self.tree_children.locked().clear();
        *self.folder.locked() = None;
        self.refresh_history();
        self.sync();
        Ok(new)
    }

    /// Moves a video or photo file to `new` (another name, or another folder on the same
    /// drive), as a rename does: tabs showing it keep playing, the library and Home follow, and
    /// its edit (sidecar, takes, its row on the Video editing page) goes with it. A file at
    /// `new` is never replaced; a move the system refuses (another drive) changes nothing.
    pub fn move_file(&mut self, old: &Path, new: &Path) -> Result<PathBuf, RenameError> {
        let new = new.to_path_buf();
        if name_taken(old, &new) {
            return Err(RenameError::Exists);
        }
        let holders: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| self.tabs[i].path.as_deref() == Some(old))
            .collect();
        // Everything of ours that may hold the file open lets go first: the seek-bar preview
        // and a scene scan (and, on Windows, where open files can't be renamed, the player).
        for &i in &holders {
            self.tabs[i].reset_thumbnails();
            self.tabs[i].scenes = None;
        }
        // The library records canonical paths: the file as the listing spells it (a symlinked
        // folder, a relative path) may not be the one it knows.
        let old_real = crate::folder::canonical(old);
        // The video editor: an export of the file waits, an editor on it writes its edit and
        // closes (it moves with the file below, and opens again after).
        let reopen_editor = self
            .video_edit_before_rename(old, &old_real)
            .map_err(RenameError::Io)?;
        let reopen = cfg!(windows);
        // The video playing over a page lets go of the file too; the sequence plays it again
        // under its new name, from where it was left.
        if self
            .overlay_video
            .as_ref()
            .and_then(|ov| ov.tab.path.as_deref())
            .is_some_and(|p| p == old || p == old_real)
        {
            if let Some(ov) = self.overlay_video.as_mut() {
                ov.tab.reset_thumbnails();
                ov.tab.scenes = None;
            }
            if reopen {
                self.overlay_video_stop();
            }
        }
        // The music player holds its song open as a tab does (it is not one of `tabs`).
        let mut music_resume = None;
        if reopen
            && let Some(tab) = self.music.tab.as_mut()
            && (tab.path.as_deref() == Some(old) || tab.mpv_path.as_deref() == Some(old))
        {
            music_resume = Some((tab.state.position, tab.state.paused));
            tab.apply(PlayerCommand::Stop);
        }
        let mut resume = Vec::new();
        if reopen {
            // A sleeping tab has no player holding the file; it wakes with the new name.
            for &i in holders.iter().filter(|&&i| !self.tabs[i].asleep()) {
                let st = &self.tabs[i].state;
                resume.push((i, st.position, st.paused));
                self.tabs[i].apply(PlayerCommand::Stop);
            }
        }
        if let Err(e) = std::fs::rename(old, &new) {
            // The editor closed for the rename opens again on the file as it is.
            self.video_edit_after_rename(old, &old_real, old, reopen_editor);
            self.music_reopen_after_rename(old, music_resume);
            // Put the stopped tabs back where they were.
            for &(i, position, paused) in &resume {
                self.tabs[i].sync_audio_view();
                self.tabs[i].apply(PlayerCommand::Open {
                    path: old.to_path_buf(),
                    start: Some(position),
                });
                if paused {
                    self.tabs[i].apply(PlayerCommand::Pause);
                }
            }
            return Err(RenameError::from_io(&e));
        }
        for &i in &holders {
            let tab = &mut self.tabs[i];
            tab.mpv_file_renamed(old, &new);
            tab.path = Some(new.clone());
            tab.reset_thumbnails();
            tab.title_override = Some(crate::folder::stem_title(&new));
            // x.mp3 renamed x.mp4 is a video now: what was read of the song goes.
            if !tab.is_audio() {
                tab.audio = None;
            }
        }
        self.music_reopen_after_rename(&new, music_resume);
        for (i, position, paused) in resume {
            self.tabs[i].set_mpv_path(Some(new.clone()));
            // The new name may be another kind (x.mp3 to x.mp4): the load's per-file options
            // follow it.
            self.tabs[i].sync_audio_view();
            self.tabs[i].apply(PlayerCommand::Open {
                path: new.clone(),
                start: Some(position),
            });
            if paused {
                self.tabs[i].apply(PlayerCommand::Pause);
            }
        }
        if let Some(lib) = &self.library {
            let new_real = crate::folder::canonical(&new);
            for (from, to) in [
                (old, new.as_path()),
                (old_real.as_path(), new_real.as_path()),
            ] {
                if let Err(e) = lib.rename_path(from, to) {
                    tracing::warn!("rename_path: {e}");
                }
            }
        }
        self.follow_rename(old, &new);
        // The edit (its sidecar, its takes, its row on the Video editing page) follows.
        self.video_edit_after_rename(old, &old_real, &new, reopen_editor);
        // Re-list the folder and refresh Home.
        *self.folder.locked() = None;
        self.refresh_history();
        self.sync();
        Ok(new)
    }

    /// The music player's song, stopped for a rename where open files can't be renamed
    /// (Windows), plays again from `path` where it was, as it was.
    fn music_reopen_after_rename(&mut self, path: &Path, resume: Option<(f64, bool)>) {
        let (Some((position, paused)), Some(tab)) = (resume, self.music.tab.as_mut()) else {
            return;
        };
        tab.set_mpv_path(Some(path.to_path_buf()));
        tab.apply(PlayerCommand::Open {
            path: path.to_path_buf(),
            start: Some(position),
        });
        if paused {
            tab.apply(PlayerCommand::Pause);
        }
    }

    /// Everything of the window's own that is keyed by the old path moves to the new one.
    fn follow_rename(&mut self, old: &Path, new: &Path) {
        // A playlist being played through keeps the file under its new name.
        for tab in &mut self.tabs {
            if let Some(ctx) = &mut tab.context {
                ctx.renamed(old, new);
            }
        }
        for p in self.queue.iter_mut().filter(|p| *p == old) {
            *p = new.to_path_buf();
        }
        // The music player's Up next too.
        if let Some(mut info) = self.music.info.remove(old) {
            info.path = new.to_path_buf();
            self.music.info.insert(new.to_path_buf(), info);
        }
        self.music.queue.renamed(old, new);
        self.music.changed();
        for (p, _) in self.closed_tabs.iter_mut().filter(|(p, _)| *p == old) {
            *p = new.to_path_buf();
        }
        if let Some(at) = self.preview_left_at.remove(old) {
            self.preview_left_at.insert(new.to_path_buf(), at);
        }
        // A photo keeps its picture: the one in memory and the one on disk are re-keyed, so the
        // card shows no placeholder while the thumbnail would be made again.
        self.rename_in_viewers(old, new);
        self.view.photos.borrow_mut().renamed(old, new);
        crate::photo::thumbs::rename_cached(old, new);
        crate::dupes::get().renamed(old, new);
        // The play pages (the layers of the browse tabs, the video over a page, the song) follow.
        self.play_page_renamed(old, new);
    }
}

/// Folder names containing colons are rejected on every platform.
fn folder_name(typed: &str) -> Result<String, RenameError> {
    if typed.contains(':') {
        return Err(RenameError::Invalid);
    }
    renamed_file_name(Path::new("name"), typed, cfg!(windows))
}

/// Move recognized external subtitles and lyrics without replacing existing files. A hard link
/// reserves the destination atomically; only after that succeeds is the original removed.
/// Returns true if any matching sidecar could not be moved.
fn rename_sidecars(old: &Path, new: &Path) -> bool {
    let (Some(old_stem), Some(new_stem), Some(dir)) = (
        old.file_stem().and_then(|s| s.to_str()),
        new.file_stem().and_then(|s| s.to_str()),
        old.parent(),
    ) else {
        return false;
    };
    if old_stem == new_stem {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut skipped = false;
    for entry in entries {
        let Ok(entry) = entry else {
            skipped = true;
            continue;
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(suffix) = name
            .strip_prefix(old_stem)
            .and_then(|s| s.strip_prefix('.'))
        else {
            continue;
        };
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if ![
            "srt", "vtt", "lrc", "ass", "ssa", "sub", "idx", "smi", "sami", "sup", "ttml", "dfxp",
        ]
        .iter()
        .any(|e| ext.eq_ignore_ascii_case(e))
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let dest = new.with_file_name(format!("{new_stem}.{suffix}"));
        if name_taken(&path, &dest) {
            skipped = true;
            continue;
        }
        if is_same_file(&path, &dest) {
            if std::fs::rename(&path, &dest).is_err() {
                skipped = true;
            }
        } else if std::fs::hard_link(&path, &dest).is_err() {
            skipped = true;
        } else if std::fs::remove_file(&path).is_err() {
            let _ = std::fs::remove_file(&dest);
            skipped = true;
        }
    }
    skipped
}

/// The longest file name the file systems of the three systems take: 255 bytes on Linux and
/// macOS, 255 UTF-16 units on Windows.
const NAME_LIMIT: usize = 255;

/// Names Windows keeps for devices, with or without an extension ("CON.txt" is as bad as "CON").
const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// The file name for renaming `old` to what the user typed. The row shows the name without its
/// extension, and the original extension always stays ("Ep.1 Pilot" becomes "Ep.1 Pilot.mp4";
/// typing another extension adds it to the name, it never replaces the file's). `windows`
/// applies the stricter rules of Windows (the caller passes `cfg!(windows)`).
pub fn renamed_file_name(old: &Path, typed: &str, windows: bool) -> Result<String, RenameError> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(['/', '\\', '\0']) || typed.chars().all(|c| c == '.') {
        return Err(RenameError::Invalid);
    }
    if windows && typed.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err(RenameError::Invalid);
    }
    if windows && typed.chars().any(char::is_control) {
        return Err(RenameError::Invalid);
    }
    let name = match old.extension().and_then(|e| e.to_str()) {
        None => typed.to_owned(),
        // The extension is not the user's to change: it is added unless the typed name already
        // ends in it ("Intro.mp4" on an mp4 stays "Intro.mp4"; "Intro.mkv" becomes "Intro.mkv.mp4").
        Some(ext) => {
            let dotted = format!(".{ext}");
            let ends_in_it = typed.len() > dotted.len()
                && typed
                    .get(typed.len() - dotted.len()..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(&dotted));
            if ends_in_it {
                typed.to_owned()
            } else {
                format!("{typed}.{ext}")
            }
        }
    };
    if windows {
        // Windows drops a trailing dot or space silently, which would name another file.
        if name.ends_with(['.', ' ']) {
            return Err(RenameError::Invalid);
        }
        let stem = name.split('.').next().unwrap_or_default().trim_end();
        if WINDOWS_RESERVED
            .iter()
            .any(|r| r.eq_ignore_ascii_case(stem))
        {
            return Err(RenameError::Reserved);
        }
    }
    let length = if windows {
        name.encode_utf16().count()
    } else {
        name.len()
    };
    if length > NAME_LIMIT {
        return Err(RenameError::TooLong);
    }
    Ok(name)
}

/// Whether `a` and `b` are one file under two spellings (a rename that only changes the case
/// of a name on a case-insensitive file system).
fn is_same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
}

/// Whether the name `new` is taken in its folder by something that is not `old` itself. A file
/// is never overwritten; a dangling symbolic link counts as taken. Only a change of letter case
/// that leads back to the same file passes (a case-insensitive file system).
fn name_taken(old: &Path, new: &Path) -> bool {
    if std::fs::symlink_metadata(new).is_err() {
        return false;
    }
    let key = |p: &Path| p.file_name().map(|n| name_key(&n.to_string_lossy()));
    !(key(old) == key(new) && is_same_file(old, new))
}

/// A file name as the file systems of macOS and Windows compare it: composed (macOS keeps "が"
/// as "か" and a combining mark, an input method types it whole) and lowercase.
pub(crate) fn name_key(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(name)
        .to_lowercase()
}

/// The same text, composed alike ("が" typed whole or kept as "か" and its mark).
pub(crate) fn same_text(a: &str, b: &str) -> bool {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    nfc.normalize(a) == nfc.normalize(b)
}

#[derive(Debug)]
pub enum RenameError {
    /// Empty, a path, or a character the system doesn't take in a file name.
    Invalid,
    /// A name Windows keeps for devices.
    Reserved,
    TooLong,
    Exists,
    /// The file is not there any more.
    Missing,
    /// The folder or the file may not be changed.
    Denied,
    /// A folder with a video open from it (a tab, the video over a page).
    InUse,
    Io(String),
}

impl RenameError {
    fn from_io(e: &std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::PermissionDenied => RenameError::Denied,
            std::io::ErrorKind::NotFound => RenameError::Missing,
            std::io::ErrorKind::AlreadyExists => RenameError::Exists,
            _ => RenameError::Io(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(old: &str, typed: &str) -> Result<String, RenameError> {
        renamed_file_name(Path::new(old), typed, false)
    }

    fn win(old: &str, typed: &str) -> Result<String, RenameError> {
        renamed_file_name(Path::new(old), typed, true)
    }

    #[test]
    fn folder_names_reject_colons() {
        assert!(matches!(folder_name("a:b"), Err(RenameError::Invalid)));
    }

    #[test]
    fn sidecars_follow_and_collisions_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("film.mp4");
        let new = dir.path().join("new.mp4");
        for name in [
            "film.srt",
            "film.ja.vtt",
            "film.lrc",
            "film-extra.srt",
            "new.lrc",
        ] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        assert!(rename_sidecars(&old, &new));
        assert!(dir.path().join("new.srt").exists());
        assert!(dir.path().join("new.ja.vtt").exists());
        assert!(dir.path().join("film.lrc").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("new.lrc")).unwrap(),
            "new.lrc"
        );
        assert!(dir.path().join("film-extra.srt").exists());
    }

    #[test]
    fn rename_always_keeps_the_extension() {
        assert_eq!(name("/v/ep1.mp4", "Ep.1 Pilot").unwrap(), "Ep.1 Pilot.mp4");
        assert_eq!(name("/v/ep1.mp4", "lesson 1.2").unwrap(), "lesson 1.2.mp4");
        assert_eq!(name("/v/ep1.mp4", "  Intro  ").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.mp4").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.MP4").unwrap(), "Intro.MP4");
        assert_eq!(name("/v/ep1.mp4", "Intro.mkv").unwrap(), "Intro.mkv.mp4");
        assert_eq!(
            name("/v/ep1.en.srt", "Intro.ja.srt").unwrap(),
            "Intro.ja.srt"
        );
        assert_eq!(name("/v/noext", "New name").unwrap(), "New name");
        assert_eq!(name("/p/a.jpg", "旅行 1日目").unwrap(), "旅行 1日目.jpg");
    }

    #[test]
    fn rename_rejects_paths_and_empty_names() {
        for bad in ["", "   ", ".", "..", "...", "a/b", "a\\b", "a\0b"] {
            assert!(
                matches!(name("/v/a.mp4", bad), Err(RenameError::Invalid)),
                "{bad:?}"
            );
        }
        assert!(matches!(
            renamed_file_name(Path::new("C:/v/a.mp4"), "a:b", true),
            Err(RenameError::Invalid)
        ));
        assert!(renamed_file_name(Path::new("/v/a.mp4"), "a:b", false).is_ok());
    }

    #[test]
    fn windows_refuses_what_it_cannot_store() {
        for bad in ["a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "tab\there"] {
            assert!(
                matches!(win("C:/v/a.mp4", bad), Err(RenameError::Invalid)),
                "{bad:?}"
            );
        }
        // The same names are fine elsewhere.
        assert!(name("/v/a.mp4", "a*b").is_ok());
        assert!(name("/v/a.mp4", "a?b").is_ok());
    }

    #[test]
    fn windows_device_names_are_reserved_with_any_extension() {
        for bad in ["CON", "con", "Nul", "aux.txt", "COM1", "lpt9", "PRN.mp4"] {
            assert!(
                matches!(win("C:/v/a.mp4", bad), Err(RenameError::Reserved)),
                "{bad:?}"
            );
        }
        // Only the whole first part counts.
        for ok in ["CONSOLE", "COM10", "my con", "LPT0", "A.CON"] {
            assert!(win("C:/v/a.mp4", ok).is_ok(), "{ok:?}");
        }
        assert!(name("/v/a.mp4", "CON").is_ok());
    }

    #[test]
    fn windows_does_not_take_a_trailing_dot_or_space() {
        // A file without an extension has nothing appended after the typed name.
        assert!(matches!(win("C:/v/a", "name."), Err(RenameError::Invalid)));
        assert!(win("C:/v/a.mp4", "name.").is_ok());
        assert!(name("/v/a", "name.").is_ok());
    }

    #[test]
    fn a_name_has_a_length_limit_in_the_unit_of_the_system() {
        // 251 letters and ".mp4" make 255 bytes.
        assert!(name("/v/a.mp4", &"a".repeat(251)).is_ok());
        assert!(matches!(
            name("/v/a.mp4", &"a".repeat(252)),
            Err(RenameError::TooLong)
        ));
        // 90 characters of 3 bytes: 274 bytes with the extension, 94 units on Windows.
        let japanese = "あ".repeat(90);
        assert!(matches!(
            name("/v/a.mp4", &japanese),
            Err(RenameError::TooLong)
        ));
        assert!(win("C:/v/a.mp4", &japanese).is_ok());
    }

    #[test]
    fn a_taken_name_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        assert!(name_taken(&a, &b));
        assert!(!name_taken(&a, &dir.join("c.mp4")));
        // A dangling link holds its name too.
        #[cfg(unix)]
        {
            let link = dir.join("link.mp4");
            std::os::unix::fs::symlink(dir.join("nowhere.mp4"), &link).unwrap();
            assert!(name_taken(&a, &link));
        }
    }

    #[test]
    fn only_a_case_change_of_the_same_file_may_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (a, upper) = (dir.join("a.mp4"), dir.join("A.MP4"));
        std::fs::write(&a, "a").unwrap();
        // Where the file system folds case, "A.MP4" is the file itself and may be renamed to;
        // where it does not, the name is simply free.
        assert!(!name_taken(&a, &upper));
        // Two files whose names differ only in case are two files (a case-sensitive system).
        if std::fs::write(&upper, "u").is_ok() && std::fs::read_to_string(&a).unwrap() == "a" {
            assert!(name_taken(&a, &upper));
        }
    }

    #[test]
    fn names_compare_composed_and_in_any_case() {
        // "が" as macOS keeps it (か and a combining mark) and as an input method types it.
        let (nfd, nfc) = ("\u{304b}\u{3099}", "\u{304c}");
        assert_eq!(name_key(nfd), name_key(nfc));
        assert_eq!(name_key("Clip.MP4"), name_key("clip.mp4"));
        assert!(same_text(nfd, nfc));
        assert!(!same_text("Clip", "clip"));
    }

    #[test]
    fn a_name_composed_otherwise_is_not_taken_by_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("\u{304b}\u{3099}.mp4");
        std::fs::write(&old, b"x").unwrap();
        let new = dir.path().join("\u{304c}.mp4");
        // On APFS both names lead to the one file: it is not "taken" by another.
        if std::fs::symlink_metadata(&new).is_ok() {
            assert!(!name_taken(&old, &new));
        }
        // Another file of a name that differs only in case is taken where the system folds case.
        let other = dir.path().join("Other.mp4");
        std::fs::write(&other, b"y").unwrap();
        assert!(name_taken(&old, &other));
    }

    #[test]
    fn io_errors_are_told_apart() {
        use std::io::{Error, ErrorKind};
        assert!(matches!(
            RenameError::from_io(&Error::from(ErrorKind::PermissionDenied)),
            RenameError::Denied
        ));
        assert!(matches!(
            RenameError::from_io(&Error::from(ErrorKind::NotFound)),
            RenameError::Missing
        ));
        assert!(matches!(
            RenameError::from_io(&Error::from(ErrorKind::AlreadyExists)),
            RenameError::Exists
        ));
        assert!(matches!(
            RenameError::from_io(&Error::other("boom")),
            RenameError::Io(_)
        ));
    }
}
