//! The editor's floating panels, one at a time: the export sheet, the microphone settings, a
//! volume slider, a track's menu, the chosen mask's and the chosen overlay's inspectors. Each
//! is opened its own way (a button, a hover, a right click, a key, choosing a mask), so the rule
//! is kept in one place: on every sync the panels open now are compared with those open at the
//! last one, and a panel that has just opened closes all the others ([`settle`]).

use super::Editor;
use crate::app::App;
use crate::{OverlayState, VideoSoundState};
use slint::ComponentHandle;

/// A floating panel of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Popover {
    Export,
    MicSettings,
    Volume,
    TrackMenu,
    MaskInspector,
    /// Under the band, or as a menu at the pointer (a right click on its bar): one panel.
    OverlayInspector,
}

impl Popover {
    pub(super) const ALL: [Popover; 6] = [
        Popover::Export,
        Popover::MicSettings,
        Popover::Volume,
        Popover::TrackMenu,
        Popover::MaskInspector,
        Popover::OverlayInspector,
    ];
}

/// The panels open at the last look (`seen`) and now (`open`): the one to keep, and those to
/// close. A panel that opened since the last look is kept and every other one closes; of two that
/// opened together the later in [`Popover::ALL`] (the one the click was for, a menu over an
/// inspector) is kept. Nothing new: nothing closes, also when several are open (the rule holds
/// from the next opening on).
pub(super) fn settle(seen: &[Popover], open: &[Popover]) -> (Option<Popover>, Vec<Popover>) {
    let keep = Popover::ALL
        .into_iter()
        .rev()
        .find(|p| open.contains(p) && !seen.contains(p));
    let close = match keep {
        Some(k) => open.iter().copied().filter(|p| *p != k).collect(),
        None => Vec::new(),
    };
    (keep, close)
}

impl Editor {
    /// The panels of this editor that are open now; the window's own state is passed in.
    fn open_popovers(&self, mic_settings: bool, track_menu: bool) -> Vec<Popover> {
        let mut open = Vec::new();
        if self.export.sheet_open {
            open.push(Popover::Export);
        }
        if mic_settings {
            open.push(Popover::MicSettings);
        }
        if self.sound.volume.is_some() {
            open.push(Popover::Volume);
        }
        if track_menu {
            open.push(Popover::TrackMenu);
        }
        if self.chosen(super::lanes::Kind::Mask).is_some() {
            open.push(Popover::MaskInspector);
        }
        if self.chosen(super::lanes::Kind::Overlay).is_some() {
            open.push(Popover::OverlayInspector);
        }
        open
    }

    /// Closes what the editor holds of panel `p` (the window's own parts are the caller's).
    fn close_popover(&mut self, p: Popover) {
        match p {
            Popover::Export => {
                if !self.exporting() {
                    self.export.sheet_open = false;
                }
            }
            Popover::Volume => {
                self.end_drags();
                self.sound.volume = None;
                self.sound.stamp += 1;
            }
            Popover::MaskInspector => self.choose(super::lanes::Kind::Mask, None),
            Popover::OverlayInspector => self.choose(super::lanes::Kind::Overlay, None),
            Popover::MicSettings | Popover::TrackMenu => {}
        }
        self.pushed.forget();
    }

    /// One look at the panels: the one just opened stays, the others close. The window's own
    /// switches to turn off are returned (the microphone settings, the track menu).
    pub(super) fn settle_popovers(&mut self, mic_settings: bool, track_menu: bool) -> Vec<Popover> {
        let open = self.open_popovers(mic_settings, track_menu);
        let (_, mut close) = settle(&self.popovers_seen, &open);
        // The export sheet holds the only Stop of a running export: another panel opens over it.
        if self.exporting() {
            close.retain(|p| *p != Popover::Export);
        }
        for p in &close {
            self.close_popover(*p);
        }
        self.popovers_seen = open.into_iter().filter(|p| !close.contains(p)).collect();
        close
    }
}

impl App {
    /// Whether the window has the microphone settings and a track's menu open.
    fn window_popovers(&self) -> (bool, bool) {
        let ui = self.ui();
        let sound = ui.global::<VideoSoundState>();
        (sound.get_settings_open(), sound.get_track_menu() != -2)
    }

    /// Closes panel `p`: the editor's part and the window's.
    fn close_popover(&mut self, p: Popover) {
        let ui = self.ui();
        match p {
            Popover::MicSettings => {
                ui.global::<VideoSoundState>().set_settings_open(false);
                self.mic_test(false);
            }
            Popover::TrackMenu => ui.global::<VideoSoundState>().set_track_menu(-2),
            Popover::OverlayInspector => ui.global::<OverlayState>().set_menu_open(false),
            Popover::Export | Popover::Volume | Popover::MaskInspector => {}
        }
        if let Some(e) = self.front_editor_mut() {
            e.close_popover(p);
        }
    }

    /// On every sync of the editor in front: a panel that has just opened closes the others.
    pub(super) fn popovers_sync(&mut self) {
        let (mic, menu) = self.window_popovers();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let closed = e.settle_popovers(mic, menu);
        // A volume button opens its slider on hover only while no other panel is open (a click
        // opens it all the same, and closes the others). The window's own two (the microphone
        // settings, a track's menu) it looks at live: they may close without a sync.
        let others = e.popovers_seen.iter().any(|p| {
            !matches!(
                p,
                Popover::Volume | Popover::MicSettings | Popover::TrackMenu
            )
        });
        for p in closed {
            // The editor's part is closed already.
            if matches!(
                p,
                Popover::MicSettings | Popover::TrackMenu | Popover::OverlayInspector
            ) {
                self.close_popover(p);
            }
        }
        let ui = self.ui();
        let sound = ui.global::<VideoSoundState>();
        if sound.get_panel_open() != others {
            sound.set_panel_open(others);
        }
    }

    /// Esc: the open panel closes (the export sheet as the editor's own, see `video_edit_escape`).
    /// `true` when one was open.
    pub(super) fn escape_popover(&mut self) -> bool {
        let (mic, menu) = self.window_popovers();
        let Some(e) = self.front_editor() else {
            return false;
        };
        let open = e.open_popovers(mic, menu);
        let Some(p) = open.into_iter().rev().find(|p| *p != Popover::Export) else {
            return false;
        };
        self.close_popover(p);
        self.video_edit_sync();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::Popover as P;
    use super::*;

    #[test]
    fn a_panel_that_opens_closes_every_other() {
        // Nothing open: the export sheet opens alone.
        assert_eq!(settle(&[], &[P::Export]), (Some(P::Export), vec![]));
        // The microphone settings open over it: the sheet closes.
        assert_eq!(
            settle(&[P::Export], &[P::Export, P::MicSettings]),
            (Some(P::MicSettings), vec![P::Export])
        );
        // A volume slider (by hover) over the settings and a chosen mask's inspector.
        assert_eq!(
            settle(
                &[P::MicSettings, P::MaskInspector],
                &[P::MicSettings, P::Volume, P::MaskInspector]
            ),
            (Some(P::Volume), vec![P::MicSettings, P::MaskInspector])
        );
        // Choosing a mask closes the volume slider and the track menu.
        assert_eq!(
            settle(
                &[P::Volume, P::TrackMenu],
                &[P::Volume, P::TrackMenu, P::MaskInspector]
            ),
            (Some(P::MaskInspector), vec![P::Volume, P::TrackMenu])
        );
        // The export sheet by its key over an overlay's inspector.
        assert_eq!(
            settle(&[P::OverlayInspector], &[P::Export, P::OverlayInspector]),
            (Some(P::Export), vec![P::OverlayInspector])
        );
        // Nothing new: nothing closes; one closed by itself is simply gone.
        assert_eq!(settle(&[P::Volume], &[P::Volume]), (None, vec![]));
        assert_eq!(
            settle(&[P::Volume, P::Export], &[P::Export]),
            (None, vec![])
        );
        // Two at once (a right click selects a mask and opens nothing else): the later kept.
        assert_eq!(
            settle(&[], &[P::Volume, P::TrackMenu]),
            (Some(P::TrackMenu), vec![P::Volume])
        );
    }

    #[test]
    fn the_editor_closes_its_own_panels_and_keeps_the_new_one() {
        let mut e = super::super::testing::editor();
        e.export.sheet_open = true;
        assert!(e.settle_popovers(false, false).is_empty());
        // The volume slider opens: the sheet goes.
        e.sound.volume = Some(super::super::sound::VolumeOf::Original);
        assert_eq!(e.settle_popovers(false, false), vec![P::Export]);
        assert!(!e.export.sheet_open);
        // A mask is chosen: the slider goes.
        e.add_mask(2.0);
        assert_eq!(e.settle_popovers(false, false), vec![P::Volume]);
        assert!(e.sound.volume.is_none() && e.chosen(super::super::lanes::Kind::Mask).is_some());
        // The microphone settings open (the window's switch): the mask is let go.
        assert_eq!(e.settle_popovers(true, false), vec![P::MaskInspector]);
        assert!(e.chosen(super::super::lanes::Kind::Mask).is_none());
        // The export sheet by its key: the window is told to close the settings.
        e.export.sheet_open = true;
        assert_eq!(e.settle_popovers(true, false), vec![P::MicSettings]);
        assert!(e.export.sheet_open);
        // Still open at the next look, nothing else: nothing changes.
        assert!(e.settle_popovers(false, false).is_empty());
        assert!(e.export.sheet_open);
    }
}
