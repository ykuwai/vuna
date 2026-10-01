//! The random order of a folder (D-094). The order is made once, when the user picks Shuffle,
//! and kept in memory for the session so the folder page, the side panel, Shift+N / Shift+P
//! and autoplay all see the same one. It is never saved: a new session shuffles anew.

use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// A small splitmix64 generator. Shuffling a list needs no cryptographic strength.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn from_system() -> Self {
        let mut bytes = [0u8; 8];
        if getrandom::fill(&mut bytes).is_err() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9E37_79B9_7F4A_7C15);
            bytes = now.to_le_bytes();
        }
        Self::new(u64::from_le_bytes(bytes))
    }

    /// A number in `0..n` (`n` above zero).
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((u128::from(z) * n as u128) >> 64) as usize
    }
}

/// The random orders made so far, by folder. An order also remembers files that are not there
/// right now, so a folder that is listed from two places (or loses a file for a moment) keeps
/// one order.
#[derive(Default)]
pub struct Shuffles {
    orders: HashMap<PathBuf, Vec<PathBuf>>,
}

impl Shuffles {
    /// The order of `files` (the folder's videos, each once) as indices into `files`. The first
    /// call for a folder shuffles it. Later calls keep the relative order; files that were not
    /// in it before go to random places.
    pub fn arrange(&mut self, dir: &Path, files: &[PathBuf], rng: &mut Rng) -> Vec<usize> {
        if files.is_empty() {
            return Vec::new();
        }
        let order = self.orders.entry(dir.to_path_buf()).or_default();
        let known: HashSet<&PathBuf> = order.iter().collect();
        let fresh: Vec<PathBuf> = files
            .iter()
            .filter(|f| !known.contains(f))
            .cloned()
            .collect();
        if order.is_empty() {
            *order = fresh;
            for i in (1..order.len()).rev() {
                order.swap(i, rng.below(i + 1));
            }
        } else {
            for f in fresh {
                let at = rng.below(order.len() + 1);
                order.insert(at, f);
            }
        }
        let place: HashMap<&PathBuf, usize> =
            files.iter().enumerate().map(|(i, f)| (f, i)).collect();
        order.iter().filter_map(|f| place.get(f).copied()).collect()
    }

    /// Forgets the order of `dir`: the next listing makes a new one.
    pub fn forget(&mut self, dir: &Path) {
        self.orders.remove(dir);
    }
}

static SHUFFLES: LazyLock<Mutex<(Shuffles, Rng)>> =
    LazyLock::new(|| Mutex::new((Shuffles::default(), Rng::from_system())));

/// See [`Shuffles::arrange`], on the orders of this session.
pub fn arrange(dir: &Path, files: &[PathBuf]) -> Vec<usize> {
    let mut guard = SHUFFLES.locked();
    let (shuffles, rng) = &mut *guard;
    shuffles.arrange(dir, files, rng)
}

/// The user picked Shuffle: the next listing of `dir` is a new random order.
pub fn reshuffle(dir: &Path) {
    SHUFFLES.locked().0.forget(dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::next_in_folder;

    fn files(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/d/{i:02}.mp4")))
            .collect()
    }

    fn ordered(s: &mut Shuffles, f: &[PathBuf], rng: &mut Rng) -> Vec<PathBuf> {
        s.arrange(Path::new("/d"), f, rng)
            .into_iter()
            .map(|i| f[i].clone())
            .collect()
    }

    fn sorted(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
        v.sort();
        v
    }

    #[test]
    fn keeps_every_file_once() {
        let f = files(30);
        let got = ordered(&mut Shuffles::default(), &f, &mut Rng::new(1));
        assert_eq!(got.len(), 30);
        assert_eq!(sorted(got.clone()), f);
        assert_ne!(got, f);
    }

    #[test]
    fn is_deterministic_for_a_seed() {
        let f = files(20);
        let a = ordered(&mut Shuffles::default(), &f, &mut Rng::new(7));
        let b = ordered(&mut Shuffles::default(), &f, &mut Rng::new(7));
        let c = ordered(&mut Shuffles::default(), &f, &mut Rng::new(8));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn stays_put_across_listings() {
        let f = files(15);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(3);
        let first = ordered(&mut s, &f, &mut rng);
        for _ in 0..5 {
            assert_eq!(ordered(&mut s, &f, &mut rng), first);
        }
    }

    #[test]
    fn new_files_go_in_without_moving_the_others() {
        let f = files(12);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(5);
        let first = ordered(&mut s, &f, &mut rng);
        let mut more = f.clone();
        more.push(PathBuf::from("/d/new1.mp4"));
        more.push(PathBuf::from("/d/new2.mp4"));
        let got = ordered(&mut s, &more, &mut rng);
        assert_eq!(got.len(), 14);
        let old: Vec<_> = got.iter().filter(|p| first.contains(p)).cloned().collect();
        assert_eq!(old, first);
        assert_eq!(ordered(&mut s, &more, &mut rng), got);
    }

    #[test]
    fn removed_files_leave_the_rest_in_order() {
        let f = files(12);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(9);
        let first = ordered(&mut s, &f, &mut rng);
        let less: Vec<PathBuf> = f.iter().filter(|p| **p != first[4]).cloned().collect();
        let got = ordered(&mut s, &less, &mut rng);
        let mut want = first.clone();
        want.remove(4);
        assert_eq!(got, want);
        // The file comes back where it was.
        assert_eq!(ordered(&mut s, &f, &mut rng), first);
    }

    #[test]
    fn an_empty_listing_does_not_lose_the_order() {
        let f = files(8);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(2);
        let first = ordered(&mut s, &f, &mut rng);
        assert!(ordered(&mut s, &[], &mut rng).is_empty());
        assert_eq!(ordered(&mut s, &f, &mut rng), first);
    }

    #[test]
    fn forgetting_shuffles_again() {
        let f = files(20);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(4);
        let first = ordered(&mut s, &f, &mut rng);
        s.forget(Path::new("/d"));
        let second = ordered(&mut s, &f, &mut rng);
        assert_ne!(first, second);
        assert_eq!(sorted(second), f);
    }

    #[test]
    fn folders_have_their_own_orders() {
        let f = files(10);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(6);
        let a = s.arrange(Path::new("/a"), &f, &mut rng);
        let b = s.arrange(Path::new("/b"), &f, &mut rng);
        assert_ne!(a, b);
        s.forget(Path::new("/a"));
        assert_eq!(s.arrange(Path::new("/b"), &f, &mut rng), b);
    }

    #[test]
    fn autoplay_walks_the_shuffled_list_once_and_stops() {
        let f = files(10);
        let list = ordered(&mut Shuffles::default(), &f, &mut Rng::new(11));
        let mut seen = vec![list[0].clone()];
        let mut cur = list[0].clone();
        while let Some(next) = next_in_folder(&list, &cur, |_| true, |_| false) {
            assert!(!seen.contains(&next), "repeated {next:?}");
            seen.push(next.clone());
            cur = next;
        }
        assert_eq!(seen, list);
    }

    #[test]
    fn previous_and_next_follow_the_shuffled_list() {
        let f = files(6);
        let list = ordered(&mut Shuffles::default(), &f, &mut Rng::new(13));
        // Shift+N and Shift+P step by index in the list the panel shows.
        let at = list.iter().position(|p| *p == list[3]).unwrap();
        assert_eq!(list[at + 1], list[4]);
        assert_eq!(list[at - 1], list[2]);
        assert_eq!(
            next_in_folder(&list, &list[3], |_| true, |_| false),
            Some(list[4].clone())
        );
    }

    #[test]
    fn the_generator_stays_in_range() {
        let mut rng = Rng::new(0);
        for n in 1..50 {
            for _ in 0..50 {
                assert!(rng.below(n) < n);
            }
        }
    }
}
