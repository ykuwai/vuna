//! The test windows of vuna-app's interface tests: each module is the `slint!` harness of one
//! test file of vuna-app (named after it), compiled here once instead of in every build of
//! vuna-app's tests. The test bodies stay in vuna-app, beside the code they check.
//
// All the windows are compiled in one `slint!`, so the components they share (the play page, the
// browse pages, the buttons) are generated once and not once per test file. Each module re-exports
// its file's windows under the names that test file uses.
pub mod all {
    slint::slint! {
        import { FolderAccess, FolderAccessNote } from "../vuna-ui/ui/folder_access.slint";
        import { LogoSpin } from "../vuna-ui/ui/logospin.slint";
        import { DetailList, FolderList, FolderTools } from "../vuna-ui/ui/detaillist.slint";
        import { TileFocus, Selection } from "../vuna-ui/ui/selection.slint";
        import { FolderTile, RecentItem, FolderSection } from "../vuna-ui/ui/types.slint";
        import { PictureBoxes, LaneBars, LaneState, PictureBox, LaneBar } from "../vuna-ui/ui/videolanes.slint";
        import { SnapState } from "../vuna-ui/ui/snap.slint";
        import { LyricsPanel, NowPlaying } from "../vuna-ui/ui/nowplaying.slint";
        import { SongList, AlbumGrid, ArtistGrid, SpokenList } from "../vuna-ui/ui/musicpage.slint";
        import { MusicState, MusicSong, MusicAlbum, MusicArtist, MusicSpoken } from "../vuna-ui/ui/musicstate.slint";
        import { PlayPage, PlayState, MemoEditor, TagEditor, MemoLine, TagSuggest, MiniPlayer, QueuePreviewRow, QueuePreview } from "../vuna-ui/ui/playpage.slint";
        import { MarkEdit } from "../vuna-ui/ui/markedit.slint";
        import { MusicBar, MusicRow } from "../vuna-ui/ui/musicbar.slint";
        import { Theater } from "../vuna-ui/ui/theater.slint";
        import { Preferences, CodeBlock } from "../vuna-ui/ui/prefs.slint";
        import { PhotoState } from "../vuna-ui/ui/photoview.slint";
        import { VideoView, VideoActions } from "../vuna-ui/ui/videoview.slint";
        import { RecentCard, CardGrid } from "../vuna-ui/ui/videocards.slint";
        import { DupeState } from "../vuna-ui/ui/duplicates.slint";
        import { RowDrag } from "../vuna-ui/ui/rowdrag.slint";
        import { OrderTools, FolderToolbar, FolderSortOverlay } from "../vuna-ui/ui/listtoolbar.slint";
        import { FilterState } from "../vuna-ui/ui/filterstate.slint";
        import { SelectableText } from "../vuna-ui/ui/selectabletext.slint";
        import { StartScreen } from "../vuna-ui/ui/start.slint";
        import { TabState } from "../vuna-ui/ui/tabstop.slint";
        import { KeyFocus } from "../vuna-ui/ui/theme.slint";
        import { TagsPage, TagsState, TagRow, TagDeleteConfirm } from "../vuna-ui/ui/tagspage.slint";
        export { PictureBox, LaneBar, FolderAccess, FolderTools, FolderTile, RecentItem, TileFocus, LaneState, SnapState, NowPlaying, MusicState, MusicSong, MusicAlbum, MusicArtist, MusicSpoken, PlayState, MarkEdit, MusicBar, MusicRow, MemoLine, TagSuggest, Theater, PhotoState, VideoView, VideoActions, DupeState, QueuePreview, FilterState, Selection, TabState, FolderSection, TagsState, TagRow, KeyFocus }
        // The harness of `crates/vuna-app/src/folder_access_tests.rs`.
        export component NoteHarness inherits Window {
            width: 1100px;
            height: 120px;
            out property <length> note-width: note.width;
            note := FolderAccessNote {
                x: 0px;
                y: 0px;
            }
        }
        // The harness of `crates/vuna-app/src/home_ui_tests.rs`.
        export component HomeHarness inherits Window {
            width: 900px;
            height: 400px;
            spring := LogoSpin { }
            out property <float> angle: spring.angle / 1deg;
            out property <int> turns: spring.turns;
            public function spin() {
                spring.spin();
            }
            // The files' list, or (with `folders-only`) a folder's subfolders with their own
            // headings, as a folder page without files has them.
            in property <bool> folders-only;
            in property <[RecentItem]> items;
            in property <[FolderTile]> tiles;
            in-out property <length> scroll;
            callback opened(int);
            callback folder-opened(int);
            // Where the list asked the page to scroll to (window coordinates).
            callback revealed(length, length);
            // The page's view, 100 px below the window's top; the list starts 60 px into the page.
            flick := Flickable {
                y: 100px;
                width: 900px;
                height: 300px;
                interactive: false;
                content-y <=> root.scroll;
                content-height: 4000px;
                if !root.folders-only: DetailList {
                    y: 60px;
                    width: 900px;
                    height: self.preferred-height;
                    items: root.items;
                    count: root.items.length;
                    thumb-level: 0;
                    view-top: flick.absolute-position.y;
                    view-height: flick.height;
                    open(i) => {
                        root.opened(i);
                    }
                    reveal(y, h) => {
                        root.revealed(y, h);
                    }
                }
                if root.folders-only: FolderList {
                    y: 60px;
                    width: 900px;
                    height: self.preferred-height;
                    tiles: root.tiles;
                    header: true;
                    thumb-level: 0;
                    view-top: flick.absolute-position.y;
                    open(i) => {
                        root.folder-opened(i);
                    }
                    reveal(y, h) => {
                        root.revealed(y, h);
                    }
                }
            }
        }
        // The harness of `crates/vuna-app/src/ime_tests.rs`.
        export component ImeHarness inherits Window {
            width: 300px;
            height: 40px;
            in-out property <string> text <=> input.text;
            in property <bool> read-only;
            in property <bool> number;
            out property <int> cursor: input.cursor-position-byte-offset;
            out property <int> anchor: input.anchor-position-byte-offset;
            out property <string> preedit: input.preedit-text;
            out property <bool> scope-focused: scope.has-focus;
            out property <int> edits;
            public function select(anchor: int, focus: int) {
                input.focus();
                input.set-selection-offsets(anchor, focus);
            }
            // The keyboard on a FocusScope while the TextInput keeps a selection.
            public function select-unfocused(anchor: int, focus: int) {
                scope.focus();
                input.set-selection-offsets(anchor, focus);
            }
            scope := FocusScope {}
            input := TextInput {
                single-line: true;
                read-only: root.read-only;
                input-type: root.number ? InputType.number : InputType.text;
                edited => {
                    root.edits += 1;
                }
            }
        }
        // The harness of `crates/vuna-app/src/lane_drag_tests.rs`.
        export component LaneDragHarness inherits Window {
            width: 800px;
            height: 450px;
            in property <[PictureBox]> boxes;
            in property <[LaneBar]> bars;
            PictureBoxes {
                width: 800px;
                height: 450px;
                kind: 0;
                boxes: root.boxes;
                aspect: 1.7778;
            }
            LaneBars {
                y: 300px;
                width: 800px;
                height: 40px;
                lane-h: 20px;
                lanes: 2;
                kind: 0;
                view-start: 0;
                view-end: 40;
                bars: root.bars;
            }
        }
        // The harness of `crates/vuna-app/src/lyrics_tests.rs`.
        export component LyricsHarness inherits Window {
            width: 400px;
            height: 300px;
            out property <length> scroll: panel.scroll;
            out property <bool> held: panel.held;
            panel := LyricsPanel {
                width: 400px;
                height: 300px;
                font-size: 24px;
            }
        }
        // The harness of `crates/vuna-app/src/music_list_tests.rs`.
        export component ListsHarness inherits Window {
            width: 800px;
            height: 600px;
            // Which list is shown: 0 songs, 1 albums, 2 artists, 3 podcasts and audiobooks.
            in property <int> view;
            // Where the page's view starts, as the page gives it.
            in property <length> view-top;
            if root.view == 0: SongList {
                width: 800px;
                items: MusicState.songs;
                list: 0;
                view-top: root.view-top;
                view-height: 600px;
            }
            if root.view == 1: AlbumGrid {
                width: 800px;
                items: MusicState.albums;
                list: 0;
                view-top: root.view-top;
                view-height: 600px;
            }
            if root.view == 2: ArtistGrid {
                width: 800px;
                items: MusicState.artists;
                view-top: root.view-top;
                view-height: 600px;
            }
            if root.view == 3: SpokenList {
                width: 800px;
                items: MusicState.spoken;
                view-top: root.view-top;
                view-height: 600px;
            }
        }
        // The harness of `crates/vuna-app/src/play_edit_tests.rs`.
        // The real page.
        export component PlayEditPageHarness inherits Window {
            width: 1280px;
            height: 800px;
            PlayPage {
                width: 1280px;
                height: 800px;
            }
        }
        // The editors where their buttons can be found: the memo's at (20, 20), 400 wide; the tag
        // editor at (20, 220), 400 wide, with its pill at (20, 300).
        export component EditorHarness inherits Window {
            width: 600px;
            height: 400px;
            TouchArea { }
            if PlayState.memo-editing: MemoEditor {
                x: 20px;
                y: 20px;
                width: 400px;
            }
            if PlayState.tag-open: TagEditor {
                x: 20px;
                y: 220px;
                width: 400px;
                pill-x: 20px;
                pill-y: 300px;
                pill-w: 60px;
                pill-h: 24px;
            }
        }
        // The harness of `crates/vuna-app/src/play_feedback_tests.rs`.
        export component FeedbackPage inherits Window {
            width: 1280px;
            height: 800px;
            out property <length> player-width: page.player-width;
            out property <length> player-height: page.player-height;
            page := PlayPage {
                width: 1280px;
                height: 800px;
            }
        }
        export component TagHarness inherits Window {
            width: 600px;
            height: 400px;
            if PlayState.tag-open: TagEditor {
                x: 20px;
                y: 20px;
                width: 400px;
                pill-x: 0px;
                pill-y: 0px;
                pill-w: 0px;
                pill-h: 0px;
            }
        }
        // The harness of `crates/vuna-app/src/play_page_tests.rs`.
        export component SettingsHarness inherits Window {
            width: 1000px;
            height: 500px;
            out property <length> scroll-y: prefs.pane-y;
            prefs := Preferences {
                width: parent.width;
                height: parent.height;
                open: true;
                category: "playback";
            }
        }
        export component PlayPagePageHarness inherits Window {
            width: 1280px;
            height: 800px;
            out property <bool> hovered: page.hovered;
            out property <length> scroll-y: page.scroll-y;
            out property <length> player-width: page.player-width;
            callback stage-clicked();
            page := PlayPage {
                width: 1280px;
                height: 800px;
                video-clicked => {
                    root.stage-clicked();
                }
            }
            // Over the player's side, away from the column's list.
            MiniPlayer {
                x: 20px;
                y: 495px;
            }
        }
        // A narrow window: the column under the player, its songs two to a row.
        export component NarrowHarness inherits Window {
            width: 900px;
            height: 800px;
            PlayPage {
                width: 900px;
                height: 800px;
            }
        }
        // The harness of `crates/vuna-app/src/player_popup_tests.rs`.
        export component PopupHarness inherits Window {
            width: 1280px;
            height: 800px;
            PlayPage {
                width: 1280px;
                height: 800px;
            }
        }
        // The harness of `crates/vuna-app/src/prefs_ui_tests.rs`.
        export component DuplicateBadgeHarness inherits Window {
            width: 320px;
            height: 240px;
            in property <RecentItem> item;
            callback opened;
            RecentCard {
                width: 300px;
                item: root.item;
                clicked => { root.opened(); }
            }
        }
        export component AssistantLayoutHarness inherits Window {
            width: 480px;
            height: 900px;
            in property <length> available-height: 300px;
            out property <length> block-height: code.height;
            out property <length> next-y: next.y;
            VerticalLayout {
                width: 360px;
                height: root.available-height;
                alignment: start;
                spacing: 12px;
                code := CodeBlock {
                    text: "{ \"mcpServers\": { \"vuna\": { \"command\": \"/a/long/path/to/vuna\", \"args\": [\"mcp\"] } } }";
                }
                next := Text { text: "Next"; }
            }
        }
        // The harness of `crates/vuna-app/src/rightcol_tests.rs`.
        export component QueueHarness inherits Window {
            width: 360px;
            height: 300px;
            in property <[QueuePreview]> entries;
            out property <string> previous-label: previous.status;
            out property <string> current-label: current.status;
            out property <string> next-label: next.status;
            previous := QueuePreviewRow { y: 0px; width: 360px; entry: root.entries[0]; }
            current := QueuePreviewRow { y: 70px; width: 360px; entry: root.entries[1]; }
            next := QueuePreviewRow { y: 140px; width: 360px; entry: root.entries[2]; }
        }
        export component TwoColumnDragHarness inherits Window {
            width: 700px; height: 200px;
            callback moved-row(int, int);
            in-out property <int> revision;
            RowDrag {
                revision: root.revision;
                x: 0px; y: 0px;
                width: 24px; height: 60px;
                index: 0; count: 6; columns: 2;
                step: 70px; column-step: 300px;
                reordered(from, to) => { root.moved-row(from, to); }
            }
        }
        export component ToolsHarness inherits Window {
            width: 800px;
            height: 400px;
            callback shuffled;
            callback sorted(int);
            OrderTools {
                x: 10px; y: 10px;
                width: self.preferred-width;
                height: 32px;
                sort: 0; base-sort: 0;
                shuffle => { root.shuffled(); }
            }
            if FilterState.folder-sort-open: FolderSortOverlay {
                width: root.width; height: root.height;
                options: [0, 1, 2, 3]; current: 0;
                picked(i) => { root.sorted(i); }
            }
        }
        export component TaggedFilesHarness inherits Window {
            width: 900px;
            height: 400px;
            in-out property <int> kinds: 3;
            callback shuffled;
            FolderToolbar {
                x: 10px; y: 10px; width: 880px;
                kinds: root.kinds; present: 7; count: 10;
                sort: 0; base-sort: 0;
                set-kinds(k) => { root.kinds = k; }
                toggle-shuffle => { root.shuffled(); }
            }
        }
        // The harness of `crates/vuna-app/src/selectable_tests.rs`.
        export component TextHarness inherits Window {
            width: 360px;
            height: 100px;
            out property <int> anchor: input.anchor-position-byte-offset;
            out property <int> cursor: input.cursor-position-byte-offset;
            out property <length> scroll: flick.content-y;
            out property <string> text: input.text;
            out property <bool> focused: input.has-focus;
            callback tag(string, int, int);
            public function request-tag() { input.request-tag(); }
            out property <string> clipboard-copy: pasted.text;
            public function paste-copy() { pasted.paste(); }
            pasted := TextInput { visible: false; }
            flick := Flickable {
                width: root.width;
                height: root.height;
                mouse-drag-pan-enabled: false;
                content-height: 600px;
                input := SelectableText {
                    x: 0px;
                    y: 0px;
                    width: 350px;
                    height: 80px;
                    font-size: 20px;
                    font-family: "FixedTestFont";
                    text: "hello world 日本語";
                    tag-enabled: true;
                    add-tag(text, anchor, cursor) => { root.tag(text, anchor, cursor); }
                }
            }
        }
        export component GridHarness inherits Window {
            width: 900px;
            height: 900px;
            in property <length> grid-width: 900px;
            in property <[RecentItem]> items;
            out property <int> columns: grid.columns;
            public function enter() { grid.enter(); }
            grid := CardGrid {
                x: 0px;
                y: 0px;
                width: root.grid-width;
                items: root.items;
                section: -1;
                tab-stops: true;
                removable: false;
            }
        }
        // The harness of `crates/vuna-app/src/tab_focus_tests.rs`.
        export component TabFocusHarness inherits Window {
            width: 1000px;
            height: 500px;
            in property <int> page;
            in property <[RecentItem]> recent;
            in property <[FolderSection]> folders;
            in property <[RecentItem]> page-videos;
            out property <length> scroll: screen.scroll-y;
            out property <length> head: screen.head-height;
            callback did(string);
            screen := StartScreen {
                width: 1000px;
                height: 500px;
                page: root.page;
                folder-present: 3;
                recent: root.recent;
                folders: root.folders;
                page-videos: root.page-videos;
                open-file => { root.did("open-file"); }
                nav(p) => { root.did("nav " + p); }
                open-recent(i) => { root.did("recent " + i); }
                more-folder(s) => { root.did("more " + s); }
                open-folder-video(s, i) => { root.did("row " + s + " " + i); }
                set-kinds(k) => { root.did("kinds " + k); }
            }
        }
        // The harness of `crates/vuna-app/src/tags_page_tests.rs`.
        export component TagsHarness inherits Window {
            width: 800px;
            height: 600px;
            // As the page column lays it out: its own height, from the top.
            TagsPage {
                y: 0;
                width: 800px;
                height: self.preferred-height;
            }
            if TagsState.confirm-id >= 0: TagDeleteConfirm {
                width: 800px;
                height: 600px;
            }
        }
    }
}

/// The harness of `crates/vuna-app/src/folder_access_tests.rs`.
pub mod folder_access {
    pub use super::all::{FolderAccess, NoteHarness};
}

/// The harness of `crates/vuna-app/src/home_ui_tests.rs`.
pub mod home_ui {
    pub use super::all::{FolderTile, FolderTools, HomeHarness, RecentItem, TileFocus};
}

/// The harness of `crates/vuna-app/src/ime_tests.rs`.
pub mod ime {
    pub use super::all::ImeHarness;
}

/// The harness of `crates/vuna-app/src/lane_drag_tests.rs`.
pub mod lane_drag {
    pub use super::all::{LaneBar, LaneDragHarness as Harness, LaneState, PictureBox, SnapState};
}

/// The harness of `crates/vuna-app/src/lyrics_tests.rs`.
pub mod lyrics {
    pub use super::all::{LyricsHarness as Harness, NowPlaying};
}

/// The harness of `crates/vuna-app/src/music_list_tests.rs`.
pub mod music_list {
    pub use super::all::{
        ListsHarness, MusicAlbum, MusicArtist, MusicSong, MusicSpoken, MusicState,
    };
}

/// The harness of `crates/vuna-app/src/play_edit_tests.rs`.
pub mod play_edit {
    pub use super::all::{
        EditorHarness, MarkEdit, MemoLine, MusicBar, MusicRow, NowPlaying,
        PlayEditPageHarness as PageHarness, PlayState,
    };
}

/// The harness of `crates/vuna-app/src/play_feedback_tests.rs`.
pub mod play_feedback {
    pub use super::all::{FeedbackPage, MarkEdit, PlayState, TagHarness, TagSuggest, Theater};
}

/// The harness of `crates/vuna-app/src/play_page_tests.rs`.
pub mod play_page {
    pub use super::all::{
        MemoLine, MusicBar, MusicRow, NarrowHarness, NowPlaying, PhotoState,
        PlayPagePageHarness as PageHarness, PlayState, SettingsHarness, Theater, VideoActions,
        VideoView,
    };
}

/// The harness of `crates/vuna-app/src/player_popup_tests.rs`.
pub mod player_popup {
    pub use super::all::{MarkEdit, PhotoState, PlayState, PopupHarness, VideoView};
}

/// The harness of `crates/vuna-app/src/prefs_ui_tests.rs`.
pub mod prefs_ui {
    pub use super::all::{AssistantLayoutHarness, DupeState, DuplicateBadgeHarness, RecentItem};
}

/// The harness of `crates/vuna-app/src/rightcol_tests.rs`.
pub mod rightcol {
    pub use super::all::{
        FilterState, FolderTools, PlayState, QueueHarness, QueuePreview, TaggedFilesHarness,
        ToolsHarness, TwoColumnDragHarness,
    };
}

/// The harness of `crates/vuna-app/src/selectable_tests.rs`.
pub mod selectable {
    pub use super::all::{GridHarness, KeyFocus, RecentItem, Selection, TextHarness};
}

/// The harness of `crates/vuna-app/src/tab_focus_tests.rs`.
pub mod tab_focus {
    pub use super::all::{
        FolderSection, MusicSong, MusicState, RecentItem, TabFocusHarness as Harness, TabState,
    };
}

/// The harness of `crates/vuna-app/src/tags_page_tests.rs`.
pub mod tags_page {
    pub use super::all::{TagRow, TagsHarness, TagsState};
}
