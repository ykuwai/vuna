//! What the Music page lists (D-083): the songs of the library's `audio_scan` table grouped into
//! albums and artists, the spoken audio with how far it was heard, and the orders and the filter
//! the page offers. Everything here is a pure function of the rows the library gave, so the page
//! builds it on a worker and the tests build it from made-up rows.
//!
//! Albums and artists are grouped as the library groups them: by the album artist, else the
//! artist ([`AudioEntry::group_artist`]), and an album is the songs of one such artist that name
//! the same album. A song without an album name belongs to no album.

use std::cmp::Ordering;
use std::path::PathBuf;
use vuna_audio::mood::Mood;
use vuna_core::MediaId;
use vuna_library::{AudioEntry, AudioScope, Library};

/// One song (or one spoken file), with the keys it is sorted and filtered by worked out once.
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub path: PathBuf,
    pub media: MediaId,
    /// The title from the tags, else the file name.
    pub title: String,
    /// The artist of the track ("" when the tags name none).
    pub artist: String,
    /// "" when the song is on no album.
    pub album: String,
    /// What albums and artists are grouped by: the album artist, else the artist.
    pub group: String,
    pub genre: String,
    pub year: Option<i32>,
    pub disc: Option<u32>,
    pub track: Option<u32>,
    /// Seconds, when the tags or the file said.
    pub duration: Option<f64>,
    /// The file's modification time (ns): what "Recently added" goes by.
    pub added: i64,
    pub spoken: bool,
    /// The file holds a picture (its copy is in the cover cache).
    pub has_cover: bool,
    /// The main hue of the song's generated picture (its album's, see `Mood::from_tags`).
    pub hue: f32,
    key_title: String,
    key_artist: String,
    key_album: String,
    key_group: String,
}

impl Song {
    pub fn from_entry(e: &AudioEntry) -> Song {
        let m = &e.meta;
        let text = |s: &Option<String>| s.as_deref().map(str::trim).unwrap_or("").to_owned();
        let title = e.title();
        let artist = text(&m.artist);
        let album = text(&m.album);
        let group = e.group_artist().trim().to_owned();
        let genre = text(&m.genre);
        let hue = Mood::from_tags(&title, &artist, &album, &genre, m.year, m.spoken).hue;
        Song {
            hue,
            key_title: fold(&title),
            key_artist: fold(&artist),
            key_album: fold(&album),
            key_group: fold(&group),
            path: e.path.clone(),
            media: m.media.clone(),
            title,
            artist,
            album,
            group,
            genre,
            year: m.year,
            disc: m.disc_no,
            track: m.track_no,
            duration: m.duration.filter(|d| d.is_finite() && *d >= 0.0),
            added: e.mtime_ns,
            spoken: m.spoken,
            has_cover: m.has_embedded_cover,
        }
    }

    /// Every term of `terms` (folded) is in the title, the artist, the album or the album
    /// artist.
    fn matches(&self, terms: &[String]) -> bool {
        terms.iter().all(|t| {
            self.key_title.contains(t.as_str())
                || self.key_artist.contains(t.as_str())
                || self.key_album.contains(t.as_str())
                || self.key_group.contains(t.as_str())
        })
    }
}

/// Lower case, for comparing and searching without regard to case.
fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// The words of a filter, folded. An empty filter has none and lets everything through.
pub fn terms(filter: &str) -> Vec<String> {
    filter.split_whitespace().map(fold).collect()
}

/// The order of an album: disc, then track number (a song without one counts as 0, as the
/// library orders them), then title and path.
pub fn album_order(a: &Song, b: &Song) -> Ordering {
    a.disc
        .unwrap_or(0)
        .cmp(&b.disc.unwrap_or(0))
        .then(a.track.unwrap_or(0).cmp(&b.track.unwrap_or(0)))
        .then_with(|| a.key_title.cmp(&b.key_title))
        .then_with(|| a.path.cmp(&b.path))
}

/// A name that is empty sorts after the others ("Unknown artist" goes last).
fn named_cmp(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => a.cmp(b),
    }
}

/// How the Songs view is ordered. The number is the page's chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SongSort {
    #[default]
    Title,
    Artist,
    Album,
    /// Newest file first.
    Recent,
}

impl SongSort {
    pub fn from_code(code: i32) -> SongSort {
        match code {
            1 => SongSort::Artist,
            2 => SongSort::Album,
            3 => SongSort::Recent,
            _ => SongSort::Title,
        }
    }

    pub fn code(self) -> i32 {
        self as i32
    }

    /// Every order ends on the album order, so the songs of an album stay together and in
    /// their order wherever the first keys tie.
    pub fn cmp(self, a: &Song, b: &Song) -> Ordering {
        let album = || {
            named_cmp(&a.key_group, &b.key_group)
                .then_with(|| named_cmp(&a.key_album, &b.key_album))
                .then_with(|| album_order(a, b))
        };
        match self {
            SongSort::Title => a
                .key_title
                .cmp(&b.key_title)
                .then_with(|| named_cmp(&a.key_artist, &b.key_artist))
                .then_with(album),
            SongSort::Artist => named_cmp(&a.key_artist, &b.key_artist).then_with(album),
            SongSort::Album => named_cmp(&a.key_album, &b.key_album)
                .then_with(|| named_cmp(&a.key_group, &b.key_group))
                .then_with(|| album_order(a, b)),
            SongSort::Recent => b.added.cmp(&a.added).then_with(album),
        }
    }
}

/// An album: the songs of one group artist that name the same album.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumInfo {
    /// The album artist, else the artist ("" when the tags name neither).
    pub artist: String,
    pub title: String,
    /// Indices into [`Catalog::songs`], in album order.
    pub songs: Vec<usize>,
    /// The sum of the known lengths, seconds.
    pub duration: f64,
    /// The latest year a track gives.
    pub year: Option<i32>,
    /// The first song in album order: where the folder (and a folder cover) is.
    pub first_path: PathBuf,
    /// The first song in album order whose file holds a picture: the album's cover.
    pub cover_media: Option<MediaId>,
    /// The generated picture of an album without a cover, the one its first song's
    /// now-playing view shows.
    pub mood: Mood,
    key_title: String,
    key_artist: String,
}

impl AlbumInfo {
    fn matches(&self, terms: &[String]) -> bool {
        terms
            .iter()
            .all(|t| self.key_title.contains(t.as_str()) || self.key_artist.contains(t.as_str()))
    }
}

/// An artist: the group artist of some music.
#[derive(Debug, Clone, PartialEq)]
pub struct ArtistInfo {
    /// "" for the songs whose tags name nobody.
    pub name: String,
    pub albums: usize,
    pub songs: usize,
    key: String,
}

/// A spoken file (podcast, audiobook) and where it was left.
#[derive(Debug, Clone, PartialEq)]
pub struct SpokenInfo {
    pub song: Song,
    /// Seconds heard, 0 when never opened.
    pub position: f64,
}

impl SpokenInfo {
    /// How far it was heard, 0..1 (0 when its length is not known).
    pub fn progress(&self) -> f32 {
        match self.song.duration {
            Some(d) if d > 0.0 => (self.position / d).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }

    /// Where an open goes on, not started, or heard to the end: by the rule the open follows
    /// (`vuna_core::audio_plan`), so "Continue" always continues.
    pub fn state(&self) -> vuna_core::SpokenProgress {
        vuna_core::spoken_progress(self.position, self.song.duration)
    }

    /// Started and not finished: "Continue" rather than "Play".
    pub fn in_progress(&self) -> bool {
        self.state() == vuna_core::SpokenProgress::InProgress
    }

    /// Heard to the end: "Played".
    pub fn finished(&self) -> bool {
        self.state() == vuna_core::SpokenProgress::Finished
    }
}

/// Everything the Music page lists.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    /// The music, in the library's order (artist, album, album order).
    pub songs: Vec<Song>,
    /// By artist, then title.
    pub albums: Vec<AlbumInfo>,
    /// By name, the songs without an artist last.
    pub artists: Vec<ArtistInfo>,
    /// Spoken audio: the ones in progress first, most recently changed file first.
    pub spoken: Vec<SpokenInfo>,
}

impl Catalog {
    /// Reads the library. Blocking: call it on a worker.
    pub fn load(lib: &Library) -> Catalog {
        let music = lib.songs(AudioScope::Music).unwrap_or_else(|e| {
            tracing::warn!("music page: songs: {e}");
            Vec::new()
        });
        // Where each was left, in one query rather than one per file.
        let positions = lib.spoken_positions().unwrap_or_else(|e| {
            tracing::warn!("music page: spoken positions: {e}");
            Default::default()
        });
        let spoken: Vec<(AudioEntry, f64)> = lib
            .songs(AudioScope::Spoken)
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let at = positions
                    .get(&e.meta.media)
                    .copied()
                    .filter(|p| p.is_finite() && *p > 0.0)
                    .unwrap_or(0.0);
                (e, at)
            })
            .collect();
        Catalog::build(&music, &spoken)
    }

    /// Groups `music` (in the library's order) into albums and artists, and lists `spoken`
    /// with the positions they were left at.
    pub fn build(music: &[AudioEntry], spoken: &[(AudioEntry, f64)]) -> Catalog {
        let songs: Vec<Song> = music
            .iter()
            .filter(|e| !e.meta.spoken)
            .map(Song::from_entry)
            .collect();

        // Albums: by (group, album), in the order first met; sorted after.
        let mut index: std::collections::HashMap<(String, String), usize> = Default::default();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, s) in songs.iter().enumerate() {
            if s.album.is_empty() {
                continue;
            }
            let key = (s.group.clone(), s.album.clone());
            let at = *index.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[at].push(i);
        }
        let mut albums: Vec<AlbumInfo> = groups
            .into_iter()
            .map(|mut members| {
                members.sort_by(|&a, &b| album_order(&songs[a], &songs[b]));
                let first = &songs[members[0]];
                let artist = first.group.clone();
                let title = first.album.clone();
                AlbumInfo {
                    duration: members.iter().filter_map(|&i| songs[i].duration).sum(),
                    year: members.iter().filter_map(|&i| songs[i].year).max(),
                    first_path: first.path.clone(),
                    cover_media: members
                        .iter()
                        .map(|&i| &songs[i])
                        .find(|s| s.has_cover)
                        .map(|s| s.media.clone()),
                    mood: Mood::from_tags(
                        &first.title,
                        &first.artist,
                        &first.album,
                        &first.genre,
                        first.year,
                        false,
                    ),
                    key_title: fold(&title),
                    key_artist: fold(&artist),
                    artist,
                    title,
                    songs: members,
                }
            })
            .collect();
        albums.sort_by(|a, b| {
            named_cmp(&a.key_artist, &b.key_artist).then_with(|| a.key_title.cmp(&b.key_title))
        });

        // Artists: by group artist.
        let mut by_artist: std::collections::BTreeMap<(bool, String, String), ArtistInfo> =
            Default::default();
        for s in &songs {
            let a = by_artist
                .entry((s.group.is_empty(), s.key_group.clone(), s.group.clone()))
                .or_insert_with(|| ArtistInfo {
                    name: s.group.clone(),
                    albums: 0,
                    songs: 0,
                    key: s.key_group.clone(),
                });
            a.songs += 1;
        }
        for album in &albums {
            if let Some(a) = by_artist.get_mut(&(
                album.artist.is_empty(),
                album.key_artist.clone(),
                album.artist.clone(),
            )) {
                a.albums += 1;
            }
        }
        let artists = by_artist.into_values().collect();

        let mut spoken: Vec<SpokenInfo> = spoken
            .iter()
            .map(|(e, at)| SpokenInfo {
                song: Song::from_entry(e),
                position: *at,
            })
            .collect();
        spoken.sort_by(|a, b| {
            b.in_progress()
                .cmp(&a.in_progress())
                .then(b.song.added.cmp(&a.song.added))
                .then_with(|| a.song.key_title.cmp(&b.song.key_title))
        });

        Catalog {
            songs,
            albums,
            artists,
            spoken,
        }
    }

    /// Nothing at all was found: no music and no spoken audio.
    pub fn is_empty(&self) -> bool {
        self.songs.is_empty() && self.spoken.is_empty()
    }

    /// The songs of the Songs view: those the filter lets through, in `sort`.
    pub fn song_list(&self, sort: SongSort, filter: &str) -> Vec<usize> {
        let terms = terms(filter);
        let mut list: Vec<usize> = (0..self.songs.len())
            .filter(|&i| self.songs[i].matches(&terms))
            .collect();
        list.sort_by(|&a, &b| sort.cmp(&self.songs[a], &self.songs[b]));
        list
    }

    /// The albums the filter lets through (by title or artist), in their order.
    pub fn album_list(&self, filter: &str) -> Vec<usize> {
        let terms = terms(filter);
        (0..self.albums.len())
            .filter(|&i| self.albums[i].matches(&terms))
            .collect()
    }

    /// The artists the filter lets through, in their order.
    pub fn artist_list(&self, filter: &str) -> Vec<usize> {
        let terms = terms(filter);
        (0..self.artists.len())
            .filter(|&i| {
                terms
                    .iter()
                    .all(|t| self.artists[i].key.contains(t.as_str()))
            })
            .collect()
    }

    /// The spoken files the filter lets through, in their order.
    pub fn spoken_list(&self, filter: &str) -> Vec<usize> {
        let terms = terms(filter);
        (0..self.spoken.len())
            .filter(|&i| self.spoken[i].song.matches(&terms))
            .collect()
    }

    /// The album `title` of `artist`, if there is one.
    pub fn album(&self, artist: &str, title: &str) -> Option<usize> {
        self.albums
            .iter()
            .position(|a| a.artist == artist && a.title == title)
    }

    /// An artist's albums (indices into `albums`, in their order) and songs: the albums' songs
    /// album by album, then the songs on no album by title.
    pub fn artist_detail(&self, artist: &str) -> (Vec<usize>, Vec<usize>) {
        let albums: Vec<usize> = (0..self.albums.len())
            .filter(|&i| self.albums[i].artist == artist)
            .collect();
        let mut songs: Vec<usize> = albums
            .iter()
            .flat_map(|&a| self.albums[a].songs.iter().copied())
            .collect();
        let mut loose: Vec<usize> = (0..self.songs.len())
            .filter(|&i| self.songs[i].group == artist && self.songs[i].album.is_empty())
            .collect();
        loose.sort_by(|&a, &b| SongSort::Title.cmp(&self.songs[a], &self.songs[b]));
        songs.extend(loose);
        (albums, songs)
    }

    /// The total length of `songs`, seconds. Only the tests ask for it so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn length_of(&self, songs: &[usize]) -> f64 {
        songs.iter().filter_map(|&i| self.songs[i].duration).sum()
    }
}

/// Whole minutes of a length in seconds, at least 1 for anything that has a length: what an
/// album's header says ("52 min", "1 hr 12 min").
pub fn minutes(seconds: f64) -> i32 {
    if !(seconds.is_finite() && seconds > 0.0) {
        return 0;
    }
    ((seconds / 60.0).round() as i32).max(1)
}

/// The length of a song as the list shows it ("3:45"), empty when unknown.
pub fn clock(seconds: Option<f64>) -> String {
    seconds
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| vuna_core::Clock(s.round()).to_string())
        .unwrap_or_default()
}

/// When to read the library again for the page. `shown` is the scan generation of the rows on
/// screen (`None` before the first read), `now` the current one, `since` how long ago the last
/// read began. While a scan is writing rows the generation rises every hundred songs: the page
/// follows at most every [`RELOAD_EVERY`], not at every step.
pub fn wants_reload(shown: Option<u64>, now: u64, since: std::time::Duration) -> bool {
    match shown {
        None => true,
        Some(g) => g != now && since >= RELOAD_EVERY,
    }
}

/// See [`wants_reload`].
pub const RELOAD_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_library::AudioMeta;

    struct S<'a> {
        path: &'a str,
        title: Option<&'a str>,
        artist: Option<&'a str>,
        album_artist: Option<&'a str>,
        album: Option<&'a str>,
        disc: Option<u32>,
        track: Option<u32>,
        duration: Option<f64>,
        year: Option<i32>,
        added: i64,
        cover: bool,
    }

    const BASE: S<'static> = S {
        path: "/m/x.mp3",
        title: None,
        artist: None,
        album_artist: None,
        album: None,
        disc: None,
        track: None,
        duration: Some(180.0),
        year: None,
        added: 0,
        cover: false,
    };

    fn entry(s: S<'_>) -> AudioEntry {
        let n = s.path.len() as u64 * 7919 + s.added as u64;
        let mut meta = AudioMeta::new(MediaId::v1(n, n as u128 ^ 0xabc));
        meta.title = s.title.map(str::to_owned);
        meta.artist = s.artist.map(str::to_owned);
        meta.album_artist = s.album_artist.map(str::to_owned);
        meta.album = s.album.map(str::to_owned);
        meta.disc_no = s.disc;
        meta.track_no = s.track;
        meta.duration = s.duration;
        meta.year = s.year;
        meta.has_embedded_cover = s.cover;
        AudioEntry {
            path: PathBuf::from(s.path),
            size: 1,
            mtime_ns: s.added,
            meta,
        }
    }

    fn library() -> Vec<AudioEntry> {
        vec![
            entry(S {
                path: "/m/a/02.mp3",
                title: Some("Second"),
                artist: Some("Band"),
                album: Some("Blue"),
                track: Some(2),
                year: Some(2001),
                added: 5,
                cover: true,
                ..BASE
            }),
            entry(S {
                path: "/m/a/01.mp3",
                title: Some("first"),
                artist: Some("Band"),
                album: Some("Blue"),
                track: Some(1),
                duration: Some(200.0),
                year: Some(1999),
                added: 4,
                ..BASE
            }),
            entry(S {
                path: "/m/a/d2.mp3",
                title: Some("Again"),
                artist: Some("Band"),
                album: Some("Blue"),
                disc: Some(2),
                track: Some(1),
                duration: None,
                added: 3,
                ..BASE
            }),
            // A compilation: the album artist groups it.
            entry(S {
                path: "/m/c/1.mp3",
                title: Some("Zebra"),
                artist: Some("Guest"),
                album_artist: Some("Various"),
                album: Some("Hits"),
                track: Some(1),
                added: 9,
                ..BASE
            }),
            entry(S {
                path: "/m/c/2.mp3",
                title: Some("apple"),
                artist: Some("Band"),
                album_artist: Some("Various"),
                album: Some("Hits"),
                track: Some(2),
                added: 8,
                ..BASE
            }),
            // On no album, and one with no tags at all.
            entry(S {
                path: "/m/loose.mp3",
                title: Some("Loose"),
                artist: Some("Band"),
                added: 1,
                ..BASE
            }),
            entry(S {
                path: "/m/untagged song.mp3",
                added: 2,
                ..BASE
            }),
        ]
    }

    fn titles(c: &Catalog, list: &[usize]) -> Vec<String> {
        list.iter().map(|&i| c.songs[i].title.clone()).collect()
    }

    #[test]
    fn songs_are_grouped_into_albums_by_album_artist() {
        let c = Catalog::build(&library(), &[]);
        let albums: Vec<(&str, &str, usize)> = c
            .albums
            .iter()
            .map(|a| (a.artist.as_str(), a.title.as_str(), a.songs.len()))
            .collect();
        assert_eq!(albums, [("Band", "Blue", 3), ("Various", "Hits", 2)]);
        let blue = &c.albums[0];
        assert_eq!(blue.duration, 380.0, "the unknown length counts as nothing");
        assert_eq!(blue.year, Some(2001));
        assert_eq!(blue.first_path, PathBuf::from("/m/a/01.mp3"));
        assert_eq!(blue.cover_media, Some(c.songs[0].media.clone()));
        assert_eq!(c.albums[1].cover_media, None);
        // Artists by album artist; the untagged songs last.
        let artists: Vec<(&str, usize, usize)> = c
            .artists
            .iter()
            .map(|a| (a.name.as_str(), a.albums, a.songs))
            .collect();
        assert_eq!(artists, [("Band", 1, 4), ("Various", 1, 2), ("", 0, 1)]);
    }

    #[test]
    fn an_album_lists_its_songs_by_disc_and_track() {
        let c = Catalog::build(&library(), &[]);
        let blue = c.album("Band", "Blue").unwrap();
        assert_eq!(
            titles(&c, &c.albums[blue].songs),
            ["first", "Second", "Again"]
        );
        assert_eq!(c.album("Band", "Hits"), None);
        // The album's colours are its first song's, as its now-playing view shows them.
        let first = &c.songs[c.albums[blue].songs[0]];
        let mood = Mood::from_tags(&first.title, "Band", "Blue", "", Some(1999), false);
        assert_eq!(c.albums[blue].mood, mood);
    }

    #[test]
    fn an_artist_shows_its_albums_then_its_loose_songs() {
        let c = Catalog::build(&library(), &[]);
        let (albums, songs) = c.artist_detail("Band");
        assert_eq!(albums.len(), 1);
        assert_eq!(c.albums[albums[0]].title, "Blue");
        assert_eq!(titles(&c, &songs), ["first", "Second", "Again", "Loose"]);
        // A guest on a compilation is not that artist's album.
        let (albums, songs) = c.artist_detail("Various");
        assert_eq!(albums.len(), 1);
        assert_eq!(titles(&c, &songs), ["Zebra", "apple"]);
    }

    #[test]
    fn the_four_orders_keep_albums_together() {
        let c = Catalog::build(&library(), &[]);
        let by = |s| titles(&c, &c.song_list(s, ""));
        assert_eq!(
            by(SongSort::Title),
            [
                "Again",
                "apple",
                "first",
                "Loose",
                "Second",
                "untagged song",
                "Zebra"
            ]
        );
        // By the track's artist; an album in its own order inside it, untagged last.
        assert_eq!(
            by(SongSort::Artist),
            [
                "first",
                "Second",
                "Again",
                "Loose",
                "apple",
                "Zebra",
                "untagged song"
            ]
        );
        // By album; the songs on none last.
        assert_eq!(
            by(SongSort::Album),
            [
                "first",
                "Second",
                "Again",
                "Zebra",
                "apple",
                "Loose",
                "untagged song"
            ]
        );
        assert_eq!(
            by(SongSort::Recent),
            [
                "Zebra",
                "apple",
                "Second",
                "first",
                "Again",
                "untagged song",
                "Loose"
            ]
        );
        for code in 0..4 {
            assert_eq!(SongSort::from_code(code).code(), code);
        }
        assert_eq!(SongSort::from_code(99), SongSort::Title);
    }

    #[test]
    fn the_filter_looks_at_title_artist_and_album() {
        let c = Catalog::build(&library(), &[]);
        let f = |q| titles(&c, &c.song_list(SongSort::Title, q));
        assert_eq!(f("ZEB"), ["Zebra"]);
        assert_eq!(f("various"), ["apple", "Zebra"]);
        assert_eq!(f("blue  sec"), ["Second"]);
        assert_eq!(f("guest"), ["Zebra"]);
        assert!(f("nothing like it").is_empty());
        assert_eq!(f("   ").len(), 7);
        assert_eq!(c.album_list("hit").len(), 1);
        assert_eq!(c.album_list("band").len(), 1);
        assert_eq!(c.artist_list("VAR").len(), 1);
        assert_eq!(c.artist_list("").len(), 3);
    }

    #[test]
    fn spoken_audio_shows_how_far_it_was_heard() {
        let spoken = vec![
            (
                entry(S {
                    path: "/p/ep1.mp3",
                    title: Some("Episode 1"),
                    duration: Some(1000.0),
                    added: 1,
                    ..BASE
                }),
                0.0,
            ),
            (
                entry(S {
                    path: "/p/ep2.mp3",
                    title: Some("Episode 2"),
                    duration: Some(1000.0),
                    added: 2,
                    ..BASE
                }),
                0.0,
            ),
            (
                entry(S {
                    path: "/p/book.m4b",
                    title: Some("Book"),
                    duration: Some(2000.0),
                    ..BASE
                }),
                500.0,
            ),
            (
                entry(S {
                    path: "/p/done.mp3",
                    title: Some("Done"),
                    duration: Some(100.0),
                    added: 3,
                    ..BASE
                }),
                99.5,
            ),
        ];
        let c = Catalog::build(&[], &spoken);
        assert!(!c.is_empty());
        let order: Vec<&str> = c.spoken.iter().map(|s| s.song.title.as_str()).collect();
        // The one in progress first, then the newest files.
        assert_eq!(order, ["Book", "Done", "Episode 2", "Episode 1"]);
        assert_eq!(c.spoken[0].progress(), 0.25);
        assert!(c.spoken[0].in_progress());
        assert!(!c.spoken[1].in_progress(), "heard to the end");
        assert!(c.spoken[1].finished());
        assert!(!c.spoken[2].in_progress(), "never opened");
        assert!(!c.spoken[2].finished());
        assert!(!c.spoken[0].finished());
        assert_eq!(c.spoken_list("book").len(), 1);
    }

    #[test]
    fn nothing_found_is_the_empty_state() {
        let c = Catalog::build(&[], &[]);
        assert!(c.is_empty());
        assert!(c.song_list(SongSort::Title, "").is_empty());
        assert!(c.albums.is_empty() && c.artists.is_empty());
        assert!(!Catalog::build(&library(), &[]).is_empty());
    }

    #[test]
    fn lengths_read_as_clocks_and_minutes() {
        assert_eq!(clock(Some(225.4)), "3:45");
        assert_eq!(clock(Some(3725.0)), "1:02:05");
        assert_eq!(clock(None), "");
        assert_eq!(clock(Some(f64::NAN)), "");
        assert_eq!(minutes(0.0), 0);
        assert_eq!(minutes(20.0), 1);
        assert_eq!(minutes(4320.0), 72);
        let c = Catalog::build(&library(), &[]);
        let blue = &c.albums[c.album("Band", "Blue").unwrap()];
        assert_eq!(c.length_of(&blue.songs), 380.0);
    }

    #[test]
    fn the_page_reads_again_when_the_scan_moved_on_but_not_at_every_step() {
        use std::time::Duration;
        assert!(wants_reload(None, 0, Duration::ZERO));
        assert!(!wants_reload(Some(3), 3, Duration::from_secs(60)));
        assert!(!wants_reload(Some(3), 4, Duration::from_millis(500)));
        assert!(wants_reload(Some(3), 4, RELOAD_EVERY));
    }
}
