//! One playback session: an mpv instance driven by [`PlayerCommand`]s, publishing [`PlayerState`].

use crate::Error;
use libmpv2::events::{Event, PropertyData};
use libmpv2::{Format, Mpv};
use serde::Deserialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use vuna_core::command::step_speed;
use vuna_core::{
    Chapter, MediaInfo, PlayerCommand, PlayerState, SeekTarget, Track, TrackKind, TrackSelection,
};

/// Properties mirrored into [`PlayerState`]. The index is the observe id.
const OBSERVED: &[(&str, Format)] = &[
    ("time-pos", Format::Double),
    ("duration", Format::Double),
    ("pause", Format::Flag),
    ("speed", Format::Double),
    ("volume", Format::Double),
    ("mute", Format::Flag),
    ("sub-visibility", Format::Flag),
    ("eof-reached", Format::Flag),
    ("track-list", Format::String),
    ("chapter-list", Format::String),
    ("media-title", Format::String),
    ("path", Format::String),
    ("dwidth", Format::Int64),
    ("dheight", Format::Int64),
    // Not part of `PlayerState`: see `Player::is_idle`.
    ("idle-active", Format::Flag),
];

/// How to load a file: from where, paused or playing, which tracks. Track choices are per-file
/// options, so they don't carry over to the next file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenOptions {
    /// Seconds; `None` (or 0) starts at the beginning.
    pub start: Option<f64>,
    pub paused: bool,
    /// `None`: mpv's choice; `Some(None)`: off; `Some(Some(id))`: that track.
    pub audio: Option<Option<i64>>,
    /// As `audio`.
    pub subtitle: Option<Option<i64>>,
}

pub struct Player {
    /// Async commands go through this handle, the one the event thread reads. mpv queues a reply
    /// event for every async command on the handle that sent it, and refuses further async
    /// commands (`MPV_ERROR_EVENT_QUEUE_FULL`) once about a thousand replies are unread. Sent on
    /// the main handle, whose queue nothing reads, pause/seek/volume would stop working after a
    /// while. Declared before `mpv` so it is released first, as the event thread's own handle
    /// used to be.
    commands: Arc<Mpv>,
    mpv: Arc<Mpv>,
    shared: Arc<Shared>,
    events: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<PlayerState>,
    /// The `libmpv` video output can only start once a render context exists, so an `Open`
    /// that arrives earlier waits here.
    pending_open: Mutex<Option<(String, OpenOptions)>>,
    renderer_attached: AtomicBool,
    /// No file is loaded (mpv's `idle-active`).
    idle: AtomicBool,
    shutdown: AtomicBool,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl Player {
    /// `on_change` runs on a background thread whenever the state changed; it should only
    /// schedule a UI refresh.
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these vuna does not work as designed.
            init.set_property("vo", "libmpv")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("input-default-bindings", "no")?;
            init.set_property("osc", "no")?;
            init.set_property("ytdl", "no")?;
            init.set_property("config", "no")?;
            // Nice to have: a libmpv that rejects one of these still plays, so only warn.
            // `high-quality` is mpv 0.37's name for the deprecated `gpu-hq` alias.
            if let Err(e) = init.set_property("profile", "high-quality") {
                tracing::debug!("mpv profile high-quality unavailable ({e}), trying gpu-hq");
                set_optional(&init, "profile", "gpu-hq");
            }
            set_optional(&init, "hwdec", "auto-safe");
            set_optional(&init, "sub-auto", "fuzzy");
            set_optional(&init, "volume-max", 100);
            // Debug switch: `VUNA_MPV_LOG=<file>` makes mpv write its log there.
            if let Ok(path) = std::env::var("VUNA_MPV_LOG") {
                set_optional(&init, "log-file", path.as_str());
            }
            Ok(())
        })?;
        let mpv = Arc::new(mpv);
        let shared = Arc::new(Shared {
            state: Mutex::new(PlayerState {
                speed: 1.0,
                volume: 100.0,
                subtitle_visible: true,
                ..PlayerState::default()
            }),
            pending_open: Mutex::new(None),
            renderer_attached: AtomicBool::new(false),
            idle: AtomicBool::new(true),
            shutdown: AtomicBool::new(false),
            on_change: Box::new(on_change),
        });

        // A second client handle on the same core, so events can be waited for on another thread.
        // Unnamed: libmpv2 6.0 (edition 2024) frees the name's CString before mpv reads it. When
        // the freed bytes started with a NUL, mpv saw an empty name and returned no client,
        // which libmpv2 doesn't check; the next call crashed (seen in testing, now and then
        // when opening a tab).
        let events_client = Arc::new(mpv.create_client(None)?);
        for (id, (name, format)) in OBSERVED.iter().enumerate() {
            events_client.observe_property(name, *format, id as u64)?;
        }
        let events = {
            let shared = shared.clone();
            let client = events_client.clone();
            std::thread::Builder::new()
                .name("mpv-events".into())
                .spawn(move || event_loop(&client, shared))
                .map_err(|e| Error::Other(e.to_string()))?
        };
        Ok(Player {
            commands: events_client,
            mpv,
            shared,
            events: Some(events),
        })
    }

    /// No file is loaded: before the first open, or once a `Stop` has taken effect (the
    /// decoders are closed by then, which makes freeing the renderer quick).
    pub fn is_idle(&self) -> bool {
        self.shared.idle.load(Ordering::SeqCst)
    }

    pub fn state(&self) -> PlayerState {
        self.shared.state().clone()
    }

    pub(crate) fn mpv(&self) -> &Arc<Mpv> {
        &self.mpv
    }

    /// Called by the renderer once mpv can draw. Starts a waiting `Open`.
    pub(crate) fn renderer_attached(&self) {
        self.shared.renderer_attached.store(true, Ordering::SeqCst);
        if let Some((path, options)) = self.shared.pending_open.lock().unwrap().take() {
            self.load(&path, &options);
        }
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        let result = match cmd {
            PlayerCommand::Open { path, start } => {
                // A newly opened video plays; `pause` would otherwise carry over from the last
                // file (e.g. the tab was paused when going Home).
                self.open_with(
                    &path,
                    OpenOptions {
                        start,
                        ..OpenOptions::default()
                    },
                );
                Ok(())
            }
            PlayerCommand::Play => self.set_flag_async("pause", false),
            PlayerCommand::Pause => self.set_flag_async("pause", true),
            PlayerCommand::TogglePause => {
                // Like YouTube: play from the start again when the video has ended.
                if self.shared.state().eof {
                    let _ = self.command_async(&["seek", "0", "absolute"]);
                    self.set_flag_async("pause", false)
                } else {
                    self.command_async(&["cycle", "pause"])
                }
            }
            PlayerCommand::Stop => self.command_async(&["stop"]),
            PlayerCommand::Seek(target) => {
                let t = self.resolve(target);
                self.command_async(&["seek", &format!("{t:.3}"), "absolute+exact"])
            }
            PlayerCommand::FrameStep { forward } => self.command_async(&[if forward {
                "frame-step"
            } else {
                "frame-back-step"
            }]),
            PlayerCommand::SetSpeed(s) => self.set_async("speed", s.clamp(0.1, 4.0)),
            PlayerCommand::StepSpeed { faster } => {
                let current = self.shared.state().speed;
                self.set_async("speed", step_speed(current, faster))
            }
            PlayerCommand::SetVolume(v) => self.set_async("volume", v.clamp(0.0, 100.0)),
            PlayerCommand::AdjustVolume(d) => {
                let v = (self.shared.state().volume + d).clamp(0.0, 100.0);
                let _ = self.set_flag_async("mute", false);
                self.set_async("volume", v)
            }
            PlayerCommand::SetMute(m) => self.set_flag_async("mute", m),
            PlayerCommand::ToggleMute => self.command_async(&["cycle", "mute"]),
            PlayerCommand::SetSubtitle(sel) => self.select(TrackKind::Subtitle, sel),
            PlayerCommand::SetSubtitleVisible(v) => self.set_flag_async("sub-visibility", v),
            PlayerCommand::ToggleSubtitle => self.toggle_subtitle(),
            PlayerCommand::CycleSubtitle => self.command_async(&["cycle", "sub"]),
            PlayerCommand::ScaleSubtitle(f) => {
                self.command_async(&["multiply", "sub-scale", &f.to_string()])
            }
            PlayerCommand::SetAudio(sel) => self.select(TrackKind::Audio, sel),
            PlayerCommand::CycleAudio => self.command_async(&["cycle", "audio"]),
        };
        if let Err(e) = result {
            tracing::warn!("mpv command failed: {e}");
        }
    }

    /// Fast, approximate seek for dragging the seek bar. Follow it with an exact
    /// [`PlayerCommand::Seek`] when the drag ends.
    pub fn scrub(&self, seconds: f64) {
        let _ = self.command_async(&["seek", &format!("{seconds:.3}"), "absolute+keyframes"]);
    }

    /// Keeps subtitles clear of controls covering the bottom `fraction` (0..1) of the video,
    /// like YouTube lifting captions while its controls are shown.
    pub fn set_bottom_inset(&self, fraction: f64) {
        // sub-margin-y is in script pixels of a 720-line canvas; 22 is mpv's default.
        let margin = 22.0 + fraction.clamp(0.0, 0.5) * 720.0;
        let _ = self.set_async("sub-margin-y", margin.round() as i64);
    }

    /// Plays every file over and over (`loop-file`), for previews: they never run out.
    pub fn set_looping(&self, on: bool) {
        let _ = self.set_async("loop-file", if on { "inf" } else { "no" });
    }

    /// `set <name> <value>` without waiting for mpv.
    fn set_async(&self, name: &str, value: impl std::fmt::Display) -> libmpv2::Result<()> {
        let value = value.to_string();
        self.command_async(&["set", name, &value])
    }

    /// Takes the frame now on screen at full source resolution (subtitles on it, no OSD) on a
    /// background thread and hands it to `done` there. Never blocks the caller, and playback
    /// carries on meanwhile.
    pub fn grab_frame(&self, done: impl FnOnce(Result<crate::Frame, Error>) + Send + 'static) {
        let mpv = self.mpv.clone();
        let spawned = std::thread::Builder::new()
            .name("vuna-frame-grab".into())
            .spawn(move || done(crate::frame::grab(&mpv)));
        if let Err(e) = spawned {
            tracing::warn!("frame grab not started: {e}");
        }
    }

    /// Boolean properties take `yes` / `no`.
    fn set_flag_async(&self, name: &str, value: bool) -> libmpv2::Result<()> {
        self.command_async(&["set", name, if value { "yes" } else { "no" }])
    }

    /// Queues a command without waiting for mpv to run it. The UI thread must never block on the
    /// mpv core, which can be busy decoding (e.g. while seeking repeatedly during a drag).
    fn command_async(&self, args: &[&str]) -> libmpv2::Result<()> {
        let owned: Vec<std::ffi::CString> = args
            .iter()
            .map(|a| std::ffi::CString::new(*a))
            .collect::<Result<_, _>>()
            .map_err(|_| libmpv2::Error::Null)?;
        let mut ptrs: Vec<*const std::ffi::c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: valid handle; mpv copies the arguments before returning.
        let err = unsafe {
            libmpv2_sys::mpv_command_async(self.commands.ctx.as_ptr(), 0, ptrs.as_mut_ptr())
        };
        if err < 0 {
            return Err(libmpv2::Error::Raw(err));
        }
        Ok(())
    }

    /// Loads an external subtitle file for the current video and shows it.
    pub fn add_subtitle(&self, path: &Path) {
        let path = path.to_string_lossy();
        if let Err(e) = self.command_async(&["sub-add", &path, "select"]) {
            tracing::warn!("sub-add failed: {e}");
        }
        let _ = self.set_flag_async("sub-visibility", true);
    }

    /// Loads an external subtitle file into the current video again (selected or not), leaving
    /// subtitle visibility as it is.
    pub fn restore_subtitle(&self, path: &Path, select: bool) {
        let path = path.to_string_lossy();
        let flag = if select { "select" } else { "auto" };
        if let Err(e) = self.command_async(&["sub-add", &path, flag]) {
            tracing::warn!("sub-add failed: {e}");
        }
    }

    /// Loads `path` like [`PlayerCommand::Open`], with more say: paused or playing, and which
    /// audio and subtitle tracks. Used to bring back a video whose player was closed.
    pub fn open_with(&self, path: &Path, options: OpenOptions) {
        let path = path.to_string_lossy().into_owned();
        if self.shared.renderer_attached.load(Ordering::SeqCst) {
            self.load(&path, &options);
        } else {
            *self.shared.pending_open.lock().unwrap() = Some((path, options));
        }
    }

    fn load(&self, path: &str, how: &OpenOptions) {
        let _ = self.set_flag_async("pause", how.paused);
        // Start and tracks are passed as per-file options: mpv restores them when that file
        // ends, however it ends. (Setting the global options instead leaks them into the next
        // file when a load fails.) Named arguments, because mpv 0.38 inserted an `index`
        // argument before `options`, so positional arguments cannot serve both 0.37 and newer.
        let track = |t: Option<i64>| t.map_or_else(|| "no".to_owned(), |id| id.to_string());
        let mut options = Vec::new();
        if let Some(s) = how.start.filter(|s| s.is_finite() && *s > 0.0) {
            options.push(format!("start={s:.3}"));
        }
        if let Some(a) = how.audio {
            options.push(format!("aid={}", track(a)));
        }
        if let Some(s) = how.subtitle {
            options.push(format!("sid={}", track(s)));
        }
        if !options.is_empty() {
            let options = options.join(",");
            match self.command_named_async(&[
                ("name", "loadfile"),
                ("url", path),
                ("flags", "replace"),
                ("options", &options),
            ]) {
                Ok(()) => return,
                Err(e) => tracing::warn!("loadfile with {options} failed ({e}); from 0"),
            }
        }
        if let Err(e) = self.command_async(&["loadfile", path, "replace"]) {
            tracing::warn!("loadfile failed: {e}");
        }
    }

    /// Queues a command given as named arguments (`name` is the command), without waiting for
    /// mpv to run it. Unlike [`Player::command_async`], a command mpv cannot parse (an unknown
    /// argument name, say) is an error.
    fn command_named_async(&self, args: &[(&str, &str)]) -> Result<(), String> {
        use libmpv2_sys::{
            mpv_format_MPV_FORMAT_NODE_MAP, mpv_format_MPV_FORMAT_STRING, mpv_node,
            mpv_node__bindgen_ty_1, mpv_node_list,
        };
        let cstr = |s: &str| std::ffi::CString::new(s).map_err(|_| format!("NUL in {s:?}"));
        let keys: Vec<std::ffi::CString> = args
            .iter()
            .map(|(k, _)| cstr(k))
            .collect::<Result<_, _>>()?;
        let values: Vec<std::ffi::CString> = args
            .iter()
            .map(|(_, v)| cstr(v))
            .collect::<Result<_, _>>()?;
        let mut key_ptrs: Vec<*mut std::ffi::c_char> =
            keys.iter().map(|k| k.as_ptr().cast_mut()).collect();
        let mut value_nodes: Vec<mpv_node> = values
            .iter()
            .map(|v| mpv_node {
                u: mpv_node__bindgen_ty_1 {
                    string: v.as_ptr().cast_mut(),
                },
                format: mpv_format_MPV_FORMAT_STRING,
            })
            .collect();
        let mut list = mpv_node_list {
            num: args.len() as std::ffi::c_int,
            values: value_nodes.as_mut_ptr(),
            keys: key_ptrs.as_mut_ptr(),
        };
        let mut map = mpv_node {
            u: mpv_node__bindgen_ty_1 { list: &mut list },
            format: mpv_format_MPV_FORMAT_NODE_MAP,
        };
        // SAFETY: valid handle; every pointer lives until the call returns, and mpv parses the
        // node into its own command before returning (it neither keeps nor frees our memory).
        let err =
            unsafe { libmpv2_sys::mpv_command_node_async(self.commands.ctx.as_ptr(), 0, &mut map) };
        if err < 0 {
            // SAFETY: mpv_error_string returns a static string for any error code.
            let text = unsafe { std::ffi::CStr::from_ptr(libmpv2_sys::mpv_error_string(err)) };
            return Err(format!("{} ({err})", text.to_string_lossy()));
        }
        Ok(())
    }

    fn resolve(&self, target: SeekTarget) -> f64 {
        let st = self.shared.state();
        let starts: Vec<f64> = st.chapters.iter().map(|c| c.time).collect();
        target.resolve(st.position, st.duration(), &starts)
    }

    fn select(&self, kind: TrackKind, sel: TrackSelection) -> libmpv2::Result<()> {
        let prop = match kind {
            TrackKind::Subtitle => "sid",
            TrackKind::Audio => "aid",
            TrackKind::Video => "vid",
        };
        match sel {
            TrackSelection::Off => self.set_async(prop, "no"),
            TrackSelection::Id(id) => self.set_async(prop, id),
            TrackSelection::Language(lang) => {
                let id = self
                    .shared
                    .state()
                    .tracks_of(kind)
                    .find(|t| {
                        t.language
                            .as_deref()
                            .is_some_and(|l| lang_matches(l, &lang))
                    })
                    .map(|t| t.id);
                match id {
                    Some(id) => {
                        if kind == TrackKind::Subtitle {
                            let _ = self.set_flag_async("sub-visibility", true);
                        }
                        self.set_async(prop, id)
                    }
                    None => Ok(()),
                }
            }
        }
    }

    /// YouTube's `c`: turn captions on (picking the first track if none is selected) or off.
    fn toggle_subtitle(&self) -> libmpv2::Result<()> {
        let st = self.shared.state().clone();
        match st.selected(TrackKind::Subtitle) {
            Some(_) => self.set_flag_async("sub-visibility", !st.subtitle_visible),
            None => match st.tracks_of(TrackKind::Subtitle).next() {
                Some(first) => {
                    self.set_async("sid", first.id)?;
                    self.set_flag_async("sub-visibility", true)
                }
                None => Ok(()),
            },
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        // Wakes the event thread's wait_event.
        let _ = self.mpv.command("quit", &[]);
        if let Some(handle) = self.events.take() {
            let _ = handle.join();
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, PlayerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Sets an option vuna can do without; failure is only logged.
fn set_optional<T: libmpv2::SetData>(init: &libmpv2::MpvInitializer, name: &str, value: T) {
    if let Err(e) = init.set_property(name, value) {
        tracing::warn!("mpv option {name} not applied: {e}");
    }
}

fn event_loop(client: &Mpv, shared: Arc<Shared>) {
    while !shared.shutdown.load(Ordering::SeqCst) {
        let Some(event) = client.wait_event(0.5) else {
            continue;
        };
        let changed = match event {
            Ok(Event::Shutdown) => break,
            Ok(Event::PropertyChange {
                name: "idle-active",
                change,
                ..
            }) => {
                let idle = matches!(change, PropertyData::Flag(true));
                shared.idle.store(idle, Ordering::SeqCst);
                false
            }
            Ok(Event::PropertyChange { name, change, .. }) => {
                apply_property(&mut shared.state(), name, change);
                true
            }
            Ok(Event::FileLoaded) => {
                shared.state().eof = false;
                true
            }
            Ok(_) => false,
            Err(e) => {
                tracing::debug!("mpv event error: {e}");
                false
            }
        };
        if changed {
            (shared.on_change)();
        }
    }
}

fn apply_property(st: &mut PlayerState, name: &str, value: PropertyData<'_>) {
    use PropertyData::*;
    /// The current media entry, created on first use.
    fn m(st: &mut PlayerState) -> &mut MediaInfo {
        st.media.get_or_insert_with(|| MediaInfo {
            path: Default::default(),
            title: String::new(),
            duration: None,
            id: None,
            width: None,
            height: None,
        })
    }
    match (name, value) {
        ("time-pos", Double(v)) => st.position = v,
        ("duration", Double(v)) => m(st).duration = Some(v),
        ("pause", Flag(v)) => st.paused = v,
        ("speed", Double(v)) => st.speed = v,
        ("volume", Double(v)) => st.volume = v,
        ("mute", Flag(v)) => st.muted = v,
        ("sub-visibility", Flag(v)) => st.subtitle_visible = v,
        ("eof-reached", Flag(v)) => st.eof = v,
        ("track-list", Str(json)) => st.tracks = parse_tracks(json),
        ("chapter-list", Str(json)) => st.chapters = parse_chapters(json),
        ("media-title", Str(v)) => m(st).title = v.to_owned(),
        ("path", Str(v)) => m(st).path = Path::new(v).to_path_buf(),
        ("dwidth", Int64(v)) => m(st).width = u32::try_from(v).ok(),
        ("dheight", Int64(v)) => m(st).height = u32::try_from(v).ok(),
        // A property became unavailable (e.g. no file loaded).
        ("time-pos", _) => st.position = 0.0,
        ("duration", _) => {
            if let Some(media) = st.media.as_mut() {
                media.duration = None
            }
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct RawTrack {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    lang: Option<String>,
    codec: Option<String>,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    selected: bool,
}

/// mpv returns node properties such as `track-list` as JSON when asked for a string.
fn parse_tracks(json: &str) -> Vec<Track> {
    let raw: Vec<RawTrack> = serde_json::from_str(json).unwrap_or_default();
    raw.into_iter()
        .filter_map(|t| {
            let kind = match t.kind.as_str() {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(Track {
                id: t.id,
                kind,
                title: t.title,
                language: t.lang,
                codec: t.codec,
                external: t.external,
                selected: t.selected,
            })
        })
        .collect()
}

fn parse_chapters(json: &str) -> Vec<Chapter> {
    #[derive(Deserialize)]
    struct RawChapter {
        time: f64,
        title: Option<String>,
    }
    let mut chapters: Vec<Chapter> = serde_json::from_str::<Vec<RawChapter>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|c| Chapter {
            time: c.time,
            title: c.title.filter(|t| !t.is_empty()),
        })
        .collect();
    chapters.sort_by(|a, b| a.time.total_cmp(&b.time));
    chapters
}

/// `ja` matches `jpn`/`ja-JP`, `en` matches `eng`, etc.
fn lang_matches(track: &str, wanted: &str) -> bool {
    const ALIASES: &[(&str, &str)] = &[
        ("ja", "jpn"),
        ("en", "eng"),
        ("zh", "chi"),
        ("zh", "zho"),
        ("ko", "kor"),
        ("fr", "fre"),
        ("fr", "fra"),
        ("de", "ger"),
        ("de", "deu"),
        ("es", "spa"),
    ];
    let norm = |s: &str| {
        let base = s.split(['-', '_']).next().unwrap_or(s).to_ascii_lowercase();
        ALIASES
            .iter()
            .find(|(_, three)| *three == base)
            .map(|(two, _)| (*two).to_owned())
            .unwrap_or(base)
    };
    norm(track) == norm(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_list_json() {
        let json = r#"[{"id":1,"type":"video","codec":"h264","selected":true},
            {"id":1,"type":"audio","lang":"jpn","title":"Japanese","selected":true},
            {"id":2,"type":"audio","lang":"eng"},
            {"id":1,"type":"sub","lang":"ja","external":true}]"#;
        let tracks = parse_tracks(json);
        assert_eq!(tracks.len(), 4);
        assert_eq!(tracks[1].kind, TrackKind::Audio);
        assert!(tracks[3].external);
    }

    /// A generated clip (FFmpeg's lavfi), so the test needs no media files.
    const CLIP: &str = "av://lavfi:testsrc=duration=30:size=160x120:rate=10";

    /// A player that loads right away and draws nowhere.
    fn headless_player() -> Player {
        let player = Player::new(|| {}).expect("create player");
        player.mpv().set_property("vo", "null").expect("vo=null");
        // Silent, and the same everywhere: without a device mpv would drop the audio track.
        player.mpv().set_property("ao", "null").expect("ao=null");
        player.renderer_attached();
        player
    }

    fn open(player: &Player, path: &str, start: Option<f64>) {
        player.apply(PlayerCommand::Open {
            path: path.into(),
            start,
        });
    }

    /// Waits until `check` holds for the player's state; false on timeout.
    fn wait_for(player: &Player, check: impl Fn(&PlayerState) -> bool) -> bool {
        wait_until(|| check(&player.state()))
    }

    fn wait_until(check: impl Fn() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// Waits until `CLIP` plays and returns its first position past 0.05 s; `None` on timeout.
    fn first_position(player: &Player) -> Option<f64> {
        let position = std::cell::Cell::new(None);
        wait_for(player, |st| {
            let playing = st
                .media
                .as_ref()
                .is_some_and(|m| m.path.to_string_lossy().starts_with("av://lavfi"));
            if playing && st.position > 0.05 {
                position.set(Some(st.position));
            }
            position.get().is_some()
        });
        position.get()
    }

    /// Whether this libmpv plays `CLIP` at all (a plain open, on a throwaway player). The tests
    /// below skip only then; after that, a clip that does not play is a failure.
    fn lavfi_plays() -> bool {
        let player = headless_player();
        open(&player, CLIP, None);
        let plays = first_position(&player).is_some();
        if !plays {
            eprintln!("skipping: {CLIP} did not play (no lavfi in this libmpv?)");
        }
        plays
    }

    #[test]
    fn open_starts_at_the_given_time() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, Some(4.0));
        let pos = first_position(&player).expect("the clip plays from its start time");
        assert!((3.5..6.0).contains(&pos), "started at {pos}");
    }

    #[test]
    fn a_failed_open_does_not_leak_its_start_time() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, "/nonexistent/vuna-test/missing.mkv", Some(5.0));
        // Give the failed load time to end before the next one replaces it.
        std::thread::sleep(std::time::Duration::from_millis(300));
        open(&player, CLIP, None);
        let pos = first_position(&player).expect("the next file plays");
        assert!(pos < 3.0, "the next file started at {pos}");
    }

    #[test]
    fn open_with_can_start_paused() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        let how = OpenOptions {
            start: Some(12.0),
            paused: true,
            ..OpenOptions::default()
        };
        player.open_with(Path::new(CLIP), how);
        assert!(wait_for(&player, |st| st
            .media
            .as_ref()
            .is_some_and(|m| m.duration.is_some())
            && st.position > 11.0));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = player.state();
        assert!(st.paused, "paused");
        assert!((11.5..12.5).contains(&st.position), "at {}", st.position);
    }

    /// Loaded paused at its end, a file stops on the last frame without reaching eof; loaded
    /// playing, it reaches eof at once and stays there (keep-open pauses).
    #[test]
    fn opening_at_the_end_ends() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        let how = OpenOptions {
            start: Some(30.0),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(CLIP), how);
        assert!(
            wait_for(&player, |st| st.eof && st.paused),
            "eof never reached: {:?}",
            player.state()
        );
    }

    #[test]
    fn track_choices_do_not_carry_over_to_the_next_file() {
        if !lavfi_plays() {
            return;
        }
        // Video plus two sine tones: two audio tracks (played to the null output).
        let clip = "av://lavfi:testsrc=duration=30:size=160x120:rate=10[out0];\
            sine=f=440:duration=30[out1];sine=f=660:duration=30[out2]";
        let player = headless_player();
        let audio = |st: &PlayerState| st.selected(TrackKind::Audio).map(|t| t.id);
        let loaded = |st: &PlayerState| st.tracks_of(TrackKind::Audio).count() == 2;
        let second = OpenOptions {
            audio: Some(Some(2)),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(clip), second);
        assert!(wait_for(&player, |st| loaded(st) && audio(st) == Some(2)));
        let off = OpenOptions {
            audio: Some(None),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(clip), off);
        assert!(wait_for(&player, |st| loaded(st) && st.position > 0.3));
        assert_eq!(audio(&player.state()), None, "audio off as asked");
        open(&player, clip, None);
        assert!(
            wait_for(&player, |st| audio(st) == Some(1)),
            "the next file picks its audio again: {:?}",
            player.state().tracks
        );
    }

    #[test]
    fn idle_until_open_and_again_after_stop() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        assert!(!player.is_idle(), "playing");
        player.apply(PlayerCommand::Stop);
        assert!(wait_until(|| player.is_idle()), "idle after stop");
    }

    /// mpv answers every async command with a reply event on the handle that sent it. Those
    /// replies must not pile up unread until mpv's event queue is full, or later commands fail.
    #[test]
    fn async_commands_keep_working_after_thousands_of_them() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        let mut failed = 0;
        for i in 0..3000 {
            let value = if i % 2 == 0 { "1.0" } else { "1.01" };
            if player.command_async(&["set", "sub-scale", value]).is_err() {
                failed += 1;
            }
            // Paced like a busy UI (a seek-bar drag), not a tight loop.
            if i % 20 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(failed, 0, "async commands rejected");
        player.apply(PlayerCommand::SetVolume(37.0));
        assert!(
            wait_for(&player, |st| (st.volume - 37.0).abs() < 0.01),
            "volume did not follow: {:?}",
            player.state().volume
        );
        player.apply(PlayerCommand::Pause);
        assert!(wait_for(&player, |st| st.paused), "pause did not follow");
        player.apply(PlayerCommand::Play);
        assert!(wait_for(&player, |st| !st.paused), "play did not follow");
    }

    #[test]
    fn toggle_subtitle_flips_visibility_and_selects_a_track() {
        let srt = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clip-4k.srt");
        if !lavfi_plays() || !srt.exists() {
            eprintln!("skipping: lavfi or {} missing", srt.display());
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        player.add_subtitle(&srt);
        let sub = |st: &PlayerState| st.selected(TrackKind::Subtitle).is_some();
        assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| !st.subtitle_visible), "hidden");
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| st.subtitle_visible), "shown again");
        // Deselected: toggling picks the first track and shows it.
        player.apply(PlayerCommand::SetSubtitle(TrackSelection::Off));
        assert!(wait_for(&player, |st| !sub(st)));
        player.apply(PlayerCommand::SetSubtitleVisible(false));
        assert!(wait_for(&player, |st| !st.subtitle_visible));
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
    }

    #[test]
    fn language_aliases() {
        assert!(lang_matches("jpn", "ja"));
        assert!(lang_matches("ja-JP", "jpn"));
        assert!(lang_matches("eng", "en"));
        assert!(!lang_matches("eng", "ja"));
    }
}
