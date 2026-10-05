//! The slideshow of the photo viewer (photo-design.md 7.3, stage 7): when the next photo is due,
//! which one it is, and whether it may be shown yet. A pure state machine over time: it is given
//! the time, whether a photo is decoded and whether an entry is a video, so every rule is tested
//! without a window, a decoder or a clock.
//!
//! A photo stays for the interval, counted from the moment it starts to appear. When the time is
//! up the next one is only taken once it is decoded (the machine waits, it never shows half a
//! picture); one that cannot be read is skipped. The order is the list's, or shuffled without a
//! repeat until every photo was shown. At the end it starts over or stops, as the settings say.
//!
//! A video of the list is an item like a photo, except that it stays until it has played to its
//! end (the viewer says so with [`Slideshow::video_done`]) instead of for the interval.

use crate::shuffle::Rng;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// The intervals on offer, in seconds.
pub const INTERVALS: [u32; 7] = [2, 3, 4, 5, 8, 10, 15];
/// The interval when none was chosen.
pub const DEFAULT_SECS: u32 = 2;
/// How long one photo dissolves into the next.
pub const CROSSFADE: Duration = Duration::from_millis(400);
/// An animated photo plays through once before the next one, but never longer than this.
pub const ANIMATION_CAP: Duration = Duration::from_secs(30);

/// Settings, Photos, "Fade between photos": how the photo on screen dissolves into the next
/// when a key, a click on an edge or a click in the list moves to it. A swipe slides instead, and
/// the slideshow has its own dissolve ([`CROSSFADE`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwitchFade {
    /// The next photo replaces the old one at once.
    Off,
    /// 0.1 s. Older builds wrote this as "short".
    #[serde(alias = "short")]
    Ms100,
    /// 0.2 s.
    #[default]
    Ms200,
    /// 0.3 s.
    Ms300,
    /// 0.4 s, as long as the slideshow's dissolve. Older builds wrote this as "standard".
    #[serde(alias = "standard")]
    Ms400,
    /// A name this build does not know (a newer vuna wrote it) reads as the default.
    #[serde(other, rename = "unknown")]
    Unknown,
}

impl SwitchFade {
    /// The choices in the order Settings lists them.
    pub const ALL: [SwitchFade; 5] = [
        SwitchFade::Off,
        SwitchFade::Ms100,
        SwitchFade::Ms200,
        SwitchFade::Ms300,
        SwitchFade::Ms400,
    ];

    /// What the setting means; an unknown name is the default.
    pub fn resolved(self) -> Self {
        match self {
            SwitchFade::Unknown => SwitchFade::default(),
            other => other,
        }
    }

    /// How long the dissolve lasts, or `None` for no dissolve.
    pub fn length(self) -> Option<Duration> {
        let ms = match self.resolved() {
            SwitchFade::Off => return None,
            SwitchFade::Ms100 => 100,
            SwitchFade::Ms300 => 300,
            SwitchFade::Ms400 => 400,
            _ => 200,
        };
        Some(Duration::from_millis(ms))
    }

    /// The number Settings keeps the choice by, see [`SwitchFade::ALL`].
    pub fn to_index(self) -> i32 {
        let me = self.resolved();
        Self::ALL.iter().position(|&c| c == me).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }
}

/// The interval on offer nearest to `secs`; 0 (never chosen) is the default.
pub fn snap_secs(secs: u32) -> u32 {
    if secs == 0 {
        return DEFAULT_SECS;
    }
    INTERVALS
        .iter()
        .copied()
        .min_by_key(|s| s.abs_diff(secs))
        .unwrap_or(DEFAULT_SECS)
}

/// The ease in and out of the dissolve, for a linear progress `t` in `0..=1`.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    // Smoothstep: slow at both ends, symmetric, monotonic.
    t * t * (3.0 - 2.0 * t)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub interval: Duration,
    /// After the last photo, the first one again (otherwise the slideshow stops there).
    pub looping: bool,
    pub shuffle: bool,
    /// Videos in the list are passed over (the slideshow plays them by default).
    pub skip_videos: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            interval: Duration::from_secs(u64::from(DEFAULT_SECS)),
            looping: true,
            shuffle: false,
            skip_videos: false,
        }
    }
}

/// Whether a photo of the list can be shown now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Decoded for the window. An animation says how long one play through takes.
    Ready { animation: Option<Duration> },
    /// Not decoded yet.
    Pending,
    /// It cannot be shown (not there, damaged, unsupported).
    Unusable,
}

/// Where the slideshow is, as the window and an assistant see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Running,
    /// The next photo is dissolving in.
    Transitioning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Stopped,
    Running {
        due: Instant,
    },
    /// The time is up but the next photo is still being decoded; the decoder's wake comes next.
    Waiting {
        on: usize,
    },
    /// A video is on screen: the show goes on when it has played to its end.
    Video,
    Transitioning {
        since: Instant,
        /// How long the photo coming in stays, counted from `since`.
        dwell: Duration,
    },
}

/// What a poll asks the viewer to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing now.
    Idle,
    /// The time is up and the next photo is being decoded.
    Wait,
    /// Dissolve to this photo.
    Advance(usize),
    /// The dissolve is over.
    Settled,
    /// The last photo was shown and the slideshow does not start over: it stopped.
    Ended,
    /// No other photo can be shown: it stopped.
    Nothing,
}

pub struct Slideshow {
    settings: Settings,
    state: State,
    /// The photo on screen, as an index of the viewer's list.
    current: usize,
    len: usize,
    /// Shuffled: the photos still to come in this round, the next one last.
    bag: Vec<usize>,
    /// Photos found to be unreadable: passed over without asking again until the list changes
    /// (asking again would have the viewer read them again, and the show wait for that).
    unusable: HashSet<usize>,
    rng: Rng,
}

impl Slideshow {
    pub fn new(settings: Settings, seed: u64) -> Self {
        Slideshow {
            settings,
            state: State::Stopped,
            current: 0,
            len: 0,
            bag: Vec::new(),
            unusable: HashSet::new(),
            rng: Rng::new(seed),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn phase(&self) -> Phase {
        match self.state {
            State::Stopped => Phase::Stopped,
            State::Running { .. } | State::Waiting { .. } | State::Video => Phase::Running,
            State::Transitioning { .. } => Phase::Transitioning,
        }
    }

    /// Moving on by itself (the screen must stay awake). A slideshow that is not stopped is
    /// always this: there is no pause, stopping and starting again goes on from the photo shown.
    pub fn is_running(&self) -> bool {
        matches!(
            self.state,
            State::Running { .. }
                | State::Waiting { .. }
                | State::Video
                | State::Transitioning { .. }
        )
    }

    /// A video is on screen and the show waits for its end.
    pub fn on_video(&self) -> bool {
        self.state == State::Video
    }

    /// The video on screen has played to its end: the next item is due now.
    pub fn video_done(&mut self, now: Instant) {
        if self.state == State::Video {
            self.state = State::Running { due: now };
        }
    }

    /// How long a photo stays: the interval, or one play through of an animation when that is
    /// longer (up to [`ANIMATION_CAP`]).
    pub fn dwell(&self, animation: Option<Duration>) -> Duration {
        let play = animation.unwrap_or_default().min(ANIMATION_CAP);
        self.settings.interval.max(play)
    }

    /// Starts with item `current` of a list of `len` on screen: a photo stays for its dwell, a
    /// video until it has played.
    pub fn start(
        &mut self,
        current: usize,
        len: usize,
        animation: Option<Duration>,
        on_video: bool,
        now: Instant,
    ) {
        self.current = current;
        self.len = len;
        self.unusable.clear();
        self.refill();
        self.state = if on_video {
            State::Video
        } else {
            State::Running {
                due: now + self.dwell(animation),
            }
        };
    }

    pub fn stop(&mut self) {
        self.state = State::Stopped;
        self.bag.clear();
    }

    /// The user went to photo `to` themselves: the slideshow goes on from there, a whole interval
    /// later.
    pub fn manual(&mut self, to: usize, on_video: bool, now: Instant) {
        self.current = to;
        self.bag.retain(|&i| i != to);
        let interval = self.settings.interval;
        if self.state != State::Stopped {
            self.state = if on_video {
                State::Video
            } else {
                State::Running {
                    due: now + interval,
                }
            };
        }
    }

    /// The list changed under it (a photo went to the trash): `current` of `len` is on screen.
    /// The shuffled round starts over, without the photo on screen.
    pub fn resize(&mut self, len: usize, current: usize) {
        self.len = len;
        self.current = current;
        self.unusable.clear();
        self.refill();
    }

    /// A new interval, counted from now.
    pub fn set_interval(&mut self, interval: Duration, now: Instant) {
        self.settings.interval = interval;
        if let State::Running { due } = &mut self.state {
            *due = now + interval;
        }
    }

    /// When the machine wants to be polled, if it is waiting for the time.
    pub fn next_due(&self) -> Option<Instant> {
        match self.state {
            State::Running { due } => Some(due),
            State::Transitioning { since, .. } => Some(since + CROSSFADE),
            State::Stopped | State::Waiting { .. } | State::Video => None,
        }
    }

    /// The photo that comes next as far as the order goes (it may still turn out unreadable), for
    /// the viewer to decode ahead. While waiting, the one waited for.
    pub fn upcoming(&self, is_video: &dyn Fn(usize) -> bool) -> Option<usize> {
        if let State::Waiting { on } = self.state {
            return Some(on);
        }
        if !self.is_running() {
            return None;
        }
        let skip =
            |i: usize| self.unusable.contains(&i) || (self.settings.skip_videos && is_video(i));
        if self.settings.shuffle {
            return self.bag.iter().rev().copied().find(|&i| !skip(i));
        }
        (1..self.len)
            .map(|k| self.current + k)
            .take_while(|&i| i < self.len || self.settings.looping)
            .map(|i| i % self.len)
            .find(|&i| !skip(i))
    }

    /// Looks at the time and moves on when it is up and the next photo is there.
    pub fn poll(
        &mut self,
        now: Instant,
        ready: &dyn Fn(usize) -> Readiness,
        is_video: &dyn Fn(usize) -> bool,
    ) -> Step {
        match self.state {
            State::Stopped | State::Video => Step::Idle,
            State::Transitioning { since, dwell } => {
                if now < since + CROSSFADE {
                    return Step::Idle;
                }
                self.state = State::Running { due: since + dwell };
                Step::Settled
            }
            State::Running { due } if now < due => Step::Idle,
            State::Running { .. } | State::Waiting { .. } => {
                let step = if self.settings.shuffle {
                    self.next_shuffled(ready, is_video)
                } else {
                    self.next_in_order(ready, is_video)
                };
                match step {
                    Found::Photo(to, animation) => {
                        self.current = to;
                        // A video does not dissolve in for a time and stay for a dwell: it is
                        // on until it has played.
                        self.state = if is_video(to) {
                            State::Video
                        } else {
                            State::Transitioning {
                                since: now,
                                dwell: self.dwell(animation),
                            }
                        };
                        Step::Advance(to)
                    }
                    Found::Wait(on) => {
                        self.state = State::Waiting { on };
                        Step::Wait
                    }
                    Found::End => {
                        self.stop();
                        Step::Ended
                    }
                    Found::Nothing => {
                        self.stop();
                        Step::Nothing
                    }
                }
            }
        }
    }

    fn next_in_order(
        &mut self,
        ready: &dyn Fn(usize) -> Readiness,
        is_video: &dyn Fn(usize) -> bool,
    ) -> Found {
        for k in 1..self.len {
            let i = self.current + k;
            if i >= self.len && !self.settings.looping {
                return Found::End;
            }
            let i = i % self.len;
            if self.unusable.contains(&i) || (self.settings.skip_videos && is_video(i)) {
                continue;
            }
            match ready(i) {
                Readiness::Ready { animation } => return Found::Photo(i, animation),
                Readiness::Pending => return Found::Wait(i),
                Readiness::Unusable => {
                    self.unusable.insert(i);
                }
            }
        }
        if self.settings.looping || self.len <= 1 {
            Found::Nothing
        } else {
            Found::End
        }
    }

    fn next_shuffled(
        &mut self,
        ready: &dyn Fn(usize) -> Readiness,
        is_video: &dyn Fn(usize) -> bool,
    ) -> Found {
        // A new round may be dealt once per poll: a round with nothing to show in it means there
        // is nothing to show at all.
        let mut dealt = false;
        loop {
            let Some(&i) = self.bag.last() else {
                if !self.settings.looping {
                    return Found::End;
                }
                if dealt || self.len <= 1 {
                    return Found::Nothing;
                }
                self.refill();
                dealt = true;
                continue;
            };
            if self.unusable.contains(&i) || (self.settings.skip_videos && is_video(i)) {
                self.bag.pop();
                continue;
            }
            match ready(i) {
                Readiness::Ready { animation } => {
                    self.bag.pop();
                    return Found::Photo(i, animation);
                }
                Readiness::Pending => return Found::Wait(i),
                Readiness::Unusable => {
                    self.unusable.insert(i);
                    self.bag.pop();
                }
            }
        }
    }

    /// Deals a new shuffled round: every photo but the one on screen, so none comes twice in a
    /// row across rounds either.
    fn refill(&mut self) {
        self.bag.clear();
        if !self.settings.shuffle {
            return;
        }
        self.bag = (0..self.len)
            .filter(|&i| i != self.current && !self.unusable.contains(&i))
            .collect();
        for i in (1..self.bag.len()).rev() {
            let j = self.rng.below(i + 1);
            self.bag.swap(i, j);
        }
    }
}

enum Found {
    Photo(usize, Option<Duration>),
    Wait(usize),
    End,
    Nothing,
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fade_between_photos_changed_by_hand_is_two_tenths_by_default() {
        use super::*;
        let ms = |n| Some(Duration::from_millis(n));
        assert_eq!(SwitchFade::default().length(), ms(200));
        assert_eq!(SwitchFade::Ms100.length(), ms(100));
        assert_eq!(SwitchFade::Ms300.length(), ms(300));
        assert_eq!(SwitchFade::Ms400.length(), Some(CROSSFADE));
        assert_eq!(SwitchFade::Off.length(), None);
        assert_eq!(SwitchFade::Unknown.length(), ms(200));
        for (i, c) in SwitchFade::ALL.iter().enumerate() {
            assert_eq!(c.to_index(), i as i32);
            assert_eq!(SwitchFade::from_index(i as i32), *c);
        }
        assert_eq!(SwitchFade::from_index(-1), SwitchFade::Ms200);
        assert_eq!(SwitchFade::from_index(9), SwitchFade::Ms200);
    }

    use super::*;
    use std::collections::HashSet;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn settings(shuffle: bool, looping: bool) -> Settings {
        Settings {
            interval: secs(4),
            looping,
            shuffle,
            skip_videos: true,
        }
    }

    fn ready(_: usize) -> Readiness {
        Readiness::Ready { animation: None }
    }

    fn no_video(_: usize) -> bool {
        false
    }

    /// Runs the show for `n` photos with everything ready, as fast as the clock allows; returns
    /// the photos it went to and the time.
    fn advance_all(s: &mut Slideshow, n: usize, mut now: Instant) -> (Vec<usize>, Instant) {
        let mut seen = Vec::new();
        while seen.len() < n {
            now = s.next_due().expect("a running show has a due time");
            match s.poll(now, &ready, &no_video) {
                Step::Advance(i) => seen.push(i),
                Step::Settled => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        (seen, now)
    }

    /// Lets the dissolve that is under way end; returns when the next photo is due.
    fn settle(s: &mut Slideshow) -> Instant {
        let end = s.next_due().expect("a dissolve");
        assert_eq!(s.poll(end, &ready, &no_video), Step::Settled);
        s.next_due().expect("due")
    }

    #[test]
    fn intervals_snap_to_the_choices_and_zero_is_the_default() {
        assert_eq!(snap_secs(0), 2);
        assert_eq!(snap_secs(4), 4);
        assert_eq!(snap_secs(9), 8);
        assert_eq!(snap_secs(12), 10);
        assert_eq!(snap_secs(99), 15);
        assert_eq!(snap_secs(1), 2);
        for s in INTERVALS {
            assert_eq!(snap_secs(s), s);
        }
    }

    #[test]
    fn the_ease_is_monotonic_and_symmetric() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert!((ease(0.5) - 0.5).abs() < 1e-6);
        let mut last = 0.0;
        for k in 1..=100 {
            let v = ease(k as f32 / 100.0);
            assert!(v >= last);
            last = v;
        }
        assert!(ease(0.1) < 0.1 && ease(0.9) > 0.9, "slow at both ends");
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(2.0), 1.0);
    }

    #[test]
    fn a_photo_stays_for_the_interval_then_dissolves_into_the_next() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        assert_eq!(s.phase(), Phase::Stopped);
        s.start(0, 5, None, false, t0);
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.next_due(), Some(t0 + secs(4)));
        assert_eq!(s.poll(t0 + ms(3999), &ready, &no_video), Step::Idle);
        assert_eq!(s.poll(t0 + secs(4), &ready, &no_video), Step::Advance(1));
        assert_eq!(s.phase(), Phase::Transitioning);
        assert_eq!(s.current(), 1);
        // The dissolve takes its time, then the photo stays for the rest of its interval, which
        // counts from when it started to appear.
        assert_eq!(s.next_due(), Some(t0 + secs(4) + CROSSFADE));
        assert_eq!(s.poll(t0 + ms(4200), &ready, &no_video), Step::Idle);
        assert_eq!(s.poll(t0 + ms(4400), &ready, &no_video), Step::Settled);
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.next_due(), Some(t0 + secs(8)));
        assert_eq!(s.poll(t0 + secs(8), &ready, &no_video), Step::Advance(2));
    }

    #[test]
    fn it_waits_for_the_next_photo_to_be_decoded() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 3, None, false, t0);
        let pending = |_: usize| Readiness::Pending;
        assert_eq!(s.poll(t0 + secs(4), &pending, &no_video), Step::Wait);
        // No timer to set: the decoder's wake comes next. The photo stays meanwhile.
        assert_eq!(s.next_due(), None);
        assert_eq!(s.upcoming(&no_video), Some(1));
        assert_eq!(s.current(), 0);
        assert_eq!(s.phase(), Phase::Running);
        assert!(s.is_running());
        assert_eq!(s.poll(t0 + secs(5), &pending, &no_video), Step::Wait);
        // Decoded: it moves on at once, and the next photo gets a whole interval from then.
        assert_eq!(s.poll(t0 + secs(6), &ready, &no_video), Step::Advance(1));
        assert_eq!(s.poll(t0 + secs(7), &ready, &no_video), Step::Settled);
        assert_eq!(s.next_due(), Some(t0 + secs(10)));
    }

    #[test]
    fn photos_that_cannot_be_read_and_videos_are_passed_over() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 6, None, false, t0);
        let video = |i: usize| i == 1;
        let broken = |i: usize| {
            if i == 2 {
                Readiness::Unusable
            } else {
                Readiness::Ready { animation: None }
            }
        };
        assert_eq!(s.upcoming(&video), Some(2));
        assert_eq!(s.poll(t0 + secs(4), &broken, &video), Step::Advance(3));
        // With videos allowed, a video takes its turn like a photo.
        let mut all = Slideshow::new(
            Settings {
                skip_videos: false,
                ..settings(false, true)
            },
            1,
        );
        all.start(0, 6, None, false, t0);
        assert_eq!(all.upcoming(&video), Some(1));
        assert_eq!(all.poll(t0 + secs(4), &ready, &video), Step::Advance(1));
    }

    #[test]
    fn a_video_stays_until_it_has_played_and_the_show_goes_on_after_it() {
        let t0 = Instant::now();
        let video = |i: usize| i == 1;
        let mut s = Slideshow::new(Settings::default(), 1);
        assert!(!s.settings().skip_videos);
        s.start(0, 3, None, false, t0);
        let t1 = s.next_due().expect("a photo is due");
        assert_eq!(s.poll(t1, &ready, &video), Step::Advance(1));
        assert!(s.on_video() && s.is_running());
        // No clock moves it on, however long it plays.
        assert_eq!(s.next_due(), None);
        assert_eq!(s.poll(t1 + secs(600), &ready, &video), Step::Idle);
        assert!(s.on_video());
        // Done (a no-op while no video is on screen), and the next one is due at once.
        let t2 = t1 + secs(601);
        s.video_done(t2);
        assert_eq!(s.next_due(), Some(t2));
        assert_eq!(s.poll(t2, &ready, &video), Step::Advance(2));
        assert!(!s.on_video());
        s.video_done(t2 + secs(1));
        assert!(!s.on_video());
    }

    #[test]
    fn a_show_may_start_on_a_video_and_a_move_by_hand_onto_one_waits_for_it() {
        let t0 = Instant::now();
        let video = |i: usize| i == 0 || i == 2;
        let mut s = Slideshow::new(Settings::default(), 1);
        s.start(0, 4, None, true, t0);
        assert!(s.on_video());
        s.video_done(t0 + secs(30));
        let photo = t0 + secs(30);
        assert_eq!(s.poll(photo, &ready, &video), Step::Advance(1));
        // The user steps to the video after it: the show waits for that one to end.
        s.manual(2, true, photo + secs(1));
        assert!(s.on_video());
        // Stepping on to a photo puts a whole interval back on the clock.
        s.manual(3, false, photo + secs(2));
        assert_eq!(s.next_due(), Some(photo + secs(2) + secs(2)));
    }

    #[test]
    fn a_shuffled_show_with_videos_plays_each_once_per_round() {
        let t0 = Instant::now();
        let video = |i: usize| i % 2 == 1;
        let mut s = Slideshow::new(settings_with_videos(true), 7);
        s.start(0, 6, None, false, t0);
        let mut seen = HashSet::new();
        let mut now = t0;
        for _ in 0..5 {
            // The dissolve settles first, then the dwell runs out.
            let i = loop {
                now = s.next_due().unwrap_or(now);
                match s.poll(now, &ready, &video) {
                    Step::Advance(i) => break i,
                    Step::Settled | Step::Idle => {}
                    other => panic!("the show stopped: {other:?}"),
                }
            };
            assert!(seen.insert(i), "{i} came twice in a round");
            if video(i) {
                assert!(s.on_video());
                s.video_done(now);
            }
        }
        assert_eq!(seen.len(), 5);
        assert!(!seen.contains(&0));
    }

    fn settings_with_videos(shuffle: bool) -> Settings {
        Settings {
            skip_videos: false,
            ..settings(shuffle, true)
        }
    }

    #[test]
    fn past_an_unreadable_photo_the_one_after_is_decoded_and_waited_for() {
        let t0 = Instant::now();
        for shuffle in [false, true] {
            let mut s = Slideshow::new(settings(shuffle, true), 2);
            s.start(0, 3, None, false, t0);
            let first = s.upcoming(&no_video).expect("one");
            let other = 3 - first;
            let state = |i: usize| {
                if i == first {
                    Readiness::Unusable
                } else {
                    Readiness::Pending
                }
            };
            assert_eq!(s.poll(t0 + secs(4), &state, &no_video), Step::Wait);
            // The viewer is told to decode the one after the unreadable photo.
            assert_eq!(s.upcoming(&no_video), Some(other));
            let decoded = |i: usize| {
                if i == first {
                    Readiness::Unusable
                } else {
                    Readiness::Ready { animation: None }
                }
            };
            assert_eq!(
                s.poll(t0 + secs(5), &decoded, &no_video),
                Step::Advance(other)
            );
        }
    }

    #[test]
    fn an_unreadable_photo_is_not_asked_about_again() {
        // The viewer reads a photo that could not be read again when it is asked for, so for a
        // moment it is "not decoded yet" once more. The show must not go back to wait for it.
        let t0 = Instant::now();
        for shuffle in [false, true] {
            let mut s = Slideshow::new(settings(shuffle, true), 4);
            s.start(0, 4, None, false, t0);
            let bad = s.upcoming(&no_video).expect("one");
            let asked = std::cell::Cell::new(0);
            let first = |i: usize| {
                if i == bad {
                    asked.set(asked.get() + 1);
                    Readiness::Unusable
                } else {
                    Readiness::Pending
                }
            };
            assert_eq!(s.poll(t0 + secs(4), &first, &no_video), Step::Wait);
            let waited = s.upcoming(&no_video).expect("waits for one");
            assert_ne!(waited, bad);
            // Now the unreadable one reads as being decoded again, the other one is there.
            let later = |i: usize| {
                if i == bad {
                    asked.set(asked.get() + 1);
                    Readiness::Pending
                } else {
                    Readiness::Ready { animation: None }
                }
            };
            assert_eq!(
                s.poll(t0 + secs(5), &later, &no_video),
                Step::Advance(waited)
            );
            assert_eq!(asked.get(), 1, "asked about the unreadable photo once");
            // Not in the next rounds either, until the list changes.
            let (seen, _) = advance_all(&mut s, 6, t0 + secs(5));
            assert!(!seen.contains(&bad), "{seen:?}");
            s.resize(4, s.current());
            assert!(s.upcoming(&no_video).is_some());
        }
    }

    #[test]
    fn with_nothing_else_to_show_it_stops() {
        let t0 = Instant::now();
        let unusable = |_: usize| Readiness::Unusable;
        for shuffle in [false, true] {
            let mut s = Slideshow::new(settings(shuffle, true), 7);
            s.start(0, 4, None, false, t0);
            assert_eq!(s.poll(t0 + secs(4), &unusable, &no_video), Step::Nothing);
            assert_eq!(s.phase(), Phase::Stopped);
            // One photo alone has nothing to go to.
            let mut one = Slideshow::new(settings(shuffle, true), 7);
            one.start(0, 1, None, false, t0);
            assert_eq!(one.poll(t0 + secs(4), &ready, &no_video), Step::Nothing);
        }
    }

    #[test]
    fn in_order_it_starts_over_or_stops_at_the_end() {
        let t0 = Instant::now();
        let mut looping = Slideshow::new(settings(false, true), 1);
        looping.start(2, 4, None, false, t0);
        let (seen, _) = advance_all(&mut looping, 5, t0);
        assert_eq!(seen, [3, 0, 1, 2, 3]);

        let mut once = Slideshow::new(settings(false, false), 1);
        once.start(2, 4, None, false, t0);
        let (seen, now) = advance_all(&mut once, 1, t0);
        assert_eq!(seen, [3]);
        let due = settle(&mut once);
        assert!(due > now);
        assert_eq!(once.upcoming(&no_video), None);
        assert_eq!(once.poll(due, &ready, &no_video), Step::Ended);
        assert_eq!(once.phase(), Phase::Stopped);
        assert!(!once.is_running());
    }

    #[test]
    fn shuffled_shows_every_photo_once_before_any_comes_again() {
        let t0 = Instant::now();
        for seed in 0..20 {
            let mut s = Slideshow::new(settings(true, true), seed);
            s.start(3, 7, None, false, t0);
            let (seen, _) = advance_all(&mut s, 6, t0);
            let round: HashSet<usize> = seen.iter().copied().collect();
            assert_eq!(round, HashSet::from([0, 1, 2, 4, 5, 6]), "seed {seed}");
            // The next rounds: each photo once per round, never the same twice in a row.
            let last = *seen.last().expect("one");
            let (more, _) = advance_all(&mut s, 14, t0);
            assert_ne!(more[0], last);
            assert!(more.windows(2).all(|w| w[0] != w[1]));
            let r2: HashSet<usize> = more[..6].iter().copied().collect();
            assert_eq!(r2.len(), 6, "seed {seed}: {more:?}");
            assert!(!r2.contains(&last));
        }
    }

    #[test]
    fn shuffled_without_looping_stops_after_one_round() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(true, false), 5);
        s.start(0, 4, None, false, t0);
        let (seen, _) = advance_all(&mut s, 3, t0);
        assert_eq!(
            seen.iter().copied().collect::<HashSet<_>>(),
            HashSet::from([1, 2, 3])
        );
        let due = settle(&mut s);
        assert_eq!(s.poll(due, &ready, &no_video), Step::Ended);
    }

    #[test]
    fn the_shuffled_next_is_the_one_decoded_ahead() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(true, true), 11);
        s.start(0, 9, None, false, t0);
        let ahead = s.upcoming(&no_video).expect("one");
        assert_eq!(
            s.poll(t0 + secs(4), &ready, &no_video),
            Step::Advance(ahead)
        );
    }

    #[test]
    fn going_by_hand_restarts_the_time_and_keeps_it_running() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 10, None, false, t0);
        s.manual(6, false, t0 + secs(3));
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.current(), 6);
        assert_eq!(s.next_due(), Some(t0 + secs(7)));
        assert_eq!(s.poll(t0 + secs(4), &ready, &no_video), Step::Idle);
        assert_eq!(s.poll(t0 + secs(7), &ready, &no_video), Step::Advance(7));
        // During a dissolve too: the dissolve is given up and the time starts over.
        s.manual(2, false, t0 + ms(7100));
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.next_due(), Some(t0 + ms(11100)));
        // While waiting for a decode as well.
        let pending = |_: usize| Readiness::Pending;
        assert_eq!(s.poll(t0 + ms(11100), &pending, &no_video), Step::Wait);
        s.manual(3, false, t0 + secs(12));
        assert_eq!(s.next_due(), Some(t0 + secs(16)));
    }

    #[test]
    fn a_photo_chosen_by_hand_is_not_shown_again_in_the_round() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(true, false), 3);
        s.start(0, 5, None, false, t0);
        s.manual(4, false, t0 + secs(1));
        let (seen, _) = advance_all(&mut s, 3, t0 + secs(1));
        assert_eq!(
            seen.iter().copied().collect::<HashSet<_>>(),
            HashSet::from([1, 2, 3])
        );
    }

    #[test]
    fn stopping_and_starting_again_goes_on_from_the_photo_shown() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 5, None, false, t0);
        assert_eq!(s.poll(t0 + secs(4), &ready, &no_video), Step::Advance(1));
        s.stop();
        assert!(!s.is_running());
        assert_eq!(s.next_due(), None);
        assert_eq!(s.poll(t0 + secs(100), &ready, &no_video), Step::Idle);
        // Start again with photo 1 on screen: it gets a whole interval, nothing is carried over.
        s.start(1, 5, None, false, t0 + secs(100));
        assert_eq!(s.current(), 1);
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.next_due(), Some(t0 + secs(104)));
        assert_eq!(s.poll(t0 + secs(104), &ready, &no_video), Step::Advance(2));
    }

    #[test]
    fn a_show_that_is_on_is_always_moving_on() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 5, None, false, t0);
        assert!(s.is_running());
        // A move by hand keeps it running, a whole interval to go.
        s.manual(3, false, t0 + secs(2));
        assert_eq!(s.phase(), Phase::Running);
        assert_eq!(s.next_due(), Some(t0 + secs(6)));
        // Also while it dissolves.
        assert_eq!(s.poll(t0 + secs(6), &ready, &no_video), Step::Advance(4));
        s.manual(0, false, t0 + ms(6100));
        assert!(s.is_running());
        assert_eq!(s.next_due(), Some(t0 + ms(10100)));
    }

    #[test]
    fn an_animation_plays_through_once_up_to_a_cap() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        assert_eq!(s.dwell(Some(secs(1))), secs(4));
        assert_eq!(s.dwell(Some(secs(6))), secs(6));
        assert_eq!(s.dwell(Some(secs(45))), ANIMATION_CAP);
        assert_eq!(s.dwell(None), secs(4));
        // The first photo is an animation of 9 s.
        s.start(0, 3, Some(secs(9)), false, t0);
        assert_eq!(s.next_due(), Some(t0 + secs(9)));
        // The next one is an animation of 7 s: it stays 7 s from when it starts to appear.
        let anim = |_: usize| Readiness::Ready {
            animation: Some(secs(7)),
        };
        assert_eq!(s.poll(t0 + secs(9), &anim, &no_video), Step::Advance(1));
        assert_eq!(s.poll(t0 + secs(10), &anim, &no_video), Step::Settled);
        assert_eq!(s.next_due(), Some(t0 + secs(16)));
    }

    #[test]
    fn a_new_interval_counts_from_now() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(false, true), 1);
        s.start(0, 5, None, false, t0);
        s.set_interval(secs(10), t0 + secs(2));
        assert_eq!(s.next_due(), Some(t0 + secs(12)));
        assert_eq!(s.settings().interval, secs(10));
        s.set_interval(secs(2), t0 + secs(3));
        assert_eq!(s.next_due(), Some(t0 + secs(5)));
    }

    #[test]
    fn a_list_that_shrinks_deals_a_new_round() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(true, false), 9);
        s.start(0, 6, None, false, t0);
        s.resize(3, 1);
        assert_eq!((s.len(), s.current()), (3, 1));
        let (seen, _) = advance_all(&mut s, 2, t0);
        assert_eq!(
            seen.iter().copied().collect::<HashSet<_>>(),
            HashSet::from([0, 2])
        );
    }

    #[test]
    fn stopping_forgets_everything_time_related() {
        let t0 = Instant::now();
        let mut s = Slideshow::new(settings(true, true), 1);
        s.start(0, 5, None, false, t0);
        s.stop();
        assert_eq!(s.phase(), Phase::Stopped);
        assert_eq!(s.next_due(), None);
        assert_eq!(s.upcoming(&no_video), None);
        assert_eq!(s.poll(t0 + secs(60), &ready, &no_video), Step::Idle);
        // A hand move on a stopped show does not start it.
        s.manual(2, false, t0);
        assert_eq!(s.phase(), Phase::Stopped);
    }
}
