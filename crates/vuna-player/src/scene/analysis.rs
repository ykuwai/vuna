//! What the scene detector looks at: the timestamped thumbnail image of each frame, and the
//! rules that turn a series of them into cuts. Pure code, no mpv.

use super::*;

/// The video filter that shrinks every frame to the analysed size and writes its timestamp below
/// it, so that a rendered image carries its own time.
///
/// Rows `THUMB_H..FULL_H` hold the frame time in milliseconds, bit `x` in column `x` as black or
/// white (32 bits: 49 days). The picture is converted to 4:4:4 first so that no chroma of the
/// picture bleeds into those rows. The graph is tiny, so it runs without extra threads.
pub(super) fn time_stamp_filter() -> String {
    let (w, h, full_h) = (THUMB_W, THUMB_H, FULL_H);
    format!(
        "lavfi=graph=[scale={w}:{h}:flags=area,setsar=1,format=yuv444p,pad={w}:{full_h}:0:0:black,\
         geq=lum='if(lt(Y,{h}),lum(X,Y),255*mod(floor(floor(max(T,0)*1000+0.5)/pow(2,X)),2))'\
         :cb='if(lt(Y,{h}),cb(X,Y),128)':cr='if(lt(Y,{h}),cr(X,Y),128)']:o=[threads=1]"
    )
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    // BT.601 weights in 1/256.
    ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8
}

/// Reads the timestamp written by [`time_stamp_filter`] from a rendered rgb0 image. `None` unless
/// all stamp rows show the same clean black/white bit pattern.
pub(super) fn read_stamp(image: &[u8], stride: usize) -> Option<f64> {
    let mut value = None;
    for row in image.chunks(stride).skip(THUMB_H).take(STAMP_ROWS) {
        let mut bits = 0u64;
        for (x, &[r, g, b, _]) in row[..THUMB_W * 4].as_chunks::<4>().0.iter().enumerate() {
            match luma(r, g, b) {
                0..=63 => {}
                192.. => bits |= 1 << x,
                _ => return None,
            }
        }
        if value.is_some_and(|v| v != bits) {
            return None;
        }
        value = Some(bits);
    }
    value.map(|ms| ms as f64 / 1000.0)
}

/// What the detector keeps of one frame.
#[derive(Clone)]
pub(super) struct Frame {
    pub(super) time: f64,
    /// Mean brightness, 0..=1.
    pub(super) mean: f32,
    /// The picture is (nearly) black: the middle of a fade to black, a black hold.
    pub(super) black: bool,
    luma: [u8; THUMB_PIXELS],
    /// `HIST_BINS` bins for R, then G, then B.
    hist: [u16; 3 * HIST_BINS],
    pub(super) sig: Signature,
}

impl Frame {
    /// From the picture part of a stride-padded rgb0 image.
    pub(super) fn from_rgb0(time: f64, image: &[u8], stride: usize) -> Self {
        let mut luma_px = [0; THUMB_PIXELS];
        let mut hist = [0; 3 * HIST_BINS];
        let shift = 8 - HIST_BINS.trailing_zeros();
        for (y, row) in image.chunks(stride).take(THUMB_H).enumerate() {
            for (x, &[r, g, b, _]) in row[..THUMB_W * 4].as_chunks::<4>().0.iter().enumerate() {
                luma_px[y * THUMB_W + x] = luma(r, g, b);
                hist[usize::from(r >> shift)] += 1;
                hist[HIST_BINS + usize::from(g >> shift)] += 1;
                hist[2 * HIST_BINS + usize::from(b >> shift)] += 1;
            }
        }
        let (mean, black) = darkness(&luma_px);
        Self {
            time,
            mean,
            black,
            luma: luma_px,
            hist,
            sig: Signature::from_rgb0(image, stride),
        }
    }
}

/// A frame counts as black when its mean luma and its bright end (95th percentile) are both
/// low. Both, so that a dark scene with a few lit spots (a night street) is not black. Levels
/// are 0..=255 luma of the shrunken picture.
const BLACK_MEAN: f32 = 20.0;
const BLACK_P95: u8 = 40;

/// Mean brightness (0..=1) of a picture and whether it is black.
fn darkness(luma: &[u8; THUMB_PIXELS]) -> (f32, bool) {
    let sum: u32 = luma.iter().map(|&v| u32::from(v)).sum();
    let mean = sum as f32 / THUMB_PIXELS as f32;
    let mut counts = [0u16; 256];
    for &v in luma {
        counts[usize::from(v)] += 1;
    }
    let mut seen = 0usize;
    let mut p95 = 0u8;
    for (level, &n) in counts.iter().enumerate() {
        seen += usize::from(n);
        if seen * 100 >= THUMB_PIXELS * 95 {
            p95 = level as u8;
            break;
        }
    }
    (mean / 255.0, mean <= BLACK_MEAN && p95 <= BLACK_P95)
}

/// The shortest black stretch (first to last black frame, seconds) that is a fade to black or a
/// hold of black rather than a flash of a frame or two.
const MIN_BLACK_SPAN: f64 = 0.12;
/// A black stretch longer than this (seconds) is footage that is merely very dark, not a fade.
const MAX_BLACK_SPAN: f64 = 15.0;

/// A stretch of black frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BlackRun {
    /// The first black frame.
    pub(super) start: f64,
    /// The first picture after the black: where the next scene (or its fade in) begins.
    pub(super) end: f64,
}

/// Finds the black runs in a series of frames in time order.
#[derive(Default)]
pub(super) struct BlackTracker {
    /// First and last black frame of the run in progress.
    open: Option<(f64, f64)>,
    runs: Vec<BlackRun>,
}

impl BlackTracker {
    pub(super) fn push(&mut self, time: f64, black: bool) {
        match (black, self.open) {
            (true, None) => self.open = Some((time, time)),
            (true, Some((start, _))) => self.open = Some((start, time)),
            (false, Some((start, last))) => {
                self.open = None;
                if (MIN_BLACK_SPAN..=MAX_BLACK_SPAN).contains(&(last - start)) {
                    self.runs.push(BlackRun { start, end: time });
                }
            }
            (false, None) => {}
        }
    }

    /// The finished runs. One still going at the end of the stream has no end: dropped.
    pub(super) fn finish(self) -> Vec<BlackRun> {
        self.runs
    }
}

/// Hue bins of a [`Signature`], plus three for pictures without colour (dark, grey, light).
const HUES: usize = 12;
const COLOUR_BINS: usize = HUES + 3;
/// Brightness bins of a [`Signature`].
const LEVELS: usize = 6;
/// Pixels with less saturation or brightness than this have no hue worth counting.
const MIN_SATURATION: f32 = 0.2;
const MIN_VALUE: f32 = 0.15;

/// What a picture looks like as a whole, for telling places apart (see [`super::chapters`]): the
/// colours (a hue histogram, in which the pixels without colour count as dark, grey or light),
/// the brightness distribution, the mean brightness and saturation and how busy the picture is.
/// A different camera angle in the same room changes the layout, which this hardly notices; a
/// different place changes the colours and brightness.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Signature {
    colour: [f32; COLOUR_BINS],
    level: [f32; LEVELS],
    /// Mean brightness and mean saturation, each 0..=1.
    scalars: [f32; 2],
}

/// What the detector keeps of a picture over the whole scan: one per half second at most.
#[derive(Clone, Debug)]
pub(super) struct Sample {
    pub(super) time: f64,
    pub(super) sig: Signature,
}

impl Signature {
    fn from_rgb0(image: &[u8], stride: usize) -> Self {
        let mut colour = [0f32; COLOUR_BINS];
        let mut level = [0f32; LEVELS];
        let (mut value_sum, mut saturation_sum) = (0f32, 0f32);
        for row in image.chunks(stride).take(THUMB_H) {
            for &[r, g, b, _] in row[..THUMB_W * 4].as_chunks::<4>().0 {
                let (r, g, b) = (
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                );
                let max = r.max(g).max(b);
                let delta = max - r.min(g).min(b);
                let saturation = if max > 0.0 { delta / max } else { 0.0 };
                if saturation >= MIN_SATURATION && max >= MIN_VALUE {
                    let sector = if max == r {
                        ((g - b) / delta).rem_euclid(6.0)
                    } else if max == g {
                        (b - r) / delta + 2.0
                    } else {
                        (r - g) / delta + 4.0
                    };
                    colour[((sector * HUES as f32 / 6.0) as usize).min(HUES - 1)] += 1.0;
                } else if max < 0.25 {
                    colour[HUES] += 1.0;
                } else if max < 0.7 {
                    colour[HUES + 1] += 1.0;
                } else {
                    colour[HUES + 2] += 1.0;
                }
                level[((max * LEVELS as f32) as usize).min(LEVELS - 1)] += 1.0;
                value_sum += max;
                saturation_sum += saturation;
            }
        }
        let pixels = THUMB_PIXELS as f32;
        colour
            .iter_mut()
            .chain(&mut level)
            .for_each(|v| *v /= pixels);
        // Neighbouring hues and brightnesses are alike: spread every pixel over its neighbours,
        // so that orange and yellow overlap while orange and blue do not.
        let mut hues = [0f32; HUES];
        hues.copy_from_slice(&colour[..HUES]);
        for _ in 0..2 {
            let mut next = [0f32; HUES];
            for (i, v) in next.iter_mut().enumerate() {
                *v = 0.25 * hues[(i + HUES - 1) % HUES]
                    + 0.5 * hues[i]
                    + 0.25 * hues[(i + 1) % HUES];
            }
            hues = next;
        }
        colour[..HUES].copy_from_slice(&hues);
        let mut smooth = level;
        for (i, v) in smooth.iter_mut().enumerate() {
            *v = 0.25 * level[i.saturating_sub(1)]
                + 0.5 * level[i]
                + 0.25 * level[(i + 1).min(LEVELS - 1)];
        }
        let level = smooth;
        Self {
            colour,
            level,
            scalars: [value_sum / pixels, saturation_sum / pixels],
        }
    }

    /// The mean of several signatures (at least one).
    pub(super) fn mean<'a>(all: impl Iterator<Item = &'a Signature>) -> Self {
        let mut sum = Self {
            colour: [0.0; COLOUR_BINS],
            level: [0.0; LEVELS],
            scalars: [0.0; 2],
        };
        let mut n = 0.0;
        for s in all {
            n += 1.0;
            sum.colour
                .iter_mut()
                .zip(&s.colour)
                .for_each(|(a, b)| *a += b);
            sum.level
                .iter_mut()
                .zip(&s.level)
                .for_each(|(a, b)| *a += b);
            sum.scalars
                .iter_mut()
                .zip(&s.scalars)
                .for_each(|(a, b)| *a += b);
        }
        let n = f32::max(n, 1.0);
        sum.colour
            .iter_mut()
            .chain(&mut sum.level)
            .chain(&mut sum.scalars)
            .for_each(|v| *v /= n);
        sum
    }

    /// How different two pictures (or scene averages) look, 0 (alike) ..= 1. The colours count
    /// most, since a place keeps its palette while the camera moves about in it; hues far apart
    /// differ fully, grey (or dark) pixels count half.
    pub(super) fn distance(&self, other: &Self) -> f32 {
        let l1 =
            |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / 2.0;
        let scalar = |i: usize| (self.scalars[i] - other.scalars[i]).abs();
        let colour = (l1(&self.colour[..HUES], &other.colour[..HUES])
            + 0.5 * l1(&self.colour[HUES..], &other.colour[HUES..]))
        .min(1.0);
        0.65 * colour + 0.15 * l1(&self.level, &other.level) + 0.1 * scalar(0) + 0.1 * scalar(1)
    }

    /// A picture of one palette: `hue` picks the colour bin (wraps), `level` the brightness.
    #[cfg(test)]
    pub(super) fn synthetic(hue: usize, level: f32) -> Self {
        let mut colour = [0.0; COLOUR_BINS];
        colour[hue % HUES] = 1.0;
        let mut levels = [0.0; LEVELS];
        levels[((level * LEVELS as f32) as usize).min(LEVELS - 1)] = 1.0;
        Self {
            colour,
            level: levels,
            scalars: [level, 0.6],
        }
    }

    /// `self` moved `share` (0..=1) of the way to `other`: a soft change of palette.
    #[cfg(test)]
    pub(super) fn blend(&self, other: &Self, share: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * share;
        let mut out = self.clone();
        for (v, o) in out.colour.iter_mut().zip(&other.colour) {
            *v = mix(*v, *o);
        }
        for (v, o) in out.level.iter_mut().zip(&other.level) {
            *v = mix(*v, *o);
        }
        for (v, o) in out.scalars.iter_mut().zip(&other.scalars) {
            *v = mix(*v, *o);
        }
        out
    }
}

fn score_parts(a: &Frame, b: &Frame) -> (f32, f32) {
    let mad: u32 = a
        .luma
        .iter()
        .zip(&b.luma)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    let hist: u32 = a
        .hist
        .iter()
        .zip(&b.hist)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    (
        mad as f32 / (THUMB_PIXELS as f32 * 255.0),
        // Each channel's L1 distance is at most 2 * pixels.
        hist as f32 / (3.0 * 2.0 * THUMB_PIXELS as f32),
    )
}

/// How different two frames look, 0 (identical) ..= 1: the mean of two views, the mean absolute
/// luma difference of the tiny images (a new layout, even in the same colours) and the histogram
/// distance (new colours; insensitive to movement within the shot). A pan or zoom moves mostly
/// the first, a cut usually both.
fn distance(a: &Frame, b: &Frame) -> f32 {
    let (mad, hist) = score_parts(a, b);
    (mad + hist) / 2.0
}

/// How different `frame` looks from `previous`, or `None` if it is not later (a timestamp
/// glitch).
fn score(previous: &Frame, frame: &Frame, kind: &str) -> Option<f32> {
    if frame.time <= previous.time {
        return None;
    }
    let (mad, hist) = score_parts(previous, frame);
    trace!(
        "scene {kind} {:9.3} (gap {:6.3}) mad {mad:.3} hist {hist:.3}",
        frame.time,
        frame.time - previous.time
    );
    Some((mad + hist) / 2.0)
}

/// What a cut detector found: where the new picture starts, how different it is, and what it
/// looks like.
#[derive(Clone)]
pub(super) struct FoundCut {
    pub(super) time: f64,
    pub(super) score: f32,
    pub(super) sig: Signature,
}

/// Keyframe mode: a cut where a keyframe clearly differs from the previous keyframe.
#[derive(Default)]
pub(super) struct KeyframeCuts {
    previous: Option<Frame>,
    /// How different the last keyframe was from the one before it.
    pub(super) last_score: f32,
}

impl KeyframeCuts {
    pub(super) fn push(&mut self, frame: &Frame) -> Option<(f64, f32)> {
        self.last_score = 0.0;
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "key")?;
        self.last_score = s;
        (s >= KEYFRAME_THRESHOLD).then_some((frame.time, s))
    }
}

/// Dense mode: a cut where one frame-to-frame change is large, both absolutely and compared with
/// the typical change of the recent frames, and that stays: the frame after it must look like it
/// and not like the picture before (a single odd frame, a flash or a decoding glitch, is not a
/// cut).
#[derive(Default)]
pub(super) struct DenseCuts {
    /// The last picture taken to be of the scene in progress.
    base: Option<Frame>,
    /// A frame that differs a lot from `base`, waiting for the frame after it.
    pending: Option<(Frame, f32)>,
    recent: VecDeque<f32>,
}

impl DenseCuts {
    /// Takes the next frame; a cut is reported when the frame after it has confirmed it.
    pub(super) fn push(&mut self, frame: &Frame) -> Option<FoundCut> {
        let mut found = None;
        if let Some((candidate, s)) = self.pending.take()
            && frame.time > candidate.time
            && self
                .base
                .as_ref()
                .is_some_and(|base| distance(&candidate, frame) < distance(base, frame))
        {
            found = Some(FoundCut {
                time: candidate.time,
                score: s,
                sig: candidate.sig.clone(),
            });
            self.base = Some(candidate);
        }
        let Some(base) = self.base.clone() else {
            self.base = Some(frame.clone());
            return found;
        };
        let Some(s) = score(&base, frame, "dense") else {
            return found;
        };
        let typical = median(&self.recent);
        if self.recent.len() == DENSE_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        if s >= DENSE_THRESHOLD && s >= typical * DENSE_RELATIVE {
            self.pending = Some((frame.clone(), s));
        } else {
            self.base = Some(frame.clone());
        }
        found
    }
}

fn median(values: &VecDeque<f32>) -> f32 {
    let mut sorted: Vec<f32> = values.iter().copied().collect();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

/// What keyframe mode knows of a keyframe, to pick the stretches worth a closer look.
#[derive(Debug, Clone, Copy)]
pub(super) struct Key {
    pub(super) time: f64,
    pub(super) mean: f32,
    pub(super) black: bool,
    /// How different it is from the keyframe before it.
    pub(super) score: f32,
}

/// Between two keyframes whose pictures differ by at least this much something happened that the
/// keyframes cannot place (below the cut threshold: a fade, a dissolve, a cut the encoder did
/// not mark).
const REFINE_SCORE: f32 = 0.10;
/// ... or one is this much darker than the other (a fade to or from black).
const REFINE_DARKER: f32 = 0.55;
/// Stretches longer than this (seconds) are looked at only at their end.
pub(super) const REFINE_MAX_STRETCH: f64 = 30.0;
/// The decoding of the closer looks is at most this share of the video (but at least the
/// floor, seconds): the keyframe scan stays much cheaper than decoding everything.
const REFINE_SHARE: f64 = 0.25;
const REFINE_FLOOR: f64 = 240.0;
/// ... but never more than this, however long the video.
const REFINE_CAP: f64 = 900.0;
/// A stretch is looked at up to this long after its end keyframe, for the frame that confirms
/// a cut there.
pub(super) const REFINE_TAIL: f64 = 0.5;

/// A stretch between keyframes to decode frame by frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Window {
    pub(super) start: f64,
    pub(super) end: f64,
    /// A keyframe at either end is black or much darker than the other: what the keyframes took
    /// for a change may be the fade.
    pub(super) faded: bool,
}

/// The stretches between keyframes to decode frame by frame: where the pictures changed or
/// darkened. Touching stretches are joined. The most changed come first when there is more than
/// the budget allows.
pub(super) fn refine_windows(keys: &[Key], duration: f64) -> Vec<Window> {
    let mut wanted: Vec<(Window, f32)> = keys
        .windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            let (low, high) = (a.mean.min(b.mean), a.mean.max(b.mean));
            let darker = high > 0.08 && low < high * REFINE_DARKER;
            let faded = a.black || b.black || darker;
            (b.score >= REFINE_SCORE || faded).then(|| {
                // A black or nearly black keyframe is most likely a fade, a mere change of
                // brightness between scenes least.
                let weight = if a.black || b.black || low < 0.15 {
                    2.0 + b.score
                } else if faded {
                    1.0 + b.score
                } else {
                    b.score
                };
                let window = Window {
                    start: a.time.max(b.time - REFINE_MAX_STRETCH),
                    end: b.time,
                    faded,
                };
                (window, weight)
            })
        })
        .collect();
    let budget = (duration * REFINE_SHARE).clamp(REFINE_FLOOR, REFINE_CAP);
    wanted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut spent = 0.0;
    wanted.retain(|(w, _)| {
        spent += w.end - w.start;
        spent <= budget
    });
    wanted.sort_by(|a, b| a.0.start.total_cmp(&b.0.start));
    let mut joined: Vec<Window> = Vec::new();
    for (window, _) in wanted {
        match joined.last_mut() {
            Some(last) if window.start <= last.end + 1e-3 => {
                last.end = last.end.max(window.end);
                last.faded |= window.faded;
            }
            _ => joined.push(window),
        }
    }
    for window in &mut joined {
        window.end += REFINE_TAIL;
    }
    joined
}

/// Decides from the first keyframe gaps whether keyframes are dense enough to mark cuts.
#[derive(Default)]
pub(super) struct GopProbe {
    last: Option<f64>,
    gaps: Vec<f64>,
}

impl GopProbe {
    pub(super) fn push(&mut self, time: f64) -> Option<Mode> {
        if let Some(last) = self.last.replace(time)
            && time > last
        {
            self.gaps.push(time - last);
        }
        (self.gaps.len() >= GOP_PROBE_GAPS).then(|| self.verdict())
    }

    /// At the end of the file: also counts the stretch after the last keyframe.
    pub(super) fn finish(&mut self, duration: Option<f64>) -> Mode {
        if let (Some(last), Some(duration)) = (self.last, duration)
            && duration > last
        {
            self.gaps.push(duration - last);
        }
        self.verdict()
    }

    fn verdict(&self) -> Mode {
        let mut gaps = self.gaps.clone();
        gaps.sort_by(f64::total_cmp);
        match gaps.get(gaps.len() / 2) {
            Some(&median) if median > LONG_GOP => Mode::Dense,
            _ => Mode::Keyframes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// Decode keyframes only.
    Keyframes,
    /// Decode everything but B-frames.
    Dense,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of one colour, with `spots` bright pixels.
    fn frame(time: f64, rgb: [u8; 3], spots: usize) -> Frame {
        let mut image = vec![0u8; STRIDE * FULL_H];
        for (y, row) in image.chunks_mut(STRIDE).take(THUMB_H).enumerate() {
            for (x, px) in row[..THUMB_W * 4].chunks_mut(4).enumerate() {
                let color = if y * THUMB_W + x < spots {
                    [255; 3]
                } else {
                    rgb
                };
                px[..3].copy_from_slice(&color);
            }
        }
        Frame::from_rgb0(time, &image, STRIDE)
    }

    #[test]
    fn black_means_nearly_all_dark() {
        assert!(frame(0.0, [0, 0, 0], 0).black);
        assert!(frame(0.0, [10, 10, 12], 0).black);
        // A few lit spots do not make a picture non-black (the 95th percentile)...
        assert!(frame(0.0, [4, 4, 4], 20).black);
        // ... but a night street with a lit shop window does: a tenth of the picture is bright.
        assert!(!frame(0.0, [12, 12, 12], 60).black);
        assert!(!frame(0.0, [60, 60, 60], 0).black);
        assert!(!frame(0.0, [128, 128, 128], 0).black);
        let mid = frame(0.0, [128, 128, 128], 0);
        assert!((mid.mean - 0.5).abs() < 0.01);
    }

    fn runs_of(times_and_black: &[(f64, bool)]) -> Vec<BlackRun> {
        let mut tracker = BlackTracker::default();
        for &(time, black) in times_and_black {
            tracker.push(time, black);
        }
        tracker.finish()
    }

    #[test]
    fn black_runs_start_at_the_first_black_frame_and_end_at_the_first_picture() {
        let at = |i: f64| i / 24.0;
        let frames: Vec<(f64, bool)> = (0..48)
            .map(|i| (at(f64::from(i)), (10..30).contains(&i)))
            .collect();
        assert_eq!(
            runs_of(&frames),
            [BlackRun {
                start: at(10.0),
                end: at(30.0)
            }]
        );
    }

    #[test]
    fn a_flash_of_two_black_frames_is_not_a_run() {
        let at = |i: f64| i / 24.0;
        let frames: Vec<(f64, bool)> = (0..48)
            .map(|i| (at(f64::from(i)), (20..22).contains(&i)))
            .collect();
        assert!(runs_of(&frames).is_empty());
        // Four frames (a sixth of a second) are a deliberate cut to black.
        let frames: Vec<(f64, bool)> = (0..48)
            .map(|i| (at(f64::from(i)), (20..24).contains(&i)))
            .collect();
        assert_eq!(runs_of(&frames).len(), 1);
    }

    #[test]
    fn footage_that_stays_dark_is_not_a_fade() {
        let frames: Vec<(f64, bool)> = (0..1200)
            .map(|i| (f64::from(i) / 24.0, (100..600).contains(&i)))
            .collect();
        assert!(runs_of(&frames).is_empty());
    }

    #[test]
    fn a_run_without_an_end_is_dropped() {
        let frames: Vec<(f64, bool)> = (0..48).map(|i| (f64::from(i) / 24.0, i >= 30)).collect();
        assert!(runs_of(&frames).is_empty());
    }

    fn key(time: f64, mean: f32, score: f32) -> Key {
        Key {
            time,
            mean,
            black: mean < 0.05,
            score,
        }
    }

    #[test]
    fn stretches_to_look_at_are_where_pictures_differ_or_darken() {
        let keys = [
            key(0.0, 0.4, 0.0),
            key(10.0, 0.4, 0.02), // alike: nothing to see
            key(20.0, 0.4, 0.03),
            key(30.0, 0.4, 0.45),  // a cut
            key(40.0, 0.12, 0.05), // darker: a fade
            key(50.0, 0.4, 0.05),  // brighter again
            key(60.0, 0.4, 0.01),
        ];
        let windows = refine_windows(&keys, 600.0);
        assert_eq!(windows.len(), 1, "{windows:?}");
        // From the keyframe before the cut to the one after the fade (joined), and a moment past.
        assert_eq!(windows[0].start, 20.0);
        assert!((windows[0].end - 50.5).abs() < 1e-9);
        assert!(windows[0].faded);
        // A cut alone is not a fade.
        let cut_only = [
            key(0.0, 0.4, 0.0),
            key(10.0, 0.4, 0.0),
            key(20.0, 0.45, 0.5),
        ];
        let windows = refine_windows(&cut_only, 600.0);
        assert_eq!(windows.len(), 1);
        assert!(!windows[0].faded);
        assert_eq!(windows[0].start, 10.0);
    }

    #[test]
    fn a_black_keyframe_is_looked_at_on_both_sides() {
        let keys = [
            key(0.0, 0.4, 0.0),
            key(10.0, 0.01, 0.4),
            key(20.0, 0.4, 0.4),
        ];
        let windows = refine_windows(&keys, 600.0);
        assert_eq!(windows.len(), 1);
        assert_eq!((windows[0].start, windows[0].faded), (0.0, true));
    }

    #[test]
    fn long_stretches_are_looked_at_only_at_their_end() {
        let keys = [key(0.0, 0.4, 0.0), key(100.0, 0.4, 0.5)];
        let windows = refine_windows(&keys, 6000.0);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].start, 70.0);
    }

    #[test]
    fn looking_closer_has_a_budget() {
        // Fifty changed stretches of 20 s in a 40 minute video: a quarter of it would be 600 s;
        // the most changed come first.
        let keys: Vec<Key> = (0..=50)
            .map(|i| key(f64::from(i) * 20.0, 0.4, 0.2 + 0.005 * (i % 10) as f32))
            .collect();
        let windows = refine_windows(&keys, 2400.0);
        let total: f64 = windows.iter().map(|w| w.end - w.start - REFINE_TAIL).sum();
        assert!(total <= 600.0 + 1e-9, "{total}");
        assert!(total >= 580.0, "{total}");
        // However long the video, a stretch budget is capped.
        let long = refine_windows(&keys, 20_000.0);
        let total: f64 = long.iter().map(|w| w.end - w.start - REFINE_TAIL).sum();
        assert!(total <= REFINE_CAP + 1e-9, "{total}");
    }

    #[test]
    fn a_hard_cut_is_found_when_the_next_frame_confirms_it() {
        let mut cuts = DenseCuts::default();
        let mut found = Vec::new();
        for i in 0..40 {
            let rgb = if i < 20 { [200, 40, 40] } else { [40, 40, 200] };
            found.extend(cuts.push(&frame(f64::from(i) / 24.0, rgb, 0)));
        }
        assert_eq!(found.len(), 1);
        assert!((found[0].time - 20.0 / 24.0).abs() < 1e-9);
    }

    #[test]
    fn a_single_odd_frame_is_not_a_cut() {
        let mut cuts = DenseCuts::default();
        let mut found = Vec::new();
        for i in 0..40 {
            // Frame 20 alone is another picture (a decoding glitch, a flash).
            let rgb = if i == 20 {
                [40, 40, 200]
            } else {
                [200, 40, 40]
            };
            found.extend(cuts.push(&frame(f64::from(i) / 24.0, rgb, 0)));
        }
        assert!(found.is_empty());
    }
}
