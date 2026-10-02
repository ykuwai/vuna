//! User preferences kept between runs (config dir, `settings.json`).

use crate::home::FolderSort;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use vuna_core::Accent;

/// A sort remembered per folder, by folder path. Keyed by string (JSON keys must be; a path
/// that isn't valid Unicode is stored lossily and simply never matches).
type Sorts = std::collections::BTreeMap<String, FolderSort>;

/// A scope remembered per folder (D-111): the number of a `MediaKinds` set, by folder path.
type Scopes = std::collections::BTreeMap<String, u8>;

/// Reads a map of sorts and keeps the entries it understands. A sort written by a newer vuna
/// (one this build has no name for) drops out, so one unknown name never costs the user every
/// other setting.
fn tolerant_sorts<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Sorts, D::Error> {
    let raw = std::collections::BTreeMap::<String, serde_json::Value>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .filter_map(|(k, v)| Some((k, serde_json::from_value(v).ok()?)))
        .collect())
}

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
    #[serde(deserialize_with = "tolerant_sorts")]
    pub folder_sorts: Sorts,
    /// Autoplay switched off (it is on by default): when a video ends, the next one in the
    /// playlist or folder does not start by itself (D-060).
    pub autoplay_off: bool,
    /// Settings → "Hide folders without videos and combine deep folders" switched off (it is
    /// on by default): every folder is listed, each on its own (D-081).
    pub tidy_folders_off: bool,
    /// The named order of the player's "same folder" list, by folder path, when it is not by
    /// name. A folder the user reordered by hand has its order in the library instead.
    #[serde(deserialize_with = "tolerant_sorts")]
    pub panel_sorts: Sorts,
    /// Settings → "Handle photos" (D-111, D-112), off by default: with it off vuna lists only
    /// videos and shows nothing about photos.
    pub photos_enabled: bool,
    /// What a folder page shows, by folder path: videos (the default, stored as no entry),
    /// photos or both (D-111).
    pub folder_kinds: Scopes,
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

    /// What the folder page of `dir` shows: videos unless the user picked photos or both.
    /// Whether photos may show at all is `photos_enabled`; this is only what was chosen.
    pub fn folder_kinds(&self, dir: &Path) -> crate::folder::MediaKinds {
        use crate::folder::MediaKinds;
        self.folder_kinds
            .get(dir.to_string_lossy().as_ref())
            .and_then(|b| MediaKinds::from_bits(*b))
            .unwrap_or(MediaKinds::VIDEO)
    }

    pub fn set_folder_kinds(&mut self, dir: &Path, kinds: crate::folder::MediaKinds) {
        let key = dir.to_string_lossy().into_owned();
        if kinds == crate::folder::MediaKinds::VIDEO {
            self.folder_kinds.remove(&key);
        } else {
            self.folder_kinds.insert(key, kinds.bits());
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::MediaKinds;

    fn parse(json: &str) -> Prefs {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn photos_are_off_and_folders_show_videos_until_chosen() {
        let prefs = Prefs::default();
        assert!(!prefs.photos_enabled);
        assert_eq!(prefs.folder_kinds(Path::new("/a")), MediaKinds::VIDEO);
        // Settings written before photos existed load with both defaults.
        let old = parse(r#"{"theme":"dark","folder_sorts":{"/v":"size"},"autoplay_off":true}"#);
        assert!(!old.photos_enabled);
        assert_eq!(old.folder_kinds(Path::new("/v")), MediaKinds::VIDEO);
        assert!(old.folder_kinds.is_empty());
    }

    #[test]
    fn the_scope_is_kept_per_folder_and_the_default_is_no_entry() {
        let mut prefs = Prefs::default();
        prefs.set_folder_kinds(Path::new("/trip"), MediaKinds::ALL_VISUAL);
        prefs.set_folder_kinds(Path::new("/shots"), MediaKinds::IMAGE);
        assert_eq!(
            prefs.folder_kinds(Path::new("/trip")),
            MediaKinds::ALL_VISUAL
        );
        assert_eq!(prefs.folder_kinds(Path::new("/shots")), MediaKinds::IMAGE);
        assert_eq!(prefs.folder_kinds(Path::new("/other")), MediaKinds::VIDEO);
        let back = parse(&serde_json::to_string(&prefs).unwrap());
        assert_eq!(
            back.folder_kinds(Path::new("/trip")),
            MediaKinds::ALL_VISUAL
        );
        assert_eq!(back.folder_kinds(Path::new("/shots")), MediaKinds::IMAGE);
        // Choosing videos again forgets the folder.
        prefs.set_folder_kinds(Path::new("/trip"), MediaKinds::VIDEO);
        assert!(!prefs.folder_kinds.contains_key("/trip"));
        assert_eq!(prefs.folder_kinds.len(), 1);
    }

    #[test]
    fn a_scope_this_build_does_not_know_means_videos() {
        let prefs = parse(r#"{"folder_kinds":{"/a":4,"/b":0,"/c":200,"/d":2}}"#);
        assert_eq!(prefs.folder_kinds(Path::new("/a")), MediaKinds::VIDEO);
        assert_eq!(prefs.folder_kinds(Path::new("/b")), MediaKinds::VIDEO);
        assert_eq!(prefs.folder_kinds(Path::new("/c")), MediaKinds::VIDEO);
        assert_eq!(prefs.folder_kinds(Path::new("/d")), MediaKinds::IMAGE);
    }

    #[test]
    fn a_sort_from_a_newer_build_does_not_cost_the_other_settings() {
        let prefs = parse(
            r#"{"theme":"light","photos_enabled":true,
                "folder_sorts":{"/a":"taken","/b":"warp-speed","/c":"size"},
                "panel_sorts":{"/a":"from-the-future"}}"#,
        );
        assert_eq!(prefs.theme, vuna_core::Theme::Light);
        assert!(prefs.photos_enabled);
        assert_eq!(prefs.folder_sort(Path::new("/a")), FolderSort::Taken);
        // Unknown names drop out: that folder is sorted by name again.
        assert_eq!(prefs.folder_sort(Path::new("/b")), FolderSort::Name);
        assert_eq!(prefs.folder_sort(Path::new("/c")), FolderSort::Size);
        assert_eq!(prefs.panel_sort(Path::new("/a")), FolderSort::Name);
    }

    #[test]
    fn taken_is_saved_by_name() {
        let mut prefs = Prefs::default();
        prefs.set_folder_sort(Path::new("/p"), FolderSort::Taken);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains(r#""/p":"taken""#), "{json}");
        assert_eq!(parse(&json).folder_sort(Path::new("/p")), FolderSort::Taken);
    }
}
