//! The music side (D-083): music and spoken audio from the sidebar folders. The background scan
//! that fills the library's `audio_scan` table ([`scan`]), and keeps it in step with what the
//! file watcher sees change in them while vuna runs ([`live`]), the cache of the covers it finds in
//! the files ([`covers`]), and the app-wide music player ([`player`]): what it knows of a song
//! ([`track`]), the order a folder plays in ([`order`]), what it plays next ([`queue`]), its bar
//! ([`bar`]), its now-playing view ([`nowplaying`]) and the lyrics looked up online for a song
//! without any ([`online`]). The Music page lists them by song, album and artist ([`catalog`],
//! [`page`]).
//!
//! Audio is a scope of its own: nothing here changes what the video and photo pages list. A folder
//! page lists its audio files beside them, as cards of their own ([`cards`]).

pub mod bar;
pub mod cards;
pub mod catalog;
pub mod covers;
pub mod hunt;
pub mod listen;
pub mod live;
pub mod nowplaying;
pub mod online;
pub mod order;
pub mod page;
pub mod player;
pub mod queue;
pub mod rowcovers;
pub mod scan;
pub mod track;
