//! Lyrics from LRCLIB for a song that has none of its own (D-083): Settings, Playback, "Online
//! lyrics (LRCLIB)", on by default.
//!
//! When an open has read a song ([`super::track::gather`]) and found no lyrics in the file or
//! beside it, the tab asks [`submit`] for them. One worker thread, started at the first ask,
//! takes the asks one at a time: it reads the answer from the cache (`<cache>/lyrics/`) or asks
//! lrclib.net (8 s at most, waiting out a rate limit), and hands lyrics found to the window that
//! asked, which puts them into the tab if it still plays that song ([`applies`]).
//!
//! What is sent is the song's title, artist, album and length, with vuna's name and version as
//! the User-Agent, and nothing else. With the setting off nothing is asked: no ask is made, one
//! made before the switch is dropped by the worker, and lyrics found just before it are not
//! shown. While a rate limit is waited out the asks wait in the queue (the latest of each tab,
//! [`QUEUE_MAX`] at most) and go out after it.

use super::track::{FoundLyrics, LyricsSource, Track};
use crate::sync::MutexExt as _;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use vuna_audio::Lyrics;
use vuna_audio::lrclib::{Cache, Fetch, Lrclib, Outcome, Query, Reply};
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
        !self.prefs.borrow().online_lyrics_off
    }

    pub fn set_online_lyrics_enabled(&mut self, on: bool) {
        if self.online_lyrics_enabled() == on {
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
pub struct Done {
    pub tab: TabId,
    pub path: PathBuf,
    pub query: Query,
    pub lyrics: Lyrics,
}

/// Lyrics found, waiting for the window's next sync.
pub type Sink = Arc<Mutex<Vec<Done>>>;

/// Whether `done` is still for the tab: it shows the same file (`path`), no newer open is going
/// on (`opening`), the song still has no lyrics and is still the one asked about.
pub fn applies(path: Option<&Path>, opening: bool, audio: Option<&Track>, done: &Done) -> bool {
    path == Some(done.path.as_path())
        && !opening
        && audio
            .is_some_and(|t| t.lyrics.is_none() && t.lyrics_query().as_ref() == Some(&done.query))
}

/// Puts `done` into the song `audio` (see [`applies`] first).
pub fn put(audio: &mut Track, done: Done) {
    audio.lyrics = Some(FoundLyrics {
        source: LyricsSource::Online,
        lyrics: done.lyrics,
    });
}

/// One ask: the song, the tab and file it is for, where the answer goes and how to wake the
/// window it goes to.
pub struct Job {
    pub tab: TabId,
    pub path: PathBuf,
    pub query: Query,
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
    fn same_tab(&self, other: &Job) -> bool {
        self.tab == other.tab && Arc::ptr_eq(&self.sink, &other.sink)
    }
}

impl Queue {
    /// Adds `job`. An ask of the same tab still waiting is dropped: the tab has moved on to
    /// another song, and skipping through songs asks only about the one it stopped at.
    fn push(&self, job: Job) {
        let mut jobs = self.jobs.locked();
        jobs.retain(|j| !j.same_tab(&job));
        jobs.push_back(job);
        while jobs.len() > QUEUE_MAX {
            jobs.pop_front();
        }
        self.ready.notify_one();
    }

    /// Puts back, first in line, an ask a rate limit stopped, unless its tab has asked again
    /// meanwhile (or the queue is full).
    fn put_back(&self, job: Job) {
        let mut jobs = self.jobs.locked();
        if jobs.len() < QUEUE_MAX && !jobs.iter().any(|j| j.same_tab(&job)) {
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
    let now = Instant::now();
    match client.lookup_while(&job.query, now, SystemTime::now(), enabled) {
        Outcome::Found(lyrics) => Step::Found(Done {
            tab: job.tab,
            path: job.path.clone(),
            query: job.query.clone(),
            lyrics,
        }),
        Outcome::Later if client.blocked_until(Instant::now()).is_some() => Step::Retry,
        Outcome::None | Outcome::Later => Step::Nothing,
    }
}

static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();

/// Asks for the lyrics of `job`'s song, off the UI thread. Lyrics found go into `job.sink` and
/// `job.wake` is called; nothing comes back when there are none.
pub fn submit(job: Job) {
    if !enabled() {
        return;
    }
    let queue = QUEUE.get_or_init(|| {
        let queue = Arc::new(Queue::default());
        let q = queue.clone();
        crate::spawn::named("vuna-lyrics", move || {
            let cache = crate::png_cache::dir("lyrics").map(Cache::new);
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

    /// Counts the requests; every one is a song LRCLIB knows, or (`limited`) a rate limit.
    #[derive(Default)]
    struct Fake {
        asked: RefCell<Vec<String>>,
        limited: bool,
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<Reply, String> {
            self.asked.borrow_mut().push(url.to_owned());
            Ok(Reply {
                status: if self.limited { 429 } else { 200 },
                retry_after: None,
                body: r#"{"syncedLyrics":"[00:01.00]Hello"}"#.to_owned(),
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
            mood: Mood::from_tags("Song", "Artist", "Album", "", None, false),
        }
    }

    fn job(tab: TabId, sink: &Sink) -> Job {
        Job {
            tab,
            path: PathBuf::from("/music/song.mp3"),
            query: song().lyrics_query().unwrap(),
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
        let Step::Found(done) = run(&mut client, &job(1, &sink), &|| true) else {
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
    fn lyrics_for_a_song_no_longer_playing_are_dropped() {
        let path = PathBuf::from("/music/song.mp3");
        let done = Done {
            tab: 1,
            path: path.clone(),
            query: song().lyrics_query().unwrap(),
            lyrics: vuna_audio::lrc::parse("[00:01.00]Hello"),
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
    }
}
