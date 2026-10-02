//! Chapters and bookmarks of the video in front, scene detection, and saving where the video was left.

use super::*;

impl App {
    /// Once the title and duration are known, store them with the file.
    pub(super) fn record_details(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for tab in &mut self.tabs {
            if tab.details_recorded || !tab.state_is_current() {
                continue;
            }
            let (Some(id), Some(media)) = (&tab.media, &tab.state.media) else {
                continue;
            };
            let Some(duration) = media.duration.filter(|d| *d > 0.0) else {
                continue;
            };
            if media.path.as_os_str().is_empty() {
                continue;
            }
            if let Err(e) = lib.record_open(id, &media.path, &media.title, Some(duration)) {
                tracing::warn!("record_open: {e}");
            }
            tab.details_recorded = true;
        }
    }

    /// Saves the position of every tab: always when `force`, otherwise every few seconds while
    /// a tab plays (in the background too) and once when its playback pauses.
    pub fn save_position(&mut self, force: bool) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for tab in self.tabs.iter_mut() {
            let Some(id) = tab.media.clone() else {
                continue;
            };
            if !tab.state_is_current() {
                continue;
            }
            let st = &tab.state;
            let Some(duration) = st.media.as_ref().and_then(|m| m.duration) else {
                continue;
            };
            let due = force
                || (!st.paused && tab.last_saved.elapsed() >= SAVE_EVERY)
                || (st.paused && !tab.saved_while_paused);
            if !due || st.position <= 0.0 {
                continue;
            }
            let position = if st.eof { duration } else { st.position };
            match lib.save_position(&id, position, Some(duration), !tab.session_started) {
                Ok(()) => {
                    tab.session_started = true;
                    tab.last_saved = Instant::now();
                    tab.saved_while_paused = st.paused;
                }
                Err(e) => tracing::warn!("save_position: {e}"),
            }
        }
    }

    /// "Create chapters from scene changes": scan the visible video in the background. Cuts are
    /// saved as scene bookmarks while they stream in. Once per video (D-039).
    pub fn detect_scenes(&mut self) {
        let tab = self.tab();
        let (Some(path), Some(_)) = (tab.path.clone(), tab.media.clone()) else {
            return;
        };
        if tab.scenes.is_some() || tab.scenes_done {
            return;
        }
        let events: Arc<Mutex<Vec<vuna_player::SceneEvent>>> = Arc::default();
        let sink = events.clone();
        let ui = self.ui.clone();
        let detector = match vuna_player::SceneDetector::start(&path, move |e| {
            sink.locked().push(e);
            notify::tick(&ui);
        }) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("scene detection: {e}");
                return;
            }
        };
        self.tab_mut().scenes_outcome = crate::tab::SceneOutcome::None;
        self.tab_mut().scenes_made = None;
        self.tab_mut().scenes = Some(crate::tab::SceneScan {
            _detector: detector,
            events,
            cuts: Vec::new(),
            progress: 0.0,
            saved_cuts: 0,
        });
        self.sync();
    }

    pub(super) fn drain_scenes(&mut self) {
        let lib = self.library.clone();
        for tab in &mut self.tabs {
            let Some(scan) = tab.scenes.as_mut() else {
                continue;
            };
            let events: Vec<vuna_player::SceneEvent> = std::mem::take(&mut *scan.events.locked());
            let mut done = false;
            for e in events {
                match e {
                    vuna_player::SceneEvent::Cut(t) => scan.cuts.push(t),
                    vuna_player::SceneEvent::Progress(p) => scan.progress = p,
                    vuna_player::SceneEvent::Done => done = true,
                }
            }
            // The detector sends its chapters when the scan has read the whole file, and
            // `Progress(1.0)` right after them. A scan that failed sends only `Done`: it must
            // neither replace the chapters (old ones stay) nor count as made.
            let completed = done && scan.progress >= 1.0;
            if (scan.cuts.len() != scan.saved_cuts || completed)
                && let (Some(lib), Some(media)) = (&lib, &tab.media)
            {
                let cuts = crate::tab::chapter_cuts(
                    &scan.cuts,
                    tab.state.duration(),
                    &crate::tab::kept_marks(&tab.bookmarks),
                );
                match lib.replace_scene_bookmarks(media, &cuts) {
                    Ok(_) => {
                        scan.saved_cuts = scan.cuts.len();
                        if completed {
                            tab.scenes_made = Some(cuts.len());
                        }
                        tab.bookmarks = lib.bookmarks(media).unwrap_or_default();
                    }
                    Err(e) => tracing::warn!("replace_scene_bookmarks: {e}"),
                }
            }
            if done {
                // A scan that ended without `Progress(1.0)` failed (unreadable file, mpv
                // stopped): say so instead of leaving an empty list that looks like a result.
                tab.scenes_outcome = if !completed {
                    crate::tab::SceneOutcome::Failed
                } else if scan.cuts.is_empty() {
                    crate::tab::SceneOutcome::NoChanges
                } else {
                    crate::tab::SceneOutcome::None
                };
                tab.scenes = None;
            }
            if completed {
                tab.scenes_done = true;
                if let (Some(lib), Some(media)) = (&lib, &tab.media)
                    && let Err(e) = lib.set_scenes_scanned(media)
                {
                    tracing::warn!("set_scenes_scanned: {e}");
                }
            }
        }
    }

    /// What the chapter panel's scene button says while a scan runs ("" otherwise): how far it
    /// has read. No count: the chapters are decided and saved only once the file is read through.
    pub fn scene_status(&self, scanning_word: &str) -> String {
        let tab = self.tab();
        match crate::tab::scene_label(
            tab.scenes.as_ref().map(|s| s.progress),
            tab.scenes_outcome,
            tab.scenes_done,
            tab.scenes_made,
        ) {
            crate::tab::SceneLabel::Scanning { percent } => format!("{scanning_word} {percent}%"),
            _ => String::new(),
        }
    }

    /// Right-click "Add a chapter here": adds a bookmark at `time` and returns its row in the
    /// chapter panel, so the caller can open the panel with that row being renamed.
    pub fn add_chapter_at(&mut self, time: f64) -> Option<usize> {
        let lib = self.library.clone()?;
        let id = self.tab().media.clone()?;
        let bookmark = lib.add_bookmark(&id, time, None).ok()?;
        self.reload_bookmarks();
        self.tab()
            .markers()
            .iter()
            .position(|m| m.bookmark == Some(bookmark.id))
    }

    /// `b`: bookmark the current moment. Returns the bookmark time.
    pub fn add_bookmark(&mut self) -> Option<f64> {
        let lib = self.library.clone()?;
        let tab = self.tab_mut();
        let id = tab.media.clone()?;
        let time = tab.state.position;
        match lib.add_bookmark(&id, time, None) {
            Ok(b) => {
                tab.insert_bookmark(b);
                self.sync();
                Some(time)
            }
            Err(e) => {
                tracing::warn!("add_bookmark: {e}");
                None
            }
        }
    }

    /// Ctrl+←/→: previous/next chapter or bookmark.
    pub fn jump_marker(&self, step: i32) {
        let starts: Vec<f64> = self.tab().markers().iter().map(|m| m.time).collect();
        let st = self.state();
        let t = SeekTarget::Chapter(step).resolve(st.position, st.duration(), &starts);
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
    }

    /// Renames bookmark `id` of the visible video (an empty title goes back to the default).
    /// Chapters from the file can't be renamed, only bookmarks.
    pub fn rename_bookmark(&mut self, id: i64, title: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let title = title.trim();
        let title = (!title.is_empty()).then_some(title);
        if let Err(e) = lib.update_bookmark(id, title, None) {
            tracing::warn!("update_bookmark: {e}");
            return;
        }
        self.reload_bookmarks();
    }

    pub fn remove_bookmark(&mut self, id: i64) {
        if let Some(lib) = self.library.clone()
            && let Err(e) = lib.delete_bookmark(id)
        {
            tracing::warn!("delete_bookmark: {e}");
        }
        self.reload_bookmarks();
    }

    /// The mark in the chapter list: stars a bookmark (a yellow star; a starred scene survives
    /// another scene scan) or unstars it.
    pub fn toggle_bookmark_favorite(&mut self, id: i64) {
        let Some(favorite) = self
            .tab()
            .bookmarks
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.favorite)
        else {
            return;
        };
        if let Some(lib) = self.library.clone()
            && let Err(e) = lib.set_bookmark_favorite(id, !favorite)
        {
            tracing::warn!("set_bookmark_favorite: {e}");
        }
        self.reload_bookmarks();
    }

    pub fn reload_bookmarks(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let tab = self.tab_mut();
        if let Some(id) = tab.media.clone() {
            tab.bookmarks = lib.bookmarks(&id).unwrap_or_default();
        }
        self.sync();
    }
}
