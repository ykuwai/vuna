//! Sleeping tabs. With many tabs open, the ones not seen for a while close their mpv (decoder,
//! frames and render context: most of a tab's memory) and keep what they need to come back as
//! they were: the file, position, paused or ended, tracks, volume, speed, bookmarks. `state`
//! keeps the last snapshot meanwhile, so labels, the resume record and MCP `get_status` go on
//! as before. A tab wakes when it is shown again.

use super::{Tab, new_player};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, PlayerState, TrackKind};
use vuna_player::{OpenOptions, Player, Thumbnailer, VideoRenderer};

/// How long a waking tab keeps showing how it was left when its file doesn't come back as
/// expected (moved or deleted meanwhile).
const WAKE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Waking {
    /// When loading started (the player can only load once it has a renderer).
    since: Instant,
    /// Where the file was asked to start.
    start: f64,
    /// The tab was left at the end of its video: waking waits until mpv is there too, so the
    /// queue doesn't take the tab for one that just ended.
    ended: bool,
    /// Subtitle files to load again once the file is back, and whether to select each.
    pub(super) subtitles: Vec<(PathBuf, bool)>,
}

/// Longest wait for a stopped player to close its file before its renderer is freed anyway.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// What a tab let go of when it fell asleep. Closing an mpv takes 150-450 ms (decoders, GPU
/// context), too long for the UI thread, so the player is stopped first (mpv closes the file on
/// its own thread); then the renderer is freed on a frame, where the window's GL context is
/// current, and the rest (the player, the seek-bar thumbnailer's own mpv) on a worker thread.
pub struct Remains {
    // Dropped in this order: mpv wants its render context freed before the core.
    renderer: Option<VideoRenderer>,
    rest: Closing,
    stopped_at: Instant,
}

/// The parts of a sleeping tab that take long to close and need no GL: drop off the UI thread.
pub struct Closing {
    player: Arc<Player>,
    _thumbnailer: Option<(PathBuf, Thumbnailer)>,
}

impl Remains {
    /// The file is closed, so freeing the renderer won't wait for the decoders.
    pub fn ready(&self) -> bool {
        self.rest.player.is_idle() || self.stopped_at.elapsed() >= STOP_TIMEOUT
    }

    /// Frees the renderer (the window's GL context must be current) and returns the rest.
    pub fn release(self) -> Closing {
        drop(self.renderer);
        self.rest
    }
}

impl Tab {
    /// Its mpv is closed; it keeps only how it was left. A photo tab never had one.
    pub fn asleep(&self) -> bool {
        self.player.is_none() && self.photo.is_none()
    }

    /// Its file is being loaded again after sleeping.
    pub fn is_waking(&self) -> bool {
        self.waking.is_some()
    }

    /// Whether this tab could sleep while in the background: its video is loaded and paused or
    /// ended. One that plays (for its sound, say) stays awake.
    pub fn may_sleep(&self) -> bool {
        self.photo.is_none()
            && self.loaded
            && self.player.is_some()
            && self.waking.is_none()
            && self.opening.is_none()
            && !self.autoplay_pending
            && self.path.is_some()
            && self.failure.is_none()
            && !self.cast.is_on()
            && self.state_is_current()
            && (self.state.paused || self.state.eof)
    }

    /// This tab's file may not be read now: its volume was pulled out or is being ejected.
    pub fn file_let_go(&self, path: &std::path::Path) -> bool {
        self.source_gone.is_some() || crate::volumes::is_released(path)
    }

    /// Lets go of every file the tab holds: the player (it falls asleep, see `sleep`), the seek
    /// bar's thumbnailer, the chapter frames and a scene scan. What takes long to close is
    /// dropped on a counted thread, which an eject waits for (D-084).
    pub fn let_go(&mut self) -> Option<Remains> {
        if let Some(photo) = self.photo.as_mut() {
            photo.let_go(crate::viewer::engine(), self.id);
        }
        let thumbnailer = self.thumbnailer.take();
        // Dropping the chapter frames only tells their worker to stop (it holds a read guard
        // until it has); the images in it cannot leave this thread.
        *self.chapter_thumbs.get_mut() = None;
        let scenes = self.scenes.take().map(|s| s._detector);
        self.opening = None;
        if thumbnailer.is_some() || scenes.is_some() {
            crate::volumes::spawn_tracked("vuna-let-go", move || {
                drop(scenes);
                drop(thumbnailer);
            });
        }
        self.sleep()
    }

    /// Closes the player; `state` stays as the record of where the tab was.
    pub fn sleep(&mut self) -> Option<Remains> {
        let player = self.player.take()?;
        // Whatever it was loading is given up: the file comes back through `wake`.
        self.waking = None;
        player.apply(PlayerCommand::Stop);
        Some(Remains {
            renderer: self.renderer.take(),
            rest: Closing {
                player,
                _thumbnailer: self.thumbnailer.take(),
            },
            stopped_at: Instant::now(),
        })
    }

    /// Makes a player again and loads the file where the tab was left. Until it is back,
    /// `state` keeps the old snapshot and commands wait (see `refresh`).
    pub fn wake(&mut self) -> Result<(), String> {
        // A photo tab has no player to bring back.
        if self.player.is_some() || self.photo.is_some() {
            return Ok(());
        }
        // `path`, not `mpv_path`: after a rename the old name is gone.
        let path = self.path.clone().ok_or("the tab has no file")?;
        if self.file_let_go(&path) {
            return Err("the volume is not connected".into());
        }
        let player = new_player(&self.ui, &self.dirty)?;
        let st = &self.state;
        for cmd in [
            PlayerCommand::SetVolume(st.volume),
            PlayerCommand::SetMute(st.muted),
            PlayerCommand::SetSpeed(st.speed),
            PlayerCommand::SetSubtitleVisible(st.subtitle_visible),
        ] {
            player.apply(cmd);
        }
        player.set_audio_view(self.is_audio());
        let tracks = wake_tracks(st, self.added_subtitles.len());
        let ended = st.eof;
        let start = if ended { st.duration() } else { st.position };
        player.open_with(
            &path,
            OpenOptions {
                start: Some(start),
                // Only paused or ended tabs sleep. An ended one is loaded playing: it reaches
                // its end at once and stays there (loaded paused, it would stop on the last
                // frame, short of the end).
                paused: !ended,
                audio: tracks.audio,
                subtitle: tracks.subtitle,
            },
        );
        let subtitles = self
            .added_subtitles
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), tracks.added_selected == Some(i)))
            .collect();
        self.set_mpv_path(Some(path));
        self.waking = Some(Waking {
            since: Instant::now(),
            start,
            ended,
            subtitles,
        });
        self.player = Some(Arc::new(player));
        Ok(())
    }

    /// Takes mpv's state (after a `sync-tick`). A sleeping tab keeps its snapshot; a waking one
    /// too, until its file is back where it was left.
    pub fn refresh(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let fresh = player.state();
        if let Some(w) = &mut self.waking {
            if self.renderer.is_none() {
                // Not loading yet (it loads once shown).
                w.since = Instant::now();
                return;
            }
            let back = fresh
                .media
                .as_ref()
                .is_some_and(|m| Some(&m.path) == self.mpv_path.as_ref() && m.duration.is_some());
            let settled = back && (fresh.position - w.start).abs() < 2.0 && (!w.ended || fresh.eof);
            if !settled {
                if w.since.elapsed() < WAKE_TIMEOUT {
                    return;
                }
                tracing::warn!("tab {} did not come back as it was left", self.id);
            }
            let w = self.waking.take().expect("waking");
            if back {
                for (path, select) in w.subtitles {
                    player.restore_subtitle(&path, select);
                }
                // Loading a file starts plain: the repeat and the delays come back now.
                for cmd in restore_sync(&self.sync) {
                    player.apply(cmd);
                }
            }
            for cmd in self.queued.take() {
                player.apply(cmd);
            }
        }
        self.state = fresh;
        self.cast.after_refresh(&mut self.state);
        self.sync = player.sync();
    }

    /// Looks at whether mpv could open this tab's file, and what kind of trouble it was when
    /// not. The file is only looked at once per failure.
    pub fn update_failure(&mut self) {
        let failed = match (&self.player, &self.mpv_path) {
            (Some(p), Some(path)) if self.waking.is_none() => p
                .load_failure()
                .filter(|f| std::path::Path::new(&f.path) == path.as_path()),
            _ => None,
        };
        match failed {
            Some(f) => {
                let path = PathBuf::from(&f.path);
                if self.failure.as_ref().map(|(p, _)| p) != Some(&path) {
                    let kind = crate::failure::classify(f.code, &path);
                    tracing::info!(
                        "{} could not be opened ({}): {kind:?}",
                        path.display(),
                        f.code
                    );
                    self.failure = Some((path, kind));
                }
            }
            None => self.failure = None,
        }
    }
}

/// The commands that bring back a video's A-B repeat and delays after it was loaded again.
fn restore_sync(sync: &vuna_core::sync::SyncInfo) -> Vec<PlayerCommand> {
    let mut cmds = Vec::new();
    if !sync.ab.is_empty() {
        cmds.push(PlayerCommand::SetAbLoop {
            a: sync.ab.a,
            b: sync.ab.b,
        });
    }
    if sync.looping {
        cmds.push(PlayerCommand::SetLoop(true));
    }
    if sync.delays.subtitle != 0.0 {
        cmds.push(PlayerCommand::SetSubtitleDelay(sync.delays.subtitle));
    }
    if sync.delays.audio != 0.0 {
        cmds.push(PlayerCommand::SetAudioDelay(sync.delays.audio));
    }
    cmds
}

/// Tracks to ask for when loading a file again.
#[derive(Debug, PartialEq)]
pub(super) struct WakeTracks {
    pub audio: Option<Option<i64>>,
    pub subtitle: Option<Option<i64>>,
    /// Which of the hand-added subtitle files was selected (it is selected again when added).
    pub added_selected: Option<usize>,
}

/// The tracks selected in `st`, as load options. A kind without tracks is left to mpv. The
/// `added` subtitle files added by hand came after the file loaded, so they are the last
/// subtitle tracks; they are only there once added again, so one of them being selected loads
/// with subtitles off and selects it when it is added.
pub(super) fn wake_tracks(st: &PlayerState, added: usize) -> WakeTracks {
    let choice = |kind| {
        st.tracks_of(kind).next()?;
        Some(st.selected(kind).map(|t| t.id))
    };
    let mut tracks = WakeTracks {
        audio: choice(TrackKind::Audio),
        subtitle: choice(TrackKind::Subtitle),
        added_selected: None,
    };
    if let Some(selected) = st.selected(TrackKind::Subtitle).filter(|t| t.external) {
        let mut ids: Vec<i64> = st.tracks_of(TrackKind::Subtitle).map(|t| t.id).collect();
        ids.sort_unstable();
        // Fewer tracks than files when a file could not be loaded.
        let present = added.min(ids.len());
        let first = ids.len() - present;
        if let Some(pos) = ids.iter().position(|&id| id == selected.id)
            && pos >= first
        {
            tracks.added_selected = Some(added - present + (pos - first));
            tracks.subtitle = Some(None);
        }
    }
    tracks
}

/// What the choice of tabs to put to sleep looks at, per tab.
#[derive(Debug, Clone, Copy)]
pub struct SleepCandidate {
    /// Holds a video with its player open.
    pub awake: bool,
    /// Awake, in the background, and paused or ended (see `Tab::may_sleep`).
    pub may_sleep: bool,
    /// When it was last shown.
    pub last_shown: u64,
}

/// The tabs to put to sleep so that at most `limit` stay awake, the longest unseen first. Tabs
/// that may not sleep (the visible one, playing ones) are never chosen, so more than `limit`
/// stay awake when there aren't enough others.
pub fn tabs_to_sleep(tabs: &[SleepCandidate], limit: usize) -> Vec<usize> {
    let awake = tabs.iter().filter(|t| t.awake).count();
    let mut idle: Vec<usize> = (0..tabs.len())
        .filter(|&i| tabs[i].awake && tabs[i].may_sleep)
        .collect();
    idle.sort_by_key(|&i| tabs[i].last_shown);
    idle.truncate(awake.saturating_sub(limit));
    idle
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::Track;

    fn tab(awake: bool, may_sleep: bool, last_shown: u64) -> SleepCandidate {
        SleepCandidate {
            awake,
            may_sleep,
            last_shown,
        }
    }

    #[test]
    fn nothing_sleeps_within_the_limit() {
        let tabs = [tab(true, false, 4), tab(true, true, 1), tab(true, true, 2)];
        assert!(tabs_to_sleep(&tabs, 3).is_empty());
        assert!(tabs_to_sleep(&[], 3).is_empty());
    }

    #[test]
    fn the_repeat_and_the_delays_come_back_after_a_wake_only_when_set() {
        use vuna_core::sync::{AbLoop, Delays, SyncInfo};
        assert!(restore_sync(&SyncInfo::default()).is_empty());
        let sync = SyncInfo {
            ab: AbLoop {
                a: Some(1.0),
                b: Some(2.0),
            },
            delays: Delays {
                subtitle: 0.3,
                audio: 0.0,
            },
            looping: true,
        };
        assert_eq!(
            restore_sync(&sync),
            vec![
                PlayerCommand::SetAbLoop {
                    a: Some(1.0),
                    b: Some(2.0)
                },
                PlayerCommand::SetLoop(true),
                PlayerCommand::SetSubtitleDelay(0.3),
            ]
        );
    }

    #[test]
    fn the_longest_unseen_sleep_first() {
        let tabs = [
            tab(true, true, 5),
            tab(true, true, 2),
            tab(true, false, 9), // visible
            tab(true, true, 7),
            tab(true, true, 1),
        ];
        assert_eq!(tabs_to_sleep(&tabs, 4), vec![4]);
        assert_eq!(tabs_to_sleep(&tabs, 3), vec![4, 1]);
        assert_eq!(tabs_to_sleep(&tabs, 1), vec![4, 1, 0, 3]);
    }

    #[test]
    fn sleeping_tabs_do_not_count() {
        let tabs = [
            tab(false, false, 1),
            tab(false, false, 2),
            tab(true, true, 3),
            tab(true, false, 4),
        ];
        assert!(tabs_to_sleep(&tabs, 2).is_empty());
        assert_eq!(tabs_to_sleep(&tabs, 1), vec![2]);
    }

    #[test]
    fn playing_tabs_stay_awake_even_past_the_limit() {
        // Two playing in the background, one paused, the visible one.
        let tabs = [
            tab(true, false, 1),
            tab(true, false, 2),
            tab(true, true, 3),
            tab(true, false, 4),
        ];
        assert_eq!(tabs_to_sleep(&tabs, 2), vec![2]);
        let all_playing = [
            tab(true, false, 1),
            tab(true, false, 2),
            tab(true, false, 3),
        ];
        assert!(tabs_to_sleep(&all_playing, 1).is_empty());
    }

    fn track(id: i64, kind: TrackKind, external: bool, selected: bool) -> Track {
        Track {
            id,
            kind,
            title: None,
            language: None,
            codec: None,
            external,
            selected,
            file: None,
            ff_index: None,
        }
    }

    fn state(tracks: Vec<Track>) -> PlayerState {
        PlayerState {
            tracks,
            ..PlayerState::default()
        }
    }

    #[test]
    fn wake_keeps_the_chosen_tracks() {
        use TrackKind::*;
        let st = state(vec![
            track(1, Video, false, true),
            track(1, Audio, false, false),
            track(2, Audio, false, true),
            track(1, Subtitle, false, false),
            track(2, Subtitle, true, true), // found next to the file
        ]);
        assert_eq!(
            wake_tracks(&st, 0),
            WakeTracks {
                audio: Some(Some(2)),
                subtitle: Some(Some(2)),
                added_selected: None
            }
        );
    }

    #[test]
    fn wake_turns_off_what_was_off_and_leaves_missing_kinds_to_mpv() {
        use TrackKind::*;
        let st = state(vec![
            track(1, Video, false, true),
            track(1, Subtitle, false, false),
        ]);
        assert_eq!(
            wake_tracks(&st, 0),
            WakeTracks {
                audio: None,
                subtitle: Some(None),
                added_selected: None
            }
        );
    }

    #[test]
    fn a_selected_hand_added_subtitle_is_selected_when_added_again() {
        use TrackKind::*;
        let st = state(vec![
            track(1, Subtitle, false, false),
            track(2, Subtitle, true, false), // found next to the file
            track(3, Subtitle, true, false), // added first
            track(4, Subtitle, true, true),  // added second
        ]);
        assert_eq!(
            wake_tracks(&st, 2),
            WakeTracks {
                audio: None,
                subtitle: Some(None),
                added_selected: Some(1)
            }
        );
        // The file's own external subtitle selected: not one of the added ones.
        let st = state(vec![
            track(1, Subtitle, true, true),
            track(2, Subtitle, true, false),
        ]);
        assert_eq!(wake_tracks(&st, 1).subtitle, Some(Some(1)));
        assert_eq!(wake_tracks(&st, 1).added_selected, None);
    }
}
