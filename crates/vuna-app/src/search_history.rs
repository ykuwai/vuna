//! The last few searches, newest first, offered under the search box while it is empty.

/// How many searches are kept.
pub const LIMIT: usize = 5;

/// Puts `query` first in `list`. A blank query is ignored; one already there (whatever its case)
/// moves up instead of repeating. Returns whether the list changed.
pub fn remember(list: &mut Vec<String>, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return false;
    }
    let before = list.clone();
    list.retain(|q| q.to_lowercase() != query.to_lowercase());
    list.insert(0, query.to_owned());
    list.truncate(LIMIT);
    *list != before
}

/// Takes `query` out of `list` (whatever its case), leaving the rest in order. Returns whether
/// anything was removed.
pub fn forget(list: &mut Vec<String>, query: &str) -> bool {
    let key = query.trim().to_lowercase();
    let before = list.len();
    list.retain(|q| q.trim().to_lowercase() != key);
    list.len() != before
}

/// The list as read from the settings: blanks and repeats dropped, cut to `LIMIT`.
pub fn tidy(list: &mut Vec<String>) {
    let mut seen = Vec::<String>::new();
    list.retain(|q| {
        let key = q.trim().to_lowercase();
        let keep = !key.is_empty() && !seen.contains(&key);
        if keep {
            seen.push(key);
        }
        keep
    });
    list.truncate(LIMIT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_newest_search_comes_first() {
        let mut l = list(&["b", "a"]);
        assert!(remember(&mut l, "c"));
        assert_eq!(l, ["c", "b", "a"]);
    }

    #[test]
    fn only_the_last_five_are_kept() {
        let mut l = Vec::new();
        for q in ["1", "2", "3", "4", "5", "6", "7"] {
            remember(&mut l, q);
        }
        assert_eq!(l, ["7", "6", "5", "4", "3"]);
    }

    #[test]
    fn a_repeat_moves_up_instead_of_doubling() {
        let mut l = list(&["c", "Cat", "a"]);
        assert!(remember(&mut l, "  cat "));
        assert_eq!(l, ["cat", "c", "a"]);
        // Already first: nothing changes.
        assert!(!remember(&mut l, "cat"));
    }

    #[test]
    fn a_blank_search_is_not_kept() {
        let mut l = list(&["a"]);
        assert!(!remember(&mut l, "   "));
        assert!(!remember(&mut l, ""));
        assert_eq!(l, ["a"]);
    }

    #[test]
    fn one_search_can_be_forgotten_and_the_rest_keep_their_order() {
        let mut l = list(&["d", "c", "b", "a"]);
        assert!(forget(&mut l, "c"));
        assert_eq!(l, ["d", "b", "a"]);
        // Not there any more: nothing changes.
        assert!(!forget(&mut l, "c"));
        assert!(!forget(&mut l, ""));
        assert_eq!(l, ["d", "b", "a"]);
        assert!(forget(&mut l, "  A "));
        assert_eq!(l, ["d", "b"]);
    }

    #[test]
    fn a_forgotten_search_can_be_searched_again_without_doubling() {
        let mut l = list(&["b", "a"]);
        forget(&mut l, "a");
        assert!(remember(&mut l, "a"));
        assert_eq!(l, ["a", "b"]);
    }

    #[test]
    fn settings_read_back_tidy() {
        let mut l = list(&["a", " ", "A", "b", "c", "d", "e", "f"]);
        tidy(&mut l);
        assert_eq!(l, ["a", "b", "c", "d", "e"]);
    }
}
