//! Opening a video: the current tab or a new one, in the background, and the worker that reads the file's details before the tab starts playing.

use super::*;

/// Result of the background part of opening a file (fingerprint, resume, bookmarks).
pub struct OpenReady {
    tab: TabId,
    path: PathBuf,
    media: Option<MediaId>,
    start: Option<f64>,
    /// The video has a saved position: the corner says how it started and offers the other way.
    offer: Option<vuna_core::ResumeCue>,
    bookmarks: Vec<Bookmark>,
    favorite_scenes: Vec<vuna_core::FavoriteScene>,
    /// Scene detection ran with the current rules (it is offered once per video).
    scenes_done: bool,
    /// It ran with older rules (D-093): the chapters are made again when the tab is in front.
    scenes_outdated: bool,
    /// The speed remembered for the file's folder (D-044); `None` means normal speed.
    speed: Option<f64>,
    /// A song or spoken audio: what its tags, cover and lyrics say (D-083).
    audio: Option<Box<crate::music::track::Track>>,
}

impl App {
    /// Shift+N / Shift+P: the next or previous video of what the panel lists (D-209): the queue
    /// first, then the list the tab was started from (the same folder, a playlist, the results,
    /// a page). The previous one of a video from the queue is the one it interrupted.
    pub fn open_sibling(&mut self, step: isize) -> bool {
        self.open_sibling_at(step, None)
    }

    /// Like [`App::open_sibling`], but `start` (seconds) overrides the saved position.
    fn open_sibling_at(&mut self, step: isize, start: Option<f64>) -> bool {
        if step > 0 && !self.queue.is_empty() && !self.showing_home {
            self.play_queued(0);
            return true;
        }
        if step < 0
            && let Some(anchor) = self.tab().detour.as_ref().map(|d| d.anchor.clone())
            && anchor.is_file()
        {
            self.open_keeping_context_at(&anchor, start);
            return true;
        }
        let (files, index) = self.siblings();
        let Some(index) = index else { return false };
        // Files that went away since the list was made are passed over.
        let gone = |p: &Path| !p.is_file() || super::devices::is_gone_path(p);
        let next = if step == 1 {
            let played = self
                .tab()
                .detour
                .as_ref()
                .map(|d| d.played.clone())
                .unwrap_or_default();
            crate::upnext::next_in_list(&files, &files[index], &played, gone)
        } else {
            crate::folder::step_in(&files, &files[index], step, gone)
        };
        match next {
            Some(path) => {
                self.open_keeping_context_at(&path, start);
                true
            }
            None => false,
        }
    }

    /// The path the previous button's memory is keyed by: the video in the visible tab.
    fn previous_identity(&self) -> PathBuf {
        self.tab().path.clone().unwrap_or_default()
    }

    /// The on-screen "previous" button: back to the start of this video, and a press soon after
    /// that on to the previous one (YouTube's rule, see `vuna_core::PreviousMemo`).
    pub fn press_previous(&mut self) {
        let position = self.state().position;
        let video = self.previous_identity();
        let effect = self
            .previous_memo
            .borrow_mut()
            .press(&video, position, Instant::now());
        match effect {
            vuna_core::PreviousPress::Restart => {
                self.seek_to(vuna_core::SeekTarget::Absolute(0.0));
                // The restart is not a seek by the user: keep what `press` remembered.
                self.previous_memo
                    .borrow_mut()
                    .note_restart(&video, Instant::now());
            }
            vuna_core::PreviousPress::PreviousVideo => self.previous_video(),
        }
    }

    /// Shift+P, the palette and the menus: always the previous video (the start of this one
    /// when there is none before it).
    pub fn previous_video(&mut self) {
        self.previous_memo.borrow_mut().forget();
        if !self.open_sibling_at(-1, Some(0.0)) {
            self.seek_to(vuna_core::SeekTarget::Absolute(0.0));
        }
    }

    /// What the on-screen previous button would do now.
    pub fn previous_would_restart(&self) -> bool {
        self.previous_memo.borrow().peek(
            &self.previous_identity(),
            self.state().position,
            Instant::now(),
        ) == vuna_core::PreviousPress::Restart
    }

    /// Opens a video of the same list (folder or playlist) in the visible tab: the playlist the
    /// tab was started from stays its context.
    pub fn open_keeping_context(&mut self, path: &Path) {
        self.open_keeping_context_at(path, None);
    }

    fn open_keeping_context_at(&mut self, path: &Path, start: Option<f64>) {
        let context = self.tab_mut().context.take();
        self.open_at(path, start);
        self.tab_mut().context = context;
    }

    /// Opens a video in the visible tab (or adds a subtitle file to it). The fingerprint is
    /// computed on a worker thread; playback starts from the saved position when there is one.
    pub fn open(&mut self, path: &Path) {
        self.open_at(path, None);
    }

    /// Like [`App::open`], but `start` (seconds) overrides the saved position.
    pub fn open_at(&mut self, path: &Path, start: Option<f64>) {
        self.open_at_tab(self.active, path, start, true);
    }

    /// Opens `path` in tab `index`. `show` brings the video to the front (the browse tab that
    /// was in front goes away); autoplay in a background tab opens without it. The tab
    /// forgets the playlist it was started from, unless the caller puts it back.
    pub(super) fn open_at_tab(
        &mut self,
        index: usize,
        path: &Path,
        start: Option<f64>,
        show: bool,
    ) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.tabs[index].add_subtitle(path);
            return;
        }
        // A volume that is out, or a file that is not there, says so instead of a black tab.
        if self.refuse_unopenable(path) {
            return;
        }
        if crate::folder::is_photo_file(path) {
            self.open_photo(path, None, photo_view::Target::Tab(index));
            return;
        }
        // A song plays in the music player, never in a tab (D-083), unless it is opened to be
        // edited (its tab holds the editor).
        if crate::folder::is_audio_file(path) && !self.audio_into_tab {
            self.music_play_file(path, start);
            return;
        }
        if show {
            self.save_browse_scroll();
        }
        self.save_position(true);
        // A video moving on behind another tab leaves a preview on the page alone.
        if show {
            self.stop_preview();
            self.preview_left_at.clear();
        }
        self.start_open(index, path, start, false);
        if show {
            self.showing_home = false;
            self.ui().set_has_media(true);
        }
        self.poke();
    }

    /// Starts opening `path` in tab `index`: the fingerprint and the resume point are looked up
    /// on a worker thread, and `finish_opens` gives the file to mpv. `background`: the tab is
    /// not shown, so the file waits for mpv (it loads once the tab is first shown) and comes up
    /// paused, at its resume point. The tab forgets the playlist it was started from, unless
    /// the caller puts it back.
    pub(super) fn start_open(
        &mut self,
        index: usize,
        path: &Path,
        start: Option<f64>,
        background: bool,
    ) {
        if crate::folder::is_photo_file(path) {
            self.open_photo(path, None, photo_view::Target::Tab(index));
            return;
        }
        self.start_open_in(Slot::Tab(index), path, start, background);
    }

    /// The player of `slot`, a tab of the strip or the overlay's.
    fn slot_tab_mut(&mut self, slot: Slot) -> Option<&mut Tab> {
        match slot {
            Slot::Tab(i) => self.tabs.get_mut(i),
            Slot::Overlay => self.overlay_video.as_mut().map(|ov| &mut ov.tab),
            Slot::Music => self.music.tab.as_mut(),
        }
    }

    /// [`App::start_open`] for any player: the same worker, the same details (fingerprint,
    /// resume point, chapters, favorite scenes, the folder's speed), whichever holds the video.
    pub(super) fn start_open_in(
        &mut self,
        slot: Slot,
        path: &Path,
        start: Option<f64>,
        background: bool,
    ) {
        let path = canonical(path);
        // The App Sandbox: a file given alone, without its folder, offers the folder too.
        self.offer_folder_access(&path);
        // A menu's "Continue from" / "Play from the beginning" beats the saved position and
        // the setting alike; so does any start the caller gave.
        let start = self.start_override_for(&path).or(start);
        let mode = super::resume::mode_for_open(self.resume_mode(), &path);
        // The cue of the video that was open here, or of the one in front, is over. A video
        // opened behind the one in front (autoplay in a background tab, a middle click) leaves
        // that one's cue alone; a tab coming in front ends it in `sync_resume_offer`.
        let into = match slot {
            Slot::Tab(i) => self.tabs.get(i).map(|t| t.id),
            Slot::Overlay => self.overlay_video.as_ref().map(|ov| ov.tab.id),
            Slot::Music => self.music.tab.as_ref().map(|t| t.id),
        };
        if super::resume::open_ends_cue(into, self.front_tab_id(), self.resume_offer_tab()) {
            self.dismiss_resume_offer();
        }
        let ui = self.ui.clone();
        let library = self.library.clone();
        let pending = self.pending_opens.clone();
        // A video newly opened in a tab that showed none takes the right end of the strip.
        let seq = match slot {
            Slot::Tab(i) => self
                .tabs
                .get(i)
                .is_some_and(|t| !t.loaded)
                .then(|| self.next_strip_seq()),
            Slot::Overlay | Slot::Music => None,
        };
        let Some(tab) = self.slot_tab_mut(slot) else {
            return;
        };
        // A tab that showed photos has no player: it gets one for the video.
        if let Err(e) = tab.prepare_for_video() {
            tracing::warn!("no player for the tab: {e}");
            return;
        }
        tab.reset_media();
        tab.context = None;
        tab.detour = None;
        if let Some(seq) = seq {
            tab.seq = seq;
        }
        tab.loaded = true;
        tab.opening = Some(path.clone());
        tab.path = Some(path.clone());
        // The file's kind, decided here once (see `Tab::is_audio`).
        tab.video_fade_pending = !tab.is_audio();
        tab.open_paused = background;
        let tab_id = tab.id;
        let fade_pending = tab.video_fade_pending;
        if matches!(slot, Slot::Tab(i) if i == self.active) && fade_pending {
            // Cover the old texture before the next window frame, even before the next sync.
            self.ui().set_video_fade_wait(true);
        }
        // A worker that cannot start would leave the tab "opening" for ever.
        let spawned = crate::spawn::named("vuna-open-prepare", move || {
            let mut ready = prepare_open(tab_id, path, library.as_deref(), mode);
            if start.is_some() {
                ready.start = start;
                ready.offer = None;
            }
            pending.locked().push(ready);
            notify::tick(&ui);
        });
        if !spawned && let Some(tab) = self.video_by_id_mut(tab_id) {
            tab.opening = None;
            tab.video_fade_pending = false;
        }
    }

    /// Opens `path` in a new tab without switching to it, like a middle click on a link
    /// (D-058). The video waits paused at its resume point until the tab is first shown. A
    /// video already open in a tab is left alone (the note says so).
    pub fn open_in_background(&mut self, path: &Path, start: Option<f64>) {
        if has_extension(path, SUBTITLE_EXTENSIONS) || self.refuse_unopenable(path) {
            return;
        }
        if crate::folder::is_photo_file(path) {
            self.open_photo(path, None, photo_view::Target::Background);
            return;
        }
        // A song asked for in the background joins the music's Up next.
        if crate::folder::is_audio_file(path) {
            self.music_add(path);
            return;
        }
        let wanted = canonical(path);
        if self
            .tabs
            .iter()
            .any(|t| t.loaded && t.path.as_deref() == Some(wanted.as_path()))
        {
            let text = self.ui().global::<crate::Strings>().get_already_open();
            self.note(text);
            return;
        }
        let Some(index) = self.empty_or_new_tab() else {
            return;
        };
        self.start_open(index, &wanted, start, true);
        self.note_opened_in_new_tab();
        self.sync();
    }

    /// The click being handled was a middle click or one with Ctrl (⌘) held: what it points at
    /// opens in a new tab in the background (see `ClickIntent` in intent.slint).
    pub fn background_click(&self) -> bool {
        self.ui().global::<crate::ClickIntent>().get_background()
    }

    /// Applies finished background opens to their players, those of the tabs and the overlay's.
    pub(super) fn finish_opens(&mut self) {
        let ready: Vec<OpenReady> = std::mem::take(&mut *self.pending_opens.locked());
        let mut rescan = Vec::new();
        let mut cast_probe_due = false;
        let online_lyrics = !self.prefs.borrow().online_lyrics_off;
        let mut lyrics_wanted = Vec::new();
        for r in ready {
            let pending_start = self.pending_start;
            let in_front = self.front_video().is_some_and(|t| t.id == r.tab);
            let Some(tab) = self.video_by_id_mut(r.tab) else {
                continue;
            };
            // A newer open in the same tab wins.
            if tab.opening.as_ref() != Some(&r.path) {
                continue;
            }
            // Its volume went out while the file was being looked at: it opens again when
            // the volume is back (see `App::volume_returned`).
            if tab.file_let_go(&r.path) {
                tab.opening = None;
                continue;
            }
            let forced = matches!(pending_start, Some((id, _)) if id == tab.id);
            let start = match pending_start {
                Some((id, t)) if id == tab.id => Some(t),
                _ => r.start,
            };
            let offered = r.offer.filter(|_| !forced && !tab.open_paused);
            // A video handed to the player in front counts as opened in this run (`resume`).
            if in_front && !tab.open_paused && r.audio.is_none() && r.media.is_some() {
                super::resume::note_opened(&r.path);
            }
            tab.opening = None;
            tab.audio = r.audio;
            // No lyrics in the file or beside it: looked up online (D-083).
            if let Some(query) = tab
                .audio
                .as_deref()
                .and_then(|t| crate::music::online::query_for(t, online_lyrics))
            {
                lyrics_wanted.push((tab.id, r.path.clone(), query));
            }
            // The player loads a song without its cover as the picture, and measures it.
            tab.sync_audio_view();
            tab.media = r.media;
            tab.bookmarks = r.bookmarks;
            tab.favorite_scenes = r.favorite_scenes;
            tab.scenes_done = r.scenes_done;
            if r.scenes_outdated {
                rescan.push(tab.id);
            }
            tab.last_saved = Instant::now();
            tab.set_mpv_path(Some(r.path.clone()));
            // The player puts its zoom back at every load; so does what the window knows of it.
            tab.view_zoom.set((1.0, 0.0, 0.0));
            cast_probe_due = true;
            // mpv's speed belongs to the player, not the file: every open sets the folder's
            // speed, or normal speed, so one folder's speed never leaks into another (D-044).
            tab.apply(PlayerCommand::SetSpeed(r.speed.unwrap_or(1.0)));
            if std::mem::take(&mut tab.open_paused) {
                tab.waiting_at = Some(start.unwrap_or(0.0));
                tab.open_paused_at(&r.path, start);
            } else {
                tab.apply(PlayerCommand::Open {
                    path: r.path,
                    start,
                });
            }
            let id = tab.id;
            if let Some(cue) = offered
                && in_front
            {
                self.offer_start_over(id, cue);
            }
            if matches!(pending_start, Some((p, _)) if p == id) {
                self.pending_start = None;
            }
            if let Some(ov) = self.overlay_video.as_mut()
                && ov.tab.id == id
            {
                ov.file_handed();
            }
            if let Some(speed) = r.speed
                && in_front
            {
                let ui = self.ui();
                self.note(format!(
                    "{} {}x",
                    ui.global::<crate::Strings>().get_folder_speed(),
                    speed
                ));
            }
        }
        // Chapters made by the old scene detection are made again, but only for the video in
        // front: it is the one being looked at, and the scan is a whole read of the file.
        if cast_probe_due {
            super::cast::probe_again_if_due(self.prefs.borrow().plays_on_devices());
        }
        if self.front_video().is_some_and(|t| rescan.contains(&t.id)) {
            self.detect_scenes();
        }
        if !lyrics_wanted.is_empty() {
            let weak = self.ui().as_weak();
            for (tab, path, query) in lyrics_wanted {
                let weak = weak.clone();
                crate::music::online::submit(crate::music::online::Job {
                    tab,
                    path,
                    ask: crate::music::online::Ask::Get(query),
                    sink: self.pending_lyrics.clone(),
                    wake: Box::new(move || notify::tick(&weak)),
                });
            }
        }
    }

    /// Puts lyrics found online into the tabs still playing their songs (with the setting still
    /// on), and candidates found into the music player's list of them; the now-playing view sees
    /// them in this same sync.
    pub(super) fn finish_lyrics(&mut self) {
        let answers: Vec<crate::music::online::Done> =
            std::mem::take(&mut *self.pending_lyrics.locked());
        // Found just before the setting was switched off: not shown.
        if !self.online_lyrics_enabled() {
            return;
        }
        for answer in answers {
            let done = match answer {
                crate::music::online::Done::Lyrics(done) => done,
                crate::music::online::Done::Candidates(c) => {
                    self.music_candidates_found(c);
                    continue;
                }
            };
            // Found by the lookup a search began with: no candidates come for that search.
            if let Some(search) = &done.for_search {
                self.music_search_answered(done.tab, &done.path, search);
            }
            let Some(tab) = self.video_by_id_mut(done.tab) else {
                continue;
            };
            let applies = crate::music::online::applies(
                tab.path.as_deref(),
                tab.opening.is_some(),
                tab.audio.as_deref(),
                &done,
            );
            if applies && let Some(audio) = tab.audio.as_deref_mut() {
                crate::music::online::put(audio, done);
            }
        }
    }
}

/// Worker-thread part of opening: fingerprint, remember the path, look up resume and bookmarks.
fn prepare_open(
    tab: TabId,
    path: PathBuf,
    library: Option<&Library>,
    mode: vuna_core::ResumeMode,
) -> OpenReady {
    let mut ready = OpenReady {
        tab,
        path,
        media: None,
        start: None,
        offer: None,
        bookmarks: Vec::new(),
        favorite_scenes: Vec::new(),
        scenes_done: false,
        scenes_outdated: false,
        speed: None,
        audio: None,
    };
    let is_audio =
        crate::folder::MediaKind::of(&ready.path) == Some(crate::folder::MediaKind::Audio);
    let Some(lib) = library else {
        if is_audio {
            ready.audio = Some(Box::new(crate::music::track::gather(
                None,
                None,
                &ready.path,
            )));
        }
        return ready;
    };
    ready.speed = ready
        .path
        .parent()
        .and_then(|dir| lib.folder_speed(dir).ok().flatten());
    // An eject waits for this read to end (see `volumes::pending_work`).
    let _reading = crate::volumes::read_guard(&ready.path);
    let id = match vuna_library::fingerprint(&ready.path) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("fingerprint {}: {e}", ready.path.display());
            if is_audio {
                let track = crate::music::track::gather(None, None, &ready.path);
                ready.audio = Some(Box::new(track));
            }
            return ready;
        }
    };
    let title = crate::folder::file_name(&ready.path);
    // Not in the history yet: a video enters it once it has been played for a while. A song is
    // stored as audio from this first write on, so it never shows on the video pages (D-083).
    let remembered = if is_audio {
        lib.remember_details_kind(
            vuna_library::StoredKind::Audio,
            &id,
            &ready.path,
            &title,
            None,
        )
    } else {
        lib.remember_details(&id, &ready.path, &title, None)
    };
    if let Err(e) = remembered {
        tracing::warn!("remember_details: {e}");
    }
    let saved = lib.playback(&id).ok().flatten();
    let plan = if is_audio {
        let track = crate::music::track::gather(Some(lib), Some(&id), &ready.path);
        let plan = vuna_core::audio_plan(track.role(), saved.as_ref());
        ready.audio = Some(Box::new(track));
        plan
    } else {
        mode.plan(saved.as_ref())
    };
    ready.start = plan.start;
    ready.offer = plan.cue;
    ready.bookmarks = lib.bookmarks(&id).unwrap_or_default();
    ready.favorite_scenes = lib.favorite_scenes(&id).unwrap_or_default();
    // Songs get no chapters from scene changes: they have no scenes.
    ready.scenes_outdated = !is_audio && lib.scenes_outdated(&id).unwrap_or(false);
    ready.scenes_done = !ready.scenes_outdated && lib.scenes_scanned(&id).unwrap_or(false);
    ready.media = Some(id);
    ready
}
