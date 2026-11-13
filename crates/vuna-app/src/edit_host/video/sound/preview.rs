//! Hearing the edited sound while the result plays: the uncut mix rendered to a WAV file by
//! ffmpeg on a worker (in the app's cache, again whenever the sound changes), played by mpv as an
//! external audio track (`audio-add ... select`) for as long as the preview runs; the video's own
//! track comes back after. (mpv cannot mix files live in a way that follows the editor's seeks.)

use super::*;

/// What `Editor::preview_sound` found to do about the player's sound.
#[derive(Debug, PartialEq)]
pub(in crate::edit_host::video) enum PreviewSound {
    Idle,
    /// Play this mix as the sound.
    Attach(PathBuf),
    /// A newer mix replaces the one playing.
    Swap(PathBuf),
    /// The preview is over: the video's own track (this id) comes back, and the mix file that
    /// was attached.
    Detach(Option<i64>, PathBuf),
}

/// What a render left: its file, or why there is none (ffmpeg's last words).
pub(in crate::edit_host::video) type Rendered = Arc<Mutex<Option<Result<PathBuf, String>>>>;

/// A render in progress: its timeline, its stop flag, and where its file lands.
pub(in crate::edit_host::video) type Rendering = (AudioTimeline, CancelFlag, Rendered);

/// The rendered mix for hearing the result.
#[derive(Default)]
pub(in crate::edit_host::video) struct Preview {
    /// The newest file and the timeline it was made from.
    pub(in crate::edit_host::video) ready: Option<(AudioTimeline, PathBuf)>,
    /// A render in progress: its timeline, its stop flag, and where its file lands.
    pub(in crate::edit_host::video) rendering: Option<Rendering>,
    /// The mix plays in the player now: the video's own track to select again after, and the
    /// file that was attached.
    pub(in crate::edit_host::video) attached: Option<(Option<i64>, PathBuf)>,
    /// When the mix was given to the player (see [`mix_check`]).
    pub(in crate::edit_host::video) attached_at: Option<Instant>,
    /// The timeline the attached mix was made from: what its sound already holds.
    pub(in crate::edit_host::video) attached_timeline: Option<AudioTimeline>,
    /// A part of the playing mix turned up or down by the volume slider before the mix is made
    /// again: where it starts and ends (media seconds) and by how many decibels. The player
    /// applies it as an audio filter, so the slider is heard as it moves; a new mix, which
    /// holds the gain itself, takes it away.
    pub(in crate::edit_host::video) live: Option<(f64, f64, f64)>,
    /// The audio filter the player was last given for it.
    pub(in crate::edit_host::video) live_sent: String,
    /// The preview waits for its sound before it plays.
    pub(in crate::edit_host::video) waiting: bool,
    /// The timeline whose render failed: it is not made again (that would start ffmpeg on
    /// every sync), and the preview plays the video's own sound, until the sound changes.
    pub(in crate::edit_host::video) failed: Option<AudioTimeline>,
}

/// How long the player is given to take an attached mix (`audio-add` is asynchronous) before
/// [`mix_check`] looks whether it plays.
pub(in crate::edit_host::video) const MIX_SETTLE: Duration = Duration::from_millis(1500);

/// Whether the mix attached `attached_for` ago is still what the player plays.
#[derive(Debug, PartialEq)]
pub(in crate::edit_host::video) enum MixCheck {
    Fine,
    /// The mix's track is there but another is selected: select it (this id) again.
    Reselect(i64),
    /// The mix's track is gone: add it again.
    Readd,
}

/// Looks at the player's tracks while a mix is attached. The player's own sound can come back
/// under the editor (the video's chain made again, as the window went full screen or the render
/// context was remade): the edited sound is then put back, so the result never plays with the
/// original sound while the editor says it plays the edit.
pub(in crate::edit_host::video) fn mix_check(
    tracks: &[vuna_core::Track],
    attached_for: Duration,
) -> MixCheck {
    let audio = || tracks.iter().filter(|t| t.kind == TrackKind::Audio);
    if attached_for < MIX_SETTLE || tracks.is_empty() || audio().any(|t| t.external && t.selected) {
        return MixCheck::Fine;
    }
    match audio().filter(|t| t.external).map(|t| t.id).max() {
        Some(id) => MixCheck::Reselect(id),
        None => MixCheck::Readd,
    }
}

/// mpv's audio filter for a part of the sound turned `db` decibels between `from` and `to`
/// seconds (empty for none), in mpv's own quoting.
pub(in crate::edit_host::video) fn live_filter(live: Option<(f64, f64, f64)>) -> String {
    match live {
        Some((from, to, db)) => {
            let graph = format!("volume=volume={db:.2}dB:enable='between(t,{from:.3},{to:.3})'");
            format!("@vunalive:lavfi=graph=%{}%{graph}", graph.len())
        }
        None => String::new(),
    }
}

impl Editor {
    /// The volume popover's sound as it differs from what the playing mix holds, so the slider
    /// is heard while it moves (only for a clip or a gain region, which are one part of the
    /// mix; the original and a track are heard once the mix is made again).
    pub(in crate::edit_host::video) fn update_live_gain(&mut self) {
        self.sound.preview.live = self.live_gain();
    }

    fn live_gain(&self) -> Option<(f64, f64, f64)> {
        self.sound.preview.attached.as_ref()?;
        let base = self.sound.preview.attached_timeline.as_ref()?;
        let a = self.edl.audio();
        let (span, now, was) = match self.sound.volume? {
            super::volume::VolumeOf::Clip(id) => {
                let (c, b) = (a.clip(id)?, base.clip(id)?);
                ((c.at, c.end()), c.gain_db, b.gain_db)
            }
            super::volume::VolumeOf::Region(id) => {
                let (_, r) = a.region(id)?;
                let was = base.region(id).map_or(0.0, |(_, r)| r.gain_db);
                ((r.start, r.end), r.gain_db, was)
            }
            _ => return None,
        };
        let db = now - was;
        (db.abs() > 0.01 && span.1 > span.0).then_some((span.0, span.1, db))
    }
}

impl Editor {
    /// Every sync while the edited sound is attached: the player's `tracks` looked at
    /// ([`mix_check`]). When the player took the mix off under the editor (the window went full
    /// screen or came back, and the video's chain was made again), the mix's track to select
    /// again; or, when its track is gone, the mix is forgotten as attached, so the same sync
    /// attaches it again (`preview_sound`). The preview itself goes on either way.
    pub(in crate::edit_host::video) fn keep_mix(
        &mut self,
        tracks: &[vuna_core::Track],
    ) -> Option<i64> {
        self.sound.preview.attached.as_ref()?;
        let since = self
            .sound
            .preview
            .attached_at
            .map_or(Duration::ZERO, |t| t.elapsed());
        let check = mix_check(tracks, since);
        if check == MixCheck::Fine {
            return None;
        }
        tracing::info!("the edited sound was taken off the player: {check:?}");
        self.sound.preview.attached_at = Some(Instant::now());
        match check {
            MixCheck::Reselect(id) => Some(id),
            _ => {
                self.sound.preview.attached = None;
                None
            }
        }
    }

    /// What a render left: the newest mix (the one before goes, unless it is the one playing),
    /// or a failure that is remembered for this sound and said under the strip.
    pub(in crate::edit_host::video) fn rendered(
        &mut self,
        timeline: AudioTimeline,
        result: Result<PathBuf, String>,
    ) {
        match result {
            Ok(path) => {
                self.sound.preview.failed = None;
                if let Some((_, old)) = self.sound.preview.ready.replace((timeline, path))
                    && self
                        .sound
                        .preview
                        .attached
                        .as_ref()
                        .is_none_or(|(_, playing)| *playing != old)
                {
                    super::super::preview_files::remove(old);
                }
            }
            Err(why) => {
                self.sound.preview.failed = Some(timeline);
                // The preview does not wait for a sound that will not come.
                self.sound.preview.waiting = false;
                self.sound.say(Message::MixFailed, why);
            }
        }
        self.sound.stamp += 1;
    }

    /// The clip files that are not there (looked at again when the edit changes, never on
    /// every sync).
    pub(in crate::edit_host::video) fn missing_clips(&mut self) -> &[PathBuf] {
        if self.sound.missing_for != Some(self.version) {
            let dir = self.dir();
            let mut missing: Vec<PathBuf> = Vec::new();
            for c in &self.edl.audio().clips {
                let file = c.resolved(&dir);
                if !missing.contains(&file) && !file.is_file() {
                    missing.push(file);
                }
            }
            self.sound.missing = missing;
            self.sound.missing_for = Some(self.version);
        }
        &self.sound.missing
    }

    /// The sound is asked for again (the result is played): a render that failed, or a clip
    /// file that was missing, is tried once more.
    pub(in crate::edit_host::video) fn sound_retry(&mut self) {
        self.sound.preview.failed = None;
        self.sound.missing_for = None;
    }

    /// Looks for the clip files again now (before an export or a render that would need them).
    /// The first missing one, by name, when one is.
    pub(in crate::edit_host::video) fn first_missing_clip(&mut self) -> Option<String> {
        self.sound.missing_for = None;
        self.missing_clips().first().map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        })
    }

    /// Starts rendering the mix of the current sound when it changes the sound and no file of
    /// it exists or is being made. Not while a clip is dragged or a take runs, not again for a
    /// sound whose render failed, and not when a clip's file is missing (that is said instead).
    pub(in crate::edit_host::video) fn want_preview_mix(&mut self) {
        if self.sound.drag.is_some()
            || self.sound.volume_drag.is_some()
            || self.sound.record.is_some()
        {
            return;
        }
        let Some(index) = self.index.clone() else {
            return;
        };
        let Some(timeline) = plan_audio(self) else {
            return;
        };
        if self.sound.preview.failed.as_ref() == Some(&timeline) {
            return;
        }
        if let Some(name) = self
            .missing_clips()
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
        {
            self.sound.preview.failed = Some(timeline);
            self.sound.preview.waiting = false;
            self.sound.say(Message::ClipMissing, name);
            return;
        }
        if self
            .sound
            .preview
            .ready
            .as_ref()
            .is_some_and(|(t, _)| *t == timeline)
            || self
                .sound
                .preview
                .rendering
                .as_ref()
                .is_some_and(|(t, _, _)| *t == timeline)
        {
            return;
        }
        if let Some((_, c, _)) = self.sound.preview.rendering.take() {
            c.cancel();
        }
        let Ok(tools) = find_tools() else { return };
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = preview_dir().join(format!("mix-{}-{n}.wav", std::process::id()));
        let slot: Rendered = Arc::default();
        let cancel = CancelFlag::new();
        self.sound.preview.rendering = Some((timeline.clone(), cancel.clone(), slot.clone()));
        let (source, wake) = (self.path.clone(), self.wake.clone());
        let end = self.edl.timeline_end();
        crate::spawn::named("vuna-edit-mix", move || {
            let _ = std::fs::create_dir_all(out.parent().unwrap_or(Path::new(".")));
            let mix = vuna_videoedit::plan::preview_mix_to(&index, &timeline, end);
            let made = match tools.render_mix(&source, &mix, &out, &cancel, &mut |_| {}) {
                // Made, but no longer wanted (the sound changed, the editor went): nobody
                // reads this slot any more, so the file goes now.
                Ok(()) if cancel.is_cancelled() => {
                    super::super::preview_files::remove(out);
                    return;
                }
                Ok(()) => Ok(out),
                Err(e) => {
                    if !cancel.is_cancelled() {
                        tracing::warn!("the edited sound was not rendered: {e}");
                    }
                    let _ = std::fs::remove_file(&out);
                    if cancel.is_cancelled() {
                        return;
                    }
                    Err(super::super::error_detail(&e))
                }
            };
            *slot.locked() = Some(made);
            if let Some(w) = wake {
                crate::app::notify::tick(&w);
            }
        });
    }

    /// The timeline the mix in `file` was made from, while it is the newest one.
    pub(in crate::edit_host::video) fn mix_timeline_of(
        &self,
        file: &Path,
    ) -> Option<AudioTimeline> {
        self.sound
            .preview
            .ready
            .as_ref()
            .filter(|(_, p)| p == file)
            .map(|(t, _)| t.clone())
    }

    /// The rendered mix of the current sound, when it is ready.
    pub(in crate::edit_host::video) fn mix_file(&self) -> Option<PathBuf> {
        let timeline = plan_audio(self)?;
        self.sound
            .preview
            .ready
            .as_ref()
            .filter(|(t, _)| *t == timeline)
            .map(|(_, p)| p.clone())
    }

    /// When the result is about to play: whether it must wait for its sound (which then starts
    /// being made). The preview plays once the sound is there.
    pub(in crate::edit_host::video) fn preview_hold(&mut self) -> bool {
        if plan_audio(self).is_none() || self.mix_file().is_some() {
            return false;
        }
        self.want_preview_mix();
        // Also when the render cannot start this moment: the sync starts it, and the result
        // does not play the original meanwhile. A sound that cannot be made is not waited for.
        let wait = self.render_coming();
        if wait {
            self.sound.preview.waiting = true;
            self.sound.stamp += 1;
        }
        wait
    }

    /// The preview waits for its sound.
    pub(in crate::edit_host::video) fn preview_waiting(&self) -> bool {
        self.sound.preview.waiting
    }

    /// The editor is going or its preview stops: the player gets its own sound back. Returns
    /// the track to select again when the mix was playing. A mix that was playing and is no
    /// longer the newest goes (once the player has let it go).
    pub(in crate::edit_host::video) fn take_preview_track(&mut self) -> Option<Option<i64>> {
        self.sound.preview.waiting = false;
        let (aid, file) = self.sound.preview.attached.take()?;
        if self
            .sound
            .preview
            .ready
            .as_ref()
            .is_none_or(|(_, p)| *p != file)
        {
            super::super::preview_files::remove(file);
        }
        Some(aid)
    }

    /// Whether the edited sound can be made at all (the video is read and ffmpeg is there).
    pub(in crate::edit_host::video) fn can_render(&self) -> bool {
        self.index.is_some() && find_tools().is_ok()
    }

    /// Whether the mix of the current sound is being made or will be: not when its render
    /// failed (or a clip's file is missing), so the preview never waits forever.
    pub(in crate::edit_host::video) fn render_coming(&self) -> bool {
        let failed = self.sound.preview.failed.is_some()
            && self.sound.preview.failed.as_ref() == plan_audio(self).as_ref();
        !failed && (self.sound.preview.rendering.is_some() || self.can_render())
    }

    /// What the player's sound should be doing while the result plays, from the editor's state
    /// alone (no clip need be chosen): the mix of the current sound is attached when it is made,
    /// swapped when the sound changed and a newer mix came in, waited for while it is made.
    /// Starts the render when none runs.
    pub(in crate::edit_host::video) fn preview_sound(&mut self) -> PreviewSound {
        // The result plays, or only the dragged range (to hear a take over it): the edited
        // sound. Shift+Space alone plays the video's own.
        let wanted = self.preview.on || self.parts.range_play.is_some();
        if !(wanted && plan_audio(self).is_some()) {
            return match self.sound.preview.attached.take() {
                Some((aid, file)) => {
                    self.sound.preview.waiting = false;
                    self.sound.stamp += 1;
                    PreviewSound::Detach(aid, file)
                }
                None => {
                    self.sound.preview.waiting = false;
                    self.want_preview_mix();
                    PreviewSound::Idle
                }
            };
        }
        let mix = self.mix_file();
        match (self.sound.preview.attached.clone(), mix) {
            (None, Some(file)) => PreviewSound::Attach(file),
            (Some((_, current)), Some(file)) if current != file => PreviewSound::Swap(file),
            (Some(_), Some(_)) => PreviewSound::Idle,
            // The sound changed while the old mix plays: it goes on until the new one is made.
            (Some(_), None) => {
                self.want_preview_mix();
                PreviewSound::Idle
            }
            (None, None) => {
                self.want_preview_mix();
                // A render that cannot start yet (a clip is being dragged) is waited for too;
                // only a sound that cannot be made at all plays the original. A range that
                // plays does not wait: the sound comes in once it is made.
                let wait = self.preview.on && self.render_coming();
                if self.sound.preview.waiting != wait {
                    self.sound.preview.waiting = wait;
                    self.sound.stamp += 1;
                }
                PreviewSound::Idle
            }
        }
    }
}

#[cfg(test)]
mod mix_check_tests {
    use super::*;

    fn audio(id: i64, external: bool, selected: bool) -> vuna_core::Track {
        vuna_core::Track {
            id,
            kind: TrackKind::Audio,
            title: None,
            language: None,
            codec: None,
            external,
            selected,
            file: None,
            ff_index: None,
        }
    }

    #[test]
    fn a_mix_taken_off_under_the_editor_is_put_back() {
        let later = MIX_SETTLE + Duration::from_millis(1);
        // Playing: nothing to do.
        let playing = [audio(1, false, false), audio(2, true, true)];
        assert_eq!(mix_check(&playing, later), MixCheck::Fine);
        // Just attached: the player has not taken it yet, which is no loss.
        let original = [audio(1, false, true)];
        assert_eq!(mix_check(&original, Duration::ZERO), MixCheck::Fine);
        // The video's own sound selected again (full screen remade the chain): the mix is
        // selected again, or added again when its track went.
        let reselected = [audio(1, false, true), audio(2, true, false)];
        assert_eq!(mix_check(&reselected, later), MixCheck::Reselect(2));
        assert_eq!(mix_check(&original, later), MixCheck::Readd);
        // No tracks read yet (the file is loading): wait.
        assert_eq!(mix_check(&[], later), MixCheck::Fine);
    }

    /// The window going full screen and back while the result plays with its edited sound:
    /// each time the player's chain is made again under the editor, the mix comes back, the
    /// preview goes on, and the original's sound is never what the editor leaves playing.
    #[test]
    fn going_full_screen_and_back_keeps_the_edited_sound() {
        use super::super::super::testing::editor;
        use vuna_videoedit::{AudioClip, ClipKind};
        let mut e = editor();
        e.edl.edit_audio(|a| {
            a.add(AudioClip::new("t.wav", 4.0, 10.0, ClipKind::Recording));
            true
        });
        let mix = PathBuf::from("/cache/mix.wav");
        e.sound.preview.ready = Some((plan_audio(&e).unwrap(), mix.clone()));
        e.preview.on = true;
        // The result plays: the mix is attached (as the sync does it), a while ago.
        assert_eq!(e.preview_sound(), PreviewSound::Attach(mix.clone()));
        e.sound.preview.attached = Some((Some(1), mix.clone()));
        let settled = || Some(Instant::now() - MIX_SETTLE - Duration::from_millis(10));
        e.sound.preview.attached_at = settled();
        let playing = [audio(1, false, false), audio(2, true, true)];
        assert_eq!(e.keep_mix(&playing), None);
        // Full screen: the chain is made again and the video's own track is selected.
        let remade = [audio(1, false, true), audio(2, true, false)];
        assert_eq!(e.keep_mix(&remade), Some(2), "the mix is selected again");
        assert!(e.preview.on && e.sound.preview.attached.is_some());
        assert_eq!(e.preview_sound(), PreviewSound::Idle, "nothing detached");
        // Not asked again until the player has had time to take it.
        assert_eq!(e.keep_mix(&remade), None);
        // Back from full screen: this time the mix's track went with the old chain.
        e.sound.preview.attached_at = settled();
        assert_eq!(e.keep_mix(&[audio(1, false, true)]), None);
        assert!(e.preview.on, "the preview goes on");
        assert_eq!(
            e.preview_sound(),
            PreviewSound::Attach(mix),
            "the same sync adds the mix again"
        );
    }
}

#[cfg(test)]
mod live_gain_tests {
    use super::super::super::testing::editor;
    use super::super::volume::VolumeOf;
    use super::*;
    use vuna_videoedit::{AudioClip, ClipKind};

    #[test]
    fn a_volume_moved_while_the_mix_plays_is_a_filter_on_its_part_until_the_new_mix_comes() {
        let mut e = editor();
        let mut id = 0;
        e.edl.edit_audio(|a| {
            id = a.add(AudioClip::new("t.wav", 4.0, 10.0, ClipKind::Recording));
            true
        });
        // Nothing plays: nothing to turn.
        e.sound.volume = Some(VolumeOf::Clip(id));
        e.update_live_gain();
        assert_eq!(e.sound.preview.live, None);
        // The mix that plays holds the clip at 0 dB.
        e.sound.preview.attached = Some((None, PathBuf::from("/cache/mix.wav")));
        e.sound.preview.attached_timeline = Some(e.edl.audio().clone());
        e.edl.untracked().audio.set_gain(id, -6.0);
        e.update_live_gain();
        let (from, to, db) = e.sound.preview.live.expect("turned");
        assert!((from - 10.0).abs() < 1e-9 && (to - 14.0).abs() < 1e-9 && (db + 6.0).abs() < 1e-9);
        let f = live_filter(e.sound.preview.live);
        assert!(f.starts_with("@vunalive:lavfi=graph=%"), "{f}");
        assert!(
            f.contains("volume=volume=-6.00dB:enable='between(t,10.000,14.000)'"),
            "{f}"
        );
        // Back to what the mix holds: no filter.
        e.edl.untracked().audio.set_gain(id, 0.0);
        e.update_live_gain();
        assert_eq!(live_filter(e.sound.preview.live), "");
        // A track's or the original's volume is heard once the mix is made again.
        e.sound.volume = Some(VolumeOf::Original);
        e.edl.untracked().audio.set_original_gain(-6.0);
        e.update_live_gain();
        assert_eq!(e.sound.preview.live, None);
        // A region new to the playing mix is turned from 0 dB.
        let region = e
            .edl
            .untracked()
            .audio
            .add_region(None, 20.0, 25.0, 0.0)
            .unwrap();
        e.sound.volume = Some(VolumeOf::Region(region));
        e.edl.untracked().audio.set_region_gain(region, 6.0);
        e.update_live_gain();
        let (from, to, db) = e.sound.preview.live.expect("turned");
        assert!((from - 20.0).abs() < 1e-9 && (to - 25.0).abs() < 1e-9 && (db - 6.0).abs() < 1e-9);
    }
}
