//! Lyrics from LRCLIB for a song that has none of its own (D-083): Settings, Playback, "Online
//! lyrics (LRCLIB)", on by default. The copies from the App Store and the Microsoft Store never
//! ask and have no such row ([`crate::prefs::offers_online_lyrics`]).
//!
//! When an open has read a song ([`super::track::gather`]) and found no lyrics in the file or
//! beside it, the tab asks [`submit`] for them. One worker thread, started at the first ask,
//! takes the asks one at a time: it reads the answer from the cache (`<cache>/lyrics/`) or asks
//! lrclib.net (8 s at most, waiting out a rate limit), and hands lyrics found to the window that
//! asked, which puts them into the tab if it still plays that song ([`applies`]).
//!
//! What a lookup sends is the song's title, artist, album and length, with vuna's name and
//! version as the User-Agent, and nothing else. The same worker also searches for candidates
//! (`music::hunt`): by the tags' title and artist, or by words taken from the file's name or
//! typed by the user; what it finds is only offered, never applied by itself. With the setting
//! off nothing is asked: no ask is made, one made before the switch is dropped by the worker,
//! and lyrics found just before it are not shown. While a rate limit is waited out the asks
//! wait in the queue (the latest lookup and search of each tab, [`QUEUE_MAX`] at most) and go
//! out after it.

use super::track::{FoundLyrics, LyricsSource, Track};
use crate::sync::MutexExt as _;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use vuna_audio::Lyrics;
use vuna_audio::lrclib::{Candidate, Fetch, Lrclib, Outcome, Query, Reply, Search};
use vuna_core::TabId;

/// Who is asking: the app and its version, and where it lives. No user or machine in it.
pub const USER_AGENT: &str = concat!(
    "vuna/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/ykuwai/vuna)"
);

/// The longest a request may take, connection included.
const TIMEOUT: Duration = Duration::from_secs(8);

/// The largest reply read: lyrics are a few kilobytes.
const BODY_LIMIT: u64 = 1 << 20;

/// The setting, for the worker (the windows' settings live on the UI thread).
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Follows the setting: called at the start and when it changes.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

impl crate::app::App {
    /// Settings, Playback, "Online lyrics (LRCLIB)".
    pub fn online_lyrics_enabled(&self) -> bool {
        self.prefs.borrow().online_lyrics()
    }

    pub fn set_online_lyrics_enabled(&mut self, on: bool) {
        if !crate::prefs::offers_online_lyrics() || self.online_lyrics_enabled() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.online_lyrics_off = !on);
        set_enabled(on);
        crate::windows::each_ui(|ui| ui.set_online_lyrics(on));
    }
}

/// What LRCLIB is asked about `track`: only with the setting on (`enabled`), and only for a song
/// that wants it ([`Track::wants_online_lyrics`]).
pub fn query_for(track: &Track, enabled: bool) -> Option<Query> {
    if !enabled || !track.wants_online_lyrics() {
        return None;
    }
    track.lyrics_query()
}

/// Lyrics found for the song a tab was playing.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub tab: TabId,
    pub path: PathBuf,
    pub query: Query,
    pub lyrics: Lyrics,
    /// The search the lookup was made for ([`Ask::Search`] with a `get`): no candidates come for
    /// it, so the window stops waiting for them ([`super::hunt::Hunt::answered_by_lookup`]).
    pub for_search: Option<Box<Search>>,
}

/// What a search found for the song a tab was playing: the candidates, best first, or `None`
/// when no answer came (offline, an error).
#[derive(Debug, Clone, PartialEq)]
pub struct Candidates {
    pub tab: TabId,
    pub path: PathBuf,
    pub search: Search,
    pub found: Option<Vec<Candidate>>,
}

/// An answer, for the window's next sync.
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Lyrics(Found),
    Candidates(Candidates),
}

/// Answers waiting for the window's next sync.
pub type Sink = Arc<Mutex<Vec<Done>>>;

/// Whether `done` is still for the tab: it shows the same file (`path`), no newer open is going
/// on (`opening`), the song still has no lyrics (nor were they declined) and is still the one
/// asked about.
pub fn applies(path: Option<&Path>, opening: bool, audio: Option<&Track>, done: &Found) -> bool {
    path == Some(done.path.as_path())
        && !opening
        && audio.is_some_and(|t| {
            t.lyrics.is_none()
                && !t.lyrics_declined
                && t.lyrics_query().as_ref() == Some(&done.query)
        })
}

/// Puts `done` into the song `audio` (see [`applies`] first).
pub fn put(audio: &mut Track, done: Found) {
    audio.lyrics = Some(FoundLyrics {
        source: LyricsSource::Online,
        lyrics: done.lyrics,
    });
}

/// What is asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// The lyrics of a tagged song (`/api/get`), applied when found.
    Get(Query),
    /// Candidates (`/api/search`). `get`, for a tagged song, is looked up first (the cache
    /// answers when it was asked at the open): lyrics found there are applied, as a lookup's.
    Search { get: Option<Query>, search: Search },
}

/// One ask: the song, the tab and file it is for, where the answer goes and how to wake the
/// window it goes to.
pub struct Job {
    pub tab: TabId,
    pub path: PathBuf,
    pub ask: Ask,
    pub sink: Sink,
    pub wake: Box<dyn Fn() + Send>,
}

/// The most asks kept waiting (one per tab): past it the oldest is dropped.
const QUEUE_MAX: usize = 16;

/// The asks waiting for the worker.
#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

impl Job {
    /// Whether this ask makes `older`, still waiting, needless: an ask of the same tab about
    /// another song (the tab moved on: skipping through songs asks only about the one it stopped
    /// at), or of the same kind about the same song (a search typed again). A search of the song
    /// leaves its lookup waiting (the open's `/api/get` during a rate limit).
    fn supersedes(&self, older: &Job) -> bool {
        let same_tab = self.tab == older.tab && Arc::ptr_eq(&self.sink, &older.sink);
        let same_kind = matches!(
            (&self.ask, &older.ask),
            (Ask::Get(_), Ask::Get(_)) | (Ask::Search { .. }, Ask::Search { .. })
        );
        same_tab && (self.path != older.path || same_kind)
    }
}

impl Queue {
    /// Adds `job`, dropping the asks still waiting that it makes needless ([`Job::supersedes`]).
    fn push(&self, job: Job) {
        let mut jobs = self.jobs.locked();
        jobs.retain(|j| !job.supersedes(j));
        jobs.push_back(job);
        while jobs.len() > QUEUE_MAX {
            jobs.pop_front();
        }
        self.ready.notify_one();
    }

    /// Puts back, first in line, an ask a rate limit stopped, unless an ask made meanwhile makes
    /// it needless (or the queue is full).
    fn put_back(&self, job: Job) {
        let mut jobs = self.jobs.locked();
        if jobs.len() < QUEUE_MAX && !jobs.iter().any(|j| j.supersedes(&job)) {
            jobs.push_front(job);
        }
    }

    /// The next ask, waiting for one, and none before `rest_until` (a rate limit).
    fn pop(&self, rest_until: Option<Instant>) -> Job {
        let mut jobs = self.jobs.locked();
        loop {
            let now = Instant::now();
            if let Some(until) = rest_until.filter(|t| now < *t) {
                jobs = match self.ready.wait_timeout(jobs, until - now) {
                    Ok((g, _)) => g,
                    Err(e) => e.into_inner().0,
                };
                continue;
            }
            if let Some(job) = jobs.pop_front() {
                return job;
            }
            jobs = self
                .ready
                .wait(jobs)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.jobs.locked().len()
    }
}

/// What came of one ask.
#[derive(Debug, PartialEq)]
enum Step {
    Found(Done),
    /// No lyrics, no answer (offline, an error), or the setting is off.
    Nothing,
    /// A rate limit stopped it: asked again after the wait.
    Retry,
}

/// Answers one ask with `client`, unless the setting is off (`enabled`, asked again before each
/// request): then nothing is read or sent. Blocking.
fn run<F: Fetch>(client: &mut Lrclib<F>, job: &Job, enabled: &dyn Fn() -> bool) -> Step {
    if !enabled() {
        return Step::Nothing;
    }
    let (get, search): (Option<&Query>, Option<&Search>) = match &job.ask {
        Ask::Get(query) => (Some(query), None),
        Ask::Search { get, search } => (get.as_ref(), Some(search)),
    };
    let limited = |client: &Lrclib<F>| client.blocked_until(Instant::now()).is_some();
    if let Some(query) = get {
        match client.lookup_while(query, Instant::now(), SystemTime::now(), enabled) {
            Outcome::Found(lyrics) => {
                return Step::Found(Done::Lyrics(Found {
                    tab: job.tab,
                    path: job.path.clone(),
                    query: query.clone(),
                    lyrics,
                    for_search: search.cloned().map(Box::new),
                }));
            }
            Outcome::Later if limited(client) => return Step::Retry,
            Outcome::None | Outcome::Later => {}
        }
    }
    let Some(search) = search else {
        return Step::Nothing;
    };
    if !enabled() {
        return Step::Nothing;
    }
    let found = client.search_while(search, Instant::now(), SystemTime::now(), enabled);
    if found.is_none() && limited(client) {
        return Step::Retry;
    }
    Step::Found(Done::Candidates(Candidates {
        tab: job.tab,
        path: job.path.clone(),
        search: search.clone(),
        found,
    }))
}

static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();

/// Asks for the lyrics of `job`'s song, or searches for candidates, off the UI thread. Lyrics
/// or candidates found go into `job.sink` and `job.wake` is called; nothing comes back from a
/// lookup that found none.
pub fn submit(job: Job) {
    if !enabled() {
        return;
    }
    let queue = QUEUE.get_or_init(|| {
        let queue = Arc::new(Queue::default());
        let q = queue.clone();
        crate::spawn::named("vuna-lyrics", move || {
            let cache = super::track::lyrics_cache();
            let mut client = Lrclib::new(Http::new(), cache);
            loop {
                let job = q.pop(client.blocked_until(Instant::now()));
                match run(&mut client, &job, &enabled) {
                    // Switched off while it was asked: not shown.
                    Step::Found(done) if enabled() => {
                        job.sink.locked().push(done);
                        (job.wake)();
                    }
                    Step::Retry => q.put_back(job),
                    Step::Found(_) | Step::Nothing => {}
                }
            }
        });
        queue
    });
    queue.push(job);
}

/// LRCLIB over HTTPS: rustls with the ring provider, the system's certificate checks.
struct Http {
    agent: ureq::Agent,
}

impl Http {
    fn new() -> Http {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .tls_config(tls)
            .build()
            .new_agent();
        Http { agent }
    }
}

impl Fetch for Http {
    fn get(&self, url: &str) -> Result<Reply, String> {
        let mut response = self.agent.get(url).call().map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let body = response
            .body_mut()
            .with_config()
            .limit(BODY_LIMIT)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        Ok(Reply {
            status,
            retry_after,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use vuna_audio::mood::Mood;

    #[test]
    fn the_user_agent_names_the_app_and_no_one() {
        assert!(USER_AGENT.starts_with("vuna/"));
        assert!(!USER_AGENT.contains('@'), "{USER_AGENT}");
        assert!(
            !USER_AGENT.to_lowercase().contains("mailto"),
            "{USER_AGENT}"
        );
    }

    /// Counts the requests; every one is a song LRCLIB knows (a lookup, or a search finding
    /// it), or (`limited`) a rate limit; `missing`: lookups find nothing.
    #[derive(Default)]
    struct Fake {
        asked: RefCell<Vec<String>>,
        limited: bool,
        missing: bool,
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<Reply, String> {
            self.asked.borrow_mut().push(url.to_owned());
            let search = url.contains("/api/search");
            let body = if search {
                r#"[{"id":9,"trackName":"Song","artistName":"Artist","duration":201,
                    "syncedLyrics":"[00:01.00]Found"}]"#
            } else {
                r#"{"syncedLyrics":"[00:01.00]Hello"}"#
            };
            Ok(Reply {
                status: match () {
                    _ if self.limited => 429,
                    _ if self.missing && !search => 404,
                    _ => 200,
                },
                retry_after: None,
                body: body.to_owned(),
            })
        }
    }

    fn song() -> Track {
        Track {
            title: Some("Song".to_owned()),
            artist: Some("Artist".to_owned()),
            album: Some("Album".to_owned()),
            group: Some("Artist".to_owned()),
            spoken: false,
            duration: Some(201.0),
            cover: None,
            cover_pixels: None,
            lyrics: None,
            lyrics_declined: false,
            name_guess: vuna_audio::names::from_file_name("song.mp3"),
            heard: true,
            mood: Mood::from_tags("Song", "Artist", "Album", "", None, false),
        }
    }

    fn job(tab: TabId, sink: &Sink) -> Job {
        with(tab, sink, Ask::Get(song().lyrics_query().unwrap()))
    }

    fn with(tab: TabId, sink: &Sink, ask: Ask) -> Job {
        at("/music/song.mp3", tab, sink, ask)
    }

    fn at(path: &str, tab: TabId, sink: &Sink, ask: Ask) -> Job {
        Job {
            tab,
            path: PathBuf::from(path),
            ask,
            sink: sink.clone(),
            wake: Box::new(|| {}),
        }
    }

    #[test]
    fn only_a_song_without_lyrics_with_a_title_and_an_artist_is_asked_about() {
        let q = query_for(&song(), true).expect("asked");
        assert_eq!(
            (q.title.as_str(), q.artist.as_str(), q.album.as_deref()),
            ("Song", "Artist", Some("Album"))
        );
        assert_eq!(q.duration, Some(201));
        // The setting off.
        assert_eq!(query_for(&song(), false), None);
        // Lyrics of its own (a sidecar or the tags).
        let mut own = song();
        own.lyrics = Some(FoundLyrics {
            source: LyricsSource::Sidecar,
            lyrics: vuna_audio::lrc::parse("[00:01.00]Mine"),
        });
        assert_eq!(query_for(&own, true), None);
        // No artist, no title.
        let mut nameless = song();
        nameless.artist = None;
        assert_eq!(query_for(&nameless, true), None);
        let mut untitled = song();
        untitled.title = None;
        assert_eq!(query_for(&untitled, true), None);
        // A podcast or an audiobook.
        let mut talk = song();
        talk.spoken = true;
        assert_eq!(query_for(&talk, true), None);
    }

    #[test]
    fn with_the_setting_off_nothing_is_sent() {
        let sink = Sink::default();
        let mut client = Lrclib::new(Fake::default(), None);
        assert_eq!(run(&mut client, &job(1, &sink), &|| false), Step::Nothing);
        assert!(client.fetch().asked.borrow().is_empty());
        // On, the same ask is sent and answered.
        let Step::Found(Done::Lyrics(done)) = run(&mut client, &job(1, &sink), &|| true) else {
            panic!("found");
        };
        assert_eq!(done.lyrics.synced, Some(vec![(1.0, "Hello".to_owned())]));
        assert_eq!(client.fetch().asked.borrow().len(), 1);
    }

    #[test]
    fn an_ask_stopped_by_a_rate_limit_waits_for_after_it() {
        let sink = Sink::default();
        let fake = Fake {
            limited: true,
            ..Fake::default()
        };
        let mut client = Lrclib::new(fake, None);
        assert_eq!(run(&mut client, &job(1, &sink), &|| true), Step::Retry);
        assert!(client.blocked_until(Instant::now()).is_some());
        // Put back first in line, unless the tab asked again meanwhile.
        let queue = Queue::default();
        queue.push(job(2, &sink));
        queue.put_back(job(1, &sink));
        assert_eq!(queue.len(), 2);
        queue.put_back(job(2, &sink));
        assert_eq!(queue.len(), 2);
        // A wait already over does not hold the next ask back.
        assert_eq!(queue.pop(Some(Instant::now())).tab, 1);
        assert_eq!(queue.pop(None).tab, 2);
    }

    #[test]
    fn the_asks_waiting_are_bounded() {
        let sink = Sink::default();
        let queue = Queue::default();
        for tab in 0..(QUEUE_MAX as TabId + 5) {
            queue.push(job(tab, &sink));
        }
        assert_eq!(queue.len(), QUEUE_MAX);
        // The oldest went.
        assert_eq!(queue.pop(None).tab, 5);
        queue.put_back(job(100, &sink));
        assert_eq!(queue.len(), QUEUE_MAX);
        queue.put_back(job(101, &sink));
        assert_eq!(queue.len(), QUEUE_MAX);
    }

    #[test]
    fn a_tab_that_moved_on_keeps_only_its_last_ask() {
        let (a, b) = (Sink::default(), Sink::default());
        let queue = Queue::default();
        queue.push(job(1, &a));
        queue.push(job(2, &a));
        queue.push(job(1, &a));
        // The same tab id in another window is another tab.
        queue.push(job(1, &b));
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(None).tab, 2);
        let next = queue.pop(None);
        assert_eq!(next.tab, 1);
        assert!(Arc::ptr_eq(&next.sink, &a));
        assert!(Arc::ptr_eq(&queue.pop(None).sink, &b));
    }

    #[test]
    fn a_search_leaves_the_lookup_of_the_song_waiting() {
        let sink = Sink::default();
        let queue = Queue::default();
        let search = || Ask::Search {
            get: None,
            search: search("Artist Song"),
        };
        // The open's lookup waits out a rate limit; the user searches meanwhile.
        queue.push(job(1, &sink));
        queue.push(with(1, &sink, search()));
        assert_eq!(queue.len(), 2);
        assert!(matches!(queue.pop(None).ask, Ask::Get(_)));
        assert!(matches!(queue.pop(None).ask, Ask::Search { .. }));
        // A search typed again replaces the one waiting; the lookup stays.
        queue.push(job(1, &sink));
        queue.push(with(1, &sink, search()));
        queue.push(with(1, &sink, search()));
        assert_eq!(queue.len(), 2);
        // A lookup stopped by the rate limit is put back while the search waits.
        let get = queue.pop(None);
        queue.put_back(get);
        assert_eq!(queue.len(), 2);
        // Another song in the tab: both asks about the old one go.
        queue.push(at("/music/other.mp3", 1, &sink, search()));
        assert_eq!(queue.len(), 1);
        queue.put_back(job(1, &sink));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(None).path, PathBuf::from("/music/other.mp3"));
    }

    #[test]
    fn lyrics_for_a_song_no_longer_playing_are_dropped() {
        let path = PathBuf::from("/music/song.mp3");
        let done = Found {
            tab: 1,
            path: path.clone(),
            query: song().lyrics_query().unwrap(),
            lyrics: vuna_audio::lrc::parse("[00:01.00]Hello"),
            for_search: None,
        };
        let track = song();
        assert!(applies(Some(&path), false, Some(&track), &done));
        // Another song in the tab, or one being opened, or none read yet.
        assert!(!applies(
            Some(Path::new("/music/other.mp3")),
            false,
            Some(&track),
            &done
        ));
        assert!(!applies(None, false, Some(&track), &done));
        assert!(!applies(Some(&path), true, Some(&track), &done));
        assert!(!applies(Some(&path), false, None, &done));
        // The same file with other tags now (renamed in the meantime).
        let mut retagged = song();
        retagged.title = Some("Another".to_owned());
        assert!(!applies(Some(&path), false, Some(&retagged), &done));
        // Lyrics came some other way meanwhile.
        let mut has = song();
        put(&mut has, done.clone());
        assert_eq!(has.lyrics.as_ref().unwrap().source, LyricsSource::Online);
        assert!(!applies(Some(&path), false, Some(&has), &done));
        // The user declined LRCLIB's lyrics for it meanwhile.
        let mut declined = song();
        declined.lyrics_declined = true;
        assert!(!applies(Some(&path), false, Some(&declined), &done));
    }

    fn search(words: &str) -> Search {
        Search::text(words, Some(201.0)).unwrap()
    }

    #[test]
    fn a_search_brings_candidates_and_applies_nothing() {
        let sink = Sink::default();
        let mut client = Lrclib::new(Fake::default(), None);
        let ask = Ask::Search {
            get: None,
            search: search("Artist Song"),
        };
        let Step::Found(Done::Candidates(c)) = run(&mut client, &with(1, &sink, ask), &|| true)
        else {
            panic!("candidates");
        };
        let found = c.found.expect("answered");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, 9);
        assert_eq!(c.search, search("Artist Song"));
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        assert!(client.fetch().asked.borrow()[0].contains("/api/search?q=Artist%20Song"));
    }

    #[test]
    fn a_tagged_song_is_looked_up_before_it_is_searched() {
        let sink = Sink::default();
        let ask = || Ask::Search {
            get: song().lyrics_query(),
            search: song().auto_search().unwrap(),
        };
        // Found by the lookup: applied as a lookup's, no search.
        let mut client = Lrclib::new(Fake::default(), None);
        let step = run(&mut client, &with(1, &sink, ask()), &|| true);
        let Step::Found(Done::Lyrics(found)) = step else {
            panic!("{step:?}");
        };
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        // It says which search it answered, so the window stops waiting for candidates.
        assert_eq!(found.for_search, song().auto_search().map(Box::new));
        let search = song().auto_search().unwrap();
        let mut hunt = super::super::hunt::Hunt {
            state: super::super::hunt::State::Asking(search.clone()),
            ..Default::default()
        };
        assert!(hunt.answered_by_lookup(&search));
        assert_eq!(hunt.state, super::super::hunt::State::Idle);
        // A plain lookup (at the open) says none.
        let Step::Found(Done::Lyrics(plain)) = run(&mut client, &job(1, &sink), &|| true) else {
            panic!("found");
        };
        assert_eq!(plain.for_search, None);
        // Missed (with the album and length, then without): candidates.
        let fake = Fake {
            missing: true,
            ..Fake::default()
        };
        let mut client = Lrclib::new(fake, None);
        let step = run(&mut client, &with(1, &sink, ask()), &|| true);
        assert!(matches!(step, Step::Found(Done::Candidates(_))), "{step:?}");
        let asked = client.fetch().asked.borrow().clone();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(asked[2].contains("/api/search?track_name=Song&artist_name=Artist"));
    }

    #[test]
    fn with_the_setting_off_no_search_is_sent() {
        let sink = Sink::default();
        let mut client = Lrclib::new(Fake::default(), None);
        let ask = Ask::Search {
            get: song().lyrics_query(),
            search: search("Artist Song"),
        };
        assert_eq!(
            run(&mut client, &with(1, &sink, ask), &|| false),
            Step::Nothing
        );
        assert!(client.fetch().asked.borrow().is_empty());
    }

    #[test]
    fn a_search_stopped_by_a_rate_limit_waits() {
        let sink = Sink::default();
        let fake = Fake {
            limited: true,
            ..Fake::default()
        };
        let mut client = Lrclib::new(fake, None);
        let ask = Ask::Search {
            get: None,
            search: search("Artist Song"),
        };
        assert_eq!(
            run(&mut client, &with(1, &sink, ask), &|| true),
            Step::Retry
        );
    }
}
