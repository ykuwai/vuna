//! What the video in front says, into the `VideoView` global: the seek bar's numbers, the
//! switches of the bar and the gear menu. A video tab and a video in a page layer (the photo
//! viewer's) are published the same way; they differ in what they hand in, not in what is done
//! with it.

use super::{favorite_marks, marker_title, segments, set_rows, settings_menu};
use crate::tab::{Marker, Tab};
use crate::{AppWindow, Strings, VideoView};
use slint::ComponentHandle;
use vuna_core::{Clock, FavoriteScene, PlayerState, TrackKind};

/// A video to put on the bar.
pub(crate) struct Shown<'a> {
    pub tab: &'a Tab,
    /// What the player says of the video on screen. A video that has just been chosen is
    /// described by the one before for a moment; the caller hands in an empty state then.
    pub described: &'a PlayerState,
    pub markers: &'a [Marker],
    pub labels: &'a [String],
    pub favorites: &'a [FavoriteScene],
    /// The numbers are the video's own: with them not yet, the bar shows a video at its start.
    pub fresh: bool,
    /// The previous button would restart the video.
    pub prev_restarts: bool,
    /// There is something before and after this video, where the host tells it here (a tab; the
    /// photo viewer's buttons read their own).
    pub ends: Option<(bool, bool)>,
}

/// A string as one model row per character.
fn chars(text: &str) -> slint::ModelRc<slint::SharedString> {
    slint::ModelRc::new(slint::VecModel::from(
        text.chars()
            .map(|c| c.to_string().into())
            .collect::<Vec<slint::SharedString>>(),
    ))
}

pub(crate) fn publish_video(ui: &AppWindow, strings: &Strings<'_>, autoplay: bool, shown: &Shown) {
    let v = ui.global::<VideoView>();
    let (tab, st) = (shown.tab, shown.described);
    let duration = st.duration();
    v.set_prev_restarts(shown.prev_restarts);
    v.set_loop_file(tab.sync.looping);
    if let Some((has_prev, has_next)) = shown.ends {
        v.set_has_prev(has_prev || shown.prev_restarts);
        v.set_has_next(has_next);
    }
    let (loop_a, loop_b) = tab.sync.ab.fractions(duration);
    v.set_loop_a(loop_a.unwrap_or(-1.0));
    v.set_loop_b(loop_b.unwrap_or(-1.0));
    match &tab.failure {
        Some((path, kind)) => {
            v.set_fail_name(crate::folder::file_name(path).into());
            v.set_fail_kind(kind.code());
        }
        None => v.set_fail_kind(0),
    }
    if v.get_autoplay() != autoplay {
        v.set_autoplay(autoplay);
    }

    v.set_paused(
        shown.fresh && ((tab.state.paused && !tab.scrubbing_while_playing()) || tab.state.eof),
    );
    // A file that would not open shows no time: the numbers are the previous file's.
    let (position, duration) = if tab.failure.is_some() || !shown.fresh {
        (0.0, 0.0)
    } else {
        (tab.state.position, tab.state.duration())
    };
    v.set_progress(if duration > 0.0 {
        (position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    });
    let played = format!("{} / {}", Clock(position), Clock(duration));
    // The time left, as YouTube shows it after a click on the clock: -1:30 / 2:00.
    let left = format!(
        "-{} / {}",
        Clock((duration - position).max(0.0)),
        Clock(duration)
    );
    v.set_time_text(played.clone().into());
    v.set_time_chars(chars(&played));
    v.set_time_chars_left(chars(&left));
    v.set_volume(tab.state.volume as f32);
    v.set_muted(tab.state.muted);

    let subs_on = st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible;
    v.set_chapter_title(
        marker_title(shown.markers, shown.labels, st.position)
            .unwrap_or_default()
            .into(),
    );
    v.set_has_subtitles(st.tracks_of(TrackKind::Subtitle).next().is_some());
    v.set_subtitles_on(subs_on);
    set_rows(
        v.get_segments(),
        segments(st.duration(), shown.markers),
        |m| v.set_segments(m),
    );
    set_rows(
        v.get_favorite_marks(),
        favorite_marks(st.duration(), shown.favorites),
        |m| v.set_favorite_marks(m),
    );

    let menu = settings_menu(st, strings, subs_on);
    v.set_speed_value(menu.speed_value.into());
    set_rows(v.get_speed_items(), menu.speeds, |m| v.set_speed_items(m));
    v.set_audio_value(menu.audio_value.into());
    set_rows(v.get_audio_items(), menu.audio_items, |m| {
        v.set_audio_items(m)
    });
    // The row for the speed of a held period or comma shows in the viewer and the editor alike.
    v.set_hold_available(true);
    let hold = crate::edit_host::hold_index(crate::edit_host::hold_speed());
    let hold_items: Vec<crate::MenuItem> = crate::edit_host::HOLD_SPEEDS
        .iter()
        .enumerate()
        .map(|(i, &s)| crate::MenuItem {
            label: if (s - 1.0).abs() < 1e-6 {
                strings.get_normal_speed().to_string().into()
            } else {
                format!("{s}x").into()
            },
            selected: i == hold,
        })
        .collect();
    v.set_hold_value(hold_items[hold].label.clone());
    set_rows(v.get_hold_items(), hold_items, |m| v.set_hold_items(m));
    v.set_subtitle_value(menu.subtitle_value.into());
    set_rows(v.get_subtitle_items(), menu.subtitle_items, |m| {
        v.set_subtitle_items(m)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn shown<'a>(
        tab: &'a Tab,
        described: &'a PlayerState,
        fresh: bool,
        ends: Option<(bool, bool)>,
    ) -> Shown<'a> {
        Shown {
            tab,
            described,
            markers: &[],
            labels: &[],
            favorites: &[],
            fresh,
            prev_restarts: false,
            ends,
        }
    }

    /// A tab and a page layer's player are put on the bar by the same function: what the state
    /// says is on the bar, a video that is not yet its own shows a start, and the buttons the
    /// photo viewer reads for itself are left as they were.
    #[test]
    fn the_bar_shows_what_the_state_says_and_a_stale_state_as_a_start() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let strings = ui.global::<Strings>();
        let mut tab = Tab::new_photo(1, ui.as_weak(), Arc::new(AtomicBool::new(false)));
        tab.state.position = 30.0;
        tab.state.media = Some(vuna_core::MediaInfo {
            path: "a.mp4".into(),
            title: String::new(),
            duration: Some(120.0),
            id: None,
            width: None,
            height: None,
        });
        tab.state.paused = true;
        tab.state.volume = 40.0;
        let state = tab.state.clone();
        let v = ui.global::<VideoView>();

        publish_video(
            &ui,
            &strings,
            true,
            &shown(&tab, &state, true, Some((true, false))),
        );
        assert_eq!(v.get_progress(), 0.25);
        assert_eq!(v.get_time_text(), "0:30 / 2:00");
        assert!(v.get_paused() && v.get_autoplay());
        assert_eq!(v.get_volume(), 40.0);
        assert!(v.get_has_prev() && !v.get_has_next());
        // Speed, audio and subtitles: the speeds are always there, the subtitle menu starts at Off.
        assert!(v.get_speed_items().row_count() > 0);
        assert_eq!(v.get_subtitle_items().row_count(), 1);

        // The state of the file before: nothing of it shows, and the layer's own buttons stay.
        v.set_has_next(true);
        publish_video(
            &ui,
            &strings,
            false,
            &shown(&tab, &PlayerState::default(), false, None),
        );
        assert_eq!(v.get_progress(), 0.0);
        assert_eq!(v.get_time_text(), "0:00 / 0:00");
        assert!(!v.get_paused());
        assert!(v.get_has_prev() && v.get_has_next());
        assert!(!v.get_autoplay());
    }

    #[test]
    fn a_previous_button_that_restarts_counts_as_a_previous_video() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let strings = ui.global::<Strings>();
        let tab = Tab::new_photo(1, ui.as_weak(), Arc::new(AtomicBool::new(false)));
        let state = tab.state.clone();
        let mut input = shown(&tab, &state, true, Some((false, false)));
        input.prev_restarts = true;
        publish_video(&ui, &strings, true, &input);
        let v = ui.global::<VideoView>();
        assert!(v.get_prev_restarts() && v.get_has_prev());
    }
}
