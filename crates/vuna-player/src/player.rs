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
];

pub struct Player {
    mpv: Arc<Mpv>,
    shared: Arc<Shared>,
    events: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<PlayerState>,
    /// The `libmpv` video output can only start once a render context exists, so an `Open`
    /// that arrives earlier waits here.
    pending_open: Mutex<Option<(String, Option<f64>)>>,
    renderer_attached: AtomicBool,
    shutdown: AtomicBool,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl Player {
    /// `on_change` runs on a background thread whenever the state changed; it should only
    /// schedule a UI refresh.
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        let mpv = Mpv::with_initializer(|init| {
            init.set_property("vo", "libmpv")?;
            init.set_property("profile", "gpu-hq")?;
            init.set_property("hwdec", "auto-safe")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("sub-auto", "fuzzy")?;
            init.set_property("input-default-bindings", "no")?;
            init.set_property("osc", "no")?;
            init.set_property("ytdl", "no")?;
            init.set_property("config", "no")?;
            init.set_property("volume-max", 100)?;
            if let Ok(path) = std::env::var("VUNA_MPV_LOG") {
                init.set_property("log-file", path.as_str())?;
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
            shutdown: AtomicBool::new(false),
            on_change: Box::new(on_change),
        });

        // A second client handle on the same core, so events can be waited for on another thread.
        let events_client = mpv.create_client(Some("vuna_events"))?;
        for (id, (name, format)) in OBSERVED.iter().enumerate() {
            events_client.observe_property(name, *format, id as u64)?;
        }
        let events = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("mpv-events".into())
                .spawn(move || event_loop(events_client, shared))
                .map_err(|e| Error::Other(e.to_string()))?
        };
        Ok(Player {
            mpv,
            shared,
            events: Some(events),
        })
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
        if let Some((path, start)) = self.shared.pending_open.lock().unwrap().take() {
            self.load(&path, start);
        }
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        let result = match cmd {
            PlayerCommand::Open { path, start } => {
                let path = path.to_string_lossy().into_owned();
                if self.shared.renderer_attached.load(Ordering::SeqCst) {
                    self.load(&path, start);
                } else {
                    *self.shared.pending_open.lock().unwrap() = Some((path, start));
                }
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

    /// `set <name> <value>` without waiting for mpv.
    fn set_async(&self, name: &str, value: impl std::fmt::Display) -> libmpv2::Result<()> {
        let value = value.to_string();
        self.command_async(&["set", name, &value])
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
        let err =
            unsafe { libmpv2_sys::mpv_command_async(self.mpv.ctx.as_ptr(), 0, ptrs.as_mut_ptr()) };
        if err < 0 {
            tracing::warn!("mpv async command {:?} failed ({err})", args.first());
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

    fn load(&self, path: &str, start: Option<f64>) {
        // `start` is a global option; it is reset after the file is loaded (see event_loop).
        if let Some(s) = start {
            let _ = self.set_async("start", format!("{s:.3}"));
        }
        // A newly opened video plays; `pause` would otherwise carry over from the last file
        // (e.g. the tab was paused when going Home).
        let _ = self.set_flag_async("pause", false);
        if let Err(e) = self.command_async(&["loadfile", path, "replace"]) {
            tracing::warn!("loadfile failed: {e}");
        }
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
            Some(_) => self
                .mpv
                .set_property("sub-visibility", !st.subtitle_visible),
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
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn event_loop(client: Mpv, shared: Arc<Shared>) {
    while !shared.shutdown.load(Ordering::SeqCst) {
        let Some(event) = client.wait_event(0.5) else {
            continue;
        };
        let changed = match event {
            Ok(Event::Shutdown) => break,
            Ok(Event::PropertyChange { name, change, .. }) => {
                apply_property(&mut shared.state(), name, change);
                true
            }
            Ok(Event::FileLoaded) => {
                let _ = client.set_property("start", "none");
                shared.state().eof = false;
                true
            }
            Ok(Event::EndFile(_)) => false,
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

    #[test]
    fn language_aliases() {
        assert!(lang_matches("jpn", "ja"));
        assert!(lang_matches("ja-JP", "jpn"));
        assert!(lang_matches("eng", "en"));
        assert!(!lang_matches("eng", "ja"));
    }
}
