//! Removable volumes in the window (D-085): the sidebar's Devices section, and what a folder page
//! on a volume needs (the label for the volume's folder, the page's state when the drive is out).
//!
//! Nothing here reads a volume. The rows come from the list the monitor keeps, and whether a
//! row is lit is decided by comparing paths as text.

use super::set_model;
use crate::app::App;
use crate::dupes::format_size;
use crate::sync::MutexExt;
use crate::{AppWindow, SidebarDevice, Strings, volumes};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vuna_volumes::{DeviceKind, VolumeInfo};

/// Where volumes were mounted and what they were called when last seen, kept after they go so a
/// page that still shows one can name it (and keep its way up to the volume).
static SEEN: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
const SEEN_LIMIT: usize = 16;

fn remember(volumes: &[VolumeInfo]) {
    let mut seen = SEEN.locked();
    for v in volumes {
        match seen.iter_mut().find(|(path, _)| *path == v.mount_path) {
            Some(entry) => entry.1.clone_from(&v.label),
            None => {
                if seen.len() >= SEEN_LIMIT {
                    seen.remove(0);
                }
                seen.push((v.mount_path.clone(), v.label.clone()));
            }
        }
    }
}

/// The mount points of volumes seen so far, connected or not.
pub fn remembered_mounts() -> Vec<PathBuf> {
    SEEN.locked().iter().map(|(path, _)| path.clone()).collect()
}

/// What a volume is called: its label, or `unnamed` when it has none.
pub fn device_name(label: &str, unnamed: &str) -> String {
    match label.trim() {
        "" => unnamed.to_string(),
        name => name.to_string(),
    }
}

/// "64 GB", empty when the OS did not say how big the volume is.
pub fn capacity_text(info: &VolumeInfo) -> String {
    info.capacity.map(format_size).unwrap_or_default()
}

/// The name of `dir` when it is the top of a listed volume: the label, not the mount folder's
/// name (which is the drive letter on Windows and can carry a number on Linux).
pub fn mount_label(dir: &Path, unnamed: &str) -> Option<String> {
    // `volume_of` matched the prefix by the OS's path rules, so as many components as `dir` has
    // means `dir` is the top of the volume (also when only the case of a drive letter differs).
    let live = volumes::volume_of(dir)
        .filter(|v| v.mount_path.components().count() == dir.components().count());
    if let Some(volume) = live {
        return Some(device_name(&volume.label, unnamed));
    }
    let seen = SEEN.locked();
    let (_, label) = seen.iter().find(|(path, _)| path == dir)?;
    Some(device_name(label, unnamed))
}

/// The icon number of `SidebarDevice.kind`.
pub fn kind_code(kind: DeviceKind) -> i32 {
    match kind {
        DeviceKind::Usb => 0,
        DeviceKind::SdCard => 1,
        DeviceKind::External | DeviceKind::Other => 2,
    }
}

/// The tooltip of a row: name, file system and size, whichever are known.
fn detail_text(name: &str, info: &VolumeInfo) -> String {
    let fs = info.fs.as_deref().unwrap_or_default();
    [name, fs, &capacity_text(info)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Fills the Devices section from the volumes connected now. Runs on every sync: a few rows,
/// and `set_model` touches only the ones that changed. The row that is lit and the row that is
/// ejecting move without the list changing.
pub(super) fn sync_devices(app: &App) {
    let ui = app.ui();
    let unnamed = ui.global::<Strings>().get_unnamed_drive();
    let volumes = volumes::list();
    remember(&volumes);
    let here = app
        .front_location()
        .and_then(|p| volumes::volume_of(&p))
        .map(|v| v.id);
    let rows: Vec<SidebarDevice> = volumes
        .iter()
        .map(|v| {
            let name = device_name(&v.label, &unnamed);
            SidebarDevice {
                capacity: capacity_text(v).into(),
                detail: detail_text(&name, v).into(),
                kind: kind_code(v.kind),
                active: here.as_ref() == Some(&v.id),
                ejecting: app.is_ejecting(v.id.as_str()),
                name: name.into(),
            }
        })
        .collect();
    *app.view.device_rows.borrow_mut() = volumes.iter().map(|v| v.id.clone()).collect();
    set_model(
        &ui,
        AppWindow::get_sidebar_devices,
        AppWindow::set_sidebar_devices,
        rows,
    );
}

/// Whether the folder page shown is on a volume, and whether that volume is gone.
pub(super) fn sync_page_device(app: &App) {
    let ui = app.ui();
    let page = match &app.page {
        crate::home::Page::Folder(dir) if app.showing_home => Some(dir.as_path()),
        _ => None,
    };
    let gone = page.and_then(|dir| app.volume_gone_for_path(dir));
    let on_device = gone.is_some() || page.is_some_and(volumes::is_removable_path);
    ui.set_page_on_device(on_device);
    ui.set_page_gone(gone.is_some());
    let name = gone
        .map(|g| device_name(&g.label, &ui.global::<Strings>().get_unnamed_drive()))
        .unwrap_or_default();
    if ui.get_page_gone_name() != name.as_str() {
        ui.set_page_gone_name(name.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_volumes::VolumeId;

    fn volume(label: &str, fs: Option<&str>, capacity: Option<u64>) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId::new("uuid:1"),
            label: label.into(),
            capacity,
            mount_path: "/run/media/u/X".into(),
            fs: fs.map(String::from),
            kind: DeviceKind::Usb,
            ejectable: true,
            read_only: false,
        }
    }

    #[test]
    fn a_volume_without_a_label_gets_the_unnamed_text() {
        assert_eq!(device_name("USB STICK", "?"), "USB STICK");
        assert_eq!(device_name("", "Unnamed"), "Unnamed");
        assert_eq!(device_name("  ", "Unnamed"), "Unnamed");
        assert_eq!(device_name(" カード ", "Unnamed"), "カード");
    }

    #[test]
    fn the_tooltip_lists_what_is_known() {
        let v = volume("USB", Some("exfat"), Some(64_000_000_000));
        assert_eq!(detail_text("USB", &v), "USB · exfat · 64.0 GB");
        let v = volume("", None, None);
        assert_eq!(detail_text("Unnamed", &v), "Unnamed");
        assert_eq!(capacity_text(&v), "");
    }

    #[test]
    fn kinds_pick_the_icon() {
        assert_eq!(kind_code(DeviceKind::Usb), 0);
        assert_eq!(kind_code(DeviceKind::SdCard), 1);
        assert_eq!(kind_code(DeviceKind::External), 2);
        assert_eq!(kind_code(DeviceKind::Other), 2);
    }
}
