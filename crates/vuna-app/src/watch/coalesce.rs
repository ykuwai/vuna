//! Turning a stream of events into a few batches, and telling when a file has stopped growing.
//!
//! Both are pure state machines: the caller passes the time in, so they are tested without
//! sleeping, and nothing here ever wakes anything up (the caller sleeps until `deadline`).

use super::filter::Hint;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Collects the paths events were seen for, and hands them over once things have been quiet for
/// `quiet` (a trailing debounce), or `max_wait` after the first one if they never are quiet
/// (a long copy would otherwise starve everyone waiting for it).
#[derive(Debug)]
pub struct Debouncer {
    quiet: Duration,
    max_wait: Duration,
    pending: HashMap<PathBuf, Hint>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Debouncer {
    pub fn new(quiet: Duration, max_wait: Duration) -> Self {
        Debouncer {
            quiet,
            max_wait,
            pending: HashMap::new(),
            first: None,
            last: None,
        }
    }

    pub fn push(&mut self, path: PathBuf, hint: Hint, now: Instant) {
        // Finished wins: a file that was closed after being created is complete.
        let slot = self.pending.entry(path).or_insert(hint);
        if hint == Hint::Finished {
            *slot = Hint::Finished;
        }
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// When the paths are due, or `None` with nothing pending (the caller then sleeps until an
    /// event comes, with no timer at all).
    pub fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        Some((last + self.quiet).min(first + self.max_wait))
    }

    /// Everything pending, if the deadline has come.
    pub fn take(&mut self, now: Instant) -> Vec<(PathBuf, Hint)> {
        match self.deadline() {
            Some(d) if now >= d => {
                self.first = None;
                self.last = None;
                self.pending.drain().collect()
            }
            _ => Vec::new(),
        }
    }
}

/// How long a file's size must stay the same before it counts as complete.
pub const STABLE_FOR: Duration = Duration::from_secs(1);
/// Looks at a growing file this many times at most before taking it as it is.
pub const MAX_PROBES: u32 = 6;

#[derive(Debug, PartialEq, Eq)]
pub enum Growth {
    /// Complete: list it.
    Ready,
    /// Look again at this time.
    Wait(Instant),
    /// Gone, or still empty after every look: not for the list.
    Drop,
}

#[derive(Debug)]
struct Probe {
    size: u64,
    since: Instant,
    looks: u32,
}

/// The files that appeared under a media name but may still be being written (a copy in
/// progress, or a download that writes under its final name).
#[derive(Debug, Default)]
pub struct Growing {
    files: HashMap<PathBuf, Probe>,
}

impl Growing {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The next time any file needs looking at.
    pub fn deadline(&self) -> Option<Instant> {
        self.files.values().map(|p| p.since + STABLE_FOR).min()
    }

    /// Files that are due to be looked at.
    pub fn due(&self, now: Instant) -> Vec<PathBuf> {
        self.files
            .iter()
            .filter(|(_, p)| now >= p.since + STABLE_FOR)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// One look at `path`: its size now (`None` when it is gone). A file is complete when it
    /// has had the same non-zero size for [`STABLE_FOR`]; an empty one (a browser's placeholder
    /// under the final name) is never listed; one that keeps growing is listed after
    /// [`MAX_PROBES`] looks, since a copy that long is surely a real file.
    pub fn observe(&mut self, path: &PathBuf, size: Option<u64>, now: Instant) -> Growth {
        let Some(size) = size else {
            self.files.remove(path);
            return Growth::Drop;
        };
        let probe = self.files.entry(path.clone()).or_insert(Probe {
            size,
            since: now,
            looks: 0,
        });
        probe.looks += 1;
        if size != probe.size {
            probe.size = size;
            probe.since = now;
        } else if size > 0 && now >= probe.since + STABLE_FOR {
            self.files.remove(path);
            return Growth::Ready;
        }
        if probe.looks >= MAX_PROBES {
            let ready = size > 0;
            self.files.remove(path);
            return if ready { Growth::Ready } else { Growth::Drop };
        }
        Growth::Wait(probe.since + STABLE_FOR)
    }

    /// Stops watching a file that was settled another way (it was closed, renamed or removed).
    pub fn forget(&mut self, path: &PathBuf) {
        self.files.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_millis(500);
    const MAX: Duration = Duration::from_secs(2);

    fn ms(base: Instant, n: u64) -> Instant {
        base + Duration::from_millis(n)
    }

    #[test]
    fn nothing_pending_means_no_deadline() {
        let d = Debouncer::new(QUIET, MAX);
        assert_eq!(d.deadline(), None);
    }

    #[test]
    fn paths_come_out_once_after_the_quiet_time() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(QUIET, MAX);
        d.push("a".into(), Hint::Touched, t0);
        d.push("b".into(), Hint::Touched, ms(t0, 100));
        assert_eq!(d.deadline(), Some(ms(t0, 600)));
        assert!(d.take(ms(t0, 599)).is_empty());
        let mut got = d.take(ms(t0, 600));
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got.len(), 2);
        assert_eq!(d.deadline(), None);
        assert!(d.take(ms(t0, 5000)).is_empty());
    }

    #[test]
    fn every_event_pushes_the_deadline_back_but_never_past_the_longest_wait() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(QUIET, MAX);
        for i in 0..30u64 {
            d.push(format!("f{i}").into(), Hint::Touched, ms(t0, i * 100));
        }
        // Events kept coming every 100 ms for 2.9 s: the batch is due 2 s after the first.
        assert_eq!(d.deadline(), Some(ms(t0, 2000)));
        assert_eq!(d.take(ms(t0, 2000)).len(), 30);
    }

    #[test]
    fn a_burst_of_one_path_is_one_entry_and_finished_wins() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(QUIET, MAX);
        d.push("a".into(), Hint::Touched, t0);
        d.push("a".into(), Hint::Finished, ms(t0, 10));
        d.push("a".into(), Hint::Touched, ms(t0, 20));
        assert_eq!(d.take(ms(t0, 600)), vec![("a".into(), Hint::Finished)]);
    }

    #[test]
    fn five_hundred_files_in_a_burst_make_one_batch() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(QUIET, MAX);
        let mut batches = 0;
        for i in 0..500u64 {
            // 500 files over 1.5 s, a batch asked for at every step.
            let now = ms(t0, i * 3);
            d.push(format!("f{i}").into(), Hint::Finished, now);
            if !d.take(now).is_empty() {
                batches += 1;
            }
        }
        if !d.take(ms(t0, 1500 + 600)).is_empty() {
            batches += 1;
        }
        assert_eq!(batches, 1);
    }

    #[test]
    fn a_file_is_complete_after_one_second_at_the_same_size() {
        let t0 = Instant::now();
        let mut g = Growing::default();
        let p: PathBuf = "a.mp4".into();
        assert_eq!(g.observe(&p, Some(10), t0), Growth::Wait(ms(t0, 1000)));
        assert!(g.due(ms(t0, 999)).is_empty());
        assert_eq!(g.due(ms(t0, 1000)), vec![p.clone()]);
        assert_eq!(g.observe(&p, Some(10), ms(t0, 1000)), Growth::Ready);
        assert!(g.is_empty());
    }

    #[test]
    fn a_growing_file_starts_its_second_again() {
        let t0 = Instant::now();
        let mut g = Growing::default();
        let p: PathBuf = "a.mp4".into();
        g.observe(&p, Some(10), t0);
        assert_eq!(
            g.observe(&p, Some(20), ms(t0, 1000)),
            Growth::Wait(ms(t0, 2000))
        );
        assert_eq!(g.observe(&p, Some(20), ms(t0, 2000)), Growth::Ready);
    }

    #[test]
    fn an_empty_placeholder_is_never_listed_and_a_gone_file_is_dropped() {
        let t0 = Instant::now();
        let mut g = Growing::default();
        let p: PathBuf = "a.mp4".into();
        let mut verdict = g.observe(&p, Some(0), t0);
        let mut n = 0;
        while let Growth::Wait(at) = verdict {
            verdict = g.observe(&p, Some(0), at);
            n += 1;
            assert!(n < 20, "must end");
        }
        assert_eq!(verdict, Growth::Drop);
        let q: PathBuf = "b.mp4".into();
        g.observe(&q, Some(5), t0);
        assert_eq!(g.observe(&q, None, ms(t0, 10)), Growth::Drop);
        assert!(g.is_empty());
    }

    #[test]
    fn a_file_that_never_stops_growing_is_listed_after_a_few_looks() {
        let t0 = Instant::now();
        let mut g = Growing::default();
        let p: PathBuf = "big.mkv".into();
        let mut now = t0;
        let mut size = 1u64;
        let mut looks = 0;
        loop {
            looks += 1;
            size += 100;
            match g.observe(&p, Some(size), now) {
                Growth::Wait(at) => now = at,
                Growth::Ready => break,
                Growth::Drop => panic!("a non-empty file is not dropped"),
            }
        }
        assert_eq!(looks, MAX_PROBES);
    }
}
