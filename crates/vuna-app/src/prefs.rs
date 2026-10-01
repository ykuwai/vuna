//! User preferences kept between runs (config dir, `settings.json`).

use crate::home::FolderSort;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use vuna_core::Accent;

/// A sort remembered per folder, by folder path. Keyed by string (JSON keys must be; a path
/// that isn't valid Unicode is stored lossily and simply never matches).
type Sorts = std::collections::BTreeMap<String, FolderSort>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Settings → Theme: System (follow the OS), Light or Dark.
    pub theme: vuna_core::Theme,
    pub accent: Accent,
    /// Settings → Size of the display, in percent (0 or missing: 100). See `zoom`.
    pub zoom: u32,
    /// The "What vuna can do" tour on Home was minimized.
    pub intro_dismissed: bool,
    /// Hover previews on Home show subtitles (the CC button on the card, like YouTube's).
    pub preview_captions: bool,
    /// Settings → AI assistant switched off: MCP calls are refused.
    pub mcp_disabled: bool,
    /// Settings → Ambient mode switched off (it is on by default): no glow in the letterbox bars.
    pub ambient_off: bool,
    /// Width of the expanded sidebar in logical pixels, if the user dragged it (else 232).
    pub sidebar_width: Option<f32>,
    /// Width of the side panel (chapters, same folder, queue) if the user dragged it (else 360).
    pub panel_width: Option<f32>,
    /// Folder pages sorted other than by name, by folder path.
    pub folder_sorts: Sorts,
    /// Autoplay switched off (it is on by default): when a video ends, the next one in the
    /// playlist or folder does not start by itself (D-060).
    pub autoplay_off: bool,
    /// Settings → "Hide folders without videos and combine deep folders" switched off (it is
    /// on by default): every folder is listed, each on its own (D-081).
    pub tidy_folders_off: bool,
    /// The named order of the player's "same folder" list, by folder path, when it is not by
    /// name. A folder the user reordered by hand has its order in the library instead.
    pub panel_sorts: Sorts,
    /// Settings → "Tab position" is Left: the tabs stand in a column down the left edge instead
    /// of along the top (D-092).
    pub tabs_left: bool,
    /// The tab column is folded to the rail of icons.
    pub tab_column_collapsed: bool,
    /// Settings → "What full screen shows for keyboard actions" (D-097). Missing: Normal.
    pub key_feedback: crate::feedback::KeyFeedback,
}

/// The sort remembered for `dir` in `map` (by name unless another one was picked).
fn sort_of(map: &Sorts, dir: &Path) -> FolderSort {
    map.get(dir.to_string_lossy().as_ref())
        .copied()
        .unwrap_or_default()
}

/// Remembers `sort` for `dir`; the default is stored as no entry at all.
fn set_sort(map: &mut Sorts, dir: &Path, sort: FolderSort) {
    let key = dir.to_string_lossy().into_owned();
    if sort == FolderSort::default() {
        map.remove(&key);
    } else {
        map.insert(key, sort);
    }
}

/// The directory vuna keeps its settings and the MCP token in.
pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "vuna").map(|d| d.config_dir().to_path_buf())
}

fn path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.json"))
}

/// Changes the shared settings and saves them.
pub fn update(prefs: &RefCell<Prefs>, change: impl FnOnce(&mut Prefs)) {
    change(&mut prefs.borrow_mut());
    prefs.borrow().save();
}

impl Prefs {
    /// How the folder page of `dir` is sorted (by name unless the user picked another order).
    pub fn folder_sort(&self, dir: &Path) -> FolderSort {
        sort_of(&self.folder_sorts, dir)
    }

    pub fn set_folder_sort(&mut self, dir: &Path, sort: FolderSort) {
        set_sort(&mut self.folder_sorts, dir, sort);
    }

    /// How the side panel lists the videos of `dir` when the user has not ordered them by hand.
    pub fn panel_sort(&self, dir: &Path) -> FolderSort {
        sort_of(&self.panel_sorts, dir)
    }

    pub fn set_panel_sort(&mut self, dir: &Path, sort: FolderSort) {
        set_sort(&mut self.panel_sorts, dir, sort);
    }

    /// Missing or unreadable settings fall back to the defaults.
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_string_pretty(self) {
            Ok(json) => {
                if let Err(e) = std::fs::write(&p, json) {
                    tracing::warn!("could not save settings: {e}");
                }
            }
            Err(e) => tracing::warn!("settings: {e}"),
        }
    }
}
