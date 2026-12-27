use super::*;
use crate::test_support::wait_until;

/// A generated clip (FFmpeg's lavfi), so the test needs no media files.
const CLIP: &str = "av://lavfi:testsrc=duration=30:size=160x120:rate=10";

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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
    open(&player, CLIP, Some(4.0));
    let pos = first_position(&player).expect("the clip plays from its start time");
    assert!((3.5..6.0).contains(&pos), "started at {pos}");
}

#[test]
fn a_failed_open_does_not_leak_its_start_time() {
    if !lavfi_plays() {
        return;
    }
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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
    let player = crate::test_support::headless(true);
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

/// A directory of files that cannot be played, made for one test.
struct BrokenFiles(std::path::PathBuf);

impl BrokenFiles {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vuna-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_string_lossy().into_owned()
    }
}

impl Drop for BrokenFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens `path` and waits for the failure mpv reports; `None` if none came.
fn failure_of(player: &Player, path: &str) -> Option<LoadFailure> {
    open(player, path, None);
    wait_until(|| player.load_failure().is_some());
    player.load_failure()
}

#[test]
fn files_that_cannot_be_opened_are_reported_with_their_path() {
    let files = BrokenFiles::new("broken");
    // The start of an mp4 (an ftyp box), then nothing a demuxer can use.
    let mut truncated = vec![0, 0, 0, 24];
    truncated.extend_from_slice(b"ftypisom\0\0\x02\0isomiso2");
    truncated.extend_from_slice(&[0, 0, 0x10, 0]);
    truncated.extend_from_slice(b"mdat");
    truncated.extend(std::iter::repeat_n(0x5a, 4000));
    let garbage: Vec<u8> = (0..5000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let missing = files.0.join("missing.mp4").to_string_lossy().into_owned();
    let cases = [
        ("zero", files.file("zero.mp4", b"")),
        ("garbage", files.file("garbage.mp4", &garbage)),
        ("truncated", files.file("truncated.mp4", &truncated)),
        ("missing", missing),
        ("directory", files.0.to_string_lossy().into_owned()),
    ];
    let player = crate::test_support::headless(true);
    for (name, path) in cases {
        let failure =
            failure_of(&player, &path).unwrap_or_else(|| panic!("{name}: no failure reported"));
        eprintln!("{name}: code {}", failure.code);
        assert_eq!(failure.path, path, "{name}");
        assert!(failure.code < 0, "{name}");
    }
}

#[test]
fn the_ab_repeat_loops_between_its_ends_and_the_next_file_starts_plain() {
    if !lavfi_plays() {
        return;
    }
    let player = crate::test_support::headless(true);
    open(&player, CLIP, None);
    assert!(first_position(&player).is_some());
    player.apply(PlayerCommand::SetAbLoop {
        a: Some(1.0),
        b: Some(2.5),
    });
    // Known at once, and mpv says the same.
    assert_eq!(player.sync().ab.a, Some(1.0));
    assert!(wait_until(|| {
        let ab = player.sync().ab;
        ab.a == Some(1.0) && ab.b == Some(2.5)
    }));
    // Playing on for a while, the position never gets past the end of the loop for long
    // and goes back to its start at least once.
    let mut wrapped = false;
    let mut last = 0.0;
    let until = Instant::now() + Duration::from_secs(6);
    while Instant::now() < until {
        let pos = player.state().position;
        assert!(pos < 3.2, "ran past the loop to {pos}");
        wrapped |= pos + 0.5 < last;
        last = pos;
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(wrapped, "the position never went back to the start");
    // Clearing it lets the video run on.
    player.apply(PlayerCommand::SetAbLoop { a: None, b: None });
    assert!(wait_for(&player, |st| st.position > 3.5));
    assert!(player.sync().ab.is_empty());
    // The next file starts without it.
    player.apply(PlayerCommand::SetAbLoop {
        a: Some(1.0),
        b: Some(2.0),
    });
    open(&player, CLIP, None);
    assert!(wait_until(|| player.sync().ab.is_empty()));
}

#[test]
fn the_delays_step_stay_in_range_and_reset_when_the_next_file_opens() {
    if !lavfi_plays() {
        return;
    }
    let player = crate::test_support::headless(true);
    open(&player, CLIP, None);
    assert!(first_position(&player).is_some());
    for _ in 0..3 {
        player.apply(PlayerCommand::AdjustSubtitleDelay(0.1));
    }
    player.apply(PlayerCommand::AdjustAudioDelay(-0.1));
    assert!(wait_until(|| {
        let d = player.sync().delays;
        (d.subtitle - 0.3).abs() < 1e-6 && (d.audio + 0.1).abs() < 1e-6
    }));
    // The property mpv reports is the same.
    assert!(
        wait_until(|| {
            let d: f64 = player.mpv().get_property("sub-delay").unwrap_or(0.0);
            (d - 0.3).abs() < 1e-3
        }),
        "mpv has {:?}",
        player.mpv().get_property::<f64>("sub-delay")
    );
    player.apply(PlayerCommand::SetSubtitleDelay(0.0));
    assert!(wait_until(|| player.sync().delays.subtitle == 0.0));
    // A limit.
    player.apply(PlayerCommand::SetAudioDelay(1000.0));
    assert!(wait_until(|| player.sync().delays.audio == 30.0));
    player.apply(PlayerCommand::AdjustAudioDelay(0.1));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(player.sync().delays.audio, 30.0);
    open(&player, CLIP, None);
    assert!(wait_until(|| player.sync().delays.audio == 0.0));
}

#[test]
fn a_press_is_not_lost_to_a_late_word_of_the_delay_before_it() {
    let player = crate::test_support::headless(true);
    for round in 0..300u64 {
        player.apply(PlayerCommand::SetSubtitleDelay(0.0));
        for press in 1..=5 {
            player.apply(PlayerCommand::AdjustSubtitleDelay(0.1));
            // The word of a press comes in at a different moment of the ones after it.
            std::thread::sleep(Duration::from_micros(round * 7 % 400));
            let delay = player.sync().delays.subtitle;
            assert!(
                (delay - f64::from(press) * 0.1).abs() < 1e-6,
                "round {round}, press {press}: {delay}"
            );
        }
    }
    assert!(
        wait_until(|| {
            let d: f64 = player.mpv().get_property("sub-delay").unwrap_or(0.0);
            (d - 0.5).abs() < 1e-3
        }),
        "mpv follows"
    );
}

#[test]
fn a_failure_is_forgotten_when_the_next_file_is_asked_for() {
    if !lavfi_plays() {
        return;
    }
    let files = BrokenFiles::new("forget");
    let zero = files.file("zero.mp4", b"");
    let player = crate::test_support::headless(true);
    assert!(failure_of(&player, &zero).is_some());
    open(&player, CLIP, None);
    assert!(
        player.load_failure().is_none(),
        "cleared at once by the new load"
    );
    assert!(first_position(&player).is_some(), "the next file plays");
    assert!(player.load_failure().is_none());
}

/// A file mpv cannot even be asked to load (its name cannot be passed): no load is in flight
/// afterwards, so a composite set next does not wait for one that never ends.
#[test]
fn a_file_that_cannot_be_queued_leaves_nothing_for_a_composite_to_wait_for() {
    let player = crate::test_support::headless(true);
    player.open_with(
        std::path::Path::new("no\0such.mp4"),
        crate::OpenOptions::default(),
    );
    let l = player.shared.load();
    assert!(l.asked >= 1);
    assert_eq!(l.settled, l.asked);
}

/// A generated tone, audio only.
const TONE: &str = "av://lavfi:sine=frequency=440:duration=30";

/// An audio view measures the loudness and shows no cover art; the next file, a video, gets
/// neither (they are per-file options), and its filter chain is the one it had.
#[test]
fn an_audio_view_measures_the_level_and_leaves_the_next_video_alone() {
    if !lavfi_plays() {
        return;
    }
    let player = crate::test_support::headless(true);
    player.set_audio_view(true);
    open(&player, TONE, None);
    assert!(
        wait_until(|| player.audio_level_text().is_some()),
        "no level reading"
    );
    let text = player.audio_level_text().unwrap();
    assert!(text.contains("RMS_level"), "{text}");
    let display: String = player.mpv().get_property("audio-display").unwrap();
    assert_eq!(display, "no");
    let af: String = player.mpv().get_property("af").unwrap();
    assert!(af.contains("vunalevel"), "{af}");
    // The overall RMS level is there in the plain form of the filter (no FFmpeg 4.4 options).
    assert!(text.contains("lavfi.astats.Overall.RMS_level"), "{text}");
    // The video editor's filters keep the meter (last), and taking them off leaves it.
    player.set_audio_filter("volume=0.5");
    assert!(wait_until(|| {
        let af: String = player.mpv().get_property("af").unwrap_or_default();
        af.contains("volume") && af.contains("vunalevel")
    }));
    player.set_audio_filter("");
    assert!(wait_until(|| {
        let af: String = player.mpv().get_property("af").unwrap_or_default();
        !af.contains("volume") && af.contains("vunalevel")
    }));
    assert!(wait_until(|| player.audio_level_text().is_some()));

    player.set_audio_view(false);
    open(&player, CLIP, None);
    assert!(wait_for(&player, |st| {
        st.position > 0.05
            && st
                .media
                .as_ref()
                .is_some_and(|m| m.path.to_string_lossy() == CLIP)
    }));
    let af: String = player.mpv().get_property("af").unwrap();
    assert!(!af.contains("vunalevel"), "{af}");
    let display: String = player.mpv().get_property("audio-display").unwrap();
    assert_ne!(display, "no");
    assert_eq!(player.audio_level_text(), None);
}

/// A song opened before the window has drawn (hidden, minimised, display asleep) plays at once:
/// the audio view draws nothing through mpv. A video still waits for the renderer.
#[test]
fn a_song_plays_before_the_renderer_is_attached_and_a_video_waits() {
    if !lavfi_plays() {
        return;
    }
    let player = Player::with_deinterlace(|| {}, true).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").unwrap();
    mpv.set_property("ao", "null").unwrap();
    mpv.set_property("hwdec", "no").unwrap();

    open(&player, CLIP, None);
    assert!(lock(&player.shared.pending_open).is_some(), "a video waits");

    player.set_audio_view(true);
    open(&player, TONE, None);
    assert!(
        lock(&player.shared.pending_open).is_none(),
        "the song took its place"
    );
    assert!(
        wait_for(&player, |st| {
            st.position > 0.3
                && st
                    .media
                    .as_ref()
                    .is_some_and(|m| m.path.to_string_lossy() == TONE)
        }),
        "the song did not play without a renderer"
    );
}

/// A level meter whose filter fails (an option an older FFmpeg does not know) would leave the
/// song silent, or not playing at all: the file is loaded again without it and plays.
#[test]
fn a_meter_that_fails_is_dropped_and_the_song_plays() {
    if !lavfi_plays() {
        return;
    }
    let player = crate::test_support::headless(true);
    player.set_test_meter("@vunalevel:lavfi=[astats=metadata=1:no_such_option=1]");
    player.set_audio_view(true);
    open(&player, TONE, None);
    assert!(
        wait_for(&player, |st| {
            st.position > 0.3
                && st
                    .media
                    .as_ref()
                    .is_some_and(|m| m.path.to_string_lossy() == TONE)
        }),
        "the song did not play"
    );
    assert_eq!(player.load_failure(), None);
    let af: String = player.mpv().get_property("af").unwrap();
    assert!(!af.contains("vunalevel"), "{af}");
    let aid: String = player.mpv().get_property("aid").unwrap();
    assert_ne!(aid, "no");
    assert_eq!(player.audio_level_text(), None);
}

#[test]
fn the_meter_stays_last_in_the_editors_chain() {
    assert_eq!(audio_filter_chain("volume=2", false), "volume=2");
    assert_eq!(audio_filter_chain("", false), "");
    assert_eq!(audio_filter_chain("", true), level_filter());
    assert_eq!(
        audio_filter_chain("volume=2", true),
        format!("volume=2,{}", level_filter())
    );
}

#[test]
fn a_meter_broke_the_sound_only_when_the_file_has_some() {
    let with_audio = r#"[{"id":1,"type":"video"},{"id":1,"type":"audio"}]"#;
    let silent = r#"[{"id":1,"type":"video"}]"#;
    assert!(meter_broke_audio("no", with_audio, true));
    // The load asked for no sound; a silent video; a file playing its sound.
    assert!(!meter_broke_audio("no", with_audio, false));
    assert!(!meter_broke_audio("no", silent, true));
    assert!(!meter_broke_audio("1", with_audio, true));
    assert!(!meter_broke_audio("auto", with_audio, true));
}

#[test]
fn first_frame_waits_for_the_current_load_and_is_latched() {
    let mut load = LoadState::default();
    assert!(!load.frame_restarted());
    load.asked = 2;
    load.started = 1;
    load.settled = 1;
    assert!(!load.frame_restarted());
    load.started = 2;
    assert!(!load.frame_restarted());
    load.settled = 2;
    assert!(load.frame_restarted());
    assert!(load.frame_ready);
    assert!(!load.frame_restarted());
}
