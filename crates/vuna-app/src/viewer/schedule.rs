//! Which pictures of the folder to have ready: the one on screen, then its neighbours, the one
//! in the direction the user is going first.

use super::geometry::Direction;

/// The indices to decode, most urgent first: `current`, the next one in `direction`, the one the
/// other way. Nothing outside `0..len`.
pub fn preload_order(current: usize, len: usize, direction: Direction) -> Vec<usize> {
    if len == 0 || current >= len {
        return Vec::new();
    }
    let ahead = current.checked_add(1).filter(|&i| i < len);
    let behind = current.checked_sub(1);
    let (first, second) = match direction {
        Direction::Forward => (ahead, behind),
        Direction::Backward => (behind, ahead),
    };
    let mut order = vec![current];
    order.extend(first);
    order.extend(second);
    order
}

/// Where `delta` places from `index` is, staying inside the list (the ends do not wrap). `None`
/// when that is where it already is.
pub fn step(index: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let to = (index as isize)
        .saturating_add(delta)
        .clamp(0, len as isize - 1) as usize;
    (to != index.min(len - 1)).then_some(to)
}

/// "12 / 340".
pub fn position_text(index: usize, len: usize) -> String {
    format!("{} / {}", index + 1, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_direction_of_travel_comes_first() {
        assert_eq!(preload_order(5, 10, Direction::Forward), [5, 6, 4]);
        assert_eq!(preload_order(5, 10, Direction::Backward), [5, 4, 6]);
    }

    #[test]
    fn the_ends_have_one_neighbour() {
        assert_eq!(preload_order(0, 10, Direction::Backward), [0, 1]);
        assert_eq!(preload_order(9, 10, Direction::Forward), [9, 8]);
        assert_eq!(preload_order(0, 1, Direction::Forward), [0]);
    }

    #[test]
    fn an_empty_list_or_a_bad_index_wants_nothing() {
        assert!(preload_order(0, 0, Direction::Forward).is_empty());
        assert!(preload_order(7, 3, Direction::Forward).is_empty());
    }

    #[test]
    fn stepping_stops_at_the_ends() {
        assert_eq!(step(3, 10, 1), Some(4));
        assert_eq!(step(3, 10, -1), Some(2));
        assert_eq!(step(9, 10, 1), None);
        assert_eq!(step(0, 10, -1), None);
        assert_eq!(step(3, 10, 100), Some(9));
        assert_eq!(step(3, 10, -100), Some(0));
        assert_eq!(step(0, 0, 1), None);
        // Home and End are steps as large as the list.
        assert_eq!(step(4, 10, isize::MAX), Some(9));
        assert_eq!(step(4, 10, isize::MIN), Some(0));
    }

    #[test]
    fn the_position_reads_from_one() {
        assert_eq!(position_text(0, 340), "1 / 340");
        assert_eq!(position_text(11, 340), "12 / 340");
    }
}
