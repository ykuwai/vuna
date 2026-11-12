//! The seam between the viewer and the editing code (D-110). Everything the app knows about
//! `vuna-edit` and about which features are switched on goes through here; the viewer never
//! imports `vuna-edit`.
//!
//! The process has one [`Entitlements`]. A source build starts with everything on. The official
//! download build (cargo feature `official-build`) starts locked and opens through
//! [`apply_license`] once there is a licence screen. Without the cargo feature `edit` nothing
//! here is available, whatever the entitlements say.

use crate::AppWindow;
use slint::ComponentHandle;
use std::sync::{OnceLock, RwLock};
use vuna_core::features::{Entitlements, Feature};

#[cfg(feature = "edit")]
pub use vuna_edit::EditSession;

/// The video editor (phase E4): its state per window, the controller and the callbacks.
#[cfg(feature = "edit")]
mod video;

#[cfg(feature = "edit")]
pub use video::wire as wire_video_edit;

/// The photo editor (phases E1 to E3): its state per window, the preview thread, saving.
#[cfg(feature = "edit")]
mod photo;

/// The sheet that saves a photo at another size or in another format.
#[cfg(feature = "edit")]
mod export;

/// The sheet that joins the videos picked on a page.
#[cfg(feature = "edit")]
mod join;

#[cfg(feature = "edit")]
pub fn wire_photo_edit(ui: &AppWindow, app: &std::rc::Rc<std::cell::RefCell<crate::app::App>>) {
    photo::wire(ui, app);
    export::wire(ui, app);
    join::wire(ui, app);
}

/// The photo editor and the export sheet of one window. Empty in a build without the `edit`
/// feature.
#[derive(Default)]
pub struct PhotoEditSlot {
    #[cfg(feature = "edit")]
    inner: photo::Slot,
    #[cfg(feature = "edit")]
    export: export::Slot,
    #[cfg(feature = "edit")]
    join: join::Slot,
}

/// Without the editor the window has no callbacks to connect.
#[cfg(not(feature = "edit"))]
pub fn wire_photo_edit(_ui: &AppWindow, _app: &std::rc::Rc<std::cell::RefCell<crate::app::App>>) {}

/// The speeds offered for a `.` or `,` held down (the gear menu), slowest first,
/// and the one used until another is chosen.
pub const HOLD_SPEEDS: [f64; 7] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0];
pub const HOLD_DEFAULT: f64 = 0.5;

/// The index of `speed` among [`HOLD_SPEEDS`] (the nearest).
pub fn hold_index(speed: f64) -> usize {
    HOLD_SPEEDS
        .iter()
        .enumerate()
        .min_by(|a, b| (a.1 - speed).abs().total_cmp(&(b.1 - speed).abs()))
        .map_or(3, |(i, _)| i)
}

/// The speed a held `.` plays at.
#[cfg(feature = "edit")]
pub fn hold_speed() -> f64 {
    video::hold_speed()
}

#[cfg(not(feature = "edit"))]
pub fn hold_speed() -> f64 {
    HOLD_DEFAULT
}

/// Chooses the `index`th of [`HOLD_SPEEDS`].
#[cfg(feature = "edit")]
pub fn set_hold_speed_index(index: usize) {
    video::set_hold_speed_index(index);
}

#[cfg(not(feature = "edit"))]
pub fn set_hold_speed_index(_index: usize) {}

/// One step of the video editor for the MCP server (`edit_*` tools), on the UI thread.
#[cfg(feature = "edit")]
pub fn mcp_edit(
    app: &mut crate::app::App,
    tab: Option<vuna_core::TabId>,
    op: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    video::mcp::run(app, tab, op, args)
}

#[cfg(not(feature = "edit"))]
pub fn mcp_edit(
    _app: &mut crate::app::App,
    _tab: Option<vuna_core::TabId>,
    _op: &str,
    _args: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    Err("video editing is not available in this build of vuna".into())
}

/// Without the editor its entry points do nothing.
#[cfg(not(feature = "edit"))]
impl crate::app::App {
    pub fn photo_editing(&self) -> bool {
        // The slot is empty in this build.
        let PhotoEditSlot {} = self.photo_edit;
        false
    }
    pub fn photo_edit_open(&mut self) {}
    pub fn photo_edit_escape(&mut self) -> bool {
        false
    }
    pub fn photo_edit_enter(&mut self) {}
    pub fn photo_edit_history(&mut self, _redo: bool) {}
    pub fn photo_edit_compare(&mut self) {}
    pub fn photo_edit_sync(&mut self) {}
    pub fn photo_export_paths(&mut self, _paths: Vec<std::path::PathBuf>) {}
    pub fn photo_export_showing(&self) -> bool {
        false
    }
    pub fn photo_export_escape(&mut self) -> bool {
        false
    }
    pub(crate) fn join_open(&mut self, _inputs: Vec<std::path::PathBuf>) {}
    pub fn join_showing(&self) -> bool {
        false
    }
    pub fn join_escape(&mut self) -> bool {
        false
    }
}

/// Whether the photo editor can be opened: its crop tools and saving a copy are allowed.
pub fn photo_edit_available() -> bool {
    edit_available(Feature::ImageCrop) && edit_available(Feature::ImageSaveCopy)
}

/// Whether a photo can be saved at another size or in another format.
pub fn photo_export_available() -> bool {
    edit_available(Feature::ImageExport)
}

/// What the editor's keys and buttons ask for (the same in a build without the editor, where they
/// do nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKey {
    Split,
    Remove,
    KeepOnly,
    /// Use or skip the chosen parts (set, not toggled), and choose every part.
    Use,
    Skip,
    SelectAll,
    Invert,
    StartHere,
    EndHere,
    /// One frame back or on (the band's frame buttons, and , and . while editing).
    FramePrev,
    FrameNext,
    Undo,
    Redo,
    Preview,
    /// Space in the editor: plays or pauses the result (the original when nothing is changed).
    PlayResult,
    /// Shift+Space: plays or pauses the video as it was, with its own sound.
    PlayOriginal,
}

/// What is being closed while an export may run: closing it stops the export, so it waits for
/// the user's answer first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    Tab(vuna_core::TabId),
    /// The editor's own close (its x, E or Esc), the tab and the window staying.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    Editor,
    Window,
    /// The whole app (Cmd+Q on macOS).
    Quit,
}

/// What the icons of a row of the "Video editing" page, and the items of its menu, do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditRowAction {
    /// Open the video with its edit.
    Open,
    /// Archive the edit, or bring an archived one back.
    Archive,
    /// Throw the cuts away.
    Discard,
}

/// The video editor of one window. Empty in a build without the `edit` feature.
#[derive(Default)]
pub struct VideoEditSlot {
    #[cfg(feature = "edit")]
    inner: video::Slot,
}

/// Without the editor the window has no callbacks to connect.
#[cfg(not(feature = "edit"))]
pub fn wire_video_edit(_ui: &AppWindow, _app: &std::rc::Rc<std::cell::RefCell<crate::app::App>>) {}

/// Removes what exports cut short by a crash or a kill left next to the user's videos, from the
/// ledger the exports keep (the user's folders are never searched). `saved` are the sidebar's
/// folders, which decide what may be looked at without asking (D-084).
#[cfg(feature = "edit")]
pub fn clean_export_leftovers(saved: Vec<std::path::PathBuf>) {
    video::clean_leftovers(move |p| crate::volumes::auto_scan_allowed(p, &saved));
    // The preview's mix files of earlier runs, in the app's own cache.
    video::sweep_preview_mixes();
}

#[cfg(not(feature = "edit"))]
pub fn clean_export_leftovers(_saved: Vec<std::path::PathBuf>) {}

/// The app is quitting: the video editor's scratch files of runs that are gone are removed.
#[cfg(feature = "edit")]
pub fn clean_at_quit() {
    video::sweep_preview_mixes_now();
}

#[cfg(not(feature = "edit"))]
pub fn clean_at_quit() {}

/// Fills the "Video editing" page with the videos that have an edit in progress.
#[cfg(feature = "edit")]
pub fn sync_video_edits_page(app: &crate::app::App) {
    video::sync_page(app);
}

#[cfg(not(feature = "edit"))]
pub fn sync_video_edits_page(_app: &crate::app::App) {}

/// Without the editor its entry points do nothing.
#[cfg(not(feature = "edit"))]
impl crate::app::App {
    pub fn video_edit_toggle(&mut self) {}
    pub fn audio_edit_open(&mut self, _path: &std::path::Path) {}
    pub fn video_edit_key(&mut self, _key: EditKey) {}
    pub fn video_edit_sync(&mut self) {}
    pub fn video_edit_skip_target(&mut self, _secs: f64) -> Option<f64> {
        None
    }
    pub fn video_edit_hold_press(&mut self, _forward: bool) -> bool {
        false
    }
    pub fn video_edit_key_up(&mut self) {}
    pub fn video_editing(&self) -> bool {
        // The slot is empty in this build.
        let VideoEditSlot {} = self.video_edit;
        false
    }
    pub fn video_edit_escape(&mut self) -> bool {
        false
    }
    pub fn video_edit_hold_close(&mut self, _closing: Closing) -> bool {
        false
    }
    pub fn video_edit_exporting(&self, _id: vuna_core::TabId) -> bool {
        false
    }
    pub fn video_edit_holds(&self, _id: vuna_core::TabId) -> bool {
        false
    }
    pub fn video_edit_recording(&self) -> bool {
        false
    }
    pub fn video_edit_copy_track(&mut self) -> bool {
        false
    }
    pub fn video_edit_paste(&mut self) {}
    pub fn video_edit_can_paste(&self) -> bool {
        false
    }
    pub fn video_edit_pointer_on_band(&self) -> bool {
        false
    }
    pub fn video_edit_stop_recording(&mut self) -> bool {
        false
    }
    pub fn video_edit_true_mute(&self, _id: vuna_core::TabId) -> Option<bool> {
        None
    }
    pub fn video_edit_stop(&mut self) {}
    pub fn video_edit_before_rename(
        &mut self,
        _old: &std::path::Path,
        _old_real: &std::path::Path,
    ) -> Result<bool, String> {
        Ok(false)
    }
    pub fn video_edit_after_rename(
        &mut self,
        _old: &std::path::Path,
        _old_real: &std::path::Path,
        _new: &std::path::Path,
        _reopen: bool,
    ) {
    }
    pub fn video_edit_listed(&self, _row: i32) -> Option<std::path::PathBuf> {
        None
    }
    pub fn video_edit_archived(&self, _path: &std::path::Path) -> bool {
        false
    }
    pub fn video_edit_missing(&self, _path: &std::path::Path) -> bool {
        false
    }
    pub fn video_edit_row_do(&mut self, _action: EditRowAction, _path: &std::path::Path) {}
    pub fn video_edit_confirm_key(&mut self, _text: &str) -> bool {
        false
    }
    pub fn video_edit_drop_sound(&mut self, _path: &std::path::Path) -> bool {
        false
    }
    pub fn video_edit_play_result(&mut self) {}
    pub fn video_edit_motion_key(&mut self, _dir: i32) -> bool {
        false
    }
    pub fn video_edit_takes_videos(&self) -> bool {
        false
    }
    pub fn video_edit_drop_overlay(&mut self, _path: &std::path::Path) -> bool {
        false
    }
}

fn state() -> &'static RwLock<Entitlements> {
    static STATE: OnceLock<RwLock<Entitlements>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(initial_entitlements()))
}

#[cfg(not(feature = "official-build"))]
fn initial_entitlements() -> Entitlements {
    Entitlements::unlocked()
}

// TODO(owner): load the saved licence key at startup once the licence screen exists.
#[cfg(feature = "official-build")]
fn initial_entitlements() -> Entitlements {
    Entitlements::locked()
}

/// Whether `feature` can be used now: the editing code is built in and the entitlements allow
/// it.
pub fn edit_available(feature: Feature) -> bool {
    cfg!(feature = "edit")
        && state()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_enabled(feature)
}

#[cfg(all(test, feature = "edit"))]
pub(crate) fn entitlements() -> Entitlements {
    state().read().unwrap().clone()
}

/// Whether any editing feature can be used. What the Slint `Features.edit-available` shows.
pub fn any_edit_available() -> bool {
    Feature::ALL.iter().any(|&f| edit_available(f))
}

/// Replaces the process wide entitlements (a licence was entered or removed). Windows already
/// open keep the old value until [`sync_features`] runs for them.
#[allow(dead_code)]
pub fn set_entitlements(entitlements: Entitlements) {
    *state()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = entitlements;
}

/// Hands the current state to a window's `Features` global. Called when a window is built, and
/// again for every open window when [`set_entitlements`] changes something.
pub fn sync_features(ui: &AppWindow) {
    let features = ui.global::<crate::Features>();
    features.set_edit_available(any_edit_available());
    features.set_video_edit(video_edit_available());
    features.set_video_join(video_join_available());
    features.set_photo_edit(photo_edit_available());
    features.set_photo_adjust(photo_edit_available() && edit_available(Feature::ImageAdjust));
    features
        .set_photo_replace(photo_edit_available() && edit_available(Feature::ImageReplaceOriginal));
    features.set_photo_export(photo_export_available());
}

/// Whether the video editor can be opened: cutting and exporting are both allowed.
pub fn video_edit_available() -> bool {
    edit_available(Feature::VideoTrim) && edit_available(Feature::VideoExport)
}

/// Whether the videos picked on a page can be joined into one.
pub fn video_join_available() -> bool {
    edit_available(Feature::VideoJoin)
}

/// Checks a licence key against the official public key and, if it is valid for this build's
/// date, opens what it lists. The build date comes from `VUNA_BUILD_DATE` (`YYYY-MM-DD`) set by
/// the release script; without it the licence cannot be matched to a build and nothing opens.
#[cfg(feature = "official-build")]
#[allow(dead_code)]
pub fn apply_license(token: &[u8]) -> Result<(), vuna_core::features::LicenseError> {
    use vuna_core::features::{Date, OFFICIAL_PUBLIC_KEY, verify};
    let license = verify(token, &OFFICIAL_PUBLIC_KEY)?;
    let entitlements = match option_env!("VUNA_BUILD_DATE").map(str::parse::<Date>) {
        Some(Ok(date)) => Entitlements::from_license(&license, date),
        _ => Entitlements::locked(),
    };
    set_entitlements(entitlements);
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_lock {
    /// The entitlements are process wide, so the tests that read or change them take turns.
    pub static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}

#[cfg(test)]
mod tests {
    use super::test_lock::LOCK;
    use super::*;

    #[test]
    fn a_source_build_has_everything() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The default policy: the one place that must stay "all on" outside the official build.
        #[cfg(not(feature = "official-build"))]
        assert!(
            Feature::ALL
                .iter()
                .all(|&f| edit_available(f) == cfg!(feature = "edit"))
        );
    }

    #[test]
    fn the_slint_global_follows_the_gate() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        assert!(!ui.global::<crate::Features>().get_edit_available());
        sync_features(&ui);
        assert_eq!(
            ui.global::<crate::Features>().get_edit_available(),
            any_edit_available()
        );
        #[cfg(all(feature = "edit", not(feature = "official-build")))]
        assert!(ui.global::<crate::Features>().get_edit_available());
        // The video editor's button follows its own two features.
        assert_eq!(
            ui.global::<crate::Features>().get_video_edit(),
            video_edit_available()
        );
        // The photo editor's entries follow theirs.
        let f = ui.global::<crate::Features>();
        assert_eq!(f.get_photo_edit(), photo_edit_available());
        assert_eq!(f.get_photo_export(), photo_export_available());
        assert_eq!(
            f.get_photo_adjust(),
            photo_edit_available() && edit_available(Feature::ImageAdjust)
        );
    }

    #[test]
    #[cfg(feature = "edit")]
    fn the_video_editor_needs_cutting_and_exporting() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = entitlements();
        set_entitlements(Entitlements::unlocked());
        assert!(video_edit_available());
        set_entitlements(Entitlements::locked());
        assert!(!video_edit_available());
        set_entitlements(before);
    }

    #[test]
    #[cfg(feature = "edit")]
    fn the_photo_editor_needs_cropping_and_saving_a_copy() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = entitlements();
        set_entitlements(Entitlements::unlocked());
        assert!(photo_edit_available() && photo_export_available());
        set_entitlements(Entitlements::locked());
        assert!(!photo_edit_available() && !photo_export_available());
        set_entitlements(before);
    }

    #[test]
    #[cfg(feature = "edit")]
    fn the_gate_closes_and_opens() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = entitlements();
        set_entitlements(Entitlements::locked());
        assert!(!any_edit_available());
        assert!(!edit_available(Feature::ImageCrop));
        set_entitlements(Entitlements::unlocked());
        assert!(edit_available(Feature::ImageCrop));
        set_entitlements(before);
    }
}
