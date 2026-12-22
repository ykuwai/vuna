//! The play page of a song and the mini player (playpage.slint) in a window of the testing
//! backend: a row of the list plays that song, the next row is a row lower; the mini player's
//! picture brings the page back, its buttons play, pause and close. Video wheel gestures retain
//! page scrolling until idle, and mouse dragging leaves the Settings pane still.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { PlayPage, MiniPlayer, PlayState, MemoLine } from "../vuna-ui/ui/playpage.slint";
    import { MusicBar, MusicRow } from "../vuna-ui/ui/musicbar.slint";
    import { NowPlaying } from "../vuna-ui/ui/nowplaying.slint";
    import { Preferences } from "../vuna-ui/ui/prefs.slint";
    import { PhotoState } from "../vuna-ui/ui/photoview.slint";
    import { VideoView, VideoActions } from "../vuna-ui/ui/videoview.slint";
    import { Theater } from "../vuna-ui/ui/theater.slint";
    export { PlayState, MusicBar, MusicRow, NowPlaying, MemoLine, PhotoState, VideoView, VideoActions, Theater }
    export component SettingsHarness inherits Window {
        width: 1000px;
        height: 500px;
        out property <length> scroll-y: prefs.pane-y;
        prefs := Preferences {
            width: parent.width;
            height: parent.height;
            open: true;
            category: "playback";
        }
    }
    export component PageHarness inherits Window {
        width: 1280px;
        height: 800px;
        out property <bool> hovered: page.hovered;
        out property <length> scroll-y: page.scroll-y;
        out property <length> player-width: page.player-width;
        callback stage-clicked();
        page := PlayPage {
            width: 1280px;
            height: 800px;
            video-clicked => {
                root.stage-clicked();
            }
        }
        // Over the player's side, away from the column's list.
        MiniPlayer {
            x: 20px;
            y: 495px;
        }
    }
    // A narrow window: the column under the player, its songs two to a row.
    export component NarrowHarness inherits Window {
        width: 900px;
        height: 800px;
        PlayPage {
            width: 900px;
            height: 800px;
        }
    }
}

const MINI: (f32, f32) = (20.0, 495.0);

fn click(h: &PageHarness, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let w = h.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    // What shows under the pointer (the mini player's buttons) is there before the press.
    update_timers_and_animations();
    let _ = h.window().size();
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    update_timers_and_animations();
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_song_page_and_the_mini_player_call_the_app() {
    let h = PageHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let bar = h.global::<MusicBar>();
    let np = h.global::<NowPlaying>();
    np.set_active(true);
    np.set_title("Carry the Light".into());
    st.set_page(2);
    st.set_kind(1);
    st.set_title("Carry the Light".into());
    // The lyrics panel is folded to its header: the list comes under it, the Up next card and
    // the chips.
    st.set_panel_closed(true);
    bar.set_playing(true);
    let rows: Vec<MusicRow> = (0..300)
        .map(|i| MusicRow {
            title: SharedString::from(format!("Song {i}")),
            artist: "Artist".into(),
            length: "3:00".into(),
            ..Default::default()
        })
        .collect();
    bar.set_rows(ModelRc::new(VecModel::from(rows)));
    let picks = Rc::new(RefCell::new(Vec::new()));
    let p = picks.clone();
    st.on_pick_row(move |i| p.borrow_mut().push(i));
    let (expands, toggles, closes) = (
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
    );
    let e = expands.clone();
    st.on_mini_expand(move || e.set(e.get() + 1));
    let t = toggles.clone();
    st.on_mini_toggle(move || t.set(t.get() + 1));
    let c = closes.clone();
    st.on_mini_close(move || c.set(c.get() + 1));
    h.show().unwrap();
    update_timers_and_animations();

    // The list is in the right column: the first row met going down is the first song, and a
    // row three rows lower (76 px each) is the fourth.
    let mut y = 120.0;
    while picks.borrow().is_empty() && y < 480.0 {
        click(&h, 1000.0, y);
        y += 8.0;
    }
    {
        let picks = picks.borrow();
        assert_eq!(picks.as_slice(), &[0], "the first row");
    }
    click(&h, 1000.0, y - 8.0 + 76.0 * 3.0);
    assert_eq!(picks.borrow().as_slice(), &[0, 3], "rows of 76 px");

    // Not a mini player yet: nothing drawn there answers.
    st.set_mini(2);
    st.set_mini_title("Carry the Light".into());
    update_timers_and_animations();
    // The picture brings the page back; its middle button plays and pauses; the bar's close
    // button stops.
    click(&h, MINI.0 + 60.0, MINI.1 + 180.0);
    assert_eq!(expands.get(), 1, "the picture expands");
    click(&h, MINI.0 + 200.0, MINI.1 + 112.5);
    assert_eq!(toggles.get(), 1, "the middle button plays and pauses");
    assert_eq!(expands.get(), 1, "a button is no click on the picture");
    click(&h, MINI.0 + 400.0 - 8.0 - 20.0, MINI.1 + 225.0 + 32.0);
    assert_eq!(closes.get(), 1, "the close button");
}

fn point(h: &PageHarness, x: f32, y: f32) {
    h.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    update_timers_and_animations();
}

/// The pointer stays where it is for `ms` milliseconds.
fn rest(ms: u64) {
    for _ in 0..ms / 50 {
        mock_elapsed_time(Duration::from_millis(50));
        update_timers_and_animations();
    }
}

/// Run from `lane_drag_tests`. The stage of a song has a video's bar: the pointer anywhere on it
/// (the seek bar, a button, the clock) counts as on the controls, so the bar stays up however
/// long the pointer rests there; a click on the stage asks the window (play/pause, with its
/// flash).
pub(crate) fn the_song_stage_keeps_its_bar_under_the_pointer() {
    let h = PageHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let bar = h.global::<MusicBar>();
    st.set_page(2);
    st.set_kind(1);
    st.set_panel_closed(true);
    st.set_mini(0);
    bar.set_playing(true);
    let t = "1:16 / 3:41";
    bar.set_time_text(t.into());
    bar.set_time_chars(ModelRc::new(VecModel::from(
        t.chars()
            .map(|c| SharedString::from(c.to_string()))
            .collect::<Vec<_>>(),
    )));
    let clicks = Rc::new(Cell::new(0));
    let c = clicks.clone();
    h.on_stage_clicked(move || c.set(c.get() + 1));
    h.show().unwrap();
    update_timers_and_animations();
    // The stage: 24 px in, 16 px down, 824 px wide (the page less its column), 16:9.
    let (x0, y0, w) = (24.0, 16.0, 824.0);
    let hgt = w * 9.0 / 16.0;
    let seek_y = y0 + hgt - 69.0 + 11.0;
    let plate_y = y0 + hgt - 12.0 - 20.0;
    for (what, x, y) in [
        ("the seek bar", x0 + 12.0 + (w - 24.0) * 0.5, seek_y),
        ("the previous button", x0 + 12.0 + 22.0, plate_y),
        ("the play button", x0 + 12.0 + 66.0, plate_y),
        ("the full screen button", x0 + w - 12.0 - 28.0, plate_y),
        ("the bar between its plates", x0 + w * 0.6, plate_y),
    ] {
        point(&h, x, y);
        assert!(h.get_hovered(), "on {what}");
        rest(5000);
        assert!(h.get_hovered(), "still on {what} after a rest");
    }
    // The middle of the stage is the picture, not the controls.
    point(&h, x0 + w / 2.0, y0 + 120.0);
    assert!(!h.get_hovered(), "on the artwork");
    click(&h, x0 + w / 2.0, y0 + 120.0);
    assert_eq!(clicks.get(), 1, "a click on the stage");
}

/// A click as a hand makes it: the pointer comes, rests, presses, holds a moment and lets go.
fn slow_click(w: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    w.dispatch_event(WindowEvent::PointerMoved { position });
    rest(100);
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    rest(100);
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    rest(100);
}

/// Fills the globals as the app does for a song with synced lyrics: the panel open on its
/// lyrics, `n` songs listed, the third one playing, chip `chip` chosen.
fn song_page_state(
    st: &PlayState<'_>,
    bar: &MusicBar<'_>,
    np: &NowPlaying<'_>,
    n: usize,
    chip: i32,
) {
    np.set_active(true);
    np.set_title("Carry the Light".into());
    np.set_lyrics_kind(1);
    let lines: Vec<SharedString> = (0..40).map(|i| format!("Line {i}").into()).collect();
    np.set_lines(ModelRc::new(VecModel::from(lines)));
    np.set_current(6);
    st.set_page(2);
    st.set_kind(1);
    st.set_title("Carry the Light".into());
    st.set_panel_closed(false);
    st.set_chip(chip);
    bar.set_playing(true);
    bar.set_current_row(2);
    let rows: Vec<MusicRow> = (0..n)
        .map(|i| MusicRow {
            title: SharedString::from(format!("Song {i}")),
            artist: "Artist".into(),
            length: "3:00".into(),
            ..Default::default()
        })
        .collect();
    bar.set_rows(ModelRc::new(VecModel::from(rows)));
}

/// The rows a sweep of clicks down the column at `x` reaches, in order, with where they were.
fn sweep(
    w: &slint::Window,
    picks: &Rc<RefCell<Vec<i32>>>,
    x: f32,
    from: f32,
    to: f32,
) -> Vec<(i32, f32)> {
    let mut seen: Vec<(i32, f32)> = Vec::new();
    let mut y = from;
    while y < to {
        let before = picks.borrow().len();
        slow_click(w, x, y);
        let got = picks.borrow().get(before).copied();
        if let Some(i) = got
            && seen.last().is_none_or(|(last, _)| *last != i)
        {
            seen.push((i, y));
        }
        y += 19.0;
    }
    seen
}

/// Run from `lane_drag_tests`. With the lyrics open above them and a song playing, every song
/// of the list answers a click with its own row, whichever chip made the list, in a wide and a
/// narrow window, and also when the rows are made again while the button is down.
pub(crate) fn every_song_row_answers_a_click() {
    for chip in 0..3 {
        let h = PageHarness::new().unwrap();
        let (st, bar, np) = (
            h.global::<PlayState>(),
            h.global::<MusicBar>(),
            h.global::<NowPlaying>(),
        );
        song_page_state(&st, &bar, &np, 30, chip);
        let picks = Rc::new(RefCell::new(Vec::new()));
        let p = picks.clone();
        st.on_pick_row(move |i| p.borrow_mut().push(i));
        h.show().unwrap();
        rest(500);
        // Below the lyrics panel's header: a click on the header folds the panel.
        let seen = sweep(h.window(), &picks, 1000.0, 70.0, 790.0);
        eprintln!("wide, chip {chip}: {seen:?}");
        assert!(
            !st.get_panel_closed(),
            "the sweep left the lyrics panel open"
        );
        assert!(
            seen.len() >= 2,
            "rows in sight answer (chip {chip}): {seen:?}"
        );
        for pair in seen.windows(2) {
            assert_eq!(
                pair[1].0,
                pair[0].0 + 1,
                "one row after the other: {seen:?}"
            );
        }
        // The song plays on while the button is down: the line being sung, the time and the
        // progress move.
        let (i, y) = seen[seen.len() / 2];
        let position = LogicalPosition::new(1000.0, y);
        let w = h.window();
        picks.borrow_mut().clear();
        w.dispatch_event(WindowEvent::PointerMoved { position });
        rest(100);
        w.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        for k in 0..4 {
            np.set_current(7 + k);
            bar.set_progress(0.3 + k as f32 * 0.01);
            bar.set_time_text(format!("1:1{k} / 3:41").into());
            rest(50);
        }
        w.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        rest(100);
        assert_eq!(
            picks.borrow().as_slice(),
            &[i],
            "the song played on during the click"
        );
        // The list is made again while the button is down (the covers came in).
        picks.borrow_mut().clear();
        w.dispatch_event(WindowEvent::PointerMoved { position });
        rest(100);
        w.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        rest(50);
        song_page_state(&st, &bar, &np, 30, chip);
        rest(50);
        w.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        rest(100);
        assert_eq!(
            picks.borrow().as_slice(),
            &[i],
            "rows made again during the click"
        );
    }
    let h = NarrowHarness::new().unwrap();
    let (st, bar, np) = (
        h.global::<PlayState>(),
        h.global::<MusicBar>(),
        h.global::<NowPlaying>(),
    );
    song_page_state(&st, &bar, &np, 30, 1);
    let picks = Rc::new(RefCell::new(Vec::new()));
    let p = picks.clone();
    st.on_pick_row(move |i| p.borrow_mut().push(i));
    h.show().unwrap();
    rest(500);
    // The page scrolls down to the list under the player.
    for _ in 0..6 {
        h.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(450.0, 400.0),
            delta_x: 0.0,
            delta_y: -200.0,
        });
        rest(200);
    }
    let seen = sweep(h.window(), &picks, 150.0, 10.0, 790.0);
    eprintln!("narrow: {seen:?}");
    assert!(seen.len() >= 2, "narrow rows answer: {seen:?}");
}

/// Run from `lane_drag_tests`. Theater mode gives the player the page's width and keeps the
/// list: beside the description, under the player, its rows still answer a click.
pub(crate) fn theater_keeps_the_list_beside_the_description() {
    let h = PageHarness::new().unwrap();
    let (st, bar, np) = (
        h.global::<PlayState>(),
        h.global::<MusicBar>(),
        h.global::<NowPlaying>(),
    );
    song_page_state(&st, &bar, &np, 30, 1);
    let picks = Rc::new(RefCell::new(Vec::new()));
    let p = picks.clone();
    st.on_pick_row(move |i| p.borrow_mut().push(i));
    h.show().unwrap();
    rest(300);
    let beside = h.get_player_width();
    assert!(
        (beside - (1280.0 - 3.0 * 24.0 - 384.0)).abs() < 1.0,
        "{beside}"
    );
    h.global::<Theater>().set_on(true);
    rest(300);
    let wide = h.get_player_width();
    assert!((wide - (1280.0 - 2.0 * 24.0)).abs() < 1.0, "{wide}");
    for _ in 0..6 {
        h.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(640.0, 400.0),
            delta_x: 0.0,
            delta_y: -200.0,
        });
        rest(200);
    }
    // The column is at the right, as beside a player.
    let seen = sweep(h.window(), &picks, 1280.0 - 24.0 - 192.0, 10.0, 790.0);
    assert!(seen.len() >= 2, "theater rows answer: {seen:?}");
    h.global::<Theater>().set_on(false);
}

/// Real pointer events over the video and its page: a gesture retains its meaning until idle.
pub(crate) fn video_wheel_keeps_page_scroll_until_idle() {
    let h = PageHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let photo = h.global::<PhotoState>();
    let video = h.global::<VideoView>();
    st.set_page(1);
    st.set_title("Synthetic video".into());
    st.set_memo_open(true);
    st.set_memo(ModelRc::new(VecModel::from(
        (0..100)
            .map(|i| MemoLine {
                text: format!("Memo line {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    photo.set_video(true);
    photo.set_overlay(true);
    photo.set_overlay_layer(true);
    video.set_live(true);
    let zooms = Rc::new(Cell::new(0));
    let called = zooms.clone();
    h.global::<VideoActions>()
        .on_wheel(move |_, _, _, _, _| called.set(called.get() + 1));
    h.show().unwrap();
    rest(500);
    let wheel = |x, y, delta_y| {
        let position = LogicalPosition::new(x, y);
        h.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        rest(50);
        h.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        });
        rest(50);
    };
    // 100%: down over the video moves the page, without asking mpv to zoom.
    wheel(500.0, 200.0, -60.0);
    assert!(h.get_scroll_y() < -1.0);
    assert_eq!(zooms.get(), 0);
    // Reverse direction before the gesture ends: still a page scroll.
    wheel(500.0, 200.0, 30.0);
    assert_eq!(zooms.get(), 0);
    rest(350);
    wheel(500.0, 200.0, 30.0);
    assert_eq!(zooms.get(), 1, "a fresh upward gesture may zoom");
    // Starting on the memo and crossing onto the video retains page scrolling, even zoomed.
    video.set_zoomed(true);
    wheel(400.0, 720.0, -30.0);
    let before = h.get_scroll_y();
    wheel(500.0, 200.0, -30.0);
    assert!(h.get_scroll_y() < before);
    assert_eq!(zooms.get(), 1);
    rest(350);
    wheel(500.0, 200.0, -30.0);
    assert_eq!(zooms.get(), 2, "a fresh gesture may zoom out above 100%");
    h.hide().unwrap();
}

/// A drag over setting labels stays a text/field gesture; the wheel still scrolls the pane.
pub(crate) fn settings_mouse_drag_does_not_scroll() {
    let h = SettingsHarness::new().unwrap();
    h.show().unwrap();
    rest(500);
    let w = h.window();
    let start = LogicalPosition::new(700.0, 350.0);
    w.dispatch_event(WindowEvent::PointerMoved { position: start });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    for y in [330.0, 300.0, 270.0, 240.0, 200.0] {
        w.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(700.0, y),
        });
        rest(50);
    }
    w.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(700.0, 200.0),
        button: PointerEventButton::Left,
    });
    rest(500);
    assert_eq!(
        h.get_scroll_y(),
        0.0,
        "mouse dragging must not pan Settings"
    );
    w.dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(700.0, 300.0),
        delta_x: 0.0,
        delta_y: -240.0,
    });
    rest(500);
    assert!(
        h.get_scroll_y() < -1.0,
        "the wheel must still scroll Settings"
    );
    h.hide().unwrap();
}
