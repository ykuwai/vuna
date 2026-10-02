//! The capability gate (D-110). Every editing or premium entry point asks [`Entitlements`]
//! whether a [`Feature`] is on, and nothing else decides it.
//!
//! The default is everything on: a source build has every feature. The official download build
//! (cargo feature `official-build`) starts locked and opens with an offline-verified licence key
//! (see [`license`]). Labels for the features live in the app's translation files, not here.

pub mod license;

use std::collections::BTreeSet;

pub use license::{Date, License, LicenseError, verify};

/// Something that can be switched off: the editing and other premium candidates of
/// `docs/ja/photo-design.md` 8.4. The core viewer (zoom, slideshow, sorting, rename, trash, the
/// view-only rotation and so on) is not listed here because it is never gated.
///
/// Ids are stable strings, written into licence tokens. Never change an id once released.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Crop with the frame handles and aspect presets.
    ImageCrop,
    /// Straighten by an angle with an automatic inner crop.
    ImageStraighten,
    /// Flip left to right or top to bottom as an edit.
    ImageFlip,
    /// Rotate by quarter turns and save the result.
    ImageRotateSave,
    /// Save the edited picture as a new file.
    ImageSaveCopy,
    /// Replace the original (original goes to the OS trash).
    ImageReplaceOriginal,
    /// Undo, redo and the hold-to-compare view of the original.
    ImageHistory,
    /// Brightness, contrast, saturation, temperature and auto enhance.
    ImageAdjust,
    /// Batch conversion and resizing.
    ImageBatch,
    /// Export with a chosen format and quality.
    ImageExport,
    /// Cut a video.
    VideoTrim,
    /// Join videos.
    VideoJoin,
    /// Export a video.
    VideoExport,
}

impl Feature {
    /// Every feature this build knows, in a stable order.
    pub const ALL: &'static [Feature] = &[
        Feature::ImageCrop,
        Feature::ImageStraighten,
        Feature::ImageFlip,
        Feature::ImageRotateSave,
        Feature::ImageSaveCopy,
        Feature::ImageReplaceOriginal,
        Feature::ImageHistory,
        Feature::ImageAdjust,
        Feature::ImageBatch,
        Feature::ImageExport,
        Feature::VideoTrim,
        Feature::VideoJoin,
        Feature::VideoExport,
    ];

    /// The stable id used in licence tokens and settings.
    pub fn id(self) -> &'static str {
        match self {
            Feature::ImageCrop => "image.crop",
            Feature::ImageStraighten => "image.straighten",
            Feature::ImageFlip => "image.flip",
            Feature::ImageRotateSave => "image.rotate-save",
            Feature::ImageSaveCopy => "image.save-copy",
            Feature::ImageReplaceOriginal => "image.replace-original",
            Feature::ImageHistory => "image.history",
            Feature::ImageAdjust => "image.adjust",
            Feature::ImageBatch => "image.batch",
            Feature::ImageExport => "image.export",
            Feature::VideoTrim => "video.trim",
            Feature::VideoJoin => "video.join",
            Feature::VideoExport => "video.export",
        }
    }

    /// The feature with this id, or `None` for an id this build does not know (a licence made
    /// for a newer version may list such ids; they are ignored).
    pub fn from_id(id: &str) -> Option<Feature> {
        Self::ALL.iter().copied().find(|f| f.id() == id)
    }
}

/// Which features are on in this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entitlements {
    grant: Grant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Grant {
    All,
    Only(BTreeSet<Feature>),
}

impl Entitlements {
    /// Everything on. What a source build uses.
    pub fn unlocked() -> Self {
        Self { grant: Grant::All }
    }

    /// Nothing gated is on (the official build with no valid key).
    pub fn locked() -> Self {
        Self {
            grant: Grant::Only(BTreeSet::new()),
        }
    }

    /// What a verified licence opens in a build made on `build_date`.
    ///
    /// A licence is perpetual for the versions released up to `updates_until`: if the app was
    /// built after that date the licence unlocks nothing (the person keeps using an older build
    /// or renews). A build dated exactly `updates_until` is still covered. Feature ids this build
    /// does not know are ignored, and the id `"*"` stands for every feature this build knows.
    pub fn from_license(license: &License, build_date: Date) -> Self {
        if build_date > license.updates_until {
            return Self::locked();
        }
        if license.features.iter().any(|f| f == "*") {
            return Self::unlocked();
        }
        Self {
            grant: Grant::Only(
                license
                    .features
                    .iter()
                    .filter_map(|id| Feature::from_id(id))
                    .collect(),
            ),
        }
    }

    pub fn is_enabled(&self, feature: Feature) -> bool {
        match &self.grant {
            Grant::All => true,
            Grant::Only(set) => set.contains(&feature),
        }
    }
}

impl Default for Entitlements {
    fn default() -> Self {
        Self::unlocked()
    }
}

/// The public key the official build checks licences against.
///
/// TODO(owner): replace the placeholder with the real Ed25519 public key (32 bytes) once the
/// signing key pair exists. The private key must never enter this repository.
#[cfg(feature = "official-build")]
pub const OFFICIAL_PUBLIC_KEY: [u8; 32] = [0; 32];

#[cfg(test)]
mod tests {
    use super::*;

    fn license(features: &[&str], until: &str) -> License {
        License {
            version: 1,
            product: "vuna".into(),
            tier: "pro".into(),
            features: features.iter().map(|s| s.to_string()).collect(),
            issued_to: "someone@example.com".into(),
            license_id: "L-1".into(),
            issued_at: "2026-10-01".parse().unwrap(),
            updates_until: until.parse().unwrap(),
        }
    }

    #[test]
    fn ids_round_trip_and_are_unique() {
        let mut seen = BTreeSet::new();
        for &f in Feature::ALL {
            assert_eq!(Feature::from_id(f.id()), Some(f));
            assert!(seen.insert(f.id()), "duplicate id {}", f.id());
        }
        assert_eq!(Feature::from_id("image.teleport"), None);
        assert_eq!(Feature::from_id(""), None);
    }

    #[test]
    fn default_policy_is_everything_on() {
        let e = Entitlements::default();
        assert_eq!(e, Entitlements::unlocked());
        assert!(Feature::ALL.iter().all(|&f| e.is_enabled(f)));
        let locked = Entitlements::locked();
        assert!(Feature::ALL.iter().all(|&f| !locked.is_enabled(f)));
    }

    #[test]
    fn license_opens_listed_features_only() {
        let l = license(&["image.crop", "video.trim"], "2027-10-01");
        let e = Entitlements::from_license(&l, "2026-10-02".parse().unwrap());
        assert!(e.is_enabled(Feature::ImageCrop));
        assert!(e.is_enabled(Feature::VideoTrim));
        assert!(!e.is_enabled(Feature::ImageAdjust));
    }

    #[test]
    fn updates_until_decides_by_build_date() {
        let l = license(&["*"], "2027-10-01");
        let on = |d: &str| {
            Entitlements::from_license(&l, d.parse().unwrap()).is_enabled(Feature::ImageBatch)
        };
        assert!(on("2027-09-30"));
        assert!(on("2027-10-01"));
        assert!(!on("2027-10-02"));
    }

    #[test]
    fn unknown_features_are_ignored() {
        let l = license(&["image.crop", "image.from-the-future"], "2030-01-01");
        let e = Entitlements::from_license(&l, "2026-10-02".parse().unwrap());
        assert!(e.is_enabled(Feature::ImageCrop));
        assert!(!e.is_enabled(Feature::ImageFlip));
    }
}
