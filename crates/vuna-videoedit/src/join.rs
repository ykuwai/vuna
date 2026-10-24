//! Joining several videos into one file, in the order given.
//!
//! When every video has the same picture and the same sound (codec, size, frame rate, pixel
//! format, turn; sample rate and channels), the join is a copy: ffmpeg's concat demuxer writes
//! the streams as they are, so nothing is decoded and nothing is lost. Otherwise the videos are
//! made again: every picture is fitted to the first one's size and frame rate (black bars where
//! the shape differs), every sound becomes 48 kHz stereo AAC, and a video without sound gets
//! silence for its length.
//!
//! The new file is written to a temporary file in the destination folder and published under a
//! name that did not exist, as the editor's export does; nothing here touches the videos joined.

use crate::backend::{CancelFlag, ExportError};
use crate::ffmpeg::{Ffmpeg, command, run_capture, run_ffmpeg};
use crate::naming;
use serde::Deserialize;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

/// A join to make.
#[derive(Clone, Debug)]
pub struct JoinRequest {
    /// The videos, in the order they play.
    pub inputs: Vec<PathBuf>,
    /// The folder the new file goes to.
    pub dest_dir: PathBuf,
    /// The name of the new file without its extension; `None` names it after the first video.
    pub name: Option<String>,
}

/// What matters of one video to tell whether it can be copied next to the others.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    video: Option<VideoLook>,
    audio: Option<AudioLook>,
    seconds: f64,
    format: String,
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
}

#[derive(Clone, Debug, PartialEq)]
struct AudioLook {
    codec: String,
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
    let video = probe
        .streams
        .iter()
        .find(|s| s.codec_type == "video" && s.disposition.attached_pic == 0)
        .map(|s| {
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
            }
        });
    let audio = probe
        .streams
        .iter()
        .find(|s| s.codec_type == "audio")
        .map(|s| AudioLook {
            codec: s.codec_name.clone(),
            sample_rate: s.sample_rate.parse().unwrap_or(0),
            channels: s.channels,
        });
    Look {
        video,
        audio,
        seconds: probe
            .format
            .duration
            .as_deref()
            .and_then(|d| d.parse().ok())
            .unwrap_or(0.0),
        format: probe.format.format_name,
    }
}

/// Whether the videos can be joined by copying: the same picture and the same sound in each.
fn same_streams(looks: &[Look]) -> bool {
    let Some(first) = looks.first() else {
        return false;
    };
    first.video.is_some()
        && looks
            .iter()
            .all(|l| l.video == first.video && l.audio == first.audio)
}

fn probe(ffmpeg: &Ffmpeg, path: &Path, cancel: &CancelFlag) -> Result<Look, ExportError> {
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-show_streams",
        "-show_format",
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
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', "'\\''");
    format!("file '{text}'\n")
}

/// The scratch file with the list of videos for the concat demuxer.
fn list_text(inputs: &[PathBuf]) -> String {
    inputs.iter().map(|p| list_line(p)).collect()
}

/// The size the picture is made again at: the first video's, as it is shown (turned), even.
fn target_size(v: &VideoLook) -> (u32, u32) {
    let (w, h) = if v.rotation == 90 || v.rotation == 270 {
        (v.height, v.width)
    } else {
        (v.width, v.height)
    };
    (w.max(2) & !1, h.max(2) & !1)
}

/// The frame rate the picture is made again at (30 where the first video does not say).
fn target_rate(v: &VideoLook) -> String {
    if v.rate_milli > 0 {
        format!("{}/1000", v.rate_milli)
    } else {
        "30".to_string()
    }
}

/// The filter graph that fits every video to the first one and joins them.
fn filter_graph(looks: &[Look]) -> String {
    let first = looks[0].video.as_ref().expect("a join needs a picture");
    let (w, h) = target_size(first);
    let rate = target_rate(first);
    let with_sound = looks.iter().any(|l| l.audio.is_some());
    let mut graph = String::new();
    let mut joined = String::new();
    for (n, look) in looks.iter().enumerate() {
        graph.push_str(&format!(
            "[{n}:v:0]scale={w}:{h}:force_original_aspect_ratio=decrease,\
             pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={rate},format=yuv420p[v{n}];"
        ));
        joined.push_str(&format!("[v{n}]"));
        if with_sound {
            if look.audio.is_some() {
                graph.push_str(&format!(
                    "[{n}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[a{n}];"
                ));
            } else {
                graph.push_str(&format!(
                    "anullsrc=r=48000:cl=stereo,atrim=duration={:.3},aformat=sample_fmts=fltp[a{n}];",
                    look.seconds.max(0.01)
                ));
            }
            joined.push_str(&format!("[a{n}]"));
        }
    }
    let a = usize::from(with_sound);
    graph.push_str(&format!(
        "{joined}concat=n={}:v=1:a={a}[v]{}",
        looks.len(),
        if with_sound { "[a]" } else { "" }
    ));
    graph
}

fn io_error(op: &'static str, path: &Path, source: io::Error) -> ExportError {
    ExportError::Io {
        op,
        path: path.to_path_buf(),
        source,
    }
}

/// Removes the files it holds when it goes out of scope.
#[derive(Default)]
struct Scratch(Vec<PathBuf>);

impl Drop for Scratch {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

impl Ffmpeg {
    /// Whether `inputs` have the same picture and sound, so that a join only copies them. A video
    /// that cannot be read counts as different (the join then reports it).
    pub fn joins_by_copy(&self, inputs: &[PathBuf], cancel: &CancelFlag) -> bool {
        let looks: Result<Vec<Look>, ExportError> =
            inputs.iter().map(|p| probe(self, p, cancel)).collect();
        looks.is_ok_and(|l| same_streams(&l))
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
        let mut looks = Vec::with_capacity(request.inputs.len());
        for path in &request.inputs {
            let look = probe(self, path, cancel)?;
            if look.video.is_none() {
                return Err(ExportError::Unsupported(format!(
                    "{} has no picture",
                    path.display()
                )));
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
        if !copy && !(self.caps.libx264 && self.caps.aac) {
            return Err(ExportError::Unsupported(
                "this ffmpeg has no libx264 or aac encoder to join videos that differ".into(),
            ));
        }
        let total: f64 = looks.iter().map(|l| l.seconds).sum::<f64>().max(0.001);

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
        let mut scratch = Scratch::default();
        let tmp = match vuna_edit::create_temp_file(dir, &first_name) {
            Ok((path, _)) => {
                scratch.0.push(path.clone());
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

        let mut cmd = command(&self.ffmpeg);
        cmd.args(["-hide_banner", "-y", "-nostdin", "-loglevel", "error"]);
        cmd.args(["-progress", "pipe:1", "-nostats"]);
        if copy {
            let list = crate::ffmpeg::scratch_path("join", "txt");
            scratch.0.push(list.clone());
            fs::write(&list, list_text(&request.inputs))
                .map_err(|e| io_error("write", &list, e))?;
            cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list);
            cmd.args(["-map", "0:v:0", "-map", "0:a:0?", "-c", "copy"]);
        } else {
            for path in &request.inputs {
                cmd.arg("-i").arg(path);
            }
            cmd.arg("-filter_complex").arg(filter_graph(&looks));
            cmd.args(["-map", "[v]"]);
            if looks.iter().any(|l| l.audio.is_some()) {
                cmd.args(["-map", "[a]"]);
            }
            cmd.args([
                "-c:v", "libx264", "-crf", "18", "-preset", "medium", "-pix_fmt", "yuv420p",
            ]);
            cmd.args(["-c:a", "aac", "-b:a", "192k"]);
        }
        if container.mp4_like {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.args(["-map_metadata", "0", "-f", container.muxer])
            .arg(&tmp);

        progress(0.0);
        run_ffmpeg(&mut cmd, cancel, &mut |secs| {
            progress((secs / total).clamp(0.0, 0.99));
        })?;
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
        // `publish_new_file` moved the temporary file; nothing is left to remove.
        scratch.0.retain(|p| p != &tmp);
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
            }),
            audio: audio.map(|r| AudioLook {
                codec: "aac".into(),
                sample_rate: r,
                channels: 2,
            }),
            seconds: 2.0,
            format: "mov,mp4,m4a,3gp,3g2,mj2".into(),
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
            look(1920, 29970, Some(48000))
        ]));
        assert!(!same_streams(&[
            look(1920, 30000, Some(48000)),
            look(1920, 30000, None)
        ]));
        assert!(!same_streams(&[]));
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
    }

    #[test]
    fn the_graph_fits_every_video_and_gives_silence_to_a_mute_one() {
        let g = filter_graph(&[look(1920, 30000, Some(48000)), look(1280, 30000, None)]);
        assert!(g.contains("scale=1920:1080"));
        assert!(g.contains("anullsrc"));
        assert!(g.ends_with("concat=n=2:v=1:a=1[v][a]"));
        let silent = filter_graph(&[look(1920, 30000, None), look(1920, 30000, None)]);
        assert!(silent.ends_with("concat=n=2:v=1:a=0[v]"));
    }

    #[test]
    fn a_turned_first_video_swaps_the_size() {
        let mut l = look(1920, 30000, None);
        l.video.as_mut().unwrap().rotation = 90;
        assert_eq!(target_size(l.video.as_ref().unwrap()), (1080, 1920));
    }
}
