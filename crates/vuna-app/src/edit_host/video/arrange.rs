//! Which rows the "Video editing" page shows, and in what order: the edits being worked on and
//! the exported ones in the chosen order, the archived ones apart, after them.

use vuna_videoedit::{EditState, Listed};

/// The orders of the page. The numbers are what the settings file keeps (0 is the default, the
/// newest work first), and `menu_index` is the index the sort menu knows the order by
/// (`SortNames` in `sorts.slint`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EditSort {
    /// Last edited, newest first.
    #[default]
    Newest,
    Oldest,
    NameAsc,
    NameDesc,
    /// Being edited first, then exported.
    StateAsc,
    /// Exported first, then being edited.
    StateDesc,
}

const ALL: [EditSort; 6] = [
    EditSort::Newest,
    EditSort::Oldest,
    EditSort::NameAsc,
    EditSort::NameDesc,
    EditSort::StateAsc,
    EditSort::StateDesc,
];

impl EditSort {
    pub(crate) fn code(self) -> i32 {
        self as i32
    }

    /// The order a saved number stands for (anything unknown is the default).
    pub(crate) fn from_code(code: i32) -> EditSort {
        usize::try_from(code)
            .ok()
            .and_then(|i| ALL.get(i))
            .copied()
            .unwrap_or_default()
    }

    /// The index of the order in the sort menu.
    pub(crate) fn menu_index(self) -> i32 {
        match self {
            EditSort::Newest => 1,
            EditSort::Oldest => 4,
            EditSort::NameAsc => 0,
            EditSort::NameDesc => 7,
            EditSort::StateAsc => 11,
            EditSort::StateDesc => 12,
        }
    }

    pub(crate) fn from_menu_index(index: i32) -> Option<EditSort> {
        ALL.into_iter().find(|s| s.menu_index() == index)
    }

    /// The criterion, ignoring the direction.
    fn key(self) -> u8 {
        match self {
            EditSort::Newest | EditSort::Oldest => 0,
            EditSort::NameAsc | EditSort::NameDesc => 1,
            EditSort::StateAsc | EditSort::StateDesc => 2,
        }
    }

    fn turned(self) -> EditSort {
        match self {
            EditSort::Newest => EditSort::Oldest,
            EditSort::Oldest => EditSort::Newest,
            EditSort::NameAsc => EditSort::NameDesc,
            EditSort::NameDesc => EditSort::NameAsc,
            EditSort::StateAsc => EditSort::StateDesc,
            EditSort::StateDesc => EditSort::StateAsc,
        }
    }

    /// The order after `picked` was chosen in the menu while `self` was in effect: a click on
    /// the criterion in effect turns it round, another one starts with its usual direction.
    pub(crate) fn after_pick(self, picked: EditSort) -> EditSort {
        if picked.key() == self.key() {
            self.turned()
        } else {
            picked
        }
    }
}

/// The rows of the page.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Arranged {
    pub(crate) active: Vec<Listed>,
    pub(crate) archived: Vec<Listed>,
}

impl Arranged {
    /// Every row in the order shown: the active ones, then the archived ones. A row is named by
    /// its place in this list.
    pub(crate) fn all(&self) -> impl Iterator<Item = &Listed> {
        self.active.iter().chain(&self.archived)
    }
}

fn name_of(l: &Listed) -> String {
    l.entry
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn rank(l: &Listed) -> u8 {
    match l.entry.state {
        EditState::Editing => 0,
        EditState::Exported => 1,
        EditState::Archived => 2,
    }
}

pub(crate) fn arrange(listed: Vec<Listed>, sort: EditSort) -> Arranged {
    let (mut archived, mut active): (Vec<Listed>, Vec<Listed>) = listed
        .into_iter()
        .partition(|l| l.entry.state == EditState::Archived);
    let by_name = |a: &Listed, b: &Listed| {
        crate::folder::natural_cmp(&name_of(a), &name_of(b))
            .then_with(|| a.entry.path.cmp(&b.entry.path))
    };
    // Ties go to the newer work, then to the name, so the order never depends on how the
    // index happened to be written.
    let newest = |a: &Listed, b: &Listed| {
        b.entry
            .modified
            .cmp(&a.entry.modified)
            .then_with(|| by_name(a, b))
    };
    let order = |a: &Listed, b: &Listed| match sort {
        EditSort::Newest => newest(a, b),
        EditSort::Oldest => a
            .entry
            .modified
            .cmp(&b.entry.modified)
            .then_with(|| by_name(a, b)),
        EditSort::NameAsc => by_name(a, b),
        EditSort::NameDesc => by_name(b, a),
        EditSort::StateAsc => rank(a).cmp(&rank(b)).then_with(|| newest(a, b)),
        EditSort::StateDesc => rank(b).cmp(&rank(a)).then_with(|| newest(a, b)),
    };
    active.sort_by(order);
    archived.sort_by(order);
    Arranged { active, archived }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vuna_videoedit::store::IndexEntry;

    fn listed(name: &str, state: EditState, modified: u64) -> Listed {
        Listed {
            entry: IndexEntry {
                path: PathBuf::from(format!("/v/{name}")),
                state,
                modified,
                duration: 100.0,
                kept: 50.0,
                extra: Default::default(),
            },
            exists: true,
        }
    }

    fn names(rows: &[Listed]) -> Vec<String> {
        rows.iter().map(name_of).collect()
    }

    fn sample() -> Vec<Listed> {
        vec![
            listed("b.mp4", EditState::Exported, 30),
            listed("ep10.mp4", EditState::Editing, 10),
            listed("old.mp4", EditState::Archived, 99),
            listed("ep2.mp4", EditState::Editing, 20),
            listed("zz.mp4", EditState::Archived, 5),
        ]
    }

    #[test]
    fn archived_edits_are_apart_whatever_the_order() {
        for sort in ALL {
            let a = arrange(sample(), sort);
            assert_eq!(a.active.len(), 3, "{sort:?}");
            assert!(
                a.active
                    .iter()
                    .all(|l| l.entry.state != EditState::Archived)
            );
            assert_eq!(a.archived.len(), 2);
            assert_eq!(a.all().count(), 5);
        }
    }

    #[test]
    fn newest_first_is_the_default() {
        assert_eq!(EditSort::default(), EditSort::Newest);
        let a = arrange(sample(), EditSort::default());
        assert_eq!(names(&a.active), ["b.mp4", "ep2.mp4", "ep10.mp4"]);
        assert_eq!(names(&a.archived), ["old.mp4", "zz.mp4"]);
        let a = arrange(sample(), EditSort::Oldest);
        assert_eq!(names(&a.active), ["ep10.mp4", "ep2.mp4", "b.mp4"]);
    }

    #[test]
    fn names_go_in_natural_order() {
        let a = arrange(sample(), EditSort::NameAsc);
        assert_eq!(names(&a.active), ["b.mp4", "ep2.mp4", "ep10.mp4"]);
        let a = arrange(sample(), EditSort::NameDesc);
        assert_eq!(names(&a.active), ["ep10.mp4", "ep2.mp4", "b.mp4"]);
    }

    #[test]
    fn state_groups_then_newest() {
        let a = arrange(sample(), EditSort::StateAsc);
        assert_eq!(names(&a.active), ["ep2.mp4", "ep10.mp4", "b.mp4"]);
        let a = arrange(sample(), EditSort::StateDesc);
        assert_eq!(names(&a.active), ["b.mp4", "ep2.mp4", "ep10.mp4"]);
    }

    #[test]
    fn moving_a_row_to_the_archive_changes_the_sections() {
        let mut rows = sample();
        rows[1].entry.state = EditState::Archived;
        let a = arrange(rows, EditSort::Newest);
        assert_eq!(names(&a.active), ["b.mp4", "ep2.mp4"]);
        assert_eq!(names(&a.archived), ["old.mp4", "ep10.mp4", "zz.mp4"]);
    }

    /// The whole round trip of the page's actions on a real store and real sidecars: the row
    /// moves to the archived section and back, a removal only takes it off the list, and a
    /// discard deletes the sidecar too.
    #[test]
    fn archiving_and_bringing_back_move_the_row_between_the_sections() {
        use vuna_videoedit::{EditList, EditStore, Sidecar, sidecar};
        let dir = tempfile::tempdir().unwrap();
        let store = EditStore::with_debounce(
            dir.path().join("data").join("video-edits.json"),
            std::time::Duration::from_secs(3600),
        );
        let make = |name: &str| {
            let video = dir.path().join(name);
            std::fs::write(&video, b"video").unwrap();
            let mut edl = EditList::new(60.0);
            edl.split(20.0);
            edl.set_kept(1, false);
            store.save_now(&video, Sidecar::new(&edl, EditState::Editing));
            video
        };
        let (a, b, c) = (make("a.mp4"), make("b.mp4"), make("c.mp4"));
        let sections = |sort| {
            let arranged = arrange(store.list(), sort);
            (names(&arranged.active), names(&arranged.archived))
        };
        let (active, archived) = sections(EditSort::NameAsc);
        assert_eq!(active, ["a.mp4", "b.mp4", "c.mp4"]);
        assert!(archived.is_empty());

        // Archive: the row leaves the main list at once and is in the archived section.
        store.set_state(&b, EditState::Archived);
        let (active, archived) = sections(EditSort::NameAsc);
        assert_eq!(active, ["a.mp4", "c.mp4"]);
        assert_eq!(archived, ["b.mp4"]);
        assert_eq!(
            sidecar::read(&b).unwrap().unwrap().state,
            EditState::Archived
        );

        // Bring back: it is in the main list again, and newest work is first.
        store.set_state(&b, EditState::Editing);
        let (active, archived) = sections(EditSort::NameAsc);
        assert_eq!(active, ["a.mp4", "b.mp4", "c.mp4"]);
        assert!(archived.is_empty());

        // Remove from the list: gone from the page, the cuts stay next to the video.
        store.forget(&a);
        assert_eq!(sections(EditSort::NameAsc).0, ["b.mp4", "c.mp4"]);
        assert!(sidecar::read(&a).unwrap().is_some());

        // Discard: gone from the page and the cuts are gone; the video is not touched.
        store.discard(&c).unwrap();
        assert_eq!(sections(EditSort::NameAsc).0, ["b.mp4"]);
        assert!(sidecar::read(&c).unwrap().is_none());
        assert_eq!(std::fs::read(&c).unwrap(), b"video");
    }

    #[test]
    fn a_click_on_the_order_in_effect_turns_it_round() {
        assert_eq!(
            EditSort::Newest.after_pick(EditSort::Newest),
            EditSort::Oldest
        );
        assert_eq!(
            EditSort::Oldest.after_pick(EditSort::Newest),
            EditSort::Newest
        );
        assert_eq!(
            EditSort::Newest.after_pick(EditSort::NameAsc),
            EditSort::NameAsc
        );
        assert_eq!(
            EditSort::NameDesc.after_pick(EditSort::NameAsc),
            EditSort::NameAsc
        );
        assert_eq!(
            EditSort::StateAsc.after_pick(EditSort::StateAsc),
            EditSort::StateDesc
        );
    }

    #[test]
    fn the_saved_number_and_the_menu_index_round_trip() {
        for code in 0..6 {
            let s = EditSort::from_code(code);
            assert_eq!(s.code(), code);
            assert_eq!(EditSort::from_menu_index(s.menu_index()), Some(s));
        }
        assert_eq!(EditSort::from_code(-3), EditSort::Newest);
        assert_eq!(EditSort::from_code(99), EditSort::Newest);
        assert_eq!(EditSort::from_menu_index(5), None);
    }
}
