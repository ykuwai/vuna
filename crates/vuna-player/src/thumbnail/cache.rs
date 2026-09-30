//! The thumbnailer's cache of decoded frames, keyed by the requested time.

use std::collections::VecDeque;
use std::sync::Arc;

/// Number of cached request buckets (each holds one shared frame, ~230 KB at 320x180).
const CACHE_CAPACITY: usize = 64;
/// Cache granularity: requests are bucketed to 1 / `CACHE_BUCKETS_PER_SECOND` seconds.
const CACHE_BUCKETS_PER_SECOND: f64 = 2.0;

/// A decoded frame as stored in the cache.
pub(super) struct Frame {
    pub(super) actual: f64,
    pub(super) rgba: Vec<u8>,
}

/// LRU of request buckets. Buckets that land on the same keyframe share one `Frame`.
pub(super) struct Cache {
    entries: VecDeque<(i64, Arc<Frame>)>,
}

impl Cache {
    pub(super) fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(CACHE_CAPACITY),
        }
    }

    pub(super) fn bucket(time: f64) -> i64 {
        (time * CACHE_BUCKETS_PER_SECOND).round() as i64
    }

    pub(super) fn get(&mut self, bucket: i64) -> Option<Arc<Frame>> {
        let i = self.entries.iter().position(|(b, _)| *b == bucket)?;
        let entry = self.entries.remove(i)?;
        let frame = Arc::clone(&entry.1);
        self.entries.push_back(entry);
        Some(frame)
    }

    pub(super) fn insert(&mut self, bucket: i64, actual: f64, rgba: Vec<u8>) -> Arc<Frame> {
        let frame = self
            .entries
            .iter()
            .find(|(_, f)| (f.actual - actual).abs() < 1e-3)
            .map(|(_, f)| Arc::clone(f))
            .unwrap_or_else(|| Arc::new(Frame { actual, rgba }));
        self.entries.retain(|(b, _)| *b != bucket);
        if self.entries.len() >= CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((bucket, Arc::clone(&frame)));
        frame
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}
