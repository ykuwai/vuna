//! The editor's videos placed over the picture (`vuna_videoedit::overlay`): a screen recording
//! made on another device, shown in a rectangle of the video for a stretch of its timeline. They
//! are part of the edit list (one undo history with the cuts and the sound), remembered in the
//! sidecar, and drawn by the export.
//!
//! **Adding.** The band's "add a video" button (a file dialog of the videos vuna knows), or a
//! video file dropped onto the band while the editor is in front (the drop overlay says so). The
//! file is read on a worker (its picture's size and turn, its length, its sound), then placed at
//! the playhead (or where it was dropped on the strip) in the bottom right corner, its sound a
//! clip of the sound tracks, mixed in.
//!
//! **Preview.** The player of the editor's tab draws them itself: each overlay is an extra video
//! track lined up with the video's timeline (an mpv EDL of the used part, running a little ahead,
//! `overlay::preview_tracks`), and the picture is a graph over the video and those tracks
//! (`lavfi-complex`, `overlay::preview_graph`) with the masks drawn first, as the export does.
//! While there are overlays the masks are part of that graph rather than the player's `vf`. The
//! graph is set again only when the overlays or the masks change, and taken off when the editor
//! closes. Over the video, Slint draws the rectangles to drag (`OverlayFrames`). After the end
//! of the video the player has no picture to draw over; there the frame of the overlay at the
//! playhead is read with ffmpeg and shown in its rectangle (a still picture, also while the
//! result plays through the tail).

use super::{App, Editor, find_tools};
use crate::AppWindow;
use crate::sync::MutexExt;
use crate::{OverlayBar, OverlayBox, OverlayState};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_player::Composite;
use vuna_videoedit::mask::{Mask, Picture, Rect};
use vuna_videoedit::overlay::{
    self, Fit, MAX_RADIUS, OverlayClip, Preset, preview_graph, preview_tracks,
};
use vuna_videoedit::{CancelFlag, MediaIndex, OverlayMedia, RgbFrame};

/// How often the files of the overlays are looked for again while nothing changes.
const RECHECK: Duration = Duration::from_secs(2);
/// The widest a bar's picture is read, pixels.
const THUMB_WIDTH: u32 = 160;
/// The widest the picture shown after the end of the video is read, pixels.
const STILL_WIDTH: u32 = 640;

/// Files being read before they are placed: the file, where it goes, what was read.
type Adding = Arc<Mutex<Vec<(PathBuf, f64, Result<OverlayMedia, String>)>>>;
/// The composite wanted, and what it was made from: the overlays, the masks, whether the video
/// was read, when.
type Wanted = (
    Vec<OverlayClip>,
    Vec<Mask>,
    bool,
    Instant,
    Option<Composite>,
);
/// A picture being read: none yet, or the frame (none when it could not be read).
type Reading = Arc<Mutex<Option<Option<RgbFrame>>>>;

/// The overlays' part of one editor.
#[derive(Default)]
pub(super) struct Overlays {
    selected: Option<u64>,
    /// Bumped on every change of what the window shows of them; what it got last.
    version: u64,
    pushed: Option<u64>,
    boxes: Vec<(i32, [u64; 4], bool)>,
    adding: Adding,
    pub(super) reading: usize,
    /// The bars' pictures: by file and second, read once.
    thumbs: HashMap<(PathBuf, u64), (Reading, Option<Image>)>,
    /// The frame shown after the end of the video: for which overlay and second, and it.
    still: Option<((u64, u64), Reading, Option<Image>)>,
    /// The composite last handed to the player of the editor's tab.
    applied: Option<Composite>,
    /// The composite wanted, and what it was made from (the overlays, the masks, whether the
    /// video is read) and when: made again when that changes, or a moment later (a file may
    /// have come or gone).
    wanted: Option<Wanted>,
    /// Stops the readers when the editor goes.
    cancel: CancelFlag,
}

impl Drop for Overlays {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Overlays {
    pub(super) fn selected(&self) -> Option<u64> {
        self.selected
    }

    pub(super) fn deselect(&mut self) {
        if self.selected.take().is_some() {
            self.version += 1;
        }
    }

    pub(super) fn touch(&mut self) {
        self.version += 1;
    }
}

impl Editor {
    /// Whether the overlays' composite is on the player of the editor's tab.
    pub(super) fn overlays_applied(&self) -> bool {
        self.overlays.applied.is_some()
    }
}

/// The folder the video is in (relative overlay paths are taken against it).
fn video_dir(e: &Editor) -> PathBuf {
    e.path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The overlays with absolute paths, for the planner (and the player).
pub(super) fn plan_overlays(e: &Editor) -> Vec<OverlayClip> {
    overlay::resolved(e.edl.overlays(), &video_dir(e))
}

/// The picture the player's filters get, and the shown picture's width over height.
fn picture_of(index: &MediaIndex) -> Option<(Picture, f64)> {
    let v = index.main_video()?;
    let pic = Picture::coded(&index.streams[v]);
    let (w, h) = pic.display_size();
    (w > 0 && h > 0).then(|| (pic, f64::from(w) / f64::from(h)))
}

/// What the player of the editor's tab draws: `None` when there is no overlay to draw (the
/// masks then stay in its `vf`).
pub(super) fn wanted_composite(e: &Editor) -> Option<Composite> {
    let index = e.index.as_ref()?;
    let (pic, _) = picture_of(index)?;
    let list: Vec<OverlayClip> = plan_overlays(e)
        .into_iter()
        .filter(|o| o.is_valid() && o.file.is_file())
        .collect();
    if list.is_empty() {
        return None;
    }
    let tracks = preview_tracks(&list);
    let graph = preview_graph(e.masks.list(), &list, &tracks, &pic);
    Some(Composite {
        tracks: tracks.into_iter().map(|t| t.url).collect(),
        graph,
    })
}

fn image_of(f: &RgbFrame) -> Image {
    let buf =
        slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(&f.rgb, f.width, f.height);
    Image::from_rgb8(buf)
}

/// Reads a small frame of `file` at `secs` on a worker; the slot gets it.
fn read_frame(
    file: PathBuf,
    secs: f64,
    width: u32,
    cancel: CancelFlag,
    wake: Option<slint::Weak<AppWindow>>,
) -> Reading {
    let slot: Reading = Arc::default();
    let out = slot.clone();
    crate::spawn::named("vuna-edit-overlay-frame", move || {
        let frame = find_tools()
            .ok()
            .and_then(|t| t.small_frame_at(&file, secs, width, &cancel).ok());
        *out.locked() = Some(frame);
        if let Some(w) = wake {
            crate::app::notify::tick(&w);
        }
    });
    slot
}

impl Editor {
    /// After a change of the overlays: remembered, planned and shown again.
    fn overlays_changed(&mut self) {
        self.overlays.version += 1;
        self.changed();
    }

    /// Takes in what the workers read: files to place.
    pub(super) fn pick_up_overlays(&mut self) {
        let arrived: Vec<(PathBuf, f64, Result<OverlayMedia, String>)> =
            std::mem::take(&mut *self.overlays.adding.locked());
        for (file, at, read) in arrived {
            self.overlays.reading = self.overlays.reading.saturating_sub(1);
            // The file dialog was closed without a choice.
            if file.as_os_str().is_empty() {
                continue;
            }
            match read {
                Ok(media) => {
                    let aspect = self
                        .index
                        .as_ref()
                        .and_then(|i| picture_of(i))
                        .map_or(16.0 / 9.0, |(_, a)| a);
                    let rect = overlay::default_rect(aspect, media.aspect());
                    let at = at.clamp(0.0, (self.edl.duration() - self.frame).max(0.0));
                    let clip = OverlayClip::new(file, media, at, 10.0, rect);
                    let mut id = 0;
                    self.edl.edit_overlays(|list, audio| {
                        id = overlay::add(list, audio, clip, true);
                        true
                    });
                    self.select_overlay(Some(id));
                    self.sound.say(super::sound::Message::None, String::new());
                    self.overlays_changed();
                }
                Err(_) => self.sound.say(
                    super::sound::Message::NoPicture,
                    file.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                ),
            }
        }
        // Links to sound clips deleted by hand are forgotten (no undo step: nothing is heard
        // differently).
        let audio = self.edl.audio().clone();
        let (list, _) = self.edl.overlays_mut_untracked();
        if overlay::drop_dead_links(list, &audio) {
            self.overlays.version += 1;
        }
    }

    /// Chooses overlay `id` (none: none); masks and sound clips are no longer chosen.
    pub(super) fn select_overlay(&mut self, id: Option<u64>) {
        if self.overlays.selected != id {
            self.overlays.selected = id;
            self.overlays.version += 1;
        }
        if id.is_some() {
            self.masks.deselect();
            self.select_clip(None);
            self.selected.clear();
            self.anchor = None;
            self.range = None;
            self.pushed = None;
        }
    }

    /// Changes overlay `id` (and its sound) as one undo step.
    fn change_overlay(
        &mut self,
        id: u64,
        f: impl FnOnce(&mut Vec<OverlayClip>, &mut vuna_videoedit::AudioTimeline) -> bool,
    ) {
        if overlay::get(self.edl.overlays(), id).is_none() {
            return;
        }
        if self.edl.edit_overlays(f) {
            self.overlays_changed();
        } else {
            self.overlays.version += 1;
        }
    }

    /// Delete with an overlay chosen: it goes with its sound. `false` when none is chosen.
    pub(super) fn delete_selected_overlay(&mut self) -> bool {
        let Some(id) = self.overlays.selected.take() else {
            return false;
        };
        self.change_overlay(id, |list, audio| overlay::remove(list, audio, id));
        true
    }
}

impl App {
    fn overlay_editor(&mut self) -> Option<&mut Editor> {
        self.front_editor_mut().filter(|e| e.index.is_some())
    }

    /// The band's "add a video" button: a file dialog of videos, then the file goes in like a
    /// dropped one, at the playhead.
    pub(super) fn video_edit_add_overlay(&mut self) {
        let position = self.state().position;
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(strings.get_video_files().as_str())
            .add_filter(
                strings.get_video_files().as_str(),
                &crate::folder::MediaKinds::VIDEO.extensions(),
            );
        let (dialog, parent) = crate::dialog::parented(&ui, dialog);
        let future = dialog.pick_file();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        let Some(e) = self.overlay_editor() else {
            return;
        };
        let at = position;
        let (slot, cancel) = (e.overlays.adding.clone(), e.overlays.cancel.clone());
        e.overlays.reading += 1;
        crate::spawn::named("vuna-edit-add-overlay", move || {
            let read = pollster::block_on(future).map(|f| f.path().to_path_buf());
            match read {
                Some(file) => {
                    let media = find_tools()
                        .map_err(|_| "no ffmpeg".to_string())
                        .and_then(|t| t.overlay_media(&file, &cancel).map_err(|e| e.to_string()));
                    slot.locked().push((file, at, media));
                }
                // Cancelled: nothing arrives, the count goes back down on the next pick-up.
                None => slot.locked().push((PathBuf::new(), at, Err(String::new()))),
            }
            crate::app::notify::tick(&weak);
        });
    }

    /// Whether the pointer is over the editor's band (where a dropped video is placed over the
    /// picture rather than opened).
    fn pointer_over_band(&self) -> bool {
        let ui = self.ui();
        let inset = f64::from(ui.get_edit_inset());
        if inset <= 0.0 {
            return false;
        }
        let scale = f64::from(ui.window().scale_factor());
        let height = f64::from(ui.window().size().height) / scale;
        use slint::winit_030::WinitWindowAccessor;
        ui.window()
            .with_winit_window(|w: &slint::winit_030::winit::window::Window| {
                crate::pointer::in_window(w)
            })
            .flatten()
            .is_some_and(|(_, y)| y / scale >= height - inset)
    }

    /// Whether a video being dragged over the window would be placed over the picture: the
    /// editor is in front (for the drop overlay's hint).
    pub fn video_edit_takes_videos(&self) -> bool {
        self.front_editor().is_some_and(|e| e.index.is_some())
    }

    /// A video file dropped while the editor shows: dropped on the band it is placed over the
    /// picture where it was dropped on the strip (or at the playhead). `false` otherwise, so the
    /// drop goes its usual way (a new tab).
    pub fn video_edit_drop_overlay(&mut self, path: &Path) -> bool {
        if !self.video_edit_takes_videos() || !self.pointer_over_band() {
            return false;
        }
        let ui = self.ui();
        let sound = ui.global::<crate::VideoSoundState>();
        let scale = f64::from(ui.window().scale_factor());
        use slint::winit_030::WinitWindowAccessor;
        let pointer_x = ui
            .window()
            .with_winit_window(|w: &slint::winit_030::winit::window::Window| {
                crate::pointer::in_window(w)
            })
            .flatten()
            .map(|(x, _)| x / scale);
        let left = f64::from(sound.get_strip_left());
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.overlay_editor() else {
            return false;
        };
        let (a, b) = e.view;
        let at = match pointer_x {
            Some(x) if x >= left && x <= left + e.strip_px => a + (x - left) / e.strip_px * (b - a),
            _ => position,
        };
        let (slot, cancel, file) = (
            e.overlays.adding.clone(),
            e.overlays.cancel.clone(),
            path.to_path_buf(),
        );
        e.overlays.reading += 1;
        crate::spawn::named("vuna-edit-drop-overlay", move || {
            let media = find_tools()
                .map_err(|_| "no ffmpeg".to_string())
                .and_then(|t| t.overlay_media(&file, &cancel).map_err(|e| e.to_string()));
            slot.locked().push((file, at, media));
            crate::app::notify::tick(&weak);
        });
        true
    }

    fn ov_select(&mut self, id: u64) {
        let position = self.state().position;
        let Some(e) = self.overlay_editor() else {
            return;
        };
        let Some(o) = overlay::get(e.edl.overlays(), id) else {
            return;
        };
        // The playhead goes inside it, so its rectangle shows over the video.
        let seek = (!o.active_at(position) && o.at < e.edl.duration()).then_some(o.at);
        e.select_overlay(Some(id));
        if let Some(t) = seek {
            self.apply(vuna_core::PlayerCommand::Seek(
                vuna_core::SeekTarget::Absolute(t),
            ));
        }
        self.video_edit_sync();
    }

    fn ov_change(
        &mut self,
        id: u64,
        f: impl FnOnce(&mut Vec<OverlayClip>, &mut vuna_videoedit::AudioTimeline, f64, f64) -> bool,
    ) {
        let position = self.state().position;
        let Some(e) = self.overlay_editor() else {
            return;
        };
        let frame = e.frame;
        e.change_overlay(id, |list, audio| f(list, audio, position, frame));
        self.video_edit_sync();
    }

    fn ov_selected_change(&mut self, f: impl FnOnce(&mut OverlayClip, f64, f64) -> bool) {
        let Some(id) = self.front_editor().and_then(|e| e.overlays.selected) else {
            return;
        };
        self.ov_change(id, move |list, _, position, frame| {
            overlay::get_mut(list, id).is_some_and(|o| {
                let changed = f(o, position, frame);
                o.normalise();
                changed
            })
        });
    }

    fn ov_moved(&mut self, id: u64, r: Rect) {
        self.ov_change(id, move |list, _, position, frame| {
            overlay::get_mut(list, id).is_some_and(|o| {
                let t = position.clamp(o.at, o.end());
                o.set_rect(t, r, frame * 0.5)
            })
        });
    }

    fn ov_move_time(&mut self, id: u64, dt: f64, lane: i32) {
        self.ov_change(id, move |list, audio, _, _| {
            let Some(o) = overlay::get(list, id) else {
                return false;
            };
            let at = o.at + dt;
            let mut changed = overlay::move_to(list, audio, id, at);
            if lane >= 0 {
                changed |= overlay::set_lane(list, id, lane as u32);
            }
            changed
        });
    }

    fn ov_set_span(&mut self, id: u64, start: f64, end: f64) {
        self.ov_change(id, move |list, audio, _, _| {
            let a = overlay::trim_start(list, audio, id, start);
            let b = overlay::trim_end(list, audio, id, end);
            a || b
        });
    }

    fn ov_raise(&mut self, by: i32) {
        self.ov_selected_change(move |o, _, _| {
            let lane = (i64::from(o.lane) + i64::from(by)).max(0) as u32;
            let changed = lane != o.lane;
            o.lane = lane;
            changed
        });
    }

    fn ov_set_sound(&mut self, on: bool) {
        let Some(id) = self.front_editor().and_then(|e| e.overlays.selected) else {
            return;
        };
        self.ov_change(id, move |list, audio, _, _| {
            overlay::set_sound(list, audio, id, on)
        });
    }

    fn ov_preset(&mut self, code: i32) {
        let Some(preset) = Preset::from_code(code) else {
            return;
        };
        let aspect = self
            .front_editor()
            .and_then(|e| e.index.as_ref())
            .and_then(|i| picture_of(i))
            .map_or(16.0 / 9.0, |(_, a)| a);
        self.ov_selected_change(move |o, position, frame| {
            let r = overlay::preset_rect(preset, aspect, o.media.aspect());
            let t = position.clamp(o.at, o.end());
            o.set_rect(t, r, frame * 0.5)
        });
    }

    /// Delete: removes the chosen overlay. `false` when none is chosen.
    pub(super) fn overlay_delete_key(&mut self) -> bool {
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        if e.overlays.selected().is_none() {
            return false;
        }
        e.delete_selected_overlay();
        self.video_edit_sync();
        true
    }

    /// On every sync of the window: the player's picture and what the window shows of the
    /// overlays. Called after the masks' sync, which leaves its `vf` alone while overlays are
    /// drawn here.
    pub(super) fn overlays_sync(&mut self) {
        let ui = self.ui();
        let st = ui.global::<OverlayState>();
        let position = self.state().position;
        let Some(e) = self.front_editor() else {
            if st.get_count() != 0 || st.get_has_selected() {
                clear_window(&st);
            }
            if let Some(e) = self.slot_mut().editor.as_mut() {
                e.overlays.pushed = None;
                e.overlays.boxes.clear();
            }
            return;
        };
        let tab = e.tab;
        let Some(wanted) = self.front_editor_mut().map(cached_composite) else {
            return;
        };
        if wanted != self.front_editor().and_then(|e| e.overlays.applied.clone()) {
            if let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
                t.set_composite(wanted.clone());
            }
            if let Some(e) = self.front_editor_mut() {
                e.overlays.applied = wanted;
            }
        }
        let position = self
            .front_editor()
            .and_then(|e| e.tail.at)
            .unwrap_or(position);
        if let Some(e) = self.front_editor_mut() {
            e.pick_up_overlays();
            want_pictures(e, position);
            push_window(e, &ui, position);
        }
    }

    /// Takes the overlays off the player of the editor's tab (the editor is closing).
    pub(super) fn overlays_release(&mut self) {
        let Some((tab, applied)) = self
            .slot()
            .editor
            .as_ref()
            .map(|e| (e.tab, e.overlays.applied.is_some()))
        else {
            return;
        };
        if applied && let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
            t.set_composite(None);
        }
        if let Some(e) = self.slot_mut().editor.as_mut() {
            e.overlays.applied = None;
        }
        clear_window(&self.ui().global::<OverlayState>());
    }
}

/// Whether the editor draws its overlays through the player's composite (the masks are then part
/// of it, not of the `vf`).
pub(super) fn composite_on(e: &mut Editor) -> bool {
    e.overlays.applied.is_some() || cached_composite(e).is_some()
}

/// [`wanted_composite`], made again only when what it is made from changed (or every
/// [`RECHECK`], for files that came or went): the window syncs often.
fn cached_composite(e: &mut Editor) -> Option<Composite> {
    let fresh = e
        .overlays
        .wanted
        .as_ref()
        .is_some_and(|(o, m, ready, at, _)| {
            o.as_slice() == e.edl.overlays()
                && m.as_slice() == e.masks.list()
                && *ready == e.index.is_some()
                && at.elapsed() < RECHECK
        });
    if !fresh {
        let made = wanted_composite(e);
        e.overlays.wanted = Some((
            e.edl.overlays().to_vec(),
            e.masks.list().to_vec(),
            e.index.is_some(),
            Instant::now(),
            made,
        ));
    }
    e.overlays.wanted.as_ref().and_then(|w| w.4.clone())
}

/// Starts reading the bars' pictures not read yet, and the still frame after the end of the
/// video.
fn want_pictures(e: &mut Editor, position: f64) {
    let dir = video_dir(e);
    let wake = e.wake.clone();
    for o in e.edl.overlays() {
        let file = o.resolved(&dir);
        let secs = (o.source_in + 0.5f64.min(o.len() / 2.0)).max(0.0);
        let key = (file.clone(), (secs * 10.0).round() as u64);
        if e.overlays.thumbs.contains_key(&key) || wake.is_none() {
            continue;
        }
        let slot = read_frame(
            file,
            secs,
            THUMB_WIDTH,
            e.overlays.cancel.clone(),
            wake.clone(),
        );
        e.overlays.thumbs.insert(key, (slot, None));
    }
    for (slot, image) in e.overlays.thumbs.values_mut() {
        if image.is_none()
            && let Some(Some(f)) = slot.locked().as_ref()
        {
            *image = Some(image_of(f));
            e.overlays.version += 1;
        }
    }
    // After the end of the video: the frame of the overlay shown there (the chosen one first).
    let video_end = e.edl.duration();
    let shown = (position >= video_end - e.frame * 0.5)
        .then(|| {
            let list = e.edl.overlays();
            e.overlays
                .selected
                .and_then(|id| overlay::get(list, id))
                .filter(|o| o.active_at(position))
                .or_else(|| list.iter().rev().find(|o| o.active_at(position)))
        })
        .flatten()
        .map(|o| {
            let secs = o.source_in + (position - o.at);
            (o.id, o.resolved(&dir), secs)
        });
    match shown {
        Some((id, file, secs)) => {
            let key = (id, (secs * 10.0).round() as u64);
            let busy = e
                .overlays
                .still
                .as_ref()
                .is_some_and(|(_, slot, _)| slot.locked().is_none());
            let same = e.overlays.still.as_ref().is_some_and(|(k, _, _)| *k == key);
            if !same
                && !busy
                && let Some(w) = wake
            {
                let keep = e.overlays.still.take().and_then(|(_, _, img)| img);
                let slot = read_frame(file, secs, STILL_WIDTH, e.overlays.cancel.clone(), Some(w));
                e.overlays.still = Some((key, slot, keep));
            }
            if let Some((_, slot, image)) = e.overlays.still.as_mut()
                && let Some(Some(f)) = slot.locked().take()
            {
                *image = Some(image_of(&f));
                *slot.locked() = Some(None);
                e.overlays.version += 1;
            }
        }
        None => {
            if e.overlays.still.take().is_some() {
                e.overlays.version += 1;
            }
        }
    }
}

fn clear_window(st: &OverlayState<'_>) {
    st.set_count(0);
    st.set_lanes(0);
    st.set_bars(ModelRc::default());
    st.set_boxes(ModelRc::default());
    st.set_has_selected(false);
}

fn fit_code(fit: Fit) -> i32 {
    match fit {
        Fit::Contain => 0,
        Fit::Cover => 1,
        Fit::Stretch => 2,
    }
}

/// Hands the window the overlays: the bars when they changed, the rectangles at the playhead
/// when they moved.
fn push_window(e: &mut Editor, ui: &AppWindow, position: f64) {
    let st = ui.global::<OverlayState>();
    let selected = e
        .overlays
        .selected
        .filter(|id| overlay::get(e.edl.overlays(), *id).is_some());
    if selected != e.overlays.selected {
        e.overlays.selected = selected;
        e.overlays.version += 1;
    }
    let boxes: Vec<(i32, [u64; 4], bool)> = overlay::drawing_order(e.edl.overlays())
        .into_iter()
        .filter(|o| o.active_at(position))
        .map(|o| {
            let r = o.rect_at(position);
            (
                o.id as i32,
                [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits()],
                Some(o.id) == selected,
            )
        })
        .collect();
    let still = e
        .overlays
        .still
        .as_ref()
        .and_then(|((id, _), _, img)| img.clone().map(|i| (*id, i)));
    if boxes != e.overlays.boxes || e.overlays.pushed != Some(e.overlays.version) {
        let model: Vec<OverlayBox> = boxes
            .iter()
            .map(|(id, r, sel)| {
                let o = overlay::get(e.edl.overlays(), *id as u64);
                let frame = still
                    .as_ref()
                    .filter(|(sid, _)| *sid as i32 == *id)
                    .map(|(_, i)| i.clone());
                OverlayBox {
                    id: *id,
                    x: f64::from_bits(r[0]) as f32,
                    y: f64::from_bits(r[1]) as f32,
                    w: f64::from_bits(r[2]) as f32,
                    h: f64::from_bits(r[3]) as f32,
                    selected: *sel,
                    radius: o.map_or(0.0, |o| o.radius) as f32,
                    aspect: o.map_or(1.0, |o| o.media.aspect()) as f32,
                    has_frame: frame.is_some(),
                    frame: frame.unwrap_or_default(),
                }
            })
            .collect();
        st.set_boxes(ModelRc::new(VecModel::from(model)));
        e.overlays.boxes = boxes;
    }
    if e.overlays.pushed == Some(e.overlays.version) {
        return;
    }
    e.overlays.pushed = Some(e.overlays.version);
    let dir = video_dir(e);
    let audio = e.edl.audio().clone();
    let bars: Vec<OverlayBar> = e
        .edl
        .overlays()
        .iter()
        .map(|o| {
            let file = o.resolved(&dir);
            let secs = (o.source_in + 0.5f64.min(o.len() / 2.0)).max(0.0);
            let thumb = e
                .overlays
                .thumbs
                .get(&(file, (secs * 10.0).round() as u64))
                .and_then(|(_, img)| img.clone());
            OverlayBar {
                id: o.id as i32,
                lane: o.lane as i32,
                start: o.at as f32,
                end: o.end() as f32,
                selected: Some(o.id) == selected,
                name: SharedString::from(
                    o.file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                ),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                sound: overlay::has_sound(o, &audio),
                missing: !o.resolved(&dir).is_file(),
                keys: ModelRc::new(VecModel::from(if o.motion {
                    o.keyframes.iter().map(|k| k.t as f32).collect::<Vec<_>>()
                } else {
                    Vec::new()
                })),
            }
        })
        .collect();
    st.set_bars(ModelRc::new(VecModel::from(bars)));
    st.set_count(e.edl.overlays().len() as i32);
    st.set_lanes(overlay::lane_count(e.edl.overlays()) as i32);
    if let Some((_, aspect)) = e.index.as_ref().and_then(|i| picture_of(i)) {
        st.set_aspect(aspect as f32);
    }
    let chosen = selected.and_then(|id| overlay::get(e.edl.overlays(), id));
    st.set_has_selected(chosen.is_some());
    if let Some(o) = chosen {
        st.set_opacity(o.opacity as f32);
        st.set_radius((o.radius / MAX_RADIUS) as f32);
        st.set_fit(fit_code(o.fit));
        st.set_sound(overlay::has_sound(o, &audio));
        st.set_has_audio(o.media.has_audio);
        st.set_motion(o.motion);
    }
}

/// Connects the overlays' callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<OverlayState>();
    let a = app.clone();
    st.on_add(move || a.borrow_mut().video_edit_add_overlay());
    let a = app.clone();
    st.on_select(move |id| a.borrow_mut().ov_select(id as u64));
    let a = app.clone();
    st.on_move_time(move |id, dt, lane| {
        a.borrow_mut().ov_move_time(id as u64, f64::from(dt), lane)
    });
    let a = app.clone();
    st.on_set_span(move |id, start, end| {
        a.borrow_mut()
            .ov_set_span(id as u64, f64::from(start), f64::from(end))
    });
    let a = app.clone();
    st.on_moved(move |id, x, y, w, h| {
        let r = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        a.borrow_mut().ov_moved(id as u64, r);
    });
    let a = app.clone();
    st.on_remove_key(move |id, i| {
        let id = id as u64;
        a.borrow_mut().ov_change(id, move |list, _, _, _| {
            overlay::get_mut(list, id).is_some_and(|o| {
                vuna_videoedit::mask::remove_key(&mut o.keyframes, i.max(0) as usize)
            })
        });
    });
    let a = app.clone();
    st.on_delete(move || {
        a.borrow_mut().overlay_delete_key();
    });
    let a = app.clone();
    st.on_set_opacity(move |v| {
        a.borrow_mut().ov_selected_change(move |o, _, _| {
            let v = f64::from(v).clamp(0.0, 1.0);
            let changed = (o.opacity - v).abs() > 1e-6;
            o.opacity = v;
            changed
        });
    });
    let a = app.clone();
    st.on_set_radius(move |v| {
        a.borrow_mut().ov_selected_change(move |o, _, _| {
            let v = f64::from(v).clamp(0.0, 1.0) * MAX_RADIUS;
            let changed = (o.radius - v).abs() > 1e-6;
            o.radius = v;
            changed
        });
    });
    let a = app.clone();
    st.on_set_fit(move |code| {
        a.borrow_mut().ov_selected_change(move |o, _, _| {
            let fit = match code {
                1 => Fit::Cover,
                2 => Fit::Stretch,
                _ => Fit::Contain,
            };
            let changed = o.fit != fit;
            o.fit = fit;
            changed
        });
    });
    let a = app.clone();
    st.on_set_motion(move |on| {
        a.borrow_mut().ov_selected_change(move |o, _, _| {
            let changed = o.motion != on;
            o.motion = on;
            changed
        });
    });
    let a = app.clone();
    st.on_set_sound(move |on| a.borrow_mut().ov_set_sound(on));
    let a = app.clone();
    st.on_preset(move |code| a.borrow_mut().ov_preset(code));
    let a = app.clone();
    st.on_raise(move |by| a.borrow_mut().ov_raise(by));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use vuna_videoedit::overlay::OverlayMedia;

    fn media() -> OverlayMedia {
        OverlayMedia {
            width: 886,
            height: 1920,
            duration: 20.0,
            has_audio: true,
            ..OverlayMedia::default()
        }
    }

    /// An editor on a real (temporary) video whose edit is remembered in `dir`.
    fn remembering(dir: &Path) -> (Editor, PathBuf) {
        use super::super::{EDITS_FILE, Load};
        let video = dir.join("clip.mp4");
        std::fs::write(&video, b"video").unwrap();
        let store: &'static vuna_videoedit::EditStore =
            Box::leak(Box::new(vuna_videoedit::EditStore::with_debounce(
                dir.join("data").join(EDITS_FILE),
                Duration::from_secs(3600),
            )));
        let load = (Arc::new(Mutex::new(Load::Reading)), CancelFlag::new());
        let mut e = Editor::with_load(1, video.clone(), 60.0, None, load);
        e.store = Some(store);
        (e, video)
    }

    fn arrive(e: &mut Editor, file: &Path, at: f64) {
        e.overlays.reading += 1;
        e.overlays
            .adding
            .locked()
            .push((file.to_path_buf(), at, Ok(media())));
        e.pick_up_overlays();
    }

    #[test]
    fn a_placed_video_is_an_edit_with_its_sound_remembered_and_undone_in_one_step() {
        use vuna_videoedit::sidecar;
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        let screen = dir.path().join("screen.mov");
        std::fs::write(&screen, b"rec").unwrap();
        arrive(&mut e, &screen, 12.0);
        assert_eq!(e.overlays.reading, 0);
        let o = &e.edl.overlays()[0];
        assert_eq!((o.at, o.len()), (12.0, 20.0));
        assert_eq!(e.overlays.selected(), Some(o.id));
        assert!(e.edl.has_changes());
        assert_eq!(e.edl.audio().clips.len(), 1, "its sound is a clip");
        assert_eq!(e.effective(), vuna_videoedit::Precision::Fast);
        e.store.unwrap().flush();
        let sc = sidecar::read(&video).unwrap().expect("remembered");
        assert_eq!(sc.edit_list().unwrap().overlays().len(), 1);
        // Delete takes it and its sound; one undo brings both back.
        assert!(e.delete_selected_overlay());
        assert!(e.edl.overlays().is_empty() && e.edl.audio().clips.is_empty());
        assert_eq!(e.masks.take_undo(), super::super::masks::Step::Cuts);
        assert!(e.edl.undo());
        assert_eq!(e.edl.overlays().len(), 1);
        assert_eq!(e.edl.audio().clips.len(), 1);
    }

    #[test]
    fn an_overlay_past_the_end_makes_the_sound_run_on_for_the_preview() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        assert!(super::super::sound::plan_audio(&e).is_none());
        let silent = OverlayMedia {
            has_audio: false,
            ..media()
        };
        let clip = OverlayClip::new(
            dir.path().join("screen.mov"),
            silent,
            50.0,
            20.0,
            overlay::default_rect(16.0 / 9.0, silent.aspect()),
        );
        e.edl.edit_overlays(|list, audio| {
            overlay::add(list, audio, clip, true);
            true
        });
        assert!(e.edl.audio().clips.is_empty(), "no sound to add");
        assert!((e.edl.tail() - 10.0).abs() < 1e-9);
        let a = super::super::sound::plan_audio(&e).expect("the sound runs on");
        assert!(!a.changes_sound(), "as it was, only longer");
    }

    #[test]
    fn choosing_an_overlay_lets_go_of_masks_and_clips() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        e.masks.add(3.0, 60.0, 720.0);
        assert!(e.masks.selected().is_some());
        let screen = dir.path().join("screen.mov");
        std::fs::write(&screen, b"rec").unwrap();
        arrive(&mut e, &screen, 1.0);
        assert!(e.masks.selected().is_none());
        assert!(e.sound.selected.is_none());
        // A file without a picture says so.
        e.overlays.reading += 1;
        e.overlays.adding.locked().push((
            dir.path().join("song.mp3"),
            0.0,
            Err("no picture".into()),
        ));
        e.pick_up_overlays();
        assert_eq!(e.edl.overlays().len(), 1);
        assert!(e.sound.message.is_some());
    }

    #[test]
    fn the_players_picture_has_the_masks_first_then_the_overlays() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        e.index = Some(Arc::new(MediaIndex {
            streams: vec![vuna_videoedit::StreamInfo {
                index: 0,
                kind: Some(vuna_videoedit::StreamKind::Video),
                codec: "h264".into(),
                time_base: vuna_videoedit::TimeBase::new(1, 30000),
                width: Some(1280),
                height: Some(720),
                ..Default::default()
            }],
            packets: vec![Vec::new()],
            ..Default::default()
        }));
        assert!(wanted_composite(&e).is_none(), "nothing over the picture");
        e.masks.add(3.0, 60.0, 720.0);
        assert!(wanted_composite(&e).is_none(), "masks alone stay in the vf");
        let screen = dir.path().join("screen.mov");
        std::fs::write(&screen, b"rec").unwrap();
        arrive(&mut e, &screen, 2.0);
        let c = wanted_composite(&e).expect("a composite");
        assert_eq!(c.tracks.len(), 1);
        assert!(c.tracks[0].starts_with("edl://"));
        let masks_at = c.graph.find("[vmask]").expect("masks in the graph");
        let overlay_at = c.graph.find("[ext0]").expect("the overlay track");
        assert!(c.graph.ends_with("[vo]"));
        assert!(masks_at < overlay_at, "masks first: {}", c.graph);
        // A missing file is left out of the picture (the export says so).
        std::fs::remove_file(&screen).unwrap();
        assert!(wanted_composite(&e).is_none());
    }

    #[test]
    fn every_text_of_the_overlays_has_japanese_in_its_place() {
        let po = include_str!("../../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        let check = |source: &str, fixed: Option<&str>| {
            let mut context = "";
            for line in source.lines() {
                let l = line.trim_start();
                if let Some(rest) = l
                    .strip_prefix("export component ")
                    .or_else(|| l.strip_prefix("component "))
                {
                    context = rest.split_whitespace().next().unwrap_or("");
                }
                for part in line.split("@tr(\"").skip(1) {
                    let msgid = part.split('"').next().unwrap();
                    let ctx = fixed.unwrap_or(context);
                    let entry = format!("msgctxt \"{ctx}\"\nmsgid \"{msgid}\"\nmsgstr \"");
                    let at = po
                        .find(&entry)
                        .unwrap_or_else(|| panic!("no translation of {msgid} in {ctx}"));
                    let rest = &po[at + entry.len()..];
                    assert!(!rest.starts_with('"'), "empty translation of {msgid}");
                }
            }
        };
        check(include_str!("../../../ui/overlays.slint"), None);
        // What the band, the sheet, the line under the strip and the drop overlay say.
        for (msgid, ctx, file) in [
            (
                "Add a video over the picture at the playhead",
                "EditPanel",
                include_str!("../../../ui/videoedit.slint"),
            ),
            (
                "The moments with a video over the picture are made again too.",
                "ExportSheet",
                include_str!("../../../ui/videoedit.slint"),
            ),
            (
                "A video placed over the picture is missing: {0}",
                "ExportSheet",
                include_str!("../../../ui/videoedit.slint"),
            ),
            (
                "{0} has no picture that can be placed over the video.",
                "SoundMessage",
                include_str!("../../../ui/videosound.slint"),
            ),
            (
                "Drop here to place it over the video",
                "DropOverlay",
                include_str!("../../../ui/dropoverlay.slint"),
            ),
        ] {
            assert!(file.contains(msgid), "{msgid}");
            check(&format!("@tr(\"{msgid}\")"), Some(ctx));
        }
    }
}
