//! The sheet that saves a photo at another size or in another format (サイズを変更して保存).
//!
//! It opens for one photo from the viewer's and a tile's menu (no edit), from the editor's save
//! menu (with the edit), and for the photos picked on a page (each at the same long edge or
//! percentage). The size arithmetic is `vuna_edit::resize`; a small copy of the photo, decoded once
//! on a thread, gives the estimate of the file size. Saving runs on a thread and writes new files
//! only, named `name resized.ext`.

use crate::app::App;
use crate::sync::MutexExt;
use crate::{AppWindow, PhotoExportState};
use slint::{ComponentHandle, ModelRc};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vuna_edit::resize::{
    LONG_EDGES, PERCENTS, ResizeSpec, estimate_bytes, other_side, resized, target_size,
};
use vuna_edit::{
    EditOp, MetadataPolicy, OutputFormat, PreviewArea, RESIZED, Recipe, RgbaImage, SaveOptions,
    render_preview,
};

/// The longest side of the copy the estimate is made from.
const SAMPLE_EDGE: u32 = 640;

#[derive(Default)]
pub(crate) struct Slot {
    sheet: Option<Sheet>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Size {
    AsItIs,
    Edge(u32),
    Percent(u32),
    Exact,
}

struct Sheet {
    paths: Vec<PathBuf>,
    ops: Vec<EditOp>,
    /// The size of the picture saved from (edited, upright), known for one photo.
    source: Option<(u32, u32)>,
    size: Size,
    exact: (u32, u32),
    lock: bool,
    /// `None`: each photo in its own format (offered for several photos).
    format: Option<OutputFormat>,
    quality: u8,
    strip_gps: bool,
    strip_all: bool,
    from_heic: bool,
    /// The small edited copy for the estimate, and the estimate for the current choice.
    sample: Arc<Mutex<Option<RgbaImage>>>,
    estimate: Arc<Mutex<(u64, Option<u64>)>>,
    asked: u64,
    job: Option<Arc<Mutex<Progress>>>,
    result: Option<Result<Vec<PathBuf>, i32>>,
}

#[derive(Default)]
struct Progress {
    done: usize,
    saved: Vec<PathBuf>,
    error: Option<i32>,
    finished: bool,
}

impl Sheet {
    fn spec(&self) -> ResizeSpec {
        match self.size {
            Size::AsItIs => ResizeSpec::Percent(100),
            Size::Edge(e) => ResizeSpec::LongEdge(e),
            Size::Percent(p) => ResizeSpec::Percent(p),
            Size::Exact => ResizeSpec::Exact {
                width: self.exact.0,
                height: self.exact.1,
            },
        }
    }

    fn settings(&self) -> Settings {
        Settings {
            format: self.format,
            quality: self.quality,
            strip_gps: self.strip_gps,
            strip_all: self.strip_all,
        }
    }

    fn target(&self) -> Option<(u32, u32)> {
        self.source.map(|s| target_size(self.spec(), s))
    }
}

/// The choices of the file, apart from the size.
#[derive(Clone, Copy)]
struct Settings {
    format: Option<OutputFormat>,
    quality: u8,
    strip_gps: bool,
    strip_all: bool,
}

impl Settings {
    /// How `path` is saved: the format chosen, or the photo's own.
    fn options_for(&self, path: &Path) -> SaveOptions {
        let format = self.format.unwrap_or_else(|| own_format(path));
        let mut o = SaveOptions::new(format);
        o.quality = self.quality;
        o.metadata = if self.strip_all {
            MetadataPolicy::Strip
        } else if self.strip_gps {
            MetadataPolicy::KeepExifWithoutGps
        } else {
            MetadataPolicy::KeepExif
        };
        o
    }
}

fn format_index(f: Option<OutputFormat>) -> i32 {
    match f {
        Some(OutputFormat::Jpeg) => 0,
        Some(OutputFormat::Png) => 1,
        Some(OutputFormat::WebP) => 2,
        None => 3,
    }
}

/// The format a copy of the photo at `path` keeps (JPEG for what cannot be written).
fn own_format(path: &Path) -> OutputFormat {
    vuna_image::detect_path(path)
        .ok()
        .map(OutputFormat::for_source)
        .unwrap_or(OutputFormat::Jpeg)
}

/// The edited picture's upright size, from the file's header.
fn edited_size(path: &Path, ops: &[EditOp]) -> Option<(u32, u32)> {
    let info = vuna_image::read_info(path).ok()?;
    let upright = info.orientation.display_size(info.width, info.height);
    (upright.0 > 0 && upright.1 > 0).then(|| Recipe::from_ops(ops, upright).output_size(upright))
}

/// The small edited copy the estimate is made from.
fn sample_of(path: &Path, ops: &[EditOp]) -> Option<RgbaImage> {
    let _reading = crate::volumes::read_guard(path);
    let options = vuna_image::DecodeOptions {
        max_size: Some((SAMPLE_EDGE, SAMPLE_EDGE)),
        prefer_scaled: true,
        max_pixels: crate::viewer::load::MAX_PICTURE_PIXELS,
        ..vuna_image::DecodeOptions::default()
    };
    let decoded = vuna_image::decode(path, &options).ok()?;
    let stored = (decoded.source_width, decoded.source_height);
    let turned = decoded.orientation.display_size(stored.0, stored.1);
    let work = RgbaImage::from_decoded_owned(decoded);
    // A HEIC comes upright with its stored size: whichever shape matches the copy.
    let source = if (turned.0 >= turned.1) == (work.width >= work.height) {
        turned
    } else {
        (turned.1, turned.0)
    };
    let recipe = Recipe::from_ops(ops, source);
    Some(render_preview(&work, source, &recipe, PreviewArea::Output))
}

/// One photo resized and saved as a copy.
fn save_one(
    path: &Path,
    ops: &[EditOp],
    spec: ResizeSpec,
    options: &SaveOptions,
) -> vuna_edit::Result<PathBuf> {
    let _reading = crate::volumes::read_guard(path);
    let decoded = vuna_image::decode(
        path,
        &vuna_image::DecodeOptions {
            max_pixels: crate::viewer::load::MAX_PICTURE_PIXELS,
            ..vuna_image::DecodeOptions::default()
        },
    )?;
    let full = RgbaImage::from_decoded_owned(decoded);
    let edited = if ops.is_empty() {
        full
    } else {
        vuna_edit::apply_ops(full, ops)
    };
    let size = target_size(spec, edited.size());
    let out = resized(&edited, size)?;
    drop(edited);
    vuna_edit::save_copy_named(path, &out, options, RESIZED)
}

fn error_code(e: &vuna_edit::Error) -> i32 {
    use std::io::ErrorKind;
    match e {
        vuna_edit::Error::Io(io) => match io.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => 1,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => 2,
            _ => 3,
        },
        _ => 3,
    }
}

fn tell(ui: &slint::Weak<AppWindow>) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            ui.global::<PhotoExportState>().invoke_poll();
        }
    });
}

impl App {
    /// Opens the sheet for `paths` (one photo, or the ones picked on a page), saving the picture
    /// with `ops` applied (the editor's edit; none from the menus).
    pub(crate) fn photo_export_open(&mut self, paths: Vec<PathBuf>, ops: Vec<EditOp>) {
        if !super::photo_export_available() || paths.is_empty() {
            return;
        }
        let ops = if paths.len() == 1 { ops } else { Vec::new() };
        let source = (paths.len() == 1)
            .then(|| edited_size(&paths[0], &ops))
            .flatten();
        let detected = vuna_image::detect_path(&paths[0]).ok();
        // One photo keeps its format; several keep each their own.
        let format = (paths.len() == 1).then(|| own_format(&paths[0]));
        let from_heic = matches!(detected, Some(vuna_image::Format::Heic));
        let sample = Arc::new(Mutex::new(None));
        if paths.len() == 1 {
            let (path, ops, slot, ui) = (
                paths[0].clone(),
                ops.clone(),
                sample.clone(),
                self.ui.clone(),
            );
            crate::spawn::named("vuna-photo-sample", move || {
                *slot.locked() = sample_of(&path, &ops);
                tell(&ui);
            });
        }
        let exact = source.unwrap_or((1920, 1080));
        self.photo_edit.export.sheet = Some(Sheet {
            paths,
            ops,
            source,
            size: Size::Edge(1920),
            exact,
            lock: true,
            format,
            quality: vuna_edit::DEFAULT_QUALITY,
            strip_gps: true,
            strip_all: false,
            from_heic,
            sample,
            estimate: Arc::new(Mutex::new((0, None))),
            asked: 0,
            job: None,
            result: None,
        });
        // A long edge the photo already is within means nothing: the size as it is instead.
        if let Some(s) = self.photo_edit.export.sheet.as_mut()
            && let Some((w, h)) = s.source
            && w.max(h) <= 1920
        {
            s.size = Size::AsItIs;
        }
        let ui = self.ui();
        let st = ui.global::<PhotoExportState>();
        st.set_exact_width(exact.0.to_string().into());
        st.set_exact_height(exact.1.to_string().into());
        self.photo_export_present();
    }

    /// The menus' "resize and save" for photos on disk, with no edit.
    pub fn photo_export_paths(&mut self, paths: Vec<PathBuf>) {
        self.photo_export_open(paths, Vec::new());
    }

    /// The sheet is open: it keeps the keyboard.
    pub fn photo_export_showing(&self) -> bool {
        self.photo_edit.export.sheet.is_some()
    }

    /// Esc: closes the sheet unless it is saving. Returns whether there was one.
    pub fn photo_export_escape(&mut self) -> bool {
        let Some(s) = self.photo_edit.export.sheet.as_ref() else {
            return false;
        };
        if s.job.is_none() {
            self.photo_export_close();
        }
        true
    }

    fn photo_export_close(&mut self) {
        self.photo_edit.export.sheet = None;
        self.ui().global::<PhotoExportState>().set_open(false);
    }

    fn photo_export_change(&mut self, f: impl FnOnce(&mut Sheet)) {
        if let Some(s) = self.photo_edit.export.sheet.as_mut()
            && s.job.is_none()
        {
            f(s);
            s.result = None;
        }
        self.photo_export_present();
    }

    /// Works out the estimate for the current choice on a thread, when the sample is there.
    fn photo_export_estimate(&mut self) {
        let ui = self.ui.clone();
        let Some(s) = self.photo_edit.export.sheet.as_mut() else {
            return;
        };
        let Some(target) = s.target() else { return };
        s.asked += 1;
        let Some(first) = s.paths.first() else {
            return;
        };
        let (asked, settings, first, sample, estimate) = (
            s.asked,
            s.settings(),
            first.clone(),
            s.sample.clone(),
            s.estimate.clone(),
        );
        if sample.locked().is_none() {
            return;
        }
        crate::spawn::named("vuna-photo-estimate", move || {
            let options = settings.options_for(&first);
            let bytes = sample
                .locked()
                .as_ref()
                .and_then(|img| estimate_bytes(img, &options, target).ok());
            let mut e = estimate.locked();
            // A later choice's estimate is never overwritten by an earlier one.
            if asked >= e.0 {
                *e = (asked, bytes);
                drop(e);
                tell(&ui);
            }
        });
    }

    fn photo_export_present(&mut self) {
        let ui = self.ui();
        let st = ui.global::<PhotoExportState>();
        let Some(s) = self.photo_edit.export.sheet.as_ref() else {
            st.set_open(false);
            return;
        };
        st.set_open(true);
        st.set_count(s.paths.len() as i32);
        st.set_name(
            s.paths
                .first()
                .map(|p| crate::folder::file_name(p))
                .unwrap_or_default()
                .into(),
        );
        let (sw, sh) = s.source.unwrap_or((0, 0));
        st.set_source_width(sw as i32);
        st.set_source_height(sh as i32);
        // Only the long edges that make it smaller; all of them for several photos.
        let edges: Vec<i32> = LONG_EDGES
            .iter()
            .filter(|&&e| s.source.is_none_or(|(w, h)| e < w.max(h)))
            .map(|&e| e as i32)
            .collect();
        let percents: Vec<i32> = PERCENTS.iter().map(|&p| p as i32).collect();
        st.set_edges(ModelRc::from(edges.as_slice()));
        st.set_percents(ModelRc::from(percents.as_slice()));
        st.set_size_choice(match s.size {
            Size::AsItIs => -1,
            Size::Edge(e) => edges
                .iter()
                .position(|&x| x == e as i32)
                .map_or(-1, |i| i as i32),
            Size::Percent(p) => PERCENTS
                .iter()
                .position(|&x| x == p)
                .map_or(-1, |i| 100 + i as i32),
            Size::Exact => 200,
        });
        st.set_lock(s.lock);
        let target = s.target().unwrap_or((0, 0));
        st.set_out_width(target.0 as i32);
        st.set_out_height(target.1 as i32);
        st.set_enlarging(s.source.is_some_and(|(w, h)| target.0 > w || target.1 > h));
        let estimate = s.estimate.locked().1;
        st.set_estimate_mb(estimate.map_or(0.0, |b| b as f32 / (1024.0 * 1024.0)));
        st.set_format(format_index(s.format));
        st.set_quality(i32::from(s.quality));
        st.set_strip_gps(s.strip_gps);
        st.set_strip_all(s.strip_all);
        st.set_from_heic(s.from_heic);
        let (job, done) = match (&s.job, &s.result) {
            (Some(p), _) => (1, p.locked().done),
            (None, Some(Ok(saved))) => (2, saved.len()),
            (None, Some(Err(code))) => {
                st.set_error(*code);
                (3, 0)
            }
            (None, None) => (0, 0),
        };
        st.set_job(job);
        st.set_done(done as i32);
        if let Some(Ok(saved)) = &s.result {
            st.set_result_name(
                saved
                    .first()
                    .map(|p| crate::folder::file_name(p))
                    .unwrap_or_default()
                    .into(),
            );
        }
    }

    fn photo_export_pick(&mut self, choice: i32) {
        self.photo_export_change(|s| {
            s.size = match choice {
                -1 => Size::AsItIs,
                200 => Size::Exact,
                100.. => PERCENTS
                    .get((choice - 100) as usize)
                    .map_or(Size::AsItIs, |&p| Size::Percent(p)),
                i => {
                    let edges: Vec<u32> = LONG_EDGES
                        .iter()
                        .copied()
                        .filter(|&e| s.source.is_none_or(|(w, h)| e < w.max(h)))
                        .collect();
                    edges
                        .get(i as usize)
                        .map_or(Size::AsItIs, |&e| Size::Edge(e))
                }
            };
        });
        self.photo_export_estimate();
    }

    /// A side of the exact size was typed; with the shape kept, the other side follows.
    fn photo_export_exact(&mut self, width_typed: bool) {
        let ui = self.ui();
        let st = ui.global::<PhotoExportState>();
        let parse = |t: slint::SharedString| t.trim().parse::<u32>().ok().filter(|&v| v > 0);
        let (w, h) = (parse(st.get_exact_width()), parse(st.get_exact_height()));
        let mut follow = None;
        self.photo_export_change(|s| {
            let source = s.source.unwrap_or(s.exact);
            match (width_typed, w, h) {
                (true, Some(w), _) => {
                    s.exact.0 = w.min(65_535);
                    if s.lock {
                        s.exact.1 = other_side(s.exact.0, source, true).min(65_535);
                        follow = Some((false, s.exact.1));
                    }
                }
                (false, _, Some(h)) => {
                    s.exact.1 = h.min(65_535);
                    if s.lock {
                        s.exact.0 = other_side(s.exact.1, source, false).min(65_535);
                        follow = Some((true, s.exact.0));
                    }
                }
                _ => {}
            }
        });
        match follow {
            Some((true, v)) => st.set_exact_width(v.to_string().into()),
            Some((false, v)) => st.set_exact_height(v.to_string().into()),
            None => {}
        }
        self.photo_export_estimate();
    }

    fn photo_export_set_format(&mut self, f: i32) {
        self.photo_export_change(|s| {
            s.format = match f {
                1 => Some(OutputFormat::Png),
                2 => Some(OutputFormat::WebP),
                3 if s.paths.len() > 1 => None,
                _ => Some(OutputFormat::Jpeg),
            };
        });
        self.photo_export_estimate();
    }

    fn photo_export_set_quality(&mut self, q: i32) {
        self.photo_export_change(|s| s.quality = q.clamp(50, 100) as u8);
        self.photo_export_estimate();
    }

    fn photo_export_save(&mut self) {
        let ui = self.ui.clone();
        let Some(s) = self.photo_edit.export.sheet.as_mut() else {
            return;
        };
        if s.job.is_some() {
            return;
        }
        let progress = Arc::new(Mutex::new(Progress::default()));
        // The formats are looked up on the thread: one file read per photo.
        let settings = s.settings();
        let (paths, ops, spec, shared) =
            (s.paths.clone(), s.ops.clone(), s.spec(), progress.clone());
        let started = crate::spawn::named("vuna-photo-resize", move || {
            for path in &paths {
                let options = settings.options_for(path);
                let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    save_one(path, &ops, spec, &options)
                }))
                .unwrap_or_else(|_| Err(vuna_edit::Error::Encode("panicked".into())));
                match saved {
                    Ok(saved) => {
                        tracing::info!("resized {} as {}", path.display(), saved.display());
                        let mut p = shared.locked();
                        p.saved.push(saved);
                        p.done += 1;
                    }
                    Err(e) => {
                        tracing::warn!("resize {}: {e}", path.display());
                        shared.locked().error = Some(error_code(&e));
                        break;
                    }
                }
                tell(&ui);
            }
            shared.locked().finished = true;
            tell(&ui);
        });
        if started {
            s.job = Some(progress);
            s.result = None;
        }
        self.photo_export_present();
    }

    fn photo_export_poll(&mut self) {
        if let Some(s) = self.photo_edit.export.sheet.as_mut()
            && let Some(job) = s.job.clone()
        {
            let mut p = job.locked();
            if p.finished {
                s.result = Some(match p.error {
                    Some(code) => Err(code),
                    None => Ok(std::mem::take(&mut p.saved)),
                });
                drop(p);
                s.job = None;
            }
        }
        // The sample arrived: the first estimate.
        let first = self
            .photo_edit
            .export
            .sheet
            .as_ref()
            .is_some_and(|s| s.asked == 0 && s.sample.locked().is_some());
        if first {
            self.photo_export_estimate();
        }
        self.photo_export_present();
    }

    fn photo_export_reveal(&mut self) {
        let first = self
            .photo_edit
            .export
            .sheet
            .as_ref()
            .and_then(|s| match &s.result {
                Some(Ok(saved)) => saved.first().cloned(),
                _ => None,
            });
        if let Some(p) = first {
            self.reveal(&p);
        }
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<PhotoExportState>();
    let handle = |app: &Rc<RefCell<App>>, f: fn(&mut App)| {
        let app = app.clone();
        move || f(&mut app.borrow_mut())
    };
    st.on_close(handle(app, App::photo_export_close));
    st.on_save(handle(app, App::photo_export_save));
    st.on_poll(handle(app, App::photo_export_poll));
    st.on_reveal(handle(app, App::photo_export_reveal));
    st.on_toggle_lock(handle(app, |a| a.photo_export_change(|s| s.lock = !s.lock)));
    st.on_toggle_gps(handle(app, |a| {
        a.photo_export_change(|s| s.strip_gps = !s.strip_gps)
    }));
    st.on_toggle_all(handle(app, |a| {
        a.photo_export_change(|s| s.strip_all = !s.strip_all)
    }));
    let a = app.clone();
    st.on_pick_size(move |c| a.borrow_mut().photo_export_pick(c));
    let a = app.clone();
    st.on_exact_edited(move |w| a.borrow_mut().photo_export_exact(w));
    let a = app.clone();
    st.on_set_format(move |f| a.borrow_mut().photo_export_set_format(f));
    let a = app.clone();
    st.on_set_quality(move |q| a.borrow_mut().photo_export_set_quality(q));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_of_a_turned_and_cropped_photo_comes_from_its_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.png");
        let img = image::RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        img.save(&path).unwrap();
        assert_eq!(edited_size(&path, &[]), Some((40, 30)));
        let ops = [EditOp::Rotate { quarter_turns: 1 }];
        assert_eq!(edited_size(&path, &ops), Some((30, 40)));
        assert_eq!(edited_size(&dir.path().join("none.png"), &[]), None);
    }

    #[test]
    fn a_photo_is_saved_smaller_as_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.png");
        let img = image::RgbaImage::from_pixel(400, 300, image::Rgba([9, 99, 199, 255]));
        img.save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let saved = save_one(
            &path,
            &[],
            ResizeSpec::LongEdge(100),
            &SaveOptions::new(OutputFormat::Png),
        )
        .unwrap();
        assert_eq!(saved.file_name().unwrap(), "p resized.png");
        let back = vuna_image::decode(&saved, &vuna_image::DecodeOptions::default()).unwrap();
        assert_eq!((back.width, back.height), (100, 75));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // The sample for the estimate is the same picture, small.
        let sample = sample_of(&path, &[]).unwrap();
        assert_eq!(sample.size(), (400, 300));
    }
}
