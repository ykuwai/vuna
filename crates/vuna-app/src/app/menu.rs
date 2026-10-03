//! Right-click menus: what was clicked, which actions apply to it, and running the chosen one.
//! The labels and icons are in `context.slint` (translated there); Rust only picks actions.

use crate::codes::named_enum;

mod actions;
mod photo;
mod target;

pub(super) use actions::{remember_path, remember_photo_path};
pub(super) use target::file_stem;
pub use target::{Input, Target};

named_enum! {
    /// What can be clicked on for a menu (the first argument of `menu-request`).
    MenuKind {
        Video = "video",
        Item = "item",
        Photo = "photo",
        DupeCopy = "dupe-copy",
        HomeFolder = "home-folder",
        Panel = "panel",
        Tab = "tab",
        TabBar = "tabbar",
        Tree = "tree",
        Subfolder = "subfolder",
        Playlist = "playlist",
        ThisPlaylist = "this-playlist",
        AddFolder = "add-folder",
        RailPlaylists = "rail-playlists",
        CreatePlaylist = "create-playlist",
        RailFolders = "rail-folders",
        Device = "device",
        RailDevices = "rail-devices",
    }
}

named_enum! {
    /// The rows of a menu. The ones that can be chosen are run by `App::menu_action`; the
    /// others (`NameFile`, `NamePlaylist`, the headings) only label a heading or a text field.
    MenuAction {
        CopyPath = "copy-path",
        Reveal = "reveal",
        RenameFile = "rename-file",
        Favorite = "favorite",
        Unfavorite = "unfavorite",
        NotInterested = "not-interested",
        Interested = "interested",
        PlayNext = "play-next",
        Queue = "queue",
        Unqueue = "unqueue",
        Locations = "locations",
        RevealCopy = "reveal-copy",
        Play = "play",
        PlayNewTab = "play-new-tab",
        OpenPhoto = "open-photo",
        CopyImage = "copy-image",
        CopyName = "copy-name",
        EditPhoto = "edit-photo",
        ResizePhoto = "resize-photo",
        PhotoInfo = "photo-info",
        InfoFormat = "info-format",
        InfoSize = "info-size",
        InfoDimensions = "info-dimensions",
        InfoTaken = "info-taken",
        InfoCamera = "info-camera",
        Trash = "trash",
        AskTrash = "ask-trash",
        TrashConfirm = "trash-confirm",
        RemoveHistory = "remove-history",
        Rename = "rename",
        Jump = "jump",
        RemoveChapter = "remove-chapter",
        StarChapter = "star-chapter",
        UnstarChapter = "unstar-chapter",
        Thumbnail = "thumbnail",
        Chapter = "chapter",
        CopyFrame = "copy-frame",
        CopyTime = "copy-time",
        EditVideo = "edit-video",
        CloseTab = "close-tab",
        NewTab = "new-tab",
        NewWindow = "new-window",
        MoveToNewWindow = "move-to-new-window",
        MoveToWindow = "move-to-window",
        MoveToWindowPick = "move-to-window-pick",
        TabsLeft = "tabs-left",
        TabsTop = "tabs-top",
        TabColumnCollapse = "tab-column-collapse",
        TabColumnExpand = "tab-column-expand",
        OpenFolderNewTab = "open-folder-new-tab",
        OpenPlaylistNewTab = "open-playlist-new-tab",
        MuteTab = "mute-tab",
        UnmuteTab = "unmute-tab",
        CloseOthers = "close-others",
        ReopenTab = "reopen-tab",
        OpenFolder = "open-folder",
        SaveFolder = "save-folder",
        AddSuggested = "add-suggested",
        ChooseFolder = "choose-folder",
        OpenPlaylistRow = "open-playlist-row",
        OpenSaved = "open-saved",
        AddFolderMore = "add-folder-more",
        UnsaveFolder = "unsave-folder",
        HideFolder = "hide-folder",
        Playlists = "playlists",
        Playlist = "playlist",
        NewPlaylist = "new-playlist",
        OpenPlaylist = "open-playlist",
        PlayAll = "play-all",
        MoveUp = "move-up",
        MoveDown = "move-down",
        RenamePlaylist = "rename-playlist",
        DeletePlaylist = "delete-playlist",
        DeletePlaylistConfirm = "delete-playlist-confirm",
        RemoveFromPlaylist = "remove-from-playlist",
        Cancel = "cancel",
        NameFile = "name-file",
        NamePlaylist = "name-playlist",
        SuggestedFolders = "suggested-folders",
        LocationsHeading = "locations-heading",
        PlaylistsHeading = "playlists-heading",
        SavedFolders = "saved-folders",
        AskDeletePlaylist = "ask-delete-playlist",
        OpenDevice = "open-device",
        Eject = "eject",
        DevicesHeading = "devices-heading",
    }
}
