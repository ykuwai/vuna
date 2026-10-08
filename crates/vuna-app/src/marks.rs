//! The one list of the chapter panel: each chapter with the favorite scenes that fall in its
//! range under it, or either kind alone, and the time a chapter or favorite scene is moved to by
//! hand (read from what was typed, checked against the rest of the video).

use vuna_core::SeekTarget;

/// Which marks the panel shows (`panel-marks-view`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarksView {
    All,
    Chapters,
    Favorites,
}

impl MarksView {
    pub fn from_i32(n: i32) -> Self {
        match n {
            1 => MarksView::Chapters,
            2 => MarksView::Favorites,
            _ => MarksView::All,
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            MarksView::All => 0,
            MarksView::Chapters => 1,
            MarksView::Favorites => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkKind {
    Chapter,
    Favorite,
}

/// One row: which chapter or favorite scene (its index in its own list) and how far it is
/// indented (a favorite scene under its chapter is 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MarkRow {
    pub kind: MarkKind,
    pub index: usize,
    pub depth: u8,
}

/// The rows for chapters starting at `chapters` and favorite scenes at `favorites` (seconds; the
/// chapters in order). A favorite scene belongs to the last chapter that starts at or before it,
/// the first chapter when it lies before that one. With no chapters, or when only favorite scenes
/// are shown, they are not indented.
pub fn rows(chapters: &[f64], favorites: &[f64], view: MarksView) -> Vec<MarkRow> {
    let chapter_row = |index| MarkRow {
        kind: MarkKind::Chapter,
        index,
        depth: 0,
    };
    let mut scenes: Vec<usize> = (0..favorites.len()).collect();
    scenes.sort_by(|&a, &b| favorites[a].total_cmp(&favorites[b]));
    let scene_row = |index, depth| MarkRow {
        kind: MarkKind::Favorite,
        index,
        depth,
    };
    match view {
        MarksView::Chapters => (0..chapters.len()).map(chapter_row).collect(),
        MarksView::Favorites => scenes.into_iter().map(|i| scene_row(i, 0)).collect(),
        MarksView::All if chapters.is_empty() => {
            scenes.into_iter().map(|i| scene_row(i, 0)).collect()
        }
        MarksView::All => {
            let mut out = Vec::with_capacity(chapters.len() + favorites.len());
            let mut next = scenes.into_iter().peekable();
            for index in 0..chapters.len() {
                out.push(chapter_row(index));
                let end = chapters.get(index + 1).copied().unwrap_or(f64::INFINITY);
                while let Some(scene) = next.next_if(|&s| favorites[s] < end) {
                    out.push(scene_row(scene, 1));
                }
            }
            out
        }
    }
}

/// Where `kind` number `index` is among `rows`.
pub fn position(rows: &[MarkRow], kind: MarkKind, index: usize) -> Option<usize> {
    rows.iter().position(|r| r.kind == kind && r.index == index)
}

/// A time typed into the field of a row: `m:ss`, `h:mm:ss`, with tenths on the last field
/// (`1:23.5`), or seconds alone (`83`). Full-width digits and marks (an input method left on)
/// read as the usual ones. Nothing relative, no percent.
pub fn parse_time(text: &str) -> Option<f64> {
    let ascii: String = text
        .chars()
        .map(|c| match c {
            '\u{ff10}'..='\u{ff19}' => char::from(b'0' + (c as u32 - 0xff10) as u8),
            '\u{ff1a}' => ':',
            '\u{ff0e}' => '.',
            c => c,
        })
        .collect();
    if ascii.trim_start().starts_with(['+', '-']) {
        return None;
    }
    match ascii.parse::<SeekTarget>().ok()? {
        SeekTarget::Absolute(t) => Some(t),
        _ => None,
    }
}

/// A time as `m:ss` or `h:mm:ss`, with its fraction to the millisecond (trailing zeros dropped)
/// when it has one, so a time between two frames survives a round trip through a field.
pub fn format_exact_time(time: f64) -> String {
    let millis = ((time.max(0.0) * 1000.0) + 1e-6).floor() as u64;
    let (total, milli) = (millis / 1000, millis % 1000);
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    let whole = if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    };
    if milli == 0 {
        whole
    } else {
        format!("{whole}.{milli:03}")
            .trim_end_matches('0')
            .to_string()
    }
}

/// The text a time field starts with and steps to: the whole seconds as `m:ss` or `h:mm:ss` and,
/// when the time is not on a whole second, the frame within it: `1:23 12f`. A time of a video
/// whose rate is not known (`fps` 0) is written with its fraction to the millisecond instead.
pub fn format_field_time(time: f64, fps: f64) -> String {
    if !(fps.is_finite() && fps > 0.0) {
        return format_exact_time(time);
    }
    let time = time.max(0.0);
    let whole = time.floor();
    let frame = ((time - whole) * fps + 1e-6).floor() as u64;
    let text = format_exact_time(whole);
    if frame == 0 {
        text
    } else {
        format!("{text} {frame}f")
    }
}

/// A time typed into a field: what `parse_time` reads, with a frame count after it (`1:23 12f`,
/// `1:23+12f`, `12f` alone for the frames of the first second). The frames are of a video of
/// `fps` frames a second (30 when it is not known).
pub fn parse_field_time(text: &str, fps: f64) -> Option<f64> {
    let fps = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        30.0
    };
    let trimmed = text.trim();
    let Some(body) = trimmed
        .strip_suffix('f')
        .or_else(|| trimmed.strip_suffix('F'))
        .or_else(|| trimmed.strip_suffix('ｆ'))
        .or_else(|| trimmed.strip_suffix('Ｆ'))
    else {
        return parse_time(trimmed);
    };
    let body = body.trim_end();
    let digits_at = body
        .rfind(|c: char| !(c.is_ascii_digit() || ('\u{ff10}'..='\u{ff19}').contains(&c)))
        .map_or(0, |i| {
            i + body[i..].chars().next().map_or(1, char::len_utf8)
        });
    let (head, count) = body.split_at(digits_at);
    let frames = parse_time(count)?;
    if frames.fract() != 0.0 {
        return None;
    }
    let head = head.trim_end().trim_end_matches('+').trim_end();
    let base = if head.is_empty() {
        0.0
    } else {
        parse_time(head)?
    };
    Some(base + frames / fps)
}

/// The field's text moved by one frame (`forward` or back) of a video of `fps` frames a second
/// (30 when it is not known), kept inside `0..=duration` (no upper limit when it is 0).
pub fn step_frame(text: &str, forward: bool, fps: f64, duration: f64) -> Option<String> {
    let rate = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        30.0
    };
    let frame = 1.0 / rate;
    let mut time = parse_field_time(text, fps)? + if forward { frame } else { -frame };
    if duration > 0.0 {
        time = time.min((duration - frame).max(0.0));
    }
    Some(format_field_time(time, fps))
}

/// The field's text moved by `delta` seconds (not below 0), or `None` when it does not read.
pub fn step_time(text: &str, delta: f64, fps: f64) -> Option<String> {
    Some(format_field_time(
        (parse_field_time(text, fps)? + delta).max(0.0),
        fps,
    ))
}

/// Why a time cannot be given to a chapter or a favorite scene.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeError {
    /// The text is not a time.
    Unreadable,
    /// Before the first allowed moment (a chapter cannot start in the first second).
    TooEarly,
    /// At or past the end of the video.
    PastEnd,
    /// Too close to another mark of the same kind.
    Taken,
}

/// Whether `time` can be a mark's place. `min` is the first allowed moment (a chapter cannot sit
/// on the video's start, which the first chapter holds), `duration` the video's length (0 while
/// it is not known), `others` the places of the other marks of the same kind, which it must
/// stay `gap` seconds away from. Marks pass each other freely: the list is sorted by time.
pub fn check_time(
    time: f64,
    min: f64,
    duration: f64,
    others: &[f64],
    gap: f64,
) -> Result<(), TimeError> {
    if !time.is_finite() {
        return Err(TimeError::Unreadable);
    }
    if time < min {
        return Err(TimeError::TooEarly);
    }
    if duration > 0.0 && time >= duration {
        return Err(TimeError::PastEnd);
    }
    if others.iter().any(|o| (o - time).abs() < gap) {
        return Err(TimeError::Taken);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use MarkKind::{Chapter, Favorite};

    fn shape(rows: &[MarkRow]) -> Vec<(MarkKind, usize, u8)> {
        rows.iter().map(|r| (r.kind, r.index, r.depth)).collect()
    }

    #[test]
    fn scenes_sit_under_the_chapter_they_fall_in() {
        let rows = rows(
            &[0.0, 60.0, 120.0],
            &[130.0, 5.0, 60.0, 61.0],
            MarksView::All,
        );
        assert_eq!(
            shape(&rows),
            [
                (Chapter, 0, 0),
                (Favorite, 1, 1),
                (Chapter, 1, 0),
                (Favorite, 2, 1),
                (Favorite, 3, 1),
                (Chapter, 2, 0),
                (Favorite, 0, 1),
            ]
        );
    }

    #[test]
    fn a_scene_before_the_first_chapter_goes_under_it() {
        let rows = rows(&[0.9, 60.0], &[0.2], MarksView::All);
        assert_eq!(
            shape(&rows),
            [(Chapter, 0, 0), (Favorite, 0, 1), (Chapter, 1, 0)]
        );
    }

    #[test]
    fn without_chapters_the_scenes_are_not_indented() {
        let rows = rows(&[], &[9.0, 3.0], MarksView::All);
        assert_eq!(shape(&rows), [(Favorite, 1, 0), (Favorite, 0, 0)]);
    }

    #[test]
    fn one_kind_alone_is_flat() {
        let chapters = [0.0, 60.0];
        let scenes = [10.0, 70.0];
        assert_eq!(
            shape(&rows(&chapters, &scenes, MarksView::Chapters)),
            [(Chapter, 0, 0), (Chapter, 1, 0)]
        );
        assert_eq!(
            shape(&rows(&chapters, &scenes, MarksView::Favorites)),
            [(Favorite, 0, 0), (Favorite, 1, 0)]
        );
        assert!(rows(&chapters, &[], MarksView::Favorites).is_empty());
    }

    #[test]
    fn finds_a_mark_among_the_rows() {
        let rows = rows(&[0.0, 60.0], &[70.0], MarksView::All);
        assert_eq!(position(&rows, Favorite, 0), Some(2));
        assert_eq!(position(&rows, Chapter, 1), Some(1));
        assert_eq!(position(&rows, Chapter, 2), None);
    }

    #[test]
    fn reads_the_times_a_person_types() {
        for (text, want) in [
            ("1:23", 83.0),
            ("0:05", 5.0),
            ("1:02:03", 3723.0),
            ("1:23.5", 83.5),
            ("83", 83.0),
            (" 12:34 ", 754.0),
            ("１：２３．５", 83.5),
        ] {
            assert_eq!(parse_time(text), Some(want), "{text:?}");
        }
        for bad in ["", "abc", "1:60", "-5", "+5", "50%", "1:2:3:4", "NaN", ":"] {
            assert_eq!(parse_time(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn writes_and_reads_a_time_with_its_frame() {
        assert_eq!(format_field_time(83.0, 25.0), "1:23");
        assert_eq!(format_field_time(83.48, 25.0), "1:23 12f");
        assert_eq!(format_field_time(83.48, 0.0), "1:23.48");
        assert_eq!(format_field_time(-2.0, 25.0), "0:00");
        assert_eq!(parse_field_time("1:23 12f", 25.0), Some(83.48));
        assert_eq!(parse_field_time("1:23+12F", 25.0), Some(83.48));
        assert_eq!(parse_field_time("12f", 25.0), Some(0.48));
        assert_eq!(parse_field_time("1:23", 25.0), Some(83.0));
        assert_eq!(parse_field_time("1:23.5", 25.0), Some(83.5));
        assert_eq!(parse_field_time("1:23 1.5f", 25.0), None);
        assert_eq!(parse_field_time("abc", 25.0), None);
        for t in [0.0, 5.0, 83.48, 3723.04] {
            let back = parse_field_time(&format_field_time(t, 25.0), 25.0).unwrap();
            assert!((back - t).abs() < 0.04, "{t} -> {back}");
        }
    }

    #[test]
    fn steps_a_typed_time_by_a_frame() {
        assert_eq!(
            step_frame("0:01", true, 25.0, 100.0).as_deref(),
            Some("0:01 1f")
        );
        assert_eq!(
            step_frame("0:01 1f", false, 25.0, 100.0).as_deref(),
            Some("0:01")
        );
        // The frame after the last of a second is the next second.
        assert_eq!(
            step_frame("0:01 24f", true, 25.0, 100.0).as_deref(),
            Some("0:02")
        );
        // Not below the start, not past the last frame.
        assert_eq!(
            step_frame("0:00", false, 25.0, 100.0).as_deref(),
            Some("0:00")
        );
        assert_eq!(
            step_frame("1:40", true, 25.0, 100.0).as_deref(),
            Some("1:39 24f")
        );
        // An unknown rate steps by a thirtieth and writes milliseconds.
        assert_eq!(
            step_frame("0:01", true, 0.0, 0.0).as_deref(),
            Some("0:01.033")
        );
        assert_eq!(step_frame("abc", true, 25.0, 0.0), None);
    }

    #[test]
    fn steps_a_typed_time() {
        assert_eq!(step_time("1:23", 1.0, 25.0).as_deref(), Some("1:24"));
        assert_eq!(step_time("1:23 5f", 1.0, 25.0).as_deref(), Some("1:24 5f"));
        assert_eq!(step_time("1:59", 1.0, 25.0).as_deref(), Some("2:00"));
        assert_eq!(step_time("0:00", -1.0, 25.0).as_deref(), Some("0:00"));
        assert_eq!(step_time("abc", 1.0, 25.0), None);
    }

    #[test]
    fn a_time_must_lie_inside_the_video_and_away_from_its_neighbours() {
        let others = [10.0, 30.0];
        assert_eq!(check_time(20.0, 1.0, 60.0, &others, 1.0), Ok(()));
        // A little move of the same mark is fine: it is not among `others`.
        assert_eq!(check_time(10.5, 1.0, 60.0, &[30.0], 1.0), Ok(()));
        assert_eq!(
            check_time(10.5, 1.0, 60.0, &others, 1.0),
            Err(TimeError::Taken)
        );
        assert_eq!(
            check_time(29.2, 1.0, 60.0, &others, 1.0),
            Err(TimeError::Taken)
        );
        assert_eq!(
            check_time(0.5, 1.0, 60.0, &others, 1.0),
            Err(TimeError::TooEarly)
        );
        assert_eq!(
            check_time(60.0, 1.0, 60.0, &others, 1.0),
            Err(TimeError::PastEnd)
        );
        assert_eq!(
            check_time(f64::NAN, 0.0, 60.0, &[], 1.0),
            Err(TimeError::Unreadable)
        );
        // The length is not known yet: only the start is checked.
        assert_eq!(check_time(5000.0, 0.0, 0.0, &[], 1.0), Ok(()));
    }

    /// How the fields of the panel end an edit (Enter 0, Tab 1, Esc 2, the keyboard went
    /// elsewhere 3, a click outside 4): the rules the window's own fields use.
    #[test]
    fn an_edit_saves_on_enter_tab_and_leaving_and_not_on_escape() {
        use crate::{AppWindow, CommitRules};
        use slint::ComponentHandle;
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let rules = ui.global::<CommitRules>();
        let outcome = |how, original: &str, typed: &str, leaving| {
            rules.invoke_outcome(how, original.into(), typed.into(), leaving)
        };
        for how in [0, 1, 3, 4] {
            assert_eq!(outcome(how, "Scene 1", "Cave", true), 1, "how {how}");
            // Nothing typed: nothing saved, so a name never set stays unset.
            assert_eq!(outcome(how, "Scene 1", "Scene 1", true), 0, "how {how}");
        }
        assert_eq!(outcome(2, "Scene 1", "Cave", true), 0);
        // A field that renames files on disk saves only when asked to with a key.
        assert_eq!(outcome(0, "a", "b", false), 1);
        assert_eq!(outcome(1, "a", "b", false), 1);
        assert_eq!(outcome(3, "a", "b", false), 0);
        assert_eq!(outcome(4, "a", "b", false), 0);
        // Cleared: saved, which puts the default name back.
        assert_eq!(outcome(4, "Cave", "", true), 1);
    }

    #[test]
    fn view_codes_round_trip() {
        for view in [MarksView::All, MarksView::Chapters, MarksView::Favorites] {
            assert_eq!(MarksView::from_i32(view.to_i32()), view);
        }
    }
}
