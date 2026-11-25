//! Shared types for vuna: the commands every input source sends to the player,
//! the player state everyone reads, and content-based media identity.

pub mod appearance;
pub mod command;
pub mod features;
pub mod i18n;
pub mod kinds;
pub mod media;
pub mod memo;
pub mod names;
pub mod previous;
pub mod records;
pub mod sandbox;
pub mod seek;
pub mod seek_end;
pub mod state;
pub mod sync;
pub mod watched;

pub use appearance::{Accent, Theme};
pub use command::{PlayerCommand, TrackSelection};
pub use media::MediaId;
pub use previous::{PREVIOUS_AGAIN_WINDOW, PREVIOUS_RESTART_AFTER, PreviousMemo, PreviousPress};
pub use records::{
    AudioRole, Bookmark, BookmarkKind, FavoriteScene, PlaybackRecord, ResumeCue, ResumeMode,
    ResumePlan, SpokenProgress, audio_plan, resume_position, spoken_progress,
};
pub use seek::{Clock, SeekTarget};
pub use state::{
    AppStatus, AudioStatus, BrowseKind, BrowseTabStatus, Chapter, ListKind, ListStatus, MediaInfo,
    PhotoStatus, PlayItemKind, PlayItemStatus, PlayerState, SlideshowStatus, TabHost, TabId,
    TabStatus, Track, TrackKind, WindowId, WindowStatus,
};

/// The environment variable that makes the tests that need ffmpeg or mpv fail where those are
/// missing, instead of passing without running (`VUNA_REQUIRE_TOOLS=1`; see
/// `docs/research/video-edit-2026-10.md`).
pub const REQUIRE_TOOLS: &str = "VUNA_REQUIRE_TOOLS";

/// A test that needs a tool (ffmpeg, an encoder, mpv) found it missing: it says so and the
/// caller returns, or, with [`REQUIRE_TOOLS`] set (to anything but `0`), it fails here.
pub fn tools_missing(why: &str) {
    let strict = std::env::var_os(REQUIRE_TOOLS).is_some_and(|v| v != "0" && !v.is_empty());
    assert!(
        !strict,
        "{REQUIRE_TOOLS} is set, but the test cannot run: {why}"
    );
    eprintln!("SKIPPED: {why} (set {REQUIRE_TOOLS}=1 to make this a failure)");
}
