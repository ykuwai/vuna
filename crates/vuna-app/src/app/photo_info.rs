//! The photo viewer's info panel (I5) in the window: it reads the photo on screen off the UI
//! thread, writes the rows into `PhotoInfoState`, and does what its buttons ask. What the rows
//! say is `viewer::info` (pure).
//!
//! One read runs at a time and the newest photo wins: going through photos quickly reads the one
//! the user stops on, not every one passed. The panel keeps the last rows, dimmed, until the next
//! ones are in. Where a photo was taken stays here and in the panel's location row: it goes to
//! no log, no status and no other text, and leaves the PC only through the map button.

use super::*;
use crate::viewer::info::{self, FileFacts, Info, Location};
use crate::{InfoRow, PhotoInfoState, PhotoState};
use slint::{Model, VecModel};

/// What the panel shows and what is being read for it.
pub(super) struct InfoState {
    /// The photo whose rows are in the window.
    shown: Option<PathBuf>,
    /// The photo being read now.
    reading: Option<PathBuf>,
    /// Where the reader leaves its answer.
    done: Arc<Mutex<Option<(PathBuf, Info)>>>,
    ring: Arc<dyn Fn() + Send + Sync>,
    /// The location of the photo shown, for the map button.
    location: Option<Location>,
    /// Dims the rows when a read has lasted [`DIM_AFTER`].
    dim_timer: slint::Timer,
}

/// How long the last photo's rows stay as they are before they dim, waiting for the next ones.
const DIM_AFTER: Duration = Duration::from_millis(150);

impl InfoState {
    pub(super) fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        InfoState {
            shown: None,
            reading: None,
            done: Arc::default(),
            ring: Arc::new(ring),
            location: None,
            dim_timer: slint::Timer::default(),
        }
    }

    /// Reads `path` on a thread of its own and rings when the rows are ready.
    fn read(&mut self, path: PathBuf) {
        self.reading = Some(path.clone());
        let done = self.done.clone();
        let ring = self.ring.clone();
        let started = crate::spawn::named("vuna-photo-info", move || {
            let info = read(&path);
            *done.locked() = Some((path, info));
            ring();
        });
        if !started {
            self.reading = None;
        }
    }
}

/// The rows of the photo at `path`. A file that is not readable as a picture still gets its name,
/// size and date.
fn read(path: &Path) -> Info {
    let file = std::fs::metadata(path)
        .map(|m| FileFacts {
            size: Some(m.len()),
            modified: m.modified().ok(),
        })
        .unwrap_or_default();
    if crate::volumes::is_released(path) {
        return info::info_of(path, None, file);
    }
    let _reading = crate::volumes::read_guard(path);
    match vuna_image::read_details(path) {
        Ok(details) => info::info_of(path, Some(&details), file),
        Err(e) => {
            tracing::debug!("photo info: {e}");
            info::info_of(path, None, file)
        }
    }
}

/// The rows as the window takes them, each group's first one marked for its title.
fn window_rows(info: &Info) -> Vec<InfoRow> {
    let mut last_group = None;
    info.rows
        .iter()
        .map(|r| {
            let group = r.field.group();
            let head = last_group != Some(group);
            last_group = Some(group);
            InfoRow {
                field: r.field as i32,
                group: group as i32,
                head,
                text: r.text.as_str().into(),
                code: r.code,
            }
        })
        .collect()
}

impl App {
    /// The `i` key and the bar's info button: the panel opens or closes, in the overlay and in
    /// the photo tab alike. It takes the place of the folder list.
    pub fn photo_toggle_info(&mut self) {
        let ui = self.ui();
        let st = ui.global::<PhotoInfoState>();
        let open = !st.get_open();
        st.set_open(open);
        if open {
            ui.global::<PhotoState>().set_panel_open(false);
        }
        self.poke();
        self.photo_sync();
    }

    /// The folder list opened: the info panel gives it the place.
    pub(super) fn photo_info_yield(&self) {
        let ui = self.ui();
        ui.global::<PhotoInfoState>().set_open(false);
    }

    /// In `photo_sync`: takes a finished read, starts the one the photo on screen needs and
    /// writes the rows into the window.
    pub(super) fn sync_photo_info(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PhotoInfoState>();
        if !st.get_open() {
            return;
        }
        let current = self.photo_path();
        let state = &mut self.photo_info;
        let finished = state.done.locked().take();
        if let Some((path, info)) = finished {
            state.reading = None;
            if current.as_ref() == Some(&path) {
                st.set_name(info.name.as_str().into());
                let folder = path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                st.set_folder(folder.into());
                let rows = window_rows(&info);
                let model = st.get_rows();
                match model.as_any().downcast_ref::<VecModel<InfoRow>>() {
                    Some(vec) => vec.set_vec(rows),
                    None => st.set_rows(slint::ModelRc::new(VecModel::from(rows))),
                }
                state.location = info.location;
                st.set_has_location(info.location.is_some());
                st.set_location(info.location.map(|l| l.text()).unwrap_or_default().into());
                st.set_ready(true);
                state.shown = Some(path);
            }
        }
        let Some(current) = current else { return };
        let loading = state.shown.as_ref() != Some(&current);
        if loading && state.reading.is_none() {
            state.read(current);
        }
        if st.get_loading() != loading {
            st.set_loading(loading);
            if loading {
                let weak = self.ui.clone();
                state
                    .dim_timer
                    .start(slint::TimerMode::SingleShot, DIM_AFTER, move || {
                        if let Some(ui) = weak.upgrade() {
                            let st = ui.global::<PhotoInfoState>();
                            st.set_dimmed(st.get_loading());
                        }
                    });
            } else {
                state.dim_timer.stop();
                st.set_dimmed(false);
            }
        }
    }

    /// A value of the panel was clicked: it goes to the clipboard as shown (the spaces that only
    /// keep a number with its unit on one line become plain ones).
    pub fn photo_info_copy(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let note = self.ui().global::<crate::Strings>().get_copied();
        self.copy_text(text.replace('\u{a0}', " "), note);
    }

    /// The panel's copy button: the full path of the photo on screen.
    pub fn photo_info_copy_path(&self) {
        if let Some(path) = self.photo_path() {
            self.copy_path(&path);
        }
    }

    /// The panel's map button: the system's browser shows where the photo was taken. The only
    /// way the location leaves vuna, and only on this click.
    pub fn photo_info_open_map(&self) {
        let shown = self.photo_info.shown.as_ref() == self.photo_path().as_ref();
        let Some(location) = self.photo_info.location.filter(|_| shown) else {
            return;
        };
        let url = location.map_url();
        crate::spawn::named("vuna-photo-map", move || {
            // The error only: the address holds the place.
            if let Err(e) = opener::open(&url) {
                tracing::warn!("open the map: {e}");
            }
        });
    }

    /// The panel's rename button: the menu's name field, under the button.
    pub fn photo_info_rename(&mut self, x: f32, y: f32) {
        self.open_photo_rename(x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_group_is_titled_once_at_its_first_row() {
        let mut image = vuna_image::ImageInfo::new(vuna_image::Format::Jpeg, 1000);
        (image.width, image.height) = (40, 30);
        image.make = Some("VunaCam".into());
        image.f_number = Some(2.8);
        let info = info::info_of(Path::new("/p/a.jpg"), Some(&image), FileFacts::default());
        let rows = window_rows(&info);
        let heads: Vec<(i32, bool)> = rows.iter().map(|r| (r.group, r.head)).collect();
        assert_eq!(
            heads,
            [(0, true), (0, false), (0, false), (2, true), (2, false)]
        );
    }

    #[test]
    fn the_rows_handed_to_the_window_never_carry_the_location() {
        let mut image = vuna_image::ImageInfo::new(vuna_image::Format::Jpeg, 1000);
        (image.width, image.height) = (40, 30);
        image.gps = Some(vuna_image::Gps {
            latitude: 35.658_58,
            longitude: 139.745_43,
            altitude: None,
        });
        let info = info::info_of(Path::new("/p/a.jpg"), Some(&image), FileFacts::default());
        assert!(info.location.is_some());
        for row in window_rows(&info) {
            assert!(!row.text.contains("35.6") && !row.text.contains("139.7"));
        }
    }
}
