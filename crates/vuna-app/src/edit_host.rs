//! The seam between the viewer and the editing code (D-110). Everything the app knows about
//! `vuna-edit` and about which features are switched on goes through here; the viewer never
//! imports `vuna-edit`.
//!
//! The process has one [`Entitlements`]. A source build starts with everything on. The official
//! download build (cargo feature `official-build`) starts locked and opens through
//! [`apply_license`] once there is a licence screen. Without the cargo feature `edit` nothing
//! here is available, whatever the entitlements say.

use crate::AppWindow;
use slint::ComponentHandle;
use std::sync::{OnceLock, RwLock};
use vuna_core::features::{Entitlements, Feature};

#[cfg(feature = "edit")]
pub use vuna_edit::EditSession;

fn state() -> &'static RwLock<Entitlements> {
    static STATE: OnceLock<RwLock<Entitlements>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(initial_entitlements()))
}

#[cfg(not(feature = "official-build"))]
fn initial_entitlements() -> Entitlements {
    Entitlements::unlocked()
}

// TODO(owner): load the saved licence key at startup once the licence screen exists.
#[cfg(feature = "official-build")]
fn initial_entitlements() -> Entitlements {
    Entitlements::locked()
}

/// Whether `feature` can be used now: the editing code is built in and the entitlements allow
/// it.
pub fn edit_available(feature: Feature) -> bool {
    cfg!(feature = "edit")
        && state()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_enabled(feature)
}

#[cfg(all(test, feature = "edit"))]
pub(crate) fn entitlements() -> Entitlements {
    state().read().unwrap().clone()
}

/// Whether any editing feature can be used. What the Slint `Features.edit-available` shows.
pub fn any_edit_available() -> bool {
    Feature::ALL.iter().any(|&f| edit_available(f))
}

/// Replaces the process wide entitlements (a licence was entered or removed). Windows already
/// open keep the old value until [`sync_features`] runs for them.
#[allow(dead_code)]
pub fn set_entitlements(entitlements: Entitlements) {
    *state()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = entitlements;
}

/// Hands the current state to a window's `Features` global. Called when a window is built, and
/// again for every open window when [`set_entitlements`] changes something.
pub fn sync_features(ui: &AppWindow) {
    ui.global::<crate::Features>()
        .set_edit_available(any_edit_available());
}

/// Checks a licence key against the official public key and, if it is valid for this build's
/// date, opens what it lists. The build date comes from `VUNA_BUILD_DATE` (`YYYY-MM-DD`) set by
/// the release script; without it the licence cannot be matched to a build and nothing opens.
#[cfg(feature = "official-build")]
#[allow(dead_code)]
pub fn apply_license(token: &[u8]) -> Result<(), vuna_core::features::LicenseError> {
    use vuna_core::features::{Date, OFFICIAL_PUBLIC_KEY, verify};
    let license = verify(token, &OFFICIAL_PUBLIC_KEY)?;
    let entitlements = match option_env!("VUNA_BUILD_DATE").map(str::parse::<Date>) {
        Some(Ok(date)) => Entitlements::from_license(&license, date),
        _ => Entitlements::locked(),
    };
    set_entitlements(entitlements);
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_lock {
    /// The entitlements are process wide, so the tests that read or change them take turns.
    pub static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}

#[cfg(test)]
mod tests {
    use super::test_lock::LOCK;
    use super::*;

    #[test]
    fn a_source_build_has_everything() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The default policy: the one place that must stay "all on" outside the official build.
        #[cfg(not(feature = "official-build"))]
        assert!(
            Feature::ALL
                .iter()
                .all(|&f| edit_available(f) == cfg!(feature = "edit"))
        );
    }

    #[test]
    fn the_slint_global_follows_the_gate() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        assert!(!ui.global::<crate::Features>().get_edit_available());
        sync_features(&ui);
        assert_eq!(
            ui.global::<crate::Features>().get_edit_available(),
            any_edit_available()
        );
        #[cfg(all(feature = "edit", not(feature = "official-build")))]
        assert!(ui.global::<crate::Features>().get_edit_available());
    }

    #[test]
    #[cfg(feature = "edit")]
    fn the_gate_closes_and_opens() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = entitlements();
        set_entitlements(Entitlements::locked());
        assert!(!any_edit_available());
        assert!(!edit_available(Feature::ImageCrop));
        set_entitlements(Entitlements::unlocked());
        assert!(edit_available(Feature::ImageCrop));
        set_entitlements(before);
    }
}
