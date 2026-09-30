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
        }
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
    pub(super) fn push(&mut self, frame: &Frame) -> Option<f64> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "key")?;
        (s >= KEYFRAME_THRESHOLD).then_some(frame.time)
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
    pub(super) fn push(&mut self, frame: &Frame) -> Option<f64> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "dense")?;
        let typical = median(&self.recent);
        if self.recent.len() == DENSE_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        (s >= DENSE_THRESHOLD && s >= typical * DENSE_RELATIVE).then_some(frame.time)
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
