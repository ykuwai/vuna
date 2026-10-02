//! The one door into editing (D-110). Anything that starts an edit asks here first, so the
//! capability gate is checked in one place. Nothing calls it yet; the edit screen of phase E1
//! will.

#[cfg(feature = "edit")]
use crate::edit_host::{EditSession, edit_available};
#[cfg(feature = "edit")]
use vuna_core::features::Feature;

/// Starts an edit session for a `width` x `height` picture, or `None` when `feature` is not
/// available (switched off by the licence, or built without the `edit` feature).
#[cfg(feature = "edit")]
#[allow(dead_code)]
pub fn begin(feature: Feature, width: u32, height: u32) -> Option<EditSession> {
    edit_available(feature).then(|| EditSession::new(width, height))
}

#[cfg(all(test, feature = "edit"))]
mod tests {
    use super::*;
    use crate::edit_host::test_lock::LOCK;
    use vuna_core::features::Entitlements;

    #[test]
    fn a_session_starts_only_through_the_gate() {
        let _turn = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = crate::edit_host::entitlements();
        crate::edit_host::set_entitlements(Entitlements::locked());
        assert!(begin(Feature::ImageCrop, 400, 300).is_none());
        crate::edit_host::set_entitlements(Entitlements::unlocked());
        let session = begin(Feature::ImageCrop, 400, 300).expect("unlocked");
        assert_eq!(session.output_size(), (400, 300));
        assert!(!session.stack.is_modified());
        crate::edit_host::set_entitlements(before);
    }
}
