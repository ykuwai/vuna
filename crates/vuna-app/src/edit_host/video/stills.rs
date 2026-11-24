//! Texts and pictures over the picture: a still shown for a stretch of the timeline, in the
//! overlays' lanes and rectangles (`vuna_videoedit::overlay`, [`Content::Text`] and
//! [`Content::Image`]).
//!
//! **A picture** is a file (a screenshot, a logo, a photo): added by a file dialog or dropped
//! on the band, read like a video over the picture (its size), shown for five seconds from the
//! playhead, its own transparency kept.
//!
//! **A text** keeps its words and how they look (`TextSpec`) in the edit. The words are drawn
//! to a picture with a transparent background by `vuna-text` (each time they or the size of
//! the video's picture change, in [`Editor::ensure_texts`]), kept in the app's cache, and that
//! picture is the overlay's file: from there on a text is an image. The rectangle of a text is
//! the size of its picture: dragging a corner makes the letters bigger or smaller
//! ([`Editor::retarget_text`]) rather than stretching the picture.
//!
//! **Typing** is one undo step: the first letter takes a checkpoint, the letters go to the
//! edit without a step each, and leaving the field closes the step ([`Editor::end_typing`]).
//! The player's picture is made again only a moment after the last letter, so typing does not
//! restart its filters at every key.

use super::lanes::{Kind, Op, picture_of};
use super::overlays::last_overlay;
use super::settings::Settings;
use super::{App, Editor};
use crate::{AppWindow, OverlayState, StillState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use vuna_text as text_pic;
use vuna_videoedit::lane;
use vuna_videoedit::mask::Rect;
use vuna_videoedit::overlay::{
    self, Align, Content, Outline, OverlayClip, OverlayMedia, Plate, Preset, Shadow, TextSpec,
};

/// How long the player's picture waits after the last letter typed.
pub(super) const QUIET: Duration = Duration::from_millis(350);
/// How long a new picture or text lasts, seconds.
const NEW_LEN: f64 = 5.0;
/// The most families the font list shows at once.
const MOST_FONTS: usize = 600;

/// The colours the panel offers, as the window's `StillState.palette` has them.
const PALETTE: [[u8; 3]; 10] = [
    [0xff, 0xff, 0xff],
    [0x00, 0x00, 0x00],
    [0xff, 0xe6, 0x00],
    [0xe5, 0x32, 0x2d],
    [0xf5, 0x82, 0x20],
    [0x3c, 0xb4, 0x4b],
    [0x00, 0xb7, 0xeb],
    [0x2d, 0x6c, 0xdf],
    [0xd6, 0x3a, 0xa0],
    [0x80, 0x80, 0x80],
];

/// The font families of the system, found once on a worker.
fn families() -> &'static Mutex<Option<Vec<String>>> {
    static FAMILIES: OnceLock<Mutex<Option<Vec<String>>>> = OnceLock::new();
    FAMILIES.get_or_init(|| Mutex::new(None))
}

/// The texts' pictures are kept in the app's cache.
fn pictures_dir() -> PathBuf {
    super::profile()
        .map(|p| p.cache.join("text"))
        .unwrap_or_else(|| std::env::temp_dir().join("vuna-text"))
}

/// Finds the system's fonts on a worker (once), and removes the pictures of texts that earlier
/// runs left in the cache (a week old and more), so the first text drawn does not wait for the
/// fonts.
fn warm_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if cfg!(test) {
            return;
        }
        crate::spawn::named("vuna-fonts-warm", || {
            text_pic::remove_old(&pictures_dir(), &[], Duration::from_secs(7 * 24 * 3600));
            text_pic::warm_up();
        });
    });
}

/// The interface's language, which decides the font of a text of Han characters alone.
fn ui_locale() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    crate::language::system_locales().into_iter().next()
}

/// What an editor keeps of its texts and pictures.
#[derive(Default)]
pub(super) struct Stills {
    /// What each text's picture was drawn from: its look and the video's picture size.
    drawn: HashMap<u64, (TextSpec, (u32, u32), bool)>,
    /// A text is being typed: one undo step is open.
    pub(super) typing: bool,
    /// The player's picture waits until this moment (a text was typed).
    pub(super) quiet_until: Option<Instant>,
    /// The pictures of texts for the lanes' bars and the picture past the end.
    images: HashMap<PathBuf, Option<slint::Image>>,
    /// The families the font list was last made from (their number, the filter).
    listed: Option<(usize, String)>,
    /// The chosen text the panel last got, and its look, so an unchanged one is not pushed.
    pushed: Option<(u64, TextSpec)>,
}

/// A picture file as a Slint image, with its alpha (PNG only: what the texts are, and most
/// logos).
pub(super) fn png_image(path: &std::path::Path) -> Option<slint::Image> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (iw, ih) = (reader.info().width, reader.info().height);
    if iw == 0 || ih == 0 || u64::from(iw) * u64::from(ih) > 40_000_000 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 40_000_000 {
        return None;
    }
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..info.buffer_size()]
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..info.buffer_size()]
            .iter()
            .flat_map(|&g| [g, g, g, 255])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, w, h);
    Some(slint::Image::from_rgba8(pixels))
}

/// Whether `path` is a picture the editor can place (by its name).
pub(crate) fn is_picture_file(path: &std::path::Path) -> bool {
    crate::folder::MediaKind::of(path) == Some(crate::folder::MediaKind::Image)
}

fn palette_index(rgb: [u8; 3]) -> i32 {
    PALETTE
        .iter()
        .position(|p| *p == rgb)
        .map_or(-1, |i| i as i32)
}

fn color_of(i: i32) -> Option<[u8; 3]> {
    usize::try_from(i)
        .ok()
        .and_then(|i| PALETTE.get(i).copied())
}

fn hex_of(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// The size slider's position (0 to 1) for letters of this size (a fraction of the picture's
/// height): 1 % to 30 %.
fn size_position(size: f64) -> f32 {
    (((size * 100.0) - 1.0) / 29.0).clamp(0.0, 1.0) as f32
}

fn size_of_position(v: f32) -> f64 {
    (1.0 + 29.0 * f64::from(v).clamp(0.0, 1.0)) / 100.0
}

/// The outline slider: the line's width from 2 % to 25 % of the letters' size.
fn outline_position(width: f64) -> f32 {
    (((width - 0.02) / 0.23).clamp(0.0, 1.0)) as f32
}

fn outline_of_position(v: f32) -> f64 {
    0.02 + 0.23 * f64::from(v).clamp(0.0, 1.0)
}

/// Puts keyframe `k` at `r` (its time kept).
fn put(k: &mut vuna_videoedit::MaskKey, r: Rect) {
    (k.x, k.y, k.w, k.h) = (r.x, r.y, r.w, r.h);
}

/// What a text's panel looks like at first.
const OUTLINE: Outline = Outline {
    width: 0.09,
    rgba: [0, 0, 0, 255],
};
const SHADOW: Shadow = Shadow {
    dx: 0.04,
    dy: 0.05,
    blur: 0.08,
    rgba: [0, 0, 0, 160],
};
const PLATE: Plate = Plate {
    rgba: [20, 20, 24, 215],
    pad: 0.4,
    radius: 0.3,
};

impl Editor {
    /// The size of the video's picture as shown, pixels.
    fn frame_px(&self) -> Option<(u32, u32)> {
        self.index
            .as_deref()
            .and_then(picture_of)
            .map(|(p, _)| p.display_size())
            .filter(|&(w, h)| w > 0 && h > 0)
    }

    /// Draws the texts whose picture is not drawn from what they are now (new, edited, the
    /// video's picture another size, a file gone), puts the picture's file and size in the edit
    /// (not an undo step: the picture is made from the words) and gives each text's rectangle
    /// the size of its picture, round the centre it had. `true` when anything changed.
    pub(super) fn ensure_texts(&mut self) -> bool {
        let Some(frame) = self.frame_px() else {
            return false;
        };
        let wanted: Vec<(u64, TextSpec)> = self
            .edl
            .overlays()
            .iter()
            .filter(|o| o.content == Content::Text)
            .filter_map(|o| {
                let spec = o.text.clone()?;
                // Drawn from this look and this picture size; one that could not be drawn is
                // not tried again until one of them changes.
                let fresh = self.stills.drawn.get(&o.id).is_some_and(|(s, f, ok)| {
                    *s == spec && *f == frame && (!*ok || o.file.is_file())
                }) || !spec.is_drawable() && o.file.as_os_str().is_empty();
                (!fresh).then_some((o.id, spec))
            })
            .collect();
        if wanted.is_empty() {
            return false;
        }
        warm_fonts();
        let ui = ui_locale();
        for (id, spec) in wanted {
            let made = text_pic::draw_to(&pictures_dir(), &spec, frame, ui.as_deref())
                .ok()
                .flatten();
            // The picture this text had is not kept (an undo draws it again when needed).
            let old = lane::get(self.edl.overlays(), id).map(|o| o.file.clone());
            let l = self.edl.untracked();
            if let Some(o) = lane::get_mut(&mut l.overlays, id) {
                match &made {
                    Some(d) => {
                        o.file = d.path.clone();
                        o.media = OverlayMedia {
                            width: d.width,
                            height: d.height,
                            ..OverlayMedia::default()
                        };
                        let (rw, rh) = (
                            f64::from(d.width) / f64::from(frame.0),
                            f64::from(d.height) / f64::from(frame.1),
                        );
                        // Its rectangle is its picture's size, the centre kept.
                        for k in &mut o.keyframes {
                            let r = k.rect();
                            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                            put(k, Rect::new(cx - rw / 2.0, cy - rh / 2.0, rw, rh).clamped());
                        }
                    }
                    None => {
                        o.file = PathBuf::new();
                        o.media = OverlayMedia::default();
                    }
                }
            }
            if let Some(old) = old.filter(|f| {
                f.starts_with(pictures_dir())
                    // A sidecar's own path may climb out of the folder with `..`.
                    && !f.components().any(|c| matches!(c, std::path::Component::ParentDir))
                    && Some(f) != made.as_ref().map(|d| &d.path)
                    && !self.edl.overlays().iter().any(|o| o.file == *f)
            }) {
                let _ = std::fs::remove_file(old);
            }
            self.stills.drawn.insert(id, (spec, frame, made.is_some()));
        }
        self.stills.drawn.retain(|id, _| {
            self.edl
                .overlays()
                .iter()
                .any(|o| o.id == *id && o.content == Content::Text)
        });
        self.version += 1;
        self.overlays.ui.touch();
        true
    }

    /// A new text at `at`: set up as the last one was (its look), with `words`, low in the
    /// picture, chosen.
    pub(super) fn add_text(&mut self, at: f64, words: &str) -> Option<u64> {
        let (_, aspect) = self.index.as_deref().and_then(picture_of)?;
        let mut spec = Settings::load()
            .text_last()
            .unwrap_or_else(|| TextSpec::subtitle(""));
        spec.text = words.to_string();
        let at = at.clamp(0.0, (self.edl.duration() - self.frame).max(0.0));
        let len = (self.edl.duration() - at).clamp(1.0, NEW_LEN);
        let clip = OverlayClip::text(spec, at, len, Rect::new(0.3, 0.8, 0.4, 0.1));
        let mut id = 0;
        self.edit_layers(Kind::Overlay, |l| {
            id = overlay::add(l, clip, false);
            true
        });
        self.choose(Kind::Overlay, Some(id));
        self.ensure_texts();
        // Low in the middle of the picture, as a subtitle is.
        if let Some(o) = lane::get_mut(&mut self.edl.untracked().overlays, id)
            && let Some(k) = o.keyframes.first_mut()
        {
            let r = k.rect();
            let y = (0.88 - r.h / 2.0).clamp(0.0, 1.0 - r.h);
            put(
                k,
                Rect::new((0.5 - r.w / 2.0).max(0.0), y, r.w, r.h).clamped(),
            );
        }
        let _ = aspect;
        Some(id)
    }

    /// A text's letters scaled by what its rectangle was dragged to: the size of the letters
    /// follows the rectangle (the larger change of its two sides), and the text is drawn again
    /// at that size. Returns whether it changed.
    pub(super) fn retarget_text(&mut self, id: u64, position: f64) -> bool {
        let Some(frame) = self.frame_px() else {
            return false;
        };
        let Some(o) = lane::get(self.edl.overlays(), id).filter(|o| o.content == Content::Text)
        else {
            return false;
        };
        let (ow, oh) = (f64::from(o.media.width), f64::from(o.media.height));
        if ow < 1.0 || oh < 1.0 {
            return false;
        }
        let r = o.rect_at(position);
        let (ws, hs) = (r.w * f64::from(frame.0) / ow, r.h * f64::from(frame.1) / oh);
        let s = if (ws - 1.0).abs() >= (hs - 1.0).abs() {
            ws
        } else {
            hs
        };
        let Some(spec) = o.text.clone() else {
            return false;
        };
        let size = (spec.size * s).clamp(overlay::MIN_SIZE, overlay::MAX_SIZE);
        let changed = (size - spec.size).abs() > spec.size * 0.01;
        if changed {
            let l = self.edl.untracked();
            if let Some(t) = lane::get_mut(&mut l.overlays, id).and_then(|o| o.text.as_mut()) {
                t.size = size;
            }
        }
        // Either way the rectangle goes back to its picture's size (the picture is drawn
        // again when the letters changed).
        if !changed && let Some(d) = self.stills.drawn.get_mut(&id) {
            d.0.size = -1.0;
        }
        self.ensure_texts();
        true
    }

    /// The typing so far is one undo step.
    pub(super) fn end_typing(&mut self) {
        if !std::mem::take(&mut self.stills.typing) {
            return;
        }
        if self.edl.drop_checkpoint_if_unchanged() {
            self.version += 1;
        } else {
            self.changed();
        }
        self.pushed.forget();
        self.overlays.ui.touch();
    }

    /// The chosen text, if one is chosen.
    pub(super) fn chosen_text(&self) -> Option<(u64, &TextSpec)> {
        let id = self.chosen(Kind::Overlay)?;
        let o = lane::get(self.edl.overlays(), id)?;
        o.text
            .as_ref()
            .map(|t| (id, t))
            .filter(|_| o.content == Content::Text)
    }
}

impl App {
    /// The band's "add a text": at the playhead, its words chosen in the panel to be typed over.
    pub(super) fn video_edit_add_text(&mut self) {
        let position = self.state().position;
        let ui = self.ui();
        let words = ui.global::<StillState>().get_default_text().to_string();
        let Some(e) = self.picture_editor() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        e.end_typing();
        if e.add_text(position, &words).is_some() {
            ui.global::<OverlayState>().set_menu_open(false);
            ui.global::<StillState>().set_focus_text(true);
        }
        self.video_edit_sync();
    }

    /// Changes the chosen text as one undo step (its words are typed through
    /// [`App::text_typed`]); the picture is drawn again and the look kept for the next text.
    pub(super) fn text_change(&mut self, f: impl FnOnce(&mut TextSpec) -> bool) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some((id, _)) = e.chosen_text() else {
            return;
        };
        e.end_typing();
        let mut now = None;
        e.edit_layers(Kind::Overlay, |l| {
            lane::get_mut(&mut l.overlays, id)
                .and_then(|o| o.text.as_mut())
                .is_some_and(|t| {
                    let changed = f(t);
                    t.normalise();
                    now = Some(t.clone());
                    changed
                })
        });
        e.ensure_texts();
        if let Some(t) = now
            && !cfg!(test)
        {
            Settings::change(|s| s.set_text_last(t));
        }
        self.video_edit_sync();
    }

    /// The chosen text's words as typed now: kept without an undo step each, drawn at once.
    fn text_typed(&mut self, words: &str) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some((id, _)) = e.chosen_text() else {
            return;
        };
        if !e.stills.typing {
            e.edl.checkpoint();
            e.stills.typing = true;
            e.preview.on = false;
        }
        let l = e.edl.untracked();
        if let Some(t) = lane::get_mut(&mut l.overlays, id).and_then(|o| o.text.as_mut()) {
            t.text = words.to_string();
            t.normalise();
        }
        e.stills.quiet_until = Some(Instant::now() + QUIET);
        e.version += 1;
        e.pushed.forget();
        e.ensure_texts();
        e.overlays.ui.touch();
        if let Some(weak) = e.wake.clone() {
            slint::Timer::single_shot(QUIET + Duration::from_millis(30), move || {
                crate::app::notify::tick(&weak)
            });
        }
        self.video_edit_sync();
    }

    fn text_done(&mut self) {
        if let Some(e) = self.picture_editor() {
            e.end_typing();
        }
        self.video_edit_sync();
    }

    /// A look from the panel's three: kept are the words, the font and the alignment.
    fn text_look(&mut self, which: i32) {
        self.text_change(move |t| {
            let mut look = match which {
                0 => TextSpec::title(""),
                1 => TextSpec::subtitle(""),
                _ => TextSpec::label(""),
            };
            look.text = std::mem::take(&mut t.text);
            look.family = std::mem::take(&mut t.family);
            if which == 2 {
                look.align = t.align;
            }
            let changed = look != *t;
            *t = look;
            changed
        });
    }

    /// The chosen text at the top, the middle or the bottom of the picture, centred.
    fn text_place(&mut self, where_: i32) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(id) = e.chosen(Kind::Overlay) else {
            return;
        };
        let Some(o) = lane::get(e.edl.overlays(), id) else {
            return;
        };
        let r = o.rect_at(position);
        let y = match where_ {
            0 => 0.06,
            1 => 0.5 - r.h / 2.0,
            _ => 0.94 - r.h,
        };
        let moved = Rect::new((0.5 - r.w / 2.0).max(0.0), y.max(0.0), r.w, r.h).clamped();
        self.lane_change(Kind::Overlay, id, Op::Moved(moved));
    }

    /// The font families, found on a worker the first time they are asked for.
    fn fonts_wanted(&mut self) {
        {
            let mut f = families().lock().unwrap_or_else(|e| e.into_inner());
            if f.is_some() {
                return;
            }
            // Marked as being looked for: an empty list, filled by the worker.
            *f = Some(Vec::new());
        }
        let weak = self.ui.clone();
        crate::spawn::named("vuna-fonts", move || {
            let names = text_pic::families();
            *families().lock().unwrap_or_else(|e| e.into_inner()) = Some(names);
            crate::app::notify::tick(&weak);
        });
    }
}

/// The chosen text's part of the window: its words and look to the panel, the families that
/// match the filter to the font list.
pub(super) fn push_text(e: &mut Editor, ui: &AppWindow) {
    let st = ui.global::<StillState>();
    // The font list: whenever the families or the filter changed.
    let all = families().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let filter = st.get_font_filter().to_string();
    if let Some(all) = all {
        let key = (all.len(), filter.clone());
        if e.stills.listed.as_ref() != Some(&key) {
            let f = filter.to_lowercase();
            let shown: Vec<SharedString> = all
                .iter()
                .filter(|n| f.is_empty() || n.to_lowercase().contains(&f))
                .take(MOST_FONTS)
                .map(|n| n.as_str().into())
                .collect();
            st.set_font_count(all.len() as i32);
            st.set_fonts(ModelRc::new(VecModel::from(shown)));
            e.stills.listed = Some(key);
        }
    }
    let Some((id, spec)) = e.chosen_text().map(|(id, t)| (id, t.clone())) else {
        e.stills.pushed = None;
        return;
    };
    if e.stills
        .pushed
        .as_ref()
        .is_some_and(|(i, s)| *i == id && *s == spec)
    {
        return;
    }
    if st.get_text() != spec.text.as_str() {
        st.set_text(spec.text.as_str().into());
    }
    st.set_family(spec.family.as_str().into());
    st.set_size(size_position(spec.size));
    let rgb = [spec.color[0], spec.color[1], spec.color[2]];
    st.set_color(slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]));
    st.set_hex(hex_of(rgb).into());
    st.set_color_index(palette_index(rgb));
    st.set_bold(spec.bold);
    st.set_italic(spec.italic);
    st.set_align(match spec.align {
        Align::Left => 0,
        Align::Center => 1,
        Align::Right => 2,
    });
    st.set_outline(spec.outline.is_some());
    st.set_outline_width(outline_position(
        spec.outline.map_or(OUTLINE.width, |o| o.width),
    ));
    st.set_outline_color(
        spec.outline
            .map_or(-1, |o| palette_index([o.rgba[0], o.rgba[1], o.rgba[2]])),
    );
    st.set_shadow(spec.shadow.is_some());
    st.set_plate(spec.plate.is_some());
    st.set_plate_color(
        spec.plate
            .map_or(-1, |p| palette_index([p.rgba[0], p.rgba[1], p.rgba[2]])),
    );
    st.set_plate_opacity(spec.plate.map_or(1.0, |p| f32::from(p.rgba[3]) / 255.0));
    e.stills.pushed = Some((id, spec));
}

/// The picture of text or image overlay `o` for its bar and for the picture past the end of
/// the video: the text's own picture, or the image decoded when it is a PNG.
pub(super) fn picture_for(e: &mut Editor, file: &std::path::Path) -> Option<slint::Image> {
    if let Some(known) = e.stills.images.get(file) {
        return known.clone();
    }
    let img = png_image(file);
    // A long edit with many texts keeps a few pictures only; one that could not be read is
    // looked at again next time (the file may not have been whole).
    if e.stills.images.len() > 64 {
        e.stills.images.clear();
    }
    if img.is_some() {
        e.stills.images.insert(file.to_path_buf(), img.clone());
    }
    img
}

/// A new picture (an image file read: its size) at `at`: set up as the last overlay was, shown
/// for [`NEW_LEN`] seconds.
pub(super) fn image_clip(
    file: PathBuf,
    media: OverlayMedia,
    at: f64,
    duration: f64,
    main_aspect: f64,
) -> OverlayClip {
    let last = last_overlay();
    let place = last
        .preset
        .and_then(Preset::from_code)
        .unwrap_or(Preset::BottomRight);
    let rect = overlay::preset_rect(place, main_aspect, media.aspect());
    let len = (duration - at).clamp(1.0, NEW_LEN);
    let mut clip = OverlayClip::image(file, media, at, len, rect);
    if let Some(fit) = last.fit {
        clip.fit = fit;
    }
    if let Some(r) = last.radius {
        clip.radius = r.clamp(0.0, 1.0) * overlay::MAX_RADIUS;
    }
    if let Some(o) = last.opacity {
        clip.opacity = o.clamp(0.0, 1.0);
    }
    clip.normalise();
    clip
}

/// Connects the texts' callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<StillState>();
    on!(app, st.on_text_edited, |a, t| a.text_typed(t.as_str()));
    on!(app, st.on_text_done, |a| a.text_done());
    on!(app, st.on_fonts_wanted, |a| a.fonts_wanted());
    on!(app, st.on_filter_fonts, |a, _| a.video_edit_sync());
    on!(app, st.on_set_family, |a, name| {
        let name = name.to_string();
        a.text_change(move |t| std::mem::replace(&mut t.family, name.clone()) != name)
    });
    on!(app, st.on_set_size, |a, v| {
        let size = size_of_position(v);
        a.text_change(move |t| {
            let changed = (t.size - size).abs() > 1e-6;
            t.size = size;
            changed
        })
    });
    on!(app, st.on_set_color, |a, i| {
        if let Some(rgb) = color_of(i) {
            a.text_change(move |t| {
                let new = [rgb[0], rgb[1], rgb[2], t.color[3]];
                std::mem::replace(&mut t.color, new) != new
            })
        }
    });
    on!(app, st.on_set_hex, |a, text| {
        if let Some(rgb) = super::masks::parse_colour(text.as_str()) {
            a.text_change(move |t| {
                let new = [rgb[0], rgb[1], rgb[2], t.color[3]];
                std::mem::replace(&mut t.color, new) != new
            })
        }
    });
    on!(app, st.on_set_bold, |a, on| a.text_change(move |t| {
        std::mem::replace(&mut t.bold, on) != on
    }));
    on!(app, st.on_set_italic, |a, on| a.text_change(move |t| {
        std::mem::replace(&mut t.italic, on) != on
    }));
    on!(app, st.on_set_align, |a, i| {
        let align = match i {
            0 => Align::Left,
            2 => Align::Right,
            _ => Align::Center,
        };
        a.text_change(move |t| std::mem::replace(&mut t.align, align) != align)
    });
    on!(app, st.on_set_outline, |a, on| a.text_change(move |t| {
        let was = t.outline.is_some();
        t.outline = on.then_some(t.outline.unwrap_or(OUTLINE));
        was != on
    }));
    on!(app, st.on_set_outline_width, |a, v| {
        let width = outline_of_position(v);
        a.text_change(move |t| match t.outline.as_mut() {
            Some(o) => std::mem::replace(&mut o.width, width) != width,
            None => false,
        })
    });
    on!(app, st.on_set_outline_color, |a, i| {
        if let Some(rgb) = color_of(i) {
            a.text_change(move |t| match t.outline.as_mut() {
                Some(o) => {
                    let new = [rgb[0], rgb[1], rgb[2], o.rgba[3]];
                    std::mem::replace(&mut o.rgba, new) != new
                }
                None => false,
            })
        }
    });
    on!(app, st.on_set_shadow, |a, on| a.text_change(move |t| {
        let was = t.shadow.is_some();
        t.shadow = on.then_some(t.shadow.unwrap_or(SHADOW));
        was != on
    }));
    on!(app, st.on_set_plate, |a, on| a.text_change(move |t| {
        let was = t.plate.is_some();
        t.plate = on.then_some(t.plate.unwrap_or(PLATE));
        was != on
    }));
    on!(app, st.on_set_plate_color, |a, i| {
        if let Some(rgb) = color_of(i) {
            a.text_change(move |t| match t.plate.as_mut() {
                Some(p) => {
                    let new = [rgb[0], rgb[1], rgb[2], p.rgba[3]];
                    std::mem::replace(&mut p.rgba, new) != new
                }
                None => false,
            })
        }
    });
    on!(app, st.on_set_plate_opacity, |a, v| {
        let alpha = (f64::from(v).clamp(0.0, 1.0) * 255.0).round() as u8;
        a.text_change(move |t| match t.plate.as_mut() {
            Some(p) => std::mem::replace(&mut p.rgba[3], alpha) != alpha,
            None => false,
        })
    });
    on!(app, st.on_apply_look, |a, which| a.text_look(which));
    on!(app, st.on_place, |a, where_| a.text_place(where_));
}

#[cfg(test)]
mod tests {
    use super::super::lanes;
    use super::super::testing::{remembering, video_index};
    use super::*;
    use std::sync::Arc;

    fn editor_with_picture(dir: &std::path::Path) -> Editor {
        let (mut e, _) = remembering(dir);
        e.index = Some(Arc::new(video_index()));
        e
    }

    #[test]
    fn a_new_text_is_drawn_and_sits_low_in_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_picture(dir.path());
        let id = e.add_text(4.0, "Hello").expect("added");
        assert_eq!(e.chosen(Kind::Overlay), Some(id));
        let o = lane::get(e.edl.overlays(), id).unwrap();
        assert_eq!(o.content, Content::Text);
        assert!(o.file.is_file(), "its picture is drawn");
        assert!(o.is_drawable() && o.media.width > 20 && o.media.height > 10);
        // The rectangle is its picture's size on the 1280x720 video, low and in the middle.
        let r = o.rect_at(4.0);
        assert!((r.w - f64::from(o.media.width) / 1280.0).abs() < 1e-6);
        assert!((r.h - f64::from(o.media.height) / 720.0).abs() < 1e-6);
        assert!(r.y > 0.7 && (r.x + r.w / 2.0 - 0.5).abs() < 0.01, "{r:?}");
        assert_eq!((o.at, o.len()), (4.0, 5.0));
        assert!(e.edl.has_changes());
        // One undo step, which takes it away.
        assert_eq!(e.edl.undo_steps(), 1);
        assert!(e.undo_step());
        assert!(e.edl.overlays().is_empty());
    }

    #[test]
    fn typing_is_one_step_and_draws_again_as_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_picture(dir.path());
        let id = e.add_text(1.0, "A").unwrap();
        let before = lane::get(e.edl.overlays(), id).unwrap().media.width;
        let steps = e.edl.undo_steps();
        // What the window does for each letter.
        for words in ["Ab", "Abc", "Abc de"] {
            if !e.stills.typing {
                e.edl.checkpoint();
                e.stills.typing = true;
            }
            let l = e.edl.untracked();
            lane::get_mut(&mut l.overlays, id)
                .and_then(|o| o.text.as_mut())
                .unwrap()
                .text = words.into();
            e.ensure_texts();
        }
        let grown = lane::get(e.edl.overlays(), id).unwrap().media.width;
        assert!(grown > before * 2, "wider: {before} to {grown}");
        e.end_typing();
        assert_eq!(
            e.edl.undo_steps(),
            steps + 1,
            "one step for all the letters"
        );
        assert!(e.undo_step());
        assert_eq!(
            lane::get(e.edl.overlays(), id)
                .unwrap()
                .text
                .as_ref()
                .unwrap()
                .text,
            "A"
        );
    }

    #[test]
    fn dragging_a_corner_scales_the_letters_and_not_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_picture(dir.path());
        let id = e.add_text(1.0, "Scale me").unwrap();
        let size0 = lane::get(e.edl.overlays(), id)
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .size;
        let (w0, h0) = {
            let o = lane::get(e.edl.overlays(), id).unwrap();
            (o.media.width, o.media.height)
        };
        // The box dragged to twice its size, as the window asks for it.
        let at = e.at(1.5);
        let r = lane::get(e.edl.overlays(), id).unwrap().rect_at(1.5);
        let bigger = Rect::new(r.x, r.y - r.h, r.w * 2.0, r.h * 2.0).clamped();
        e.edit_layers(Kind::Overlay, |l| {
            lanes::apply(Kind::Overlay, l, id, Op::Moved(bigger), at)
        });
        assert!(e.retarget_text(id, 1.5));
        let o = lane::get(e.edl.overlays(), id).unwrap();
        let size1 = o.text.as_ref().unwrap().size;
        assert!((size1 / size0 - 2.0).abs() < 0.05, "{size0} to {size1}");
        assert!(o.media.width > w0 * 3 / 2 && o.media.height > h0 * 3 / 2);
        // And the rectangle is the new picture's size again.
        let r = o.rect_at(1.5);
        assert!((r.w - f64::from(o.media.width) / 1280.0).abs() < 1e-6);
        // A tiny change in size leaves the letters as they are.
        let r = o.rect_at(1.5);
        let slightly = Rect::new(r.x, r.y, r.w * 1.004, r.h * 1.004).clamped();
        e.edit_layers(Kind::Overlay, |l| {
            lanes::apply(Kind::Overlay, l, id, Op::Moved(slightly), at)
        });
        assert!(e.retarget_text(id, 1.5));
        let size2 = lane::get(e.edl.overlays(), id)
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .size;
        assert!((size2 - size1).abs() < 1e-9);
    }

    #[test]
    fn a_text_with_nothing_to_show_has_no_picture_and_comes_back_when_it_has_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_picture(dir.path());
        let id = e.add_text(1.0, "   ").unwrap();
        let o = lane::get(e.edl.overlays(), id).unwrap();
        assert!(!o.is_drawable() && o.file.as_os_str().is_empty());
        let l = e.edl.untracked();
        lane::get_mut(&mut l.overlays, id)
            .and_then(|o| o.text.as_mut())
            .unwrap()
            .text = "Words".into();
        assert!(e.ensure_texts());
        assert!(lane::get(e.edl.overlays(), id).unwrap().is_drawable());
        // Nothing changed: nothing is drawn again.
        assert!(!e.ensure_texts());
    }

    #[test]
    fn a_text_remembered_without_its_picture_is_drawn_when_the_edit_opens() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_picture(dir.path());
        let id = e.add_text(2.0, "Kept").unwrap();
        let file = lane::get(e.edl.overlays(), id).unwrap().file.clone();
        // The cache was cleared, and this is another editor on the same edit.
        std::fs::remove_file(&file).unwrap();
        e.stills.drawn.clear();
        assert!(e.ensure_texts());
        assert!(lane::get(e.edl.overlays(), id).unwrap().file.is_file());
    }

    #[test]
    fn the_panels_numbers_map_both_ways() {
        for size in [0.01, 0.07, 0.3] {
            assert!((size_of_position(size_position(size)) - size).abs() < 1e-4);
        }
        for w in [0.02, 0.09, 0.25] {
            assert!((outline_of_position(outline_position(w)) - w).abs() < 1e-4);
        }
        assert_eq!(palette_index([0, 0, 0]), 1);
        assert_eq!(palette_index([1, 2, 3]), -1);
        assert_eq!(color_of(0), Some([255, 255, 255]));
        assert_eq!(color_of(99), None);
        assert_eq!(hex_of([1, 171, 255]), "#01ABFF");
    }

    #[test]
    fn a_png_with_transparency_is_shown_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let r = text_pic::render(&TextSpec::title("Hi"), (640, 360), None).unwrap();
        let path = dir.path().join("t.png");
        text_pic::write_png(&path, &r).unwrap();
        let img = png_image(&path).expect("decoded");
        assert_eq!((img.size().width, img.size().height), (r.width, r.height));
        assert!(png_image(&dir.path().join("none.png")).is_none());
    }
}
