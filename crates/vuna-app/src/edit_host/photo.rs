//! The photo editor of a window (photo-design.md 8.2, phases E1 to E3).
//!
//! The editor covers the viewer it was opened on (a photo tab or the overlay) and belongs to it by
//! the viewer's id: when another tab comes to the front it hides, when it comes back it shows
//! again, and when the viewer closes it goes. The edit is a `vuna_edit::EditStack`; what the
//! sliders and the frame do while they are held is kept beside it until they are let go, so one
//! drag is one undo step.
//!
//! One thread per editor decodes a working copy at screen size once, then renders previews from
//! it on request, the latest request winning, and sleeps on a condition variable in between: an
//! idle editor costs no CPU. Saving runs on a thread of its own from the full resolution picture.

use super::photo_edit_available;
use crate::app::App;
use crate::sync::MutexExt;
use crate::{AppWindow, PhotoEditState};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use vuna_core::features::Feature;
use vuna_edit::adjust::{auto_levels, luma_histogram, sharpen_rows};
use vuna_edit::geometry::{drag_frame, lock_ratio, preset_frame, render_rows};
use vuna_edit::{
    Adjustments, AspectLock, EDITED, EditOp, EditSession, Handle, OutputFormat, PreviewArea,
    PreviewPlan, Recipe, RectF, RgbaImage, SaveOptions, Slider, copy_file_name, preview_plan,
};

/// The longest side of the working copy. About 3 MP for a 4:3 photo: the canvas of a large window
/// at its own pixels, and a preview in a few tens of milliseconds.
const WORK_EDGE: u32 = 2048;
/// The threads a preview is split over.
const PREVIEW_THREADS: usize = 4;
/// The ratios of the chips, wide (the panel turns them tall), by chip number (see `CropPanel`).
const CHIP_RATIOS: [(u32, u32); 4] = [(4, 3), (3, 2), (16, 9), (5, 4)];

/// The editor of one window.
#[derive(Default)]
pub(crate) struct Slot {
    editor: Option<Editor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Crop,
    Adjust,
}

/// What is held down and not yet in the history.
#[derive(Clone, Copy, Default)]
struct Live {
    /// The crop frame where the drag started, and where it is now.
    drag: Option<(RectF, RectF)>,
    angle: Option<f32>,
    adjust: Option<Adjustments>,
}

struct Editor {
    owner: u32,
    path: PathBuf,
    format: OutputFormat,
    becomes_jpeg: bool,
    can_replace: bool,
    /// The name the copy will take (looked up when the editor opens and after a save).
    out_name: String,
    session: EditSession,
    tool: Tool,
    live: Live,
    /// Whether the ratio chips read tall.
    portrait: bool,
    /// The custom ratio chip is picked (its ratio may equal a preset's).
    custom: bool,
    worker: Arc<Worker>,
    /// Whether the working copy has come, and the source size is known.
    loaded: bool,
    /// The last preview request and the one on screen.
    asked: u64,
    shown: u64,
    /// The geometry histogram of the last preview, for 自動補正.
    base_hist: Option<[u32; 256]>,
    confirm_discard: bool,
    confirm_replace: bool,
    save: Option<Arc<Mutex<Option<Saved>>>>,
    error: (i32, String),
}

/// What a save came to.
enum Saved {
    Copy(PathBuf),
    Replaced,
    Failed(i32, String),
}

/// The preview thread's side.
struct Worker {
    state: Mutex<WorkState>,
    wake: Condvar,
}

#[derive(Default)]
struct WorkState {
    closed: bool,
    work: Option<Arc<RgbaImage>>,
    /// The upright size of the full picture.
    source: (u32, u32),
    failed: bool,
    /// The working copy as an image, once, for 比較.
    original: Option<SharedPixelBuffer<Rgba8Pixel>>,
    request: Option<Request>,
    result: Option<Rendered>,
}

#[derive(Clone, Copy)]
struct Request {
    rev: u64,
    recipe: Recipe,
    area: PreviewArea,
}

struct Rendered {
    rev: u64,
    pixels: SharedPixelBuffer<Rgba8Pixel>,
    histogram: SharedPixelBuffer<Rgba8Pixel>,
    base_hist: [u32; 256],
}

impl Editor {
    /// The edit as it is on screen: the history with what is held applied over it.
    fn recipe(&self) -> Recipe {
        let source = self.source();
        let mut r = Recipe::from_ops(self.session.stack.active(), source);
        if let Some(a) = self.live.angle {
            r.apply(&EditOp::Straighten { degrees: a }, source);
        }
        if let Some(a) = self.live.adjust {
            r.adjust = a;
        }
        if let Some((_, frame)) = self.live.drag {
            r.crop = Some(frame.to_rect(r.canvas_size(source)));
        }
        r
    }

    fn source(&self) -> (u32, u32) {
        (self.session.source_width, self.session.source_height)
    }

    fn modified(&self) -> bool {
        self.recipe() != Recipe::default()
    }

    /// Records a step, dropping what was held.
    fn push(&mut self, op: EditOp) {
        self.live = Live::default();
        self.session.stack.push(op);
    }

    /// The crop frame on screen, in canvas pixels.
    fn frame(&self) -> RectF {
        if let Some((_, f)) = self.live.drag {
            return f;
        }
        RectF::from_rect(self.recipe().crop_rect(self.source()))
    }

    /// Asks the worker for the preview of what is on screen now.
    fn ask(&mut self) {
        if !self.loaded {
            return;
        }
        self.asked += 1;
        let area = match self.tool {
            Tool::Crop => PreviewArea::Canvas,
            Tool::Adjust => PreviewArea::Output,
        };
        let request = Request {
            rev: self.asked,
            recipe: self.recipe(),
            area,
        };
        self.worker.state.locked().request = Some(request);
        self.worker.wake.notify_all();
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.worker.state.locked().closed = true;
        self.worker.wake.notify_all();
    }
}

/// The chip of a lock (see `CropPanel.chip-label`), and whether it reads tall.
fn chip_of(lock: AspectLock, custom: bool) -> (i32, Option<bool>) {
    if custom {
        // The custom chip stays picked while its numbers are typed.
        return (7, None);
    }
    match lock {
        AspectLock::Free => (0, None),
        AspectLock::Original => (1, None),
        AspectLock::Ratio(w, h) if w == h => (2, None),
        AspectLock::Ratio(w, h) => {
            let wide = (w.max(h), w.min(h));
            match CHIP_RATIOS.iter().position(|r| *r == wide) {
                Some(i) => (i as i32 + 3, Some(h > w)),
                None => (7, None),
            }
        }
    }
}

/// The error code the editor shows for a failed save (see `PhotoEditState.error`).
fn error_code(e: &vuna_edit::Error) -> (i32, String) {
    use std::io::ErrorKind;
    match e {
        vuna_edit::Error::Io(io) => match io.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => (1, String::new()),
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => (2, String::new()),
            _ => (5, String::new()),
        },
        vuna_edit::Error::Trash(_) | vuna_edit::Error::Refused(_) => (3, String::new()),
        vuna_edit::Error::Stranded { kept, .. } => (4, crate::folder::file_name(kept)),
        _ => (5, String::new()),
    }
}

/// The histogram as a mask for the panel: 256 bars, square root scaled so dim tones still show.
fn histogram_image(hist: &[u32; 256]) -> SharedPixelBuffer<Rgba8Pixel> {
    const H: u32 = 48;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(256, H);
    let top = hist.iter().copied().max().unwrap_or(0).max(1) as f32;
    let px = buf.make_mut_slice();
    for (x, &n) in hist.iter().enumerate() {
        let bar = ((n as f32 / top).sqrt() * H as f32).round() as u32;
        for y in H - bar.min(H)..H {
            px[(y * 256) as usize + x] = Rgba8Pixel {
                r: 255,
                g: 255,
                b: 255,
                a: 255,
            };
        }
    }
    buf
}

/// Splits `rows` rows of `row_len` bytes over a few scoped threads.
fn banded(
    buf: &mut [u8],
    row_len: usize,
    rows: u32,
    f: impl Fn(std::ops::Range<u32>, &mut [u8]) + Sync,
) {
    let per = (rows as usize).div_ceil(PREVIEW_THREADS).max(1);
    std::thread::scope(|s| {
        for (i, chunk) in buf.chunks_mut(per * row_len).enumerate() {
            let first = (i * per) as u32;
            let range = first..first + (chunk.len() / row_len) as u32;
            let f = &f;
            s.spawn(move || f(range, chunk));
        }
    });
}

/// The preview thread: the working copy, then previews until the editor closes.
fn run_worker(worker: Arc<Worker>, path: PathBuf, ui: slint::Weak<AppWindow>) {
    let tell = || {
        let ui = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<PhotoEditState>().invoke_poll();
            }
        });
    };
    let loaded = {
        let _reading = crate::volumes::read_guard(&path);
        let options = vuna_image::DecodeOptions {
            max_size: Some((WORK_EDGE, WORK_EDGE)),
            max_pixels: crate::viewer::load::MAX_PICTURE_PIXELS,
            ..vuna_image::DecodeOptions::default()
        };
        std::panic::catch_unwind(|| vuna_image::decode(&path, &options))
            .ok()
            .and_then(Result::ok)
    };
    {
        let mut st = worker.state.locked();
        match loaded {
            Some(decoded) => {
                let stored = (decoded.source_width, decoded.source_height);
                let work = RgbaImage::from_decoded_owned(decoded.clone());
                st.source = upright_size(stored, decoded.orientation, work.size());
                st.original = Some(SharedPixelBuffer::clone_from_slice(
                    &work.rgba,
                    work.width,
                    work.height,
                ));
                st.work = Some(Arc::new(work));
            }
            None => st.failed = true,
        }
    }
    tell();
    // The geometry of the last preview, kept while only the adjustments change.
    let mut cached: Option<(Recipe, PreviewArea, PreviewPlan, Vec<u8>)> = None;
    loop {
        let (request, work, source) = {
            let mut st = worker.state.locked();
            loop {
                if st.closed {
                    return;
                }
                if let Some(r) = st.request.take()
                    && let Some(w) = st.work.clone()
                {
                    break (r, w, st.source);
                }
                st = worker.wake.wait(st).unwrap_or_else(|p| p.into_inner());
            }
        };
        let started = std::time::Instant::now();
        let geometry = Recipe {
            adjust: Adjustments::default(),
            ..request.recipe
        };
        let plan = preview_plan(&request.recipe, source, work.size(), request.area);
        let (w, h) = plan.size;
        let row_len = w as usize * 4;
        let fresh = !matches!(&cached, Some((g, a, p, _)) if *g == geometry && *a == request.area && *p == plan);
        if fresh {
            let mut base = vec![0u8; row_len * h as usize];
            banded(&mut base, row_len, h, |rows, chunk| {
                render_rows(
                    &work,
                    source,
                    &geometry,
                    plan.region,
                    plan.size,
                    rows,
                    chunk,
                )
            });
            cached = Some((geometry, request.area, plan, base));
        }
        let Some((_, _, _, base)) = cached.as_ref() else {
            continue;
        };
        let base_hist = luma_histogram(base);
        let adjust = request.recipe.adjust;
        let mut out = base.clone();
        if !adjust.is_identity() {
            banded(&mut out, row_len, h, |_, chunk| adjust.apply_tones(chunk));
            if adjust.sharpness != 0.0
                && let Some(toned) = RgbaImage::new(w, h, out.clone())
            {
                banded(&mut out, row_len, h, |rows, chunk| {
                    sharpen_rows(&toned, adjust.sharpness, rows, chunk)
                });
            }
        }
        let histogram = histogram_image(&luma_histogram(&out));
        tracing::debug!(
            "photo editor: preview {w}x{h} in {:.1} ms{}",
            started.elapsed().as_secs_f64() * 1000.0,
            if fresh { "" } else { " (geometry kept)" }
        );
        let pixels = SharedPixelBuffer::clone_from_slice(&out, w, h);
        worker.state.locked().result = Some(Rendered {
            rev: request.rev,
            pixels,
            histogram,
            base_hist,
        });
        tell();
    }
}

/// The upright size of the full picture: the stored size, turned when the orientation does,
/// checked against the shape of the decoded copy (a HEIC is stored upright already).
fn upright_size(
    stored: (u32, u32),
    orientation: vuna_image::Orientation,
    decoded: (u32, u32),
) -> (u32, u32) {
    let turned = orientation.display_size(stored.0, stored.1);
    let shape = |s: (u32, u32)| f64::from(s.0.max(1)) / f64::from(s.1.max(1));
    let want = shape(decoded);
    let candidates = [turned, (turned.1, turned.0)];
    candidates
        .into_iter()
        .min_by(|a, b| {
            (shape(*a) - want)
                .abs()
                .total_cmp(&(shape(*b) - want).abs())
        })
        .unwrap_or(turned)
}

impl App {
    /// The editor is open over the viewer in front.
    pub fn photo_editing(&self) -> bool {
        self.photo_edit
            .inner
            .editor
            .as_ref()
            .is_some_and(|e| self.editor_owner() == Some(e.owner))
    }

    fn photo_editor(&mut self) -> Option<&mut Editor> {
        let owner = self.editor_owner()?;
        self.photo_edit
            .inner
            .editor
            .as_mut()
            .filter(|e| e.owner == owner)
    }

    /// The button, the menu row and the key: opens the editor on the photo on screen.
    pub fn photo_edit_open(&mut self) {
        if !photo_edit_available() || self.photo_editing() {
            return;
        }
        // An edit with changes over another viewer is not thrown away for this one.
        if self
            .photo_edit
            .inner
            .editor
            .as_ref()
            .is_some_and(|e| e.modified() || e.save.is_some())
        {
            let text = self.ui().global::<PhotoEditState>().get_busy_note();
            self.note_error(text);
            return;
        }
        let Some(owner) = self.editor_owner() else {
            return;
        };
        let Some((path, size)) = self.editable_photo() else {
            return;
        };
        let Some(session) = crate::edit_entry::begin(Feature::ImageCrop, size.0, size.1) else {
            return;
        };
        if self.slideshow_on() {
            self.slideshow_stop();
        }
        let source_format = vuna_image::detect_path(&path).ok();
        let format = source_format
            .map(OutputFormat::for_source)
            .unwrap_or(OutputFormat::Jpeg);
        let becomes_jpeg = format == OutputFormat::Jpeg
            && !matches!(source_format, Some(vuna_image::Format::Jpeg));
        let can_replace = super::edit_available(Feature::ImageReplaceOriginal)
            && vuna_edit::can_replace(&path, format)
            && !crate::volumes::is_removable_path(&path);
        let worker = Arc::new(Worker {
            state: Mutex::new(WorkState::default()),
            wake: Condvar::new(),
        });
        let started = {
            let (worker, path, ui) = (worker.clone(), path.clone(), self.ui.clone());
            crate::spawn::named("vuna-photo-edit", move || run_worker(worker, path, ui))
        };
        if !started {
            tracing::warn!("photo editor thread not started");
            return;
        }
        tracing::info!("photo editor: {}", path.display());
        self.photo_edit.inner.editor = Some(Editor {
            owner,
            out_name: next_copy_name(&path, format),
            path,
            format,
            becomes_jpeg,
            can_replace,
            session,
            tool: Tool::Crop,
            live: Live::default(),
            portrait: size.1 > size.0,
            custom: false,
            worker,
            loaded: false,
            asked: 0,
            shown: 0,
            base_hist: None,
            confirm_discard: false,
            confirm_replace: false,
            save: None,
            error: (0, String::new()),
        });
        let ui = self.ui();
        let st = ui.global::<PhotoEditState>();
        st.set_has_preview(false);
        st.set_preview(Image::default());
        st.set_original(Image::default());
        st.set_compare(false);
        st.set_save_menu_open(false);
        self.photo_edit_present();
    }

    /// Leaves the editor without saving.
    fn photo_edit_close(&mut self) {
        self.photo_edit.inner.editor = None;
        let ui = self.ui();
        let st = ui.global::<PhotoEditState>();
        st.set_open(false);
        st.set_preview(Image::default());
        st.set_original(Image::default());
        st.set_has_preview(false);
        self.poke();
    }

    /// Esc: the question first, then the menu, then leaving (asked first when there are changes).
    /// Returns whether the editor took the key.
    pub fn photo_edit_escape(&mut self) -> bool {
        let ui = self.ui();
        let Some(e) = self.photo_editor() else {
            return false;
        };
        let st = ui.global::<PhotoEditState>();
        if e.confirm_replace {
            e.confirm_replace = false;
        } else if e.confirm_discard {
            e.confirm_discard = false;
        } else if st.get_save_menu_open() {
            st.set_save_menu_open(false);
        } else if e.save.is_some() {
            // Saving: nothing to leave until it is done.
        } else if e.error.0 != 0 {
            e.error = (0, String::new());
        } else if e.modified() {
            e.confirm_discard = true;
        } else {
            self.photo_edit_close();
            return true;
        }
        self.photo_edit_present();
        true
    }

    /// Enter: the crop is taken, and the result shows with the light and colour tools. Over a
    /// question it answers the safe way (keep editing, do not replace): Enter alone never throws
    /// an edit away or sends a photo to the trash.
    pub fn photo_edit_enter(&mut self) {
        let ui = self.ui();
        let Some(e) = self.photo_editor() else { return };
        if e.confirm_discard || e.confirm_replace {
            e.confirm_discard = false;
            e.confirm_replace = false;
            self.photo_edit_present();
            return;
        }
        if e.tool == Tool::Crop && ui.global::<crate::Features>().get_photo_adjust() {
            e.tool = Tool::Adjust;
            e.ask();
            self.photo_edit_present();
        }
    }

    /// Undo and redo, from the keys and the bar.
    pub fn photo_edit_history(&mut self, redo: bool) {
        let Some(e) = self.photo_editor() else { return };
        if e.save.is_some() {
            return;
        }
        e.live = Live::default();
        let moved = if redo {
            e.session.stack.redo()
        } else {
            e.session.stack.undo()
        };
        if moved {
            e.ask();
            self.photo_edit_present();
        }
    }

    /// The \ key: the original shows while it is held (Slint lets go on release).
    pub fn photo_edit_compare(&mut self) {
        if self.photo_editing() {
            self.ui().global::<PhotoEditState>().set_compare(true);
        }
    }

    /// In `sync`: an editor whose viewer closed goes, and the window shows the editor only over
    /// its own viewer.
    pub fn photo_edit_sync(&mut self) {
        let Some(owner) = self.photo_edit.inner.editor.as_ref().map(|e| e.owner) else {
            return;
        };
        if !self.viewer_alive(owner) {
            tracing::info!("photo editor: its viewer closed");
            self.photo_edit_close();
            return;
        }
        let open = self.photo_editing();
        let ui = self.ui();
        let st = ui.global::<PhotoEditState>();
        if st.get_open() != open {
            st.set_open(open);
        }
    }

    /// A worker has news: the working copy, a preview, or a save that ended.
    fn photo_edit_poll(&mut self) {
        let Some(e) = self.photo_edit.inner.editor.as_mut() else {
            return;
        };
        let ui = self.ui.upgrade();
        let (failed, fresh, original, rendered) = {
            let mut st = e.worker.state.locked();
            let fresh = !e.loaded && st.work.is_some();
            if fresh {
                e.session.source_width = st.source.0;
                e.session.source_height = st.source.1;
            }
            (st.failed, fresh, st.original.take(), st.result.take())
        };
        if fresh {
            e.loaded = true;
            e.ask();
        }
        if let (Some(ui), Some(original)) = (ui.as_ref(), original) {
            let st = ui.global::<PhotoEditState>();
            st.set_original_aspect(original.width() as f32 / original.height().max(1) as f32);
            st.set_original(Image::from_rgba8(original));
        }
        if failed {
            e.loaded = false;
        }
        if let (Some(ui), Some(r)) = (ui.as_ref(), rendered) {
            // An older preview than one on screen is never shown.
            if r.rev > e.shown {
                e.shown = r.rev;
                e.base_hist = Some(r.base_hist);
                let st = ui.global::<PhotoEditState>();
                st.set_preview_aspect(r.pixels.width() as f32 / r.pixels.height().max(1) as f32);
                st.set_preview(Image::from_rgba8(r.pixels));
                st.set_histogram(Image::from_rgba8(r.histogram));
                st.set_has_preview(true);
            }
        }
        let finished = e.save.as_ref().and_then(|s| s.locked().take());
        if let Some(done) = finished {
            e.save = None;
            match done {
                Saved::Copy(path) => {
                    let text = ui
                        .as_ref()
                        .map(|ui| ui.global::<PhotoEditState>().get_saved_note())
                        .unwrap_or_default();
                    self.photo_edit_close();
                    self.photo_adopt(&path);
                    self.note(text);
                    return;
                }
                Saved::Replaced => {
                    let text = ui
                        .as_ref()
                        .map(|ui| ui.global::<PhotoEditState>().get_replaced_note())
                        .unwrap_or_default();
                    self.photo_edit_close();
                    self.photo_reload();
                    self.note(text);
                    return;
                }
                Saved::Failed(code, name) => {
                    e.error = (code, name);
                    e.out_name = next_copy_name(&e.path, e.format);
                }
            }
        }
        self.photo_edit_present();
    }

    /// Writes the editor's state into the window.
    fn photo_edit_present(&mut self) {
        let open = self.photo_editing();
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PhotoEditState>();
        st.set_open(open);
        let Some(e) = self.photo_edit.inner.editor.as_ref() else {
            return;
        };
        let failed = e.worker.state.locked().failed;
        let recipe = e.recipe();
        let source = e.source();
        st.set_loading(!e.loaded && !failed);
        st.set_load_failed(failed);
        st.set_tool(match e.tool {
            Tool::Crop => 0,
            Tool::Adjust => 1,
        });
        // The frame, as fractions of the canvas the crop tool shows.
        let canvas = recipe.canvas_size(source);
        let f = e.frame();
        let (cw, ch) = (f64::from(canvas.0.max(1)), f64::from(canvas.1.max(1)));
        st.set_fx((f.x / cw) as f32);
        st.set_fy((f.y / ch) as f32);
        st.set_fw((f.w / cw) as f32);
        st.set_fh((f.h / ch) as f32);
        st.set_dragging(e.live.drag.is_some());
        let (chip, tall) = chip_of(recipe.aspect, e.custom);
        st.set_aspect(chip);
        st.set_portrait(tall.unwrap_or(e.portrait));
        st.set_angle(recipe.angle);
        let out = recipe.output_size(source);
        st.set_out_width(out.0 as i32);
        st.set_out_height(out.1 as i32);
        let values: Vec<f32> = Slider::ALL.iter().map(|&s| recipe.adjust.get(s)).collect();
        st.set_values(slint::ModelRc::from(values.as_slice()));
        st.set_auto_on(recipe.adjust.levels.is_some());
        st.set_can_undo(e.session.stack.can_undo());
        st.set_can_redo(e.session.stack.can_redo());
        st.set_modified(recipe != Recipe::default());
        st.set_out_name(e.out_name.as_str().into());
        st.set_becomes_jpeg(e.becomes_jpeg);
        st.set_can_replace(e.can_replace);
        st.set_saving(e.save.is_some());
        st.set_error(e.error.0);
        st.set_error_name(e.error.1.as_str().into());
        st.set_confirm_discard(e.confirm_discard);
        st.set_confirm_replace(e.confirm_replace);
    }

    fn photo_edit_change(&mut self, f: impl FnOnce(&mut Editor) -> bool) {
        let Some(e) = self.photo_editor() else { return };
        if !e.loaded || e.save.is_some() {
            return;
        }
        if f(e) {
            e.ask();
        }
        self.photo_edit_present();
    }

    fn photo_edit_frame_begin(&mut self) {
        self.photo_edit_change(|e| {
            let f = e.frame();
            e.live.drag = Some((f, f));
            false
        });
    }

    fn photo_edit_frame_drag(&mut self, handle: i32, nx: f32, ny: f32) {
        self.photo_edit_change(|e| {
            let (Some((start, _)), Some(handle)) = (e.live.drag, Handle::from_index(handle)) else {
                return false;
            };
            let recipe = Recipe::from_ops(e.session.stack.active(), e.source());
            let canvas = recipe.canvas_size(e.source());
            let ratio = lock_ratio(recipe.aspect, canvas);
            let min = (f64::from(canvas.0.min(canvas.1)) * 0.02).max(16.0);
            let d = (
                f64::from(nx) * f64::from(canvas.0),
                f64::from(ny) * f64::from(canvas.1),
            );
            let now = drag_frame(start, handle, d, ratio, canvas, recipe.angle, min);
            e.live.drag = Some((start, now));
            false
        });
    }

    fn photo_edit_frame_end(&mut self) {
        self.photo_edit_change(|e| {
            let Some((start, now)) = e.live.drag.take() else {
                return false;
            };
            if start == now {
                return false;
            }
            let recipe = Recipe::from_ops(e.session.stack.active(), e.source());
            let canvas = recipe.canvas_size(e.source());
            e.push(EditOp::Crop {
                rect: now.to_rect(canvas),
                aspect_lock: recipe.aspect,
            });
            // The canvas preview does not change with the crop: nothing to render.
            false
        });
    }

    /// A ratio chip: the largest frame of that ratio about the middle.
    fn photo_edit_aspect(&mut self, chip: i32) {
        self.photo_edit_change(|e| {
            let lock = match chip {
                0 => AspectLock::Free,
                1 => AspectLock::Original,
                2 => AspectLock::Ratio(1, 1),
                3..=6 => {
                    let (w, h) = CHIP_RATIOS[(chip - 3) as usize];
                    if e.portrait {
                        AspectLock::Ratio(h, w)
                    } else {
                        AspectLock::Ratio(w, h)
                    }
                }
                _ => {
                    // The custom chip waits for its numbers.
                    e.custom = true;
                    return false;
                }
            };
            e.custom = false;
            set_lock(e, lock);
            false
        });
    }

    fn photo_edit_custom(&mut self, w: &str, h: &str) {
        let (Ok(w), Ok(h)) = (w.trim().parse::<u32>(), h.trim().parse::<u32>()) else {
            return;
        };
        if w == 0 || h == 0 || w > 10_000 || h > 10_000 {
            return;
        }
        self.photo_edit_change(|e| {
            e.custom = true;
            set_lock(e, AspectLock::Ratio(w, h));
            false
        });
    }

    /// The tall and wide ratios trade places; a frame with a ratio turns with them.
    fn photo_edit_swap(&mut self) {
        self.photo_edit_change(|e| {
            let recipe = Recipe::from_ops(e.session.stack.active(), e.source());
            let (_, tall) = chip_of(recipe.aspect, e.custom);
            e.portrait = !tall.unwrap_or(e.portrait);
            if let AspectLock::Ratio(w, h) = recipe.aspect
                && w != h
            {
                set_lock(e, AspectLock::Ratio(h, w));
            }
            false
        });
    }

    fn photo_edit_angle(&mut self, v: f32, commit: bool) {
        self.photo_edit_change(|e| {
            if commit {
                let Some(a) = e.live.angle.take() else {
                    return false;
                };
                let current = Recipe::from_ops(e.session.stack.active(), e.source()).angle;
                if (a - current).abs() > 1e-3 {
                    e.push(EditOp::Straighten { degrees: a });
                }
                true
            } else {
                e.live.angle = Some(v);
                true
            }
        });
    }

    fn photo_edit_rotate(&mut self, turns: i32) {
        self.photo_edit_change(|e| {
            e.push(EditOp::Rotate {
                quarter_turns: turns as i8,
            });
            true
        });
    }

    fn photo_edit_flip(&mut self, horizontal: bool) {
        self.photo_edit_change(|e| {
            e.push(EditOp::Flip {
                horizontal,
                vertical: !horizontal,
            });
            true
        });
    }

    fn photo_edit_adjust(&mut self, slider: i32, v: Option<f32>) {
        let Some(slider) = Slider::from_index(slider) else {
            return;
        };
        self.photo_edit_change(|e| match v {
            Some(v) => {
                let base = e.live.adjust.unwrap_or(e.recipe().adjust);
                e.live.adjust = Some(base.with(slider, v));
                true
            }
            None => {
                let Some(a) = e.live.adjust.take() else {
                    return false;
                };
                if a != Recipe::from_ops(e.session.stack.active(), e.source()).adjust {
                    e.push(EditOp::Adjust(a));
                }
                true
            }
        });
    }

    /// 自動補正: levels from the tones of the picture as cropped, or off again.
    fn photo_edit_auto(&mut self) {
        self.photo_edit_change(|e| {
            let current = e.recipe().adjust;
            let levels = if current.levels.is_some() {
                None
            } else {
                match e.base_hist.as_ref().and_then(auto_levels) {
                    Some(l) => Some(l),
                    None => return false,
                }
            };
            e.push(EditOp::Adjust(Adjustments { levels, ..current }));
            true
        });
    }

    fn photo_edit_reset(&mut self, op: EditOp) {
        self.photo_edit_change(|e| {
            let before = e.recipe();
            let mut after = before;
            after.apply(&op, e.source());
            if after == before {
                return false;
            }
            e.push(op);
            true
        });
    }

    fn photo_edit_tool(&mut self, tool: i32) {
        self.photo_edit_change(|e| {
            let tool = if tool == 1 { Tool::Adjust } else { Tool::Crop };
            let changed = e.tool != tool;
            e.tool = tool;
            changed
        });
    }

    fn photo_edit_cancel(&mut self) {
        let Some(e) = self.photo_editor() else { return };
        if e.save.is_some() {
            return;
        }
        if e.modified() {
            e.confirm_discard = true;
            self.photo_edit_present();
        } else {
            self.photo_edit_close();
        }
    }

    fn photo_edit_discard(&mut self, discard: bool) {
        if discard {
            self.photo_edit_close();
        } else if let Some(e) = self.photo_editor() {
            e.confirm_discard = false;
            self.photo_edit_present();
        }
    }

    fn photo_edit_ask_replace(&mut self, ask: bool) {
        if let Some(e) = self.photo_editor()
            && e.can_replace
        {
            e.confirm_replace = ask;
            self.photo_edit_present();
        }
    }

    fn photo_edit_save(&mut self) {
        self.photo_edit_start_save(false);
    }

    fn photo_edit_replace(&mut self) {
        self.photo_edit_start_save(true);
    }

    /// Saves on a thread: the full picture decoded, the edit applied, written as a copy or in the
    /// original's place.
    fn photo_edit_start_save(&mut self, replace: bool) {
        let ui = self.ui.clone();
        let Some(e) = self.photo_editor() else { return };
        if e.save.is_some() || !e.loaded || !e.modified() {
            return;
        }
        if replace && !e.can_replace {
            return;
        }
        e.confirm_replace = false;
        e.error = (0, String::new());
        let slot = Arc::new(Mutex::new(None));
        let ops = e.session.stack.active().to_vec();
        let (path, format, done) = (e.path.clone(), e.format, slot.clone());
        let started = crate::spawn::named("vuna-photo-save", move || {
            // A panic in a decoder or an encoder is a failed save, not an editor stuck saving.
            let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                save_edit(&path, &ops, format, replace)
            }))
            .unwrap_or_else(|_| {
                tracing::warn!("photo editor: saving {} panicked", path.display());
                Saved::Failed(5, String::new())
            });
            *done.locked() = Some(saved);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.global::<PhotoEditState>().invoke_poll();
                }
            });
        });
        if started {
            e.save = Some(slot);
        }
        self.photo_edit_present();
    }
}

/// The ratio set as the lock, with the largest frame of it about the middle.
fn set_lock(e: &mut Editor, lock: AspectLock) {
    let recipe = Recipe::from_ops(e.session.stack.active(), e.source());
    let canvas = recipe.canvas_size(e.source());
    let frame = match lock_ratio(lock, canvas) {
        Some(r) => preset_frame(Some(r), canvas, recipe.angle),
        // Free keeps the frame as it is.
        None => RectF::from_rect(recipe.crop_rect(e.source())),
    };
    e.push(EditOp::Crop {
        rect: frame.to_rect(canvas),
        aspect_lock: lock,
    });
}

/// The name the next edited copy of `path` will take.
fn next_copy_name(path: &Path, format: OutputFormat) -> String {
    let dir = path.parent().unwrap_or(Path::new("."));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = format.extension_beside(path);
    (1..=9999)
        .map(|n| copy_file_name(&stem, EDITED, &ext, n))
        .find(|name| !dir.join(name).exists())
        .unwrap_or_else(|| copy_file_name(&stem, EDITED, &ext, 1))
}

/// The save itself, on its thread.
fn save_edit(path: &Path, ops: &[EditOp], format: OutputFormat, replace: bool) -> Saved {
    let _reading = crate::volumes::read_guard(path);
    let options = vuna_image::DecodeOptions {
        max_pixels: crate::viewer::load::MAX_PICTURE_PIXELS,
        ..vuna_image::DecodeOptions::default()
    };
    let decoded = match vuna_image::decode(path, &options) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("photo editor: read {}: {e}", path.display());
            return Saved::Failed(5, String::new());
        }
    };
    let full = RgbaImage::from_decoded_owned(decoded);
    tracing::debug!(
        "photo editor: {} steps on {}x{}: {ops:?}",
        ops.len(),
        full.width,
        full.height
    );
    let out = vuna_edit::apply_ops(full, ops);
    let options = SaveOptions::new(format);
    let result = if replace {
        vuna_edit::replace_original(path, out, &options, |p| {
            use vuna_library::Trasher;
            crate::dupes::TrashCan.send_to_trash(p)
        })
        .map(|_| Saved::Replaced)
    } else {
        vuna_edit::save_copy(path, &out, &options).map(Saved::Copy)
    };
    match result {
        Ok(saved) => {
            tracing::info!("photo editor: saved {}", path.display());
            saved
        }
        Err(e) => {
            tracing::warn!("photo editor: save {}: {e}", path.display());
            let (code, name) = match error_code(&e) {
                // "The copy could not be saved" is not what happened to a replacement.
                (1 | 2, _) if replace => (5, String::new()),
                other => other,
            };
            Saved::Failed(code, name)
        }
    }
}

/// Connects the editor's buttons, sliders and frame to the window's app.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<PhotoEditState>();
    let handle = |app: &Rc<RefCell<App>>, f: fn(&mut App)| {
        let app = app.clone();
        move || f(&mut app.borrow_mut())
    };
    st.on_open_editor(handle(app, App::photo_edit_open));
    st.on_poll(handle(app, App::photo_edit_poll));
    st.on_frame_begin(handle(app, App::photo_edit_frame_begin));
    st.on_frame_end(handle(app, App::photo_edit_frame_end));
    st.on_swap_aspect(handle(app, App::photo_edit_swap));
    st.on_angle_commit(handle(app, |a| a.photo_edit_angle(0.0, true)));
    st.on_auto_enhance(handle(app, App::photo_edit_auto));
    st.on_reset_geometry(handle(app, |a| a.photo_edit_reset(EditOp::ResetGeometry)));
    st.on_reset_adjust(handle(app, |a| {
        a.photo_edit_reset(EditOp::Adjust(Adjustments::default()))
    }));
    st.on_reset_all(handle(app, |a| a.photo_edit_reset(EditOp::Reset)));
    st.on_undo(handle(app, |a| a.photo_edit_history(false)));
    st.on_redo(handle(app, |a| a.photo_edit_history(true)));
    st.on_cancel(handle(app, App::photo_edit_cancel));
    st.on_discard(handle(app, |a| a.photo_edit_discard(true)));
    st.on_keep_editing(handle(app, |a| a.photo_edit_discard(false)));
    st.on_save_copy(handle(app, App::photo_edit_save));
    st.on_ask_replace(handle(app, |a| a.photo_edit_ask_replace(true)));
    st.on_cancel_replace(handle(app, |a| a.photo_edit_ask_replace(false)));
    st.on_replace(handle(app, App::photo_edit_replace));
    st.on_dismiss_error(handle(app, |a| {
        if let Some(e) = a.photo_editor() {
            e.error = (0, String::new());
        }
        a.photo_edit_present();
    }));
    st.on_open_export(handle(app, App::photo_edit_export));
    let a = app.clone();
    st.on_set_tool(move |t| a.borrow_mut().photo_edit_tool(t));
    let a = app.clone();
    st.on_frame_drag(move |h, x, y| a.borrow_mut().photo_edit_frame_drag(h, x, y));
    let a = app.clone();
    st.on_set_aspect(move |c| a.borrow_mut().photo_edit_aspect(c));
    let a = app.clone();
    st.on_custom_aspect(move |w, h| a.borrow_mut().photo_edit_custom(&w, &h));
    let a = app.clone();
    st.on_angle_live(move |v| a.borrow_mut().photo_edit_angle(v, false));
    let a = app.clone();
    st.on_rotate(move |t| a.borrow_mut().photo_edit_rotate(t));
    let a = app.clone();
    st.on_flip(move |h| a.borrow_mut().photo_edit_flip(h));
    let a = app.clone();
    st.on_adjust_live(move |i, v| a.borrow_mut().photo_edit_adjust(i, Some(v)));
    let a = app.clone();
    st.on_adjust_commit(move |i| a.borrow_mut().photo_edit_adjust(i, None));
}

impl App {
    /// The save menu's "with a size and format": the export sheet for the edited picture.
    fn photo_edit_export(&mut self) {
        let Some(e) = self.photo_editor() else { return };
        let (path, ops) = (e.path.clone(), e.session.stack.active().to_vec());
        self.photo_export_open(vec![path], ops);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_follow_the_lock() {
        assert_eq!(chip_of(AspectLock::Free, false), (0, None));
        assert_eq!(chip_of(AspectLock::Original, false), (1, None));
        assert_eq!(chip_of(AspectLock::Ratio(1, 1), false), (2, None));
        assert_eq!(chip_of(AspectLock::Ratio(4, 3), false), (3, Some(false)));
        assert_eq!(chip_of(AspectLock::Ratio(9, 16), false), (5, Some(true)));
        assert_eq!(chip_of(AspectLock::Ratio(4, 5), false), (6, Some(true)));
        assert_eq!(chip_of(AspectLock::Ratio(7, 3), false), (7, None));
        // A custom ratio that happens to be a preset stays on the custom chip.
        assert_eq!(chip_of(AspectLock::Ratio(4, 3), true), (7, None));
        // Picked before any numbers are typed, over a free frame.
        assert_eq!(chip_of(AspectLock::Free, true), (7, None));
    }

    #[test]
    fn the_upright_size_follows_the_decoded_shape() {
        use vuna_image::Orientation;
        assert_eq!(
            upright_size((4000, 3000), Orientation::Rotate90, (1536, 2048)),
            (3000, 4000)
        );
        assert_eq!(
            upright_size((4000, 3000), Orientation::Normal, (2048, 1536)),
            (4000, 3000)
        );
        // Stored upright already (a HEIC) though the orientation says turn.
        assert_eq!(
            upright_size((3000, 4000), Orientation::Rotate90, (1536, 2048)),
            (3000, 4000)
        );
    }

    #[test]
    fn save_errors_say_what_happened() {
        let io = |k| vuna_edit::Error::Io(std::io::Error::from(k));
        assert_eq!(error_code(&io(std::io::ErrorKind::PermissionDenied)).0, 1);
        assert_eq!(error_code(&io(std::io::ErrorKind::StorageFull)).0, 2);
        assert_eq!(error_code(&vuna_edit::Error::Trash("no".into())).0, 3);
        let stranded = vuna_edit::Error::Stranded {
            kept: PathBuf::from("/x/a edited.jpg"),
            error: std::io::Error::from(std::io::ErrorKind::AlreadyExists),
        };
        assert_eq!(error_code(&stranded), (4, "a edited.jpg".to_owned()));
        assert_eq!(error_code(&vuna_edit::Error::Encode("x".into())).0, 5);
    }

    #[test]
    fn the_next_copy_name_skips_taken_ones() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("trip.heic");
        assert_eq!(
            next_copy_name(&photo, OutputFormat::Jpeg),
            "trip edited.jpg"
        );
        std::fs::write(dir.path().join("trip edited.jpg"), b"x").unwrap();
        assert_eq!(
            next_copy_name(&photo, OutputFormat::Jpeg),
            "trip edited (2).jpg"
        );
    }

    #[test]
    fn the_histogram_mask_is_square_root_scaled() {
        let mut hist = [0u32; 256];
        hist[10] = 100;
        hist[20] = 25;
        let img = histogram_image(&hist);
        let col = |x: usize| {
            img.as_slice()
                .iter()
                .skip(x)
                .step_by(256)
                .filter(|p| p.a == 255)
                .count()
        };
        assert_eq!(col(10), 48);
        assert_eq!(col(20), 24);
        assert_eq!(col(0), 0);
    }
}
