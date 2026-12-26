//! The thread that checks and downloads, and the handle the app keeps.

use crate::{Backend, CHECK_EVERY, Policy, Status};
use std::ffi::OsString;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Listener = Box<dyn Fn(&Status) + Send + Sync>;

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    listener: Listener,
}

struct State {
    policy: Policy,
    status: Status,
    /// The user asked for the download (under [`Policy::Notify`]).
    download_asked: bool,
    /// The user asked for the check ([`Updater::check_now`]), so its result is said even when
    /// there is nothing new, and it is made under [`Policy::Off`] too.
    check_asked: bool,
    /// The version in [`Status::Ready`] was downloaded because the user asked for it, so it goes
    /// in under [`Policy::Off`] too.
    wanted: bool,
    /// Check now instead of at the next turn (policy changed, or start).
    check_now: bool,
    /// The apply was already arranged, at exit or for a restart.
    applied: bool,
    /// "Restart to update" was pressed: start again with these arguments after the update.
    restart: Option<Vec<OsString>>,
    quit: bool,
}

/// The app's handle on the updater. Dropping it stops the thread at its next wait.
pub struct Updater {
    shared: Arc<Shared>,
    backend: Arc<dyn Backend>,
}

impl Updater {
    /// Starts checking under `policy`, if Velopack installed this copy (else `None`).
    /// `on_change` runs on the updater's thread whenever the [`Status`] changes.
    pub fn start(
        policy: Policy,
        on_change: impl Fn(&Status) + Send + Sync + 'static,
    ) -> Option<Self> {
        let backend = crate::installed_backend()?;
        Some(Self::with_backend(
            backend,
            policy,
            CHECK_EVERY,
            Box::new(on_change),
        ))
    }

    pub(crate) fn with_backend(
        backend: Arc<dyn Backend>,
        policy: Policy,
        every: Duration,
        listener: Listener,
    ) -> Self {
        let status = match backend.pending() {
            Some(version) => Status::Ready { version },
            None => Status::Idle,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                policy,
                status: status.clone(),
                download_asked: false,
                check_asked: false,
                wanted: false,
                check_now: true,
                applied: false,
                restart: None,
                quit: false,
            }),
            wake: Condvar::new(),
            listener,
        });
        if status != Status::Idle {
            (shared.listener)(&status);
        }
        let (s, b) = (Arc::clone(&shared), Arc::clone(&backend));
        std::thread::Builder::new()
            .name("vuna-update".into())
            .spawn(move || run(&s, b.as_ref(), every))
            .expect("start the update thread");
        Self { shared, backend }
    }

    /// The status as of now.
    pub fn status(&self) -> Status {
        self.shared.lock().status.clone()
    }

    /// The user changed the setting. A change away from [`Policy::Off`] checks at once.
    pub fn set_policy(&self, policy: Policy) {
        let mut st = self.shared.lock();
        if st.policy != policy {
            st.policy = policy;
            st.check_now = true;
            self.shared.wake.notify_all();
        }
    }

    /// "Check for updates": looks now, whatever the policy, and says how it went
    /// ([`Status::Checking`], then what was found, [`Status::UpToDate`] or
    /// [`Status::CheckFailed`]). Under [`Policy::Off`] a version found waits to be asked for.
    pub fn check_now(&self) {
        self.shared.lock().check_asked = true;
        self.shared.wake.notify_all();
    }

    /// Downloads the version that [`Status::Available`] named.
    pub fn download_now(&self) {
        let mut st = self.shared.lock();
        st.download_asked = true;
        st.wanted = true;
        self.shared.wake.notify_all();
    }

    /// For "Restart to update": once vuna has exited ([`Updater::on_exit`]), the new version
    /// goes in and starts again with `args` (the files to open again). Nothing is arranged yet,
    /// so a quit that the user calls off changes nothing ([`Updater::cancel_restart`]).
    pub fn request_restart(&self, args: Vec<OsString>) {
        self.shared.lock().restart = Some(args);
    }

    /// The quit that "Restart to update" started was called off.
    pub fn cancel_restart(&self) {
        self.shared.lock().restart = None;
    }

    /// Call as vuna quits: a downloaded version goes in after the process has exited, and
    /// starts again if the user asked for a restart. While updates are turned off, only a version
    /// the user asked for goes in.
    pub fn on_exit(&self) {
        let restart = {
            let mut st = self.shared.lock();
            let restart = st.restart.take();
            if restart.is_none() && st.policy == Policy::Off && !st.wanted {
                return;
            }
            restart
        };
        if let Err(e) = self.apply(restart) {
            tracing::warn!("update: could not arrange the update for after exit: {e}");
        }
    }

    fn apply(&self, restart: Option<Vec<OsString>>) -> Result<(), String> {
        let mut st = self.shared.lock();
        if st.applied || !matches!(st.status, Status::Ready { .. }) {
            return Ok(());
        }
        self.backend.apply_after_exit(restart)?;
        st.applied = true;
        Ok(())
    }
}

impl Drop for Updater {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.wake.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets the status and tells the listener (outside the lock) when it changed.
    fn set(&self, status: Status) {
        let changed = {
            let mut st = self.lock();
            let changed = st.status != status;
            st.status = status.clone();
            changed
        };
        if changed {
            (self.listener)(&status);
        }
    }
}

fn run(shared: &Shared, backend: &dyn Backend, every: Duration) {
    let mut next_check = Instant::now();
    loop {
        let (policy, status, check, asked_check, download) = {
            let mut st = shared.lock();
            loop {
                if st.quit {
                    return;
                }
                let on = st.policy != Policy::Off;
                let due = on && (st.check_now || Instant::now() >= next_check);
                let asked = st.download_asked && matches!(st.status, Status::Available { .. });
                let ready = matches!(st.status, Status::Ready { .. });
                if !ready && (due || asked || st.check_asked) {
                    let asked_check = std::mem::take(&mut st.check_asked);
                    st.check_now = false;
                    st.download_asked = false;
                    let check = due || asked_check;
                    break (st.policy, st.status.clone(), check, asked_check, asked);
                }
                let wait = next_check.saturating_duration_since(Instant::now());
                st.check_now = false;
                st.check_asked = false;
                st = if ready || !on {
                    shared.wake.wait(st).unwrap_or_else(|e| e.into_inner())
                } else {
                    shared
                        .wake
                        .wait_timeout(st, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                };
            }
        };
        let mut found = match status {
            Status::Available { version } if !check => Some(version),
            _ => None,
        };
        if asked_check {
            shared.set(Status::Checking);
        }
        if check {
            next_check = Instant::now() + every;
            match backend.check() {
                Ok(v) => found = v,
                Err(e) => {
                    tracing::info!("update: the check failed: {e}");
                    if asked_check {
                        shared.set(Status::CheckFailed);
                    }
                    continue;
                }
            }
        }
        let Some(version) = found else {
            shared.set(if asked_check {
                Status::UpToDate
            } else {
                Status::Idle
            });
            continue;
        };
        if policy != Policy::Auto && !download {
            shared.set(Status::Available { version });
            continue;
        }
        shared.set(Status::Downloading {
            version: version.clone(),
            percent: 0,
        });
        let progress = |percent: u8| {
            shared.set(Status::Downloading {
                version: version.clone(),
                percent: percent.min(100),
            });
        };
        match backend.download(&progress) {
            Ok(()) => shared.set(Status::Ready { version }),
            Err(e) => {
                tracing::info!("update: the download of {version} failed: {e}");
                shared.set(match policy {
                    Policy::Notify | Policy::Off => Status::Available { version },
                    Policy::Auto if asked_check => Status::CheckFailed,
                    Policy::Auto => Status::Idle,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[derive(Default)]
    struct Fake {
        pending: Option<String>,
        newer: Mutex<Option<String>>,
        checks: Mutex<u32>,
        fail_download: bool,
        fail_check: bool,
        applied: Mutex<Vec<Option<Vec<OsString>>>>,
    }

    impl Backend for Fake {
        fn pending(&self) -> Option<String> {
            self.pending.clone()
        }
        fn check(&self) -> Result<Option<String>, String> {
            *self.checks.lock().unwrap() += 1;
            if self.fail_check {
                return Err("offline".into());
            }
            Ok(self.newer.lock().unwrap().clone())
        }
        fn download(&self, progress: &dyn Fn(u8)) -> Result<(), String> {
            progress(50);
            if self.fail_download {
                Err("offline".into())
            } else {
                Ok(())
            }
        }
        fn apply_after_exit(&self, restart: Option<Vec<OsString>>) -> Result<(), String> {
            self.applied.lock().unwrap().push(restart);
            Ok(())
        }
    }

    fn start(fake: Fake, policy: Policy) -> (Updater, Arc<Fake>, mpsc::Receiver<Status>) {
        let fake = Arc::new(fake);
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let u = Updater::with_backend(
            Arc::clone(&fake) as Arc<dyn Backend>,
            policy,
            Duration::from_secs(3600),
            Box::new(move |s| {
                let _ = tx.lock().unwrap().send(s.clone());
            }),
        );
        (u, fake, rx)
    }

    fn newer(v: &str) -> Fake {
        Fake {
            newer: Mutex::new(Some(v.into())),
            ..Fake::default()
        }
    }

    fn until(rx: &mpsc::Receiver<Status>, want: &Status) -> Vec<Status> {
        let mut seen = Vec::new();
        loop {
            let s = rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("no {want:?} after {seen:?}"));
            seen.push(s.clone());
            if &s == want {
                return seen;
            }
        }
    }

    fn ready(v: &str) -> Status {
        Status::Ready { version: v.into() }
    }

    #[test]
    fn auto_downloads_what_it_finds_and_applies_it_on_exit() {
        let (u, fake, rx) = start(newer("0.2.0"), Policy::Auto);
        let seen = until(&rx, &ready("0.2.0"));
        assert_eq!(
            seen[0],
            Status::Downloading {
                version: "0.2.0".into(),
                percent: 0
            }
        );
        assert!(seen.contains(&Status::Downloading {
            version: "0.2.0".into(),
            percent: 50
        }));
        u.on_exit();
        u.on_exit();
        assert_eq!(
            *fake.applied.lock().unwrap(),
            vec![None],
            "applied once, without a restart"
        );
    }

    #[test]
    fn restart_to_update_passes_the_files_to_open_again() {
        let (u, fake, rx) = start(newer("0.2.0"), Policy::Auto);
        until(&rx, &ready("0.2.0"));
        u.request_restart(vec!["b.mp4".into()]);
        u.cancel_restart();
        u.request_restart(vec!["a.mp4".into()]);
        u.set_policy(Policy::Off);
        u.on_exit();
        u.on_exit();
        assert_eq!(
            *fake.applied.lock().unwrap(),
            vec![Some(vec![OsString::from("a.mp4")])]
        );
    }

    #[test]
    fn notify_waits_for_the_user_before_downloading() {
        let (u, _fake, rx) = start(newer("0.2.0"), Policy::Notify);
        until(
            &rx,
            &Status::Available {
                version: "0.2.0".into(),
            },
        );
        assert_eq!(
            u.status(),
            Status::Available {
                version: "0.2.0".into()
            }
        );
        u.download_now();
        until(&rx, &ready("0.2.0"));
    }

    #[test]
    fn off_never_checks_and_a_switch_back_checks_at_once() {
        let (u, fake, rx) = start(newer("0.2.0"), Policy::Off);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*fake.checks.lock().unwrap(), 0);
        u.set_policy(Policy::Auto);
        until(&rx, &ready("0.2.0"));
        assert_eq!(*fake.checks.lock().unwrap(), 1);
    }

    #[test]
    fn nothing_is_applied_on_exit_when_off_or_not_downloaded() {
        let (u, fake, rx) = start(
            Fake {
                pending: Some("0.2.0".into()),
                ..Fake::default()
            },
            Policy::Auto,
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ready("0.2.0")
        );
        u.set_policy(Policy::Off);
        u.on_exit();
        assert!(fake.applied.lock().unwrap().is_empty());

        let (u, fake, _rx) = start(Fake::default(), Policy::Auto);
        std::thread::sleep(Duration::from_millis(100));
        u.on_exit();
        assert_eq!(*fake.checks.lock().unwrap(), 1);
        assert!(fake.applied.lock().unwrap().is_empty());
    }

    #[test]
    fn a_check_that_was_asked_for_says_how_it_went() {
        let (u, _fake, rx) = start(Fake::default(), Policy::Off);
        u.check_now();
        assert_eq!(
            until(&rx, &Status::UpToDate),
            [Status::Checking, Status::UpToDate]
        );

        let offline = Fake {
            fail_check: true,
            ..Fake::default()
        };
        let (u, _fake, rx) = start(offline, Policy::Off);
        u.check_now();
        until(&rx, &Status::CheckFailed);
    }

    #[test]
    fn off_offers_what_an_asked_check_finds_and_puts_it_in_when_wanted() {
        let (u, fake, rx) = start(newer("0.2.0"), Policy::Off);
        u.check_now();
        let version = "0.2.0".into();
        until(&rx, &Status::Available { version });
        u.on_exit();
        assert!(fake.applied.lock().unwrap().is_empty());
        u.download_now();
        until(&rx, &ready("0.2.0"));
        u.on_exit();
        assert_eq!(*fake.applied.lock().unwrap(), vec![None]);
    }

    #[test]
    fn a_failed_download_goes_back_to_idle() {
        let (u, _fake, rx) = start(
            Fake {
                fail_download: true,
                ..newer("0.2.0")
            },
            Policy::Auto,
        );
        until(&rx, &Status::Idle);
        assert_eq!(u.status(), Status::Idle);
    }
}
