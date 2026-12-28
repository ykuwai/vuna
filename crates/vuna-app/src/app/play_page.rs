//! The play page: a video, a photo or a song opened from a card, as a page of the browse tab's
//! history (`browse::Layer`). A video or a photo is the viewer of the layer (the photo overlay,
//! `layered`, laid out as a page by `ui/playpage.slint`); a song is the music player's, and its
//! page follows the player in place as the songs go on.
//!
//! Leaving the page (Back, another page, another tab) pauses what plays on it: the viewer's video
//! is put away with its position saved, the song is paused. Coming back to the entry plays it
//! again from there. The I key keeps it playing in the mini player in the bottom-right corner
//! while the user browses the window; a click on the mini player brings the page back.
//!
//! This file says what is in front, carries out those moves, and fills `PlayState`.
//!
//! The description under the player reads the library's facts of the file (how often it was
//! played, when it came), its tags and the user's memo (`vuna_library::notes`), written in place;
//! a memo with two or more timestamp lines gives the chapters (`vuna_core::memo`). What is left
//! for later: the chapter rows' start frames (`ChapterThumbs::for_play_page`), the tag popover
//! and the tag page.

use super::rename::RenameError;
use super::*;
use crate::PlayState;
use crate::browse::Layer;
use std::time::SystemTime;
use vuna_core::{Clock, TabId};

/// What the mini player holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mini {
    /// The viewer's item (a video or a photo) of a play page.
    Viewer,
    /// The music player's song.
    Song,
}

/// What is in front of the window as far as the play page goes.
#[derive(Clone, Debug, PartialEq)]
enum Front {
    None,
    /// The viewer's layer, in front and on show as a page.
    Viewer,
    /// A song's layer.
    Song(PathBuf),
}

/// The chips over the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chip {
    /// The list the item was opened from.
    All,
    /// The folder of the item.
    Folder,
    /// The videos not watched yet.
    Unwatched,
    /// The newest files first.
    Recent,
    /// A song's album.
    Album,
    /// The songs of the song's artist.
    Artist,
}

/// The chips of a kind of item, in the order the page shows them (`PlayState.chip` indexes this).
fn chips_of(kind: i32) -> &'static [Chip] {
    match kind {
        0 => &[Chip::All, Chip::Folder, Chip::Unwatched, Chip::Recent],
        1 => &[Chip::All, Chip::Album, Chip::Artist, Chip::Recent],
        _ => &[Chip::All, Chip::Folder, Chip::Recent],
    }
}

fn chip_sort_key(song: bool, chip: usize) -> PathBuf {
    PathBuf::from(format!("\0vuna-play-chip {song} {chip}"))
}

/// What the play page keeps between syncs.
#[derive(Default)]
pub(crate) struct PlayPage {
    /// The browse tab whose song layer was in front at the last sync.
    song_front: Option<TabId>,
    /// The song played when its page was left: coming back plays it again.
    song_left_playing: bool,
    /// What the mini player holds.
    pub(super) mini: Option<Mini>,
    /// Where the video of a play page that was left stood (its tab, its file, the time): it
    /// comes back there.
    left_at: Vec<(TabId, PathBuf, f64)>,
    /// Where the next video the viewer plays starts, when it is this file.
    next_start: Option<(PathBuf, f64)>,
    /// The viewer's item of the mini player while a video or photo tab is in front: put away
    /// (its player stopped, where it stood kept), and back in the corner on the pages.
    parked: Option<Parked>,
    /// When the app itself last paused the song (its page was left, a video started, another
    /// item opened): until mpv says it is paused, it is not "a song that plays".
    song_paused_at: std::cell::Cell<Option<Instant>>,
    /// The viewer's next video opens paused when it is this file (a parked one that was paused).
    start_paused: Option<PathBuf>,
    /// The tag suggestions asked last, and what a worker found (for which ask).
    tag_asked: u64,
    /// The file whose name the title's field is changing (taken when the pencil was clicked).
    renaming: Option<PathBuf>,
    tag_inbox: Arc<std::sync::Mutex<Option<TagAnswer>>>,
    /// Lists made on a worker, waiting for the next sync.
    inbox: Arc<std::sync::Mutex<Option<(u64, Delivered)>>>,
    list_request: Arc<std::sync::atomic::AtomicU64>,
    queue_signature: std::cell::Cell<Option<u64>>,
    /// The file the memo being written belongs to (taken when the editor opened).
    memo_target: Option<PathBuf>,
    /// The viewer's layer in front was opened again for this tab and file: not tried again.
    reopened: Option<(TabId, PathBuf)>,
    /// The list the viewer was opened with (the "All" chip), and the chip chosen.
    base: Option<Arc<Vec<PathBuf>>>,
    chip: usize,
    list_sorts: [Option<crate::home::FolderSort>; 4],
    song_sorts: [Option<crate::home::FolderSort>; 4],
    /// The song the chips' lists are for, and the chip chosen for it.
    song_chip: usize,
    song_base: Option<(Vec<PathBuf>, String)>,
    /// The blurred cover behind a song's artwork, and what it was made from.
    pub(super) backdrop: Option<(PathBuf, slint::Image)>,
    /// The header facts of the photo on show, the photo they were asked for, and what a worker
    /// read.
    exif: Option<(PathBuf, PhotoExif)>,
    exif_asked: Option<PathBuf>,
    exif_inbox: Arc<std::sync::Mutex<Option<(PathBuf, PhotoExif)>>>,
    /// The size and time of the file on show, read once per file.
    facts: Option<(PathBuf, Option<u64>, Option<SystemTime>)>,
    /// What the library holds of the item on show, read once per file and per change of the
    /// notes (`NOTES_GEN`).
    notes: Option<(PathBuf, u64, Notes)>,
    /// The notes the page was last given, for which file.
    notes_shown: Option<(PathBuf, u64, bool)>,
    /// The times of the chapter list's rows (the chapters, the memo's or the file's, with the
    /// favorite scenes under them), in the order shown.
    row_times: Vec<f64>,
    /// What the chapter rows were last made of.
    chapter_sig: Option<ChapterSig>,
    /// The start frames of the chapter rows, for the video on the page.
    thumbs: Option<crate::chapter_thumbs::ChapterThumbs>,
    /// The memo's chapters of the video on the page, when they are the ones chosen: the seek bar
    /// shows them.
    pub(super) memo_markers: Option<(PathBuf, MemoChapters)>,
    /// The chapter just added from the list over the player, whose name it asks for.
    pub(super) naming: Option<super::play_chapters::Naming>,
}

/// A photo's facts for the info line.
#[derive(Clone, Default)]
struct PhotoExif {
    taken: Option<String>,
    camera: Option<String>,
    lens: Option<String>,
    exposure: Option<String>,
}

/// The starts and the titles of a memo's chapters.
pub(super) type MemoChapters = Vec<(f64, Option<String>)>;

/// What a photo's header says for the info line. Blocking (reads the header).
fn read_exif(path: &Path) -> PhotoExif {
    vuna_image::read_info(path)
        .map(|i| {
            use crate::viewer::info as fmt;
            let exposure = joined(&[
                i.focal_length_mm.and_then(fmt::focal_length),
                i.f_number.and_then(fmt::aperture),
                i.exposure_seconds.and_then(fmt::shutter),
                i.iso.map(|n| format!("ISO {n}")),
            ]);
            PhotoExif {
                taken: i.taken.map(|t| {
                    format!(
                        "{:04}-{:02}-{:02} {:02}:{:02}",
                        t.year, t.month, t.day, t.hour, t.minute
                    )
                }),
                camera: fmt::camera_name(i.make.as_deref(), i.model.as_deref()),
                lens: i.lens.filter(|l| !l.trim().is_empty()),
                exposure: (!exposure.is_empty()).then_some(exposure),
            }
        })
        .unwrap_or_default()
}

/// The tag suggestions a worker found: the ask they answer, the field's text they were looked up
/// for, each tag with its count, and whether the first is the typed name itself.
type TagAnswer = (u64, String, Vec<(String, usize)>, bool);

/// The tag of the typed name (compared as the library compares names) goes first, as the row
/// Enter takes. Whether there is one.
fn exact_first(typed: &str, rows: &mut [(String, usize)]) -> bool {
    let Some(key) = vuna_library::tag_key(typed) else {
        return false;
    };
    match rows
        .iter()
        .position(|(name, _)| vuna_library::tag_key(name).as_deref() == Some(key.as_str()))
    {
        Some(at) => {
            rows[..=at].rotate_right(1);
            true
        }
        None => false,
    }
}

/// What makes a name typed on the play page no name for the file, before the system is asked: an
/// empty one, and `/` or `:` (a path; a colon is a slash to the Finder and cannot be on Windows).
fn play_name_problem(typed: &str) -> Option<RenameError> {
    let typed = typed.trim();
    // A leading dot hides the file in the Finder and in vuna's lists.
    (typed.is_empty() || typed.starts_with('.') || typed.contains(['/', ':']))
        .then_some(RenameError::Invalid)
}

/// The file is locked against changes (the Finder's Locked, `uchg`; or the system's `schg`): its
/// name cannot be changed. A file without write permission can be renamed, as in the Finder.
fn locked(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const UF_IMMUTABLE: u32 = 0x2;
        const SF_IMMUTABLE: u32 = 0x2_0000;
        meta.st_flags() & (UF_IMMUTABLE | SF_IMMUTABLE) != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = meta;
        false
    }
}

/// The name typed is the one the file has (as typed back with an input method, composed
/// otherwise; spaces at its ends count, so "Clip " left as it was stays "Clip ").
fn unchanged_name(typed: &str, stem: &str) -> bool {
    super::rename::same_text(typed, stem)
}

/// The file's name without its extension, and the extension with its dot ("" without one), as
/// the title's rename field shows them.
fn stem_and_ext(path: &Path) -> (String, String) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (stem, ext)
}

/// `path` follows a rename of `old` to `new`.
fn follow(path: &mut PathBuf, old: &Path, new: &Path) {
    if path == old {
        *path = new.to_path_buf();
    }
}

/// What the chapter rows were made of.
#[derive(Clone, PartialEq)]
struct ChapterSig {
    path: PathBuf,
    generation: u64,
    starts: Vec<f64>,
    titles: Vec<Option<String>>,
    /// The favorite scenes (their times and titles), which change without `NOTES_GEN`.
    scenes: Vec<(f64, Option<String>)>,
    current: Option<usize>,
    made: usize,
}

/// A list a worker made for the page.
enum Delivered {
    /// For the viewer's item `current`: its new list, and the chip that asked (`None`: the
    /// folder of a page MCP opened, which becomes All).
    Viewer {
        current: PathBuf,
        list: Vec<PathBuf>,
        chip: Option<usize>,
    },
    /// For the song `current`.
    Song {
        current: PathBuf,
        songs: Vec<crate::music::player::SongInfo>,
        name: String,
        chip: usize,
    },
}

/// The mini player's item put away while a tab is in front.
struct Parked {
    host: TabId,
    page: crate::home::Page,
    path: PathBuf,
    list: Arc<Vec<PathBuf>>,
    name: String,
    at: Option<f64>,
    /// Its video was paused (it comes back paused).
    paused: bool,
    /// Its slideshow ran (it runs again).
    slideshow: bool,
}

/// Bumped whenever a memo or a tag is written (here or by MCP): the pages read them again.
static NOTES_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A memo or a tag was written: every window's play page reads them again.
pub fn notes_changed() {
    NOTES_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let _ = slint::invoke_from_event_loop(|| {
        crate::windows::each_ui(|ui| super::notify::tick(&ui.as_weak()));
        // A tag put on or taken off a file: the pages that list tags show it.
        crate::windows::each_other_app(|app| {
            if matches!(
                app.page,
                crate::home::Page::Tags | crate::home::Page::Tag(_)
            ) {
                app.refresh_history();
            }
        });
    });
}

/// What the library holds of a file for its play page.
#[derive(Clone, Default)]
struct Notes {
    media: Option<vuna_core::MediaId>,
    favorite: bool,
    plays: u32,
    added: Option<i64>,
    memo: Option<String>,
    tags: Vec<String>,
}

/// The memo as the description draws it: one row per line, a line's leading time apart.
fn memo_lines(memo: &str) -> Vec<crate::MemoLine> {
    let mut lines = vec![crate::MemoLine::default()];
    for seg in vuna_core::memo::memo_segments(memo) {
        match seg {
            vuna_core::memo::MemoSegment::Timestamp { text, seconds } => {
                let line = lines.last_mut().expect("one line at least");
                line.stamp = text.into();
                line.seconds = seconds as f32;
            }
            vuna_core::memo::MemoSegment::Text(t) => {
                for (i, part) in t.split('\n').enumerate() {
                    if i > 0 {
                        lines.push(crate::MemoLine::default());
                    }
                    let line = lines.last_mut().expect("one line at least");
                    let mut text = line.text.to_string();
                    text.push_str(part);
                    line.text = text.into();
                }
            }
        }
    }
    while lines
        .last()
        .is_some_and(|l| l.stamp.is_empty() && l.text.trim().is_empty())
    {
        lines.pop();
    }
    lines
}

/// A file's day: "2026-08-14".
fn day_text(t: SystemTime) -> String {
    let t: chrono::DateTime<chrono::Local> = t.into();
    t.format("%Y-%m-%d").to_string()
}

/// The parts of the muted line, with the empty ones left out.
fn joined(parts: &[Option<String>]) -> String {
    parts
        .iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A cover blurred for the stage behind the artwork: shrunk to a few pixels a side (box
/// average) and grown again (bilinear), darkened so the artwork and the bar stand out.
fn blurred(src: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) -> Option<slint::Image> {
    const SMALL: u32 = 24;
    const BIG: u32 = 192;
    let (w, h) = (src.width(), src.height());
    if w == 0 || h == 0 {
        return None;
    }
    let px = src.as_slice();
    let mut small = vec![[0f32; 3]; (SMALL * SMALL) as usize];
    let mut count = vec![0f32; (SMALL * SMALL) as usize];
    for y in 0..h {
        let sy = (y * SMALL / h).min(SMALL - 1);
        for x in 0..w {
            let sx = (x * SMALL / w).min(SMALL - 1);
            let p = px[(y * w + x) as usize];
            let i = (sy * SMALL + sx) as usize;
            small[i][0] += f32::from(p.r);
            small[i][1] += f32::from(p.g);
            small[i][2] += f32::from(p.b);
            count[i] += 1.0;
        }
    }
    for (c, n) in small.iter_mut().zip(&count) {
        if *n > 0.0 {
            for v in c.iter_mut() {
                *v /= n;
            }
        }
    }
    let mut out = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(BIG, BIG);
    let dst = out.make_mut_slice();
    let at = |x: i64, y: i64| {
        let x = x.clamp(0, i64::from(SMALL) - 1) as u32;
        let y = y.clamp(0, i64::from(SMALL) - 1) as u32;
        small[(y * SMALL + x) as usize]
    };
    for y in 0..BIG {
        let fy = (y as f32 + 0.5) * SMALL as f32 / BIG as f32 - 0.5;
        let (y0, ty) = (fy.floor() as i64, fy - fy.floor());
        for x in 0..BIG {
            let fx = (x as f32 + 0.5) * SMALL as f32 / BIG as f32 - 0.5;
            let (x0, tx) = (fx.floor() as i64, fx - fx.floor());
            let (a, b, c, d) = (
                at(x0, y0),
                at(x0 + 1, y0),
                at(x0, y0 + 1),
                at(x0 + 1, y0 + 1),
            );
            let mut rgb = [0u8; 3];
            for k in 0..3 {
                let top = a[k] + (b[k] - a[k]) * tx;
                let bottom = c[k] + (d[k] - c[k]) * tx;
                rgb[k] = ((top + (bottom - top) * ty) * 0.62)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            dst[(y * BIG + x) as usize] = slint::Rgba8Pixel {
                r: rgb[0],
                g: rgb[1],
                b: rgb[2],
                a: 255,
            };
        }
    }
    Some(slint::Image::from_rgba8(out))
}

/// A list of the files of `list` whose newest come first (the time of the file).
fn newest_first(list: &[PathBuf]) -> Vec<PathBuf> {
    let mut timed: Vec<(Option<SystemTime>, &PathBuf)> = list
        .iter()
        .map(|p| (std::fs::metadata(p).and_then(|m| m.modified()).ok(), p))
        .collect();
    timed.sort_by_key(|t| std::cmp::Reverse(t.0));
    timed.into_iter().map(|(_, p)| p.clone()).collect()
}

impl App {
    // ---- what is in front ----

    /// The viewer's overlay as a page in front (a layer, not in the mini player).
    fn viewer_page_front(&self) -> bool {
        self.showing_home
            && self
                .live_overlay()
                .is_some_and(|o| o.layered && !o.mini && Some(o.host.0) == self.active_browse_id())
            && self
                .browse
                .get(self.active_browse)
                .is_some_and(|t| matches!(t.layer(), Some(Layer::Viewer { .. })))
    }

    fn active_browse_id(&self) -> Option<TabId> {
        self.browse.get(self.active_browse).map(|t| t.id)
    }

    fn play_front(&self) -> Front {
        if !self.showing_home {
            return Front::None;
        }
        match self.browse.get(self.active_browse).and_then(|t| t.layer()) {
            Some(Layer::Song { path }) => Front::Song(path.clone()),
            Some(Layer::Viewer { .. }) if self.viewer_page_front() => Front::Viewer,
            _ => Front::None,
        }
    }

    /// A play page is in front (the keys of the page and the I key go to it).
    pub fn play_page_shown(&self) -> bool {
        self.play_front() != Front::None
    }

    /// The viewer's item is in the mini player.
    pub fn overlay_mini(&self) -> bool {
        self.photo_overlay.as_ref().is_some_and(|o| o.mini)
    }

    /// What the mini player holds, if it is up.
    pub fn mini_player(&self) -> Option<Mini> {
        match self.play.mini {
            Some(Mini::Viewer) if self.overlay_mini() => Some(Mini::Viewer),
            Some(Mini::Song) if self.music_loaded() => Some(Mini::Song),
            _ => None,
        }
    }

    // ---- opening ----

    /// A song started in the music player: its play page comes in front, in the browse tab in
    /// front (a window showing a video tab goes to its pages first). A song page in front
    /// already follows the new song in place.
    pub(super) fn open_song_page(&mut self, path: &Path) {
        if !self.showing_home || self.browse.is_empty() {
            self.go_home();
        }
        // The viewer's item in the mini player (or put away under a tab) gives way to the song.
        self.play.parked = None;
        if self.play.mini == Some(Mini::Viewer) {
            self.play.mini = None;
            if self.overlay_mini() {
                self.begin_close_overlay_from(false);
            }
        }
        self.play.mini = None;
        let Some(tab) = self.browse.get_mut(self.active_browse) else {
            return;
        };
        let here = tab.id;
        if !matches!(tab.layer(), Some(Layer::Song { .. })) {
            self.save_browse_scroll();
            let tab = &mut self.browse[self.active_browse];
            tab.push_layer(Layer::Song {
                path: path.to_path_buf(),
            });
        } else {
            tab.follow_song(path);
        }
        self.play.song_front = Some(here);
        self.play.song_left_playing = false;
        self.play.song_chip = 0;
        self.play.song_base = None;
        self.play.song_sorts = [None; 4];
        self.play
            .list_request
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.page_to_top();
        self.refresh_history();
    }

    /// Another item opens on the page: it starts at its top.
    fn page_to_top(&self) {
        let ui = self.ui();
        let st = ui.global::<PlayState>();
        st.set_opened(st.get_opened().wrapping_add(1));
    }

    /// The viewer opened as a page: what the chips go back to.
    pub(super) fn viewer_page_opened(&mut self, list: &Arc<Vec<PathBuf>>) {
        self.play.base = Some(list.clone());
        self.play.chip = 0;
        self.play.list_sorts = [None; 4];
        self.play
            .list_request
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.page_to_top();
        // Opening another item replaces the one in the mini player, or the one put away.
        self.play.parked = None;
        if self.play.mini == Some(Mini::Viewer) {
            self.play.mini = None;
        }
        if self.play.mini == Some(Mini::Song) {
            self.play.mini = None;
            self.music_pause();
        }
    }

    // ---- every sync ----

    /// Follows what is in front: a song page left pauses the song and one come back to plays
    /// it again; the viewer's layer of an entry come back to (another tab, Forward) opens again;
    /// the song page names the song playing. Then fills `PlayState`.
    pub(super) fn play_page_sync(&mut self) {
        self.take_delivered();
        let front = self.play_front();
        // The song's page.
        match &front {
            Front::Song(path) => {
                let tab = self.active_browse_id();
                let entering = self.play.song_front != tab;
                let current = self.music.queue.current().map(Path::to_path_buf);
                // Back or Forward onto a song's page while the mini player plays: the page is the
                // mini player's song again (it names it), which plays on.
                let from_mini = self.play.mini == Some(Mini::Song) && self.music_loaded();
                if self.play.mini == Some(Mini::Song) {
                    self.play.mini = None;
                }
                if entering && from_mini {
                    self.play.song_front = tab;
                    self.play.song_left_playing = false;
                    if let Some(current) = current
                        && let Some(t) = self.browse.get_mut(self.active_browse)
                        && t.follow_song(&current)
                    {
                        self.refresh_history();
                    }
                } else if entering {
                    self.play.song_front = tab;
                    if current.as_deref() == Some(path.as_path()) && self.music_loaded() {
                        if std::mem::take(&mut self.play.song_left_playing) {
                            self.music_resume();
                        }
                    } else {
                        // Another song plays now (or none): this page's song plays again.
                        self.play.song_left_playing = false;
                        self.music_play_file(path, None);
                    }
                } else if let Some(current) = current
                    && current != *path
                    && let Some(t) = self.browse.get_mut(self.active_browse)
                    && t.follow_song(&current)
                {
                    self.refresh_history();
                }
            }
            _ => {
                if self.play.song_front.take().is_some() && self.play.mini != Some(Mini::Song) {
                    self.play.song_left_playing = self.music_playing();
                    self.music_pause();
                }
            }
        }
        // A song that plays with neither its page nor the mini player showing it (the media keys,
        // the system's controls played it): it shows in the mini player.
        // A pause the app asked for takes mpv a moment to report: that song is not one that
        // plays.
        let asked = self.play.song_paused_at.get();
        if !self.music_playing() || asked.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            self.play.song_paused_at.set(None);
        }
        if self.play.mini.is_none()
            && self.play.song_paused_at.get().is_none()
            && !matches!(front, Front::Song(_))
            && self.music_playing()
        {
            self.play.mini = Some(Mini::Song);
        }
        // The viewer's layer of the entry in front opens again when it is not on show.
        self.reopen_viewer_layer();
        if self.play.mini == Some(Mini::Viewer) && !self.overlay_mini() {
            self.play.mini = None;
        }
        // The chapter frames' worker (its own mpv, a hold on the drive) goes with the page.
        if front != Front::Viewer || !self.overlay_video_live() {
            self.play.thumbs = None;
            self.play.memo_markers = None;
            self.play.chapter_sig = None;
        }
        self.publish_play_page(&front);
    }

    /// The entry in front has the viewer's layer but no viewer shows it (the tab came back to
    /// the front, or the item was put away when the page was left): it is opened again, once.
    fn reopen_viewer_layer(&mut self) {
        if !self.showing_home {
            self.play.reopened = None;
            return;
        }
        let Some(tab) = self.browse.get(self.active_browse) else {
            return;
        };
        let Some(Layer::Viewer { path, .. }) = tab.layer() else {
            self.play.reopened = None;
            return;
        };
        let key = (tab.id, path.clone());
        let shown = self.photo_overlay.as_ref().is_some_and(|o| {
            o.layered && o.host.0 == key.0 && (o.life.accepts_input() || o.life.is_closing())
        });
        if shown {
            // The mini player's item is the page's again (Forward onto it).
            if self.overlay_mini()
                && self.photo_overlay.as_ref().and_then(|o| o.session.path())
                    == Some(key.1.as_path())
            {
                self.set_overlay_mini(false);
            }
            return;
        }
        if self.play.reopened.as_ref() == Some(&key) {
            return;
        }
        self.play.reopened = Some(key);
        self.sync_video_layer();
    }

    /// The play page is put away because it was left: where its video stands is kept for its
    /// return.
    pub(super) fn note_page_left(&mut self) {
        let Some(o) = self.photo_overlay.as_ref().filter(|o| o.layered) else {
            return;
        };
        let (host, path) = (o.host.0, o.session.path().map(Path::to_path_buf));
        if let (Some(path), Some(at)) = (path, self.overlay_video_position()) {
            // One per page left (the newest last), a few dozen at most.
            self.play
                .left_at
                .retain(|(t, p, _)| !(*t == host && *p == path));
            self.play.left_at.push((host, path, at));
            if self.play.left_at.len() > 64 {
                self.play.left_at.remove(0);
            }
        }
    }

    /// Where the video of the play page of `tab` showing `path` stood when the page was left, for
    /// its return (taken once).
    pub(super) fn take_left_at(&mut self, tab: TabId, path: &Path) -> Option<f64> {
        let i = self
            .play
            .left_at
            .iter()
            .position(|(t, p, _)| *t == tab && p == path)?;
        Some(self.play.left_at.remove(i).2)
    }

    /// The viewer's next video starts at `at` when it is `path` (set before it opens).
    pub(super) fn play_start_next(&mut self, path: &Path, at: f64) {
        self.play.next_start = Some((path.to_path_buf(), at));
    }

    /// Whether the viewer's next video opens paused (a parked one that was), taken once.
    pub(super) fn take_play_paused(&mut self, path: &Path) -> bool {
        self.play.start_paused.take_if(|p| p == path).is_some()
    }

    /// The app paused the song itself.
    pub(super) fn note_song_pause_asked(&self) {
        self.play.song_paused_at.set(Some(Instant::now()));
    }

    /// The start set for `path` by [`App::play_start_next`], taken once.
    pub(super) fn take_play_start(&mut self, path: &Path) -> Option<(PathBuf, f64)> {
        self.play.next_start.take_if(|(p, _)| p == path)
    }

    /// Before anything else of a sync: a video or photo tab in front puts the mini player's video
    /// or photo away (its player stops, where it stood is kept), so that tab's keys, media keys
    /// and viewer are its own; on the pages it comes back into the corner where it was.
    pub(super) fn park_mini(&mut self) {
        if self.showing_home {
            if self.play.parked.is_none() || self.browse.is_empty() {
                return;
            }
            // Something else took its place meanwhile (another item opened, a song plays or is
            // in the mini player): the item put away is let go.
            if self.photo_overlay.is_some()
                || self.music_loaded()
                || self.play.mini == Some(Mini::Song)
            {
                self.play.parked = None;
                return;
            }
            let Some(p) = self.play.parked.take() else {
                return;
            };
            if let Some(at) = p.at {
                self.play_start_next(&p.path, at);
            }
            // It comes back as it was: paused, or with its slideshow on.
            if p.paused {
                self.play.start_paused = Some(p.path.clone());
            }
            self.open_overlay(&p.path, Some(p.list), None, true);
            if let Some(o) = self.photo_overlay.as_mut() {
                o.list_name = p.name;
                o.host = (p.host, p.page);
            }
            self.set_overlay_mini(true);
            if p.slideshow && !self.slideshow_on() {
                self.slideshow_toggle();
            }
            return;
        }
        if !self.overlay_mini() {
            return;
        }
        let Some(o) = self.photo_overlay.as_ref() else {
            return;
        };
        let Some(path) = o.session.path().map(Path::to_path_buf) else {
            return;
        };
        let parked = Parked {
            host: o.host.0,
            page: o.host.1.clone(),
            path,
            list: o.session.list.clone(),
            name: o.list_name.clone(),
            at: self.overlay_video_position(),
            paused: self
                .overlay_video
                .as_ref()
                .is_some_and(|ov| ov.tab.state.paused),
            slideshow: self.slideshow_on(),
        };
        self.play.parked = Some(parked);
        self.play.mini = None;
        self.begin_close_overlay_from(false);
        self.poke();
    }

    /// The overlay goes into the mini player or comes out of it.
    fn set_overlay_mini(&mut self, on: bool) {
        if let Some(o) = self.photo_overlay.as_mut() {
            o.mini = on;
        }
        self.play.mini = on.then_some(Mini::Viewer);
        self.overlay_changed();
        self.poke();
    }

    // ---- the mini player ----

    /// The I key: the play page in front goes into the mini player (the tab steps back to the
    /// page it was opened from), or the mini player comes back as the page. False when there is
    /// neither.
    pub fn toggle_mini_player(&mut self) -> bool {
        match self.play_front() {
            Front::Viewer => {
                // The player moves into the corner from where it is now.
                self.ui().invoke_mini_morph(true);
                self.set_overlay_mini(true);
                self.save_browse_scroll();
                let ahead = self.photo_overlay.as_ref().and_then(|o| {
                    Some(Layer::Viewer {
                        path: o.session.path()?.to_path_buf(),
                        list: o.session.list.clone(),
                        name: o.list_name.clone(),
                    })
                });
                if let Some(tab) = self.browse.get_mut(self.active_browse) {
                    tab.go_back_to_page();
                    // Forward (and the expand button) come to the item the mini player shows,
                    // not to the first one the page played before autoplay went on.
                    if let Some(layer) = ahead {
                        tab.set_layer_ahead(layer);
                    }
                }
                self.history_moved();
                true
            }
            Front::Song(_) => {
                self.ui().invoke_mini_morph(true);
                self.play.mini = Some(Mini::Song);
                self.play.song_front = None;
                self.save_browse_scroll();
                if let Some(tab) = self.browse.get_mut(self.active_browse) {
                    tab.go_back_to_page();
                }
                self.history_moved();
                true
            }
            Front::None if self.mini_player().is_some() => {
                self.mini_expand();
                true
            }
            Front::None => false,
        }
    }

    /// The mini player's picture or its expand button: its play page comes back, in the tab it
    /// was opened in when that tab is still here, and in the tab in front otherwise.
    pub fn mini_expand(&mut self) {
        // The page's player grows out of the corner the mini player is in.
        if self.mini_player().is_some() {
            self.ui().invoke_mini_morph(false);
        }
        match self.mini_player() {
            Some(Mini::Viewer) => {
                let Some(o) = self.photo_overlay.as_ref() else {
                    return;
                };
                let (host, path, list, name) = (
                    o.host.0,
                    o.session.path().map(Path::to_path_buf),
                    o.session.list.clone(),
                    o.list_name.clone(),
                );
                let Some(path) = path else { return };
                if let Some(i) = self.browse.iter().position(|t| t.id == host) {
                    if !self.showing_home || i != self.active_browse {
                        self.enter_browse(i);
                    }
                } else {
                    self.go_home();
                }
                if self.browse.is_empty() {
                    return;
                }
                self.save_browse_scroll();
                let page = self.page.clone();
                let tab = &mut self.browse[self.active_browse];
                let id = tab.id;
                let ahead = matches!(
                    tab.layer_ahead(),
                    Some(Layer::Viewer { path: p, .. }) if *p == path
                );
                if tab.layer().is_some() {
                    tab.go_back_to_page();
                }
                if ahead {
                    tab.go_forward();
                } else {
                    tab.push_layer(Layer::Viewer { path, list, name });
                }
                if let Some(o) = self.photo_overlay.as_mut() {
                    o.host = (id, page);
                    o.mini = false;
                }
                self.play.mini = None;
                self.play.reopened = None;
                self.overlay_changed();
                self.history_moved();
            }
            Some(Mini::Song) => {
                let Some(path) = self.music.queue.current().map(Path::to_path_buf) else {
                    return;
                };
                self.play.mini = None;
                self.open_song_page(&path);
                self.sync();
            }
            None => {}
        }
    }

    /// The mini player's close button: what it plays stops.
    pub fn mini_close(&mut self) {
        match self.mini_player() {
            Some(Mini::Viewer) => {
                self.play.mini = None;
                self.begin_close_overlay_from(false);
            }
            Some(Mini::Song) => {
                self.play.mini = None;
                self.music_stop();
            }
            None => {}
        }
        self.poke();
    }

    pub fn mini_toggle(&mut self) {
        match self.mini_player() {
            Some(Mini::Viewer) => {
                if self.overlay_video_live() {
                    self.overlay_video_toggle();
                } else {
                    self.slideshow_toggle();
                }
            }
            Some(Mini::Song) => self.music_toggle(),
            None => {}
        }
        self.poke();
    }

    pub fn mini_step(&mut self, forward: bool) {
        match self.mini_player() {
            Some(Mini::Viewer) => {
                if forward {
                    self.overlay_video_advance(true);
                } else if self.overlay_video_live() {
                    self.overlay_video_previous();
                } else {
                    self.photo_step(-1);
                }
            }
            Some(Mini::Song) => {
                if forward {
                    self.music_next();
                } else {
                    self.music_previous();
                }
            }
            None => {}
        }
        self.poke();
    }

    // ---- the page's buttons ----

    pub fn play_toggle_favorite(&mut self) {
        match self.play_front() {
            Front::Song(_) => {
                let (Some(lib), Some(media), Some(path)) = (
                    self.library.clone(),
                    self.music_tab().and_then(|t| t.media.clone()),
                    self.music_tab().and_then(|t| t.path.clone()),
                ) else {
                    return;
                };
                let result = lib.toggle_favorite(&media).and_then(|on| {
                    if on {
                        super::menu::remember_path(&lib, &media, &path)?;
                    }
                    Ok(on)
                });
                self.play.notes = None;
                self.finish_favorite("toggle_favorite", result);
            }
            _ => {
                self.toggle_favorite_current();
                self.play.notes = None;
            }
        }
        self.poke();
    }

    pub fn play_reveal(&self) {
        let path = match self.play_front() {
            Front::Song(_) => self.music_tab().and_then(|t| t.path.clone()),
            _ => self.photo_path(),
        };
        if let Some(path) = path {
            self.reveal(&path);
        }
    }

    pub fn play_edit(&mut self) {
        match self.play_front() {
            Front::Song(_) => self.music_trim(),
            Front::Viewer if self.overlay_video_live() => {
                self.edit_over_page_video();
            }
            Front::Viewer => self.photo_edit_open(),
            Front::None => {}
        }
    }

    /// The owner row: the folder's page, or the song's album on the Music page.
    pub fn play_open_owner(&mut self) {
        match self.play_front() {
            Front::Song(_) => {
                let Some(a) = self.music_tab().and_then(|t| t.audio.as_ref()) else {
                    return;
                };
                let page = match a.album.clone().filter(|t| !t.is_empty()) {
                    Some(title) => crate::home::Page::MusicAlbum {
                        artist: a
                            .group
                            .clone()
                            .or_else(|| a.artist.clone())
                            .unwrap_or_default(),
                        title,
                    },
                    None => match a.group.clone().or_else(|| a.artist.clone()) {
                        Some(artist) if !artist.is_empty() => {
                            crate::home::Page::MusicArtist(artist)
                        }
                        _ => return,
                    },
                };
                self.show_page(page);
            }
            Front::Viewer => {
                if let Some(dir) = self
                    .photo_path()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                {
                    self.show_page(crate::home::Page::Folder(dir));
                }
            }
            Front::None => {}
        }
    }

    pub fn play_toggle_autoplay(&mut self) {
        match self.play_front() {
            Front::Viewer if !self.overlay_video_live() => self.slideshow_toggle(),
            _ => {
                let on = !self.autoplay_on();
                self.set_autoplay(on);
            }
        }
        self.poke();
    }

    /// A row of the list: the viewer's item at that place of its list, or that song of Up next.
    pub fn play_pick_row(&mut self, row: usize) {
        match self.play_front() {
            Front::Song(_) => self.music_jump(row),
            Front::Viewer => self.photo_panel_pick(row),
            Front::None => {}
        }
    }

    /// A chip over the list: the list the page goes through changes, the item on show stays.
    pub fn play_pick_chip(&mut self, index: usize) {
        match self.play_front() {
            Front::Viewer => self.viewer_chip(index),
            Front::Song(path) => self.song_chip(index, &path),
            Front::None => {}
        }
        self.poke();
    }

    /// The shared toolbar orders the selected chip's playback list; its current file stays put.
    pub fn play_sort_list(&mut self, code: i32) {
        let Some(&picked) = usize::try_from(code)
            .ok()
            .and_then(|i| crate::home::FolderSort::ALL.get(i))
        else {
            return;
        };
        let song = matches!(self.play_front(), Front::Song(_));
        let (sorts, chip) = match self.play_front() {
            Front::Viewer => (&mut self.play.list_sorts, self.play.chip),
            Front::Song(_) => (&mut self.play.song_sorts, self.play.song_chip),
            Front::None => return,
        };
        let Some(slot) = sorts.get_mut(chip) else {
            return;
        };
        *slot = Some(super::panel_order::sort_after_pick(*slot, picked));
        if picked == crate::home::FolderSort::Shuffle {
            // As the side panel does it: what plays stays at the top, the rest is shuffled, and
            // the old order fades away over the new one.
            let playing = match self.play_front() {
                Front::Viewer => self
                    .photo_overlay
                    .as_ref()
                    .and_then(|o| o.session.path().map(Path::to_path_buf)),
                Front::Song(_) => self.music.queue.current().map(Path::to_path_buf),
                Front::None => None,
            };
            crate::shuffle::reshuffle_keeping_first(&chip_sort_key(song, chip), playing.as_deref());
            self.play_shuffle_ghost(song);
        }
        self.apply_play_sort();
        self.poke();
    }

    /// The list as it stands now, for the page to draw over the new order while it fades.
    fn play_shuffle_ghost(&self, song: bool) {
        let ui = self.ui();
        let st = ui.global::<PlayState>();
        if song {
            let rows: Vec<crate::MusicRow> =
                ui.global::<crate::MusicBar>().get_rows().iter().collect();
            st.set_ghost_songs(slint::ModelRc::new(slint::VecModel::from(rows)));
        } else {
            let photo = ui.global::<crate::PhotoState>();
            let rows: Vec<crate::PanelItem> = photo.get_panel_files().iter().collect();
            st.set_ghost_offset(photo.get_panel_offset());
            st.set_ghost_items(slint::ModelRc::new(slint::VecModel::from(rows)));
        }
        st.set_ghost_gen(st.get_ghost_gen().wrapping_add(1));
    }

    fn apply_play_sort(&mut self) {
        match self.play_front() {
            Front::Viewer => {
                let Some(sort) = self.play.list_sorts.get(self.play.chip).copied().flatten() else {
                    return;
                };
                let Some(o) = self.photo_overlay.as_ref() else {
                    return;
                };
                let list = self.sort_list(
                    o.session.list.to_vec(),
                    &chip_sort_key(false, self.play.chip),
                    sort,
                );
                self.with_photo(|s, _| s.reorder(list, crate::viewer::panel::PanelOrder::Arranged));
                self.photo_panel_changed();
            }
            Front::Song(_) => {
                let Some(sort) = self
                    .play
                    .song_sorts
                    .get(self.play.song_chip)
                    .copied()
                    .flatten()
                else {
                    return;
                };
                let mut rows: Vec<_> = self
                    .music
                    .queue
                    .rows()
                    .enumerate()
                    .map(|(i, p)| (i, p.to_path_buf()))
                    .collect();
                rows.sort_by(|a, b| crate::folder::name_cmp(&a.1, &b.1));
                crate::folder::sort_items(
                    &mut rows,
                    &chip_sort_key(true, self.play.song_chip),
                    |r| &r.1,
                    |r| self.music.info.get(&r.1).and_then(|s| s.duration),
                    |_| None,
                    sort,
                );
                self.music
                    .queue
                    .arrange_rows(&rows.iter().map(|r| r.0).collect::<Vec<_>>());
                self.music.changed();
            }
            Front::None => {}
        }
    }

    pub fn play_reorder_row(&mut self, from: usize, to: usize) {
        // The playing row is an anchor. Moving another row across it retains the playing file.
        let (rows, current) = self.play_queue_rows();
        if from == current || from >= rows.len() || to >= rows.len() || from == to {
            return;
        }
        self.play
            .list_request
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match self.play_front() {
            Front::Song(_) => {
                if self.music.queue.move_row(from, to) {
                    self.play.song_sorts[self.play.song_chip] = None;
                    self.music.changed();
                }
            }
            Front::Viewer => {
                self.play.list_sorts[self.play.chip] = None;
                self.page_panel_reorder(0, from, to);
            }
            Front::None => return,
        }
        self.poke();
    }

    /// The same splice as the viewer's panel: queued files follow the current item.
    fn play_queue_rows(&self) -> (Vec<(PathBuf, crate::upnext::Place)>, usize) {
        if let Front::Song(_) = self.play_front() {
            return (
                self.music
                    .queue
                    .rows()
                    .enumerate()
                    .map(|(i, p)| (p.to_path_buf(), crate::upnext::Place::Context(i)))
                    .collect(),
                self.music.queue.position(),
            );
        }
        let Some(o) = self.photo_overlay.as_ref() else {
            return (Vec::new(), 0);
        };
        let s = &o.session;
        let queue: Vec<_> = self.queue.iter().cloned().collect();
        let lineup = crate::upnext::Lineup {
            files: &s.list,
            anchor: Some(s.index),
            playing: s.path(),
            queue: &queue,
            played: &[],
        };
        let places = crate::upnext::layout(&lineup);
        let current = crate::upnext::playing_row(&lineup, &places).unwrap_or(0);
        let rows = places
            .into_iter()
            .filter_map(|place| {
                let path = match place {
                    crate::upnext::Place::Context(i) => s.list.get(i),
                    crate::upnext::Place::Queued(i) => queue.get(i),
                    crate::upnext::Place::Playing => s.list.get(s.index),
                }?;
                Some((path.clone(), place))
            })
            .collect();
        (rows, current)
    }

    pub fn play_pick_queue_row(&mut self, row: usize) {
        if matches!(self.play_front(), Front::Song(_)) {
            self.music_jump(row);
            return;
        }
        let (rows, current) = self.play_queue_rows();
        if row == current {
            return;
        }
        match rows.get(row).map(|r| r.1) {
            Some(crate::upnext::Place::Context(i)) => self.photo_panel_pick(i),
            Some(crate::upnext::Place::Queued(i)) => {
                self.page_panel_pick(crate::codes::PanelList::Queue.to_i32(), i)
            }
            _ => {}
        }
    }

    fn publish_queue_preview(&self, st: &PlayState<'_>) {
        use std::hash::{Hash, Hasher};
        let (rows, current) = self.play_queue_rows();
        let mut signature = std::collections::hash_map::DefaultHasher::new();
        for (path, _) in &rows {
            path.hash(&mut signature);
        }
        current.hash(&mut signature);
        let signature = signature.finish();
        if self.play.queue_signature.replace(Some(signature)) != Some(signature) {
            st.set_queue_revision(st.get_queue_revision().wrapping_add(1));
        }
        let song = matches!(self.play_front(), Front::Song(_));
        let ui = self.ui();
        let files = ui.global::<crate::PhotoState>().get_panel_files();
        let preview: Vec<crate::QueuePreview> = rows
            .iter()
            .enumerate()
            .skip(current.saturating_sub(1))
            .take(if current > 0 { 3 } else { 2 })
            .map(|(i, (path, _))| {
                let thumb = if song {
                    self.music.row_covers.borrow().get(path)
                } else {
                    let id = path.to_string_lossy();
                    files
                        .iter()
                        .find(|r| r.id.as_str() == id.as_ref())
                        .map(|r| r.thumb)
                };
                crate::QueuePreview {
                    has_thumb: thumb.as_ref().is_some_and(|i| i.size().width > 0),
                    thumb: thumb.unwrap_or_default(),
                    title: if song {
                        self.music.row_of(path).title
                    } else {
                        crate::folder::stem_title(path).into()
                    },
                    row: i as i32,
                    current: i == current,
                    previous: i < current,
                }
            })
            .collect();
        if st.get_queue_preview().iter().ne(preview.iter().cloned()) {
            st.set_queue_preview(slint::ModelRc::new(slint::VecModel::from(preview)));
        }
        st.set_queue_count(rows.len() as i32);
        let sort = if matches!(self.play_front(), Front::Song(_)) {
            self.play.song_sorts[self.play.song_chip]
        } else {
            self.play.list_sorts[self.play.chip]
        };
        st.set_list_sort(
            sort.and_then(|s| crate::home::FolderSort::ALL.iter().position(|x| *x == s))
                .map_or(-1, |i| i as i32),
        );
    }

    fn viewer_chip(&mut self, index: usize) {
        let Some(o) = self.photo_overlay.as_ref() else {
            return;
        };
        let kind = if o.session.on_video() { 0 } else { 2 };
        let Some(&chip) = chips_of(kind).get(index) else {
            return;
        };
        let Some(current) = o.session.path().map(Path::to_path_buf) else {
            return;
        };
        let base = self
            .play
            .base
            .clone()
            .unwrap_or_else(|| o.session.list.clone());
        self.list_on_worker(current, base, kind == 0, chip, Some(index));
    }

    /// A video put on the page alone (from a tab): its folder becomes its list once it is read.
    pub(super) fn folder_list_on_worker(&self, video: PathBuf, alone: Arc<Vec<PathBuf>>) {
        self.list_on_worker(video, alone, true, Chip::Folder, None);
    }

    /// Makes the list a chip asks for on a worker (it reads the folder and the files' times);
    /// it is taken in by the next sync while the same item is on show.
    fn list_on_worker(
        &self,
        current: PathBuf,
        base: Arc<Vec<PathBuf>>,
        video: bool,
        chip: Chip,
        index: Option<usize>,
    ) {
        let generation = self.play.list_request.clone();
        let request = generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let sort = current
            .parent()
            .map(|dir| self.prefs.borrow().panel_sort(dir));
        let (lib, infos, inbox, weak) = (
            self.library.clone(),
            self.sibling_thumbs.clone(),
            self.play.inbox.clone(),
            self.ui.clone(),
        );
        crate::spawn::named("vuna-play-list", move || {
            let same_kind = |p: &PathBuf| crate::folder::is_video_file(p) == video;
            let folder = || -> Vec<PathBuf> {
                let (Some(dir), Some(sort)) = (current.parent(), sort) else {
                    return Vec::new();
                };
                crate::folder::list_folder(lib.as_deref(), dir, sort, None)
                    .files
                    .into_iter()
                    .filter(|p| same_kind(p))
                    .collect()
            };
            let with_folder = || {
                let mut all: Vec<PathBuf> = base.iter().filter(|p| same_kind(p)).cloned().collect();
                for p in folder() {
                    if !all.contains(&p) {
                        all.push(p);
                    }
                }
                all
            };
            let mut list: Vec<PathBuf> = match chip {
                Chip::All => base.to_vec(),
                Chip::Folder => folder(),
                Chip::Unwatched => {
                    let all = with_folder();
                    let infos = infos.locked();
                    all.into_iter()
                        .filter(|p| *p == current || infos.get(p).is_none_or(|e| e.progress <= 0.0))
                        .collect()
                }
                Chip::Recent => newest_first(&with_folder()),
                Chip::Album | Chip::Artist => return,
            };
            if !list.contains(&current) {
                list.insert(0, current.clone());
            }
            let mut inbox = inbox.locked();
            if generation.load(std::sync::atomic::Ordering::SeqCst) != request {
                return;
            }
            *inbox = Some((
                request,
                Delivered::Viewer {
                    current,
                    list,
                    chip: index,
                },
            ));
            drop(inbox);
            super::notify::tick(&weak);
        });
    }

    fn song_chip(&mut self, index: usize, path: &Path) {
        let Some(&chip) = chips_of(1).get(index) else {
            return;
        };
        let generation = self.play.list_request.clone();
        let request = generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if self.play.song_base.is_none() {
            let rows: Vec<PathBuf> = self.music.queue.rows().map(Path::to_path_buf).collect();
            self.play.song_base = Some((rows, self.music.queue.name.clone()));
        }
        let audio = self.music_tab().and_then(|t| t.audio.as_deref());
        let (album, artist) = (
            audio.and_then(|a| a.album.clone()).unwrap_or_default(),
            audio
                .and_then(|a| a.group.clone().or_else(|| a.artist.clone()))
                .unwrap_or_default(),
        );
        // All goes back to the list the song came with: no library to read.
        if chip == Chip::All {
            let Some((rows, name)) = self.play.song_base.clone() else {
                return;
            };
            let songs: Vec<crate::music::player::SongInfo> = rows
                .iter()
                .map(|p| {
                    self.music
                        .info
                        .get(p)
                        .cloned()
                        .unwrap_or_else(|| crate::music::player::SongInfo::bare(p))
                })
                .collect();
            self.play.song_chip = index;
            self.music_relist(songs, path, &name);
            self.apply_play_sort();
            return;
        }
        let recent_name: String = self.ui().global::<PlayState>().get_recent_name().into();
        let (lib, inbox, weak, current) = (
            self.library.clone(),
            self.play.inbox.clone(),
            self.ui.clone(),
            path.to_path_buf(),
        );
        // The library's songs are read on a worker.
        crate::spawn::named("vuna-play-songs", move || {
            let catalog: Vec<crate::music::catalog::Song> = lib
                .as_ref()
                .and_then(|lib| lib.songs(vuna_library::AudioScope::Music).ok())
                .unwrap_or_default()
                .iter()
                .filter(|e| !e.meta.spoken)
                .map(crate::music::catalog::Song::from_entry)
                .collect();
            let (songs, name): (Vec<crate::music::player::SongInfo>, String) = match chip {
                Chip::Album if !album.is_empty() => (
                    catalog
                        .iter()
                        .filter(|s| s.album == album && (artist.is_empty() || s.group == artist))
                        .map(crate::music::player::SongInfo::of)
                        .collect(),
                    album.clone(),
                ),
                Chip::Artist if !artist.is_empty() => (
                    catalog
                        .iter()
                        .filter(|s| s.group == artist || s.artist == artist)
                        .map(crate::music::player::SongInfo::of)
                        .collect(),
                    artist.clone(),
                ),
                Chip::Recent => {
                    let mut newest: Vec<&crate::music::catalog::Song> = catalog.iter().collect();
                    newest.sort_by_key(|s| std::cmp::Reverse(s.added));
                    (
                        newest
                            .into_iter()
                            .take(100)
                            .map(crate::music::player::SongInfo::of)
                            .collect(),
                        recent_name,
                    )
                }
                _ => return,
            };
            if songs.is_empty() {
                return;
            }
            let mut inbox = inbox.locked();
            if generation.load(std::sync::atomic::Ordering::SeqCst) != request {
                return;
            }
            *inbox = Some((
                request,
                Delivered::Song {
                    current,
                    songs,
                    name,
                    chip: index,
                },
            ));
            drop(inbox);
            super::notify::tick(&weak);
        });
    }

    /// In every sync: a list a worker made for a chip (or for a page MCP opened) is taken in
    /// while the item it was made for is still on show.
    fn take_delivered(&mut self) {
        let Some((request, d)) = self.play.inbox.locked().take() else {
            return;
        };
        if self
            .play
            .list_request
            .load(std::sync::atomic::Ordering::SeqCst)
            != request
        {
            return;
        }
        match d {
            Delivered::Viewer {
                current,
                list,
                chip,
            } => {
                let on_show = self
                    .photo_overlay
                    .as_ref()
                    .and_then(|o| o.session.path())
                    .is_some_and(|p| p == current);
                if !on_show {
                    return;
                }
                match chip {
                    Some(i) => self.play.chip = i,
                    None => self.play.base = Some(Arc::new(list.clone())),
                }
                let order = crate::viewer::panel::PanelOrder::Arranged;
                self.with_photo(|s, _| s.reorder(list, order));
                self.photo_panel_changed();
            }
            Delivered::Song {
                current,
                songs,
                name,
                chip,
            } => {
                if self.music.queue.current() != Some(current.as_path()) {
                    return;
                }
                self.play.song_chip = chip;
                self.music_relist(songs, &current, &name);
            }
        }
        self.apply_play_sort();
    }

    // ---- what the page says ----

    /// What the library holds of the file: read once per file and per change of the notes. A
    /// file whose fingerprint is not known yet is asked again later.
    fn play_notes(&mut self, path: &Path, media: Option<&vuna_core::MediaId>) -> Notes {
        let generation = NOTES_GEN.load(std::sync::atomic::Ordering::Acquire);
        // A miss (no fingerprint known yet) is kept too, so the library is not asked on every
        // sync; a fingerprint that comes later (the video opened) asks again.
        if let Some((p, g, notes)) = &self.play.notes
            && p == path
            && *g == generation
            && (notes.media.is_some() || media.is_none())
        {
            return notes.clone();
        }
        let Some(lib) = self.library.clone() else {
            return Notes::default();
        };
        let media = media.cloned().or_else(|| lib.media_at(path).ok().flatten());
        let Some(id) = media else {
            self.play.notes = Some((path.to_path_buf(), generation, Notes::default()));
            return Notes::default();
        };
        let facts = lib.play_facts(&id).unwrap_or_default();
        let notes = Notes {
            favorite: lib.is_favorite(&id).unwrap_or(false),
            plays: facts.play_count,
            added: facts.added_at,
            memo: lib.memo(&id).ok().flatten().map(|m| m.text),
            tags: lib
                .tags_of(&id)
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.name)
                .collect(),
            media: Some(id),
        };
        self.play.notes = Some((path.to_path_buf(), generation, notes.clone()));
        notes
    }

    /// The description's facts, tags and memo, given to the page when they changed.
    fn publish_notes(&mut self, st: &PlayState<'_>, path: &Path, notes: &Notes) {
        let generation = NOTES_GEN.load(std::sync::atomic::Ordering::Acquire);
        let key = (path.to_path_buf(), generation, notes.media.is_some());
        if self.play.notes_shown.as_ref() == Some(&key) {
            return;
        }
        // Another file: its memo starts folded and not being written.
        let before = self.play.notes_shown.as_ref().map(|(p, ..)| p.clone());
        if before.as_deref() != Some(path) {
            // A memo being written for the file before is saved, not lost.
            if st.get_memo_editing() {
                let draft = st.get_memo_draft().to_string();
                self.play_save_memo(draft);
            }
            // So is a tag left typed in its tag field (as Done would add it).
            let typed = st.get_tag_typed().to_string();
            if st.get_tag_open()
                && !typed.trim().is_empty()
                && let Some(before) = before
            {
                self.play_add_tag_to(before, &typed);
            }
            st.set_tag_typed("".into());
            st.set_memo_open(false);
            st.set_memo_editing(false);
            st.set_tag_open(false);
        }
        self.play.notes_shown = Some(key);
        st.set_plays(i32::try_from(notes.plays).unwrap_or(i32::MAX));
        let added = notes
            .added
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y/%m/%d")
                    .to_string()
            })
            .unwrap_or_default();
        st.set_added(added.into());
        // The first few tags, and how many more (the row does not wrap).
        const SHOWN_TAGS: usize = 6;
        let tags: Vec<slint::SharedString> = notes
            .tags
            .iter()
            .take(SHOWN_TAGS)
            .map(|t| t.into())
            .collect();
        st.set_tags_more(i32::try_from(notes.tags.len().saturating_sub(SHOWN_TAGS)).unwrap_or(0));
        st.set_tags(slint::ModelRc::new(slint::VecModel::from(tags)));
        let all: Vec<slint::SharedString> = notes.tags.iter().map(|t| t.into()).collect();
        st.set_all_tags(slint::ModelRc::new(slint::VecModel::from(all)));
        let memo = notes.memo.clone().unwrap_or_default();
        st.set_memo(slint::ModelRc::new(slint::VecModel::from(memo_lines(
            &memo,
        ))));
        st.set_memo_text(memo.into());
    }

    /// The chapters rule of the play page: two or more timestamp lines of the memo are the
    /// chapters (on the seek bar too), otherwise the file's own with the user's chapters. Their
    /// rows get start frames, made in the background while the panel shows.
    fn publish_chapter_choice(&mut self, st: &PlayState<'_>, notes: &Notes) {
        let Some(ov) = self.overlay_video.as_ref() else {
            st.set_memo_chapters(false);
            st.set_chapter_count(0);
            st.set_scene_count(0);
            self.play.memo_markers = None;
            return;
        };
        let Some(path) = ov.tab.path.clone() else {
            return;
        };
        let state = &ov.tab.state;
        let duration = Some(state.duration()).filter(|d| *d > 0.0);
        let embedded: Vec<vuna_core::Chapter> = ov
            .tab
            .markers()
            .into_iter()
            .map(|m| vuna_core::Chapter {
                time: m.time,
                title: m.title,
            })
            .collect();
        let choice = vuna_core::memo::choose_chapters(notes.memo.as_deref(), &embedded, duration);
        let memo = choice.source == vuna_core::memo::ChapterSource::Memo;
        let starts: Vec<f64> = choice.chapters.iter().map(|c| c.time).collect();
        // The favorite scenes, each under the chapter it falls in (as the player's chapter list
        // shows them); not those of the file before, whose state may still be described.
        let scenes: Vec<(f64, Option<String>)> = if ov.tab.state_is_current() {
            ov.tab
                .favorite_scenes
                .iter()
                .map(|f| (f.time, f.title.clone().filter(|t| !t.trim().is_empty())))
                .collect()
        } else {
            Vec::new()
        };
        let scene_times: Vec<f64> = scenes.iter().map(|s| s.0).collect();
        let marks = crate::marks::rows(&starts, &scene_times, crate::marks::MarksView::All);
        let row_time = |m: &crate::marks::MarkRow| match m.kind {
            crate::marks::MarkKind::Chapter => starts[m.index],
            crate::marks::MarkKind::Favorite => scene_times[m.index],
        };
        let row_times: Vec<f64> = marks.iter().map(row_time).collect();
        // The row being played: the chapter or scene started last (a scene before the first
        // chapter is listed under it, so the rows are not in the order of their times).
        let current = row_times
            .iter()
            .enumerate()
            .filter(|(_, t)| **t <= state.position)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i);
        // The seek bar takes the memo's chapters (see `publish_overlay_video`).
        self.play.memo_markers = memo.then(|| {
            (
                path.clone(),
                choice
                    .chapters
                    .iter()
                    .map(|c| (c.time, c.title.clone()))
                    .collect(),
            )
        });
        st.set_memo_chapters(memo);
        st.set_chapter_count(i32::try_from(choice.chapters.len()).unwrap_or(0));
        st.set_scene_count(i32::try_from(scenes.len()).unwrap_or(0));
        // The start frames: asked while the panel shows, read as they come.
        let media = ov.tab.media.clone();
        if self.play.thumbs.as_ref().is_none_or(|t| !t.is_for(&path)) {
            self.play.thumbs = media.map(|media| {
                let weak = self.ui.clone();
                crate::chapter_thumbs::ChapterThumbs::for_play_page(media, &path, move || {
                    super::notify::tick(&weak)
                })
            });
        }
        let shown = !st.get_panel_closed() && !row_times.is_empty();
        let images =
            match &self.play.thumbs {
                Some(thumbs) => {
                    if shown {
                        // One ask for both: a second would replace the first.
                        let mut wants = crate::chapter_thumbs::play_page_wants(&starts, duration);
                        wants.extend(scene_times.iter().map(|&time| {
                            crate::chapter_thumbs::Wanted {
                                time,
                                chapter: None,
                            }
                        }));
                        thumbs.want_with(&wants);
                    } else {
                        thumbs.idle();
                    }
                    thumbs.images_for(&row_times)
                }
                None => vec![None; row_times.len()],
            };
        let made = images.iter().filter(|i| i.is_some()).count();
        let generation = NOTES_GEN.load(std::sync::atomic::Ordering::Acquire);
        let titles: Vec<Option<String>> = choice.chapters.iter().map(|c| c.title.clone()).collect();
        let sig = ChapterSig {
            path: path.clone(),
            generation,
            starts: starts.clone(),
            titles,
            scenes: scenes.clone(),
            current,
            made,
        };
        if self.play.chapter_sig.as_ref() == Some(&sig) {
            return;
        }
        let word = self
            .ui()
            .global::<crate::Strings>()
            .get_chapter()
            .to_string();
        let scene_word = self
            .ui()
            .global::<crate::Strings>()
            .get_favorite_scene()
            .to_string();
        let rows: Vec<crate::PanelItem> = marks
            .iter()
            .zip(images)
            .enumerate()
            .map(|(row, (m, image))| {
                let favorite = m.kind == crate::marks::MarkKind::Favorite;
                let title = if favorite {
                    scenes[m.index]
                        .1
                        .clone()
                        .unwrap_or_else(|| scene_word.clone())
                } else {
                    choice.chapters[m.index]
                        .title
                        .clone()
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| format!("{word} {}", m.index + 1))
                };
                crate::PanelItem {
                    title: title.into(),
                    detail: Clock(row_times[row]).to_string().into(),
                    current: Some(row) == current,
                    favorite,
                    frame: true,
                    has_thumb: image.is_some(),
                    thumb: image.unwrap_or_default(),
                    list: if favorite { 3 } else { 1 },
                    depth: i32::from(m.depth),
                    source: i32::try_from(row).unwrap_or(0),
                    ..Default::default()
                }
            })
            .collect();
        st.set_chapters(slint::ModelRc::new(slint::VecModel::from(rows)));
        self.play.row_times = row_times;
        self.play.chapter_sig = Some(sig);
    }

    /// The file on the play page in front.
    pub(super) fn play_item_path(&self) -> Option<PathBuf> {
        match self.play_front() {
            Front::Song(_) => self.music_tab().and_then(|t| t.path.clone()),
            Front::Viewer => self.photo_path(),
            Front::None => None,
        }
    }

    /// The title's pencil was clicked: the field renames the file on show now.
    pub fn play_rename_started(&mut self) {
        self.play.renaming = self.play_item_path();
        if self.play.renaming.is_none() {
            self.ui().global::<PlayState>().set_renaming(false);
        }
    }

    /// Enter in the title's field, or a click outside it: the file on the page gets the name
    /// typed (its extension stays). It goes on playing as it was, and what is attached to it
    /// (its place, favorite, memo, tags, playlists) goes with it. A name that cannot be stays in
    /// the field with the reason under it.
    pub fn play_rename(&mut self, typed: &str) {
        let ui = self.ui();
        let st = ui.global::<PlayState>();
        let Some(path) = self
            .play
            .renaming
            .clone()
            .filter(|p| self.play_item_path().as_ref() == Some(p))
        else {
            self.play.renaming = None;
            st.set_renaming(false);
            return;
        };
        match self.rename_checked(&path, typed) {
            Ok(_) => {
                self.play.renaming = None;
                st.set_renaming(false);
                st.set_rename_error("".into());
            }
            Err(message) => st.set_rename_error(message.into()),
        }
    }

    /// Renames the file at `path` to `typed` (a name without its extension) as the play page
    /// does: nothing for the name it has, the play page's rules first (no `/` or `:`, not a
    /// read-only file), then [`App::rename_file`]. The reason in the user's words when it can't.
    pub(super) fn rename_checked(&mut self, path: &Path, typed: &str) -> Result<PathBuf, String> {
        if unchanged_name(typed, &stem_and_ext(path).0) {
            return Ok(path.to_path_buf());
        }
        if let Some(e) = play_name_problem(typed) {
            return Err(self.rename_error_text(&e));
        }
        match std::fs::metadata(path) {
            Err(_) => return Err(self.rename_error_text(&RenameError::Missing)),
            Ok(m) if locked(&m) => {
                let ui = self.ui();
                return Err(ui.global::<PlayState>().get_rename_read_only().into());
            }
            Ok(_) => {}
        }
        self.rename_file(path, typed)
            .map_err(|e| self.rename_error_text(&e))
    }

    /// The play page's theater mode (T): the player across the page, the column beside the
    /// description under it. Kept
    /// in the settings for every window. False (nothing done) without a play page in front.
    pub fn toggle_theater(&mut self) -> bool {
        // A narrow page has its column under the player already: the mode would change nothing.
        if !self.play_page_shown() || !self.ui().global::<crate::Theater>().get_available() {
            return false;
        }
        let on = !self.prefs.borrow().theater;
        crate::prefs::update(&self.prefs, |p| p.theater = on);
        crate::windows::each_ui(|ui| ui.global::<crate::Theater>().set_on(on));
        // The window this runs for may not be listed yet (a test, a window being made).
        self.ui().global::<crate::Theater>().set_on(on);
        true
    }

    /// A file was renamed (or moved) in vuna: what the play page keeps of it, and the layers of
    /// the browse tabs' histories, follow it; the video or the song playing goes on as it was
    /// (the open file is the same file).
    pub(super) fn play_page_renamed(&mut self, old: &Path, new: &Path) {
        for tab in &mut self.browse {
            tab.file_renamed(old, new);
        }
        let p = &mut self.play;
        for (_, path, _) in &mut p.left_at {
            follow(path, old, new);
        }
        for path in [
            p.next_start.as_mut().map(|(path, _)| path),
            p.start_paused.as_mut(),
            p.memo_target.as_mut(),
            p.reopened.as_mut().map(|(_, path)| path),
            p.renaming.as_mut(),
            p.backdrop.as_mut().map(|(path, _)| path),
            p.memo_markers.as_mut().map(|(path, _)| path),
            p.notes.as_mut().map(|(path, ..)| path),
            p.notes_shown.as_mut().map(|(path, ..)| path),
            p.facts.as_mut().map(|(path, ..)| path),
            p.exif.as_mut().map(|(path, _)| path),
        ]
        .into_iter()
        .flatten()
        {
            follow(path, old, new);
        }
        // A photo's facts being read under the old name are asked again under the new one (the
        // answer for the old name is not taken).
        if p.exif_asked.as_deref() == Some(old) {
            p.exif_asked = None;
        }
        if let Some((path, _)) = p.exif_inbox.locked().as_mut() {
            follow(path, old, new);
        }
        if let Some(parked) = p.parked.as_mut() {
            follow(&mut parked.path, old, new);
            if parked.list.iter().any(|q| q == old) {
                for q in Arc::make_mut(&mut parked.list).iter_mut() {
                    follow(q, old, new);
                }
            }
        }
        if let Some(base) = p.base.as_mut()
            && base.iter().any(|q| q == old)
        {
            for q in Arc::make_mut(base).iter_mut() {
                follow(q, old, new);
            }
        }
        if let Some((songs, _)) = p.song_base.as_mut() {
            for q in songs.iter_mut() {
                follow(q, old, new);
            }
        }
        // The music player's file: mpv has it open, and goes on with it (`mpv_path` stays the
        // name mpv opened it by, as a tab's does).
        if let Some(tab) = self.music.tab.as_mut() {
            tab.mpv_file_renamed(old, new);
            if let Some(path) = tab.path.as_mut() {
                follow(path, old, new);
            }
        }
        // A song without a title of its own is named after its file in Up next.
        if let Some(info) = self.music.info.get_mut(new)
            && info.title == crate::folder::stem_title(old)
        {
            info.title = crate::folder::stem_title(new);
            self.music.changed();
        }
        self.overlay_video_renamed(old, new);
    }

    /// The library kind of a file, for writing its memo or its tags.
    fn stored_kind(path: &Path) -> Option<vuna_library::StoredKind> {
        use crate::folder::MediaKind as K;
        let kind = K::of(path)?;
        if matches!(kind, K::Video) {
            Some(vuna_library::StoredKind::Video)
        } else if matches!(kind, K::Image) {
            Some(vuna_library::StoredKind::Image)
        } else if matches!(kind, K::Audio) {
            Some(vuna_library::StoredKind::Audio)
        } else {
            None
        }
    }

    /// The tag editor's field changed: the tags that match, with their counts (not the ones the
    /// file has already).
    pub fn play_tag_typed(&mut self, typed: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        // The file's own tags are left out, compared as the library compares names.
        let has: Vec<String> = self
            .page_notes()
            .map(|n| {
                n.tags
                    .iter()
                    .filter_map(|t| vuna_library::tag_key(t))
                    .collect()
            })
            .unwrap_or_default();
        let answers = typed.to_owned();
        let typed = typed.trim().to_owned();
        // One query per keystroke, on a worker; only the answer to the newest one is shown.
        let asked = self.play.tag_asked.wrapping_add(1);
        self.play.tag_asked = asked;
        let (inbox, weak) = (self.play.tag_inbox.clone(), self.ui.clone());
        crate::spawn::named("vuna-tag-suggest", move || {
            let mut rows: Vec<(String, usize)> = lib
                .tag_suggestions(&typed, 12)
                .unwrap_or_default()
                .into_iter()
                .filter(|t| vuna_library::tag_key(&t.name).is_none_or(|k| !has.contains(&k)))
                .map(|t| (t.name, t.count))
                .collect();
            // The tag of the typed name, wherever it ranks (and not one the file has).
            if let Some(tag) = lib.tag_named(&typed).ok().flatten()
                && tag.count > 0
                && vuna_library::tag_key(&tag.name).is_none_or(|k| !has.contains(&k))
                && !rows.iter().any(|(n, _)| *n == tag.name)
            {
                rows.push((tag.name, tag.count));
            }
            let exact = exact_first(&typed, &mut rows);
            rows.truncate(6);
            *inbox.locked() = Some((asked, answers, rows, exact));
            super::notify::tick(&weak);
        });
    }

    /// The suggestions a worker found, when they answer the newest keystroke.
    fn take_tag_suggestions(&mut self, st: &PlayState<'_>) {
        let Some((asked, answers, rows, exact)) = self.play.tag_inbox.locked().take() else {
            return;
        };
        if asked != self.play.tag_asked {
            return;
        }
        st.set_tag_answered(answers.into());
        st.set_tag_exact(exact);
        st.set_tag_pick(0);
        let rows: Vec<crate::TagSuggest> = rows
            .into_iter()
            .map(|(name, count)| crate::TagSuggest {
                name: name.into(),
                count: i32::try_from(count).unwrap_or(i32::MAX),
            })
            .collect();
        st.set_tag_suggestions(slint::ModelRc::new(slint::VecModel::from(rows)));
    }

    /// The notes read for the item on the page, if they are its own.
    /// The library's id of the file on the page, when it has one.
    pub(super) fn page_notes_media(&self) -> Option<vuna_core::MediaId> {
        self.page_notes().and_then(|n| n.media.clone())
    }

    /// The file the memo being written belongs to (the editor was opened on it).
    pub(super) fn play_memo_target(&self) -> Option<PathBuf> {
        self.play.memo_target.clone()
    }

    fn page_notes(&self) -> Option<&Notes> {
        let path = self.play_item_path()?;
        self.play
            .notes
            .as_ref()
            .filter(|(p, ..)| *p == path)
            .map(|(_, _, n)| n)
    }

    /// A tag given to the file on the page: written on a worker (a file the library does not
    /// know yet is fingerprinted first), then the page reads its tags again.
    pub fn play_add_tag(&mut self, name: &str) {
        if let Some(path) = self.play_item_path() {
            self.play_add_tag_to(path, name);
        }
    }

    /// [`App::play_add_tag`] for the file at `path` (the page may have moved on from it).
    fn play_add_tag_to(&mut self, path: PathBuf, name: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        // A name the library would refuse (a bare #, too long) says so at once.
        let Some(name) = vuna_library::tag_name(name)
            .filter(|n| n.chars().count() <= vuna_library::TAG_NAME_MAX)
        else {
            if !name.trim().is_empty() {
                let note = self.ui().global::<PlayState>().get_tag_refused();
                self.note(note);
            }
            return;
        };
        let Some(kind) = Self::stored_kind(&path) else {
            return;
        };
        let known = self
            .play
            .notes
            .as_ref()
            .filter(|(p, ..)| *p == path)
            .and_then(|(_, _, n)| n.media.clone());
        crate::spawn::named("vuna-tag", move || {
            let media = known
                .or_else(|| lib.media_at(&path).ok().flatten())
                .or_else(|| vuna_library::fingerprint(&path).ok());
            let Some(media) = media else { return };
            match lib.add_tag(kind, &media, &path, &name) {
                Ok(_) => notes_changed(),
                Err(e) => tracing::warn!("tag: {e}"),
            }
        });
    }

    /// A tag's × in the editor: the file loses it.
    pub fn play_remove_tag(&mut self, name: &str) {
        let (Some(lib), Some(media)) = (
            self.library.clone(),
            self.page_notes().and_then(|n| n.media.clone()),
        ) else {
            return;
        };
        let name = name.to_owned();
        crate::spawn::named("vuna-tag", move || {
            match lib.remove_tag_named(&media, &name) {
                Ok(_) => notes_changed(),
                Err(e) => tracing::warn!("tag: {e}"),
            }
        });
    }

    /// A tag clicked: the page of the files that have it (the search for `#name`), as the next
    /// page of the tab.
    pub fn play_open_tag(&mut self, name: &str) {
        if !self.showing_home {
            self.go_home();
        }
        let page = crate::home::Page::Tag(name.to_owned());
        let kinds = self.kinds_for_new_page(&page);
        self.show_page_with(page, kinds);
    }

    /// Save: the playlists, to put the item in one (a song's too, which has no menu of its own
    /// here).
    pub fn play_save(&mut self, x: f32, y: f32) {
        match self.play_front() {
            Front::Song(_) => {
                let Some(path) = self.music_tab().and_then(|t| t.path.clone()) else {
                    return;
                };
                let ui = self.ui();
                ui.set_menu_x(x);
                ui.set_menu_y(y);
                self.menu_target = Some(super::menu::Target::Video {
                    time: 0.0,
                    path: Some(path),
                    overlay: false,
                });
                self.menu_action(super::menu::MenuAction::Playlists.as_str(), 0);
            }
            _ => self.open_menu(crate::app::MenuKind::Photo, 0, 0, x, y),
        }
    }

    /// The memo's editor opened: what it saves to is this file.
    pub fn play_memo_started(&mut self) {
        self.play.memo_target = self.play_item_path();
    }

    /// A time of the memo, or a chapter of the memo's list: the item on the page goes there.
    pub fn play_seek_to(&mut self, seconds: f64) {
        let target = PlayerCommand::Seek(SeekTarget::Absolute(seconds.max(0.0)));
        match self.play_front() {
            Front::Song(_) => self.music_apply(target),
            Front::Viewer => {
                self.overlay_video_apply(target);
            }
            Front::None => {}
        }
        self.poke();
    }

    pub fn play_pick_chapter(&mut self, index: usize) {
        if let Some(&t) = self.play.row_times.get(index) {
            self.play_seek_to(t);
        }
    }

    /// The memo written on the page: saved on a worker (a file the library does not know yet is
    /// fingerprinted first), then the page reads it again.
    pub fn play_save_memo(&mut self, text: String) {
        self.save_memo_now_or_later(text, false);
    }

    /// The window is closing or the app quitting: a memo being written is saved now, on this
    /// thread (a worker might not finish before the process ends).
    pub fn play_flush_memo(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PlayState>();
        if st.get_memo_editing() {
            st.set_memo_editing(false);
            self.save_memo_now_or_later(st.get_memo_draft().to_string(), true);
        }
    }

    fn save_memo_now_or_later(&mut self, text: String, now: bool) {
        // The file the editor was opened on, even if the page moved on meanwhile.
        let path = self
            .play
            .memo_target
            .take()
            .or_else(|| self.play_item_path());
        let (Some(path), Some(lib)) = (path, self.library.clone()) else {
            return;
        };
        let known = self
            .play
            .notes
            .as_ref()
            .filter(|(p, ..)| *p == path)
            .and_then(|(_, _, n)| n.media.clone());
        if known.is_some()
            && self
                .play
                .notes
                .as_ref()
                .and_then(|(_, _, n)| n.memo.clone())
                .unwrap_or_default()
                == text
        {
            return;
        }
        let kind = match crate::folder::MediaKind::of(&path) {
            Some(crate::folder::MediaKind::Video) => vuna_library::StoredKind::Video,
            Some(crate::folder::MediaKind::Image) => vuna_library::StoredKind::Image,
            Some(crate::folder::MediaKind::Audio) => vuna_library::StoredKind::Audio,
            _ => return,
        };
        let save = move || {
            let media = known
                .or_else(|| lib.media_at(&path).ok().flatten())
                .or_else(|| vuna_library::fingerprint(&path).ok());
            let Some(media) = media else { return };
            let saved = if text.trim().is_empty() {
                lib.clear_memo(&media)
            } else {
                lib.set_memo(kind, &media, &path, &text)
            };
            match saved {
                Ok(()) => notes_changed(),
                Err(e) => tracing::warn!("memo: {e}"),
            }
        };
        if now {
            save();
        } else {
            crate::spawn::named("vuna-memo", save);
        }
    }

    /// What a photo's header says for the info line, read once per photo (the header only, as
    /// the photo menu does).
    fn photo_exif(&mut self, path: &Path) -> PhotoExif {
        if let Some((p, exif)) = &self.play.exif
            && p == path
        {
            return exif.clone();
        }
        // Read on a worker (the header only): the line says the file's date until it is in.
        if let Some((p, exif)) = self.play.exif_inbox.locked().take()
            && p == path
        {
            self.play.exif = Some((p, exif.clone()));
            return exif;
        }
        if self.play.exif_asked.as_deref() != Some(path) {
            self.play.exif_asked = Some(path.to_path_buf());
            let (inbox, weak, path) = (
                self.play.exif_inbox.clone(),
                self.ui.clone(),
                path.to_path_buf(),
            );
            crate::spawn::named("vuna-photo-exif", move || {
                let exif = read_exif(&path);
                *inbox.locked() = Some((path, exif));
                super::notify::tick(&weak);
            });
        }
        PhotoExif::default()
    }

    /// The size and the time of the file, read once per file.
    fn file_facts(&mut self, path: &Path) -> (Option<u64>, Option<SystemTime>) {
        if let Some((p, size, time)) = &self.play.facts
            && p == path
        {
            return (*size, *time);
        }
        let meta = std::fs::metadata(path).ok();
        let size = meta.as_ref().map(std::fs::Metadata::len);
        let time = meta.and_then(|m| m.modified().ok());
        self.play.facts = Some((path.to_path_buf(), size, time));
        (size, time)
    }

    fn publish_play_page(&mut self, front: &Front) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PlayState>();
        let page = match front {
            Front::None => 0,
            Front::Viewer => 1,
            Front::Song(_) => 2,
        };
        if st.get_page() != page {
            // The viewer's list was kept open for the page's column: it closes with the page, so
            // a photo tab opened later starts without it.
            if st.get_page() == 1 {
                ui.global::<crate::PhotoState>().set_panel_open(false);
            }
            st.set_page(page);
            st.set_panel_closed(false);
        }
        self.take_tag_suggestions(&st);
        set_str(
            st.get_meta_font(),
            crate::language::mixed_line_font(),
            |s| st.set_meta_font(s),
        );
        match front {
            Front::Viewer => self.publish_viewer_page(&st),
            Front::Song(_) => self.publish_song_page(&st),
            Front::None => {}
        }
        // The title's pencil: the file's own name. An edit of another file (the page moved on)
        // is given up.
        let item = self.play_item_path();
        set_str(
            st.get_file_path(),
            &item
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            |v| st.set_file_path(v),
        );
        let (stem, ext) = item.as_deref().map(stem_and_ext).unwrap_or_default();
        set_str(st.get_file_stem(), &stem, |v| st.set_file_stem(v));
        set_str(st.get_file_ext(), &ext, |v| st.set_file_ext(v));
        if st.get_renaming() && (item.is_none() || self.play.renaming != item) {
            self.play.renaming = None;
            st.set_renaming(false);
            st.set_rename_error("".into());
        }
        self.publish_mini(&st);
    }

    fn publish_viewer_page(&mut self, st: &PlayState<'_>) {
        let Some(o) = self.photo_overlay.as_ref() else {
            return;
        };
        let s = &o.session;
        let Some(path) = s.path().map(Path::to_path_buf) else {
            return;
        };
        let video = s.on_video();
        let kind = if video { 0 } else { 2 };
        let (index, len) = (s.index, s.len());
        let list = s.list.clone();
        let size = s.display_size();
        let list_name = o.list_name.clone();
        let dir = path.parent().map(Path::to_path_buf);
        let folder_name = dir
            .as_deref()
            .map(crate::folder::file_name)
            .unwrap_or_default();
        let (media, title, described) = match self.overlay_video.as_ref().filter(|_| video) {
            Some(ov) if ov.tab.path.as_deref() == Some(path.as_path()) => {
                let m = ov.tab.state.media.as_ref();
                let codec = ov
                    .tab
                    .state
                    .tracks
                    .iter()
                    .find(|t| t.kind == vuna_core::TrackKind::Video && t.selected)
                    .and_then(|t| t.codec.clone())
                    .map(|c| c.to_uppercase());
                let res = m.and_then(|m| Some(format!("{}×{}", m.width?, m.height?)));
                let length = m
                    .and_then(|m| m.duration)
                    .filter(|d| *d > 0.0)
                    .map(|d| Clock(d).to_string());
                (ov.tab.media.clone(), ov.tab.label(), (length, res, codec))
            }
            _ => (
                self.known_media(&path),
                crate::folder::stem_title(&path),
                (None, size.map(|(w, h)| format!("{w}×{h}")), None),
            ),
        };
        let (bytes, time) = self.file_facts(&path);
        let info = if video {
            joined(&[
                time.map(day_text),
                described.0,
                described.1,
                described.2,
                bytes.map(crate::dupes::format_size),
            ])
        } else {
            // A photo: when it was taken, the camera, the lens and the exposure, as the file says.
            let exif = self.photo_exif(&path);
            joined(&[
                exif.taken.clone().or_else(|| time.map(day_text)),
                exif.camera.clone(),
                exif.lens.clone(),
                exif.exposure.clone(),
                described.1,
                bytes.map(crate::dupes::format_size),
            ])
        };
        let notes = self.play_notes(&path, media.as_ref());
        let favorite = if video {
            notes.favorite
        } else {
            self.ui().global::<crate::PhotoState>().get_favorite()
        };
        let (videos, photos) =
            list.iter()
                .filter(|p| p.parent() == dir.as_deref())
                .fold((0, 0), |(v, p), f| {
                    if crate::folder::is_video_file(f) {
                        (v + 1, p)
                    } else {
                        (v, p + 1)
                    }
                });
        set_str(st.get_title(), &title, |v| st.set_title(v));
        set_str(st.get_subtitle(), "", |v| st.set_subtitle(v));
        set_str(st.get_info(), &info, |v| st.set_info(v));
        set_str(st.get_owner(), &folder_name, |v| st.set_owner(v));
        st.set_kind(kind);
        st.set_owner_kind(0);
        st.set_owner_videos(videos);
        st.set_owner_photos(photos);
        st.set_owner_has_pic(false);
        self.publish_notes(st, &path, &notes);
        st.set_favorite(favorite);
        st.set_can_edit(if video {
            crate::edit_host::video_edit_available()
        } else {
            crate::edit_host::photo_edit_available()
        });
        st.set_has_backdrop(false);
        // A song's page comes back with its cover handed over again.
        self.play.backdrop = None;
        // Up next: the list's name and the place in it, and the item after this one.
        let (source_kind, source_name) = if list_name.is_empty() {
            (0, folder_name.clone())
        } else {
            (1, list_name)
        };
        st.set_source_kind(source_kind);
        set_str(st.get_source_name(), &source_name, |v| {
            st.set_source_name(v)
        });
        st.set_source_at(i32::try_from(index + 1).unwrap_or(0));
        st.set_source_count(i32::try_from(len).unwrap_or(0));
        self.publish_queue_preview(st);
        st.set_autoplay(if video {
            self.autoplay_on()
        } else {
            self.slideshow_on()
        });
        st.set_chip(i32::try_from(self.play.chip).unwrap_or(0));
        // The list itself is the viewer's own panel (`photo_panel`): it is kept open here.
        let ui = self.ui();
        let photo = ui.global::<crate::PhotoState>();
        if !photo.get_panel_open() {
            photo.set_panel_open(true);
            self.photo_panel_changed();
        }
        if video {
            self.publish_chapter_choice(st, &notes);
        } else {
            st.set_memo_chapters(false);
        }
    }

    fn publish_song_page(&mut self, st: &PlayState<'_>) {
        let Some(tab) = self.music.tab.as_ref() else {
            return;
        };
        let Some(path) = tab.path.clone() else {
            return;
        };
        let media = tab.media.clone();
        let audio = tab.audio.as_deref();
        let title = audio
            .and_then(|a| a.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| crate::folder::stem_title(&path));
        let artist = audio.and_then(|a| a.artist.clone()).unwrap_or_default();
        let album = audio.and_then(|a| a.album.clone()).unwrap_or_default();
        let subtitle = joined(&[Some(artist.clone()), Some(album.clone())]);
        let length = audio
            .and_then(|a| a.duration)
            .or_else(|| tab.state.media.as_ref().and_then(|m| m.duration))
            .filter(|d| *d > 0.0)
            .map(|d| Clock(d).to_string());
        let format = path.extension().map(|e| e.to_string_lossy().to_uppercase());
        let cover = audio
            .and_then(|a| a.cover_pixels.as_ref())
            .map(|c| c.pixels.clone());
        let (bytes, _) = self.file_facts(&path);
        let info = joined(&[length, format, bytes.map(crate::dupes::format_size)]);
        let notes = self.play_notes(&path, media.as_ref());
        set_str(st.get_title(), &title, |v| st.set_title(v));
        set_str(st.get_subtitle(), &subtitle, |v| st.set_subtitle(v));
        set_str(st.get_info(), &info, |v| st.set_info(v));
        let owner = if album.is_empty() {
            artist.clone()
        } else {
            album
        };
        set_str(st.get_owner(), &owner, |v| st.set_owner(v));
        st.set_kind(1);
        st.set_owner_kind(1);
        self.publish_notes(st, &path, &notes);
        st.set_memo_chapters(false);
        st.set_favorite(notes.favorite);
        st.set_can_edit(crate::edit_host::video_edit_available());
        // The cover blurred behind the artwork, made and handed over once per song.
        match cover {
            Some(pixels) => {
                if self.play.backdrop.as_ref().is_none_or(|(p, _)| *p != path)
                    && let Some(image) = blurred(&pixels)
                {
                    st.set_backdrop(image.clone());
                    st.set_owner_pic(slint::Image::from_rgba8(pixels));
                    st.set_has_backdrop(true);
                    st.set_owner_has_pic(true);
                    self.play.backdrop = Some((path.clone(), image));
                }
            }
            None => {
                self.play.backdrop = None;
                st.set_has_backdrop(false);
                st.set_owner_has_pic(false);
            }
        }
        let q = &self.music.queue;
        let name = q.name.clone();
        st.set_source_kind(2);
        set_str(st.get_source_name(), &name, |v| st.set_source_name(v));
        st.set_source_at(i32::try_from(q.position() + 1).unwrap_or(0));
        st.set_source_count(i32::try_from(q.len()).unwrap_or(0));
        st.set_owner_songs(i32::try_from(q.len()).unwrap_or(0));
        self.publish_queue_preview(st);
        st.set_autoplay(self.autoplay_on());
        st.set_shuffle(q.shuffle());
        st.set_repeat(q.repeat.code());
        st.set_chip(i32::try_from(self.play.song_chip).unwrap_or(0));
    }

    fn publish_mini(&self, st: &PlayState<'_>) {
        let mini = match self.mini_player() {
            None => 0,
            Some(Mini::Viewer) => 1,
            Some(Mini::Song) => 2,
        };
        if st.get_mini() != mini {
            st.set_mini(mini);
        }
        match self.mini_player() {
            Some(Mini::Viewer) => {
                let Some(o) = self.photo_overlay.as_ref() else {
                    return;
                };
                let path = o.session.path().map(Path::to_path_buf).unwrap_or_default();
                let (title, playing, progress, time) = match self.overlay_video.as_ref() {
                    Some(ov) if self.overlay_video_live() => {
                        let d = ov.tab.state.duration();
                        let p = ov.tab.state.position;
                        (
                            ov.tab.label(),
                            !ov.tab.state.paused,
                            if d > 0.0 { (p / d) as f32 } else { 0.0 },
                            if d > 0.0 {
                                format!("{} / {}", Clock(p), Clock(d))
                            } else {
                                String::new()
                            },
                        )
                    }
                    _ => (
                        crate::folder::stem_title(&path),
                        self.slideshow_on(),
                        0.0,
                        format!("{} / {}", o.session.index + 1, o.session.len()),
                    ),
                };
                let sub = path
                    .parent()
                    .map(crate::folder::file_name)
                    .unwrap_or_default();
                set_str(st.get_mini_path(), &path.to_string_lossy(), |v| {
                    st.set_mini_path(v)
                });
                set_str(st.get_mini_title(), &title, |v| st.set_mini_title(v));
                set_str(st.get_mini_sub(), &sub, |v| st.set_mini_sub(v));
                st.set_mini_playing(playing);
                st.set_mini_progress(progress);
                set_str(st.get_mini_time(), &time, |v| st.set_mini_time(v));
                st.set_mini_has_prev(o.session.index > 0 || self.overlay_video_live());
                st.set_mini_has_next(o.session.index + 1 < o.session.len());
            }
            Some(Mini::Song) => {
                let path = self
                    .music
                    .tab
                    .as_ref()
                    .and_then(|t| t.path.as_deref())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                set_str(st.get_mini_path(), &path, |v| st.set_mini_path(v));
                let ui = self.ui();
                let bar = ui.global::<crate::MusicBar>();
                let np = ui.global::<crate::NowPlaying>();
                set_str(st.get_mini_title(), &np.get_title(), |v| {
                    st.set_mini_title(v)
                });
                set_str(st.get_mini_sub(), &np.get_artist(), |v| st.set_mini_sub(v));
                st.set_mini_playing(bar.get_playing());
                st.set_mini_progress(bar.get_progress());
                let time = if bar.get_total().is_empty() {
                    bar.get_elapsed().to_string()
                } else {
                    format!("{} / {}", bar.get_elapsed(), bar.get_total())
                };
                set_str(st.get_mini_time(), &time, |v| st.set_mini_time(v));
                st.set_mini_has_prev(true);
                st.set_mini_has_next(bar.get_has_next());
            }
            None => {}
        }
    }
}

impl App {
    // ---- MCP ----

    /// The item of the play page in front, for `get_status`.
    pub fn play_page_status(&self) -> Option<vuna_core::PlayItemStatus> {
        match self.play_front() {
            Front::Viewer => self.viewer_item_status(),
            Front::Song(path) => Some(vuna_core::PlayItemStatus {
                kind: vuna_core::PlayItemKind::Audio,
                path,
                playing: self.music_playing(),
            }),
            Front::None => None,
        }
    }

    /// What the mini player holds, for `get_status`.
    pub fn mini_player_status(&self) -> Option<vuna_core::PlayItemStatus> {
        match self.mini_player()? {
            Mini::Viewer => self.viewer_item_status(),
            Mini::Song => Some(vuna_core::PlayItemStatus {
                kind: vuna_core::PlayItemKind::Audio,
                path: self.music.queue.current()?.to_path_buf(),
                playing: self.music_playing(),
            }),
        }
    }

    fn viewer_item_status(&self) -> Option<vuna_core::PlayItemStatus> {
        let o = self.photo_overlay.as_ref()?;
        let path = o.session.path()?.to_path_buf();
        let video = o.session.on_video();
        let playing = if video {
            self.overlay_video
                .as_ref()
                .is_some_and(|ov| self.overlay_video_live() && !ov.tab.state.paused)
        } else {
            self.slideshow_on()
        };
        Some(vuna_core::PlayItemStatus {
            kind: if video {
                vuna_core::PlayItemKind::Video
            } else {
                vuna_core::PlayItemKind::Photo
            },
            path,
            playing,
        })
    }

    /// An MCP call on the play page: `open` (`path`, `start`), `back`, `forward`, `mini`, `close_mini`.
    pub fn mcp_play_page(
        &mut self,
        op: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match op {
            "open" => {
                let path = args
                    .get("path")
                    .and_then(|p| p.as_str())
                    .map(PathBuf::from)
                    .ok_or("path is missing")?;
                if !path.is_file() {
                    return Err(format!("file not found: {}", path.display()));
                }
                let start = args.get("start").and_then(serde_json::Value::as_f64);
                let path = canonical(&path);
                if crate::folder::is_audio_file(&path) {
                    self.music_play_file(&path, start);
                } else if crate::folder::MediaKind::of(&path).is_some() {
                    if !self.showing_home || self.browse.is_empty() {
                        self.go_home();
                    }
                    // The page opens at once with the file alone; its folder, read on a worker,
                    // becomes its list when it is in.
                    let alone = Arc::new(vec![path.clone()]);
                    self.open_video_layer(&path, alone.clone(), String::new(), start);
                    let video = crate::folder::is_video_file(&path);
                    self.list_on_worker(path.clone(), alone, video, Chip::Folder, None);
                } else {
                    return Err(format!(
                        "not a video, a photo or a song: {}",
                        path.display()
                    ));
                }
            }
            "tag" => {
                let raw = args.get("tag").and_then(|t| t.as_str()).unwrap_or_default();
                let name = vuna_library::tag_name(raw).ok_or("tag must not be empty")?;
                let tag = self
                    .library
                    .as_ref()
                    .and_then(|lib| lib.tag_named(&name).ok().flatten())
                    .ok_or_else(|| format!("no file has the tag {name:?}"))?;
                self.play_open_tag(&tag.name);
                self.sync();
                return Ok(serde_json::json!({ "ok": true, "tag": tag.name, "count": tag.count }));
            }
            "tags" => return self.mcp_open_tags_page(args),
            "back" | "forward" => {
                if !self.showing_home {
                    return Err("a video tab is in front, not a page".into());
                }
                self.history_step(op == "forward");
            }
            "mini" => {
                if !self.toggle_mini_player() {
                    return Err("no play page is in front and the mini player is not up".into());
                }
            }
            "close_mini" => {
                if self.mini_player().is_none() {
                    return Err("the mini player is not up".into());
                }
                self.mini_close();
            }
            "pip" | "fullscreen" | "photo_fit" | "photo_fill" => return self.mcp_view(op),
            "to_tab" => {
                if !self.viewer_play_video() {
                    return Err("no video is on a play page in front".into());
                }
                self.sync();
                return Ok(serde_json::json!({ "ok": true }));
            }
            "to_page" => {
                if !self.tab_to_page() {
                    return Err(
                        "no video tab is in front, or its editor is open (close it first)".into(),
                    );
                }
                self.sync();
                return Ok(serde_json::json!({ "ok": true }));
            }
            "theater" => {
                if !self.play_page_shown() {
                    return Err("no play page is in front".into());
                }
                if !self.toggle_theater() {
                    return Err(
                        "the window is too narrow for theater mode: the column is under the \
                         player already"
                            .into(),
                    );
                }
                self.sync();
                return Ok(serde_json::json!({
                    "ok": true,
                    "theater": self.prefs.borrow().theater,
                }));
            }
            "rename" => {
                let path = args
                    .get("path")
                    .and_then(|p| p.as_str())
                    .map(PathBuf::from)
                    .ok_or("path is missing")?;
                if !path.is_absolute() {
                    return Err(format!("path must be absolute: {}", path.display()));
                }
                // As the play page, the tabs and the lists know it: the page's own spelling, or
                // the file's real path (as `open` gives them).
                let path = if self.play_item_path().as_deref() == Some(path.as_path()) {
                    path
                } else {
                    canonical(&path)
                };
                let name = args
                    .get("name")
                    .and_then(|n| n.as_str())
                    .ok_or("name is missing")?;
                if !path.is_file() {
                    return Err(format!("file not found: {}", path.display()));
                }
                if crate::folder::MediaKind::of(&path).is_none() {
                    return Err(format!(
                        "not a video, a photo or a song: {}",
                        path.display()
                    ));
                }
                let new = self.rename_checked(&path, name)?;
                self.sync();
                return Ok(serde_json::json!({
                    "ok": true,
                    "path": new.to_string_lossy(),
                    "play_page": self.play_page_status().map(|s| serde_json::to_value(s).unwrap_or_default()),
                }));
            }
            _ => return Err(format!("unknown operation {op}")),
        }
        self.sync();
        Ok(serde_json::json!({
            "ok": true,
            "play_page": self.play_page_status().map(|s| serde_json::to_value(s).unwrap_or_default()),
            "mini_player": self.mini_player_status().map(|s| serde_json::to_value(s).unwrap_or_default()),
        }))
    }
}

fn set_str(now: slint::SharedString, want: &str, set: impl FnOnce(slint::SharedString)) {
    if now.as_str() != want {
        set(want.into());
    }
}

/// Selected UTF-8 text; an empty selection means the entire displayed label.
fn selected_text(text: &str, anchor: i32, cursor: i32) -> &str {
    if anchor == cursor {
        return text;
    }
    let start = usize::try_from(anchor.min(cursor)).ok();
    let end = usize::try_from(anchor.max(cursor)).ok();
    start
        .zip(end)
        .and_then(|(a, b)| text.get(a..b))
        .unwrap_or("")
}

/// A search for `words` on the web, in the system's browser.
fn web_search_url(words: &str) -> String {
    let mut q = String::new();
    for b in words.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                q.push(b as char)
            }
            b' ' => q.push('+'),
            _ => q.push_str(&format!("%{b:02X}")),
        }
    }
    format!("https://www.google.com/search?q={q}")
}

/// The menu of a selectable text: the words picked (all of them when none are), looked for in
/// vuna or on the web.
fn wire_text_search(ui: &AppWindow, app: &std::rc::Rc<std::cell::RefCell<App>>) {
    let search = ui.global::<crate::TextSearch>();
    let a = app.clone();
    search.on_search(move |text, anchor, cursor| {
        let words = selected_text(&text, anchor, cursor).trim().to_owned();
        if words.is_empty() {
            return;
        }
        if let Ok(mut app) = a.try_borrow_mut() {
            app.ui().set_search_text(words.as_str().into());
            app.search_show(&words);
        }
    });
    search.on_search_web(|text, anchor, cursor| {
        let words = selected_text(&text, anchor, cursor).trim();
        if words.is_empty() {
            return;
        }
        // The words leave vuna only on this click, for the browser the system opens.
        open_web_search(words);
    });
}

/// Searches the web for `words` in the system's browser.
pub(super) fn open_web_search(words: &str) {
    let url = web_search_url(words);
    crate::spawn::named("vuna-web-search", move || {
        if let Err(e) = opener::open(&url) {
            tracing::warn!("search the web: {e}");
        }
    });
}

/// The callbacks of the play page and the mini player.
pub fn wire(ui: &AppWindow, app: &std::rc::Rc<std::cell::RefCell<App>>) {
    wire_text_search(ui, app);
    let st = ui.global::<PlayState>();
    let with = |f: fn(&mut App)| {
        let a = app.clone();
        move || {
            if let Ok(mut app) = a.try_borrow_mut() {
                f(&mut app);
            }
        }
    };
    st.on_toggle_favorite(with(App::play_toggle_favorite));
    let a = app.clone();
    st.on_seek_to(move |t| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_seek_to(f64::from(t));
        }
    });
    let a = app.clone();
    st.on_pick_chapter(move |i| {
        if let (Ok(mut app), Ok(i)) = (a.try_borrow_mut(), usize::try_from(i)) {
            app.play_pick_chapter(i);
        }
    });
    st.on_start_memo(with(App::play_memo_started));
    st.on_add_chapter(with(App::play_add_chapter));
    st.on_stop_naming(with(App::play_stop_naming));
    let a = app.clone();
    st.on_name_chapter(move |name| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_name_chapter(&name);
        }
    });
    st.on_start_rename(with(App::play_rename_started));
    let a = app.clone();
    st.on_rename(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_rename(&text);
        }
    });
    let a = app.clone();
    st.on_tag_typed_changed(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_tag_typed(&text);
        }
    });
    let a = app.clone();
    st.on_add_text_tag({
        let a = app.clone();
        move |text, anchor, cursor| {
            if let Ok(mut app) = a.try_borrow_mut() {
                app.play_add_tag(selected_text(&text, anchor, cursor));
            }
        }
    });
    st.on_add_tag(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_add_tag(&text);
        }
    });
    let a = app.clone();
    st.on_remove_tag(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_remove_tag(&text);
        }
    });
    let a = app.clone();
    st.on_open_tag(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_open_tag(&text);
        }
    });
    let a = app.clone();
    st.on_save_memo(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_save_memo(text.to_string());
        }
    });
    st.on_edit(with(App::play_edit));
    st.on_reveal(with(|a| a.play_reveal()));
    st.on_open_owner(with(App::play_open_owner));
    st.on_toggle_autoplay(with(App::play_toggle_autoplay));
    st.on_toggle_shuffle(with(App::music_toggle_shuffle));
    st.on_cycle_repeat(with(App::music_cycle_repeat));
    st.on_mini_expand(with(App::mini_expand));
    st.on_mini_close(with(App::mini_close));
    st.on_mini_toggle(with(App::mini_toggle));
    st.on_mini_prev(with(|a| a.mini_step(false)));
    st.on_mini_next(with(|a| a.mini_step(true)));
    let a = app.clone();
    st.on_sort_list(move |code| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_sort_list(code);
        }
    });
    let a = app.clone();
    st.on_reorder_row(move |from, to| {
        if let (Ok(mut app), Ok(from), Ok(to)) = (
            a.try_borrow_mut(),
            usize::try_from(from),
            usize::try_from(to),
        ) {
            app.play_reorder_row(from, to);
        }
    });
    let a = app.clone();
    st.on_pick_queue_row(move |row| {
        if let (Ok(mut app), Ok(row)) = (a.try_borrow_mut(), usize::try_from(row)) {
            app.play_pick_queue_row(row);
        }
    });
    let a = app.clone();
    st.on_pick_panel_row(move |list, row| {
        if let (Ok(mut app), Ok(row)) = (a.try_borrow_mut(), usize::try_from(row)) {
            app.page_panel_pick(list, row);
        }
    });
    let a = app.clone();
    st.on_pick_chip(move |i| {
        if let (Ok(mut app), Ok(i)) = (a.try_borrow_mut(), usize::try_from(i)) {
            app.play_pick_chip(i);
        }
    });
    let a = app.clone();
    st.on_pick_row(move |i| {
        if let (Ok(mut app), Ok(i)) = (a.try_borrow_mut(), usize::try_from(i)) {
            app.play_pick_row(i);
        }
    });
    let a = app.clone();
    st.on_rows_moved(move |first, end| {
        let Ok(mut app) = a.try_borrow_mut() else {
            return;
        };
        if !app.play_page_shown() {
            return;
        }
        if app.ui().global::<PlayState>().get_page() == 1 {
            app.photo_panel_moved(first, end);
        }
        // The rows moved under a pointer that did not: what is under it now is lit (and its
        // remove button), not what was.
        crate::view::replay_pointer(&app);
    });
    // A related tag on a tag page.
    let a = app.clone();
    ui.on_open_tag(move |text| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_open_tag(&text);
        }
    });
    // Save and More open the menu of the item on the page (the playlists are in it).
    let a = app.clone();
    st.on_save(move |x, y| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_save(x, y);
        }
    });
    let a = app.clone();
    st.on_more(move |x, y| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.open_menu(crate::app::MenuKind::Photo, 0, 0, x, y);
        }
    });
}

#[cfg(test)]
mod rename_tests {
    #[test]
    fn selected_tag_text_uses_utf8_offsets_in_either_direction() {
        let text = "hello 日本語.mp4";
        assert_eq!(selected_text(text, 6, 15), "日本語");
        assert_eq!(selected_text(text, 15, 6), "日本語");
        assert_eq!(selected_text(text, 6, 6), text);
        for (a, c) in [(-1, 6), (7, 15), (0, 100)] {
            assert_eq!(selected_text(text, a, c), "");
        }
    }

    use super::*;

    #[test]
    fn the_play_page_refuses_empty_names_slashes_and_colons() {
        for bad in ["", "   ", "a/b", "a:b", "12:30 Summit"] {
            assert!(
                matches!(play_name_problem(bad), Some(RenameError::Invalid)),
                "{bad:?}"
            );
        }
        for good in ["Summit", "旅行 1日目", "a.b", "Ep.1 Pilot"] {
            assert!(play_name_problem(good).is_none(), "{good:?}");
        }
    }

    #[test]
    fn a_leading_dot_is_refused_and_an_untouched_name_is_no_rename() {
        assert!(play_name_problem(".hidden").is_some());
        assert!(play_name_problem("  .hidden").is_some());
        assert!(play_name_problem("a.b").is_none());
        // Opened and left as it was: nothing to rename, spaces at the ends included.
        assert!(unchanged_name("Clip ", "Clip "));
        assert!(!unchanged_name("Clip", "Clip "));
        // Typed back with an input method (composed), the file's name kept decomposed.
        assert!(unchanged_name("\u{304c}", "\u{304b}\u{3099}"));
        assert!(!unchanged_name("clip", "Clip"));
    }

    #[test]
    fn a_plain_file_is_not_locked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        std::fs::write(&file, b"x").unwrap();
        // No write permission is no lock: the Finder renames such a file too.
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();
        assert!(!locked(&std::fs::metadata(&file).unwrap()));
    }

    #[test]
    fn the_field_shows_the_name_and_the_extension_apart() {
        let (stem, ext) = stem_and_ext(Path::new("/v/Ep.1 Pilot.mp4"));
        assert_eq!((stem.as_str(), ext.as_str()), ("Ep.1 Pilot", ".mp4"));
        let (stem, ext) = stem_and_ext(Path::new("/v/noext"));
        assert_eq!((stem.as_str(), ext.as_str()), ("noext", ""));
    }

    #[test]
    fn the_tag_of_the_typed_name_comes_first() {
        let mut rows = vec![
            ("Summer trip".to_owned(), 9),
            ("trips".to_owned(), 4),
            ("Trip".to_owned(), 2),
        ];
        assert!(exact_first("trip", &mut rows));
        let names: Vec<&str> = rows.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Trip", "Summer trip", "trips"]);
        // Full-width letters fold as the library folds them.
        let mut rows = vec![("ab".to_owned(), 1), ("ABC".to_owned(), 1)];
        assert!(exact_first("ＡＢＣ", &mut rows));
        assert_eq!(rows[0].0, "ABC");
        let mut rows = vec![("trips".to_owned(), 4)];
        assert!(!exact_first("trip", &mut rows));
        assert!(!exact_first("", &mut rows));
    }

    #[test]
    fn a_web_search_carries_the_words_encoded() {
        assert_eq!(
            web_search_url("Lo-fi 2026"),
            "https://www.google.com/search?q=Lo-fi+2026"
        );
        // Japanese, brackets and = are sent as UTF-8 bytes.
        assert_eq!(
            web_search_url("【a=b】"),
            "https://www.google.com/search?q=%E3%80%90a%3Db%E3%80%91"
        );
    }
}
