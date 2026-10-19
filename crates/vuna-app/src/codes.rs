//! The integers the Slint side sends and receives, as enums. They exist only at the border:
//! callbacks convert with `from_i32` on the way in and properties with `to_i32` on the way out,
//! so everything in between can `match` exhaustively. The numbers themselves are part of the
//! `.slint` files and must not change here.

/// A row or index the UI sent as an `int`: `None` for a negative one (the UI's "nothing").
pub(crate) fn idx(i: i32) -> Option<usize> {
    usize::try_from(i).ok()
}

/// Defines an enum whose values are named by the strings the UI sends and expects (the menu's
/// actions, the palette's commands): `as_str` gives back exactly the text that came in, and
/// `FromStr` fails for any other text, which callers ignore.
macro_rules! named_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum $name {
            $($variant),*
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),*
                }
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = ();

            fn from_str(text: &str) -> Result<Self, ()> {
                Self::ALL.iter().copied().find(|v| v.as_str() == text).ok_or(())
            }
        }
    };
}

pub(crate) use named_enum;

/// Which list of cards a card belongs to (the `section` of a card on Home, in the side panel
/// and in a drag). Folder sections on Home count up from 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    /// Home's "recently watched" row (-1).
    Recent,
    /// The grid of the page being shown (-2).
    PageGrid,
    /// The Library page's queue strip (-3).
    Queue,
    /// Home's "next episodes" row (-4). Plays from the start (D-044).
    NextUp,
    /// The side panel's "same folder" rows (-10).
    PanelFolder,
    /// The side panel's queue rows (-12).
    PanelQueue,
    /// A file dragged in from another app: no card behind it (-99).
    Outside,
    /// The n-th folder section on Home.
    Folder(usize),
}

impl Section {
    pub fn from_i32(n: i32) -> Option<Self> {
        Some(match n {
            -1 => Section::Recent,
            -2 => Section::PageGrid,
            -3 => Section::Queue,
            -4 => Section::NextUp,
            -10 => Section::PanelFolder,
            -12 => Section::PanelQueue,
            -99 => Section::Outside,
            n => Section::Folder(idx(n)?),
        })
    }

    pub fn to_i32(self) -> i32 {
        match self {
            Section::Recent => -1,
            Section::PageGrid => -2,
            Section::Queue => -3,
            Section::NextUp => -4,
            Section::PanelFolder => -10,
            Section::PanelQueue => -12,
            Section::Outside => -99,
            Section::Folder(n) => n as i32,
        }
    }
}

/// A card as the UI names it: its section and its place in it. The UI takes the text
/// (`PreviewState.key`) and compares it with the one it builds itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CardKey {
    pub section: Section,
    pub index: usize,
}

impl CardKey {
    pub fn to_key(self) -> String {
        format!("{}:{}", self.section.to_i32(), self.index)
    }
}

/// The lists of the player's side panel (`panel-tab`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelList {
    /// The videos in the same folder, or in the playlist the video was started from.
    Folder,
    Chapters,
    Queue,
    /// The scenes the user marked in the video, beside its chapters.
    FavoriteScenes,
}

impl PanelList {
    pub fn from_i32(n: i32) -> Option<Self> {
        match n {
            0 => Some(PanelList::Folder),
            1 => Some(PanelList::Chapters),
            2 => Some(PanelList::Queue),
            3 => Some(PanelList::FavoriteScenes),
            _ => None,
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            PanelList::Folder => 0,
            PanelList::Chapters => 1,
            PanelList::Queue => 2,
            PanelList::FavoriteScenes => 3,
        }
    }
}

/// The pages of the player's settings menu (`settings-page`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsPage {
    /// The list of the other pages.
    Main,
    Speed,
    Audio,
    Subtitles,
    /// The video editor's speed for a held period (page 4 is the devices, not listed here).
    HoldSpeed,
}

impl SettingsPage {
    pub fn from_i32(n: i32) -> Option<Self> {
        match n {
            0 => Some(SettingsPage::Main),
            1 => Some(SettingsPage::Speed),
            2 => Some(SettingsPage::Audio),
            3 => Some(SettingsPage::Subtitles),
            5 => Some(SettingsPage::HoldSpeed),
            _ => None,
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            SettingsPage::Main => 0,
            SettingsPage::Speed => 1,
            SettingsPage::Audio => 2,
            SettingsPage::Subtitles => 3,
            SettingsPage::HoldSpeed => 5,
        }
    }
}

/// The window edge or corner a resize handle grabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResizeEdge {
    East,
    North,
    NorthEast,
    NorthWest,
    South,
    SouthEast,
    SouthWest,
    West,
}

impl ResizeEdge {
    pub fn from_i32(n: i32) -> Option<Self> {
        match n {
            0 => Some(ResizeEdge::East),
            1 => Some(ResizeEdge::North),
            2 => Some(ResizeEdge::NorthEast),
            3 => Some(ResizeEdge::NorthWest),
            4 => Some(ResizeEdge::South),
            5 => Some(ResizeEdge::SouthEast),
            6 => Some(ResizeEdge::SouthWest),
            7 => Some(ResizeEdge::West),
            _ => None,
        }
    }
}

/// What dropping the files being dragged over the window would do (`drop-mode`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropMode {
    Play,
    /// Add the folders to the sidebar.
    AddFolders,
    /// Open a folder that is in the sidebar already.
    OpenFolder,
    /// Add the videos to the playlist on screen.
    AddToPlaylist,
}

impl DropMode {
    pub fn to_i32(self) -> i32 {
        match self {
            DropMode::Play => 0,
            DropMode::AddFolders => 1,
            DropMode::OpenFolder => 2,
            DropMode::AddToPlaylist => 3,
        }
    }
}

/// The sort chips of the duplicates page (`DupeState.sort`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DupeSort {
    /// By what can be freed.
    #[default]
    Freeable,
    ByName,
}

impl DupeSort {
    /// Anything but the name chip is the default order.
    pub fn from_i32(n: i32) -> Self {
        if n == 1 {
            DupeSort::ByName
        } else {
            DupeSort::Freeable
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            DupeSort::Freeable => 0,
            DupeSort::ByName => 1,
        }
    }
}

/// Which kinds the duplicates page lists (`DupeState.filter`, D-132).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DupeFilter {
    #[default]
    All,
    Videos,
    Photos,
}

impl DupeFilter {
    /// Anything unknown is "all".
    pub fn from_i32(n: i32) -> Self {
        match n {
            1 => DupeFilter::Videos,
            2 => DupeFilter::Photos,
            _ => DupeFilter::All,
        }
    }

    pub fn to_i32(self) -> i32 {
        match self {
            DupeFilter::All => 0,
            DupeFilter::Videos => 1,
            DupeFilter::Photos => 2,
        }
    }

    /// Whether photos are in view, so the scan has to look at them.
    pub fn shows_photos(self) -> bool {
        self != DupeFilter::Videos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dupe_filter_round_trips_and_defaults_to_all() {
        for f in [DupeFilter::All, DupeFilter::Videos, DupeFilter::Photos] {
            assert_eq!(DupeFilter::from_i32(f.to_i32()), f);
        }
        assert_eq!(DupeFilter::from_i32(9), DupeFilter::All);
        assert!(DupeFilter::All.shows_photos() && !DupeFilter::Videos.shows_photos());
    }

    #[test]
    fn sections_round_trip() {
        for n in [-1, -2, -3, -4, -10, -12, -99, 0, 1, 7] {
            assert_eq!(Section::from_i32(n).map(Section::to_i32), Some(n));
        }
        for n in [-5, -11, -100] {
            assert_eq!(Section::from_i32(n), None);
        }
    }

    #[test]
    fn card_keys_keep_the_ui_spelling() {
        let key = CardKey {
            section: Section::PanelQueue,
            index: 3,
        };
        assert_eq!(key.to_key(), "-12:3");
        let folder = CardKey {
            section: Section::Folder(2),
            index: 0,
        };
        assert_eq!(folder.to_key(), "2:0");
    }

    #[test]
    fn panel_lists_settings_pages_and_edges_round_trip() {
        for n in 0..4 {
            assert_eq!(PanelList::from_i32(n).map(PanelList::to_i32), Some(n));
        }
        assert_eq!(PanelList::from_i32(4), None);
        for n in 0..4 {
            assert_eq!(SettingsPage::from_i32(n).map(SettingsPage::to_i32), Some(n));
        }
        assert_eq!(SettingsPage::from_i32(4), None);
        assert_eq!(SettingsPage::from_i32(5), Some(SettingsPage::HoldSpeed));
        assert_eq!(ResizeEdge::from_i32(7), Some(ResizeEdge::West));
        assert_eq!(ResizeEdge::from_i32(8), None);
    }

    #[test]
    fn dupe_sort_is_the_name_chip_only_for_one() {
        assert_eq!(DupeSort::from_i32(1), DupeSort::ByName);
        assert_eq!(DupeSort::from_i32(0), DupeSort::Freeable);
        assert_eq!(DupeSort::from_i32(5), DupeSort::Freeable);
    }
}
