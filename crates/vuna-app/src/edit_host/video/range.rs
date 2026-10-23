//! The range dragged on the strip (and the one marked with I and O): its edges, playing only it,
//! removing it or keeping only it.

use super::*;

/// The shortest range the edge handles leave, seconds.
pub(super) const MIN_RANGE: f64 = 0.2;

/// Playing only the dragged range (the button over it): from its start to its end, then it
/// pauses. The button (and Space) pause it and play it on; an edge dragged moves where it stops
/// or starts. Ends by itself when a new range is dragged, the player is paused by something else,
/// or the end is reached.
#[derive(Clone, Copy)]
pub(super) struct RangePlay {
    range: (f64, f64),
    /// Paused by its button or Space: it plays on from where it is when pressed again.
    held: bool,
    since: Instant,
    /// The player was seen playing since the start (a pause before that is the player's
    /// start-up, not the user's).
    seen_playing: bool,
    /// The playhead was seen inside the range: the seek landed. The end is looked for only
    /// then, since the playhead is where it was until the player has gone to the start.
    arrived: bool,
}

/// A range dragged from `a` to `b` in either direction: ordered, within the timeline `[0, total]`.
pub(super) fn ordered_range(a: f64, b: f64, total: f64) -> (f64, f64) {
    let (a, b) = (a.clamp(0.0, total), b.clamp(0.0, total));
    (a.min(b), a.max(b))
}

/// The range with its start edge (`edge` 1) or its end edge (2) dragged to `t`: the edge stays
/// within `[0, total]` and at least `min` seconds from the other one, which does not move.
pub(super) fn moved_edge(range: (f64, f64), edge: i32, t: f64, total: f64, min: f64) -> (f64, f64) {
    let min = min.min(total.max(0.0));
    let (a, b) = range;
    if edge == 1 {
        (t.clamp(0.0, (b - min).max(0.0)), b)
    } else {
        (a, t.clamp((a + min).min(total), total))
    }
}

/// What is chosen of the timeline itself.
#[derive(Default)]
pub(super) struct Parts {
    /// The chosen segments (sorted), and the one a Shift click extends from.
    pub(super) selected: Vec<usize>,
    pub(super) anchor: Option<usize>,
    /// The in-point set with I, waiting for O.
    pub(super) mark_in: Option<f64>,
    /// The range dragged on the strip (start before end): Delete removes it, the tools act on
    /// it.
    pub(super) range: Option<(f64, f64)>,
    /// The range was dragged from right to left: letting go brings the playhead to its start.
    /// Dragged from left to right it stays where it is.
    pub(super) range_backwards: bool,
    /// Only the range is playing (see [`RangePlay`]).
    pub(super) range_play: Option<RangePlay>,
    /// The edge of the range being dragged (1 the start, 2 the end); `None` while a new range
    /// is dragged.
    pub(super) range_edge: Option<i32>,
    /// An end of the video being dragged in on the picture's lane (its trim).
    pub(super) trimming: Option<vuna_videoedit::TrimEdge>,
}

/// The edge of the picture's lane for the window's number (1 the start, 2 the end).
fn trim_edge(edge: i32) -> Option<vuna_videoedit::TrimEdge> {
    match edge {
        1 => Some(vuna_videoedit::TrimEdge::Start),
        2 => Some(vuna_videoedit::TrimEdge::End),
        _ => None,
    }
}

impl Editor {
    /// An end of the picture's lane was pressed: what is dragged from now on is one undo step.
    pub(super) fn trim_press(&mut self, edge: i32) -> bool {
        let Some(edge) = trim_edge(edge) else {
            return false;
        };
        if self.sound.recording() || self.index.is_none() {
            return false;
        }
        self.end_trim();
        self.let_go(Chosen::Parts);
        self.preview.on = false;
        self.edl.checkpoint();
        self.parts.trimming = Some(edge);
        true
    }

    /// The pressed end dragged to `t` (seconds of the source): the part trimmed there is shown
    /// at once, as it will be cut.
    pub(super) fn trim_drag(&mut self, t: f64) -> bool {
        let Some(edge) = self.parts.trimming else {
            return false;
        };
        // The end of the picture dragged on past the end of the strip: the strip grows a little
        // beyond the pointer, so the held picture can be taken as far as wanted.
        if edge == vuna_videoedit::TrimEdge::End {
            let (a, b) = self.strip.view;
            if t > b - (b - a) * 0.03 && t > self.edl.duration() {
                self.strip.view = (
                    a,
                    (t + (t - a) * 0.15).min(self.edl.duration() + vuna_videoedit::MAX_HOLD),
                );
            }
        }
        if self.edl.trim_to(edge, t) {
            self.version += 1;
            self.pushed.forget();
            return true;
        }
        false
    }

    /// The end let go (or the drag taken away): kept as one undo step, or none when it came
    /// back where it was.
    pub(super) fn end_trim(&mut self) -> bool {
        if self.parts.trimming.take().is_none() {
            return false;
        }
        if self.edl.drop_checkpoint_if_unchanged() {
            self.version += 1;
        } else {
            self.changed();
        }
        // The strip made longer for the drag is fitted to the timeline again.
        let (a, b) = self.strip.view;
        let end = self.extent();
        if b > end {
            self.strip.view = (a.min(end), end);
        }
        self.tail.fitted = end;
        self.pushed.forget();
        true
    }
}

impl Editor {
    /// Follows a range that plays on every sync: `true` when it reached its end (the player
    /// pauses there). It ends by itself when the range changed or went, when something else
    /// paused the player, or when the player never went to its start.
    pub(super) fn range_play_tick(&mut self, position: f64, paused: bool) -> bool {
        let Some(rp) = self.parts.range_play else {
            return false;
        };
        if self.parts.range != Some(rp.range) {
            // The range was changed or went: what plays goes on as it is.
            self.parts.range_play = None;
        } else if paused {
            if !rp.held && (rp.seen_playing || rp.since.elapsed() > Duration::from_secs(2)) {
                self.parts.range_play = None;
            }
        } else {
            let arrived = rp.arrived || (position >= rp.range.0 - 0.3 && position < rp.range.1);
            self.parts.range_play = Some(RangePlay {
                seen_playing: true,
                arrived,
                held: false,
                ..rp
            });
            if arrived && position >= rp.range.1 - self.frame * 0.5 {
                self.parts.range_play = None;
                return true;
            }
            if !arrived && rp.since.elapsed() > Duration::from_secs(3) {
                // The player never went to the start: give up.
                self.parts.range_play = None;
            }
        }
        false
    }

    /// I: the range to keep starts here (it is only remembered until O).
    pub(super) fn mark_range_start(&mut self, position: f64) {
        let at = position;
        if self.parts.mark_in != Some(at) {
            self.parts.mark_in = Some(at);
            self.version += 1;
        }
    }

    /// O: keeps the range from the in-point to here (to here from the start of the video when
    /// no in-point is set; the ends are swapped when O comes first). The first range keeps only
    /// itself, every later one joins what is kept already. One undo step.
    pub(super) fn keep_range_to(&mut self, position: f64) {
        let end = position;
        let start = self.parts.mark_in.take().unwrap_or(0.0);
        let (from, to) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let add = self.edl.is_modified();
        if let Some(range) = self.edl.keep_range(from, to, add) {
            self.select(range.collect());
        }
        self.changed();
    }

    /// What the tools over the strip (volume, speed, split) act on: the dragged range, else the
    /// chosen parts when they lie side by side, from the start of the first to the end of the
    /// last.
    pub(super) fn tool_span(&self) -> Option<(f64, f64)> {
        if self.parts.range.is_some() {
            return self.parts.range;
        }
        let sel = &self.parts.selected;
        let (&first, &last) = (sel.iter().min()?, sel.iter().max()?);
        if last - first + 1 != sel.len() {
            return None;
        }
        let segs = self.edl.segments();
        Some((segs.get(first)?.start, segs.get(last)?.end))
    }

    /// Splits at both ends of the dragged range, which then is a part of its own (chosen).
    pub(super) fn split_range(&mut self) {
        let Some((a, b)) = self.parts.range else {
            return;
        };
        if self.edl.split_range(a, b) {
            self.select(vec![self.edl.segment_at((a + b) / 2.0)]);
            self.parts.range = None;
            self.changed();
        }
    }

    /// The range dragged on the strip, ends swapped when needed, exactly where it was dragged.
    /// A range too short to see is no range.
    pub(super) fn set_range(&mut self, a: f64, b: f64) {
        self.parts.range_backwards = a > b;
        let (a, b) = ordered_range(a, b, self.edl.duration());
        let range = (b - a > self.frame * 0.5).then_some((a, b));
        self.parts.range_edge = None;
        if self.parts.range != range {
            self.parts.range = range;
            self.parts.selected.clear();
            self.parts.anchor = None;
            self.preview.on = false;
            self.pushed.forget();
        }
        // Delete removes the range now, not what was chosen before.
        if self.parts.range.is_some() {
            self.let_go(Chosen::Range);
        }
    }

    /// An edge of the range (1 the start, 2 the end) was pressed: letting go is that edge's,
    /// moved or not (a click alone is not a new range).
    pub(super) fn press_range_edge(&mut self, edge: i32) {
        if self.parts.range.is_some() {
            self.parts.range_edge = Some(edge);
        }
    }

    /// An edge of the dragged range (1 the start, 2 the end) taken to `t`, never closer to the
    /// other edge than [`MIN_RANGE`].
    pub(super) fn set_range_edge(&mut self, edge: i32, t: f64) {
        let Some(range) = self.parts.range else {
            return;
        };
        let total = self.edl.duration();
        let t = t.clamp(0.0, total);
        let moved = moved_edge(range, edge, t, total, MIN_RANGE);
        self.parts.range_edge = Some(edge);
        if moved != range {
            self.parts.range = Some(moved);
            self.preview.on = false;
            self.pushed.forget();
            // A range that plays goes on: only where it stops (or starts) moves.
            if let Some(rp) = self.parts.range_play.as_mut() {
                rp.range = moved;
            }
        }
    }

    /// The range dragged on the strip was let go. A new range dragged from right to left: the playhead goes to its start (from left to right it stays).
    /// Its end edge: nothing jumps, a range that plays stops at the new end. Its start edge: a
    /// range that plays starts again from the new start; otherwise the playhead goes there only
    /// when it is outside the range now. The seek and whether to play.
    pub(super) fn range_released(
        &mut self,
        position: f64,
        paused: bool,
    ) -> (Option<f64>, Option<bool>) {
        let Some((start, end)) = self.parts.range else {
            return (None, None);
        };
        let edge = self.parts.range_edge.take();
        self.pushed.forget();
        let inside = position >= start - 1e-6 && position < end;
        match edge {
            None => {
                self.preview.on = false;
                self.parts.range_play = None;
                // Dragged forward, the playhead stays; dragged back, it goes to the start.
                (self.parts.range_backwards.then_some(start), None)
            }
            Some(2) => (None, None),
            Some(_) => match self.parts.range_play.as_mut() {
                Some(rp) if !rp.held && !paused => {
                    rp.range = (start, end);
                    rp.since = Instant::now();
                    rp.arrived = false;
                    (Some(start), Some(true))
                }
                _ if !inside => (Some(start), None),
                _ => (None, None),
            },
        }
    }

    /// The play button over the range (and Space while it plays): pauses a range that plays,
    /// else plays it on from the playhead when that is inside it, or from its start.
    pub(super) fn range_play_press(
        &mut self,
        position: f64,
        paused: bool,
    ) -> (Option<f64>, Option<bool>) {
        let Some(range) = self.parts.range else {
            return (None, None);
        };
        self.preview.on = false;
        self.pushed.forget();
        if let Some(rp) = self.parts.range_play.as_mut()
            && !rp.held
            && !paused
        {
            rp.held = true;
            return (None, Some(false));
        }
        let inside = position >= range.0 - 1e-6 && position < range.1 - self.frame * 0.5;
        self.parts.range_play = Some(RangePlay {
            range,
            held: false,
            since: Instant::now(),
            seen_playing: false,
            arrived: inside,
        });
        ((!inside).then_some(range.0), Some(true))
    }

    /// Whether the range is playing now (its button shows pause).
    pub(super) fn range_playing(&self, paused: bool) -> bool {
        self.parts.range_play.is_some_and(|rp| !rp.held) && !paused
    }

    /// Removes the dragged range (split at its ends), as one undo step.
    pub(super) fn remove_dragged_range(&mut self) {
        let Some((a, b)) = self.parts.range else {
            return;
        };
        if let Some(r) = self.edl.remove_range(a, b) {
            self.select(r.collect());
        }
        self.changed();
    }

    /// Keeps only the dragged range, or adds it to what is kept when something is removed.
    pub(super) fn keep_dragged_range(&mut self) {
        let Some((a, b)) = self.parts.range else {
            return;
        };
        let add = self.edl.is_modified();
        if let Some(r) = self.edl.keep_range(a, b, add) {
            self.select(r.collect());
        }
        self.changed();
    }
}

impl App {
    /// A drag on the strip from `a` to `b` seconds.
    pub(super) fn video_edit_range(&mut self, a: f64, b: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        e.select_clip(None);
        e.set_range(a, b);
        self.video_edit_sync();
    }

    /// An edge of the dragged range moved (1 the start, 2 the end).
    pub(super) fn video_edit_range_edge(&mut self, edge: i32, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        e.set_range_edge(edge, t);
        self.video_edit_sync();
    }

    /// An edge of the range was pressed (1 the start, 2 the end).
    pub(super) fn video_edit_range_edge_pressed(&mut self, edge: i32) {
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
        {
            e.press_range_edge(edge);
        }
    }

    /// The range was dragged or its edge moved, and let go: dragged from right to left, the
    /// playhead goes to its start; from left to right it stays.
    pub(super) fn video_edit_range_done(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        let (seek, play) = e.range_released(position, paused);
        self.range_player(seek, play, paused);
    }

    /// An end of the picture's lane pressed (1 the start, 2 the end), dragged to a second,
    /// let go.
    pub(super) fn video_edit_trim_press(&mut self, edge: i32) {
        if let Some(e) = self.front_editor_mut()
            && e.trim_press(edge)
        {
            self.video_edit_sync();
        }
    }

    pub(super) fn video_edit_trim_drag(&mut self, t: f64) {
        if let Some(e) = self.front_editor_mut()
            && e.trim_drag(t)
        {
            self.video_edit_sync();
        }
    }

    pub(super) fn video_edit_trim_done(&mut self) {
        if let Some(e) = self.front_editor_mut()
            && e.end_trim()
        {
            self.video_edit_sync();
        }
    }

    /// Applies what a range's press or release asks of the player, then syncs.
    pub(super) fn range_player(&mut self, seek: Option<f64>, play: Option<bool>, paused: bool) {
        if let Some(t) = seek {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        match play {
            Some(true) if paused => self.apply(PlayerCommand::Play),
            Some(false) if !paused => self.apply(PlayerCommand::Pause),
            _ => {}
        }
        self.video_edit_sync();
    }

    /// The button over the range: plays the range (with the edited sound) to its end, or
    /// pauses it while it plays.
    pub(super) fn video_edit_play_range(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        let (seek, play) = e.range_play_press(position, paused);
        self.range_player(seek, play, paused);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::editor;
    use super::*;

    #[test]
    fn dragging_an_end_of_the_picture_trims_it_as_one_step() {
        let mut e = editor();
        // Not while the video is being read.
        assert!(!e.trim_press(2));
        e.index = Some(Arc::new(super::super::testing::video_index()));
        assert!(e.trim_press(2));
        let v = e.version;
        for t in [55.0, 50.0, 45.0] {
            assert!(e.trim_drag(t));
        }
        assert!(e.version > v, "shown while dragging");
        assert!(e.end_trim());
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 45.0)]);
        assert_eq!(e.edl.undo_steps(), 1);
        // The start, then dragged back out past where it was: nothing left trimmed, no step.
        assert!(e.trim_press(1));
        e.trim_drag(10.0);
        e.trim_drag(0.0);
        assert!(e.end_trim());
        assert_eq!(e.edl.undo_steps(), 1);
        // Back out at the end: the moved cut gives back the end.
        e.trim_press(2);
        e.trim_drag(58.0);
        e.end_trim();
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 58.0)]);
        assert!(e.undo_step());
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 45.0)]);
        // A drag without a press does nothing.
        assert!(!e.trim_drag(20.0));
        assert!(!e.end_trim());
    }

    #[test]
    fn dragging_the_end_past_the_video_holds_the_last_picture_and_the_strip_follows() {
        let mut e = editor();
        e.index = Some(Arc::new(super::super::testing::video_index()));
        e.strip.view = (0.0, 60.0);
        e.tail.fitted = 60.0;
        assert!(e.trim_press(2));
        for t in [59.9, 62.0, 70.0] {
            assert!(e.trim_drag(t));
        }
        assert!((e.edl.hold() - 10.0).abs() < 1e-9);
        assert!(e.strip.view.1 > 70.0, "the strip grew past the pointer");
        assert!(e.end_trim());
        assert_eq!(e.edl.undo_steps(), 1);
        assert!(
            (e.strip.view.1 - 70.0).abs() < 1e-9,
            "fitted: {:?}",
            e.strip.view
        );
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 60.0)]);
        assert!(e.undo_step());
        assert_eq!(e.edl.hold(), 0.0);
    }

    #[test]
    fn i_and_o_add_ranges_instead_of_clearing() {
        let mut e = editor();
        e.export.exact_ok = true;
        e.export.reencode_all = true;
        // Two pairs on an untouched list give two kept ranges.
        e.mark_range_start(10.0);
        assert_eq!(e.parts.mark_in, Some(10.0));
        e.keep_range_to(20.0);
        assert_eq!(e.parts.mark_in, None);
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0)]);
        e.mark_range_start(40.0);
        e.keep_range_to(50.0);
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0), (40.0, 50.0)]);
        // The new range is the chosen one.
        let chosen: Vec<(f64, f64)> = e
            .parts
            .selected
            .iter()
            .map(|&i| (e.edl.segments()[i].start, e.edl.segments()[i].end))
            .collect();
        assert_eq!(chosen, vec![(40.0, 50.0)]);
        // O before I swaps the ends.
        e.mark_range_start(58.0);
        e.keep_range_to(52.0);
        assert_eq!(e.edl.kept_ranges().len(), 3);
        assert_eq!(e.edl.kept_ranges()[2], (52.0, 58.0));
        // One undo step takes the last range away and nothing else.
        assert!(e.edl.undo());
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0), (40.0, 50.0)]);
    }

    #[test]
    fn o_alone_keeps_from_the_start() {
        let mut e = editor();
        e.keep_range_to(25.0);
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 25.0)]);
        // The same spot twice changes nothing.
        let steps = e.edl.can_undo();
        e.keep_range_to(25.0);
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 25.0)]);
        assert!(steps);
    }

    #[test]
    fn a_range_dragged_either_way_is_the_same_range() {
        // Right to left gives the smaller time first: Play starts at the start.
        assert_eq!(ordered_range(30.0, 12.0, 60.0), (12.0, 30.0));
        assert_eq!(ordered_range(12.0, 30.0, 60.0), (12.0, 30.0));
        // The pointer may leave the strip at either end.
        assert_eq!(ordered_range(70.0, -5.0, 60.0), (0.0, 60.0));
        let mut left_to_right = editor();
        left_to_right.set_range(12.0, 30.0);
        let mut right_to_left = editor();
        right_to_left.set_range(30.0, 12.0);
        assert_eq!(left_to_right.parts.range, Some((12.0, 30.0)));
        assert_eq!(right_to_left.parts.range, left_to_right.parts.range);
        // Too short to see is no range, from either side.
        right_to_left.set_range(20.0, 20.0);
        assert_eq!(right_to_left.parts.range, None);
    }

    #[test]
    fn a_range_that_plays_pauses_and_plays_on_from_its_button() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        assert_eq!(
            e.range_released(5.0, true),
            (None, None),
            "a new range dragged forward: the playhead stays"
        );
        e.set_range(20.0, 10.0);
        assert_eq!(
            e.range_released(5.0, true),
            (Some(10.0), None),
            "dragged backwards: its start"
        );
        // Paused at its start: it plays from there, no seek.
        assert_eq!(e.range_play_press(10.0, true), (None, Some(true)));
        assert!(e.range_playing(false));
        // Pressed while it plays: it pauses where it is and stays the range's.
        assert_eq!(e.range_play_press(13.0, false), (None, Some(false)));
        assert!(e.parts.range_play.is_some_and(|rp| rp.held) && !e.range_playing(true));
        // Pressed again: on from where it is.
        assert_eq!(e.range_play_press(13.0, true), (None, Some(true)));
        assert!(e.range_playing(false));
        // At the end (the range ended): from its start again.
        e.parts.range_play = None;
        assert_eq!(e.range_play_press(20.0, true), (Some(10.0), Some(true)));
    }

    #[test]
    fn the_end_edge_of_a_playing_range_moves_where_it_stops_and_never_jumps_back() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        e.range_play_press(10.0, true);
        // Playing at 15 s, the end is dragged out to 25 s: no seek, it plays on to 25.
        e.set_range_edge(2, 25.0);
        assert_eq!(e.parts.range, Some((10.0, 25.0)));
        assert_eq!(e.parts.range_play.map(|rp| rp.range), Some((10.0, 25.0)));
        assert_eq!(e.range_released(15.0, false), (None, None));
        assert!(e.range_playing(false));
        // Paused at the old end (the range ended there), the end dragged further: Play goes on
        // from where the playhead is.
        e.parts.range_play = None;
        e.set_range_edge(2, 30.0);
        assert_eq!(e.range_released(25.0, true), (None, None));
        assert_eq!(e.range_play_press(25.0, true), (None, Some(true)));
        // Held (paused by its button), the end moved: still no seek.
        e.range_play_press(27.0, false);
        e.set_range_edge(2, 35.0);
        assert_eq!(e.range_released(27.0, true), (None, None));
        assert!(
            e.parts
                .range_play
                .is_some_and(|rp| rp.held && rp.range == (10.0, 35.0))
        );
    }

    #[test]
    fn the_start_edge_of_a_range_starts_a_playing_range_again_and_otherwise_only_moves() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        // Playing: let go of the start edge at 12 s, it plays again from there.
        e.range_play_press(10.0, true);
        e.set_range_edge(1, 12.0);
        assert_eq!(e.range_released(15.0, false), (Some(12.0), Some(true)));
        assert!(e.range_playing(false));
        // Held: the start moves, nothing plays; the playhead inside stays.
        e.range_play_press(15.0, false);
        e.set_range_edge(1, 11.0);
        assert_eq!(e.range_released(15.0, true), (None, None));
        // ... and goes to the new start when it is left outside.
        e.set_range_edge(1, 16.0);
        assert_eq!(e.range_released(15.0, true), (Some(16.0), None));
        // Not playing at all: the same.
        e.parts.range_play = None;
        e.set_range_edge(1, 14.0);
        assert_eq!(e.range_released(15.0, true), (None, None));
        // A new range dragged forward: the playhead stays, and the range that played is over.
        e.range_play_press(15.0, true);
        e.set_range(30.0, 40.0);
        assert_eq!(e.range_released(15.0, false), (None, None));
        assert!(e.parts.range_play.is_none());
        // Dragged backwards: its start.
        e.set_range(40.0, 30.0);
        assert_eq!(e.range_released(15.0, false), (Some(30.0), None));
    }

    /// A click on an edge, without moving: the end edge changes nothing, the start edge plays a
    /// playing range again from its start and otherwise leaves the playhead; neither is taken
    /// for a new range (which would seek to the start and stop the range's play).
    #[test]
    fn a_click_on_an_edge_is_that_edges_not_a_new_range() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        e.range_play_press(10.0, true);
        // Playing at 15 s: the end edge clicked.
        e.press_range_edge(2);
        assert_eq!(e.range_released(15.0, false), (None, None));
        assert!(e.range_playing(false), "it plays on");
        // The start edge clicked while it plays: again from the start.
        e.press_range_edge(1);
        assert_eq!(e.range_released(15.0, false), (Some(10.0), Some(true)));
        assert!(e.range_playing(false));
        // Paused inside: either edge leaves the playhead where it is.
        e.range_play_press(15.0, false);
        for edge in [1, 2] {
            e.press_range_edge(edge);
            assert_eq!(e.range_released(15.0, true), (None, None), "edge {edge}");
        }
        assert!(
            e.parts.range_play.is_some(),
            "the range's play is not dropped"
        );
        assert_eq!(e.parts.range, Some((10.0, 20.0)));
    }

    #[test]
    fn the_edges_of_a_range_move_but_keep_it_at_least_a_fifth_of_a_second() {
        let r = (10.0, 20.0);
        assert_eq!(moved_edge(r, 1, 12.5, 60.0, MIN_RANGE), (12.5, 20.0));
        assert_eq!(moved_edge(r, 2, 15.0, 60.0, MIN_RANGE), (10.0, 15.0));
        // Pulled across or onto the other edge: it stops short of it.
        assert_eq!(moved_edge(r, 1, 25.0, 60.0, MIN_RANGE), (19.8, 20.0));
        assert_eq!(moved_edge(r, 2, 3.0, 60.0, MIN_RANGE), (10.0, 10.2));
        // And out of the timeline.
        assert_eq!(moved_edge(r, 1, -4.0, 60.0, MIN_RANGE), (0.0, 20.0));
        assert_eq!(moved_edge(r, 2, 99.0, 60.0, MIN_RANGE), (10.0, 60.0));
        // A video shorter than the minimum still has a range.
        assert_eq!(moved_edge((0.0, 0.1), 2, 0.0, 0.1, MIN_RANGE), (0.0, 0.1));

        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.set_range_edge(1, 14.0);
        assert_eq!(e.parts.range, Some((14.0, 20.0)));
        e.set_range_edge(2, 14.05);
        assert_eq!(e.parts.range, Some((14.0, 14.2)));
        // Without a range there is nothing to drag.
        let mut none = editor();
        none.set_range_edge(1, 3.0);
        assert_eq!(none.parts.range, None);
        // An edge is exactly where it was dragged (no keyframe pulls it).
        let mut k = editor();
        k.set_range(10.0, 20.0);
        k.set_range_edge(2, 19.95);
        assert_eq!(k.parts.range, Some((10.0, 19.95)));
        k.set_range_edge(1, 10.05);
        assert_eq!(k.parts.range, Some((10.05, 19.95)));
    }

    #[test]
    fn the_tools_act_on_the_range_or_on_parts_side_by_side() {
        let mut e = editor();
        assert_eq!(e.tool_span(), None);
        e.set_range(10.0, 20.0);
        assert_eq!(e.tool_span(), Some((10.0, 20.0)));
        // Split at both ends: the range is a part of its own, chosen.
        e.split_range();
        assert_eq!(e.parts.range, None);
        assert_eq!(e.tool_span(), Some((10.0, 20.0)));
        assert_eq!(e.edl.undo_steps(), 1);
        // Parts side by side make one span; parts apart make none.
        e.edl.split(30.0);
        e.select(vec![1, 2]);
        assert_eq!(e.tool_span(), Some((10.0, 30.0)));
        e.select(vec![0, 2]);
        assert_eq!(e.tool_span(), None);
    }
}
