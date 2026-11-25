//! The sheet that joins the videos picked on a page into one (結合).
//!
//! The videos play in the order they were picked. When they have the same picture and sound the
//! join only copies them (`vuna_videoedit::join`), otherwise they are made again as one MP4. The
//! new file goes next to the first video or into a folder of choice, and the originals stay,
//! go to the trash or move to a folder. The last choices (the folders, what becomes of the
//! originals) are kept in `join.json` of the config folder, so the sheet opens as it was left.

use crate::app::App;
use crate::sync::MutexExt;
use crate::{AppWindow, JoinState};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vuna_videoedit::{CancelFlag, ExportError, JoinMode, JoinRequest};

#[derive(Default)]
pub(crate) struct Slot {
    sheet: Option<Sheet>,
    /// A folder chosen in the dialog, waiting for the sheet to take it: what it was for (0 the
    /// new file, 1 the originals) and the folder.
    browsed: Arc<Mutex<Option<(u8, PathBuf)>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Original {
    Keep,
    Trash,
    Move,
}

impl Original {
    fn code(self) -> u8 {
        match self {
            Original::Keep => 0,
            Original::Trash => 1,
            Original::Move => 2,
        }
    }

    fn from_code(code: u8) -> Original {
        match code {
            1 => Original::Trash,
            2 => Original::Move,
            _ => Original::Keep,
        }
    }
}

/// What a running join tells the sheet.
#[derive(Default)]
struct Shared {
    fraction: f64,
    /// Set when the join has ended: the file made and how, or why not (see [`error_code`]).
    outcome: Option<Result<(PathBuf, JoinMode), i32>>,
    /// The video that could not be joined, when it was one video.
    failed: Option<String>,
}

struct Running {
    shared: Arc<Mutex<Shared>>,
    cancel: CancelFlag,
}

struct Sheet {
    inputs: Vec<PathBuf>,
    /// The new file goes to `dest_dir` instead of next to the first video.
    elsewhere: bool,
    dest_dir: Option<PathBuf>,
    original: Original,
    move_dir: Option<PathBuf>,
    /// 0 looking, 1 copy, 2 made again; and whether streams are left out.
    kind: Arc<Mutex<(i32, bool)>>,
    job: Option<Running>,
    /// How the last try ended: the file, or the error code.
    result: Option<Result<PathBuf, i32>>,
    /// Originals that could not be moved.
    left: usize,
}

/// The choices kept between joins (`join.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The folder of the new file when it was not next to the first video.
    dest_dir: Option<String>,
    /// 0 keep, 1 trash, 2 move.
    original: u8,
    move_dir: Option<String>,
}

fn saved_file() -> Option<PathBuf> {
    super::video::app_profile().map(|p| p.config.join("join.json"))
}

impl Saved {
    fn load() -> Saved {
        saved_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let Some(file) = saved_file() else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec(self) {
            Ok(bytes) => {
                if let Err(e) = vuna_edit::replace_file_atomic(&file, &bytes) {
                    tracing::warn!("join settings not saved: {e}");
                }
            }
            Err(e) => tracing::warn!("join settings not saved: {e}"),
        }
    }
}

/// A folder kept as text, when it is still there.
fn existing(dir: Option<&str>) -> Option<PathBuf> {
    dir.map(PathBuf::from).filter(|d| d.is_dir())
}

/// The name a join of `first` starts with: the first video's, and `_joined`.
fn default_name(first: &Path) -> String {
    let stem = first
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "video".into());
    format!("{stem}_joined")
}

/// The name typed, made fit for a file: no separators or characters a system refuses, no dots or
/// spaces at the ends. Empty gives `fallback`.
fn clean_name(typed: &str, fallback: &str) -> String {
    let cleaned: String = typed
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    // The ending is added by the join: "trip.mp4" typed is "trip".
    let cleaned = match cleaned.rsplit_once('.') {
        Some((stem, _))
            if !stem.is_empty() && crate::folder::kinds::is_video_file(Path::new(cleaned)) =>
        {
            stem.trim()
        }
        _ => cleaned,
    };
    // Names Windows keeps for devices.
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "COM1", "LPT1"];
    if DEVICES.contains(&cleaned.to_ascii_uppercase().as_str()) {
        return format!("{cleaned}_");
    }
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned.to_string()
    }
}

/// Where `original` goes when it moves into `dir`: its own name, or the next free one
/// (`name (2).ext`); nothing there is replaced.
fn moved_to(original: &Path, dir: &Path) -> PathBuf {
    let stem = original
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = original
        .extension()
        .map(|e| e.to_string_lossy().into_owned());
    let name = |n: u32| match (&ext, n) {
        (Some(e), 1) => format!("{stem}.{e}"),
        (None, 1) => stem.clone(),
        (Some(e), n) => format!("{stem} ({n}).{e}"),
        (None, n) => format!("{stem} ({n})"),
    };
    (1..10_000)
        .map(|n| dir.join(name(n)))
        .find(|p| p.symlink_metadata().is_err())
        .unwrap_or_else(|| dir.join(name(1)))
}

/// Moves `inputs` into `dir` under free names with `mover(from, to)`; returns how many stayed.
/// A video already in `dir` stays where it is and is not counted (moving it would only rename it).
fn move_originals(
    inputs: &[PathBuf],
    dir: &Path,
    mut mover: impl FnMut(&Path, &Path) -> Result<(), String>,
) -> usize {
    let mut left = 0;
    for from in inputs {
        if from.parent() == Some(dir) {
            continue;
        }
        let to = moved_to(from, dir);
        if let Err(e) = mover(from, &to) {
            tracing::warn!("move {}: {e}", from.display());
            left += 1;
        }
    }
    left
}

fn error_code(e: &ExportError) -> i32 {
    match e {
        ExportError::ReadOnly(_) => 1,
        ExportError::NoSpace { .. } => 2,
        ExportError::Cancelled => 4,
        ExportError::Clip { .. } => 5,
        ExportError::Io { source, .. } => match source.kind() {
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => 1,
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => 2,
            _ => 3,
        },
        _ => 3,
    }
}

fn tell(ui: &slint::Weak<AppWindow>) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            ui.global::<JoinState>().invoke_poll();
        }
    });
}

fn folder_text(dir: Option<&Path>) -> SharedString {
    dir.map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default()
        .into()
}

impl App {
    /// Opens the sheet for the videos picked, in the order they were picked.
    pub(crate) fn join_open(&mut self, inputs: Vec<PathBuf>) {
        if !super::video_join_available() || inputs.len() < 2 || self.join_showing() {
            return;
        }
        let saved = Saved::load();
        let kind = Arc::new(Mutex::new((0, false)));
        // An answer of an earlier sheet's dialog is not for this one.
        self.photo_edit.join.browsed.locked().take();
        let (probe_inputs, probe_kind, ui) = (inputs.clone(), kind.clone(), self.ui.clone());
        crate::spawn::named("vuna-join-look", move || {
            let found = match super::video::find_ffmpeg() {
                Some(ff) => {
                    let look = ff.inspect_join(&probe_inputs, &CancelFlag::new());
                    (if look.copy { 1 } else { 2 }, look.drops)
                }
                None => (2, false),
            };
            *probe_kind.locked() = found;
            tell(&ui);
        });
        let name = default_name(&inputs[0]);
        let dest_dir = existing(saved.dest_dir.as_deref());
        let sheet = Sheet {
            inputs,
            elsewhere: dest_dir.is_some(),
            dest_dir,
            original: Original::from_code(saved.original),
            move_dir: existing(saved.move_dir.as_deref()),
            kind,
            job: None,
            result: None,
            left: 0,
        };
        self.photo_edit.join.sheet = Some(sheet);
        self.ui().global::<JoinState>().set_name(name.into());
        self.join_present();
    }

    /// The sheet is open: it keeps the keyboard.
    pub fn join_showing(&self) -> bool {
        self.photo_edit.join.sheet.is_some()
    }

    /// Esc: closes the sheet (stopping a join that runs). Returns whether there was one.
    pub fn join_escape(&mut self) -> bool {
        if self.photo_edit.join.sheet.is_none() {
            return false;
        }
        self.join_close();
        true
    }

    fn join_close(&mut self) {
        if let Some(Running { cancel, .. }) = self
            .photo_edit
            .join
            .sheet
            .as_ref()
            .and_then(|s| s.job.as_ref())
        {
            cancel.cancel();
        }
        self.photo_edit.join.sheet = None;
        self.ui().global::<JoinState>().set_open(false);
    }

    fn join_save_choices(&self) {
        let Some(s) = self.photo_edit.join.sheet.as_ref() else {
            return;
        };
        Saved {
            dest_dir: s
                .elsewhere
                .then_some(s.dest_dir.as_ref())
                .flatten()
                .map(|d| d.to_string_lossy().into_owned()),
            // Trash is never the way the sheet opens next time: a join pressed without looking
            // would send the originals away.
            original: if s.original == Original::Trash {
                0
            } else {
                s.original.code()
            },
            move_dir: s
                .move_dir
                .as_ref()
                .map(|d| d.to_string_lossy().into_owned()),
        }
        .save();
    }

    fn join_present(&mut self) {
        let ui = self.ui();
        let st = ui.global::<JoinState>();
        let Some(s) = self.photo_edit.join.sheet.as_ref() else {
            st.set_open(false);
            return;
        };
        st.set_open(true);
        let names: Vec<SharedString> = s
            .inputs
            .iter()
            .map(|p| crate::folder::file_name(p).into())
            .collect();
        st.set_files(ModelRc::from(Rc::new(VecModel::from(names))));
        st.set_dest(i32::from(s.elsewhere));
        st.set_dest_text(folder_text(s.dest_dir.as_deref()));
        st.set_original(i32::from(s.original.code()));
        st.set_move_text(folder_text(s.move_dir.as_deref()));
        let (kind, drops) = *s.kind.locked();
        st.set_kind(kind);
        st.set_drops(drops);
        let (job, progress) = match (&s.job, &s.result) {
            (Some(run), _) => (1, run.shared.locked().fraction as f32),
            (None, Some(Ok(path))) => {
                st.set_result_name(crate::folder::file_name(path).into());
                (2, 1.0)
            }
            (None, Some(Err(code))) => {
                st.set_error(*code);
                (3, 0.0)
            }
            (None, None) => (0, 0.0),
        };
        st.set_job(job);
        st.set_progress(progress);
        st.set_left(s.left as i32);
    }

    fn join_set_dest(&mut self, elsewhere: bool) {
        let Some(s) = self
            .photo_edit
            .join
            .sheet
            .as_mut()
            .filter(|s| s.job.is_none())
        else {
            return;
        };
        s.elsewhere = elsewhere;
        s.result = None;
        let ask = elsewhere && s.dest_dir.is_none();
        if ask {
            self.join_browse(0);
        }
        self.join_present();
    }

    fn join_set_original(&mut self, code: u8) {
        let Some(s) = self
            .photo_edit
            .join
            .sheet
            .as_mut()
            .filter(|s| s.job.is_none())
        else {
            return;
        };
        s.original = Original::from_code(code);
        s.result = None;
        let ask = s.original == Original::Move && s.move_dir.is_none();
        if ask {
            self.join_browse(1);
        }
        self.join_present();
    }

    /// The folder dialog for where the new file goes (0) or where the originals move (1); the
    /// answer is picked up on the next poll.
    fn join_browse(&self, what: u8) {
        let slot = self.photo_edit.join.browsed.clone();
        let (dialog, parent) = crate::dialog::parented(&self.ui(), rfd::AsyncFileDialog::new());
        let future = dialog.pick_folder();
        crate::dialog::raise_when_shown(parent);
        let ui = self.ui.clone();
        crate::spawn::named("vuna-join-folder", move || {
            if let Some(dir) = pollster::block_on(future) {
                crate::access::keep(dir.path());
                *slot.locked() = Some((what, dir.path().to_path_buf()));
                tell(&ui);
            }
        });
    }

    fn join_start(&mut self) {
        let ui = self.ui();
        let typed = ui.global::<JoinState>().get_name().to_string();
        let ui = self.ui.clone();
        let Some(s) = self.photo_edit.join.sheet.as_mut() else {
            return;
        };
        if s.job.is_some() {
            return;
        }
        // A folder that was asked for but never chosen is asked for now.
        if s.elsewhere && s.dest_dir.is_none() {
            self.join_browse(0);
            return;
        }
        if s.original == Original::Move && s.move_dir.is_none() {
            self.join_browse(1);
            return;
        }
        let first = s.inputs[0].clone();
        let dest_dir = match (&s.dest_dir, s.elsewhere) {
            (Some(d), true) => d.clone(),
            _ => first
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
        };
        let request = JoinRequest {
            inputs: s.inputs.clone(),
            dest_dir,
            name: Some(clean_name(&typed, &default_name(&first))),
            ledger: super::video::new_join_ledger(),
        };
        let Some(ff) = super::video::find_ffmpeg() else {
            s.result = Some(Err(3));
            self.join_present();
            return;
        };
        let shared = Arc::new(Mutex::new(Shared::default()));
        let cancel = CancelFlag::new();
        let (thread_shared, thread_cancel) = (shared.clone(), cancel.clone());
        let started = crate::spawn::named("vuna-join", move || {
            let mut shown = -1.0_f64;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ff.join(
                    &request,
                    &mut |f| {
                        thread_shared.locked().fraction = f;
                        if f - shown >= 0.01 || f >= 1.0 {
                            shown = f;
                            tell(&ui);
                        }
                    },
                    &thread_cancel,
                )
            }));
            let outcome = match result {
                Ok(Ok(done)) => Ok((done.path, done.mode)),
                Ok(Err(e)) => {
                    tracing::warn!("join: {e}");
                    if let ExportError::Clip { path, .. } = &e {
                        thread_shared.locked().failed = Some(crate::folder::file_name(path));
                    }
                    Err(error_code(&e))
                }
                Err(_) => Err(3),
            };
            thread_shared.locked().outcome = Some(outcome);
            tell(&ui);
        });
        if started {
            s.job = Some(Running { shared, cancel });
            s.result = None;
            s.left = 0;
        }
        self.join_save_choices();
        self.join_present();
    }

    /// A folder chosen in the dialog, the progress of a join and its end.
    fn join_poll(&mut self) {
        if let Some((what, dir)) = self.photo_edit.join.browsed.locked().take()
            && let Some(s) = self.photo_edit.join.sheet.as_mut()
            && s.job.is_none()
        {
            if what == 0 {
                s.dest_dir = Some(dir);
                s.elsewhere = true;
            } else {
                s.move_dir = Some(dir);
                s.original = Original::Move;
            }
            self.join_save_choices();
        }
        let ended = self
            .photo_edit
            .join
            .sheet
            .as_ref()
            .and_then(|s| s.job.as_ref())
            .and_then(|run| {
                let mut shared = run.shared.locked();
                shared.outcome.take().map(|o| (o, shared.failed.take()))
            });
        if let Some((outcome, failed)) = ended {
            self.ui()
                .global::<JoinState>()
                .set_error_name(failed.unwrap_or_default().into());
            self.join_ended(outcome);
        }
        self.join_present();
    }

    /// The join has ended: on success the originals are dealt with as chosen and the picking
    /// is let go.
    fn join_ended(&mut self, outcome: Result<(PathBuf, JoinMode), i32>) {
        let Some(s) = self.photo_edit.join.sheet.as_mut() else {
            return;
        };
        s.job = None;
        match outcome {
            Ok((path, mode)) => {
                tracing::info!(
                    "joined {} videos as {} ({mode:?})",
                    s.inputs.len(),
                    path.display()
                );
                let (inputs, original, move_dir) =
                    (s.inputs.clone(), s.original, s.move_dir.clone());
                s.result = Some(Ok(path));
                let mut left = 0;
                match (original, move_dir) {
                    (Original::Trash, _) => self.trash_in_background(inputs),
                    (Original::Move, Some(dir)) => {
                        left = move_originals(&inputs, &dir, |from, to| {
                            self.move_file(from, to)
                                .map(|_| ())
                                .map_err(|e| format!("{e:?}"))
                        });
                    }
                    _ => {}
                }
                if let Some(s) = self.photo_edit.join.sheet.as_mut() {
                    s.left = left;
                }
                self.clear_selection();
                self.sync();
            }
            // Stopped by the person: the sheet is closed already.
            Err(4) => {}
            Err(code) => s.result = Some(Err(code)),
        }
    }

    fn join_reveal(&mut self) {
        if let Some(Ok(path)) = self
            .photo_edit
            .join
            .sheet
            .as_ref()
            .and_then(|s| s.result.as_ref())
        {
            let path = path.clone();
            self.reveal(&path);
        }
    }
}

/// Connects the sheet's callbacks.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<JoinState>();
    let a = app.clone();
    st.on_close(move || a.borrow_mut().join_close());
    let a = app.clone();
    st.on_start(move || a.borrow_mut().join_start());
    let a = app.clone();
    st.on_poll(move || a.borrow_mut().join_poll());
    let a = app.clone();
    st.on_reveal(move || a.borrow_mut().join_reveal());
    let a = app.clone();
    st.on_browse(move |what| a.borrow().join_browse(u8::from(what != 0)));
    let a = app.clone();
    st.on_set_dest(move |d| a.borrow_mut().join_set_dest(d != 0));
    let a = app.clone();
    st.on_set_original(move |o| {
        a.borrow_mut()
            .join_set_original(u8::try_from(o).unwrap_or(0))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_starts_from_the_first_video() {
        assert_eq!(
            default_name(Path::new("/v/trip day 1.mp4")),
            "trip day 1_joined"
        );
        assert_eq!(default_name(Path::new("")), "video_joined");
    }

    #[test]
    fn a_typed_name_is_made_fit_for_a_file() {
        assert_eq!(clean_name("  my/trip: 1  ", "x"), "my_trip_ 1");
        assert_eq!(clean_name("...", "fallback"), "fallback");
        assert_eq!(clean_name("", "fallback"), "fallback");
        assert_eq!(clean_name("旅行まとめ", "x"), "旅行まとめ");
    }

    #[test]
    fn an_original_moves_under_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let from = Path::new("/somewhere/a.mp4");
        assert_eq!(moved_to(from, dir.path()), dir.path().join("a.mp4"));
        std::fs::write(dir.path().join("a.mp4"), b"x").unwrap();
        assert_eq!(moved_to(from, dir.path()), dir.path().join("a (2).mp4"));
    }

    #[test]
    fn the_choices_survive_a_round_trip_and_odd_files_read_as_defaults() {
        let saved = Saved {
            dest_dir: Some("/x".into()),
            original: 2,
            move_dir: Some("/y".into()),
        };
        let text = serde_json::to_string(&saved).unwrap();
        assert_eq!(serde_json::from_str::<Saved>(&text).unwrap(), saved);
        assert_eq!(
            serde_json::from_str::<Saved>("{\"original\":1}")
                .unwrap()
                .original,
            1
        );
        assert!(serde_json::from_str::<Saved>("not json").is_err());
        assert_eq!(Original::from_code(9), Original::Keep);
        assert_eq!(Original::from_code(Original::Move.code()), Original::Move);
    }

    #[test]
    fn a_folder_that_is_gone_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(existing(dir.path().to_str()).as_deref(), Some(dir.path()));
        assert_eq!(existing(Some("/no/such/folder/for/join")), None);
        assert_eq!(existing(None), None);
    }

    #[test]
    fn originals_move_under_free_names_and_the_ones_that_fail_stay() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("to");
        std::fs::create_dir(&to).unwrap();
        let (a, b, c) = (
            dir.path().join("a.mp4"),
            dir.path().join("b.mp4"),
            to.join("c.mp4"),
        );
        for f in [&a, &b, &c] {
            std::fs::write(f, b"x").unwrap();
        }
        let mut moved = Vec::new();
        let left = move_originals(&[a.clone(), b.clone(), c.clone()], &to, |from, dest| {
            if from == b {
                return Err("busy".into());
            }
            moved.push(dest.to_path_buf());
            std::fs::rename(from, dest).map_err(|e| e.to_string())
        });
        // `c` is in the folder already, `b` failed.
        assert_eq!(left, 1);
        assert_eq!(moved, [to.join("a.mp4")]);
        assert!(b.exists() && c.exists() && to.join("a.mp4").exists());
    }

    #[test]
    fn a_typed_ending_and_device_names_are_dealt_with() {
        assert_eq!(clean_name("trip.MP4", "x"), "trip");
        assert_eq!(clean_name("v1.2", "x"), "v1.2");
        assert_eq!(clean_name("nul", "x"), "nul_");
    }

    #[test]
    fn errors_have_codes_for_the_sheet() {
        assert_eq!(error_code(&ExportError::ReadOnly(PathBuf::new())), 1);
        assert_eq!(
            error_code(&ExportError::NoSpace {
                needed: 2,
                available: 1
            }),
            2
        );
        assert_eq!(error_code(&ExportError::Cancelled), 4);
        assert_eq!(error_code(&ExportError::ToolMissing), 3);
    }
}
