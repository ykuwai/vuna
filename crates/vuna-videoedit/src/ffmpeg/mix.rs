//! The filter graph that rebuilds the sound from an [`AudioMix`]: the audible pieces of every
//! layer ([`crate::AudioTimeline::pieces`]) cut out of their files with `atrim` (sample exact),
//! faded at their edges, placed with `adelay` in samples, and summed with `amix` (no
//! normalisation) over a silent base exactly as long as the timeline. The export then cuts the
//! mix at the kept ranges the picture really has and joins the pieces with `concat`; the
//! preview renders the uncut mix to a WAV file. Pure functions, unit tested; the end to end
//! checks are in `tests/audio_tracks.rs`.
//!
//! Times. With `-copyts` the source's audio keeps its own timestamps, so media time `t` is
//! `t + start_secs` there, as in the exact mode's graph. A clip's file is taken from its first
//! decoded sample (`asetpts=PTS-STARTPTS`).

use super::Ffmpeg;
use super::probe_args;
use super::run::run_capture;
use crate::audio::{Layer, Piece};
use crate::backend::{CancelFlag, ExportError};
use crate::fx::FxContext;
use crate::graph::fan_out;
use crate::plan::AudioMix;
use std::ffi::OsString;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// What the graph needs from the command line around it.
pub struct MixInputs {
    /// The ffmpeg input number of the source.
    pub source: usize,
    /// The input number the first clip file gets; the others follow in the order of
    /// [`MixGraph::files`].
    pub first_clip: usize,
}

/// The graph's text and the clip files to add as inputs, in order.
pub struct MixGraph {
    pub graph: String,
    pub files: Vec<PathBuf>,
}

fn samples(secs: f64, rate: u32) -> i64 {
    (secs * f64::from(rate)).round() as i64
}

/// The chain that turns one piece's raw input into a piece of exactly its length, at the mix's
/// format, delayed to its place.
fn piece_chain(g: &mut String, mix: &AudioMix, p: &Piece) {
    let (rate, layout) = (mix.rate, mix.layout.as_str());
    let len = p.to - p.from;
    let n = samples(p.to, rate) - samples(p.from, rate);
    match p.layer {
        Layer::Original => {
            let s = p.source_from + mix.start_secs;
            // Subtracting the asked start (not the first sample's own time) keeps a stream that
            // starts a little after the picture where it is: the gap is filled with silence.
            let _ = write!(
                g,
                "atrim=start={s:.6}:end={e:.6},{},",
                crate::graph::audio_from(s),
                e = s + len,
            );
        }
        Layer::Clip(i) => {
            let s = p.source_from;
            let _ = write!(
                g,
                "asetpts=PTS-STARTPTS,atrim=start={s:.6}:end={e:.6},asetpts=PTS-STARTPTS,",
                e = s + len,
            );
            // A mono file into a stereo mix: the same on both sides at its own level (ffmpeg's
            // upmix would put it 3 dB down on each).
            if layout == "stereo"
                && mix
                    .timeline
                    .clips
                    .get(i)
                    .is_some_and(|c| mix.mono_clips.contains(&c.file))
            {
                g.push_str("pan=stereo|c0=c0|c1=c0,");
            }
        }
    }
    let _ = write!(
        g,
        "aresample={rate},aformat=sample_fmts=fltp:sample_rates={rate}:channel_layouts={layout},apad=whole_len={n},atrim=end_sample={n}"
    );
    if p.gain_db.abs() > 1e-9 {
        let _ = write!(g, ",volume={:.3}dB", p.gain_db);
    }
    if p.fade_in > 0.0 {
        let _ = write!(g, ",afade=t=in:st=0:d={:.6}", p.fade_in);
    }
    if p.fade_out > 0.0 {
        let _ = write!(
            g,
            ",afade=t=out:st={:.6}:d={:.6}",
            (len - p.fade_out).max(0.0),
            p.fade_out
        );
    }
    let delay = samples(p.from, rate);
    if delay > 0 {
        let _ = write!(g, ",adelay=delays={delay}S:all=1");
    }
}

/// The sound fixes of a layer as a stage of the graph: the stream `input` formatted as the mix,
/// run through [`crate::fx::AudioFx::graph`], the label of what comes out. `None` when the layer
/// has none.
fn fx_stage(
    g: &mut String,
    mix: &AudioMix,
    layer: Layer,
    input: &str,
    tag: &str,
) -> Option<String> {
    let fx = mix.timeline.fx_of(layer);
    if !fx.changes_sound() {
        return None;
    }
    let (rate, layout) = (mix.rate, mix.layout.as_str());
    let channels = match layout {
        "mono" => 1,
        "stereo" => 2,
        _ => 0,
    };
    let (offset, clip) = match layer {
        Layer::Original => (mix.start_secs, None),
        Layer::Clip(i) => (0.0, mix.timeline.clips.get(i)),
    };
    let ctx = FxContext {
        rate,
        channels,
        offset_secs: offset,
        denoise_latency: mix.fx_latency,
    };
    let start = format!("{tag}x0");
    let mid = format!("{tag}x1");
    // The graph first: when it comes to nothing (a layout the plosive repair does not handle),
    // nothing of the stage is written.
    let graph = fx.graph(&start, &mid, &ctx, &format!("{tag}x"))?;
    let _ = write!(g, "[{input}]");
    if clip.is_some() {
        // A file's own times start at 0 (the places are in seconds of the file).
        g.push_str("asetpts=PTS-STARTPTS,");
        if layout == "stereo" && clip.is_some_and(|c| mix.mono_clips.contains(&c.file)) {
            g.push_str("pan=stereo|c0=c0|c1=c0,");
        }
    }
    let _ = write!(
        g,
        "aresample={rate},aformat=sample_fmts=fltp:sample_rates={rate}:channel_layouts={layout}[{start}];"
    );
    g.push_str(&graph);
    // The noise filter's delay was taken out by moving the times earlier: the first moments fall
    // before 0. A clip's piece starts from the first frame it is given, so they are cut off here
    // (the original's pieces are cut by time from the source's own start, which does it).
    if clip.is_some() && fx.denoise.is_some() && mix.fx_latency > 0 {
        let end = format!("{tag}x2");
        let _ = write!(g, "[{mid}]atrim=start=0,asetpts=PTS-STARTPTS[{end}];");
        return Some(end);
    }
    Some(mid)
}

/// The pieces of `mix`'s timeline, the original's ending where the source does when the
/// timeline runs on past it (a tail): there is nothing of it to hear after.
fn heard_pieces(mix: &AudioMix) -> Vec<Piece> {
    let mut pieces = mix.timeline.pieces(mix.duration);
    if let Some(end) = mix.original_end.filter(|e| *e < mix.duration) {
        pieces.retain_mut(|p| {
            if p.layer != Layer::Original || p.to <= end {
                return true;
            }
            p.to = end;
            p.fade_out = 0.0;
            p.fade_in = p.fade_in.min(p.len() / 2.0);
            !p.is_empty()
        });
    }
    anchor_original_fades(mix, &mut pieces);
    pieces
}

/// The original's fades belong to the start and the end of the result: the first kept moment
/// and the last one, wherever the cuts put them. What lies outside is never heard, so the pieces
/// are cut there and the fades sit on their new edges.
fn anchor_original_fades(mix: &AudioMix, pieces: &mut [Piece]) {
    let (fi, fo) = (
        mix.timeline.original.fade_in,
        mix.timeline.original.fade_out,
    );
    let (Some(first), Some(last)) = (mix.cuts.first(), mix.cuts.last()) else {
        return;
    };
    let (lo, hi) = (first.0, last.1);
    for p in pieces.iter_mut().filter(|p| p.layer == Layer::Original) {
        if fi > 0.0 && p.from <= lo + 1e-9 && p.to > lo {
            p.source_from += lo - p.from;
            p.from = lo;
            p.fade_in = p.fade_in.max(fi);
        }
        if fo > 0.0 && p.to >= hi - 1e-9 && p.from < hi {
            p.to = hi;
            p.fade_out = p.fade_out.max(fo);
        }
        let half = p.len() / 2.0;
        p.fade_in = p.fade_in.min(half);
        p.fade_out = p.fade_out.min(half);
    }
}

/// Whether the pieces can sum above full scale: two of them play at the same time, or one is
/// made louder.
fn can_clip(pieces: &[Piece], fx_can_clip: bool) -> bool {
    pieces.iter().any(|p| p.gain_db > 1e-9)
        || fx_can_clip
        || pieces.iter().enumerate().any(|(i, a)| {
            pieces[i + 1..]
                .iter()
                .any(|b| a.from < b.to - 1e-9 && b.from < a.to - 1e-9)
        })
}

/// The limiter on the sum: -1 dBFS, no level raised, its delay compensated (the mix stays sample
/// exact in time).
const LIMITER: &str = "alimiter=limit=0.891251:attack=5:release=50:level=0:latency=1";

/// The mix over the whole timeline (`[0, mix.duration)`), as the label `out`. Every chain ends
/// with `;`.
pub fn mix_graph(mix: &AudioMix, inputs: &MixInputs, out: &str) -> MixGraph {
    let rate = mix.rate;
    let total = samples(mix.duration, rate).max(1);
    let pieces = heard_pieces(mix);
    let mut g = String::new();
    let mut files: Vec<PathBuf> = Vec::new();
    // Which input each layer reads, and how many pieces it gives.
    let mut layers: Vec<(Layer, Vec<&Piece>)> = Vec::new();
    for p in &pieces {
        if p.layer == Layer::Original && mix.stream.is_none() {
            continue;
        }
        match layers.iter_mut().find(|(l, _)| *l == p.layer) {
            Some((_, v)) => v.push(p),
            None => layers.push((p.layer, vec![p])),
        }
    }
    let mut labels: Vec<String> = Vec::new();
    for (layer, ps) in &layers {
        let input = match layer {
            Layer::Original => format!("{}:{}", inputs.source, mix.stream.unwrap_or(0)),
            Layer::Clip(i) => {
                files.push(mix.timeline.clips[*i].file.clone());
                format!("{}:a:0", inputs.first_clip + files.len() - 1)
            }
        };
        let tag = match layer {
            Layer::Original => "o".to_string(),
            Layer::Clip(i) => format!("c{i}"),
        };
        // The fixes of the layer (plosives, noise, levelling) come before it is cut into pieces,
        // so a compressor or a noise filter works on the sound as one stream.
        let input = match fx_stage(&mut g, mix, *layer, &input, &tag) {
            Some(label) => label,
            None => input,
        };
        let sources = fan_out(&mut g, "asplit", &input, ps.len(), &format!("{tag}s"));
        for (k, (p, src)) in ps.iter().zip(&sources).enumerate() {
            let _ = write!(g, "[{src}]");
            piece_chain(&mut g, mix, p);
            let label = format!("{tag}p{k}");
            let _ = write!(g, "[{label}];");
            labels.push(label);
        }
    }
    let layout = &mix.layout;
    let _ = write!(
        g,
        "anullsrc=r={rate}:cl={layout},atrim=end_sample={total},aformat=sample_fmts=fltp[mixbase];"
    );
    if labels.is_empty() {
        let _ = write!(g, "[mixbase]anull[{out}];");
    } else {
        g.push_str("[mixbase]");
        for l in &labels {
            let _ = write!(g, "[{l}]");
        }
        let limited = mix.limit && can_clip(&pieces, mix.timeline.any_fx_can_clip());
        let sum = if limited {
            format!("{out}sum")
        } else {
            out.to_string()
        };
        let _ = write!(
            g,
            "amix=inputs={}:duration=first:dropout_transition=0:normalize=0[{sum}];",
            labels.len() + 1
        );
        if limited {
            let _ = write!(g, "[{sum}]{LIMITER}[{out}];");
        }
    }
    MixGraph { graph: g, files }
}

/// Cuts the mix labelled `input` at `mix.cuts` (sample exact, the output of each range ending
/// where the ranges' summed lengths say, so nothing drifts over many cuts). Returns the graph
/// and one label per range, named `<prefix><k>`.
pub fn cut_graph(mix: &AudioMix, input: &str, prefix: &str) -> (String, Vec<String>) {
    let rate = mix.rate;
    let mut g = String::new();
    let n = mix.cuts.len();
    let sources = fan_out(&mut g, "asplit", input, n, &format!("{prefix}s"));
    let mut labels = Vec::new();
    let mut out_secs = 0.0;
    let mut out_samples = 0i64;
    for (k, (&(a, b), src)) in mix.cuts.iter().zip(&sources).enumerate() {
        out_secs += (b - a).max(0.0);
        let end_out = samples(out_secs, rate);
        let len = (end_out - out_samples).max(0);
        out_samples = end_out;
        let s0 = samples(a.max(0.0), rate);
        let label = format!("{prefix}{k}");
        let _ = write!(
            g,
            "[{src}]atrim=start_sample={s0}:end_sample={},asetpts=PTS-STARTPTS[{label}];",
            s0 + len
        );
        labels.push(label);
    }
    (g, labels)
}

/// The mix cut and joined into one stream, labelled `out`.
pub fn cut_and_join(mix: &AudioMix, input: &str, out: &str) -> String {
    let (mut g, labels) = cut_graph(mix, input, "mixcut");
    if labels.len() == 1 {
        // Rename the single piece.
        g = g.replace(&format!("[{}];", labels[0]), &format!("[{out}];"));
        return g;
    }
    for l in &labels {
        let _ = write!(g, "[{l}]");
    }
    let _ = write!(g, "concat=n={}:v=0:a=1[{out}];", labels.len());
    g
}

/// The graph without its trailing `;` (ffmpeg rejects an empty last chain).
pub fn finish(mut g: String) -> String {
    while g.ends_with(';') {
        g.pop();
    }
    g
}

impl Ffmpeg {
    /// Renders the uncut mix of `source` (`mix.cuts` ignored) to a WAV file `out`, for hearing the
    /// result while editing: 16-bit stereo (whatever the source's layout), RF64 when it would pass
    /// the 4 GiB a plain WAV can hold. `out` is replaced. `on_time` gets the seconds written. A
    /// clip file that is missing is an error naming it; an ffmpeg without the filters the mix
    /// needs is [`ExportError::ToolTooOld`].
    pub fn render_mix(
        &self,
        source: &Path,
        mix: &AudioMix,
        out: &Path,
        cancel: &CancelFlag,
        on_time: &mut dyn FnMut(f64),
    ) -> Result<(), ExportError> {
        self.check_mix(mix)?;
        let mut mix = mix.clone();
        mix.mono_clips = self.mono_files(&mix, cancel);
        mix.fx_latency = self.fx_latency(&mix, cancel);
        let g = mix_graph(
            &mix,
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "mix",
        );
        let mut args: Vec<OsString> = vec!["-copyts".into(), "-i".into(), source.into()];
        for f in &g.files {
            args.push("-i".into());
            args.push(f.into());
        }
        for a in [
            "-filter_complex",
            &finish(g.graph),
            "-map",
            "[mix]",
            "-ac",
            "2",
            "-c:a",
            "pcm_s16le",
            "-rf64",
            "auto",
            "-f",
            "wav",
            "-y",
        ] {
            args.push(a.into());
        }
        args.push(out.into());
        self.run(args, cancel, on_time)
    }

    /// Whether `mix` can be made by this ffmpeg from files that are there.
    pub(super) fn check_mix(&self, mix: &AudioMix) -> Result<(), ExportError> {
        if !self.caps.mix_filters {
            return Err(ExportError::ToolTooOld {
                path: self.ffmpeg.clone(),
                missing: "the amix and adelay options the edited sound needs (FFmpeg 4.4 or later)"
                    .into(),
            });
        }
        for (i, c) in mix.timeline.clips.iter().enumerate() {
            if mix.timeline.clip_heard(i) && !c.file.is_file() {
                return Err(ExportError::Unsupported(format!(
                    "the sound file {} is missing",
                    c.file.display()
                )));
            }
        }
        Ok(())
    }

    /// The clip files of `mix` whose first sound stream is mono.
    pub(super) fn mono_files(&self, mix: &AudioMix, cancel: &CancelFlag) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for c in &mix.timeline.clips {
            if out.contains(&c.file) || !c.file.is_file() {
                continue;
            }
            let args = probe_args(
                &[
                    "-v",
                    "error",
                    "-select_streams",
                    "a:0",
                    "-show_entries",
                    "stream=channels",
                    "-of",
                    "csv=p=0",
                ],
                &c.file,
            );
            let mono = run_capture(&self.ffprobe, &args, cancel)
                .ok()
                .is_some_and(|t| t.trim().trim_end_matches(',') == "1");
            if mono {
                out.push(c.file.clone());
            }
        }
        out
    }

    /// The delay of the noise filter at the mix's rate, measured when some layer uses it.
    pub(super) fn fx_latency(&self, mix: &AudioMix, cancel: &CancelFlag) -> u32 {
        if mix.timeline.uses_denoise() {
            self.denoise_latency(mix.rate, cancel)
        } else {
            0
        }
    }

    /// The length of the first audio stream of `path` (or of the file), seconds, `None` when it
    /// has no sound ffprobe can read.
    pub fn audio_secs(&self, path: &Path, cancel: &CancelFlag) -> Option<f64> {
        let args = probe_args(
            &[
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_type,duration:format=duration",
                "-of",
                "default=noprint_wrappers=1",
            ],
            path,
        );
        let text = run_capture(&self.ffprobe, &args, cancel).ok()?;
        parse_audio_secs(&text)
    }
}

/// `codec_type=audio`, then a `duration=` from the stream or else from the format.
fn parse_audio_secs(text: &str) -> Option<f64> {
    if !text.lines().any(|l| l.trim() == "codec_type=audio") {
        return None;
    }
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("duration="))
        .filter_map(|v| v.parse::<f64>().ok())
        .find(|d| d.is_finite() && *d > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioClip, AudioTimeline, ClipKind, ClipMode};

    fn mix(timeline: AudioTimeline, cuts: Vec<(f64, f64)>) -> AudioMix {
        AudioMix {
            stream: Some(1),
            timeline,
            duration: 10.0,
            original_end: None,
            rate: 48000,
            layout: "stereo".into(),
            start_secs: 0.0,
            cuts,
            mono_clips: Vec::new(),
            fx_latency: 0,
            limit: true,
        }
    }

    fn take(at: f64, len: f64, mode: ClipMode) -> AudioClip {
        let mut c = AudioClip::new("/takes/1.wav", len, at, ClipKind::Recording);
        c.mode = mode;
        c
    }

    #[test]
    fn an_untouched_timeline_is_the_original_over_a_silent_base() {
        let m = mix(AudioTimeline::default(), vec![(0.0, 10.0)]);
        let g = mix_graph(
            &m,
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "mix",
        );
        assert!(g.files.is_empty());
        assert!(
            g.graph
                .starts_with("[0:1]atrim=start=0.000000:end=10.000000,"),
            "{}",
            g.graph
        );
        assert!(
            g.graph
                .contains("apad=whole_len=480000,atrim=end_sample=480000")
        );
        assert!(!g.graph.contains("adelay"), "no delay at 0");
        assert!(
            g.graph
                .contains("anullsrc=r=48000:cl=stereo,atrim=end_sample=480000")
        );
        assert!(g.graph.contains(
            "[mixbase][op0]amix=inputs=2:duration=first:dropout_transition=0:normalize=0[mix];"
        ));
    }

    #[test]
    fn a_take_cuts_the_original_in_two_and_lands_in_samples() {
        let mut t = AudioTimeline::default();
        t.add(take(2.5, 1.0, ClipMode::Replace));
        let mut m = mix(t, vec![(0.0, 10.0)]);
        m.start_secs = 1.4;
        let g = mix_graph(
            &m,
            &MixInputs {
                source: 0,
                first_clip: 2,
            },
            "mix",
        );
        assert_eq!(g.files, vec![PathBuf::from("/takes/1.wav")]);
        // The original is split around the take, in its own (start shifted) time.
        assert!(
            g.graph.starts_with("[0:1]asplit=2[os0][os1];"),
            "{}",
            g.graph
        );
        assert!(
            g.graph
                .contains("[os0]atrim=start=1.400000:end=3.900000,asetpts=PTS-1.400000/TB")
        );
        assert!(g.graph.contains("[os1]atrim=start=4.900000:end=11.400000,"));
        assert!(g.graph.contains("adelay=delays=168000S:all=1"));
        // The take comes from input 2, from its first sample, placed at 2.5 s.
        assert!(
            g.graph
                .contains("[2:a:0]asetpts=PTS-STARTPTS,atrim=start=0.000000:end=1.000000,")
        );
        assert!(g.graph.contains("adelay=delays=120000S:all=1[c0p0];"));
        assert!(g.graph.contains("amix=inputs=4:"));
    }

    #[test]
    fn a_source_without_sound_mixes_the_clips_alone() {
        let mut t = AudioTimeline::default();
        t.add(take(1.0, 1.0, ClipMode::Mix));
        let mut m = mix(t, vec![(0.0, 10.0)]);
        m.stream = None;
        let g = mix_graph(
            &m,
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "mix",
        );
        assert!(!g.graph.contains("[0:"), "{}", g.graph);
        assert!(g.graph.contains("[1:a:0]"));
        // Everything muted: the silent base alone.
        let mut t = AudioTimeline::default();
        t.set_original_muted(true);
        let g = mix_graph(
            &mix(t, vec![(0.0, 10.0)]),
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "m",
        );
        assert!(g.graph.ends_with("[mixbase]anull[m];"), "{}", g.graph);
    }

    #[test]
    fn gains_and_fades_are_written_only_when_they_do_something() {
        let mut t = AudioTimeline::default();
        let mut c = take(1.0, 2.0, ClipMode::Mix);
        c.gain_db = -6.0;
        c.fade_in = 0.5;
        t.add(c);
        t.original.gain_db = 3.0;
        let g = mix_graph(
            &mix(t, vec![(0.0, 10.0)]),
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "m",
        );
        assert!(g.graph.contains("volume=3.000dB"));
        assert!(g.graph.contains(
            "volume=-6.000dB,afade=t=in:st=0:d=0.500000,afade=t=out:st=1.995000:d=0.005000"
        ));
        // The original is whole under a mixed clip: no fade at the video's ends.
        assert!(!g.graph.contains("[0:1]asplit"));
    }

    #[test]
    fn the_original_stops_where_the_source_does_and_clips_run_on() {
        let mut t = AudioTimeline::default();
        t.add(take(9.0, 3.0, ClipMode::Replace));
        t.add(take(11.0, 0.5, ClipMode::Replace));
        let mut m = mix(t, vec![(0.0, 10.0), (10.0, 12.0)]);
        m.duration = 12.0;
        m.original_end = Some(10.0);
        let pieces = heard_pieces(&m);
        let original: Vec<(f64, f64)> = pieces
            .iter()
            .filter(|p| p.layer == Layer::Original)
            .map(|p| (p.from, p.to))
            .collect();
        assert_eq!(original, vec![(0.0, 9.0)]);
        // The first take is cut by the second one, inside the tail; both are heard.
        let c0: Vec<(f64, f64)> = pieces
            .iter()
            .filter(|p| p.layer == Layer::Clip(0))
            .map(|p| (p.from, p.to))
            .collect();
        assert_eq!(c0, vec![(9.0, 11.0), (11.5, 12.0)]);
        let g = mix_graph(
            &m,
            &MixInputs {
                source: 0,
                first_clip: 1,
            },
            "mix",
        );
        assert!(
            g.graph
                .contains("anullsrc=r=48000:cl=stereo,atrim=end_sample=576000,"),
            "{}",
            g.graph
        );
    }

    #[test]
    fn a_files_sound_length_is_read_from_ffprobe() {
        let both = "codec_type=audio\nduration=N/A\nduration=12.5\n";
        assert_eq!(parse_audio_secs(both), Some(12.5));
        assert_eq!(
            parse_audio_secs("codec_type=audio\nduration=3.25\n"),
            Some(3.25)
        );
        assert_eq!(parse_audio_secs("duration=3.0\n"), None);
        assert_eq!(parse_audio_secs("codec_type=audio\n"), None);
    }

    #[test]
    fn cuts_keep_the_summed_length_in_samples() {
        let m = mix(
            AudioTimeline::default(),
            vec![(0.0, 1.00001), (2.0, 3.00001), (4.0, 5.00001)],
        );
        let (g, labels) = cut_graph(&m, "mix", "k");
        assert_eq!(labels, ["k0", "k1", "k2"]);
        assert!(g.starts_with("[mix]asplit=3[ks0][ks1][ks2];"));
        // 1.00001 s is 48000.48 samples: the first range takes 48000, the next ones make up the
        // difference so the total is round(3.00003 * 48000) = 144001.
        assert!(g.contains("[ks0]atrim=start_sample=0:end_sample=48000,"));
        assert!(
            g.contains("[ks1]atrim=start_sample=96000:end_sample=144001,"),
            "{g}"
        );
        assert!(g.contains("[ks2]atrim=start_sample=192000:end_sample=240000,"));
        let joined = cut_and_join(&m, "mix", "aout");
        assert!(
            joined.ends_with("[mixcut0][mixcut1][mixcut2]concat=n=3:v=0:a=1[aout];"),
            "{joined}"
        );
        let one = mix(AudioTimeline::default(), vec![(0.0, 10.0)]);
        let joined = cut_and_join(&one, "mix", "aout");
        assert_eq!(
            joined,
            "[mix]atrim=start_sample=0:end_sample=480000,asetpts=PTS-STARTPTS[aout];"
        );
        assert_eq!(
            finish(joined),
            "[mix]atrim=start_sample=0:end_sample=480000,asetpts=PTS-STARTPTS[aout]"
        );
    }
}
