//! The video editor's masks drawn by this player (`vf`), as the editor sets them: every style on
//! every shape, one mask switched from a colour to a mosaic to a blur and back, on a real mpv
//! (no window). The pictures are checked pixel by pixel: a mosaic is flat blocks, a blur is
//! smooth but keeps the large shapes, a colour is that colour, and the corners a rounded
//! rectangle or an ellipse leaves out are the picture. The clip is made with the ffmpeg on
//! `PATH`; the test skips itself without one.

use super::*;
use crate::test_support::{ffmpeg, grab, grab_until, wait_until};
use std::time::{Duration, Instant};
use vuna_videoedit::mask::{Rect, filter_chain};
use vuna_videoedit::{Mask, MaskKind, MaskShape, Picture};

const W: usize = 640;
const H: usize = 360;

fn make_clip(path: &std::path::Path) -> bool {
    // Fine checks (2 px) on a slow wave (64 px): a mosaic or a blur removes the checks, only a
    // blur keeps the wave smooth, a mosaic makes it steps.
    let picture = format!(
        "nullsrc=s={W}x{H}:r=30:d=6,geq=lum='128+60*sin(2*PI*X/64)+45*(2*mod(floor(X/2)+floor(Y/2),2)-1)':cb=128:cr=128"
    );
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        &picture,
        "-c:v",
        "libx264",
        "-qp",
        "0",
        "-pix_fmt",
        "yuv420p",
        path.to_str().unwrap(),
    ])
}

/// Gray levels of a frame.
fn gray(f: &crate::Frame) -> Vec<f64> {
    f.rgba
        .chunks(4)
        .map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0)
        .collect()
}

/// Over a region (fractions of the picture): the mean difference of horizontal neighbours, the
/// share of neighbours that are equal, the standard deviation.
fn texture(g: &[f64], r: Rect) -> (f64, f64, f64) {
    let (x0, x1) = ((r.x * W as f64) as usize, ((r.x + r.w) * W as f64) as usize);
    let (y0, y1) = ((r.y * H as f64) as usize, ((r.y + r.h) * H as f64) as usize);
    let (mut d, mut eq, mut n) = (0.0, 0usize, 0usize);
    let mut vals = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 - 1 {
            let (a, b) = (g[y * W + x], g[y * W + x + 1]);
            d += (a - b).abs();
            eq += usize::from((a - b).abs() < 0.5);
            n += 1;
            vals.push(a);
        }
    }
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64;
    (d / n as f64, eq as f64 / n as f64, var.sqrt())
}

fn mean_rgb(f: &crate::Frame, r: Rect) -> [f64; 3] {
    let (x0, x1) = ((r.x * W as f64) as usize, ((r.x + r.w) * W as f64) as usize);
    let (y0, y1) = ((r.y * H as f64) as usize, ((r.y + r.h) * H as f64) as usize);
    let mut s = [0.0; 3];
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            for (c, v) in s.iter_mut().enumerate() {
                *v += f64::from(f.rgba[(y * W + x) * 4 + c]);
            }
            n += 1.0;
        }
    }
    s.map(|v| v / n)
}

fn vf_of(m: &Mask) -> String {
    let pic = Picture::new(W as u32, H as u32);
    let chain = filter_chain(std::slice::from_ref(m), &pic, 0.0, None).expect("a chain");
    vuna_videoedit::mask::player_vf(&chain)
}

/// Sets the filter as the editor does and waits until mpv draws a frame that `ok` accepts.
fn shown(
    player: &Player,
    vf: &str,
    what: &str,
    ok: impl Fn(&crate::Frame) -> bool,
) -> crate::Frame {
    player.set_video_filter(vf);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = player.video_filter_status();
        assert!(status.error.is_none(), "{what}: {:?}", status.error);
        if status.ok()
            && let Some(f) = grab(player, false)
            && ok(&f)
        {
            return f;
        }
        assert!(Instant::now() < deadline, "never: {what} ({status:?})");
        std::thread::sleep(Duration::from_millis(100));
    }
}

const BOX: Rect = Rect {
    x: 0.25,
    y: 0.25,
    w: 0.5,
    h: 0.5,
};
/// Well inside the box, for every shape.
const CORE: Rect = Rect {
    x: 0.4,
    y: 0.4,
    w: 0.2,
    h: 0.2,
};
/// The box's top left corner, which a rounded rectangle and an ellipse leave out.
const CORNER: Rect = Rect {
    x: 160.0 / W as f64,
    y: 90.0 / H as f64,
    w: 4.0 / W as f64,
    h: 4.0 / H as f64,
};

#[test]
fn every_style_on_every_shape_is_drawn_and_switching_styles_works() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("checks.mp4");
    if !make_clip(&clip) {
        vuna_core::tools_missing("no ffmpeg to make the clip");
        return;
    }
    let player = Player::new(|| {}).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").expect("vo=null");
    mpv.set_property("ao", "null").expect("ao=null");
    // As the app has it before a filter: hardware decoding of the kind whose frames stay on the
    // GPU. While a filter is set it is the copy-back kind, and back afterwards.
    mpv.set_property("hwdec", "videotoolbox").expect("hwdec");
    player.renderer_attached();
    player.open_with(
        &clip,
        OpenOptions {
            start: Some(2.0),
            paused: true,
            ..OpenOptions::default()
        },
    );
    let plain = grab_until(&player, false, "the clip", |f| f.width as usize == W);
    let g0 = gray(&plain);
    let (src_d, _, _) = texture(&g0, CORE);
    assert!(src_d > 40.0, "the clip has fine checks: {src_d}");

    let colour = [40u8, 200, 90, 255];
    for shape in [MaskShape::Rect, MaskShape::Rounded, MaskShape::Ellipse] {
        let mut m = Mask::new(1, MaskKind::Solid { rgba: colour }, 0.0, 100.0, BOX);
        m.shape = shape;
        // The editor's order: a colour chosen first, then the style switched (every switch on
        // the rectangle; each style once on the other shapes).
        let kinds = [
            MaskKind::Solid { rgba: colour },
            MaskKind::Mosaic { block: 16.0 },
            MaskKind::Blur { sigma: 12.0 },
            MaskKind::Solid { rgba: colour },
            MaskKind::Blur { sigma: 12.0 },
            MaskKind::Mosaic { block: 16.0 },
        ];
        let n = if shape == MaskShape::Rect {
            kinds.len()
        } else {
            3
        };
        for kind in kinds.into_iter().take(n) {
            m.kind = kind;
            let what = format!("{kind:?} {shape:?}");
            let f = shown(&player, &vf_of(&m), &what, |f| {
                let g = gray(f);
                let (d, eq, sd) = texture(&g, CORE);
                match kind {
                    MaskKind::Solid { rgba } => {
                        let c = mean_rgb(f, CORE);
                        c.iter()
                            .zip(rgba)
                            .all(|(got, want)| (got - f64::from(want)).abs() < 12.0)
                    }
                    // Equal neighbours: a mosaic has about 0.8 (0.81 on macOS, 0.78 with
                    // Ubuntu's mpv 0.41: the 4:2:0 colour within a block is not quite flat), a
                    // blur under 0.1. The line between them is wide, so a mosaic still on screen
                    // after the switch to a blur is never taken for the blur.
                    MaskKind::Mosaic { .. } => d < 6.0 && eq > 0.6 && sd > 8.0,
                    MaskKind::Blur { .. } => d < 6.0 && eq < 0.4 && sd > 8.0,
                    MaskKind::Zoom => unreachable!("not among the kinds tried here"),
                }
            });
            let g = gray(&f);
            // Outside the box: the picture as it is.
            let outside = Rect::new(0.02, 0.02, 0.2, 0.2);
            let (od, _, _) = texture(&g, outside);
            let (pd, _, _) = texture(&g0, outside);
            assert!((od - pd).abs() < 3.0, "{what}: outside changed");
            // The corner: drawn over for a rectangle only.
            let (cd, _, _) = texture(&g, CORNER);
            match (shape, kind) {
                (MaskShape::Rect, MaskKind::Solid { .. }) => {
                    let c = mean_rgb(&f, CORNER);
                    assert!((c[1] - 200.0).abs() < 15.0, "{what}: corner {c:?}");
                }
                (MaskShape::Rect, _) => assert!(cd < 15.0, "{what}: corner {cd}"),
                _ => assert!(cd > 30.0, "{what}: the corner is the picture: {cd}"),
            }
        }
    }
    assert_eq!(
        mpv.get_property::<String>("hwdec").unwrap(),
        "auto-copy",
        "copy-back decoding while a filter is set"
    );

    // A filter mpv refuses: no stale filter stays, the status says why.
    player.set_video_filter("@vunamasks:lavfi=graph=%11%nosuchfilter");
    assert!(wait_until(|| !player.video_filter_status().pending));
    let status = player.video_filter_status();
    assert!(
        status.error.is_some() && status.applied.is_empty(),
        "{status:?}"
    );
    assert_eq!(mpv.get_property::<String>("vf").unwrap_or_default(), "");

    // Cleared: the picture as it is, hardware decoding back as it was.
    player.set_video_filter("");
    assert!(wait_until(|| player.video_filter_status().ok()));
    assert_eq!(mpv.get_property::<String>("hwdec").unwrap(), "videotoolbox");
}

/// A filter set on the caller's thread and cleared through the worker (or the other way
/// round) lets go of copy-back decoding either way.
#[test]
fn clearing_either_way_lets_go_of_copy_back_decoding() {
    let player = crate::test_support::headless(true);
    let mpv = player.mpv();
    mpv.set_property("hwdec", "videotoolbox").expect("hwdec");
    let filter = "@vunamasks:lavfi=graph=null";
    let hwdec = || mpv.get_property::<String>("hwdec").unwrap();

    player.try_set_video_filter(filter).expect("vf");
    assert_eq!(hwdec(), "auto-copy");
    player.set_video_filter("");
    assert!(wait_until(|| player.video_filter_status().ok()));
    assert_eq!(
        hwdec(),
        "videotoolbox",
        "set here, cleared through the worker"
    );
    assert_eq!(mpv.get_property::<String>("vf").unwrap_or_default(), "");

    player.set_video_filter(filter);
    assert!(wait_until(|| player.video_filter_status().ok()));
    assert_eq!(hwdec(), "auto-copy");
    player.try_set_video_filter("").expect("vf cleared");
    assert!(wait_until(|| player.video_filter_status().ok()));
    assert!(
        wait_until(|| hwdec() == "videotoolbox"),
        "set through the worker, cleared here"
    );
    assert_eq!(mpv.get_property::<String>("vf").unwrap_or_default(), "");
}

/// Frame steps forward and back under the masks' filter (as when a mask is placed frame by
/// frame), on a clip with a long GOP: nothing crashes, the filter stays, the picture is drawn.
#[test]
fn stepping_back_and_forth_under_a_masks_filter_keeps_the_player_whole() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mp4");
    if !make_clip(&clip) {
        vuna_core::tools_missing("no ffmpeg to make the clip");
        return;
    }
    let player = crate::test_support::headless(true);
    let mpv = player.mpv();
    mpv.set_property("hwdec", "videotoolbox").expect("hwdec");
    crate::test_support::open_paused(&player, &clip, Some(2.0));
    let mut m = Mask::new(
        1,
        MaskKind::Mosaic { block: 20.0 },
        0.0,
        6.0,
        Rect::new(0.2, 0.2, 0.3, 0.3),
    );
    m.keyframes.push(vuna_videoedit::mask::MaskKey::at(
        5.0,
        Rect::new(0.5, 0.4, 0.3, 0.3),
    ));
    shown(&player, &vf_of(&m), "the mosaic", |_| true);
    for round in 0..60 {
        for forward in [true, true, false, false, false, true, false] {
            player.apply(PlayerCommand::FrameStep { forward });
            std::thread::sleep(Duration::from_millis(if round % 3 == 0 { 0 } else { 25 }));
        }
        if round % 10 == 0 {
            let _ = grab(&player, false);
        }
    }
    assert!(wait_until(|| player.video_filter_status().ok()));
    assert!(grab(&player, false).is_some(), "still draws");
}
