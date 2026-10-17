//! What the end to end tests share: finding ffmpeg, making clips with lavfi, exporting, and
//! reading pictures and sound back. Each test file uses a part of it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use vuna_videoedit::mask::Rect;
use vuna_videoedit::{
    Backend, CancelFlag, ExportError, ExportPlan, ExportRequest, ExportResult, Ffmpeg, Mask,
    MediaIndex, Picture, PlanOptions, StreamKind, plan_with_masks,
};

/// The sample rate of every sound made and read here.
pub const RATE: u32 = 48_000;
/// lavfi's `sine` amplitude.
pub const TONE: f64 = 0.125;
pub const FPS: f64 = 30.0;

/// x264 settings of the clips: a keyframe every 2 s, two B frames, 8 bit 4:2:0.
pub const X264: &[&str] = &[
    "-c:v",
    "libx264",
    "-preset",
    "veryfast",
    "-g",
    "60",
    "-keyint_min",
    "60",
    "-sc_threshold",
    "0",
    "-bf",
    "2",
    "-pix_fmt",
    "yuv420p",
];

/// Fine waves that move every frame: a mosaic or a blur changes them a lot, encoding a little.
pub const PATTERN: &str = "nullsrc=s=160x90:r=30:d=20,\
    geq=lum='128+90*sin(X*1.3+N*0.2)*sin(Y*1.1+N*0.05)':cb='128+40*sin(X*0.2)':cr=128,\
    scale=640:360:flags=bicubic";

/// The ffmpeg found, when it has libx264 and aac; `None` (with a note) skips the test.
pub fn tools() -> Option<Ffmpeg> {
    tools_with(&["libx264", "aac"])
}

/// The ffmpeg found, when it has every encoder in `needs`.
pub fn tools_with(needs: &[&str]) -> Option<Ffmpeg> {
    let ff = match Ffmpeg::locate(None) {
        Ok(ff) => ff,
        Err(e) => {
            vuna_core::tools_missing(&e.to_string());
            return None;
        }
    };
    for n in needs {
        let ok = match *n {
            "libx264" => ff.caps.libx264,
            "libx265" => ff.caps.libx265,
            "aac" => ff.caps.aac,
            "libopus" => ff.caps.libopus,
            _ => false,
        };
        if !ok {
            vuna_core::tools_missing(&format!("no {n} encoder"));
            return None;
        }
    }
    Some(ff)
}

/// mpv with a config folder of its own in the temporary folder: it makes `~/.config/mpv` even
/// with `--no-config`, and tests never touch the user's folders.
fn mpv() -> Command {
    let home = std::env::temp_dir().join("vuna-test-mpv-home");
    let _ = std::fs::create_dir_all(&home);
    let mut c = Command::new("mpv");
    c.env("MPV_HOME", home);
    c
}

/// Whether mpv runs here (the player tests skip themselves without it).
pub fn has_mpv() -> bool {
    let ok = mpv().arg("--version").output().is_ok();
    if !ok {
        vuna_core::tools_missing("no mpv");
    }
    ok
}

pub fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Runs ffmpeg quietly and returns its output; panics with its messages when it fails.
pub fn ffmpeg_out(ff: &Ffmpeg, args: &[&str]) -> Vec<u8> {
    let (ok, out, err) = run(ff, args);
    assert!(ok, "ffmpeg {args:?}: {}", String::from_utf8_lossy(&err));
    out
}

/// [`ffmpeg_out`] for a run that writes a file.
pub fn ffmpeg(ff: &Ffmpeg, args: &[&str]) {
    ffmpeg_out(ff, args);
}

/// Runs ffmpeg (`-v error`, `-y`): whether it succeeded, its stdout and its stderr.
pub fn run(ff: &Ffmpeg, args: &[&str]) -> (bool, Vec<u8>, Vec<u8>) {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-y"])
        .args(args)
        .output()
        .unwrap();
    (out.status.success(), out.stdout, out.stderr)
}

/// Encodes `inputs` (ffmpeg input options) with [`X264`] and `extra` into `out` (MPEG-TS for a
/// `.ts` name).
pub fn encode(ff: &Ffmpeg, out: &Path, inputs: &[&str], extra: &[&str]) -> PathBuf {
    let mut args: Vec<&str> = inputs.to_vec();
    args.extend(X264);
    args.extend(extra);
    if out.extension().is_some_and(|e| e == "ts") {
        args.extend(["-f", "mpegts"]);
    }
    args.push(s(out));
    ffmpeg(ff, &args);
    out.to_path_buf()
}

/// `src` copied into `out` with a display rotation (counter clockwise degrees).
pub fn rotated(ff: &Ffmpeg, src: &Path, rotation: i32, out: &Path) -> PathBuf {
    let r = rotation.to_string();
    ffmpeg(
        ff,
        &["-display_rotation", &r, "-i", s(src), "-c", "copy", s(out)],
    );
    out.to_path_buf()
}

/// `size` 30 fps H.264 ([`X264`]), `secs` long, with a 440 Hz tone at full level on both sides
/// (ffmpeg's own upmix would put it 3 dB down on each) when `audio`. `container` is `mp4` or
/// `ts`. A moving picture, so frames are told apart.
pub fn tone_source(
    ff: &Ffmpeg,
    dir: &Path,
    size: &str,
    secs: u32,
    container: &str,
    audio: bool,
) -> PathBuf {
    let video = format!("testsrc2=s={size}:r=30:d={secs}");
    let tone = format!("sine=f=440:r={RATE}:d={secs}");
    let mut inputs = vec!["-f", "lavfi", "-i", &video];
    let mut extra = vec![];
    if audio {
        inputs.extend(["-f", "lavfi", "-i", &tone]);
        extra.extend([
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-af",
            "pan=stereo|c0=c0|c1=c0",
        ]);
    }
    encode(ff, &dir.join(format!("clip.{container}")), &inputs, &extra)
}

/// A `hz` tone, `secs` long, mono 16-bit WAV.
pub fn tone_wav(ff: &Ffmpeg, dir: &Path, name: &str, secs: f64, hz: u32) -> PathBuf {
    let out = dir.join(name);
    let tone = format!("sine=f={hz}:r={RATE}:d={secs}");
    ffmpeg(
        ff,
        &["-f", "lavfi", "-i", &tone, "-c:a", "pcm_s16le", s(&out)],
    );
    out
}

pub fn index_of(ff: &Ffmpeg, path: &Path) -> MediaIndex {
    ff.probe(path, &CancelFlag::new()).unwrap()
}

/// An export and its new file.
pub struct Case {
    pub plan: ExportPlan,
    pub result: ExportResult,
    pub index: MediaIndex,
}

/// Plans `keep` of `src` with `options` and `masks`, exports it into `dest` (next to the source
/// when `None`) and probes the new file. The progress must never go back and must end at 1.
pub fn try_export(
    ff: &Ffmpeg,
    src: &Path,
    dest: Option<&Path>,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    masks: &[Mask],
) -> Result<Case, ExportError> {
    let index = Arc::new(index_of(ff, src));
    let plan = plan_with_masks(&index, keep, options, masks).unwrap();
    let request = ExportRequest {
        source: src.to_path_buf(),
        index,
        plan: plan.clone(),
        dest_dir: dest.map(Path::to_path_buf),
        dest_name: None,
        temps: Default::default(),
    };
    let mut fractions: Vec<f64> = Vec::new();
    let result = ff.export(
        &request,
        &mut |p| fractions.push(p.fraction),
        &CancelFlag::new(),
    )?;
    assert!(
        fractions.windows(2).all(|w| w[0] <= w[1]),
        "progress went backwards: {fractions:?}"
    );
    assert_eq!(fractions.last(), Some(&1.0));
    let index = index_of(ff, &result.path);
    Ok(Case {
        plan,
        result,
        index,
    })
}

/// [`try_export`] that must succeed.
pub fn export(
    ff: &Ffmpeg,
    src: &Path,
    dest: &Path,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    masks: &[Mask],
) -> Case {
    try_export(ff, src, Some(dest), keep, options, masks).unwrap_or_else(|e| panic!("export: {e}"))
}

// ---- streams ----

/// The first stream of `kind`.
pub fn stream_of(index: &MediaIndex, kind: StreamKind) -> usize {
    streams_of(index, kind)[0]
}

pub fn streams_of(index: &MediaIndex, kind: StreamKind) -> Vec<usize> {
    (0..index.streams.len())
        .filter(|&i| index.streams[i].kind == Some(kind))
        .collect()
}

/// Presentation span of a stream in seconds (encoder priming before 0 is not counted).
pub fn span(index: &MediaIndex, stream: usize) -> f64 {
    let tb = index.streams[stream].time_base.unwrap();
    let pk = &index.packets[stream];
    let first = pk.iter().map(|p| p.pts).min().unwrap().max(0);
    let end = pk.iter().map(|p| p.pts + p.duration).max().unwrap();
    tb.secs(end - first)
}

/// [`span`] of the first stream of `kind`.
pub fn span_of(index: &MediaIndex, kind: StreamKind) -> f64 {
    span(index, stream_of(index, kind))
}

/// The verifier is content and every sound runs as long as the picture (within 50 ms).
pub fn assert_in_step(case: &Case) {
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let v = case.index.main_video().unwrap();
    for a in streams_of(&case.index, StreamKind::Audio) {
        let d = (span(&case.index, a) - span(&case.index, v)).abs();
        assert!(d < 0.05, "audio {d} s off");
    }
}

/// What ffmpeg says when it decodes the whole file (nothing, for a clean file). Newer ffmpeg
/// versions make the null muxer complain about dts that step back by a frame in a file with B
/// frames: that is about the muxer, not the file's pictures.
pub fn decode_errors(ff: &Ffmpeg, path: &Path) -> String {
    let (_, _, err) = run(ff, &["-i", s(path), "-f", "null", "-"]);
    String::from_utf8_lossy(&err)
        .lines()
        .filter(|l| !l.contains("non monotonically increasing dts"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// `framemd5` lines of the main video, without the comments.
fn framemd5(ff: &Ffmpeg, path: &Path, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["-i", s(path), "-map", "0:v:0"];
    args.extend(extra);
    args.extend(["-f", "framemd5", "-"]);
    String::from_utf8(ffmpeg_out(ff, &args))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Decoded frame hashes of the main video, one per frame.
pub fn frame_hashes(ff: &Ffmpeg, path: &Path) -> Vec<String> {
    framemd5(ff, path, &[])
        .iter()
        .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
        .collect()
}

/// `(pts, size, hash)` of every packet of the main video in copy mode, without the parameter
/// sets and access unit delimiters that a copy through MPEG-TS adds (the coded pictures are left).
pub fn packets(ff: &Ffmpeg, path: &Path) -> Vec<(i64, String, String)> {
    framemd5(
        ff,
        path,
        &["-c", "copy", "-bsf:v", "filter_units=remove_types=7|8|9"],
    )
    .iter()
    .map(|l| {
        let f: Vec<&str> = l.split(',').map(str::trim).collect();
        (f[2].parse().unwrap(), f[4].to_string(), f[5].to_string())
    })
    .collect()
}

/// `framemd5` lines of the main video in copy mode (timestamps, sizes, hashes).
pub fn video_packets(ff: &Ffmpeg, path: &Path) -> Vec<String> {
    framemd5(ff, path, &["-c", "copy"])
}

// ---- pictures ----

/// Gray frames `n` (frame numbers; every frame when empty) of the main video, upright as shown:
/// width, height, frames.
pub fn gray_frames(ff: &Ffmpeg, path: &Path, n: &[usize]) -> (usize, usize, Vec<Vec<u8>>) {
    let vf = if n.is_empty() {
        "format=gray".to_string()
    } else {
        let select: Vec<String> = n.iter().map(|k| format!("eq(n\\,{k})")).collect();
        format!("select='{}',format=gray", select.join("+"))
    };
    let raw = ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:v:0",
            "-vf",
            &vf,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    let index = index_of(ff, path);
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let (w, h) = pic.display_size();
    let (w, h) = (w as usize, h as usize);
    if !n.is_empty() {
        assert_eq!(raw.len(), w * h * n.len(), "frames {n:?}");
    }
    (w, h, raw.chunks(w * h).map(<[u8]>::to_vec).collect())
}

/// The whole picture.
pub const WHOLE: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1.0,
    h: 1.0,
};

/// The pixels of a region (fractions of the picture): `x0, y0, x1, y1`.
fn pixels(w: usize, h: usize, r: Rect) -> (usize, usize, usize, usize) {
    let x0 = (r.x * w as f64) as usize;
    let y0 = (r.y * h as f64) as usize;
    let x1 = (((r.x + r.w) * w as f64) as usize).min(w);
    let y1 = (((r.y + r.h) * h as f64) as usize).min(h);
    (x0, y0, x1, y1)
}

/// The mean of `f(pixel index)` over a region.
fn region_mean(w: usize, h: usize, r: Rect, f: impl Fn(usize) -> u64) -> f64 {
    let (x0, y0, x1, y1) = pixels(w, h, r);
    let (mut sum, mut n) = (0u64, 0u64);
    for y in y0..y1 {
        for x in x0..x1 {
            sum += f(y * w + x);
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

/// Mean absolute difference of two gray frames over a region.
pub fn diff(w: usize, h: usize, a: &[u8], b: &[u8], r: Rect) -> f64 {
    region_mean(w, h, r, |i| u64::from(a[i].abs_diff(b[i])))
}

/// Mean gray of a region.
pub fn mean(w: usize, h: usize, a: &[u8], r: Rect) -> f64 {
    region_mean(w, h, r, |i| u64::from(a[i]))
}

/// One frame as mpv shows it at `start`, gray and upright; `extra` are mpv options (the editor's
/// filters and tracks).
pub fn mpv_frame(ff: &Ffmpeg, src: &Path, extra: &[String], start: f64, dir: &Path) -> Vec<u8> {
    let out = tempfile::tempdir_in(dir).unwrap();
    let run = mpv()
        .args([
            "--no-config",
            "--really-quiet",
            "--ao=null",
            "--vo=image",
            "--vo-image-format=png",
            "--frames=1",
            "--hr-seek=yes",
        ])
        .arg(format!("--start={start}"))
        .arg(format!("--vo-image-outdir={}", out.path().display()))
        .args(extra)
        .arg(src)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let png = out.path().join("00000001.png");
    ffmpeg_out(
        ff,
        &["-i", s(&png), "-vf", "format=gray", "-f", "rawvideo", "-"],
    )
}

// ---- sound ----

/// f32 samples from ffmpeg's raw output.
fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The left side of the first audio stream of `path`, mono f32 at [`RATE`], lined up by
/// timestamps so that sample 0 is the moment the picture starts (as a player lines them up: an
/// MPEG-TS file keeps the AAC encoder's priming before it, an MP4 hides it with an edit list).
pub fn samples(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    let index = index_of(ff, path);
    let start = index.main_video().map_or(0.0, |v| {
        let tb = index.streams[v].time_base.unwrap();
        tb.secs(index.packets[v].iter().map(|p| p.pts).min().unwrap())
    });
    let align = format!(
        "aresample=async=1:min_hard_comp=0.001:first_pts={},pan=mono|c0=c0",
        (start * f64::from(RATE)).round() as i64
    );
    let rate = RATE.to_string();
    floats(&ffmpeg_out(
        ff,
        &[
            "-copyts",
            "-i",
            s(path),
            "-map",
            "0:a:0",
            "-af",
            &align,
            "-ar",
            &rate,
            "-f",
            "f32le",
            "-",
        ],
    ))
}

/// A sound file's first side, mono f32 at [`RATE`] (no lining up).
pub fn samples_of_wav(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    let rate = RATE.to_string();
    floats(&ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-af",
            "pan=mono|c0=c0",
            "-ar",
            &rate,
            "-f",
            "f32le",
            "-",
        ],
    ))
}

/// The amplitude of the `hz` component in `window` seconds centred at `t` (Goertzel).
pub fn amplitude(x: &[f32], hz: f64, t: f64, window: f64) -> f64 {
    let n = (window * f64::from(RATE)) as usize;
    let start = ((t - window / 2.0) * f64::from(RATE)).round().max(0.0) as usize;
    let end = (start + n).min(x.len());
    if end <= start {
        return 0.0;
    }
    let w = 2.0 * std::f64::consts::PI * hz / f64::from(RATE);
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in &x[start..end] {
        let s0 = f64::from(v) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    2.0 * power.max(0.0).sqrt() / (end - start) as f64
}

/// The sound at `t`: (440 Hz, 1000 Hz) amplitudes over 40 ms (the original, a clip).
pub fn heard(x: &[f32], t: f64) -> (f64, f64) {
    (amplitude(x, 440.0, t, 0.04), amplitude(x, 1000.0, t, 0.04))
}

/// The original's 440 Hz alone is heard at `t`.
pub fn assert_original(x: &[f32], t: f64) {
    let (a, b) = heard(x, t);
    assert!(
        a > TONE * 0.8 && b < TONE * 0.05,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}

/// The clip's 1000 Hz alone is heard at `t`.
pub fn assert_clip_alone(x: &[f32], t: f64) {
    let (a, b) = heard(x, t);
    assert!(
        a < TONE * 0.05 && b > TONE * 0.8,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}
