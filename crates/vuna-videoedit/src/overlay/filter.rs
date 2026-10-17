//! The filter graphs that draw overlays over the main picture, for ffmpeg's `-filter_complex`
//! and mpv's `lavfi-complex` alike.
//!
//! Per overlay, a branch from its input frames:
//! 1. `setpts` places its frames on the filter's clock (the main frames' `t`): a frame of source
//!    time `s` is shown at `at + s - source_in`. Nothing is cut at the start: a phone's screen
//!    recording has no frame for seconds while the screen is still, and the frame before
//!    `source_in` is the one to show then; `overlay` holds the latest frame, and `enable` keeps
//!    everything before `at` and from `end` on hidden. Frames well after the end are trimmed away
//!    so the input stops being decoded.
//! 2. Turned upright (its own display matrix, the frames come as decoded) and then turned the
//!    other way by the main picture's turn when the main frames are not upright either (smart
//!    pieces, the player): drawn on those frames, it shows upright.
//! 3. Scaled into its rectangle as its [`Fit`] says (sizes even, for 4:2:0), a border padded
//!    around it, and an alpha for the rounded corners and the opacity merged in: a single frame
//!    made once by `geq` from a `color` source, which `alphamerge` keeps using for every frame.
//! 4. With keyframes, a last `scale` evaluated per frame follows the rectangle's size, and the
//!    `overlay` position expressions follow its place, with the masks' piecewise expressions.
//! 5. `overlay` with `eof_action=pass` (an overlay shorter than its slot simply goes) and
//!    `enable` for its time range.
//!
//! Overlays are drawn lowest lane first ([`super::drawing_order`]).

use super::{Fit, OverlayClip};
use crate::graph::{self, num, piecewise};
use crate::keyframe;
use crate::mask::{Mask, Picture, Rect, labelled_chain as mask_chain};
use std::fmt::Write as _;

/// How far ahead of the main video the player's overlay tracks run, seconds. mpv drops the
/// frames before the target of a precise seek on every track, so after a seek into a still
/// stretch of a screen recording (no frame for seconds) the overlay would vanish until its next
/// frame; a track running this much ahead has decoded the frame to hold. A still stretch longer
/// than this shows the video under the overlay after a seek, until the overlay's next frame.
pub const PREVIEW_LEAD: f64 = 4.0;

/// How much earlier than its moment an overlay's frame is placed, seconds.
const EARLY: f64 = 0.001;

/// One overlay as a graph gets it.
#[derive(Clone, Debug)]
pub struct Source<'a> {
    pub clip: &'a OverlayClip,
    /// The label of its frames, brackets included (`[2:v]`, `[ext0]`).
    pub input: String,
    /// Its frames' timestamps are its source time minus this many seconds.
    pub shift: f64,
}

/// An even number of pixels, at least 2.
fn even(v: f64) -> u32 {
    if !v.is_finite() {
        return 2;
    }
    ((v / 2.0).round() * 2.0).max(2.0) as u32
}

/// Filters that turn frames clockwise by `q` quarter turns, each followed by a comma.
fn turn(q: u8) -> &'static str {
    match q % 4 {
        1 => "transpose=clock,",
        2 => "hflip,vflip,",
        3 => "transpose=cclock,",
        _ => "",
    }
}

/// A rectangle in pixels of the filter's frames: `(x, y, w, h)`.
type Slot = (f64, f64, f64, f64);

/// A rectangle of the display, in pixels of the filter's frames.
fn slot(pic: &Picture, r: Rect) -> Slot {
    let f = pic.to_frame(r.clamped());
    let (fw, fh) = (f64::from(pic.width), f64::from(pic.height));
    (f.x * fw, f.y * fh, f.w * fw, f.h * fh)
}

/// The size the overlay's picture takes in a slot of `sw` x `sh` pixels; `aspect` is its width
/// over height on the filter's frames.
fn fitted(fit: Fit, aspect: f64, sw: f64, sh: f64) -> (f64, f64) {
    match fit {
        Fit::Contain => {
            let w = sw.min(sh * aspect);
            (w, w / aspect)
        }
        Fit::Cover | Fit::Stretch => (sw, sh),
    }
}

/// The branch and the overlay of one source: from `base` to `out` (labels with brackets).
fn draw_one(
    s: &Source<'_>,
    tag: &str,
    pic: &Picture,
    offset: f64,
    window: Option<(f64, f64)>,
    base: &str,
    out: &str,
) -> Option<String> {
    let o = s.clip;
    if !o.is_valid() || pic.width < 2 || pic.height < 2 {
        return None;
    }
    let (from, to) = match window {
        Some((a, b)) => (o.at.max(a), o.end().min(b)),
        None => (o.at, o.end()),
    };
    if to - from < 1e-6 {
        return None;
    }
    // The overlay's picture on the filter's frames: upright, then turned like the main frames.
    let (dw, dh) = o.media.display_size();
    let (dw, dh) = (f64::from(dw.max(1)), f64::from(dh.max(1)));
    let (cw, ch) = if pic.quarter_turns % 2 == 1 {
        (dh, dw)
    } else {
        (dw, dh)
    };
    let aspect = cw / ch;
    let net = (4 + o.media.quarter_turns() - pic.quarter_turns % 4) % 4;
    let (_, _, overlay_fmt) = graph::formats(pic.ten_bit);
    // At most so many keyframes (a few hundred are plenty for a filter).
    let (capped, _) = keyframe::simplified(o.keys(), keyframe::MAX_FILTER_KEYS);
    let keys: Vec<(f64, Slot)> = capped.iter().map(|k| (k.t, slot(pic, k.rect()))).collect();
    let moving = o.moves() && keys.len() > 1;
    let (bw, bh) = branch_size(o.fit, &keys, aspect, moving);
    let mut g = String::new();
    // A millisecond early: the main frames' times come rounded from their ticks (a padded tail's
    // are a hair short of the frame), and the overlay's frame for a moment must not miss it.
    let c = s.shift + o.at - o.source_in - offset - EARLY;
    let (lab_c, lab_a, lab_o) = (
        format!("[{tag}c]"),
        format!("[{tag}a]"),
        format!("[{tag}o]"),
    );
    let _ = write!(
        g,
        "{}setpts=PTS+({})/TB,trim=end={},{}",
        s.input,
        num(c),
        num(to - offset + 1.0),
        turn(net)
    );
    match o.fit {
        Fit::Cover => {
            let k = (f64::from(bw) / cw).max(f64::from(bh) / ch);
            let _ = write!(
                g,
                "scale={}:{}:flags=bicubic,crop={bw}:{bh}",
                even(cw * k),
                even(ch * k)
            );
        }
        _ => {
            let _ = write!(g, "scale={bw}:{bh}:flags=bicubic");
        }
    }
    let (tw, th) = border_and_alpha(&mut g, o, (bw, bh), pic.ten_bit, (&lab_c, &lab_a));
    // Where it goes, and its size per frame when it moves.
    let (scale, x, y) = placement(o.fit, &keys, (tw, th), offset, moving);
    g.push_str(&scale);
    let _ = write!(
        g,
        "{lab_o};{base}{lab_o}overlay=x={x}:y={y}:eof_action=pass:format={overlay_fmt}:enable='{}'{out}",
        graph::enable(from, to, offset)
    );
    Some(g)
}

/// The size the branch makes before any per frame scaling: the final size for a still overlay,
/// the largest for a moving one (and the first rectangle's proportions for a cover or a
/// stretch). Even numbers of pixels.
fn branch_size(fit: Fit, keys: &[(f64, Slot)], aspect: f64, moving: bool) -> (u32, u32) {
    let first = keys.first().map_or((0.0, 0.0, 2.0, 2.0), |k| k.1);
    let (bw, bh) = if moving {
        match fit {
            Fit::Contain => {
                let w = keys
                    .iter()
                    .map(|(_, r)| fitted(Fit::Contain, aspect, r.2, r.3).0)
                    .fold(2.0, f64::max);
                (w, w / aspect)
            }
            _ => {
                let a0 = first.2 / first.3.max(1.0);
                let w = keys.iter().map(|(_, r)| r.2).fold(2.0, f64::max);
                (w, w / a0)
            }
        }
    } else {
        fitted(fit, aspect, first.2, first.3)
    };
    (even(bw), even(bh))
}

/// The border (the picture padded with its colour) and the alpha of the rounded corners and the
/// opacity, written after the branch's scaling; the labels `lab_c`, `lab_a` for the merge.
/// Returns the size with the border.
fn border_and_alpha(
    g: &mut String,
    o: &OverlayClip,
    (bw, bh): (u32, u32),
    ten_bit: bool,
    (lab_c, lab_a): (&str, &str),
) -> (u32, u32) {
    let (opaque_fmt, alpha_fmt, _) = graph::formats(ten_bit);
    // The border: the picture padded with its colour.
    let b = o
        .border
        .filter(|b| b.width > 0.0)
        .map(|b| (b.width.round().max(1.0) as u32, b.rgba));
    let (tw, th) = match b {
        Some((px, rgba)) => {
            let _ = write!(
                g,
                ",format={opaque_fmt},pad={}:{}:{px}:{px}:color=0x{:02X}{:02X}{:02X}",
                bw + 2 * px,
                bh + 2 * px,
                rgba[0],
                rgba[1],
                rgba[2]
            );
            (bw + 2 * px, bh + 2 * px)
        }
        None => (bw, bh),
    };
    let radius = (o.radius.clamp(0.0, super::MAX_RADIUS) * f64::from(bw.min(bh)))
        + b.map_or(0.0, |(px, _)| f64::from(px));
    let opacity = o.opacity.clamp(0.0, 1.0);
    let needs_alpha = radius >= 0.5 || opacity < 0.999;
    if needs_alpha {
        let value = num((255.0 * opacity).round());
        let expr = if radius >= 0.5 {
            let (cx, cy) = (f64::from(tw) / 2.0, f64::from(th) / 2.0);
            let r = radius.min(cx.min(cy));
            // The masks' rounded rectangle, its edge anti-aliased over a pixel centred on it.
            format!(
                "{value}*{}",
                crate::graph::rounded_coverage(
                    &format!("abs(X+0.5-{})", num(cx)),
                    &format!("abs(Y+0.5-{})", num(cy)),
                    &num(cx),
                    &num(cy),
                    &num(r),
                    "0.5",
                    "1",
                )
            )
        } else {
            value
        };
        let _ = write!(
            g,
            ",format={alpha_fmt}{lab_c};color=c=black:s={tw}x{th}:r=1:d=1,format=gray,geq=lum='{expr}',setpts=PTS-1000000/TB{lab_a};{lab_c}{lab_a}alphamerge"
        );
    } else {
        let _ = write!(g, ",format={opaque_fmt}");
    }
    (tw, th)
}

/// The per frame `scale` of a moving overlay (empty for a still one) and the `overlay`'s `x` and
/// `y`: the rectangle's place, the picture of `tw` x `th` centred in it.
fn placement(
    fit: Fit,
    keys: &[(f64, Slot)],
    (tw, th): (u32, u32),
    offset: f64,
    moving: bool,
) -> (String, String, String) {
    let first = keys.first().map_or((0.0, 0.0, 2.0, 2.0), |k| k.1);
    let series = |pick: fn(&Slot) -> f64| -> String {
        piecewise(
            &keys
                .iter()
                .map(|(t, r)| (*t, pick(r)))
                .collect::<Vec<(f64, f64)>>(),
        )
    };
    if moving {
        let clock = format!("st(0,t+{});", num(offset));
        let (sx, sy, sw, sh) = (
            series(|r| r.0),
            series(|r| r.1),
            series(|r| r.2),
            series(|r| r.3),
        );
        let ta = f64::from(tw) / f64::from(th);
        let (wexpr, hexpr) = match fit {
            Fit::Contain => (
                format!("{clock}trunc(max(2,min({sw},({sh})*{}))/2)*2", num(ta)),
                format!("trunc(max(2,ow/{})/2)*2", num(ta)),
            ),
            _ => (
                format!("{clock}trunc(max(2,{sw})/2)*2"),
                format!("{clock}trunc(max(2,{sh})/2)*2"),
            ),
        };
        (
            format!(",scale=w='{wexpr}':h='{hexpr}':eval=frame"),
            format!("'{clock}({sx})+(({sw})-w)/2'"),
            format!("'{clock}({sy})+(({sh})-h)/2'"),
        )
    } else {
        let (sx, sy, sw, sh) = first;
        (
            String::new(),
            format!("{}", (sx + (sw - f64::from(tw)) / 2.0).round() as i64),
            format!("{}", (sy + (sh - f64::from(th)) / 2.0).round() as i64),
        )
    }
}

/// The graph that draws `sources` (in that order, the first lowest) over the frames labelled
/// `input`, ending in the label `output` (both with brackets). The frames are described by `pic`
/// and their `t` is media seconds minus `offset`; only the part of each overlay inside `window`
/// (media seconds) is drawn when one is given. `tag` keeps the labels apart when a graph has two
/// such chains. `None` when nothing is drawn.
pub fn labelled_chain(
    sources: &[Source<'_>],
    pic: &Picture,
    offset: f64,
    window: Option<(f64, f64)>,
    input: &str,
    output: &str,
    tag: &str,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut from = input.to_string();
    let drawable: Vec<&Source<'_>> = sources
        .iter()
        .filter(|s| {
            s.clip.is_valid() && window.is_none_or(|(a, b)| s.clip.at < b && s.clip.end() > a)
        })
        .collect();
    let n = drawable.len();
    for (i, s) in drawable.iter().enumerate() {
        let to = if i + 1 == n {
            output.to_string()
        } else {
            format!("[{tag}{i}n]")
        };
        match draw_one(s, &format!("{tag}{i}"), pic, offset, window, &from, &to) {
            Some(g) => parts.push(g),
            None => parts.push(format!("{from}null{to}")),
        }
        from = to;
    }
    (!parts.is_empty()).then(|| parts.join(";"))
}

// ---- the editor's player ----

/// An overlay as the player gets it: an extra video track lined up with the main video's
/// timeline (an mpv EDL of the used part of the file, placed by its start), running
/// [`PREVIEW_LEAD`] ahead.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewTrack {
    pub overlay: u64,
    /// `edl://...`, for mpv's `video-add`.
    pub url: String,
    /// The track's frames are the overlay's source time minus this.
    pub shift: f64,
}

/// mpv's own quoting of a file name in an EDL: its length in bytes between percent signs.
fn edl_file(path: &str) -> String {
    format!("%{}%{path}", path.len())
}

/// The player's tracks for `list` (files as absolute paths), in drawing order.
pub fn preview_tracks(list: &[OverlayClip]) -> Vec<PreviewTrack> {
    super::drawing_order(list)
        .into_iter()
        .map(|o| {
            // Timeline time `tau` of the track shows source time `start + tau`.
            let start = o.source_in - o.at - PREVIEW_LEAD;
            let length = o.at + o.len() + PREVIEW_LEAD;
            let path = o.file.to_string_lossy();
            PreviewTrack {
                overlay: o.id,
                url: format!(
                    "edl://{},start={:.6},length={:.6}",
                    edl_file(&path),
                    start,
                    length.max(0.001)
                ),
                shift: start,
            }
        })
        .collect()
}

/// The player's `lavfi-complex` graph: the main video `[main]`, masked first, then the overlays
/// of `tracks` (track `k` is `[ext<k>]`) over it, out to `[vo]`. `pic` describes the frames as
/// decoded; the player's `t` is media seconds.
pub fn preview_graph(
    masks: &[Mask],
    list: &[OverlayClip],
    tracks: &[PreviewTrack],
    pic: &Picture,
) -> String {
    let mut g = String::new();
    let base = match mask_chain(masks, pic, 0.0, None, "[main]", "[vmask]") {
        Some(chain) => {
            g.push_str(&chain);
            g.push(';');
            "[vmask]"
        }
        None => "[main]",
    };
    let sources: Vec<Source<'_>> = tracks
        .iter()
        .enumerate()
        .filter_map(|(k, t)| {
            list.iter().find(|o| o.id == t.overlay).map(|clip| Source {
                clip,
                input: format!("[ext{k}]"),
                shift: t.shift,
            })
        })
        .collect();
    match labelled_chain(&sources, pic, 0.0, None, base, "[vo]", "ov") {
        Some(chain) => g.push_str(&chain),
        None => {
            let _ = write!(g, "{base}null[vo]");
        }
    }
    // A track the graph does not draw (gone, or invalid) is still connected, as mpv wants.
    for (k, _) in tracks.iter().enumerate() {
        let label = format!("[ext{k}]");
        if !g.contains(&label) {
            let _ = write!(g, ";{label}nullsink");
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::MaskKey;
    use crate::overlay::OverlayMedia;

    fn clip(fit: Fit) -> OverlayClip {
        let media = OverlayMedia {
            width: 360,
            height: 640,
            duration: 10.0,
            ..OverlayMedia::default()
        };
        let mut o = OverlayClip::new("/v/ov.mp4", media, 5.0, 10.0, Rect::new(0.5, 0.1, 0.3, 0.8));
        o.id = 1;
        o.source_in = 1.0;
        o.source_out = 7.0;
        o.fit = fit;
        o
    }

    fn pic() -> Picture {
        Picture::new(640, 360)
    }

    #[test]
    fn a_still_overlay_is_placed_scaled_and_enabled_for_its_span() {
        let o = clip(Fit::Contain);
        let s = Source {
            clip: &o,
            input: "[1:v]".into(),
            shift: 0.0,
        };
        let g = labelled_chain(&[s], &pic(), 0.0, None, "[0:v]", "[out]", "x").unwrap();
        // Source second 1 shows at 5: frames move by +4 s (a millisecond early).
        assert!(
            g.starts_with("[1:v]setpts=PTS+(3.999)/TB,trim=end=12,"),
            "{g}"
        );
        // The slot is 192x288 px; the 9:16 picture fills its height: 162x288, centred.
        assert!(g.contains("scale=162:288"), "{g}");
        assert!(g.contains("overlay=x=335:y=36:eof_action=pass"), "{g}");
        assert!(g.contains("enable='gte(t,4.9995)*lt(t,10.9995)'"), "{g}");
        assert!(g.ends_with("[out]"));
        assert!(!g.contains("alphamerge"), "opaque and square: no alpha");
    }

    #[test]
    fn corners_opacity_and_border_make_an_alpha_once() {
        let mut o = clip(Fit::Cover);
        o.radius = 0.1;
        o.opacity = 0.5;
        o.border = Some(super::super::Border {
            width: 3.0,
            rgba: [255, 255, 255, 255],
        });
        let s = Source {
            clip: &o,
            input: "[1:v]".into(),
            shift: 0.0,
        };
        let g = labelled_chain(&[s], &pic(), 0.0, None, "[0:v]", "[out]", "x").unwrap();
        assert!(g.contains("crop=192:288"), "{g}");
        assert!(g.contains("pad=198:294:3:3:color=0xFFFFFF"), "{g}");
        assert!(g.contains("color=c=black:s=198x294:r=1:d=1"), "{g}");
        assert!(g.contains("geq=lum='128*clip("), "{g}");
        assert!(g.contains("alphamerge"), "{g}");
    }

    #[test]
    fn a_moving_overlay_follows_its_keyframes_per_frame() {
        let mut o = clip(Fit::Stretch);
        o.motion = true;
        o.keyframes = vec![
            MaskKey::at(5.0, Rect::new(0.1, 0.1, 0.2, 0.2)),
            MaskKey::at(7.0, Rect::new(0.6, 0.6, 0.3, 0.3)),
        ];
        let s = Source {
            clip: &o,
            input: "[1:v]".into(),
            shift: 0.0,
        };
        let g = labelled_chain(&[s], &pic(), 2.0, None, "[0:v]", "[out]", "x").unwrap();
        assert!(g.contains(":eval=frame"), "{g}");
        assert!(g.contains("st(0,t+2);"), "{g}");
    }

    /// An overlay moved along 150 or 1000 keyframes: at most [`keyframe::MAX_FILTER_KEYS`] go
    /// into its filters, and ffmpeg takes the graph.
    #[test]
    fn an_overlay_with_many_keyframes_is_a_graph_ffmpeg_takes() {
        for n in [150usize, 1000] {
            let mut o = clip(Fit::Contain);
            o.motion = true;
            o.keyframes = (0..n)
                .map(|k| {
                    let t = 5.0 + 5.0 * k as f64 / (n - 1) as f64;
                    MaskKey::at(t, Rect::new(0.3 + 0.2 * (t * 2.0).sin(), 0.1, 0.3, 0.6))
                })
                .collect();
            let s = Source {
                clip: &o,
                input: "[1:v]".into(),
                shift: 0.0,
            };
            let g = labelled_chain(&[s], &pic(), 0.0, None, "[0:v]", "[out]", "x").unwrap();
            // Each moving value has one `lte` per stretch boundary of the tree; the x of the
            // overlay holds two of them (its place and its width).
            let x = g
                .split("overlay=x='")
                .nth(1)
                .unwrap()
                .split("':y=")
                .next()
                .unwrap();
            let stretches = x.matches("lte(ld(0),").count() / 2 + 1;
            assert!(stretches < keyframe::MAX_FILTER_KEYS, "{n}: {stretches}");
            assert!(stretches > 20, "{n}: still a curve");
            let Ok(ff) = crate::Ffmpeg::locate(None) else {
                vuna_core::tools_missing("no ffmpeg");
                continue;
            };
            let out = std::process::Command::new(&ff.ffmpeg)
                .args(["-hide_banner", "-nostdin", "-v", "error"])
                .args(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=10:d=11"])
                .args(["-f", "lavfi", "-i", "color=c=white:s=360x640:r=10:d=11"])
                .arg("-filter_complex")
                .arg(&g)
                .args(["-map", "[out]", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{n}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn turned_pictures_are_turned_back() {
        let mut o = clip(Fit::Contain);
        o.media.rotation = -90.0; // shown turned a quarter clockwise
        let mut p = pic();
        p.quarter_turns = 1;
        let s = Source {
            clip: &o,
            input: "[1:v]".into(),
            shift: 0.0,
        };
        // Both turned the same way: nothing to do.
        let g =
            labelled_chain(std::slice::from_ref(&s), &p, 0.0, None, "[0:v]", "[o]", "x").unwrap();
        assert!(!g.contains("transpose") && !g.contains("hflip"), "{g}");
        p.quarter_turns = 0;
        let g = labelled_chain(&[s], &p, 0.0, None, "[0:v]", "[o]", "x").unwrap();
        assert!(g.contains("transpose=clock"), "{g}");
    }

    #[test]
    fn a_window_draws_only_its_part() {
        let o = clip(Fit::Contain);
        let s = Source {
            clip: &o,
            input: "[1:v]".into(),
            shift: 0.0,
        };
        assert!(
            labelled_chain(
                std::slice::from_ref(&s),
                &pic(),
                0.0,
                Some((12.0, 20.0)),
                "[a]",
                "[b]",
                "x"
            )
            .is_none()
        );
        let g = labelled_chain(&[s], &pic(), 0.0, Some((6.0, 8.0)), "[a]", "[b]", "x").unwrap();
        assert!(g.contains("enable='gte(t,5.9995)*lt(t,7.9995)'"), "{g}");
    }

    #[test]
    fn the_players_tracks_run_ahead_and_quote_the_file() {
        let mut o = clip(Fit::Contain);
        o.file = "/v/日本 語/画面, 収録.mp4".into();
        let t = preview_tracks(std::slice::from_ref(&o));
        assert_eq!(t.len(), 1);
        let path = "/v/日本 語/画面, 収録.mp4";
        assert_eq!(
            t[0].url,
            format!(
                "edl://%{}%{path},start=-8.000000,length=15.000000",
                path.len()
            )
        );
        assert_eq!(t[0].shift, -8.0);
        let g = preview_graph(&[], std::slice::from_ref(&o), &t, &pic());
        // The track's frames come 4 s early, and are moved back by as much.
        assert!(g.contains("[ext0]setpts=PTS+(-4.001)/TB"), "{g}");
        assert!(g.ends_with("[vo]"), "{g}");
        // Nothing at all: the main video passes.
        assert_eq!(preview_graph(&[], &[], &[], &pic()), "[main]null[vo]");
    }
}
