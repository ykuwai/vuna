//! The app side of the MCP server: `vuna_mcp::Host` implemented by handing each request to the
//! UI thread, where the tabs live, and waiting for the answer. Requests go to the window that
//! holds the tab they name, or to the window used last (D-062).

use crate::app::{App, Slot};
use crate::sync::MutexExt;
use crate::tab::Tab;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::{
    AppStatus, Bookmark, MediaId, PlayerCommand, PlayerState, SeekTarget, TabHost, TabId,
    TabStatus, WindowId, WindowStatus,
};
use vuna_library::{AudioScope, Library, SearchFilter, SearchSort, StoredKind, StoredKinds};
use vuna_mcp::{
    FileKind, Host, SearchHit, SearchOptions, SongHit, SongScope, TagInfo, TaggedHit, WatchState,
};

/// How long an MCP call waits for the UI thread.
const UI_TIMEOUT: Duration = Duration::from_secs(5);

/// Work for the UI thread, with a channel for the answer.
pub enum Request {
    Apply(Option<TabId>, PlayerCommand, Sender<Result<(), String>>),
    Bookmarks(Option<TabId>, Sender<Result<Vec<Bookmark>, String>>),
    AddBookmark(
        Option<TabId>,
        Option<f64>,
        Option<String>,
        Sender<Result<Bookmark, String>>,
    ),
    /// The play page and the mini player: the operation, its arguments, and the answer as JSON.
    PlayPage(
        String,
        serde_json::Value,
        Sender<Result<serde_json::Value, String>>,
    ),
    /// A step of the video editor: the operation, its arguments, and the answer as JSON.
    Edit(
        Option<TabId>,
        String,
        serde_json::Value,
        Sender<Result<serde_json::Value, String>>,
    ),
    /// "Make subtitles": `make` or `status`, its arguments, and the answer as JSON.
    Subtitles(
        Option<TabId>,
        String,
        serde_json::Value,
        Sender<Result<serde_json::Value, String>>,
    ),
}

impl Request {
    /// The tab the request names, if any.
    pub fn tab(&self) -> Option<TabId> {
        match self {
            Request::Apply(tab, ..)
            | Request::Bookmarks(tab, _)
            | Request::AddBookmark(tab, ..)
            | Request::Edit(tab, ..)
            | Request::Subtitles(tab, ..) => *tab,
            Request::PlayPage(..) => None,
        }
    }

    /// Answers without running it (there is no window to run it in).
    pub fn refuse(self, why: &str) {
        match self {
            Request::Apply(.., tx) => drop(tx.send(Err(why.into()))),
            Request::Bookmarks(_, tx) => drop(tx.send(Err(why.into()))),
            Request::AddBookmark(.., tx) => drop(tx.send(Err(why.into()))),
            Request::Edit(.., tx) => drop(tx.send(Err(why.into()))),
            Request::PlayPage(.., tx) => drop(tx.send(Err(why.into()))),
            Request::Subtitles(.., tx) => drop(tx.send(Err(why.into()))),
        }
    }
}

/// What every window last published for `get_status`, and which window was used last.
#[derive(Debug, Default)]
pub struct StatusBoard {
    /// Per window, oldest window first. Each window marks its own tab in front `active`.
    windows: Vec<(WindowId, AppStatus)>,
    last_active: Option<WindowId>,
}

impl StatusBoard {
    /// A window's tabs (their `active` meaning "in front in that window").
    pub fn publish(&mut self, window: WindowId, status: AppStatus) {
        match self.windows.iter_mut().find(|(w, _)| *w == window) {
            Some((_, s)) => *s = status,
            None => self.windows.push((window, status)),
        }
    }

    /// The window closed.
    pub fn remove(&mut self, window: WindowId) {
        self.windows.retain(|(w, _)| *w != window);
        if self.last_active == Some(window) {
            self.last_active = None;
        }
    }

    pub fn set_last_active(&mut self, window: WindowId) {
        self.last_active = Some(window);
    }

    /// The window whose tab in front takes the commands that name no tab: the one used last,
    /// else the oldest.
    fn active_window(&self) -> Option<WindowId> {
        self.last_active
            .filter(|w| self.windows.iter().any(|(id, _)| id == w))
            .or_else(|| self.windows.first().map(|(w, _)| *w))
    }

    /// All windows as one status: each tab names its window, and only the tab in front of the
    /// active window is `active`.
    pub fn merged(&self) -> AppStatus {
        let active = self.active_window();
        let mut out = AppStatus::default();
        for (window, status) in &self.windows {
            let here = Some(*window) == active;
            out.tabs.extend(status.tabs.iter().cloned().map(|mut t| {
                t.window = *window;
                t.active &= here;
                t
            }));
            out.browse_tabs
                .extend(status.browse_tabs.iter().cloned().map(|mut t| {
                    t.window = *window;
                    t.active &= here;
                    t
                }));
            out.windows.push(WindowStatus {
                window: *window,
                active: here,
                mini_player: status.windows.first().and_then(|w| w.mini_player.clone()),
            });
        }
        out
    }
}

pub struct AppHost {
    queue: Arc<Mutex<Vec<Request>>>,
    /// Refreshed by the UI thread on every sync, per window.
    status: Arc<Mutex<StatusBoard>>,
    library: Option<Arc<Library>>,
    /// Settings → AI assistant. Off refuses every tool call; the server keeps running so the
    /// assistant hears why instead of trying to start vuna.
    enabled: Arc<AtomicBool>,
}

impl AppHost {
    pub fn new(
        queue: Arc<Mutex<Vec<Request>>>,
        status: Arc<Mutex<StatusBoard>>,
        library: Option<Arc<Library>>,
        enabled: Arc<AtomicBool>,
    ) -> Self {
        AppHost {
            queue,
            status,
            library,
            enabled,
        }
    }

    fn call<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, String>>) -> Request,
    ) -> Result<T, String> {
        self.call_within(UI_TIMEOUT, make)
    }

    /// As [`AppHost::call`], waiting at most `timeout` for the answer.
    fn call_within<T>(
        &self,
        timeout: Duration,
        make: impl FnOnce(Sender<Result<T, String>>) -> Request,
    ) -> Result<T, String> {
        let (tx, rx) = channel();
        self.queue.locked().push(make(tx));
        // Whichever window holds the tab runs it (see `windows::drain_mcp`).
        slint::invoke_from_event_loop(crate::windows::drain_mcp)
            .map_err(|_| "vuna is shutting down".to_string())?;
        rx.recv_timeout(timeout)
            .map_err(|_| "vuna did not respond in time".to_string())?
    }
}

impl Host for AppHost {
    fn allowed(&self) -> Result<(), String> {
        if self.enabled.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(
                "AI control is turned off in vuna. The user can turn it on in vuna's \
                 Settings, under AI assistant."
                    .into(),
            )
        }
    }

    fn status(&self) -> AppStatus {
        self.status.locked().merged()
    }

    fn apply(&self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        self.call(|tx| Request::Apply(tab, cmd, tx))
    }

    fn bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        self.call(|tx| Request::Bookmarks(tab, tx))
    }

    fn add_bookmark(
        &self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<String>,
    ) -> Result<Bookmark, String> {
        self.call(|tx| Request::AddBookmark(tab, time, title, tx))
    }

    fn edit(
        &self,
        tab: Option<TabId>,
        op: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.call(|tx| Request::Edit(tab, op.to_string(), args, tx))
    }

    fn play_page(&self, op: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        if op == "tags" {
            return open_tags_page(self, args);
        }
        // Writing a song's tags copies the whole file: it may take longer than a look.
        let timeout = if op == "edit_song_tags" {
            Duration::from_secs(120)
        } else {
            UI_TIMEOUT
        };
        self.call_within(timeout, |tx| Request::PlayPage(op.to_string(), args, tx))
    }

    fn subtitles(
        &self,
        tab: Option<TabId>,
        op: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        // An export may read a whole film with ffmpeg (on a worker): it may take a while.
        let timeout = if op == "export" {
            Duration::from_secs(600)
        } else {
            UI_TIMEOUT
        };
        self.call_within(timeout, |tx| {
            Request::Subtitles(tab, op.to_string(), args, tx)
        })
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<SearchHit>, String> {
        let lib = self
            .library
            .as_ref()
            .ok_or("the library is not available")?;
        let found = lib
            .search_filtered(query, &search_filter(options), limit)
            .map_err(|e| e.to_string())?;
        // Reported, not hidden: the assistant decides what to do with it (D-034).
        let marked = crate::home::NotInterested::load(lib);
        Ok(found
            .into_iter()
            .map(|k| SearchHit {
                not_interested: marked.has_media(&k.media),
                title: if k.title.is_empty() {
                    crate::folder::file_name(&k.path)
                } else {
                    k.title
                },
                path: k.path,
                media: Some(k.media),
                duration: k.duration,
            })
            .collect())
    }

    fn search_songs(
        &self,
        query: &str,
        scope: SongScope,
        limit: usize,
    ) -> Result<Vec<SongHit>, String> {
        let lib = self
            .library
            .as_ref()
            .ok_or("the library is not available")?;
        let scope = match scope {
            SongScope::Music => AudioScope::Music,
            SongScope::Spoken => AudioScope::Spoken,
            SongScope::All => AudioScope::Both,
        };
        let found = lib
            .search_songs(query, scope, limit)
            .map_err(|e| e.to_string())?;
        Ok(found
            .into_iter()
            .map(|e| SongHit {
                title: e.title(),
                artist: e.meta.artist,
                album: e.meta.album,
                spoken: e.meta.spoken,
                duration: e.meta.duration,
                path: e.path,
            })
            .collect())
    }

    // The play page's memo and tags: library work only, done on the server's blocking pool (a
    // file the library does not know yet is fingerprinted, a few MB read). A play page that
    // shows the file reads them again when it is next drawn.

    fn memo(&self, path: &Path) -> Result<Option<String>, String> {
        let (lib, file) = self.file(path)?;
        let memo = lib.memo(&file.media).map_err(|e| e.to_string())?;
        Ok(memo.map(|m| m.text))
    }

    fn set_memo(&self, path: &Path, text: &str) -> Result<(), String> {
        let (lib, file) = self.file(path)?;
        lib.set_memo(file.kind, &file.media, &file.path, text)
            .map_err(|e| e.to_string())?;
        // A play page that shows the file reads it again.
        crate::app::notes_changed();
        Ok(())
    }

    fn file_tags(&self, path: &Path) -> Result<Vec<TagInfo>, String> {
        let (lib, file) = self.file(path)?;
        tag_infos(lib.tags_of(&file.media))
    }

    fn add_tags(&self, path: &Path, names: &[String]) -> Result<Vec<TagInfo>, String> {
        let (lib, file) = self.file(path)?;
        for name in names {
            lib.add_tag(file.kind, &file.media, &file.path, name)
                .map_err(|e| format!("{name:?}: {e}"))?;
        }
        crate::app::notes_changed();
        tag_infos(lib.tags_of(&file.media))
    }

    fn remove_tags(&self, path: &Path, names: &[String]) -> Result<Vec<TagInfo>, String> {
        let (lib, file) = self.file(path)?;
        for name in names {
            lib.remove_tag_named(&file.media, name)
                .map_err(|e| e.to_string())?;
        }
        crate::app::notes_changed();
        tag_infos(lib.tags_of(&file.media))
    }

    fn all_tags(&self) -> Result<Vec<TagInfo>, String> {
        tag_infos(self.lib()?.tags())
    }

    fn tagged_files(&self, name: &str, limit: usize) -> Result<Vec<TaggedHit>, String> {
        let lib = self.lib()?;
        let tag = lib
            .tag_named(name)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no file has the tag {name:?}; list_tags lists the tags"))?;
        let every = StoredKinds::ALL.with(StoredKind::Audio);
        let files = lib
            .files_with_tag(tag.id, every, limit, 0)
            .map_err(|e| e.to_string())?;
        Ok(files
            .into_iter()
            .map(|f| TaggedHit {
                title: if f.known.title.is_empty() {
                    crate::folder::file_name(&f.known.path)
                } else {
                    f.known.title
                },
                kind: match f.known.kind {
                    StoredKind::Video => FileKind::Video,
                    StoredKind::Image => FileKind::Photo,
                    StoredKind::Audio => FileKind::Audio,
                },
                duration: f.known.duration,
                path: f.known.path,
            })
            .collect())
    }
}

/// A file a memo or tag tool names, as the library keys it.
struct NotedFile {
    /// As the library records paths (see `folder::canonical`).
    path: PathBuf,
    media: MediaId,
    kind: StoredKind,
}

impl AppHost {
    fn lib(&self) -> Result<&Library, String> {
        self.library
            .as_deref()
            .ok_or_else(|| "the library is not available".to_owned())
    }

    /// The library and the media and kind of the file at `path`: the media the library knows
    /// there (a photo seen in a folder keeps its provisional id), else its fingerprint.
    fn file(&self, path: &Path) -> Result<(&Library, NotedFile), String> {
        let lib = self.lib()?;
        let path = crate::folder::canonical(path);
        let kind = match crate::folder::MediaKind::of(&path) {
            Some(crate::folder::MediaKind::Video) => StoredKind::Video,
            Some(crate::folder::MediaKind::Image) => StoredKind::Image,
            Some(crate::folder::MediaKind::Audio) => StoredKind::Audio,
            _ => {
                return Err(format!(
                    "{} is not a video, photo or audio file vuna knows",
                    path.display()
                ));
            }
        };
        let media = match lib.media_at(&path).map_err(|e| e.to_string())? {
            Some(media) => media,
            None => vuna_library::fingerprint(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?,
        };
        Ok((lib, NotedFile { path, media, kind }))
    }
}

fn tag_infos(tags: vuna_library::Result<Vec<vuna_library::Tag>>) -> Result<Vec<TagInfo>, String> {
    Ok(tags
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|t| TagInfo {
            name: t.name,
            count: t.count,
        })
        .collect())
}

/// The library's filter for what `search_library` asked for (values are checked by vuna-mcp).
fn search_filter(options: &SearchOptions) -> SearchFilter {
    let mut filter = SearchFilter {
        min_secs: options.min_duration_sec,
        max_secs: options.max_duration_sec,
        folders: options.folder.iter().cloned().collect(),
        favorite: options.favorite,
        sort: options
            .sort
            .and_then(|s| SearchSort::from_name(s.as_str()))
            .unwrap_or_default(),
        ..SearchFilter::default()
    };
    match options.watch_state {
        Some(WatchState::Unwatched) => filter.states.unwatched = true,
        Some(WatchState::InProgress) => filter.states.partial = true,
        Some(WatchState::Finished) => filter.states.finished = true,
        None => {}
    }
    filter.normalize();
    filter
}

/// Runs one MCP request in the window of `app`, on the UI thread.
pub fn run(app: &mut App, request: Request) {
    // Answers a request that changes something: the window notes the change when it worked.
    fn answer_change<T>(app: &App, tx: Sender<Result<T, String>>, result: Result<T, String>) {
        if result.is_ok() {
            noticed(app);
        }
        let _ = tx.send(result);
    }
    match request {
        Request::Apply(tab, cmd, tx) => {
            let result = app.mcp_apply(tab, cmd);
            answer_change(app, tx, result)
        }
        Request::Bookmarks(tab, tx) => {
            let _ = tx.send(app.mcp_bookmarks(tab));
        }
        Request::AddBookmark(tab, time, title, tx) => {
            let result = app.mcp_add_bookmark(tab, time, title.as_deref());
            answer_change(app, tx, result)
        }
        Request::Edit(tab, op, args, tx) => {
            let result = crate::edit_host::mcp_edit(app, tab, &op, &args);
            answer_change(app, tx, result)
        }
        // Writing a song's tags runs on a worker: the window answers when it is done.
        Request::PlayPage(op, args, tx) if op == "edit_song_tags" => {
            app.mcp_edit_song_tags(&args, tx);
        }
        Request::PlayPage(op, args, tx) => {
            let result = app.mcp_play_page(&op, &args);
            answer_change(app, tx, result)
        }
        // An export reads and writes the files on a worker, which answers when it is done.
        Request::Subtitles(tab, op, args, tx) if op == "export" => {
            app.mcp_export_subtitles(tab, &args, tx);
        }
        Request::Subtitles(tab, op, args, tx) => {
            let result = app.mcp_subtitles(tab, &op, &args);
            answer_change(app, tx, result)
        }
    }
}

impl App {
    /// Where the player an MCP call names is: the video tab with that id, or the video playing
    /// over a page; without an id, the one in front.
    fn mcp_slot(&self, tab: Option<TabId>) -> Result<Slot, String> {
        let Some(id) = tab else {
            // A page in front with music loaded: the music player takes the command.
            if self.mcp_music_in_front() {
                return Ok(Slot::Music);
            }
            return self
                .front_slot()
                .ok_or_else(|| "no video is open".to_string());
        };
        if self.music_tab().is_some_and(|t| t.id == id) {
            return Ok(Slot::Music);
        }
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            return Ok(Slot::Tab(i));
        }
        match self.video_by_id(id) {
            // Only the overlay's video is not in the strip. It answers while it is in front.
            Some(_) if self.front_slot() == Some(Slot::Overlay) => {
                if self.front_video().is_some_and(|t| t.id == id) {
                    Ok(Slot::Overlay)
                } else {
                    Err(format!("tab {id} is not playing"))
                }
            }
            Some(_) => Err(format!("tab {id} is not playing")),
            None => Err(format!("there is no tab {id}")),
        }
    }

    fn mcp_slot_tab(&self, slot: Slot) -> Option<&Tab> {
        match slot {
            Slot::Tab(i) => self.tabs.get(i),
            Slot::Overlay => self.front_video(),
            Slot::Music => self.music_tab(),
        }
    }

    fn mcp_slot_tab_mut(&mut self, slot: Slot) -> Option<&mut Tab> {
        match slot {
            Slot::Tab(i) => self.tabs.get_mut(i),
            Slot::Overlay => self.front_video_mut(),
            Slot::Music => self.music.tab.as_mut().filter(|t| t.loaded),
        }
    }

    /// Commands that name no tab go to the music player: a page is in front (no video tab, no
    /// video over the page) and a song is loaded.
    fn mcp_music_in_front(&self) -> bool {
        self.music_loaded() && !self.has_media() && self.front_slot() != Some(Slot::Overlay)
    }

    /// The music player, as `get_status` lists it: kind audio, what the song's tags say, and the
    /// list it goes through.
    pub fn mcp_music_status(&self) -> Option<TabStatus> {
        let tab = self.music_tab()?;
        let state = if tab.state_is_current() {
            named_now(tab.state.clone(), tab)
        } else {
            PlayerState::default()
        };
        let queue = &self.music.queue;
        Some(TabStatus {
            tab: tab.id,
            window: self.window,
            active: self.mcp_music_in_front(),
            state,
            photo: None,
            audio: Some(tab.audio.as_ref().map(|a| a.status()).unwrap_or_default()),
            list: (!queue.is_empty()).then(|| vuna_core::ListStatus {
                kind: vuna_core::ListKind::Page,
                name: queue.name.clone(),
                index: queue.position(),
                count: queue.len(),
            }),
            host: TabHost::Music,
        })
    }

    /// The video playing over a page, as `get_status` lists it (in front, while it plays).
    pub fn mcp_overlay_status(&self) -> Option<TabStatus> {
        if self.front_slot() != Some(Slot::Overlay) {
            return None;
        }
        let video = self.front_video()?;
        // Right after a new file is chosen the state still describes the one before.
        let state = if video.state_is_current() {
            named_now(video.state.clone(), video)
        } else {
            PlayerState::default()
        };
        Some(TabStatus {
            tab: video.id,
            window: self.window,
            active: true,
            state,
            photo: None,
            audio: None,
            list: None,
            host: TabHost::Overlay,
        })
    }

    /// A command from the MCP server, run on the UI thread.
    pub fn mcp_apply(&mut self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        let slot = self.mcp_slot(tab)?;
        if let PlayerCommand::Open { path, start } = cmd {
            if !path.is_file() {
                return Err(format!("file not found: {}", path.display()));
            }
            // A song, a podcast or an audiobook plays in the music player (D-083).
            if crate::folder::is_audio_file(&path) {
                self.music_play_file(&path, start);
                return Ok(());
            }
            let index = match slot {
                Slot::Tab(i) if !(tab.is_none() && self.showing_home) => i,
                _ => {
                    // From Home or over a page, like any other open (D-015): a tab of its own.
                    self.open_in_new_tab(&path);
                    if let (Some(t), Some(tab)) = (start, self.tabs.get(self.active))
                        && tab.opening.is_some()
                    {
                        self.pending_start = Some((tab.id, t));
                    }
                    return Ok(());
                }
            };
            if index != self.active {
                // Switch properly, so the tab is in front (and woken) before the file opens.
                self.activate_tab(index);
            }
            self.open_at(&path, start);
            return Ok(());
        }
        // Without a tab named, the command is for the video in front; a named tab may play in
        // the background (D-058).
        let has_video = match slot {
            Slot::Tab(i) if tab.is_some() => self.tabs[i].loaded && !self.tabs[i].is_photo(),
            Slot::Tab(_) => self.has_media() && !self.photo_mode(),
            Slot::Overlay => true,
            Slot::Music => self.music_loaded(),
        };
        if !has_video {
            return Err("no video is open; use `open` first".into());
        }
        match slot {
            Slot::Tab(index) => {
                if self.tabs[index].asleep() && index != self.active {
                    // A sleeping tab is paused already. Anything else needs its player, which
                    // only loads the video when shown (it draws into the window): bring the
                    // tab forward.
                    if cmd == PlayerCommand::Pause {
                        return Ok(());
                    }
                    self.activate_tab(index);
                }
                match cmd {
                    // Bookmarks count as chapters.
                    PlayerCommand::Seek(SeekTarget::Chapter(n)) if index == self.active => {
                        self.jump_marker(n)
                    }
                    PlayerCommand::SetSpeed(_) | PlayerCommand::StepSpeed { .. } => {
                        self.change_speed(index, cmd)
                    }
                    cmd => self.tabs[index].apply(cmd),
                }
            }
            Slot::Music => match cmd {
                PlayerCommand::Seek(target @ SeekTarget::Chapter(_)) => self.music_seek(target),
                cmd => self.music_apply(cmd),
            },
            Slot::Overlay => {
                let video = self
                    .mcp_slot_tab(slot)
                    .ok_or("no video is open; use `open` first")?;
                match cmd {
                    PlayerCommand::Seek(SeekTarget::Chapter(n)) => {
                        let starts: Vec<f64> = video.markers().iter().map(|m| m.time).collect();
                        let st = &video.state;
                        let t = SeekTarget::Chapter(n).resolve(st.position, st.duration(), &starts);
                        video.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
                    }
                    cmd => video.apply(cmd),
                }
            }
        }
        self.poke();
        Ok(())
    }

    pub fn mcp_bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        let slot = self.mcp_slot(tab)?;
        let video = self.mcp_slot_tab(slot).ok_or("no video is open")?;
        Ok(video.bookmarks.clone())
    }

    pub fn mcp_add_bookmark(
        &mut self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<&str>,
    ) -> Result<Bookmark, String> {
        let slot = self.mcp_slot(tab)?;
        let lib = self.library.clone().ok_or("the library is not available")?;
        let t = self.mcp_slot_tab_mut(slot).ok_or("no video is open")?;
        let id = t.media.clone().ok_or("no video is open")?;
        let time = time.unwrap_or(t.state.position);
        let bookmark = lib
            .add_bookmark(&id, time, title)
            .map_err(|e| e.to_string())?;
        t.insert_bookmark(bookmark.clone());
        self.sync();
        Ok(bookmark)
    }
}

/// An assistant changed something: the window shows a quiet note for a moment, so a change the
/// user didn't make isn't a mystery.
pub(crate) fn noticed(app: &App) {
    let ui = app.ui();
    ui.set_ai_seq(ui.get_ai_seq().wrapping_add(1));
}

/// The token Claude Code must send; created once and kept in the config directory.
pub fn load_or_create_token() -> String {
    let path = crate::prefs::config_dir().map(|d| d.join("mcp-token"));
    if let Some(path) = &path
        && let Ok(t) = std::fs::read_to_string(path)
        && t.trim().len() >= 32
    {
        return t.trim().to_owned();
    }
    let mut bytes = [0u8; 24];
    if getrandom::fill(&mut bytes).is_err() {
        tracing::warn!("no system randomness; MCP token is weak");
    }
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(path) = path {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
        // The token grants playback control: readable by this user only, from the start (not
        // written first and restricted after).
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = options.open(&path).and_then(|mut f| {
            use std::io::Write;
            f.write_all(token.as_bytes())
        });
        if let Err(e) = written {
            tracing::warn!("could not save the MCP token: {e}");
        }
        // An older file being replaced keeps its mode: tighten it too.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    token
}

/// `open_tags_page`: the tags are read here, off the window's thread; the window shows the
/// page with the filter and order asked for and says which it has, and the answer lists the
/// tags it shows, in order.
fn open_tags_page(host: &AppHost, args: serde_json::Value) -> Result<serde_json::Value, String> {
    use crate::app::tags::{TagSort, arrange};
    let list = host.lib()?.tag_overview().map_err(|e| e.to_string())?;
    let shown = host.call(|tx| Request::PlayPage("tags".into(), args, tx))?;
    let filter = shown["filter"].as_str().unwrap_or_default();
    let sort = shown["sort"]
        .as_str()
        .and_then(TagSort::from_name)
        .unwrap_or(TagSort::Used);
    let names: Vec<String> = arrange(&list, filter, sort)
        .into_iter()
        .map(|t| t.tag.name)
        .collect();
    Ok(serde_json::json!({
        "ok": true,
        "count": list.len(),
        "filter": filter,
        "sort": sort.name(),
        "shown": names,
    }))
}

/// The state of a play page's player with the file under the name it has now: one renamed while
/// it plays goes on in mpv, which keeps the name it opened it by.
fn named_now(mut state: PlayerState, tab: &Tab) -> PlayerState {
    if let (Some(media), Some(path)) = (state.media.as_mut(), tab.state_file()) {
        media.path = path;
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::{BrowseTabStatus, PlayerState, TabStatus};

    /// A window's own status: one video tab (in front if `video_in_front`) and its Home.
    fn window(video: TabId, home: TabId, video_in_front: bool) -> AppStatus {
        AppStatus {
            tabs: vec![TabStatus {
                tab: video,
                window: 0,
                active: video_in_front,
                photo: None,
                audio: None,
                list: None,
                host: vuna_core::TabHost::Strip,
                state: PlayerState::default(),
            }],
            browse_tabs: vec![BrowseTabStatus {
                tab: home,
                window: 0,
                active: !video_in_front,
                kind: vuna_core::BrowseKind::Home,
                location: String::new(),
                overlay_photo: None,
                selected: 0,
                play_page: None,
            }],
            windows: Vec::new(),
        }
    }

    #[test]
    fn only_the_window_used_last_has_an_active_tab() {
        let mut board = StatusBoard::default();
        board.publish(1, window(1, 2, true));
        board.publish(2, window(3, 4, true));
        // Nothing focused yet: the oldest window.
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(1));
        board.set_last_active(2);
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(3));
        assert_eq!(
            s.tabs.iter().map(|t| (t.tab, t.window)).collect::<Vec<_>>(),
            [(1, 1), (3, 2)]
        );
        assert!(s.browse_tabs.iter().all(|t| !t.active));
        assert_eq!(
            s.windows
                .iter()
                .map(|w| (w.window, w.active))
                .collect::<Vec<_>>(),
            [(1, false), (2, true)]
        );
        // The window used last closes: the other one takes the commands.
        board.remove(2);
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(1));
        assert_eq!(s.windows.len(), 1);
    }

    #[test]
    fn a_video_over_a_page_is_the_active_one_of_its_window_only() {
        let overlay = |tab, window| {
            let mut status = window_status(tab, window);
            status.tabs[0].host = vuna_core::TabHost::Overlay;
            status
        };
        fn window_status(video: TabId, home: TabId) -> AppStatus {
            // The page is in front of the strip, the video plays over it.
            super::tests::window(video, home, false)
        }
        let mut board = StatusBoard::default();
        let mut first = overlay(1, 2);
        first.tabs[0].active = true;
        first.browse_tabs[0].active = true;
        board.publish(1, first);
        board.publish(2, window(3, 4, true));
        let s = board.merged();
        assert_eq!(
            s.active().map(|t| (t.tab, t.host)),
            Some((1, vuna_core::TabHost::Overlay))
        );
        board.set_last_active(2);
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(3));
        assert!(s.tabs.iter().any(|t| t.tab == 1 && !t.active));
    }

    #[test]
    fn a_window_publishes_over_its_own_part() {
        let mut board = StatusBoard::default();
        board.publish(1, window(1, 2, true));
        board.publish(1, window(5, 2, false));
        let s = board.merged();
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.tabs[0].tab, 5);
        assert!(s.active().is_none());
        assert!(s.browse_tabs[0].active);
    }
}
