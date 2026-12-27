//! Data for the Home side of the app (sidebar pages): recent videos, recent folders, the full
//! history and a folder's videos. Built on worker threads; thumbnails are filled in afterwards.

use crate::folder::media_tree;
use crate::folder::{MediaKinds, canonical, file_name, now_secs, stem_title, videos_in};
use crate::photo::scan::PhotoFile;
use crate::photo::{EntryKind, PhotoFacts};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vuna_core::{BrowseKind, MediaId};
use vuna_library::{Library, SearchFilter};

/// Cards read for Home's "recently watched": the page shows up to two whole rows of them, so
/// enough for the widest window.
pub const RECENT_CARDS: usize = 24;
/// Recent folders on Home, and videos shown per folder before "more".
pub const HOME_FOLDERS: usize = 4;
pub const FOLDER_PREVIEW: usize = 5;
/// Folders in Home's "next episodes" row (D-044).
pub const NEXT_UP_CARDS: usize = 8;
/// A video counts as watched to the end from this fraction of its length.
const FINISHED_FRACTION: f64 = 0.9;
/// Only folders where something was finished within this many days get a next episode.
const NEXT_UP_DAYS: i64 = 30;
/// History page size.
pub const HISTORY_PAGE: usize = 60;
/// The most cards each section of the Favorites page holds. The page shows a row or two of each
/// (as many as the width gives) and "See all" opens the rest; this is more than the widest
/// window has room for.
pub const OVERVIEW_CARDS: usize = 24;

/// Favorites shown at once.
pub const LIST_PAGE: usize = 500;
/// Favorites in the Library page's strip (it shows one row of them).
pub const LIBRARY_STRIP: usize = 12;
/// How long a folder page may spend finding out which subfolders hold media (D-081). A
/// folder still unknown after it is shown.
const PAGE_SCAN_TIME: Duration = Duration::from_millis(1500);
/// Columns of a subfolder tile's name; the window wraps and elides what does not fit, so only an absurd chain is cut here.
const TILE_LABEL_WIDTH: usize = 400;
/// The subfolder tiles of a folder page on a removable volume whose contents are read.
pub const DEVICE_TILE_LIMIT: usize = 60;
/// How many tiles of the Library's photo folders look for a cover.
const COVER_LIMIT: usize = 60;

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Home,
    History,
    Folder(PathBuf),
    Favorites,
    /// The favorite videos and photos in full, opened from the Favorites page's "See all".
    FavoriteVideos,
    /// The videos that have favorite scenes in full, opened from the same page.
    FavoriteScenes,
    Playlist(i64),
    /// Playlists (managed here), the queue, favorites and history at a glance.
    Library,
    /// Groups of identical files and what can be freed by trashing the extra copies (D-069).
    /// Its data is not in `HomeData`: it comes from the scan (`dupes`).
    Duplicates,
    /// Every mix list suggestion, opened from Home's "See all" (D-190). The suggestions are in
    /// `HomeData::mixes`.
    Mixes,
    /// The videos with an edit in progress, opened from the sidebar's "Video editing". Its rows
    /// come from the edit store (`edit_host`), not from `HomeData`.
    VideoEdits,
    /// All the videos of one mix list suggestion (its word, lower case), opened from its card.
    /// The members come from the suggestion itself, as the card counts them.
    MixDetail(String),
    /// Search results for what's typed in the title bar's search box (`/`), narrowed and
    /// ordered by the filter (D-059). Both belong to the page, so back and forward and tab
    /// switches keep them.
    Search(String, SearchFilter),
    /// The music and spoken audio of the sidebar folders, by song, album and artist (D-083).
    /// Its rows come from the library's music scan (`music::page`), not from `HomeData`.
    Music,
    /// One album of the Music page: its album artist ("" for none) and title.
    MusicAlbum {
        artist: String,
        title: String,
    },
    /// One artist of the Music page: its albums and songs ("" for the songs that name nobody).
    MusicArtist(String),
    /// The files with one tag (its shown name, without `#`): its counts per kind, the tags it
    /// shares files with, and the files, most recently tagged first.
    Tag(String),
    /// Every tag, with its files of each kind (the sidebar's "Tags"): each opens its tag page,
    /// and can be renamed or deleted there. Its rows are `HomeData::tag_list`.
    Tags,
}

impl Page {
    /// The kind of page, as `get_status` reports it.
    pub fn browse_kind(&self) -> BrowseKind {
        match self {
            Page::Home => BrowseKind::Home,
            Page::History => BrowseKind::History,
            Page::Folder(_) => BrowseKind::Folder,
            Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes => BrowseKind::Favorites,
            Page::Playlist(_) => BrowseKind::Playlist,
            Page::Library => BrowseKind::Library,
            Page::Duplicates => BrowseKind::Duplicates,
            Page::Mixes | Page::MixDetail(_) => BrowseKind::Mixes,
            Page::VideoEdits => BrowseKind::VideoEdits,
            Page::Search(..) => BrowseKind::Search,
            Page::Music | Page::MusicAlbum { .. } | Page::MusicArtist(_) => BrowseKind::Music,
            Page::Tag(_) => BrowseKind::Tag,
            Page::Tags => BrowseKind::Tags,
        }
    }

    /// The Music page, or one album or artist of it.
    pub fn is_music(&self) -> bool {
        matches!(
            self,
            Page::Music | Page::MusicAlbum { .. } | Page::MusicArtist(_)
        )
    }

    /// The number the tab strip and the tab card draw the page's icon by (see
    /// `browse::kind_code`; 0 is a video tab).
    pub fn kind(&self) -> i32 {
        crate::browse::kind_code(Some(self.browse_kind()))
    }

    /// The page the sidebar entry `nav` opens (the `home-nav` callback and the "open in new
    /// tab" menu of the sidebar share the numbers; the odd ones are the entries' outlined
    /// icons). Anything else is Home.
    pub fn from_nav(nav: i32) -> Page {
        match nav {
            1 => Page::History,
            3 => Page::Favorites,
            // The photos entry opens the Library page too, in the photos scope (see
            // `kinds_of_nav`).
            5 | 9 => Page::Library,
            7 => Page::Duplicates,
            10 => Page::Mixes,
            11 => Page::FavoriteVideos,
            12 => Page::FavoriteScenes,
            13 => Page::VideoEdits,
            14 => Page::Music,
            15 => Page::Tags,
            _ => Page::Home,
        }
    }

    /// The kinds of media the page that sidebar entry `nav` opens starts with: the photos
    /// entry (9) shows photos, every other one the videos (D-111).
    pub fn kinds_of_nav(nav: i32) -> MediaKinds {
        match nav {
            9 => MediaKinds::IMAGE,
            // The favorites hold both kinds (D-157).
            3 | 11 => MediaKinds::ALL_VISUAL,
            _ => MediaKinds::VIDEO,
        }
    }

    /// Whether the page lists favorites: the overview and the two pages it opens.
    pub fn lists_favorites(&self) -> bool {
        matches!(
            self,
            Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes
        )
    }
}

/// How a folder page orders its videos (subfolders are always by name). Remembered per folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderSort {
    /// Natural order, "ep2" before "ep10".
    #[default]
    Name,
    /// Last modified, newest first.
    Newest,
    /// Largest first.
    Size,
    /// Longest first; videos whose length vuna doesn't know yet go last.
    Length,
    /// Last modified, oldest first. Only the player's side panel offers it (D-060); the folder
    /// page has no chip for it.
    Oldest,
    /// A random order made when the user picks it and kept for the session (D-094).
    Shuffle,
    /// Date taken, newest first (D-112). Photos go by the date in the file, and by the
    /// modification time without one; videos go by the modification time. The chip exists only
    /// where photos are shown.
    Taken,
    /// The four below are the other directions of Name, Size, Length and Taken. Each
    /// criterion is one entry of the order menu with a direction; the saved value stays one
    /// name, so the seven names above keep their meaning (an old value is read as it was).
    /// Natural order reversed, "ep10" before "ep2".
    NameDesc,
    /// Smallest first.
    SizeAsc,
    /// Shortest first; videos whose length vuna doesn't know yet still go last.
    LengthAsc,
    /// Date taken, oldest first.
    TakenOldest,
}

/// What an order sorts by, apart from which way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    /// The modification time.
    Date,
    Size,
    Length,
    /// The date taken.
    Taken,
    Shuffle,
}

/// Which way an order runs. Ascending is the way the words read, A to Z, smallest, shortest,
/// oldest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortDir {
    Ascending,
    Descending,
}

impl SortKey {
    /// The way a criterion runs when it is first picked: names A to Z, everything else the
    /// biggest, longest or newest first.
    pub fn first_direction(self) -> SortDir {
        match self {
            SortKey::Name | SortKey::Shuffle => SortDir::Ascending,
            _ => SortDir::Descending,
        }
    }
}

impl FolderSort {
    /// In the order of the chips on the folder page.
    pub const ALL: [FolderSort; 11] = [
        FolderSort::Name,
        FolderSort::Newest,
        FolderSort::Size,
        FolderSort::Length,
        FolderSort::Oldest,
        FolderSort::Shuffle,
        FolderSort::Taken,
        FolderSort::NameDesc,
        FolderSort::SizeAsc,
        FolderSort::LengthAsc,
        FolderSort::TakenOldest,
    ];

    /// The criterion and the direction this order is made of. Shuffle has no direction that
    /// means anything; it counts as ascending.
    pub fn parts(self) -> (SortKey, SortDir) {
        use SortDir::{Ascending as Up, Descending as Down};
        match self {
            FolderSort::Name => (SortKey::Name, Up),
            FolderSort::NameDesc => (SortKey::Name, Down),
            FolderSort::Newest => (SortKey::Date, Down),
            FolderSort::Oldest => (SortKey::Date, Up),
            FolderSort::Size => (SortKey::Size, Down),
            FolderSort::SizeAsc => (SortKey::Size, Up),
            FolderSort::Length => (SortKey::Length, Down),
            FolderSort::LengthAsc => (SortKey::Length, Up),
            FolderSort::Taken => (SortKey::Taken, Down),
            FolderSort::TakenOldest => (SortKey::Taken, Up),
            FolderSort::Shuffle => (SortKey::Shuffle, Up),
        }
    }

    /// The order of `key` running `dir`.
    pub fn from_parts(key: SortKey, dir: SortDir) -> FolderSort {
        use SortDir::{Ascending as Up, Descending as Down};
        match (key, dir) {
            (SortKey::Name, Up) => FolderSort::Name,
            (SortKey::Name, Down) => FolderSort::NameDesc,
            (SortKey::Date, Down) => FolderSort::Newest,
            (SortKey::Date, Up) => FolderSort::Oldest,
            (SortKey::Size, Down) => FolderSort::Size,
            (SortKey::Size, Up) => FolderSort::SizeAsc,
            (SortKey::Length, Down) => FolderSort::Length,
            (SortKey::Length, Up) => FolderSort::LengthAsc,
            (SortKey::Taken, Down) => FolderSort::Taken,
            (SortKey::Taken, Up) => FolderSort::TakenOldest,
            (SortKey::Shuffle, _) => FolderSort::Shuffle,
        }
    }

    pub fn key(self) -> SortKey {
        self.parts().0
    }

    /// The same criterion the other way round (Shuffle stays).
    pub fn flipped(self) -> FolderSort {
        let (key, dir) = self.parts();
        let dir = match dir {
            SortDir::Ascending => SortDir::Descending,
            SortDir::Descending => SortDir::Ascending,
        };
        FolderSort::from_parts(key, dir)
    }

    /// The order a click on the menu row of `picked`'s criterion asks for, when `current` is the
    /// order in effect: the row of the criterion in effect turns it round, any other row starts
    /// its criterion the way it is first read (A to Z, newest, largest, longest).
    pub fn after_click(current: FolderSort, picked: FolderSort) -> FolderSort {
        let key = picked.key();
        if key != current.key() {
            FolderSort::from_parts(key, key.first_direction())
        } else if picked == current {
            current.flipped()
        } else {
            picked
        }
    }

    /// [`after_click`](Self::after_click) for a page where Shuffle may be on: the menu then marks
    /// no row, and a row of the criterion Shuffle replaced brings that order back as it was
    /// (it is not turned round, as a click on the row in effect would).
    pub fn after_menu(base: FolderSort, shuffled: bool, picked: FolderSort) -> FolderSort {
        if shuffled && picked.key() == base.key() {
            base
        } else {
            FolderSort::after_click(base, picked)
        }
    }

    /// The sort a page of `kinds` really uses. Date taken means the modification date for
    /// videos, so where there are no photos it is that order (same direction), and a page of
    /// photos has no lengths to order by, so there it is the date (a length that runs short
    /// first is oldest first; the options are not offered there).
    pub fn within(self, kinds: crate::folder::MediaKinds) -> FolderSort {
        match self {
            FolderSort::Taken if !kinds.has_images() => FolderSort::Newest,
            FolderSort::TakenOldest if !kinds.has_images() => FolderSort::Oldest,
            FolderSort::Length if !kinds.has_videos() => FolderSort::Newest,
            FolderSort::LengthAsc if !kinds.has_videos() => FolderSort::Oldest,
            other => other,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VideoEntry {
    pub path: PathBuf,
    /// Known for videos vuna has opened; computed lazily for others (for thumbnails).
    pub media: Option<MediaId>,
    pub title: String,
    pub folder: String,
    pub duration: Option<f64>,
    /// Watched fraction 0..1.
    pub progress: f32,
    pub resume: Option<f64>,
    pub thumb_time: Option<f64>,
    pub thumbnail: Option<PathBuf>,
    /// Marked "not interested" (D-034): shown dimmed where it is still listed.
    pub not_interested: bool,
    /// How many places hold this exact file (D-069): 0 when the scan knows of no duplicate,
    /// else the number of copies. A card says "in 2 places" from 2 on.
    pub copies: usize,
    /// When the file was last changed (unix seconds). Only a folder's own listing fills it.
    pub modified: Option<i64>,
    /// The shape of the video's picture (width over height) once its thumbnail is known; the
    /// folder page lays the card out as 16:9 until then.
    pub aspect: Option<f32>,
    /// A photo (D-112): it has no length, progress or fingerprint, is never played and gets
    /// its picture from the photo thumbnails, not from `thumbnail`.
    pub kind: EntryKind,
    /// What is known of a photo; empty for a video.
    pub photo: PhotoFacts,
    /// Where the video's favorite scenes are (seconds, sorted); only the favorites lists fill it.
    pub scenes: Vec<f64>,
    /// An audio file that is spoken audio (a podcast, an audiobook): its card's icon says so.
    pub spoken: bool,
    /// An audio file's cover, of which `thumbnail` is the small picture once made (see
    /// `music::cards`).
    pub cover: Option<PathBuf>,
    /// The file's size and modification time as the listing saw them, for the list view (`None`:
    /// not looked at).
    pub disk: Option<DiskFacts>,
}

/// See [`VideoEntry::disk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskFacts {
    pub size: u64,
    pub mtime_ns: i64,
}

impl DiskFacts {
    pub fn of(meta: &std::fs::Metadata) -> Self {
        DiskFacts {
            size: meta.len(),
            mtime_ns: vuna_library::mtime_ns(meta),
        }
    }

    pub fn modified(&self) -> std::time::SystemTime {
        PhotoFacts::listed(self.size, self.mtime_ns).mtime()
    }
}

/// What a finished video card knows that a fresh listing of its folder does not (see
/// [`HomeData::finished_videos`]).
#[derive(Clone, Debug)]
pub struct Finished {
    media: Option<MediaId>,
    thumb_time: Option<f64>,
    thumbnail: PathBuf,
    aspect: Option<f32>,
    duration: Option<f64>,
    progress: f32,
    resume: Option<f64>,
}

impl Finished {
    /// The picture was made after the file was last written, so it still shows this file.
    fn current_for(&self, file: &Path) -> bool {
        let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        match (modified(file), modified(&self.thumbnail)) {
            (Some(file), Some(thumb)) => file <= thumb,
            _ => false,
        }
    }
}

impl VideoEntry {
    /// Just the path; [`complete_entry`] fills in the rest.
    pub fn bare(path: &Path) -> Self {
        VideoEntry {
            path: path.to_path_buf(),
            ..Self::default()
        }
    }
}

/// The videos marked "not interested" (D-034), read once per load: by fingerprint, and by
/// every path vuna knows them at (a folder listing has no fingerprints).
#[derive(Default)]
pub struct NotInterested {
    media: HashSet<MediaId>,
    paths: HashSet<PathBuf>,
}

impl NotInterested {
    pub fn load(lib: &Library) -> Self {
        NotInterested {
            media: lib
                .not_interested()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            paths: lib
                .not_interested_paths()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }
    }

    pub fn has_media(&self, media: &MediaId) -> bool {
        self.media.contains(media)
    }

    /// `path` is a known path of a marked video. The library records canonical paths (real
    /// case, no symlinked folder in between), so the file is looked up in its folder's
    /// canonical form too. Nothing is read from the file.
    pub fn has_path(&self, path: &Path) -> bool {
        match path.parent() {
            Some(dir) => self.in_folder(dir, &[path.to_path_buf()])[0],
            None => self.paths.contains(path),
        }
    }

    /// Which of `files` (all in `dir`) are marked, with one canonicalization of the folder.
    pub fn in_folder(&self, dir: &Path, files: &[PathBuf]) -> Vec<bool> {
        if self.paths.is_empty() {
            return vec![false; files.len()];
        }
        let real = canonical(dir);
        files
            .iter()
            .map(|p| {
                self.paths.contains(p)
                    || p.file_name()
                        .is_some_and(|name| self.paths.contains(&real.join(name)))
            })
            .collect()
    }

    pub fn has_entry(&self, e: &VideoEntry) -> bool {
        e.media.as_ref().is_some_and(|m| self.has_media(m)) || self.has_path(&e.path)
    }
}

#[derive(Clone, Debug)]
pub struct FolderSection {
    pub path: PathBuf,
    pub name: String,
    pub videos: Vec<VideoEntry>,
    pub total: usize,
}

/// A subfolder on a folder page: counts and the first video (its thumbnail is the cover).
#[derive(Clone, Debug)]
pub struct SubfolderEntry {
    pub path: PathBuf,
    pub name: String,
    pub videos: usize,
    pub folders: usize,
    /// Photos directly in the folder, counted only while the page shows photos.
    pub photos: usize,
    /// Audio files in the whole subtree, counted only while the page lists them and once the
    /// whole subtree was seen (0 otherwise).
    pub songs: usize,
    pub cover: Option<VideoEntry>,
    /// Videos and photos in the whole subtree, when the census finished within its bounds (so
    /// a folder whose files are all deeper still says what it holds). `None` while unknown.
    pub below: Option<(usize, usize)>,
    /// How many bytes and seconds the videos of the whole subtree add up to. `None` until a
    /// worker has walked it (see `folder::totals`).
    pub totals: Option<media_tree::Totals>,
    /// When the folder itself last changed, for the date orders (`None`: not looked at).
    pub modified: Option<std::time::SystemTime>,
    /// The tile's place in name order, as the folder listing gave the tiles: every order starts
    /// from it (ties keep it), and A to Z / Z to A are it either way.
    pub rank: usize,
    /// Whether `videos` and `cover` were read. A folder page on a removable volume reads only
    /// the first [`DEVICE_TILE_LIMIT`] subfolders, so a slow drive with hundreds of folders
    /// stays quick (D-085); the others are listed by name.
    pub counted: bool,
}

impl SubfolderEntry {
    /// The tile of a folder known by name only.
    pub fn unread(chain: media_tree::Chain) -> Self {
        SubfolderEntry {
            name: chain.label(TILE_LABEL_WIDTH),
            videos: 0,
            photos: 0,
            songs: 0,
            folders: chain.folders,
            cover: None,
            below: None,
            totals: None,
            modified: None,
            rank: 0,
            path: chain.deepest,
            counted: false,
        }
    }

    /// The tile with what the folder holds, for a page that shows tiles of `kinds`. Blocking.
    pub fn read(
        chain: media_tree::Chain,
        hidden: &NotInterested,
        kinds: MediaKinds,
        deadline: Instant,
    ) -> Self {
        let (videos, photos, first_photo) = crate::photo::scan::tile_files(&chain.deepest);
        // The cover is a video the user still wants to see, if there is one.
        let marked = hidden.in_folder(&chain.deepest, &videos);
        let cover = videos
            .iter()
            .zip(&marked)
            .find(|(_, m)| !**m)
            .map(|(p, _)| p)
            .or(videos.first());
        // A folder that holds only pictures is covered by its first one.
        let cover = cover.map(|p| file_entry(p)).or_else(|| {
            first_photo
                .filter(|_| kinds.has_images())
                .and_then(crate::photo::scan::photo_file)
                .map(photo_cover)
        });
        let census = media_tree::shared().census_below(&chain.deepest, deadline);
        SubfolderEntry {
            videos: videos.len(),
            photos: if kinds.has_images() { photos } else { 0 },
            // Counted only where the page lists songs, and only once the whole subtree was seen.
            songs: if kinds.has_audio() && census.complete {
                census.audio
            } else {
                0
            },
            cover,
            below: census.complete.then_some((census.videos, census.photos)),
            totals: media_tree::shared().cached_totals(&chain.deepest),
            modified: folder_modified(&chain.deepest),
            counted: true,
            ..SubfolderEntry::unread(chain)
        }
    }
}

/// How many files the first page of a huge folder holds (see [`HomeData::load_head`]): more than
/// a screen takes at the smallest thumbnails.
pub const HEAD_ITEMS: usize = 400;
/// A folder with at least this many photos and videos is shown by its head first.
pub const HEAD_FROM: usize = 2500;

/// What a folder page that includes its subfolders says about the reading of the tree (D-132).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlatState {
    /// The walk is still going: more files may come.
    pub reading: bool,
    /// Files found so far, whatever kinds the chip shows.
    pub found: usize,
    /// A limit stopped the walk with something left unread.
    pub capped: bool,
    /// The most files the walk lists (what a capped listing was cut to).
    pub limit: usize,
    /// Whether the tree has folders below the root: `Some(true)` as soon as a file below was
    /// found, `Some(false)` when the walk ended having read only the root, `None` while unknown.
    pub subfolders: Option<bool>,
}

/// Whether the folder page's "include subfolders" toggle is shown. `subfolders` is what the page
/// knows of the folders below (`None` while unknown); `flat` is the page listing the whole tree.
/// An unknown answer hides the toggle, except in the flat listing, where it stays so the user can
/// turn it off. A flat page whose tree has no subfolders hides it, the saved choice kept.
pub fn include_toggle_visible(subfolders: Option<bool>, flat: bool) -> bool {
    subfolders.unwrap_or(flat)
}

/// How many of a playlist's videos its Library tile shows (cover plus two sheets behind it).
pub const PLAYLIST_PREVIEW: usize = 3;

#[derive(Default, Clone, Debug)]
pub struct HomeData {
    /// The page this was loaded for (the page's own lists belong to it).
    pub page: Page,
    pub recent: Vec<VideoEntry>,
    /// Home: for each folder where an episode was watched to the end lately, the next one
    /// (D-044), newest activity first.
    pub next_up: Vec<VideoEntry>,
    /// Home: mix list suggestions (see `crate::mixes`), best first.
    pub mixes: Vec<crate::mixes::MixSuggestion>,
    /// The suggestions were worked out for this page (an empty list is then an answer).
    pub mixes_ready: bool,
    pub folders: Vec<FolderSection>,
    /// Folders the user added with "Open folder" (sidebar).
    pub saved: Vec<(PathBuf, String)>,
    /// The user's playlists (sidebar, Library), in the user's order.
    pub playlists: Vec<vuna_library::Playlist>,
    /// Library page: each playlist's first [`PLAYLIST_PREVIEW`] videos (the cover and the two
    /// sheets behind it), parallel to `playlists`.
    pub playlist_covers: Vec<Vec<VideoEntry>>,
    /// Library page: how many favorites there are (`page_videos` holds only the newest).
    pub favorites_total: usize,
    /// Every path a favorite is known at: the stars of the cards (D-157).
    pub favorites: std::sync::Arc<crate::favorites::FavoritePaths>,
    /// The Favorites page: the kinds the favorites hold, which decides the chips it offers.
    pub favorite_kinds: MediaKinds,
    /// The tag page's head: its counts per kind and the tags it shares files with.
    pub tag: Option<crate::favorites::TagHead>,
    /// The Tags page: every tag, most used first (the page sorts and filters them itself).
    pub tag_list: Vec<vuna_library::TagOverview>,
    /// The Favorites page: how many of `page_videos` are favorites as a whole; the rest are the
    /// videos with favorite scenes (see `favorites::list_sections`). Only the first few of each
    /// are held (see [`OVERVIEW_CARDS`]).
    pub favorites_whole: Option<usize>,
    /// The Favorites page: how many favorites as a whole, and how many videos with favorite
    /// scenes, there are in all (the page holds only the first of each).
    pub favorites_counts: (usize, usize),
    /// OS folders offered for the sidebar (Downloads, Desktop, Videos) that aren't saved yet:
    /// names only, nothing in them is read until the user picks one. Shown on an empty Home
    /// and in the sidebar's "add a folder" menu.
    pub suggested: Vec<(PathBuf, String)>,
    /// The videos of the page being shown (History, a folder, Favorites, a playlist; the
    /// newest favorites on the Library page).
    pub page_videos: Vec<VideoEntry>,
    /// A folder page's subfolders (unreadable ones left out).
    pub page_folders: Vec<SubfolderEntry>,
    /// Search page: what the results say about the whole match (D-059).
    pub search: crate::search::SearchSummary,
    /// A folder page's photos that the library has no valid record of yet: the scan's work.
    pub photo_todo: Vec<PhotoFile>,
    /// The folder as the library spells it, where the scan files its records.
    pub photo_dir: PathBuf,
    /// A folder page that does not show photos: how many there are in the folder (for the hint
    /// that says so). 0 when photos are not handled or there are none.
    pub photo_hint: usize,
    /// A folder page whose kind chip leaves out subfolder tiles that hold only the other kind:
    /// how many, and which kind they hold (the one the chip does not show).
    pub hidden_tiles: usize,
    pub hidden_tiles_kind: MediaKinds,
    /// A folder page: the kinds the folder holds directly, by name (none for other pages). The
    /// chips offer a kind only if it is here. It counts what lies below the folder too, as far
    /// as the bounded census got (`present_complete`).
    pub present: MediaKinds,
    /// The census behind `present` saw the whole subtree, so a kind not in it is absent.
    pub present_complete: bool,
    /// A folder page that lists the folders below it too: how far the reading is. `None` for
    /// every other page.
    pub flat: Option<FlatState>,
    /// A folder page whose subfolders are still being looked into: some tiles are only names yet
    /// (see [`HomeData::load_quick`] and `folder::tiles`).
    pub looking: bool,
    /// The user stopped the reading of this page: it holds what was found until then, and is
    /// not read again on its own.
    pub stopped: bool,
    /// A folder page that holds only the head of a huge folder, the rest still being read: how
    /// many files the folder has in all. `None` for a page that is complete.
    pub partial: Option<usize>,
    /// The kinds chip the page was read for (what was asked, not what the folder shows).
    pub chip: MediaKinds,
    /// Bumped on every change, so the UI only rebuilds its lists when something changed.
    pub version: u64,
    /// The cards of the page's list that changed in place since the window last rebuilt it, when
    /// nothing else did (see [`Patch`]).
    pub patch: Patch,
}

/// A change of a few cards of a large folder page that moves nothing (a picture or a length
/// came in): the window may update just those rows instead of building every card again. It
/// holds while `expected` is the page's version, that is while no other change came after the
/// last of these; and it applies to a window that shows version `base`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub base: u64,
    pub expected: u64,
    pub rows: Vec<usize>,
    /// Some of the cards are laid out differently now (a photo's size became known): the rows
    /// of the page are laid out again, which is far cheaper than building every card again.
    pub relayout: bool,
    /// The subfolder tiles changed in place (their totals came in).
    pub tiles: bool,
}

/// Where [`HomeData::replace_entry`] and [`HomeData::set_length`] changed something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replaced {
    /// The row of the page's list that changed.
    pub row: Option<usize>,
    /// The card of that row would be laid out differently now.
    pub layout_changed: bool,
    /// A list other than the page's holds the file too (Home's cards, a tile's cover).
    pub elsewhere: bool,
}

impl HomeData {
    /// Puts the page's videos in the random order kept under `key` (see `shuffle::arrange`), the
    /// ones marked "not interested" after the others as in the list that is not shuffled.
    pub fn shuffle_list(&mut self, key: &Path) {
        let paths: Vec<PathBuf> = self.page_videos.iter().map(|e| e.path.clone()).collect();
        let mut cards: Vec<Option<VideoEntry>> = std::mem::take(&mut self.page_videos)
            .into_iter()
            .map(Some)
            .collect();
        let mut shuffled: Vec<VideoEntry> = crate::shuffle::arrange(key, &paths)
            .into_iter()
            .filter_map(|i| cards[i].take())
            .collect();
        shuffled.sort_by_key(|e| e.not_interested);
        self.page_videos = shuffled;
    }

    /// How many of `page_videos` the justified rows lay out: all of them.
    pub fn laid_out(&self) -> usize {
        self.page_videos.len()
    }

    /// Whether the folder page has folders below it, from what it already holds (tiles, or the
    /// flat walk); `None` while that is unknown or for other pages.
    pub fn subfolders(&self) -> Option<bool> {
        match (&self.page, &self.flat) {
            (Page::Folder(_), Some(f)) => f.subfolders,
            (Page::Folder(_), None) => Some(!self.page_folders.is_empty() || self.hidden_tiles > 0),
            _ => None,
        }
    }

    /// Blocking (database + directory listings): call on a worker thread. `sort` orders a
    /// folder page's videos. With `tidy` a folder page leaves out the subfolders without media
    /// of `kinds` and shows single-child chains as one tile (D-081).
    pub fn load(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
    ) -> Self {
        Self::load_with(lib, page, sort, tidy, kinds, false)
    }

    /// [`HomeData::load`]. With `flat` a folder page comes without its files and subfolder
    /// tiles: the files of the whole tree follow while it is read (`App::refresh_history`).
    pub fn load_with(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
        flat: bool,
    ) -> Self {
        Self::load_inner(lib, page, sort, tidy, kinds, flat, false, false)
    }

    /// A folder page from one read of the folder itself: its own files, and its subfolders by
    /// name, none of them looked into. For showing something while [`HomeData::load_with`] is
    /// held up by a slow disk, a cloud folder or a very large tree.
    pub fn load_quick(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
    ) -> Self {
        let mut data = Self::load_inner(
            lib,
            page,
            sort,
            tidy,
            kinds,
            false,
            sort == FolderSort::Name,
            true,
        );
        // The whole load that follows says what is left to scan, and how much there is.
        data.photo_todo = Vec::new();
        data.looking = true;
        data
    }

    /// The sizes and dates the list view shows, for the files the listing gave none for. Reads
    /// the disk: on a worker, never in the window.
    pub fn fill_disk_facts(&mut self, keep_going: &dyn Fn() -> bool) {
        for e in self.page_videos.iter_mut().filter(|e| e.disk.is_none()) {
            if !keep_going() {
                return;
            }
            e.disk = std::fs::metadata(&e.path).ok().map(|m| DiskFacts::of(&m));
        }
    }

    /// [`HomeData::load_with`] for a folder page in name order: a folder with [`HEAD_FROM`] photos
    /// and videos or more comes with only its first [`HEAD_ITEMS`] (`partial` says so), read
    /// from the names alone, so the top of the page is up in a fraction of the time that the
    /// whole listing takes (the files are not stat-ed, the library is asked for a few hundred
    /// rows, nothing is sorted but the head). Any other page comes whole, as `load_with` gives it.
    pub fn load_head(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
    ) -> Self {
        Self::load_inner(
            lib,
            page,
            sort,
            tidy,
            kinds,
            false,
            sort == FolderSort::Name,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_inner(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
        flat: bool,
        head: bool,
        quick: bool,
    ) -> Self {
        let flat = flat && matches!(page, Page::Folder(_));
        let kinds_asked = kinds;
        // Which volumes are removable must be known before any folder is listed (D-084).
        crate::volumes::wait_ready(crate::volumes::READY_WAIT);
        let hidden = NotInterested::load(lib);
        // Home leaves out what the user marked not interested; the Library page's history
        // strip is a record, so it keeps them, dimmed.
        let history_strip = *page == Page::Library;
        // A folder page offers, and shows, only the kinds the folder holds (a stored chip choice
        // never empties a folder of one kind). Its subfolder tiles follow the chip only where
        // the folder holds both.
        let page_deadline = Instant::now() + PAGE_SCAN_TIME;
        let (present, present_complete, kinds, tile_kinds, photo_hint) = match page {
            Page::Folder(dir) => {
                let (videos, photos, audio) = crate::photo::scan::census(dir);
                let direct = MediaKinds::from_census(videos, photos, audio);
                // A folder with every kind of its own needs no look below; any other may hold
                // the rest deeper (a root with an "input" and an "output" folder, or one with
                // the videos here and the albums in folders of their own).
                let (below, complete) = if direct == MediaKinds::EVERYTHING {
                    (direct, true)
                } else if quick {
                    (direct, false)
                } else {
                    media_tree::shared().kinds_below(dir, page_deadline)
                };
                // Songs found deeper earn the Audio chip as photos found deeper earn the Photos
                // one; picking it leaves the folders that hold songs as the page's tiles.
                let present = direct.union(below);
                let shown = kinds.effective(present, complete);
                // Every folder with media is a tile (songs too), unless one of the kinds the
                // folder holds was picked: then only the folders that hold it, and a note
                // counts the others.
                let tiles = kinds.tiles_in(present);
                (
                    present,
                    complete,
                    shown,
                    tiles,
                    if shown.has_images() { 0 } else { photos },
                )
            }
            _ => (MediaKinds::NONE, false, kinds, kinds, 0),
        };
        let sort = sort.within(kinds);
        // Home's cards and its folder sections are not on a folder page: reading them would list
        // every saved folder again for nothing, which is minutes for a folder of a hundred
        // thousand files.
        let on_folder = matches!(page, Page::Folder(_));
        let recent = known_entries(
            lib,
            if on_folder {
                Vec::new()
            } else {
                lib.history(RECENT_CARDS * 2 + hidden.media.len(), 0)
                    .unwrap_or_default()
            },
        )
        .into_iter()
        .map(|mut e| {
            e.not_interested = hidden.has_entry(&e);
            e
        })
        .filter(|e| history_strip || !e.not_interested)
        .take(RECENT_CARDS)
        .collect();
        let section = |path: PathBuf| {
            let mut files = videos_in(&path);
            let mut marked = hidden.in_folder(&path, &files).into_iter();
            files.retain(|_| !marked.next().unwrap_or(false));
            FolderSection {
                name: file_name(&path),
                total: files.len(),
                videos: files
                    .iter()
                    .take(FOLDER_PREVIEW)
                    .map(|p| file_entry(p))
                    .collect(),
                path,
            }
        };
        let saved: Vec<(PathBuf, String)> = lib
            .saved_folders()
            .unwrap_or_default()
            .into_iter()
            .map(|f| (f.path.clone(), file_name(&f.path)))
            .collect();
        // Folders watched from recently, then the saved ones (so a folder just added shows
        // up on Home before anything in it was played).
        let mut folders: Vec<FolderSection> = Vec::new();
        let candidates = lib
            .recent_folders(HOME_FOLDERS)
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.path)
            .chain(
                saved
                    .iter()
                    .map(|(p, _)| p.clone())
                    .filter(|p| !lib.is_folder_hidden(p).unwrap_or(false)),
            );
        // Folders on a removable volume are listed only when the user saved them: a folder
        // watched from once must not spin up a stick on Home.
        let opted: Vec<PathBuf> = saved.iter().map(|(p, _)| p.clone()).collect();
        for path in candidates.filter(|_| !on_folder) {
            if folders.len() >= HOME_FOLDERS {
                break;
            }
            if folders.iter().any(|f| f.path == path)
                || !crate::volumes::auto_scan_allowed(&path, &opted)
                || !path.is_dir()
            {
                continue;
            }
            let s = section(path);
            if s.total > 0 {
                folders.push(s);
            }
        }
        let next_up = if *page == Page::Home {
            next_up(lib, &hidden, &opted)
        } else {
            Vec::new()
        };
        let playlists = lib.playlists().unwrap_or_default();
        let suggested = unsaved(suggested_folders(), &saved);
        let (mut playlist_covers, mut favorites_total) = (Vec::new(), 0);
        if *page == Page::Library {
            playlist_covers = playlists
                .iter()
                .map(|p| {
                    let items = lib.playlist_items(p.id).unwrap_or_default();
                    let first: Vec<_> = items
                        .into_iter()
                        .filter(|k| k.path.is_file())
                        .take(PLAYLIST_PREVIEW)
                        .collect();
                    known_entries(lib, first)
                })
                .collect();
        }
        let hidden_tiles = match page {
            Page::Folder(dir)
                if tidy && !flat && !quick && tile_kinds != MediaKinds::EVERYTHING =>
            {
                media_tree::shared().hidden_by_kinds(dir, tile_kinds, page_deadline)
            }
            _ => 0,
        };
        let mut search = crate::search::SearchSummary::default();
        let (mut photo_todo, mut photo_dir) = (Vec::new(), PathBuf::new());
        let mut partial = None;
        let mut favorite_kinds = MediaKinds::NONE;
        let mut tag = None;
        let mut tag_list = Vec::new();
        let mut favorites_whole = None;
        let mut favorites_counts = (0, 0);
        let page_videos = match page {
            Page::Home => Vec::new(),
            Page::History => {
                let mut videos =
                    known_entries(lib, lib.history(HISTORY_PAGE, 0).unwrap_or_default());
                for e in &mut videos {
                    e.not_interested = hidden.has_entry(e);
                }
                videos
            }
            Page::Folder(_) if flat => Vec::new(),
            Page::Folder(dir) if kinds.has_images() || kinds.has_audio() => {
                let listed = folder_entries(lib, dir, sort, &hidden, kinds, head);
                (photo_todo, photo_dir) = (listed.todo, listed.real);
                partial = listed.partial;
                listed.entries
            }
            Page::Folder(dir) => folder_videos(lib, dir, sort, &hidden),
            Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes => {
                let listed = crate::favorites::list_sections(lib, kinds_asked, LIST_PAGE, &|p| {
                    crate::volumes::auto_scan_allowed(p, &opted)
                });
                favorite_kinds = listed.present;
                let whole = listed.whole.unwrap_or(0).min(listed.entries.len());
                favorites_counts = (whole, listed.entries.len() - whole);
                let mut entries = listed.entries;
                match page {
                    Page::FavoriteVideos => {
                        entries.truncate(whole);
                        entries
                    }
                    Page::FavoriteScenes => entries.split_off(whole),
                    _ => {
                        let scenes = entries.split_off(whole);
                        entries.truncate(OVERVIEW_CARDS);
                        favorites_whole = Some(entries.len());
                        entries.extend(scenes.into_iter().take(OVERVIEW_CARDS));
                        entries
                    }
                }
            }
            Page::Playlist(id) => known_entries(lib, lib.playlist_items(*id).unwrap_or_default()),
            Page::Tag(name) => {
                let listed =
                    crate::favorites::list_tagged(lib, name, kinds_asked, LIST_PAGE, &|p| {
                        crate::volumes::auto_scan_allowed(p, &opted)
                    });
                favorite_kinds = listed.present;
                tag = listed.head;
                let mut entries = listed.entries;
                entries.sort_by(|a, b| crate::folder::name_cmp(&a.path, &b.path));
                crate::folder::sort_items(
                    &mut entries,
                    Path::new("\0vuna-tag"),
                    |e| &e.path,
                    |e| e.duration,
                    |e| e.photo.taken,
                    sort,
                );
                entries
            }
            Page::Tags => {
                tag_list = lib.tag_overview().unwrap_or_default();
                Vec::new()
            }
            Page::Duplicates
            | Page::Mixes
            | Page::MixDetail(_)
            | Page::VideoEdits
            | Page::Music
            | Page::MusicAlbum { .. }
            | Page::MusicArtist(_) => Vec::new(),
            Page::Library => {
                // The strip lists videos and photos together (the photos scope shows folders).
                let listed = crate::favorites::list(lib, MediaKinds::ALL_VISUAL, LIST_PAGE, &|p| {
                    crate::volumes::auto_scan_allowed(p, &opted)
                });
                favorites_total = listed.total;
                listed.entries.into_iter().take(LIBRARY_STRIP).collect()
            }
            Page::Search(query, filter) => {
                let roots: Vec<PathBuf> = saved.iter().map(|(p, _)| p.clone()).collect();
                // Marked ones last, dimmed (still found: the user may be looking for one),
                // unless the filter leaves them out.
                let (videos, summary) = crate::search::results(lib, query, filter, &roots);
                search = summary;
                videos
            }
        };
        let page_folders = match page {
            // The flat listing has no folder tiles: the folders are in the files' captions.
            Page::Folder(_) if flat => Vec::new(),
            Page::Folder(dir) if quick => crate::folder::subfolders_by_name(dir)
                .iter()
                .enumerate()
                .map(|(rank, dir)| SubfolderEntry {
                    rank,
                    ..SubfolderEntry::unread(media_tree::Chain::unread(dir))
                })
                .collect(),
            Page::Folder(dir) => {
                // Judged here, before the page is delivered, so its tiles do not jump around:
                // a folder that holds a video of its own needs no search, and a search is
                // bounded, and the whole page has a time budget too (see `media_tree`). The
                // tiles it did not reach are filled in later (`folder::tiles`).
                let looked = std::sync::atomic::AtomicUsize::new(0);
                let removable = crate::volumes::is_removable_path(dir);
                media_tree::page_entries_with(dir, tidy, tile_kinds, page_deadline, |chain| {
                    let n = looked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if !chain.known
                        || Instant::now() >= page_deadline
                        || (removable && n >= DEVICE_TILE_LIMIT)
                    {
                        return SubfolderEntry::unread(chain);
                    }
                    SubfolderEntry::read(chain, &hidden, tile_kinds, page_deadline)
                })
                .into_iter()
                .enumerate()
                .map(|(rank, tile)| SubfolderEntry { rank, ..tile })
                .collect()
            }
            // The Library page opened from the sidebar's photos entry: the folders that hold
            // photos (D-112).
            Page::Library if kinds == MediaKinds::IMAGE => photo_folder_tiles(lib, &saved, tidy),
            _ => Vec::new(),
        };
        let mut data = HomeData {
            page: page.clone(),
            recent,
            next_up,
            mixes: Vec::new(),
            mixes_ready: false,
            folders,
            saved,
            playlists,
            playlist_covers,
            favorites_total,
            favorites: std::sync::Arc::new(crate::favorites::FavoritePaths::load(lib)),
            favorite_kinds,
            tag,
            tag_list,
            favorites_whole,
            favorites_counts,
            suggested,
            page_videos,
            page_folders,
            search,
            photo_todo,
            photo_dir,
            photo_hint,
            partial,
            looking: false,
            stopped: false,
            chip: kinds_asked,
            hidden_tiles,
            hidden_tiles_kind: tile_kinds,
            present,
            present_complete,
            flat: flat.then(|| FlatState {
                reading: true,
                limit: match page {
                    Page::Folder(dir) => crate::folder::flat::item_limit(dir),
                    _ => 0,
                },
                ..FlatState::default()
            }),
            version: 0,
            patch: Patch::default(),
        };
        data.order_folders(sort);
        crate::dupes::annotate(data.all_entries_mut());
        // A folder page lists the copies inside it once (D-069).
        if let Page::Folder(_) = page
            && !flat
        {
            data.page_videos = crate::dupes::collapse(std::mem::take(&mut data.page_videos));
        }
        data
    }

    /// Gives every list that holds `entry`'s file what `entry` knows. `row` is where the page's
    /// list most likely has it (the search for it is then one comparison, not a walk of a list
    /// of a hundred thousand).
    pub fn replace_entry(&mut self, entry: &VideoEntry, row: Option<usize>) -> Replaced {
        let mut done = Replaced::default();
        let at = self.page_row_of(&entry.path, row);
        if let Some(i) = at {
            let old = &self.page_videos[i];
            done.layout_changed = !crate::folder::background::same_layout(old.aspect, entry.aspect);
            done.row = Some(i);
            let kept = Self::replaced(&mut self.page_videos[i], entry);
            self.page_videos[i] = kept;
        }
        done.elsewhere = self.replace_outside_page(&entry.path, |e| *e = Self::replaced(e, entry));
        done
    }

    /// `entry` as it replaces `old`: what a background job makes of a video (its picture and
    /// length) knows nothing of the favorite scenes the page's listing attached, which stay.
    fn replaced(old: &mut VideoEntry, entry: &VideoEntry) -> VideoEntry {
        let mut new = entry.clone();
        if new.scenes.is_empty() {
            new.scenes = std::mem::take(&mut old.scenes);
        }
        new
    }

    /// Gives every list that holds the file at `path` a picture (and the shape it has), when it
    /// has none or only a stand-in.
    pub fn set_picture(
        &mut self,
        path: &Path,
        png: PathBuf,
        aspect: Option<f32>,
        row: Option<usize>,
    ) -> Replaced {
        let mut done = Replaced::default();
        if let Some(i) = self.page_row_of(path, row) {
            let old = &mut self.page_videos[i];
            done.layout_changed = !crate::folder::background::same_layout(old.aspect, aspect);
            old.thumbnail = Some(png.clone());
            old.aspect = aspect.or(old.aspect);
            done.row = Some(i);
        }
        done.elsewhere = self.replace_outside_page(path, |e| {
            e.thumbnail = Some(png.clone());
            e.aspect = aspect.or(e.aspect);
        });
        done
    }

    /// Gives every list that holds the file at `path` its length.
    pub fn set_length(
        &mut self,
        path: &Path,
        duration: Option<f64>,
        row: Option<usize>,
    ) -> Replaced {
        let mut done = Replaced::default();
        if let Some(i) = self.page_row_of(path, row) {
            self.page_videos[i].duration = duration;
            done.row = Some(i);
        }
        done.elsewhere = self.replace_outside_page(path, |e| e.duration = duration);
        done
    }

    /// Where `path` is in the page's list: at `row` if it is there, else by looking.
    fn page_row_of(&self, path: &Path, row: Option<usize>) -> Option<usize> {
        match row {
            Some(i) if self.page_videos.get(i).is_some_and(|e| e.path == path) => Some(i),
            _ => self.page_videos.iter().position(|e| e.path == path),
        }
    }

    /// Applies `change` to the entries of the lists other than the page's that hold `path`.
    /// Whether there were any.
    fn replace_outside_page(
        &mut self,
        path: &Path,
        mut change: impl FnMut(&mut VideoEntry),
    ) -> bool {
        let mut any = false;
        let lists = self
            .page_folders
            .iter_mut()
            .filter_map(|f| f.cover.as_mut())
            .chain(self.playlist_covers.iter_mut().flatten())
            .chain(self.recent.iter_mut())
            .chain(self.next_up.iter_mut())
            .chain(self.mixes.iter_mut().flat_map(|m| m.samples.iter_mut()))
            .chain(self.folders.iter_mut().flat_map(|f| f.videos.iter_mut()));
        for e in lists.filter(|e| e.path == path) {
            change(e);
            any = true;
        }
        any
    }

    /// The cards at `rows` of the page's list changed in place: the version goes up, and the
    /// window may patch those rows alone (see [`Patch`]).
    pub fn bump_rows(&mut self, rows: Vec<usize>) {
        self.bump_patch(rows, false);
    }

    /// [`HomeData::bump_rows`] for cards that are laid out differently now.
    pub fn bump_rows_relayout(&mut self, rows: Vec<usize>) {
        self.bump_patch(rows, true);
    }

    /// Gives the tile of `path` its totals. True when the tile is on the page and they differ.
    pub fn set_totals(&mut self, path: &Path, totals: media_tree::Totals) -> bool {
        match self.page_folders.iter_mut().find(|f| f.path == path) {
            Some(f) if f.totals != Some(totals) => {
                f.totals = Some(totals);
                true
            }
            _ => false,
        }
    }

    /// The totals of subfolder tiles came in: the window may rewrite just the tiles.
    pub fn bump_tiles(&mut self) {
        self.bump_patch(Vec::new(), false);
        self.patch.tiles = true;
    }

    /// Puts the subfolder tiles in the order of a Size or Length sort, by what their videos add
    /// up to (those not known yet last, ties by name as before); any other order keeps them
    /// by name. The sort is stable.
    pub fn order_folders(&mut self, sort: FolderSort) {
        let (key, dir) = sort.parts();
        let by = |f: &SubfolderEntry| -> Option<f64> {
            match key {
                SortKey::Size => Some(f.totals?.bytes as f64),
                SortKey::Length => Some(f.totals?.seconds),
                // A folder has no date taken: its own date stands in.
                SortKey::Date | SortKey::Taken => Some(
                    f.modified?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_secs_f64(),
                ),
                SortKey::Name | SortKey::Shuffle => None,
            }
        };
        if key == SortKey::Shuffle {
            return;
        }
        // Name order first: every other order starts from it (ties keep it).
        self.page_folders.sort_by_key(|f| f.rank);
        if key == SortKey::Name {
            if dir == SortDir::Descending {
                self.page_folders.reverse();
            }
            return;
        }
        self.page_folders.sort_by(|a, b| match (by(a), by(b)) {
            (Some(x), Some(y)) => match dir {
                SortDir::Descending => y.total_cmp(&x),
                SortDir::Ascending => x.total_cmp(&y),
            },
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
    }

    fn bump_patch(&mut self, rows: Vec<usize>, relayout: bool) {
        if self.patch.expected == self.version && (!self.patch.rows.is_empty() || self.patch.tiles)
        {
            self.patch.rows.extend(rows);
            self.patch.relayout |= relayout;
        } else {
            self.patch = Patch {
                base: self.version,
                expected: self.version,
                rows,
                relayout,
                tiles: false,
            };
        }
        self.version += 1;
        self.patch.expected = self.version;
    }

    /// Gives the photos of the page's list what a scan found in their files. `row_of` says where
    /// a photo is in the list as the window last laid it out; a photo it does not place there
    /// (the list was read again, with new files, and the scan of those finished before the
    /// window took the new list) is looked for by its path. A result counts only for the file it
    /// was read from: the size and time must still be those of the listing. Returns the rows
    /// that changed.
    pub fn apply_scanned(
        &mut self,
        scanned: &[crate::photo::scan::Scanned],
        row_of: impl Fn(&Path) -> Option<usize>,
    ) -> Vec<usize> {
        let mut by_path: Option<HashMap<&Path, usize>> = None;
        let found: Vec<(usize, &crate::photo::scan::Scanned)> = scanned
            .iter()
            .filter_map(|s| {
                let row = row_of(&s.path)
                    .filter(|r| self.page_videos.get(*r).is_some_and(|e| e.path == s.path))
                    .or_else(|| {
                        by_path
                            .get_or_insert_with(|| {
                                self.page_videos
                                    .iter()
                                    .enumerate()
                                    .map(|(i, e)| (e.path.as_path(), i))
                                    .collect()
                            })
                            .get(s.path.as_path())
                            .copied()
                    })?;
                Some((row, s))
            })
            .collect();
        if by_path.is_some() {
            tracing::debug!(
                scanned = scanned.len(),
                "scanned photos placed by their path"
            );
        }
        let mut rows = Vec::new();
        for (row, s) in found {
            let Some(e) = self.page_videos.get_mut(row) else {
                continue;
            };
            if e.kind != EntryKind::Photo
                || e.path != s.path
                || e.photo.size != s.facts.size
                || e.photo.mtime_ns != s.facts.mtime_ns
                || e.photo == s.facts
            {
                continue;
            }
            e.photo = s.facts;
            rows.push(row);
        }
        rows
    }

    /// The rows to patch for a window that shows `applied`, if what changed since is exactly
    /// the cards of those rows.
    pub fn patch_since(&self, applied: u64) -> Option<&[usize]> {
        (self.patch.base == applied
            && self.patch.expected == self.version
            && self.version != applied
            && (!self.patch.rows.is_empty() || self.patch.tiles))
            .then_some(self.patch.rows.as_slice())
    }

    /// A video was watched up to `position` of `duration` seconds while this page lay under it:
    /// its cards show it, with nothing else on the page moved (a listing read again would
    /// reorder the recent row and the suggestions under the viewer's feet). True when a card
    /// changed.
    pub fn patch_playback(&mut self, path: &Path, position: f64, duration: f64) -> bool {
        if duration <= 0.0 {
            return false;
        }
        let record = vuna_core::PlaybackRecord {
            media: MediaId::v1(0, 0),
            position,
            duration: Some(duration),
            updated_at: 0,
            play_count: 0,
        };
        let progress = (position / duration).clamp(0.0, 1.0) as f32;
        let resume = vuna_core::resume_position(&record);
        let mut changed = false;
        let lists = [&mut self.recent, &mut self.next_up, &mut self.page_videos];
        let sections = self.folders.iter_mut().map(|f| &mut f.videos);
        for list in lists.into_iter().chain(sections) {
            for e in list.iter_mut().filter(|e| e.path == path) {
                e.progress = progress;
                e.resume = resume;
                e.duration = e.duration.or(Some(duration));
                changed = true;
            }
        }
        if changed {
            self.version += 1;
        }
        changed
    }

    /// The videos of the page's list that have their picture, by path: what a new listing of the
    /// same page starts from, so it does not show those cards bare while their pictures are
    /// found again (a sort, a download that changed the folder).
    pub fn finished_videos(&self) -> HashMap<PathBuf, Finished> {
        self.page_videos
            .iter()
            .chain(self.page_folders.iter().filter_map(|f| f.cover.as_ref()))
            .filter(|e| e.kind == EntryKind::Video)
            .filter_map(|e| {
                Some((
                    e.path.clone(),
                    Finished {
                        media: e.media.clone(),
                        thumb_time: e.thumb_time,
                        thumbnail: e.thumbnail.clone()?,
                        aspect: e.aspect,
                        duration: e.duration,
                        progress: e.progress,
                        resume: e.resume,
                    },
                ))
            })
            .collect()
    }

    /// Gives the bare videos of this listing what `finished` knew of them, unless the file was
    /// written after its picture was made. Blocking: one look at each file's time. The rest is
    /// found by the page's background work as before.
    pub fn carry_finished(&mut self, finished: &HashMap<PathBuf, Finished>) {
        if finished.is_empty() {
            return;
        }
        tracing::debug!(
            target: "shuffle",
            known = finished.len(),
            covers = self.page_folders.iter().filter(|f| f.cover.is_some()).count(),
            bare_covers = self
                .page_folders
                .iter()
                .filter_map(|f| f.cover.as_ref())
                .filter(|c| c.thumbnail.is_none())
                .count(),
            "carrying pictures into a new listing"
        );
        // The folder tiles' covers too: a tile that lost its picture for the moment it takes to
        // find it again shows as a dark flash over a page that is being shuffled.
        for e in self
            .page_videos
            .iter_mut()
            .chain(
                self.page_folders
                    .iter_mut()
                    .filter_map(|f| f.cover.as_mut()),
            )
            .filter(|e| e.kind == EntryKind::Video && e.thumbnail.is_none())
        {
            let Some(f) = finished.get(&e.path).filter(|f| f.current_for(&e.path)) else {
                continue;
            };
            e.media = f.media.clone();
            e.thumb_time = f.thumb_time;
            e.thumbnail = Some(f.thumbnail.clone());
            e.aspect = f.aspect;
            e.duration = e.duration.or(f.duration);
            e.progress = f.progress;
            e.resume = f.resume;
        }
        tracing::debug!(
            target: "shuffle",
            bare_covers_after = self
                .page_folders
                .iter()
                .filter_map(|f| f.cover.as_ref())
                .filter(|c| c.thumbnail.is_none())
                .count(),
            bare_videos_after = self.page_videos.iter().filter(|c| c.thumbnail.is_none()).count(),
            "carried"
        );
    }

    /// Every entry of every list. The page's own entries come first, so its thumbnails are
    /// made first.
    pub fn all_entries_mut(&mut self) -> impl Iterator<Item = &mut VideoEntry> {
        self.page_folders
            .iter_mut()
            .filter_map(|f| f.cover.as_mut())
            .chain(self.playlist_covers.iter_mut().flatten())
            .chain(self.page_videos.iter_mut())
            .chain(self.recent.iter_mut())
            .chain(self.next_up.iter_mut())
            .chain(self.mixes.iter_mut().flat_map(|m| m.samples.iter_mut()))
            .chain(self.folders.iter_mut().flat_map(|f| f.videos.iter_mut()))
    }
}

/// Home's "next episodes" (D-044): one video per folder where a video was watched to the end (or
/// nearly) in the last [`NEXT_UP_DAYS`] days, at most [`NEXT_UP_CARDS`], the folder with the
/// latest activity first. Blocking (database and directory listings).
fn next_up(lib: &Library, hidden: &NotInterested, opted: &[PathBuf]) -> Vec<VideoEntry> {
    let finished = lib
        .finished_paths(FINISHED_FRACTION, 2000)
        .unwrap_or_default();
    let since = now_secs() - NEXT_UP_DAYS * 24 * 3600;
    // Per folder: the video finished last (the rows come newest first), and every finished one.
    struct Folder {
        last: PathBuf,
        at: i64,
        finished: HashSet<PathBuf>,
    }
    let mut order: Vec<PathBuf> = Vec::new();
    let mut folders: HashMap<PathBuf, Folder> = HashMap::new();
    for (path, at) in finished {
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            continue;
        };
        folders
            .entry(dir.clone())
            .or_insert_with(|| {
                order.push(dir);
                Folder {
                    last: path.clone(),
                    at,
                    finished: HashSet::new(),
                }
            })
            .finished
            .insert(path);
    }
    let mut out = Vec::new();
    for dir in order {
        if out.len() >= NEXT_UP_CARDS {
            break;
        }
        let folder = &folders[&dir];
        if folder.at < since || lib.is_folder_hidden(&dir).unwrap_or(false) {
            continue;
        }
        // Listing the folder and opening its next file would wake a removable volume.
        if !crate::volumes::auto_scan_allowed(&dir, opted) {
            continue;
        }
        let files = videos_in(&dir);
        let marked = hidden.in_folder(&dir, &files);
        let Some(next) = next_after(&files, &folder.last, &folder.finished, &marked) else {
            continue;
        };
        // Not readable (no permission, a drive that went away): leave the folder out.
        if std::fs::File::open(&next).is_err() {
            continue;
        }
        out.push(file_entry(&next));
    }
    out
}

/// The first of `files` (in natural order) after `last` that is not among the `finished` ones
/// and not `marked` not interested. `None` when `last` is not listed (it moved) or nothing
/// follows it.
fn next_after(
    files: &[PathBuf],
    last: &Path,
    finished: &HashSet<PathBuf>,
    marked: &[bool],
) -> Option<PathBuf> {
    let marked: HashSet<&Path> = files
        .iter()
        .zip(marked)
        .filter(|(_, m)| **m)
        .map(|(f, _)| f.as_path())
        .collect();
    crate::folder::next_after(files, last, |p| finished.contains(p) || marked.contains(p))
}

/// The folders from the saved folder that contains `dir` down to `dir` itself: the folder
/// page's breadcrumb. Never above a saved folder (browsing stays inside what the user added);
/// a folder outside every saved one is just itself. With saved folders inside saved folders,
/// the outermost one is the root, so the way back up stays open.
pub fn breadcrumb(dir: &Path, saved: &[PathBuf]) -> Vec<PathBuf> {
    let Some(root) = saved
        .iter()
        .filter(|r| dir.starts_with(r))
        .min_by_key(|r| r.components().count())
    else {
        return vec![dir.to_path_buf()];
    };
    let mut crumbs = vec![root.clone()];
    let mut at = root.clone();
    if let Ok(rest) = dir.strip_prefix(root) {
        for part in rest.components() {
            at.push(part);
            crumbs.push(at.clone());
        }
    }
    crumbs
}

/// The user's standard folders that exist. They are only checked for existence, never opened:
/// macOS asks for access to Downloads and the Desktop when an app opens them, and the question
/// belongs to the moment the user picks one, not to the first start.
///
/// In the App Sandbox they are named by their real paths (not the container's links to them),
/// and the Desktop, which the sandbox keeps closed until the user opens it once, is left out.
fn suggested_folders() -> Vec<(PathBuf, String)> {
    let Some(dirs) = directories::UserDirs::new() else {
        return Vec::new();
    };
    let home = dirs.home_dir().to_path_buf();
    let sandboxed = vuna_core::sandbox::sandboxed();
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for dir in [
        dirs.video_dir(),
        dirs.picture_dir(),
        dirs.download_dir(),
        dirs.desktop_dir().filter(|_| !sandboxed),
    ]
    .into_iter()
    .flatten()
    {
        // XDG falls back to the home folder when a folder isn't set up.
        if *dir == home || !dir.is_dir() {
            continue;
        }
        let dir = vuna_core::sandbox::real_path(dir);
        if out.iter().any(|(p, _)| *p == dir) {
            continue;
        }
        let name = file_name(&dir);
        out.push((dir, name));
    }
    out
}

/// `suggested` without the folders already in the sidebar.
fn unsaved(
    suggested: Vec<(PathBuf, String)>,
    saved: &[(PathBuf, String)],
) -> Vec<(PathBuf, String)> {
    suggested
        .into_iter()
        .filter(|(p, _)| !saved.iter().any(|(s, _)| s == p))
        .collect()
}

pub fn known_entries(lib: &Library, known: Vec<vuna_library::KnownMedia>) -> Vec<VideoEntry> {
    known
        .into_iter()
        // Files that moved or live on a disconnected drive are skipped.
        .filter(|k| k.path.is_file())
        .map(|k| {
            let record = lib.playback(&k.media).ok().flatten();
            let duration = record.as_ref().and_then(|r| r.duration).or(k.duration);
            let progress = match (&record, duration) {
                (Some(r), Some(d)) if d > 0.0 => (r.position / d).clamp(0.0, 1.0) as f32,
                _ => 0.0,
            };
            let thumb_time = crate::thumbs::pick_time(k.thumbnail_time, duration);
            let thumbnail = crate::thumbs::path_for(&k.media, thumb_time).filter(|p| p.is_file());
            // A length found by a probe is for the badge only: the picture stays where it is.
            let duration = duration.or_else(|| probed_length(lib, &k.path));
            VideoEntry {
                aspect: thumbnail.as_deref().and_then(thumbnail_aspect),
                thumbnail,
                thumb_time: Some(thumb_time),
                title: crate::folder::title_or_name(&k.title, &k.path),
                folder: k.path.parent().map(file_name).unwrap_or_default(),
                duration,
                progress,
                resume: record.as_ref().and_then(vuna_core::resume_position),
                media: Some(k.media),
                path: k.path,
                ..VideoEntry::default()
            }
        })
        .collect()
}

/// When a file was last changed (unix seconds), for its card on a folder page. Blocking.
fn changed_at(path: &Path) -> Option<i64> {
    let time = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(crate::folder::unix_secs(time))
}

/// A folder page's videos in the chosen order (ties keep the natural name order), the ones
/// marked not interested gathered at the end in the same order.
fn folder_videos(
    lib: &Library,
    dir: &Path,
    sort: FolderSort,
    hidden: &NotInterested,
) -> Vec<VideoEntry> {
    let files = videos_in(dir);
    let marked = hidden.in_folder(dir, &files);
    let mut entries: Vec<VideoEntry> = files
        .iter()
        .zip(marked)
        .map(|(p, m)| VideoEntry {
            not_interested: m,
            modified: changed_at(p),
            ..file_entry(p)
        })
        .collect();
    if sort.key() == SortKey::Length {
        let lengths = crate::folder::KnownLengths::load(lib, dir);
        for e in &mut entries {
            e.duration = lengths.get(&e.path);
        }
    }
    crate::folder::sort_items(
        &mut entries,
        dir,
        |e| &e.path,
        |e| e.duration,
        |_| None,
        sort,
    );
    // Stable: each part keeps the chosen order.
    entries.sort_by_key(|e| e.not_interested);
    entries
}

/// The folders of the sidebar that hold photos, for the Library page in the photos scope: each
/// folder with photos of its own, and the folders below it that hold some (compacted chains,
/// like a folder page). Only folders certain to hold photos, within the bounds of
/// `media_tree`. The count is what the library has scanned so far; a folder not scanned yet
/// says nothing rather than "empty".
fn photo_folder_tiles(
    lib: &Library,
    saved: &[(PathBuf, String)],
    tidy: bool,
) -> Vec<SubfolderEntry> {
    let counts: HashMap<PathBuf, usize> =
        lib.image_counts().unwrap_or_default().into_iter().collect();
    let scanner = media_tree::shared();
    let deadline = Instant::now() + PAGE_SCAN_TIME;
    let roots: Vec<PathBuf> = saved.iter().map(|(p, _)| p.clone()).collect();
    let roots = crate::folder::outermost(roots, |p| p.as_path());
    let mut tiles: Vec<SubfolderEntry> = Vec::new();
    let add = |tiles: &mut Vec<SubfolderEntry>, chain: media_tree::Chain| {
        if tiles.iter().any(|t| t.path == chain.deepest) {
            return;
        }
        let count = counts.get(&canonical(&chain.deepest)).copied().unwrap_or(0);
        // The first photo is the cover, for as many tiles as are worth reading a folder for.
        let cover = (tiles.len() < COVER_LIMIT)
            .then(|| crate::photo::scan::photo_summary(&chain.deepest).1)
            .flatten()
            .map(photo_cover);
        tiles.push(SubfolderEntry {
            name: chain.label(TILE_LABEL_WIDTH),
            videos: count,
            photos: 0,
            songs: 0,
            folders: chain.folders,
            cover,
            below: None,
            totals: None,
            modified: folder_modified(&chain.deepest),
            rank: tiles.len(),
            // Without a count there is nothing to say yet.
            counted: count > 0,
            path: chain.deepest,
        });
    };
    for root in roots {
        if !crate::volumes::auto_scan_allowed(&root, std::slice::from_ref(&root))
            || scanner.media_below(&root, MediaKinds::IMAGE, deadline) != media_tree::Media::Yes
        {
            continue;
        }
        if crate::photo::scan::count_photos(&root) > 0 {
            add(&mut tiles, media_tree::Chain::plain(&root));
        }
        for chain in media_tree::page_entries(&root, tidy, MediaKinds::IMAGE, deadline) {
            add(&mut tiles, chain);
        }
    }
    tiles
}

/// A folder tile's cover that is a photo: its picture is made by the photo thumbnails, not by
/// the video worker (`thumbnail` stays empty until `thumbs::cover_png` fills it).
fn photo_cover(file: PhotoFile) -> VideoEntry {
    VideoEntry {
        kind: EntryKind::Photo,
        photo: PhotoFacts::listed(file.size, file.mtime_ns),
        ..file_entry(&file.path)
    }
}

/// A folder page's entries when it shows photos (D-112): what `folder_videos` lists plus the
/// photos, in one list in the chosen order, and the photos the library has no valid record of.
struct FolderEntries {
    entries: Vec<VideoEntry>,
    /// The photos still to be scanned.
    todo: Vec<PhotoFile>,
    /// The folder as the library spells it.
    real: PathBuf,
    /// Only the head of a folder of this many files is listed (`head` was asked for).
    partial: Option<usize>,
}

fn folder_entries(
    lib: &Library,
    dir: &Path,
    sort: FolderSort,
    hidden: &NotInterested,
    kinds: MediaKinds,
    head: bool,
) -> FolderEntries {
    // One read of the folder for every kind; the library answers for the whole folder in one
    // query (a folder of thousands is still one).
    let real = canonical(dir);
    let head = head
        .then(|| crate::photo::scan::read_folder_head(dir, kinds, HEAD_ITEMS, HEAD_FROM))
        .flatten();
    let (mut files, partial) = match head {
        Some((files, total)) => (files, Some(total)),
        None => (crate::photo::scan::read_folder(dir, kinds), None),
    };
    // A starred photo that was moved outside vuna is found again by its size and content.
    crate::favorites::relink_in_folder(lib, &files.photos);
    let rows: Vec<crate::photo::scan::ImageFacts> = if partial.is_some() {
        let named: Vec<PathBuf> = files
            .photos
            .iter()
            .map(|f| real.join(file_name(&f.path)))
            .collect();
        lib.image_facts_of(&named)
    } else {
        lib.image_facts_in_folder(&real)
    }
    .unwrap_or_default()
    .into_iter()
    .map(crate::photo::scan::ImageFacts::from)
    .collect();
    let (facts, todo_at) = crate::photo::scan::join_facts(&files.photos, rows);
    // The rest is scanned when the whole folder is listed.
    let todo_at = if partial.is_some() {
        Vec::new()
    } else {
        todo_at
    };
    let marked = hidden.in_folder(dir, &files.videos);
    let mut entries: Vec<VideoEntry> = files
        .videos
        .iter()
        .zip(marked)
        .map(|(p, m)| VideoEntry {
            not_interested: m,
            modified: changed_at(p),
            ..file_entry(p)
        })
        .collect();
    entries.extend(
        files
            .photos
            .iter()
            .zip(&facts)
            .map(|(f, facts)| VideoEntry {
                kind: EntryKind::Photo,
                photo: *facts,
                disk: Some(DiskFacts {
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                }),
                ..file_entry(&f.path)
            }),
    );
    // The audio files, with what the music scan knows of them (one more query).
    entries.extend(crate::music::cards::entries(lib, dir, &real, &files.audio));
    // Every kind in one natural name order, which is where each other sort starts from.
    entries.sort_by(|a, b| crate::folder::name_cmp(&a.path, &b.path));
    if sort.key() == SortKey::Length {
        let lengths = crate::folder::KnownLengths::load(lib, dir);
        for e in entries.iter_mut().filter(|e| e.kind == EntryKind::Video) {
            e.duration = lengths.get(&e.path);
        }
    }
    crate::folder::sort_items(
        &mut entries,
        dir,
        |e| &e.path,
        |e| e.duration,
        |e| e.photo.taken.filter(|_| e.kind == EntryKind::Photo),
        sort,
    );
    // Stable: each part keeps the chosen order.
    entries.sort_by_key(|e| e.not_interested);
    // Moved, not copied: the listing is not needed any more, and for a folder of a hundred
    // thousand new photos the copy is some 25 MB.
    let todo = todo_at
        .into_iter()
        .map(|i| {
            let empty = PhotoFile {
                path: PathBuf::new(),
                size: 0,
                mtime_ns: 0,
            };
            std::mem::replace(&mut files.photos[i], empty)
        })
        .collect();
    FolderEntries {
        entries,
        todo,
        real,
        partial,
    }
}

/// A file in a folder listing. Only what's cheap now; the fingerprint (for thumbnails and
/// progress) is computed later on the thumbnail worker.
pub fn file_entry(path: &Path) -> VideoEntry {
    VideoEntry {
        title: stem_title(path),
        folder: path.parent().map(file_name).unwrap_or_default(),
        ..VideoEntry::bare(path)
    }
}

/// The videos the search box suggests for `query` (D-053): the first `max` results of the
/// search behind the results page, in the same order (videos vuna knows, newest first, then
/// files from the sidebar folders), with the ones marked "not interested" last. Files that
/// are gone are not among them. Blocking (the database, and once a walk of the sidebar
/// folders): call on a worker. Thumbnails are only those already made.
pub fn suggestions(
    lib: &Library,
    query: &str,
    roots: &[PathBuf],
    max: usize,
    live: &dyn Fn() -> bool,
) -> Vec<VideoEntry> {
    enum Hit {
        Known(vuna_library::KnownMedia),
        File(PathBuf),
    }
    let found = crate::search::find_suggestions(lib, query, roots, live);
    let hidden = NotInterested::load(lib);
    let mut hits: Vec<(bool, Hit)> = found
        .known
        .into_iter()
        .map(|k| {
            (
                hidden.has_media(&k.media) || hidden.has_path(&k.path),
                Hit::Known(k),
            )
        })
        .chain(
            found
                .files
                .into_iter()
                .map(|p| (hidden.has_path(&p), Hit::File(p))),
        )
        .collect();
    // Stable: each part keeps the order of the results page.
    hits.sort_by_key(|(marked, _)| *marked);
    hits.truncate(max);
    // Photos and songs found by a memo or a tag come as what they are (a photo's facts are read
    // only if no folder page read them, and from a folder vuna may read).
    let mut budget = crate::favorites::PHOTO_SCAN_BUDGET;
    let allowed = |p: &Path| crate::volumes::auto_scan_allowed(p, roots);
    hits.into_iter()
        .filter_map(|(marked, hit)| {
            let mut entry = match hit {
                Hit::Known(k) => crate::favorites::entry_of_kind(lib, k, &allowed, &mut budget)?,
                Hit::File(p) => file_entry(&p),
            };
            // A video without a title of its own is named by its file, like the ones found in
            // the folders: without the extension.
            if entry.title == file_name(&entry.path) {
                entry.title = stem_title(&entry.path);
            }
            entry.not_interested = marked;
            Some(entry)
        })
        .collect()
}

/// Fills in what `file_entry` skipped: fingerprint, progress and the thumbnail (blocking).
pub fn complete_entry(lib: &Library, e: &mut VideoEntry) {
    complete_entry_if(lib, e, true);
}

/// [`complete_entry`], but the file is read only when `read` is true. The callers decide with
/// `volumes::auto_scan_allowed` (or `allowed_on_page`): a file on a removable volume is not
/// read on its own unless its folder is saved or its page is open (D-084). What the entry
/// already holds (a cached thumbnail) stays.
pub fn complete_entry_if(lib: &Library, e: &mut VideoEntry, read: bool) {
    if !read {
        return;
    }
    complete_picture(lib, e, 0);
    ensure_length(lib, e);
}

/// How [`complete_picture`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// The picture of the moment chosen is on the entry (or was already).
    Exact,
    /// The moment could not be reached, and the first picture of the file stands in for it.
    StandIn,
    /// None could be made.
    Missing,
}

/// Fills in what `file_entry` skipped except the length: fingerprint, progress and the picture
/// (blocking). `attempt` is how many times the picture was tried before, which sets how long
/// it may take. A stand-in picture on the entry is replaced when one of the right moment is
/// made, and kept when not.
pub fn complete_picture(lib: &Library, e: &mut VideoEntry, attempt: usize) -> Picture {
    // An eject waits for this read to end.
    // A file still in the cloud is not read: that would download it, and a picture maker that
    // gives up cancels the download. It is looked at again later (see `folder::background`).
    if e.thumbnail.is_none() && vuna_core::cloud::is_placeholder(&e.path) {
        return Picture::Missing;
    }
    let _reading = crate::volumes::read_guard(&e.path);
    // An id read from the library names the file that was at this path when it was last seen. A
    // file of another size is another file (replaced, overwritten, a name taken over): its
    // picture must not be made and kept under the old id, so it is fingerprinted again.
    if let Some(id) = &e.media
        && std::fs::metadata(&e.path).is_ok_and(|m| m.len() != id.size())
    {
        e.media = None;
        e.thumbnail = None;
        e.thumb_time = None;
        e.aspect = None;
        e.duration = None;
        e.progress = 0.0;
    }
    if e.media.is_none() {
        e.media = vuna_library::fingerprint(&e.path).ok();
        if let Some(id) = &e.media
            && let Ok(Some(rec)) = lib.playback(id)
            && let Some(d) = rec.duration
        {
            e.duration = Some(d);
            e.progress = (rec.position / d).clamp(0.0, 1.0) as f32;
        }
        if let Some(id) = &e.media {
            e.thumb_time = Some(crate::thumbs::pick_time(
                lib.thumbnail_time(id).ok().flatten(),
                e.duration,
            ));
        }
    }
    let mut state = if e.thumbnail.is_some() {
        Picture::Exact
    } else {
        Picture::Missing
    };
    let wanted = e
        .media
        .as_ref()
        .zip(e.thumb_time)
        .and_then(|(id, t)| crate::thumbs::path_for(id, t));
    if state == Picture::Exact && e.thumbnail != wanted && attempt > 0 {
        // What is there is a stand-in: the right moment is tried again.
        state = Picture::StandIn;
    }
    if state != Picture::Exact
        && let (Some(id), Some(t)) = (&e.media, e.thumb_time)
        && let Some(made) = crate::thumbs::ensure_attempt(id, &e.path, t, attempt)
    {
        state = if made.exact {
            Picture::Exact
        } else {
            Picture::StandIn
        };
        if made.exact || e.thumbnail.is_none() {
            e.thumbnail = Some(made.path);
        }
    }
    if e.aspect.is_none() {
        e.aspect = e.thumbnail.as_deref().and_then(thumbnail_aspect);
    }
    state
}

/// The length an earlier probe of `path` found, if the file is unchanged since (no file is read).
pub fn probed_length(lib: &Library, path: &Path) -> Option<f64> {
    lib.probed_info(path).ok().flatten()?.duration
}

/// Gives a video without a length the one in the library's probe cache or, when the file was
/// never probed, the one a probe of the file finds (blocking: opens the file, so call it on a
/// worker and only for files the caller may read, see `volumes::allowed_on_page`). What a probe
/// found is remembered with the file's size and modification time, so it is never shown for a
/// file that has changed. Returns whether the entry changed.
pub fn ensure_length(lib: &Library, e: &mut VideoEntry) -> bool {
    if e.duration.is_some() || e.kind != EntryKind::Video {
        return false;
    }
    let info = match lib.probed_info(&e.path) {
        Ok(Some(info)) => info,
        Ok(None) => {
            if vuna_core::cloud::is_placeholder(&e.path) {
                return false;
            }
            let _reading = crate::volumes::read_guard(&e.path);
            let probe = vuna_player::probe(&e.path).unwrap_or_default();
            let info = vuna_library::FileInfo {
                width: probe.width,
                height: probe.height,
                codec: probe.codec,
                duration: probe.duration,
            };
            if let Err(err) = lib.record_probe(&e.path, &info) {
                tracing::debug!("record_probe: {err}");
            }
            info
        }
        Err(_) => return false,
    };
    e.duration = info.duration;
    e.duration.is_some()
}

/// The aspect ratio of the cached thumbnail at `path`.
pub fn thumbnail_aspect(path: &Path) -> Option<f32> {
    let (w, h) = crate::png_cache::size(path)?;
    Some(w as f32 / h as f32)
}

/// When the folder `dir` itself last changed (a file added, removed or renamed in it).
fn folder_modified(dir: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_mtime(path: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    #[test]
    fn a_watched_card_shows_its_progress_without_the_page_moving() {
        let (a, b) = (Path::new("/v/a.mp4"), Path::new("/v/b.mp4"));
        let mut home = HomeData {
            recent: vec![VideoEntry::bare(a), VideoEntry::bare(b)],
            page_videos: vec![VideoEntry::bare(b), VideoEntry::bare(a)],
            ..HomeData::default()
        };
        let before = home.version;
        assert!(home.patch_playback(b, 90.0, 120.0));
        // The order is what it was; only b's cards know how far it got.
        assert_eq!(home.recent[0].path, a);
        assert_eq!(home.recent[1].progress, 0.75);
        assert_eq!(home.page_videos[0].progress, 0.75);
        assert_eq!(home.recent[1].resume, Some(90.0));
        assert_eq!(home.recent[0].progress, 0.0);
        assert!(home.version > before);
        // A video that is not on the page, or with no length, changes nothing.
        assert!(!home.patch_playback(Path::new("/v/c.mp4"), 1.0, 2.0));
        assert!(!home.patch_playback(a, 1.0, 0.0));
    }

    #[test]
    fn a_listing_read_again_keeps_the_pictures_of_videos_that_did_not_change() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (kept, grown, fresh) = (dir.join("a.mp4"), dir.join("b.mp4"), dir.join("c.mp4"));
        let thumb = dir.join("a.png");
        for p in [&kept, &grown, &fresh, &thumb] {
            std::fs::write(p, b"x").unwrap();
        }
        // Pictures made after the files were last written; `grown` was written again since.
        set_mtime(&kept, 1_000);
        set_mtime(&thumb, 2_000);
        set_mtime(&grown, 3_000);
        let mut old = HomeData::default();
        for p in [&kept, &grown] {
            old.page_videos.push(VideoEntry {
                thumbnail: Some(thumb.clone()),
                aspect: Some(1.5),
                duration: Some(9.0),
                thumb_time: Some(1.0),
                progress: 0.25,
                ..VideoEntry::bare(p)
            });
        }
        let finished = old.finished_videos();
        let mut next = HomeData {
            page_videos: vec![
                VideoEntry::bare(&fresh),
                VideoEntry::bare(&grown),
                VideoEntry::bare(&kept),
            ],
            ..HomeData::default()
        };
        next.carry_finished(&finished);
        let by = |p: &Path| next.page_videos.iter().find(|e| e.path == p).unwrap();
        assert_eq!(by(&kept).thumbnail.as_deref(), Some(thumb.as_path()));
        assert_eq!(by(&kept).aspect, Some(1.5));
        assert_eq!(by(&kept).duration, Some(9.0));
        assert_eq!(by(&kept).progress, 0.25);
        // A file written after its picture was made, and one never seen, start bare.
        assert!(by(&grown).thumbnail.is_none() && by(&grown).duration.is_none());
        assert!(by(&fresh).thumbnail.is_none());
        // A picture that is gone from the disk is not carried either.
        std::fs::remove_file(&thumb).unwrap();
        let mut again = HomeData {
            page_videos: vec![VideoEntry::bare(&kept)],
            ..HomeData::default()
        };
        again.carry_finished(&finished);
        assert!(again.page_videos[0].thumbnail.is_none());
    }

    #[test]
    fn a_finished_picture_keeps_the_favorite_scenes_of_its_card() {
        let path = Path::new("/v/a.mp4");
        let mut data = HomeData {
            page_videos: vec![VideoEntry {
                scenes: vec![8.4, 28.4],
                ..VideoEntry::bare(path)
            }],
            ..HomeData::default()
        };
        let done = VideoEntry {
            aspect: Some(1.5),
            duration: Some(30.0),
            ..VideoEntry::bare(path)
        };
        let replaced = data.replace_entry(&done, Some(0));
        assert_eq!(replaced.row, Some(0));
        assert_eq!(data.page_videos[0].duration, Some(30.0));
        assert_eq!(data.page_videos[0].scenes, [8.4, 28.4]);
    }

    #[test]
    fn suggestions_put_marked_videos_last_and_skip_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(dir.join("Clips")).unwrap();
        let clips = dunce::canonicalize(dir.join("Clips")).unwrap();
        for name in ["a-one.mp4", "b-two.mp4", "c-three.mp4"] {
            std::fs::write(clips.join(name), b"x").unwrap();
        }
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let (a, b, gone) = (MediaId::v1(1, 1), MediaId::v1(2, 2), MediaId::v1(3, 3));
        lib.record_open(&a, &clips.join("a-one.mp4"), "", None)
            .unwrap();
        lib.record_open(&b, &clips.join("b-two.mp4"), "", None)
            .unwrap();
        // Known, but the file is gone.
        lib.record_open(&gone, &clips.join("d-four.mp4"), "", None)
            .unwrap();
        lib.set_not_interested(&a, true).unwrap();

        let found = suggestions(&lib, "-", std::slice::from_ref(&clips), 5, &|| true);
        let names: Vec<String> = found.iter().map(|e| e.title.clone()).collect();
        // Known videos first (newest first), then the file only found in the folder, and the
        // marked video last of all; the missing file is not there.
        assert_eq!(names, ["b-two", "c-three", "a-one"].map(String::from));
        assert!(found[2].not_interested && !found[0].not_interested);
        // Only as many as asked for, and nothing for words that match nothing.
        assert_eq!(
            suggestions(&lib, "-", std::slice::from_ref(&clips), 2, &|| true).len(),
            2
        );
        assert!(suggestions(&lib, "zzz", std::slice::from_ref(&clips), 5, &|| true).is_empty());
    }

    /// A video nobody opened still gets its length (for the badge), from a probe of the file
    /// that is remembered, and never one that belongs to an older version of the file.
    #[test]
    fn a_never_opened_video_gets_its_length_from_a_remembered_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let clip = tmp.path().join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=s=160x90:r=10:d=3"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .stdin(std::process::Stdio::null())
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return; // no ffmpeg here
        }
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        assert_eq!(probed_length(&lib, &clip), None);

        let mut entry = VideoEntry::bare(&clip);
        assert!(ensure_length(&lib, &mut entry));
        assert!(entry.duration.is_some_and(|d| (2.5..3.5).contains(&d)));
        // Remembered: known without opening the file again.
        assert_eq!(probed_length(&lib, &clip), entry.duration);

        // A video that already has a length is left alone.
        let mut known = VideoEntry::bare(&clip);
        known.duration = Some(99.0);
        assert!(!ensure_length(&lib, &mut known));
        assert_eq!(known.duration, Some(99.0));

        // The file changed: the remembered length is not used for it.
        std::fs::write(&clip, b"not a video any more").unwrap();
        assert_eq!(probed_length(&lib, &clip), None);
        let mut changed = VideoEntry::bare(&clip);
        assert!(!ensure_length(&lib, &mut changed));
        assert_eq!(changed.duration, None);
    }

    /// D-084: Home lists folders on a removable volume only when the user saved them.
    #[test]
    fn home_rows_skip_removable_volumes_unless_their_folder_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        for sub in ["stick/seen", "stick/kept", "disk/seen"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        for (i, f) in ["stick/seen/a.mp4", "stick/kept/b.mp4", "disk/seen/c.mp4"]
            .into_iter()
            .enumerate()
        {
            std::fs::write(root.join(f), b"x").unwrap();
            lib.record_open(&MediaId::v1(1, i as u128 + 1), &root.join(f), "", None)
                .unwrap();
        }
        lib.save_folder(&root.join("stick/kept")).unwrap();
        let stick = root.join("stick");
        let source = vuna_volumes::FakeSource::with_volumes(vec![crate::volumes::test_volume(
            "uuid:S",
            "stick",
            &stick.to_string_lossy(),
        )]);
        crate::volumes::install_for_test(&source);

        let data = HomeData::load(
            &lib,
            &Page::Home,
            FolderSort::Name,
            true,
            crate::folder::MediaKinds::VIDEO,
        );
        let mut shown: Vec<PathBuf> = data
            .folders
            .iter()
            .map(|f| f.path.strip_prefix(&root).unwrap().to_path_buf())
            .collect();
        shown.sort();
        // The folder watched from on the stick is left out; the saved one and the disk stay.
        assert_eq!(
            shown,
            [PathBuf::from("disk/seen"), PathBuf::from("stick/kept")]
        );
    }

    #[test]
    fn breadcrumb_starts_at_the_saved_folder() {
        let saved = vec![
            PathBuf::from("/v/courses"),
            PathBuf::from("/v/courses/a/deep"),
        ];
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            breadcrumb(&p("/v/courses/a/b"), &saved),
            [p("/v/courses"), p("/v/courses/a"), p("/v/courses/a/b")]
        );
        assert_eq!(breadcrumb(&p("/v/courses"), &saved), [p("/v/courses")]);
        // A saved folder inside another one: the outer one is the root.
        assert_eq!(
            breadcrumb(&p("/v/courses/a/deep/x"), &saved),
            [
                p("/v/courses"),
                p("/v/courses/a"),
                p("/v/courses/a/deep"),
                p("/v/courses/a/deep/x")
            ]
        );
        // Outside every saved folder, and a name that merely starts the same way.
        assert_eq!(breadcrumb(&p("/v/other"), &saved), [p("/v/other")]);
        assert_eq!(breadcrumb(&p("/v/courses2"), &saved), [p("/v/courses2")]);
    }

    #[test]
    fn next_episode_skips_watched_and_not_interested() {
        let files: Vec<PathBuf> = ["ep1", "ep2", "ep9", "ep10", "ep11", "ep12"]
            .iter()
            .map(|n| PathBuf::from(format!("/s/{n}.mp4")))
            .collect();
        let set = |names: &[usize]| -> HashSet<PathBuf> {
            names.iter().map(|&i| files[i].clone()).collect()
        };
        let none = vec![false; files.len()];
        // ep9 finished: ep10 is next (files are in natural order).
        assert_eq!(
            next_after(&files, &files[2], &set(&[0, 1, 2]), &none),
            Some(files[3].clone())
        );
        // ep10 finished before, ep11 marked: ep12.
        let mut marked = none.clone();
        marked[4] = true;
        assert_eq!(
            next_after(&files, &files[2], &set(&[2, 3]), &marked),
            Some(files[5].clone())
        );
        // The last file finished, or a finished file that moved away: nothing.
        assert_eq!(next_after(&files, &files[5], &set(&[5]), &none), None);
        assert_eq!(
            next_after(&files, Path::new("/s/gone.mp4"), &set(&[]), &none),
            None
        );
        // Everything after is watched.
        assert_eq!(next_after(&files, &files[3], &set(&[3, 4, 5]), &none), None);
    }

    #[test]
    fn longest_first_and_unknown_lengths_last() {
        let entry = |name: &str, d: Option<f64>| VideoEntry {
            duration: d,
            ..VideoEntry::bare(Path::new(name))
        };
        let mut v = vec![
            entry("a", None),
            entry("b", Some(60.0)),
            entry("c", None),
            entry("d", Some(600.0)),
        ];
        crate::folder::sort_items(
            &mut v,
            Path::new(""),
            |e| &e.path,
            |e| e.duration,
            |_| None,
            FolderSort::Length,
        );
        let names: Vec<_> = v.iter().map(|e| e.path.to_str().unwrap()).collect();
        assert_eq!(names, ["d", "b", "a", "c"]);
    }

    #[test]
    fn folder_sort_is_saved_by_name() {
        assert_eq!(
            serde_json::to_string(&FolderSort::Newest).unwrap(),
            "\"newest\""
        );
    }

    #[test]
    fn every_order_is_a_criterion_and_a_direction_and_back() {
        for sort in FolderSort::ALL {
            let (key, dir) = sort.parts();
            assert_eq!(FolderSort::from_parts(key, dir), sort, "{sort:?}");
        }
        // Each criterion has both directions, but for Shuffle.
        for sort in FolderSort::ALL {
            if sort != FolderSort::Shuffle {
                assert_ne!(sort.flipped(), sort);
                assert_eq!(sort.flipped().flipped(), sort);
                assert_eq!(sort.flipped().key(), sort.key());
            }
        }
        assert_eq!(FolderSort::Shuffle.flipped(), FolderSort::Shuffle);
    }

    #[test]
    fn the_old_names_map_to_the_same_orders_as_before() {
        use SortDir::{Ascending as Up, Descending as Down};
        let read =
            |name: &str| -> FolderSort { serde_json::from_str(&format!("\"{name}\"")).unwrap() };
        assert_eq!(read("name").parts(), (SortKey::Name, Up));
        assert_eq!(read("newest").parts(), (SortKey::Date, Down));
        assert_eq!(read("oldest").parts(), (SortKey::Date, Up));
        assert_eq!(read("size").parts(), (SortKey::Size, Down));
        assert_eq!(read("length").parts(), (SortKey::Length, Down));
        assert_eq!(read("taken").parts(), (SortKey::Taken, Down));
        // The new ones are saved by their own names and read back.
        for sort in [
            FolderSort::NameDesc,
            FolderSort::SizeAsc,
            FolderSort::LengthAsc,
            FolderSort::TakenOldest,
        ] {
            let json = serde_json::to_string(&sort).unwrap();
            assert_eq!(serde_json::from_str::<FolderSort>(&json).unwrap(), sort);
        }
    }

    #[test]
    fn a_click_turns_the_order_in_effect_round_and_starts_any_other_the_usual_way() {
        use FolderSort::*;
        assert_eq!(FolderSort::after_click(Name, Name), NameDesc);
        assert_eq!(FolderSort::after_click(NameDesc, NameDesc), Name);
        assert_eq!(FolderSort::after_click(Newest, Newest), Oldest);
        assert_eq!(FolderSort::after_click(Oldest, Oldest), Newest);
        assert_eq!(FolderSort::after_click(Newest, Size), Size);
        assert_eq!(FolderSort::after_click(SizeAsc, SizeAsc), Size);
        // Whatever direction a row names, another criterion starts the usual way.
        assert_eq!(FolderSort::after_click(Newest, SizeAsc), Size);
        assert_eq!(FolderSort::after_click(Size, NameDesc), Name);
        assert_eq!(SortKey::Name.first_direction(), SortDir::Ascending);
        for key in [
            SortKey::Date,
            SortKey::Size,
            SortKey::Length,
            SortKey::Taken,
        ] {
            assert_eq!(key.first_direction(), SortDir::Descending);
        }
    }

    #[test]
    fn leaving_shuffle_by_the_menu_brings_the_picked_criterion_back() {
        use FolderSort::*;
        // Shuffle replaced "name Z to A": that row gives it back, not A to Z.
        assert_eq!(FolderSort::after_menu(NameDesc, true, NameDesc), NameDesc);
        assert_eq!(FolderSort::after_menu(NameDesc, true, Name), NameDesc);
        // Another criterion starts the usual way.
        assert_eq!(FolderSort::after_menu(NameDesc, true, Newest), Newest);
        assert_eq!(FolderSort::after_menu(Name, true, Size), Size);
        // Without Shuffle it is the plain click.
        assert_eq!(FolderSort::after_menu(Newest, false, Newest), Oldest);
    }

    #[test]
    fn a_page_without_photos_or_videos_keeps_the_direction_of_the_order_it_replaces() {
        use crate::folder::MediaKinds;
        use FolderSort::*;
        assert_eq!(TakenOldest.within(MediaKinds::VIDEO), Oldest);
        assert_eq!(LengthAsc.within(MediaKinds::IMAGE), Oldest);
        assert_eq!(LengthAsc.within(MediaKinds::VIDEO), LengthAsc);
        assert_eq!(NameDesc.within(MediaKinds::IMAGE), NameDesc);
    }

    #[test]
    fn the_sorts_keep_their_numbers_and_are_saved_by_name() {
        assert_eq!(FolderSort::ALL.len(), 11);
        assert_eq!(FolderSort::ALL[0], FolderSort::Name);
        assert_eq!(FolderSort::ALL[4], FolderSort::Oldest);
        assert_eq!(FolderSort::ALL[5], FolderSort::Shuffle);
        assert_eq!(FolderSort::ALL[6], FolderSort::Taken);
        assert_eq!(
            serde_json::to_string(&FolderSort::Shuffle).unwrap(),
            "\"shuffle\""
        );
        let mut prefs = crate::prefs::Prefs::default();
        prefs.set_folder_sort(Path::new("/v"), FolderSort::Shuffle);
        prefs.set_panel_sort(Path::new("/v"), FolderSort::Shuffle);
        let back: crate::prefs::Prefs =
            serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(back.folder_sort(Path::new("/v")), FolderSort::Shuffle);
        assert_eq!(back.panel_sort(Path::new("/v")), FolderSort::Shuffle);
        // Settings written before Shuffle existed still load.
        let old: crate::prefs::Prefs =
            serde_json::from_str(r#"{"folder_sorts":{"/v":"size"}}"#).unwrap();
        assert_eq!(old.folder_sort(Path::new("/v")), FolderSort::Size);
        assert_eq!(old.panel_sort(Path::new("/v")), FolderSort::Name);
    }

    #[test]
    fn shuffled_items_keep_one_order_and_all_items() {
        let dir = Path::new("/shuffle-test-folder");
        let by_name: Vec<PathBuf> = (0..20)
            .map(|i| PathBuf::from(format!("/shuffle-test-folder/{i:02}.mp4")))
            .collect();
        let shuffled = || {
            let mut v: Vec<VideoEntry> = by_name.iter().map(|p| VideoEntry::bare(p)).collect();
            crate::folder::sort_items(
                &mut v,
                dir,
                |e| &e.path,
                |e| e.duration,
                |_| None,
                FolderSort::Shuffle,
            );
            v.into_iter().map(|e| e.path).collect::<Vec<_>>()
        };
        let first = shuffled();
        assert_ne!(first, by_name);
        assert_eq!(shuffled(), first);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(sorted, by_name);
        crate::shuffle::reshuffle(dir);
    }

    #[test]
    fn saved_folders_are_not_suggested_again() {
        let p = |s: &str| (PathBuf::from(s), file_name(Path::new(s)));
        let suggested = vec![p("/h/Downloads"), p("/h/Desktop"), p("/h/Videos")];
        assert_eq!(
            unsaved(suggested, &[p("/h/Desktop")]),
            [p("/h/Downloads"), p("/h/Videos")]
        );
    }

    /// A folder of `photos` pictures (`p01.jpg` and on) and `videos` stand-in clips, with file
    /// times that run in the order of the names, so the orders can be told apart.
    fn photo_folder(root: &Path, photos: usize, videos: usize) -> PathBuf {
        let dir = root.join("trip");
        std::fs::create_dir_all(&dir).unwrap();
        let rgba = vec![180u8; 32 * 24 * 4];
        let jpeg = vuna_image::encode_jpeg(&rgba, 32, 24, 80, [255, 255, 255]).unwrap();
        let mut names: Vec<String> = (1..=photos).map(|i| format!("p{i:02}.jpg")).collect();
        names.extend((1..=videos).map(|i| format!("v{i}.mp4")));
        for (n, name) in names.iter().enumerate() {
            let path = dir.join(name);
            std::fs::write(
                &path,
                if name.ends_with(".jpg") {
                    &jpeg[..]
                } else {
                    b"x"
                },
            )
            .unwrap();
            std::fs::File::options()
                .append(true)
                .open(&path)
                .unwrap()
                .set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + n as u64),
                )
                .unwrap();
        }
        dir
    }

    fn load_folder(lib: &Library, dir: &Path, sort: FolderSort, kinds: MediaKinds) -> HomeData {
        HomeData::load(lib, &Page::Folder(dir.to_path_buf()), sort, true, kinds)
    }

    fn names(data: &HomeData) -> Vec<String> {
        data.page_videos
            .iter()
            .map(|e| file_name(&e.path))
            .collect()
    }

    #[test]
    fn a_folder_that_holds_only_photos_is_covered_by_its_first_photo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        photo_folder(&root, 4, 0);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let page = Page::Folder(root.clone());
        let all = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let tile = &all.page_folders[0];
        assert_eq!((tile.videos, tile.photos), (0, 4));
        let cover = tile.cover.as_ref().expect("a photo covers the folder");
        assert_eq!(cover.kind, EntryKind::Photo);
        assert!(cover.path.ends_with("p01.jpg"));
        assert!(cover.photo.size > 0 && cover.thumbnail.is_none());
        // A root that holds only photos lists the folder whatever the chip says: the stored
        // choice must not empty the page.
        let stale = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::VIDEO);
        assert_eq!(stale.page_folders.len(), 1);
        // Once a sibling holds videos both kinds are present, and the video chip leaves the
        // folder of photos out.
        std::fs::create_dir_all(root.join("clips")).unwrap();
        std::fs::write(root.join("clips/a.mp4"), b"x").unwrap();
        media_tree::shared().forget_all();
        let videos = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::VIDEO);
        assert_eq!(tile_names(&videos), ["clips"]);
    }

    #[test]
    fn a_video_covers_a_folder_before_a_photo_does() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        photo_folder(&root, 4, 2);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let page = Page::Folder(root.clone());
        let all = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let tile = &all.page_folders[0];
        assert_eq!((tile.videos, tile.photos), (2, 4));
        let cover = tile.cover.as_ref().unwrap();
        assert_eq!(cover.kind, EntryKind::Video);
        assert!(cover.path.ends_with("v1.mp4"));
    }

    #[test]
    fn a_folder_of_ten_photos_and_three_videos_is_listed_in_each_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let dir = photo_folder(&root, 10, 3);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();

        // Videos only: what the page always listed, and no photo is looked at.
        let videos = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::VIDEO);
        assert_eq!(names(&videos), ["v1.mp4", "v2.mp4", "v3.mp4"]);
        assert!(
            videos
                .page_videos
                .iter()
                .all(|e| e.kind == EntryKind::Video)
        );
        assert!(videos.photo_todo.is_empty());

        // Photos only.
        let photos = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::IMAGE);
        assert_eq!(photos.page_videos.len(), 10);
        assert_eq!(names(&photos)[0], "p01.jpg");
        assert_eq!(names(&photos)[9], "p10.jpg");
        assert!(
            photos
                .page_videos
                .iter()
                .all(|e| e.kind == EntryKind::Photo)
        );
        // None of them was scanned yet: all go to the scan, filed under the library's folder.
        assert_eq!(photos.photo_todo.len(), 10);
        assert_eq!(photos.photo_dir, dir);
        assert!(
            photos
                .page_videos
                .iter()
                .all(|e| !e.photo.scanned && e.photo.size > 0)
        );

        // Both, in one list in natural name order: p10 after p09, the clips after the photos.
        let all = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        let listed = names(&all);
        assert_eq!(listed.len(), 13);
        assert_eq!(listed[0], "p01.jpg");
        assert_eq!(listed[9], "p10.jpg");
        assert_eq!(&listed[10..], ["v1.mp4", "v2.mp4", "v3.mp4"]);
        assert_eq!(
            all.page_videos
                .iter()
                .filter(|e| e.kind == EntryKind::Photo)
                .count(),
            10
        );
    }

    #[test]
    fn a_scan_gives_the_listing_what_it_needs_and_the_next_load_has_nothing_to_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let dir = photo_folder(&root, 10, 3);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let first = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        let wrote = crate::photo::scan::scan_files(
            &lib,
            &first.photo_dir,
            &first.photo_todo,
            || true,
            |_| true,
        );
        assert_eq!(wrote, 10);
        let again = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        assert!(again.photo_todo.is_empty());
        for e in again
            .page_videos
            .iter()
            .filter(|e| e.kind == EntryKind::Photo)
        {
            assert!(e.photo.scanned, "{}", e.path.display());
            assert_eq!((e.photo.width, e.photo.height), (32, 24));
        }
        // A photo that changes is to be scanned again, the others are not.
        std::fs::write(dir.join("p05.jpg"), b"replaced").unwrap();
        let changed = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        assert_eq!(changed.photo_todo.len(), 1);
        assert!(changed.photo_todo[0].path.ends_with("p05.jpg"));
    }

    #[test]
    fn the_date_taken_orders_photos_and_videos_in_one_grid() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let dir = photo_folder(&root, 10, 3);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let first = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        crate::photo::scan::scan_files(
            &lib,
            &first.photo_dir,
            &first.photo_todo,
            || true,
            |_| true,
        );
        // The files are `p01..p10` then `v1..v3` with times 1_000_000 to 1_000_012. Give p02 a
        // date taken later than anything, and p09 one earlier than anything.
        let mut rows = lib
            .images_in_folder(&dir, vuna_library::ImageOrder::NewestFirst)
            .unwrap();
        for row in &mut rows {
            if row.path.ends_with("p02.jpg") {
                row.meta.taken_unix = Some(2_000_000);
            }
            if row.path.ends_with("p09.jpg") {
                row.meta.taken_unix = Some(500_000);
            }
        }
        lib.upsert_image_scans(&rows).unwrap();

        let by_taken = load_folder(&lib, &dir, FolderSort::Taken, MediaKinds::ALL_VISUAL);
        let listed = names(&by_taken);
        assert_eq!(listed[0], "p02.jpg", "taken last of all, so first");
        assert_eq!(listed[12], "p09.jpg", "taken before all, so last");
        // The videos sit among the photos by their file times: v3 is the newest file of all.
        assert_eq!(&listed[1..4], ["v3.mp4", "v2.mp4", "v1.mp4"]);
        assert_eq!(listed[4], "p10.jpg");

        // Videos only: date taken is the newest first (nothing has a date).
        let videos = load_folder(&lib, &dir, FolderSort::Newest, MediaKinds::VIDEO);
        assert_eq!(names(&videos), ["v3.mp4", "v2.mp4", "v1.mp4"]);
        // Name order does not look at dates at all.
        let by_name = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&by_name)[1], "p02.jpg");
    }

    #[test]
    fn a_folder_of_one_kind_shows_that_kind_whatever_the_chip_says() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        // Only photos, with the chip on videos: the photos are listed, and the scan has work.
        let dir = photo_folder(&root, 5, 0);
        for chip in [MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL] {
            let data = load_folder(&lib, &dir, FolderSort::Name, chip);
            assert_eq!(data.present, MediaKinds::IMAGE, "{chip:?}");
            assert_eq!(names(&data).len(), 5, "{chip:?}");
            assert!(data.page_videos.iter().all(|e| e.kind == EntryKind::Photo));
            assert_eq!(data.photo_hint, 0);
            assert_eq!(data.photo_todo.len(), 5);
        }
        // A stored length order has nothing to go by in a folder of photos.
        let by_length = load_folder(&lib, &dir, FolderSort::Length, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&by_length).len(), 5);
        // Only videos, with the chip on photos: the videos are listed.
        let tmp2 = tempfile::tempdir().unwrap();
        let root2 = canonical(tmp2.path());
        let lib2 = Library::open(&root2.join("library.sqlite3")).unwrap();
        let dir2 = photo_folder(&root2, 0, 3);
        for chip in [MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL] {
            let data = load_folder(&lib2, &dir2, FolderSort::Name, chip);
            assert_eq!(data.present, MediaKinds::VIDEO, "{chip:?}");
            assert_eq!(names(&data), ["v1.mp4", "v2.mp4", "v3.mp4"], "{chip:?}");
        }
        // A folder with both follows the chip, and one with neither is as empty as the chip.
        let tmp3 = tempfile::tempdir().unwrap();
        let root3 = canonical(tmp3.path());
        let lib3 = Library::open(&root3.join("library.sqlite3")).unwrap();
        let both = photo_folder(&root3, 2, 2);
        let photos = load_folder(&lib3, &both, FolderSort::Name, MediaKinds::IMAGE);
        assert_eq!(photos.present, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&photos), ["p01.jpg", "p02.jpg"]);
        let empty = root3.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let none = load_folder(&lib3, &empty, FolderSort::Name, MediaKinds::VIDEO);
        assert!(none.present.is_empty() && none.page_videos.is_empty());
    }

    #[test]
    fn a_folder_page_lists_its_audio_beside_the_videos_and_photos() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        // Only songs (and an audiobook): every chip lists them, as cards of their own.
        let album = root.join("album");
        std::fs::create_dir_all(&album).unwrap();
        for name in ["02 two.mp3", "01 one.flac", "book.m4b", "notes.txt"] {
            std::fs::write(album.join(name), b"x").unwrap();
        }
        for chip in [MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL] {
            let data = load_folder(&lib, &album, FolderSort::Name, chip);
            assert_eq!(data.present, MediaKinds::AUDIO, "{chip:?}");
            assert_eq!(
                names(&data),
                ["01 one.flac", "02 two.mp3", "book.m4b"],
                "{chip:?}"
            );
            assert!(data.page_videos.iter().all(|e| e.kind == EntryKind::Audio));
            assert_eq!(
                data.page_videos
                    .iter()
                    .map(|e| e.spoken)
                    .collect::<Vec<_>>(),
                [false, false, true]
            );
        }
        // Songs beside videos: both, in one name order.
        let mixed = photo_folder(&root, 0, 2);
        std::fs::write(mixed.join("u song.mp3"), b"x").unwrap();
        let data = load_folder(&lib, &mixed, FolderSort::Name, MediaKinds::IMAGE);
        assert_eq!(names(&data), ["u song.mp3", "v1.mp4", "v2.mp4"]);
        // All three: "everything" lists the songs, a chosen kind only that kind.
        std::fs::write(mixed.join("p.jpg"), b"x").unwrap();
        let every = load_folder(&lib, &mixed, FolderSort::Name, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&every), ["p.jpg", "u song.mp3", "v1.mp4", "v2.mp4"]);
        let videos = load_folder(&lib, &mixed, FolderSort::Name, MediaKinds::VIDEO);
        assert_eq!(names(&videos), ["v1.mp4", "v2.mp4"]);
        // The parent lists the folder of songs as a tile that counts them.
        let parent = load_folder(&lib, &root, FolderSort::Name, MediaKinds::ALL_VISUAL);
        let tile = parent
            .page_folders
            .iter()
            .find(|f| f.path == album)
            .expect("the folder of songs is a tile");
        assert_eq!((tile.videos, tile.photos, tile.songs), (0, 0, 3));
    }

    #[test]
    fn a_folder_of_one_kind_lists_the_subfolders_of_every_kind() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        // The folder holds a video of its own and a subfolder that holds only photos: both
        // kinds are present (below counts), the chip decides, and the photo folder stays
        // listed.
        std::fs::write(root.join("own.mp4"), b"x").unwrap();
        let pics = photo_folder(&root, 3, 0);
        let page = Page::Folder(root.clone());
        let data = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::IMAGE);
        assert_eq!(data.present, MediaKinds::ALL_VISUAL);
        assert!(data.present_complete);
        assert!(names(&data).is_empty(), "the chip is on photos");
        assert_eq!(data.page_folders.len(), 1);
        assert_eq!(data.page_folders[0].path, pics);
        let all = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&all), ["own.mp4"]);
    }

    #[test]
    fn songs_in_the_folders_below_earn_the_audio_chip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        // Videos and photos of the folder's own, an album two levels down, and a folder of
        // photos beside it.
        let top = root.join("Media");
        let album = top.join("Music/Album");
        std::fs::create_dir_all(&album).unwrap();
        for name in ["v.mp4", "p.jpg"] {
            std::fs::write(top.join(name), b"x").unwrap();
        }
        for name in ["01 one.mp3", "02 two.flac"] {
            std::fs::write(album.join(name), b"x").unwrap();
        }
        let pics = photo_folder(&top, 2, 0);
        let page = Page::Folder(top.clone());
        let all = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        assert_eq!(all.present, MediaKinds::EVERYTHING);
        assert!(all.present_complete);
        assert_eq!(names(&all), ["p.jpg", "v.mp4"]);
        assert_eq!(all.page_folders.len(), 2);
        // Audio: none of the folder's own files, the album as the one tile, and the folder of
        // photos counted in the note, not an empty page.
        let audio = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::AUDIO);
        assert_eq!(
            MediaKinds::AUDIO.effective(audio.present, audio.present_complete),
            MediaKinds::AUDIO
        );
        assert!(names(&audio).is_empty());
        assert_eq!(tile_names(&audio), ["Music/Album"]);
        assert_eq!(audio.hidden_tiles, 1);
        assert!(audio.page_folders.iter().all(|t| t.path != pics));

        // A folder of videos with the songs below it holds two kinds: the chips are offered.
        let videos = root.join("Clips");
        std::fs::create_dir_all(videos.join("Soundtrack")).unwrap();
        std::fs::write(videos.join("a.mp4"), b"x").unwrap();
        std::fs::write(videos.join("Soundtrack/s.mp3"), b"x").unwrap();
        let data = HomeData::load(
            &lib,
            &Page::Folder(videos.clone()),
            FolderSort::Name,
            true,
            MediaKinds::ALL_VISUAL,
        );
        assert_eq!(data.present, MediaKinds::VIDEO.union(MediaKinds::AUDIO));
        assert_eq!(data.present.kind_count(), 2);
    }

    /// `input` of photos beside `output` of videos, files either directly in them or one level
    /// further (`nested`), under a root with no files of its own.
    fn input_and_output(root: &Path, nested: bool) -> PathBuf {
        let top = root.join("ROOT");
        std::fs::create_dir_all(top.join("input")).unwrap();
        for i in 1..=4 {
            std::fs::write(top.join("input").join(format!("p{i}.jpg")), b"x").unwrap();
        }
        let out = if nested {
            top.join("output/2024")
        } else {
            top.join("output")
        };
        std::fs::create_dir_all(&out).unwrap();
        for i in 1..=3 {
            std::fs::write(out.join(format!("v{i}.mp4")), b"x").unwrap();
        }
        top
    }

    fn tile_names(data: &HomeData) -> Vec<String> {
        data.page_folders
            .iter()
            .map(|t| t.name.replace(" / ", "/"))
            .collect()
    }

    #[test]
    fn a_root_holding_photos_in_one_folder_and_videos_in_another_offers_both_chips() {
        for nested in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = canonical(tmp.path());
            let lib = Library::open(&root.join("library.sqlite3")).unwrap();
            let top = input_and_output(&root, nested);
            let page = Page::Folder(top.clone());
            let out_name = if nested { "output/2024" } else { "output" };
            for (chip, tiles) in [
                (MediaKinds::ALL_VISUAL, vec!["input", out_name]),
                (MediaKinds::IMAGE, vec!["input"]),
                (MediaKinds::VIDEO, vec![out_name]),
            ] {
                let data = HomeData::load(&lib, &page, FolderSort::Name, true, chip);
                assert_eq!(data.present, MediaKinds::ALL_VISUAL, "{nested} {chip:?}");
                assert!(data.present_complete);
                assert_eq!(tile_names(&data), tiles, "{nested} {chip:?}");
                assert_eq!(
                    chip.effective(data.present, data.present_complete),
                    chip,
                    "the chip is honoured where both kinds are below"
                );
            }
            // The tiles say what each holds, even when the files are one level deeper.
            let data = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
            assert_eq!(data.page_folders[0].below, Some((0, 4)));
            assert_eq!(data.page_folders[1].below, Some((3, 0)));
            // With the tidy setting off every folder is listed, whatever the chip says.
            let off = HomeData::load(&lib, &page, FolderSort::Name, false, MediaKinds::IMAGE);
            assert_eq!(tile_names(&off), ["input", "output"]);
        }
    }

    #[test]
    fn a_page_says_how_many_tiles_the_kind_chip_hides() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let top = input_and_output(&root, false);
        let page = Page::Folder(top);
        let hidden = |chip, tidy| {
            let d = HomeData::load(&lib, &page, FolderSort::Name, tidy, chip);
            (d.hidden_tiles, d.hidden_tiles_kind)
        };
        // The note names what the chip shows: "Hiding 1 folder without photos".
        assert_eq!(hidden(MediaKinds::IMAGE, true), (1, MediaKinds::IMAGE));
        assert_eq!(hidden(MediaKinds::VIDEO, true), (1, MediaKinds::VIDEO));
        assert_eq!(hidden(MediaKinds::ALL_VISUAL, true).0, 0);
        // Without the tidy setting every folder is a tile, so the chip hides none.
        assert_eq!(hidden(MediaKinds::IMAGE, false).0, 0);
    }

    #[test]
    fn a_huge_folder_comes_as_its_head_first_and_then_whole_in_the_same_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let dir = root.join("big");
        std::fs::create_dir_all(&dir).unwrap();
        let total = HEAD_FROM + 100;
        for i in 0..total {
            let name = if i % 10 == 0 {
                format!("clip_{i:05}.mp4")
            } else {
                format!("img_{i:05}.jpg")
            };
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let page = Page::Folder(dir.clone());
        let chip = MediaKinds::ALL_VISUAL;
        let head = HomeData::load_head(&lib, &page, FolderSort::Name, true, chip);
        assert_eq!(head.partial, Some(total));
        assert_eq!(head.page_videos.len(), HEAD_ITEMS);
        assert!(
            head.photo_todo.is_empty(),
            "the rest is scanned with the whole listing"
        );
        let whole = HomeData::load_with(&lib, &page, FolderSort::Name, true, chip, false);
        assert_eq!(whole.partial, None);
        assert_eq!(whole.page_videos.len(), total);
        assert_eq!(whole.photo_todo.len(), total - total.div_ceil(10));
        // The head is exactly the first of the whole.
        assert_eq!(names(&head), names(&whole)[..HEAD_ITEMS].to_vec());
        assert!(
            head.page_videos
                .iter()
                .all(|e| e.kind == EntryKind::Video || e.photo.size == 1)
        );
        // A page in another order, or a small folder, comes whole at once.
        let by_date = HomeData::load_head(&lib, &page, FolderSort::Taken, true, chip);
        assert_eq!(by_date.partial, None);
        assert_eq!(by_date.page_videos.len(), total);
        let small = root.join("small");
        std::fs::create_dir_all(&small).unwrap();
        std::fs::write(small.join("a.jpg"), b"x").unwrap();
        let small = HomeData::load_head(&lib, &Page::Folder(small), FolderSort::Name, true, chip);
        assert_eq!((small.partial, small.page_videos.len()), (None, 1));
    }

    #[test]
    fn scanned_photos_are_given_their_facts_only_when_the_file_is_still_the_same() {
        let mut data = HomeData::default();
        let listed = |name: &str, size, mtime| VideoEntry {
            kind: EntryKind::Photo,
            photo: PhotoFacts::listed(size, mtime),
            ..VideoEntry::bare(Path::new(&format!("/p/{name}")))
        };
        data.page_videos = vec![
            listed("a.jpg", 10, 1),
            listed("b.jpg", 20, 2),
            listed("c.jpg", 30, 3),
        ];
        let found = |name: &str, size, mtime| crate::photo::scan::Scanned {
            path: PathBuf::from(format!("/p/{name}")),
            facts: PhotoFacts {
                width: 640,
                height: 480,
                scanned: true,
                ..PhotoFacts::listed(size, mtime)
            },
        };
        let at = |path: &Path| data_rows(path);
        fn data_rows(path: &Path) -> Option<usize> {
            ["a.jpg", "b.jpg", "c.jpg"]
                .iter()
                .position(|n| path.ends_with(n))
        }
        let rows = data.apply_scanned(
            &[
                found("a.jpg", 10, 1),
                // The file changed after the listing: not this one's facts.
                found("b.jpg", 21, 2),
                found("c.jpg", 30, 3),
                // Not in the list at all.
                found("z.jpg", 1, 1),
            ],
            at,
        );
        assert_eq!(rows, vec![0, 2]);
        assert_eq!(data.page_videos[0].photo.width, 640);
        assert!(data.page_videos[0].photo.scanned);
        assert_eq!(data.page_videos[1].photo.width, 0);
        // The same result again changes nothing.
        assert!(data.apply_scanned(&[found("a.jpg", 10, 1)], at).is_empty());
    }

    /// Files added while the page is open: the list is read again and the new photos are
    /// scanned, which can end before the window has laid out the new list. Their results must
    /// still reach them, or their cards keep the guessed shape until something else changes.
    #[test]
    fn scanned_photos_the_window_has_not_placed_yet_are_found_by_their_path() {
        let mut data = HomeData::default();
        let listed = |name: &str| VideoEntry {
            kind: EntryKind::Photo,
            photo: PhotoFacts::listed(10, 1),
            ..VideoEntry::bare(Path::new(&format!("/p/{name}")))
        };
        let found = |name: &str| crate::photo::scan::Scanned {
            path: PathBuf::from(format!("/p/{name}")),
            facts: PhotoFacts {
                width: 1920,
                height: 1080,
                scanned: true,
                ..PhotoFacts::listed(10, 1)
            },
        };
        // The new list, with b.jpg and d.jpg added.
        data.page_videos = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"].map(listed).to_vec();
        // Where the window still places the photos: the old list of a and c.
        let old_rows = |path: &Path| ["a.jpg", "c.jpg"].iter().position(|n| path.ends_with(n));
        let rows = data.apply_scanned(&[found("b.jpg"), found("c.jpg"), found("d.jpg")], old_rows);
        // c.jpg was row 1 of the old list and is row 2 now; b and d were in no row.
        assert_eq!(rows, vec![1, 2, 3]);
        for e in &data.page_videos[1..] {
            assert_eq!(
                (e.photo.width, e.photo.height),
                (1920, 1080),
                "{:?}",
                e.path
            );
        }
        assert_eq!(data.page_videos[0].photo.width, 0);
    }

    #[test]
    fn a_patch_holds_only_while_nothing_else_changed() {
        let mut data = HomeData {
            version: 5,
            ..HomeData::default()
        };
        assert_eq!(data.patch_since(5), None);
        data.bump_rows(vec![3]);
        data.bump_rows_relayout(vec![4]);
        assert_eq!(data.version, 7);
        assert_eq!(data.patch_since(5), Some(&[3, 4][..]));
        assert!(data.patch.relayout);
        // A window that is further on or behind gets a full rebuild.
        assert_eq!(data.patch_since(6), None);
        assert_eq!(data.patch_since(4), None);
        // Another change in between voids it.
        data.version += 1;
        assert_eq!(data.patch_since(5), None);
        data.bump_rows(vec![9]);
        assert_eq!(data.patch_since(8), Some(&[9][..]));
        assert!(!data.patch.relayout);
    }

    #[test]
    fn a_root_whose_videos_all_lie_deeper_shows_them_whatever_the_stored_chip_is() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let top = root.join("output");
        std::fs::create_dir_all(top.join("2024")).unwrap();
        std::fs::write(top.join("2024/a.mp4"), b"x").unwrap();
        let page = Page::Folder(top.clone());
        for chip in [MediaKinds::IMAGE, MediaKinds::VIDEO, MediaKinds::ALL_VISUAL] {
            let data = HomeData::load(&lib, &page, FolderSort::Name, true, chip);
            // One kind below, so no chips, and the tile leads on: not an empty page.
            assert_eq!(data.present, MediaKinds::VIDEO, "{chip:?}");
            assert_eq!(
                chip.effective(data.present, data.present_complete),
                MediaKinds::VIDEO
            );
            assert_eq!(tile_names(&data), ["2024"], "{chip:?}");
            assert_eq!(data.page_folders[0].below, Some((1, 0)));
        }
    }

    #[test]
    fn folders_not_yet_looked_at_are_listed_not_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let top = input_and_output(&canonical(tmp.path()), false);
        // A deadline that has passed leaves every folder unknown, and unknown is shown.
        let chains = media_tree::page_entries(&top, true, MediaKinds::IMAGE, Instant::now());
        assert_eq!(chains.len(), 2);
    }

    /// How long the page of a big tree takes: `VUNA_TIME_DIR=/some/tree cargo test -p vuna-app
    /// --release page_of_a_big_tree -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_the_page_of_a_big_tree() {
        let Some(dir) = std::env::var_os("VUNA_TIME_DIR") else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let page = Page::Folder(canonical(Path::new(&dir)));
        let began = Instant::now();
        let data = HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        println!(
            "{} tiles, {} read, {} files in {:?}",
            data.page_folders.len(),
            data.page_folders.iter().filter(|f| f.counted).count(),
            data.page_videos.len(),
            began.elapsed()
        );
    }

    #[test]
    fn a_videos_only_page_the_side_panel_and_the_search_list_no_photo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let dir = photo_folder(&root, 4, 2);
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let data = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::VIDEO);
        assert_eq!(names(&data), ["v1.mp4", "v2.mp4"]);
        // The hint knows how many photos it leaves out.
        assert!(data.photo_todo.is_empty() && data.photo_hint == 4);
        assert_eq!(data.present, MediaKinds::ALL_VISUAL);
        // The side panel's list and the search index know no photo.
        assert!(
            crate::folder::videos_in(&dir)
                .iter()
                .all(|p| p.extension().is_some_and(|e| e == "mp4"))
        );
        let found = crate::search::find_all(&lib, "p0", std::slice::from_ref(&root));
        assert!(
            found
                .files
                .iter()
                .all(|f| f.extension().is_some_and(|e| e == "mp4"))
                && found.known.is_empty()
        );
        // Even a photo the library knows (it was viewed) is not a search result or a history
        // row: photos are for the pages that ask for them (D-109).
        lib.record_view_image(&dir.join("p01.jpg")).unwrap();
        let found = crate::search::find_all(&lib, "p01", std::slice::from_ref(&root));
        assert!(found.known.is_empty() && found.files.is_empty());
        assert!(lib.history(10, 0).unwrap().is_empty());
    }

    #[test]
    fn a_listing_of_many_photos_is_one_read_and_one_query() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let dir = root.join("many");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3000 {
            std::fs::write(dir.join(format!("P_{i:04}.jpg")), b"x").unwrap();
        }
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let started = Instant::now();
        let data = load_folder(&lib, &dir, FolderSort::Name, MediaKinds::IMAGE);
        let took = started.elapsed();
        assert_eq!(data.page_videos.len(), 3000);
        assert_eq!(data.photo_todo.len(), 3000);
        eprintln!("listing 3000 photos took {took:?}");
        // The listing does no work per file beyond a stat, so it stays far from a second.
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        // The page only holds numbers for the photos: no file was opened.
        assert!(
            data.page_videos
                .iter()
                .all(|e| e.media.is_none() && e.thumbnail.is_none())
        );
    }

    fn star(lib: &Library, n: u128, path: &Path, photo: bool) {
        let id = MediaId::v1(5000 + n as u64, n);
        if photo {
            lib.remember_path_kind(vuna_library::StoredKind::Image, &id, path)
                .unwrap();
        } else {
            lib.record_open(&id, path, "", None).unwrap();
        }
        lib.set_favorite(&id, true).unwrap();
    }

    #[test]
    fn the_favorites_page_lists_photos_with_videos_and_offers_chips_only_for_both() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let names = ["a.mp4", "b.jpg", "c.mp4", "d.png"];
        for name in names {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        for (n, name) in names.iter().enumerate() {
            star(&lib, n as u128, &root.join(name), !name.ends_with(".mp4"));
        }
        let load = |chip| HomeData::load(&lib, &Page::Favorites, FolderSort::Name, true, chip);
        let all = load(MediaKinds::ALL_VISUAL);
        let listed: Vec<String> = all.page_videos.iter().map(|e| file_name(&e.path)).collect();
        assert_eq!(listed, ["d.png", "c.mp4", "b.jpg", "a.mp4"]);
        assert_eq!(all.favorite_kinds, MediaKinds::ALL_VISUAL);
        assert_eq!(
            all.page_videos.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [
                EntryKind::Photo,
                EntryKind::Video,
                EntryKind::Photo,
                EntryKind::Video
            ]
        );
        // A chip narrows the list; the chips themselves still see both kinds.
        let photos = load(MediaKinds::IMAGE);
        assert_eq!(photos.page_videos.len(), 2);
        assert_eq!(photos.favorite_kinds, MediaKinds::ALL_VISUAL);
        let videos = load(MediaKinds::VIDEO);
        assert!(
            videos
                .page_videos
                .iter()
                .all(|e| e.kind == EntryKind::Video)
        );
        // The stars of the cards come from the paths.
        assert!(all.favorites.has(&root.join("b.jpg")));
        // The Library page's strip mixes them too, and counts both.
        let library = HomeData::load(
            &lib,
            &Page::Library,
            FolderSort::Name,
            true,
            MediaKinds::VIDEO,
        );
        assert_eq!(library.favorites_total, 4);
        assert_eq!(library.page_videos.len(), 4);
        // With only photos starred the page offers no chips.
        for name in ["a.mp4", "c.mp4"] {
            let id = lib.favorites_at(&root.join(name)).unwrap();
            lib.set_favorite(&id[0], false).unwrap();
        }
        let only = load(MediaKinds::VIDEO);
        assert_eq!(only.favorite_kinds, MediaKinds::IMAGE);
        assert_eq!(only.page_videos.len(), 2);
    }

    #[test]
    fn the_favorites_overview_holds_a_few_of_each_section_and_the_pages_hold_all() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let count = OVERVIEW_CARDS + 6;
        for n in 0..count {
            let path = root.join(format!("v{n:02}.mp4"));
            std::fs::write(&path, b"x").unwrap();
            star(&lib, n as u128, &path, false);
            let scene = root.join(format!("s{n:02}.mp4"));
            std::fs::write(&scene, b"x").unwrap();
            let id = MediaId::v1(1, 1000 + n as u128);
            lib.record_open(&id, &scene, "", None).unwrap();
            lib.add_favorite_scene(&id, 1.0, None).unwrap();
        }
        let load = |page: &Page| {
            HomeData::load(&lib, page, FolderSort::Name, true, MediaKinds::ALL_VISUAL)
        };
        let overview = load(&Page::Favorites);
        assert_eq!(overview.favorites_whole, Some(OVERVIEW_CARDS));
        assert_eq!(overview.page_videos.len(), 2 * OVERVIEW_CARDS);
        assert_eq!(overview.favorites_counts, (count, count));
        let videos = load(&Page::FavoriteVideos);
        assert_eq!(videos.page_videos.len(), count);
        assert!(
            videos
                .page_videos
                .iter()
                .all(|e| file_name(&e.path).starts_with('v'))
        );
        let scenes = load(&Page::FavoriteScenes);
        assert_eq!(scenes.page_videos.len(), count);
        assert!(
            scenes
                .page_videos
                .iter()
                .all(|e| file_name(&e.path).starts_with('s'))
        );
        // The three pages are the favorites tab, whatever the page.
        assert_eq!(Page::FavoriteScenes.browse_kind(), BrowseKind::Favorites);
        assert_eq!(Page::from_nav(11), Page::FavoriteVideos);
        assert_eq!(Page::from_nav(12), Page::FavoriteScenes);
    }

    #[test]
    fn tagged_files_share_folder_sorting_and_filter_every_media_kind() {
        use vuna_library::StoredKind;
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        for (n, name, kind) in [
            (1, "v10.mp4", StoredKind::Video),
            (2, "v2.mp4", StoredKind::Video),
            (3, "photo.jpg", StoredKind::Image),
            (4, "song.mp3", StoredKind::Audio),
        ] {
            let path = root.join(name);
            std::fs::write(&path, vec![b'x'; n as usize]).unwrap();
            lib.add_tag(kind, &MediaId::v1(1, n), &path, "trip")
                .unwrap();
        }
        let load = |sort, kinds| HomeData::load(&lib, &Page::Tag("trip".into()), sort, true, kinds);
        let names = |data: &HomeData| {
            data.page_videos
                .iter()
                .map(|e| file_name(&e.path))
                .collect::<Vec<_>>()
        };
        let all = load(FolderSort::Name, MediaKinds::ALL_VISUAL);
        assert_eq!(all.favorite_kinds, MediaKinds::EVERYTHING);
        assert_eq!(names(&all), ["photo.jpg", "song.mp3", "v2.mp4", "v10.mp4"]);
        assert_eq!(
            names(&load(FolderSort::NameDesc, MediaKinds::VIDEO)),
            ["v10.mp4", "v2.mp4"]
        );
        assert_eq!(
            names(&load(FolderSort::Name, MediaKinds::IMAGE)),
            ["photo.jpg"]
        );
        assert_eq!(
            names(&load(FolderSort::Name, MediaKinds::AUDIO)),
            ["song.mp3"]
        );
        let mut shuffled = load(FolderSort::Name, MediaKinds::ALL_VISUAL);
        shuffled.shuffle_list(Path::new("\0tag tools test"));
        let mut shuffled_names = names(&shuffled);
        shuffled_names.sort();
        let mut expected = names(&all);
        expected.sort();
        assert_eq!(shuffled_names, expected);
    }

    #[test]
    fn a_shuffled_list_keeps_every_video_and_its_order_until_the_next_press() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        for n in 0..12u128 {
            let path = root.join(format!("v{n:02}.mp4"));
            std::fs::write(&path, b"x").unwrap();
            star(&lib, n, &path, false);
        }
        let key = PathBuf::from("\0test-list shuffle");
        let names = |data: &HomeData| -> Vec<String> {
            data.page_videos
                .iter()
                .map(|e| file_name(&e.path))
                .collect()
        };
        let load = || {
            let mut data = HomeData::load(
                &lib,
                &Page::FavoriteVideos,
                FolderSort::Name,
                true,
                MediaKinds::VIDEO,
            );
            data.shuffle_list(&key);
            data
        };
        let plain = {
            HomeData::load(
                &lib,
                &Page::FavoriteVideos,
                FolderSort::Name,
                true,
                MediaKinds::VIDEO,
            )
        };
        let first = names(&load());
        let mut sorted = first.clone();
        sorted.sort();
        let mut all = names(&plain);
        all.sort();
        assert_eq!(sorted, all);
        // Read again (a thumbnail came in): the same order.
        assert_eq!(names(&load()), first);
        // Another press: another order.
        crate::shuffle::reshuffle_list(&key);
        assert_ne!(names(&load()), first);
        crate::shuffle::drop_list(&key);
    }

    #[test]
    fn the_favorites_entry_opens_with_both_kinds() {
        assert_eq!(Page::kinds_of_nav(3), MediaKinds::ALL_VISUAL);
        assert_eq!(Page::kinds_of_nav(9), MediaKinds::IMAGE);
        assert_eq!(Page::kinds_of_nav(1), MediaKinds::VIDEO);
    }
}
