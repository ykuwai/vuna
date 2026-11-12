//! Schema migrations, tracked by `PRAGMA user_version`.
//!
//! `MIGRATIONS[n]` upgrades a database from version `n` to `n + 1`. Append new migrations; never
//! edit one that has shipped.

use crate::DbExt;
use rusqlite::{Connection, TransactionBehavior};

/// Conventions: media ids are `MediaId` strings, timestamps are unix seconds, paths are UTF-8
/// (converted lossily from the OS path).
pub(crate) const V1: &str = "
CREATE TABLE media (
    id         TEXT PRIMARY KEY NOT NULL,
    title      TEXT NOT NULL DEFAULT '',
    duration   REAL,
    width      INTEGER,
    height     INTEGER,
    codec      TEXT,
    first_seen INTEGER NOT NULL
);

-- One media can live at several paths (duplicates). `seq` grows with every open and orders
-- recency exactly, even for opens within the same second.
CREATE TABLE media_path (
    media     TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    path      TEXT NOT NULL,
    last_seen INTEGER NOT NULL,
    seq       INTEGER NOT NULL,
    UNIQUE (media, path)
);
CREATE INDEX media_path_seq ON media_path(seq);
CREATE INDEX media_path_media_seq ON media_path(media, seq);
CREATE INDEX media_path_path ON media_path(path);

CREATE TABLE playback (
    media      TEXT PRIMARY KEY NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    position   REAL NOT NULL,
    duration   REAL,
    updated_at INTEGER NOT NULL,
    play_count INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE favorite (
    media      TEXT PRIMARY KEY NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL
);

CREATE TABLE bookmark (
    id         INTEGER PRIMARY KEY,
    media      TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    time       REAL NOT NULL,
    title      TEXT,
    note       TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX bookmark_media_time ON bookmark(media, time);

-- Folders the user saved (`Library::save_folder`). `color` and `icon` are reserved and unused.
CREATE TABLE channel (
    id    INTEGER PRIMARY KEY,
    path  TEXT NOT NULL UNIQUE,
    name  TEXT NOT NULL,
    color TEXT,
    icon  TEXT,
    sort  INTEGER NOT NULL DEFAULT 0
);
";

/// Bookmark kinds (user / automatic scene cut) and the user's chosen thumbnail moment.
pub(crate) const V2: &str = "
ALTER TABLE bookmark ADD COLUMN kind TEXT NOT NULL DEFAULT 'user'
    CHECK (kind IN ('user', 'scene'));
ALTER TABLE media ADD COLUMN thumb_time REAL;
";

/// Folders hidden from the recent-folders list, and the add time of saved folders (`channel`).
/// Folder paths are normalized: no trailing separator except on a root (`/`, `C:\`).
pub(crate) const V3: &str = "
CREATE TABLE hidden_folder (
    path      TEXT PRIMARY KEY NOT NULL,
    hidden_at INTEGER NOT NULL
);
ALTER TABLE channel ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
";

/// Playlists: an ordered list of media (by fingerprint, so renames keep membership). A media is in
/// a playlist at most once. `position` only orders; it need not be contiguous.
pub(crate) const V4: &str = "
CREATE TABLE playlist (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE playlist_item (
    id       INTEGER PRIMARY KEY,
    playlist INTEGER NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
    media    TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    position REAL NOT NULL,
    added_at INTEGER NOT NULL,
    UNIQUE (playlist, media)
);
CREATE INDEX playlist_item_order ON playlist_item(playlist, position);
CREATE INDEX playlist_item_media ON playlist_item(media);
";

/// Favorite marks on bookmarks: a scene the user starred survives re-running scene detection.
pub(crate) const V5: &str = "
ALTER TABLE bookmark ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;
";

/// The user's order of playlists (the Library page and the sidebar), ascending. Existing
/// playlists keep the order they were shown in until now: most recently changed first.
pub(crate) const V6: &str = "
ALTER TABLE playlist ADD COLUMN sort REAL NOT NULL DEFAULT 0;
UPDATE playlist SET sort = (
    SELECT COUNT(*) FROM playlist q
    WHERE q.updated_at > playlist.updated_at
       OR (q.updated_at = playlist.updated_at AND q.id > playlist.id));
";

/// Known locations are separate from the watch history. A `media_path` row with `watched = 0`
/// only says where a media lives (it was added to a playlist or the favorites without being
/// opened, or it was removed from the history while still in one); `seq` then orders when the
/// path was last seen. Every existing row came from opening the file.
pub(crate) const V7: &str = "
ALTER TABLE media_path ADD COLUMN watched INTEGER NOT NULL DEFAULT 1;
";

/// Videos the user marked "not interested" (D-034): left off Home and gathered at the bottom of
/// folder pages. Keyed by fingerprint like the favorites, so the mark follows the file.
pub(crate) const V8: &str = "
CREATE TABLE not_interested (
    media      TEXT PRIMARY KEY NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL
);
";

/// When scene detection ("create chapters from scene changes") last ran to the end on a media
/// (D-039): it is offered once per video. Videos that already have scene bookmarks count as
/// scanned.
pub(crate) const V9: &str = "
ALTER TABLE media ADD COLUMN scenes_scanned_at INTEGER;
UPDATE media SET scenes_scanned_at = CAST(strftime('%s', 'now') AS INTEGER)
    WHERE id IN (SELECT media FROM bookmark WHERE kind = 'scene');
";

/// Playback speed remembered per folder (D-044): the next video opened from the folder starts at
/// it. Folder paths are normalized like `hidden_folder`'s. A folder at normal speed has no row.
pub(crate) const V10: &str = "
CREATE TABLE folder_speed (
    path       TEXT PRIMARY KEY NOT NULL,
    speed      REAL NOT NULL,
    updated_at INTEGER NOT NULL
);
";

/// The order the user gave the "same folder" list of the player's side panel (D-060), one row
/// per file, `position` counting from 0. Folder paths are normalized like `hidden_folder`'s. A
/// folder in its automatic order has no rows.
pub(crate) const V11: &str = "
CREATE TABLE folder_order (
    folder   TEXT NOT NULL,
    path     TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (folder, path)
);
CREATE INDEX folder_order_path ON folder_order(path);
";

/// What the duplicate finder learned about a file on disk (D-069), keyed by path and valid only
/// while `size` and `mtime_ns` still match the file, so an unchanged file is never read again.
/// `quick` is the v1 fingerprint (`MediaId`), `full` the hash of the whole content with the
/// algorithm named in `full_algo` (`blake3`). Near-duplicate signatures (D5, D6) are not kept
/// here: they will get a table of their own keyed by media id, so this one stays exact-match.
/// `width`, `height`, `codec` and `duration` come from a probe of the file (`probed` = 1 once
/// tried, even if it found nothing).
pub(crate) const V12: &str = "
CREATE TABLE file_scan (
    path       TEXT PRIMARY KEY NOT NULL,
    size       INTEGER NOT NULL,
    mtime_ns   INTEGER NOT NULL,
    quick      TEXT,
    full       TEXT,
    full_algo  TEXT,
    width      INTEGER,
    height     INTEGER,
    codec      TEXT,
    duration   REAL,
    probed     INTEGER NOT NULL DEFAULT 0,
    scanned_at INTEGER NOT NULL
);
";

/// Which version of the scene detection's chapter rules made the scene bookmarks of a media
/// (D-093). 0 is every scan before the versions existed (D-039, a chapter for every camera cut):
/// such videos are scanned again when opened.
pub(crate) const V13: &str = "
ALTER TABLE media ADD COLUMN scenes_algo INTEGER NOT NULL DEFAULT 0;
";

/// Photos (D-109). `media.kind` is 0 for a video (every existing row) and 1 for a photo (see
/// `StoredKind`). `media.provisional` is 1 for a photo that was viewed but not fingerprinted yet:
/// its id is derived from path, size and modification time and is replaced by the real `v1`
/// fingerprint once a worker has read the file (`Library::resolve_fingerprint`).
///
/// `image_scan` is what a scan of a photo learned, keyed by the stored path like `media_path`
/// (lossy UTF-8, no normalisation) and valid only while `size` and `mtime_ns` match the file.
/// `folder` is the normalised parent folder, `sort_key` is `taken_unix`, or the modification time
/// in seconds when the photo has no date, so a folder lists by one indexed column. `width` and
/// `height` are after the orientation is applied. `taken_unix` is UTC seconds (a date without an
/// offset counts as UTC). `exif_json` holds the facts only the info panel shows. GPS coordinates
/// are never stored, only `has_gps`: the panel reads them from the file.
pub(crate) const V14: &str = "
ALTER TABLE media ADD COLUMN kind INTEGER NOT NULL DEFAULT 0;
ALTER TABLE media ADD COLUMN provisional INTEGER NOT NULL DEFAULT 0;
CREATE INDEX media_provisional ON media(id) WHERE provisional = 1;

CREATE TABLE image_scan (
    path               TEXT PRIMARY KEY NOT NULL,
    folder             TEXT NOT NULL,
    size               INTEGER NOT NULL,
    mtime_ns           INTEGER NOT NULL,
    format             TEXT,
    width              INTEGER NOT NULL,
    height             INTEGER NOT NULL,
    orientation        INTEGER NOT NULL DEFAULT 1,
    taken_unix         INTEGER,
    taken_offset_min   INTEGER,
    sort_key           INTEGER NOT NULL,
    make               TEXT,
    model              TEXT,
    lens               TEXT,
    exif_json          TEXT,
    animated           INTEGER NOT NULL DEFAULT 0,
    frame_count        INTEGER,
    has_gps            INTEGER NOT NULL DEFAULT 0,
    content_identifier TEXT,
    scanned_at         INTEGER NOT NULL
);
CREATE INDEX image_scan_folder_sort ON image_scan(folder, sort_key);
CREATE INDEX image_scan_content_identifier ON image_scan(content_identifier)
    WHERE content_identifier IS NOT NULL;
";

/// The perceptual hash of a photo, for finding the same picture saved another way (D-132). Keyed by
/// the stored path like `file_scan` and valid only while `size` and `mtime_ns` match the file and
/// `algo` names the algorithm this build uses. `sig` is NULL when the file could not be hashed
/// (damaged, or a format that cannot be decoded), which is remembered so it is not decoded again.
pub(crate) const V15: &str = "
CREATE TABLE photo_hash (
    path       TEXT PRIMARY KEY NOT NULL,
    size       INTEGER NOT NULL,
    mtime_ns   INTEGER NOT NULL,
    algo       TEXT NOT NULL,
    sig        BLOB,
    scanned_at INTEGER NOT NULL
);
";

/// Favorite scenes are their own list, apart from the chapters (the `bookmark` table). Until now a
/// chapter could be starred (`bookmark.favorite`), which mixed the two; each starred chapter gets
/// a favorite scene at the same time with the same title and note, and stays a chapter that a new
/// scene scan does not remove (a starred scene row becomes a user row). `bookmark.favorite` is no
/// longer read or written: it is zero from here on.
pub(crate) const V16: &str = "
CREATE TABLE favorite_scene (
    id         INTEGER PRIMARY KEY,
    media      TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    time       REAL NOT NULL,
    title      TEXT,
    note       TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX favorite_scene_media_time ON favorite_scene(media, time);
INSERT INTO favorite_scene (media, time, title, note, created_at)
    SELECT media, time, title, note, created_at FROM bookmark WHERE favorite = 1 ORDER BY id;
UPDATE bookmark SET kind = 'user' WHERE favorite = 1 AND kind = 'scene';
UPDATE bookmark SET favorite = 0 WHERE favorite = 1;
";

/// Music and spoken audio (D-083). `audio_scan` is what a scan of an audio file learned from its
/// tags, keyed by the stored path like `image_scan` and valid only while `size` and `mtime_ns`
/// match the file. `media` is the file's `v1` fingerprint, so a song keeps its cover, position
/// and lyrics when it moves; it is not a foreign key, the scan creates no `media` row (a song
/// gets one when it is played, with `media.kind` 2). `folder` is the normalised parent folder.
/// `group_artist` is the album artist, else the artist, else '': albums are grouped by it and
/// `album`. `track_no`, `disc_no` and their totals are 1-based as the tags give them. `duration`
/// is in seconds. `embedded_lyrics` is the text in the tags, plain or synced LRC. `spoken` is 1
/// for podcasts and audiobooks (they resume; music starts at 0).
pub(crate) const V17: &str = "
CREATE TABLE audio_scan (
    path               TEXT PRIMARY KEY NOT NULL,
    folder             TEXT NOT NULL,
    size               INTEGER NOT NULL,
    mtime_ns           INTEGER NOT NULL,
    media              TEXT NOT NULL,
    title              TEXT,
    artist             TEXT,
    album              TEXT,
    album_artist       TEXT,
    group_artist       TEXT NOT NULL DEFAULT '',
    track_no           INTEGER,
    track_total        INTEGER,
    disc_no            INTEGER,
    disc_total         INTEGER,
    year               INTEGER,
    genre              TEXT,
    duration           REAL,
    has_embedded_cover INTEGER NOT NULL DEFAULT 0,
    embedded_lyrics    TEXT,
    spoken             INTEGER NOT NULL DEFAULT 0,
    scanned_at         INTEGER NOT NULL
);
CREATE INDEX audio_scan_folder ON audio_scan(folder);
CREATE INDEX audio_scan_media ON audio_scan(media);
CREATE INDEX audio_scan_album ON audio_scan(spoken, group_artist, album);
";

/// What listening to an audio file found (D-083): `content` is NULL until the scan looked at the
/// file, then 0 unknown, 1 music, 2 speech, or 3 when its tags settled the question and it was
/// not listened to. `spoken` is still the one answer every reader uses; the scan sets it from
/// the tags and `content` together. Rows from before stay valid and are listened to once.
pub(crate) const V18: &str = "
ALTER TABLE audio_scan ADD COLUMN content INTEGER;
CREATE INDEX audio_scan_unheard ON audio_scan(path) WHERE content IS NULL;
";

/// The play page's description panel (memo) and tags. Both are keyed by the media id (the
/// fingerprint, like the favorites), so they follow a file that is renamed or moved.
///
/// `memo` is one text per media; a blank memo has no row. `tag.name` is the name as the user
/// typed it (width-folded, without a leading `#`), `tag.norm` the key that makes names unique:
/// full-width ASCII and half-width katakana folded, Unicode lowercase (`notes::tag_key`).
/// `file_tag` puts a tag on a media; a media has a tag at most once. Play counts
/// (`playback.play_count`) and the date a file was added (`media.first_seen`) already exist.
pub(crate) const V19: &str = "
CREATE TABLE memo (
    media      TEXT PRIMARY KEY NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE tag (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    norm       TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);
CREATE TABLE file_tag (
    media    TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    tag      INTEGER NOT NULL REFERENCES tag(id) ON DELETE CASCADE,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (media, tag)
);
CREATE INDEX file_tag_tag ON file_tag(tag, added_at);
";

pub(crate) const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19,
];

/// The schema version this build writes.
pub(crate) const LATEST: i64 = MIGRATIONS.len() as i64;

pub(crate) fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// Brings the database up to [`LATEST`]. Each step runs in its own immediate transaction, so two
/// processes opening a fresh database at once cannot both apply it.
pub(crate) fn migrate(conn: &mut Connection) -> crate::Result<()> {
    loop {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .db()?;
        let current = version(&tx).db()?;
        if !(0..=LATEST).contains(&current) {
            return Err(crate::Error::Db(format!(
                "database schema version {current} is not supported by this vuna (up to {LATEST})"
            )));
        }
        if current == LATEST {
            return Ok(());
        }
        tx.execute_batch(MIGRATIONS[current as usize]).db()?;
        tx.pragma_update(None, "user_version", current + 1).db()?;
        tx.commit().db()?;
        tracing::info!(version = current + 1, "migrated library database");
    }
}
