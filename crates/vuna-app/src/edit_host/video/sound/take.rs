//! Recording a take from the microphone: starting and stopping it, its clip, the takes a stopped
//! vuna left, and the microphone's settings with their level test.

use super::*;

/// How often the window looks at a running take (the meter, the cue, the end).
pub(in crate::edit_host::video) const RECORD_TICK: Duration = Duration::from_millis(30);

pub(in crate::edit_host::video) fn message_for(e: &RecordError) -> Message {
    match e {
        // The file could not be published: the error names where it is kept.
        RecordError::Io { context, .. } if context.starts_with("the recording is kept as") => {
            Message::TakeKept
        }
        RecordError::NoInputDevice => Message::NoMicrophone,
        RecordError::PermissionDenied => Message::PermissionDenied,
        RecordError::DeviceBusy => Message::Busy,
        RecordError::DeviceUnavailable => Message::Disconnected,
        RecordError::DeviceNotFound(_) => Message::SavedMicMissing,
        _ => Message::Failed,
    }
}

/// `PlayerStep`s as player commands (`Mute` needs the state, so it is applied by the caller).
pub(in crate::edit_host::video) fn command_of(step: &PlayerStep) -> Option<PlayerCommand> {
    match step {
        PlayerStep::Pause => Some(PlayerCommand::Pause),
        PlayerStep::Play => Some(PlayerCommand::Play),
        PlayerStep::Seek(t) => Some(PlayerCommand::Seek(SeekTarget::Absolute(*t))),
        PlayerStep::Mute(m) => Some(PlayerCommand::SetMute(*m)),
    }
}

/// Wakes the window from other threads.
pub(in crate::edit_host::video) fn waker(
    weak: &slint::Weak<AppWindow>,
) -> Arc<dyn Fn() + Send + Sync> {
    let w = weak.clone();
    Arc::new(move || crate::app::notify::tick(&w))
}

/// The window looks at the sound often (a take runs, the microphone is tested).
pub(in crate::edit_host::video) fn ensure_ticker(s: &mut Sound, weak: &slint::Weak<AppWindow>) {
    if s.ticker.is_some() {
        return;
    }
    let timer = slint::Timer::default();
    let w = weak.clone();
    timer.start(slint::TimerMode::Repeated, RECORD_TICK, move || {
        if let Some(ui) = w.upgrade() {
            ui.invoke_sync_tick();
        }
    });
    s.ticker = Some(timer);
}

/// What a finished take leaves: a clip, or a word under the strip.
///
/// Returns where the player goes back to once a take became a clip: its start, so the next
/// Space plays the take (the take stops after its range, where the original plays on).
pub(in crate::edit_host::video) fn finish_take(e: &mut Editor, ended: Ended) -> Option<f64> {
    let mut rewind = None;
    e.sound.record = None;
    e.sound.ticker = None;
    let take_track = e.sound.take_track.take();
    match ended {
        Ended::Clip {
            clip,
            warning,
            gaps,
        } => {
            // On the armed track, else the first track free over it, else a new one.
            let (mut id, armed) = (0, e.sound.armed.or(take_track));
            e.edl.edit_audio(|a| {
                id = a.place(clip, armed);
                true
            });
            e.changed();
            e.sound.selected = Some(id);
            rewind = e
                .edl
                .audio()
                .clip(id)
                .map(|c| c.at.clamp(0.0, e.edl.duration()));
            match warning {
                Some(record::TakeWarning::Device(w)) => e.sound.say(message_for(&w), w.to_string()),
                Some(record::TakeWarning::Short(w)) => {
                    e.sound.say(Message::TakeShort, w.to_string())
                }
                None if gaps >= 0.05 => e.sound.say(Message::TakeGaps, format!("{gaps:.1}")),
                None => e.sound.say(Message::None, String::new()),
            }
        }
        Ended::Nothing => e.sound.say(Message::None, String::new()),
        Ended::Silent => e.sound.say(Message::Silent, String::new()),
        Ended::Failed(err) => {
            let detail = match &err {
                // Where the take is kept, not the whole sentence.
                RecordError::Io { context, .. } if message_for(&err) == Message::TakeKept => {
                    context
                        .strip_prefix("the recording is kept as")
                        .unwrap_or(context)
                        .trim()
                        .to_string()
                }
                _ => err.to_string(),
            };
            e.sound.say(message_for(&err), detail)
        }
    }
    // The track made for the take stays only with a clip on it.
    if let Some(track) = take_track
        && !e.edl.audio().clips.iter().any(|c| c.track == track)
        && e.edl.untracked().audio.remove_track(track)
    {
        e.version += 1;
        e.sound.stamp += 1;
    }
    e.pushed.forget();
    rewind
}

/// The settings the window shows: the microphone's name, the video's sound, the timing.
pub(in crate::edit_host::video) fn push_settings(ui: &AppWindow) {
    let s = Settings::load();
    let st = ui.global::<VideoSoundState>();
    st.set_delay_ms(s.delay_ms() as i32);
    st.set_loudest(s.loudest());
    st.set_hear_video(s.hear_video());
    // The band's layout: the divider between the picture and the sound, the headers' column.
    let edit = ui.global::<crate::VideoEditState>();
    edit.set_picture_pref(s.strip_split() as f32);
    edit.set_head_pref(s.head_w() as f32);
    st.set_mic_name(match &s.mic() {
        DeviceChoice::Default => SharedString::default(),
        DeviceChoice::Saved { name, .. } => name.clone().into(),
    });
    st.set_platform(if cfg!(target_os = "macos") {
        0
    } else if cfg!(windows) {
        1
    } else {
        2
    });
}

/// The microphone test's meter and words.
pub(in crate::edit_host::video) fn mictest_push(m: &MicTest, st: &VideoSoundState, now: Instant) {
    st.set_mic_stage(m.stage());
    st.set_mic_level(m.bar());
    st.set_mic_hold(m.hold());
    st.set_mic_clip(m.clipping(now));
    st.set_mic_hint(m.hint(now) as i32);
    st.set_mic_device(m.device.clone().into());
    st.set_mic_failed(m.failed.as_ref().map_or(0, |e| message_for(e) as i32));
}

impl Editor {
    /// Takes a vuna that stopped while recording left: mended now, offered under the strip.
    pub(in crate::edit_host::video) fn offer_recovered(&mut self) {
        let found = match vuna_videoedit::sidecar::recover_takes(&self.path) {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!("takes of {} not recovered: {e}", self.path.display());
                return;
            }
        };
        if found.is_empty() {
            return;
        }
        let lengths: Vec<String> = found
            .iter()
            .map(|t| vuna_core::Clock(t.secs).to_string())
            .collect();
        tracing::info!(
            "recovered {} take(s) of {}",
            found.len(),
            self.path.display()
        );
        self.sound.recovered = found;
        self.sound.recovered_text = lengths.join(", ");
        self.sound.stamp += 1;
    }

    /// "Add" on the line about recovered takes: each becomes a clip at `at` (one undo step),
    /// on a track of its own where it overlaps.
    pub(in crate::edit_host::video) fn add_recovered(&mut self, at: f64) {
        let takes = std::mem::take(&mut self.sound.recovered);
        if takes.is_empty() {
            return;
        }
        let dir = self.dir();
        let at = if at.is_finite() {
            at.clamp(0.0, self.edl.duration())
        } else {
            0.0
        };
        let mut last = None;
        self.edl.edit_audio(|a| {
            for t in &takes {
                let file = t
                    .path
                    .strip_prefix(&dir)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| t.path.clone());
                last = Some(a.place(AudioClip::new(file, t.secs, at, ClipKind::Recording), None));
            }
            true
        });
        self.changed();
        self.sound.selected = last;
        self.sound.recovered_text.clear();
        self.sound.stamp += 1;
    }
}

impl App {
    /// "Add" on the line about recovered takes: at the playhead.
    pub(in crate::edit_host::video) fn video_edit_add_recovered(&mut self) {
        let position = self.state().position;
        self.with_sound(|e| e.add_recovered(position));
    }

    /// The microphone button: records the dragged range.
    pub(in crate::edit_host::video) fn video_edit_record(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let muted = self.state().muted;
        let weak = self.ui.clone();
        // A song is only cut: no take over it.
        let Some(e) = self.front_editor_mut().filter(|e| !e.audio) else {
            return;
        };
        if e.sound.record.is_some() || e.exporting() || e.index.is_none() {
            return;
        }
        // The microphone test lets the microphone go before the take opens it.
        e.sound.mic.stop();
        // A range that was playing is over: the take has the player (and its own sound).
        e.parts.range_play = None;
        // No range dragged: from the playhead until Stop, also past the end of the video (the
        // editor's tail, `tail.rs`).
        let range = e
            .parts
            .range
            .unwrap_or((position.min(e.edl.duration()), f64::INFINITY));
        if range.1 - range.0 < 0.2 {
            return;
        }
        let settings = Settings::load();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mode = if e.sound.take_replace {
            ClipMode::Replace
        } else {
            ClipMode::Mix
        };
        let wake: Arc<dyn Fn() + Send + Sync> = {
            let w = weak.clone();
            Arc::new(move || crate::app::notify::tick(&w))
        };
        let permission = vuna_record::microphone_permission();
        let begun = Recording::begin(
            range,
            mode,
            record::take_path(&e.path, &stamp),
            settings.mic(),
            permission,
            record::system_starter(),
            wake.clone(),
        );
        e.preview.on = false;
        match begun {
            Err(err) => {
                e.sound.say(message_for(&err), err.to_string());
            }
            Ok(mut r) => {
                r.hear_video = settings.hear_video();
                // Pressed again during the count-in: the player goes back to this.
                r.restore = Some((position, !paused));
                r.was_muted = muted;
                // HOOK (measured latency): pass the player's measured output latency here
                // once it is exposed; the system's estimate stands in until then.
                r.player_delay = record::player_delay(None, settings.delay_ms());
                r.delay_offset_ms = settings.delay_ms();
                r.downmix = if settings.loudest() {
                    vuna_record::Downmix::Loudest
                } else {
                    vuna_record::Downmix::Average
                };
                if let Some(answer) = r.answer() {
                    let wake = wake.clone();
                    vuna_record::request_microphone_access(move |granted| {
                        *answer.locked() = Some(granted);
                        wake();
                    });
                }
                e.sound.record = Some(r);
                e.sound.say(Message::None, String::new());
                // The window looks at the take often while it runs.
                ensure_ticker(&mut e.sound, &weak);
            }
        }
        if !paused {
            self.apply(PlayerCommand::Pause);
        }
        self.video_edit_sync();
    }

    /// Esc or the stop button during a take. `false` when no take runs.
    pub fn video_edit_stop_recording(&mut self) -> bool {
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        let Some(r) = e.sound.record.as_mut() else {
            return false;
        };
        let (steps, ended) = r.stop();
        let rewind = finish_take(e, ended);
        for step in &steps {
            if let Some(cmd) = command_of(step) {
                self.apply(cmd);
            }
        }
        if let Some(t) = rewind {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        self.video_edit_sync();
        true
    }

    pub(in crate::edit_host::video) fn set_take_replace(&mut self, on: bool) {
        // Kept for the next takes, of this video and of the others.
        Settings::change(|s| s.set_take_replace(on));
        self.with_sound(|e| {
            e.sound.take_replace = on;
            e.sound.stamp += 1;
        });
    }

    pub(in crate::edit_host::video) fn set_hear_video(&mut self, on: bool) {
        Settings::change(|s| s.set_hear_video(on));
        let muted_before = self.state().muted;
        let mut mute: Option<bool> = None;
        if let Some(e) = self.front_editor_mut()
            && let Some(r) = e.sound.record.as_mut()
        {
            // While the take runs the video's sound follows at once (and comes back however
            // the take ends).
            mute = r.set_hear_video(on, muted_before);
        }
        if let Some(m) = mute {
            self.apply(PlayerCommand::SetMute(m));
        }
        push_settings(&self.ui());
        self.video_edit_sync();
    }

    /// "Input channel": the mean of the microphone's channels, or the loudest one.
    pub(in crate::edit_host::video) fn set_loudest(&mut self, on: bool) {
        Settings::change(|s| s.set_loudest(on));
        push_settings(&self.ui());
    }

    /// "Audio delay for recording": kept for every video, used by the next takes.
    pub(in crate::edit_host::video) fn set_delay_ms(&mut self, ms: i32) {
        Settings::change(|s| s.set_delay_ms(f64::from(ms)));
        push_settings(&self.ui());
    }

    /// The settings popup opened: the microphones are listed on a worker.
    pub(in crate::edit_host::video) fn list_mics(&mut self) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let slot = e.sound.mics.clone();
        crate::spawn::named("vuna-record-devices", move || {
            let devices = vuna_record::Recorder::system()
                .input_devices()
                .unwrap_or_default();
            *slot.locked() = Some(devices);
            let w = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    ui.global::<VideoSoundState>().invoke_mics_ready();
                }
            });
        });
    }

    pub(in crate::edit_host::video) fn show_mics(&mut self) {
        let ui = self.ui();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let devices = e.sound.mics.locked().clone().unwrap_or_default();
        let chosen = Settings::load().mic();
        let rows: Vec<MicDevice> = devices
            .iter()
            .map(|d| MicDevice {
                name: d.name.clone().into(),
                chosen: match &chosen {
                    DeviceChoice::Default => false,
                    DeviceChoice::Saved { id, name } => d.id == *id || d.name == *name,
                },
            })
            .collect();
        // The pull-down's rows and the chosen one (-1 the default, -2 one not connected).
        let names: Vec<SharedString> = rows.iter().map(|r| r.name.clone()).collect();
        let at = match &chosen {
            DeviceChoice::Default => -1,
            DeviceChoice::Saved { .. } => {
                rows.iter().position(|r| r.chosen).map_or(-2, |i| i as i32)
            }
        };
        let st = ui.global::<VideoSoundState>();
        st.set_mics(ModelRc::new(VecModel::from(rows)));
        st.set_mic_names(ModelRc::new(VecModel::from(names)));
        st.set_mic_chosen(at);
    }

    /// The microphone test on or off (the meter beside the microphone and in its settings).
    pub(in crate::edit_host::video) fn mic_test(&mut self, on: bool) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if !on {
            e.sound.mic.stop();
            e.sound.mic.failed = None;
        } else if !e.sound.recording() {
            let wake = waker(&weak);
            e.sound.mic.start(
                Settings::load().mic(),
                vuna_record::microphone_permission(),
                mictest::system_opener(),
                wake.clone(),
            );
            if let Some(answer) = e.sound.mic.answer() {
                vuna_record::request_microphone_access(move |granted| {
                    *answer.locked() = Some(granted);
                    wake();
                });
            }
            ensure_ticker(&mut e.sound, &weak);
        }
        e.sound.stamp += 1;
        self.video_edit_sync();
    }

    pub(in crate::edit_host::video) fn choose_mic(&mut self, row: i32) {
        let device = self.front_editor().and_then(|e| {
            let list = e.sound.mics.locked().clone()?;
            usize::try_from(row).ok().and_then(|i| list.get(i).cloned())
        });
        Settings::change(|s| s.set_mic(device.map(|d| (d.id, d.name))));
        push_settings(&self.ui());
        self.show_mics();
        // The test follows the microphone chosen.
        if self.front_editor().is_some_and(|e| e.sound.mic.is_on()) {
            self.mic_test(true);
        }
    }
}
