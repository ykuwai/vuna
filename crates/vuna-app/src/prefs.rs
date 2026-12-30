//! User preferences kept between runs (config dir, `settings.json`).

use crate::home::FolderSort;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use vuna_core::Accent;

/// Whether this copy looks lyrics up on lrclib.net. The two stores' do not: they ask for the rights
/// to what an app shows. The App Store has a build of its own (see Cargo.toml).
pub fn offers_online_lyrics() -> bool {
    cfg!(feature = "online-lyrics") && !crate::from_microsoft_store()
}

/// A sort remembered per folder, by folder path. Keyed by string (JSON keys must be; a path
/// that isn't valid Unicode is stored lossily and simply never matches).
type Sorts = std::collections::BTreeMap<String, FolderSort>;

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

/// A width that is not a number reads as NaN, which [`ListColumns::sane`] replaces with the
/// usual width: one odd column costs none of the others.
fn width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(raw.as_f64().map_or(f32::NAN, |w| w as f32))
}

/// A list of words: what is not a string (written by another version) drops out, the rest stays.
fn strings<'de, D: serde::Deserializer<'de>, C: FromIterator<String>>(d: D) -> Result<C, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    let items = match raw {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    };
    Ok(items
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::String(s) => Some(s),
            _ => None,
        })
        .collect())
}

/// The widths of the folder list's columns, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListColumns {
    #[serde(deserialize_with = "width")]
    pub name: f32,
    #[serde(deserialize_with = "width")]
    pub date: f32,
    #[serde(deserialize_with = "width")]
    pub size: f32,
    #[serde(deserialize_with = "width")]
    pub length: f32,
    #[serde(deserialize_with = "width")]
    pub kind: f32,
}

impl Default for ListColumns {
    fn default() -> Self {
        ListColumns {
            name: 360.0,
            date: 150.0,
            size: 84.0,
            length: 72.0,
            kind: 60.0,
        }
    }
}

impl ListColumns {
    /// The widths a settings file may hold: a width outside what the headings allow (or not a
    /// number) is the usual one.
    pub fn sane(self) -> Self {
        let d = ListColumns::default();
        let pick = |w: f32, fallback: f32| {
            if w.is_finite() && (40.0..=1600.0).contains(&w) {
                w
            } else {
                fallback
            }
        };
        ListColumns {
            name: pick(self.name, d.name),
            date: pick(self.date, d.date),
            size: pick(self.size, d.size),
            length: pick(self.length, d.length),
            kind: pick(self.kind, d.kind),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Settings → Theme: System (follow the OS), Light or Dark.
    pub theme: vuna_core::Theme,
    pub accent: Accent,
    /// Settings, Language: a code of `vuna_core::i18n` (the language of the interface), or empty
    /// (the default) for Automatic, which follows the system. A code this build does not have is
    /// read as Automatic.
    pub language: String,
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
    /// Height of the video editor's band if the user dragged its top edge (else 150).
    pub edit_band_height: Option<f32>,
    /// Folder pages sorted other than by name, by folder path.
    #[serde(deserialize_with = "tolerant_sorts")]
    pub folder_sorts: Sorts,
    /// Autoplay switched off (it is on by default): when a video ends, the next one in the
    /// playlist or folder does not start by itself (D-060).
    pub autoplay_off: bool,
    /// Settings, Updates: "auto" (or empty, the default), "notify" or "off" (`vuna_update`).
    pub update_policy: String,
    /// Settings → "Hide folders without videos and combine deep folders" switched off (it is
    /// on by default): every folder is listed, each on its own (D-081).
    pub tidy_folders_off: bool,
    /// The named order of the player's "same folder" list, by folder path, when it is not by
    /// name. A folder the user reordered by hand has its order in the library instead.
    #[serde(deserialize_with = "tolerant_sorts")]
    pub panel_sorts: Sorts,
    /// The kinds chip the user chose last (the number of a `MediaKinds` set): one choice
    /// for every folder page, not one per folder. 0 (never chosen, or a number this build does
    /// not know) means everything. Older files kept `photos_enabled` and a per-folder
    /// `folder_kinds`; both are ignored.
    pub media_filter: u8,
    /// Photo cards show their file names under the picture. Off, a name appears over the bottom
    /// of a photo only while the pointer is on it.
    pub photo_names: bool,
    /// File-name display only: 0 preserves existing views, 1 shows extensions, 2 hides them.
    pub extension_display: i32,
    /// Folder pages list their files in rows (name, date, size, length) instead of tiles.
    pub folder_list_view: bool,
    /// The order of the "Video editing" page (a number of `EditSort`; 0, the newest work first,
    /// is the default).
    pub video_edits_sort: i32,
    /// The archived edits are shown on the "Video editing" page (they are folded away by
    /// default).
    pub video_edits_archive_open: bool,
    /// The widths of the list view's columns, as dragged.
    pub list_columns: ListColumns,
    /// Settings, Playback: the mouse wheel does not zoom a video (off, the default, it does).
    pub video_zoom_off: bool,
    /// Settings, "How photos open": a plain click on a photo opens it in a tab (off, the
    /// default, it floats over the page in front).
    pub photo_in_tab: bool,
    /// Settings, "How videos open": a plain click on a video opens it in a new tab (off, the
    /// default, it opens as the next page of the tab it was clicked in, D-193).
    pub video_in_tab: bool,
    /// The size of the thumbnails on folder pages, in steps from the usual size (0): negative is
    /// smaller, positive larger (see `photo::justified::SCALES`). One choice for every folder,
    /// for photos and videos alike.
    pub thumb_step: i32,
    /// The sort a folder had before Shuffle was switched on, by folder path, so switching it
    /// off brings that order back (the folder's own entry in `folder_sorts` says Shuffle while
    /// it is on).
    #[serde(deserialize_with = "tolerant_sorts")]
    pub sorts_before_shuffle: Sorts,
    /// Settings → "Tab position" is Left: the tabs stand in a column down the left edge instead
    /// of along the top (D-092).
    pub tabs_left: bool,
    /// The tab column is folded to the rail of icons.
    pub tab_column_collapsed: bool,
    /// Settings → "What full screen shows for keyboard actions" (D-097). Missing: Normal.
    pub key_feedback: crate::feedback::KeyFeedback,
    /// The folder pages that list everything below them too ("include subfolders", D-132), by
    /// folder path. A folder is in it only while the choice is on: off is the default.
    #[serde(deserialize_with = "strings")]
    pub flat_folders: std::collections::BTreeSet<String>,
    /// The category Settings was on last (the id the sheet uses: "appearance", "playback", ...).
    /// Empty or an id this build does not know: the first one.
    pub settings_category: String,
    /// The photo slideshow's interval in seconds. 0 (never chosen) is the default, and a number
    /// that is not on offer is read as the nearest one (see `viewer::slideshow::snap_secs`).
    pub slideshow_secs: u32,
    /// The slideshow stops at the last photo instead of starting over.
    pub slideshow_loop_off: bool,
    pub slideshow_shuffle: bool,
    /// Starting a slideshow puts the window in full screen.
    pub slideshow_fullscreen: bool,
    /// Settings, Photos: how a photo changed by hand dissolves into the next. Missing, or a name
    /// this build does not know: 0.2 s.
    pub switch_fade: crate::viewer::slideshow::SwitchFade,
    /// Settings, "Stop at the end of a video" (D-131): how long a video held at its end waits
    /// before a forward key goes on, or off. A name this build does not know is the default.
    pub end_stop: vuna_core::seek_end::EndStop,
    /// Settings, Playback, "When a video has a saved position": continue (the default), continue
    /// with a way back, or start over. A name this build does not know is the default.
    pub resume_mode: vuna_core::ResumeMode,
    /// Words of Home's mix list suggestions the user chose not to see again, in lower case.
    /// Settings brings them back.
    #[serde(deserialize_with = "strings")]
    pub mix_dismissed: std::collections::BTreeSet<String>,
    /// The last searches, newest first (see `search_history`), offered while the box is empty.
    #[serde(deserialize_with = "strings")]
    pub search_history: Vec<String>,
    /// The volume (percent) the last video was left at, and whether it was muted: new videos
    /// start there (see `audio_memory`). Missing: full volume, not muted.
    pub volume: Option<f64>,
    pub muted: bool,
    /// Settings, Playback: a frame copied or saved as an image has no subtitles on it (they are
    /// on it by default).
    pub frame_subtitles_off: bool,
    /// Settings, Playback: the scissors at the top right of a video are hidden (they show by
    /// default). The E key and the context menu still open the editor.
    pub edit_button_off: bool,
    /// Settings, Playback: the play page does not say how many times a file was played (it
    /// does by default).
    pub play_count_off: bool,
    /// The play page in theater mode (the T key): the player across the page, the column put
    /// away. Off by default.
    pub theater: bool,
    /// Where the picture in picture window was left: its size, and its place on a screen. A value
    /// this build cannot read costs nothing else (see `pip`).
    #[serde(deserialize_with = "tolerant")]
    pub pip: Option<crate::pip::Saved>,
    /// The sidebar's pages: which are listed and which sit under "More", in order. A value
    /// this build cannot read is left out (the default layout).
    #[serde(deserialize_with = "tolerant")]
    pub sidebar_layout: Option<crate::sidebar_layout::Stored>,
    /// Settings, Playback, "Play on a device", once it was switched there. Read it through
    /// [`Prefs::plays_on_devices`]: it is off until switched on, because looking for devices
    /// makes the system ask for access to the local network.
    pub cast_on: Option<bool>,
    /// The same setting as 0.1.2 and older kept it, when it was on by default. Only read.
    pub cast_off: bool,
    /// The question before the first send to a device was answered with yes (D-205). Asked once.
    pub cast_consented: bool,
    /// Settings, Playback, "Online lyrics (LRCLIB)" switched off (it is on by default): a song
    /// without lyrics of its own is not looked up on lrclib.net, and nothing is sent there. Read it through
    /// [`Prefs::online_lyrics`].
    pub online_lyrics_off: bool,
    /// The size of the lyrics on the play page of a song (the lyrics tab's 小/中/大): -1 small,
    /// 0 medium (the default), 1 large. Another value reads as medium.
    pub lyrics_size: i8,
    /// The play page of a song shows the lyrics large on its stage, the artwork at the left.
    pub lyrics_big: bool,
    /// Settings, Automatic subtitles: the engine, `apple` or `whisper`. Empty, or one this build
    /// cannot run: Apple's where it runs, else Whisper.
    pub speech_engine: String,
    /// The Whisper model, an id of `vuna_speech::catalog`. Empty or unknown: the default.
    pub speech_model: String,
    /// A local whisper.cpp model, used instead of the catalogue when nonempty.
    pub speech_model_path: String,
    /// The language of the subtitles, `ja` or `en`; empty for Automatic.
    pub speech_language: String,
    /// The sheet of the first "Make subtitles" was answered with yes: later ones start at once.
    pub speech_confirmed: bool,
    /// What the file held when it was read (see `Origin`).
    #[serde(skip)]
    pub(crate) origin: Origin,
}

type Map = serde_json::Map<String, serde_json::Value>;

/// The settings file as it was read, so a save writes back unchanged whatever this build could
/// not read or does not know: a key of a newer (or older) build, a theme name from the future, a
/// number out of range. Only a setting the user changed here replaces what the file had.
#[derive(Debug, Clone, Default)]
pub(crate) struct Origin {
    /// Every key of the file, as written there.
    raw: Map,
    /// The settings as this build read them, written out (to tell a change from no change).
    read: Map,
}

impl Prefs {
    /// Reads the text of a settings file. Each key is read on its own terms: one this build
    /// cannot read (a wrong type, a name it does not know, a number out of range) is the
    /// default and costs nothing else. `Err` only when the text is not a JSON object at all.
    pub(crate) fn from_json(text: &str) -> Result<Prefs, serde_json::Error> {
        let raw: Map = serde_json::from_str(text)?;
        let mut usable = raw.clone();
        let mut prefs = loop {
            match serde_json::from_value::<Prefs>(serde_json::Value::Object(usable.clone())) {
                Ok(p) => break p,
                Err(_) => {
                    let bad: Vec<String> = usable
                        .iter()
                        .filter(|(k, v)| {
                            let mut one = Map::new();
                            one.insert((*k).clone(), (*v).clone());
                            serde_json::from_value::<Prefs>(serde_json::Value::Object(one)).is_err()
                        })
                        .map(|(k, _)| k.clone())
                        .collect();
                    if bad.is_empty() {
                        tracing::warn!("settings: not readable as a whole; the defaults are used");
                        break Prefs::default();
                    }
                    for k in bad {
                        tracing::warn!("settings: \"{k}\" could not be read; it is kept as it is");
                        usable.remove(&k);
                    }
                }
            }
        };
        prefs.origin = Origin {
            read: prefs.as_map(),
            raw,
        };
        Ok(prefs)
    }

    /// The settings written out, without what the file had.
    fn as_map(&self) -> Map {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(m)) => m,
            _ => Map::new(),
        }
    }

    /// The text a save writes: these settings, with every key the user did not change here
    /// exactly as the file had it.
    pub(crate) fn to_json(&self) -> serde_json::Result<String> {
        let mut out = self.as_map();
        for (k, v) in &self.origin.raw {
            if out.get(k) == self.origin.read.get(k) {
                out.insert(k.clone(), v.clone());
            }
        }
        serde_json::to_string_pretty(&serde_json::Value::Object(out))
    }

    /// Reads the settings file at `p`. A missing file is the defaults; one that is not a
    /// settings file at all is copied aside (`settings.json.bad-<seconds>`) before anything can
    /// write over it, and the defaults are used.
    fn load_from(p: &Path) -> Prefs {
        let text = match std::fs::read_to_string(p) {
            Ok(t) => t,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("settings: {} not read: {e}", p.display());
                }
                return Prefs::default();
            }
        };
        match Prefs::from_json(&text) {
            Ok(prefs) => prefs,
            Err(e) => {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let mut name = p.as_os_str().to_owned();
                name.push(format!(".bad-{secs}"));
                let aside = PathBuf::from(name);
                match std::fs::copy(p, &aside) {
                    Ok(_) => tracing::warn!(
                        "settings: {} is not readable ({e}); kept as {}, the defaults are used",
                        p.display(),
                        aside.display()
                    ),
                    Err(c) => tracing::warn!(
                        "settings: {} is not readable ({e}) and could not be copied aside: {c}",
                        p.display()
                    ),
                }
                Prefs::default()
            }
        }
    }

    /// Writes the settings to `p` in one step: a temporary file next to it, flushed to disk,
    /// renamed over it. A crash or a full disk leaves the old file whole.
    fn save_to(&self, p: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let json = self.to_json().map_err(std::io::Error::other)?;
        let dir = p.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut name = p.file_name().unwrap_or_default().to_owned();
        name.push(format!(".tmp-{}", std::process::id()));
        let tmp = dir.join(name);
        let written = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, p)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }
}

/// A value that does not read (written by another version) as none, not as a broken file.
fn tolerant<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(raw).ok())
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
    vuna_library::profile::profile().map(|p| p.config)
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
    /// The slideshow's interval in seconds, one of the choices on offer.
    pub fn slideshow_secs(&self) -> u32 {
        crate::viewer::slideshow::snap_secs(self.slideshow_secs)
    }

    /// How a slideshow started now runs. Videos of the viewer's list play in it (D-188).
    pub fn slideshow(&self) -> crate::viewer::slideshow::Settings {
        crate::viewer::slideshow::Settings {
            interval: std::time::Duration::from_secs(u64::from(self.slideshow_secs())),
            looping: !self.slideshow_loop_off,
            shuffle: self.slideshow_shuffle,
            skip_videos: false,
        }
    }

    /// How the folder page of `dir` is sorted (by name unless the user picked another order).
    pub fn folder_sort(&self, dir: &Path) -> FolderSort {
        sort_of(&self.folder_sorts, dir)
    }

    #[cfg(test)]
    pub fn set_folder_sort(&mut self, dir: &Path, sort: FolderSort) {
        set_sort(&mut self.folder_sorts, dir, sort);
    }

    /// The order the folder page of `dir` is in, not counting Shuffle: while it is on, the sort
    /// it replaced (by name if there is none to bring back).
    pub fn folder_base_sort(&self, dir: &Path) -> FolderSort {
        match self.folder_sort(dir) {
            FolderSort::Shuffle => sort_of(&self.sorts_before_shuffle, dir),
            sort => sort,
        }
    }

    /// Shuffle was switched on for `dir`: the order it replaces is kept for when it is off.
    pub fn shuffle_on(&mut self, dir: &Path) {
        let before = match self.folder_sort(dir) {
            FolderSort::Shuffle => return,
            sort => sort,
        };
        set_sort(&mut self.sorts_before_shuffle, dir, before);
        set_sort(&mut self.folder_sorts, dir, FolderSort::Shuffle);
    }

    /// A named order was picked for `dir` (or Shuffle was switched off): it replaces Shuffle,
    /// and nothing is kept to bring back.
    pub fn pick_folder_sort(&mut self, dir: &Path, sort: FolderSort) {
        set_sort(&mut self.sorts_before_shuffle, dir, FolderSort::default());
        set_sort(&mut self.folder_sorts, dir, sort);
    }

    /// Whether the folder page of `dir` lists the folders below it too.
    pub fn include_subfolders(&self, dir: &Path) -> bool {
        self.flat_folders.contains(dir.to_string_lossy().as_ref())
    }

    /// Remembers the choice for `dir` (off is stored as no entry at all).
    pub fn set_include_subfolders(&mut self, dir: &Path, on: bool) {
        let key = dir.to_string_lossy().into_owned();
        if on {
            self.flat_folders.insert(key);
        } else {
            self.flat_folders.remove(&key);
        }
    }

    /// How the side panel lists the videos of `dir` when the user has not ordered them by hand.
    pub fn panel_sort(&self, dir: &Path) -> FolderSort {
        sort_of(&self.panel_sorts, dir)
    }

    pub fn set_panel_sort(&mut self, dir: &Path, sort: FolderSort) {
        set_sort(&mut self.panel_sorts, dir, sort);
    }

    /// The order the user picked for the side panel of `dir`, if they ever did. Unlike
    /// [`Prefs::panel_sort`] it tells a pick of name order from no pick (a viewer's list keeps
    /// the order of its page until one is picked).
    pub fn panel_sort_chosen(&self, dir: &Path) -> Option<FolderSort> {
        self.panel_sorts
            .get(dir.to_string_lossy().as_ref())
            .copied()
    }

    /// Remembers `sort` as picked for the side panel of `dir`, name order too.
    pub fn choose_panel_sort(&mut self, dir: &Path, sort: FolderSort) {
        self.panel_sorts
            .insert(dir.to_string_lossy().into_owned(), sort);
    }

    /// The side panel of `dir` has no order picked any more.
    pub fn forget_panel_sort(&mut self, dir: &Path) {
        self.panel_sorts.remove(dir.to_string_lossy().as_ref());
    }

    /// What a folder page shows: what the user chose last, everything at first.
    pub fn media_filter(&self) -> crate::folder::MediaKinds {
        use crate::folder::MediaKinds;
        MediaKinds::from_bits(self.media_filter).unwrap_or(MediaKinds::ALL_VISUAL)
    }

    /// Whether lyrics are looked up on lrclib.net: the setting, in a copy that does it at all.
    pub fn online_lyrics(&self) -> bool {
        offers_online_lyrics() && !self.online_lyrics_off
    }

    /// Missing or unreadable settings fall back to the defaults (see `load_from`).
    /// Whether play on a device is on: no button, and nothing looks for devices, without it.
    /// Settings of an older version, where it was on by default, keep it on only if a video
    /// was sent to a device with it.
    pub fn plays_on_devices(&self) -> bool {
        self.cast_on
            .unwrap_or(self.cast_consented && !self.cast_off)
    }

    pub fn load() -> Self {
        let mut prefs = path().map(|p| Prefs::load_from(&p)).unwrap_or_default();
        crate::search_history::tidy(&mut prefs.search_history);
        prefs
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Err(e) = self.save_to(&p) {
            tracing::warn!("could not save settings: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::MediaKinds;

    fn parse(json: &str) -> Prefs {
        Prefs::from_json(json).unwrap()
    }

    /// The text a save writes, read back as plain JSON.
    fn saved(prefs: &Prefs) -> serde_json::Value {
        serde_json::from_str(&prefs.to_json().unwrap()).unwrap()
    }

    /// One value of a wrong type, a name this build does not know or a number out of range
    /// costs that setting only, and the file keeps it as it was until it is changed here.
    #[test]
    fn one_odd_value_costs_only_its_own_setting_and_is_written_back_as_it_was() {
        let text = r#"{"theme":"sepia","accent":42,"key_feedback":"loud","zoom":"120",
            "media_filter":300,"thumb_step":2.5,"autoplay_off":true,"tabs_left":true,
            "list_columns":{"name":"wide","date":200},
            "search_history":["cats",7,"dogs"],"flat_folders":[1,"/a"],
            "resume_mode":"tomorrow","from_the_future":{"x":1}}"#;
        let prefs = parse(text);
        assert!(
            prefs.autoplay_off && prefs.tabs_left,
            "the readable settings are kept"
        );
        assert_eq!(prefs.theme, vuna_core::Theme::default());
        assert_eq!(
            (prefs.zoom, prefs.media_filter, prefs.thumb_step),
            (0, 0, 0)
        );
        let cols = prefs.list_columns.sane();
        assert_eq!(cols.name, ListColumns::default().name);
        assert_eq!(cols.date, 200.0);
        assert_eq!(
            prefs.search_history,
            vec!["cats".to_owned(), "dogs".to_owned()]
        );
        assert!(prefs.include_subfolders(Path::new("/a")));
        // Saved without a change: every odd value and the unknown key are as the file had them.
        let back = saved(&prefs);
        for key in [
            "theme",
            "accent",
            "key_feedback",
            "zoom",
            "media_filter",
            "thumb_step",
            "list_columns",
            "search_history",
            "flat_folders",
            "resume_mode",
            "from_the_future",
        ] {
            let was: serde_json::Value =
                serde_json::from_str::<serde_json::Value>(text).unwrap()[key].clone();
            assert_eq!(back[key], was, "{key} written back as it was");
        }
        // A setting changed here replaces what the file had.
        let mut changed = prefs.clone();
        changed.theme = vuna_core::Theme::Dark;
        changed.resume_mode = vuna_core::ResumeMode::Beginning;
        let back = saved(&changed);
        assert_eq!(back["theme"], "dark");
        assert_eq!(back["resume_mode"], "beginning");
        assert_eq!(back["accent"], 42, "the others still as they were");
    }

    /// A file that is not settings at all is copied aside before anything writes over it, and a
    /// save replaces the file in one step.
    #[test]
    fn an_unreadable_file_is_kept_aside_and_a_save_replaces_the_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        assert!(!Prefs::load_from(&p).autoplay_off, "no file: the defaults");
        std::fs::write(&p, "{ not json").unwrap();
        let prefs = Prefs::load_from(&p);
        assert!(!prefs.tabs_left);
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.json.bad-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).unwrap(),
            "{ not json"
        );
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "{ not json",
            "not written over"
        );

        let mut prefs = Prefs::load_from(&p);
        prefs.tabs_left = true;
        prefs.save_to(&p).unwrap();
        assert!(Prefs::load_from(&p).tabs_left);
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(left.is_empty(), "no temporary file is left");
    }

    #[test]
    fn the_picture_in_picture_place_is_kept_and_a_broken_one_costs_nothing() {
        assert_eq!(Prefs::default().pip, None);
        let kept = parse(
            r#"{"pip":{"width":400.0,"height":225.0,"screen":"HDMI-1","x":10,"y":20},"theme":"dark"}"#,
        );
        let pip = kept.pip.expect("the place is read");
        assert_eq!(
            (pip.width, pip.height, pip.x, pip.y),
            (400.0, 225.0, 10, 20)
        );
        assert_eq!(pip.screen, "HDMI-1");
        let json = serde_json::to_string(&Prefs {
            pip: Some(pip.clone()),
            ..Prefs::default()
        })
        .unwrap();
        assert_eq!(parse(&json).pip, Some(pip));
        // A value this build cannot read is left out; the other settings are kept.
        let odd = parse(r#"{"pip":{"width":"wide"},"theme":"dark"}"#);
        assert_eq!(odd.pip, None);
        assert_eq!(odd.theme, vuna_core::Theme::Dark);
        let odd = parse(r#"{"pip":7,"theme":"dark"}"#);
        assert_eq!(odd.pip, None);
        assert_eq!(odd.theme, vuna_core::Theme::Dark);
    }

    #[test]
    fn the_resume_choice_is_kept_and_an_unknown_one_is_the_default() {
        use vuna_core::ResumeMode;
        assert_eq!(
            Prefs::default().resume_mode.resolved(),
            ResumeMode::Continue
        );
        assert_eq!(
            parse(r#"{"resume_mode":"beginning"}"#).resume_mode,
            ResumeMode::Beginning
        );
        // The name of the choice that was dropped reads as the default.
        assert_eq!(
            parse(r#"{"resume_mode":"ask"}"#).resume_mode.resolved(),
            ResumeMode::Continue
        );
        let odd = parse(r#"{"resume_mode":"tomorrow","theme":"dark"}"#);
        assert_eq!(odd.resume_mode.resolved(), ResumeMode::Continue);
    }

    #[test]
    fn the_end_stop_choice_is_kept_and_an_unknown_one_is_the_default() {
        use vuna_core::seek_end::EndStop;
        assert_eq!(Prefs::default().end_stop.resolved(), EndStop::Standard);
        assert_eq!(parse(r#"{"end_stop":"off"}"#).end_stop, EndStop::Off);
        assert_eq!(parse(r#"{"end_stop":"slow"}"#).end_stop, EndStop::Slow);
        let odd = parse(r#"{"end_stop":"tomorrow","theme":"dark"}"#);
        assert_eq!(odd.end_stop.resolved(), EndStop::Standard);
        assert_eq!(odd.theme, vuna_core::Theme::Dark);
    }

    #[test]
    fn extension_display_defaults_to_existing_views_and_round_trips() {
        assert_eq!(Prefs::default().extension_display, 0);
        for mode in [0, 1, 2] {
            let prefs = Prefs {
                extension_display: mode,
                ..Prefs::default()
            };
            let saved = serde_json::to_string(&prefs).unwrap();
            let restored: Prefs = serde_json::from_str(&saved).unwrap();
            assert_eq!(restored.extension_display, mode);
        }
        assert_eq!(parse("{}").extension_display, 0);
    }

    #[test]
    fn everything_shows_until_a_kind_is_chosen() {
        assert_eq!(Prefs::default().media_filter(), MediaKinds::ALL_VISUAL);
        assert!(!Prefs::default().photo_names);
        assert!(!Prefs::default().photo_in_tab);
        assert!(!Prefs::default().video_in_tab);
        let old = parse(r#"{"theme":"dark","folder_sorts":{"/v":"size"},"autoplay_off":true}"#);
        assert_eq!(old.media_filter(), MediaKinds::ALL_VISUAL);
    }

    #[test]
    fn the_fade_between_photos_is_two_tenths_unless_chosen_and_old_names_migrate() {
        use crate::viewer::slideshow::SwitchFade;
        assert_eq!(Prefs::default().switch_fade.resolved(), SwitchFade::Ms200);
        assert_eq!(parse(r#"{"theme":"dark"}"#).switch_fade, SwitchFade::Ms200);
        assert_eq!(
            parse(r#"{"switch_fade":"off"}"#).switch_fade,
            SwitchFade::Off
        );
        assert_eq!(
            parse(r#"{"switch_fade":"short"}"#).switch_fade,
            SwitchFade::Ms100
        );
        assert_eq!(
            parse(r#"{"switch_fade":"standard"}"#).switch_fade,
            SwitchFade::Ms400
        );
        assert_eq!(
            parse(r#"{"switch_fade":"ms300"}"#).switch_fade,
            SwitchFade::Ms300
        );
        let odd = parse(r#"{"switch_fade":"warp","theme":"light"}"#);
        assert_eq!(odd.switch_fade.resolved(), SwitchFade::Ms200);
        assert_eq!(odd.theme, vuna_core::Theme::Light);
    }

    #[test]
    fn the_edit_button_shows_until_it_is_turned_off() {
        assert!(!Prefs::default().edit_button_off);
        assert!(!parse(r#"{"theme":"dark"}"#).edit_button_off);
        assert!(parse(r#"{"edit_button_off":true}"#).edit_button_off);
    }

    #[test]
    fn the_play_count_shows_until_it_is_turned_off() {
        assert!(!Prefs::default().play_count_off);
        assert!(!parse(r#"{"theme":"dark"}"#).play_count_off);
        assert!(parse(r#"{"play_count_off":true}"#).play_count_off);
        assert!(!Prefs::default().theater);
        assert!(!parse(r#"{"theme":"dark"}"#).theater);
        assert!(parse(r#"{"theater":true}"#).theater);
    }

    #[test]
    fn online_lyrics_are_on_until_the_settings_say_otherwise() {
        assert!(!Prefs::default().online_lyrics_off);
        assert!(!parse(r#"{"theme":"dark"}"#).online_lyrics_off);
        let off = parse(r#"{"online_lyrics_off":true}"#);
        assert!(off.online_lyrics_off);
        let text = serde_json::to_string(&off).unwrap();
        assert!(parse(&text).online_lyrics_off);
        assert!(!off.online_lyrics());
        assert_eq!(Prefs::default().online_lyrics(), offers_online_lyrics());
    }

    #[test]
    fn the_lyrics_are_medium_and_beside_the_artwork_until_changed() {
        let p = Prefs::default();
        assert_eq!((p.lyrics_size, p.lyrics_big), (0, false));
        assert_eq!(parse(r#"{"theme":"dark"}"#).lyrics_size, 0);
        let kept = parse(r#"{"lyrics_size":1,"lyrics_big":true}"#);
        assert_eq!((kept.lyrics_size, kept.lyrics_big), (1, true));
        let back = parse(&serde_json::to_string(&kept).unwrap());
        assert_eq!((back.lyrics_size, back.lyrics_big), (1, true));
    }

    #[test]
    fn play_on_a_device_is_off_until_it_is_switched_on() {
        assert!(!Prefs::default().plays_on_devices());
        for (text, on) in [
            (r#"{"theme":"dark"}"#, false),
            (r#"{"cast_on":true}"#, true),
            // Settings of a version that had it on by default: on only where it was used.
            (r#"{"cast_consented":true}"#, true),
            (r#"{"cast_consented":true,"cast_off":true}"#, false),
            // What is chosen now wins over what the older version wrote.
            (r#"{"cast_consented":true,"cast_on":false}"#, false),
            (r#"{"cast_off":true,"cast_on":true}"#, true),
        ] {
            let prefs = parse(text);
            assert_eq!(prefs.plays_on_devices(), on, "{text}");
            let back = parse(&serde_json::to_string(&prefs).unwrap());
            assert_eq!(back.plays_on_devices(), on, "{text} written and read back");
        }
    }

    #[test]
    fn the_slideshow_starts_from_two_seconds_looping_in_order_in_the_window() {
        use std::time::Duration;
        for prefs in [Prefs::default(), parse(r#"{"theme":"dark"}"#)] {
            let s = prefs.slideshow();
            assert_eq!(s.interval, Duration::from_secs(2));
            assert!(s.looping && !s.shuffle && !s.skip_videos);
            assert!(!prefs.slideshow_fullscreen);
        }
        let chosen = parse(
            r#"{"slideshow_secs":10,"slideshow_loop_off":true,"slideshow_shuffle":true,
                "slideshow_fullscreen":true}"#,
        );
        let s = chosen.slideshow();
        assert_eq!(s.interval, Duration::from_secs(10));
        assert!(!s.looping && s.shuffle && chosen.slideshow_fullscreen);
        // A saved choice is kept, 4 s included; only a missing one is the default.
        assert_eq!(parse(r#"{"slideshow_secs":4}"#).slideshow_secs(), 4);
        // A number that is not on offer (an edited file) is read as the nearest choice.
        assert_eq!(parse(r#"{"slideshow_secs":7}"#).slideshow_secs(), 8);
        assert_eq!(parse(r#"{"slideshow_secs":600}"#).slideshow_secs(), 15);
    }

    #[test]
    fn the_settings_category_is_remembered_and_any_id_loads() {
        // Missing: empty, which the sheet shows as its first category.
        assert!(Prefs::default().settings_category.is_empty());
        assert!(parse(r#"{"theme":"dark"}"#).settings_category.is_empty());
        let prefs = Prefs {
            settings_category: "playback".into(),
            ..Prefs::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains(r#""settings_category":"playback""#));
        assert_eq!(parse(&json).settings_category, "playback");
        // An id from a newer build is kept as it is; the sheet falls back to the first category.
        assert_eq!(
            parse(r#"{"settings_category":"future"}"#).settings_category,
            "future"
        );
    }

    #[test]
    fn the_choice_is_one_for_every_folder_and_survives_a_save() {
        let prefs = Prefs {
            media_filter: MediaKinds::VIDEO.bits(),
            ..Prefs::default()
        };
        let back = parse(&serde_json::to_string(&prefs).unwrap());
        assert_eq!(back.media_filter(), MediaKinds::VIDEO);
    }

    #[test]
    fn a_number_this_build_does_not_know_means_everything() {
        for bits in [0u8, 7, 200] {
            let prefs = parse(&format!(r#"{{"media_filter":{bits}}}"#));
            assert_eq!(prefs.media_filter(), MediaKinds::ALL_VISUAL, "{bits}");
        }
        assert_eq!(
            parse(r#"{"media_filter":2}"#).media_filter(),
            MediaKinds::IMAGE
        );
        // The Audio chip.
        assert_eq!(
            parse(r#"{"media_filter":4}"#).media_filter(),
            MediaKinds::AUDIO
        );
    }

    #[test]
    fn keys_of_other_builds_cost_nothing_and_stay_in_the_file() {
        // The switch "Handle photos" and the per-folder choices are gone; a file that has them
        // still loads, with everything else intact.
        let prefs = parse(
            r#"{"theme":"light","photos_enabled":false,"folder_kinds":{"/a":1,"/b":2},
                "folder_sorts":{"/c":"size"}}"#,
        );
        assert_eq!(prefs.theme, vuna_core::Theme::Light);
        assert_eq!(prefs.media_filter(), MediaKinds::ALL_VISUAL);
        assert_eq!(prefs.folder_sort(Path::new("/c")), FolderSort::Size);
        // Kept in the file as they were (another build may still read them).
        let back = saved(&prefs);
        assert_eq!(back["photos_enabled"], false);
        assert_eq!(back["folder_kinds"]["/b"], 2);
    }

    #[test]
    fn a_sort_from_a_newer_build_does_not_cost_the_other_settings() {
        let prefs = parse(
            r#"{"theme":"light",
                "folder_sorts":{"/a":"taken","/b":"warp-speed","/c":"size"},
                "panel_sorts":{"/a":"from-the-future"}}"#,
        );
        assert_eq!(prefs.theme, vuna_core::Theme::Light);
        assert_eq!(prefs.folder_sort(Path::new("/a")), FolderSort::Taken);
        // Unknown names drop out: that folder is sorted by name again.
        assert_eq!(prefs.folder_sort(Path::new("/b")), FolderSort::Name);
        assert_eq!(prefs.folder_sort(Path::new("/c")), FolderSort::Size);
        assert_eq!(prefs.panel_sort(Path::new("/a")), FolderSort::Name);
    }

    #[test]
    fn a_pick_of_name_order_is_told_from_no_pick_in_the_side_panel() {
        let mut prefs = Prefs::default();
        let dir = Path::new("/p");
        assert_eq!(prefs.panel_sort_chosen(dir), None);
        prefs.choose_panel_sort(dir, FolderSort::Name);
        assert_eq!(prefs.panel_sort_chosen(dir), Some(FolderSort::Name));
        // A video tab reads it as it always did, and keeps it through a save and a load.
        assert_eq!(prefs.panel_sort(dir), FolderSort::Name);
        let back = parse(&serde_json::to_string(&prefs).unwrap());
        assert_eq!(back.panel_sort_chosen(dir), Some(FolderSort::Name));
        prefs.choose_panel_sort(dir, FolderSort::Size);
        assert_eq!(prefs.panel_sort(dir), FolderSort::Size);
        prefs.forget_panel_sort(dir);
        assert_eq!(prefs.panel_sort_chosen(dir), None);
        // What an older build saved for the photo list is left behind without costing the rest.
        let old = parse(r#"{"theme":"light","photo_panel":{"by":"size","tiles":true}}"#);
        assert_eq!(old.theme, vuna_core::Theme::Light);
    }

    #[test]
    fn shuffle_keeps_the_order_it_replaced_and_gives_it_back() {
        let dir = Path::new("/p");
        let mut prefs = Prefs::default();
        prefs.pick_folder_sort(dir, FolderSort::Newest);
        prefs.shuffle_on(dir);
        assert_eq!(prefs.folder_sort(dir), FolderSort::Shuffle);
        assert_eq!(prefs.folder_base_sort(dir), FolderSort::Newest);
        // Switching it on again changes nothing.
        prefs.shuffle_on(dir);
        assert_eq!(prefs.folder_base_sort(dir), FolderSort::Newest);
        let back = parse(&serde_json::to_string(&prefs).unwrap());
        assert_eq!(back.folder_base_sort(dir), FolderSort::Newest);
        // Picking an order while it is on replaces it for good.
        prefs.pick_folder_sort(dir, FolderSort::Oldest);
        assert_eq!(prefs.folder_sort(dir), FolderSort::Oldest);
        assert_eq!(prefs.folder_base_sort(dir), FolderSort::Oldest);
        assert!(prefs.sorts_before_shuffle.is_empty());
    }

    #[test]
    fn a_shuffled_folder_of_an_older_build_goes_back_to_name() {
        let prefs = parse(r#"{"folder_sorts":{"/p":"shuffle"}}"#);
        assert_eq!(prefs.folder_sort(Path::new("/p")), FolderSort::Shuffle);
        assert_eq!(prefs.folder_base_sort(Path::new("/p")), FolderSort::Name);
    }

    #[test]
    fn the_thumbnail_size_is_the_usual_one_until_chosen_and_survives_a_save() {
        assert_eq!(Prefs::default().thumb_step, 0);
        let prefs = parse(r#"{"thumb_step":3,"theme":"dark"}"#);
        assert_eq!(prefs.thumb_step, 3);
        assert_eq!(parse(&serde_json::to_string(&prefs).unwrap()).thumb_step, 3);
        // A value out of range is kept within the sizes there are, not a reason to lose settings.
        let wild = parse(r#"{"thumb_step":900,"theme":"dark"}"#);
        assert_eq!(crate::photo::justified::scale_of(wild.thumb_step), 2.5);
    }

    #[test]
    fn taken_is_saved_by_name() {
        let mut prefs = Prefs::default();
        prefs.set_folder_sort(Path::new("/p"), FolderSort::Taken);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains(r#""/p":"taken""#), "{json}");
        assert_eq!(parse(&json).folder_sort(Path::new("/p")), FolderSort::Taken);
    }

    #[test]
    fn including_subfolders_is_off_until_chosen_and_remembered_per_folder() {
        let mut prefs = parse(r#"{"theme":"dark"}"#);
        assert!(!prefs.include_subfolders(Path::new("/p")));
        prefs.set_include_subfolders(Path::new("/p"), true);
        prefs.set_include_subfolders(Path::new("/q"), true);
        assert!(prefs.include_subfolders(Path::new("/p")));
        let saved = parse(&serde_json::to_string(&prefs).unwrap());
        assert!(saved.include_subfolders(Path::new("/p")));
        assert!(saved.include_subfolders(Path::new("/q")));
        assert!(!saved.include_subfolders(Path::new("/p/sub")));
        // Off is no entry at all, so the file does not collect folders.
        prefs.set_include_subfolders(Path::new("/p"), false);
        assert!(!prefs.include_subfolders(Path::new("/p")));
        assert_eq!(prefs.flat_folders.len(), 1);
    }
}
