//! The kind of a stored media (`media.kind`) and sets of kinds for the queries that filter by it.
//!
//! The ids are part of the file format: never renumber them. They follow the order of the app's
//! `MediaKind` variants (Video, Image, Audio, D-083). The library does not
//! depend on the app, so the app converts between its own type and this one.

/// What a `media` row is. Rows written before schema v14 are all videos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoredKind {
    Video,
    Image,
    /// Music or spoken audio. No query lists it unless its set says so: [`StoredKinds::ALL`]
    /// is the visual kinds only.
    Audio,
}

impl StoredKind {
    /// The value of `media.kind`.
    pub const fn id(self) -> i64 {
        match self {
            StoredKind::Video => 0,
            StoredKind::Image => 1,
            StoredKind::Audio => 2,
        }
    }

    /// `None` for an id this build does not know (a kind a newer vuna wrote).
    pub const fn from_id(id: i64) -> Option<StoredKind> {
        match id {
            0 => Some(StoredKind::Video),
            1 => Some(StoredKind::Image),
            2 => Some(StoredKind::Audio),
            _ => None,
        }
    }

    const fn bit(self) -> u8 {
        1 << self.id()
    }
}

/// A set of [`StoredKind`]s, the argument of every `*_kinds` query. The plain queries
/// (`history`, `search`, `favorites`, ...) use [`StoredKinds::VIDEO`] and keep their old results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StoredKinds(u8);

impl StoredKinds {
    pub const NONE: StoredKinds = StoredKinds(0);
    pub const VIDEO: StoredKinds = StoredKinds(StoredKind::Video.bit());
    pub const IMAGE: StoredKinds = StoredKinds(StoredKind::Image.bit());
    pub const AUDIO: StoredKinds = StoredKinds(StoredKind::Audio.bit());
    /// Every visual kind: videos and photos, what the history, the favorites and the playlists
    /// of the video and photo pages list. Audio is a scope of its own (D-083) and is not in it.
    pub const ALL: StoredKinds = StoredKinds(Self::VIDEO.0 | Self::IMAGE.0);

    pub const fn contains(self, kind: StoredKind) -> bool {
        self.0 & kind.bit() != 0
    }

    pub const fn with(self, kind: StoredKind) -> StoredKinds {
        StoredKinds(self.0 | kind.bit())
    }

    pub(crate) const fn mask(self) -> u8 {
        self.0
    }
}

impl From<StoredKind> for StoredKinds {
    fn from(kind: StoredKind) -> Self {
        StoredKinds(kind.bit())
    }
}
