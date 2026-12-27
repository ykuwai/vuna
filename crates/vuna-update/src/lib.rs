//! vuna's self update, for the copies people download from GitHub.
//!
//! The work is Velopack's: it reads the releases of `ykuwai/vuna`, downloads only what changed,
//! and swaps the app in while it is closed. This crate decides when: it checks at start and then
//! every few hours on a thread of its own, downloads without asking (under [`Policy::Auto`]),
//! and reports a [`Status`] that the app turns into a small "Restart to update" button. A copy
//! that Velopack did not install (a store's, a distribution's, `cargo run`) has nothing to update
//! and [`Updater::start`] returns `None`.
//!
//! Nothing about the user is sent: a check reads the list of releases and nothing else.

mod worker;

#[cfg(feature = "velopack")]
mod velopack_backend;

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

pub use worker::Updater;

/// Where the releases are.
pub const RELEASES: &str = "https://github.com/ykuwai/vuna";

/// How often a running vuna looks again.
pub const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);

/// What the user chose in the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// Check, download in the background, and swap in when vuna closes (the default).
    #[default]
    Auto,
    /// Check and say that a new version is out; download only when asked.
    Notify,
    /// Never look.
    Off,
}

impl Policy {
    /// The word kept in the settings file.
    pub fn as_str(self) -> &'static str {
        match self {
            Policy::Auto => "auto",
            Policy::Notify => "notify",
            Policy::Off => "off",
        }
    }

    /// The policy a settings word stands for; anything unknown is the default.
    pub fn parse(word: &str) -> Policy {
        match word {
            "notify" => Policy::Notify,
            "off" => Policy::Off,
            _ => Policy::Auto,
        }
    }
}

/// Where the updater is, for the interface to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing to show: not checked yet, up to date, or the last check failed.
    Idle,
    /// Looking, because the user asked ([`Updater::check_now`]).
    Checking,
    /// The check the user asked for found nothing newer.
    UpToDate,
    /// The check the user asked for, or the download after it, failed (offline, most often).
    CheckFailed,
    /// A newer version is out and waits for the user to ask for it (not under [`Policy::Auto`]).
    Available { version: String },
    /// Downloading the newer version, `percent` from 0 to 100.
    Downloading { version: String, percent: u8 },
    /// Downloaded: it goes in when vuna closes, and starts again after
    /// [`Updater::request_restart`].
    Ready { version: String },
}

/// The part that talks to Velopack, apart so that the timing can be tested without it.
pub(crate) trait Backend: Send + Sync + 'static {
    /// A version that was downloaded before and waits to go in, if any.
    fn pending(&self) -> Option<String>;
    /// The newer version on the server, if there is one.
    fn check(&self) -> Result<Option<String>, String>;
    /// Downloads what [`Backend::check`] found last, reporting progress in percent.
    fn download(&self, progress: &dyn Fn(u8)) -> Result<(), String>;
    /// Arranges for the downloaded version to go in once this process has exited, then to start
    /// it again with `restart` (or not, with `None`).
    fn apply_after_exit(&self, restart: Option<Vec<OsString>>) -> Result<(), String>;
}

/// Velopack's hooks for install, update and uninstall. Call first thing in `main`: when the
/// installer or the updater starts vuna for one of them, this does it and exits.
///
/// A downloaded version is not put in at start: that is the worker's to decide, under the
/// user's setting. Velopack reads the arguments as UTF-8 and panics on others; its own are
/// plain words, so a launch with a path that is not UTF-8 (Unix) is no hook and skips this.
///
/// Returns whether the installer has just put vuna in and started it (the Setup.exe of Windows
/// does; an update does not count).
pub fn run_install_hooks() -> bool {
    #[allow(unused_mut)]
    let mut just_installed = false;
    #[cfg(feature = "velopack")]
    if std::env::args_os().all(|a| a.to_str().is_some()) {
        velopack::VelopackApp::build()
            .set_auto_apply_on_startup(false)
            .on_first_run(|_| just_installed = true)
            .run();
    }
    just_installed
}

/// The backend of this copy of vuna, or `None` when Velopack did not install it.
pub(crate) fn installed_backend() -> Option<Arc<dyn Backend>> {
    #[cfg(feature = "velopack")]
    {
        velopack_backend::VelopackBackend::new().map(|b| Arc::new(b) as Arc<dyn Backend>)
    }
    #[cfg(not(feature = "velopack"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_round_trips_through_its_settings_word() {
        for p in [Policy::Auto, Policy::Notify, Policy::Off] {
            assert_eq!(Policy::parse(p.as_str()), p);
        }
        assert_eq!(Policy::parse(""), Policy::Auto);
        assert_eq!(Policy::parse("sometimes"), Policy::Auto);
    }
}
