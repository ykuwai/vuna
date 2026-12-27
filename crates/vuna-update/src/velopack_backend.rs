//! [`Backend`] over Velopack's `UpdateManager`, reading the GitHub releases.

use crate::{Backend, RELEASES};
use std::ffi::OsString;
use std::sync::Mutex;
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateInfo, UpdateManager};

pub(crate) struct VelopackBackend {
    manager: UpdateManager,
    /// What the last check found, for the download and the apply.
    found: Mutex<Option<UpdateInfo>>,
    /// A version downloaded in an earlier run that is still waiting.
    waiting: Option<velopack::VelopackAsset>,
}

impl VelopackBackend {
    /// `None` when this copy was not installed by Velopack (no updater next to it).
    pub(crate) fn new() -> Option<Self> {
        let source = GithubSource::new(RELEASES, None, false);
        match UpdateManager::new(source, None, None) {
            Ok(manager) => {
                let waiting = manager.get_update_pending_restart();
                Some(Self {
                    manager,
                    found: Mutex::new(None),
                    waiting,
                })
            }
            Err(e) => {
                tracing::debug!("update: not an installed copy, so no self update: {e}");
                None
            }
        }
    }
}

/// Whether vuna.app belongs to somebody else: root, as the installers of 0.1.0 and 0.1.1 left it,
/// or another user of this Mac. The updater then has to ask for an administrator's password,
/// which it does only when it is not silent. After that the app is this user's.
#[cfg(target_os = "macos")]
fn needs_password() -> bool {
    use std::os::unix::fs::MetadataExt;
    let owner = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| m.uid());
    let exe = std::env::current_exe().ok();
    // vuna.app/Contents/MacOS/vuna
    let app = exe.as_deref().and_then(|e| e.ancestors().nth(3));
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match (app.and_then(owner), home.as_deref().and_then(owner)) {
        (Some(app), Some(user)) => app != user,
        _ => false,
    }
}

#[cfg(not(target_os = "macos"))]
fn needs_password() -> bool {
    false
}

impl Backend for VelopackBackend {
    fn pending(&self) -> Option<String> {
        self.waiting.as_ref().map(|a| a.Version.clone())
    }

    fn check(&self) -> Result<Option<String>, String> {
        let check = self
            .manager
            .check_for_updates()
            .map_err(|e| e.to_string())?;
        let mut found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        *found = match check {
            UpdateCheck::UpdateAvailable(info) => Some(*info),
            UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty => None,
        };
        Ok(found.as_ref().map(|i| i.TargetFullRelease.Version.clone()))
    }

    fn download(&self, progress: &dyn Fn(u8)) -> Result<(), String> {
        let info = self
            .found
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or("nothing to download")?;
        let (tx, rx) = std::sync::mpsc::channel::<i16>();
        std::thread::scope(|s| {
            let job = s.spawn(move || self.manager.download_updates(&info, Some(tx)));
            for p in rx {
                progress(p.clamp(0, 100) as u8);
            }
            job.join()
                .map_err(|_| "the download panicked".to_owned())?
                .map_err(|e| e.to_string())
        })
    }

    fn apply_after_exit(&self, restart: Option<Vec<OsString>>) -> Result<(), String> {
        let found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        let asset = match (found.as_ref(), self.waiting.as_ref()) {
            (Some(info), _) => info.TargetFullRelease.clone(),
            (None, Some(waiting)) => waiting.clone(),
            (None, None) => return Err("nothing was downloaded".into()),
        };
        let restart_now = restart.is_some();
        let silent = !(restart_now && needs_password());
        self.manager
            .wait_exit_then_apply_updates(&asset, silent, restart_now, restart.unwrap_or_default())
            .map_err(|e| e.to_string())
    }
}
