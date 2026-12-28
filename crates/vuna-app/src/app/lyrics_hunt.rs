//! The window's side of lyrics candidates (`music::hunt`, D-083): the search made by itself
//! once the Lyrics tab is shown or the song has played a few seconds, the user's own searches,
//! and their pick or "None of these", put into the song and kept for the file.

use super::{App, notify};
use crate::music::hunt::{self, Hunt, State};
use crate::music::online::{self, Ask, Candidates, Job};
use crate::music::track::{FoundLyrics, LyricsSource};
use slint::ComponentHandle;
use std::time::SystemTime;
use vuna_audio::lrclib::{Candidate, Pick, Query, Search};
use vuna_core::MediaId;

impl App {
    /// Follows the music player's song: another song starts afresh, and the search made by
    /// itself goes out when it is due ([`hunt::auto_due`]). Then the view is set. Called from
    /// every sync of the window.
    pub(super) fn music_hunt_sync(&self) {
        let enabled = self.online_lyrics_enabled();
        let ui = self.ui();
        let mut h = self.music.hunt.borrow_mut();
        let Some(tab) = self.music_tab() else {
            if h.path.is_some() {
                h.restart(None);
            }
            hunt::show(&ui, &h, None, enabled);
            return;
        };
        if h.path != tab.path {
            h.restart(tab.path.clone());
        }
        // Switched off while a search was out: the worker dropped it; switched on again, the
        // song may be searched for again.
        if !enabled && matches!(h.state, State::Asking(_)) {
            h.state = State::Idle;
            h.auto_sent = false;
            h.changed();
        }
        let track = tab.audio.as_deref().filter(|_| tab.opening.is_none());
        if let Some(track) = track {
            // The field starts with the words a search would use.
            if h.state == State::Idle
                && !h.open
                && h.words.is_empty()
                && let Some(words) = track.search_words()
            {
                h.words = words;
                h.changed();
            }
            let seen = h.seen
                || (self.music_page_open() && !ui.global::<crate::PlayState>().get_panel_closed());
            let played = if tab.state_is_current() {
                tab.state.position
            } else {
                0.0
            };
            if let Some(search) = hunt::auto_due(&h, track, enabled, seen, played) {
                h.auto_sent = true;
                h.auto_search = Some(search.clone());
                self.send_search(&mut h, search, track.lyrics_query());
            }
        }
        hunt::show(&ui, &h, track, enabled);
    }

    /// Sends `search` (after the lookup `get`, for a tagged song) to the lyrics worker.
    fn send_search(&self, h: &mut Hunt, search: Search, get: Option<Query>) {
        let Some((tab, Some(path))) = self.music_tab().map(|t| (t.id, t.path.clone())) else {
            return;
        };
        h.state = State::Asking(search.clone());
        h.words = search.words();
        h.changed();
        let weak = self.ui().as_weak();
        online::submit(Job {
            tab,
            path,
            ask: Ask::Search { get, search },
            sink: self.pending_lyrics.clone(),
            wake: Box::new(move || notify::tick(&weak)),
        });
    }

    /// What a search found, if it is still for the song and the search awaited.
    pub(super) fn music_candidates_found(&mut self, c: Candidates) {
        let Some(tab) = self.music_tab() else {
            return;
        };
        if tab.id != c.tab || tab.path.as_deref() != Some(c.path.as_path()) {
            return;
        }
        let mut h = self.music.hunt.borrow_mut();
        if h.state != State::Asking(c.search.clone()) {
            return;
        }
        // The search made by itself (the user did not open the candidates) for a song still
        // without lyrics: a candidate that is clearly the song is applied, first in the list
        // "Change lyrics" opens. A pick of the user's own is kept for the file; this one is not
        // (the next open finds it again in the kept search, without the network).
        let by_itself = !h.open && h.auto_search.as_ref() == Some(&c.search);
        let auto = match (&c.found, self.music.tab.as_mut()) {
            (Some(found), Some(tab)) if by_itself => tab
                .audio
                .as_deref_mut()
                .filter(|t| t.lyrics.is_none() && !t.lyrics_declined && !t.spoken)
                .and_then(|t| {
                    let i = vuna_audio::lrclib::auto_pick(found, &t.wanted()?)?;
                    t.lyrics = Some(FoundLyrics {
                        source: LyricsSource::Online,
                        lyrics: found[i].lyrics.clone(),
                    });
                    Some(i)
                }),
            _ => None,
        };
        h.state = match c.found {
            Some(mut found) => {
                if let Some(i) = auto {
                    let chosen = found.remove(i);
                    found.insert(0, chosen);
                    h.picks = h.picks.wrapping_add(1);
                }
                State::Found(found)
            }
            None => State::Failed,
        };
        h.changed();
    }

    /// The lookup made before a search found the song's lyrics: the search is no longer awaited
    /// (else the Lyrics tab said "Searching LRCLIB…" for good at the next "Change lyrics").
    pub(super) fn music_search_answered(
        &mut self,
        tab: vuna_core::TabId,
        path: &std::path::Path,
        search: &Search,
    ) {
        let Some(music) = self.music_tab() else {
            return;
        };
        if music.id != tab || music.path.as_deref() != Some(path) {
            return;
        }
        self.music.hunt.borrow_mut().answered_by_lookup(search);
    }

    /// The Lyrics tab was made: the user looks at the lyrics.
    pub(crate) fn music_lyrics_shown(&self) {
        self.music.hunt.borrow_mut().seen = true;
        self.music_hunt_sync();
    }

    /// "Search lyrics…" (no lyrics) or "Change lyrics" (LRCLIB's): the candidates open, searched
    /// for with the words of the field unless they were already. For a file that may be no song
    /// the words are only put in the field ([`hunt::start`]): nothing is sent before the user
    /// sees them and searches.
    pub(crate) fn music_hunt_start(&mut self) {
        let Some(track) = self.music_tab().and_then(|t| t.audio.as_deref()) else {
            return;
        };
        if track.spoken || !(self.online_lyrics_enabled() || hunt::BY_HAND) {
            return;
        }
        let mut h = self.music.hunt.borrow_mut();
        h.open = true;
        h.paste_failed = false;
        h.changed();
        if hunt::BY_HAND {
            drop(h);
            self.sync();
            return;
        }
        if matches!(h.state, State::Idle | State::Failed) {
            match hunt::start(&h, track) {
                hunt::Start::Send(search) => self.send_search(&mut h, search, None),
                hunt::Start::Show(words) => {
                    h.state = State::Idle;
                    h.words = words;
                }
                hunt::Start::Type => h.state = State::Idle,
            }
        }
        drop(h);
        self.sync();
    }

    /// A search with the user's words (allowed whatever the tags say).
    pub(crate) fn music_hunt_search(&mut self, words: &str) {
        if hunt::BY_HAND {
            // In the browser, on this click only.
            if !words.trim().is_empty() {
                super::play_page::open_web_search(words.trim());
            }
            return;
        }
        let Some(track) = self.music_tab().and_then(|t| t.audio.as_deref()) else {
            return;
        };
        if !self.online_lyrics_enabled() || track.spoken {
            return;
        }
        let duration = track.duration;
        let mut h = self.music.hunt.borrow_mut();
        h.open = true;
        match Search::text(words, duration) {
            Some(search) => self.send_search(&mut h, search, None),
            None => {
                h.state = State::Idle;
                h.words.clear();
                h.changed();
            }
        }
        drop(h);
        self.sync();
    }

    /// The user picked candidate `index`: its lyrics are the song's, now and at every open of
    /// the file.
    pub(crate) fn music_hunt_pick(&mut self, index: usize) {
        let chosen = self.music.hunt.borrow().found().get(index).cloned();
        if let Some(chosen) = chosen {
            self.use_lyrics(chosen);
        }
    }

    /// "Paste lyrics": the lyrics the user copied are the song's, as a picked candidate is.
    pub(crate) fn music_hunt_paste(&mut self) {
        let text = arboard::Clipboard::new()
            .and_then(|mut c| c.get_text())
            .inspect_err(|e| tracing::debug!("clipboard: {e}"))
            .unwrap_or_default();
        let Some(lyrics) = hunt::pasted(&text) else {
            let mut h = self.music.hunt.borrow_mut();
            h.paste_failed = true;
            h.changed();
            drop(h);
            self.sync();
            return;
        };
        let Some(track) = self.music_tab().and_then(|t| t.audio.as_deref()) else {
            return;
        };
        let pasted = Candidate {
            id: 0,
            track: track.title.clone().unwrap_or_default(),
            artist: track.artist.clone().unwrap_or_default(),
            album: track.album.clone().unwrap_or_default(),
            duration: track.duration,
            lyrics,
        };
        self.use_lyrics(pasted);
    }

    /// Makes `chosen` the song's lyrics and keeps it for the file.
    fn use_lyrics(&mut self, chosen: Candidate) {
        let mut h = self.music.hunt.borrow_mut();
        let Some(tab) = self.music.tab.as_mut().filter(|t| t.loaded) else {
            return;
        };
        let Some(track) = tab.audio.as_deref_mut() else {
            return;
        };
        track.lyrics = Some(FoundLyrics {
            source: LyricsSource::Picked,
            lyrics: chosen.lyrics.clone(),
        });
        track.lyrics_declined = false;
        keep_pick(tab.media.clone(), Pick::Chosen(chosen));
        h.open = false;
        h.picks = h.picks.wrapping_add(1);
        h.changed();
        drop(h);
        self.sync();
    }

    /// "None of these": the song keeps no lyrics from LRCLIB (those shown go), and is not
    /// looked up again at its next opens.
    pub(crate) fn music_hunt_none(&mut self) {
        let mut h = self.music.hunt.borrow_mut();
        let Some(tab) = self.music.tab.as_mut().filter(|t| t.loaded) else {
            return;
        };
        let Some(track) = tab.audio.as_deref_mut() else {
            return;
        };
        if track.lyrics.as_ref().is_some_and(|l| l.source.is_lrclib()) {
            track.lyrics = None;
        }
        track.lyrics_declined = true;
        keep_pick(tab.media.clone(), Pick::Declined);
        h.open = false;
        h.picks = h.picks.wrapping_add(1);
        h.changed();
        drop(h);
        self.sync();
    }

    /// "Cancel": back to the lyrics shown.
    pub(crate) fn music_hunt_cancel(&mut self) {
        let mut h = self.music.hunt.borrow_mut();
        h.open = false;
        h.changed();
        drop(h);
        self.sync();
    }
}

/// Keeps the user's pick for the file whose content is `media`, on a worker. A file without a
/// fingerprint (no library, or it could not be read) keeps it only while it plays.
fn keep_pick(media: Option<MediaId>, pick: Pick) {
    let Some(media) = media else {
        tracing::debug!("lyrics pick not kept: the file has no fingerprint");
        return;
    };
    crate::spawn::named("vuna-lyrics-pick", move || {
        let Some(cache) = crate::music::track::lyrics_cache() else {
            return;
        };
        if let Err(e) = cache.keep_pick(media.as_str(), &pick, SystemTime::now()) {
            tracing::warn!("lyrics pick {}: {e}", cache.dir().display());
        }
    });
}
