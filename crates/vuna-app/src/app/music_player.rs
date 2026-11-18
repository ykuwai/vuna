//! The window's side of the app-wide music player (D-083, `music::player`): songs, podcasts and
//! audiobooks play in it, never in a tab, from the Music page, a folder page, the file dialog, a
//! drop, the command line and MCP. A song that starts shows its play page (`play_page`), which the
//! I key keeps small in the mini player; `music::bar` fills their state. A video that starts
//! playing pauses it, and nothing plays it again but the user. Only one window plays music:
//! starting a song in one stops the others'.

use super::*;
use crate::music::player::{FolderSongs, SongInfo};
use crate::music::queue::{AtEnd, MusicQueue, video_started};
use vuna_core::PreviousPress;

/// Where the keys of the music player come from now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicKeys {
    /// Not to the music player: no song, or a video, a photo or the viewer is in front.
    Off,
    /// The song's play page is in front: the player's keys are all the music's.
    PlayPage,
    /// A page with the song in the mini player: the keys the page has no use for.
    Mini,
}

impl App {
    /// The music player's tab, while it holds a song.
    pub fn music_tab(&self) -> Option<&Tab> {
        self.music.tab.as_ref().filter(|t| t.loaded)
    }

    pub fn music_loaded(&self) -> bool {
        self.music_tab().is_some()
    }

    /// The song moves on (not paused, not at its end).
    pub fn music_playing(&self) -> bool {
        self.music_tab().is_some_and(|t| {
            t.opening.is_some() || (t.state_is_current() && !t.state.paused && !t.state.eof)
        })
    }

    /// The song's play page is in front.
    pub fn music_page_open(&self) -> bool {
        self.music_loaded()
            && self.showing_home
            && self
                .browse
                .get(self.active_browse)
                .is_some_and(|t| matches!(t.layer(), Some(crate::browse::Layer::Song { .. })))
    }

    /// Who the player's keys go to (see `keys.rs`).
    pub fn music_keys(&self) -> MusicKeys {
        if !self.music_loaded() || !self.showing_home || self.overlay_exists() {
            MusicKeys::Off
        } else if self.music_page_open() {
            MusicKeys::PlayPage
        } else if self.mini_player() == Some(super::Mini::Song) {
            MusicKeys::Mini
        } else {
            MusicKeys::Off
        }
    }

    /// Plays song `start` of `songs`; the others are what plays before and after it (the Up
    /// next list). Shuffle and repeat stay as the user left them.
    pub(crate) fn music_play(&mut self, songs: Vec<SongInfo>, start: usize, name: &str) {
        if start >= songs.len() {
            return;
        }
        if self.music.tab.is_none() {
            match Tab::new(self.ids.next(), self.ui.clone(), self.dirty.clone()) {
                Ok(tab) => self.music.tab = Some(tab),
                Err(e) => {
                    tracing::warn!("no music player: {e}");
                    return;
                }
            }
        }
        // One music at a time across the windows.
        let me = self.window;
        crate::windows::each_other_app(|other| {
            if other.window != me {
                other.music_stop();
            }
        });
        let paths: Vec<PathBuf> = songs.iter().map(|s| s.path.clone()).collect();
        let (shuffle, repeat) = (self.music.queue.shuffle(), self.music.queue.repeat);
        self.music.queue = self
            .music
            .with_rng(|rng| MusicQueue::new(paths, start, name, shuffle, repeat, rng));
        self.music.info = songs.into_iter().map(|s| (s.path.clone(), s)).collect();
        self.music.changed();
        *self.music.pending_list.locked() = None;
        // The user chose music: the video in front waits (it is not the one playing any more),
        // and so do the tabs' videos playing unseen.
        if self.has_media() && !self.photo_mode() && !self.tab().state.paused {
            self.apply(PlayerCommand::Pause);
        }
        self.pause_tab_videos();
        self.music_open_current(None);
        // The song's play page comes in front (a window opened for a song has no page yet).
        if let Some(path) = self.music.queue.current().map(Path::to_path_buf) {
            self.open_song_page(&path);
        }
        self.music.video_was_playing = self.video_playing();
        self.poke();
    }

    /// When `first` is a song: plays it in the music player with the songs of `paths` (a
    /// playlist, a page's "Play all", files dropped together) as its Up next, and says so. A
    /// list of one song goes through its folder instead.
    pub(crate) fn music_play_list(&mut self, paths: &[PathBuf], first: &Path, name: &str) -> bool {
        if !crate::folder::is_audio_file(first) {
            return false;
        }
        let songs: Vec<SongInfo> = paths
            .iter()
            .filter(|p| crate::folder::is_audio_file(p))
            .map(|p| SongInfo::bare(p))
            .collect();
        match songs.iter().position(|s| s.path == first) {
            Some(at) if songs.len() > 1 => self.music_play(songs, at, name),
            _ => self.music_play_file(first, None),
        }
        true
    }

    /// Plays `path` by itself (a file dialog, a drop, the command line, MCP): the songs of its
    /// folder, listed on a worker, become what plays before and after it.
    pub(crate) fn music_play_file(&mut self, path: &Path, start: Option<f64>) {
        let path = canonical(path);
        self.music_play(
            vec![SongInfo::bare(&path)],
            0,
            &crate::folder::file_name(path.parent().unwrap_or(&path)),
        );
        if let Some(at) = start
            && let Some(id) = self.music_tab().map(|t| t.id)
        {
            self.pending_start = Some((id, at));
        }
        let (Some(dir), library) = (path.parent().map(Path::to_path_buf), self.library.clone())
        else {
            return;
        };
        let pending = self.music.pending_list.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-music-folder", move || {
            let songs = crate::music::player::folder_songs(library.as_deref(), &dir);
            *pending.locked() = Some(FolderSongs {
                for_song: path,
                songs,
            });
            notify::tick(&ui);
        });
    }

    /// A song asked for in the background (a middle click): added to the end of Up next while
    /// music is loaded, played otherwise.
    pub(crate) fn music_add(&mut self, path: &Path) {
        if !self.music_loaded() {
            self.music_play_file(path, None);
            return;
        }
        let path = canonical(path);
        self.music
            .info
            .entry(path.clone())
            .or_insert_with(|| SongInfo::bare(&path));
        self.music.queue.add(path);
        self.music.changed();
        let note = self.ui().global::<crate::Strings>().get_added_up_next();
        self.note(note);
        self.poke();
    }

    /// "Play next": the songs come right after the one playing, in their order ("Add to queue"
    /// puts them at the end, [`App::music_add`]). With no music loaded the first one plays.
    pub(crate) fn music_play_next(&mut self, paths: &[PathBuf]) {
        let Some((first, rest)) = paths.split_first() else {
            return;
        };
        let paths = if self.music_loaded() {
            paths
        } else {
            self.music_play_file(first, None);
            if !self.music_loaded() {
                return;
            }
            rest
        };
        if paths.is_empty() {
            return;
        }
        let songs: Vec<PathBuf> = paths.iter().map(|p| canonical(p)).collect();
        for song in &songs {
            self.music
                .info
                .entry(song.clone())
                .or_insert_with(|| SongInfo::bare(song));
        }
        self.music.queue.insert_next(songs);
        self.music.changed();
        let note = self.ui().global::<crate::Strings>().get_playing_next();
        self.note(note);
        self.poke();
    }

    /// Hands the queue's current song to the player.
    fn music_open_current(&mut self, start: Option<f64>) {
        let Some(path) = self.music.queue.current().map(Path::to_path_buf) else {
            return;
        };
        self.music.previous.borrow_mut().forget();
        self.save_position(true);
        self.start_open_in(Slot::Music, &path, start, false);
    }

    /// Stops the music and lets its player go (another window plays music now).
    pub fn music_stop(&mut self) {
        // Where a podcast or an audiobook was left is saved while the player is still here
        // (taken first, it was not, and up to the last few seconds were lost).
        if self.music.tab.is_some() {
            self.save_position(true);
        }
        if let Some(tab) = self.music.tab.take() {
            tab.apply(PlayerCommand::Stop);
            self.graveyard.push((Instant::now(), tab));
        }
        self.music.queue = MusicQueue::default();
        self.music.info.clear();
        self.music.changed();
        if self.play.mini == Some(super::Mini::Song) {
            self.play.mini = None;
        }
        self.poke();
    }

    /// Plays the song again where it was paused (its page came back in front).
    pub fn music_resume(&mut self) {
        if let Some(tab) = self.music_tab()
            && tab.state.paused
        {
            tab.apply(PlayerCommand::Play);
            self.poke();
        }
    }

    /// The list the songs go through becomes `songs` (a chip of the play page), named `name`;
    /// the song playing stays, at its place in the new list (at its top when it is not in it).
    pub(crate) fn music_relist(&mut self, songs: Vec<SongInfo>, current: &Path, name: &str) {
        let mut paths: Vec<PathBuf> = songs.iter().map(|s| s.path.clone()).collect();
        if !paths.iter().any(|p| p == current) {
            paths.insert(0, current.to_path_buf());
        }
        for s in songs {
            self.music.info.insert(s.path.clone(), s);
        }
        let mut q = std::mem::take(&mut self.music.queue);
        q.name = name.to_owned();
        self.music.with_rng(|rng| q.replace_list(paths, rng));
        self.music.queue = q;
        self.music.changed();
        self.poke();
    }

    /// Pauses the music (a video started).
    pub fn music_pause(&self) {
        if let Some(tab) = self.music_tab()
            && !tab.state.paused
        {
            self.note_song_pause_asked();
            tab.apply(PlayerCommand::Pause);
        }
    }

    /// Play/pause: a song at its end starts over.
    pub fn music_toggle(&mut self) {
        let Some(tab) = self.music_tab() else { return };
        if tab.state.eof && tab.state_is_current() {
            tab.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
            tab.apply(PlayerCommand::Play);
        } else {
            tab.apply(PlayerCommand::TogglePause);
        }
        self.poke();
    }

    pub fn music_apply(&self, cmd: PlayerCommand) {
        if matches!(cmd, PlayerCommand::Seek(_)) {
            self.music.previous.borrow_mut().forget();
        }
        if let Some(tab) = self.music_tab() {
            match cmd {
                // Remembered for the folder, as a video's (D-044).
                PlayerCommand::SetSpeed(_) | PlayerCommand::StepSpeed { .. } => {
                    self.change_speed_of(tab, cmd)
                }
                cmd => tab.apply(cmd),
            }
        }
    }

    pub fn music_skip(&self, secs: f64) {
        self.music_apply(PlayerCommand::Seek(SeekTarget::Relative(secs)));
    }

    /// A press on the seek line, as a share of the song.
    pub fn music_seek_fraction(&self, fraction: f64) {
        let Some(tab) = self.music_tab() else { return };
        let duration = tab.duration();
        if duration.is_finite() && duration > 0.0 {
            let at = fraction.clamp(0.0, 1.0) * duration;
            self.music_apply(PlayerCommand::Seek(SeekTarget::Absolute(at)));
        }
    }

    /// A chapter of spoken audio, or a percent of the song (the digit keys).
    pub fn music_seek(&self, target: SeekTarget) {
        let Some(tab) = self.music_tab() else { return };
        let st = &tab.state;
        let starts: Vec<f64> = tab.markers().iter().map(|m| m.time).collect();
        let at = target.resolve(st.position, st.duration(), &starts);
        self.music_apply(PlayerCommand::Seek(SeekTarget::Absolute(at)));
    }

    /// The next song (the button, Shift+N, the media keys). False at the end of the list.
    pub fn music_next(&mut self) -> bool {
        if self.music.queue.next().is_none() {
            return false;
        }
        self.music.changed();
        self.music_open_current(None);
        self.poke();
        true
    }

    /// The previous button: the start of the song, and a press soon after that the song
    /// before (YouTube's rule, as a video's).
    pub fn music_previous(&mut self) {
        let Some(tab) = self.music_tab() else { return };
        let (song, position) = (tab.path.clone().unwrap_or_default(), tab.state.position);
        let press = self
            .music
            .previous
            .borrow_mut()
            .press(&song, position, Instant::now());
        if press == PreviousPress::PreviousVideo && self.music.queue.previous().is_some() {
            self.music.changed();
            self.music_open_current(None);
        } else {
            self.music_apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
            self.music
                .previous
                .borrow_mut()
                .note_restart(&song, Instant::now());
        }
        self.poke();
    }

    /// A row of Up next.
    pub fn music_jump(&mut self, row: usize) {
        if row == self.music.queue.position() {
            return;
        }
        if self.music.queue.jump(row).is_some() {
            self.music.changed();
            self.music_open_current(None);
            self.poke();
        }
    }

    pub fn music_remove(&mut self, row: usize) {
        if self.music.queue.remove(row) {
            self.music.changed();
            self.poke();
        }
    }

    pub fn music_cycle_repeat(&mut self) {
        self.music.queue.repeat = self.music.queue.repeat.cycled();
        self.poke();
    }

    pub fn music_toggle_shuffle(&mut self) {
        let on = !self.music.queue.shuffle();
        let mut q = std::mem::take(&mut self.music.queue);
        self.music.with_rng(|rng| q.set_shuffle(on, rng));
        self.music.queue = q;
        self.music.changed();
        self.poke();
    }

    /// The volume of the music, apart from the one videos start at.
    pub fn music_set_volume(&self, volume: f64) {
        let Some(tab) = self.music_tab() else { return };
        tab.apply(PlayerCommand::SetVolume(volume.clamp(0.0, 100.0)));
        if tab.state.muted && volume > 0.0 {
            tab.apply(PlayerCommand::SetMute(false));
        }
    }

    /// The volume up or down by `delta` (the arrow keys).
    pub fn music_volume_by(&self, delta: f64) {
        if let Some(tab) = self.music_tab() {
            self.music_set_volume(tab.state.volume + delta);
        }
    }

    /// A video (a tab's, or the one playing over a page) plays now.
    fn video_playing(&self) -> bool {
        let tabs = self.tabs.iter().any(|t| {
            t.loaded
                && !t.is_photo()
                && t.opening.is_none()
                && t.state_is_current()
                && !t.state.paused
                && !t.state.eof
        });
        tabs || self.overlay_video.as_ref().is_some_and(|ov| {
            self.overlay_video_live() && !ov.tab.state.paused && !ov.tab.state.eof
        })
    }

    /// In every sync: the player's state, the end of a song, the folder that came for a song
    /// opened by itself, and a video that started.
    pub(super) fn music_sync(&mut self) {
        self.song_tags_sync();
        let video_playing = self.video_playing();
        let started = video_started(self.music.video_was_playing, video_playing);
        self.music.video_was_playing = video_playing;
        if started {
            self.music_pause();
            crate::windows::each_other_app(|other| other.music_pause());
        }
        let Some(tab) = self.music.tab.as_mut() else {
            return;
        };
        tab.set_visible(false);
        tab.refresh();
        tab.update_failure();
        if tab.state_is_current() {
            tab.waiting_at = None;
        }
        // The song runs into its end and moves on: no hold at the end (D-160) for music.
        if let Some(p) = tab.player() {
            p.set_stop_at_end(false);
        }
        let ended = tab.take_ended();
        let duration = tab.duration();
        self.music.duration.set(duration);
        // The songs of the folder of a song opened by itself.
        let listed = self.music.pending_list.locked().take();
        if let Some(FolderSongs { for_song, songs }) = listed
            && self.music.queue.current() == Some(for_song.as_path())
            && self.music.queue.len() == 1
        {
            let paths: Vec<PathBuf> = songs.iter().map(|s| s.path.clone()).collect();
            let mut q = std::mem::take(&mut self.music.queue);
            let replaced = self.music.with_rng(|rng| q.replace_list(paths, rng));
            self.music.queue = q;
            if replaced {
                self.music.info = songs.into_iter().map(|s| (s.path.clone(), s)).collect();
                self.music.changed();
            }
        }
        if ended {
            match self.music.queue.at_end() {
                AtEnd::Again => {
                    if let Some(tab) = self.music_tab() {
                        tab.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
                        tab.apply(PlayerCommand::Play);
                    }
                }
                AtEnd::Next(_) => {
                    self.music.changed();
                    self.music_open_current(None);
                }
                AtEnd::Stop => {}
            }
        }
    }
}
