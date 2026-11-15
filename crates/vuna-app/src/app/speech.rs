//! "Make subtitles": subtitles from what is said in a video (issue #12), made on this computer by
//! `vuna_speech`. This file joins it to the window: the gear menu's row and the sheet that asks
//! the first time (`SpeechSheet`), Settings → Automatic subtitles (`SpeechChoices`), the badge of
//! a run, the model downloads, and loading the new file into the video when it is done.
//!
//! One run at a time for the whole app, on a thread of its own at a low priority; its progress is
//! shared through `RUN` and every window is woken to show it. The window the run started in takes
//! its result in its sync: the file is added to the video (still open in that tab) and selected.
//! A file that had to go to the cache (the video's folder could not be written) is added again
//! whenever the video opens.

use super::*;
use crate::{SpeechChoice, SpeechModelRow, SpeechState};
use std::collections::HashMap;
use std::sync::OnceLock;
use vuna_speech::CancelFlag;
use vuna_speech::apple::{self, Support};
use vuna_speech::catalog::{self, Model};
use vuna_speech::export::{self as subs_export, Format};
use vuna_speech::output::Ledger;
use vuna_speech::{Engine, Error as SpeechError, Outcome, Progress, Request, Stage};

/// The run of the app, if any.
static RUN: Mutex<Option<Run>> = Mutex::new(None);
/// A model downloaded from Settings, if any (one at a time).
static DOWNLOAD: Mutex<Option<Download>> = Mutex::new(None);
/// What Apple's helper said this Mac can do: asked once, on a thread.
static SUPPORT: OnceLock<Option<Support>> = OnceLock::new();
static SUPPORT_ASKED: AtomicBool = AtomicBool::new(false);
/// How the last run ended, for `subtitles_status`.
static LAST: Mutex<Option<serde_json::Value>> = Mutex::new(None);
/// The threads of runs and downloads, joined when vuna quits (see [`shutdown`]).
static THREADS: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());
/// Bumped when the models on disk or the choices change: windows publish the list again.
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// The stage numbers of `SpeechState.busy-stage`.
const STAGE_PREPARING: i32 = 0;
const STAGE_INSTALLING: i32 = 1;
const STAGE_LISTENING: i32 = 2;
const STAGE_WRITING: i32 = 3;
const STAGE_DOWNLOADING: i32 = 4;

struct Run {
    video: PathBuf,
    window: WindowId,
    tab: TabId,
    /// The Whisper model it uses (and may be downloading), by id.
    model: Option<&'static str>,
    cancel: CancelFlag,
    live: Arc<Mutex<Live>>,
}

#[derive(Default)]
struct Live {
    stage: i32,
    percent: i32,
    result: Option<Result<Outcome, Failure>>,
}

/// Why a run did not make a file.
#[derive(Clone, Debug, PartialEq)]
enum Failure {
    Cancelled,
    NoAudio,
    NoSpeech,
    NoFfmpeg,
    NotAllowed,
    Unsupported,
    Download(String),
    Other(String),
}

impl From<SpeechError> for Failure {
    fn from(e: SpeechError) -> Self {
        match e {
            SpeechError::Cancelled => Failure::Cancelled,
            SpeechError::NoAudio => Failure::NoAudio,
            SpeechError::NoSpeech => Failure::NoSpeech,
            SpeechError::NotAuthorized => Failure::NotAllowed,
            SpeechError::Unsupported => Failure::Unsupported,
            other => Failure::Other(other.to_string()),
        }
    }
}

/// Bytes there are and will be, and the outcome once over.
type Fetched = (u64, u64, Option<Result<(), String>>);

struct Download {
    model: &'static Model,
    cancel: CancelFlag,
    /// Bytes there are and will be; the outcome once over.
    live: Arc<Mutex<Fetched>>,
}

/// The window's part.
#[derive(Default)]
pub(super) struct Speech {
    /// The list generation this window shows.
    published: u64,
    /// Last saved path sent to the editor; do not overwrite a draft on progress updates.
    published_model_path: Option<String>,
    /// The video the sheet is about: its player and file.
    sheet_for: Option<(TabId, PathBuf)>,
    /// The cached subtitles were added to these players' videos.
    restored: HashMap<TabId, PathBuf>,
    /// The files made for the video in front, read from the ledger for that video and list
    /// generation.
    made: Option<(PathBuf, u64, Vec<PathBuf>)>,
    /// What the gear menu's choices of "Make subtitles" stand for, in their order.
    choices: Vec<Choice>,
    /// How the "Export subtitles" started ended, put here by the dialog's threads.
    exported: Arc<Mutex<Vec<Result<PathBuf, ExportFailure>>>>,
}

/// An engine or a model to make subtitles with (`SpeechState.choices`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Choice {
    Apple,
    Whisper(&'static str),
    Local,
}

/// A subtitle track to export, owned (it goes to a worker).
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// A file of its own, with the codec mpv gave it when known.
    File {
        path: PathBuf,
        codec: Option<String>,
    },
    /// A subtitle stream of the video, by its place among the video's subtitle streams.
    Stream {
        video: PathBuf,
        index: i64,
        codec: Option<String>,
    },
}

impl Source {
    fn file(path: PathBuf) -> Source {
        Source::File { path, codec: None }
    }

    fn track(&self) -> subs_export::Track<'_> {
        match self {
            Source::File { path, .. } => subs_export::Track::File(path),
            Source::Stream {
                video,
                index,
                codec,
            } => subs_export::Track::Stream {
                video,
                index: *index,
                codec: codec.as_deref(),
            },
        }
    }

    /// Subtitles drawn as pictures, which have no text.
    fn is_picture(&self) -> bool {
        match self {
            Source::Stream { codec, .. } => {
                codec.as_deref().is_some_and(subs_export::is_picture_codec)
            }
            Source::File { path, codec } => {
                codec.as_deref().is_some_and(subs_export::is_picture_codec)
                    || subs_export::is_picture_file(path)
            }
        }
    }

    /// The file read, which an export must not write over.
    fn own_file(&self) -> Option<&Path> {
        match self {
            Source::File { path, .. } => Some(path),
            Source::Stream { .. } => None,
        }
    }
}

/// Why an export made no file.
#[derive(Clone, Debug, PartialEq)]
enum ExportFailure {
    Picture,
    Other(String),
}

/// The subtitle track of a player to export: the one shown, else one vuna made (`made`), else
/// the first; a made file that is not loaded when there is none. A track inside the video is
/// named by its place among the video's own subtitle tracks (in mpv's order, which is the
/// file's), as ffmpeg's `-map 0:s:<n>` takes it.
fn export_source(st: &PlayerState, video: &Path, made: &[PathBuf]) -> Option<Source> {
    let tracks: Vec<&vuna_core::Track> = st.tracks_of(vuna_core::TrackKind::Subtitle).collect();
    let mut inside: Vec<i64> = tracks
        .iter()
        .filter(|t| !t.external)
        .map(|t| t.id)
        .collect();
    inside.sort_unstable();
    let of = |t: &vuna_core::Track| -> Option<Source> {
        if t.external {
            return t.file.as_ref().map(|f| Source::File {
                path: PathBuf::from(f),
                codec: t.codec.clone(),
            });
        }
        let index = inside.iter().position(|id| *id == t.id)?;
        Some(Source::Stream {
            video: video.to_path_buf(),
            index: i64::try_from(index).ok()?,
            codec: t.codec.clone(),
        })
    };
    let is_made = |t: &&&vuna_core::Track| {
        t.file
            .as_deref()
            .is_some_and(|f| made.iter().any(|m| m == Path::new(f)))
    };
    tracks
        .iter()
        .find(|t| t.selected)
        .or_else(|| tracks.iter().find(is_made))
        .or_else(|| tracks.first())
        .and_then(|t| of(t))
        .or_else(|| made.last().cloned().map(Source::file))
}

/// A subtitle file named after `video`: `<stem>.<ext>` or `<stem>.<language>.<ext>` (a code
/// such as `ja` or `pt-BR`, or vuna's `auto`), so that `Show.S01E02.srt` is not taken for
/// `Show.mkv`'s.
fn named_after(file: &Path, stem: &str) -> bool {
    let Some(name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return false;
    };
    let Some(rest) = name.strip_prefix(stem).and_then(|r| r.strip_prefix('.')) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('.').collect();
    let Some(ext) = parts.pop() else {
        return false;
    };
    let subtitle = matches!(
        ext.to_ascii_lowercase().as_str(),
        "srt" | "vtt" | "ass" | "ssa"
    );
    let language = |p: &str| {
        let base = p.split(['-', '_']).next().unwrap_or(p);
        (2..=3).contains(&base.len()) && base.chars().all(|c| c.is_ascii_alphabetic())
            || p.starts_with("auto")
    };
    subtitle && parts.iter().all(|p| language(p)) && parts.len() <= 2
}

/// The subtitles of a video that is not open: a file vuna made for it, else a subtitle file
/// beside it named after it (`movie.srt`, `movie.en.vtt`), else its first subtitle stream.
/// Reads the folder: off the UI thread.
fn closed_source(video: &Path, made: &[PathBuf]) -> Source {
    if let Some(m) = made.last() {
        return Source::file(m.clone());
    }
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned());
    if let (Some(dir), Some(stem)) = (video.parent(), stem) {
        let mut beside: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| named_after(p, &stem))
            .collect();
        beside.sort();
        if let Some(p) = beside.into_iter().next() {
            return Source::file(p);
        }
    }
    Source::File {
        path: video.to_path_buf(),
        codec: None,
    }
}

/// Reads `source` and writes it to `dest`, in the format its name says (it must say one, see
/// [`subs_export::check_dest`]), never over `video` or the file read. Returns how many cues were
/// written. Runs off the UI thread: ffmpeg may read a whole film for a track inside it.
fn export_to(source: &Source, dest: &Path, video: &Path) -> Result<usize, ExportFailure> {
    let mut protected = vec![video];
    protected.extend(source.own_file());
    let format = subs_export::check_dest(dest, &protected)
        .map_err(|e| ExportFailure::Other(e.to_string()))?;
    if source.is_picture() {
        return Err(ExportFailure::Picture);
    }
    let needs_ffmpeg = !matches!(
        source,
        Source::File { path, .. } if matches!(Format::of_path(path), Some(Format::Srt | Format::Vtt))
    );
    let ffmpeg = if needs_ffmpeg {
        vuna_speech::Ffmpeg::locate(ffmpeg_setting().as_deref())
            .ok()
            .map(|f| f.ffmpeg)
    } else {
        None
    };
    let cues = subs_export::read_track(&source.track(), ffmpeg.as_deref(), &CancelFlag::new())
        .map_err(|e| match e {
            subs_export::ReadError::Picture => ExportFailure::Picture,
            other => ExportFailure::Other(other.to_string()),
        })?;
    let (text, written) = subs_export::write_counted(&cues, format);
    // Read whole before it is written.
    let tmp = dest.with_file_name(format!(
        ".{}.vuna-{}",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, dest))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ExportFailure::Other(e.to_string())
        })?;
    Ok(written)
}

/// The engine in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Apple,
    Whisper,
}

/// Wakes every window (from any thread) to show what changed.
fn wake_all() {
    let _ = slint::invoke_from_event_loop(|| {
        crate::windows::each_ui(|ui| ui.invoke_sync_tick());
    });
}

fn changed() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Starts a worker thread whose end vuna waits for when it quits. `false` when it did not start.
fn spawn_worker(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    match std::thread::Builder::new().name(name.into()).spawn(f) {
        Ok(handle) => {
            let mut threads = THREADS.locked();
            threads.retain(|t| !t.is_finished());
            threads.push(handle);
            true
        }
        Err(e) => {
            tracing::warn!("thread {name} not started: {e}");
            false
        }
    }
}

/// `f`, with a panic turned into an error: a run that panics must not leave the app busy.
fn guarded<T>(f: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(Failure::Other("the subtitle thread failed".into())))
}

/// How a run ended, as `subtitles_status` tells it.
fn last_json(video: &Path, result: &Result<Outcome, Failure>) -> serde_json::Value {
    match result {
        Ok(o) => serde_json::json!({
            "video": video,
            "path": o.path,
            "cues": o.cues,
            "language": o.language,
        }),
        Err(f) => serde_json::json!({
            "video": video,
            "error": format!("{f:?}"),
        }),
    }
}

/// When vuna quits: the run and the download are stopped and their threads waited for (a few
/// seconds at most), so the Whisper model is let go of before the process ends (ggml's Metal
/// device checks at exit that nothing still holds it), the speech helper and ffmpeg are
/// killed, and the temporary sound file is removed.
pub(crate) fn shutdown() {
    if let Some(run) = RUN.locked().as_ref() {
        run.cancel.cancel();
    }
    if let Some(d) = DOWNLOAD.locked().as_ref() {
        d.cancel.cancel();
    }
    let threads: Vec<_> = std::mem::take(&mut *THREADS.locked());
    let deadline = Instant::now() + Duration::from_secs(10);
    for t in threads {
        while !t.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if t.is_finished() {
            let _ = t.join();
        } else {
            tracing::warn!("a subtitle thread did not stop in time");
        }
    }
}

/// What Apple's engine can do here; asks the helper on a thread the first time (`None` until it
/// answers, and when there is no helper).
fn support() -> Option<&'static Support> {
    if let Some(s) = SUPPORT.get() {
        return s.as_ref();
    }
    if !SUPPORT_ASKED.swap(true, Ordering::AcqRel) {
        let started = crate::spawn::named("speech-check", || {
            let found = apple::find_helper().and_then(|h| apple::check(&h));
            let _ = SUPPORT.set(found.filter(|s| s.analyzer || s.legacy));
            changed();
            wake_all();
        });
        if !started {
            let _ = SUPPORT.set(None);
        }
    }
    None
}

/// [`support`], waiting up to a few seconds for the helper's answer when it is still to come.
fn support_wait() -> Option<&'static Support> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(s) = support() {
            return Some(s);
        }
        if SUPPORT.get().is_some() || Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn data_dir() -> Option<PathBuf> {
    vuna_library::profile::profile().map(|p| p.data)
}

fn cache_dir() -> Option<PathBuf> {
    vuna_library::profile::profile().map(|p| p.cache)
}

fn models_dir() -> Option<PathBuf> {
    data_dir().map(|d| catalog::models_dir(&d))
}

/// The ffmpeg path of the video editor's settings, if any (as play on a device reads it).
fn ffmpeg_setting() -> Option<PathBuf> {
    let text = std::fs::read_to_string(crate::prefs::config_dir()?.join("video-edit.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let path = value.get("ffmpeg")?.as_str()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// The language code of the first of the system's preferred languages.
fn system_language() -> String {
    sys_locale::get_locales()
        .next()
        .and_then(|l| l.split(['-', '_']).next().map(str::to_lowercase))
        .unwrap_or_else(|| "en".into())
}

impl App {
    fn speech_kind(&self) -> Kind {
        // While the helper has not answered yet (just after start), a Mac with the helper counts
        // as having Apple's engine: the choice is not changed (nor saved) for a moment's wait.
        let pending = SUPPORT.get().is_none() && apple::find_helper().is_some();
        let apple_ok = support().is_some() || (cfg!(target_os = "macos") && pending);
        match self.prefs.borrow().speech_engine.as_str() {
            "whisper" if vuna_speech::WHISPER => Kind::Whisper,
            "apple" if apple_ok => Kind::Apple,
            _ if apple_ok => Kind::Apple,
            _ => Kind::Whisper,
        }
    }

    fn speech_model(&self) -> &'static Model {
        catalog::model(&self.prefs.borrow().speech_model)
            .or_else(|| catalog::model(catalog::DEFAULT_MODEL))
            .expect("the default model is in the catalogue")
    }

    /// The language chosen, as a code, or `None` for Automatic.
    fn speech_language(&self) -> Option<String> {
        let l = self.prefs.borrow().speech_language.clone();
        matches!(l.as_str(), "ja" | "en").then_some(l)
    }

    /// "Make subtitles" (the gear menu, the palette, the subtitles button): for the video in
    /// front. Subtitles made for it already are shown instead (making them again is
    /// [`App::speech_make_with`]).
    pub fn speech_make(&mut self) {
        let made = self.speech_made_files();
        if let Some(file) = made.last() {
            self.ui()
                .global::<crate::VideoView>()
                .set_settings_open(false);
            self.speech_show_made(file);
            return;
        }
        self.speech_make_new();
    }

    /// The subtitles vuna made for the video in front are shown: their track is chosen (added
    /// first when it is not loaded) and the subtitles turned on.
    fn speech_show_made(&mut self, file: &Path) {
        let Some(tab) = self.front_video_mut() else {
            return;
        };
        let id = tab
            .state
            .tracks_of(vuna_core::TrackKind::Subtitle)
            .find(|t| t.file.as_deref().is_some_and(|f| Path::new(f) == file))
            .map(|t| t.id);
        match id {
            Some(id) => tab.apply(PlayerCommand::SetSubtitle(vuna_core::TrackSelection::Id(
                id,
            ))),
            None => tab.add_subtitle_in(file, language_of(file).as_deref()),
        }
        tab.apply(PlayerCommand::SetSubtitleVisible(true));
        self.poke();
    }

    /// The gear menu's choices of "Make subtitles": makes them (again) with choice `index`
    /// (an engine, or a downloaded Whisper model), which is the one used from now on.
    pub fn speech_make_with(&mut self, index: i32) {
        let Some(choice) = usize::try_from(index)
            .ok()
            .and_then(|i| self.speech.choices.get(i).copied())
        else {
            return;
        };
        crate::prefs::update(&self.prefs, |p| match choice {
            Choice::Apple => p.speech_engine = "apple".into(),
            Choice::Whisper(id) => {
                p.speech_engine = "whisper".into();
                p.speech_model = id.into();
                p.speech_model_path.clear();
            }
            Choice::Local => p.speech_engine = "whisper".into(),
        });
        changed();
        self.speech_publish(true);
        self.speech_make_new();
    }

    /// The files vuna made for the video in front that are still there, newest last (read once
    /// for each video and list generation).
    fn speech_made_files(&mut self) -> Vec<PathBuf> {
        let Some(path) = self.front_video().and_then(|t| t.path.clone()) else {
            return Vec::new();
        };
        let generation = GENERATION.load(Ordering::Acquire);
        if let Some((p, g, files)) = &self.speech.made
            && *p == path
            && *g == generation
        {
            // A file deleted since (outside vuna) is not shown.
            return files.iter().filter(|f| f.is_file()).cloned().collect();
        }
        let files = data_dir()
            .map(|d| Ledger::load(&d).made_for(&path))
            .unwrap_or_default();
        self.speech.made = Some((path, generation, files.clone()));
        files
    }

    /// Makes subtitles for the video in front. The first time, or when the model chosen still
    /// has to be downloaded, the sheet asks; else the run starts.
    fn speech_make_new(&mut self) {
        let _ = support();
        let ui = self.ui();
        let state = ui.global::<SpeechState>();
        ui.global::<crate::VideoView>().set_settings_open(false);
        let Some(tab) = self.front_video() else {
            return;
        };
        let Some(path) = tab.path.clone().filter(|p| p.is_file()) else {
            self.note_requested(state.get_not_local_note());
            return;
        };
        let id = tab.id;
        if let Some(run) = RUN.locked().as_ref()
            && run.live.locked().result.is_none()
        {
            if run.video != path {
                self.note_requested(state.get_busy_note());
            }
            return;
        }
        let local_path = self.prefs.borrow().speech_model_path.clone();
        if self.speech_kind() == Kind::Whisper
            && !local_path.is_empty()
            && !Path::new(&local_path).is_file()
        {
            self.note_requested(state.get_local_model_missing_note());
            return;
        }
        let needs_download = self.speech_kind() == Kind::Whisper
            && self.prefs.borrow().speech_model_path.is_empty()
            && models_dir().is_none_or(|d| !self.speech_model().is_downloaded(&d));
        if !self.prefs.borrow().speech_confirmed || needs_download {
            self.speech.sheet_for = Some((id, path.clone()));
            state.set_sheet_video(crate::folder::file_name(&path).into());
            self.speech_publish(true);
            state.set_sheet_open(true);
            return;
        }
        self.speech_start_run(id, path);
    }

    /// The sheet's "Make subtitles".
    pub fn speech_sheet_start(&mut self) {
        let ui = self.ui();
        ui.global::<SpeechState>().set_sheet_open(false);
        let Some((id, path)) = self.speech.sheet_for.take() else {
            return;
        };
        // The engine the sheet showed is the one used from now on.
        let engine = match self.speech_kind() {
            Kind::Apple => "apple",
            Kind::Whisper => "whisper",
        };
        crate::prefs::update(&self.prefs, |p| {
            p.speech_confirmed = true;
            p.speech_engine = engine.into();
        });
        self.speech_start_run(id, path);
    }

    /// The sheet is open: Esc closes it.
    pub fn speech_sheet_open(&self) -> bool {
        self.speech.sheet_for.is_some()
    }

    pub fn speech_close_sheet(&mut self) {
        self.speech.sheet_for = None;
        self.ui().global::<SpeechState>().set_sheet_open(false);
    }

    /// Starts a run for the video `path` of player `tab`.
    fn speech_start_run(&mut self, tab: TabId, path: PathBuf) {
        let (Some(data), Some(cache)) = (data_dir(), cache_dir()) else {
            return;
        };
        let mut kind = self.speech_kind();
        if kind == Kind::Apple && support_wait().is_none() {
            if !vuna_speech::WHISPER {
                let note = self.ui().global::<SpeechState>().get_failed_note();
                self.note_requested(note);
                return;
            }
            kind = Kind::Whisper;
        }
        let language = self.speech_language();
        let (audio_track, track_language) = self
            .video_by_id(tab)
            .map(|t| audio_track(&t.state))
            .unwrap_or((0, None));
        let engine = match kind {
            Kind::Apple => {
                let Some((helper, support)) = apple::find_helper().zip(support()) else {
                    return;
                };
                let wanted = language
                    .clone()
                    .or(track_language)
                    .unwrap_or_else(system_language);
                let locale = support
                    .locale_for(&wanted)
                    .or_else(|| support.locale_for("en"))
                    .unwrap_or_else(|| "en-US".into());
                Prepared::Apple(Engine::Apple {
                    helper,
                    locale,
                    legacy: std::env::var_os("VUNA_SPEECH_LEGACY").is_some(),
                })
            }
            Kind::Whisper => {
                prepared_whisper(self.speech_model(), &self.prefs.borrow().speech_model_path)
            }
        };
        let model = match &engine {
            Prepared::Whisper(m) => Some(m.id),
            Prepared::Apple(_) | Prepared::Local(_) => None,
        };
        let live = Arc::new(Mutex::new(Live::default()));
        let cancel = CancelFlag::new();
        *RUN.locked() = Some(Run {
            video: path.clone(),
            window: self.window,
            tab,
            model,
            cancel: cancel.clone(),
            live: live.clone(),
        });
        let job = Job {
            video: path,
            engine,
            language,
            audio_track,
            data,
            cache,
        };
        let worker_live = live.clone();
        let started = spawn_worker("speech", move || {
            lower_priority();
            let video = job.video.clone();
            let result = guarded(|| job.run(&cancel, &worker_live));
            *LAST.locked() = Some(last_json(&video, &result));
            worker_live.locked().result = Some(result);
            changed();
            wake_all();
        });
        if !started {
            live.locked().result = Some(Err(Failure::Other("no thread".into())));
        }
        self.speech_publish(false);
    }

    /// The badge's ×.
    pub fn speech_cancel(&mut self) {
        if let Some(run) = RUN.locked().as_ref() {
            run.cancel.cancel();
        }
    }

    pub fn speech_pick_engine(&mut self, engine: i32) {
        let name = if engine == 0 { "apple" } else { "whisper" };
        crate::prefs::update(&self.prefs, |p| p.speech_engine = name.into());
        changed();
        self.speech_publish(true);
    }

    pub fn speech_pick_model(&mut self, id: &str) {
        if catalog::model(id).is_none() {
            return;
        }
        crate::prefs::update(&self.prefs, |p| {
            p.speech_model = id.into();
            p.speech_model_path.clear();
        });
        changed();
        self.speech_publish(true);
    }

    pub fn speech_use_model_path(&mut self, path: &str) {
        let path = path.trim();
        crate::prefs::update(&self.prefs, |p| {
            p.speech_model_path = path.into();
            p.speech_engine = "whisper".into();
        });
        changed();
        self.speech_publish(true);
    }

    pub fn speech_pick_language(&mut self, language: i32) {
        let code = match language {
            1 => "ja",
            2 => "en",
            _ => "",
        };
        crate::prefs::update(&self.prefs, |p| p.speech_language = code.into());
        changed();
        self.speech_publish(true);
    }

    /// Settings: downloads a model (one at a time).
    pub fn speech_download(&mut self, id: &str) {
        let (Some(model), Some(dir)) = (catalog::model(id), models_dir()) else {
            return;
        };
        let mut slot = DOWNLOAD.locked();
        if slot.as_ref().is_some_and(|d| d.live.locked().2.is_none()) {
            return;
        }
        let cancel = CancelFlag::new();
        let live = Arc::new(Mutex::new((0, model.size, None)));
        *slot = Some(Download {
            model,
            cancel: cancel.clone(),
            live: live.clone(),
        });
        drop(slot);
        let thread_live = live.clone();
        let started = spawn_worker("speech-download", move || {
            lower_priority();
            let mut last = 0u64;
            let progress_live = thread_live.clone();
            let result = guarded(|| {
                vuna_speech::download::download(model, &dir, &cancel, &mut |have, of| {
                    progress_live.locked().0 = have;
                    progress_live.locked().1 = of;
                    // A wake for every percent is plenty.
                    if have.saturating_sub(last) * 100 >= of.max(1) {
                        last = have;
                        wake_all();
                    }
                })
                .map_err(|e| Failure::Download(e.to_string()))
            });
            thread_live.locked().2 = Some(result.map(drop).map_err(|e| match e {
                Failure::Download(e) => e,
                other => format!("{other:?}"),
            }));
            changed();
            wake_all();
        });
        if !started {
            live.locked().2 = Some(Err("no thread".into()));
        }
        changed();
        self.speech_publish(true);
    }

    pub fn speech_cancel_download(&mut self) {
        if let Some(d) = DOWNLOAD.locked().as_ref() {
            d.cancel.cancel();
        }
        if let Some(run) = RUN.locked().as_ref()
            && run.live.locked().stage == STAGE_DOWNLOADING
        {
            run.cancel.cancel();
        }
    }

    /// Settings: deletes a downloaded model.
    pub fn speech_delete(&mut self, id: &str) {
        let (Some(model), Some(dir)) = (catalog::model(id), models_dir()) else {
            return;
        };
        let in_use = RUN
            .locked()
            .as_ref()
            .is_some_and(|r| r.model == Some(model.id) && r.live.locked().result.is_none());
        if in_use || vuna_speech::download::is_downloading(model, &dir) {
            let note = self.ui().global::<SpeechState>().get_model_busy_note();
            self.note_requested(note);
            return;
        }
        if let Err(e) = catalog::remove(model, &dir) {
            tracing::warn!("model {id} not deleted: {e}");
        }
        changed();
        self.speech_publish(true);
    }

    /// In every sync: the run's progress and result, downloads, the list of models when it
    /// changed, and the cached subtitles of videos that just opened.
    pub(super) fn speech_sync(&mut self) {
        self.speech_take_result();
        self.speech_take_export();
        self.speech_take_download();
        let generation = GENERATION.load(Ordering::Acquire);
        let rows = generation != self.speech.published
            || DOWNLOAD.locked().is_some()
            || RUN
                .locked()
                .as_ref()
                .is_some_and(|r| r.live.locked().stage == STAGE_DOWNLOADING);
        self.speech_publish(rows);
        self.speech.published = generation;
        self.speech_restore_cached();
    }

    /// Writes what the window shows into `SpeechState`. `rows`: the list of models too.
    fn speech_publish(&mut self, rows: bool) {
        let ui = self.ui();
        let s = ui.global::<SpeechState>();
        let (dl_model, dl_fraction) = self.speech_downloading();
        s.set_downloading(dl_model.is_some());
        // The choices and the list change only with a new generation (or a download going on).
        if rows {
            s.set_apple_available(support().is_some());
            s.set_whisper_available(vuna_speech::WHISPER);
            let kind = self.speech_kind();
            s.set_engine(if kind == Kind::Apple { 0 } else { 1 });
            s.set_language(match self.speech_language().as_deref() {
                Some("ja") => 1,
                Some("en") => 2,
                _ => 0,
            });
            let strings = ui.global::<crate::Strings>();
            let auto = match system_language().as_str() {
                "ja" => strings.invoke_track_language("Japanese".into()).to_string(),
                "en" => strings.invoke_track_language("English".into()).to_string(),
                other => other.to_uppercase(),
            };
            s.set_apple_auto_language(auto.into());
            let model = self.speech_model();
            let local_path = self.prefs.borrow().speech_model_path.clone();
            if self.speech.published_model_path.as_deref() != Some(local_path.as_str()) {
                s.set_model_path(local_path.clone().into());
                self.speech.published_model_path = Some(local_path.clone());
            }
            s.set_local_model(!local_path.is_empty());
            s.set_japanese_only(local_path.is_empty() && model.japanese_only());
            let dir = models_dir();
            s.set_model_ready(if local_path.is_empty() {
                dir.as_deref().is_some_and(|d| model.is_downloaded(d))
            } else {
                Path::new(&local_path).is_file()
            });
            s.set_model_size(crate::dupes::text::format_size(model.size).into());
            let list: Vec<SpeechModelRow> = catalog::MODELS
                .iter()
                .map(|m| SpeechModelRow {
                    id: m.id.into(),
                    family: m.family.code(),
                    quantised: m.quantised,
                    size: crate::dupes::text::format_size(m.size).into(),
                    downloaded: dir.as_deref().is_some_and(|d| m.is_downloaded(d)),
                    selected: local_path.is_empty() && m.id == model.id,
                    downloading: dl_model == Some(m.id),
                    progress: if dl_model == Some(m.id) {
                        dl_fraction as f32
                    } else {
                        0.0
                    },
                })
                .collect();
            let total: u64 = dir
                .as_deref()
                .map(|d| catalog::downloaded(d).iter().map(|m| m.size).sum())
                .unwrap_or(0);
            s.set_downloaded_total(if total > 0 {
                crate::dupes::text::format_size(total).into()
            } else {
                SharedString::new()
            });
            view::set_rows(s.get_models(), list, |m| s.set_models(m));
            self.speech_publish_choices(&s, kind, model, dir.as_deref());
        }
        let made = !self.speech_made_files().is_empty();
        if s.get_made_here() != made {
            s.set_made_here(made);
        }

        let front = self.front_video().and_then(|t| t.path.clone());
        let run = RUN.locked();
        let busy = run.as_ref().filter(|r| r.live.locked().result.is_none());
        s.set_busy(busy.is_some());
        if let Some(r) = busy {
            let live = r.live.locked();
            s.set_busy_stage(live.stage);
            s.set_busy_percent(live.percent);
            s.set_busy_video(crate::folder::file_name(&r.video).into());
            s.set_busy_here(front.as_deref() == Some(r.video.as_path()));
        } else {
            s.set_busy_here(false);
        }
    }

    /// The gear menu's choices of "Make subtitles": Apple's engine when it is there, and the
    /// Whisper models that are downloaded (and the one chosen, which a run would download).
    fn speech_publish_choices(
        &mut self,
        s: &SpeechState<'_>,
        kind: Kind,
        model: &'static Model,
        dir: Option<&Path>,
    ) {
        let mut choices = Vec::new();
        if support().is_some() {
            choices.push(Choice::Apple);
        }
        let local_path = self.prefs.borrow().speech_model_path.clone();
        if vuna_speech::WHISPER {
            if !local_path.is_empty() {
                choices.push(Choice::Local);
            }
            for m in catalog::MODELS {
                if m.id == model.id || dir.is_some_and(|d| m.is_downloaded(d)) {
                    choices.push(Choice::Whisper(m.id));
                }
            }
        }
        let rows: Vec<SpeechChoice> = choices
            .iter()
            .map(|c| match c {
                Choice::Apple => SpeechChoice {
                    label: s.get_apple_choice(),
                    selected: kind == Kind::Apple,
                },
                Choice::Local => SpeechChoice {
                    label: format!("{} · {}", s.get_whisper_choice(), local_path).into(),
                    selected: kind == Kind::Whisper,
                },
                Choice::Whisper(id) => {
                    let m = catalog::model(id).expect("listed from the catalogue");
                    let size = crate::dupes::text::format_size(m.size);
                    SpeechChoice {
                        label: format!(
                            "{} · {} ({size})",
                            s.get_whisper_choice(),
                            s.invoke_family_name(m.family.code())
                        )
                        .into(),
                        selected: kind == Kind::Whisper
                            && local_path.is_empty()
                            && m.id == model.id,
                    }
                }
            })
            .collect();
        self.speech.choices = choices;
        view::set_rows(s.get_choices(), rows, |m| s.set_choices(m));
    }

    /// "Export subtitles" in the gear menu: the subtitles shown (or the ones vuna made, or the
    /// first track) of the video in front, written where the user says in a save dialog, in
    /// format `format` (0 SubRip, 1 WebVTT, 2 text) unless the name given ends otherwise. The
    /// dialog offers the video's name with the format's extension, next to the video.
    pub fn speech_export(&mut self, format: i32) {
        let ui = self.ui();
        let video = ui.global::<crate::VideoView>();
        video.set_settings_open(false);
        video.set_settings_page(0);
        let state = ui.global::<SpeechState>();
        let made = self.speech_made_files();
        let Some(tab) = self.front_video() else {
            return;
        };
        let Some(path) = tab.path.clone() else {
            return;
        };
        let Some(source) = export_source(&tab.state, &path, &made) else {
            self.note_requested(state.get_export_none_note());
            return;
        };
        if source.is_picture() {
            self.note_requested(state.get_export_picture_note());
            return;
        }
        let format = Format::ALL[usize::try_from(format).unwrap_or(0).min(2)];
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_file_name(subs_export::default_name(&path, format))
            .add_filter(format.extension(), &[format.extension()]);
        for other in Format::ALL.into_iter().filter(|f| *f != format) {
            dialog = dialog.add_filter(other.extension(), &[other.extension()]);
        }
        if let Some(dir) = path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let slot = self.speech.exported.clone();
        self.pick(
            dialog,
            rfd::AsyncFileDialog::save_file,
            move |file: rfd::FileHandle| {
                // A name without one of the three extensions gets the format's.
                let dest = subs_export::with_extension(file.path(), format);
                let result = export_to(&source, &dest, &path).map(|_| dest);
                slot.locked().push(result);
            },
            |ui| ui.invoke_sync_tick(),
        );
    }

    /// The exports that ended: said in a note.
    fn speech_take_export(&mut self) {
        let done: Vec<_> = std::mem::take(&mut *self.speech.exported.locked());
        for result in done {
            let ui = self.ui();
            let state = ui.global::<SpeechState>();
            let note = match result {
                Ok(path) => {
                    tracing::info!("subtitles exported to {}", path.display());
                    state.get_exported_note()
                }
                Err(ExportFailure::Picture) => state.get_export_picture_note(),
                Err(ExportFailure::Other(e)) => {
                    tracing::warn!("subtitles not exported: {e}");
                    state.get_export_failed_note()
                }
            };
            self.note_requested(note);
        }
    }

    /// The `export_subtitles` tool (MCP): the subtitles of `args.path` (a video; the one in
    /// front, or `tab`, when there is none) written as `args.format` to `args.dest` (next to
    /// the video, named after it, by default). A file that is there is replaced only with
    /// `args.overwrite`, and never the video or the subtitle file read. What the players hold
    /// is read here; the files are read and written on a worker, which answers `answer`.
    pub(crate) fn mcp_export_subtitles(
        &mut self,
        tab: Option<TabId>,
        args: &serde_json::Value,
        answer: std::sync::mpsc::Sender<Result<serde_json::Value, String>>,
    ) {
        match self.mcp_export_plan(tab, args) {
            Ok(plan) => {
                let started = crate::spawn::named("vuna-export-subtitles", move || {
                    let _ = answer.send(plan.run());
                });
                if !started {
                    tracing::warn!("export_subtitles: no thread");
                }
            }
            Err(e) => {
                let _ = answer.send(Err(e));
            }
        }
    }

    /// What an `export_subtitles` call asks for, checked as far as the UI thread may.
    fn mcp_export_plan(
        &mut self,
        tab: Option<TabId>,
        args: &serde_json::Value,
    ) -> Result<ExportPlan, String> {
        let format_name = args.get("format").and_then(|v| v.as_str()).unwrap_or("srt");
        let format = Format::parse(format_name)
            .ok_or_else(|| format!("unknown format `{format_name}`: use srt, vtt or txt"))?;
        let asked = args
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from);
        let open = match &asked {
            Some(p) => self
                .tabs
                .iter()
                .chain(self.overlay_video.as_ref().map(|ov| &ov.tab))
                .find(|t| t.path.as_deref() == Some(p.as_path())),
            None => match tab {
                Some(id) => self.video_by_id(id),
                None => self.front_video(),
            },
        };
        let (video, state) = match (open, asked) {
            (Some(t), _) => (
                t.path.clone().ok_or("the video is not a file")?,
                Some(t.state.clone()),
            ),
            (None, Some(p)) => (p, None),
            (None, None) => return Err("no video is open; pass `path`".into()),
        };
        let made = data_dir()
            .map(|d| Ledger::load(&d).made_for(&video))
            .unwrap_or_default();
        let source = match &state {
            Some(st) => Some(
                export_source(st, &video, &made).ok_or("the video has no subtitles to export")?,
            ),
            None => None,
        };
        let dest = match args.get("dest").and_then(|v| v.as_str()) {
            Some(d) if !d.trim().is_empty() => PathBuf::from(d),
            _ => video.with_file_name(subs_export::default_name(&video, format)),
        };
        let overwrite = args
            .get("overwrite")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(ExportPlan {
            video,
            made,
            source,
            dest,
            overwrite,
        })
    }
}

/// An `export_subtitles` call, to be carried out on a worker.
struct ExportPlan {
    video: PathBuf,
    made: Vec<PathBuf>,
    /// The track of an open video; `None` for a video that is not open (looked for on the
    /// worker, see [`closed_source`]).
    source: Option<Source>,
    dest: PathBuf,
    overwrite: bool,
}

impl ExportPlan {
    fn run(self) -> Result<serde_json::Value, String> {
        let video = self.video;
        if !video.is_file() {
            return Err(format!("{} is not a file", video.display()));
        }
        let dest = self.dest;
        let source = self
            .source
            .unwrap_or_else(|| closed_source(&video, &self.made));
        if dest.exists() && !self.overwrite {
            return Err(format!(
                "{} is there already; pass overwrite: true to replace it",
                dest.display()
            ));
        }
        let cues = export_to(&source, &dest, &video).map_err(|e| match e {
            ExportFailure::Picture => "the subtitles are pictures: they have no text".to_owned(),
            ExportFailure::Other(e) => e,
        })?;
        let format = Format::of_path(&dest).unwrap_or(Format::Srt);
        Ok(serde_json::json!({
            "video": video,
            "path": dest,
            "format": format.extension(),
            "cues": cues,
            "source": match &source {
                Source::File { path, .. } => serde_json::json!({ "file": path }),
                Source::Stream { index, codec, .. } => {
                    serde_json::json!({ "subtitle_stream": index, "codec": codec })
                }
            },
        }))
    }
}

impl App {
    /// The model being downloaded (by Settings or by a run) and how far.
    fn speech_downloading(&self) -> (Option<&'static str>, f64) {
        if let Some(d) = DOWNLOAD.locked().as_ref() {
            let live = d.live.locked();
            if live.2.is_none() {
                return (Some(d.model.id), live.0 as f64 / live.1.max(1) as f64);
            }
        }
        if let Some(r) = RUN.locked().as_ref() {
            let live = r.live.locked();
            if live.stage == STAGE_DOWNLOADING && live.result.is_none() {
                return (r.model, f64::from(live.percent) / 100.0);
            }
        }
        (None, 0.0)
    }

    /// A download from Settings that ended: said when it failed.
    fn speech_take_download(&mut self) {
        let mut slot = DOWNLOAD.locked();
        let Some(done) = slot.as_ref().and_then(|d| d.live.locked().2.clone()) else {
            return;
        };
        *slot = None;
        drop(slot);
        if let Err(e) = done
            && e != "cancelled"
        {
            tracing::warn!("model download failed: {e}");
            let note = self.ui().global::<SpeechState>().get_download_failed_note();
            self.note_requested(note);
        }
    }

    /// The run this window started has ended: the file goes into the video, or the note says
    /// why there is none.
    fn speech_take_result(&mut self) {
        let mut slot = RUN.locked();
        let Some(run) = slot.as_ref() else {
            return;
        };
        // The window that started it, or any when that one has closed.
        let mine = run.window == self.window || !crate::windows::is_open(run.window);
        if !mine || run.live.locked().result.is_none() {
            return;
        }
        let run = slot.take().expect("checked");
        drop(slot);
        let result = run.live.locked().result.take().expect("checked");
        let ui = self.ui();
        let state = ui.global::<SpeechState>();
        match result {
            Ok(outcome) => {
                tracing::info!(
                    "subtitles made: {} ({} cues, {:?})",
                    outcome.path.display(),
                    outcome.cues,
                    outcome.language
                );
                let mut added = false;
                if let Some(tab) = self.video_by_id_mut(run.tab)
                    && tab.path.as_deref() == Some(run.video.as_path())
                {
                    tab.add_subtitle_in(&outcome.path, outcome.language.as_deref());
                    tab.apply(PlayerCommand::SetSubtitleVisible(true));
                    added = true;
                }
                if added {
                    // Not added a second time from the cache.
                    self.speech.restored.insert(run.tab, run.video.clone());
                }
                self.note_requested(state.get_done_note());
            }
            Err(failure) => {
                tracing::info!("subtitles not made: {failure:?}");
                let note = match failure {
                    Failure::Cancelled => state.get_cancelled_note(),
                    Failure::NoAudio => state.get_no_audio_note(),
                    Failure::NoSpeech => state.get_no_speech_note(),
                    Failure::NoFfmpeg => state.get_no_ffmpeg_note(),
                    Failure::NotAllowed => state.get_not_allowed_note(),
                    Failure::Unsupported => state.get_unsupported_note(),
                    Failure::Download(_) => state.get_download_failed_note(),
                    Failure::Other(_) => state.get_failed_note(),
                };
                self.note_requested(note);
            }
        }
        changed();
    }

    /// Adds the subtitles vuna keeps in its cache for a video (its folder could not be
    /// written) once the video has opened in a player.
    fn speech_restore_cached(&mut self) {
        let Some((data, cache)) = data_dir().zip(cache_dir()) else {
            return;
        };
        let mut todo: Vec<(TabId, PathBuf)> = Vec::new();
        for tab in self
            .tabs
            .iter()
            .chain(self.overlay_video.as_ref().map(|ov| &ov.tab))
        {
            let Some(path) = tab.path.as_ref() else {
                continue;
            };
            let opened = tab.state.media.as_ref().is_some_and(|m| &m.path == path);
            if opened && self.speech.restored.get(&tab.id) != Some(path) {
                todo.push((tab.id, path.clone()));
            }
        }
        if todo.is_empty() {
            return;
        }
        let ledger = Ledger::load(&data);
        for (id, path) in todo {
            self.speech.restored.insert(id, path.clone());
            let files = ledger.cached_for(&path, &cache);
            let Some(file) = files.last() else {
                continue;
            };
            let language = language_of(file);
            if let Some(tab) = self.video_by_id_mut(id) {
                tab.add_subtitle_in(file, language.as_deref());
            }
        }
        let open: Vec<TabId> = self
            .tabs
            .iter()
            .map(|t| t.id)
            .chain(self.overlay_video.as_ref().map(|ov| ov.tab.id))
            .collect();
        self.speech.restored.retain(|id, _| open.contains(id));
    }

    /// The `make_subtitles` and `subtitles_status` tools (MCP): `op` is `make` or `status`.
    pub fn mcp_subtitles(
        &mut self,
        tab: Option<TabId>,
        op: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let _ = support();
        match op {
            "status" => Ok(self.speech_status_json()),
            "cancel" => {
                let running = RUN
                    .locked()
                    .as_ref()
                    .is_some_and(|r| r.live.locked().result.is_none());
                if !running {
                    return Err("no subtitles are being made".into());
                }
                self.speech_cancel();
                Ok(self.speech_status_json())
            }
            "make" => {
                if let Some(engine) = args.get("engine").and_then(|v| v.as_str()) {
                    match engine {
                        "apple" if support().is_none() => {
                            return Err("Apple's speech recognition is not available here".into());
                        }
                        "whisper" if !vuna_speech::WHISPER => {
                            return Err("this build of vuna has no Whisper".into());
                        }
                        "apple" | "whisper" => {
                            self.speech_pick_engine(i32::from(engine == "whisper"))
                        }
                        other => return Err(format!("unknown engine `{other}`")),
                    }
                }
                if let Some(model) = args.get("model").and_then(|v| v.as_str()) {
                    if catalog::model(model).is_none() {
                        return Err(format!("unknown model `{model}`"));
                    }
                    self.speech_pick_model(model);
                }
                if let Some(language) = args.get("language").and_then(|v| v.as_str()) {
                    self.speech_pick_language(match language {
                        "ja" => 1,
                        "en" => 2,
                        "auto" => 0,
                        other => return Err(format!("unknown language `{other}`")),
                    });
                }
                if RUN
                    .locked()
                    .as_ref()
                    .is_some_and(|r| r.live.locked().result.is_none())
                {
                    return Err("subtitles are being made already".into());
                }
                let video = match tab {
                    Some(id) => self.video_by_id(id),
                    None => self.front_video(),
                }
                .ok_or("no video is open")?;
                let id = video.id;
                let path = video
                    .path
                    .clone()
                    .filter(|p| p.is_file())
                    .ok_or("the video is not a file on this computer")?;
                if self.speech_kind() == Kind::Whisper {
                    let path = self.prefs.borrow().speech_model_path.clone();
                    let ready = if path.is_empty() {
                        models_dir().is_some_and(|d| self.speech_model().is_downloaded(&d))
                    } else {
                        Path::new(&path).is_file()
                    };
                    if !path.is_empty() && !ready {
                        return Err("the local Whisper model file does not exist".into());
                    }
                    let allowed = args
                        .get("download")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if !ready && !allowed {
                        return Err(format!(
                            "the model `{}` ({}) is not downloaded; pass download: true to \
                             download it from Hugging Face first",
                            self.speech_model().id,
                            crate::dupes::text::format_size(self.speech_model().size)
                        ));
                    }
                }
                self.speech_start_run(id, path);
                Ok(self.speech_status_json())
            }
            other => Err(format!("unknown subtitles operation `{other}`")),
        }
    }

    fn speech_status_json(&self) -> serde_json::Value {
        let dir = models_dir();
        let run = RUN.locked();
        let running = run
            .as_ref()
            .filter(|r| r.live.locked().result.is_none())
            .map(|r| {
                let live = r.live.locked();
                let stage = match live.stage {
                    STAGE_PREPARING => "preparing",
                    STAGE_INSTALLING => "installing",
                    STAGE_LISTENING => "listening",
                    STAGE_WRITING => "writing",
                    _ => "downloading",
                };
                serde_json::json!({
                    "video": r.video,
                    "stage": stage,
                    "percent": live.percent,
                    "finished": live.result.is_some(),
                })
            });
        serde_json::json!({
            "engines": {
                "apple": support().is_some(),
                "whisper": vuna_speech::WHISPER,
            },
            "engine": if self.speech_kind() == Kind::Apple { "apple" } else { "whisper" },
            "model": self.speech_model().id,
            "language": self.speech_language().unwrap_or_else(|| "auto".into()),
            "downloaded_models": dir.as_deref().map(|d| {
                catalog::downloaded(d).iter().map(|m| m.id).collect::<Vec<_>>()
            }).unwrap_or_default(),
            "models": catalog::MODELS.iter().map(|m| serde_json::json!({
                "id": m.id,
                "size": m.size,
                "japanese_only": m.japanese_only(),
            })).collect::<Vec<_>>(),
            "running": running,
            "last": LAST.locked().clone(),
        })
    }
}

/// The language code a made file's name ends with (`clip.ja.srt`).
fn language_of(file: &Path) -> Option<String> {
    let stem = file.file_stem()?.to_str()?;
    let code = stem.rsplit('.').next()?;
    let plain = (2..=3).contains(&code.len()) && code.chars().all(|c| c.is_ascii_lowercase());
    (stem.contains('.') && plain).then(|| code.to_owned())
}

/// The audio track the player plays, as an index among the audio tracks, and its language.
fn audio_track(st: &PlayerState) -> (usize, Option<String>) {
    let tracks: Vec<&vuna_core::Track> = st.tracks_of(vuna_core::TrackKind::Audio).collect();
    let index = tracks.iter().position(|t| t.selected).unwrap_or(0);
    let language = tracks
        .get(index)
        .and_then(|t| t.language.as_deref())
        .and_then(|l| {
            let base = l.split(['-', '_']).next()?.to_lowercase();
            match base.as_str() {
                "ja" | "jpn" => Some("ja".to_owned()),
                "en" | "eng" => Some("en".to_owned()),
                _ => None,
            }
        });
    (index, language)
}

/// The run's work: the thread is given a lower priority so the video goes on playing smoothly.
fn lower_priority() {
    let _ = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Min);
}

/// The engine as the thread needs it: Whisper's model may first have to be downloaded.
enum Prepared {
    Apple(Engine),
    Whisper(&'static Model),
    Local(PathBuf),
}

fn prepared_whisper(model: &'static Model, path: &str) -> Prepared {
    if path.is_empty() {
        Prepared::Whisper(model)
    } else {
        Prepared::Local(PathBuf::from(path))
    }
}

struct Job {
    video: PathBuf,
    engine: Prepared,
    language: Option<String>,
    audio_track: usize,
    data: PathBuf,
    cache: PathBuf,
}

impl Job {
    fn run(self, cancel: &CancelFlag, live: &Arc<Mutex<Live>>) -> Result<Outcome, Failure> {
        let set = |stage: i32, fraction: f64| {
            let mut l = live.locked();
            let percent = (fraction * 100.0).floor().clamp(0.0, 100.0) as i32;
            let news = l.stage != stage || l.percent != percent;
            l.stage = stage;
            l.percent = percent;
            drop(l);
            if news {
                wake_all();
            }
        };
        set(STAGE_PREPARING, 0.0);
        // Before a model is downloaded: without ffmpeg the download would be for nothing.
        let ff = vuna_speech::Ffmpeg::locate(ffmpeg_setting().as_deref())
            .map_err(|_| Failure::NoFfmpeg)?;
        let engine = match self.engine {
            Prepared::Apple(engine) => engine,
            Prepared::Local(model) => Engine::Whisper {
                model,
                japanese_only: false,
            },
            Prepared::Whisper(model) => {
                let dir = catalog::models_dir(&self.data);
                if !model.is_downloaded(&dir) {
                    set(STAGE_DOWNLOADING, 0.0);
                    vuna_speech::download::download(model, &dir, cancel, &mut |have, of| {
                        set(STAGE_DOWNLOADING, have as f64 / of.max(1) as f64)
                    })
                    .map_err(|e| match e {
                        vuna_speech::download::DownloadError::Cancelled => Failure::Cancelled,
                        other => Failure::Download(other.to_string()),
                    })?;
                    changed();
                    set(STAGE_PREPARING, 0.0);
                }
                Engine::Whisper {
                    model: model.path_in(&dir),
                    japanese_only: model.japanese_only(),
                }
            }
        };
        let request = Request {
            video: self.video,
            ffmpeg: ff.ffmpeg,
            ffprobe: ff.ffprobe,
            audio_track: self.audio_track,
            engine,
            language: self.language,
            cache: self.cache,
            data: self.data,
        };
        let progress = {
            let live = live.clone();
            Arc::new(move |p: Progress| {
                let stage = match p.stage {
                    Stage::Preparing => STAGE_PREPARING,
                    Stage::Installing => STAGE_INSTALLING,
                    Stage::Recognizing => STAGE_LISTENING,
                    Stage::Writing => STAGE_WRITING,
                };
                let mut l = live.locked();
                let percent = (p.fraction * 100.0).floor().clamp(0.0, 100.0) as i32;
                let news = l.stage != stage || l.percent != percent;
                l.stage = stage;
                l.percent = percent;
                drop(l);
                if news {
                    wake_all();
                }
            })
        };
        vuna_speech::run(&request, cancel, progress).map_err(Failure::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::{Track, TrackKind};

    #[test]
    fn local_model_is_used_without_selecting_a_catalogue_download() {
        let model = catalog::model(catalog::DEFAULT_MODEL).unwrap();
        assert!(matches!(prepared_whisper(model, ""), Prepared::Whisper(m) if m.id == model.id));
        assert!(
            matches!(prepared_whisper(model, "/models/custom.bin"), Prepared::Local(path) if path == Path::new("/models/custom.bin"))
        );
        let prefs: crate::prefs::Prefs =
            serde_json::from_str(r#"{"speech_model_path":"/models/custom.bin"}"#).unwrap();
        let saved = serde_json::to_string(&prefs).unwrap();
        let restored: crate::prefs::Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.speech_model_path, "/models/custom.bin");
    }

    fn audio(language: Option<&str>, selected: bool) -> Track {
        Track {
            id: 1,
            kind: TrackKind::Audio,
            title: None,
            language: language.map(str::to_owned),
            codec: None,
            external: false,
            selected,
            file: None,
            ff_index: None,
        }
    }

    fn sub(id: i64, external: bool, selected: bool, file: Option<&str>) -> Track {
        Track {
            id,
            kind: TrackKind::Subtitle,
            title: None,
            language: None,
            codec: Some("subrip".into()),
            external,
            selected,
            file: file.map(str::to_owned),
            ff_index: Some(id + 5),
        }
    }

    #[test]
    fn a_track_inside_the_video_is_named_by_its_place_among_the_videos_subtitles() {
        let video = Path::new("/v/movie.mkv");
        let st = PlayerState {
            tracks: vec![
                sub(1, false, false, None),
                sub(2, true, false, Some("/v/movie.ja.srt")),
                sub(3, false, true, None),
            ],
            ..PlayerState::default()
        };
        // The second of the video's own subtitle tracks, whatever mpv's or ffmpeg's numbers.
        assert_eq!(
            export_source(&st, video, &[]),
            Some(Source::Stream {
                video: video.to_path_buf(),
                index: 1,
                codec: Some("subrip".into())
            })
        );
        // Nothing shown: the one vuna made, an external file.
        let made = [PathBuf::from("/v/movie.ja.srt")];
        let mut st = st;
        for t in &mut st.tracks {
            t.selected = false;
        }
        assert_eq!(
            export_source(&st, video, &made),
            Some(Source::File {
                path: made[0].clone(),
                codec: Some("subrip".into())
            })
        );
    }

    #[test]
    fn a_subtitle_file_beside_a_video_is_its_own_only_when_named_after_it() {
        assert!(named_after(Path::new("/v/Show.srt"), "Show"));
        assert!(named_after(Path::new("/v/Show.ja.srt"), "Show"));
        assert!(named_after(Path::new("/v/Show.pt-BR.vtt"), "Show"));
        assert!(named_after(Path::new("/v/Show.auto.ja.srt"), "Show"));
        assert!(!named_after(Path::new("/v/Show.S01E02.srt"), "Show"));
        assert!(!named_after(Path::new("/v/Show.ja.mkv"), "Show"));
        assert!(!named_after(Path::new("/v/Showtime.srt"), "Show"));
    }

    #[test]
    fn the_language_is_read_from_the_name() {
        assert_eq!(
            language_of(Path::new("/c/clip.ja.srt")).as_deref(),
            Some("ja")
        );
        assert_eq!(language_of(Path::new("/c/clip.srt")), None);
        assert_eq!(language_of(Path::new("/c/my.movie.srt")), None);
    }

    #[test]
    fn the_track_playing_is_listened_to_and_names_the_language() {
        let st = PlayerState {
            tracks: vec![audio(Some("eng"), false), audio(Some("jpn"), true)],
            ..PlayerState::default()
        };
        assert_eq!(audio_track(&st), (1, Some("ja".into())));
        let none = PlayerState::default();
        assert_eq!(audio_track(&none), (0, None));
        let other = PlayerState {
            tracks: vec![audio(Some("fre"), true)],
            ..PlayerState::default()
        };
        assert_eq!(audio_track(&other), (0, None));
    }
}
