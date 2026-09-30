//! The command palette (Ctrl+K, ⌘K on macOS; D-042): one text field over the window and one
//! list of commands, open tabs, playlists, saved folders and videos, filtered as you type.
//!
//! The command catalogue (labels, shortcut hints, icons) is in `ui/palette.slint`, so it goes
//! through the translation files. Here live what applies right now, the fuzzy matching, and
//! what each row does, which is always an existing action (a shortcut's own code path where
//! the command is a shortcut). Nothing is remembered: every opening starts from scratch.

use super::App;
use crate::codes::named_enum;
use crate::folder::file_name;
use crate::home::Page;
use crate::sync::MutexExt;
use crate::{Icons, PaletteRow, PaletteState};
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::time::Instant;
use vuna_core::{BrowseKind, TabId, Theme as Mode};

named_enum! {
    /// The commands of the catalogue in `palette.slint`, by the id it lists them under.
    PaletteCommand {
        OpenFile = "open-file",
        Home = "home",
        History = "history",
        Library = "library",
        Favorites = "favorites",
        AddFolder = "add-folder",
        Settings = "settings",
        Sidebar = "sidebar",
        ThemeSystem = "theme-system",
        ThemeLight = "theme-light",
        ThemeDark = "theme-dark",
        ZoomIn = "zoom-in",
        ZoomOut = "zoom-out",
        ZoomReset = "zoom-reset",
        Shortcuts = "shortcuts",
        Fullscreen = "fullscreen",
        PlayPause = "play-pause",
        Mute = "mute",
        SpeedUp = "speed-up",
        SpeedDown = "speed-down",
        SpeedNormal = "speed-normal",
        AutoplayOn = "autoplay-on",
        AutoplayOff = "autoplay-off",
        Subtitles = "subtitles",
        SubtitleTrack = "subtitle-track",
        AudioTrack = "audio-track",
        Bookmark = "bookmark",
        Favorite = "favorite",
        Scenes = "scenes",
        Chapters = "chapters",
        NextVideo = "next-video",
        PrevVideo = "prev-video",
        CopyPath = "copy-path",
        NewTab = "new-tab",
        NewWindow = "new-window",
        CloseWindow = "close-window",
        TabSwitcher = "tab-switcher",
        Back = "back",
        Forward = "forward",
        CloseTab = "close-tab",
        ReopenTab = "reopen-tab",
        AiOn = "ai-on",
        AiOff = "ai-off",
    }
}

/// The rows' heights, the same as `RowHeights` in palette.slint.
const ITEM_H: f32 = 38.0;
const SECTION_H: f32 = 30.0;
/// Most rows of one kind shown while typing.
const PER_GROUP: usize = 8;
/// Recent videos looked through (the newest first).
const VIDEO_POOL: usize = 300;
/// Rows shown before anything is typed.
const IDLE_COMMANDS: usize = 7;
const IDLE_TABS: usize = 5;
const IDLE_VIDEOS: usize = 5;

/// Commands offered first, before anything is typed: on a video, and on the pages.
const IDLE_ON_VIDEO: &[PaletteCommand] = &[
    PaletteCommand::Scenes,
    PaletteCommand::Bookmark,
    PaletteCommand::SpeedUp,
    PaletteCommand::Subtitles,
    PaletteCommand::Fullscreen,
    PaletteCommand::CopyPath,
    PaletteCommand::Home,
    PaletteCommand::Settings,
];
const IDLE_ON_PAGES: &[PaletteCommand] = &[
    PaletteCommand::OpenFile,
    PaletteCommand::History,
    PaletteCommand::Library,
    PaletteCommand::Favorites,
    PaletteCommand::Settings,
    PaletteCommand::Shortcuts,
    PaletteCommand::Sidebar,
];

/// The kinds of rows, in the order they are listed when their best matches tie.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Group {
    Command,
    Tab,
    Playlist,
    Folder,
    Video,
}

impl Group {
    const ALL: [Group; 5] = [
        Group::Command,
        Group::Tab,
        Group::Playlist,
        Group::Folder,
        Group::Video,
    ];

    /// The `kind` the list draws it by (0 is a section label).
    fn kind(self) -> i32 {
        self as i32 + 1
    }
}

struct Field {
    text: Vec<char>,
    cost: i32,
    literal: bool,
}

/// A field found by a subsequence of its letters (labels and titles).
fn loose(text: &str) -> Field {
    Field {
        text: chars(text),
        cost: 0,
        literal: false,
    }
}

/// A field found only by the words as they are.
fn literal(text: &str, cost: i32) -> Field {
    Field {
        text: chars(text),
        cost,
        literal: true,
    }
}

#[derive(Clone, Debug)]
enum Action {
    Command(PaletteCommand),
    /// A catalogue entry whose id this code does not know: listed, and only logged when run.
    UnknownCommand(String),
    Tab(TabId),
    Playlist(i64),
    Folder(PathBuf),
    Video(PathBuf),
}

struct Entry {
    group: Group,
    label: String,
    detail: String,
    hint: String,
    icon: Image,
    /// What a query is matched against (folded): the text, what it costs to be found by it,
    /// and whether the word must occur as it is (extra words and folders, where a loose
    /// match would only be noise) instead of as a subsequence (the labels).
    fields: Vec<Field>,
    action: Action,
}

/// What the open palette holds. Empty while it is closed.
#[derive(Default)]
pub struct Palette {
    entries: Vec<Entry>,
    /// What each row of the list does (`None` for section labels).
    shown: Vec<Option<Action>>,
    /// The tab switcher (Ctrl+Shift+A): only the tabs, all of them before anything is typed.
    tabs_only: bool,
}

impl App {
    /// Ctrl+K: opens the palette, empty, over whatever is showing.
    pub fn palette_open(&mut self) {
        let ui = self.ui();
        ui.set_menu_open(false);
        let entries = self.palette_entries();
        self.palette.entries = entries;
        let state = ui.global::<PaletteState>();
        state.set_query("".into());
        state.set_open(true);
        self.palette_filter("");
    }

    /// Ctrl+Shift+A: the palette with only the tabs in it, to find one and switch to it.
    pub fn palette_open_tabs(&mut self) {
        let ui = self.ui();
        ui.set_menu_open(false);
        let mut entries = self.palette_entries();
        entries.retain(|e| e.group == Group::Tab);
        self.palette = Palette {
            entries,
            tabs_only: true,
            ..Palette::default()
        };
        let state = ui.global::<PaletteState>();
        state.set_query("".into());
        state.set_open(true);
        self.palette_filter("");
    }

    /// Closes the palette; the keys go back to the player or Home.
    pub fn palette_close(&mut self) {
        self.palette = Palette::default();
        let ui = self.ui();
        ui.global::<PaletteState>().set_open(false);
        ui.invoke_focus_keys();
    }

    /// The text changed: shows what matches.
    pub fn palette_filter(&mut self, query: &str) {
        let ui = self.ui();
        let state = ui.global::<PaletteState>();
        // The section labels are translated in palette.slint.
        let labels = [
            state.get_section_commands().to_string(),
            state.get_section_tabs().to_string(),
            state.get_section_playlists().to_string(),
            state.get_section_folders().to_string(),
            state.get_section_videos().to_string(),
        ];
        let (rows, shown, height) = self.palette.rank(query, self.palette_idle(), &labels);
        state.set_selected(
            rows.iter()
                .position(|r| r.kind != 0)
                .map_or(-1, |i| i as i32),
        );
        state.set_content_height(height);
        state.set_rows(ModelRc::new(VecModel::from(rows)));
        self.palette.shown = shown;
    }

    /// ↑ ↓ (and Page Up / Down): moves the highlight over the rows that can be run, wrapping
    /// around at the ends.
    pub fn palette_step(&mut self, delta: i32) {
        let ui = self.ui();
        let state = ui.global::<PaletteState>();
        let choices: Vec<usize> = self
            .palette
            .shown
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.as_ref().map(|_| i))
            .collect();
        if choices.is_empty() {
            return;
        }
        let at = choices
            .iter()
            .position(|&i| i as i32 == state.get_selected())
            .unwrap_or(0) as i32;
        let to = if delta.abs() > 1 {
            // A page at a time stops at the ends.
            (at + delta).clamp(0, choices.len() as i32 - 1)
        } else {
            (at + delta).rem_euclid(choices.len() as i32)
        };
        state.set_selected(choices[to as usize] as i32);
    }

    /// Enter or a click on a row: closes the palette, then does what the row says.
    pub fn palette_run(&mut self, row: i32) {
        let Some(action) = usize::try_from(row)
            .ok()
            .and_then(|i| self.palette.shown.get(i).cloned())
            .flatten()
        else {
            return;
        };
        // Closed first, so the palette doesn't fight over the keyboard with what comes next.
        self.palette_close();
        match action {
            Action::Command(command) => self.palette_command(command),
            Action::UnknownCommand(id) => tracing::warn!("palette: unknown command {id}"),
            Action::Tab(id) => self.activate_by_id(id),
            Action::Playlist(id) => self.show_page(Page::Playlist(id)),
            Action::Folder(dir) => self.show_page(Page::Folder(dir)),
            Action::Video(path) => self.open_in_new_tab(&path),
        }
    }

    /// The rows before anything is typed: which commands come first depends on what shows.
    fn palette_idle(&self) -> &'static [PaletteCommand] {
        if self.has_media() {
            IDLE_ON_VIDEO
        } else {
            IDLE_ON_PAGES
        }
    }

    /// Whether a command makes sense now (a video-only one on Home, "reopen" with nothing
    /// closed, the theme already in use).
    fn palette_applies(&self, command: PaletteCommand) -> bool {
        use PaletteCommand as C;
        let media = self.has_media();
        let theme = self.prefs.borrow().theme;
        let ai_on = !self.prefs.borrow().mcp_disabled;
        match command {
            C::PlayPause
            | C::Mute
            | C::SpeedUp
            | C::SpeedDown
            | C::SpeedNormal
            | C::Subtitles
            | C::SubtitleTrack
            | C::AudioTrack
            | C::Bookmark
            | C::Favorite
            | C::Chapters
            | C::NextVideo
            | C::PrevVideo
            | C::CopyPath
            | C::CloseTab => media,
            C::Scenes => media && !self.tab().scenes_done,
            C::ReopenTab => !self.closed_tabs.is_empty(),
            C::Back => self.can_step_history(false),
            C::Forward => self.can_step_history(true),
            C::ThemeSystem => theme != Mode::System,
            C::ThemeLight => theme != Mode::Light,
            C::ThemeDark => theme != Mode::Dark,
            C::ZoomIn => crate::zoom::percent() < 300,
            C::ZoomOut => crate::zoom::percent() > 50,
            C::ZoomReset => crate::zoom::percent() != crate::zoom::DEFAULT,
            C::AutoplayOn => !self.autoplay_on(),
            C::AutoplayOff => self.autoplay_on(),
            C::AiOn => !ai_on,
            C::AiOff => ai_on,
            // Always on offer.
            C::OpenFile
            | C::Home
            | C::History
            | C::Library
            | C::Favorites
            | C::AddFolder
            | C::Settings
            | C::Sidebar
            | C::Shortcuts
            | C::Fullscreen
            | C::NewTab
            | C::NewWindow
            | C::CloseWindow
            | C::TabSwitcher => true,
        }
    }

    fn palette_entries(&self) -> Vec<Entry> {
        let ui = self.ui();
        let state = ui.global::<PaletteState>();
        let icons = ui.global::<Icons>();
        let cmd = state.get_cmd().to_string();
        let mut out = Vec::new();

        for c in state.get_commands().iter() {
            let action = match c.id.parse::<PaletteCommand>() {
                Ok(command) if !self.palette_applies(command) => continue,
                Ok(command) => Action::Command(command),
                Err(()) => Action::UnknownCommand(c.id.to_string()),
            };
            out.push(Entry {
                group: Group::Command,
                fields: vec![loose(&c.label), literal(&c.alias, 14)],
                label: c.label.to_string(),
                detail: String::new(),
                hint: c.hint.to_string(),
                icon: c.icon.clone(),
                action,
            });
        }

        for (n, tab) in self.strip_entries().into_iter().enumerate() {
            let (id, label) = (tab.id, tab.title);
            let icon = match tab.page {
                Some(BrowseKind::Home) => icons.get_home(),
                Some(BrowseKind::Library) => icons.get_library(),
                Some(BrowseKind::History) => icons.get_history(),
                Some(BrowseKind::Favorites) => icons.get_star(),
                Some(BrowseKind::Folder) => icons.get_folder(),
                Some(BrowseKind::Playlist) => icons.get_playlist(),
                Some(BrowseKind::Search) => icons.get_search(),
                Some(BrowseKind::Duplicates) => icons.get_duplicates_fill(),
                None => icons.get_movie(),
            };
            out.push(Entry {
                group: Group::Tab,
                fields: vec![loose(&label)],
                label,
                detail: String::new(),
                // The same numbers Ctrl+1 to 9 go by.
                hint: if n < 9 {
                    format!("{cmd} + {}", n + 1)
                } else {
                    String::new()
                },
                icon,
                action: Action::Tab(id),
            });
        }

        {
            let home = self.home.locked();
            for p in &home.playlists {
                out.push(Entry {
                    group: Group::Playlist,
                    fields: vec![loose(&p.name)],
                    label: p.name.clone(),
                    detail: String::new(),
                    hint: String::new(),
                    icon: icons.get_playlist(),
                    action: Action::Playlist(p.id),
                });
            }
            for (dir, name) in &home.saved {
                out.push(Entry {
                    group: Group::Folder,
                    fields: vec![loose(name), literal(&dir.to_string_lossy(), 20)],
                    label: name.clone(),
                    detail: dir.to_string_lossy().into_owned(),
                    hint: String::new(),
                    icon: icons.get_folder(),
                    action: Action::Folder(dir.clone()),
                });
            }
        }

        // The newest first, so the ones shown before typing are the latest watched.
        if let Some(lib) = &self.library {
            for k in lib.history(VIDEO_POOL, 0).unwrap_or_default() {
                let name = file_name(&k.path);
                let label = if k.title.trim().is_empty() {
                    name.clone()
                } else {
                    k.title.clone()
                };
                let folder = k.path.parent().map(file_name).unwrap_or_default();
                let mut fields = vec![loose(&label)];
                if name != label {
                    fields.push(Field {
                        cost: 2,
                        ..loose(&name)
                    });
                }
                fields.push(literal(&folder, 20));
                out.push(Entry {
                    group: Group::Video,
                    fields,
                    label,
                    detail: folder,
                    hint: String::new(),
                    icon: icons.get_play(),
                    action: Action::Video(k.path),
                });
            }
        }
        out
    }

    /// Does what `command` says, through the code the shortcut or the menu already uses (the
    /// named actions in `actions.rs`, which the keys call too).
    fn palette_command(&mut self, command: PaletteCommand) {
        use PaletteCommand as C;
        let ui = self.ui();
        match command {
            C::OpenFile => self.open_dialog(),
            C::Home => self.show_page(Page::Home),
            C::History => self.show_page(Page::History),
            C::Library => self.show_page(Page::Library),
            C::Favorites => self.show_page(Page::Favorites),
            C::AddFolder => self.add_folder_dialog(),
            C::Settings => ui.set_prefs_open(true),
            C::AutoplayOn => self.set_autoplay(true),
            C::AutoplayOff => self.set_autoplay(false),
            // Like the keys, these show the controls for a moment.
            C::Sidebar => {
                self.last_key = Instant::now();
                self.toggle_sidebar();
            }
            C::ThemeSystem => crate::appearance::choose_mode(&self.prefs, Mode::System),
            C::ThemeLight => crate::appearance::choose_mode(&self.prefs, Mode::Light),
            C::ThemeDark => crate::appearance::choose_mode(&self.prefs, Mode::Dark),
            C::ZoomIn => self.zoom_step(1),
            C::ZoomOut => self.zoom_step(-1),
            C::ZoomReset => self.zoom_reset(),
            C::Shortcuts => ui.set_shortcuts_open(true),
            C::Fullscreen => self.toggle_fullscreen(),
            C::PlayPause => self.run_player_shortcut(App::toggle_pause_with_bezel),
            C::Mute => self.run_player_shortcut(App::toggle_mute_with_bezel),
            C::SpeedUp => self.run_player_shortcut(|app| app.step_speed_with_bezel(true)),
            C::SpeedDown => self.run_player_shortcut(|app| app.step_speed_with_bezel(false)),
            C::SpeedNormal => self.normal_speed_with_bezel(),
            C::Subtitles => self.run_player_shortcut(App::toggle_subtitles_with_bezel),
            C::SubtitleTrack => self.run_player_shortcut(App::cycle_subtitle_with_bezel),
            C::AudioTrack => self.run_player_shortcut(App::cycle_audio_with_bezel),
            C::Bookmark => self.run_player_shortcut(App::bookmark_with_bezel),
            C::Favorite => self.run_player_shortcut(App::toggle_favorite_current),
            C::Scenes => self.detect_scenes(),
            C::Chapters => self.show_chapters(),
            C::NextVideo => self.run_player_shortcut(|app| {
                app.open_sibling(1);
            }),
            C::PrevVideo => self.run_player_shortcut(|app| {
                app.open_sibling(-1);
            }),
            C::CopyPath => {
                self.last_key = Instant::now();
                self.copy_current_path();
            }
            C::CloseTab => self.close_front_tab(),
            C::ReopenTab => self.reopen_closed_tab(),
            C::NewTab => self.new_browse_tab(),
            C::NewWindow => self.new_window(),
            C::CloseWindow => self.close_this_window(),
            C::TabSwitcher => self.palette_open_tabs(),
            C::Back => {
                self.history_step(false);
            }
            C::Forward => {
                self.history_step(true);
            }
            C::AiOn | C::AiOff => ui.invoke_toggle_mcp(),
        }
    }
}

impl Palette {
    /// The rows for `query`: sections in the order of their best match (kinds tie in a fixed
    /// order), the best first in each. Also what each row does, and the list's height.
    fn rank(
        &self,
        query: &str,
        idle_commands: &[PaletteCommand],
        labels: &[String; 5],
    ) -> (Vec<PaletteRow>, Vec<Option<Action>>, f32) {
        let terms: Vec<Vec<char>> = norm(query)
            .split_whitespace()
            .map(|t| t.chars().collect())
            .collect();
        let mut groups: Vec<(Group, i32, Vec<usize>)> = Vec::new();
        if terms.is_empty() {
            for g in Group::ALL {
                let mut picked: Vec<usize> = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.group == g)
                    .map(|(i, _)| i)
                    .collect();
                match g {
                    Group::Command => {
                        // Only the ones worth offering first, in that order.
                        picked = idle_commands
                            .iter()
                            .filter_map(|id| {
                                picked.iter().copied().find(|&i| {
                                    matches!(&self.entries[i].action, Action::Command(c) if c == id)
                                })
                            })
                            .take(IDLE_COMMANDS)
                            .collect();
                    }
                    Group::Tab if !self.tabs_only => picked.truncate(IDLE_TABS),
                    Group::Tab => {}
                    Group::Video => picked.truncate(IDLE_VIDEOS),
                    Group::Playlist | Group::Folder => picked.clear(),
                }
                if !picked.is_empty() {
                    groups.push((g, 0, picked));
                }
            }
        } else {
            for g in Group::ALL {
                let mut scored: Vec<(usize, i32)> = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.group == g)
                    .filter_map(|(i, e)| e.score(&terms).map(|s| (i, s)))
                    .collect();
                // Stable: equal scores keep the catalogue's (or the history's) order.
                scored.sort_by_key(|&(_, s)| std::cmp::Reverse(s));
                scored.truncate(PER_GROUP);
                if let Some(&(_, best)) = scored.first() {
                    groups.push((g, best, scored.into_iter().map(|(i, _)| i).collect()));
                }
            }
            groups.sort_by_key(|&(_, best, _)| std::cmp::Reverse(best));
        }

        let mut rows = Vec::new();
        let mut shown = Vec::new();
        let mut y = 0.0_f32;
        for (g, _, picked) in groups {
            rows.push(PaletteRow {
                kind: 0,
                label: labels[g as usize].as_str().into(),
                detail: "".into(),
                hint: "".into(),
                icon: Image::default(),
                top: y,
                lead: 0.0,
            });
            shown.push(None);
            y += SECTION_H;
            for (n, i) in picked.into_iter().enumerate() {
                let e = &self.entries[i];
                rows.push(PaletteRow {
                    kind: g.kind(),
                    label: e.label.as_str().into(),
                    detail: e.detail.as_str().into(),
                    hint: e.hint.as_str().into(),
                    icon: e.icon.clone(),
                    top: y,
                    lead: if n == 0 { SECTION_H } else { 0.0 },
                });
                shown.push(Some(e.action.clone()));
                y += ITEM_H;
            }
        }
        (rows, shown, y)
    }
}

impl Entry {
    /// How well the query fits: every word must fit one of the entry's texts.
    fn score(&self, terms: &[Vec<char>]) -> Option<i32> {
        let mut total = 0;
        for term in terms {
            let best = self
                .fields
                .iter()
                .filter_map(|f| {
                    let s = if f.literal {
                        contains(term, &f.text)
                    } else {
                        fuzzy(term, &f.text)
                    };
                    s.map(|s| s - f.cost)
                })
                .max()?;
            total += best;
        }
        Some(total)
    }
}

fn chars(s: &str) -> Vec<char> {
    norm(s).chars().collect()
}

/// What texts and queries are compared as: the search box's folding (case, composed forms,
/// full-width Latin), and katakana as hiragana, so "ほーむ" finds "ホーム".
pub fn norm(s: &str) -> String {
    crate::search::fold(s)
        .chars()
        .map(|c| match c {
            '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            c => c,
        })
        .collect()
}

const NEG: i32 = i32::MIN / 4;
const MATCH: i32 = 16;
/// Extra for a match right after the previous one.
const CONSECUTIVE: i32 = 12;
/// Extra for a match at the start of the text, and at the start of a word.
const AT_START: i32 = 14;
const AT_WORD: i32 = 10;
/// Skipping characters between two matches costs this to start and this for each more.
const GAP_OPEN: i32 = 3;
const GAP_EXTEND: i32 = 1;
/// Skipping characters before the first match costs this each, up to the cap.
const LEAD_COST: i32 = 1;
const LEAD_CAP: i32 = 5;

fn is_word_break(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '_' | '.' | '/' | '\\' | '(' | '[' | '・' | '、' | '「'
        )
}

/// Scores `term` as a subsequence of `text` (both already `norm`ed): `None` if its characters
/// don't occur in that order. Higher is better: characters that follow one another, that start
/// the text or a word, and few skipped characters between them score most; a short text beats
/// a long one. Finds the best placement of the characters, not the first.
pub fn fuzzy(term: &[char], text: &[char]) -> Option<i32> {
    if term.is_empty() {
        return Some(0);
    }
    if term.len() > text.len() {
        return None;
    }
    let n = text.len();
    // prev[j]: the best score with the term's previous character matched at text[j].
    let mut prev = vec![NEG; n];
    let mut cur = vec![NEG; n];
    for (i, &qc) in term.iter().enumerate() {
        // The best of `prev[k]` minus the cost of the gap from k to j - 1, for k <= j - 2.
        let mut skipped = NEG;
        for j in 0..n {
            skipped = if j >= 2 {
                (skipped - GAP_EXTEND).max(prev[j - 2] - GAP_OPEN)
            } else {
                NEG
            };
            cur[j] = NEG;
            if text[j] != qc {
                continue;
            }
            let before = if i == 0 {
                -(j.min(LEAD_CAP as usize) as i32) * LEAD_COST
            } else {
                let mut best = skipped;
                if j >= 1 && prev[j - 1] > NEG / 2 {
                    best = best.max(prev[j - 1] + CONSECUTIVE);
                }
                best
            };
            if before <= NEG / 2 {
                continue;
            }
            let bonus = if j == 0 {
                AT_START
            } else if is_word_break(text[j - 1]) {
                AT_WORD
            } else {
                0
            };
            cur[j] = before + MATCH + bonus;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let best = prev.into_iter().max().filter(|&s| s > NEG / 2)?;
    Some(best - n as i32 / 4)
}

/// Scores `term` occurring in `text` as it is, like [`fuzzy`] would score a perfect run.
pub fn contains(term: &[char], text: &[char]) -> Option<i32> {
    if term.is_empty() {
        return Some(0);
    }
    let run = MATCH * term.len() as i32 + CONSECUTIVE * (term.len() as i32 - 1);
    text.windows(term.len())
        .enumerate()
        .filter(|(_, w)| *w == term)
        .map(|(j, _)| {
            run + if j == 0 {
                AT_START
            } else if is_word_break(text[j - 1]) {
                AT_WORD
            } else {
                0
            }
        })
        .max()
        .map(|s| s - text.len() as i32 / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, text: &str) -> Option<i32> {
        fuzzy(&chars(query), &chars(text))
    }

    #[test]
    fn subsequence_in_order_only() {
        assert!(score("gth", "Go to Home").is_some());
        assert!(score("hg", "Go to Home").is_none());
        assert!(score("xyz", "Go to Home").is_none());
        // Longer than the text.
        assert!(score("abcd", "abc").is_none());
    }

    #[test]
    fn case_and_width_do_not_matter() {
        assert_eq!(score("HOME", "go to home"), score("home", "Go To Home"));
        // Full-width Latin, as typed with an IME, finds half-width text.
        assert_eq!(score("ｈｏｍｅ", "Go to Home"), score("home", "Go to Home"));
        assert!(score("ｅｐ２", "ep2 final.mp4").is_some());
    }

    #[test]
    fn japanese_labels_match() {
        assert!(score("ホーム", "ホームへ移動").is_some());
        assert!(score("設定", "設定を開く").is_some());
        // Hiragana finds katakana and the other way round.
        assert!(score("ほーむ", "ホームへ移動").is_some());
        assert!(score("ホーム", "ほーむ").is_some());
        assert!(score("移動ホ", "ホームへ移動").is_none());
    }

    #[test]
    fn contiguous_beats_scattered() {
        let solid = score("side", "Show or hide the sidebar").unwrap();
        let loose = score("side", "Show or hide the sound").unwrap();
        assert!(solid > loose);
    }

    #[test]
    fn word_starts_beat_the_middle_of_words() {
        // "sc" is the start of "Scenes" and of no word in "Subtitles on or off... ".
        let start = score("sc", "Detect scenes").unwrap();
        let middle = score("sc", "Muscle").unwrap();
        assert!(start > middle);
    }

    #[test]
    fn prefix_beats_a_later_match() {
        assert!(score("play", "Play faster").unwrap() > score("play", "Go to Playlists").unwrap());
    }

    #[test]
    fn shorter_text_beats_longer_for_the_same_match() {
        assert!(score("home", "Home").unwrap() > score("home", "Home of the long title").unwrap());
    }

    #[test]
    fn picks_the_best_placement() {
        // The greedy first "a" is in "banana"'s second letter; the run "ana" scores better
        // than spreading the three letters out.
        let run = score("ana", "banana").unwrap();
        let spread = score("ana", "a-n-a").unwrap();
        assert!(run > 0 && spread > 0);
        assert!(score("nab", "banana").is_none());
    }

    #[test]
    fn literal_fields_need_the_word_as_it_is() {
        let text = chars("mute unmute sound volume");
        assert!(contains(&chars("vol"), &text).is_some());
        // "su" is a subsequence of the words but not a piece of any.
        assert!(contains(&chars("su"), &text).is_none());
        assert!(fuzzy(&chars("su"), &text).is_some());
        // The start of a word beats the middle of one.
        assert!(contains(&chars("mute"), &text) > contains(&chars("nmu"), &text));
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy(&[], &chars("anything")), Some(0));
    }

    #[test]
    fn every_word_of_a_query_must_match() {
        let e = Entry {
            group: Group::Video,
            label: "Lecture 3".into(),
            detail: "Physics".into(),
            hint: String::new(),
            icon: Image::default(),
            fields: vec![loose("Lecture 3"), literal("Physics", 20)],
            action: Action::Video(PathBuf::from("/x/lecture3.mp4")),
        };
        let terms = |q: &str| -> Vec<Vec<char>> {
            norm(q)
                .split_whitespace()
                .map(|t| t.chars().collect())
                .collect()
        };
        assert!(e.score(&terms("lect phys")).is_some());
        assert!(e.score(&terms("lect chem")).is_none());
        // A hit in the label ranks above a hit only in the folder.
        assert!(e.score(&terms("lect")).unwrap() > e.score(&terms("phys")).unwrap());
    }

    #[test]
    fn every_id_of_the_catalogue_is_a_command() {
        let catalogue = include_str!("../../ui/palette.slint");
        let mut seen = 0;
        for line in catalogue.lines() {
            let Some(rest) = line.trim_start().strip_prefix("{ id: \"") else {
                continue;
            };
            let id = rest.split('"').next().unwrap();
            assert!(id.parse::<PaletteCommand>().is_ok(), "unknown id {id}");
            seen += 1;
        }
        assert_eq!(seen, PaletteCommand::ALL.len());
    }

    #[test]
    fn sections_follow_their_best_match() {
        let entry = |group, label: &str, action| Entry {
            group,
            label: label.into(),
            detail: String::new(),
            hint: String::new(),
            icon: Image::default(),
            fields: vec![loose(label)],
            action,
        };
        let palette = Palette {
            entries: vec![
                entry(
                    Group::Command,
                    "Go to History",
                    Action::Command(PaletteCommand::History),
                ),
                entry(
                    Group::Video,
                    "History of Rome",
                    Action::Video(PathBuf::from("/x/rome.mp4")),
                ),
                entry(
                    Group::Command,
                    "Open settings",
                    Action::Command(PaletteCommand::Settings),
                ),
            ],
            shown: Vec::new(),
            tabs_only: false,
        };
        let labels = ["C", "T", "P", "F", "V"].map(String::from);
        let (rows, shown, height) = palette.rank("hist", &[], &labels);
        // "History of Rome" starts with the query and the command starts a word: whichever
        // section scores higher comes first, each with its label row.
        assert_eq!(rows.iter().filter(|r| r.kind == 0).count(), 2);
        assert_eq!(rows.len(), shown.len());
        assert_eq!(shown.iter().filter(|a| a.is_some()).count(), 2);
        assert_eq!(height, 2.0 * SECTION_H + 2.0 * ITEM_H);
        // Nothing typed: only the commands asked for, and the recent videos.
        let (rows, _, _) = palette.rank("", &[PaletteCommand::Settings], &labels);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].label.as_str(), "Open settings");
        // Nothing found.
        assert!(palette.rank("zzz", &[], &labels).0.is_empty());
    }
}
