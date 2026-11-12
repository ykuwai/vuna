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
//! Hooks for what comes next (the memo, the tags and the chapter thumbnails of a file, kept in the
//! library by another change): [`App::play_meta_of`] makes the description's line,
//! [`App::play_chapter_hook`] is where a memo's timestamp lines would replace the embedded
//! chapters, and the chapter rows' start frames would come where `publish_overlay_video` asks for
//! none on the play page (`sight: None`).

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

/// What the play page keeps between syncs.
#[derive(Default)]
pub(crate) struct PlayPage {
    /// The browse tab whose song layer was in front at the last sync.
    song_front: Option<TabId>,
    /// The song played when its page was left: coming back plays it again.
    song_left_playing: bool,
    /// What the mini player holds.
    pub(super) mini: Option<Mini>,
    /// The viewer's layer in front was opened again for this tab and file: not tried again.
    reopened: Option<(TabId, PathBuf)>,
    /// The list the viewer was opened with (the "All" chip), and the chip chosen.
    base: Option<Arc<Vec<PathBuf>>>,
    chip: usize,
    /// The song the chips' lists are for, and the chip chosen for it.
    song_chip: usize,
    song_base: Option<(Vec<PathBuf>, String)>,
    /// The blurred cover behind a song's artwork, and what it was made from.
    backdrop: Option<(usize, slint::Image)>,
    /// The size and time of the file on show, read once per file.
    facts: Option<(PathBuf, Option<u64>, Option<SystemTime>)>,
    /// How often the item on show was played, looked up once per file.
    plays: Option<(PathBuf, u32, bool)>,
}

/// "3.4 GB", "120 MB" (powers of 1000, as the file managers count).
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ if value >= 100.0 => format!("{value:.0} {}", UNITS[unit]),
        _ => format!("{value:.1} {}", UNITS[unit]),
    }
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
        // The viewer's item in the mini player gives way to the song.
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
        self.page_to_top();
        // Opening another item replaces the one in the mini player.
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
        let front = self.play_front();
        // The song's page.
        match &front {
            Front::Song(path) => {
                let tab = self.active_browse_id();
                let entering = self.play.song_front != tab;
                let current = self.music.queue.current().map(Path::to_path_buf);
                if self.play.mini == Some(Mini::Song) {
                    // Forward onto the page of the song in the mini player: it is that page again.
                    self.play.mini = None;
                }
                if entering {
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
        // The viewer's layer of the entry in front opens again when it is not on show.
        self.reopen_viewer_layer();
        // The mini player's video does not play under a video tab.
        if self.play.mini == Some(Mini::Viewer)
            && !self.showing_home
            && let Some(ov) = self.overlay_video.as_ref()
            && !ov.tab.state.paused
        {
            ov.tab.apply(PlayerCommand::Pause);
        }
        if self.play.mini == Some(Mini::Viewer) && !self.overlay_mini() {
            self.play.mini = None;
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
                self.set_overlay_mini(true);
                self.save_browse_scroll();
                if let Some(tab) = self.browse.get_mut(self.active_browse) {
                    tab.go_back_to_page();
                }
                self.history_moved();
                true
            }
            Front::Song(_) => {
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
                self.play.plays = None;
                self.finish_favorite("toggle_favorite", result);
            }
            _ => {
                self.toggle_favorite_current();
                self.play.plays = None;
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

    /// The item after this one, as the Up next card shows it.
    pub fn play_pick_next(&mut self) {
        match self.play_front() {
            Front::Song(_) => {
                self.music_next();
            }
            Front::Viewer => {
                self.overlay_video_advance(true);
            }
            Front::None => {}
        }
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
        let video = kind == 0;
        let same_kind = |p: &PathBuf| crate::viewer::is_video(p) == video;
        let folder = || -> Vec<PathBuf> {
            let Some(dir) = current.parent() else {
                return Vec::new();
            };
            let sort = self.prefs.borrow().panel_sort(dir);
            crate::folder::list_folder(self.library.as_deref(), dir, sort, None)
                .files
                .into_iter()
                .filter(|p| same_kind(p))
                .collect()
        };
        let mut list: Vec<PathBuf> = match chip {
            Chip::All => base.to_vec(),
            Chip::Folder => folder(),
            Chip::Unwatched => {
                let infos = self.sibling_thumbs.locked();
                let mut all = base.to_vec();
                for p in folder() {
                    if !all.contains(&p) {
                        all.push(p);
                    }
                }
                all.into_iter()
                    .filter(|p| *p == current || infos.get(p).is_none_or(|e| e.progress <= 0.0))
                    .filter(same_kind)
                    .collect()
            }
            Chip::Recent => {
                let mut all: Vec<PathBuf> = base.iter().filter(|p| same_kind(p)).cloned().collect();
                for p in folder() {
                    if !all.contains(&p) {
                        all.push(p);
                    }
                }
                newest_first(&all)
            }
            Chip::Album | Chip::Artist => return,
        };
        if !list.contains(&current) {
            list.insert(0, current);
        }
        self.play.chip = index;
        let order = crate::viewer::panel::PanelOrder::Arranged;
        self.with_photo(|s, _| s.reorder(list, order));
        self.photo_panel_changed();
    }

    fn song_chip(&mut self, index: usize, path: &Path) {
        let Some(&chip) = chips_of(1).get(index) else {
            return;
        };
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
        let catalog: Vec<crate::music::catalog::Song> = self
            .library
            .as_ref()
            .and_then(|lib| lib.songs(vuna_library::AudioScope::Music).ok())
            .unwrap_or_default()
            .iter()
            .filter(|e| !e.meta.spoken)
            .map(crate::music::catalog::Song::from_entry)
            .collect();
        let (songs, name): (Vec<crate::music::player::SongInfo>, String) = match chip {
            Chip::All => {
                let Some((rows, name)) = self.play.song_base.clone() else {
                    return;
                };
                (
                    rows.iter()
                        .map(|p| {
                            self.music
                                .info
                                .get(p)
                                .cloned()
                                .unwrap_or_else(|| crate::music::player::SongInfo::bare(p))
                        })
                        .collect(),
                    name,
                )
            }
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
                let mut newest: Vec<&crate::music::catalog::Song> =
                    catalog.iter().filter(|s| !s.spoken).collect();
                newest.sort_by_key(|s| std::cmp::Reverse(s.added));
                (
                    newest
                        .into_iter()
                        .take(100)
                        .map(crate::music::player::SongInfo::of)
                        .collect(),
                    self.ui().global::<PlayState>().get_recent_name().into(),
                )
            }
            _ => return,
        };
        if songs.is_empty() {
            return;
        }
        self.play.song_chip = index;
        self.music_relist(songs, path, &name);
    }

    // ---- what the page says ----

    /// How often the file was played, and whether it is a favorite (looked up once per file).
    fn play_counts(&mut self, path: &Path, media: Option<&vuna_core::MediaId>) -> (u32, bool) {
        if let Some((p, n, fav)) = &self.play.plays
            && p == path
        {
            return (*n, *fav);
        }
        let (n, fav) = match (&self.library, media) {
            (Some(lib), Some(id)) => (
                lib.playback(id).ok().flatten().map_or(0, |r| r.play_count),
                lib.is_favorite(id).unwrap_or(false),
            ),
            _ => (0, false),
        };
        // An id not known yet is asked again later.
        if media.is_some() {
            self.play.plays = Some((path.to_path_buf(), n, fav));
        }
        (n, fav)
    }

    /// The description's line: how often the file was played. HOOK: the play-data change adds
    /// the day it was added, the memo and the tags of the file here.
    fn play_meta_of(&self, plays: u32) -> i32 {
        i32::try_from(plays).unwrap_or(i32::MAX)
    }

    /// HOOK: where a memo with two or more timestamp lines gives the chapters instead of the
    /// file's own (the play-data change); until then the file's embedded chapters are listed.
    fn play_chapter_hook(&self) -> bool {
        true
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
        match front {
            Front::Viewer => self.publish_viewer_page(&st),
            Front::Song(_) => self.publish_song_page(&st),
            Front::None => {}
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
        let info = joined(&[
            time.map(day_text),
            described.0,
            described.1,
            described.2,
            bytes.map(size_text),
        ]);
        let (plays, favorite) = self.play_counts(&path, media.as_ref());
        let favorite = if video {
            favorite
        } else {
            self.ui().global::<crate::PhotoState>().get_favorite()
        };
        let (videos, photos) =
            list.iter()
                .filter(|p| p.parent() == dir.as_deref())
                .fold((0, 0), |(v, p), f| {
                    if crate::viewer::is_video(f) {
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
        st.set_plays(self.play_meta_of(plays));
        st.set_favorite(favorite);
        st.set_can_edit(if video {
            crate::edit_host::video_edit_available()
        } else {
            crate::edit_host::photo_edit_available()
        });
        st.set_has_backdrop(false);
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
        let next = list.get(index + 1).cloned();
        st.set_has_next_item(next.is_some());
        if let Some(next) = next {
            set_str(
                st.get_next_title(),
                &crate::folder::stem_title(&next),
                |v| st.set_next_title(v),
            );
            let ui = self.ui();
            let row = ui
                .global::<crate::PhotoState>()
                .get_panel_files()
                .iter()
                .find(|r| r.id.as_str() == next.to_string_lossy());
            let meta = row
                .as_ref()
                .map(|r| r.detail.to_string())
                .unwrap_or_default();
            set_str(st.get_next_meta(), &meta, |v| st.set_next_meta(v));
            match row.filter(|r| r.has_thumb) {
                Some(r) => {
                    st.set_next_thumb(r.thumb);
                    st.set_next_has_thumb(true);
                }
                None => st.set_next_has_thumb(false),
            }
        }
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
        let _ = self.play_chapter_hook();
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
        let info = joined(&[length, format, bytes.map(size_text)]);
        let (plays, favorite) = self.play_counts(&path, media.as_ref());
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
        st.set_plays(self.play_meta_of(plays));
        st.set_favorite(favorite);
        st.set_can_edit(crate::edit_host::video_edit_available());
        // The cover blurred behind the artwork, made once per cover.
        match cover {
            Some(pixels) => {
                let key = pixels.as_bytes().as_ptr() as usize ^ pixels.width() as usize;
                if self.play.backdrop.as_ref().is_none_or(|(k, _)| *k != key)
                    && let Some(image) = blurred(&pixels)
                {
                    self.play.backdrop = Some((key, image));
                }
                if let Some((_, image)) = &self.play.backdrop {
                    st.set_backdrop(image.clone());
                    st.set_owner_pic(slint::Image::from_rgba8(pixels));
                    st.set_has_backdrop(true);
                    st.set_owner_has_pic(true);
                }
            }
            None => {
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
        let next = q.rows().nth(q.position() + 1).map(Path::to_path_buf);
        st.set_has_next_item(next.is_some());
        if let Some(next) = next {
            let row = self.music.row_of(&next);
            set_str(st.get_next_title(), &row.title, |v| st.set_next_title(v));
            let meta = joined(&[Some(row.artist.to_string()), Some(row.length.to_string())]);
            set_str(st.get_next_meta(), &meta, |v| st.set_next_meta(v));
            match self.music.row_covers.borrow().get(&next) {
                Some(cover) => {
                    st.set_next_thumb(cover);
                    st.set_next_has_thumb(true);
                }
                None => st.set_next_has_thumb(false),
            }
        }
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
                set_str(st.get_mini_title(), &title, |v| st.set_mini_title(v));
                set_str(st.get_mini_sub(), &sub, |v| st.set_mini_sub(v));
                st.set_mini_playing(playing);
                st.set_mini_progress(progress);
                set_str(st.get_mini_time(), &time, |v| st.set_mini_time(v));
                st.set_mini_has_prev(o.session.index > 0 || self.overlay_video_live());
                st.set_mini_has_next(o.session.index + 1 < o.session.len());
            }
            Some(Mini::Song) => {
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

    /// An MCP call on the play page: `open` (`path`, `start`), `back`, `mini`, `close_mini`.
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
                if is_audio_path(&path) {
                    self.music_play_file(&path, start);
                } else if crate::folder::MediaKind::of(&path).is_some() {
                    if !self.showing_home || self.browse.is_empty() {
                        self.go_home();
                    }
                    let video = crate::viewer::is_video(&path);
                    let list: Vec<PathBuf> = path
                        .parent()
                        .map(|dir| {
                            let sort = self.prefs.borrow().panel_sort(dir);
                            crate::folder::list_folder(self.library.as_deref(), dir, sort, None)
                                .files
                                .into_iter()
                                .filter(|p| !is_audio_path(p))
                                .collect()
                        })
                        .unwrap_or_default();
                    let _ = video;
                    self.open_video_layer(&path, Arc::new(list), String::new(), start);
                } else {
                    return Err(format!(
                        "not a video, a photo or a song: {}",
                        path.display()
                    ));
                }
            }
            "back" => {
                if !self.showing_home {
                    return Err("a video tab is in front, not a page".into());
                }
                self.history_step(false);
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

/// The callbacks of the play page and the mini player.
pub fn wire(ui: &AppWindow, app: &std::rc::Rc<std::cell::RefCell<App>>) {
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
    st.on_edit(with(App::play_edit));
    st.on_reveal(with(|a| a.play_reveal()));
    st.on_open_owner(with(App::play_open_owner));
    st.on_pick_next(with(App::play_pick_next));
    st.on_toggle_autoplay(with(App::play_toggle_autoplay));
    st.on_toggle_shuffle(with(App::music_toggle_shuffle));
    st.on_cycle_repeat(with(App::music_cycle_repeat));
    st.on_mini_expand(with(App::mini_expand));
    st.on_mini_close(with(App::mini_close));
    st.on_mini_toggle(with(App::mini_toggle));
    st.on_mini_prev(with(|a| a.mini_step(false)));
    st.on_mini_next(with(|a| a.mini_step(true)));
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
        if let Ok(mut app) = a.try_borrow_mut()
            && app.play_page_shown()
            && app.ui().global::<PlayState>().get_page() == 1
        {
            app.photo_panel_moved(first, end);
        }
    });
    // Save and More open the menu of the item on the page (the playlists are in it).
    let a = app.clone();
    st.on_save(move |x, y| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.open_menu(crate::app::MenuKind::Photo, 0, 0, x, y);
        }
    });
    let a = app.clone();
    st.on_more(move |x, y| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.open_menu(crate::app::MenuKind::Photo, 0, 0, x, y);
        }
    });
}
