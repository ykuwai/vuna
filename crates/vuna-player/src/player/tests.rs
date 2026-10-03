use super::*;

/// A generated clip (FFmpeg's lavfi), so the test needs no media files.
const CLIP: &str = "av://lavfi:testsrc=duration=30:size=160x120:rate=10";

/// A player that loads right away and draws nowhere.
fn headless_player() -> Player {
    let player = Player::new(|| {}).expect("create player");
    player.mpv().set_property("vo", "null").expect("vo=null");
    // Silent, and the same everywhere: without a device mpv would drop the audio track.
    player.mpv().set_property("ao", "null").expect("ao=null");
    player.renderer_attached();
    player
}

fn open(player: &Player, path: &str, start: Option<f64>) {
    player.apply(PlayerCommand::Open {
        path: path.into(),
        start,
    });
}

/// Waits until `check` holds for the player's state; false on timeout.
fn wait_for(player: &Player, check: impl Fn(&PlayerState) -> bool) -> bool {
    wait_until(|| check(&player.state()))
}

fn wait_until(check: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// Waits until `CLIP` plays and returns its first position past 0.05 s; `None` on timeout.
fn first_position(player: &Player) -> Option<f64> {
    let position = std::cell::Cell::new(None);
    wait_for(player, |st| {
        let playing = st
            .media
            .as_ref()
            .is_some_and(|m| m.path.to_string_lossy().starts_with("av://lavfi"));
        if playing && st.position > 0.05 {
            position.set(Some(st.position));
        }
        position.get().is_some()
    });
    position.get()
}

/// Whether this libmpv plays `CLIP` at all (a plain open, on a throwaway player). The tests
/// below skip only then; after that, a clip that does not play is a failure.
fn lavfi_plays() -> bool {
    let player = headless_player();
    open(&player, CLIP, None);
    let plays = first_position(&player).is_some();
    if !plays {
        eprintln!("skipping: {CLIP} did not play (no lavfi in this libmpv?)");
    }
    plays
}

#[test]
fn open_starts_at_the_given_time() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    open(&player, CLIP, Some(4.0));
    let pos = first_position(&player).expect("the clip plays from its start time");
    assert!((3.5..6.0).contains(&pos), "started at {pos}");
}

#[test]
fn a_failed_open_does_not_leak_its_start_time() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    open(&player, "/nonexistent/vuna-test/missing.mkv", Some(5.0));
    // Give the failed load time to end before the next one replaces it.
    std::thread::sleep(std::time::Duration::from_millis(300));
    open(&player, CLIP, None);
    let pos = first_position(&player).expect("the next file plays");
    assert!(pos < 3.0, "the next file started at {pos}");
}

#[test]
fn open_with_can_start_paused() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    let how = OpenOptions {
        start: Some(12.0),
        paused: true,
        ..OpenOptions::default()
    };
    player.open_with(Path::new(CLIP), how);
    assert!(wait_for(&player, |st| st
        .media
        .as_ref()
        .is_some_and(|m| m.duration.is_some())
        && st.position > 11.0));
    std::thread::sleep(std::time::Duration::from_millis(300));
    let st = player.state();
    assert!(st.paused, "paused");
    assert!((11.5..12.5).contains(&st.position), "at {}", st.position);
}

/// Loaded paused at its end, a file stops on the last frame without reaching eof; loaded
/// playing, it reaches eof at once and stays there (keep-open pauses).
#[test]
fn opening_at_the_end_ends() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    let how = OpenOptions {
        start: Some(30.0),
        ..OpenOptions::default()
    };
    player.open_with(Path::new(CLIP), how);
    assert!(
        wait_for(&player, |st| st.eof && st.paused),
        "eof never reached: {:?}",
        player.state()
    );
}

#[test]
fn track_choices_do_not_carry_over_to_the_next_file() {
    if !lavfi_plays() {
        return;
    }
    // Video plus two sine tones: two audio tracks (played to the null output).
    let clip = "av://lavfi:testsrc=duration=30:size=160x120:rate=10[out0];\
        sine=f=440:duration=30[out1];sine=f=660:duration=30[out2]";
    let player = headless_player();
    let audio = |st: &PlayerState| st.selected(TrackKind::Audio).map(|t| t.id);
    let loaded = |st: &PlayerState| st.tracks_of(TrackKind::Audio).count() == 2;
    let second = OpenOptions {
        audio: Some(Some(2)),
        ..OpenOptions::default()
    };
    player.open_with(Path::new(clip), second);
    assert!(wait_for(&player, |st| loaded(st) && audio(st) == Some(2)));
    let off = OpenOptions {
        audio: Some(None),
        ..OpenOptions::default()
    };
    player.open_with(Path::new(clip), off);
    assert!(wait_for(&player, |st| loaded(st) && st.position > 0.3));
    assert_eq!(audio(&player.state()), None, "audio off as asked");
    open(&player, clip, None);
    assert!(
        wait_for(&player, |st| audio(st) == Some(1)),
        "the next file picks its audio again: {:?}",
        player.state().tracks
    );
}

#[test]
fn idle_until_open_and_again_after_stop() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    open(&player, CLIP, None);
    assert!(first_position(&player).is_some());
    assert!(!player.is_idle(), "playing");
    player.apply(PlayerCommand::Stop);
    assert!(wait_until(|| player.is_idle()), "idle after stop");
}

/// mpv answers every async command with a reply event on the handle that sent it. Those
/// replies must not pile up unread until mpv's event queue is full, or later commands fail.
#[test]
fn async_commands_keep_working_after_thousands_of_them() {
    if !lavfi_plays() {
        return;
    }
    let player = headless_player();
    open(&player, CLIP, None);
    assert!(first_position(&player).is_some());
    let mut failed = 0;
    for i in 0..3000 {
        let value = if i % 2 == 0 { "1.0" } else { "1.01" };
        if player.command_async(&["set", "sub-scale", value]).is_err() {
            failed += 1;
        }
        // Paced like a busy UI (a seek-bar drag), not a tight loop.
        if i % 20 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    assert_eq!(failed, 0, "async commands rejected");
    player.apply(PlayerCommand::SetVolume(37.0));
    assert!(
        wait_for(&player, |st| (st.volume - 37.0).abs() < 0.01),
        "volume did not follow: {:?}",
        player.state().volume
    );
    player.apply(PlayerCommand::Pause);
    assert!(wait_for(&player, |st| st.paused), "pause did not follow");
    player.apply(PlayerCommand::Play);
    assert!(wait_for(&player, |st| !st.paused), "play did not follow");
}

#[test]
fn toggle_subtitle_flips_visibility_and_selects_a_track() {
    let srt = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clip-4k.srt");
    if !lavfi_plays() || !srt.exists() {
        eprintln!("skipping: lavfi or {} missing", srt.display());
        return;
    }
    let player = headless_player();
    open(&player, CLIP, None);
    assert!(first_position(&player).is_some());
    player.add_subtitle(&srt);
    let sub = |st: &PlayerState| st.selected(TrackKind::Subtitle).is_some();
    assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
    player.apply(PlayerCommand::ToggleSubtitle);
    assert!(wait_for(&player, |st| !st.subtitle_visible), "hidden");
    player.apply(PlayerCommand::ToggleSubtitle);
    assert!(wait_for(&player, |st| st.subtitle_visible), "shown again");
    // Deselected: toggling picks the first track and shows it.
    player.apply(PlayerCommand::SetSubtitle(TrackSelection::Off));
    assert!(wait_for(&player, |st| !sub(st)));
    player.apply(PlayerCommand::SetSubtitleVisible(false));
    assert!(wait_for(&player, |st| !st.subtitle_visible));
    player.apply(PlayerCommand::ToggleSubtitle);
    assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
}

/// A player playing a 20 s file of the synthetic test data (`lavfi` sources report a
/// guessed duration); `None` when the data or playback is missing.
fn end_clip_player() -> Option<Player> {
    let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rotated/base.mp4");
    if !clip.exists() || !lavfi_plays() {
        eprintln!("skipping: {} or lavfi missing", clip.display());
        return None;
    }
    let player = headless_player();
    open(&player, &clip.to_string_lossy(), None);
    let ready = |st: &PlayerState| st.duration() > 19.0 && st.position > 0.05;
    assert!(wait_for(&player, ready), "clip did not play");
    Some(player)
}

/// A seek that would run off the end stops 0.1 s before it, paused and not at eof (so
/// nothing moves on by itself); a seek back leaves the hold and plays on again.
#[test]
fn a_seek_past_the_end_holds_before_it_and_a_seek_back_plays_on() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
    assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let st = player.state();
    assert!(!st.eof, "reached eof at {}", st.position);
    assert!((19.8..20.0).contains(&st.position), "at {}", st.position);
    assert_eq!(player.end_holds(), 1);
    assert!(player.end_hold_times().is_some());
    // Mashing on changes nothing and does not count as a new hold.
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(10.0)));
    player.apply(PlayerCommand::Seek(SeekTarget::Percent(100.0)));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(player.end_holds(), 1);
    assert!(!player.state().eof);
    // Back: it was playing before the hold, so it plays again.
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(-10.0)));
    assert!(wait_for(&player, |st| !st.paused && st.position < 15.0));
    assert!(player.end_hold_times().is_none());
}

/// With the stop switched off a seek to the end is an ordinary seek: nothing is held.
#[test]
fn with_the_stop_off_a_seek_to_the_end_holds_nothing() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.set_stop_at_end(false);
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert_eq!(player.end_holds(), 0);
    assert!(player.end_hold_times().is_none());
}

/// A video paused by the user stays paused through the hold and the seek back.
#[test]
fn a_paused_video_stays_paused_through_the_end_hold() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.apply(PlayerCommand::Pause);
    assert!(wait_for(&player, |st| st.paused));
    player.apply(PlayerCommand::Seek(SeekTarget::Absolute(20.0)));
    assert!(wait_for(&player, |st| st.position > 19.8));
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(-5.0)));
    assert!(wait_for(&player, |st| st.position < 16.0));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(player.state().paused);
}

/// A press holds the video paused at the spot and a plain click plays it on from there
/// without a second seek; a drag ends with one exact seek.
#[test]
fn a_seek_bar_press_holds_paused_and_the_release_plays_on() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.scrub_begin(10.0);
    assert!(player.scrubbing_while_playing());
    assert!(wait_for(&player, |st| st.paused && st.position > 9.9));
    player.scrub(12.0);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(player.state().paused, "playing during the drag");
    player.scrub_end(Some(12.5));
    assert!(!player.scrubbing_while_playing());
    assert!(wait_for(&player, |st| !st.paused && st.position > 12.4));
}

#[test]
fn a_seek_bar_press_on_a_paused_video_leaves_it_paused() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.apply(PlayerCommand::Pause);
    assert!(wait_for(&player, |st| st.paused));
    player.scrub_begin(5.0);
    assert!(!player.scrubbing_while_playing());
    player.scrub_end(None);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let st = player.state();
    assert!(
        st.paused && st.position > 4.9 && st.position < 5.5,
        "at {}",
        st.position
    );
}

/// Letting go at the very end holds the video there; seeking back plays on.
#[test]
fn a_seek_bar_release_at_the_end_holds_and_remembers_to_play_on() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.scrub_begin(5.0);
    player.scrub_end(Some(20.0));
    assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
    assert!(player.end_hold_times().is_some());
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(-10.0)));
    assert!(wait_for(&player, |st| !st.paused && st.position < 15.0));
}

#[test]
fn the_press_decision_follows_the_state_before_it() {
    assert!(scrub_resume_decision(false, false, None));
    assert!(!scrub_resume_decision(true, false, None));
    assert!(!scrub_resume_decision(false, true, None));
    assert!(scrub_resume_decision(true, false, Some(true)));
    assert!(!scrub_resume_decision(true, false, Some(false)));
}

/// Playing to the end by itself still reaches eof, and a hold is gone once playing resumes.
#[test]
fn natural_play_reaches_eof_and_play_leaves_the_hold() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.apply(PlayerCommand::Seek(SeekTarget::Absolute(20.0)));
    assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
    assert!(player.end_hold_times().is_some());
    player.apply(PlayerCommand::Play);
    assert!(player.end_hold_times().is_none());
    assert!(wait_for(&player, |st| st.eof), "no eof after playing on");
}

/// A held video that mpv ran off the end of is put back a little before it, still paused and
/// still held, so nothing takes it for a natural end.
#[test]
fn a_hold_that_ran_off_the_end_is_put_back_and_kept() {
    let Some(player) = end_clip_player() else {
        return;
    };
    player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
    assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
    player.recover_end_hold();
    assert!(wait_for(&player, |st| (19.3..19.7).contains(&st.position)));
    let st = player.state();
    assert!(st.paused && !st.eof);
    assert!(player.end_hold_times().is_some());
    assert_eq!(player.end_holds(), 1);
}
