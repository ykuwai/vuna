//! The list of decoding jobs the viewer's threads work from. A window says which jobs it wants
//! now; whatever it asked for before and no longer wants is dropped from the queue, and what is
//! running for it is cancelled (the decoder stops at its next stage). The newest request is
//! served first.

use std::hash::Hash;
use vuna_image::CancelToken;

/// Which threads serve a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// Small and quick: the camera's thumbnail and the picture's size.
    Quick,
    /// A decode of the picture itself.
    Main,
}

pub struct Job<K, P> {
    pub key: K,
    pub payload: P,
    pub lane: Lane,
    pub cancel: CancelToken,
}

struct Queued<K, P> {
    owner: u64,
    job: Job<K, P>,
}

struct Running<K> {
    owner: u64,
    key: K,
    cancel: CancelToken,
}

pub struct Board<K, P> {
    queue: Vec<Queued<K, P>>,
    running: Vec<Running<K>>,
}

impl<K, P> Default for Board<K, P> {
    fn default() -> Self {
        Board {
            queue: Vec::new(),
            running: Vec::new(),
        }
    }
}

impl<K: Hash + Eq + Clone, P> Board<K, P> {
    /// `owner` wants exactly `wanted` now, most urgent first. Its earlier jobs that are not in
    /// the list leave the queue, or are cancelled when running; those already running and still
    /// wanted are left alone. Returns how many jobs it cancelled or dropped.
    pub fn submit(&mut self, owner: u64, wanted: Vec<Job<K, P>>) -> usize {
        let mut dropped = 0;
        let before = self.queue.len();
        self.queue.retain(|q| q.owner != owner);
        dropped += before - self.queue.len();
        for r in self.running.iter().filter(|r| r.owner == owner) {
            if !wanted.iter().any(|j| j.key == r.key) {
                r.cancel.cancel();
                dropped += 1;
            }
        }
        // The newest request goes in front of what other windows asked for.
        let mut fresh: Vec<Queued<K, P>> = wanted
            .into_iter()
            .filter(|j| {
                !self
                    .running
                    .iter()
                    .any(|r| r.owner == owner && r.key == j.key)
            })
            .map(|job| Queued { owner, job })
            .collect();
        fresh.append(&mut self.queue);
        self.queue = fresh;
        dropped
    }

    /// The most urgent queued job of one of `lanes`, now running.
    pub fn next(&mut self, lanes: &[Lane]) -> Option<(u64, Job<K, P>)> {
        let at = self
            .queue
            .iter()
            .position(|q| lanes.contains(&q.job.lane))?;
        let q = self.queue.remove(at);
        self.running.push(Running {
            owner: q.owner,
            key: q.job.key.clone(),
            cancel: q.job.cancel.clone(),
        });
        Some((q.owner, q.job))
    }

    /// The job is over (done, failed or cancelled).
    pub fn finish(&mut self, owner: u64, key: &K) {
        if let Some(i) = self
            .running
            .iter()
            .position(|r| r.owner == owner && r.key == *key)
        {
            self.running.remove(i);
        }
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn running(&self) -> usize {
        self.running.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: u32, lane: Lane) -> Job<u32, ()> {
        Job {
            key,
            payload: (),
            lane,
            cancel: CancelToken::new(),
        }
    }

    fn keys(b: &Board<u32, ()>) -> Vec<u32> {
        b.queue.iter().map(|q| q.job.key).collect()
    }

    #[test]
    fn jobs_run_in_the_order_asked() {
        let mut b = Board::default();
        b.submit(1, vec![job(10, Lane::Main), job(11, Lane::Main)]);
        assert_eq!(b.next(&[Lane::Main]).map(|(_, j)| j.key), Some(10));
        assert_eq!(b.next(&[Lane::Main]).map(|(_, j)| j.key), Some(11));
        assert!(b.next(&[Lane::Main]).is_none());
    }

    #[test]
    fn a_new_request_replaces_what_was_waiting() {
        let mut b = Board::default();
        b.submit(
            1,
            vec![
                job(10, Lane::Main),
                job(11, Lane::Main),
                job(12, Lane::Main),
            ],
        );
        let dropped = b.submit(1, vec![job(12, Lane::Main), job(13, Lane::Main)]);
        assert_eq!(dropped, 3);
        assert_eq!(keys(&b), [12, 13]);
    }

    #[test]
    fn a_running_job_that_is_no_longer_wanted_is_cancelled() {
        let mut b = Board::default();
        b.submit(1, vec![job(10, Lane::Main)]);
        let (_, running) = b.next(&[Lane::Main]).expect("job");
        assert!(!running.cancel.is_cancelled());
        // The user went on: 10 is not wanted any more.
        b.submit(1, vec![job(11, Lane::Main)]);
        assert!(running.cancel.is_cancelled());
        assert_eq!(keys(&b), [11]);
    }

    #[test]
    fn a_running_job_that_is_still_wanted_is_left_running_and_not_queued_twice() {
        let mut b = Board::default();
        b.submit(1, vec![job(10, Lane::Main), job(11, Lane::Main)]);
        let (_, running) = b.next(&[Lane::Main]).expect("job");
        b.submit(1, vec![job(11, Lane::Main), job(10, Lane::Main)]);
        assert!(!running.cancel.is_cancelled());
        assert_eq!(keys(&b), [11]);
        assert_eq!(b.running(), 1);
        b.finish(1, &10);
        assert_eq!(b.running(), 0);
    }

    #[test]
    fn an_empty_request_drops_everything_of_that_owner_only() {
        let mut b = Board::default();
        b.submit(1, vec![job(10, Lane::Main)]);
        b.submit(2, vec![job(20, Lane::Main)]);
        let (_, running) = b.next(&[Lane::Main]).expect("job");
        assert_eq!(running.key, 20, "the newest request first");
        b.submit(2, vec![]);
        assert!(running.cancel.is_cancelled());
        assert_eq!(keys(&b), [10]);
    }

    #[test]
    fn lanes_only_take_their_own_jobs() {
        let mut b = Board::default();
        b.submit(
            1,
            vec![job(1, Lane::Main), job(2, Lane::Quick), job(3, Lane::Main)],
        );
        assert_eq!(b.next(&[Lane::Quick]).map(|(_, j)| j.key), Some(2));
        assert!(b.next(&[Lane::Quick]).is_none());
        assert_eq!(b.next(&[Lane::Main]).map(|(_, j)| j.key), Some(1));
        assert_eq!(b.queued(), 1);
    }

    #[test]
    fn finishing_an_unknown_job_is_harmless() {
        let mut b: Board<u32, ()> = Board::default();
        b.finish(1, &5);
        assert_eq!(b.running(), 0);
    }
}
