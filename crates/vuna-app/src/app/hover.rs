//! Hover previews on Home cards (see `crate::preview`), and opening a card where its preview is.
//!
//! Like YouTube's Home: the video plays muted right away with mute and subtitle buttons in the
//! corner and a seek bar along the bottom. Hovering the bar shows a small frame of that moment
//! and its time; a click on the bar only moves the preview, a click on the picture or the title
//! opens the video for real.
//!
//! The small list rows (Home's folder sections, the side panel's "same folder" and queue) play
//! highlights with the same player instead (D-036): a couple of seconds at a few spots of the
//! video, without seek bar, mini window or buttons.

use super::App;
use crate::PreviewState;
use crate::codes::{CardKey, PanelList, Section};
use crate::preview::{Play, Preview};
use slint::{ComponentHandle, Image};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use vuna_core::Clock;
use vuna_player::{Thumbnail, Thumbnailer};

/// Width in pixels of the frames decoded for the mini window over a card's seek bar.
const MINI_WIDTH: u32 = 320;

impl App {
    /// The pointer rested on card `index` of `section` (see [`App::home_entry`]); its
    /// thumbnail is `width`×`height` logical pixels. `highlights`: a small list row, which
    /// plays a few short bits of the video instead of playing on.
    pub fn start_preview(
        &mut self,
        section: Section,
        index: usize,
        width: f32,
        height: f32,
        highlights: bool,
    ) {
        let Some(entry) = self.home_entry(section, index) else {
            return;
        };
        // A photo has nothing to play (D-112), and a song is not previewed under the pointer
        // (its card plays it in the music player).
        if entry.kind != crate::photo::EntryKind::Video {
            return;
        }
        // A pointer passing over a card is not a request to read a removable volume, except on
        // the device's own folder page or for a saved folder (D-084).
        // Nor is it one to download a file that is still in the cloud.
        if !self.device_read_allowed(&entry.path) || vuna_core::cloud::is_placeholder(&entry.path) {
            return;
        }
        if self.preview.is_none() {
            let ui = self.ui.clone();
            let dirty = self.dirty.clone();
            match Preview::new(move || super::notify::tick_if_clean(&dirty, &ui)) {
                Ok(p) => self.preview = Some(p),
                Err(e) => {
                    tracing::warn!("preview player: {e}");
                    return;
                }
            }
        }
        let ui = self.ui();
        let scale = ui.window().scale_factor();
        let key = CardKey { section, index };
        let state = ui.global::<PreviewState>();
        // Highlights start at the first one when the length is known (else once the file has
        // opened). A card's preview carries on where it was left on this page; else where you
        // left off watching, like YouTube; else the start.
        let scenes = if highlights {
            Vec::new()
        } else {
            entry.scenes.clone()
        };
        let start = if highlights {
            entry
                .duration
                .map(|d| d * crate::preview::HIGHLIGHTS[0])
                .unwrap_or(0.0)
        } else {
            self.preview_left_at
                .get(&entry.path)
                .copied()
                // A spot of 0 is no spot left (the preview never played): the saved position wins.
                .filter(|t| *t > 0.5)
                .or(entry.resume)
                .unwrap_or(0.0)
        };
        if let Some(p) = self.preview.as_mut() {
            if p.thumbnailer
                .as_ref()
                .is_some_and(|(f, _)| *f != entry.path)
            {
                // Another file's frames must not flash up in the mini window.
                state.set_thumb_ready(false);
            }
            // Reach of a mark: a few pixels either side, on the bar that is the picture's width
            // less the bar's inset at each end (see videocards.slint).
            p.set_scene_reach(crate::preview::SCENE_REACH_PX, f64::from(width) - 20.0);
            p.start(
                key,
                entry.path,
                start,
                (
                    (width * scale).round() as u32,
                    (height * scale).round() as u32,
                ),
                // No subtitles over a row's small thumbnail (it has no button to hide them).
                state.get_captions() && !highlights,
                if highlights {
                    Play::Highlights
                } else if scenes.is_empty() {
                    Play::Card
                } else {
                    Play::Scenes(&scenes)
                },
            );
        }
        state.set_marks(slint::ModelRc::default());
        state.set_near_mark(-1);
        state.set_ready(false);
        state.set_faded(highlights);
        state.set_covered(false);
        state.set_muted(true);
        state.set_has_subtitles(false);
        state.set_progress(0.0);
        state.set_time_left("".into());
        state.set_key(key.to_key().into());
        ui.window().request_redraw();
    }

    pub fn stop_preview(&mut self) {
        if let Some(p) = self.preview.as_mut() {
            if p.shown
                && let (Some(path), Some(at)) = (p.path.clone(), p.position())
            {
                self.preview_left_at.insert(path, at);
            }
            p.stop();
        }
        let ui = self.ui();
        let state = ui.global::<PreviewState>();
        state.set_ready(false);
        state.set_key("".into());
    }

    /// A click on the card's seek bar: the preview jumps there (the video doesn't open).
    pub fn seek_preview(&mut self, fraction: f32) {
        if let Some(p) = self.preview.as_mut() {
            p.seek(fraction);
        }
    }

    pub fn toggle_preview_mute(&mut self) {
        let ui = self.ui();
        let state = ui.global::<PreviewState>();
        let muted = !state.get_muted();
        if let Some(p) = self.preview.as_mut() {
            p.set_muted(muted);
        }
        state.set_muted(muted);
    }

    /// Subtitles on or off in the preview (the choice itself is kept by the caller).
    pub fn set_preview_captions(&mut self, on: bool) {
        if let Some(p) = self.preview.as_mut() {
            p.set_captions(on);
        }
    }

    /// The pointer moved along the card's seek bar, at `fraction` (0..1): the mini window over
    /// the bar shows that moment and its time.
    pub fn hover_preview_bar(&mut self, fraction: f32) {
        let ui = self.ui();
        let weak = self.ui.clone();
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        // A negative fraction says the pointer left the bar. Near a favorite scene's mark the
        // preview plays from that scene.
        p.hover_scene((fraction >= 0.0).then_some(f64::from(fraction)));
        ui.global::<PreviewState>()
            .set_near_mark(p.near_scene().map_or(-1, |i| i as i32));
        if fraction < 0.0 {
            return;
        }
        let (Some(path), Some((_, duration))) = (p.path.clone(), p.progress()) else {
            return;
        };
        let time = duration * f64::from(fraction.clamp(0.0, 1.0));
        let state = ui.global::<PreviewState>();
        state.set_hover_time(Clock(time).to_string().into());

        if p.thumbnailer.as_ref().is_none_or(|(f, _)| *f != path) {
            // One file at a time.
            if let Some(old) = p.thumbnailer.take() {
                super::frames::drop_off_thread("vuna-thumbnail-drop", old);
            }
            state.set_thumb_ready(false);
            p.thumb_generation.fetch_add(1, Ordering::AcqRel);
            match new_mini_thumbnailer(
                &path,
                weak,
                p.thumb_generation.clone(),
                p.thumb_wanted.clone(),
            ) {
                Ok(t) => p.thumbnailer = Some((path, t)),
                Err(e) => {
                    tracing::warn!("preview thumbnails unavailable: {e}");
                    return;
                }
            }
        }
        if let Some((_, t)) = &p.thumbnailer {
            p.thumb_wanted.store(time.to_bits(), Ordering::Release);
            t.request(time);
        }
    }

    /// In `sync`: show the preview once its first frames are drawn, and move its seek bar.
    pub(super) fn sync_preview(&mut self) {
        let Some(p) = self.preview.as_mut().filter(|p| p.key.is_some()) else {
            return;
        };
        let highlight = p.tick_highlights();
        let marks = p.take_marks();
        let ready = p.check_ready();
        let progress = p.progress();
        let has_subtitles = p.has_subtitles();
        let ui = self.ui();
        let state = ui.global::<PreviewState>();
        if ready {
            state.set_ready(true);
        }
        if let Some((position, duration)) = progress {
            state.set_progress((position / duration).clamp(0.0, 1.0) as f32);
            state.set_time_left(Clock((duration - position).max(0.0)).to_string().into());
        }
        if let Some(marks) = marks {
            state.set_marks(slint::ModelRc::new(slint::VecModel::from(marks)));
        }
        state.set_has_subtitles(has_subtitles);
        if let Some(h) = highlight {
            state.set_faded(h.faded);
            state.set_covered(h.covered);
        }
        // A new frame: redraw the card (see PreviewState.tick).
        state.set_tick(state.get_tick().wrapping_add(1));
    }

    /// In `sync`: stops a row's highlights once its row is out of sight (the side panel closed
    /// with Esc, Home left for a video) while the pointer didn't move, or, when the lists were
    /// just rebuilt (`rebuilt`), if that row now shows another video.
    pub(super) fn check_row_preview(&mut self, rebuilt: bool) {
        // A card's preview whose place in a rebuilt list is now a photo's (a photo came in, or the
        // order changed, under the pointer) stops: a photo has nothing to play (D-112).
        if rebuilt
            && let Some(CardKey { section, index }) = self
                .preview
                .as_ref()
                .filter(|p| !p.is_highlights())
                .and_then(|p| p.key)
            && self
                .home_entry(section, index)
                .is_some_and(|e| e.kind != crate::photo::EntryKind::Video)
        {
            self.stop_preview();
            return;
        }
        let Some(p) = self.preview.as_ref().filter(|p| p.is_highlights()) else {
            return;
        };
        let row = p.key;
        let ui = self.ui();
        // The queue is part of the panel's list (D-209), so its rows are on show with it.
        let list_shown = ui.get_panel_open()
            && self.has_media()
            && ui.get_panel_tab() != PanelList::Chapters.to_i32();
        let keep = row.is_some_and(|CardKey { section, index }| {
            let shown = match section {
                Section::PanelFolder | Section::PanelQueue => list_shown,
                _ => self.showing_home,
            };
            shown
                && (!rebuilt
                    || self
                        .home_entry(section, index)
                        .is_some_and(|e| Some(&e.path) == p.path.as_ref()))
        });
        if !keep {
            self.stop_preview();
        }
    }

    /// Opens a Home card. If it was being previewed, the video continues from the preview's
    /// spot (YouTube does the same).
    pub fn open_card(&mut self, section: Section, index: usize) {
        if section == Section::PageGrid {
            self.tiles_opened(index);
        }
        // A photo opens in the viewer (D-119).
        if self.open_photo_card(section, index) {
            return;
        }
        let Some(path) = self.home_video(section, index) else {
            return;
        };
        // A song plays in the music player, the songs of the card's list after it (D-083).
        if crate::folder::is_audio_file(&path) {
            self.stop_preview();
            self.preview_left_at.clear();
            if self.background_click() {
                self.music_add(&path);
                return;
            }
            let list = match section {
                Section::PageGrid => self.page_song_list(),
                _ => self.section_media_list(section).to_vec(),
            };
            let songs: Vec<crate::music::player::SongInfo> = list
                .iter()
                .filter(|p| crate::folder::is_audio_file(p))
                .map(|p| crate::music::player::SongInfo::bare(p))
                .collect();
            match songs.iter().position(|s| s.path == path) {
                Some(at) if songs.len() > 1 => {
                    let name = self.section_list_name(section);
                    self.music_play(songs, at, &name);
                }
                _ => self.music_play_file(&path, None),
            }
            return;
        }
        let key = CardKey { section, index };
        // A next episode plays from its start (D-044), whatever the preview reached.
        let from_start = section == Section::NextUp;
        // A menu's "Continue from" / "Play from the beginning" first: the overlay opens the file
        // after the menu call has returned, so the start goes with it.
        let forced = self.start_override_for(&crate::folder::canonical(&path));
        let at = forced.or_else(|| {
            self.preview
                .as_ref()
                .filter(|p| p.key == Some(key) && p.shown && !p.is_highlights())
                .and_then(|p| p.position())
                .filter(|_| !from_start)
        });
        if self.video_click_place() == crate::viewer::opening::Place::Overlay {
            // A plain click: the video is the next page of this tab (D-193). The preview's spot
            // carries over as where it starts.
            self.stop_preview();
            self.preview_left_at.clear();
            let list = self.section_media_list(section);
            let name = self.section_list_name(section);
            self.open_video_layer(&path, list, name, at.or(from_start.then_some(0.0)));
            return;
        }
        if self.background_click() {
            // A middle click or Ctrl+click: a tab in the background, the page stays as it is.
            // The preview's spot carries over as the tab's start, as for a plain click.
            let wanted = crate::folder::canonical(&path);
            let held = |app: &Self| {
                app.tabs
                    .iter()
                    .position(|t| t.loaded && t.path.as_deref() == Some(wanted.as_path()))
            };
            let was_open = held(self).is_some();
            self.open_in_background(&path, at.or(from_start.then_some(0.0)));
            // A tab it made goes through the list of the card too.
            if !was_open && let Some(index) = held(self) {
                self.attach_card_list(index, section, &path);
            }
            return;
        }
        self.stop_preview();
        // Leaving the page for the video: previews start over next time.
        self.preview_left_at.clear();
        self.open_in_new_tab(&path);
        // A video goes on through the list its card was in: a playlist (D-060), the results, the
        // favorites, a row of Home (a snapshot, D-209).
        self.attach_card_list(self.active, section, &path);
        if let Some(position) = at.or(from_start.then_some(0.0)) {
            let wanted = crate::folder::canonical(&path);
            if let Some(tab) = self.tabs.get(self.active)
                && tab.opening.as_deref() == Some(wanted.as_path())
            {
                self.pending_start = Some((tab.id, position));
            }
        }
    }
}

/// A thumbnailer whose frames go to the mini window, as long as they are for the latest request
/// (`wanted`, f64 bits) of the latest thumbnailer (`generation` still `generation` at creation).
fn new_mini_thumbnailer(
    path: &std::path::Path,
    ui: slint::Weak<crate::AppWindow>,
    generation: Arc<AtomicU64>,
    wanted: Arc<AtomicU64>,
) -> Result<Thumbnailer, vuna_player::Error> {
    let mine = generation.load(Ordering::Acquire);
    Thumbnailer::new(path, MINI_WIDTH, move |thumb: Thumbnail| {
        if thumb.requested.to_bits() != wanted.load(Ordering::Acquire) {
            return;
        }
        let (buffer, aspect) = super::frames::pixels(&thumb);
        let ui = ui.clone();
        let generation = generation.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if generation.load(Ordering::Acquire) != mine {
                return;
            }
            if let Some(ui) = ui.upgrade() {
                let state = ui.global::<PreviewState>();
                state.set_thumb(Image::from_rgba8(buffer));
                state.set_thumb_aspect(aspect);
                state.set_thumb_ready(true);
            }
        });
    })
}
