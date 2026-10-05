//! The one list of the chapter panel: each chapter with the favorite scenes that fall in its
//! range under it, or either kind alone.

/// Which marks the panel shows (`panel-marks-view`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarksView {
    All,
    Chapters,
    Favorites,
}

impl MarksView {
    pub fn from_i32(n: i32) -> Self {
        match n {
            1 => MarksView::Chapters,
            2 => MarksView::Favorites,
            _ => MarksView::All,
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            MarksView::All => 0,
            MarksView::Chapters => 1,
            MarksView::Favorites => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkKind {
    Chapter,
    Favorite,
}

/// One row: which chapter or favorite scene (its index in its own list) and how far it is
/// indented (a favorite scene under its chapter is 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MarkRow {
    pub kind: MarkKind,
    pub index: usize,
    pub depth: u8,
}

/// The rows for chapters starting at `chapters` and favorite scenes at `favorites` (seconds; the
/// chapters in order). A favorite scene belongs to the last chapter that starts at or before it,
/// the first chapter when it lies before that one. With no chapters, or when only favorite scenes
/// are shown, they are not indented.
pub fn rows(chapters: &[f64], favorites: &[f64], view: MarksView) -> Vec<MarkRow> {
    let chapter_row = |index| MarkRow {
        kind: MarkKind::Chapter,
        index,
        depth: 0,
    };
    let mut scenes: Vec<usize> = (0..favorites.len()).collect();
    scenes.sort_by(|&a, &b| favorites[a].total_cmp(&favorites[b]));
    let scene_row = |index, depth| MarkRow {
        kind: MarkKind::Favorite,
        index,
        depth,
    };
    match view {
        MarksView::Chapters => (0..chapters.len()).map(chapter_row).collect(),
        MarksView::Favorites => scenes.into_iter().map(|i| scene_row(i, 0)).collect(),
        MarksView::All if chapters.is_empty() => {
            scenes.into_iter().map(|i| scene_row(i, 0)).collect()
        }
        MarksView::All => {
            let mut out = Vec::with_capacity(chapters.len() + favorites.len());
            let mut next = scenes.into_iter().peekable();
            for index in 0..chapters.len() {
                out.push(chapter_row(index));
                let end = chapters.get(index + 1).copied().unwrap_or(f64::INFINITY);
                while let Some(scene) = next.next_if(|&s| favorites[s] < end) {
                    out.push(scene_row(scene, 1));
                }
            }
            out
        }
    }
}

/// Where `kind` number `index` is among `rows`.
pub fn position(rows: &[MarkRow], kind: MarkKind, index: usize) -> Option<usize> {
    rows.iter().position(|r| r.kind == kind && r.index == index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use MarkKind::{Chapter, Favorite};

    fn shape(rows: &[MarkRow]) -> Vec<(MarkKind, usize, u8)> {
        rows.iter().map(|r| (r.kind, r.index, r.depth)).collect()
    }

    #[test]
    fn scenes_sit_under_the_chapter_they_fall_in() {
        let rows = rows(
            &[0.0, 60.0, 120.0],
            &[130.0, 5.0, 60.0, 61.0],
            MarksView::All,
        );
        assert_eq!(
            shape(&rows),
            [
                (Chapter, 0, 0),
                (Favorite, 1, 1),
                (Chapter, 1, 0),
                (Favorite, 2, 1),
                (Favorite, 3, 1),
                (Chapter, 2, 0),
                (Favorite, 0, 1),
            ]
        );
    }

    #[test]
    fn a_scene_before_the_first_chapter_goes_under_it() {
        let rows = rows(&[0.9, 60.0], &[0.2], MarksView::All);
        assert_eq!(
            shape(&rows),
            [(Chapter, 0, 0), (Favorite, 0, 1), (Chapter, 1, 0)]
        );
    }

    #[test]
    fn without_chapters_the_scenes_are_not_indented() {
        let rows = rows(&[], &[9.0, 3.0], MarksView::All);
        assert_eq!(shape(&rows), [(Favorite, 1, 0), (Favorite, 0, 0)]);
    }

    #[test]
    fn one_kind_alone_is_flat() {
        let chapters = [0.0, 60.0];
        let scenes = [10.0, 70.0];
        assert_eq!(
            shape(&rows(&chapters, &scenes, MarksView::Chapters)),
            [(Chapter, 0, 0), (Chapter, 1, 0)]
        );
        assert_eq!(
            shape(&rows(&chapters, &scenes, MarksView::Favorites)),
            [(Favorite, 0, 0), (Favorite, 1, 0)]
        );
        assert!(rows(&chapters, &[], MarksView::Favorites).is_empty());
    }

    #[test]
    fn finds_a_mark_among_the_rows() {
        let rows = rows(&[0.0, 60.0], &[70.0], MarksView::All);
        assert_eq!(position(&rows, Favorite, 0), Some(2));
        assert_eq!(position(&rows, Chapter, 1), Some(1));
        assert_eq!(position(&rows, Chapter, 2), None);
    }

    #[test]
    fn view_codes_round_trip() {
        for view in [MarksView::All, MarksView::Chapters, MarksView::Favorites] {
            assert_eq!(MarksView::from_i32(view.to_i32()), view);
        }
    }
}
