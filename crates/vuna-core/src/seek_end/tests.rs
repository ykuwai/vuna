use super::*;
use SeekTarget::*;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_seek_inside_goes_there() {
    assert_eq!(
        land(Relative(10.0), 5.0, 60.0, &[], true),
        Landing::Seek(15.0)
    );
    assert_eq!(
        land(Relative(-10.0), 5.0, 60.0, &[], true),
        Landing::Seek(0.0)
    );
    assert_eq!(
        land(Percent(50.0), 0.0, 60.0, &[], true),
        Landing::Seek(30.0)
    );
    assert_eq!(
        land(Absolute(0.0), 30.0, 60.0, &[], true),
        Landing::Seek(0.0)
    );
}

#[test]
fn reaching_or_passing_the_end_stops_just_before() {
    assert_eq!(
        land(Relative(10.0), 55.0, 60.0, &[], true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Relative(5.0), 55.0, 60.0, &[], true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Percent(100.0), 0.0, 60.0, &[], true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Absolute(60.0), 0.0, 60.0, &[], true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Absolute(59.95), 0.0, 60.0, &[], true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Absolute(59.8), 0.0, 60.0, &[], true),
        Landing::Seek(59.8)
    );
}

#[test]
fn the_last_chapter_goes_to_the_end() {
    let starts = [0.0, 20.0, 40.0];
    assert_eq!(
        land(Chapter(1), 10.0, 60.0, &starts, true),
        Landing::Seek(20.0)
    );
    assert_eq!(
        land(Chapter(1), 45.0, 60.0, &starts, true),
        Landing::End(59.9)
    );
    assert_eq!(
        land(Chapter(-1), 45.0, 60.0, &starts, true),
        Landing::Seek(40.0)
    );
}

#[test]
fn a_video_shorter_than_the_margin_stops_at_the_start() {
    assert_eq!(land(Relative(1.0), 0.0, 0.05, &[], true), Landing::End(0.0));
    assert_eq!(land(Absolute(0.0), 0.0, 0.05, &[], true), Landing::End(0.0));
}

#[test]
fn going_back_from_the_end_is_a_normal_seek() {
    assert_eq!(
        land(Relative(-5.0), 59.9, 60.0, &[], true),
        Landing::Seek(54.9)
    );
    assert_eq!(
        land(Absolute(0.0), 59.9, 60.0, &[], true),
        Landing::Seek(0.0)
    );
}

#[test]
fn an_unknown_length_never_clamps_at_the_top() {
    for d in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(land(Relative(10.0), 5.0, d, &[], true), Landing::Seek(15.0));
        assert_eq!(land(Relative(-10.0), 5.0, d, &[], true), Landing::Seek(0.0));
        assert_eq!(land(Absolute(90.0), 5.0, d, &[], true), Landing::Seek(90.0));
        assert_eq!(land(Percent(50.0), 5.0, d, &[], true), Landing::Nowhere);
        assert_eq!(land(Chapter(1), 5.0, d, &[], true), Landing::Nowhere);
        assert_eq!(
            land(Chapter(1), 5.0, d, &[0.0, 30.0], true),
            Landing::Seek(30.0)
        );
    }
}

const STD: Waits = Waits {
    hold: Duration::from_millis(2000),
    gap: Duration::from_millis(1500),
};

/// Plays a series of forward presses (milliseconds after the hold began) the way the app
/// does: a press that holds re-arms the gap. Returns the time of the press that went on.
fn first_next(waits: Waits, presses: &[u64]) -> Option<u64> {
    let mut last = 0;
    for &t in presses {
        if forward_press(waits, ms(t), ms(t - last), false) == Press::Next {
            return Some(t);
        }
        last = t;
    }
    None
}

#[test]
fn four_quick_presses_never_skip() {
    assert_eq!(first_next(STD, &[0, 150, 300, 450, 600]), None);
    assert_eq!(first_next(STD, &[100, 250, 400, 550]), None);
}

#[test]
fn mashing_for_a_long_time_never_skips() {
    let presses: Vec<u64> = (1..80).map(|i| i * 150).collect();
    assert_eq!(first_next(STD, &presses), None);
}

#[test]
fn presses_a_second_apart_never_skip() {
    let presses: Vec<u64> = (1..30).map(|i| i * 1000).collect();
    assert_eq!(first_next(STD, &presses), None);
    let presses: Vec<u64> = (1..30).map(|i| i * 1400).collect();
    assert_eq!(first_next(STD, &presses), None);
}

#[test]
fn one_press_after_a_quiet_moment_skips() {
    assert_eq!(first_next(STD, &[2500]), Some(2500));
    assert_eq!(first_next(STD, &[300, 2500]), Some(2500));
    // Quiet for the gap but the hold is still young.
    assert_eq!(first_next(STD, &[1600]), None);
    // Past the hold but the last press was too near.
    assert_eq!(first_next(STD, &[1000, 2200]), None);
    assert_eq!(first_next(STD, &[1000, 2200, 3800]), Some(3800));
}

#[test]
fn the_waits_are_exact() {
    assert_eq!(forward_press(STD, ms(1999), ms(5000), false), Press::Hold);
    assert_eq!(forward_press(STD, ms(2000), ms(1499), false), Press::Hold);
    assert_eq!(forward_press(STD, ms(2000), ms(1500), false), Press::Next);
}

#[test]
fn a_key_held_down_never_moves_on() {
    assert_eq!(forward_press(STD, ms(9000), ms(9000), true), Press::Hold);
}

/// A held key: one press, then repeats every 33 ms after a delay, for ten seconds, with the
/// key never going up. Whatever the repeat flag says, nothing goes on.
#[test]
fn holding_the_key_for_a_long_time_never_goes_on() {
    let mut last = 0u64;
    for t in (0..10_000u64).step_by(33) {
        let held = t > 0;
        let p = forward_press(STD, ms(t), ms(t - last), held);
        assert_eq!(p, Press::Hold, "at {t} ms");
        last = t;
    }
}

/// The whole gate, as the app runs it: a press, repeats with the key down, a release and a
/// new press. Returns the time (ms after the hold began) of the press that went on.
fn gate(waits: Waits, events: &[(u64, bool)], flag_repeats: bool) -> Option<u64> {
    // `(time, is_release)`; the first event is the press that began the hold.
    let (mut ups, mut mark, mut last) = (0, 0, 0u64);
    for &(t, release) in events {
        if release {
            ups += 1;
            continue;
        }
        let down = key_still_down(true, flag_repeats && t > last && ups == mark, ups, mark);
        let went = forward_press(waits, ms(t), ms(t - last), down) == Press::Next;
        mark = ups;
        if went {
            return Some(t);
        }
        last = t;
    }
    None
}

#[test]
fn the_gate_holds_through_a_long_key_hold_with_or_without_the_repeat_flag() {
    let mut ev = vec![(0, false)];
    ev.extend((1..300).map(|i| (500 + i * 33, false)));
    assert_eq!(gate(STD, &ev, true), None);
    assert_eq!(gate(STD, &ev, false), None);
}

#[test]
fn the_gate_needs_a_release_and_a_new_press_after_the_waits() {
    // Let go and pressed again too early.
    assert_eq!(
        gate(STD, &[(0, false), (500, true), (900, false)], false),
        None
    );
    // Held past the hold time, then let go and pressed: goes on at the new press.
    let mut ev = vec![(0, false)];
    ev.extend((1..150).map(|i| (500 + i * 33, false)));
    ev.push((5600, true));
    ev.push((5700, false));
    // The repeats kept the gap young, so the first new press still holds...
    assert_eq!(gate(STD, &ev, true), None);
    // ...and one after a quiet moment goes on.
    ev.push((5800, true));
    ev.push((7500, false));
    assert_eq!(gate(STD, &ev, true), Some(7500));
    // A tap after the hold time with nothing before it goes on.
    assert_eq!(
        gate(STD, &[(0, false), (100, true), (2600, false)], false),
        Some(2600)
    );
}

#[test]
fn a_click_is_never_held() {
    assert!(!key_still_down(false, true, 3, 3));
    assert!(key_still_down(true, false, 3, 3));
    assert!(!key_still_down(true, false, 4, 3));
}

/// Let go and pressed again once the hold time is over: that goes on.
#[test]
fn a_new_press_after_the_hold_goes_on() {
    assert_eq!(forward_press(STD, ms(2600), ms(2600), false), Press::Next);
    // Let go too early: the press is new but the hold is not over.
    assert_eq!(forward_press(STD, ms(900), ms(900), false), Press::Hold);
}

#[test]
fn the_hint_follows_the_same_waits() {
    assert_eq!(hint(STD, ms(100), ms(100)), Hint::Wait);
    assert_eq!(hint(STD, ms(2100), ms(900)), Hint::Wait);
    assert_eq!(hint(STD, ms(2100), ms(1500)), Hint::Ready);
}

#[test]
fn the_choices() {
    assert_eq!(EndStop::default().waits(), Some(STD));
    assert_eq!(EndStop::Slow.waits().unwrap().hold, ms(4000));
    assert_eq!(EndStop::Short.waits().unwrap().hold, ms(1000));
    assert_eq!(EndStop::Off.waits(), None);
    assert!(!EndStop::Off.holds());
    assert!(EndStop::Short.holds());
    for (i, c) in EndStop::ALL.iter().enumerate() {
        assert_eq!(EndStop::from_index(i as i32), *c);
        assert_eq!(c.to_index(), i as i32);
    }
    assert_eq!(EndStop::from_index(-1), EndStop::Standard);
    assert_eq!(EndStop::from_index(9), EndStop::Standard);
}

#[test]
fn the_short_and_slow_choices_change_the_waits() {
    let short = EndStop::Short.waits().unwrap();
    assert_eq!(first_next(short, &[300, 1200]), Some(1200));
    assert_eq!(
        first_next(EndStop::Slow.waits().unwrap(), &[3000, 6000]),
        Some(6000)
    );
}

#[test]
fn an_unknown_name_reads_as_the_default() {
    let c: EndStop = serde_json::from_str("\"later\"").unwrap();
    assert_eq!(c.resolved(), EndStop::Standard);
    assert_eq!(c.waits(), Some(STD));
    let off: EndStop = serde_json::from_str("\"off\"").unwrap();
    assert_eq!(off, EndStop::Off);
    assert_eq!(serde_json::to_string(&EndStop::Slow).unwrap(), "\"slow\"");
}

#[test]
fn with_the_stop_off_the_end_is_an_ordinary_position() {
    assert_eq!(
        land(Relative(10.0), 55.0, 60.0, &[], false),
        Landing::Seek(60.0)
    );
    assert_eq!(
        land(Percent(100.0), 0.0, 60.0, &[], false),
        Landing::Seek(60.0)
    );
    assert_eq!(
        land(Relative(10.0), 5.0, 60.0, &[], false),
        Landing::Seek(15.0)
    );
}

/// The rule, video after video: the first press holds, presses and repeats during the hold
/// are ignored (and keep the wait going), and only a fresh press after the waits goes on.
/// Each video starts the same way, so the same schedule gives the same result every time.
#[test]
fn the_rule_repeats_identically_for_every_following_video() {
    // (time since the hold began in ms, key released before this press)
    let mashing: Vec<(u64, bool)> = (0..70).map(|i| (i * 100, true)).collect();
    let holding: Vec<(u64, bool)> = (0..70).map(|i| (i * 33, i == 0)).collect();
    let tap_after_the_wait: Vec<(u64, bool)> = vec![(0, true), (600, true), (4000, true)];
    for _video in 0..5 {
        let run = |events: &[(u64, bool)]| {
            let mut last = 0;
            for &(t, fresh) in events {
                if forward_press(STD, ms(t), ms(t - last), !fresh) == Press::Next {
                    return Some(t);
                }
                last = t;
            }
            None
        };
        assert_eq!(run(&mashing), None);
        assert_eq!(run(&holding), None);
        assert_eq!(run(&tap_after_the_wait), Some(4000));
    }
}

#[test]
fn the_ring_runs_for_the_hold_time_and_not_without_a_wait() {
    assert_eq!(
        ring(Some(STD), ms(300), true),
        Some(Ring {
            total_ms: 2000,
            offset_ms: 300
        })
    );
    // Past the hold it stays full.
    assert_eq!(ring(Some(STD), ms(9000), true).unwrap().offset_ms, 2000);
    let slow = EndStop::Slow.waits();
    assert_eq!(ring(slow, ms(0), true).unwrap().total_ms, 4000);
    let short = EndStop::Short.waits();
    assert_eq!(ring(short, ms(0), true).unwrap().total_ms, 1000);
    // "No stop" and the last video have no ring.
    assert_eq!(ring(EndStop::Off.waits(), ms(0), true), None);
    assert_eq!(ring(Some(STD), ms(0), false), None);
}
