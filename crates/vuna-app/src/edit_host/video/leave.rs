//! Leaving the editor, for whatever reason: another video in its tab, another tab in front,
//! Home, the tab or the window closing, quitting.
//!
//! What was lost before: a take recorded from the playhead "until Stop" runs on a little past
//! the end of the video (`record::TAIL`). The video ended first, autoplay put the next video in
//! the tab, the editor was dropped, and dropping the take (`Sound`'s `Drop`) threw away what it
//! had recorded: the clip never reached the edit list, so the sidecar written on the way out
//! did not have it. Now
//! - the end of a video does nothing while its tab has the editor ([`App::video_edit_holds`],
//!   asked by autoplay and the queue): mpv keeps the last frame (`keep-open`);
//! - an editor that is left ends a running take into a clip first and writes its edit at once
//!   ([`Editor::settle`]), from `stash_editor`, from its `Drop`, and when it is no longer in
//!   front (a take cannot go on there: nothing pumps it).

use super::Editor;
use super::record::PlayerStep;
use super::sound::finish_take;
use crate::app::App;
use vuna_core::{PlayerCommand, TabId};

/// Whether the end of the video in tab `tab` stays where it is instead of moving on: the editor
/// is open on that tab (with or without a take running).
pub(super) fn holds_end(editor_tab: Option<TabId>, tab: TabId) -> bool {
    editor_tab == Some(tab)
}

impl Editor {
    /// A running take becomes a clip of what it recorded, and the edit is written now. Returns
    /// what the player must still do for the take (unmute it).
    pub(super) fn settle(&mut self) -> Vec<PlayerStep> {
        let mut steps = Vec::new();
        if let Some(r) = self.sound.record.as_mut() {
            let (more, ended) = r.stop();
            steps = more;
            finish_take(self, ended);
        }
        // A clip or a volume dragged when the editor was left (its release never comes): the
        // drag ends where it is, as one undo step.
        self.end_drags();
        // The preview and the range playing are over: nothing skips parts behind the user's back.
        self.preview.on = false;
        self.parts.range_play = None;
        // A microphone test is not left running where nothing shows or stops it.
        self.sound.leave();
        if let Some(store) = self.store {
            store.flush_one(&self.path);
        }
        steps
    }
}

impl App {
    /// Whether the editor is open on tab `tab`: its video's end does not move on (autoplay, the
    /// queue), so a take over the end and the edit stay with it.
    pub fn video_edit_holds(&self, tab: TabId) -> bool {
        holds_end(self.slot().editor.as_ref().map(|e| e.tab), tab)
    }

    /// Whether a take is being recorded in the editor in front (Space and K do nothing then).
    pub fn video_edit_recording(&self) -> bool {
        self.front_editor().is_some_and(|e| e.sound.recording())
    }

    /// The mute the player of tab `tab` really has when a take muted it for itself (the player
    /// says muted, but that is the take's): what a tab moved to another window keeps.
    pub fn video_edit_true_mute(&self, tab: TabId) -> Option<bool> {
        let e = self.slot().editor.as_ref().filter(|e| e.tab == tab)?;
        e.sound.record.as_ref()?.muted_for_take()
    }

    /// Settles the editor before it is dropped, and gives the player of its tab back what a
    /// take changed (its mute).
    pub(super) fn settle_editor(&mut self) {
        // A held period's play ends (the speed given back) before the editor goes.
        if self
            .slot()
            .editor
            .as_ref()
            .is_some_and(|e| e.hold.is_some())
        {
            self.video_edit_end_hold();
        }
        let Some(e) = self.slot_mut().editor.as_mut() else {
            return;
        };
        let tab = e.tab;
        let steps = e.settle();
        self.release_editor_player();
        let Some(t) = self.video_by_id(tab) else {
            return;
        };
        // The take's pause (the tab may be behind another now) and its mute put back: the
        // player is the tab's, whatever file it shows now.
        for step in steps {
            match step {
                PlayerStep::Mute(m) => t.apply(PlayerCommand::SetMute(m)),
                PlayerStep::Pause => t.apply(PlayerCommand::Pause),
                PlayerStep::Seek(_) | PlayerStep::Play => {}
            }
        }
    }

    /// The player of the editor's tab gets back what the editor put on it: its own sound (the
    /// preview's mix out; its audio track chosen again only while it still shows the edited
    /// file, a track id of another file would be wrong), no mask filter, no overlay composite.
    /// Cheap and safe to call again: only what is on is taken off.
    pub(super) fn release_editor_player(&mut self) {
        let Some(e) = self.slot_mut().editor.as_mut() else {
            return;
        };
        let (tab, path) = (e.tab, e.path.clone());
        let restore = e.take_preview_track();
        let (masks_on, overlays_on) = (e.masks_applied(), e.overlays_applied());
        let t = self.video_by_id(tab);
        let same_file = t.is_some_and(|t| t.path.as_deref() == Some(path.as_path()));
        if let (Some(restore), Some(t)) = (restore, t) {
            t.play_external_audio(None, if same_file { restore } else { None });
        }
        if masks_on {
            self.masks_release();
        }
        if overlays_on {
            self.overlays_release();
        }
    }

    /// Every sync: an editor that is not in front (another tab, Home, a photo, another file in
    /// its tab while it exports) ends its take, lets its player go and writes its edit at once.
    pub(super) fn settle_hidden_editor(&mut self) {
        let hidden = self.slot().editor.is_some() && self.front_editor().is_none();
        if hidden {
            self.settle_editor();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::record::{Recording, take_path};
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use vuna_record::fake::FakeBackend;
    use vuna_record::{CountIn, DeviceChoice, MicPermission, Recorder};
    use vuna_videoedit::{ClipKind, ClipMode, sidecar};

    #[test]
    fn the_end_of_the_edited_video_stays() {
        assert!(holds_end(Some(3), 3));
        assert!(!holds_end(Some(3), 4), "another tab moves on as always");
        assert!(!holds_end(None, 3));
        // Held, the end stays even with a queue and autoplay on.
        use crate::app::video_session::{EndAction, NextKind, end_action};
        let held = holds_end(Some(3), 3);
        assert_eq!(
            end_action(true, held, false, false, true, NextKind::Video),
            EndAction::Stay
        );
    }

    fn editor(dir: &Path) -> (Editor, PathBuf) {
        super::super::testing::remembering_for(dir, 10.0)
    }

    /// A take on the fake microphone over `range`, pumped until it records.
    fn recording(video: &Path, range: (f64, f64)) -> Recording {
        let rec = Arc::new(Recorder::new(FakeBackend::default()));
        let mut r = Recording::begin(
            range,
            ClipMode::Replace,
            take_path(video, "20261016-120000"),
            DeviceChoice::Default,
            MicPermission::Granted,
            Arc::new(move |req| rec.start(req)),
            Arc::new(|| {}),
        )
        .unwrap();
        r.count_in = CountIn {
            beats: 1,
            interval: Duration::from_millis(20),
            lead: Duration::from_millis(60),
            ..CountIn::default()
        };
        r.pre_roll = 0.0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while r.stage(Instant::now()) < 2 {
            let _ = r.pump(Instant::now());
            assert!(Instant::now() < deadline, "the take never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Some sound arrives: a tenth of a second of the range is recorded.
        while r
            .timeline_at(Instant::now())
            .is_none_or(|t| t < range.0 + 0.1)
        {
            assert!(r.pump(Instant::now()).1.is_none(), "the take ended early");
            assert!(Instant::now() < deadline, "no sound came");
            std::thread::sleep(Duration::from_millis(5));
        }
        r
    }

    #[test]
    fn a_take_running_when_the_editor_goes_is_kept_and_written() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = editor(dir.path());
        e.sound.record = Some(recording(&video, (9.5, 10.0)));
        // The editor goes (another video in its tab, the window closing...) while the take
        // still runs past the end of the video.
        drop(e);
        let sc = sidecar::read(&video)
            .unwrap()
            .expect("written on the way out");
        let list = sc.edit_list().unwrap();
        assert_eq!(list.audio().clips.len(), 1, "the take is kept");
        let clip = &list.audio().clips[0];
        assert_eq!(clip.kind, ClipKind::Recording);
        assert!(dir.path().join(&clip.file).exists());
    }

    #[test]
    fn settling_ends_the_take_into_a_clip_and_writes_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = editor(dir.path());
        e.sound.record = Some(recording(&video, (2.0, 8.0)));
        let _ = e.settle();
        assert!(!e.sound.recording());
        assert_eq!(e.edl.audio().clips.len(), 1);
        // Written now, not a moment later.
        let sc = sidecar::read(&video).unwrap().expect("written at once");
        assert_eq!(sc.edit_list().unwrap().audio().clips.len(), 1);
        // Settling again changes nothing.
        let _ = e.settle();
        assert_eq!(e.edl.audio().clips.len(), 1);
    }

    #[test]
    fn a_microphone_test_ends_when_the_editor_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = editor(dir.path());
        let backend = FakeBackend::default();
        let open = backend.open_inputs.clone();
        let rec = Arc::new(Recorder::new(backend));
        let opener: super::super::mictest::Opener = Arc::new(move |c| rec.monitor(c));
        e.sound.mic.start(
            DeviceChoice::Default,
            MicPermission::Granted,
            opener.clone(),
            Arc::new(|| {}),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !e.sound.mic.is_live() {
            e.sound
                .mic
                .pump(Instant::now(), || opener.clone(), Arc::new(|| {}));
            assert!(Instant::now() < deadline, "the test never opened");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Another tab comes in front: the editor settles, the microphone is let go.
        let _ = e.settle();
        assert!(!e.sound.mic.is_on());
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
