//! The rows of the menu of a video being played, as one pure function of what the menu needs
//! to know. The groups hold three or four rows each, so the menu reads as four short lists.

use super::MenuAction;
use super::target::{after_line, hinted, item};
use crate::ContextItem;
use crate::keymap::{Action, key_label_compact as key};
use vuna_core::Clock;

/// What the rows of a playing video's menu depend on.
#[derive(Clone, Debug)]
pub(super) struct VideoMenuCtx {
    /// The video floats over a page, so it can be moved into a tab of its own.
    pub overlay: bool,
    pub looping: bool,
    /// "Add to favorites" or its undo, as the video stands.
    pub favorite: MenuAction,
    /// "Not interested" or its undo.
    pub not_interested: MenuAction,
    /// How many copies of the file there are (D-069); the places are listed from two.
    pub copies: usize,
    /// The playhead at the click, for the chapter and favorite scene rows.
    pub time: f64,
    /// The editor is open over the tab's video: it does not go to the play page.
    pub editing: bool,
}

/// The menu of a playing video: inside the video, this scene, this video, the file.
pub(super) fn video_menu_items(ctx: &VideoMenuCtx) -> Vec<ContextItem> {
    let at = Clock(ctx.time).to_string();
    let mut items = vec![
        ContextItem {
            checked: ctx.looping,
            ..hinted(MenuAction::Loop, key(Action::LoopToggle))
        },
        hinted(MenuAction::Chapter, at.clone()),
        hinted(MenuAction::FavoriteScene, at),
        hinted(MenuAction::Cast, key(Action::CastToggle)),
        ContextItem {
            separator: true,
            ..hinted(MenuAction::CopyFrame, key(Action::CopyFrame))
        },
        hinted(MenuAction::SaveFrame, key(Action::SaveFrame)),
        hinted(MenuAction::Thumbnail, key(Action::ThumbnailHere)),
        ContextItem {
            separator: true,
            ..hinted(ctx.favorite, key(Action::FavoriteToggle))
        },
        item(MenuAction::Playlists),
    ];
    // The pair that moves the video between the play page and a tab of its own (not while
    // the editor is open over the tab's video).
    if ctx.overlay {
        items.push(item(MenuAction::PlayNewTab));
    } else if !ctx.editing {
        items.push(item(MenuAction::WatchOnPage));
    }
    items.push(item(ctx.not_interested));
    items.push(after_line(MenuAction::RenameFile));
    items.push(hinted(MenuAction::CopyPath, key(Action::CopyPath)));
    items.push(item(MenuAction::Reveal));
    if ctx.copies >= 2 {
        items.push(item(MenuAction::Locations));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(overlay: bool, copies: usize) -> VideoMenuCtx {
        VideoMenuCtx {
            overlay,
            looping: false,
            favorite: MenuAction::Favorite,
            not_interested: MenuAction::NotInterested,
            copies,
            time: 83.0,
            editing: false,
        }
    }

    fn groups(items: &[ContextItem]) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        for i in items {
            if i.separator || out.is_empty() {
                out.push(Vec::new());
            }
            out.last_mut().unwrap().push(i.action.to_string());
        }
        out
    }

    #[test]
    fn video_menu_groups_hold_three_to_five_rows() {
        for overlay in [false, true] {
            for copies in [0, 1, 2, 5] {
                let items = video_menu_items(&ctx(overlay, copies));
                assert!(!items[0].separator, "no divider above the first row");
                let g = groups(&items);
                assert_eq!(g.len(), 4, "overlay {overlay} copies {copies}");
                for (n, group) in g.iter().enumerate() {
                    assert!(
                        (3..=5).contains(&group.len()),
                        "group {n} of overlay {overlay} copies {copies}: {group:?}"
                    );
                }
                let all: Vec<_> = g.concat();
                for gone in ["copy-time", "edit-video", "copy-name"] {
                    assert!(!all.contains(&gone.to_owned()), "{gone} is gone");
                }
                let expected = 14 + usize::from(copies >= 2);
                assert_eq!(items.len(), expected);
                assert_eq!(all.contains(&"play-new-tab".to_owned()), overlay);
                assert_eq!(all.contains(&"watch-on-page".to_owned()), !overlay);
                let editing = video_menu_items(&VideoMenuCtx {
                    editing: true,
                    ..ctx(overlay, copies)
                });
                let offered = editing.iter().any(|i| i.action == "watch-on-page");
                assert!(!offered, "not while editing");
                assert_eq!(all.contains(&"locations".to_owned()), copies >= 2);
            }
        }
    }

    #[test]
    fn the_rows_keep_their_order_and_hints() {
        let items = video_menu_items(&ctx(true, 2));
        assert_eq!(
            groups(&items),
            [
                vec!["loop", "chapter", "favorite-scene", "cast"],
                vec!["copy-frame", "save-frame", "thumbnail"],
                vec!["favorite", "playlists", "play-new-tab", "not-interested"],
                vec!["rename-file", "copy-path", "reveal", "locations"],
            ]
        );
        assert_eq!(items[7].hint, key(Action::FavoriteToggle));
        assert_eq!(items[1].hint, "1:23");
        assert_eq!(items[4].hint, key(Action::CopyFrame));
        assert_eq!(items[5].hint, key(Action::SaveFrame));
        assert_eq!(items[0].hint, key(Action::LoopToggle));
    }

    #[test]
    fn the_undo_rows_and_the_loop_check_follow_the_state() {
        let items = video_menu_items(&VideoMenuCtx {
            looping: true,
            favorite: MenuAction::Unfavorite,
            not_interested: MenuAction::Interested,
            ..ctx(false, 0)
        });
        assert!(items[0].checked);
        assert_eq!(items[7].hint, key(Action::FavoriteToggle));
        let a: Vec<_> = items.iter().map(|i| i.action.to_string()).collect();
        assert!(a.contains(&"unfavorite".to_owned()) && a.contains(&"interested".to_owned()));
        assert!(!a.contains(&"favorite".to_owned()));
    }
}
