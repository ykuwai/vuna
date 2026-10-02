//! Removable devices as the windows act on them (D-082, D-084). The detection itself is in
//! `crate::volumes`; this file is what an `App` does with it.
//!
//! The entry points on `App` ([`App::open_device`], [`App::eject_device`],
//! [`App::handle_volume_events`], [`App::volume_gone_for_path`]) are the agreed interface
//! between the sidebar UI (which calls them) and the behaviour (which implements them). Their
//! signatures must not change.
//!
//! # What is shared between windows
//!
//! One process-wide [`Registry`] remembers what the windows need to know about volumes: the
//! label and mount path of every volume seen (an event that removes a volume carries only its
//! id), the volumes that went away and have not come back, the ones being ejected and the ones
//! ejected on purpose. Volume events are taken from `volumes` once and turned into a log of
//! [`Change`]s there. Every `App` keeps a cursor into that log and applies what lies past it, so
//! each window sees each change exactly once, whichever window happened to take the events and
//! whichever windows were busy at that moment (a window that was skipped catches up in its next
//! sync). Notes are shown once per change, in the first window that has something to tell.
//!
//! # Language of the notes
//!
//! Rust has no locale lookup of its own: Slint picks the bundled translation from the
//! environment when the first window is made. [`DeviceNote::text`] takes `japanese`, and the
//! caller decides it by asking what Slint chose: [`ui_is_japanese`] reads a `Strings` property
//! whose English text is known and sees whether it came back translated. Once the UI lane has
//! `.po` entries for these texts, `DeviceNote::text` can be replaced by `Strings` calls.

use super::App;
use crate::sync::MutexExt;
use crate::{AppWindow, Strings, volumes};
use slint::ComponentHandle;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use vuna_core::Clock;
use vuna_volumes::{EjectError, VolumeEvent, VolumeId, VolumeInfo};

/// How long an eject waits for the app to let go of the volume's files before it asks the OS
/// anyway (the OS then says "in use" if something still holds one).
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the eject looks whether the files are let go.
const RELEASE_POLL: Duration = Duration::from_millis(100);

// ---------------------------------------------------------------------------------------------
// Texts

/// What the user is told about a device. Japanese and English are both here until the UI lane
/// moves them to the translation files.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceNote {
    /// A volume that was pulled out is back (name).
    Connected(String),
    /// A volume was pulled out while videos played from it (name, where the front video was, as
    /// a clock; empty when unknown).
    Disconnected(String, String),
    /// The OS ejected the volume (name).
    Ejected(String),
    /// Something still uses the volume (name).
    EjectBusy(String),
    /// The eject failed for another reason (name).
    EjectFailed(String),
    /// A file on a volume that is not connected was asked for (name).
    NotConnected(String),
    /// A file that is not there was asked for (file name).
    FileMissing(String),
    /// Files on a removable volume are not moved to the trash.
    TrashRefused,
}

impl DeviceNote {
    /// The text in Japanese or English. No colons or dashes inside the sentences.
    pub fn text(&self, japanese: bool) -> String {
        use DeviceNote::*;
        match (self, japanese) {
            (Connected(n), true) => format!("{n} をつなぎました"),
            (Connected(n), false) => format!("{n} connected"),
            (Disconnected(n, p), true) if p.is_empty() => format!("{n} が外れました"),
            (Disconnected(n, p), true) => {
                format!("{n} が外れました。つなぎ直すと {p} から続けられます")
            }
            (Disconnected(n, p), false) if p.is_empty() => format!("{n} was disconnected"),
            (Disconnected(n, p), false) => {
                format!("{n} was disconnected. Reconnect it to continue from {p}")
            }
            (Ejected(n), true) => format!("{n} を取り出しました。安全に抜けます。"),
            (Ejected(n), false) => format!("{n} was ejected. It is safe to remove."),
            (EjectBusy(n), true) => format!("{n} は使用中のため取り出せません。"),
            (EjectBusy(n), false) => format!("{n} is in use and cannot be ejected."),
            (EjectFailed(n), true) => format!("{n} を取り出せませんでした。"),
            (EjectFailed(n), false) => format!("Could not eject {n}."),
            (NotConnected(n), true) => format!("{n} はつながっていません"),
            (NotConnected(n), false) => format!("{n} is not connected"),
            (FileMissing(n), true) => format!("{n} が見つかりません"),
            (FileMissing(n), false) => format!("{n} was not found"),
            (TrashRefused, true) => "取り外せるドライブ上のファイルはゴミ箱へ送りません".to_owned(),
            (TrashRefused, false) => {
                "Files on a removable drive are not moved to the trash".to_owned()
            }
        }
    }
}

/// Whether the UI is showing Japanese: a `Strings` property with a known English text comes back
/// different when Slint selected a translation (Japanese is the only one there is).
pub fn ui_is_japanese(ui: &AppWindow) -> bool {
    ui.global::<Strings>().get_no_subtitles() != "No subtitles"
}

/// Shows `note` at the top of the window, like `App::note`.
pub fn flash_note(ui: &AppWindow, note: &DeviceNote) {
    ui.set_bezel_icon(slint::Image::default());
    ui.set_bezel_text(note.text(ui_is_japanese(ui)).into());
    ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
}

/// How a volume is called to the user: its label, else the name of its mount point.
fn display_name(v: &VolumeInfo) -> String {
    if !v.label.is_empty() {
        return v.label.clone();
    }
    v.mount_path.file_name().map_or_else(
        || v.mount_path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

// ---------------------------------------------------------------------------------------------
// What the windows share

/// A volume that went away and has not come back, as the folder page and the tabs ask about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoneVolume {
    /// The volume's identity (`VolumeInfo::id` as text).
    pub id: String,
    /// What to call it.
    pub label: String,
}

#[derive(Debug, Clone)]
struct Known {
    name: String,
    mount: PathBuf,
}

#[derive(Debug, Clone)]
struct Gone {
    id: VolumeId,
    name: String,
    mount: PathBuf,
}

/// Something that happened to a volume the windows must act on.
#[derive(Debug, Clone, PartialEq)]
enum Change {
    /// The volume is gone. `on_purpose`: it was ejected from here (no "disconnected" note).
    Removed {
        id: VolumeId,
        name: String,
        mount: PathBuf,
        on_purpose: bool,
    },
    /// A volume that had gone is back. `same_mount`: at the place it was (v1 resumes only then).
    Returned {
        id: VolumeId,
        name: String,
        mount: PathBuf,
        same_mount: bool,
    },
}

struct Entry {
    change: Change,
    /// A window already told the user.
    noted: bool,
}

/// Why the eject ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EjectOutcome {
    Done,
    Busy,
    /// The volume was already gone.
    Gone,
    Failed,
}

impl EjectOutcome {
    fn of(result: &Result<(), EjectError>) -> Self {
        match result {
            Ok(()) => Self::Done,
            Err(EjectError::Busy) => Self::Busy,
            Err(EjectError::Gone) => Self::Gone,
            Err(_) => Self::Failed,
        }
    }

    /// The volume is out of the machine's hands now.
    fn removed(self) -> bool {
        matches!(self, Self::Done | Self::Gone)
    }
}

/// What to do next while the app lets go of a volume's files before the OS is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Pending,
    Ready,
    /// Not let go in time: ask the OS anyway.
    TimedOut,
}

fn release_wait(released: bool, waited: Duration) -> Wait {
    if released {
        Wait::Ready
    } else if waited >= RELEASE_TIMEOUT {
        Wait::TimedOut
    } else {
        Wait::Pending
    }
}

/// The part of the registry that decides things, without any window or OS in it.
#[derive(Default)]
struct Registry {
    known: HashMap<VolumeId, Known>,
    gone: Vec<Gone>,
    ejecting: HashSet<VolumeId>,
    /// Ejected successfully and not back since.
    ejected: HashSet<VolumeId>,
    log: Vec<Entry>,
}

impl Registry {
    /// Takes in a batch of events from the monitor.
    fn apply(&mut self, events: &[VolumeEvent]) {
        for event in events {
            match event {
                VolumeEvent::Added(v) | VolumeEvent::Changed(v) => {
                    let name = display_name(v);
                    if let Some(i) = self.gone.iter().position(|g| g.id == v.id) {
                        let same_mount = same_mount(&self.gone[i].mount, &v.mount_path);
                        if same_mount {
                            self.gone.remove(i);
                            self.ejected.remove(&v.id);
                        }
                        self.log.push(Entry {
                            change: Change::Returned {
                                id: v.id.clone(),
                                name: name.clone(),
                                mount: v.mount_path.clone(),
                                same_mount,
                            },
                            noted: false,
                        });
                    }
                    self.known.insert(
                        v.id.clone(),
                        Known {
                            name,
                            mount: v.mount_path.clone(),
                        },
                    );
                }
                VolumeEvent::Removed(id) => {
                    let Some(k) = self.known.remove(id) else {
                        tracing::debug!("volume {id} removed but never seen");
                        continue;
                    };
                    let on_purpose = self.ejecting.contains(id) || self.ejected.contains(id);
                    self.gone.retain(|g| g.id != *id);
                    self.gone.push(Gone {
                        id: id.clone(),
                        name: k.name.clone(),
                        mount: k.mount.clone(),
                    });
                    self.log.push(Entry {
                        change: Change::Removed {
                            id: id.clone(),
                            name: k.name,
                            mount: k.mount,
                            on_purpose,
                        },
                        noted: false,
                    });
                }
            }
        }
    }

    /// The changes from `cursor` on, with their positions in the log.
    fn since(&self, cursor: usize) -> Vec<(usize, Change)> {
        self.log
            .iter()
            .enumerate()
            .skip(cursor)
            .map(|(i, e)| (i, e.change.clone()))
            .collect()
    }

    /// True for the first window to ask about change `index`: it tells the user.
    fn claim_note(&mut self, index: usize) -> bool {
        match self.log.get_mut(index) {
            Some(e) if !e.noted => {
                e.noted = true;
                true
            }
            _ => false,
        }
    }

    /// The volume that went away and holds `path`, if no volume is there now.
    fn gone_for(&self, path: &Path, connected_there: bool) -> Option<&Gone> {
        if connected_there {
            return None;
        }
        self.gone
            .iter()
            .filter(|g| volumes::path_under(path, &g.mount))
            .max_by_key(|g| g.mount.components().count())
    }

    /// Starts an eject; false when one is running for this volume already.
    fn begin_eject(&mut self, id: &VolumeId) -> bool {
        self.ejecting.insert(id.clone())
    }

    fn end_eject(&mut self, id: &VolumeId, outcome: EjectOutcome) {
        self.ejecting.remove(id);
        if outcome.removed() {
            self.ejected.insert(id.clone());
        }
    }

    fn name_of(&self, id: &str) -> String {
        self.known
            .iter()
            .find(|(k, _)| k.as_str() == id)
            .map(|(_, k)| k.name.clone())
            .or_else(|| {
                self.gone
                    .iter()
                    .find(|g| g.id.as_str() == id)
                    .map(|g| g.name.clone())
            })
            .unwrap_or_else(|| id.to_owned())
    }
}

/// Once a volume is gone (or back) nothing is left to hold at its mount path: another volume
/// may be mounted there later (two sticks both get `E:\`, two cards with the same label get the
/// same folder), and it must not be taken for the one that was ejected.
fn unhold_after(changes: &[Change]) {
    for change in changes {
        match change {
            Change::Removed { mount, .. } | Change::Returned { mount, .. } => {
                volumes::unhold_released(mount);
            }
        }
    }
}

/// The same place, by the OS's path rules.
fn same_mount(a: &Path, b: &Path) -> bool {
    volumes::path_under(a, b) && volumes::path_under(b, a)
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

/// Whether the volume with this id is being ejected now (the sidebar shows a spinner).
#[allow(dead_code)] // The sidebar calls it (UI lane).
pub fn is_ejecting(id: &str) -> bool {
    registry()
        .locked()
        .ejecting
        .iter()
        .any(|v| v.as_str() == id)
}

/// `path` is under a volume that went away and is not back (or one being ejected).
pub(crate) fn is_gone_path(path: &Path) -> bool {
    volumes::is_released(path) || gone_volume(path).is_some()
}

fn gone_volume(path: &Path) -> Option<GoneVolume> {
    let connected = volumes::volume_of(path).is_some();
    registry()
        .locked()
        .gone_for(path, connected)
        .map(|g| GoneVolume {
            id: g.id.as_str().to_owned(),
            label: g.name.clone(),
        })
}

/// How many changes are logged: a window made now starts after them.
pub(super) fn log_len() -> usize {
    registry().locked().log.len()
}

// ---------------------------------------------------------------------------------------------
// Which tabs a change touches (pure)

/// The tabs whose file is under `mount`. `paths` holds each tab's file, `None` for tabs
/// without one.
fn tabs_under(mount: &Path, paths: &[Option<&Path>]) -> Vec<usize> {
    paths
        .iter()
        .enumerate()
        .filter(|(_, p)| p.is_some_and(|p| volumes::path_under(p, mount)))
        .map(|(i, _)| i)
        .collect()
}

/// The tabs to free when volume `id` is back at `mount`: those flagged for it whose file is
/// under the returning mount path (a volume back at another path changes nothing in v1).
fn tabs_to_clear(
    tabs: &[(Option<&Path>, Option<&VolumeId>)],
    id: &VolumeId,
    mount: &Path,
) -> Vec<usize> {
    tabs.iter()
        .enumerate()
        .filter(|(_, (path, gone))| {
            *gone == Some(id) && path.is_some_and(|p| volumes::path_under(p, mount))
        })
        .map(|(i, _)| i)
        .collect()
}

/// A video that ended short of its end while its volume was being pulled out did not end: the
/// read failed. Its position is where it was, not the full length.
fn ended_by_the_pull(eof: bool, position: f64, duration: f64) -> bool {
    eof && duration > 0.0 && position < duration - 2.0
}

// ---------------------------------------------------------------------------------------------
// The App's part

impl App {
    /// Opens the volume with `id` as a folder page in the front browse tab (a click on its row).
    /// Nothing is read beyond what opening a folder page does.
    #[allow(dead_code)] // The sidebar calls it (UI lane).
    pub fn open_device(&mut self, id: &str) {
        let list = volumes::list();
        let Some(volume) = list.iter().find(|v| v.id.as_str() == id) else {
            let name = registry().locked().name_of(id);
            self.note_device(DeviceNote::NotConnected(name));
            return;
        };
        if is_ejecting(id) {
            return;
        }
        self.show_page(crate::home::Page::Folder(volume.mount_path.clone()));
    }

    /// Ejects the volume with `id`: lets go of every file the app holds on it, asks the OS, and
    /// tells the user how it went. Nothing blocks: the OS is asked from another thread once
    /// the files are let go (or after 5 seconds), and the answer comes back to the UI thread.
    #[allow(dead_code)] // The sidebar calls it (UI lane).
    pub fn eject_device(&mut self, id: &str) {
        let list = volumes::list();
        let Some(info) = list.iter().find(|v| v.id.as_str() == id).cloned() else {
            let name = registry().locked().name_of(id);
            self.note_device(DeviceNote::EjectFailed(name));
            return;
        };
        if !registry().locked().begin_eject(&info.id) {
            return;
        }
        // From here nothing reads the volume on its own (see `volumes::is_released`).
        volumes::hold_released(&info.mount_path);
        release_everywhere(self, &info.mount_path);
        tick_all_windows();
        await_release(info, self.ui.clone(), Instant::now());
    }

    /// Reacts to volumes that appeared or went away since the last sync (tabs that play from a
    /// removed volume, pages that show it). Called from `App::sync` on every window. The events
    /// are taken once, whichever window gets here first, and every window applies each change
    /// once (see the module documentation).
    pub fn handle_volume_events(&mut self) {
        let events = volumes::take_events();
        let before = log_len();
        if !events.is_empty() {
            registry().locked().apply(&events);
            let changes: Vec<Change> = registry()
                .locked()
                .since(before)
                .into_iter()
                .map(|(_, c)| c)
                .collect();
            unhold_after(&changes);
        }
        self.catch_up_devices();
        if !events.is_empty() {
            crate::windows::each_other_app(|app| app.catch_up_devices());
            // A volume came back and no window had a tab waiting for it: say so here.
            let unclaimed: Vec<(usize, Change)> = registry().locked().since(before);
            for (index, change) in unclaimed {
                if let Change::Returned {
                    name,
                    same_mount: true,
                    ..
                } = change
                    && registry().locked().claim_note(index)
                {
                    self.note_device(DeviceNote::Connected(name));
                }
            }
        }
        // The list of volumes changed (or was reported for the first time): what the pages
        // show was decided with the old one. After the catch-up, which stops the page's
        // thumbnail worker of a volume that went away.
        let generation = volumes::generation();
        if generation != self.volume_generation {
            self.volume_generation = generation;
            self.refresh_history();
        }
    }

    /// The volume a path was on when it went away, while it has not come back. For the folder
    /// page, which says "not connected" instead of an empty folder.
    #[allow(dead_code)] // The folder page calls it (UI lane).
    pub fn volume_gone_for_path(&self, path: &Path) -> Option<GoneVolume> {
        gone_volume(path)
    }

    /// Shows a note about a device.
    pub fn note_device(&self, note: DeviceNote) {
        flash_note(&self.ui(), &note);
    }

    /// Whether something the user only points at (a hover preview) may read `path`: not on a
    /// removable volume unless its folder is saved or is the page shown.
    pub(super) fn device_read_allowed(&self, path: &Path) -> bool {
        let page_dir = match &self.page {
            crate::home::Page::Folder(dir) => Some(dir.as_path()),
            _ => None,
        };
        volumes::allowed_on_page(path, &self.saved_dirs(), page_dir)
    }

    /// Says why a file cannot be opened, before anything is tried: its volume is out, or the
    /// file is not there. True when it was refused.
    pub(super) fn refuse_unopenable(&self, path: &Path) -> bool {
        if let Some(gone) = gone_volume(path) {
            self.note_device(DeviceNote::NotConnected(gone.label));
            return true;
        }
        if matches!(std::fs::metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            self.note_device(DeviceNote::FileMissing(crate::folder::file_name(path)));
            return true;
        }
        false
    }

    /// Refuses to trash files on a removable volume, with a note. True when `paths` has one.
    pub(super) fn refuse_device_trash(&self, paths: &[PathBuf]) -> bool {
        if paths.iter().any(|p| volumes::is_removable_path(p)) {
            self.note_device(DeviceNote::TrashRefused);
            return true;
        }
        false
    }

    /// Applies the changes logged since this window last looked.
    pub(super) fn catch_up_devices(&mut self) {
        let changes = registry().locked().since(self.device_cursor);
        let Some((last, _)) = changes.last() else {
            return;
        };
        self.device_cursor = last + 1;
        for (index, change) in changes {
            match change {
                Change::Removed {
                    id,
                    name,
                    mount,
                    on_purpose,
                } => self.volume_removed(index, &id, &name, &mount, on_purpose),
                Change::Returned {
                    id,
                    name,
                    mount,
                    same_mount,
                } => self.volume_returned(index, &id, &name, &mount, same_mount),
            }
        }
    }

    /// A volume was pulled out: its tabs save where they are and sleep, flagged so nothing wakes
    /// or opens them until it is back.
    fn volume_removed(
        &mut self,
        index: usize,
        id: &VolumeId,
        name: &str,
        mount: &Path,
        on_purpose: bool,
    ) {
        let affected = self.release_volume(mount);
        for &i in &affected {
            let tab = &mut self.tabs[i];
            // After an eject a tab just waits (the volume counts as gone until it is back). A
            // tab that never got its file open needs the flag: it opens again on the return.
            if !on_purpose || tab.media.is_none() {
                tab.source_gone = Some((id.clone(), name.to_owned()));
            }
        }
        if !on_purpose && !affected.is_empty() && registry().locked().claim_note(index) {
            // The video in front if it is one of them, else the first.
            let front = affected
                .iter()
                .copied()
                .find(|&i| i == self.active && !self.showing_home)
                .unwrap_or(affected[0]);
            let position = self.tabs[front].state.position;
            let at = if position > 0.0 {
                Clock(position).to_string()
            } else {
                String::new()
            };
            self.note_device(DeviceNote::Disconnected(name.to_owned(), at));
        }
    }

    /// A volume that went away is back.
    fn volume_returned(
        &mut self,
        index: usize,
        id: &VolumeId,
        name: &str,
        mount: &Path,
        same_mount: bool,
    ) {
        let mut freed = false;
        if same_mount {
            let facts: Vec<(Option<&Path>, Option<&VolumeId>)> = self
                .tabs
                .iter()
                .map(|t| (t.path.as_deref(), t.source_gone.as_ref().map(|(i, _)| i)))
                .collect();
            for i in tabs_to_clear(&facts, id, mount) {
                freed = true;
                self.tabs[i].source_gone = None;
                // It never got its file open before the volume went: open it again, waiting
                // at its resume point like a video opened in the background.
                if self.tabs[i].media.is_none()
                    && let Some(path) = self.tabs[i].path.clone()
                {
                    self.start_open(i, &path, None, true);
                }
            }
        }
        if freed && registry().locked().claim_note(index) {
            self.note_device(DeviceNote::Connected(name.to_owned()));
        }
    }

    /// Lets go of everything this window holds on the volume mounted at `mount`, and returns
    /// the tabs that played from it (asleep now, their positions saved). This is the one place
    /// that lists what holds files, for an eject and for a pulled-out volume alike: a new kind
    /// of background work that opens files on a volume must be added here.
    ///
    /// Holders, and how they are let go:
    /// - video tabs: position saved, then the player, the seek bar thumbnailer, the chapter
    ///   frames and a scene scan (`Tab::let_go`); the players close on a counted thread;
    /// - the picture on the tab card and the hover preview with its thumbnailer;
    /// - the queue's thumbnail jobs (files waiting on the volume are dropped, the worker
    ///   checks `volumes::is_released` for the rest) and the Home thumbnail worker (its
    ///   generation counter is bumped, so it stops);
    /// - the photo thumbnails (the queue is emptied and a decode under way stops, and the
    ///   worker also skips what `volumes::is_released`);
    /// - `retired` players, which the eject waits for (`device_files_released`).
    ///
    /// The duplicate scan and the search index are process-wide and let go by
    /// [`release_everywhere`].
    pub(super) fn release_volume(&mut self, mount: &Path) -> Vec<usize> {
        let paths: Vec<Option<&Path>> = self
            .tabs
            .iter()
            .map(|t| t.path.as_deref().filter(|_| t.loaded))
            .collect();
        let affected = tabs_under(mount, &paths);
        for &i in &affected {
            let st = &mut self.tabs[i].state;
            if ended_by_the_pull(st.eof, st.position, st.duration()) {
                st.eof = false;
            }
        }
        if !affected.is_empty() {
            self.save_position(true);
        }
        for &i in &affected {
            if let Some(remains) = self.tabs[i].let_go() {
                self.retired.push(remains);
            }
        }
        self.tab_card_release();
        let preview_holds = self.preview.as_ref().is_some_and(|p| {
            [
                p.path.as_deref(),
                p.thumbnailer.as_ref().map(|(f, _)| f.as_path()),
            ]
            .into_iter()
            .flatten()
            .any(|f| volumes::path_under(f, mount))
        });
        if preview_holds {
            self.stop_preview();
            if let Some(p) = self.preview.as_mut() {
                p.let_go();
            }
        }
        self.thumb_jobs
            .locked()
            .retain(|p| !volumes::path_under(p, mount));
        self.drop_photo_pictures();
        self.home_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if !self.retired.is_empty()
            && let Some(ui) = self.ui.upgrade()
        {
            // The players are freed on the next frame.
            ui.window().request_redraw();
        }
        affected
    }

    /// Nothing of this window is waiting to be freed by a frame.
    fn device_files_released(&self) -> bool {
        self.retired.is_empty() && self.graveyard.is_empty()
    }
}

/// Lets go of the volume in every window, and of what belongs to no window: the duplicate scan
/// and the search index. `this` is the window that is running (and so borrowed).
fn release_everywhere(this: &mut App, mount: &Path) {
    this.release_volume(mount);
    crate::windows::each_other_app(|app| {
        app.release_volume(mount);
    });
    crate::dupes::get().let_go();
    // The watches under it first: on Windows an open watch makes the eject fail.
    crate::watch::forget_under(mount);
    crate::search::forget_under(mount);
}

/// Waits (without blocking) until every window has freed its players and the counted threads
/// have ended, at most 5 seconds, then asks the OS.
fn await_release(info: VolumeInfo, ui: slint::Weak<AppWindow>, started: Instant) {
    slint::Timer::single_shot(RELEASE_POLL, move || {
        let released = Cell::new(true);
        crate::windows::each_other_app(|app| {
            if !app.device_files_released() {
                released.set(false);
            }
        });
        // Players are freed in the rendering notifier: ask every window for a frame.
        crate::windows::each_ui(|ui| ui.window().request_redraw());
        let ready = released.get() && volumes::pending_work(&info.mount_path) == 0;
        match release_wait(ready, started.elapsed()) {
            Wait::Pending => await_release(info, ui, started),
            wait => {
                if wait == Wait::TimedOut {
                    tracing::warn!("{} still held some files; asking the OS anyway", info.id);
                }
                ask_the_os(info, ui);
            }
        }
    });
}

/// Hands the eject to the monitor's thread and brings the answer back to the UI thread.
fn ask_the_os(info: VolumeInfo, ui: slint::Weak<AppWindow>) {
    let id = info.id.clone();
    volumes::eject(id, move |result| {
        let _ = slint::invoke_from_event_loop(move || finish_eject(&info, &result, &ui));
    });
}

/// On the UI thread: records how the eject went and tells the user.
fn finish_eject(info: &VolumeInfo, result: &Result<(), EjectError>, ui: &slint::Weak<AppWindow>) {
    let outcome = EjectOutcome::of(result);
    if let Err(e) = result {
        tracing::warn!("eject {}: {e}", info.id);
    }
    registry().locked().end_eject(&info.id, outcome);
    if !outcome.removed() {
        // Still there: it may be read again, and watched again.
        volumes::unhold_released(&info.mount_path);
        crate::watch::resume();
    }
    let name = display_name(info);
    let note = match outcome {
        EjectOutcome::Done => Some(DeviceNote::Ejected(name)),
        EjectOutcome::Busy => Some(DeviceNote::EjectBusy(name)),
        EjectOutcome::Failed => Some(DeviceNote::EjectFailed(name)),
        // Pulled out meanwhile: the removal is told by the change log.
        EjectOutcome::Gone => None,
    };
    if let Some(note) = note {
        // The window that asked, or else the one used last.
        if let Some(ui) = ui.upgrade() {
            flash_note(&ui, &note);
        } else if let Some(entry) = crate::windows::last_active() {
            flash_note(&entry.ui, &note);
        }
    }
    tick_all_windows();
}

/// Has every window refresh itself on the next turn of the event loop (not now: the window that
/// is running holds its `App`, and a refresh takes it).
fn tick_all_windows() {
    let _ = slint::invoke_from_event_loop(|| {
        crate::windows::each_ui(|ui| ui.invoke_sync_tick());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volumes::{install_for_test, test_volume, wait_generation};
    use std::sync::mpsc;
    use vuna_volumes::FakeSource;

    fn cam() -> VolumeInfo {
        test_volume("uuid:CAM", "CAM", "/run/media/u/CAM")
    }

    fn removed(r: &Registry) -> Vec<(String, bool)> {
        r.log
            .iter()
            .filter_map(|e| match &e.change {
                Change::Removed {
                    name, on_purpose, ..
                } => Some((name.clone(), *on_purpose)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_first_batch_of_present_volumes_changes_nothing() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        assert!(r.log.is_empty());
        assert!(r.gone.is_empty());
        assert_eq!(r.name_of("uuid:CAM"), "CAM");
    }

    #[test]
    fn a_removal_is_remembered_with_the_label_from_before() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        assert_eq!(removed(&r), [("CAM".to_owned(), false)]);
        let g = r
            .gone_for(Path::new("/run/media/u/CAM/DCIM/a.mp4"), false)
            .unwrap();
        assert_eq!(g.id, cam().id);
        // Nothing is gone for a path elsewhere, or while a volume is connected at the place.
        assert!(r.gone_for(Path::new("/home/u/a.mp4"), false).is_none());
        assert!(
            r.gone_for(Path::new("/run/media/u/CAM/a.mp4"), true)
                .is_none()
        );
    }

    #[test]
    fn a_return_at_the_same_place_frees_it_and_another_place_does_not() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        let mut elsewhere = cam();
        elsewhere.mount_path = "/run/media/u/CAM1".into();
        r.apply(&[VolumeEvent::Added(elsewhere)]);
        assert!(matches!(
            r.log.last().map(|e| &e.change),
            Some(Change::Returned {
                same_mount: false,
                ..
            })
        ));
        // v1: the old place stays gone.
        assert!(
            r.gone_for(Path::new("/run/media/u/CAM/a.mp4"), false)
                .is_some()
        );
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        r.apply(&[VolumeEvent::Changed(cam())]);
        assert!(matches!(
            r.log.last().map(|e| &e.change),
            Some(Change::Returned {
                same_mount: true,
                ..
            })
        ));
        assert!(r.gone.is_empty());
    }

    #[test]
    fn a_removal_in_the_middle_of_an_eject_was_on_purpose() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        assert!(r.begin_eject(&cam().id));
        assert!(
            !r.begin_eject(&cam().id),
            "no second eject at the same time"
        );
        // The removal arrives before the eject's answer.
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        assert_eq!(removed(&r), [("CAM".to_owned(), true)]);
        r.end_eject(&cam().id, EjectOutcome::Done);
        // It stays on purpose until the volume is back, then a later pull is a pull.
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        assert_eq!(removed(&r).last(), Some(&("CAM".to_owned(), false)));
    }

    /// Two sticks with the same label (or the same drive letter) take the same mount path one
    /// after the other: the second must not be taken for the ejected first.
    #[test]
    fn a_volume_mounted_where_an_ejected_one_was_is_not_held() {
        let mount = "/run/media/u/REUSE";
        let first = test_volume("uuid:FIRST", "NO NAME", mount);
        let second = test_volume("uuid:SECOND", "NO NAME", mount);
        let src = FakeSource::with_volumes(vec![first.clone()]);
        install_for_test(&src);
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(first.clone())]);
        // The first is being ejected: nothing may read it.
        assert!(r.begin_eject(&first.id));
        volumes::hold_released(Path::new(mount));
        assert!(volumes::is_released(Path::new("/run/media/u/REUSE/a.mp4")));
        // It goes away, and the holds are let go with it.
        let before = r.log.len();
        r.apply(&[VolumeEvent::Removed(first.id.clone())]);
        let changes: Vec<Change> = r.since(before).into_iter().map(|(_, c)| c).collect();
        unhold_after(&changes);
        // Another volume comes up at the same place.
        r.apply(&[VolumeEvent::Added(second.clone())]);
        let file = Path::new("/run/media/u/REUSE/a.mp4");
        assert!(!volumes::is_released(file));
        // It is an ordinary removable volume: read only for saved folders.
        assert!(!volumes::auto_scan_allowed(file, &[]));
        assert!(volumes::auto_scan_allowed(file, &[PathBuf::from(mount)]));
        // And the first one's place is not reported gone while the second is there.
        assert!(r.gone_for(file, true).is_none());
    }

    #[test]
    fn a_failed_eject_does_not_hide_a_later_pull() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        r.begin_eject(&cam().id);
        r.end_eject(&cam().id, EjectOutcome::Busy);
        assert!(r.begin_eject(&cam().id), "it can be tried again");
        r.end_eject(&cam().id, EjectOutcome::Busy);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        assert_eq!(removed(&r), [("CAM".to_owned(), false)]);
    }

    #[test]
    fn every_window_sees_each_change_once_and_one_tells_the_user() {
        let mut r = Registry::default();
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        // Two windows with their own cursors.
        let (mut a, mut b) = (0, 0);
        let seen_a = r.since(a);
        a = seen_a.last().map_or(a, |(i, _)| i + 1);
        assert_eq!(seen_a.len(), 1);
        assert!(r.claim_note(0));
        let seen_b = r.since(b);
        b = seen_b.last().map_or(b, |(i, _)| i + 1);
        assert_eq!(seen_b.len(), 1);
        assert!(!r.claim_note(0), "the second window keeps quiet");
        assert!(r.since(a).is_empty() && r.since(b).is_empty());
        // A window that was busy catches up with everything it missed, in order.
        r.apply(&[VolumeEvent::Added(cam())]);
        r.apply(&[VolumeEvent::Removed(cam().id)]);
        assert_eq!(r.since(a).len(), 2);
    }

    #[test]
    fn tabs_under_a_mount_are_found_lexically() {
        let m = Path::new("/run/media/u/CAM");
        let paths = [
            Some(Path::new("/run/media/u/CAM/DCIM/a.mp4")),
            None,
            Some(Path::new("/run/media/u/CAM2/a.mp4")),
            Some(Path::new("/home/u/a.mp4")),
            Some(Path::new("/run/media/u/CAM/DCIM/../b.mp4")),
        ];
        assert_eq!(tabs_under(m, &paths), [0, 4]);
    }

    #[test]
    fn only_flagged_tabs_under_the_returning_mount_are_freed() {
        let id = VolumeId::new("uuid:CAM");
        let other = VolumeId::new("uuid:OTHER");
        let m = Path::new("/run/media/u/CAM");
        let tabs = [
            (Some(Path::new("/run/media/u/CAM/a.mp4")), Some(&id)),
            (Some(Path::new("/run/media/u/CAM/b.mp4")), None),
            (Some(Path::new("/run/media/u/CAM/c.mp4")), Some(&other)),
            (Some(Path::new("/run/media/u/OLD/d.mp4")), Some(&id)),
            (None, Some(&id)),
        ];
        assert_eq!(tabs_to_clear(&tabs, &id, m), [0]);
    }

    #[test]
    fn an_ending_short_of_the_end_is_the_pull_not_the_end() {
        assert!(ended_by_the_pull(true, 120.0, 600.0));
        assert!(!ended_by_the_pull(true, 599.5, 600.0));
        assert!(!ended_by_the_pull(false, 120.0, 600.0));
        assert!(!ended_by_the_pull(true, 10.0, 0.0));
    }

    #[test]
    fn the_wait_for_the_files_ends_when_they_are_let_go_or_after_five_seconds() {
        assert_eq!(release_wait(true, Duration::ZERO), Wait::Ready);
        assert_eq!(release_wait(false, Duration::from_secs(4)), Wait::Pending);
        assert_eq!(release_wait(false, Duration::from_secs(5)), Wait::TimedOut);
        assert_eq!(release_wait(true, Duration::from_secs(9)), Wait::Ready);
    }

    #[test]
    fn eject_outcomes_follow_the_os_answer() {
        assert_eq!(EjectOutcome::of(&Ok(())), EjectOutcome::Done);
        assert_eq!(EjectOutcome::of(&Err(EjectError::Busy)), EjectOutcome::Busy);
        assert_eq!(EjectOutcome::of(&Err(EjectError::Gone)), EjectOutcome::Gone);
        for e in [
            EjectError::NotPermitted,
            EjectError::Unsupported("x".into()),
            EjectError::Other("timed out".into()),
        ] {
            assert_eq!(EjectOutcome::of(&Err(e)), EjectOutcome::Failed);
        }
        assert!(EjectOutcome::Done.removed() && EjectOutcome::Gone.removed());
        assert!(!EjectOutcome::Busy.removed() && !EjectOutcome::Failed.removed());
    }

    /// Ejects through a monitor over a fake source and waits for the answer.
    fn eject_through_monitor(src: &FakeSource, id: &VolumeId) -> EjectOutcome {
        let (tx, rx) = mpsc::channel();
        volumes::eject(id.clone(), move |r| {
            let _ = tx.send(r);
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("eject answered");
        assert!(src.ejected().contains(id));
        EjectOutcome::of(&answer)
    }

    #[test]
    fn an_eject_through_the_monitor_succeeds_fails_busy_or_finds_the_volume_gone() {
        let src =
            FakeSource::with_volumes(vec![cam(), test_volume("uuid:B", "B", "/run/media/u/B")]);
        install_for_test(&src);
        // Busy.
        let b = VolumeId::new("uuid:B");
        src.set_eject_result(&b, Err(EjectError::Busy));
        assert_eq!(eject_through_monitor(&src, &b), EjectOutcome::Busy);
        // Another kind of failure (the monitor reports a timeout like this too).
        src.set_eject_result(
            &b,
            Err(EjectError::Other("the eject did not finish".into())),
        );
        assert_eq!(eject_through_monitor(&src, &b), EjectOutcome::Failed);
        // Success removes the volume, and the monitor reports it.
        let id = cam().id;
        assert_eq!(eject_through_monitor(&src, &id), EjectOutcome::Done);
        wait_generation(2);
        assert!(volumes::volume_of(Path::new("/run/media/u/CAM/a.mp4")).is_none());
        let events = volumes::take_events();
        let mut r = Registry::default();
        r.apply(&events);
        assert!(events.contains(&VolumeEvent::Removed(id.clone())));
        // The volume is gone now: a second eject says so.
        assert_eq!(eject_through_monitor(&src, &id), EjectOutcome::Gone);
    }

    #[test]
    fn the_notes_have_both_languages_and_no_colons_or_dashes() {
        let notes = [
            DeviceNote::Connected("CAM".into()),
            DeviceNote::Disconnected("CAM".into(), "12:34".into()),
            DeviceNote::Disconnected("CAM".into(), String::new()),
            DeviceNote::Ejected("CAM".into()),
            DeviceNote::EjectBusy("CAM".into()),
            DeviceNote::EjectFailed("CAM".into()),
            DeviceNote::NotConnected("CAM".into()),
            DeviceNote::FileMissing("a.mp4".into()),
            DeviceNote::TrashRefused,
        ];
        for n in notes {
            let ja = n.text(true);
            let en = n.text(false);
            assert!(!ja.is_empty() && !en.is_empty());
            assert_ne!(ja, en);
            // The position's own clock aside, the sentences carry neither.
            let strip = |s: String| s.replace("12:34", "");
            for s in [strip(ja), strip(en)] {
                assert!(!s.contains([':', '：', '—', '–', '―']), "{s}");
            }
        }
        assert_eq!(
            DeviceNote::Disconnected("CAM".into(), "12:34".into()).text(true),
            "CAM が外れました。つなぎ直すと 12:34 から続けられます"
        );
        assert_eq!(
            DeviceNote::Ejected("CAM".into()).text(true),
            "CAM を取り出しました。安全に抜けます。"
        );
    }
}
