//! The Music page (D-083): the songs, albums, artists and spoken audio the music scan found in
//! the sidebar folders, a page per album and per artist, and what their rows do.
//!
//! The library is read and the lists are filtered, ordered and turned into rows on a worker
//! ([`super::catalog`] is the pure part), so the window never waits for thousands of songs; the
//! window's thread only puts the rows it gets into the models. The library is read again when
//! the scan has written rows ([`super::scan::generation`]), at most every
//! [`super::catalog::RELOAD_EVERY`] while a scan is running.
//!
//! The covers of the album cards in view are read and shrunk on a worker too, one at a time, and
//! kept for a while; an album without one shows its generated picture, still.
//!
//! A song plays in a tab, and what was listed with it is the tab's list: the songs as the page
//! showed them (filtered and ordered), an album, an artist's songs. Next, previous and autoplay go
//! through that list, as for a video opened from a playlist.

use super::catalog::{self, Catalog, SongSort};
use crate::app::App;
use crate::home::Page;
use crate::sync::MutexExt;
use crate::{AppWindow, MusicAlbum, MusicArtist, MusicSong, MusicSpoken, MusicState, Strings};
use slint::{ComponentHandle, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use vuna_audio::mood::Mood;
use vuna_core::MediaId;
use vuna_library::Library;

/// The longest side of an album card's cover, and of the cover at the head of an album's page.
const CARD_COVER: u32 = 360;
const HEAD_COVER: u32 = 560;
/// Covers kept decoded at most: the cards around the ones in view.
const COVERS_KEPT: usize = 120;
/// Cards on either side of those in view whose covers are read too, and past which a card's
/// cover is let go.
const COVER_MARGIN: usize = 12;
const COVER_DROP_MARGIN: usize = 48;

/// Which page of the Music page: the views, one album, or one artist.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Detail {
    #[default]
    None,
    Album {
        artist: String,
        title: String,
    },
    Artist(String),
}

impl Detail {
    pub fn of(page: &Page) -> Detail {
        match page {
            Page::MusicAlbum { artist, title } => Detail::Album {
                artist: artist.clone(),
                title: title.clone(),
            },
            Page::MusicArtist(name) => Detail::Artist(name.clone()),
            _ => Detail::None,
        }
    }
}

/// What the worker arranges the catalogue by.
#[derive(Debug, Clone, PartialEq, Default)]
struct Query {
    sort: SongSort,
    filter: String,
    detail: Detail,
}

/// An album as the worker hands it over (an image cannot cross threads).
#[derive(Debug, Clone, PartialEq)]
struct AlbumRow {
    key: CoverKey,
    /// Where the album is in the catalogue the row was arranged from.
    index: usize,
    title: String,
    artist: String,
    year: i32,
    songs: i32,
    minutes: i32,
    mood: Mood,
}

/// The lists of the page as indices into the catalogue, and their rows.
#[derive(Default)]
struct Arranged {
    catalog: Arc<Catalog>,
    query: Query,
    songs: Vec<usize>,
    song_rows: Vec<MusicSong>,
    albums: Vec<usize>,
    album_rows: Vec<AlbumRow>,
    artist_rows: Vec<MusicArtist>,
    artists: Vec<usize>,
    spoken: Vec<usize>,
    spoken_rows: Vec<MusicSpoken>,
    detail_songs: Vec<usize>,
    detail_song_rows: Vec<MusicSong>,
    detail_albums: Vec<usize>,
    detail_album_rows: Vec<AlbumRow>,
    /// The album of an album's page, the artist of an artist's page.
    head_album: Option<AlbumRow>,
    head_artist: Option<MusicArtist>,
}

/// What the page's worker and the window share.
#[derive(Default)]
struct Shared {
    busy: bool,
    /// The newest request: what to arrange, and whether to read the library first.
    want: Option<(Query, bool)>,
    /// The catalogue read last.
    catalog: Option<Arc<Catalog>>,
    /// Arranged lists waiting for the window, and a count of them.
    result: Option<Arranged>,
    stamp: u64,
}

/// The cover of an album, at the size of a card or of a page's head.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CoverKey {
    artist: String,
    title: String,
    head: bool,
}

/// Covers asked for and read.
#[derive(Default)]
struct Covers {
    queue: VecDeque<(CoverKey, Option<MediaId>, PathBuf)>,
    busy: bool,
    /// The cover being read.
    reading: Option<CoverKey>,
    /// Read (`None`: the album has no cover that can be shown), and their keys oldest first,
    /// each once.
    done: HashMap<CoverKey, Option<SharedPixelBuffer<Rgba8Pixel>>>,
    order: VecDeque<CoverKey>,
    stamp: u64,
}

impl Covers {
    /// Keeps a cover read, as the newest, and lets the oldest go past [`COVERS_KEPT`]. A cover
    /// read again replaces its copy and is not listed twice (letting the old listing go would
    /// take the new copy with it).
    fn store(&mut self, key: CoverKey, pixels: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        if self.done.insert(key.clone(), pixels).is_some() {
            self.order.retain(|k| *k != key);
        }
        self.order.push_back(key);
        while self.order.len() > COVERS_KEPT {
            if let Some(old) = self.order.pop_front() {
                self.done.remove(&old);
            }
        }
        self.stamp += 1;
    }
}

/// The page's state in one window.
pub struct PageState {
    shared: Arc<Mutex<Shared>>,
    applied: Cell<u64>,
    /// The last request made, and the scan generation the catalogue was read at, with when.
    requested: RefCell<Option<Query>>,
    loaded_gen: Rc<Cell<Option<u64>>>,
    /// [`heard`] when the catalogue was last read: a podcast or audiobook played since moves
    /// its Continue and progress, read again when the page comes back to the front.
    heard_loaded: Cell<u64>,
    /// While the page is in front: wakes the window when the scan has written rows (the scan
    /// does not wake windows, and a page left alone gets no sync of its own).
    watch: slint::Timer,
    load_started: Cell<Option<Instant>>,
    /// What the user chose: the view, the order and the filter (for this window's session).
    view: Cell<i32>,
    sort: Cell<SongSort>,
    filter: RefCell<String>,
    /// The lists on screen.
    shown: RefCell<Arranged>,
    covers: Arc<Mutex<Covers>>,
    covers_seen: Cell<u64>,
    images: RefCell<HashMap<CoverKey, slint::Image>>,
    asked: RefCell<HashSet<CoverKey>>,
    /// The cards of each list of albums in view (first, end), as the page last said; written
    /// by the page's handlers, which may run while the app is busy, and read on the next sync.
    seen: Rc<Cell<[(usize, usize); 2]>>,
    seen_done: Cell<[(usize, usize); 2]>,
    /// The rows of each list of albums that show a cover now, so a cover that arrives looks
    /// only at those and the rows around the ones in view, not at every card.
    covered: RefCell<[HashSet<usize>; 2]>,
}

impl Default for PageState {
    fn default() -> Self {
        PageState {
            shared: Arc::default(),
            applied: Cell::new(0),
            requested: RefCell::new(None),
            loaded_gen: Rc::new(Cell::new(None)),
            heard_loaded: Cell::new(0),
            watch: slint::Timer::default(),
            load_started: Cell::new(None),
            view: Cell::new(0),
            sort: Cell::new(SongSort::default()),
            filter: RefCell::new(String::new()),
            shown: RefCell::default(),
            covers: Arc::default(),
            covers_seen: Cell::new(0),
            images: RefCell::default(),
            asked: RefCell::default(),
            seen: Rc::new(Cell::new([(0, 0); 2])),
            seen_done: Cell::new([(usize::MAX, 0); 2]),
            covered: RefCell::default(),
        }
    }
}

fn song_row(s: &catalog::Song, numbered: bool) -> MusicSong {
    MusicSong {
        title: s.title.as_str().into(),
        artist: if s.artist.is_empty() {
            s.group.as_str().into()
        } else {
            s.artist.as_str().into()
        },
        album: s.album.as_str().into(),
        length: catalog::clock(s.duration).into(),
        track: match (numbered, s.track) {
            (true, Some(t)) => t.to_string().into(),
            _ => Default::default(),
        },
        hue: s.hue,
    }
}

fn album_row(c: &Catalog, i: usize, head: bool) -> AlbumRow {
    let a = &c.albums[i];
    AlbumRow {
        key: CoverKey {
            artist: a.artist.clone(),
            title: a.title.clone(),
            head,
        },
        index: i,
        title: a.title.clone(),
        artist: a.artist.clone(),
        year: a.year.unwrap_or(0),
        songs: a.songs.len() as i32,
        minutes: catalog::minutes(a.duration),
        mood: a.mood,
    }
}

fn artist_row(name: &str, albums: usize, songs: usize) -> MusicArtist {
    MusicArtist {
        name: name.into(),
        initial: name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().collect::<String>())
            .unwrap_or_default()
            .into(),
        albums: albums as i32,
        songs: songs as i32,
        hue: Mood::from_tags("", name, "", "", None, false).hue,
    }
}

fn spoken_row(s: &catalog::SpokenInfo) -> MusicSpoken {
    let song = &s.song;
    let who = if song.artist.is_empty() {
        &song.group
    } else {
        &song.artist
    };
    let detail = match (who.is_empty(), song.album.is_empty()) {
        (false, false) => format!("{who} · {}", song.album),
        (false, true) => who.clone(),
        (true, false) => song.album.clone(),
        (true, true) => String::new(),
    };
    let left = song
        .duration
        .map(|d| catalog::minutes((d - s.position).max(0.0)))
        .unwrap_or(0);
    MusicSpoken {
        title: song.title.as_str().into(),
        detail: detail.into(),
        length: catalog::clock(song.duration).into(),
        progress: s.progress(),
        left_minutes: left,
        started: s.in_progress(),
        finished: s.finished(),
        hue: song.hue,
    }
}

/// The lists for `query`. Pure: the worker calls it.
fn arrange(c: Arc<Catalog>, query: Query) -> Arranged {
    let songs = c.song_list(query.sort, &query.filter);
    let albums = c.album_list(&query.filter);
    let artists = c.artist_list(&query.filter);
    let spoken = c.spoken_list(&query.filter);
    let mut a = Arranged {
        song_rows: songs
            .iter()
            .map(|&i| song_row(&c.songs[i], false))
            .collect(),
        album_rows: albums.iter().map(|&i| album_row(&c, i, false)).collect(),
        artist_rows: artists
            .iter()
            .map(|&i| {
                let r = &c.artists[i];
                artist_row(&r.name, r.albums, r.songs)
            })
            .collect(),
        spoken_rows: spoken.iter().map(|&i| spoken_row(&c.spoken[i])).collect(),
        songs,
        albums,
        artists,
        spoken,
        ..Default::default()
    };
    match &query.detail {
        Detail::None => {}
        Detail::Album { artist, title } => {
            if let Some(i) = c.album(artist, title) {
                a.detail_songs = c.albums[i].songs.clone();
                a.head_album = Some(album_row(&c, i, true));
            }
        }
        Detail::Artist(name) => {
            let (albums, songs) = c.artist_detail(name);
            a.detail_album_rows = albums.iter().map(|&i| album_row(&c, i, false)).collect();
            a.detail_albums = albums;
            a.detail_songs = songs;
            a.head_artist = Some(artist_row(
                name,
                a.detail_albums.len(),
                a.detail_songs.len(),
            ));
        }
    }
    let numbered = matches!(query.detail, Detail::Album { .. });
    a.detail_song_rows = a
        .detail_songs
        .iter()
        .map(|&i| song_row(&c.songs[i], numbered))
        .collect();
    a.catalog = c;
    a.query = query;
    a
}

/// Asks the worker for the lists of `query`, reading the library first when `reload`. A request
/// made while it works replaces the one waiting.
fn request(
    shared: &Arc<Mutex<Shared>>,
    lib: Arc<Library>,
    ui: slint::Weak<AppWindow>,
    query: Query,
    reload: bool,
) {
    {
        let mut sh = shared.locked();
        let reload = reload || sh.want.as_ref().is_some_and(|(_, r)| *r);
        sh.want = Some((query, reload));
        if sh.busy {
            return;
        }
        sh.busy = true;
    }
    let shared = shared.clone();
    let guard = shared.clone();
    let started = crate::spawn::named("vuna-music-page", move || {
        loop {
            let (query, reload, cached) = {
                let mut sh = shared.locked();
                let Some((query, reload)) = sh.want.take() else {
                    sh.busy = false;
                    break;
                };
                (query, reload, sh.catalog.clone())
            };
            let catalog = match cached {
                Some(c) if !reload => c,
                _ => {
                    let c = Arc::new(Catalog::load(&lib));
                    shared.locked().catalog = Some(c.clone());
                    c
                }
            };
            let arranged = arrange(catalog, query);
            let mut sh = shared.locked();
            sh.result = Some(arranged);
            sh.stamp += 1;
            drop(sh);
            crate::app::notify::tick(&ui);
        }
    });
    if !started {
        guard.locked().busy = false;
    }
}

/// Puts `rows` into the model behind `get`, or a new model through `set`. A model that holds
/// them already is left alone (the library read again while a scan runs is mostly the same).
fn put<T: Clone + PartialEq + 'static>(
    get: ModelRc<T>,
    set: impl FnOnce(ModelRc<T>),
    rows: Vec<T>,
) {
    if let Some(vec) = get.as_any().downcast_ref::<VecModel<T>>() {
        if vec.row_count() == rows.len() && vec.iter().zip(&rows).all(|(a, b)| a == *b) {
            return;
        }
        vec.set_vec(rows);
    } else {
        set(ModelRc::new(VecModel::from(rows)));
    }
}

impl PageState {
    fn query_for(&self, page: &Page) -> Query {
        Query {
            sort: self.sort.get(),
            filter: self.filter.borrow().clone(),
            detail: Detail::of(page),
        }
    }

    fn album_of(&self, row: &AlbumRow) -> MusicAlbum {
        let image = self.images.borrow().get(&row.key).cloned();
        MusicAlbum {
            title: row.title.as_str().into(),
            artist: row.artist.as_str().into(),
            year: row.year,
            songs: row.songs,
            minutes: row.minutes,
            has_cover: image.is_some(),
            cover: image.unwrap_or_default(),
            hue: row.mood.hue,
            hue2: row.mood.hue2,
            energy: row.mood.energy,
            seed: row.mood.seed,
            style: row.mood.style as i32,
        }
    }
}

/// Bumped each time where a podcast or audiobook was left is saved (see [`heard`]).
static HEARD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Where spoken audio was left was saved: the page reads the library again when it next comes
/// to the front.
pub fn note_heard() {
    HEARD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn heard() -> u64 {
    HEARD.load(std::sync::atomic::Ordering::Relaxed)
}

/// Keeps the page in step: reads the library again when the scan moved on, or (on coming back
/// to the front) when spoken audio was played meanwhile, asks for the lists
/// when what is asked changed, and shows the lists and covers the workers made. Called from
/// every sync of the window; it does nothing unless the Music page is in front.
pub fn sync(app: &App) {
    let st = &app.music_page;
    let shown = app.showing_home && app.page.is_music();
    // The timer runs while the page is in front: not running yet, the page has just come back.
    let entered = shown && !st.watch.running();
    watch(st, shown, &app.ui);
    if !shown {
        return;
    }
    let ui = app.ui();
    let ms = ui.global::<MusicState>();
    let Some(lib) = app.library.clone() else {
        ms.set_loading(false);
        ms.set_empty(true);
        return;
    };
    let query = st.query_for(&app.page);
    let now = super::scan::generation();
    let since = st
        .load_started
        .get()
        .map_or(std::time::Duration::MAX, |t| t.elapsed());
    let heard_now = heard();
    let reload = catalog::wants_reload(st.loaded_gen.get(), now, since)
        || (entered && st.heard_loaded.get() != heard_now);
    if reload || st.requested.borrow().as_ref() != Some(&query) {
        if reload {
            st.heard_loaded.set(heard_now);
            st.loaded_gen.set(Some(now));
            st.load_started.set(Some(Instant::now()));
        }
        if st.shown.borrow().query.detail != query.detail || st.applied.get() == 0 {
            // Nothing for this page yet: no "nothing found" before the library has answered.
            ms.set_loading(true);
        }
        st.requested.replace(Some(query.clone()));
        request(&st.shared, lib, app.ui.clone(), query, reload);
    }
    let fresh = take_result(
        &mut st.shared.locked(),
        &st.applied,
        st.requested.borrow().as_ref(),
    );
    if let Some(arranged) = fresh {
        apply(app, &ui, arranged);
        // A scroll position waiting for this page (Back from an album to the songs) is given
        // now that its lists are in: the window's sync ran before them.
        crate::view::apply_pending_scroll(app);
    }
    covers_news(app, &ui);
}

/// The lists the worker arranged, if they are new and for the request made last. Lists for an
/// earlier request (an album left with Back while it was being arranged) are dropped: the
/// worker goes on to the newest request, and its lists follow.
fn take_result(
    sh: &mut Shared,
    applied: &Cell<u64>,
    requested: Option<&Query>,
) -> Option<Arranged> {
    if sh.stamp == applied.get() {
        return None;
    }
    applied.set(sh.stamp);
    sh.result.take().filter(|a| requested == Some(&a.query))
}

/// The lists on screen are those of the page in front, as it was last asked for (a scroll
/// position for it can be given; before them the page is not as tall as it will be).
pub fn ready(app: &App) -> bool {
    let st = &app.music_page;
    st.applied.get() > 0
        && st.requested.borrow().as_ref() == Some(&st.shown.borrow().query)
        && st.shown.borrow().query.detail == Detail::of(&app.page)
}

/// Runs the timer that looks at the scan's generation every [`catalog::RELOAD_EVERY`] while
/// the page is in front, and wakes the window when it moved on since the library was read.
fn watch(st: &PageState, on: bool, ui: &slint::Weak<AppWindow>) {
    if !on {
        if st.watch.running() {
            st.watch.stop();
        }
        return;
    }
    if st.watch.running() {
        return;
    }
    let (loaded, ui) = (st.loaded_gen.clone(), ui.clone());
    st.watch.start(
        slint::TimerMode::Repeated,
        catalog::RELOAD_EVERY,
        move || {
            if loaded.get() != Some(super::scan::generation()) {
                crate::app::notify::tick(&ui);
            }
        },
    );
}

/// Shows lists the worker arranged.
fn apply(app: &App, ui: &AppWindow, mut a: Arranged) {
    let st = &app.music_page;
    let ms = ui.global::<MusicState>();
    let c = a.catalog.clone();
    ms.set_loading(false);
    ms.set_empty(c.is_empty());
    ms.set_view(st.view.get());
    ms.set_sort(a.query.sort.code());
    ms.set_song_total(c.songs.len() as i32);
    ms.set_album_total(c.albums.len() as i32);
    ms.set_artist_total(c.artists.len() as i32);
    ms.set_spoken_total(c.spoken.len() as i32);
    if c.spoken.is_empty() && st.view.get() == 3 {
        st.view.set(0);
        ms.set_view(0);
    }
    put(
        ms.get_songs(),
        |m| ms.set_songs(m),
        std::mem::take(&mut a.song_rows),
    );
    // The albums are made again only when they changed (their rows carry the covers in view).
    let (same_albums, same_detail_albums) = {
        let old = st.shown.borrow();
        (
            old.album_rows == a.album_rows && ms.get_albums().row_count() == a.album_rows.len(),
            old.detail_album_rows == a.detail_album_rows
                && ms.get_detail_albums().row_count() == a.detail_album_rows.len(),
        )
    };
    let mut covered = st.covered.take();
    if !same_albums {
        let albums: Vec<MusicAlbum> = a.album_rows.iter().map(|r| st.album_of(r)).collect();
        covered[0] = covered_rows(&albums);
        put(ms.get_albums(), |m| ms.set_albums(m), albums);
    }
    put(
        ms.get_artists(),
        |m| ms.set_artists(m),
        std::mem::take(&mut a.artist_rows),
    );
    put(
        ms.get_spoken(),
        |m| ms.set_spoken(m),
        std::mem::take(&mut a.spoken_rows),
    );
    put(
        ms.get_detail_songs(),
        |m| ms.set_detail_songs(m),
        std::mem::take(&mut a.detail_song_rows),
    );
    if !same_detail_albums {
        let detail_albums: Vec<MusicAlbum> =
            a.detail_album_rows.iter().map(|r| st.album_of(r)).collect();
        covered[1] = covered_rows(&detail_albums);
        put(
            ms.get_detail_albums(),
            |m| ms.set_detail_albums(m),
            detail_albums,
        );
    }
    st.covered.replace(covered);
    let detail = match a.query.detail {
        Detail::None => 0,
        Detail::Album { .. } => 1,
        Detail::Artist(_) => 2,
    };
    let head = a.head_album.clone();
    // An album's page whose album is gone (renamed by a rescan, or come back to with Back)
    // keeps nothing of the album shown before it: it says the album is not there.
    ms.set_album_missing(album_missing(&a));
    ms.set_album(head.as_ref().map(|h| st.album_of(h)).unwrap_or_default());
    if let Some(head) = &a.head_artist {
        ms.set_artist(head.clone());
    }
    ms.set_detail(detail);
    *st.shown.borrow_mut() = a;
    if let Some(head) = head {
        ask_covers(app, &[head]);
    }
    // The covers of the cards in view are asked for again for the new rows.
    st.seen_done.set([(usize::MAX, 0); 2]);
    covers_for_seen(app, ui);
}

/// The rows that show a cover.
fn covered_rows(rows: &[MusicAlbum]) -> HashSet<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.has_cover)
        .map(|(i, _)| i)
        .collect()
}

/// The lists are for an album's page and the catalogue has no such album.
fn album_missing(a: &Arranged) -> bool {
    matches!(a.query.detail, Detail::Album { .. }) && a.head_album.is_none()
}

/// The covers of `rows` that were not asked for yet go to the cover worker.
fn ask_covers(app: &App, rows: &[AlbumRow]) {
    let st = &app.music_page;
    let shown = st.shown.borrow();
    let mut want = Vec::new();
    for r in rows {
        if st.images.borrow().contains_key(&r.key) || !st.asked.borrow_mut().insert(r.key.clone()) {
            continue;
        }
        // The rows are those of the catalogue on screen.
        let Some(a) = shown
            .catalog
            .albums
            .get(r.index)
            .filter(|a| a.artist == r.key.artist && a.title == r.key.title)
        else {
            st.asked.borrow_mut().remove(&r.key);
            continue;
        };
        want.push((r.key.clone(), a.cover_media.clone(), a.first_path.clone()));
    }
    drop(shown);
    if want.is_empty() {
        return;
    }
    let covers = st.covers.clone();
    {
        let mut cv = covers.locked();
        cv.queue.extend(want);
        if cv.busy {
            return;
        }
        cv.busy = true;
    }
    let ui = app.ui.clone();
    let guard = covers.clone();
    let started = crate::spawn::named("vuna-music-covers", move || {
        loop {
            let job = {
                let mut cv = covers.locked();
                match cv.queue.pop_back() {
                    Some(j) => {
                        cv.reading = Some(j.0.clone());
                        j
                    }
                    None => {
                        cv.busy = false;
                        break;
                    }
                }
            };
            let (key, media, first) = job;
            let size = if key.head { HEAD_COVER } else { CARD_COVER };
            let pixels = cover_path(media.as_ref(), &first).and_then(|p| decode(&p, size));
            let mut cv = covers.locked();
            cv.reading = None;
            cv.store(key, pixels);
            drop(cv);
            crate::app::notify::tick(&ui);
        }
    });
    if !started {
        guard.locked().busy = false;
    }
}

/// The picture to show for an album: its first picture in a file, else its folder's cover.
fn cover_path(media: Option<&MediaId>, first: &std::path::Path) -> Option<PathBuf> {
    if crate::volumes::is_released(first) {
        return None;
    }
    match media {
        Some(m) => super::covers::cover_for(m, first),
        None => vuna_audio::cover::find_folder_cover(first.parent()?),
    }
}

fn decode(path: &std::path::Path, size: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let options = vuna_image::DecodeOptions {
        max_size: Some((size, size)),
        prefer_scaled: true,
        ..Default::default()
    };
    let image = vuna_image::decode(path, &options)
        .map_err(|e| tracing::debug!("album cover {}: {e}", path.display()))
        .ok()?;
    Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &image.rgba,
        image.width,
        image.height,
    ))
}

/// The cards in view changed: their covers are asked for, and the covers of cards far from
/// them are let go.
fn covers_for_seen(app: &App, ui: &AppWindow) {
    let st = &app.music_page;
    let seen = st.seen.get();
    if seen == st.seen_done.get() {
        return;
    }
    st.seen_done.set(seen);
    let rows: Vec<AlbumRow> = {
        let shown = st.shown.borrow();
        [&shown.album_rows, &shown.detail_album_rows]
            .into_iter()
            .zip(seen)
            .flat_map(|(rows, (first, end))| {
                let lo = first.saturating_sub(COVER_MARGIN).min(rows.len());
                let hi = (end + COVER_MARGIN).min(rows.len()).max(lo);
                rows[lo..hi].iter().cloned()
            })
            .collect()
    };
    ask_covers(app, &rows);
    refresh_cover_rows(app, ui);
}

/// Covers the worker read are shown.
fn covers_news(app: &App, ui: &AppWindow) {
    let st = &app.music_page;
    covers_for_seen(app, ui);
    let (stamp, done, queued) = {
        let cv = st.covers.locked();
        if cv.stamp == st.covers_seen.get() {
            return;
        }
        let queued: HashSet<CoverKey> = cv
            .queue
            .iter()
            .map(|j| j.0.clone())
            .chain(cv.reading.clone())
            .collect();
        (cv.stamp, cv.done.clone(), queued)
    };
    st.covers_seen.set(stamp);
    {
        let mut images = st.images.borrow_mut();
        images.retain(|k, _| matches!(done.get(k), Some(Some(_))));
        // A cover let go is asked for again when its card comes back into view; one waiting or
        // being read, or found missing, is not.
        st.asked
            .borrow_mut()
            .retain(|k| done.contains_key(k) || queued.contains(k));
        for (key, pixels) in done {
            if let Some(px) = pixels
                && !images.contains_key(&key)
            {
                images.insert(key, slint::Image::from_rgba8(px));
            }
        }
    }
    refresh_cover_rows(app, ui);
}

/// Gives the album rows around those in view their covers, and takes them from the rows far
/// away (the pictures are let go with them).
fn refresh_cover_rows(app: &App, ui: &AppWindow) {
    let st = &app.music_page;
    let ms = ui.global::<MusicState>();
    let seen = st.seen.get();
    let shown = st.shown.borrow();
    let lists = [
        (ms.get_albums(), &shown.album_rows, seen[0]),
        (ms.get_detail_albums(), &shown.detail_album_rows, seen[1]),
    ];
    let images = st.images.borrow();
    let mut covered = st.covered.borrow_mut();
    for ((model, rows, (first, end)), covered) in lists.into_iter().zip(covered.iter_mut()) {
        if model.row_count() != rows.len() {
            continue;
        }
        let lo = first.saturating_sub(COVER_DROP_MARGIN).min(rows.len());
        let hi = end
            .saturating_add(COVER_DROP_MARGIN)
            .min(rows.len())
            .max(lo);
        // The rows near those in view, and those far away that still hold a cover.
        let mut look: Vec<usize> = (lo..hi).collect();
        look.extend(covered.iter().filter(|&&i| !(lo..hi).contains(&i)));
        for i in look {
            let want = if (lo..hi).contains(&i) {
                images.get(&rows[i].key)
            } else {
                None
            };
            if want.is_some() {
                covered.insert(i);
            } else {
                covered.remove(&i);
            }
            let Some(mut row) = model.row_data(i) else {
                continue;
            };
            if row.has_cover == want.is_some() {
                continue;
            }
            row.has_cover = want.is_some();
            row.cover = want.cloned().unwrap_or_default();
            model.set_row_data(i, row);
        }
    }
    if let Some(head) = &shown.head_album
        && let Some(image) = images.get(&head.key)
        && !ms.get_album().has_cover
    {
        let mut album = ms.get_album();
        album.has_cover = true;
        album.cover = image.clone();
        ms.set_album(album);
    }
}

/// The songs of a list of the page, with their lengths: the Songs view (0) or the songs of an
/// album's or artist's page (1).
fn list_songs(st: &PageState, list: i32) -> Vec<(PathBuf, Option<f64>)> {
    let shown = st.shown.borrow();
    let c = &shown.catalog;
    let indices = match list {
        0 => &shown.songs,
        _ => &shown.detail_songs,
    };
    indices
        .iter()
        .filter_map(|&i| c.songs.get(i))
        .map(|s| (s.path.clone(), s.duration))
        .collect()
}

/// What the side panel calls a list played from the page.
fn list_name(app: &App, list: i32) -> String {
    let shown = app.music_page.shown.borrow();
    match (&shown.query.detail, list) {
        (Detail::Album { title, .. }, 1) => title.clone(),
        (Detail::Artist(name), 1) if !name.is_empty() => name.clone(),
        _ => app.ui().global::<Strings>().get_list_songs().into(),
    }
}

/// Plays song `index` of a list; the list is what plays after it.
pub fn play(app: &mut App, list: i32, index: i32) {
    let songs = list_songs(&app.music_page, list);
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let name = list_name(app, list);
    app.play_songs(songs, index, &name);
}

/// The Play and Shuffle buttons of an album's or artist's page.
pub fn play_detail(app: &mut App, shuffle: bool) {
    let mut songs = list_songs(&app.music_page, 1);
    if shuffle {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        shuffled(&mut songs, seed);
    }
    let name = list_name(app, 1);
    app.play_songs(songs, 0, &name);
}

/// A random order of `items` (Fisher-Yates), the same for the same seed.
fn shuffled<T>(items: &mut [T], seed: u64) {
    let mut rng = crate::shuffle::Rng::new(seed);
    for i in (1..items.len()).rev() {
        let j = rng.below(i + 1);
        items.swap(i, j);
    }
}

/// The album of row `index` of a list of albums (0 the Albums view, 1 an artist's albums).
fn album_at(st: &PageState, list: i32, index: i32) -> Option<usize> {
    let shown = st.shown.borrow();
    let list = if list == 0 {
        &shown.albums
    } else {
        &shown.detail_albums
    };
    usize::try_from(index)
        .ok()
        .and_then(|i| list.get(i))
        .copied()
}

pub fn open_album(app: &mut App, list: i32, index: i32) {
    let page = {
        let st = &app.music_page;
        let Some(i) = album_at(st, list, index) else {
            return;
        };
        let shown = st.shown.borrow();
        let a = &shown.catalog.albums[i];
        Page::MusicAlbum {
            artist: a.artist.clone(),
            title: a.title.clone(),
        }
    };
    app.show_page(page);
}

/// The play button over an album's card: the album from its first song.
pub fn play_album(app: &mut App, list: i32, index: i32) {
    let (songs, name) = {
        let st = &app.music_page;
        let Some(i) = album_at(st, list, index) else {
            return;
        };
        let shown = st.shown.borrow();
        let c = &shown.catalog;
        let a = &c.albums[i];
        let songs: Vec<(PathBuf, Option<f64>)> = a
            .songs
            .iter()
            .map(|&s| (c.songs[s].path.clone(), c.songs[s].duration))
            .collect();
        (songs, a.title.clone())
    };
    app.play_songs(songs, 0, &name);
}

pub fn open_artist(app: &mut App, index: i32) {
    let page = {
        let shown = app.music_page.shown.borrow();
        let Some(&i) = usize::try_from(index)
            .ok()
            .and_then(|i| shown.artists.get(i))
        else {
            return;
        };
        Page::MusicArtist(shown.catalog.artists[i].name.clone())
    };
    app.show_page(page);
}

/// Continue (or Play) on a podcast episode or audiobook: it opens where it was left, and the
/// others of the list follow it.
pub fn play_spoken(app: &mut App, index: i32) {
    let songs: Vec<(PathBuf, Option<f64>)> = {
        let shown = app.music_page.shown.borrow();
        let c = &shown.catalog;
        shown
            .spoken
            .iter()
            .filter_map(|&i| c.spoken.get(i))
            .map(|s| (s.song.path.clone(), s.song.duration))
            .collect()
    };
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let name: String = app.ui().global::<Strings>().get_list_spoken().into();
    app.play_songs(songs, index, &name);
}

pub fn set_view(app: &mut App, view: i32) {
    let st = &app.music_page;
    st.view.set(view.clamp(0, 3));
    app.ui().global::<MusicState>().set_view(st.view.get());
}

pub fn set_sort(app: &mut App, sort: i32) {
    let sort = SongSort::from_code(sort);
    app.music_page.sort.set(sort);
    app.ui().global::<MusicState>().set_sort(sort.code());
    sync(app);
}

pub fn set_filter(app: &mut App, filter: &str) {
    if *app.music_page.filter.borrow() == filter {
        return;
    }
    app.music_page.filter.replace(filter.to_owned());
    app.ui().global::<MusicState>().set_filter(filter.into());
    sync(app);
}

/// `$ms.$reg(|args| body)` with the app borrowed for the body (as `window`'s `on!`).
macro_rules! on {
    ($app:expr, $ms:ident . $reg:ident, |$a:ident $(, $arg:pat_param)*| $body:expr) => {{
        let app = $app.clone();
        $ms.$reg(move |$($arg),*| {
            let Ok(mut guard) = app.try_borrow_mut() else {
                return;
            };
            let $a = &mut *guard;
            $body
        })
    }};
}

/// Connects the page's callbacks.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let ms = ui.global::<MusicState>();
    on!(app, ms.on_set_view, |a, v| set_view(a, v));
    on!(app, ms.on_set_sort, |a, s| set_sort(a, s));
    on!(app, ms.on_set_filter, |a, f| set_filter(a, f.as_str()));
    on!(app, ms.on_play, |a, l, i| play(a, l, i));
    on!(app, ms.on_play_detail, |a, s| play_detail(a, s));
    on!(app, ms.on_play_album, |a, l, i| play_album(a, l, i));
    on!(app, ms.on_open_album, |a, l, i| open_album(a, l, i));
    on!(app, ms.on_open_artist, |a, i| open_artist(a, i));
    on!(app, ms.on_play_spoken, |a, i| play_spoken(a, i));
    // From the grids' change handlers, which can run while the app is busy filling the window:
    // the range is kept, and the next sync reads it.
    let seen = app.borrow().music_page.seen.clone();
    let weak = ui.as_weak();
    ms.on_albums_seen(move |list, first, end| {
        let mut s = seen.get();
        let Some(slot) = usize::try_from(list).ok().and_then(|l| s.get_mut(l)) else {
            return;
        };
        let range = (first.max(0) as usize, end.max(0) as usize);
        if *slot != range {
            *slot = range;
            seen.set(s);
            crate::app::notify::tick(&weak);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shuffle_keeps_every_song_once() {
        let mut list: Vec<u32> = (0..50).collect();
        shuffled(&mut list, 7);
        assert_ne!(list, (0..50).collect::<Vec<_>>());
        let mut sorted = list.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..50).collect::<Vec<_>>());
        let mut again: Vec<u32> = (0..50).collect();
        shuffled(&mut again, 7);
        assert_eq!(list, again, "the same seed, the same order");
        let mut one = vec![1];
        shuffled(&mut one, 3);
        assert_eq!(one, [1]);
    }

    fn catalog() -> Arc<Catalog> {
        let song = |n: u64, title: &str, album: &str| {
            let mut meta = vuna_library::AudioMeta::new(MediaId::v1(n, n as u128));
            meta.title = Some(title.into());
            meta.artist = Some("Band".into());
            meta.album = Some(album.into());
            vuna_library::AudioEntry {
                path: PathBuf::from(format!("/m/{n}.mp3")),
                size: 1,
                mtime_ns: 0,
                meta,
            }
        };
        Arc::new(Catalog::build(
            &[song(1, "One", "Blue"), song(2, "Two", "Red")],
            &[],
        ))
    }

    fn album(title: &str) -> Query {
        Query {
            detail: Detail::Album {
                artist: "Band".into(),
                title: title.into(),
            },
            ..Query::default()
        }
    }

    #[test]
    fn an_album_that_is_gone_has_no_head_and_no_songs() {
        let here = arrange(catalog(), album("Blue"));
        assert!(!album_missing(&here));
        assert_eq!(
            here.head_album.as_ref().map(|h| h.title.as_str()),
            Some("Blue")
        );
        assert_eq!(here.detail_songs.len(), 1);
        // Renamed by a rescan: the page says so, and Play has nothing to play.
        let gone = arrange(catalog(), album("Green"));
        assert!(album_missing(&gone));
        assert!(gone.detail_songs.is_empty());
        assert!(!album_missing(&arrange(catalog(), Query::default())));
    }

    #[test]
    fn lists_for_a_page_left_before_they_came_are_dropped() {
        let applied = Cell::new(0);
        let mut sh = Shared {
            result: Some(arrange(catalog(), album("Blue"))),
            stamp: 1,
            ..Shared::default()
        };
        // The album was left with Back while it was being arranged.
        let songs = Query::default();
        assert!(take_result(&mut sh, &applied, Some(&songs)).is_none());
        assert_eq!(applied.get(), 1);
        // The lists of the songs follow, and are shown.
        sh.result = Some(arrange(catalog(), songs.clone()));
        sh.stamp = 2;
        let shown = take_result(&mut sh, &applied, Some(&songs)).expect("the newest lists");
        assert_eq!(shown.query, songs);
        assert!(take_result(&mut sh, &applied, Some(&songs)).is_none());
    }

    #[test]
    fn a_cover_read_twice_is_kept_once() {
        let key = |n: usize| CoverKey {
            artist: "Band".into(),
            title: format!("Album {n}"),
            head: false,
        };
        let pixels = || Some(SharedPixelBuffer::<Rgba8Pixel>::new(1, 1));
        let mut cv = Covers::default();
        cv.store(key(0), pixels());
        cv.store(key(1), None);
        cv.store(key(0), pixels());
        assert_eq!(cv.order, [key(1), key(0)]);
        assert_eq!(cv.done.len(), 2);
        // Letting the oldest go past the limit never takes the cover read again with it.
        for n in 2..=COVERS_KEPT {
            cv.store(key(n), None);
        }
        assert_eq!(cv.order.len(), COVERS_KEPT);
        assert!(!cv.done.contains_key(&key(1)));
        assert!(matches!(cv.done.get(&key(0)), Some(Some(_))));
        assert_eq!(cv.done.len(), cv.order.len());
        assert_eq!(cv.stamp, COVERS_KEPT as u64 + 2);
    }

    #[test]
    fn a_page_of_the_music_page_says_which_detail_it_shows() {
        assert_eq!(Detail::of(&Page::Music), Detail::None);
        assert_eq!(
            Detail::of(&Page::MusicAlbum {
                artist: "A".into(),
                title: "T".into()
            }),
            Detail::Album {
                artist: "A".into(),
                title: "T".into()
            }
        );
        assert_eq!(
            Detail::of(&Page::MusicArtist(String::new())),
            Detail::Artist(String::new())
        );
        assert!(Page::MusicArtist("x".into()).is_music());
        assert!(!Page::Library.is_music());
    }
}
