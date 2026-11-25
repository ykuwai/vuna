//! Joining several videos into one file, in the order given.
//!
//! When every video has the same picture and the same sound (codec, size, frame rate, pixel
//! format, turn, colour and the encoder's parameter sets; sample rate and channels), the join is
//! a copy: ffmpeg's concat demuxer writes the streams as they are, so nothing is decoded and
//! nothing is lost. An MP4 track keeps one set of parameters, the first video's: copied next to
//! other parameters, later pictures decode to rubbish, so those videos are never copied.
//!
//! Otherwise the videos are made again, one at a time, into uniform pieces that are then copied
//! together: one decoder at a time however many videos there are, a video that cannot be read is
//! named, and the sound is encoded once over the whole join so the seams have no gaps. The
//! picture is fitted to a canvas the shape most of the videos have (black bars on the others) at
//! the highest frame rate among them, 24 to 60; a video's picture decides how long it lasts, and
//! a video without sound gets silence for its length.
//!
//! The new file is written to a temporary file in the destination folder and published under a
//! name that did not exist, as the editor's export does; nothing here touches the videos joined.

use crate::backend::{CancelFlag, ExportError};
use crate::ffmpeg::{
    Ffmpeg, TempFiles, command, run_capture, run_ffmpeg, run_ffmpeg_watched, scratch_path,
};
use crate::leftovers::TempLedger;
use crate::naming;
use serde::Deserialize;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Making the pieces takes the progress bar this far; putting them together the rest.
const PIECES_END: f64 = 0.95;
/// A piece that makes no progress for this long is given up: a drive that went away or a decoder
/// that hung would otherwise leave the join running for ever.
const STALL: Duration = Duration::from_secs(300);
/// Room kept free on top of what the join is expected to write.
const SPARE_BYTES: u64 = 64 << 20;
/// How much of the join must be made before its total size is judged from what was written.
const PROJECT_FROM: f64 = 0.3;
/// A stream this much longer than the picture cannot be copied: the next video would start late
/// and the picture stand still until it does.
const UNBALANCED_SECONDS: f64 = 0.5;

/// How the new file was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinMode {
    /// The streams were copied as they are.
    Copied,
    /// The videos were made again to fit each other.
    Encoded,
}

/// What a finished join made.
#[derive(Clone, Debug)]
pub struct Joined {
    pub path: PathBuf,
    pub mode: JoinMode,
}

/// What looking at the videos found, for the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinLook {
    /// The pictures and sounds fit each other: the join only copies them.
    pub copy: bool,
    /// Some video has more sounds than one, or subtitles; the join keeps the first picture and
    /// the first sound of each.
    pub drops: bool,
}

/// A join to make.
#[derive(Clone, Debug)]
pub struct JoinRequest {
    /// The videos, in the order they play.
    pub inputs: Vec<PathBuf>,
    /// The folder the new file goes to.
    pub dest_dir: PathBuf,
    /// The name of the new file without its extension; `None` names it after the first video.
    pub name: Option<String>,
    /// Where the temporary files next to the new one are noted, for a crash to leave none.
    pub ledger: TempLedger,
}

/// What matters of one video to tell whether it can be copied next to the others.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    video: Option<VideoLook>,
    audio: Option<AudioLook>,
    /// How long the file says it is: the longest of its streams.
    seconds: f64,
    /// How long the picture lasts (the file's length when the picture does not say).
    picture_seconds: f64,
    /// The sound goes on well after the picture.
    unbalanced: bool,
    format: String,
    /// The video has more than the first picture and the first sound (other sounds, subtitles):
    /// a join keeps only those two.
    extra: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct VideoLook {
    codec: String,
    profile: String,
    level: i64,
    width: u32,
    height: u32,
    pix_fmt: String,
    /// The frame rate in thousandths of a frame per second.
    rate_milli: i64,
    sar: String,
    rotation: i64,
    field_order: String,
    color_space: String,
    color_primaries: String,
    color_transfer: String,
    color_range: String,
    /// A hash of the encoder's parameter sets (SPS, PPS ...).
    parameters: String,
}

#[derive(Clone, Debug, PartialEq)]
struct AudioLook {
    codec: String,
    /// `LC`, `HE-AACv2` ...: copied next to each other they would play wrong.
    profile: String,
    sample_rate: u32,
    channels: u32,
}

#[derive(Deserialize, Default)]
struct Probe {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    #[serde(default)]
    format: ProbeFormat,
}

#[derive(Deserialize, Default)]
struct ProbeFormat {
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    format_name: String,
}

#[derive(Deserialize, Default)]
struct ProbeStream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    level: i64,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    pix_fmt: String,
    #[serde(default)]
    r_frame_rate: String,
    #[serde(default)]
    avg_frame_rate: String,
    #[serde(default)]
    sample_aspect_ratio: String,
    #[serde(default)]
    field_order: String,
    #[serde(default)]
    color_space: String,
    #[serde(default)]
    color_primaries: String,
    #[serde(default)]
    color_transfer: String,
    #[serde(default)]
    color_range: String,
    #[serde(default)]
    extradata_hash: String,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    sample_rate: String,
    #[serde(default)]
    channels: u32,
    #[serde(default)]
    disposition: Disposition,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    #[serde(default)]
    tags: Tags,
}

#[derive(Deserialize, Default)]
struct Disposition {
    #[serde(default)]
    attached_pic: i64,
}

#[derive(Deserialize, Default)]
struct SideData {
    #[serde(default)]
    rotation: Option<f64>,
}

#[derive(Deserialize, Default)]
struct Tags {
    #[serde(default)]
    rotate: Option<String>,
}

/// A fraction such as `30000/1001` in thousandths.
fn rate_milli(text: &str) -> i64 {
    let Some((n, d)) = text.split_once('/') else {
        return 0;
    };
    match (n.trim().parse::<f64>(), d.trim().parse::<f64>()) {
        (Ok(n), Ok(d)) if d > 0.0 => (n / d * 1000.0).round() as i64,
        _ => 0,
    }
}

fn look_of(probe: Probe) -> Look {
    let picture = probe
        .streams
        .iter()
        .find(|s| s.codec_type == "video" && s.disposition.attached_pic == 0);
    let sound = probe.streams.iter().find(|s| s.codec_type == "audio");
    let length = |s: &ProbeStream| {
        s.duration
            .as_deref()
            .and_then(|d| d.parse::<f64>().ok())
            .filter(|d| *d > 0.0)
    };
    let picture_length = picture.and_then(length);
    let sound_length = sound.and_then(length);
    let unbalanced = matches!(
        (picture_length, sound_length),
        (Some(p), Some(a)) if a - p > UNBALANCED_SECONDS
    );
    let video = picture.map(|s| {
        let turn = s
            .side_data_list
            .iter()
            .find_map(|d| d.rotation)
            .or_else(|| s.tags.rotate.as_deref().and_then(|r| r.parse().ok()))
            .unwrap_or(0.0);
        let rate = match rate_milli(&s.avg_frame_rate) {
            0 => rate_milli(&s.r_frame_rate),
            r => r,
        };
        VideoLook {
            codec: s.codec_name.clone(),
            profile: s.profile.clone(),
            level: s.level,
            width: s.width,
            height: s.height,
            pix_fmt: s.pix_fmt.clone(),
            rate_milli: rate,
            sar: s.sample_aspect_ratio.clone(),
            rotation: (turn.round() as i64).rem_euclid(360),
            field_order: s.field_order.clone(),
            color_space: s.color_space.clone(),
            color_primaries: s.color_primaries.clone(),
            color_transfer: s.color_transfer.clone(),
            color_range: s.color_range.clone(),
            parameters: s.extradata_hash.clone(),
        }
    });
    let audio = sound.map(|s| AudioLook {
        codec: s.codec_name.clone(),
        profile: s.profile.clone(),
        sample_rate: s.sample_rate.parse().unwrap_or(0),
        channels: s.channels,
    });
    let count = |kind: &str| {
        probe
            .streams
            .iter()
            .filter(|s| s.codec_type == kind && s.disposition.attached_pic == 0)
            .count()
    };
    let extra = count("video") > 1 || count("audio") > 1 || count("subtitle") > 0;
    let seconds = probe
        .format
        .duration
        .as_deref()
        .and_then(|d| d.parse().ok())
        .unwrap_or(0.0);
    Look {
        extra,
        video,
        audio,
        seconds,
        picture_seconds: picture_length.unwrap_or(seconds),
        unbalanced,
        format: probe.format.format_name,
    }
}

/// The same picture: everything equal, the frame rate within one percent (a phone's variable
/// frame rate averages a thousandth differently from one clip to the next).
fn alike(a: &VideoLook, b: &VideoLook) -> bool {
    let near = (a.rate_milli - b.rate_milli).abs() * 100 <= a.rate_milli.max(b.rate_milli);
    near && VideoLook {
        rate_milli: b.rate_milli,
        ..a.clone()
    } == *b
}

/// Whether the videos can be joined by copying: the same picture and the same sound in each.
fn same_streams(looks: &[Look]) -> bool {
    let Some(first) = looks.first() else {
        return false;
    };
    let Some(picture) = &first.video else {
        return false;
    };
    looks.iter().all(|l| {
        !l.unbalanced
            && l.audio == first.audio
            && l.video.as_ref().is_some_and(|v| alike(picture, v))
    })
}

fn probe(ffmpeg: &Ffmpeg, path: &Path, cancel: &CancelFlag) -> Result<Look, ExportError> {
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-show_streams",
        "-show_format",
        "-show_data_hash",
        "sha256",
        "-of",
        "json",
    ]
    .iter()
    .map(OsString::from)
    .chain(std::iter::once(path.as_os_str().to_owned()))
    .collect();
    let text = run_capture(&ffmpeg.ffprobe, &args, cancel)?;
    let probe: Probe = serde_json::from_str(&text)
        .map_err(|e| ExportError::Probe(format!("{}: {e}", path.display())))?;
    Ok(look_of(probe))
}

/// A line of a concat list: the path in single quotes, a quote inside it as `'\''`.
fn list_line(path: &Path) -> String {
    let text = path.to_string_lossy();
    // Windows paths are read with forward slashes; on other systems a backslash is a letter.
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    };
    let text = text.replace('\'', "'\\''");
    format!("file '{text}'\n")
}

/// The scratch file with the list of videos for the concat demuxer.
fn list_text(inputs: &[PathBuf]) -> String {
    inputs.iter().map(|p| list_line(p)).collect()
}

/// The stretch of a picture with non-square pixels (`4:3` is 1.33), 1 for square or unknown ones.
fn stretch(sar: &str) -> f64 {
    let Some((n, d)) = sar.split_once(':') else {
        return 1.0;
    };
    match (n.parse::<f64>(), d.parse::<f64>()) {
        (Ok(n), Ok(d)) if n > 0.0 && d > 0.0 => n / d,
        _ => 1.0,
    }
}

/// The size a picture is shown at: turned, and its pixels made square.
fn shown_size(v: &VideoLook) -> (f64, f64) {
    let w = f64::from(v.width) * stretch(&v.sar);
    let h = f64::from(v.height);
    if v.rotation == 90 || v.rotation == 270 {
        (h, w)
    } else {
        (w, h)
    }
}

/// The canvas of a join that is made again. The shape most of the videos have, and of those the
/// largest width and height: taking both from all of them would make a square of one landscape
/// and one portrait video, with four black bars on each. Equal numbers go by the area shown.
fn canvas(looks: &[Look]) -> (u32, u32) {
    let sizes: Vec<(f64, f64)> = looks
        .iter()
        .filter_map(|l| l.video.as_ref())
        .map(shown_size)
        .collect();
    let area = |wanted: &dyn Fn(&(f64, f64)) -> bool| -> (usize, f64) {
        let of: Vec<_> = sizes.iter().filter(|s| wanted(s)).collect();
        (of.len(), of.iter().map(|(w, h)| w * h).sum())
    };
    let (wide, wide_area) = area(&|(w, h)| w > h);
    let (tall, tall_area) = area(&|(w, h)| h > w);
    let use_wide = (wide, wide_area) >= (tall, tall_area);
    let pool: Vec<_> = sizes
        .iter()
        .filter(|(w, h)| if use_wide { w >= h } else { h >= w })
        .collect();
    let longest = |f: &dyn Fn(&(f64, f64)) -> f64| pool.iter().map(|s| f(s)).fold(0.0, f64::max);
    let even = |v: f64| (v.round() as u32).max(2) & !1;
    (even(longest(&|s| s.0)), even(longest(&|s| s.1)))
}

/// The frame rate of a join that is made again: the highest among the videos, in thousandths,
/// from 24 to 60. One slow-motion video must not make the whole join 240 frames a second, and a
/// video that does not say counts for nothing.
/// Apple's encoder for the pieces of a join (vuna.app's own ffmpeg has no libx264): the same
/// settings for every piece, so their parameter sets come out the same and they can be copied one
/// after the other. A bit rate for the size and frame rate (Apple's encoder aims at one, not at a
/// quality), always made by the hardware encoder (a software one writes other parameter sets),
/// and told that frames come before and after each piece.
fn videotoolbox_piece_args(size: (u32, u32), rate_milli: i64) -> Vec<String> {
    let fps = if rate_milli > 0 {
        rate_milli as f64 / 1000.0
    } else {
        30.0
    };
    // About 0.12 bits a pixel: 7.5 Mbit/s for 1080p at 30 frames a second.
    let bits = (f64::from(size.0) * f64::from(size.1) * fps * 0.12).max(1e6);
    [
        "-c:v",
        "h264_videotoolbox",
        "-b:v",
        &(bits as u64).to_string(),
        "-profile:v",
        "high",
        "-bf",
        "0",
        "-frames_before",
        "1",
        "-frames_after",
        "1",
        "-pix_fmt",
        "yuv420p",
    ]
    .map(String::from)
    .to_vec()
}

fn target_rate(looks: &[Look]) -> i64 {
    let highest = looks
        .iter()
        .filter_map(|l| l.video.as_ref())
        .map(|v| v.rate_milli)
        .max()
        .unwrap_or(0);
    if highest > 0 {
        highest.clamp(24_000, 60_000)
    } else {
        30_000
    }
}

/// How `scale` brings an HDR video down to SDR (BT.709), or nothing for a video that is SDR
/// already. The HDR clips of a phone are HLG (also under Dolby Vision) or PQ in BT.2020; read as
/// SDR they come out grey and flat beside the others. The transfer is converted with SDR white
/// kept where it was, so they look as bright as the SDR videos; what is brighter than that
/// white is clipped.
fn to_sdr(v: &VideoLook) -> String {
    let transfer = match v.color_transfer.as_str() {
        t @ ("smpte2084" | "arib-std-b67") => t,
        _ => return String::new(),
    };
    // Only names `scale` knows go into the graph; HDR without a gamut said is BT.2020.
    let primaries = match v.color_primaries.as_str() {
        p @ ("bt2020" | "bt709" | "smpte432" | "smpte431") => p,
        _ => "bt2020",
    };
    format!(
        ":in_transfer={transfer}:in_primaries={primaries}:out_transfer=bt709:out_primaries=bt709"
    )
}

/// The filter graph that fits one video to the canvas and gives it sound of the join's format,
/// or silence. `sound`: some video of the join has sound, so every piece needs it. `sdr`: this
/// ffmpeg's `scale` can bring HDR down to SDR ([`to_sdr`]).
fn piece_graph(look: &Look, (w, h): (u32, u32), rate: i64, sound: bool, sdr: bool) -> String {
    let v = look.video.as_ref().expect("a join needs a picture");
    let tone = if sdr { to_sdr(v) } else { String::new() };
    let mut chain = String::new();
    if matches!(v.field_order.as_str(), "tt" | "bb" | "tb" | "bt") {
        chain.push_str("bwdif,");
    }
    let s = stretch(&v.sar);
    // Scaling only looks at the pixels: stretched pictures are made square first. (A turned one
    // has its stretch turned as well, which `scale` here would not know.)
    if (s - 1.0).abs() > 0.001 && (v.rotation == 0 || v.rotation == 180) {
        chain.push_str(&format!("scale=trunc(iw*{s:.6}/2)*2:ih,setsar=1,"));
    }
    // The encoder writes the colours the frames carry, not the ones asked of it: every piece's
    // frames are marked BT.709 alike, or an HDR piece's headers would differ from the others'
    // and the pieces could not be copied together.
    let mut graph = format!(
        "[0:V:0]{chain}scale={w}:{h}:force_original_aspect_ratio=decrease:\
         out_color_matrix=bt709:out_range=tv{tone},pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,\
         fps={rate}/1000,format=yuv420p,\
         setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709[v]"
    );
    if sound {
        graph.push_str(if look.audio.is_some() {
            ";[0:a:0]aresample=48000:async=1:first_pts=0,\
             aformat=sample_fmts=s16:channel_layouts=stereo,apad[a]"
        } else {
            ";anullsrc=r=48000:cl=stereo,aformat=sample_fmts=s16[a]"
        });
    }
    graph
}

/// What the rest of a join will still need, judged from the part already written: the pieces not
/// made yet, a whole copy of them for the finished file, and some room.
fn bytes_still_needed(written: u64, fraction: f64) -> u64 {
    let whole = written as f64 / fraction.max(0.01);
    let to_come = (whole - written as f64).max(0.0);
    (to_come + whole) as u64 + SPARE_BYTES
}

/// How much shorter than expected the new file may be. Clips round their lengths a little each;
/// a video left out is more than this, however long the join.
fn allowed_shortfall(videos: usize) -> f64 {
    0.5 + 0.1 * videos as f64
}

/// Which video went wrong, for what the person is told. Stopping and a full disk are about the
/// join, not about one video.
fn of_clip(index: usize, total: usize, path: &Path, e: ExportError) -> ExportError {
    match e {
        ExportError::Cancelled | ExportError::NoSpace { .. } | ExportError::Io { .. } => e,
        other => ExportError::Clip {
            index: index + 1,
            total,
            path: path.to_path_buf(),
            source: Box::new(other),
        },
    }
}

fn io_error(op: &'static str, path: &Path, source: io::Error) -> ExportError {
    ExportError::Io {
        op,
        path: path.to_path_buf(),
        source,
    }
}

impl Ffmpeg {
    /// What the sheet should say before the join: whether the videos only need copying, and
    /// whether the join leaves out streams of some of them. A video that cannot be read counts as
    /// different (the join then reports it).
    pub fn inspect_join(&self, inputs: &[PathBuf], cancel: &CancelFlag) -> JoinLook {
        let looks: Result<Vec<Look>, ExportError> =
            inputs.iter().map(|p| probe(self, p, cancel)).collect();
        match looks {
            Ok(l) => JoinLook {
                copy: same_streams(&l),
                drops: l.iter().any(|l| l.extra),
            },
            Err(_) => JoinLook {
                copy: false,
                drops: false,
            },
        }
    }

    /// Joins `request.inputs` into one new file and publishes it. `progress` gets 0 to 1.
    pub fn join(
        &self,
        request: &JoinRequest,
        progress: &mut dyn FnMut(f64),
        cancel: &CancelFlag,
    ) -> Result<Joined, ExportError> {
        if request.inputs.len() < 2 {
            return Err(ExportError::Unsupported(
                "joining needs at least two videos".into(),
            ));
        }
        // A line break in a name would end its line of the concat list and start another.
        if let Some(p) = request
            .inputs
            .iter()
            .find(|p| p.to_string_lossy().contains(['\n', '\r']))
        {
            return Err(ExportError::Unsupported(format!(
                "{} has a line break in its name",
                p.display()
            )));
        }
        let mut looks = Vec::with_capacity(request.inputs.len());
        let count = request.inputs.len();
        for (i, path) in request.inputs.iter().enumerate() {
            let look = probe(self, path, cancel).map_err(|e| of_clip(i, count, path, e))?;
            if look.video.is_none() {
                return Err(of_clip(
                    i,
                    count,
                    path,
                    ExportError::Unsupported("it has no picture".into()),
                ));
            }
            looks.push(look);
        }
        let copy = same_streams(&looks);
        let first = &request.inputs[0];
        let container = if copy {
            naming::container_for(first, &looks[0].format)
        } else {
            naming::container_for(&first.with_extension("mp4"), "mp4")
        };
        if !copy && !((self.caps.libx264 || self.caps.h264_videotoolbox) && self.caps.aac) {
            return Err(ExportError::Unsupported(
                "this ffmpeg has no libx264 or aac encoder to join videos that differ".into(),
            ));
        }
        let total: f64 = looks
            .iter()
            .map(|l| if copy { l.seconds } else { l.picture_seconds })
            .sum::<f64>()
            .max(0.001);

        let dir = &request.dest_dir;
        let stem = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let own = first
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "video".into());
                format!("{own}_joined")
            });
        let first_name = naming::named_file(&stem, &container.extension, 1);
        let mut files = TempFiles::new(request.ledger.clone());
        let tmp = match vuna_edit::create_temp_file(dir, &first_name) {
            Ok((path, _)) => {
                files.add_noted(path.clone());
                path
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                return Err(ExportError::ReadOnly(dir.clone()));
            }
            Err(e) => return Err(io_error("create a temporary file in", dir, e)),
        };

        // Copying needs about the size of the videos; making them again at most a good deal more.
        let sizes: u64 = request
            .inputs
            .iter()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        let needed = if copy { sizes } else { sizes.saturating_mul(2) } + (1 << 20);
        if let Some(available) = crate::ffmpeg::free_space(dir)
            && available < needed
        {
            return Err(ExportError::NoSpace { needed, available });
        }

        progress(0.0);
        let (parts, expected, start) = if copy {
            (request.inputs.clone(), total, 0.0)
        } else {
            let (pieces, seconds) = self.make_pieces(
                request,
                &looks,
                total,
                &first_name,
                &mut files,
                progress,
                cancel,
            )?;
            (pieces, seconds, PIECES_END)
        };

        // A line break in a name would end its line of the concat list and start another.
        if let Some(p) = parts
            .iter()
            .find(|p| p.to_string_lossy().contains(['\n', '\r']))
        {
            return Err(ExportError::Unsupported(format!(
                "{} has a line break in its name",
                p.display()
            )));
        }
        let list = scratch_path("join", "txt");
        files.add(list.clone());
        // A new file only: a name someone else put there first is never written through.
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&list)
            .and_then(|mut f| io::Write::write_all(&mut f, list_text(&parts).as_bytes()));
        written.map_err(|e| io_error("write", &list, e))?;

        let sound = looks.iter().any(|l| l.audio.is_some());
        let mut cmd = command(&self.ffmpeg);
        cmd.args(["-hide_banner", "-y", "-nostdin", "-loglevel", "error"]);
        cmd.args(["-progress", "pipe:1", "-nostats"]);
        // Only files and pipes: a "video" that is really a playlist cannot fetch addresses.
        cmd.args(["-protocol_whitelist", "file,pipe"]);
        cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list);
        // The concat demuxer has no tags of its own: the date and the rest come from the first
        // video, opened again for them.
        cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(first);
        cmd.args(["-map", "0:V:0", "-map", "0:a:0?", "-c:v", "copy"]);
        if copy {
            cmd.args(["-c:a", "copy"]);
        } else if sound {
            // One encoder over the whole join: no gap at the seams.
            cmd.args(["-c:a", "aac", "-b:a", "192k"]);
        }
        if container.mp4_like {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.args(["-map_metadata", "1", "-map_chapters", "-1"]);
        cmd.args(["-f", container.muxer]).arg(&tmp);

        run_ffmpeg(&mut cmd, cancel, &mut |secs| {
            let done = (secs / expected.max(0.001)).clamp(0.0, 1.0);
            progress((start + done * (1.0 - start)).min(0.99));
        })?;
        // ffmpeg may end well on a video it could not read to the end: the file must be as long
        // as the videos together before it is published (and the originals dealt with).
        let made = probe(self, &tmp, cancel)?;
        if made.video.is_none() || expected - made.seconds > allowed_shortfall(count) {
            return Err(ExportError::Unsupported(format!(
                "the joined video is {:.1} s long, the videos together {:.1} s",
                made.seconds, expected
            )));
        }
        let mut published = None;
        for n in 1..=9999 {
            let dest = dir.join(naming::named_file(&stem, &container.extension, n));
            match vuna_edit::publish_new_file(&tmp, &dest) {
                Ok(()) => {
                    published = Some(dest);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error("publish", &dest, e)),
            }
        }
        let path = published.ok_or_else(|| ExportError::NoFreeName(dir.clone()))?;
        progress(1.0);
        Ok(Joined {
            path,
            mode: if copy {
                JoinMode::Copied
            } else {
                JoinMode::Encoded
            },
        })
    }

    /// Makes every video again as a uniform piece next to the new file, one at a time. Returns
    /// the pieces and how long they are together. The picture is made so that the pieces can be
    /// copied one after the other (`stitchable`), the sound stays uncompressed until the end.
    #[allow(clippy::too_many_arguments)]
    fn make_pieces(
        &self,
        request: &JoinRequest,
        looks: &[Look],
        total: f64,
        name: &str,
        files: &mut TempFiles,
        progress: &mut dyn FnMut(f64),
        cancel: &CancelFlag,
    ) -> Result<(Vec<PathBuf>, f64), ExportError> {
        let dir = &request.dest_dir;
        let count = looks.len();
        let size = canvas(looks);
        let rate = target_rate(looks);
        let sound = looks.iter().any(|l| l.audio.is_some());
        let mut pieces = Vec::with_capacity(count);
        let (mut done, mut written, mut made_seconds) = (0.0, 0_u64, 0.0);
        let mut parameters: Option<String> = None;
        for (i, (input, look)) in request.inputs.iter().zip(looks).enumerate() {
            let piece = match vuna_edit::create_temp_file(dir, &format!("{i}-{name}")) {
                Ok((path, _)) => path,
                Err(e) => return Err(io_error("create a temporary file in", dir, e)),
            };
            files.add_noted(piece.clone());

            let mut cmd = command(&self.ffmpeg);
            cmd.args(["-hide_banner", "-y", "-nostdin", "-loglevel", "error"]);
            cmd.args(["-progress", "pipe:1", "-nostats"]);
            cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
                .arg(input);
            cmd.arg("-filter_complex").arg(piece_graph(
                look,
                size,
                rate,
                sound,
                self.caps.scale_transfer,
            ));
            cmd.args(["-map", "[v]"]);
            if sound {
                // The picture decides: sound that goes on after it stops with it.
                cmd.args(["-map", "[a]", "-shortest", "-c:a", "pcm_s16le"]);
            }
            if self.caps.libx264 {
                cmd.args([
                    "-c:v",
                    "libx264",
                    "-crf",
                    "18",
                    "-preset",
                    "medium",
                    "-pix_fmt",
                    "yuv420p",
                    "-x264-params",
                    "stitchable=1",
                ]);
            } else {
                cmd.args(videotoolbox_piece_args(size, rate));
            }
            cmd.args([
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-color_range",
                "tv",
            ]);
            cmd.args(["-map_metadata", "-1", "-map_chapters", "-1"]);
            // MOV and not Matroska, whose whole milliseconds would make the frames uneven.
            cmd.args(["-f", "mov"]).arg(&piece);
            let this = look.picture_seconds;
            run_ffmpeg_watched(&mut cmd, cancel, Some(STALL), &mut |secs| {
                let at = (done + secs.min(this)) / total;
                progress((at * PIECES_END).clamp(0.0, PIECES_END));
            })
            .map_err(|e| of_clip(i, count, input, e))?;

            // A video that breaks off still "works": ffmpeg stops where it can read no more.
            let made = probe(self, &piece, cancel).map_err(|e| of_clip(i, count, input, e))?;
            if this > 0.0 && this - made.seconds > allowed_shortfall(1) {
                return Err(of_clip(
                    i,
                    count,
                    input,
                    ExportError::Unsupported(format!(
                        "only {:.1} s of its {this:.1} s could be read",
                        made.seconds
                    )),
                ));
            }
            // Never to happen with one encoder and these settings; copied, it would be rubbish.
            let own = made.video.map(|v| v.parameters).unwrap_or_default();
            if *parameters.get_or_insert_with(|| own.clone()) != own {
                return Err(ExportError::Unsupported(
                    "the pieces of the join came out different".into(),
                ));
            }
            pieces.push(piece);
            done += this;
            made_seconds += made.seconds;
            written += fs::metadata(pieces.last().expect("just added"))
                .map(|m| m.len())
                .unwrap_or(0);

            // A join that cannot fit stops now, not after hours of making pieces.
            let fraction = done / total;
            if fraction >= PROJECT_FROM
                && i + 1 < count
                && let Some(available) = crate::ffmpeg::free_space(dir)
            {
                let needed = bytes_still_needed(written, fraction);
                if available < needed {
                    return Err(ExportError::NoSpace { needed, available });
                }
            }
        }
        // The finished file is written next to its pieces.
        let needed = written + SPARE_BYTES;
        if let Some(available) = crate::ffmpeg::free_space(dir)
            && available < needed
        {
            return Err(ExportError::NoSpace { needed, available });
        }
        Ok((pieces, made_seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(w: u32, rate: i64, audio: Option<u32>) -> Look {
        Look {
            video: Some(VideoLook {
                codec: "h264".into(),
                profile: "High".into(),
                level: 40,
                width: w,
                height: 1080,
                pix_fmt: "yuv420p".into(),
                rate_milli: rate,
                sar: "1:1".into(),
                rotation: 0,
                field_order: "progressive".into(),
                color_space: "bt709".into(),
                color_primaries: "bt709".into(),
                color_transfer: "bt709".into(),
                color_range: "tv".into(),
                parameters: "same".into(),
            }),
            audio: audio.map(|r| AudioLook {
                codec: "aac".into(),
                profile: "LC".into(),
                sample_rate: r,
                channels: 2,
            }),
            seconds: 2.0,
            picture_seconds: 2.0,
            unbalanced: false,
            format: "mov,mp4,m4a,3gp,3g2,mj2".into(),
            extra: false,
        }
    }

    #[test]
    fn equal_streams_are_copied() {
        assert!(same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1920, 30000, Some(48000))
        ]));
    }

    #[test]
    fn a_different_size_rate_or_sound_is_made_again() {
        assert!(!same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1280, 30000, Some(48000))
        ]));
        assert!(!same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1920, 25000, Some(48000))
        ]));
        assert!(!same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1920, 30000, None)
        ]));
        assert!(!same_streams(&[]));
    }

    #[test]
    fn a_frame_rate_within_one_percent_is_the_same_rate() {
        assert!(same_streams(&[
            look(1920, 29970, Some(48000)),
            look(1920, 29971, Some(48000))
        ]));
        assert!(!same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1920, 25000, Some(48000))
        ]));
    }

    #[test]
    fn another_aac_profile_is_another_sound() {
        let mut other = look(1920, 30000, Some(48000));
        other.audio.as_mut().unwrap().profile = "HE-AACv2".into();
        assert!(!same_streams(&[look(1920, 30000, Some(48000)), other]));
    }

    #[test]
    fn rates_read_as_thousandths() {
        assert_eq!(rate_milli("30000/1001"), 29970);
        assert_eq!(rate_milli("25/1"), 25000);
        assert_eq!(rate_milli("0/0"), 0);
        assert_eq!(rate_milli("30"), 0);
    }

    #[test]
    fn list_lines_quote_the_path() {
        assert_eq!(
            list_line(Path::new("/a/it's.mp4")),
            "file '/a/it'\\''s.mp4'\n"
        );
        // A backslash is part of the name except on Windows, where it is a separator.
        let line = list_line(Path::new("a\\b.mp4"));
        assert_eq!(
            line,
            if cfg!(windows) {
                "file 'a/b.mp4'\n"
            } else {
                "file 'a\\b.mp4'\n"
            }
        );
    }

    #[test]
    fn other_parameter_sets_or_colours_are_never_copied() {
        let mut other = look(1920, 30000, Some(48000));
        other.video.as_mut().unwrap().parameters = "another".into();
        assert!(!same_streams(&[look(1920, 30000, Some(48000)), other]));
        let mut other = look(1920, 30000, Some(48000));
        other.video.as_mut().unwrap().color_transfer = "arib-std-b67".into();
        assert!(!same_streams(&[look(1920, 30000, Some(48000)), other]));
    }

    #[test]
    fn sound_going_on_after_the_picture_is_not_copied() {
        let mut long = look(1920, 30000, Some(48000));
        long.unbalanced = true;
        assert!(!same_streams(&[look(1920, 30000, Some(48000)), long]));
    }

    fn shaped(w: u32, h: u32, rotation: i64) -> Look {
        let mut l = look(w, 30000, None);
        let v = l.video.as_mut().unwrap();
        v.height = h;
        v.rotation = rotation;
        l
    }

    #[test]
    fn the_canvas_is_the_shape_of_most_of_the_videos() {
        // A portrait video first does not make the landscape ones small.
        assert_eq!(
            canvas(&[
                shaped(1080, 1920, 0),
                shaped(1920, 1080, 0),
                shaped(1280, 720, 0)
            ]),
            (1920, 1080)
        );
        // Turned, it counts as it is shown.
        assert_eq!(
            canvas(&[
                shaped(1920, 1080, 90),
                shaped(1920, 1080, 90),
                shaped(1920, 1080, 0)
            ]),
            (1080, 1920)
        );
        // Equal numbers: the larger area.
        assert_eq!(
            canvas(&[shaped(1280, 720, 0), shaped(2160, 3840, 0)]),
            (2160, 3840)
        );
        // Never one landscape and one portrait made into a square.
        let (w, h) = canvas(&[
            shaped(1920, 1080, 0),
            shaped(1920, 1080, 0),
            shaped(1080, 1920, 0),
        ]);
        assert!(w > h);
        // Odd sizes become even.
        assert_eq!(canvas(&[shaped(641, 361, 0)]), (640, 360));
    }

    #[test]
    fn pixels_that_are_not_square_count_at_the_size_shown() {
        let mut l = shaped(720, 576, 0);
        l.video.as_mut().unwrap().sar = "16:11".into();
        assert_eq!(canvas(&[l.clone()]), (1046, 576));
        let g = piece_graph(&l, (1048, 576), 25_000, false, true);
        assert!(
            g.contains("scale=trunc(iw*1.454545/2)*2:ih,setsar=1,"),
            "{g}"
        );
        assert!(
            !piece_graph(&look(1920, 25_000, None), (1920, 1080), 25_000, false, true)
                .contains("trunc")
        );
    }

    #[test]
    fn the_frame_rate_is_the_highest_within_reason() {
        let rate = |rates: &[i64]| {
            target_rate(
                &rates
                    .iter()
                    .map(|r| look(1920, *r, None))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(rate(&[30000, 59940]), 59940);
        assert_eq!(rate(&[240000, 30000]), 60000);
        assert_eq!(rate(&[15000]), 24000);
        assert_eq!(rate(&[0, 0]), 30000);
    }

    #[test]
    fn the_graph_fits_a_video_and_gives_silence_to_a_mute_one() {
        let g = piece_graph(&look(1280, 30000, None), (1920, 1080), 30000, true, true);
        assert!(g.contains("scale=1920:1080"), "{g}");
        assert!(g.contains("anullsrc"), "{g}");
        assert!(g.contains("fps=30000/1000"), "{g}");
        let g = piece_graph(
            &look(1280, 30000, Some(44100)),
            (1920, 1080),
            30000,
            true,
            true,
        );
        assert!(g.contains("aresample=48000") && g.contains("apad"), "{g}");
        assert!(
            !piece_graph(&look(1280, 30000, None), (1920, 1080), 30000, false, true)
                .contains("[a]")
        );
    }

    #[test]
    fn interlaced_pictures_are_made_whole() {
        let mut l = look(1920, 29970, None);
        l.video.as_mut().unwrap().field_order = "tt".into();
        assert!(piece_graph(&l, (1920, 1080), 29970, false, true).contains("bwdif,"));
    }

    #[test]
    fn hdr_is_brought_down_to_sdr_and_sdr_is_left_alone() {
        let sdr = piece_graph(&look(1920, 30000, None), (1920, 1080), 30000, false, true);
        assert!(!sdr.contains("transfer"), "{sdr}");
        let mut hlg = look(1920, 30000, None);
        let v = hlg.video.as_mut().unwrap();
        v.color_transfer = "arib-std-b67".into();
        v.color_primaries = "bt2020".into();
        let g = piece_graph(&hlg, (1920, 1080), 30000, false, true);
        assert!(
            g.contains(
                "out_range=tv:in_transfer=arib-std-b67:in_primaries=bt2020:\
                 out_transfer=bt709:out_primaries=bt709,"
            ),
            "{g}"
        );
        // PQ without its gamut said, and an ffmpeg whose scale cannot convert.
        let mut pq = look(1920, 30000, None);
        let v = pq.video.as_mut().unwrap();
        v.color_transfer = "smpte2084".into();
        v.color_primaries = "unknown".into();
        let g = piece_graph(&pq, (1920, 1080), 30000, false, true);
        assert!(
            g.contains("in_transfer=smpte2084:in_primaries=bt2020:"),
            "{g}"
        );
        assert!(!piece_graph(&pq, (1920, 1080), 30000, false, false).contains("transfer"));
    }

    #[test]
    fn the_room_needed_is_judged_from_what_was_written() {
        // A third written of 3 GB: 2 GB to come and 3 GB for the finished file.
        let gb = 1_u64 << 30;
        let needed = bytes_still_needed(gb, 1.0 / 3.0);
        assert!(
            (needed as f64 - (5 * gb + SPARE_BYTES) as f64).abs() < 1e6,
            "{needed}"
        );
    }

    #[test]
    fn a_video_left_out_is_more_than_the_rounding_allowed() {
        assert!(allowed_shortfall(100) < 11.0);
        assert!(allowed_shortfall(2) >= 0.5);
    }

    #[test]
    fn stopping_and_a_full_disk_are_not_blamed_on_a_video() {
        let p = Path::new("/v/a.mp4");
        assert!(matches!(
            of_clip(0, 2, p, ExportError::Cancelled),
            ExportError::Cancelled
        ));
        assert!(matches!(
            of_clip(1, 2, p, ExportError::Unsupported("x".into())),
            ExportError::Clip {
                index: 2,
                total: 2,
                ..
            }
        ));
    }
}
