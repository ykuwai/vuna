//! Default names of chapters and favorite scenes ("Chapter 3", "Favorite scene 2").
//!
//! A default name is never stored: an unnamed row keeps no title and every list, tooltip and
//! tool numbers the rows in the order they are shown, so adding or removing one in the middle
//! renumbers the rest. A title is stored only when the user chose one.

/// The words a default name has been stored with, in the languages the app has had. Older
/// versions saved the shown default ("お気に入りシーン 2") as the title when a rename field was
/// accepted without a change.
const DEFAULT_WORDS: &[&str] = &[
    "Chapter",
    "チャプター",
    "Favorite scene",
    "お気に入りシーン",
];

/// Whether `title` has the shape of a default name: one of the default words, a space and a
/// number.
pub fn is_default_title(title: &str) -> bool {
    let title = title.trim();
    DEFAULT_WORDS.iter().any(|word| {
        title
            .strip_prefix(word)
            .and_then(|rest| rest.strip_prefix(' '))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// The title to keep for what was typed or stored: `None` for nothing, blank text or a default
/// name (the row is unnamed then), else the text without surrounding blanks.
pub fn explicit_title(title: &str) -> Option<&str> {
    let title = title.trim();
    (!title.is_empty() && !is_default_title(title)).then_some(title)
}

/// [`explicit_title`] of a stored title, for reading rows that older versions wrote.
pub fn stored_title(title: Option<String>) -> Option<String> {
    title.and_then(|t| explicit_title(&t).map(str::to_owned))
}

/// The name to show: the title if there is one (library titles are already cleaned by
/// [`stored_title`]; a chapter of the file keeps whatever the file calls it), else `word` and
/// the 1-based `number` of the row in the list it is shown in.
pub fn display_title(title: Option<&str>, word: &str, number: usize) -> String {
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_owned(),
        None => format!("{word} {number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names_are_recognized_in_either_language() {
        for t in [
            "Chapter 2",
            "チャプター 12",
            "Favorite scene 1",
            "お気に入りシーン 2",
            " お気に入りシーン 30 ",
        ] {
            assert!(is_default_title(t), "{t}");
        }
        for t in [
            "",
            "Chapter",
            "Chapter 2b",
            "Chapter  2",
            "Chapter -2",
            "お気に入りシーン",
            "お気に入りシーン 2 とても良い",
            "My chapter 2",
            "第2章",
        ] {
            assert!(!is_default_title(t), "{t}");
        }
    }

    #[test]
    fn a_kept_title_is_the_users_own() {
        assert_eq!(explicit_title("  Opening "), Some("Opening"));
        assert_eq!(explicit_title("   "), None);
        assert_eq!(explicit_title("お気に入りシーン 2"), None);
        assert_eq!(explicit_title("Chapter 7"), None);
    }

    #[test]
    fn unnamed_rows_are_numbered_in_the_order_shown() {
        let titles = [None, Some("Intro"), None, None];
        let shown: Vec<String> = titles
            .iter()
            .enumerate()
            .map(|(i, t)| display_title(*t, "お気に入りシーン", i + 1))
            .collect();
        assert_eq!(
            shown,
            [
                "お気に入りシーン 1",
                "Intro",
                "お気に入りシーン 3",
                "お気に入りシーン 4"
            ]
        );
        // A row added between two others takes the next number and moves the later ones on.
        let with_new = [None, Some("Intro"), None, Some("お気に入りシーン 2"), None];
        assert_eq!(
            display_title(with_new[2], "お気に入りシーン", 3),
            "お気に入りシーン 3"
        );
        assert_eq!(
            display_title(with_new[4], "お気に入りシーン", 5),
            "お気に入りシーン 5"
        );
    }
}
