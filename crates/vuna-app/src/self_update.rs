//! The self update of copies installed from GitHub (vuna-update), as the windows show it: the
//! "Restart to update" button in the toolbar and Settings, Updates. A copy that a store or a
//! distribution installed has no updater, and both stay quiet.

use crate::{AppWindow, UpdateStage, Updates, prefs, windows};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::sync::OnceLock;
use vuna_update::{Policy, Status, Updater};

static UPDATER: OnceLock<Updater> = OnceLock::new();

/// Starts the updater under the saved setting. Once, on the UI thread, before the first window.
pub fn init(policy: &str) {
    let started = Updater::start(Policy::parse(policy), |status| {
        let status = status.clone();
        let _ = slint::invoke_from_event_loop(move || windows::each_ui(|ui| show(ui, &status)));
    });
    if let Some(updater) = started {
        let _ = UPDATER.set(updater);
    }
}

/// Settings, Updates and the toolbar button of one window.
pub fn wire(ui: &AppWindow, prefs: &std::rc::Rc<RefCell<prefs::Prefs>>) {
    let updates = ui.global::<Updates>();
    let Some(updater) = UPDATER.get() else {
        updates.set_installed(false);
        return;
    };
    updates.set_installed(true);
    updates.set_current(env!("CARGO_PKG_VERSION").into());
    updates.set_policy(code(Policy::parse(&prefs.borrow().update_policy)));
    show(ui, &updater.status());
    let p = prefs.clone();
    updates.on_set_policy(move |code| {
        let policy = match code {
            1 => Policy::Notify,
            2 => Policy::Off,
            _ => Policy::Auto,
        };
        prefs::update(&p, |p| p.update_policy = policy.as_str().to_owned());
        updater.set_policy(policy);
        windows::each_ui(|ui| ui.global::<Updates>().set_policy(code));
    });
    updates.on_check(move || updater.check_now());
    updates.on_download(move || updater.download_now());
    updates.on_restart(move || {
        // The video on show comes back after the restart, where it was left (the resume
        // position is saved as the window closes).
        let args: Vec<std::ffi::OsString> = windows::last_active()
            .and_then(|e| e.app.try_borrow().ok().and_then(|a| a.current_path()))
            .map(|p| vec![p.into_os_string()])
            .unwrap_or_default();
        updater.request_restart(args);
        // Out of the button's callback: closing the windows drops it. A window that is
        // exporting asks first; if the quit does not go ahead, nothing restarts later.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if !windows::quit() {
                updater.cancel_restart();
            }
        });
    });
}

/// The installer closes without a word and starts vuna: vuna says that it is installed, and where
/// to find it next time. A little after the window is there, so that it is not missed.
pub fn say_installed() {
    slint::Timer::single_shot(std::time::Duration::from_secs(1), || {
        if let Some(entry) = windows::last_active()
            && let Ok(app) = entry.app.try_borrow()
        {
            let text = entry.ui.global::<crate::Strings>().get_just_installed();
            app.note_requested_for(text, 6000);
        }
    });
}

/// As vuna quits: a downloaded version goes in once the process has exited.
pub fn on_exit() {
    if let Some(updater) = UPDATER.get() {
        updater.on_exit();
    }
}

fn code(policy: Policy) -> i32 {
    match policy {
        Policy::Auto => 0,
        Policy::Notify => 1,
        Policy::Off => 2,
    }
}

fn show(ui: &AppWindow, status: &Status) {
    let updates = ui.global::<Updates>();
    let (available, ready, percent) = match status {
        Status::Idle | Status::Checking | Status::UpToDate | Status::CheckFailed => ("", "", -1),
        Status::Available { version } => (version.as_str(), "", -1),
        Status::Downloading { version, percent } => {
            // In the background (Auto) nothing shows until it is ready; after "Update" the
            // button counts.
            if updates.get_available().is_empty() {
                ("", "", -1)
            } else {
                (version.as_str(), "", i32::from(*percent))
            }
        }
        Status::Ready { version } => ("", version.as_str(), -1),
    };
    // Settings, Updates says all of it, a download in the background too.
    updates.set_stage(match status {
        Status::Idle => UpdateStage::Idle,
        Status::Checking => UpdateStage::Checking,
        Status::UpToDate => UpdateStage::UpToDate,
        Status::CheckFailed => UpdateStage::Failed,
        Status::Available { .. } => UpdateStage::Available,
        Status::Downloading { percent, .. } => {
            updates.set_progress(i32::from(*percent));
            UpdateStage::Downloading
        }
        Status::Ready { .. } => UpdateStage::Ready,
    });
    updates.set_available(available.into());
    updates.set_ready(ready.into());
    updates.set_percent(percent);
}
