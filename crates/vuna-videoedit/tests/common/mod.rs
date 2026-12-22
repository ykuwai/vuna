//! What the end to end tests share: finding ffmpeg, making clips with lavfi, exporting, and
//! reading pictures and sound back. Each test file uses a part of it.
//!
//! Spawning processes is what these tests spend their time on, so the same work is not done
//! twice: ffmpeg is found once per test binary ([`tools`]), a file is probed once while it is
//! unchanged ([`probe`]), and every clip made from a recipe is made once and kept in the build's
//! temporary folder under a name that comes from the recipe and the ffmpeg version ([`made`]);
//! a test gets its own copy in its own folder (APFS and other copy-on-write file systems clone
//! it), which it may rename, cut next to or remove.
#![allow(dead_code)]

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use vuna_videoedit::mask::Rect;
use vuna_videoedit::{
    Backend, CancelFlag, ExportError, ExportPlan, ExportRequest, ExportResult, Ffmpeg, Mask,
    MediaIndex, Picture, PlanOptions, Precision, StreamKind, plan_with_masks,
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

// ---- tools ----

/// The ffmpeg found, when it has libx264 and aac; `None` (with a note) skips the test.
pub fn tools() -> Option<Ffmpeg> {
    tools_with(&["libx264", "aac"])
}

/// The ffmpeg found (looked for once per test binary), when it has every encoder in `needs`.
/// A test that cannot run says so ([`vuna_core::tools_missing`]: a failure with
/// `VUNA_REQUIRE_TOOLS=1`).
pub fn tools_with(needs: &[&str]) -> Option<Ffmpeg> {
    static FOUND: OnceLock<Result<Ffmpeg, String>> = OnceLock::new();
    let ff = match FOUND.get_or_init(|| Ffmpeg::locate(None).map_err(|e| e.to_string())) {
        Ok(ff) => ff.clone(),
        Err(e) => {
            vuna_core::tools_missing(e);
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
    // The export as vuna.app's own ffmpeg makes it (no libx264: Apple's encoder): the sources
    // are still made with libx264, only the export does without it.
    let mut ff = ff;
    if std::env::var_os("VUNA_TEST_WITHOUT_X264").is_some_and(|v| v == "1") {
        ff.caps.libx264 = false;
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

/// Whether mpv runs here (looked at once; the player tests skip themselves without it).
pub fn has_mpv() -> bool {
    static RUNS: OnceLock<bool> = OnceLock::new();
    let ok = *RUNS.get_or_init(|| mpv().arg("--version").output().is_ok());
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

// ---- clips, made once ----

/// Where the clips made from recipes are kept between tests and runs (the build's temporary
/// folder, which `cargo clean` empties).
pub fn cache_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vuna-e2e-clips");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn hash_of(parts: &[&[u8]]) -> u64 {
    let mut h = DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

/// The clip of `recipe` (anything that decides what it holds; the ffmpeg version is added):
/// made by `make` into the path it is given the first time, kept in [`cache_dir`], and copied
/// into `dir` as `name` for the test.
pub fn cached(
    ff: &Ffmpeg,
    dir: &Path,
    name: &str,
    recipe: &[&[u8]],
    make: impl FnOnce(&Path),
) -> PathBuf {
    static MAKING: Mutex<()> = Mutex::new(());
    let version = format!("{:?} {}", ff.caps.version, ff.ffmpeg.display());
    let mut parts = recipe.to_vec();
    parts.push(version.as_bytes());
    let ext = Path::new(name)
        .extension()
        .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    let kept = cache_dir().join(format!("{:016x}{ext}", hash_of(&parts)));
    {
        let _one = MAKING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !kept.exists() {
            // Made under another name and renamed when whole: a test that stops halfway (or
            // another test binary at the same moment) never leaves half a clip under its name.
            let part = cache_dir().join(format!(
                "{:016x}.part-{}{ext}",
                hash_of(&parts),
                std::process::id()
            ));
            make(&part);
            std::fs::rename(&part, &kept).unwrap();
        }
    }
    let out = dir.join(name);
    std::fs::copy(&kept, &out).unwrap();
    out
}

/// A small text file of the recipes (chapters, subtitles) kept with the clips as `name`, so a
/// recipe that names it is the same every time.
pub fn kept_text(name: &str, text: &str) -> PathBuf {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = cache_dir().join(name);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
        let part = cache_dir().join(format!("{name}.part-{}", std::process::id()));
        std::fs::write(&part, text).unwrap();
        std::fs::rename(&part, &path).unwrap();
    }
    path
}

/// `ffmpeg args... <file>`, made once ([`cached`]) and copied into `dir` as `name`. The
/// arguments must not name files of the test's own folder (they would never be the same).
pub fn made(ff: &Ffmpeg, dir: &Path, name: &str, args: &[&str]) -> PathBuf {
    let recipe: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
    cached(ff, dir, name, &recipe, |out| {
        let mut all = args.to_vec();
        all.push(s(out));
        ffmpeg(ff, &all);
    })
}

/// `ffmpeg before... -i src after... <file>`: a clip made from another one (its bytes are part
/// of the recipe), once, into `dir` as `name`.
pub fn derived(
    ff: &Ffmpeg,
    dir: &Path,
    name: &str,
    src: &Path,
    before: &[&str],
    after: &[&str],
) -> PathBuf {
    let bytes = std::fs::read(src).unwrap();
    let mut recipe: Vec<&[u8]> = vec![&bytes, b"-i"];
    recipe.extend(before.iter().map(|a| a.as_bytes()));
    recipe.push(b"--");
    recipe.extend(after.iter().map(|a| a.as_bytes()));
    cached(ff, dir, name, &recipe, |out| {
        let mut all = before.to_vec();
        all.extend(["-i", s(src)]);
        all.extend(after);
        all.push(s(out));
        ffmpeg(ff, &all);
    })
}

/// Encodes `inputs` (ffmpeg input options) with [`X264`] and `extra` into `out` (MPEG-TS for a
/// `.ts` name), once ([`made`]).
pub fn encode(ff: &Ffmpeg, out: &Path, inputs: &[&str], extra: &[&str]) -> PathBuf {
    let mut args: Vec<&str> = inputs.to_vec();
    args.extend(X264);
    args.extend(extra);
    if out.extension().is_some_and(|e| e == "ts") {
        args.extend(["-f", "mpegts"]);
    }
    let name = out.file_name().unwrap().to_str().unwrap();
    made(ff, out.parent().unwrap(), name, &args)
}

/// `src` copied into `out` with a display rotation (counter clockwise degrees).
pub fn rotated(ff: &Ffmpeg, src: &Path, rotation: i32, out: &Path) -> PathBuf {
    let r = rotation.to_string();
    let name = out.file_name().unwrap().to_str().unwrap();
    derived(
        ff,
        out.parent().unwrap(),
        name,
        src,
        &["-display_rotation", &r],
        &["-c", "copy"],
    )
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
    let tone = format!("sine=f={hz}:r={RATE}:d={secs}");
    made(
        ff,
        dir,
        name,
        &["-f", "lavfi", "-i", &tone, "-c:a", "pcm_s16le"],
    )
}

/// The main video of the mask and overlay tests, as `clip.{container}`: 640x360 30 fps
/// ([`PATTERN`]), 20 s ([`X264`]), AAC (a 440 Hz tone, or silence); `rotation` a display
/// rotation (counter clockwise degrees) or 0.
pub fn pattern_clip(
    ff: &Ffmpeg,
    dir: &Path,
    container: &str,
    rotation: i32,
    silent: bool,
) -> PathBuf {
    let sound = if silent {
        "anullsrc=r=48000:cl=stereo:d=20"
    } else {
        "sine=f=440:r=48000:d=20"
    };
    let name = format!("clip.{container}");
    let base = if rotation == 0 {
        name.clone()
    } else {
        format!("base.{container}")
    };
    let base = encode(
        ff,
        &dir.join(base),
        &["-f", "lavfi", "-i", PATTERN, "-f", "lavfi", "-i", sound],
        &["-t", "20", "-c:a", "aac"],
    );
    if rotation == 0 {
        return base;
    }
    rotated(ff, &base, rotation, &dir.join(name))
}

// ---- probing, once per unchanged file ----

/// What ffprobe says about `path`, read once while the file stays as it is (its length and
/// time of change): exports, pictures and sounds read back from the same file share it.
pub fn probe(ff: &Ffmpeg, path: &Path) -> Arc<MediaIndex> {
    type Probes = HashMap<PathBuf, (u64, SystemTime, Arc<MediaIndex>)>;
    static PROBES: OnceLock<Mutex<Probes>> = OnceLock::new();
    let probes = PROBES.get_or_init(Default::default);
    let meta = std::fs::metadata(path).unwrap();
    let stamp = (meta.len(), meta.modified().unwrap());
    if let Some((len, at, index)) = probes.lock().unwrap().get(path)
        && (*len, *at) == stamp
    {
        return index.clone();
    }
    let index = Arc::new(ff.probe(path, &CancelFlag::new()).unwrap());
    probes
        .lock()
        .unwrap()
        .insert(path.to_path_buf(), (stamp.0, stamp.1, index.clone()));
    index
}

pub fn index_of(ff: &Ffmpeg, path: &Path) -> MediaIndex {
    (*probe(ff, path)).clone()
}

// ---- exports ----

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
    let index = probe(ff, src);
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

/// [`try_export`] in `precision`, the plan's other options (the sound, the overlays, the tail)
/// set by `tweak`.
pub fn try_export_with(
    ff: &Ffmpeg,
    src: &Path,
    dest: Option<&Path>,
    keep: &[(f64, f64)],
    precision: Precision,
    masks: &[Mask],
    tweak: impl FnOnce(&mut PlanOptions),
) -> Result<Case, ExportError> {
    let mut options = PlanOptions {
        precision,
        ..PlanOptions::default()
    };
    tweak(&mut options);
    try_export(ff, src, dest, keep, &options, masks)
}

/// [`try_export_with`] into `dest`, which must succeed.
pub fn export_with(
    ff: &Ffmpeg,
    src: &Path,
    dest: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    masks: &[Mask],
    tweak: impl FnOnce(&mut PlanOptions),
) -> Case {
    try_export_with(ff, src, Some(dest), keep, precision, masks, tweak)
        .unwrap_or_else(|e| panic!("export: {e}"))
}

/// Where the source moment `t` lands in the output of `plan` (seconds).
pub fn out_time(plan: &ExportPlan, t: f64) -> f64 {
    for k in &plan.kept {
        if t >= k.effective.0 && t < k.effective.1 {
            return k.out_start + (t - k.effective.0);
        }
    }
    panic!("{t} is not kept");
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
/// frames: that is about the muxer, not the file's pictures. A complaint that this ffmpeg also
/// makes about an Opus file it has just encoded itself is about its decoder, not the file
/// ([`opus_decoder_noise`]).
pub fn decode_errors(ff: &Ffmpeg, path: &Path) -> String {
    let (_, _, err) = run(ff, &["-i", s(path), "-f", "null", "-"]);
    let noise = opus_decoder_noise(ff);
    String::from_utf8_lossy(&err)
        .lines()
        .filter(|l| !l.contains("non monotonically increasing dts"))
        .filter(|l| !noise.iter().any(|n| l.ends_with(n.as_str())))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// What this ffmpeg prints, past the `[opus @ 0x…]` prefix, when it decodes an Opus file it
/// has just made with libopus. ffmpeg 8.0 (Ubuntu 26.04) says "Error parsing Opus packet
/// header." at the end of every such file.
fn opus_decoder_noise(ff: &Ffmpeg) -> &'static [String] {
    static NOISE: OnceLock<Vec<String>> = OnceLock::new();
    NOISE.get_or_init(|| {
        if !ff.caps.libopus {
            return Vec::new();
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("reference.webm");
        let (made, _, _) = run(
            ff,
            &["-f", "lavfi", "-i", "sine=d=2", "-c:a", "libopus", s(&file)],
        );
        if !made {
            return Vec::new();
        }
        let (_, _, err) = run(ff, &["-i", s(&file), "-f", "null", "-"]);
        String::from_utf8_lossy(&err)
            .lines()
            .filter_map(|l| l.strip_prefix("[opus @ "))
            .filter_map(|l| l.split_once("] ").map(|(_, msg)| format!("] {msg}")))
            .collect()
    })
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
    let index = probe(ff, path);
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
pub fn floats(bytes: &[u8]) -> Vec<f32> {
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
    let index = probe(ff, path);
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

/// One side of the first sound stream of `path` (`side` 0 left, 1 right), mono f32 at [`RATE`]
/// (no lining up).
pub fn side_of(ff: &Ffmpeg, path: &Path, side: usize) -> Vec<f32> {
    let pan = format!("pan=mono|c0=c{side}");
    let rate = RATE.to_string();
    floats(&ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:a:0",
            "-af",
            &pan,
            "-ar",
            &rate,
            "-f",
            "f32le",
            "-",
        ],
    ))
}

/// A sound file's first side ([`side_of`]).
pub fn samples_of_wav(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    side_of(ff, path, 0)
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

/// The edge of a take: the moment the 1000 Hz tone reaches half its level, searched in 0.5 ms
/// steps around `near` with 4 ms windows.
pub fn onset(x: &[f32], near: f64) -> f64 {
    let mut t = near - 0.03;
    while t < near + 0.03 {
        if amplitude(x, 1000.0, t, 0.004) > TONE * 0.5 {
            return t;
        }
        t += 0.0005;
    }
    panic!("no onset near {near}");
}
