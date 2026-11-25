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

use super::lanes::{self, Kind, LaneUi, clear_lanes, picture_of};
use super::settings::{OverlayLast, Settings};
use super::{App, Editor, find_tools};
use crate::AppWindow;
use crate::OverlayState;
use crate::sync::MutexExt;
use slint::{ComponentHandle, Image};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_player::Composite;
use vuna_videoedit::lane;
use vuna_videoedit::mask::Mask;
use vuna_videoedit::overlay::{
    self, AnimKind, Content, Fit, MAX_ANIM_SECS, MAX_CROP, MAX_RADIUS, MIN_ANIM_SECS, OverlayClip,
    Preset, preview_graph, preview_tracks,
};
use vuna_videoedit::{CancelFlag, OverlayMedia, RgbFrame};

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
/// The fits in the order of the inspector's buttons.
const FITS: [Fit; 3] = [Fit::Contain, Fit::Cover, Fit::Stretch];

/// The overlays' part of one editor.
#[derive(Default)]
pub(super) struct Overlays {
    pub(super) ui: LaneUi,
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

impl Editor {
    /// Whether the overlays' composite is on the player of the editor's tab.
    pub(super) fn overlays_applied(&self) -> bool {
        self.overlays.applied.is_some()
    }
}

/// The overlay last set up, kept in the settings (the defaults in the tests, which share one
/// settings file and would set each other's).
pub(super) fn last_overlay() -> OverlayLast {
    if cfg!(test) {
        OverlayLast::default()
    } else {
        Settings::load().overlay_last()
    }
}

/// `change` made to the overlay last set up: what the next new one starts with.
fn remember_overlay(change: impl FnOnce(&mut OverlayLast)) {
    let last = last_overlay();
    let mut now = last.clone();
    change(&mut now);
    if now != last && !cfg!(test) {
        Settings::change(|s| s.set_overlay_last(now));
    }
}

/// A new overlay of `file` at `at`, set up as `last` was: in its place (the bottom right corner
/// when none), with its fit, corners and opacity, on a picture of `main_aspect`.
fn as_last(
    file: PathBuf,
    media: OverlayMedia,
    at: f64,
    last: &OverlayLast,
    main_aspect: f64,
) -> OverlayClip {
    let place = last
        .preset
        .and_then(Preset::from_code)
        .unwrap_or(Preset::BottomRight);
    let rect = overlay::preset_rect(place, main_aspect, media.aspect());
    let mut clip = OverlayClip::new(file, media, at, 10.0, rect);
    if let Some(fit) = last.fit {
        clip.fit = fit;
    }
    if let Some(r) = last.radius {
        clip.radius = r.clamp(0.0, 1.0) * MAX_RADIUS;
    }
    if let Some(o) = last.opacity {
        clip.opacity = o.clamp(0.0, 1.0);
    }
    clip.normalise();
    clip
}

/// The overlays with absolute paths, for the planner (and the player).
pub(super) fn plan_overlays(e: &Editor) -> Vec<OverlayClip> {
    overlay::resolved(e.edl.overlays(), &e.dir())
}

/// What the player of the editor's tab draws: `None` when there is no overlay to draw (the
/// masks then stay in its `vf`).
pub(super) fn wanted_composite(e: &Editor) -> Option<Composite> {
    let index = e.index.as_ref()?;
    let (pic, _) = picture_of(index)?;
    let list: Vec<OverlayClip> = plan_overlays(e)
        .into_iter()
        .filter(|o| o.is_drawable() && o.file.is_file())
        .collect();
    if list.is_empty() {
        return None;
    }
    let tracks = preview_tracks(&list);
    let graph = preview_graph(e.edl.masks(), &list, &tracks, &pic);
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
    /// What reads a file to place at a time, on a worker: it notes one more file being read,
    /// and the reader hands its media (an empty path: nothing chosen) to `pick_up_overlays`.
    fn overlay_reader(
        &mut self,
        weak: slint::Weak<AppWindow>,
    ) -> impl FnOnce(PathBuf, f64) + Send + 'static {
        let (slot, cancel) = (self.overlays.adding.clone(), self.overlays.cancel.clone());
        self.overlays.reading += 1;
        move |file, at| {
            let media = if file.as_os_str().is_empty() {
                Err(String::new())
            } else {
                find_tools()
                    .map_err(|_| "no ffmpeg".to_string())
                    .and_then(|t| t.overlay_media(&file, &cancel).map_err(|e| e.to_string()))
            };
            slot.locked().push((file, at, media));
            crate::app::notify::tick(&weak);
        }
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
                    let at = at.clamp(0.0, (self.edl.duration() - self.frame).max(0.0));
                    // Set up as the last overlay was (its place, fit, corners, opacity).
                    let aspect = lanes::aspect_of(self);
                    let clip = if super::stills::is_picture_file(&file) {
                        super::stills::image_clip(file, media, at, self.edl.duration(), aspect)
                    } else {
                        as_last(file, media, at, &last_overlay(), aspect)
                    };
                    let mut id = 0;
                    self.edit_layers(Kind::Overlay, |l| {
                        id = overlay::add(l, clip, true);
                        true
                    });
                    self.choose(Kind::Overlay, Some(id));
                    self.sound.say(super::sound::Message::None, String::new());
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
        let l = self.edl.untracked();
        if overlay::drop_dead_links(&mut l.overlays, &l.audio) {
            self.overlays.ui.touch();
        }
    }
}

impl App {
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
        let Some(e) = self.picture_editor() else {
            return;
        };
        let read = e.overlay_reader(weak);
        crate::spawn::named("vuna-edit-add-overlay", move || {
            match pollster::block_on(future) {
                Some(file) => {
                    // The edit names the file: the next export reads it again.
                    crate::access::keep(file.path());
                    read(file.path().to_path_buf(), position)
                }
                // Cancelled: nothing arrives, the count goes back down on the next pick-up.
                None => read(PathBuf::new(), position),
            }
        });
    }

    /// The band's "add an image": a file dialog of the pictures ffmpeg reads, then the file goes
    /// in like a dropped one, at the playhead.
    pub(super) fn video_edit_add_image(&mut self) {
        const READABLE: [&str; 8] = ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"];
        let position = self.state().position;
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let extensions: Vec<&str> = crate::folder::MediaKinds::IMAGE
            .extensions()
            .into_iter()
            .filter(|e| READABLE.contains(e))
            .collect();
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(strings.get_image_files().as_str())
            .add_filter(strings.get_image_files().as_str(), &extensions);
        let (dialog, parent) = crate::dialog::parented(&ui, dialog);
        let future = dialog.pick_file();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        let Some(e) = self.picture_editor() else {
            return;
        };
        let read = e.overlay_reader(weak);
        crate::spawn::named("vuna-edit-add-image", move || {
            match pollster::block_on(future) {
                Some(file) => {
                    // The edit names the file: the next export reads it again.
                    crate::access::keep(file.path());
                    read(file.path().to_path_buf(), position)
                }
                None => read(PathBuf::new(), position),
            }
        });
    }

    /// Whether the video editor shows and the pointer is over its band: the wheel with Ctrl
    /// zooms the strip there, not the window.
    pub fn video_edit_pointer_on_band(&self) -> bool {
        if !self.video_editing() {
            return false;
        }
        let ui = self.ui();
        let inset = f64::from(ui.get_edit_inset());
        let height = f64::from(ui.window().size().height) / f64::from(ui.window().scale_factor());
        // (Where the window's own events saw the pointer last, where the system cannot say.)
        inset > 0.0 && crate::pointer::seen_in_points(&ui).is_some_and(|(_, y)| y >= height - inset)
    }

    /// Whether the pointer is over the editor's band (where a dropped video is placed over the
    /// picture rather than opened).
    fn pointer_over_band(&self) -> bool {
        let ui = self.ui();
        let inset = f64::from(ui.get_edit_inset());
        if inset <= 0.0 {
            return false;
        }
        let height = f64::from(ui.window().size().height) / f64::from(ui.window().scale_factor());
        crate::pointer::in_points(&ui).is_some_and(|(_, y)| y >= height - inset)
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
        let pointer_x = crate::pointer::in_points(&ui).map(|(x, _)| x);
        let left = f64::from(ui.global::<crate::VideoSoundState>().get_strip_left());
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.picture_editor() else {
            return false;
        };
        let at = super::sound::drop_time(
            pointer_x,
            left,
            e.strip.px,
            e.strip.view,
            position,
            e.edl.duration(),
        );
        let (read, file) = (e.overlay_reader(weak), path.to_path_buf());
        crate::spawn::named("vuna-edit-drop-overlay", move || read(file, at));
        true
    }

    /// Changes the chosen overlay as one undo step: `f` gets it, the playhead and a frame's
    /// length.
    fn ov_change(&mut self, f: impl FnOnce(&mut OverlayClip, f64, f64) -> bool) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(id) = e.chosen(Kind::Overlay) else {
            return;
        };
        let frame = e.frame;
        e.edit_layers(Kind::Overlay, |l| {
            lane::get_mut(&mut l.overlays, id).is_some_and(|o| {
                let changed = f(o, position, frame);
                o.normalise();
                changed
            })
        });
        self.video_edit_sync();
    }

    /// The inspector's arrows: the chosen overlay a lane up or down (a busy lane sends it on
    /// up).
    fn ov_raise(&mut self, by: i32) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(o) = e
            .chosen(Kind::Overlay)
            .and_then(|id| lane::get(e.edl.overlays(), id))
        else {
            return;
        };
        let (id, to) = (o.id, (i64::from(o.lane) + i64::from(by)).max(0) as i32);
        self.lane_change(Kind::Overlay, id, lanes::Op::MoveTime(0.0, to));
    }

    fn ov_set_sound(&mut self, on: bool) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        if let Some(id) = e.chosen(Kind::Overlay) {
            e.edit_layers(Kind::Overlay, |l| overlay::set_sound(l, id, on));
        }
        self.video_edit_sync();
    }

    fn ov_preset(&mut self, code: i32) {
        let Some(preset) = Preset::from_code(code) else {
            return;
        };
        remember_overlay(|l| l.preset = Some(code));
        let aspect = self.front_editor().map_or(16.0 / 9.0, lanes::aspect_of);
        self.ov_change(move |o, position, frame| {
            let r = overlay::preset_rect(preset, aspect, o.media.aspect());
            let t = position.clamp(o.at, o.end());
            o.set_rect(t, r, frame * 0.5)
        });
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
                clear_lanes!(&st);
            }
            if let Some(e) = self.slot_mut().editor.as_mut() {
                e.overlays.ui.forget();
            }
            return;
        };
        let tab = e.tab;
        let Some(wanted) = self.front_editor_mut().map(|e| {
            e.ensure_texts();
            cached_composite(e)
        }) else {
            return;
        };
        // While a text is being typed the player's picture waits for a moment of quiet.
        let quiet = self
            .front_editor_mut()
            .is_some_and(|e| match e.stills.quiet_until {
                Some(t) if Instant::now() < t => true,
                Some(_) => {
                    e.stills.quiet_until = None;
                    false
                }
                None => false,
            });
        if !quiet && wanted != self.front_editor().and_then(|e| e.overlays.applied.clone()) {
            if let Some(t) = self.video_by_id(tab) {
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
        if applied && let Some(t) = self.video_by_id(tab) {
            t.set_composite(None);
        }
        if let Some(e) = self.slot_mut().editor.as_mut() {
            e.overlays.applied = None;
        }
        let ui = self.ui();
        clear_lanes!(&ui.global::<OverlayState>());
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
                && m.as_slice() == e.edl.masks()
                && *ready == e.index.is_some()
                && at.elapsed() < RECHECK
        });
    if !fresh {
        let made = wanted_composite(e);
        e.overlays.wanted = Some((
            e.edl.overlays().to_vec(),
            e.edl.masks().to_vec(),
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
    let dir = e.dir();
    let wake = e.wake.clone();
    for o in e.edl.overlays() {
        // A text's picture is its own file, read where it is shown (`stills::picture_for`).
        if o.content == Content::Text {
            continue;
        }
        let file = o.resolved(&dir);
        // A picture is the same at every moment: its first.
        let secs = if o.is_still() {
            0.0
        } else {
            (o.source_in + 0.5f64.min(o.len() / 2.0)).max(0.0)
        };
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
            e.overlays.ui.touch();
        }
    }
    // After the end of the video: the frame of the overlay shown there (the chosen one first).
    let video_end = e.edl.duration();
    let shown = (position >= video_end - e.frame * 0.5)
        .then(|| {
            let list = e.edl.overlays();
            e.overlays
                .ui
                .chosen()
                .and_then(|id| lane::get(list, id))
                .filter(|o| o.active_at(position))
                .or_else(|| list.iter().rev().find(|o| o.active_at(position)))
        })
        .flatten()
        .map(|o| {
            let secs = if o.is_still() {
                0.0
            } else {
                o.source_in + (position - o.at)
            };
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
                e.overlays.ui.touch();
            }
        }
        None => {
            if e.overlays.still.take().is_some() {
                e.overlays.ui.touch();
            }
        }
    }
}

/// Hands the window the overlays: the bars when they changed, the rectangles at the playhead
/// when they moved.
fn push_window(e: &mut Editor, ui: &AppWindow, position: f64) {
    let st = ui.global::<OverlayState>();
    let selected = e.chosen(Kind::Overlay);
    e.overlays.ui.select(selected);
    let still = e
        .overlays
        .still
        .as_ref()
        .and_then(|((id, _), _, img)| img.clone().map(|i| (*id, i)));
    // Past the end of the video the player has no picture to draw over: a text's or a PNG
    // picture's own file is shown in its rectangle (with its transparency).
    let past_end = position >= e.edl.duration() - e.frame * 0.5;
    let own: Vec<(u64, slint::Image)> = if past_end {
        let active: Vec<(u64, PathBuf)> = e
            .edl
            .overlays()
            .iter()
            .filter(|o| o.is_still() && o.is_drawable() && o.active_at(position))
            .map(|o| (o.id, o.file.clone()))
            .filter(|(_, f)| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
            .collect();
        active
            .into_iter()
            .filter_map(|(id, file)| super::stills::picture_for(e, &file).map(|i| (id, i)))
            .collect()
    } else {
        Vec::new()
    };
    let boxes: Vec<_> = overlay::drawing_order(e.edl.overlays())
        .into_iter()
        .filter(|o| o.active_at(position))
        .map(|o| {
            let mut b =
                lanes::picture_box(o.id, o.rect_at(position), Some(o.id) == selected, o.radius);
            if let Some((_, frame)) = own.iter().find(|(id, _)| *id == o.id) {
                b.has_frame = true;
                b.frame = frame.clone();
            } else if let Some((_, frame)) = still.as_ref().filter(|(id, _)| *id == o.id) {
                b.has_frame = true;
                b.frame = frame.clone();
            }
            b
        })
        .collect();
    e.overlays
        .ui
        .boxes(boxes, st.get_boxes(), |model| st.set_boxes(model));
    super::stills::push_text(e, ui);
    if !e.overlays.ui.bars_new() {
        return;
    }
    let dir = e.dir();
    let audio = e.edl.audio().clone();
    // The bars' pictures of texts and of PNG pictures: their own files.
    let own_files: Vec<(u64, PathBuf)> = e
        .edl
        .overlays()
        .iter()
        .filter(|o| {
            o.content == Content::Text
                || (o.is_still()
                    && o.resolved(&dir)
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("png")))
        })
        .map(|o| (o.id, o.resolved(&dir)))
        .filter(|(_, f)| f.is_file())
        .collect();
    let own_thumbs: Vec<(u64, slint::Image)> = own_files
        .into_iter()
        .filter_map(|(id, f)| super::stills::picture_for(e, &f).map(|i| (id, i)))
        .collect();
    let bars: Vec<_> = e
        .edl
        .overlays()
        .iter()
        .map(|o| {
            let file = o.resolved(&dir);
            let secs = if o.is_still() {
                0.0
            } else {
                (o.source_in + 0.5f64.min(o.len() / 2.0)).max(0.0)
            };
            let thumb = own_thumbs
                .iter()
                .find(|(id, _)| *id == o.id)
                .map(|(_, i)| i.clone())
                .or_else(|| {
                    e.overlays
                        .thumbs
                        .get(&(file.clone(), (secs * 10.0).round() as u64))
                        .and_then(|(_, img)| img.clone())
                });
            let keys = if o.motion {
                o.keyframes.iter().map(|k| k.t).collect()
            } else {
                Vec::new()
            };
            let mut bar = lanes::bar(o, selected, keys, e.overlays.ui.key());
            bar.name = match (&o.content, &o.text) {
                (Content::Text, Some(t)) => t
                    .text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or_default()
                    .chars()
                    .take(40)
                    .collect::<String>()
                    .into(),
                _ => o
                    .file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into(),
            };
            bar.kind = match o.content {
                Content::Video => 0,
                Content::Image => 1,
                Content::Text => 2,
            };
            bar.has_thumb = thumb.is_some();
            bar.thumb = thumb.unwrap_or_default();
            bar.muted = o.content == Content::Video && !overlay::has_sound(o, &audio);
            // A text's picture is made a moment after it is added.
            bar.missing = o.content != Content::Text && !file.is_file();
            bar
        })
        .collect();
    if let Some(model) = lanes::fill_rows(&st.get_bars(), bars) {
        st.set_bars(model);
    }
    st.set_count(e.edl.overlays().len() as i32);
    st.set_lanes(lane::lane_count(e.edl.overlays()) as i32);
    st.set_aspect(lanes::aspect_of(e) as f32);
    let chosen = selected.and_then(|id| lane::get(e.edl.overlays(), id));
    st.set_has_selected(chosen.is_some());
    if chosen.is_none() {
        // Its panel at the pointer goes with the choice (it would come back with the next one).
        st.set_menu_open(false);
    }
    if let Some(o) = chosen {
        st.set_opacity(o.opacity as f32);
        st.set_radius((o.radius / MAX_RADIUS) as f32);
        st.set_fit(FITS.iter().position(|f| *f == o.fit).unwrap_or(0) as i32);
        st.set_sound(overlay::has_sound(o, &audio));
        st.set_has_audio(o.media.has_audio);
        st.set_motion(o.motion);
        st.set_content(match o.content {
            Content::Video => 0,
            Content::Image => 1,
            Content::Text => 2,
        });
        st.set_crop_left((o.crop.left / MAX_CROP) as f32);
        st.set_crop_top((o.crop.top / MAX_CROP) as f32);
        st.set_crop_right((o.crop.right / MAX_CROP) as f32);
        st.set_crop_bottom((o.crop.bottom / MAX_CROP) as f32);
        st.set_anim_in(o.anim.enter.code());
        st.set_anim_out(o.anim.exit.code());
        st.set_anim_in_secs(secs_position(o.anim.enter_secs));
        st.set_anim_out_secs(secs_position(o.anim.exit_secs));
    }
}

/// An animation's length as a position on its slider (0.1 s to 3 s).
fn secs_position(secs: f64) -> f32 {
    ((secs - MIN_ANIM_SECS) / (SLIDER_MAX_SECS - MIN_ANIM_SECS)).clamp(0.0, 1.0) as f32
}

fn secs_of_position(v: f32) -> f64 {
    (MIN_ANIM_SECS + f64::from(v).clamp(0.0, 1.0) * (SLIDER_MAX_SECS - MIN_ANIM_SECS))
        .min(MAX_ANIM_SECS)
}

/// The longest an animation can be made with its slider (a longer one is possible only in a
/// long overlay; the slider stops here).
const SLIDER_MAX_SECS: f64 = 3.0;

/// Connects the overlays' callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<OverlayState>();
    on!(app, st.on_add, |a| a.video_edit_add_overlay());
    // The opacity, the corners and the fit are what the next new overlay starts with too (the
    // sliders say their value when let go).
    on!(app, st.on_set_opacity, |a, v| {
        let v = f64::from(v).clamp(0.0, 1.0);
        remember_overlay(|l| l.opacity = Some(v));
        a.ov_change(move |o, _, _| {
            let changed = (o.opacity - v).abs() > 1e-6;
            o.opacity = v;
            changed
        })
    });
    on!(app, st.on_set_radius, |a, v| {
        let v = f64::from(v).clamp(0.0, 1.0);
        remember_overlay(|l| l.radius = Some(v));
        a.ov_change(move |o, _, _| {
            let v = v * MAX_RADIUS;
            let changed = (o.radius - v).abs() > 1e-6;
            o.radius = v;
            changed
        })
    });
    on!(app, st.on_set_fit, |a, code| {
        let fit = FITS.get(code.max(0) as usize).copied().unwrap_or_default();
        remember_overlay(|l| l.fit = Some(fit));
        a.ov_change(move |o, _, _| std::mem::replace(&mut o.fit, fit) != fit)
    });
    on!(app, st.on_add_image, |a| a.video_edit_add_image());
    on!(app, st.on_add_text, |a| a.video_edit_add_text());
    on!(app, st.on_set_crop, |a, side, v| {
        let v = f64::from(v).clamp(0.0, 1.0) * MAX_CROP;
        a.ov_change(move |o, _, _| {
            let before = o.crop;
            match side {
                0 => o.crop.left = v,
                1 => o.crop.top = v,
                2 => o.crop.right = v,
                _ => o.crop.bottom = v,
            }
            o.crop.normalise();
            o.crop != before
        })
    });
    on!(app, st.on_set_anim, |a, leaving, code| {
        let kind = AnimKind::from_code(code);
        a.ov_change(move |o, _, _| {
            let was = o.anim;
            if leaving {
                o.anim.exit = kind;
            } else {
                o.anim.enter = kind;
            }
            o.anim != was
        })
    });
    on!(app, st.on_set_anim_secs, |a, leaving, v| {
        let secs = secs_of_position(v);
        a.ov_change(move |o, _, _| {
            let was = o.anim;
            if leaving {
                o.anim.exit_secs = secs;
            } else {
                o.anim.enter_secs = secs;
            }
            o.normalise();
            o.anim != was
        })
    });
    on!(app, st.on_set_motion, |a, on| a.ov_change(
        move |o, _, _| { std::mem::replace(&mut o.motion, on) != on }
    ));
    on!(app, st.on_set_sound, |a, on| a.ov_set_sound(on));
    on!(app, st.on_preset, |a, code| a.ov_preset(code));
    on!(app, st.on_raise, |a, by| a.ov_raise(by));
}

#[cfg(test)]
mod tests {
    use super::super::testing::remembering;
    use super::*;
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

    fn arrive(e: &mut Editor, file: &Path, at: f64) {
        e.overlays.reading += 1;
        e.overlays
            .adding
            .locked()
            .push((file.to_path_buf(), at, Ok(media())));
        e.pick_up_overlays();
    }

    #[test]
    fn a_new_overlay_starts_as_the_last_one_was_set_up() {
        let file = PathBuf::from("/media/phone.mp4");
        // Nothing remembered: the bottom right corner, as it was.
        let plain = as_last(
            file.clone(),
            media(),
            2.0,
            &OverlayLast::default(),
            16.0 / 9.0,
        );
        assert_eq!(
            plain.rect_at(2.0),
            overlay::default_rect(16.0 / 9.0, media().aspect())
        );
        assert_eq!(
            (plain.fit, plain.opacity, plain.radius),
            (Fit::Contain, 1.0, 0.0)
        );
        // The last one's place, fit, corners and opacity.
        let last = OverlayLast {
            fit: Some(Fit::Cover),
            radius: Some(0.5),
            opacity: Some(0.6),
            preset: Some(1),
        };
        let o = as_last(file, media(), 2.0, &last, 16.0 / 9.0);
        assert_eq!(
            o.rect_at(2.0),
            overlay::preset_rect(Preset::LeftHalf, 16.0 / 9.0, media().aspect())
        );
        assert_eq!(o.fit, Fit::Cover);
        assert!((o.radius - 0.5 * MAX_RADIUS).abs() < 1e-9);
        assert!((o.opacity - 0.6).abs() < 1e-9);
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
        assert_eq!(e.chosen(Kind::Overlay), Some(o.id));
        assert!(e.edl.has_changes());
        assert_eq!(e.edl.audio().clips.len(), 1, "its sound is a clip");
        assert_eq!(e.effective(), vuna_videoedit::Precision::Fast);
        e.store.unwrap().flush();
        let sc = sidecar::read(&video).unwrap().expect("remembered");
        assert_eq!(sc.edit_list().unwrap().overlays().len(), 1);
        // Delete takes it and its sound; one undo brings both back.
        assert!(e.delete_chosen(Kind::Overlay));
        assert!(e.edl.overlays().is_empty() && e.edl.audio().clips.is_empty());
        assert!(e.undo_step());
        assert_eq!(e.edl.overlays().len(), 1);
        assert_eq!(e.edl.audio().clips.len(), 1);
    }

    #[test]
    fn a_picture_file_is_placed_as_an_image_for_five_seconds_without_sound() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        let logo = dir.path().join("logo.png");
        std::fs::write(&logo, b"png").unwrap();
        e.overlays.reading += 1;
        e.overlays.adding.locked().push((
            logo,
            10.0,
            Ok(OverlayMedia {
                width: 400,
                height: 300,
                has_audio: true,
                ..OverlayMedia::default()
            }),
        ));
        e.pick_up_overlays();
        let o = &e.edl.overlays()[0];
        assert_eq!(o.content, Content::Image);
        assert_eq!((o.at, o.len()), (10.0, 5.0));
        assert!(!o.media.has_audio && o.audio.is_none());
        assert!(e.edl.audio().clips.is_empty(), "a picture has no sound");
        assert!(o.is_drawable());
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
        e.edl.edit(|l| {
            overlay::add(l, clip, true);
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
        e.add_mask(3.0);
        assert!(e.chosen(Kind::Mask).is_some());
        let screen = dir.path().join("screen.mov");
        std::fs::write(&screen, b"rec").unwrap();
        arrive(&mut e, &screen, 1.0);
        assert!(e.chosen(Kind::Mask).is_none());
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
        e.index = Some(Arc::new(super::super::testing::video_index()));
        assert!(wanted_composite(&e).is_none(), "nothing over the picture");
        e.add_mask(3.0);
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
}
