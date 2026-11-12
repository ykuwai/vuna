//! Picking several cards of a listing at once, the way a file manager does: Ctrl (⌘) and a
//! click to take or leave one card, Shift and a click for every card between the last one
//! clicked and this one, Ctrl+A for all of them, Esc to let them go.
//!
//! The picked cards are known by their files, not by their places in the list, so a list that
//! is sorted again, refreshed by the file watcher or laid out anew keeps them, and a file that
//! leaves the list simply drops out ([`Selection::retain_listed`]). Memory follows what is
//! picked, never the length of the list: a folder of 50,000 files with three picked holds
//! three paths. The window learns what is picked by asking for the cards it draws (see
//! `ui/selection.slint`), so nothing per card is made for "select all".
//!
//! Nothing here touches the window or the disk: the list is passed in, in the order it is
//! shown, with how much of it is in view (`visible`: the cards folded away as "not interested"
//! take part only while their fold is open).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What a picked card is: the bar counts the two apart and offers what fits them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Video,
    Photo,
}

/// A card of the list the selection is made in.
pub trait Listed {
    fn path(&self) -> &Path;
    fn kind(&self) -> Kind;
}

impl<T: Listed + ?Sized> Listed for &T {
    fn path(&self) -> &Path {
        (**self).path()
    }
    fn kind(&self) -> Kind {
        (**self).kind()
    }
}

impl Listed for crate::home::VideoEntry {
    fn path(&self) -> &Path {
        &self.path
    }
    fn kind(&self) -> Kind {
        match self.kind {
            // A song is picked, moved and starred like a video (it is not a photo).
            crate::photo::EntryKind::Video | crate::photo::EntryKind::Audio => Kind::Video,
            crate::photo::EntryKind::Photo => Kind::Photo,
        }
    }
}

/// The picked cards of one listing.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    picked: HashMap<PathBuf, Kind>,
    videos: usize,
    /// The card a Shift+click spans from: the last one clicked without Shift.
    anchor: Option<PathBuf>,
    /// What was picked when the anchor was set. A Shift+click picks this and the span, so a
    /// second Shift+click moves the end of the span instead of adding to it.
    base: HashMap<PathBuf, Kind>,
    /// When each picked file was picked, as a growing count (a span adds its cards in the order
    /// shown): the order a join plays them in and the numbers the cards wear. A map, so picking
    /// all of 50,000 files costs a pass and not a scan per file.
    rank: HashMap<PathBuf, u64>,
    next_rank: u64,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub fn len(&self) -> usize {
        self.picked.len()
    }

    /// How many videos and how many photos are picked.
    pub fn counts(&self) -> (usize, usize) {
        (self.videos, self.picked.len() - self.videos)
    }

    /// The picked files, in no particular order.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.picked.keys().cloned().collect()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.picked.contains_key(path)
    }

    pub fn clear(&mut self) {
        self.picked.clear();
        self.videos = 0;
        self.anchor = None;
        self.base.clear();
        self.rank.clear();
    }

    /// Replaces what is picked. The files already in the order keep their places; `fresh` are
    /// the ones added now, in the order they go after them.
    fn set(&mut self, picked: HashMap<PathBuf, Kind>, fresh: impl IntoIterator<Item = PathBuf>) {
        self.videos = picked.values().filter(|k| **k == Kind::Video).count();
        self.rank.retain(|p, _| picked.contains_key(p));
        for p in fresh {
            if picked.contains_key(&p) && !self.rank.contains_key(&p) {
                self.take_rank(p);
            }
        }
        // Anything picked that has no place yet (never, but the numbers must not skip).
        if self.rank.len() < picked.len() {
            let mut rest: Vec<&PathBuf> = picked
                .keys()
                .filter(|p| !self.rank.contains_key(*p))
                .collect();
            rest.sort();
            for p in rest.into_iter().cloned().collect::<Vec<_>>() {
                self.take_rank(p);
            }
        }
        self.picked = picked;
    }

    fn take_rank(&mut self, path: PathBuf) {
        self.rank.insert(path, self.next_rank);
        self.next_rank += 1;
    }

    /// The place of the file among the picked ones, counted from 1; 0 when it is not picked.
    pub fn number(&self, path: &Path) -> usize {
        self.rank
            .get(path)
            .map_or(0, |at| self.rank.values().filter(|r| *r < at).count() + 1)
    }

    /// The picked files in the order they were picked.
    pub fn in_pick_order(&self) -> Vec<(PathBuf, Kind)> {
        let mut order: Vec<(&PathBuf, &u64)> = self.rank.iter().collect();
        order.sort_by_key(|(_, at)| **at);
        order
            .into_iter()
            .filter_map(|(p, _)| Some((p.clone(), *self.picked.get(p)?)))
            .collect()
    }

    fn anchor_at(&mut self, path: Option<PathBuf>) {
        self.anchor = path;
        self.base = self.picked.clone();
    }

    /// Ctrl+click, the round check of a card, or a plain click while picking: takes the card
    /// at `at` or leaves it, and spans from it next time.
    pub fn toggle<T: Listed>(&mut self, list: &[T], at: usize) {
        let Some(card) = list.get(at) else { return };
        let path = card.path().to_path_buf();
        if self.picked.remove(&path).is_some() {
            if card.kind() == Kind::Video {
                self.videos -= 1;
            }
            self.rank.remove(&path);
        } else {
            if card.kind() == Kind::Video {
                self.videos += 1;
            }
            self.picked.insert(path.clone(), card.kind());
            self.take_rank(path.clone());
        }
        self.anchor_at(Some(path));
    }

    /// Only the card at `at`: a right click on a card that was not picked.
    pub fn only<T: Listed>(&mut self, list: &[T], at: usize) {
        let Some(card) = list.get(at) else { return };
        let path = card.path().to_path_buf();
        self.set(HashMap::from([(path.clone(), card.kind())]), [path.clone()]);
        self.anchor_at(Some(path));
    }

    /// Shift+click: what was picked when the anchor was set, and every card from the anchor to
    /// the one at `at`, in the order shown (across rows, and into the fold while it is open).
    /// Without an anchor in view, the card is added and becomes the anchor.
    pub fn extend<T: Listed>(&mut self, list: &[T], visible: usize, at: usize) {
        let visible = visible.min(list.len());
        if at >= visible {
            return;
        }
        let from = self
            .anchor
            .as_deref()
            .and_then(|a| list[..visible].iter().position(|e| e.path() == a));
        let Some(from) = from else {
            self.toggle_on(list, at);
            return;
        };
        let (lo, hi) = (from.min(at), from.max(at));
        let mut picked = self.base.clone();
        picked.extend(
            list[lo..=hi]
                .iter()
                .map(|e| (e.path().to_path_buf(), e.kind())),
        );
        // A span picked again from the same anchor starts over: the cards it took before go.
        let base = &self.base;
        self.rank.retain(|p, _| base.contains_key(p));
        self.set(picked, list[lo..=hi].iter().map(|e| e.path().to_path_buf()));
    }

    /// Shift+arrow: the span from the card the focus was on (`from`) to the card it moved to
    /// (`to`). Without an anchor in view, the card the focus left is picked and anchors the span,
    /// so the first Shift+arrow takes both cards instead of only the one it reached.
    pub fn extend_from<T: Listed>(&mut self, list: &[T], visible: usize, from: usize, to: usize) {
        let visible = visible.min(list.len());
        if from >= visible || to >= visible {
            return;
        }
        let anchored = self
            .anchor
            .as_deref()
            .is_some_and(|a| list[..visible].iter().any(|e| e.path() == a));
        if !anchored {
            self.toggle_on(list, from);
        }
        self.extend(list, visible, to);
    }

    /// Picks the card at `at` (if it is not already) and anchors there.
    fn toggle_on<T: Listed>(&mut self, list: &[T], at: usize) {
        if list.get(at).is_some_and(|e| !self.contains(e.path())) {
            self.toggle(list, at);
        } else if let Some(e) = list.get(at) {
            self.anchor_at(Some(e.path().to_path_buf()));
        }
    }

    /// Ctrl+A: every card in view.
    pub fn all<T: Listed>(&mut self, list: &[T], visible: usize) {
        let visible = visible.min(list.len());
        self.rank.clear();
        self.set(
            list[..visible]
                .iter()
                .map(|e| (e.path().to_path_buf(), e.kind()))
                .collect(),
            list[..visible].iter().map(|e| e.path().to_path_buf()),
        );
        self.anchor_at(None);
    }

    /// The list changed: the files that left it drop out, silently. Returns whether any did.
    /// Only the picked files are looked at, so this costs a pass over the list and nothing in
    /// proportion to it.
    pub fn retain_listed<T: Listed>(&mut self, list: &[T]) -> bool {
        if self.picked.is_empty() {
            return false;
        }
        let mut seen: HashMap<PathBuf, Kind> = HashMap::with_capacity(self.picked.len());
        for e in list {
            if let Some(k) = self.picked.get(e.path()) {
                seen.insert(e.path().to_path_buf(), *k);
            }
        }
        if seen.len() == self.picked.len() {
            return false;
        }
        self.base.retain(|p, _| seen.contains_key(p));
        if self
            .anchor
            .as_deref()
            .is_some_and(|a| list.iter().all(|e| e.path() != a))
        {
            self.anchor = None;
        }
        self.set(seen, []);
        true
    }

    /// The picked files in the order the list shows them. A file that is in the list twice
    /// (Home shows a video in its folder and among the recent ones) comes once.
    pub fn ordered<T: Listed>(&self, list: &[T]) -> Vec<(PathBuf, Kind)> {
        let mut seen: HashSet<&Path> = HashSet::with_capacity(self.picked.len());
        list.iter()
            .filter_map(|e| {
                let k = self.picked.get(e.path())?;
                seen.insert(e.path()).then(|| (e.path().to_path_buf(), *k))
            })
            .collect()
    }
}

/// The cards in view of several lists laid one after the other (Home's rows): of each list only
/// the first `visible` cards, the ones drawn. The cards folded away by a strip's row limit are
/// not in view, so "select all" and a span never pick what cannot be seen.
pub fn in_view<'a, T>(lists: &[(&'a [T], usize)]) -> Vec<&'a T> {
    lists
        .iter()
        .flat_map(|(list, visible)| list[..(*visible).min(list.len())].iter())
        .collect()
}

/// Why a button of the bar cannot be used for what is picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// Only photos are picked: playlists and the queue hold videos (D-112). The favorites take
    /// both kinds (D-157).
    PhotosOnly,
    /// Nothing is playing, so there is no queue to add to.
    NothingPlaying,
}

/// What the bar's buttons can do for what is picked: `None` is usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub playlist: Option<Blocked>,
    pub queue: Option<Blocked>,
    /// The trash takes videos and photos alike; files that cannot go are refused when asked.
    pub trash: Option<Blocked>,
    /// "Remove from history" is offered only when something picked is in the history (it is
    /// never a faded button: a card that was never watched has nothing to remove).
    pub history: bool,
}

/// The bar's buttons for `videos` videos and `photos` photos picked, `in_history` of them in the
/// watch history, with a player open or not.
pub fn offer(videos: usize, photos: usize, playing: bool, in_history: usize) -> Offer {
    let video_only = (videos == 0 && photos > 0).then_some(Blocked::PhotosOnly);
    Offer {
        playlist: video_only,
        queue: video_only.or((!playing).then_some(Blocked::NothingPlaying)),
        trash: None,
        history: in_history > 0,
    }
}

/// The picked files that have a history entry, in the order picked. Cards that are not history
/// items (the next episodes, files never watched, photos nobody viewed) never appear.
pub fn in_history(picked: &[(PathBuf, Kind)], history: &HashSet<PathBuf>) -> Vec<PathBuf> {
    picked
        .iter()
        .filter(|(p, _)| history.contains(p))
        .map(|(p, _)| p.clone())
        .collect()
}

/// What a move to the trash would do with the picked files, decided when it is confirmed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrashPlan {
    pub send: Vec<PathBuf>,
    /// On a removable volume: the OS has no trash there (D-082), so they stay.
    pub removable: usize,
    /// Open in a tab of some window: they stay (as on the duplicates page).
    pub open: usize,
    /// Not there any more.
    pub missing: usize,
}

/// Sorts `paths` into those that may go to the trash and those that stay, and why.
pub fn trash_plan(
    paths: &[PathBuf],
    removable: impl Fn(&Path) -> bool,
    open: impl Fn(&Path) -> bool,
    exists: impl Fn(&Path) -> bool,
) -> TrashPlan {
    let mut plan = TrashPlan::default();
    for p in paths {
        if !exists(p) {
            plan.missing += 1;
        } else if removable(p) {
            plan.removable += 1;
        } else if open(p) {
            plan.open += 1;
        } else {
            plan.send.push(p.clone());
        }
    }
    plan
}

/// The videos of what is picked, in order, and how many photos were left out (playlists, the
/// queue hold videos).
pub fn videos_of(picked: &[(PathBuf, Kind)]) -> (Vec<PathBuf>, usize) {
    let videos: Vec<PathBuf> = picked
        .iter()
        .filter(|(_, k)| *k == Kind::Video)
        .map(|(p, _)| p.clone())
        .collect();
    let photos = picked.len() - videos.len();
    (videos, photos)
}

/// The folder to show in the file manager for several files: the one they share, else the
/// folder of the first.
pub fn common_folder(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?.parent()?.to_path_buf();
    if paths.iter().all(|p| p.parent() == Some(first.as_path())) {
        return Some(first);
    }
    let mut common = first.clone();
    for p in &paths[1..] {
        while !p.starts_with(&common) {
            if !common.pop() {
                return Some(first);
            }
        }
    }
    // A shared root says nothing: the first file's own folder is more useful.
    if common.parent().is_none() {
        Some(first)
    } else {
        Some(common)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Card(PathBuf, Kind);

    impl Listed for Card {
        fn path(&self) -> &Path {
            &self.0
        }
        fn kind(&self) -> Kind {
            self.1
        }
    }

    /// `v` for a video, `p` for a photo, named by their place.
    fn list(kinds: &str) -> Vec<Card> {
        kinds
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let kind = if c == 'p' { Kind::Photo } else { Kind::Video };
                Card(PathBuf::from(format!("/f/{i:03}")), kind)
            })
            .collect()
    }

    fn names(s: &Selection, list: &[Card]) -> Vec<usize> {
        s.ordered(list)
            .iter()
            .map(|(p, _)| list.iter().position(|c| c.0 == *p).unwrap())
            .collect()
    }

    fn numbers(s: &Selection, list: &[Card]) -> Vec<usize> {
        list.iter().map(|c| s.number(&c.0)).collect()
    }

    #[test]
    fn cards_are_numbered_in_the_order_they_were_picked() {
        let l = list("vvvvv");
        let mut s = Selection::default();
        s.toggle(&l, 3);
        s.toggle(&l, 0);
        s.toggle(&l, 4);
        assert_eq!(numbers(&s, &l), [2, 0, 0, 1, 3]);
        // Leaving one closes the gap; taking it again puts it last.
        s.toggle(&l, 0);
        assert_eq!(numbers(&s, &l), [0, 0, 0, 1, 2]);
        s.toggle(&l, 0);
        assert_eq!(numbers(&s, &l), [3, 0, 0, 1, 2]);
        let order: Vec<_> = s.in_pick_order().into_iter().map(|(p, _)| p).collect();
        assert_eq!(order, [l[3].0.clone(), l[4].0.clone(), l[0].0.clone()]);
    }

    #[test]
    fn picking_everything_of_a_big_folder_is_a_pass_and_not_a_scan_per_file() {
        let l = list(&"v".repeat(30_000));
        let mut s = Selection::default();
        let start = std::time::Instant::now();
        s.all(&l, l.len());
        s.toggle(&l, 5);
        s.extend(&l, l.len(), 20_000);
        assert_eq!(s.len(), 30_000);
        assert!(s.number(&l[29_999].0) > 0);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_span_and_select_all_number_in_the_order_shown() {
        let l = list("vvvvv");
        let mut s = Selection::default();
        s.toggle(&l, 3);
        s.extend(&l, 5, 1);
        assert_eq!(numbers(&s, &l), [0, 2, 3, 1, 0]);
        s.all(&l, 5);
        assert_eq!(numbers(&s, &l), [1, 2, 3, 4, 5]);
        s.clear();
        assert_eq!(numbers(&s, &l), [0; 5]);
    }

    #[test]
    fn a_card_that_leaves_the_list_closes_the_gap() {
        let l = list("vvv");
        let mut s = Selection::default();
        s.toggle(&l, 2);
        s.toggle(&l, 0);
        s.toggle(&l, 1);
        s.retain_listed(&l[1..]);
        assert_eq!(numbers(&s, &l), [0, 2, 1]);
    }

    #[test]
    fn a_ctrl_click_takes_a_card_and_a_second_one_leaves_it() {
        let l = list("vvpv");
        let mut s = Selection::default();
        s.toggle(&l, 1);
        s.toggle(&l, 2);
        assert_eq!(names(&s, &l), [1, 2]);
        assert_eq!(s.counts(), (1, 1));
        s.toggle(&l, 1);
        assert_eq!(names(&s, &l), [2]);
        assert_eq!(s.counts(), (0, 1));
        s.toggle(&l, 2);
        assert!(s.is_empty());
        // Out of the list: nothing.
        s.toggle(&l, 99);
        assert!(s.is_empty());
    }

    #[test]
    fn a_shift_click_spans_from_the_anchor_either_way_and_moves_its_end() {
        let l = list("vvvvvvvvvv");
        let mut s = Selection::default();
        s.toggle(&l, 3);
        s.extend(&l, l.len(), 6);
        assert_eq!(names(&s, &l), [3, 4, 5, 6]);
        // Again from the same anchor: the span moves, it does not pile up.
        s.extend(&l, l.len(), 1);
        assert_eq!(names(&s, &l), [1, 2, 3]);
    }

    #[test]
    fn a_span_keeps_what_was_picked_before_the_anchor() {
        let l = list("vvvvvvvvvv");
        let mut s = Selection::default();
        s.toggle(&l, 0);
        s.toggle(&l, 5);
        s.extend(&l, l.len(), 7);
        assert_eq!(names(&s, &l), [0, 5, 6, 7]);
        s.extend(&l, l.len(), 6);
        assert_eq!(names(&s, &l), [0, 5, 6]);
    }

    #[test]
    fn a_shift_click_with_nothing_to_span_from_takes_the_card_alone() {
        let l = list("vvvv");
        let mut s = Selection::default();
        s.extend(&l, l.len(), 2);
        assert_eq!(names(&s, &l), [2]);
        // It is the anchor now.
        s.extend(&l, l.len(), 0);
        assert_eq!(names(&s, &l), [0, 1, 2]);
    }

    #[test]
    fn the_first_shift_arrow_takes_the_card_it_left_and_the_one_it_reached() {
        let l = list("vvvvvvvv");
        let mut s = Selection::default();
        // The focus was on 3 and moved right: both are picked, and 3 is the anchor.
        s.extend_from(&l, l.len(), 3, 4);
        assert_eq!(names(&s, &l), [3, 4]);
        // Going on takes the next, and turning back gives the last one up again.
        s.extend_from(&l, l.len(), 4, 5);
        assert_eq!(names(&s, &l), [3, 4, 5]);
        s.extend_from(&l, l.len(), 5, 4);
        assert_eq!(names(&s, &l), [3, 4]);
        // Past the anchor the other way round.
        s.extend_from(&l, l.len(), 4, 2);
        assert_eq!(names(&s, &l), [2, 3]);
    }

    #[test]
    fn a_shift_arrow_spans_from_a_card_picked_with_space_and_not_from_where_the_focus_was() {
        let l = list("vvvvvvvv");
        let mut s = Selection::default();
        s.toggle(&l, 1);
        // The focus walked on to 5 with plain arrows, then Shift+Right: from 1 to 6.
        s.extend_from(&l, l.len(), 5, 6);
        assert_eq!(names(&s, &l), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_shift_arrow_outside_what_is_in_view_does_nothing() {
        let l = list("vvvv");
        let mut s = Selection::default();
        s.extend_from(&l, 2, 1, 2);
        assert!(s.is_empty());
    }

    #[test]
    fn a_span_crosses_rows_and_kinds_in_the_order_shown_after_a_new_sort() {
        // Rows are only how the window lays the list out; the span is over the list.
        let mut l = list("vpvpvpvp");
        let mut s = Selection::default();
        s.toggle(&l, 1);
        // Sorted the other way round: the anchor is found where it is now.
        l.reverse();
        let anchor_now = l.iter().position(|c| c.0 == Path::new("/f/001")).unwrap();
        assert_eq!(anchor_now, 6);
        s.extend(&l, l.len(), 3);
        assert_eq!(s.len(), 4);
        assert_eq!(s.counts(), (2, 2));
        assert_eq!(names(&s, &l), [3, 4, 5, 6]);
    }

    #[test]
    fn the_fold_takes_part_only_while_it_is_open() {
        // The last two are folded away as not interested.
        let l = list("vvvvvv");
        let mut s = Selection::default();
        s.all(&l, 4);
        assert_eq!(names(&s, &l), [0, 1, 2, 3]);
        s.clear();
        s.toggle(&l, 2);
        // A click in the closed fold cannot happen; a span to it is ignored.
        s.extend(&l, 4, 5);
        assert_eq!(names(&s, &l), [2]);
        // Open: the span runs into it.
        s.extend(&l, 6, 5);
        assert_eq!(names(&s, &l), [2, 3, 4, 5]);
        s.all(&l, 6);
        assert_eq!(s.len(), 6);
    }

    #[test]
    fn select_all_and_clear() {
        let l = list("vvpp");
        let mut s = Selection::default();
        s.all(&l, l.len());
        assert_eq!(s.counts(), (2, 2));
        s.toggle(&l, 0);
        assert_eq!(names(&s, &l), [1, 2, 3]);
        s.clear();
        assert!(s.is_empty() && s.counts() == (0, 0));
    }

    #[test]
    fn a_right_click_on_a_card_not_picked_picks_only_it() {
        let l = list("vvvv");
        let mut s = Selection::default();
        s.all(&l, 4);
        s.only(&l, 2);
        assert_eq!(names(&s, &l), [2]);
        s.extend(&l, 4, 3);
        assert_eq!(names(&s, &l), [2, 3]);
    }

    #[test]
    fn files_that_leave_the_list_drop_out_and_the_rest_survive_a_refresh() {
        let l = list("vvpvp");
        let mut s = Selection::default();
        s.toggle(&l, 1);
        s.toggle(&l, 2);
        s.toggle(&l, 4);
        // The same files again, in another order: nothing changes.
        let mut again = list("vvpvp");
        again.reverse();
        assert!(!s.retain_listed(&again));
        assert_eq!(s.len(), 3);
        // Two of them are gone (moved to the trash, renamed elsewhere).
        let fewer: Vec<Card> = list("vvpvp")
            .into_iter()
            .filter(|c| c.0 != Path::new("/f/002") && c.0 != Path::new("/f/004"))
            .collect();
        assert!(s.retain_listed(&fewer));
        assert_eq!(s.len(), 1);
        assert_eq!(s.counts(), (1, 0));
        // The anchor (the last click, 004) went with them: a span starts afresh.
        s.extend(&fewer, fewer.len(), 0);
        assert_eq!(s.len(), 2);
        // Everything gone: nothing left, and nothing to span from.
        assert!(s.retain_listed::<Card>(&[]));
        assert!(s.is_empty());
    }

    #[test]
    fn what_is_held_follows_what_is_picked_not_the_list() {
        let l: Vec<Card> = (0..50_000)
            .map(|i| Card(PathBuf::from(format!("/big/{i:05}")), Kind::Photo))
            .collect();
        let mut s = Selection::default();
        s.toggle(&l, 10);
        s.toggle(&l, 49_000);
        assert_eq!(s.picked.len() + s.base.len(), 4);
        assert!(!s.retain_listed(&l));
        s.all(&l, l.len());
        assert_eq!(s.len(), 50_000);
        assert_eq!(s.counts(), (0, 50_000));
    }

    #[test]
    fn the_bar_offers_what_fits_the_kinds_picked() {
        let both = offer(3, 2, true, 0);
        assert_eq!(both.playlist, None);
        assert_eq!(both.queue, None);
        assert_eq!(both.trash, None);
        let photos = offer(0, 4, true, 0);
        assert_eq!(photos.playlist, Some(Blocked::PhotosOnly));
        assert_eq!(photos.queue, Some(Blocked::PhotosOnly));
        assert_eq!(photos.trash, None);
        let idle = offer(2, 0, false, 0);
        assert_eq!(idle.queue, Some(Blocked::NothingPlaying));
        assert_eq!(idle.playlist, None);
        // Photos only and nothing playing: the kind is the reason that matters.
        assert_eq!(offer(0, 1, false, 0).queue, Some(Blocked::PhotosOnly));
    }

    #[test]
    fn the_history_button_needs_one_picked_card_in_the_history() {
        assert!(!offer(3, 0, true, 0).history);
        assert!(offer(3, 0, true, 1).history);
        // Photos that were viewed can be in it as well; the other buttons do not change.
        let photos = offer(0, 2, true, 2);
        assert!(photos.history);
        assert_eq!(photos.playlist, Some(Blocked::PhotosOnly));
        assert_eq!(photos.trash, None);
    }

    #[test]
    fn a_mixed_pick_removes_only_what_has_a_history_entry() {
        // Two watched videos, one never watched, one next episode, one photo nobody viewed.
        let picked = vec![
            (PathBuf::from("/s/ep1.mkv"), Kind::Video),
            (PathBuf::from("/s/ep2.mkv"), Kind::Video),
            (PathBuf::from("/s/ep3.mkv"), Kind::Video),
            (PathBuf::from("/s/next.mkv"), Kind::Video),
            (PathBuf::from("/p/a.jpg"), Kind::Photo),
        ];
        let history: HashSet<PathBuf> = ["/s/ep1.mkv", "/s/ep2.mkv", "/elsewhere.mkv"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let gone = in_history(&picked, &history);
        assert_eq!(
            gone,
            [PathBuf::from("/s/ep1.mkv"), PathBuf::from("/s/ep2.mkv")]
        );
        // The other buttons still see all five.
        let (videos, photos) = videos_of(&picked);
        assert_eq!((videos.len(), photos), (4, 1));
        assert!(offer(videos.len(), photos, true, gone.len()).history);
        // Nothing watched among them: no button.
        assert!(in_history(&picked, &HashSet::new()).is_empty());
        assert!(!offer(4, 1, true, 0).history);
    }

    #[test]
    fn the_cards_of_several_rows_in_view_leave_out_what_the_strip_folds_away() {
        let recent = list("vvvvvv");
        let next = list("vvvv");
        let folder = list("vv");
        // The recent row shows 4 of 6 and the next episodes 2 of 4; the folder row all of it.
        let seen = in_view(&[(&recent[..], 4), (&next[..], 2), (&folder[..], usize::MAX)]);
        assert_eq!(seen.len(), 8);
        let mut s = Selection::default();
        s.all(&seen, seen.len());
        assert_eq!(s.len(), 4, "the lists share paths here, as Home's rows do");
        // A file in two rows is picked once and listed once.
        let shown_twice: Vec<&Card> = recent.iter().take(2).chain(recent.iter().take(3)).collect();
        let mut t = Selection::default();
        t.all(&shown_twice, shown_twice.len());
        assert_eq!(t.len(), 3);
        assert_eq!(t.ordered(&shown_twice).len(), 3);
        // A span runs inside the row that was clicked.
        let mut u = Selection::default();
        u.toggle(&next, 0);
        u.extend(&next, 2, 1);
        assert_eq!(names(&u, &next), [0, 1]);
        u.extend(&next, 2, 3);
        assert_eq!(
            names(&u, &next),
            [0, 1],
            "a card the strip folds away cannot be reached"
        );
    }

    #[test]
    fn the_trash_refuses_removable_open_and_missing_files() {
        let paths: Vec<PathBuf> = ["/usb/a", "/d/open", "/d/gone", "/d/b", "/d/c"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let plan = trash_plan(
            &paths,
            |p| p.starts_with("/usb"),
            |p| p == Path::new("/d/open"),
            |p| p != Path::new("/d/gone"),
        );
        assert_eq!(plan.send, [PathBuf::from("/d/b"), PathBuf::from("/d/c")]);
        assert_eq!((plan.removable, plan.open, plan.missing), (1, 1, 1));
        // Nothing allowed: nothing sent.
        let none = trash_plan(&paths, |_| true, |_| false, |_| true);
        assert!(none.send.is_empty());
        assert_eq!(none.removable, 5);
    }

    #[test]
    fn photos_are_left_out_of_what_takes_videos_and_counted() {
        let picked = vec![
            (PathBuf::from("/a.mp4"), Kind::Video),
            (PathBuf::from("/b.jpg"), Kind::Photo),
            (PathBuf::from("/c.mp4"), Kind::Video),
        ];
        let (videos, photos) = videos_of(&picked);
        assert_eq!(videos, [PathBuf::from("/a.mp4"), PathBuf::from("/c.mp4")]);
        assert_eq!(photos, 1);
    }

    #[test]
    fn several_files_are_shown_in_the_folder_they_share() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            common_folder(&[p("/v/trip/a.mp4"), p("/v/trip/b.mp4")]),
            Some(p("/v/trip"))
        );
        assert_eq!(
            common_folder(&[p("/v/trip/day1/a.mp4"), p("/v/trip/day2/b.jpg")]),
            Some(p("/v/trip"))
        );
        // Nothing shared but the root: the first file's folder.
        assert_eq!(
            common_folder(&[p("/a/x.mp4"), p("/b/y.mp4")]),
            Some(p("/a"))
        );
        assert_eq!(common_folder(&[]), None);
    }
}
