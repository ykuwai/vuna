//! The index that finds, for a perceptual hash, the other hashes within a Hamming radius,
//! without comparing every pair.
//!
//! A BK-tree does not help here: the hashes are 99 bits and a radius of 14 is only about 3
//! standard deviations from the typical distance of two unrelated pictures (49.5 plus or minus
//! 5), so the triangle inequality rules out almost nothing. What does work is multi-index
//! hashing. Cut the hash into `m` chunks. Two hashes at distance
//! at most `r` have a chunk that differs in at most `r / m` bits (the differences cannot all
//! hide in more than `m` chunks), so a query only has to look up, in each chunk's table, the
//! buckets of the chunk's value and of every value that is at most `r / m` bits away, and then
//! measure the whole distance for what it finds. The search is exact: it finds precisely what a
//! full comparison finds.
//!
//! How well that pays depends on the radius: the lookups multiply with `r / m` and the buckets
//! fill up as the chunks get short. [`NearIndex::build`] estimates the cost for every `m` and
//! for plain comparison with everything (which is the cheapest of all for a small collection or
//! a wide radius: comparing two hashes is two XORs and two population counts) and takes the
//! cheapest, so the search is never slower than the plain one by more than the estimate's error.

use std::collections::HashMap;

/// How many bits of the hash are used (the hash has 99 bits, 3 are left out of the keys; they
/// still count in the distance).
const KEY_BITS: usize = 96;
/// Cost of one bucket lookup, in units of one hash comparison.
const PROBE_COST: f64 = 25.0;
/// Real hashes cluster, so buckets hold more than random ones would.
const CROWDING: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strategy {
    /// Compare the query with every hash.
    Linear,
    /// Multi-index hashing with this many chunks.
    Chunks(usize),
}

pub(crate) struct NearIndex {
    hashes: Vec<[u64; 2]>,
    radius: u32,
    strategy: Strategy,
    /// Per chunk: first bit, width, and value to the items that have it.
    tables: Vec<Table>,
    /// Per chunk width: every nonzero mask of at most `radius / m` bits.
    masks: HashMap<usize, Vec<u32>>,
    /// Which query last looked at each item, to look at an item once per query.
    stamp: Vec<u32>,
    now: u32,
}

struct Table {
    from: usize,
    width: usize,
    buckets: HashMap<u32, Vec<u32>>,
}

fn distance(a: &[u64; 2], b: &[u64; 2]) -> u32 {
    (a[0] ^ b[0]).count_ones() + (a[1] ^ b[1]).count_ones()
}

fn as_u128(h: &[u64; 2]) -> u128 {
    u128::from(h[0]) | (u128::from(h[1]) << 64)
}

/// `n` choose `k`, as a float (n is small).
fn choose(n: usize, k: usize) -> f64 {
    (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
}

/// Whether `m` chunks fit a key and need fewer than 100 000 lookups per chunk at `radius`.
fn chunks_workable(m: usize, radius: u32) -> bool {
    if m == 0 || m > KEY_BITS {
        return false;
    }
    let width = KEY_BITS / m;
    let flips = (radius as usize / m).min(width);
    width <= 32 && (0..=flips).map(|k| choose(width, k)).sum::<f64>() < 100_000.0
}

/// The estimated cost, in comparisons per query, of `m` chunks for `n` hashes at `radius`.
fn chunk_cost(m: usize, n: usize, radius: u32) -> f64 {
    let width = KEY_BITS / m;
    let flips = (radius as usize / m).min(width);
    let probes: f64 = (0..=flips).map(|k| choose(width, k)).sum::<f64>() * m as f64;
    let per_bucket = n as f64 / (1u64 << width.min(40)) as f64 * CROWDING;
    probes * PROBE_COST + probes * per_bucket
}

impl NearIndex {
    /// Indexes `hashes` for searches at `radius`.
    pub(crate) fn build(hashes: Vec<[u64; 2]>, radius: u32) -> Self {
        let n = hashes.len();
        let mut best = (Strategy::Linear, n as f64);
        for m in 2..=24usize {
            // A chunk must have something to say.
            if KEY_BITS / m < 4 || !chunks_workable(m, radius) {
                continue;
            }
            let cost = chunk_cost(m, n, radius);
            if cost < best.1 {
                best = (Strategy::Chunks(m), cost);
            }
        }
        Self::with_strategy(hashes, radius, best.0)
    }

    pub(crate) fn with_strategy(hashes: Vec<[u64; 2]>, radius: u32, strategy: Strategy) -> Self {
        let n = hashes.len();
        // Chunks that do not fit a key, or that would need an absurd number of lookups, are
        // searched by comparing with everything instead.
        let strategy = match strategy {
            Strategy::Chunks(m) if !chunks_workable(m, radius) => Strategy::Linear,
            other => other,
        };
        let mut index = NearIndex {
            hashes,
            radius,
            strategy,
            tables: Vec::new(),
            masks: HashMap::new(),
            stamp: vec![0; n],
            now: 0,
        };
        if let Strategy::Chunks(m) = strategy {
            let width = KEY_BITS / m;
            for c in 0..m {
                index.tables.push(Table {
                    from: c * width,
                    width,
                    buckets: HashMap::new(),
                });
            }
            let flips = (radius as usize / m).min(width);
            index.masks.insert(width, flip_masks(width, flips));
            for (i, h) in index.hashes.iter().enumerate() {
                let v = as_u128(h);
                for t in &mut index.tables {
                    t.buckets
                        .entry(key(v, t.from, t.width))
                        .or_default()
                        .push(i as u32);
                }
            }
        }
        index
    }

    pub(crate) fn strategy(&self) -> Strategy {
        self.strategy
    }

    /// Appends to `out` every hash (its position in the list the index was built from, and its
    /// distance) within the radius of `query`, itself included if it is in the list. Returns how
    /// many comparisons it took, and the number of bucket lookups.
    pub(crate) fn within(&mut self, query: &[u64; 2], out: &mut Vec<(usize, u32)>) -> Cost {
        let mut cost = Cost::default();
        match self.strategy {
            Strategy::Linear => {
                for (i, h) in self.hashes.iter().enumerate() {
                    let d = distance(h, query);
                    if d <= self.radius {
                        out.push((i, d));
                    }
                }
                cost.compared = self.hashes.len();
            }
            Strategy::Chunks(_) => {
                self.now += 1;
                let v = as_u128(query);
                for t in &self.tables {
                    let own = key(v, t.from, t.width);
                    let masks = &self.masks[&t.width];
                    for mask in std::iter::once(&0).chain(masks) {
                        cost.lookups += 1;
                        let Some(bucket) = t.buckets.get(&(own ^ mask)) else {
                            continue;
                        };
                        for &i in bucket {
                            let i = i as usize;
                            if self.stamp[i] == self.now {
                                continue;
                            }
                            self.stamp[i] = self.now;
                            cost.compared += 1;
                            let d = distance(&self.hashes[i], query);
                            if d <= self.radius {
                                out.push((i, d));
                            }
                        }
                    }
                }
            }
        }
        cost
    }
}

/// What a search did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cost {
    pub(crate) compared: usize,
    pub(crate) lookups: usize,
}

fn key(v: u128, from: usize, width: usize) -> u32 {
    ((v >> from) & ((1u128 << width) - 1)) as u32
}

/// Every mask over `width` bits with one to `max` bits set.
fn flip_masks(width: usize, max: usize) -> Vec<u32> {
    let mut out = Vec::new();
    fn go(width: usize, from: usize, left: usize, current: u32, out: &mut Vec<u32>) {
        if left == 0 {
            return;
        }
        for bit in from..width {
            let m = current | (1 << bit);
            out.push(m);
            go(width, bit + 1, left - 1, m, out);
        }
    }
    go(width, 0, max, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// splitmix64: the same numbers everywhere.
    fn next(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn random_hash(state: &mut u64) -> [u64; 2] {
        [next(state), next(state) & ((1 << 35) - 1)]
    }

    /// `h` with `flips` different bits turned over.
    fn flipped(h: &[u64; 2], flips: usize, state: &mut u64) -> [u64; 2] {
        let mut bits: Vec<usize> = Vec::new();
        while bits.len() < flips {
            let b = (next(state) % 99) as usize;
            if !bits.contains(&b) {
                bits.push(b);
            }
        }
        let mut out = *h;
        for b in bits {
            out[b / 64] ^= 1 << (b % 64);
        }
        out
    }

    fn brute(all: &[[u64; 2]], q: &[u64; 2], radius: u32) -> Vec<(usize, u32)> {
        let mut v: Vec<_> = all
            .iter()
            .enumerate()
            .map(|(i, h)| (i, distance(h, q)))
            .filter(|(_, d)| *d <= radius)
            .collect();
        v.sort();
        v
    }

    /// Random hashes, plus a near copy (1 to 25 bits off) of every fifth.
    fn collection(n: usize, seed: u64) -> Vec<[u64; 2]> {
        let mut state = seed;
        let mut all: Vec<[u64; 2]> = (0..n).map(|_| random_hash(&mut state)).collect();
        for i in (0..n).step_by(5) {
            let flips = 1 + (next(&mut state) % 25) as usize;
            all.push(flipped(&all[i], flips, &mut state));
        }
        all
    }

    #[test]
    fn every_strategy_finds_exactly_what_a_full_comparison_finds() {
        let all = collection(800, 7);
        for radius in [0u32, 1, 6, 14, 24, 40, 99] {
            for strategy in [
                Strategy::Linear,
                Strategy::Chunks(2),
                Strategy::Chunks(4),
                Strategy::Chunks(8),
                Strategy::Chunks(12),
                Strategy::Chunks(16),
            ] {
                let mut index = NearIndex::with_strategy(all.clone(), radius, strategy);
                for q in (0..all.len()).step_by(11) {
                    let mut got = Vec::new();
                    index.within(&all[q], &mut got);
                    got.sort();
                    assert_eq!(got, brute(&all, &all[q], radius), "{strategy:?} r={radius}");
                }
            }
        }
    }

    #[test]
    fn a_query_outside_the_list_and_repeated_queries_are_exact() {
        let all = collection(500, 3);
        let mut state = 99;
        let mut index = NearIndex::with_strategy(all.clone(), 14, Strategy::Chunks(8));
        for _ in 0..30 {
            let q = flipped(&all[(next(&mut state) % 500) as usize], 9, &mut state);
            let mut got = Vec::new();
            index.within(&q, &mut got);
            got.sort();
            assert_eq!(got, brute(&all, &q, 14));
        }
    }

    #[test]
    fn identical_hashes_are_all_found() {
        let mut state = 5;
        let one = random_hash(&mut state);
        let mut index = NearIndex::with_strategy(vec![one; 40], 6, Strategy::Chunks(8));
        let mut got = Vec::new();
        index.within(&one, &mut got);
        assert_eq!(got.len(), 40);
    }

    #[test]
    fn the_chosen_strategy_is_linear_for_small_or_wide_and_chunked_for_big_and_narrow() {
        let few: Vec<[u64; 2]> = vec![[0, 0]; 50];
        assert_eq!(NearIndex::build(few, 14).strategy(), Strategy::Linear);
        let many: Vec<[u64; 2]> = vec![[0, 0]; 50_000];
        let strict = NearIndex::build(many.clone(), 6).strategy();
        let normal = NearIndex::build(many.clone(), 14).strategy();
        assert!(matches!(strict, Strategy::Chunks(_)), "{strict:?}");
        assert!(matches!(normal, Strategy::Chunks(_)), "{normal:?}");
        // A radius that wide leaves the chunks no pruning power: comparing all is cheaper.
        assert_eq!(NearIndex::build(many, 40).strategy(), Strategy::Linear);
    }

    /// Wall time of a whole scan's worth of searches (every hash looked up once, as the grouping
    /// does at worst) among 50 000 hashes, per radius. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "timing only"]
    fn the_time_of_all_the_searches_of_a_large_library() {
        let all = collection(50_000, 5);
        for radius in [6u32, 14, 24] {
            let started = std::time::Instant::now();
            let mut index = NearIndex::build(all.clone(), radius);
            let built = started.elapsed();
            let mut found = 0usize;
            let mut compared = 0usize;
            let mut got = Vec::new();
            for h in &all {
                got.clear();
                compared += index.within(h, &mut got).compared;
                found += got.len();
            }
            println!(
                "radius {radius}: {:?}, build {built:?}, all {} searches {:?} ({} comparisons each, {found} hits)",
                index.strategy(),
                all.len(),
                started.elapsed() - built,
                compared / all.len()
            );
        }
    }

    /// The evidence for the index: comparisons per query among 20 000 hashes, against the 20 000
    /// a full scan takes.
    #[test]
    fn a_search_compares_a_small_part_of_the_hashes() {
        let n = 20_000;
        let all = collection(n, 11);
        for radius in [6u32, 14] {
            let mut index = NearIndex::build(all.clone(), radius);
            assert!(matches!(index.strategy(), Strategy::Chunks(_)));
            let (mut compared, mut lookups) = (0usize, 0usize);
            let queries = 300;
            for q in 0..queries {
                let mut got = Vec::new();
                let c = index.within(&all[q * 61 % all.len()], &mut got);
                compared += c.compared;
                lookups += c.lookups;
                assert!(!got.is_empty(), "the hash itself is within the radius");
            }
            let (compared, lookups) = (compared / queries, lookups / queries);
            println!(
                "radius {radius}: {:?}, {compared} comparisons and {lookups} lookups per query among {} hashes",
                index.strategy(),
                all.len()
            );
            assert!(
                compared < all.len() / 10,
                "{compared} comparisons per query among {} hashes",
                all.len()
            );
        }
    }
}
