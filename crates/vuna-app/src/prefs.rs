//! User preferences kept between runs (config dir, `settings.json`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use vuna_core::Accent;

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
    /// Folder pages sorted other than by name, by folder path. Keyed by string (JSON keys
    /// must be; a path that isn't valid Unicode is stored lossily and simply never matches).
    pub folder_sorts: std::collections::BTreeMap<String, crate::home::FolderSort>,
    /// Autoplay switched off (it is on by default): when a video ends, the next one in the
    /// playlist or folder does not start by itself (D-060).
    pub autoplay_off: bool,
    /// The named order of the player's "same folder" list, by folder path, when it is not by
    /// name. A folder the user reordered by hand has its order in the library instead.
    pub panel_sorts: std::collections::BTreeMap<String, crate::home::FolderSort>,
}

impl Prefs {
    /// How the folder page of `dir` is sorted (by name unless the user picked another order).
    pub fn folder_sort(&self, dir: &std::path::Path) -> crate::home::FolderSort {
        self.folder_sorts
            .get(dir.to_string_lossy().as_ref())
            .copied()
            .unwrap_or_default()
    }

    pub fn set_folder_sort(&mut self, dir: &std::path::Path, sort: crate::home::FolderSort) {
        let key = dir.to_string_lossy().into_owned();
        if sort == crate::home::FolderSort::default() {
            self.folder_sorts.remove(&key);
        } else {
            self.folder_sorts.insert(key, sort);
        }
    }
}

impl Prefs {
    /// How the side panel lists the videos of `dir` when the user has not ordered them by hand.
    pub fn panel_sort(&self, dir: &std::path::Path) -> crate::home::FolderSort {
        self.panel_sorts
            .get(dir.to_string_lossy().as_ref())
            .copied()
            .unwrap_or_default()
    }

    pub fn set_panel_sort(&mut self, dir: &std::path::Path, sort: crate::home::FolderSort) {
        let key = dir.to_string_lossy().into_owned();
        if sort == crate::home::FolderSort::default() {
            self.panel_sorts.remove(&key);
        } else {
            self.panel_sorts.insert(key, sort);
        }
    }
}

fn path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "vuna").map(|d| d.config_dir().join("settings.json"))
}

impl Prefs {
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

/// Display name for an accent (the same in every language: they are names, like "Moss").
pub fn accent_name(a: Accent) -> &'static str {
    match a {
        Accent::Iris => "Iris",
        Accent::Tide => "Tide",
        Accent::Ember => "Ember",
        Accent::Moss => "Moss",
        Accent::Rose => "Rose",
        Accent::Gold => "Gold",
    }
}

pub fn color(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}
