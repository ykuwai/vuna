//! Single producer, single consumer rings for the audio callback. Fixed capacity allocated up
//! front; pushing never blocks, never allocates and takes no lock (only atomic loads and stores),
//! so the producer half is safe in a real-time callback. What does not fit is refused and the
//! caller counts it.
//!
//! Items are stored as atomic words, so no `unsafe` is needed: a sample is an `f32`'s bits in an
//! `AtomicU32`, a [`Marker`] is four `AtomicU64`s. The indices only grow (`u64`, never wraps in
//! practice); the slot is the index modulo the power of two capacity.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

struct Indices {
    /// Next index the producer writes. Written by the producer only.
    head: AtomicU64,
    /// Next index the consumer reads. Written by the consumer only.
    tail: AtomicU64,
}

impl Indices {
    fn new() -> Indices {
        Indices {
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
        }
    }
}

fn capacity_for(min: usize) -> usize {
    min.max(2).next_power_of_two()
}

struct SampleInner {
    idx: Indices,
    slots: Box<[AtomicU32]>,
}

/// Creates a ring of at least `min_capacity` samples.
pub fn sample_ring(min_capacity: usize) -> (SampleProducer, SampleConsumer) {
    let cap = capacity_for(min_capacity);
    let inner = Arc::new(SampleInner {
        idx: Indices::new(),
        slots: (0..cap).map(|_| AtomicU32::new(0)).collect(),
    });
    (
        SampleProducer {
            inner: inner.clone(),
        },
        SampleConsumer { inner },
    )
}

/// The writing half. Not `Clone`: one producer.
pub struct SampleProducer {
    inner: Arc<SampleInner>,
}

impl SampleProducer {
    /// Free slots now.
    pub fn free(&self) -> usize {
        let head = self.inner.idx.head.load(Ordering::Relaxed);
        let tail = self.inner.idx.tail.load(Ordering::Acquire);
        self.inner.slots.len() - (head - tail) as usize
    }

    /// Writes up to `n` samples, sample `i` being `f(i)`, and returns how many were written
    /// (fewer when the ring is nearly full). The consumer sees them all at once.
    pub fn push_with(&mut self, n: usize, mut f: impl FnMut(usize) -> f32) -> usize {
        let count = n.min(self.free());
        let mask = self.inner.slots.len() as u64 - 1;
        let head = self.inner.idx.head.load(Ordering::Relaxed);
        for i in 0..count {
            let slot = ((head + i as u64) & mask) as usize;
            self.inner.slots[slot].store(f(i).to_bits(), Ordering::Relaxed);
        }
        self.inner
            .idx
            .head
            .store(head + count as u64, Ordering::Release);
        count
    }
}

/// The reading half.
pub struct SampleConsumer {
    inner: Arc<SampleInner>,
}

impl SampleConsumer {
    /// Samples waiting.
    pub fn available(&self) -> usize {
        let head = self.inner.idx.head.load(Ordering::Acquire);
        let tail = self.inner.idx.tail.load(Ordering::Relaxed);
        (head - tail) as usize
    }

    /// Appends up to `n` waiting samples to `out` and returns how many.
    pub fn pop_into(&mut self, n: usize, out: &mut Vec<f32>) -> usize {
        let count = n.min(self.available());
        let mask = self.inner.slots.len() as u64 - 1;
        let tail = self.inner.idx.tail.load(Ordering::Relaxed);
        out.reserve(count);
        for i in 0..count {
            let slot = ((tail + i as u64) & mask) as usize;
            out.push(f32::from_bits(
                self.inner.slots[slot].load(Ordering::Relaxed),
            ));
        }
        self.inner
            .idx
            .tail
            .store(tail + count as u64, Ordering::Release);
        count
    }
}

/// What the callback says about one block it delivered. The samples of the block follow the
/// marker's `lost_before` missing frames, which the writer fills with silence so that the
/// file's sample count stays equal to the time that passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    /// Index of the block's first pushed frame, counting every frame the device delivered.
    pub frame: u64,
    /// When that frame was captured: nanoseconds after the session's epoch (may be negative).
    pub capture_ns: i64,
    /// Frames of this block in the sample ring.
    pub pushed: u32,
    /// Frames lost just before this block (ring full).
    pub lost_before: u32,
    /// The input latency the device reported for this block.
    pub latency_ns: u64,
    /// The device reported no latency and `latency_ns` is one buffer, a guess.
    pub latency_estimated: bool,
}

impl Marker {
    fn to_words(self) -> [u64; 4] {
        [
            self.frame,
            self.capture_ns as u64,
            u64::from(self.pushed) | (u64::from(self.lost_before) << 32),
            (self.latency_ns & !(1 << 63)) | (u64::from(self.latency_estimated) << 63),
        ]
    }

    fn from_words(w: [u64; 4]) -> Marker {
        Marker {
            frame: w[0],
            capture_ns: w[1] as i64,
            pushed: w[2] as u32,
            lost_before: (w[2] >> 32) as u32,
            latency_ns: w[3] & !(1 << 63),
            latency_estimated: w[3] >> 63 == 1,
        }
    }
}

struct MarkerInner {
    idx: Indices,
    slots: Box<[[AtomicU64; 4]]>,
}

/// Creates a ring of at least `min_capacity` markers.
pub fn marker_ring(min_capacity: usize) -> (MarkerProducer, MarkerConsumer) {
    let cap = capacity_for(min_capacity);
    let inner = Arc::new(MarkerInner {
        idx: Indices::new(),
        slots: (0..cap)
            .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
            .collect(),
    });
    (
        MarkerProducer {
            inner: inner.clone(),
        },
        MarkerConsumer { inner },
    )
}

pub struct MarkerProducer {
    inner: Arc<MarkerInner>,
}

impl MarkerProducer {
    pub fn has_space(&self) -> bool {
        let head = self.inner.idx.head.load(Ordering::Relaxed);
        let tail = self.inner.idx.tail.load(Ordering::Acquire);
        ((head - tail) as usize) < self.inner.slots.len()
    }

    /// Pushes a marker; false when full.
    pub fn push(&mut self, m: Marker) -> bool {
        if !self.has_space() {
            return false;
        }
        let head = self.inner.idx.head.load(Ordering::Relaxed);
        let slot = &self.inner.slots[(head & (self.inner.slots.len() as u64 - 1)) as usize];
        for (a, w) in slot.iter().zip(m.to_words()) {
            a.store(w, Ordering::Relaxed);
        }
        self.inner.idx.head.store(head + 1, Ordering::Release);
        true
    }
}

pub struct MarkerConsumer {
    inner: Arc<MarkerInner>,
}

impl MarkerConsumer {
    pub fn pop(&mut self) -> Option<Marker> {
        let head = self.inner.idx.head.load(Ordering::Acquire);
        let tail = self.inner.idx.tail.load(Ordering::Relaxed);
        if head == tail {
            return None;
        }
        let slot = &self.inner.slots[(tail & (self.inner.slots.len() as u64 - 1)) as usize];
        let words = std::array::from_fn(|i| slot[i].load(Ordering::Relaxed));
        self.inner.idx.tail.store(tail + 1, Ordering::Release);
        Some(Marker::from_words(words))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_wrap_around_and_overflow_is_refused() {
        let (mut p, mut c) = sample_ring(5);
        assert_eq!(p.free(), 8);
        assert_eq!(p.push_with(6, |i| i as f32), 6);
        let mut out = Vec::new();
        assert_eq!(c.pop_into(4, &mut out), 4);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
        // 2 waiting, 6 free: 10 asked, 6 fit.
        assert_eq!(p.push_with(10, |i| 100.0 + i as f32), 6);
        assert_eq!(p.free(), 0);
        assert_eq!(p.push_with(1, |_| 9.0), 0);
        out.clear();
        assert_eq!(c.pop_into(100, &mut out), 8);
        assert_eq!(out, [4.0, 5.0, 100.0, 101.0, 102.0, 103.0, 104.0, 105.0]);
        assert_eq!(c.available(), 0);
    }

    #[test]
    fn markers_round_trip_every_field() {
        let (mut p, mut c) = marker_ring(2);
        let m = Marker {
            frame: 123_456_789_012,
            capture_ns: -42_000,
            pushed: 512,
            lost_before: 7,
            latency_ns: 12_345_678,
            latency_estimated: true,
        };
        assert!(p.push(m));
        assert!(p.push(Marker {
            latency_estimated: false,
            ..m
        }));
        assert!(!p.push(m), "full");
        assert_eq!(c.pop(), Some(m));
        assert!(!c.pop().unwrap().latency_estimated);
        assert_eq!(c.pop(), None);
    }

    #[test]
    fn a_producer_thread_and_a_consumer_thread_agree() {
        let (mut p, mut c) = sample_ring(64);
        let n = 200_000usize;
        let t = std::thread::spawn(move || {
            let mut next = 0usize;
            while next < n {
                let k = p.push_with((n - next).min(37), |i| (next + i) as f32);
                next += k;
                if k == 0 {
                    std::thread::yield_now();
                }
            }
        });
        let mut got = Vec::with_capacity(n);
        while got.len() < n {
            if c.pop_into(50, &mut got) == 0 {
                std::thread::yield_now();
            }
        }
        t.join().unwrap();
        assert!(got.iter().enumerate().all(|(i, v)| *v == i as f32));
    }
}
