//! Removable devices as the windows act on them (D-082). The detection itself is in
//! `crate::volumes`; this file is what an `App` does with it.
//!
//! The entry points below are the agreed interface between the sidebar UI (which calls them)
//! and the behaviour (which implements them). Their signatures must not change.

#![allow(dead_code)] // Until the sidebar and the tab behaviour call these.

use super::App;
use std::path::Path;

/// A volume that was connected and is gone, for a page that still shows its folder.
pub struct GoneVolume {
    pub id: String,
    pub label: String,
}

/// Whether an eject of `id` is under way.
pub fn is_ejecting(_id: &str) -> bool {
    false
}

impl App {
    /// Opens the volume with `id` as a folder page in the front browse tab (a click on its row).
    pub fn open_device(&mut self, _id: &str) {}

    /// Ejects the volume with `id`: lets go of every file the app holds on it, asks the OS, and
    /// tells the user how it went.
    pub fn eject_device(&mut self, _id: &str) {}

    /// Reacts to volumes that appeared or went away since the last sync (tabs that play from a
    /// removed volume, pages that show it). Called from `App::sync` on every window.
    pub fn handle_volume_events(&mut self) {}

    /// The volume `path` lived on when it is gone now (a page showing its folder says so).
    pub fn volume_gone_for_path(&self, _path: &Path) -> Option<GoneVolume> {
        None
    }
}
