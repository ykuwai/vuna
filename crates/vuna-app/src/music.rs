//! The music side (D-083): music and spoken audio from the sidebar folders. The background scan
//! that fills the library's `audio_scan` table ([`scan`]), the cache of the covers it finds in
//! the files ([`covers`]), and a tab that plays a song: what it knows of it ([`track`]), the
//! order its folder plays in ([`order`]), its now-playing view ([`nowplaying`]) and the lyrics
//! looked up online for a song without any ([`online`]). The Music
//! page lists them by song, album and artist ([`catalog`], [`page`]).
//!
//! Audio is a scope of its own: nothing here changes what the video and photo pages list.

pub mod catalog;
pub mod covers;
pub mod nowplaying;
pub mod online;
pub mod order;
pub mod page;
pub mod scan;
pub mod track;
