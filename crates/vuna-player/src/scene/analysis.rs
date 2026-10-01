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
        Self {
            time,
            luma: luma_px,
            hist,
            sig: Signature::from_rgb0(image, stride),
        }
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

/// How different `frame` looks from `previous`, 0 (identical) ..= 1, or `None` if it is not
/// later (a timestamp glitch).
///
/// The mean of two views: the mean absolute luma difference of the tiny images (a new layout,
/// even in the same colours) and the histogram distance (new colours; insensitive to movement
/// within the shot). A pan or zoom moves mostly the first, a cut usually both.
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

/// Keyframe mode: a cut where a keyframe clearly differs from the previous keyframe.
#[derive(Default)]
pub(super) struct KeyframeCuts {
    previous: Option<Frame>,
}

impl KeyframeCuts {
    pub(super) fn push(&mut self, frame: &Frame) -> Option<(f64, f32)> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "key")?;
        (s >= KEYFRAME_THRESHOLD).then_some((frame.time, s))
    }
}

/// Dense mode: a cut where one frame-to-frame change is large, both absolutely and compared with
/// the typical change of the recent frames.
#[derive(Default)]
pub(super) struct DenseCuts {
    previous: Option<Frame>,
    recent: VecDeque<f32>,
}

impl DenseCuts {
    pub(super) fn push(&mut self, frame: &Frame) -> Option<(f64, f32)> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "dense")?;
        let typical = median(&self.recent);
        if self.recent.len() == DENSE_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        (s >= DENSE_THRESHOLD && s >= typical * DENSE_RELATIVE).then_some((frame.time, s))
    }
}

fn median(values: &VecDeque<f32>) -> f32 {
    let mut sorted: Vec<f32> = values.iter().copied().collect();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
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
