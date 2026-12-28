//! Lyrics candidates for a song LRCLIB could not match by itself (D-083): many files name no
//! artist, or nothing at all, so `/api/get` is never asked or never matches. The music player
//! then searches LRCLIB (`/api/search`) once per song, by the tags' title and artist or by words
//! from the file's name (`vuna_audio::names`), and lists what it found in the Lyrics tab for the
//! user to pick ("歌詞の候補"). A candidate of the search made by itself that is clearly the
//! song, by its title and artist (`lrclib::auto_pick`), is applied without asking; the others
//! wait for the user, who may still change it ("Change lyrics").
//!
//! To keep the requests few, the search goes out only when the Lyrics tab is shown or the song
//! has played [`AUTO_AFTER`], never for spoken audio, a declined song or a name that is not a
//! song's, and never with the setting off. The user may search again with words of their own,
//! change lyrics LRCLIB gave, or say none of the candidates is the song; the pick (or "none") is
//! kept for the file (`lrclib::Cache::keep_pick`, by its fingerprint) and read at the next open
//! (`track::gather`).
//!
//! A build without the lookup ([`BY_HAND`], the App Store's) asks LRCLIB nothing. There the same
//! place in the Lyrics tab opens a web search in the browser and takes the lyrics the user copied
//! ([`pasted`]).
//!
//! This module holds the state and what the view shows; the window's side is
//! `app::lyrics_hunt`.

use super::track::Track;
use crate::app::App;
use crate::{AppWindow, LyricsCandidate, NowPlaying};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use vuna_audio::Lyrics;
use vuna_audio::lrclib::{Candidate, Search};

/// Lyrics are found by the user in the browser and pasted, not looked up by vuna.
pub const BY_HAND: bool = !crate::prefs::ONLINE_LYRICS;

/// The longest text taken as lyrics, in bytes.
const PASTE_MAX: usize = 200_000;

/// The song must have played this long before its candidates are searched for, unless the
/// Lyrics tab is shown first: songs skipped through ask nothing.
pub const AUTO_AFTER: f64 = 5.0;

/// Where a search stands.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    /// Nothing asked yet.
    #[default]
    Idle,
    /// This search was sent; its answer is awaited.
    Asking(Search),
    /// What it found, best first (none is an answer too).
    Found(Vec<Candidate>),
    /// No answer came (offline, an error).
    Failed,
}

/// The candidates of the music player's song.
#[derive(Debug, Default)]
pub struct Hunt {
    /// The song it is for: another song starts afresh.
    pub path: Option<PathBuf>,
    /// The search made by itself was sent (once per song).
    pub auto_sent: bool,
    /// That search: only its answer may be applied without asking (not one the user sent and
    /// then cancelled).
    pub auto_search: Option<Search>,
    /// The Lyrics tab was shown for this song.
    pub seen: bool,
    /// The user opened the candidates: over lyrics already shown ("Change lyrics"), or to
    /// search with their own words.
    pub open: bool,
    /// The words of the search field.
    pub words: String,
    pub state: State,
    /// The clipboard held no lyrics at the last "Paste lyrics".
    pub paste_failed: bool,
    /// Bumped by every pick or "none", so the view fills its lyrics again.
    pub picks: u64,
    /// Bumped by every change of the list or the words the view shows.
    pub generation: u64,
    /// The generation the view shows.
    pub shown: Cell<u64>,
    /// The words last put into the field: what the user types there is left alone until the
    /// words change here.
    pub words_shown: RefCell<String>,
}

impl Hunt {
    /// For another song: the counters go on, everything else starts again.
    pub fn restart(&mut self, path: Option<PathBuf>) {
        *self = Hunt {
            path,
            picks: self.picks.wrapping_add(1),
            generation: self.generation.wrapping_add(1),
            shown: Cell::new(self.shown.get()),
            words_shown: RefCell::new(self.words_shown.take()),
            ..Hunt::default()
        };
    }

    pub fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// The lookup made before `search` (a tagged song's `/api/get`) found the song's lyrics, so
    /// no candidates come for it: the search is no longer awaited, and "Change lyrics" or
    /// "Search lyrics…" may search again. False when another search is awaited.
    pub fn answered_by_lookup(&mut self, search: &Search) -> bool {
        if self.state != State::Asking(search.clone()) {
            return false;
        }
        self.state = State::Idle;
        self.changed();
        true
    }

    /// The candidates found, if any.
    pub fn found(&self) -> &[Candidate] {
        match &self.state {
            State::Found(found) => found,
            _ => &[],
        }
    }
}

/// What the Lyrics tab shows of the candidates (`NowPlaying.hunt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Nothing: the lyrics, or "No lyrics" alone (spoken audio, the setting off).
    Hidden = 0,
    /// "No lyrics" with a "Search lyrics…" button.
    Offer = 1,
    Searching = 2,
    List = 3,
    NoneFound = 4,
    Failed = 5,
    /// The search field alone: there were no words to start with.
    Typing = 6,
    /// The search field for the browser, and "Paste lyrics" ([`BY_HAND`]).
    ByHand = 7,
}

/// [`View`] in a build without the lookup: nothing is ever asked, so only the field is left.
fn by_hand(view: View) -> View {
    match view {
        View::Typing => View::ByHand,
        other => other,
    }
}

/// The lyrics in a text the user copied: LRC or plain. `None` for a text that is no lyrics (empty,
/// a single line such as a link, or far too long).
pub fn pasted(text: &str) -> Option<Lyrics> {
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    if lines < 2 || text.len() > PASTE_MAX {
        return None;
    }
    Some(vuna_audio::lrc::parse(text)).filter(|l| !l.is_empty())
}

/// What the Lyrics tab shows for `track` (`None` while it is being read).
pub fn view(hunt: &Hunt, track: Option<&Track>, enabled: bool) -> View {
    let Some(track) = track else {
        return View::Hidden;
    };
    if !enabled || track.spoken || (track.lyrics.is_some() && !hunt.open) {
        return View::Hidden;
    }
    if track.lyrics_declined && !hunt.open {
        return View::Offer;
    }
    match &hunt.state {
        State::Asking(_) => View::Searching,
        State::Found(found) if found.is_empty() => View::NoneFound,
        State::Found(_) => View::List,
        State::Failed => View::Failed,
        State::Idle if hunt.open => View::Typing,
        State::Idle => View::Offer,
    }
}

/// Whether the lyrics shown may be changed for other candidates: they came from LRCLIB.
pub fn can_change(hunt: &Hunt, track: Option<&Track>, enabled: bool) -> bool {
    enabled
        && !hunt.open
        && track
            .is_some_and(|t| !t.spoken && t.lyrics.as_ref().is_some_and(|l| l.source.is_lrclib()))
}

/// The search made by itself for `track`, now: when the setting is on, it was not sent yet for
/// this song, the song wants one ([`Track::auto_search`]) and the Lyrics tab is shown
/// (`seen`) or the song has played [`AUTO_AFTER`] (`played`).
pub fn auto_due(
    hunt: &Hunt,
    track: &Track,
    enabled: bool,
    seen: bool,
    played: f64,
) -> Option<Search> {
    if !enabled || hunt.auto_sent || !(seen || played >= AUTO_AFTER) {
        return None;
    }
    track.auto_search()
}

/// What "Search lyrics…" or "Change lyrics" does.
#[derive(Debug, Clone, PartialEq)]
pub enum Start {
    /// Sends this search.
    Send(Search),
    /// Shows the search field with these words and sends nothing: the user sends them, or
    /// others, themselves (a file that may be no song, whose name its words come from).
    Show(String),
    /// Shows the search field, empty: there are no words to start with.
    Type,
}

/// What "Search lyrics…" or "Change lyrics" does for `track`: the words of the field (else the
/// song's own, [`Track::search_words`]) are sent when they may go out unseen
/// ([`Track::words_may_go_unseen`]), else only shown.
pub fn start(hunt: &Hunt, track: &Track) -> Start {
    let words = Some(hunt.words.trim())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .or_else(|| track.search_words());
    let Some(words) = words else {
        return Start::Type;
    };
    if !track.words_may_go_unseen() {
        return Start::Show(words);
    }
    match Search::text(&words, track.duration) {
        Some(search) => Start::Send(search),
        None => Start::Type,
    }
}

/// The callbacks of the candidates in the Lyrics tab.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let np = ui.global::<NowPlaying>();
    // Made while the window lays out, maybe inside a sync: the app is asked just after.
    let a = app.clone();
    np.on_lyrics_shown(move || {
        let a = a.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if let Ok(app) = a.try_borrow() {
                app.music_lyrics_shown();
            }
        });
    });
    let with = |f: fn(&mut App)| {
        let a = app.clone();
        move || {
            if let Ok(mut app) = a.try_borrow_mut() {
                f(&mut app);
            }
        }
    };
    np.on_hunt_start(with(App::music_hunt_start));
    np.on_hunt_paste(with(App::music_hunt_paste));
    np.on_hunt_none(with(App::music_hunt_none));
    np.on_hunt_cancel(with(App::music_hunt_cancel));
    let a = app.clone();
    np.on_hunt_search(move |words| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.music_hunt_search(&words);
        }
    });
    let a = app.clone();
    np.on_hunt_pick(move |i| {
        if let (Ok(mut app), Ok(i)) = (a.try_borrow_mut(), usize::try_from(i)) {
            app.music_hunt_pick(i);
        }
    });
}

/// A length as the list shows it: "3:41".
fn length_text(duration: Option<f64>) -> SharedString {
    duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| vuna_core::Clock(d).to_string())
        .unwrap_or_default()
        .into()
}

/// Puts the candidates' state into the view. Called from every sync of the window, after
/// `nowplaying::sync`; sets only what changed.
pub fn show(ui: &AppWindow, hunt: &Hunt, track: Option<&Track>, enabled: bool) {
    let np = ui.global::<NowPlaying>();
    let view = if BY_HAND {
        by_hand(view(hunt, track, true))
    } else {
        view(hunt, track, enabled)
    } as i32;
    if np.get_hunt() != view {
        np.set_hunt(view);
    }
    let change = can_change(hunt, track, enabled || BY_HAND);
    if np.get_can_change_lyrics() != change {
        np.set_can_change_lyrics(change);
    }
    let changing = hunt.open && track.is_some_and(|t| t.lyrics.is_some());
    if np.get_changing_lyrics() != changing {
        np.set_changing_lyrics(changing);
    }
    if hunt.shown.get() == hunt.generation {
        return;
    }
    hunt.shown.set(hunt.generation);
    if *hunt.words_shown.borrow() != hunt.words {
        hunt.words_shown.replace(hunt.words.clone());
        np.set_hunt_words(hunt.words.as_str().into());
    }
    np.set_hunt_paste_failed(hunt.paste_failed);
    let rows: Vec<LyricsCandidate> = hunt
        .found()
        .iter()
        .map(|c| LyricsCandidate {
            title: c.track.as_str().into(),
            artist: c.artist.as_str().into(),
            album: c.album.as_str().into(),
            length: length_text(c.duration),
            synced: c.synced(),
        })
        .collect();
    np.set_candidates(ModelRc::new(VecModel::from(rows)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::online::query_for;
    use crate::music::track::{FoundLyrics, LyricsSource};
    use vuna_audio::mood::Mood;
    use vuna_audio::names::from_file_name;

    fn track(file: &str, title: Option<&str>, artist: Option<&str>) -> Track {
        Track {
            title: title.map(str::to_owned),
            artist: artist.map(str::to_owned),
            album: None,
            group: None,
            spoken: false,
            duration: Some(200.0),
            cover: None,
            cover_pixels: None,
            lyrics: None,
            lyrics_declined: false,
            name_guess: from_file_name(file),
            heard: true,
            mood: Mood::from_tags("", "", "", "", None, false),
        }
    }

    #[test]
    fn copied_lyrics_are_told_from_other_texts() {
        let synced = pasted("[00:01.00]One\r\n[00:02.50]Two").unwrap();
        assert_eq!(synced.synced.unwrap().len(), 2);
        let plain = pasted("One\n\nTwo\n").unwrap();
        assert!(plain.synced.is_none() && plain.plain.is_some());
        assert_eq!(pasted(""), None);
        assert_eq!(pasted("https://example.com/song\n"), None);
        assert_eq!(pasted(&"la la\n".repeat(PASTE_MAX)), None);
    }

    #[test]
    fn without_the_lookup_the_lyrics_are_pasted() {
        let t = track("Coldplay - Yellow.mp3", None, None);
        let mut h = Hunt::default();
        assert_eq!(by_hand(view(&h, Some(&t), true)), View::Offer);
        h.open = true;
        assert_eq!(by_hand(view(&h, Some(&t), true)), View::ByHand);
    }

    fn words(t: &Track) -> Option<String> {
        t.auto_search().map(|s| s.words())
    }

    #[test]
    fn a_song_without_an_artist_is_searched_by_its_name() {
        // No tags: the file's name.
        let t = track("Coldplay - Yellow (Official Video).mp3", None, None);
        assert_eq!(words(&t).as_deref(), Some("Coldplay Yellow"));
        // A title only: the title, with the file's artist.
        let t = track("Coldplay - Yellow.mp3", Some("Yellow"), None);
        assert_eq!(words(&t).as_deref(), Some("Coldplay Yellow"));
        let t = track("01 Yellow.mp3", Some("Yellow"), Some("Unknown Artist"));
        assert_eq!(words(&t).as_deref(), Some("Yellow"));
        // An artist only.
        let t = track("01 夜に駆ける.flac", None, Some("YOASOBI"));
        assert_eq!(words(&t).as_deref(), Some("YOASOBI 夜に駆ける"));
        // Both tags (the lookup missed): by title and artist.
        let t = track("x.mp3", Some("Yellow"), Some("Coldplay"));
        let s = t.auto_search().unwrap();
        assert!(matches!(s.by, vuna_audio::lrclib::SearchBy::Fields { .. }));
        assert_eq!(s.duration, Some(200));
    }

    #[test]
    fn a_karaoke_file_is_matched_by_its_tags_else_its_name() {
        use vuna_audio::lrclib::{Candidate, auto_pick};
        let cand = |id: u64, track: &str, artist: &str, duration: f64| Candidate {
            id,
            track: track.to_owned(),
            artist: artist.to_owned(),
            album: String::new(),
            duration: Some(duration),
            lyrics: vuna_audio::lrc::parse("[00:01.00]Words"),
        };
        let found = vec![
            cand(1, "Undead", "Hollywood Undead", 183.0),
            cand(2, "アンデッド", "YOASOBI", 182.0),
        ];
        let mut named = track("YOASOBI - アンデッド (Off Vocal).m4a", None, None);
        named.duration = Some(184.0);
        let w = named.wanted().unwrap();
        assert_eq!(w.artist.as_deref(), Some("YOASOBI"));
        assert_eq!(auto_pick(&found, &w), Some(1));
        let mut tagged = track("x.m4a", Some("アンデッド (Off Vocal)"), Some("YOASOBI"));
        tagged.duration = Some(184.0);
        assert_eq!(auto_pick(&found, &tagged.wanted().unwrap()), Some(1));
        // A name that is no song's names nothing to match.
        assert_eq!(track("IMG_1234.m4a", None, None).wanted(), None);
    }

    #[test]
    fn junk_names_spoken_audio_and_songs_with_lyrics_are_not_searched() {
        for file in [
            "IMG_1234.m4a",
            "New Recording 3.m4a",
            "録音 2023-05-01.m4a",
            "0001.mp3",
        ] {
            assert_eq!(words(&track(file, None, None)), None, "{file}");
            // A placeholder title is no better.
            assert_eq!(words(&track(file, Some("Track 01"), None)), None, "{file}");
        }
        let mut talk = track("Coldplay - Yellow.mp3", None, None);
        talk.spoken = true;
        assert_eq!(talk.auto_search(), None);
        let mut has = track("Coldplay - Yellow.mp3", None, None);
        has.lyrics = Some(FoundLyrics {
            source: LyricsSource::Embedded,
            lyrics: vuna_audio::lrc::parse("[00:01.00]Mine"),
        });
        assert_eq!(has.auto_search(), None);
        let mut declined = track("Coldplay - Yellow.mp3", None, None);
        declined.lyrics_declined = true;
        assert_eq!(declined.auto_search(), None);
        assert!(!declined.wants_online_lyrics());
        // Not listened to yet (it may be a renamed voice memo): its name is not sent, but a
        // song tagged with a title and an artist is searched by them.
        let mut unheard = track("Call with Dr Sato.m4a", None, None);
        unheard.heard = false;
        assert_eq!(unheard.auto_search(), None);
        let mut tagged = track("x.m4a", Some("Yellow"), Some("Coldplay"));
        tagged.heard = false;
        assert!(tagged.auto_search().is_some());
    }

    #[test]
    fn titles_a_recorder_gave_are_never_sent() {
        for title in [
            "New Recording 3",
            "録音 2023-05-01",
            "IMG_1234",
            "REC_20230501_101010",
            "2023-05-01 録音",
        ] {
            // Not looked up at the open, not searched for by itself, no words for the field.
            let t = track("IMG_1234.m4a", Some(title), Some("Coldplay"));
            assert_eq!(t.lyrics_query(), None, "{title}");
            assert!(!t.wants_online_lyrics(), "{title}");
            assert_eq!(query_for(&t, true), None, "{title}");
            let t = track("New Recording 3.m4a", Some(title), None);
            assert_eq!(t.auto_search(), None, "{title}");
            assert_eq!(t.search_words(), None, "{title}");
        }
        // An artist a recorder gave is no artist.
        let t = track("x.m4a", Some("Yellow"), Some("REC_20230501"));
        assert_eq!(t.lyrics_query(), None);
        assert_eq!(words(&t).as_deref(), Some("Yellow"));
    }

    #[test]
    fn search_lyrics_sends_the_words_of_a_file_that_may_be_no_song_only_once_seen() {
        let hunt = Hunt::default();
        // Heard as music: the words of its name go out.
        let t = track("Coldplay - Yellow.mp3", None, None);
        let Start::Send(search) = start(&hunt, &t) else {
            panic!("sent");
        };
        assert_eq!(search.words(), "Coldplay Yellow");
        // Not heard (a renamed voice memo, not listened to yet): shown, not sent.
        let mut unheard = track("Call with Dr Sato.m4a", None, None);
        unheard.heard = false;
        assert_eq!(
            start(&hunt, &unheard),
            Start::Show("Call with Dr Sato".to_owned())
        );
        // Words already in the field are shown as they are.
        let typed = Hunt {
            words: "Dr Sato".to_owned(),
            ..Hunt::default()
        };
        assert_eq!(start(&typed, &unheard), Start::Show("Dr Sato".to_owned()));
        // A title alone in the tags is no better.
        let mut titled = track("x.m4a", Some("Weekly sync"), None);
        titled.heard = false;
        assert_eq!(start(&hunt, &titled), Start::Show("Weekly sync".to_owned()));
        // Tagged with a title and an artist: sent.
        let mut tagged = track("x.m4a", Some("Yellow"), Some("Coldplay"));
        tagged.heard = false;
        assert!(matches!(start(&hunt, &tagged), Start::Send(_)));
        // A recorder's name gives no words at all.
        let mut memo = track("New Recording 3.m4a", Some("New Recording 3"), None);
        memo.heard = false;
        assert_eq!(start(&hunt, &memo), Start::Type);
    }

    #[test]
    fn songs_and_artists_named_by_a_number_are_still_looked_up() {
        let t = track("01 1979.mp3", Some("1979"), Some("The Smashing Pumpkins"));
        assert!(t.wants_online_lyrics());
        assert_eq!(t.lyrics_query().unwrap().title, "1979");
        let t = track("x.mp3", Some("Down"), Some("311"));
        assert!(t.wants_online_lyrics());
        assert_eq!(t.lyrics_query().unwrap().artist, "311");
        let t = track("x.mp3", Some("Zoom"), Some("Fat Larry's Band"));
        assert!(t.wants_online_lyrics());
    }

    #[test]
    fn the_search_waits_for_the_lyrics_tab_or_a_few_seconds() {
        let t = track("Coldplay - Yellow.mp3", None, None);
        let mut hunt = Hunt::default();
        assert_eq!(auto_due(&hunt, &t, true, false, 1.0), None);
        assert!(auto_due(&hunt, &t, true, false, AUTO_AFTER).is_some());
        assert!(auto_due(&hunt, &t, true, true, 0.0).is_some());
        // The setting off: never.
        assert_eq!(auto_due(&hunt, &t, false, true, 100.0), None);
        // Once per song.
        hunt.auto_sent = true;
        assert_eq!(auto_due(&hunt, &t, true, true, 100.0), None);
        hunt.restart(Some(PathBuf::from("/b.mp3")));
        assert!(auto_due(&hunt, &t, true, true, 100.0).is_some());
    }

    #[test]
    fn lyrics_found_by_the_lookup_end_the_wait_for_candidates() {
        let t = track("x.mp3", Some("Yellow"), Some("Coldplay"));
        let search = t.auto_search().unwrap();
        let mut hunt = Hunt {
            state: State::Asking(search.clone()),
            ..Hunt::default()
        };
        let before = hunt.generation;
        assert!(hunt.answered_by_lookup(&search));
        assert_eq!(hunt.state, State::Idle);
        assert!(hunt.generation != before);
        // Lyrics shown, then "Change lyrics": the view is no longer stuck on Searching.
        let mut sung = t.clone();
        sung.lyrics = Some(FoundLyrics {
            source: LyricsSource::Online,
            lyrics: vuna_audio::lrc::parse("[00:01.00]Words"),
        });
        hunt.open = true;
        assert_eq!(view(&hunt, Some(&sung), true), View::Typing);
        // Another search awaited is left alone.
        let other = Search::text("Coldplay Fix You", None).unwrap();
        hunt.state = State::Asking(other.clone());
        assert!(!hunt.answered_by_lookup(&search));
        assert_eq!(hunt.state, State::Asking(other));
    }

    #[test]
    fn what_the_lyrics_tab_shows() {
        let t = track("Coldplay - Yellow.mp3", None, None);
        let mut hunt = Hunt::default();
        assert_eq!(view(&hunt, None, true), View::Hidden);
        assert_eq!(view(&hunt, Some(&t), true), View::Offer);
        assert_eq!(view(&hunt, Some(&t), false), View::Hidden);
        hunt.state = State::Asking(t.auto_search().unwrap());
        assert_eq!(view(&hunt, Some(&t), true), View::Searching);
        hunt.state = State::Found(Vec::new());
        assert_eq!(view(&hunt, Some(&t), true), View::NoneFound);
        hunt.state = State::Failed;
        assert_eq!(view(&hunt, Some(&t), true), View::Failed);
        hunt.state = State::Idle;
        hunt.open = true;
        assert_eq!(view(&hunt, Some(&t), true), View::Typing);
        // Lyrics shown: the candidates only when the user asked, and the change offered only
        // for LRCLIB's.
        let mut sung = t.clone();
        sung.lyrics = Some(FoundLyrics {
            source: LyricsSource::Online,
            lyrics: vuna_audio::lrc::parse("[00:01.00]Words"),
        });
        hunt.open = false;
        assert_eq!(view(&hunt, Some(&sung), true), View::Hidden);
        assert!(can_change(&hunt, Some(&sung), true));
        assert!(!can_change(&hunt, Some(&sung), false));
        sung.lyrics.as_mut().unwrap().source = LyricsSource::Sidecar;
        assert!(!can_change(&hunt, Some(&sung), true));
        // Declined: offered again, not searched.
        let mut declined = t.clone();
        declined.lyrics_declined = true;
        hunt.state = State::Found(Vec::new());
        assert_eq!(view(&hunt, Some(&declined), true), View::Offer);
        // Spoken audio: never.
        let mut talk = t;
        talk.spoken = true;
        assert_eq!(view(&hunt, Some(&talk), true), View::Hidden);
    }
}
