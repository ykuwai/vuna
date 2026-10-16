//! What is placed on lanes of the timeline: masks ([`crate::Mask`]) and videos over the picture
//! ([`crate::OverlayClip`]). Lane 0 is the lowest; a higher lane is drawn over a lower one. A new
//! item goes to the lowest lane free over its time, and two items never share a lane where they
//! overlap in time: one moved onto a busy lane goes up to the next free one ([`settle`]).
//!
//! The sound's clips sit on tracks with ids of their own instead (`audio/track.rs`): a track is
//! heard or not and has a name, a lane is only a height.

use crate::span::overlaps;

/// An item with an id, a time span and a lane.
pub trait OnLane {
    fn id(&self) -> u64;
    fn lane(&self) -> u32;
    fn set_lane(&mut self, lane: u32);
    /// `[start, end)` on the timeline, media seconds.
    fn span(&self) -> (f64, f64);
}

pub fn get<T: OnLane>(list: &[T], id: u64) -> Option<&T> {
    list.iter().find(|o| o.id() == id)
}

pub fn get_mut<T: OnLane>(list: &mut [T], id: u64) -> Option<&mut T> {
    list.iter_mut().find(|o| o.id() == id)
}

/// A new id: one more than the largest (never reused while the larger one exists).
pub fn next_id<T: OnLane>(list: &[T]) -> u64 {
    list.iter().map(OnLane::id).max().map_or(1, |m| m + 1)
}

/// The lowest lane from `from` up with nothing over `span` (but `except`).
pub fn free_lane<T: OnLane>(list: &[T], span: (f64, f64), from: u32, except: Option<u64>) -> u32 {
    let mut lane = from;
    while list
        .iter()
        .any(|o| Some(o.id()) != except && o.lane() == lane && overlaps(o.span(), span))
    {
        lane += 1;
    }
    lane
}

/// How many lanes the items use (the highest lane plus one; 0 with none).
pub fn lane_count<T: OnLane>(list: &[T]) -> u32 {
    list.iter().map(|o| o.lane() + 1).max().unwrap_or(0)
}

/// Item `id` goes up to the next free lane when it overlaps another on its own. `true` when it
/// moved.
pub fn settle<T: OnLane>(list: &mut [T], id: u64) -> bool {
    let Some(o) = get(list, id) else {
        return false;
    };
    let (lane, now) = (free_lane(list, o.span(), o.lane(), Some(id)), o.lane());
    if lane != now
        && let Some(o) = get_mut(list, id)
    {
        o.set_lane(lane);
    }
    lane != now
}

/// Items that overlap on a lane (all on lane 0 in files from before lanes) are spread over
/// lanes: in the order they start, each goes up to the next lane free of those before it.
pub fn spread<T: OnLane>(list: &mut [T]) {
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by(|&a, &b| list[a].span().0.total_cmp(&list[b].span().0));
    for (k, &i) in order.iter().enumerate() {
        let o = &list[i];
        let (span, from, id) = (o.span(), o.lane(), o.id());
        let lane = (from..)
            .find(|&lane| {
                !order[..k].iter().any(|&j| {
                    let p = &list[j];
                    p.id() != id && p.lane() == lane && overlaps(p.span(), span)
                })
            })
            .unwrap_or(from);
        list[i].set_lane(lane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Bar(u64, u32, f64, f64);

    impl OnLane for Bar {
        fn id(&self) -> u64 {
            self.0
        }
        fn lane(&self) -> u32 {
            self.1
        }
        fn set_lane(&mut self, lane: u32) {
            self.1 = lane;
        }
        fn span(&self) -> (f64, f64) {
            (self.2, self.3)
        }
    }

    #[test]
    fn the_lowest_free_lane_and_the_count() {
        let list = vec![Bar(1, 0, 0.0, 10.0), Bar(2, 1, 5.0, 15.0)];
        assert_eq!(free_lane(&list, (2.0, 6.0), 0, None), 2);
        assert_eq!(
            free_lane(&list, (10.0, 12.0), 0, None),
            0,
            "touching is free"
        );
        assert_eq!(free_lane(&list, (2.0, 6.0), 0, Some(1)), 0);
        assert_eq!(free_lane(&list, (20.0, 30.0), 3, None), 3);
        assert_eq!(lane_count(&list), 2);
        assert_eq!(lane_count::<Bar>(&[]), 0);
        assert_eq!(next_id(&list), 3);
        assert_eq!(next_id::<Bar>(&[]), 1);
    }

    #[test]
    fn an_item_on_a_busy_lane_goes_up_and_old_items_spread() {
        let mut list = vec![Bar(1, 0, 0.0, 10.0), Bar(2, 0, 5.0, 15.0)];
        assert!(settle(&mut list, 2));
        assert_eq!(list[1].1, 1);
        assert!(!settle(&mut list, 2), "free where it is");
        // Three from before lanes, in any order: the third starts after the first ends.
        let mut old = vec![
            Bar(3, 0, 12.0, 20.0),
            Bar(2, 0, 5.0, 15.0),
            Bar(1, 0, 0.0, 10.0),
        ];
        spread(&mut old);
        assert_eq!(old.iter().map(|b| b.1).collect::<Vec<_>>(), vec![0, 1, 0]);
    }
}
