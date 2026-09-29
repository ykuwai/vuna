//! User preferences kept between runs (config dir, `settings.json`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use vuna_core::Accent;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub accent: Accent,
    /// The "What vuna can do" tour on Home was minimized.
    pub intro_dismissed: bool,
    /// Hover previews on Home show subtitles (the CC button on the card, like YouTube's).
    pub preview_captions: bool,
    /// Settings → AI assistant switched off: MCP calls are refused.
    pub mcp_disabled: bool,
    /// Width of the expanded sidebar in logical pixels, if the user dragged it (else 232).
    pub sidebar_width: Option<f32>,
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
