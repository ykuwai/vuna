//! Sound fixes of one layer of the mix (the video's own sound, or a clip): taking out clipping,
//! plosives (the low "boof" of a breath on the microphone) and steady hiss, and levelling the
//! volume with a compressor. They are settings, not files: the export and the preview apply them
//! with ffmpeg while the mix is made ([`AudioFx::graph`]), and the places they act on (found by
//! [`crate::scan`]) are kept as seconds of the layer's own time.
//!
//! The order is the usual one for speech: clipping first (it needs the signal as it was), then
//! plosives (before anything else touches the low end), then hiss, then the compressor and a
//! ceiling, so the noise is not made louder by the compressor's make-up gain.
//!
//! Every setting is plain data with sane bounds ([`AudioFx::normalise`]); a file from a newer
//! vuna keeps working because unknown fields are ignored and unset parts are left off.

use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// The most places of one kind that are acted on (each costs a term of the filter's formula;
/// a command line has to stay short on Windows).
pub const MAX_SPANS: usize = 150;
/// The most plosives (their formula is written twice).
pub const MAX_POPS: usize = 80;

/// A stretch of a layer, seconds of the layer's own time (media seconds for the video's sound,
/// seconds of the file for a clip).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

impl Span {
    pub fn new(start: f64, end: f64) -> Span {
        Span { start, end }
    }

    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }

    fn sane(&self) -> bool {
        self.start.is_finite() && self.end.is_finite() && self.end > self.start && self.start >= 0.0
    }
}

/// Spans sorted, the overlapping and the touching ones joined, at most `max` (the longest are
/// kept when there are more).
pub fn tidy_spans(spans: &[Span], max: usize) -> Vec<Span> {
    let mut v: Vec<Span> = spans.iter().copied().filter(Span::sane).collect();
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<Span> = Vec::with_capacity(v.len());
    for s in v {
        match out.last_mut() {
            Some(last) if s.start <= last.end + 1e-6 => last.end = last.end.max(s.end),
            _ => out.push(s),
        }
    }
    if out.len() > max {
        out.sort_by(|a, b| b.len().total_cmp(&a.len()));
        out.truncate(max);
        out.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    out
}

/// A compressor: loud parts are turned down toward the quiet ones so the volume stays even.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Compressor {
    /// Above this level (dBFS) the sound is turned down.
    pub threshold_db: f64,
    /// How much: 3 means 3 dB over the threshold comes out 1 dB over.
    pub ratio: f64,
    /// How fast it reacts to a loud part, and how fast it lets go, milliseconds.
    pub attack_ms: f64,
    pub release_ms: f64,
    /// Added after, to bring the level back up, dB.
    pub makeup_db: f64,
    /// A ceiling of -1 dBFS after the compressor, for the peaks it lets through.
    pub limiter: bool,
}

pub const THRESHOLD_RANGE: (f64, f64) = (-50.0, -3.0);
pub const RATIO_RANGE: (f64, f64) = (1.0, 20.0);
pub const ATTACK_RANGE: (f64, f64) = (1.0, 200.0);
pub const RELEASE_RANGE: (f64, f64) = (20.0, 1000.0);
pub const MAKEUP_RANGE: (f64, f64) = (0.0, 24.0);

/// The compressor's ready-made settings, with what each is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressorPreset {
    /// Light: smooths the louder words a little. Safe for anything spoken.
    Gentle,
    /// The usual choice for a voice: even, natural.
    Voice,
    /// A lecture or a podcast: a steady level for listening on a phone or in a car.
    Lecture,
    /// Strong: a very even level (a loud and a soft speaker together, a noisy room).
    Strong,
    /// Not a compressor: only keeps the peaks from going over (a shout, a laugh).
    PeakGuard,
}

impl CompressorPreset {
    pub const ALL: [CompressorPreset; 5] = [
        CompressorPreset::Gentle,
        CompressorPreset::Voice,
        CompressorPreset::Lecture,
        CompressorPreset::Strong,
        CompressorPreset::PeakGuard,
    ];

    pub fn compressor(self) -> Compressor {
        let c = |threshold_db, ratio, attack_ms, release_ms, makeup_db, limiter| Compressor {
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            makeup_db,
            limiter,
        };
        match self {
            CompressorPreset::Gentle => c(-20.0, 2.0, 20.0, 250.0, 3.0, false),
            CompressorPreset::Voice => c(-18.0, 3.0, 10.0, 190.0, 5.0, true),
            CompressorPreset::Lecture => c(-22.0, 4.0, 10.0, 150.0, 8.0, true),
            CompressorPreset::Strong => c(-26.0, 6.0, 5.0, 120.0, 11.0, true),
            CompressorPreset::PeakGuard => c(-8.0, 20.0, 1.0, 80.0, 0.0, true),
        }
    }

    /// The preset these settings are (all the numbers the same), if any.
    pub fn of(c: &Compressor) -> Option<CompressorPreset> {
        CompressorPreset::ALL
            .into_iter()
            .find(|p| p.compressor().same_as(c))
    }
}

impl Default for Compressor {
    fn default() -> Self {
        CompressorPreset::Voice.compressor()
    }
}

impl Compressor {
    fn same_as(&self, o: &Compressor) -> bool {
        (self.threshold_db - o.threshold_db).abs() < 0.05
            && (self.ratio - o.ratio).abs() < 0.05
            && (self.attack_ms - o.attack_ms).abs() < 0.5
            && (self.release_ms - o.release_ms).abs() < 0.5
            && (self.makeup_db - o.makeup_db).abs() < 0.05
            && self.limiter == o.limiter
    }

    fn normalise(&mut self) {
        fn fix(v: &mut f64, r: (f64, f64), or: f64) {
            *v = if v.is_finite() { v.clamp(r.0, r.1) } else { or };
        }
        fix(&mut self.threshold_db, THRESHOLD_RANGE, -18.0);
        fix(&mut self.ratio, RATIO_RANGE, 3.0);
        fix(&mut self.attack_ms, ATTACK_RANGE, 10.0);
        fix(&mut self.release_ms, RELEASE_RANGE, 190.0);
        fix(&mut self.makeup_db, MAKEUP_RANGE, 0.0);
    }
}

/// Hiss and room noise taken out with a spectral gate (ffmpeg's `afftdn`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Denoise {
    /// How much quieter the noise is made, dB.
    pub amount_db: f64,
    /// How loud the noise is, dBFS (found from the quiet parts, or from a sample the user
    /// chose).
    pub floor_db: f64,
    /// Keep following the noise as it changes (a fan that starts, a window opened).
    pub follow: bool,
    /// The stretch the noise level was measured on, when it is known (shown on the strip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Span>,
}

pub const AMOUNT_RANGE: (f64, f64) = (3.0, 40.0);
pub const FLOOR_RANGE: (f64, f64) = (-80.0, -20.0);

impl Default for Denoise {
    fn default() -> Self {
        Denoise {
            amount_db: 12.0,
            floor_db: -50.0,
            follow: false,
            sample: None,
        }
    }
}

impl Denoise {
    fn normalise(&mut self) {
        self.amount_db = if self.amount_db.is_finite() {
            self.amount_db.clamp(AMOUNT_RANGE.0, AMOUNT_RANGE.1)
        } else {
            12.0
        };
        self.floor_db = if self.floor_db.is_finite() {
            self.floor_db.clamp(FLOOR_RANGE.0, FLOOR_RANGE.1)
        } else {
            -50.0
        };
        if self.sample.is_some_and(|s| !s.sane()) {
            self.sample = None;
        }
    }
}

/// Plosives ("p" and "b" breaths on the microphone): the low end is taken out for a moment
/// where one was found, and only there, so the voice keeps its body everywhere else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PopFix {
    /// Below this the sound is turned down inside a plosive, Hz.
    pub cutoff_hz: f64,
    /// By how much, dB.
    pub depth_db: f64,
    /// Where the plosives are ([`crate::scan`] finds them; the user adds and takes away).
    pub spans: Vec<Span>,
}

pub const CUTOFF_RANGE: (f64, f64) = (60.0, 300.0);
pub const DEPTH_RANGE: (f64, f64) = (6.0, 40.0);

impl Default for PopFix {
    fn default() -> Self {
        PopFix {
            cutoff_hz: 150.0,
            depth_db: 24.0,
            spans: Vec::new(),
        }
    }
}

impl PopFix {
    fn normalise(&mut self) {
        self.cutoff_hz = if self.cutoff_hz.is_finite() {
            self.cutoff_hz.clamp(CUTOFF_RANGE.0, CUTOFF_RANGE.1)
        } else {
            150.0
        };
        self.depth_db = if self.depth_db.is_finite() {
            self.depth_db.clamp(DEPTH_RANGE.0, DEPTH_RANGE.1)
        } else {
            24.0
        };
        self.spans = tidy_spans(&self.spans, MAX_POPS);
    }
}

/// Clipped peaks (the sound went over full scale and was flattened) rebuilt by ffmpeg's
/// `adeclip`. Where the clipping was found it is repaired there only; with no places known,
/// everywhere.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Declip {
    pub spans: Vec<Span>,
}

impl Declip {
    fn normalise(&mut self) {
        self.spans = tidy_spans(&self.spans, MAX_SPANS);
    }
}

/// The fixes of one layer. A part that is `None` is off.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioFx {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declip: Option<Declip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pops: Option<PopFix>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<Denoise>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressor: Option<Compressor>,
}

/// What the graph needs to know about the layer it works on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxContext {
    /// The mix's sample rate, and whether it has one channel or two (other layouts get no
    /// plosive repair: its gain is made per channel).
    pub rate: u32,
    pub channels: u8,
    /// Added to the seconds of the spans to get the time of the stream the graph reads: the
    /// source's own start for the video's sound (read with `-copyts`), 0 for a clip.
    pub offset_secs: f64,
    /// How many samples `afftdn` delays what it makes (measured: it depends on the rate).
    pub denoise_latency: u32,
}

impl AudioFx {
    /// Nothing is done.
    pub fn is_empty(&self) -> bool {
        self.declip.is_none()
            && self.pops.is_none()
            && self.denoise.is_none()
            && self.compressor.is_none()
    }

    /// Whether anything audibly changes: a part that is on and has something to do (a plosive
    /// fix with no plosives does nothing).
    pub fn changes_sound(&self) -> bool {
        self.declip.is_some()
            || self.denoise.is_some()
            || self.compressor.is_some()
            || self.pops.as_ref().is_some_and(|p| !p.spans.is_empty())
    }

    /// The numbers kept within their ranges, the places tidy.
    pub fn normalise(&mut self) {
        if let Some(d) = &mut self.declip {
            d.normalise();
        }
        if let Some(p) = &mut self.pops {
            p.normalise();
        }
        if let Some(d) = &mut self.denoise {
            d.normalise();
        }
        if let Some(c) = &mut self.compressor {
            c.normalise();
        }
    }

    /// Whether the compressor or the repair of clipping can put the sound over full scale (the
    /// mix then keeps a limiter on its sum).
    pub fn can_clip(&self) -> bool {
        self.declip.is_some() || self.compressor.is_some_and(|c| c.makeup_db > 0.0)
    }

    /// The filter graph from the label `input` to `output`, every chain ending in `;` (the
    /// labels in between start with `tag`); `None` when nothing is on. The stream read must be
    /// at the context's rate and channels.
    pub fn graph(&self, input: &str, output: &str, ctx: &FxContext, tag: &str) -> Option<String> {
        if !self.changes_sound() {
            return None;
        }
        let mut g = String::new();
        let mut cur = input.to_string();
        let mut step = 0usize;
        let label = |step: &mut usize| {
            *step += 1;
            format!("{tag}f{step}")
        };
        if let Some(d) = &self.declip {
            let out = label(&mut step);
            let _ = write!(g, "[{cur}]{}[{out}];", declip_filter(d, ctx));
            cur = out;
        }
        if let Some(p) = self.pops.as_ref().filter(|p| !p.spans.is_empty())
            && let Some(chain) = pop_graph(p, ctx, tag)
        {
            let out = label(&mut step);
            g.push_str(&chain.replace("{in}", &cur).replace("{out}", &out));
            cur = out;
        }
        if let Some(d) = &self.denoise {
            let out = label(&mut step);
            let _ = write!(g, "[{cur}]{}[{out}];", denoise_filter(d, ctx));
            cur = out;
        }
        if let Some(c) = &self.compressor {
            let out = label(&mut step);
            let _ = write!(g, "[{cur}]{}[{out}];", compressor_filter(c));
            cur = out;
        }
        if cur == input {
            return None;
        }
        // The last chain's label becomes the output.
        let last = format!("[{cur}];");
        let at = g.rfind(&last)?;
        g.replace_range(at..at + last.len(), &format!("[{output}];"));
        Some(g)
    }
}

/// Linear amplitude of a level in dB.
fn lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// `adeclip`, over the places found (a little wider) or everywhere.
fn declip_filter(d: &Declip, ctx: &FxContext) -> String {
    if d.spans.is_empty() {
        return "adeclip".into();
    }
    let mut when = String::new();
    for (i, s) in d.spans.iter().enumerate() {
        if i > 0 {
            when.push('+');
        }
        let _ = write!(
            when,
            "between(t,{:.4},{:.4})",
            (s.start - 0.05).max(0.0) + ctx.offset_secs,
            s.end + 0.05 + ctx.offset_secs
        );
    }
    format!("adeclip=enable='{when}'")
}

/// `afftdn` with the noise level that was measured, its delay taken out.
fn denoise_filter(d: &Denoise, ctx: &FxContext) -> String {
    let mut f = format!(
        "afftdn=nr={:.1}:nf={:.1}:nt=w{}",
        d.amount_db,
        d.floor_db,
        if d.follow { ":tn=1" } else { "" }
    );
    if ctx.denoise_latency > 0 {
        // What the filter makes lags its timestamps; they are put back by the lag, so the
        // sound is where it was (the first moments, made of nothing, fall before the start).
        let _ = write!(f, ",asetpts=PTS-{}/{}/TB", ctx.denoise_latency, ctx.rate);
    }
    f
}

/// `acompressor` (levels given in linear amplitude, which every ffmpeg takes) and the ceiling.
fn compressor_filter(c: &Compressor) -> String {
    let mut f = format!(
        "acompressor=threshold={:.6}:ratio={:.2}:attack={:.1}:release={:.1}:makeup={:.4}:knee=2.83",
        lin(c.threshold_db).clamp(0.000977, 1.0),
        c.ratio,
        c.attack_ms,
        c.release_ms,
        lin(c.makeup_db).clamp(1.0, 64.0)
    );
    if c.limiter {
        f.push_str(",alimiter=limit=0.891251:attack=5:release=50:level=0:latency=1");
    }
    f
}

/// The plosive repair, a graph with `{in}` and `{out}` to fill: the sound is split, one copy
/// passes a steep high-pass (two stages), and the two are cross-faded with a smooth curve that is
/// 0 everywhere but inside a plosive. Outside them the first copy passes whole (times 1, plus
/// the other times 0), so the sound is exactly as it was; inside, the low end gives way by the
/// depth. (Subtracting a low-passed copy would not do: a filter's phase makes the two fail to
/// cancel.)
fn pop_graph(p: &PopFix, ctx: &FxContext, tag: &str) -> Option<String> {
    if ctx.channels == 0 || ctx.channels > 2 {
        return None;
    }
    // The share of the sound that is the high-passed copy at the deepest.
    let share = 1.0 - lin(-p.depth_db);
    const EDGE: f64 = 0.012;
    let mut env = String::new();
    for (i, s) in p.spans.iter().enumerate() {
        if i > 0 {
            env.push('+');
        }
        let (a, b) = (s.start + ctx.offset_secs, s.end + ctx.offset_secs);
        // Each plosive: 1 inside, rising and falling over EDGE seconds at its two ends.
        let _ = write!(env, "clip(min((t-{a:.4})/{EDGE},({b:.4}-t)/{EDGE}),0,1)");
    }
    let hp = p.cutoff_hz;
    Some(format!(
        "[{{in}}]asplit=2[{tag}pa][{tag}pb];\
         [{tag}pb]highpass=f={hp:.1}:poles=2,highpass=f={hp:.1}:poles=2,aeval='val(ch)*{share:.4}*({env})':c=same[{tag}ph];\
         [{tag}pa]aeval='val(ch)*(1-{share:.4}*({env}))':c=same[{tag}pk];\
         [{tag}pk][{tag}ph]amix=inputs=2:duration=first:dropout_transition=0:normalize=0[{{out}}];"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: FxContext = FxContext {
        rate: 48_000,
        channels: 2,
        offset_secs: 0.0,
        denoise_latency: 0,
    };

    #[test]
    fn nothing_on_is_no_graph() {
        assert!(AudioFx::default().is_empty());
        assert_eq!(AudioFx::default().graph("a", "b", &CTX, "x"), None);
        // A plosive fix that found none does nothing.
        let fx = AudioFx {
            pops: Some(PopFix::default()),
            ..AudioFx::default()
        };
        assert!(!fx.changes_sound());
        assert_eq!(fx.graph("a", "b", &CTX, "x"), None);
    }

    #[test]
    fn the_graph_runs_from_the_input_to_the_output_in_the_usual_order() {
        let fx = AudioFx {
            declip: Some(Declip::default()),
            pops: Some(PopFix {
                spans: vec![Span::new(1.0, 1.1)],
                ..PopFix::default()
            }),
            denoise: Some(Denoise::default()),
            compressor: Some(Compressor::default()),
        };
        let g = fx.graph("in", "out", &CTX, "q").unwrap();
        let at = |s: &str| g.find(s).unwrap_or_else(|| panic!("{s} in {g}"));
        assert!(g.starts_with("[in]adeclip[qf1];"), "{g}");
        assert!(at("adeclip") < at("highpass"));
        assert!(at("highpass") < at("afftdn"));
        assert!(at("afftdn") < at("acompressor"));
        assert!(g.ends_with("[out];"), "{g}");
        // Every label that is read is made.
        for label in ["qf1", "qf2", "qf3", "qpa", "qpb", "qph", "qpk"] {
            assert!(g.contains(&format!("[{label}]")), "{label} in {g}");
        }
    }

    #[test]
    fn the_places_are_tidied_and_capped() {
        let spans = vec![
            Span::new(5.0, 6.0),
            Span::new(1.0, 2.0),
            Span::new(1.5, 2.5),
            Span::new(f64::NAN, 3.0),
            Span::new(-1.0, 1.0),
        ];
        assert_eq!(
            tidy_spans(&spans, MAX_SPANS),
            vec![Span::new(1.0, 2.5), Span::new(5.0, 6.0)]
        );
        let many: Vec<Span> = (0..400)
            .map(|i| Span::new(i as f64, i as f64 + 0.1))
            .collect();
        assert_eq!(tidy_spans(&many, MAX_SPANS).len(), MAX_SPANS);
        assert_eq!(tidy_spans(&many, MAX_POPS).len(), MAX_POPS);
    }

    #[test]
    fn numbers_are_brought_into_range() {
        let mut fx = AudioFx {
            compressor: Some(Compressor {
                threshold_db: f64::NAN,
                ratio: 99.0,
                attack_ms: 0.0,
                release_ms: 1e9,
                makeup_db: -3.0,
                limiter: false,
            }),
            denoise: Some(Denoise {
                amount_db: 500.0,
                floor_db: 0.0,
                follow: false,
                sample: Some(Span::new(3.0, 2.0)),
            }),
            ..AudioFx::default()
        };
        fx.normalise();
        let c = fx.compressor.unwrap();
        assert_eq!(
            (
                c.threshold_db,
                c.ratio,
                c.attack_ms,
                c.release_ms,
                c.makeup_db
            ),
            (-18.0, 20.0, 1.0, 1000.0, 0.0)
        );
        let d = fx.denoise.unwrap();
        assert_eq!((d.amount_db, d.floor_db, d.sample), (40.0, -20.0, None));
    }

    #[test]
    fn the_presets_are_found_again_and_are_in_range() {
        for p in CompressorPreset::ALL {
            let c = p.compressor();
            assert_eq!(CompressorPreset::of(&c), Some(p));
            let mut n = AudioFx {
                compressor: Some(c),
                ..AudioFx::default()
            };
            n.normalise();
            assert_eq!(n.compressor, Some(c), "{p:?} is within its ranges");
        }
        let mut c = CompressorPreset::Voice.compressor();
        c.ratio = 3.5;
        assert_eq!(CompressorPreset::of(&c), None);
    }

    #[test]
    fn a_file_without_fixes_and_one_with_unknown_parts_both_read() {
        let fx: AudioFx = serde_json::from_str("{}").unwrap();
        assert!(fx.is_empty());
        let fx: AudioFx =
            serde_json::from_str(r#"{"compressor":{"threshold_db":-20,"ratio":2,"attack_ms":20,"release_ms":250,"makeup_db":3,"limiter":false},"future":1}"#)
                .unwrap();
        assert!(fx.compressor.is_some());
        // Off parts are not written.
        assert_eq!(serde_json::to_string(&AudioFx::default()).unwrap(), "{}");
    }

    #[test]
    fn the_sound_read_with_an_offset_has_the_places_moved_with_it() {
        let ctx = FxContext {
            offset_secs: 10.0,
            ..CTX
        };
        let fx = AudioFx {
            pops: Some(PopFix {
                spans: vec![Span::new(1.0, 1.2)],
                ..PopFix::default()
            }),
            ..AudioFx::default()
        };
        let g = fx.graph("a", "b", &ctx, "z").unwrap();
        assert!(
            g.contains("(t-11.0000)/0.012") && g.contains("(11.2000-t)/0.012"),
            "{g}"
        );
    }

    #[test]
    fn a_delay_of_the_noise_filter_is_put_back() {
        let ctx = FxContext {
            denoise_latency: 1200,
            ..CTX
        };
        let fx = AudioFx {
            denoise: Some(Denoise::default()),
            ..AudioFx::default()
        };
        let g = fx.graph("a", "b", &ctx, "z").unwrap();
        assert!(
            g.contains("afftdn=nr=12.0:nf=-50.0:nt=w,asetpts=PTS-1200/48000/TB"),
            "{g}"
        );
    }
}
