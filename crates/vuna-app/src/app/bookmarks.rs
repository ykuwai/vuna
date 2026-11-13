//! Chapters and favorite scenes of the video in front, scene detection, and saving where the video was left.

use super::*;
use crate::codes::PanelList;
use crate::marks::{self, TimeError};
use crate::tab::IMPLICIT_START;

impl App {
    /// Once the title and duration are known, store them with the file. The video does not enter
    /// the history here but when its position is saved far enough in (`save_position`); a video
    /// already in the history keeps its place.
    pub(super) fn record_details(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        self.each_video_mut(|tab, _| {
            if tab.details_recorded || !tab.state_is_current() || tab.load_failed() {
                return;
            }
            let (Some(id), Some(media)) = (&tab.media, &tab.state.media) else {
                return;
            };
            let Some(duration) = media.duration.filter(|d| *d > 0.0) else {
                return;
            };
            // The file by the name it has now (renamed while it plays, mpv keeps the old one).
            let path = tab.state_file().unwrap_or_default();
            if path.as_os_str().is_empty() {
                return;
            }
            if let Err(e) = lib.remember_details(id, &path, &media.title, Some(duration)) {
                tracing::warn!("remember_details: {e}");
            }
            tab.details_recorded = true;
        });
    }

    /// Saves the position of every player, those of the tabs and the overlay's: always when `force`, otherwise every few seconds while
    /// a tab plays (in the background too) and once when its playback pauses. Called every tick
    /// (100 ms): it also adds up how long each one played, and counts a play once that is enough
    /// (`vuna_core::watched::play_counts`).
    pub fn save_position(&mut self, force: bool) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let mut counted = false;
        self.each_video_mut(|tab, kind| {
            if !keeps_position(kind, tab.is_audio()) {
                return;
            }
            let Some(id) = tab.media.clone() else {
                return;
            };
            if !tab.state_is_current() || tab.load_failed() {
                return;
            }
            // The time played, for the play count: how far the position went on from one tick
            // to the next while playing, up to what the time passed allows at the speed playing
            // (ticks come late when the app is throttled in the background). A step back, or one
            // further than that, is a seek and adds nothing; a player held up by a busy machine
            // adds only what it really played.
            let playing = !tab.state.paused && !tab.state.eof && tab.state.position > 0.0;
            let position = tab.state.position;
            let now = Instant::now();
            if playing && let Some((last, at)) = tab.played_from {
                let step = position - last;
                let most = now.duration_since(at).as_secs_f64() * tab.state.speed.max(0.25)
                    + PLAYED_STEP_SLACK;
                if step > 0.0 && step <= most {
                    tab.played += step;
                }
            }
            tab.played_from = playing.then_some((position, now));
            let st = &tab.state;
            let duration = st.media.as_ref().and_then(|m| m.duration);
            // A play is counted once per viewing, and saved at once when it comes to count.
            let count = !tab.session_started
                && vuna_core::watched::play_counts(tab.played, st.position, duration, st.eof);
            // A file whose length is not known has its play counted, nothing else saved.
            if duration.is_none() && !count {
                return;
            }
            let due = force
                || count
                || (!st.paused && tab.last_saved.elapsed() >= SAVE_EVERY)
                || (st.paused && !tab.saved_while_paused);
            if !due || st.position <= 0.0 {
                return;
            }
            let position = match duration {
                Some(d) if st.eof => d,
                _ => st.position,
            };
            match lib.save_position(&id, position, duration, count) {
                Ok(()) => {
                    if !tab.in_history
                        && vuna_core::watched::counts(position, duration, st.eof)
                        && let Some(media) = st.media.as_ref()
                    {
                        // The file by the name it has now: a file renamed while it plays must not
                        // bring its dead name back as the newest path.
                        let path = tab.state_file().unwrap_or_else(|| media.path.clone());
                        // A song enters the history as audio, which the video pages never list.
                        let recorded = if tab.is_audio() {
                            lib.record_open_kind(
                                vuna_library::StoredKind::Audio,
                                &id,
                                &path,
                                &media.title,
                                duration,
                            )
                        } else {
                            lib.record_open(&id, &path, &media.title, duration)
                        };
                        match recorded {
                            Ok(()) => tab.in_history = true,
                            Err(e) => tracing::warn!("record_open: {e}"),
                        }
                    }
                    if tab.audio.as_ref().is_some_and(|t| t.spoken) {
                        crate::music::page::note_heard();
                    }
                    if count {
                        tab.session_started = true;
                        counted = true;
                    }
                    tab.last_saved = Instant::now();
                    tab.saved_while_paused = st.paused;
                }
                Err(e) => {
                    tracing::warn!("save_position: {e}");
                    // Not asked again every tick: this viewing's play is given up.
                    if count {
                        tab.session_started = true;
                    }
                }
            }
        });
        // The play page shows the new count.
        if counted {
            super::play_page::notes_changed();
        }
    }

    /// "Create chapters from scene changes": scan the visible video in the background. Cuts are
    /// saved as scene bookmarks while they stream in. Once per video (D-039).
    pub fn detect_scenes(&mut self) {
        let tab = self.video();
        let (Some(path), Some(_)) = (tab.path.clone(), tab.media.clone()) else {
            return;
        };
        // A song has no scenes to make chapters of.
        if tab.scenes.is_some() || tab.scenes_done || tab.is_audio() {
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
        self.video_mut().scenes_outcome = crate::tab::SceneOutcome::None;
        self.video_mut().scenes_made = None;
        self.video_mut().scenes = Some(crate::tab::SceneScan {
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
        self.each_video_mut(|tab, _| {
            let Some(scan) = tab.scenes.as_mut() else {
                return;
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
        });
    }

    /// Adds a chapter at `time` (the user's own, so a new scene scan keeps it) and returns its
    /// row in the chapter list, so the caller can open the panel with that row being renamed.
    /// Within a second of the start the chapter is the first one, which every video with
    /// chapters has, and within a second of another chapter that one is meant: no near copy is
    /// made, and the row of the chapter that is there is returned.
    pub fn add_chapter_at(&mut self, time: f64) -> Option<usize> {
        let lib = self.library.clone()?;
        let id = self.video().media.clone()?;
        let markers = self.video().markers();
        let near = |a: f64, b: f64| (a - b).abs() < crate::tab::START_WINDOW;
        if time < crate::tab::START_WINDOW && markers.is_empty() {
            // No chapters yet: the first one is at 0:00 and the one asked for is a second one
            // only when it is further on.
            let first = lib.add_bookmark(&id, 0.0, None).ok()?;
            self.reload_bookmarks();
            return self
                .video()
                .markers()
                .iter()
                .position(|m| m.bookmark == Some(first.id));
        }
        if let Some(row) = markers.iter().position(|m| near(m.time, time)) {
            return Some(row);
        }
        let bookmark = lib.add_bookmark(&id, time, None).ok()?;
        self.reload_bookmarks();
        self.video()
            .markers()
            .iter()
            .position(|m| m.bookmark == Some(bookmark.id))
    }

    /// The panel's "add a chapter" button and the command palette: a chapter where the video is.
    /// The panel opens on the chapters with the new one ready to be named.
    pub fn add_chapter_here(&mut self) {
        let time = self.video().state.position;
        let already = self
            .video()
            .markers()
            .iter()
            .any(|m| (m.time - time).abs() < crate::tab::START_WINDOW);
        if let Some(row) = self.add_chapter_at(time) {
            let ui = self.ui();
            let strings = ui.global::<crate::Strings>();
            self.note(if already {
                strings.get_chapter_here()
            } else {
                strings.get_chapter_added()
            });
            self.edit_panel_row(crate::codes::PanelList::Chapters, row);
        }
    }

    /// Marks `time` as a favorite scene (or finds the one that is there already) and returns its
    /// row in the favorite scene list.
    pub fn add_favorite_scene_at(&mut self, time: f64) -> Option<usize> {
        let lib = self.library.clone()?;
        let id = self.video().media.clone()?;
        let scene = match lib.add_favorite_scene(&id, time, None) {
            Ok(scene) => scene,
            Err(e) => {
                tracing::warn!("add_favorite_scene: {e}");
                return None;
            }
        };
        self.reload_bookmarks();
        self.video()
            .favorite_scenes
            .iter()
            .position(|f| f.id == scene.id)
    }

    /// `b`: marks the current moment as a favorite scene. Returns whether one was added: where
    /// one is already (within `FAVORITE_SAME_MOMENT`), nothing changes, and no scene at another
    /// moment is ever touched. A scene is taken off from the panel or the menu.
    pub fn add_favorite_scene_here(&mut self) -> Option<bool> {
        let time = self.video().state.position;
        let times: Vec<f64> = self
            .video()
            .favorite_scenes
            .iter()
            .map(|f| f.time)
            .collect();
        if scene_is_near(&times, time) {
            return Some(false);
        }
        self.add_favorite_scene_at(time)?;
        Some(true)
    }

    /// Ctrl+←/→: previous/next chapter. Favorite scenes are not chapters: they are skipped.
    pub fn jump_marker(&self, step: i32) {
        let starts: Vec<f64> = self.video().markers().iter().map(|m| m.time).collect();
        let st = self.video_state();
        let t = SeekTarget::Chapter(step).resolve(st.position, st.duration(), &starts);
        self.video_apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
    }

    /// Renames a chapter of the visible video (an empty title goes back to the default). `id` is
    /// the library's id of the chapter, or `"start"` for the first chapter that the video has
    /// without a row of its own: naming it makes one at 0:00. Chapters from the file can't be
    /// renamed.
    pub fn rename_chapter(&mut self, id: &str, title: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let title = vuna_core::names::explicit_title(title);
        if id == IMPLICIT_START {
            let (Some(media), Some(title)) = (self.video().media.clone(), title) else {
                return;
            };
            if let Err(e) = lib.add_bookmark(&media, 0.0, Some(title)) {
                tracing::warn!("add_bookmark: {e}");
                return;
            }
        } else if let Ok(id) = id.parse::<i64>() {
            if let Err(e) = lib.update_bookmark(id, title, None) {
                tracing::warn!("update_bookmark: {e}");
                return;
            }
        } else {
            return;
        }
        self.reload_bookmarks();
    }

    pub fn rename_favorite_scene(&mut self, id: i64, title: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let title = vuna_core::names::explicit_title(title);
        if let Err(e) = lib.update_favorite_scene(id, title, None) {
            tracing::warn!("update_favorite_scene: {e}");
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

    pub fn remove_favorite_scene(&mut self, id: i64) {
        if let Some(lib) = self.library.clone()
            && let Err(e) = lib.delete_favorite_scene(id)
        {
            tracing::warn!("delete_favorite_scene: {e}");
        }
        self.reload_bookmarks();
    }

    /// The chapter's start becomes where the video is now (a moved chapter is the user's, so a
    /// new scene scan keeps it). Not onto the start of the video or another chapter's start,
    /// and the first chapter does not move.
    pub fn move_chapter_here(&mut self, id: i64) {
        let time = self.video().state.position;
        let _ = self.place_chapter(id, time);
    }

    /// The row of the chapter of the video in front that the seek bar covers at `fraction` of its
    /// length, when it is one of the user's own (not the file's, not the implicit first one).
    pub fn user_chapter_at(&self, fraction: f64) -> Option<usize> {
        let at = fraction * self.video().state.duration();
        let markers = self.video().markers();
        let row = markers.iter().rposition(|m| m.time <= at)?;
        markers[row].bookmark.is_some().then_some(row)
    }

    /// Moves chapter `id` of the video in front to `time`, unless that is the first second, past
    /// the end or on another chapter. The other chapters keep their order among themselves.
    fn place_chapter(&mut self, id: i64, time: f64) -> Result<(), TimeError> {
        let Some(lib) = self.library.clone() else {
            return Err(TimeError::Unreadable);
        };
        let others: Vec<f64> = self
            .video()
            .markers()
            .iter()
            .filter(|m| m.bookmark != Some(id))
            .map(|m| m.time)
            .collect();
        let duration = self.video().state.duration();
        marks::check_time(
            time,
            crate::tab::START_WINDOW,
            duration,
            &others,
            crate::tab::START_WINDOW,
        )?;
        if let Err(e) = lib.move_bookmark(id, time) {
            tracing::warn!("move_bookmark: {e}");
        }
        self.reload_bookmarks();
        Ok(())
    }

    /// Moves favorite scene `id` of the video in front to `time`, unless that is past the end or
    /// on another scene (a chapter at the same place does not matter).
    fn place_favorite_scene(&mut self, id: i64, time: f64) -> Result<(), TimeError> {
        let Some(lib) = self.library.clone() else {
            return Err(TimeError::Unreadable);
        };
        let others: Vec<f64> = self
            .video()
            .favorite_scenes
            .iter()
            .filter(|f| f.id != id)
            .map(|f| f.time)
            .collect();
        let duration = self.video().state.duration();
        marks::check_time(time, 0.0, duration, &others, FAVORITE_SAME_MOMENT)?;
        if let Err(e) = lib.move_favorite_scene(id, time) {
            tracing::warn!("move_favorite_scene: {e}");
        }
        self.reload_bookmarks();
        Ok(())
    }

    /// The time typed into the field of a row of the chapter list (`list` 1 a chapter, 3 a favorite
    /// scene, `id` as on the row): the mark moves there, and the list, the seek bar and the start
    /// frame follow. Says why when it is refused, and returns whether it was done.
    pub fn set_mark_time(&mut self, list: i32, id: &str, text: &str) -> bool {
        let fps = self.video().state.fps;
        let result = marks::parse_field_time(text, fps)
            .ok_or(TimeError::Unreadable)
            .and_then(|time| match PanelList::from_i32(list) {
                Some(PanelList::Chapters) => id
                    .parse()
                    .map_err(|_| TimeError::Unreadable)
                    .and_then(|id| self.place_chapter(id, time)),
                Some(PanelList::FavoriteScenes) => id
                    .parse()
                    .map_err(|_| TimeError::Unreadable)
                    .and_then(|id| self.place_favorite_scene(id, time)),
                _ => Err(TimeError::Unreadable),
            });
        let Err(why) = result else {
            return true;
        };
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        self.note_error(match why {
            TimeError::Unreadable => strings.get_time_unreadable(),
            TimeError::TooEarly => strings.get_time_too_early(),
            TimeError::PastEnd => strings.get_time_past_end(),
            TimeError::Taken if PanelList::from_i32(list) == Some(PanelList::Chapters) => {
                strings.get_time_chapter_taken()
            }
            TimeError::Taken => strings.get_time_scene_taken(),
        });
        false
    }

    /// Loads the chapters and the favorite scenes of the visible video again.
    pub fn reload_bookmarks(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let tab = self.video_mut();
        if let Some(id) = tab.media.clone() {
            tab.bookmarks = lib.bookmarks(&id).unwrap_or_default();
            tab.favorite_scenes = lib.favorite_scenes(&id).unwrap_or_default();
        }
        self.sync();
    }
}

/// A favorite scene this close (seconds) to the playing position is the one that is here
/// already (the library uses the same distance to tell one moment from two).
const FAVORITE_SAME_MOMENT: f64 = 1.0;

/// Whether one of the scenes at `times` is the moment `time`.
fn scene_is_near(times: &[f64], time: f64) -> bool {
    times
        .iter()
        .any(|t| (t - time).abs() < FAVORITE_SAME_MOMENT)
}

/// Whether where a player is in its file is saved (and the file enters the history from it).
/// Not for a song, a podcast or an audiobook in a tab of the strip: that tab is its editor's
/// (`App::open_audio_for_edit`), whose preview would put its own position over where the
/// music player left a podcast or an audiobook.
fn keeps_position(kind: HostKind, audio: bool) -> bool {
    !audio || kind == HostKind::Music
}

/// How much further than the time passed (at the speed playing) the position may go from one
/// tick to the next and still be playing, in seconds of the file: more is a seek (the arrow keys
/// step 5 s).
const PLAYED_STEP_SLACK: f64 = 1.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_is_near_only_within_a_second() {
        let times = [10.0, 60.0, 61.5];
        assert!(scene_is_near(&times, 10.0));
        assert!(scene_is_near(&times, 10.9));
        assert!(scene_is_near(&times, 9.1));
        assert!(!scene_is_near(&times, 11.0));
        assert!(!scene_is_near(&times, 35.0));
        assert!(scene_is_near(&times, 60.9));
        assert!(!scene_is_near(&[], 5.0));
    }

    #[test]
    fn an_editors_preview_of_a_song_saves_no_position() {
        assert!(keeps_position(HostKind::Music, true));
        assert!(!keeps_position(HostKind::Strip, true));
        assert!(!keeps_position(HostKind::Overlay, true));
        // Videos are saved wherever they play.
        assert!(keeps_position(HostKind::Strip, false));
        assert!(keeps_position(HostKind::Overlay, false));
    }
}
