//! 情報を編集: the tags of a song, edited from its play page (`ui/songtags.slint`) or over MCP
//! (`edit_song_tags`). The title, artist, album, album artist, track number, year, genre and the
//! front cover are written into the file itself with `vuna_audio::tags::write`, which replaces
//! the file whole (a copy beside it, renamed over it).
//!
//! Writing the tags changes the file's content, and with it its `v1` fingerprint, which keys
//! everything the library attaches to a file. So the favorite, the playlists, the position, the
//! memo and the tags, and the lyrics the user picked, are carried from the old fingerprint to the
//! new one (`Library::carry_edited_audio`), and the song is read again at once
//! (`music::scan::rescan_file`): the Music page, search and the play page show the new names.
//!
//! The file is read and written on a worker; what it hands back is taken in the window's sync.

use super::*;
use crate::SongTags;
use crate::music::track::Track;
use vuna_audio::{AudioTags, Picture, tags::TagEdit};

/// The sheet's side in the app: the song it is for, what its tags said, and what the workers
/// hand back.
#[derive(Default)]
pub(crate) struct TagSheet {
    /// The song the sheet is open for.
    path: Option<PathBuf>,
    /// Its tags as read (only the fields the user changed are written).
    read: Option<AudioTags>,
    /// The picture chosen to replace the cover.
    cover: Option<Picture>,
    /// Bumped by every open and close: what a worker of an earlier one hands back is dropped.
    serial: u64,
    /// The song's player let go of the file while it is written (Windows): where it was, and
    /// whether it was paused.
    released: Option<(PathBuf, f64, bool)>,
    inbox: Arc<Mutex<Vec<Delivery>>>,
}

/// What a worker hands back to the window.
enum Delivery {
    Read {
        serial: u64,
        tags: Result<AudioTags, String>,
    },
    Cover {
        serial: u64,
        /// The picture and its pixels, or `None` when it is not a JPEG or a PNG.
        picture: Option<(Picture, slint::SharedPixelBuffer<slint::Rgba8Pixel>, String)>,
    },
    Saved {
        serial: u64,
        path: PathBuf,
        result: Result<Edited, String>,
    },
}

/// A song whose tags were written: its content's fingerprint before and after, and the song as
/// the player shows it now.
pub(crate) struct Edited {
    pub old: Option<MediaId>,
    pub new: MediaId,
    pub track: Track,
}

/// Writes `edit` into the song at `path` and carries what the library keeps for it over to its
/// new content: see the module's documentation. Blocking: a worker (or an MCP call).
pub(crate) fn edit_file(
    lib: Option<&Library>,
    path: &Path,
    edit: &TagEdit,
) -> Result<Edited, String> {
    let old = vuna_library::fingerprint(path).ok();
    vuna_audio::tags::write(path, edit).map_err(|e| e.to_string())?;
    let new = vuna_library::fingerprint(path).map_err(|e| e.to_string())?;
    if let Some(lib) = lib {
        if let Some(old) = &old
            && let Err(e) = lib.carry_edited_audio(old, &new, path)
        {
            tracing::warn!(
                "what was kept for {} did not follow its edit: {e}",
                path.display()
            );
        }
        crate::music::scan::rescan_file(lib, path);
    }
    // The lyrics the user picked among LRCLIB's candidates are kept by the content too.
    if let (Some(old), Some(cache)) = (&old, crate::music::track::lyrics_cache())
        && let Some(pick) = cache.pick(old.as_str())
        && let Err(e) = cache.keep_pick(new.as_str(), &pick, std::time::SystemTime::now())
    {
        tracing::debug!(
            "the lyrics picked for {} did not follow: {e}",
            path.display()
        );
    }
    let track = crate::music::track::gather(lib, Some(&new), path);
    Ok(Edited { old, new, track })
}

/// A blank field takes the tag away; a field that says what the file said is left alone.
fn changed_text(typed: &str, before: Option<&String>) -> Option<String> {
    let typed = typed.trim();
    (typed != before.map_or("", |b| b.trim())).then(|| typed.to_owned())
}

/// A number field: blank takes it away, digits set it ("3/12" is track 3). `Err` for anything
/// else.
fn changed_number(typed: &str, before: Option<u32>) -> Result<Option<Option<u32>>, ()> {
    let typed = typed.trim();
    let typed = typed.split('/').next().unwrap_or_default().trim();
    let value = if typed.is_empty() {
        None
    } else {
        Some(typed.parse::<u32>().map_err(|_| ())?).filter(|n| *n > 0)
    };
    Ok((value != before).then_some(value))
}

/// The edit of what the sheet says against what the file said.
pub(crate) fn edit_of(
    before: &AudioTags,
    fields: &SheetFields,
    cover: Option<Picture>,
) -> Result<TagEdit, ()> {
    Ok(TagEdit {
        title: changed_text(&fields.title, before.title.as_ref()),
        artist: changed_text(&fields.artist, before.artist.as_ref()),
        album: changed_text(&fields.album, before.album.as_ref()),
        album_artist: changed_text(&fields.album_artist, before.album_artist.as_ref()),
        track_no: changed_number(&fields.track, before.track_no)?,
        year: changed_number(
            &fields.year,
            before.year.and_then(|y| u32::try_from(y).ok()),
        )?,
        genre: changed_text(&fields.genre, before.genre.as_ref()),
        cover,
    })
}

/// What the sheet's fields say.
#[derive(Debug, Default, Clone)]
pub(crate) struct SheetFields {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track: String,
    pub year: String,
    pub genre: String,
}

impl SheetFields {
    fn of(tags: &AudioTags) -> SheetFields {
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        let number = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default();
        SheetFields {
            title: text(&tags.title),
            artist: text(&tags.artist),
            album: text(&tags.album),
            album_artist: text(&tags.album_artist),
            track: number(tags.track_no.map(i64::from)),
            year: number(tags.year.map(i64::from)),
            genre: text(&tags.genre),
        }
    }

    fn read(st: &SongTags<'_>) -> SheetFields {
        SheetFields {
            title: st.get_title().into(),
            artist: st.get_artist().into(),
            album: st.get_album().into(),
            album_artist: st.get_album_artist().into(),
            track: st.get_track().into(),
            year: st.get_year().into(),
            genre: st.get_genre().into(),
        }
    }

    fn show(&self, st: &SongTags<'_>) {
        st.set_title(self.title.as_str().into());
        st.set_artist(self.artist.as_str().into());
        st.set_album(self.album.as_str().into());
        st.set_album_artist(self.album_artist.as_str().into());
        st.set_track(self.track.as_str().into());
        st.set_year(self.year.as_str().into());
        st.set_genre(self.genre.as_str().into());
    }
}

/// The sheet's states (`SongTags.state`).
const READING: i32 = 0;
const READY: i32 = 1;
const WRITING: i32 = 2;
const FAILED: i32 = 3;

impl App {
    /// "Edit info" on the play page of a song: the sheet opens for the song playing.
    pub fn song_tags_open(&mut self) {
        let Some(path) = self.music_tab().and_then(|t| t.path.clone()) else {
            return;
        };
        let ui = self.ui();
        let st = ui.global::<SongTags>();
        let np = ui.global::<crate::NowPlaying>();
        let sheet = &mut self.music.tag_sheet;
        sheet.serial += 1;
        sheet.path = Some(path.clone());
        sheet.read = None;
        sheet.cover = None;
        SheetFields::default().show(&st);
        st.set_file_name(crate::folder::file_name(&path).into());
        st.set_cover(np.get_cover());
        st.set_has_cover(np.get_has_cover());
        st.set_new_cover("".into());
        st.set_error("".into());
        st.set_state(READING);
        st.set_open(true);
        let (serial, inbox, weak) = (sheet.serial, sheet.inbox.clone(), self.ui.clone());
        crate::spawn::named("vuna-song-tags", move || {
            let tags = vuna_audio::tags::read(&path).map_err(|e| e.to_string());
            inbox.locked().push(Delivery::Read { serial, tags });
            super::notify::tick(&weak);
        });
    }

    /// The sheet's "Change cover…": a picture file, read and checked on a worker.
    pub fn song_tags_choose_cover(&mut self) {
        let ui = self.ui();
        let kind = ui.global::<SongTags>().get_picture_kind();
        let dialog = rfd::AsyncFileDialog::new().add_filter(kind.as_str(), &["jpg", "jpeg", "png"]);
        let (serial, inbox, weak) = (
            self.music.tag_sheet.serial,
            self.music.tag_sheet.inbox.clone(),
            self.ui.clone(),
        );
        self.pick(
            dialog,
            rfd::AsyncFileDialog::pick_file,
            move |file| {
                let path = file.path().to_path_buf();
                let picture = std::fs::read(&path).ok().and_then(|data| {
                    let mime = vuna_audio::cover::sniff_mime(&data)
                        .filter(|m| matches!(*m, "image/jpeg" | "image/png"))?;
                    let pixels = crate::music::track::CoverPixels::decode(&path)?.pixels;
                    let picture = Picture {
                        data,
                        mime: mime.to_owned(),
                    };
                    Some((picture, pixels, crate::folder::file_name(&path)))
                });
                inbox.locked().push(Delivery::Cover { serial, picture });
                super::notify::tick(&weak);
            },
            |_| {},
        );
    }

    /// The sheet's Save: what changed is written on a worker.
    pub fn song_tags_save(&mut self) {
        let ui = self.ui();
        let st = ui.global::<SongTags>();
        let sheet = &mut self.music.tag_sheet;
        let (Some(path), Some(before)) = (sheet.path.clone(), sheet.read.as_ref()) else {
            return;
        };
        let Ok(edit) = edit_of(before, &SheetFields::read(&st), sheet.cover.clone()) else {
            st.set_error(st.get_bad_number());
            st.set_state(FAILED);
            return;
        };
        if edit.is_empty() {
            self.song_tags_close();
            return;
        }
        st.set_state(WRITING);
        self.music.tag_sheet.released = self.song_release(&path);
        let sheet = &mut self.music.tag_sheet;
        let (serial, inbox, weak, lib) = (
            sheet.serial,
            sheet.inbox.clone(),
            self.ui.clone(),
            self.library.clone(),
        );
        crate::spawn::named("vuna-song-tags", move || {
            let result = edit_file(lib.as_deref(), &path, &edit);
            inbox.locked().push(Delivery::Saved {
                serial,
                path,
                result,
            });
            super::notify::tick(&weak);
        });
    }

    pub fn song_tags_close(&mut self) {
        let sheet = &mut self.music.tag_sheet;
        sheet.serial += 1;
        sheet.path = None;
        sheet.read = None;
        sheet.cover = None;
        let ui = self.ui();
        ui.global::<SongTags>().set_open(false);
        // Keys go back to the player.
        ui.global::<crate::KeyFocus>().invoke_focus();
    }

    /// Takes what the workers handed back. Called from every sync of the window.
    pub(super) fn song_tags_sync(&mut self) {
        let delivered: Vec<Delivery> = std::mem::take(&mut *self.music.tag_sheet.inbox.locked());
        for d in delivered {
            match d {
                Delivery::Read { serial, tags } if serial == self.music.tag_sheet.serial => {
                    let ui = self.ui();
                    let st = ui.global::<SongTags>();
                    match tags {
                        Ok(tags) => {
                            SheetFields::of(&tags).show(&st);
                            self.music.tag_sheet.read = Some(tags);
                            st.set_state(READY);
                        }
                        Err(e) => {
                            tracing::debug!("the sheet's tags: {e}");
                            st.set_error(st.get_not_read());
                            st.set_state(FAILED);
                        }
                    }
                }
                Delivery::Cover { serial, picture } if serial == self.music.tag_sheet.serial => {
                    let ui = self.ui();
                    let st = ui.global::<SongTags>();
                    match picture {
                        Some((picture, pixels, name)) => {
                            st.set_cover(slint::Image::from_rgba8(pixels));
                            st.set_has_cover(true);
                            st.set_new_cover(name.into());
                            self.music.tag_sheet.cover = Some(picture);
                            if st.get_state() == FAILED && self.music.tag_sheet.read.is_some() {
                                st.set_state(READY);
                            }
                        }
                        None => {
                            st.set_error(st.get_bad_picture());
                            st.set_state(FAILED);
                        }
                    }
                }
                Delivery::Saved {
                    serial,
                    path,
                    result,
                } => {
                    let released = self.music.tag_sheet.released.take();
                    self.song_take_back(released);
                    let current = serial == self.music.tag_sheet.serial;
                    match result {
                        Ok(edited) => {
                            self.song_tags_written(&path, edited);
                            if current {
                                self.song_tags_close();
                                let saved = self.ui().global::<SongTags>().get_saved();
                                self.note(saved);
                            }
                        }
                        Err(e) if current => {
                            tracing::warn!("tags of {}: {e}", path.display());
                            let ui = self.ui();
                            let st = ui.global::<SongTags>();
                            st.set_error(format!("{} ({e})", st.get_failed()).into());
                            st.set_state(FAILED);
                        }
                        Err(e) => tracing::warn!("tags of {}: {e}", path.display()),
                    }
                }
                _ => {}
            }
        }
    }

    /// Windows does not let a file that is open be replaced: the song's player lets go of it
    /// while it is written (it opens it again after, see [`App::song_take_back`]). Elsewhere the
    /// player plays on from the file it opened, and nothing is done.
    fn song_release(&mut self, path: &Path) -> Option<(PathBuf, f64, bool)> {
        if !cfg!(windows) {
            return None;
        }
        self.save_position(true);
        let tab = self
            .music_tab()
            .filter(|t| t.path.as_deref() == Some(path))?;
        let held = (path.to_path_buf(), tab.state.position, tab.state.paused);
        tab.apply(PlayerCommand::Stop);
        Some(held)
    }

    /// The song's player opens the file again where it was (see [`App::song_release`]).
    fn song_take_back(&mut self, released: Option<(PathBuf, f64, bool)>) {
        let Some((path, position, paused)) = released else {
            return;
        };
        if let Some(tab) = self
            .music_tab()
            .filter(|t| t.path.as_deref() == Some(&*path))
        {
            tab.apply(PlayerCommand::Open {
                path,
                start: Some(position),
            });
            if paused {
                tab.apply(PlayerCommand::Pause);
            }
        }
    }

    /// The tags of the song at `path` were written: the player, the play page, the Up next row
    /// and the pages that list songs show what the file says now.
    pub(crate) fn song_tags_written(&mut self, path: &Path, edited: Edited) {
        let Edited { old, new, track } = edited;
        tracing::info!(
            "tags written into {} ({:?} is now {new:?})",
            path.display(),
            old.as_ref().map(MediaId::as_str)
        );
        if let Some(info) = self.music.info.get_mut(path) {
            if let Some(title) = &track.title {
                info.title = title.clone();
            }
            info.artist = track.artist.clone().unwrap_or_default();
        }
        if let Some(tab) = self.music.tab.as_mut()
            && tab.path.as_deref() == Some(path)
        {
            tab.media = Some(new);
            tab.audio = Some(Box::new(track));
        }
        self.music.row_covers.borrow_mut().forget(path);
        self.music.changed();
        self.now_playing.forget();
        self.play.backdrop = None;
        self.poke();
    }

    /// `edit_song_tags` over MCP: the fields given are written into the song at `path` (blank
    /// takes a field away), at once.
    pub fn mcp_edit_song_tags(
        &mut self,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let path = args
            .get("path")
            .and_then(|p| p.as_str())
            .map(PathBuf::from)
            .ok_or("path is missing")?;
        if !path.is_file() {
            return Err(format!("file not found: {}", path.display()));
        }
        let path = canonical(&path);
        if !is_audio_path(&path) {
            return Err(format!("not an audio file: {}", path.display()));
        }
        let text = |key: &str| args.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        let number = |key: &str| -> Result<Option<Option<u32>>, String> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(Some(None)),
                Some(v) => v
                    .as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .map(|n| Some(Some(n)))
                    .ok_or_else(|| format!("{key} must be a whole number above 0, or \"\"")),
            }
        };
        let cover = match text("cover") {
            None => None,
            Some(file) => {
                let data = std::fs::read(&file).map_err(|e| format!("cover {file}: {e}"))?;
                let mime = vuna_audio::cover::sniff_mime(&data)
                    .filter(|m| matches!(*m, "image/jpeg" | "image/png"))
                    .ok_or("cover must be a JPEG or PNG file")?;
                Some(Picture {
                    data,
                    mime: mime.to_owned(),
                })
            }
        };
        let edit = TagEdit {
            title: text("title"),
            artist: text("artist"),
            album: text("album"),
            album_artist: text("album_artist"),
            track_no: number("track")?,
            year: number("year")?,
            genre: text("genre"),
            cover,
        };
        if edit.is_empty() {
            return Err("give at least one field to change".into());
        }
        let released = self.song_release(&path);
        let edited = edit_file(self.library.as_deref(), &path, &edit);
        self.song_take_back(released);
        let edited = edited?;
        let media = edited.new.as_str().to_owned();
        self.song_tags_written(&path, edited);
        self.sync();
        let tags = vuna_audio::tags::read(&path).map_err(|e| e.to_string())?;
        Ok(serde_json::json!({
            "ok": true,
            "path": path,
            "media": media,
            "title": tags.title,
            "artist": tags.artist,
            "album": tags.album,
            "album_artist": tags.album_artist,
            "track": tags.track_no,
            "year": tags.year,
            "genre": tags.genre,
            "has_cover": tags.cover.is_some(),
        }))
    }
}

/// The sheet's callbacks.
pub fn wire(ui: &AppWindow, app: &std::rc::Rc<std::cell::RefCell<App>>) {
    let st = ui.global::<SongTags>();
    let with = |f: fn(&mut App)| {
        let a = app.clone();
        move || {
            if let Ok(mut app) = a.try_borrow_mut() {
                f(&mut app);
            }
        }
    };
    st.on_start(with(App::song_tags_open));
    st.on_choose_cover(with(App::song_tags_choose_cover));
    st.on_save(with(App::song_tags_save));
    st.on_cancel(with(App::song_tags_close));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn before() -> AudioTags {
        AudioTags {
            title: Some("Song".into()),
            artist: Some("Artist".into()),
            track_no: Some(3),
            year: Some(2001),
            ..Default::default()
        }
    }

    #[test]
    fn only_what_was_changed_is_written() {
        let b = before();
        let same = SheetFields::of(&b);
        assert!(edit_of(&b, &same, None).unwrap().is_empty());
        let mut f = same.clone();
        f.title = " New ".into();
        f.artist = String::new();
        f.track = "4/12".into();
        f.genre = "Pop".into();
        let e = edit_of(&b, &f, None).unwrap();
        assert_eq!(e.title.as_deref(), Some("New"));
        // A blank takes the field away.
        assert_eq!(e.artist.as_deref(), Some(""));
        assert_eq!(e.track_no, Some(Some(4)));
        assert_eq!(e.year, None);
        assert_eq!(e.genre.as_deref(), Some("Pop"));
        assert_eq!(e.album, None);
        f.year = String::new();
        assert_eq!(edit_of(&b, &f, None).unwrap().year, Some(None));
    }

    #[test]
    fn a_number_that_is_not_one_is_refused() {
        let b = before();
        let mut f = SheetFields::of(&b);
        f.year = "nineteen".into();
        assert!(edit_of(&b, &f, None).is_err());
        f.year = "1999".into();
        f.track = "-2".into();
        assert!(edit_of(&b, &f, None).is_err());
    }
}
