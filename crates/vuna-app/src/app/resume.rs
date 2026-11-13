//! What opening a video with a saved position does (Settings, Playback). The decision itself is
//! `vuna_core::ResumeMode::plan`, called by the open worker (`open.rs`), which every way of
//! opening goes through; here are the setting, the "Continued from 12:34 / Start over" cue of
//! "Ask me", and the position the menu's two rows lead to.

use super::*;
use vuna_core::{Clock, PlayerCommand, ResumeCue, ResumeMode, SeekTarget};

impl App {
    /// Settings, Playback, "When a video has a saved position".
    pub fn resume_mode(&self) -> ResumeMode {
        self.prefs.borrow().resume_mode.resolved()
    }

    pub fn set_resume_mode(&mut self, mode: ResumeMode) {
        if self.resume_mode() == mode {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.resume_mode = mode);
        crate::windows::each_ui(|ui| {
            ui.set_resume_mode(mode.to_index());
            ui.global::<crate::ResumeNote>()
                .set_mode_beginning(mode == ResumeMode::Beginning);
        });
    }

    /// Where the file at `path` would resume (the same rule as every other place), for the
    /// menu's rows. The fingerprint is not computed for it: a file nobody has looked at yet has
    /// no saved position to show.
    pub(super) fn resume_point(&self, path: &Path) -> Option<f64> {
        let lib = self.library.as_ref()?;
        let record = self
            .known_media(path)
            .and_then(|id| lib.playback(&id).ok().flatten());
        match record {
            Some(rec) => vuna_core::resume_position(&rec),
            None => self
                .home
                .locked()
                .all_entries_mut()
                .find(|e| e.path == path)
                .and_then(|e| e.resume),
        }
    }

    /// The start a menu row asked for the open of `path` happening now, if any.
    pub(super) fn start_override_for(&self, path: &Path) -> Option<f64> {
        self.resume_override
            .as_ref()
            .filter(|(p, _)| p.as_path() == path)
            .map(|(_, at)| *at)
    }

    /// "Continue from 12:34" / "Play from the beginning": the plain "Play" of the same target,
    /// with the start forced for the open it makes.
    pub(super) fn play_with_start(&mut self, path: &Path, at: f64, target: menu::Target, arg: i32) {
        self.resume_override = Some((canonical(path), at));
        self.menu_target = Some(target);
        self.menu_action(menu::MenuAction::Play.as_str(), arg);
        self.resume_override = None;
    }

    /// Opens `path` as `open_in_new_tab` does, starting at `at` whatever the setting says (and
    /// so with no cue): the Video editing page's "Open and carry on editing".
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn open_in_new_tab_at(&mut self, path: &Path, at: f64) {
        self.resume_override = Some((canonical(path), at));
        self.open_in_new_tab(path);
        self.resume_override = None;
    }

    /// Opens a song in a tab of the strip, from its start, for its editor: the editor follows a
    /// tab, and the music player has none to show. The music pauses first (two sounds at once
    /// would be heard), its view goes down, and it is not played again by itself; starting the
    /// edit's preview pauses it anyway, as a video starting does.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn open_audio_for_edit(&mut self, path: &Path) {
        self.music_pause();
        crate::windows::each_other_app(|other| other.music_pause());
        // The tab in front waits too (another song being trimmed, a video): it would play on
        // behind the new tab.
        if self.has_media() && !self.photo_mode() && !self.tab().state.paused {
            self.apply(PlayerCommand::Pause);
        }
        self.audio_into_tab = true;
        self.open_in_new_tab_at(path, 0.0);
        self.audio_into_tab = false;
    }

    /// The video in tab `tab` has a saved position: the corner says for a few seconds how it
    /// started and offers the other way ("Start over" after a continued one, "Continue from
    /// 12:34" after one from the beginning). Playback is never held up for the answer.
    pub(super) fn offer_start_over(&mut self, tab: TabId, cue: ResumeCue) {
        let (from_start, at) = match cue {
            ResumeCue::Continued(at) => (false, at),
            ResumeCue::Beginning(at) => (true, at),
        };
        let ui = self.ui();
        let note = ui.global::<crate::ResumeNote>();
        note.set_tab(tab as i32);
        note.set_from_start(from_start);
        note.set_at(at as f32);
        note.set_time(Clock(at).to_string().into());
        note.set_seq(note.get_seq().wrapping_add(1));
    }

    /// "Continue from 12:34" on the corner after a video began from the start: on to the saved
    /// position (only for the tab in front, as "Start over" is).
    pub fn continue_from(&mut self, tab: i32, at: f32) {
        self.dismiss_resume_offer();
        if !resume_cue_shows(Some(tab as TabId), self.front_tab_id()) {
            return;
        }
        if let Some(tab) = self.video_by_id_mut(tab as TabId) {
            tab.apply(PlayerCommand::Seek(SeekTarget::Absolute(f64::from(at))));
        }
        self.poke();
    }

    /// A click on the folder under a card: that folder opens as a page.
    pub fn open_card_folder(&mut self, section: Section, index: usize) {
        let Some(entry) = self.home_entry(section, index) else {
            return;
        };
        if let Some(dir) = entry.path.parent() {
            self.show_page(crate::home::Page::Folder(dir.to_path_buf()));
        }
    }

    /// A click on "From the start" of a card: that video opens from its start whatever the
    /// setting says.
    pub fn start_card(&mut self, section: Section, index: usize) {
        let Some(path) = self.home_video(section, index) else {
            return;
        };
        self.resume_override = Some((canonical(&path), 0.0));
        self.open_card(section, index);
        self.resume_override = None;
    }

    /// A click on the "Continue 12:34" of a card: that video opens at its saved position
    /// whatever the setting says.
    pub fn resume_card(&mut self, section: Section, index: usize) {
        let Some(entry) = self.home_entry(section, index) else {
            return;
        };
        let Some(at) = entry.resume else {
            return self.open_card(section, index);
        };
        self.resume_override = Some((canonical(&entry.path), at));
        self.open_card(section, index);
        self.resume_override = None;
    }

    /// The cue is over: another video is opening, or the answer was given.
    pub(crate) fn dismiss_resume_offer(&self) {
        let ui = self.ui();
        let note = ui.global::<crate::ResumeNote>();
        if note.get_tab() >= 0 {
            note.set_tab(-1);
            note.set_dismiss_seq(note.get_dismiss_seq().wrapping_add(1));
        }
    }

    /// "Start over" on the cue: only for the tab in front (the cue goes with it, see
    /// `sync_resume_offer`, so an answer never seeks a video out of sight).
    pub fn start_over(&mut self, tab: i32) {
        self.dismiss_resume_offer();
        if !resume_cue_shows(Some(tab as TabId), self.front_tab_id()) {
            return;
        }
        if let Some(tab) = self.video_by_id_mut(tab as TabId) {
            tab.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
        }
        self.poke();
    }

    /// The user moved the playback in front (a seek, play or pause, a frame step, a chapter):
    /// that answers the cue, so "Start over" no longer jumps back to 0 a few seconds later.
    pub(crate) fn playback_moved(&self, cmd: &PlayerCommand) {
        if moves_playback(cmd) {
            self.dismiss_resume_offer();
        }
    }

    /// The tab of the cue, while it shows.
    pub(super) fn resume_offer_tab(&self) -> Option<TabId> {
        let tab = self.ui().global::<crate::ResumeNote>().get_tab();
        TabId::try_from(tab).ok()
    }

    /// The player in front, when a video is: the photo overlay's while it plays one (it shows
    /// over Home), else the active tab's when Home and the other pages are not in front.
    pub(super) fn front_tab_id(&self) -> Option<TabId> {
        let overlay = self
            .overlay_video_live()
            .then(|| self.overlay_video.as_ref().map(|ov| ov.tab.id))
            .flatten();
        cue_front(
            overlay,
            self.showing_home,
            self.tabs.get(self.active).map(|t| t.id),
        )
    }

    /// On every sync: the cue is about the video in front; when another tab or Home comes in
    /// front it goes.
    pub(super) fn sync_resume_offer(&self) {
        let cue = self.resume_offer_tab();
        if cue.is_some() && !resume_cue_shows(cue, self.front_tab_id()) {
            self.dismiss_resume_offer();
        }
    }
}

/// The files opened since vuna started, in any window.
static OPENED_THIS_RUN: std::sync::LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);

/// The setting for an open of `path` happening now. "Start from the beginning" is about coming
/// back to a video another day: within one run of vuna, a video opened again (Back, then its
/// card again) goes on where it was left, with the cue offering "Start over". The first open
/// of each file in a run follows the setting.
pub(super) fn mode_for_open(mode: ResumeMode, path: &Path) -> ResumeMode {
    let again = OPENED_THIS_RUN.locked().contains(path);
    session_mode(mode, again)
}

/// A video was handed to the player in front (not opened in the background, not a song): it
/// counts as opened in this run.
pub(super) fn note_opened(path: &Path) {
    OPENED_THIS_RUN.locked().insert(path.to_path_buf());
}

fn session_mode(mode: ResumeMode, again: bool) -> ResumeMode {
    if again && mode.resolved() == ResumeMode::Beginning {
        ResumeMode::Continue
    } else {
        mode
    }
}

/// The player whose cue may show: the overlay's (`overlay`, while it plays a video), else the
/// active tab's (`active`) unless Home is in front.
fn cue_front(overlay: Option<TabId>, showing_home: bool, active: Option<TabId>) -> Option<TabId> {
    overlay.or(if showing_home { None } else { active })
}

/// Whether an open into the player `into` ends the cue of `cue`, with `front` the player in
/// front: only an open into the cue's own player or into the one in front does.
pub(super) fn open_ends_cue(into: Option<TabId>, front: Option<TabId>, cue: Option<TabId>) -> bool {
    into.is_some() && (into == cue || into == front)
}

/// Whether a command of the user's moves the playback (and so answers the cue).
fn moves_playback(cmd: &PlayerCommand) -> bool {
    matches!(
        cmd,
        PlayerCommand::Seek(_)
            | PlayerCommand::TogglePause
            | PlayerCommand::Play
            | PlayerCommand::Pause
            | PlayerCommand::FrameStep { .. }
    )
}

/// Whether the cue of tab `cue` still belongs on screen, with `front` the video tab in front.
fn resume_cue_shows(cue: Option<TabId>, front: Option<TabId>) -> bool {
    cue.is_some() && cue == front
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_opened_again_in_the_same_run_goes_on_where_it_was_left() {
        use ResumeMode::*;
        assert_eq!(
            session_mode(Beginning, false),
            Beginning,
            "the first open follows the setting"
        );
        assert_eq!(session_mode(Beginning, true), Continue);
        assert_eq!(session_mode(Continue, true), Continue);
        assert_eq!(session_mode(Continue, false), Continue);
        let path = Path::new("/nowhere/opened-twice.mp4");
        assert_eq!(mode_for_open(Beginning, path), Beginning);
        assert_eq!(
            mode_for_open(Beginning, path),
            Beginning,
            "asked for, not yet opened"
        );
        note_opened(path);
        assert_eq!(mode_for_open(Beginning, path), Continue);
    }

    #[test]
    fn the_cue_is_only_for_the_video_in_front() {
        assert!(resume_cue_shows(Some(3), Some(3)));
        assert!(!resume_cue_shows(Some(3), Some(4)), "another tab in front");
        assert!(!resume_cue_shows(Some(3), None), "Home in front");
        assert!(!resume_cue_shows(None, Some(3)));
    }

    /// Autoplay of the next video in a background tab leaves the front tab's cue up.
    #[test]
    fn an_open_behind_the_front_leaves_its_cue() {
        assert!(
            !open_ends_cue(Some(5), Some(2), Some(2)),
            "autoplay in tab 5 behind tab 2"
        );
        assert!(
            open_ends_cue(Some(2), Some(2), Some(2)),
            "another video in the cue's tab"
        );
        assert!(open_ends_cue(Some(2), Some(2), None));
        assert!(
            open_ends_cue(Some(4), Some(7), Some(4)),
            "the cue's tab, gone behind"
        );
        assert!(!open_ends_cue(None, Some(2), Some(2)));
    }

    #[test]
    fn seeking_playing_pausing_or_stepping_answers_the_cue() {
        assert!(moves_playback(&PlayerCommand::Seek(SeekTarget::Absolute(
            3.0
        ))));
        assert!(moves_playback(&PlayerCommand::TogglePause));
        assert!(moves_playback(&PlayerCommand::Play));
        assert!(moves_playback(&PlayerCommand::Pause));
        assert!(moves_playback(&PlayerCommand::FrameStep { forward: true }));
        assert!(
            !moves_playback(&PlayerCommand::ToggleMute),
            "the sound is not the position"
        );
        assert!(!moves_playback(&PlayerCommand::ToggleSubtitle));
    }

    /// A video opened in the photo overlay (over Home, the default click) keeps its cue: the
    /// overlay's player is the one in front although Home is showing.
    #[test]
    fn the_overlays_video_is_in_front_over_home() {
        assert_eq!(cue_front(Some(9), true, Some(2)), Some(9));
        assert!(resume_cue_shows(Some(9), cue_front(Some(9), true, Some(2))));
        assert_eq!(cue_front(None, true, Some(2)), None, "Home alone");
        assert_eq!(cue_front(None, false, Some(2)), Some(2));
    }
}
