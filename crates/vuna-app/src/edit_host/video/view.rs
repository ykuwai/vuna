//! What the strip shows: the stretch of the timeline in view (zoom and scroll), its frames and
//! the waveform of the video's own sound.

use super::*;

/// The strip under the picture: the stretch of the timeline in view, its size, its frames and
/// its waveform.
pub(super) struct Strip {
    pub(super) view: (f64, f64),
    pub(super) px: f64,
    /// The height, in steps of 24 px so dragging the band does not remake the frames at every
    /// pixel.
    pub(super) h: f64,
    /// Width over height of the picture, for the size of the frames: the player's until a frame
    /// is made, then the frame's (which is turned as the video is shown).
    pub(super) aspect: f64,
    pub(super) aspect_from_frame: bool,
    pub(super) thumbs: Option<ChapterThumbs>,
    /// The width (device pixels) the frames are made at, and the set made at the size before,
    /// which keeps standing in for frames the new size has not made yet.
    pub(super) thumbs_width: u32,
    pub(super) thumbs_prev: Option<ChapterThumbs>,
    /// The waveform: read on a worker thread of its own once the index says there is audio,
    /// stopped when the editor goes. Nothing is shown (and nothing said) when there is no audio
    /// or no ffmpeg.
    pub(super) wave: Wave,
    /// What the time ruler was last given: the view and the strip's width.
    pub(super) ticks: Last<(u64, u64, u64)>,
}

impl Strip {
    pub(super) fn new(view: (f64, f64)) -> Strip {
        Strip {
            view,
            px: 800.0,
            h: 64.0,
            aspect: 16.0 / 9.0,
            aspect_from_frame: false,
            thumbs: None,
            thumbs_width: 0,
            thumbs_prev: None,
            wave: Wave::default(),
            ticks: Last::default(),
        }
    }
}

/// The shortest stretch the strip zooms in to, seconds.
pub(super) const MIN_SPAN: f64 = 2.0;

/// The widths the strip's frames are made at, device pixels.
pub(super) const FRAME_WIDTHS: [u32; 6] = [192, 256, 384, 512, 768, 1024];

/// The least step that is at least `px` wide (the biggest when none is).
pub(super) fn frame_width(px: f64) -> u32 {
    FRAME_WIDTHS
        .iter()
        .copied()
        .find(|w| f64::from(*w) >= px - 1.0)
        .unwrap_or(FRAME_WIDTHS[FRAME_WIDTHS.len() - 1])
}

/// The zoom slider's place (0 the whole timeline, 1 the narrowest view) for a view `span`
/// seconds wide on a timeline `total` long: a log scale, so each step of the slider zooms by the
/// same factor.
pub(super) fn zoom_level(span: f64, total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least || span.is_nan() || span <= 0.0 {
        return 0.0;
    }
    ((total / span).ln() / (total / least).ln()).clamp(0.0, 1.0)
}

/// The view's width for the zoom slider at `level` ([`zoom_level`] the other way).
pub(super) fn zoom_span(level: f64, total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least {
        return total;
    }
    total * (least / total).powf(level.clamp(0.0, 1.0))
}

/// How far the zoom buttons move the slider: a view 1.5 times wider or narrower.
pub(super) fn zoom_step(total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least {
        return 1.0;
    }
    (1.5f64.ln() / (total / least).ln()).min(1.0)
}

/// Where in the view a zoom keeps its moment: the playhead's place when it is in view, else
/// the middle.
pub(super) fn zoom_anchor(view: (f64, f64), position: f64) -> f64 {
    let (a, b) = view;
    if b > a && position >= a && position <= b {
        (position - a) / (b - a)
    } else {
        0.5
    }
}

/// The step from a list of round values that is at least `raw` seconds.
pub(super) fn nice_step(raw: f64) -> f64 {
    const STEPS: [f64; 22] = [
        0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 2.5, 5.0, 10.0, 15.0, 20.0, 30.0, 60.0, 120.0, 180.0, 300.0,
        600.0, 900.0, 1200.0, 1800.0, 3600.0, 7200.0,
    ];
    STEPS.iter().copied().find(|s| *s >= raw).unwrap_or(raw)
}

/// The marks of the time ruler for the view `(a, b)` over `px` pixels: a labelled mark every
/// round step (at least ~80 px apart), and a small one halfway between.
pub(super) fn ruler_ticks(view: (f64, f64), px: f64) -> Vec<(f64, String)> {
    let (a, b) = view;
    let span = b - a;
    if span <= 0.0 || px <= 0.0 {
        return Vec::new();
    }
    let step = nice_step(span / (px / 80.0).max(1.0));
    let mut out = Vec::new();
    let first = (a / step).floor() as i64;
    let last = (b / step).ceil() as i64;
    for k in first..=last {
        let t = k as f64 * step;
        for (half, at) in [(false, t), (true, t + step / 2.0)] {
            if at >= a - 1e-9 && at <= b + 1e-9 {
                out.push((
                    at,
                    if half {
                        String::new()
                    } else {
                        tick_label(at, step)
                    },
                ));
            }
        }
    }
    out
}

/// `t` as the ruler says it: m:ss, h:mm:ss from an hour, with tenths when the step is under a
/// second.
fn tick_label(t: f64, step: f64) -> String {
    let t = t.max(0.0);
    if step < 1.0 {
        let tenths = (t * 10.0).round() as u64;
        let (s, d) = (tenths / 10, tenths % 10);
        return format!("{}:{:02}.{}", s / 60, s % 60, d);
    }
    let s = t.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Gives the window the ruler's marks, when the view or the strip's width changed.
pub(super) fn push_ticks(e: &mut Editor, ui: &AppWindow) {
    let key = (
        e.strip.view.0.to_bits(),
        e.strip.view.1.to_bits(),
        e.strip.px as u64,
    );
    if !e.strip.ticks.changed(key) {
        return;
    }
    let ticks: Vec<crate::EditTick> = ruler_ticks(e.strip.view, e.strip.px)
        .into_iter()
        .map(|(t, label)| crate::EditTick {
            t: t as f32,
            label: label.into(),
        })
        .collect();
    ui.global::<VideoEditState>()
        .set_ticks(ModelRc::new(VecModel::from(ticks)));
}

/// The strip's frames: every tile of the view, with its picture once made.
pub(super) fn push_frames(e: &mut Editor, ui: &AppWindow) {
    let Some(thumbs) = e.strip.thumbs.as_ref() else {
        return;
    };
    let tiles = e.tiles(e.strip.aspect);
    let times: Vec<f64> = tiles.iter().map(|t| t.2).collect();
    let mut images = thumbs.images_for(&times);
    // Frames of the size before stand in for the ones not made yet; once every tile has its
    // own, the old set goes.
    if let Some(prev) = e.strip.thumbs_prev.as_ref() {
        if images.iter().all(Option::is_some) {
            e.strip.thumbs_prev = None;
        } else {
            for (image, old) in images.iter_mut().zip(prev.images_for(&times)) {
                if image.is_none() {
                    *image = old;
                }
            }
        }
    }
    // The first frame tells the real shape (a phone video turned upright is narrow).
    if !e.strip.aspect_from_frame
        && let Some(size) = images.iter().flatten().map(slint::Image::size).next()
        && size.height > 0
    {
        e.strip.aspect = f64::from(size.width) / f64::from(size.height);
        e.strip.aspect_from_frame = true;
        return;
    }
    let model: Vec<EditThumb> = tiles
        .iter()
        .zip(images)
        .filter_map(|((s, end, _), image)| {
            Some(EditThumb {
                start: *s as f32,
                end: *end as f32,
                image: image?,
            })
        })
        .collect();
    let st = ui.global::<VideoEditState>();
    let old = st.get_thumbs();
    use slint::Model;
    if old.row_count() == model.len()
        && old
            .iter()
            .zip(&model)
            .all(|(a, b)| a.start == b.start && a.end == b.end)
    {
        return;
    }
    st.set_thumbs(ModelRc::new(VecModel::from(model)));
}

/// The waveform as bars over the strip's view: made again when the view, the strip's width or
/// the editor in front changes.
pub(super) fn push_wave(e: &mut Editor, ui: &AppWindow) {
    e.strip.wave.pick_up();
    let st = ui.global::<VideoEditState>();
    let regions = e.edl.audio().regions(None);
    let key = (
        e.strip.wave.id,
        e.strip.view.0.to_bits(),
        e.strip.view.1.to_bits(),
        e.strip.px as u64,
        super::sound::regions_key(regions)
            .wrapping_mul(1_000_003)
            .wrapping_add(e.edl.audio().original.gain_db.to_bits()),
    );
    if !e.strip.wave.pushed.changed(key) {
        return;
    }
    let bars = match &e.strip.wave.peaks {
        Some(p) => {
            // A bar every 2 px: the finer the peaks (a hundred a second), the more of them show.
            let n = ((e.strip.px / 2.0) as usize).clamp(50, 1600);
            let mut bars = p.bars(e.strip.view.0, e.strip.view.1, n);
            // As loud as the lane's volume makes it (the bars grow and shrink with the slider),
            // then as the parts turned down or up make it, none where it is muted.
            let gain =
                vuna_videoedit::audio::db_to_percent(e.edl.audio().original.gain_db) as f32 / 100.0;
            bars.iter_mut().for_each(|v| *v = (*v * gain).min(1.0));
            super::sound::under_regions(&mut bars, e.strip.view, regions, 1.0);
            bars
        }
        None => Vec::new(),
    };
    st.set_wave_buckets(bars.len() as f32);
    st.set_wave_bars(ModelRc::new(VecModel::from(bars)));
}

impl Editor {
    pub(super) fn set_view(&mut self, start: f64, span: f64) {
        let total = self.extent();
        let span = span.clamp(MIN_SPAN.min(total), total);
        let start = start.clamp(0.0, (total - span).max(0.0));
        self.strip.view = (start, start + span);
    }

    /// Keeps the playhead inside the view while playing (a page at a time).
    pub(super) fn follow(&mut self, position: f64) {
        let (a, b) = self.strip.view;
        let span = b - a;
        if span >= self.extent() - 1e-6 {
            return;
        }
        if position > b || position < a {
            self.set_view(position - span * 0.1, span);
        }
    }

    /// How wide a frame is shown, points.
    pub(super) fn tile_width(&self, aspect: f64) -> f64 {
        (self.strip.h * aspect).clamp(48.0, 480.0)
    }

    /// The strip's frame times: a grid of steps that stays put while scrolling, so frames are
    /// reused. Each tile is `(start, end, time of its frame)`.
    pub(super) fn tiles(&self, aspect: f64) -> Vec<(f64, f64, f64)> {
        let (a, b) = self.strip.view;
        let span = (b - a).max(1e-3);
        let tile_px = self.tile_width(aspect);
        let count = (self.strip.px / tile_px).ceil().max(1.0);
        let step = nice_step(span / count);
        let first = (a / step).floor() as i64;
        let last = (b / step).ceil() as i64;
        (first..last)
            .map(|k| {
                let s = k as f64 * step;
                let e = (s + step).min(self.edl.duration());
                (
                    s,
                    e,
                    (s + step * 0.5).min(self.edl.duration() - 0.05).max(0.0),
                )
            })
            .filter(|(s, e, _)| e > s)
            .collect()
    }
}

impl App {
    /// Asks the thumbnailer for the strip's frames (made once the video's fingerprint is known).
    pub(super) fn want_strip_frames(&mut self) {
        let media: Option<MediaId> = self.tab().media.clone();
        let aspect = self
            .state()
            .media
            .as_ref()
            .and_then(|m| Some(f64::from(m.width?) / f64::from(m.height?.max(1))))
            .unwrap_or(16.0 / 9.0);
        let scale = f64::from(self.ui().window().scale_factor());
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        // A song has no frames: its strip is its waveform.
        if e.index.is_none() || e.audio {
            return;
        }
        if !e.strip.aspect_from_frame {
            e.strip.aspect = aspect;
        }
        // Frames are made at the size they are shown at, in device pixels (twice the points on
        // a Retina screen), in a few steps: a band that is dragged taller makes a new set only
        // when it crosses a step, and the set before stands in until the new frames are in.
        let width = frame_width(e.tile_width(e.strip.aspect) * scale);
        if e.strip.thumbs.is_some() && e.strip.thumbs_width != width {
            e.strip.thumbs_prev = e.strip.thumbs.take();
        }
        if e.strip.thumbs.is_none() {
            let Some(media) = media else { return };
            e.strip.thumbs_width = width;
            e.strip.thumbs = Some(ChapterThumbs::sized(media, &e.path, width, move || {
                crate::app::notify::tick(&weak)
            }));
        }
        let tiles = e.tiles(e.strip.aspect);
        let Some(thumbs) = e.strip.thumbs.as_ref() else {
            return;
        };
        // The middle of the view first.
        let mid = (e.strip.view.0 + e.strip.view.1) / 2.0;
        let mut order: Vec<f64> = tiles.iter().map(|t| t.2).collect();
        order.sort_by(|a, b| (a - mid).abs().total_cmp(&(b - mid).abs()));
        thumbs.want(&order);
    }

    /// The bar under the strip: the view's left edge goes to `t`.
    pub(super) fn video_edit_view_to(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let span = e.strip.view.1 - e.strip.view.0;
        e.set_view(t, span);
        self.video_edit_sync();
    }

    pub(super) fn video_edit_scrub(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let end = e.edl.duration();
        if t > end && self.video_edit_tail_pick(t) {
            return;
        }
        let t = t.clamp(0.0, end);
        if let Some(e) = self.front_editor_mut() {
            e.expect_at(t);
        }
        self.tab().scrub(t);
    }

    pub(super) fn video_edit_zoom(&mut self, factor: f64, anchor: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let (a, b) = e.strip.view;
        let span = b - a;
        let at = a + span * anchor.clamp(0.0, 1.0);
        let new_span = span * factor;
        e.set_view(at - new_span * anchor, new_span);
        self.video_edit_sync();
    }

    /// The zoom slider: the view as wide as `level` says, around the playhead.
    pub(super) fn video_edit_zoom_to(&mut self, level: f64) {
        let position = self.state().position;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let (a, b) = e.strip.view;
        let anchor = zoom_anchor(e.strip.view, position);
        let at = a + (b - a) * anchor;
        let span = zoom_span(level, e.extent());
        e.set_view(at - span * anchor, span);
        self.video_edit_sync();
    }

    pub(super) fn video_edit_scroll(&mut self, fraction: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let span = e.strip.view.1 - e.strip.view.0;
        e.set_view(e.strip.view.0 + span * fraction, span);
        self.video_edit_sync();
    }

    pub(super) fn video_edit_strip(&mut self, px: f64, height: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let height = ((height / 24.0).round() * 24.0).max(48.0);
        if (e.strip.px - px).abs() >= 1.0 || e.strip.h != height {
            e.strip.px = px.max(1.0);
            e.strip.h = height;
            self.video_edit_sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zoom_slider_runs_from_the_whole_video_to_the_narrowest_view() {
        let total = 600.0;
        assert_eq!(zoom_level(total, total), 0.0);
        assert!((zoom_level(MIN_SPAN, total) - 1.0).abs() < 1e-12);
        assert!((zoom_span(0.0, total) - total).abs() < 1e-9);
        assert!((zoom_span(1.0, total) - MIN_SPAN).abs() < 1e-9);
        // A log scale: the middle is the geometric mean, and each place comes back.
        assert!((zoom_span(0.5, total) - (total * MIN_SPAN).sqrt()).abs() < 1e-9);
        for f in [0.0, 0.1, 0.33, 0.5, 0.9, 1.0] {
            assert!((zoom_level(zoom_span(f, total), total) - f).abs() < 1e-9);
        }
        // Out of range or a video no longer than the narrowest view: the ends, never NaN.
        assert_eq!(zoom_level(total * 2.0, total), 0.0);
        assert_eq!(zoom_level(0.5, total), 1.0);
        assert_eq!(zoom_level(1.0, 1.5), 0.0);
        assert_eq!(zoom_span(0.7, 1.5), 1.5);
        // The playhead keeps its place in the view; out of view, the middle does.
        // A button's step is a view 1.5 times as wide.
        let f = zoom_level(60.0, total);
        let wider = zoom_span(f - zoom_step(total), total);
        assert!((wider / 60.0 - 1.5).abs() < 1e-9);
        assert_eq!(zoom_step(1.0), 1.0);
        assert!((zoom_anchor((10.0, 20.0), 12.5) - 0.25).abs() < 1e-12);
        assert_eq!(zoom_anchor((10.0, 20.0), 30.0), 0.5);
    }

    #[test]
    fn steps_are_round() {
        assert_eq!(nice_step(0.05), 0.1);
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(11.0), 15.0);
        assert_eq!(nice_step(5000.0), 7200.0);
        assert_eq!(nice_step(9000.0), 9000.0);
    }
}

#[cfg(test)]
mod ruler_tests {
    use super::*;

    #[test]
    fn the_ruler_marks_round_steps_with_small_marks_between() {
        let t = ruler_ticks((0.0, 60.0), 800.0);
        let big: Vec<_> = t.iter().filter(|x| !x.1.is_empty()).collect();
        // 800 px / 80 px = 10 marks: a step of 10 s from the list.
        assert_eq!(big.first().map(|x| x.1.as_str()), Some("0:00"));
        assert_eq!(big.get(1).map(|x| x.1.as_str()), Some("0:10"));
        assert!(t.iter().any(|x| x.1.is_empty() && (x.0 - 5.0).abs() < 1e-9));
        assert_eq!(tick_label(3725.0, 5.0), "1:02:05");
        assert_eq!(tick_label(2.5, 0.5), "0:02.5");
    }

    #[test]
    fn a_zoomed_view_marks_inside_itself() {
        let t = ruler_ticks((100.0, 104.0), 800.0);
        assert!(t.iter().all(|x| x.0 >= 100.0 - 1e-9 && x.0 <= 104.0 + 1e-9));
        assert!(!t.is_empty());
    }
}
