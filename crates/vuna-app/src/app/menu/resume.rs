//! The "play" rows of a video that is not playing yet, as one pure function: with a saved
//! position worth resuming (`vuna_core::resume_position`) the plain "Play" gives way to two
//! explicit rows, "Continue from 12:34" and "Play from the beginning"; without one it stays.

use super::MenuAction;
use super::target::{hinted, item};
use crate::ContextItem;
use vuna_core::Clock;

/// `play` are the rows the menu opens with (Play, Play in a new tab, ...); `resume` is the
/// saved position of the video. The time is the row's hint: the menu writes "Continue from
/// {hint}" (`context.slint`), so the wording is translated.
pub(super) fn play_items(resume: Option<f64>, play: &[MenuAction]) -> Vec<ContextItem> {
    let mut items = Vec::new();
    for &action in play {
        match (action, resume) {
            (MenuAction::Play, Some(at)) => {
                items.push(hinted(MenuAction::ContinueFrom, Clock(at).to_string()));
                items.push(item(MenuAction::PlayFromStart));
            }
            _ => items.push(item(action)),
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[ContextItem]) -> Vec<String> {
        items.iter().map(|i| i.action.to_string()).collect()
    }

    #[test]
    fn a_saved_position_replaces_play_with_two_rows() {
        let items = play_items(Some(754.0), &[MenuAction::Play, MenuAction::PlayNewTab]);
        assert_eq!(
            names(&items),
            ["continue-from", "play-from-start", "play-new-tab"]
        );
        assert_eq!(items[0].hint, "12:34");
        assert!(items[1].hint.is_empty());
        let long = play_items(Some(3723.0), &[MenuAction::Play]);
        assert_eq!(long[0].hint, "1:02:03");
    }

    #[test]
    fn without_one_the_menu_is_as_it_was() {
        let items = play_items(None, &[MenuAction::Play, MenuAction::PlayNewTab]);
        assert_eq!(names(&items), ["play", "play-new-tab"]);
        assert!(items.iter().all(|i| i.hint.is_empty()));
        assert!(play_items(None, &[]).is_empty());
        // A menu that has no "Play" row (the video is playing) gets none of the new rows.
        assert!(play_items(Some(100.0), &[]).is_empty());
    }
}
