//! The actions a key can run: each one with its stable id, where it applies, the group it is
//! listed under in the shortcut sheet, and the keys it has out of the box (D-102).
//!
//! Esc, Enter and Tab are not actions. They close and move through whatever is in front, and
//! stay hard-wired (see `reserved`). The labels the sheet shows are translated in
//! `ui/shortcuts.slint`; a test there keeps that list in step with this one.

use super::chord::KeyChord;
use crate::codes::named_enum;

named_enum! {
    /// An action with a stable id: what `keymap.json` and the shortcut sheet call it.
    Action {
        PlayPause = "play-pause",
        SpeedDown = "speed-down",
        SpeedUp = "speed-up",
        SpeedNormal = "speed-normal",
        FrameBack = "frame-back",
        FrameForward = "frame-forward",
        NextVideo = "next-video",
        PrevVideo = "prev-video",
        SeekBack10 = "seek-back-10",
        SeekForward10 = "seek-forward-10",
        SeekBack5 = "seek-back-5",
        SeekForward5 = "seek-forward-5",
        SeekBack60 = "seek-back-60",
        SeekForward60 = "seek-forward-60",
        SeekStart = "seek-start",
        SeekEnd = "seek-end",
        ChapterPrev = "chapter-prev",
        ChapterNext = "chapter-next",
        ChapterAdd = "chapter-add",
        AbLoop = "ab-loop",
        AbLoopClear = "ab-loop-clear",
        LoopToggle = "loop-toggle",
        SeekPercent0 = "seek-percent-0",
        SeekPercent1 = "seek-percent-1",
        SeekPercent2 = "seek-percent-2",
        SeekPercent3 = "seek-percent-3",
        SeekPercent4 = "seek-percent-4",
        SeekPercent5 = "seek-percent-5",
        SeekPercent6 = "seek-percent-6",
        SeekPercent7 = "seek-percent-7",
        SeekPercent8 = "seek-percent-8",
        SeekPercent9 = "seek-percent-9",
        VolumeUp = "volume-up",
        VolumeDown = "volume-down",
        Mute = "mute",
        SubtitlesToggle = "subtitles-toggle",
        SubtitleTrackNext = "subtitle-track-next",
        SubtitleBigger = "subtitle-bigger",
        SubtitleSmaller = "subtitle-smaller",
        AudioTrackNext = "audio-track-next",
        SubtitleDelayEarlier = "subtitle-delay-earlier",
        SubtitleDelayLater = "subtitle-delay-later",
        SubtitleDelayReset = "subtitle-delay-reset",
        AudioDelayEarlier = "audio-delay-earlier",
        AudioDelayLater = "audio-delay-later",
        AudioDelayReset = "audio-delay-reset",
        NewTab = "new-tab",
        CloseTab = "close-tab",
        ReopenTab = "reopen-tab",
        TabNext = "tab-next",
        TabPrev = "tab-prev",
        GoTab1 = "go-tab-1",
        GoTab2 = "go-tab-2",
        GoTab3 = "go-tab-3",
        GoTab4 = "go-tab-4",
        GoTab5 = "go-tab-5",
        GoTab6 = "go-tab-6",
        GoTab7 = "go-tab-7",
        GoTab8 = "go-tab-8",
        GoTab9 = "go-tab-9",
        TabSwitcher = "tab-switcher",
        NewWindow = "new-window",
        CloseWindow = "close-window",
        GoHome = "go-home",
        HistoryBack = "history-back",
        HistoryForward = "history-forward",
        FolderUp = "folder-up",
        OpenFile = "open-file",
        Fullscreen = "fullscreen",
        PipToggle = "pip-toggle",
        MiniPlayer = "mini-player",
        Theater = "theater",
        CastToggle = "cast-toggle",
        ZoomIn = "zoom-in",
        ZoomOut = "zoom-out",
        ZoomReset = "zoom-reset",
        SidebarToggle = "sidebar-toggle",
        ThemeToggle = "theme-toggle",
        BookmarkAdd = "bookmark-add",
        FavoriteToggle = "favorite-toggle",
        CopyFrame = "copy-frame",
        SaveFrame = "save-frame",
        ThumbnailHere = "thumbnail-here",
        CopyPath = "copy-path",
        SearchFocus = "search-focus",
        CommandPalette = "command-palette",
        Settings = "settings",
        ShortcutsHelp = "shortcuts-help",
        ShortcutsEdit = "shortcuts-edit",
        PhotoNext = "photo-next",
        PhotoPrev = "photo-prev",
        PhotoFirst = "photo-first",
        PhotoLast = "photo-last",
        PhotoZoomIn = "photo-zoom-in",
        PhotoZoomOut = "photo-zoom-out",
        PhotoFit = "photo-fit",
        PhotoFill = "photo-fill",
        PhotoPanUp = "photo-pan-up",
        PhotoPanDown = "photo-pan-down",
        PhotoPanLeft = "photo-pan-left",
        PhotoPanRight = "photo-pan-right",
        PhotoPlay = "photo-play",
        PhotoSlideshow = "photo-slideshow",
        PhotoFavorite = "photo-favorite",
        PhotoCopy = "photo-copy",
        PhotoOpenExternal = "photo-open-external",
        PhotoReveal = "photo-reveal",
        PhotoInfo = "photo-info",
        PhotoEdit = "photo-edit",
        ScrollPageUp = "scroll-page-up",
        ScrollPageDown = "scroll-page-down",
        ScrollTop = "scroll-top",
        ScrollBottom = "scroll-bottom",
        ScrollLineUp = "scroll-line-up",
        ScrollLineDown = "scroll-line-down",
        SelectAll = "select-all",
        TileLeft = "tile-left",
        TileRight = "tile-right",
        TileUp = "tile-up",
        TileDown = "tile-down",
        TileExtendLeft = "tile-extend-left",
        TileExtendRight = "tile-extend-right",
        TileExtendUp = "tile-extend-up",
        TileExtendDown = "tile-extend-down",
        TileToggle = "tile-toggle",
        TileRange = "tile-range",
        EditToggle = "edit-toggle",
        EditSplit = "edit-split",
        EditRemove = "edit-remove",
        EditKeepOnly = "edit-keep-only",
        EditInvert = "edit-invert",
        EditStartHere = "edit-start-here",
        EditEndHere = "edit-end-here",
        EditPaste = "edit-paste",
        EditUndo = "edit-undo",
        EditRedo = "edit-redo",
        EditPreview = "edit-preview",
        EditPlayOriginal = "edit-play-original",
    }
}

/// Where an action works. Two actions only compete for a key when their scopes overlap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// On Home and over a video.
    Global,
    /// Only while a video tab is in front.
    Video,
    /// Only while a photo tab is in front (D-119).
    Photo,
    /// While a video tab or a photo tab is in front.
    Viewer,
    /// While the item in front has a sequence to walk (a photo tab, or the viewer over a page,
    /// whether the item is a photo or a video): the keys that go to the next and the previous
    /// item. A video tab on its own has none. Where a key is also a video's, the video's wins
    /// (see [`Scope::priority`]).
    Sequence,
    /// Only while a browse tab (Home, a folder, a search ...) is in front.
    Browse,
    /// Only while the video editor is open over a video tab (phase E4). Its keys must differ from
    /// the video's, which keep working while editing.
    Edit,
    /// While a play page is in front, or the mini player is up over a page: the play page's
    /// own keys (I, the mini player).
    Play,
}

impl Scope {
    pub fn overlaps(self, other: Scope) -> bool {
        use Scope::*;
        match (self, other) {
            (Global, _) | (_, Global) => true,
            // A video's keys and a photo's never meet: one tab is in front.
            (Video, Photo) | (Photo, Video) => false,
            (Viewer, Video | Photo | Viewer) | (Video | Photo, Viewer) => true,
            (Browse, Viewer) | (Viewer, Browse) => false,
            (Edit, Video | Viewer) | (Video | Viewer, Edit) => true,
            (Edit, Photo | Browse) | (Photo | Browse, Edit) => false,
            // The sequence's keys give way to a video's when both are bound to a key, so they
            // do not compete with them; they do with a photo's and with the viewer's, which
            // stay in front together with them.
            (Sequence, Video) | (Video, Sequence) => false,
            (Sequence, Browse | Edit) | (Browse | Edit, Sequence) => false,
            (Sequence, Photo | Viewer | Sequence) | (Photo | Viewer, Sequence) => true,
            // A play page shows a video, a photo or a song, and the mini player stands over a
            // page; the editor is never open there (it opens in a tab of its own).
            (Play, Edit) | (Edit, Play) => false,
            (Play, _) | (_, Play) => true,
            (a, b) => a == b,
        }
    }
}

impl Scope {
    /// Which of two actions on the same key runs when both apply: the lower number. Actions of
    /// the same priority keep the order of [`Action::ALL`]. A video's keys come after the
    /// page's, the photo's and the global ones (as they always did, so a keymap written by hand
    /// resolves as it did), and the sequence's after the video's: Right, L, J, Space, Home, End,
    /// Shift+N and Shift+P belong to the video while one plays over a page, and only the keys
    /// the video does not have (Page Up, Page Down, N, P) go on to the next and the previous
    /// item.
    pub fn priority(self) -> u8 {
        match self {
            Scope::Video => 1,
            Scope::Sequence => 2,
            _ => 0,
        }
    }
}

/// The headings of the shortcut sheet, in the order they are listed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Playback,
    Seek,
    Volume,
    Subtitles,
    Tabs,
    Screen,
    /// The photo viewer's keys (D-119).
    Photo,
    /// The video editor's keys (phase E4).
    Edit,
    Other,
}

impl Group {
    pub const ALL: [Group; 9] = [
        Group::Playback,
        Group::Seek,
        Group::Volume,
        Group::Subtitles,
        Group::Tabs,
        Group::Screen,
        Group::Photo,
        Group::Edit,
        Group::Other,
    ];

    pub fn index(self) -> usize {
        Group::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }
}

/// A run of actions the sheet shows as one row (the digits), which cannot be changed one by one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// `0` to `9`: jump to 0% to 90%.
    SeekPercent,
    /// `Mod+1` to `Mod+9`: the n-th tab.
    GoTab,
}

impl Family {
    pub const ALL: [Family; 2] = [Family::SeekPercent, Family::GoTab];

    pub fn id(self) -> &'static str {
        match self {
            Family::SeekPercent => "seek-percent",
            Family::GoTab => "go-tab",
        }
    }

    pub fn members(self) -> Vec<Action> {
        Action::ALL
            .iter()
            .copied()
            .filter(|a| a.family() == Some(self))
            .collect()
    }
}

/// What decides whether an action can run right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ctx {
    /// A video is in front: a video tab, or a video playing in the viewer over a page.
    pub has_media: bool,
    /// A photo is in front: a photo tab, or the viewer over a page showing a photo. A video in
    /// the viewer is not one (`has_media` is true then).
    pub photo: bool,
    /// The item in front has a sequence to walk: a photo tab, or the viewer over a page whether
    /// it shows a photo or a video. A video tab on its own has none.
    pub sequence: bool,
    /// A browse tab is in front and nothing is over it: the page's own keys (scrolling, the
    /// cards) work.
    pub showing_home: bool,
    /// Back and forward step through the page history. For now that is whenever the page's own
    /// keys work; a video that is a layer of the page will keep it on while it is open.
    pub page_history: bool,
    /// The browse tab shows a folder that has one above it (within the sidebar's folders).
    pub folder_up: bool,
    /// The video editor is open over the video tab in front.
    pub editing: bool,
    /// A play page is in front, or the mini player is up over a page.
    pub play: bool,
}

impl Action {
    pub fn scope(self) -> Scope {
        use Action as A;
        match self {
            A::PlayPause
            | A::SpeedDown
            | A::SpeedUp
            | A::SpeedNormal
            | A::FrameBack
            | A::FrameForward
            | A::NextVideo
            | A::PrevVideo
            | A::SeekBack10
            | A::SeekForward10
            | A::SeekBack5
            | A::SeekForward5
            | A::SeekBack60
            | A::SeekForward60
            | A::SeekStart
            | A::SeekEnd
            | A::ChapterPrev
            | A::ChapterNext
            | A::ChapterAdd
            | A::AbLoop
            | A::AbLoopClear
            | A::LoopToggle
            | A::VolumeUp
            | A::VolumeDown
            | A::Mute
            | A::SubtitlesToggle
            | A::SubtitleTrackNext
            | A::SubtitleBigger
            | A::SubtitleSmaller
            | A::AudioTrackNext
            | A::SubtitleDelayEarlier
            | A::SubtitleDelayLater
            | A::SubtitleDelayReset
            | A::AudioDelayEarlier
            | A::AudioDelayLater
            | A::AudioDelayReset
            | A::BookmarkAdd
            | A::FavoriteToggle
            | A::SaveFrame
            | A::ThumbnailHere
            | A::PipToggle
            | A::CastToggle
            | A::EditToggle => Scope::Video,
            A::EditSplit
            | A::EditRemove
            | A::EditKeepOnly
            | A::EditInvert
            | A::EditStartHere
            | A::EditEndHere
            | A::EditPaste
            | A::EditUndo
            | A::EditRedo
            | A::EditPreview
            | A::EditPlayOriginal => Scope::Edit,
            A::Fullscreen => Scope::Viewer,
            A::MiniPlayer | A::Theater => Scope::Play,
            A::PhotoNext | A::PhotoPrev | A::PhotoFirst | A::PhotoLast => Scope::Sequence,
            A::PhotoZoomIn
            | A::PhotoZoomOut
            | A::PhotoFit
            | A::PhotoFill
            | A::PhotoPanUp
            | A::PhotoPanDown
            | A::PhotoPanLeft
            | A::PhotoPanRight
            | A::PhotoPlay
            | A::PhotoSlideshow
            | A::PhotoFavorite
            | A::PhotoCopy
            | A::PhotoOpenExternal
            | A::PhotoReveal
            | A::PhotoInfo
            | A::PhotoEdit => Scope::Photo,
            A::HistoryBack
            | A::HistoryForward
            | A::FolderUp
            | A::ScrollPageUp
            | A::ScrollPageDown
            | A::ScrollTop
            | A::ScrollBottom
            | A::ScrollLineUp
            | A::ScrollLineDown
            | A::SelectAll
            | A::TileLeft
            | A::TileRight
            | A::TileUp
            | A::TileDown
            | A::TileExtendLeft
            | A::TileExtendRight
            | A::TileExtendUp
            | A::TileExtendDown
            | A::TileToggle
            | A::TileRange => Scope::Browse,
            a if a.family() == Some(Family::SeekPercent) => Scope::Video,
            _ => Scope::Global,
        }
    }

    pub fn group(self) -> Group {
        use Action as A;
        match self {
            A::PlayPause
            | A::SpeedDown
            | A::SpeedUp
            | A::SpeedNormal
            | A::FrameBack
            | A::FrameForward
            | A::NextVideo
            | A::PrevVideo
            | A::AbLoop
            | A::AbLoopClear
            | A::LoopToggle => Group::Playback,
            A::SeekBack10
            | A::SeekForward10
            | A::SeekBack5
            | A::SeekForward5
            | A::SeekBack60
            | A::SeekForward60
            | A::SeekStart
            | A::SeekEnd
            | A::ChapterPrev
            | A::ChapterNext
            | A::ChapterAdd => Group::Seek,
            A::VolumeUp | A::VolumeDown | A::Mute => Group::Volume,
            A::SubtitlesToggle
            | A::SubtitleTrackNext
            | A::SubtitleBigger
            | A::SubtitleSmaller
            | A::AudioTrackNext
            | A::SubtitleDelayEarlier
            | A::SubtitleDelayLater
            | A::SubtitleDelayReset
            | A::AudioDelayEarlier
            | A::AudioDelayLater
            | A::AudioDelayReset => Group::Subtitles,
            A::NewTab
            | A::CloseTab
            | A::ReopenTab
            | A::TabNext
            | A::TabPrev
            | A::TabSwitcher
            | A::NewWindow
            | A::CloseWindow
            | A::GoHome
            | A::HistoryBack
            | A::HistoryForward
            | A::FolderUp
            | A::OpenFile => Group::Tabs,
            A::Fullscreen
            | A::PipToggle
            | A::MiniPlayer
            | A::Theater
            | A::CastToggle
            | A::ZoomIn
            | A::ZoomOut
            | A::ZoomReset
            | A::SidebarToggle
            | A::ThemeToggle
            | A::ScrollPageUp
            | A::ScrollPageDown
            | A::ScrollTop
            | A::ScrollBottom
            | A::ScrollLineUp
            | A::ScrollLineDown
            | A::TileLeft
            | A::TileRight
            | A::TileUp
            | A::TileDown
            | A::TileExtendLeft
            | A::TileExtendRight
            | A::TileExtendUp
            | A::TileExtendDown
            | A::TileToggle
            | A::TileRange => Group::Screen,
            A::PhotoNext
            | A::PhotoPrev
            | A::PhotoFirst
            | A::PhotoLast
            | A::PhotoZoomIn
            | A::PhotoZoomOut
            | A::PhotoFit
            | A::PhotoFill
            | A::PhotoPanUp
            | A::PhotoPanDown
            | A::PhotoPanLeft
            | A::PhotoPanRight
            | A::PhotoPlay
            | A::PhotoSlideshow
            | A::PhotoFavorite
            | A::PhotoCopy
            | A::PhotoOpenExternal
            | A::PhotoReveal
            | A::PhotoInfo
            | A::PhotoEdit => Group::Photo,
            A::EditToggle
            | A::EditSplit
            | A::EditRemove
            | A::EditKeepOnly
            | A::EditInvert
            | A::EditStartHere
            | A::EditEndHere
            | A::EditPaste
            | A::EditUndo
            | A::EditRedo
            | A::EditPreview
            | A::EditPlayOriginal => Group::Edit,
            A::BookmarkAdd
            | A::FavoriteToggle
            | A::CopyFrame
            | A::SaveFrame
            | A::ThumbnailHere
            | A::CopyPath
            | A::SearchFocus
            | A::CommandPalette
            | A::Settings
            | A::ShortcutsHelp
            | A::ShortcutsEdit
            | A::SelectAll => Group::Other,
            a => match a.family() {
                Some(Family::SeekPercent) => Group::Seek,
                _ => Group::Tabs,
            },
        }
    }

    /// The row of digits is one family each.
    pub fn family(self) -> Option<Family> {
        use Action as A;
        match self {
            A::SeekPercent0
            | A::SeekPercent1
            | A::SeekPercent2
            | A::SeekPercent3
            | A::SeekPercent4
            | A::SeekPercent5
            | A::SeekPercent6
            | A::SeekPercent7
            | A::SeekPercent8
            | A::SeekPercent9 => Some(Family::SeekPercent),
            A::GoTab1
            | A::GoTab2
            | A::GoTab3
            | A::GoTab4
            | A::GoTab5
            | A::GoTab6
            | A::GoTab7
            | A::GoTab8
            | A::GoTab9 => Some(Family::GoTab),
            _ => None,
        }
    }

    /// The action that picks the n-th tab (1 to 9).
    pub fn go_tab(n: u8) -> Option<Action> {
        let id = format!("go-tab-{n}");
        id.parse().ok()
    }

    /// The digit (0 to 9, or 1 to 9) of a member of a family.
    pub fn digit(self) -> Option<u8> {
        let id = self.as_str();
        let n = id
            .strip_prefix("seek-percent-")
            .or(id.strip_prefix("go-tab-"))?;
        n.parse().ok()
    }

    /// The keys it always has besides its own, which cannot be changed (as the sheet writes
    /// them): the editor takes Delete and Backspace in `keys.rs`.
    pub fn fixed_keys(self) -> Option<&'static str> {
        match self {
            Action::EditRemove => Some("Delete / Backspace"),
            _ => None,
        }
    }

    /// Whether the user may give it other keys. The digit rows follow their fixed pattern.
    pub fn rebindable(self) -> bool {
        self.family().is_none()
    }

    /// Whether the action can run with this in front.
    pub fn applies(self, ctx: &Ctx) -> bool {
        match self {
            Action::HistoryBack | Action::HistoryForward => ctx.page_history,
            Action::FolderUp => ctx.showing_home && ctx.folder_up,
            _ => match self.scope() {
                Scope::Video => ctx.has_media,
                Scope::Photo => ctx.photo,
                Scope::Sequence => ctx.sequence,
                Scope::Viewer => ctx.has_media || ctx.photo,
                Scope::Browse => ctx.showing_home,
                Scope::Edit => ctx.has_media && ctx.editing,
                Scope::Play => ctx.play,
                Scope::Global => true,
            },
        }
    }

    /// The keys it has before the user changes anything, as text chords.
    pub fn default_texts(self, mac: bool) -> Vec<String> {
        use Action as A;
        let fixed: &[&str] = match self {
            A::PlayPause => &["K", "Space"],
            A::SpeedDown => &["Less"],
            A::SpeedUp => &["Greater"],
            A::FrameBack => &["Comma"],
            A::FrameForward => &["Period"],
            A::NextVideo => &["Shift+N"],
            A::PrevVideo => &["Shift+P"],
            A::SeekBack10 => &["J"],
            A::SeekForward10 => &["L"],
            A::SeekBack5 => &["Left"],
            A::SeekForward5 => &["Right"],
            A::SeekBack60 => &["BracketLeft"],
            A::SeekForward60 => &["BracketRight"],
            A::SeekStart => &["Home"],
            A::SeekEnd => &["End"],
            A::ChapterPrev if mac => &["Alt+Left"],
            A::ChapterPrev => &["Mod+Left"],
            A::ChapterNext if mac => &["Alt+Right"],
            A::ChapterNext => &["Mod+Right"],
            A::ChapterAdd => &["Shift+B"],
            A::AbLoop => &["R"],
            A::AbLoopClear => &["Shift+R"],
            A::VolumeUp => &["Up"],
            A::VolumeDown => &["Down"],
            A::Mute => &["M"],
            A::SubtitlesToggle => &["C"],
            A::SubtitleTrackNext => &["Shift+C"],
            A::SubtitleBigger => &["Plus"],
            A::SubtitleSmaller => &["Minus"],
            A::AudioTrackNext => &["A"],
            A::SubtitleDelayEarlier => &["Z"],
            A::SubtitleDelayLater => &["Shift+Z"],
            A::AudioDelayEarlier => &["D"],
            A::AudioDelayLater => &["Shift+D"],
            A::SubtitleDelayReset | A::AudioDelayReset | A::LoopToggle | A::CastToggle => &[],
            A::NewTab => &["Mod+T"],
            A::CloseTab => &["Mod+W"],
            A::ReopenTab => &["Mod+Shift+T"],
            A::TabNext => &["Mod+Tab", "Mod+PageDown"],
            A::TabPrev => &["Mod+Shift+Tab", "Mod+PageUp"],
            A::TabSwitcher => &["Mod+Shift+A"],
            A::NewWindow => &["Mod+N"],
            A::CloseWindow => &["Mod+Shift+W"],
            A::GoHome => &["Alt+Home"],
            A::HistoryBack if mac => &["Alt+Left", "Mod+BracketLeft"],
            A::HistoryBack => &["Alt+Left"],
            A::HistoryForward if mac => &["Alt+Right", "Mod+BracketRight"],
            A::HistoryForward => &["Alt+Right"],
            A::FolderUp => &["Alt+Up"],
            A::OpenFile => &["Mod+O"],
            A::Fullscreen => &["F"],
            A::PipToggle => &["Mod+Shift+P"],
            A::MiniPlayer => &["I"],
            A::Theater => &["T"],
            A::ZoomIn => &["Mod+Plus", "Mod+Equal"],
            A::ZoomOut => &["Mod+Minus", "Mod+Underscore"],
            A::ZoomReset => &["Mod+0"],
            A::SidebarToggle => &["Mod+B"],
            A::ThemeToggle => &["Mod+Shift+L"],
            A::BookmarkAdd => &["B"],
            A::FavoriteToggle => &["S"],
            A::CopyFrame => &["Mod+C"],
            A::SaveFrame => &["Mod+S"],
            A::ThumbnailHere => &["Shift+T"],
            A::CopyPath => &["Mod+Shift+C"],
            A::SearchFocus => &["Slash", "Mod+F"],
            A::CommandPalette => &["Mod+K"],
            A::Settings => &["Mod+Comma"],
            A::ShortcutsHelp => &["Question"],
            A::PhotoNext => &["Right", "L", "PageDown", "Space", "N", "Shift+N"],
            A::PhotoPrev => &["Left", "J", "PageUp", "Shift+Space", "P", "Shift+P"],
            A::PhotoFirst => &["Home"],
            A::PhotoLast => &["End"],
            A::PhotoZoomIn => &["Plus", "Equal"],
            A::PhotoZoomOut => &["Minus"],
            A::PhotoFit => &["0"],
            A::PhotoFill => &["2"],
            A::PhotoPanUp => &["Up"],
            A::PhotoPanDown => &["Down"],
            A::PhotoPanLeft => &["Shift+Left"],
            A::PhotoPanRight => &["Shift+Right"],
            A::PhotoPlay => &[],
            A::PhotoSlideshow => &["K"],
            A::PhotoFavorite => &["S"],
            A::PhotoCopy => &["C"],
            A::PhotoOpenExternal => &["Shift+O"],
            A::PhotoReveal => &["Shift+E"],
            A::PhotoInfo => &["Shift+I"],
            A::PhotoEdit => &["E"],
            // Space and Shift+Space are the tile actions' now; they scroll a page where no card
            // has the focus (`keys.rs`).
            A::ScrollPageUp => &["PageUp"],
            A::ScrollPageDown => &["PageDown"],
            A::ScrollTop => &["Home"],
            A::ScrollBottom => &["End"],
            // Up and Down move the focus over the cards (`tile-up`, `tile-down`), which scroll a
            // little where the page has none.
            A::ScrollLineUp | A::ScrollLineDown => &[],
            A::SelectAll => &["Mod+A"],
            A::TileLeft => &["Left"],
            A::TileRight => &["Right"],
            A::TileUp => &["Up"],
            A::TileDown => &["Down"],
            A::TileExtendLeft => &["Shift+Left"],
            A::TileExtendRight => &["Shift+Right"],
            A::TileExtendUp => &["Shift+Up"],
            A::TileExtendDown => &["Shift+Down"],
            A::TileToggle => &["Space"],
            A::TileRange => &["Shift+Space"],
            A::EditToggle => &["E"],
            A::EditSplit => &["X"],
            A::EditStartHere => &["I"],
            A::EditEndHere => &["O"],
            A::EditPaste => &["Mod+V"],
            A::EditUndo => &["Mod+Z"],
            A::EditRedo if mac => &["Mod+Shift+Z"],
            A::EditRedo => &["Mod+Shift+Z", "Mod+Y"],
            A::EditPreview => &["P"],
            A::EditPlayOriginal => &["Shift+Space"],
            // Delete and Backspace are kept for text fields (`reserved`): the editor takes them
            // as fixed keys in `keys.rs`, and this action has none of its own by default.
            A::SpeedNormal | A::ShortcutsEdit | A::EditRemove | A::EditKeepOnly | A::EditInvert => {
                &[]
            }
            digit => {
                return match (digit.family(), digit.digit()) {
                    (Some(Family::SeekPercent), Some(n)) => vec![n.to_string()],
                    (Some(Family::GoTab), Some(n)) => vec![format!("Mod+{n}")],
                    _ => Vec::new(),
                };
            }
        };
        fixed.iter().map(|s| (*s).to_string()).collect()
    }

    pub fn defaults(self, mac: bool) -> Vec<KeyChord> {
        self.default_texts(mac)
            .iter()
            .filter_map(|t| t.parse().ok())
            .collect()
    }
}

/// One row of the shortcut sheet: an action, or a family of digit actions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    Action(Action),
    Family(Family),
}

impl Row {
    pub fn id(self) -> &'static str {
        match self {
            Row::Action(a) => a.as_str(),
            Row::Family(f) => f.id(),
        }
    }

    pub fn actions(self) -> Vec<Action> {
        match self {
            Row::Action(a) => vec![a],
            Row::Family(f) => f.members(),
        }
    }

    pub fn group(self) -> Group {
        match self {
            Row::Action(a) => a.group(),
            Row::Family(Family::SeekPercent) => Group::Seek,
            Row::Family(Family::GoTab) => Group::Tabs,
        }
    }
}

/// The rows of the sheet in listing order: by group, an action at its place in `Action::ALL`,
/// a family where its first member is.
pub fn rows() -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for a in Action::ALL {
        match a.family() {
            Some(f) => {
                if !out.contains(&Row::Family(f)) {
                    out.push(Row::Family(f));
                }
            }
            None => out.push(Row::Action(*a)),
        }
    }
    // Stable: the order inside a group stays the order of `Action::ALL`.
    out.sort_by_key(|r| r.group().index());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_kebab_case() {
        let mut seen = HashSet::new();
        for a in Action::ALL {
            let id = a.as_str();
            assert!(seen.insert(id), "{id} twice");
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{id}"
            );
            assert_eq!(id.parse::<Action>(), Ok(*a));
        }
    }

    #[test]
    fn every_default_parses_and_has_no_duplicates() {
        for mac in [false, true] {
            for a in Action::ALL {
                let texts = a.default_texts(mac);
                let chords = a.defaults(mac);
                assert_eq!(texts.len(), chords.len(), "{a:?} has an unparsable default");
                let unique: HashSet<_> = chords.iter().collect();
                assert_eq!(unique.len(), chords.len(), "{a:?}");
                // The texts are the canonical form.
                for (t, c) in texts.iter().zip(&chords) {
                    assert_eq!(&c.to_string(), t, "{a:?}");
                }
            }
        }
    }

    #[test]
    fn families_are_complete_and_fixed() {
        assert_eq!(Family::SeekPercent.members().len(), 10);
        assert_eq!(Family::GoTab.members().len(), 9);
        for a in Action::ALL {
            assert_eq!(a.rebindable(), a.family().is_none());
            if a.family().is_some() {
                assert!(a.digit().is_some(), "{a:?}");
            }
        }
        assert_eq!(Action::SeekPercent5.defaults(false), ["5".parse().unwrap()]);
        assert_eq!(Action::GoTab3.defaults(true), ["Mod+3".parse().unwrap()]);
    }

    #[test]
    fn the_sheet_lists_every_action_once() {
        let rows = rows();
        let mut seen = HashSet::new();
        for r in &rows {
            for a in r.actions() {
                assert!(seen.insert(a), "{a:?} twice");
            }
        }
        assert_eq!(seen.len(), Action::ALL.len());
        // Grouped: the groups come in order, none twice.
        let groups: Vec<usize> = rows.iter().map(|r| r.group().index()).collect();
        assert!(groups.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(rows.first(), Some(&Row::Action(Action::PlayPause)));
    }

    #[test]
    fn scopes_overlap_the_way_the_keys_are_used() {
        assert!(Scope::Global.overlaps(Scope::Video));
        assert!(Scope::Video.overlaps(Scope::Video));
        assert!(!Scope::Video.overlaps(Scope::Browse));
        assert!(Scope::Browse.overlaps(Scope::Global));
        // The keys of a video and of a photo never meet, so they can share keys; the actions
        // for both (full screen) meet both.
        assert!(!Scope::Video.overlaps(Scope::Photo));
        assert!(!Scope::Photo.overlaps(Scope::Video));
        assert!(!Scope::Photo.overlaps(Scope::Browse));
        assert!(Scope::Viewer.overlaps(Scope::Photo) && Scope::Viewer.overlaps(Scope::Video));
        assert!(Scope::Photo.overlaps(Scope::Viewer) && Scope::Video.overlaps(Scope::Viewer));
        assert!(!Scope::Viewer.overlaps(Scope::Browse));
        assert_eq!(Action::Fullscreen.scope(), Scope::Viewer);
        assert_eq!(Action::PhotoNext.scope(), Scope::Sequence);
        assert_eq!(Action::PhotoLast.scope(), Scope::Sequence);
        assert_eq!(Action::PhotoZoomIn.scope(), Scope::Photo);
        // The sequence's keys give way to a video's by priority, so the two are not in conflict,
        // while a photo's and the viewer's stay in front together with them.
        assert!(!Scope::Sequence.overlaps(Scope::Video));
        assert!(!Scope::Video.overlaps(Scope::Sequence));
        assert!(Scope::Sequence.overlaps(Scope::Photo) && Scope::Photo.overlaps(Scope::Sequence));
        assert!(Scope::Sequence.overlaps(Scope::Viewer) && Scope::Viewer.overlaps(Scope::Sequence));
        assert!(Scope::Sequence.overlaps(Scope::Sequence));
        assert!(Scope::Sequence.overlaps(Scope::Global) && Scope::Global.overlaps(Scope::Sequence));
        assert!(
            !Scope::Sequence.overlaps(Scope::Browse) && !Scope::Browse.overlaps(Scope::Sequence)
        );
        assert!(!Scope::Sequence.overlaps(Scope::Edit) && !Scope::Edit.overlaps(Scope::Sequence));
        // S is the favourite of a video and the slideshow of a photo: they never meet.
        assert_eq!(Action::PhotoSlideshow.scope(), Scope::Photo);
        assert_eq!(Action::PhotoSlideshow.group(), Group::Photo);
        assert!(
            !Action::PhotoSlideshow
                .scope()
                .overlaps(Action::FavoriteToggle.scope())
        );
        assert_eq!(Action::Mute.scope(), Scope::Video);
        assert_eq!(Action::HistoryBack.scope(), Scope::Browse);
        assert_eq!(Action::NewTab.scope(), Scope::Global);
        assert_eq!(Action::SeekPercent4.scope(), Scope::Video);
        assert_eq!(Action::GoTab4.scope(), Scope::Global);
        // The editor's keys meet the video's (both work while editing), never a page's or a
        // photo's.
        assert!(Scope::Edit.overlaps(Scope::Video) && Scope::Video.overlaps(Scope::Edit));
        assert!(Scope::Edit.overlaps(Scope::Global) && Scope::Edit.overlaps(Scope::Edit));
        assert!(!Scope::Edit.overlaps(Scope::Photo) && !Scope::Browse.overlaps(Scope::Edit));
        assert_eq!(Action::EditSplit.scope(), Scope::Edit);
        assert_eq!(Action::EditToggle.scope(), Scope::Video);
    }

    #[test]
    fn the_editor_keys_apply_only_while_editing() {
        let video = Ctx {
            has_media: true,
            ..Ctx::default()
        };
        let editing = Ctx {
            editing: true,
            ..video
        };
        assert!(Action::EditToggle.applies(&video));
        assert!(!Action::EditSplit.applies(&video));
        assert!(Action::EditSplit.applies(&editing) && Action::EditUndo.applies(&editing));
        // The player's own keys keep working while editing.
        assert!(Action::PlayPause.applies(&editing) && Action::FrameForward.applies(&editing));
    }

    #[test]
    fn applies_follows_what_is_in_front() {
        let video = Ctx {
            has_media: true,
            ..Ctx::default()
        };
        let page = Ctx {
            showing_home: true,
            page_history: true,
            ..Ctx::default()
        };
        let photo = Ctx {
            photo: true,
            sequence: true,
            ..Ctx::default()
        };
        let overlay_video = Ctx {
            has_media: true,
            sequence: true,
            ..Ctx::default()
        };
        // A video over a page is a video that has a sequence, and not a photo.
        assert!(
            Action::PlayPause.applies(&overlay_video) && Action::PhotoNext.applies(&overlay_video)
        );
        assert!(
            !Action::PhotoZoomIn.applies(&overlay_video)
                && !Action::PhotoInfo.applies(&overlay_video)
        );
        assert!(Action::Fullscreen.applies(&overlay_video));
        // A video tab on its own has no sequence to walk.
        assert!(!Action::PhotoNext.applies(&video) && !Action::PhotoLast.applies(&video));
        // A photo tab has the photo's keys and full screen, and none of the video's.
        assert!(Action::PhotoNext.applies(&photo) && !Action::PhotoNext.applies(&video));
        assert!(!Action::PhotoNext.applies(&page));
        assert!(Action::Fullscreen.applies(&photo) && Action::Fullscreen.applies(&video));
        assert!(!Action::Fullscreen.applies(&page));
        assert!(!Action::PlayPause.applies(&photo) && !Action::SeekBack5.applies(&photo));
        assert!(Action::NewTab.applies(&photo));
        assert!(Action::PlayPause.applies(&video));
        assert!(!Action::PlayPause.applies(&page));
        assert!(Action::NewTab.applies(&video) && Action::NewTab.applies(&page));
        assert!(Action::HistoryBack.applies(&page) && !Action::HistoryBack.applies(&video));
        assert!(!Action::FolderUp.applies(&page));
        let folder = Ctx {
            folder_up: true,
            ..page
        };
        assert!(Action::FolderUp.applies(&folder));
    }
}
