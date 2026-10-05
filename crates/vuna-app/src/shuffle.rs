//! The random order of a folder (D-094). The order is made once each time the user presses
//! Shuffle, and kept in memory for the session so the folder page, the side panel, Shift+N /
//! Shift+P and autoplay all see the same one. It is never saved: a new session shuffles anew.
//! A press always makes an order other than the one it replaces (see [`Shuffles::forget`]).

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
    /// The order each folder had before it was forgotten, which the next one must differ from.
    replaced: HashMap<PathBuf, Vec<PathBuf>>,
    /// A file the next order of a folder puts first (the video playing when the side panel's
    /// Shuffle was pressed). It is used by the next order made and then dropped.
    pinned: HashMap<PathBuf, PathBuf>,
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
        let pin = if order.is_empty() {
            self.pinned.remove(dir).filter(|p| files.contains(p))
        } else {
            None
        };
        let fresh: Vec<PathBuf> = files
            .iter()
            .filter(|f| !known.contains(f) && Some(*f) != pin.as_ref())
            .cloned()
            .collect();
        if order.is_empty() {
            *order = fresh;
            for i in (1..order.len()).rev() {
                order.swap(i, rng.below(i + 1));
            }
            // A new press never gives the order that was there before it: the files that were
            // in both are not in the same order (with two of those or more, another one exists).
            if let Some(before) = self.replaced.remove(dir) {
                let kept: Vec<usize> = (0..order.len())
                    .filter(|&i| before.contains(&order[i]))
                    .collect();
                let was: Vec<&PathBuf> = before
                    .iter()
                    .filter(|f| order.contains(f) && Some(*f) != pin.as_ref())
                    .collect();
                if kept.len() >= 2 && was.iter().copied().eq(kept.iter().map(|&i| &order[i])) {
                    order.swap(kept[0], kept[1]);
                }
            }
            if let Some(pin) = pin {
                order.insert(0, pin);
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

    /// Like [`forget`](Self::forget), and the next order has `first` in front with the rest
    /// shuffled. The rest never keeps the order it had.
    pub fn forget_keeping_first(&mut self, dir: &Path, first: &Path) {
        self.forget(dir);
        self.pinned.insert(dir.to_path_buf(), first.to_path_buf());
    }

    /// Lets go of everything kept for `key` (a page that is no longer on screen).
    pub fn drop_key(&mut self, key: &Path) {
        self.orders.remove(key);
        self.replaced.remove(key);
        self.pinned.remove(key);
    }

    /// Forgets the order of `dir`: the next listing makes a new one, which is never the same as
    /// this one.
    pub fn forget(&mut self, dir: &Path) {
        self.pinned.remove(dir);
        if let Some(order) = self.orders.remove(dir)
            && !order.is_empty()
        {
            self.replaced.insert(dir.to_path_buf(), order);
        }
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

/// The user pressed Shuffle: the next listing of `dir` is a new random order, another than the
/// one before, also for the listing of `dir` with its subfolders.
pub fn reshuffle(dir: &Path) {
    let mut guard = SHUFFLES.locked();
    guard.0.forget(dir);
    guard.0.forget(&crate::folder::flat_page::shuffle_key(dir));
}

/// The user pressed Shuffle on a page of cards, which keeps its order under `key`: the next
/// arrangement is new, and another than the one before.
pub fn reshuffle_list(key: &Path) {
    SHUFFLES.locked().0.forget(key);
}

/// The page that kept an order under `key` is gone: the order is let go.
pub fn drop_list(key: &Path) {
    SHUFFLES.locked().0.drop_key(key);
}

/// [`reshuffle`] for the side panel: the next order has `first` (the video playing) in front
/// and only the rest is shuffled. Only `dir` itself is touched, not its listing with subfolders.
pub fn reshuffle_keeping_first(dir: &Path, first: Option<&Path>) {
    let Some(first) = first else {
        return reshuffle(dir);
    };
    let mut guard = SHUFFLES.locked();
    guard.0.forget_keeping_first(dir, first);
    guard.0.forget(&crate::folder::flat_page::shuffle_key(dir));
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
    fn a_pinned_file_goes_first_and_the_rest_is_shuffled() {
        let f = files(20);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(21);
        let dir = Path::new("/d");
        let mut before = ordered(&mut s, &f, &mut rng);
        for round in 0..6 {
            let pin = f[(round * 3) % f.len()].clone();
            s.forget_keeping_first(dir, &pin);
            let got = ordered(&mut s, &f, &mut rng);
            assert_eq!(got[0], pin);
            assert_eq!(sorted(got.clone()), f);
            // The others are in another order than before.
            let rest = |v: &[PathBuf]| -> Vec<PathBuf> {
                v.iter().filter(|p| **p != pin).cloned().collect()
            };
            assert_ne!(rest(&got), rest(&before));
            // It holds across listings, and the pin is used up.
            assert_eq!(ordered(&mut s, &f, &mut rng), got);
            before = got;
        }
        s.forget(dir);
        let plain = ordered(&mut s, &f, &mut rng);
        assert_eq!(sorted(plain), f);
    }

    #[test]
    fn a_pin_missing_from_the_listing_is_ignored_and_a_plain_forget_drops_it() {
        let f = files(8);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(22);
        let dir = Path::new("/d");
        s.forget_keeping_first(dir, Path::new("/d/gone.mp4"));
        let got = ordered(&mut s, &f, &mut rng);
        assert_eq!(sorted(got), f);
        s.forget_keeping_first(dir, &f[5]);
        s.forget(dir);
        let first_pos = (0..40).any(|_| {
            s.forget(dir);
            ordered(&mut s, &f, &mut rng)[0] != f[5]
        });
        assert!(first_pos);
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

    #[test]
    fn every_press_gives_another_order_even_with_the_same_luck() {
        for n in 2..=6 {
            let f = files(n);
            for seed in 0..200 {
                let mut s = Shuffles::default();
                let first = ordered(&mut s, &f, &mut Rng::new(seed));
                s.forget(Path::new("/d"));
                // The same generator state as before: it would pick the same permutation.
                let second = ordered(&mut s, &f, &mut Rng::new(seed));
                assert_ne!(first, second, "n {n} seed {seed}");
                assert_eq!(sorted(second.clone()), f);
                // And a third is not the second either.
                s.forget(Path::new("/d"));
                let third = ordered(&mut s, &f, &mut Rng::new(seed));
                assert_ne!(second, third, "n {n} seed {seed}");
            }
        }
    }

    #[test]
    fn a_press_is_not_held_back_by_a_listing_of_other_files() {
        let f = files(8);
        let mut s = Shuffles::default();
        let mut rng = Rng::new(21);
        let first = ordered(&mut s, &f, &mut rng);
        s.forget(Path::new("/d"));
        // A file came and another went meanwhile.
        let mut other = f.clone();
        other.remove(3);
        other.push(PathBuf::from("/d/new.mp4"));
        let got = ordered(&mut s, &other, &mut rng);
        assert_eq!(got.len(), 8);
        let kept: Vec<_> = first.iter().filter(|p| got.contains(p)).collect();
        let now: Vec<_> = got.iter().filter(|p| first.contains(p)).collect();
        assert_ne!(kept, now);
    }

    #[test]
    fn one_file_has_only_one_order() {
        let f = files(1);
        let mut s = Shuffles::default();
        let first = ordered(&mut s, &f, &mut Rng::new(1));
        s.forget(Path::new("/d"));
        assert_eq!(ordered(&mut s, &f, &mut Rng::new(1)), first);
    }
}
