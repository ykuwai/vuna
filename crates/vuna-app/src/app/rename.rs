//! Renaming a video file from the UI.

use super::*;

impl App {
    /// [`App::rename_file`], telling the user in the center of the window when it can't be done.
    /// True when the file was renamed.
    pub fn rename_file_or_explain(&mut self, old: &Path, new_name: &str) -> bool {
        match self.rename_file(old, new_name) {
            Ok(_) => true,
            Err(e) => {
                let ui = self.ui();
                let strings = ui.global::<crate::Strings>();
                let message = match e {
                    RenameError::Invalid => strings.get_name_invalid().to_string(),
                    RenameError::Exists => strings.get_name_exists().to_string(),
                    RenameError::Io(e) => e,
                };
                self.note_error(message);
                false
            }
        }
    }

    /// Renames a video file from inside vuna. Tabs showing it keep playing; the library, the
    /// folder list and Home follow the new name. On Windows an open file can't be renamed, so
    /// those tabs briefly close the file and reopen it at the same position.
    pub fn rename_file(&mut self, old: &Path, new_name: &str) -> Result<PathBuf, RenameError> {
        let new_name = renamed_file_name(old, new_name, cfg!(windows))?;
        let new = old.with_file_name(&new_name);
        if new == old {
            return Ok(new);
        }
        if new.exists() {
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
        let reopen = cfg!(windows);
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
            // Put the stopped tabs back where they were.
            for &(i, position, paused) in &resume {
                self.tabs[i].apply(PlayerCommand::Open {
                    path: old.to_path_buf(),
                    start: Some(position),
                });
                if paused {
                    self.tabs[i].apply(PlayerCommand::Pause);
                }
            }
            return Err(RenameError::Io(e.to_string()));
        }
        for &i in &holders {
            let tab = &mut self.tabs[i];
            tab.path = Some(new.clone());
            tab.reset_thumbnails();
            tab.title_override = new.file_stem().map(|s| s.to_string_lossy().into_owned());
        }
        for (i, position, paused) in resume {
            self.tabs[i].mpv_path = Some(new.clone());
            self.tabs[i].apply(PlayerCommand::Open {
                path: new.clone(),
                start: Some(position),
            });
            if paused {
                self.tabs[i].apply(PlayerCommand::Pause);
            }
        }
        if let Some(lib) = &self.library
            && let Err(e) = lib.rename_path(old, &new)
        {
            tracing::warn!("rename_path: {e}");
        }
        // A playlist being played through keeps the file under its new name.
        for tab in &mut self.tabs {
            if let Some(ctx) = &mut tab.context {
                for p in ctx.paths.iter_mut().filter(|p| *p == old) {
                    *p = new.clone();
                }
            }
        }
        // Re-list the folder and refresh Home.
        *self.folder.locked() = None;
        self.refresh_history();
        self.sync();
        Ok(new)
    }
}

/// The file name for renaming `old` to what the user typed. The row shows the name without its
/// extension, so the original extension is kept unless the typed name already ends in a video
/// or subtitle extension ("Ep.1 Pilot" keeps ".mp4"; "Ep.1.mkv" is taken as typed).
pub fn renamed_file_name(old: &Path, typed: &str, windows: bool) -> Result<String, RenameError> {
    let typed = typed.trim();
    if typed.is_empty() || typed == "." || typed == ".." || typed.contains(['/', '\\']) {
        return Err(RenameError::Invalid);
    }
    if windows && typed.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err(RenameError::Invalid);
    }
    let Some(ext) = old.extension().and_then(|e| e.to_str()) else {
        return Ok(typed.to_owned());
    };
    let has_media_extension = Path::new(typed)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            crate::folder::kinds::is_media_extension(e)
                || SUBTITLE_EXTENSIONS
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(e))
        });
    Ok(if has_media_extension {
        typed.to_owned()
    } else {
        format!("{typed}.{ext}")
    })
}

#[derive(Debug)]
pub enum RenameError {
    Invalid,
    Exists,
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(old: &str, typed: &str) -> Result<String, RenameError> {
        renamed_file_name(Path::new(old), typed, false)
    }

    #[test]
    fn rename_keeps_the_extension_unless_a_media_one_is_typed() {
        assert_eq!(name("/v/ep1.mp4", "Ep.1 Pilot").unwrap(), "Ep.1 Pilot.mp4");
        assert_eq!(name("/v/ep1.mp4", "lesson 1.2").unwrap(), "lesson 1.2.mp4");
        assert_eq!(name("/v/ep1.mp4", "  Intro  ").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.mp4").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.MKV").unwrap(), "Intro.MKV");
        assert_eq!(
            name("/v/ep1.en.srt", "Intro.ja.srt").unwrap(),
            "Intro.ja.srt"
        );
        assert_eq!(name("/v/noext", "New name").unwrap(), "New name");
    }

    #[test]
    fn rename_rejects_paths_and_empty_names() {
        for bad in ["", "   ", ".", "..", "a/b", "a\\b"] {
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
}
