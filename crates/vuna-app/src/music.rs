//! The music side (D-083): music and spoken audio from the sidebar folders. For now only the
//! background scan that fills the library's `audio_scan` table ([`scan`]) and the cache of the
//! covers it finds in the files ([`covers`]); the pages come later.
//!
//! Audio is a scope of its own: nothing here changes what the video and photo pages list.

pub mod covers;
pub mod scan;
