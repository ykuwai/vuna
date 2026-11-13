//! What the user writes about a file on the play page: the memo (the description panel's text)
//! and tags. Both are keyed by the media id like the favorites, so they follow a file that is
//! renamed or moved, and a photo keeps them when its provisional id is replaced by the real
//! fingerprint (`resolve_fingerprint`).
//!
//! The writes take the file's kind and path as well as its id ([`Library::set_memo`],
//! [`Library::add_tag`]): like [`Library::remember_path_kind`], they make sure the media row
//! has the right kind and that a path is known, so a song never played or a photo seen only in
//! a folder lists under its tag. Paths remembered this way stay while the media has a tag or a
//! memo (`forget_unused_paths`).
//!
//! Tag names are unique by their key ([`tag_key`]): full-width ASCII and half-width katakana
//! are folded, a leading `#` is dropped and case is ignored, so `#Travel`, `travel` and
//! `ｔｒａｖｅｌ` are one tag. The name shown is the one first typed (width-folded). A tag that
//! loses its last file is deleted.

use crate::history::remember_in;
use crate::paths::{forget_unused_paths, path_to_db};
use crate::{
    DbExt, Error, KnownMedia, Library, Result, StoredKind, StoredKinds, found, known_media, now,
    parse_id, query_rows, sql_int,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use vuna_core::MediaId;

/// The columns [`tag_row`] reads, from `tag t`.
macro_rules! tag_select {
    () => {
        "SELECT t.id, t.name, (SELECT COUNT(*) FROM file_tag c WHERE c.tag = t.id), t.created_at
         FROM tag t"
    };
}

/// The longest tag name, in characters.
pub const TAG_NAME_MAX: usize = 64;

/// The memo of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memo {
    pub text: String,
    /// Unix seconds.
    pub updated_at: i64,
}

/// A tag, with the number of files that have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub id: i64,
    /// As shown, without `#`.
    pub name: String,
    /// Files (media) that have the tag, of every kind.
    pub count: usize,
    /// Unix seconds.
    pub created_at: i64,
}

/// A tag that shares files with another one ([`Library::related_tags`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedTag {
    pub tag: Tag,
    /// Files that have both tags.
    pub shared: usize,
}

/// How many files of each kind have a tag (the tag page's counts), counting files with a known
/// path only, as [`Library::files_with_tag`] lists them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TagKindCounts {
    pub video: usize,
    pub image: usize,
    pub audio: usize,
}

impl TagKindCounts {
    pub fn total(self) -> usize {
        self.video + self.image + self.audio
    }
}

/// A file tagged with a tag, for the tag page's grid.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedFile {
    /// The media, its most recently seen path, title, length and kind.
    pub known: KnownMedia,
    /// When the tag was put on it (unix seconds).
    pub tagged_at: i64,
}

/// A tag as the tag list page shows it ([`Library::tag_overview`]): its files of each kind
/// (with a known path, as [`Library::tag_kind_counts`] counts them) and when it was last put on
/// a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagOverview {
    pub tag: Tag,
    pub counts: TagKindCounts,
    /// Unix seconds: the latest time the tag was put on a file.
    pub last_tagged: i64,
}

/// The play page's "再生 N 回 · YYYY/MM/DD 追加" facts of a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayFacts {
    /// Times playback started (`playback.play_count`); 0 for a file never played.
    pub play_count: u32,
    /// When vuna first saw the file (unix seconds, `media.first_seen`); `None` for a media the
    /// library does not know (the caller may show the file's own date instead).
    pub added_at: Option<i64>,
}

/// The shown form of a tag name typed by the user: widths folded (full-width ASCII to ASCII,
/// half-width katakana to full-width), leading `#` / `＃` dropped, spaces trimmed and runs of
/// spaces made one. `None` when nothing is left.
pub fn tag_name(raw: &str) -> Option<String> {
    let folded = fold_width(raw);
    let trimmed = folded.trim().trim_start_matches('#').trim();
    let name = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some(name)
}

/// The key that makes tag names unique: [`tag_name`], lowercased (Unicode). `None` like
/// [`tag_name`].
pub fn tag_key(raw: &str) -> Option<String> {
    tag_name(raw).map(|n| n.to_lowercase())
}

/// The tag a search box query asks for: `#travel` (or `＃travel`) gives `travel`, in the shown
/// form of [`tag_name`]. `None` for a query that does not start with `#` or has nothing after it.
/// Look the name up with [`Library::tag_named`], then list with [`Library::files_with_tag`].
pub fn tag_query(query: &str) -> Option<String> {
    let folded = fold_width(query);
    let rest = folded.trim_start().strip_prefix('#')?;
    tag_name(rest)
}

/// `text` as [`Library::search_notes`] compares it: widths folded as in [`tag_name`] and
/// lowercased (spaces kept). A word is found in a memo when its [`tag_key`] is in this.
pub fn note_fold(text: &str) -> String {
    fold_width(text).to_lowercase()
}

impl Library {
    /// The memo of `media`, if it has one.
    pub fn memo(&self, media: &MediaId) -> Result<Option<Memo>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT text, updated_at FROM memo WHERE media = ?1",
            [media.as_str()],
            |row| {
                Ok(Memo {
                    text: row.get(0)?,
                    updated_at: row.get(1)?,
                })
            },
        )
        .optional()
        .db()
    }

    /// Saves the memo of the file `media` of `kind` at `path` (the path is remembered, see the
    /// module docs). A blank text (only spaces and newlines) clears it, like
    /// [`Library::clear_memo`]. The text is kept as given otherwise, trailing spaces included.
    pub fn set_memo(
        &self,
        kind: StoredKind,
        media: &MediaId,
        path: &Path,
        text: &str,
    ) -> Result<()> {
        if text.trim().is_empty() {
            return self.clear_memo(media);
        }
        let now = now();
        self.write(|tx| {
            remember_in(tx, media, path, Some(kind), now)?;
            tx.execute(
                "INSERT INTO memo (media, text, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (media) DO UPDATE SET
                     text = excluded.text, updated_at = excluded.updated_at",
                params![media.as_str(), text, now],
            )
            .db()?;
            Ok(())
        })
    }

    /// Deletes the memo of `media`. Idempotent.
    pub fn clear_memo(&self, media: &MediaId) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM memo WHERE media = ?1", [media.as_str()])
                .db()?;
            forget_unused_paths(tx, Some(media))
        })
    }

    /// The tags of `media`, in the order they were put on it.
    pub fn tags_of(&self, media: &MediaId) -> Result<Vec<Tag>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                tag_select!(),
                " JOIN file_tag f ON f.tag = t.id AND f.media = ?1
                  ORDER BY f.added_at, f.rowid"
            ))
            .db()?;
        query_rows(&mut stmt, [media.as_str()], tag_row)
    }

    /// Puts the tag `name` on the file `media` of `kind` at `path` (the path is remembered, see
    /// the module docs), making the tag if no tag has its key ([`tag_key`]). Idempotent: a file
    /// that has the tag keeps it as it was. Returns the tag. [`Error::InvalidInput`] for a name
    /// that is empty after [`tag_name`] or longer than [`TAG_NAME_MAX`].
    pub fn add_tag(
        &self,
        kind: StoredKind,
        media: &MediaId,
        path: &Path,
        name: &str,
    ) -> Result<Tag> {
        let (name, key) = checked_name(name)?;
        let now = now();
        self.write(|tx| {
            remember_in(tx, media, path, Some(kind), now)?;
            let id = tag_id_or_create(tx, &name, &key, now)?;
            tx.execute(
                "INSERT OR IGNORE INTO file_tag (media, tag, added_at) VALUES (?1, ?2, ?3)",
                params![media.as_str(), id, now],
            )
            .db()?;
            tag_by_id(tx, id)
        })
    }

    /// Takes the tag `tag` off `media`. Idempotent. The tag is deleted when no file has it any
    /// more, and a path remembered only for it is forgotten.
    pub fn remove_tag(&self, media: &MediaId, tag: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM file_tag WHERE media = ?1 AND tag = ?2",
                params![media.as_str(), tag],
            )
            .db()?;
            delete_if_unused(tx, tag)?;
            forget_unused_paths(tx, Some(media))
        })
    }

    /// [`Library::remove_tag`] by name (any spelling with the same [`tag_key`]). Returns whether
    /// the file had it.
    pub fn remove_tag_named(&self, media: &MediaId, name: &str) -> Result<bool> {
        let Some(key) = tag_key(name) else {
            return Ok(false);
        };
        self.write(|tx| {
            let Some(tag) = tag_id_by_key(tx, &key)? else {
                return Ok(false);
            };
            let removed = tx
                .execute(
                    "DELETE FROM file_tag WHERE media = ?1 AND tag = ?2",
                    params![media.as_str(), tag],
                )
                .db()?;
            delete_if_unused(tx, tag)?;
            forget_unused_paths(tx, Some(media))?;
            Ok(removed > 0)
        })
    }

    /// Renames the tag `tag`. When another tag already has the new key, the two are merged into
    /// that one (its files gain this tag's files, and this tag goes); the tag that remains is
    /// returned. Changing only the case or width renames in place. [`Error::NotFound`] for an
    /// unknown tag, [`Error::InvalidInput`] for a name [`Library::add_tag`] would refuse.
    pub fn rename_tag(&self, tag: i64, new_name: &str) -> Result<Tag> {
        let (name, key) = checked_name(new_name)?;
        self.write(|tx| {
            tag_by_id(tx, tag)?;
            match tag_id_by_key(tx, &key)? {
                Some(other) if other != tag => {
                    tx.execute(
                        "INSERT OR IGNORE INTO file_tag (media, tag, added_at)
                         SELECT media, ?2, added_at FROM file_tag WHERE tag = ?1",
                        params![tag, other],
                    )
                    .db()?;
                    tx.execute("DELETE FROM tag WHERE id = ?1", [tag]).db()?;
                    tag_by_id(tx, other)
                }
                _ => {
                    tx.execute(
                        "UPDATE tag SET name = ?2, norm = ?3 WHERE id = ?1",
                        params![tag, name, key],
                    )
                    .db()?;
                    tag_by_id(tx, tag)
                }
            }
        })
    }

    /// Deletes the tag `tag` from every file. [`Error::NotFound`] for an unknown tag. Paths
    /// remembered only for it are forgotten.
    pub fn delete_tag(&self, tag: i64) -> Result<()> {
        self.write(|tx| {
            let media: Vec<String> = {
                let mut stmt = tx
                    .prepare("SELECT media FROM file_tag WHERE tag = ?1")
                    .db()?;
                query_rows(&mut stmt, [tag], |row| row.get(0))?
            };
            found(tx.execute("DELETE FROM tag WHERE id = ?1", [tag]).db()?)?;
            for m in media {
                forget_unused_paths(tx, Some(&parse_id(m)?))?;
            }
            Ok(())
        })
    }

    /// Every tag that a file has, most used first, then by name.
    pub fn tags(&self) -> Result<Vec<Tag>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                tag_select!(),
                " WHERE EXISTS (SELECT 1 FROM file_tag f WHERE f.tag = t.id)
                  ORDER BY 3 DESC, t.norm"
            ))
            .db()?;
        query_rows(&mut stmt, [], tag_row)
    }

    /// The tag whose key is that of `name` (`#Travel` finds `travel`), if there is one.
    pub fn tag_named(&self, name: &str) -> Result<Option<Tag>> {
        let Some(key) = tag_key(name) else {
            return Ok(None);
        };
        let conn = self.lock();
        let Some(id) = tag_id_by_key(&conn, &key)? else {
            return Ok(None);
        };
        tag_by_id(&conn, id).map(Some)
    }

    /// The tag with id `tag`. [`Error::NotFound`] if there is none.
    pub fn tag(&self, tag: i64) -> Result<Tag> {
        tag_by_id(&self.lock(), tag)
    }

    /// Tags for the "+ タグ" popover as the user types: those whose key starts with the typed
    /// text's key first, then those that contain it, each group most used first; at most
    /// `limit`. A blank text gives the most used tags.
    pub fn tag_suggestions(&self, typed: &str, limit: usize) -> Result<Vec<Tag>> {
        let key = tag_key(typed).unwrap_or_default();
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                tag_select!(),
                " WHERE instr(t.norm, ?1) > 0
                    AND EXISTS (SELECT 1 FROM file_tag f WHERE f.tag = t.id)
                  ORDER BY instr(t.norm, ?1) <> 1, 3 DESC, t.norm
                  LIMIT ?2"
            ))
            .db()?;
        query_rows(&mut stmt, params![key, sql_int(limit)], tag_row)
    }

    /// The files of the given kinds that have the tag `tag` and a known path, most recently
    /// tagged first, `limit` from `offset`. Pass `StoredKinds::ALL.with(StoredKind::Audio)` for
    /// every kind (`StoredKinds::ALL` is videos and photos only).
    pub fn files_with_tag(
        &self,
        tag: i64,
        kinds: StoredKinds,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<TaggedFile>> {
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(kinds: $kinds),
                    "
                 JOIN file_tag f ON f.media = m.id AND f.tag = ?1
                 ORDER BY f.added_at DESC, f.rowid DESC
                 LIMIT ?2 OFFSET ?3"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        let known = known_media(&mut stmt, params![tag, sql_int(limit), sql_int(offset)])?;
        // The tagging times, read apart so `known_media` keeps reading its own columns.
        let mut when = conn
            .prepare_cached("SELECT added_at FROM file_tag WHERE media = ?1 AND tag = ?2")
            .db()?;
        known
            .into_iter()
            .map(|known| {
                let tagged_at = when
                    .query_row(params![known.media.as_str(), tag], |row| row.get(0))
                    .db()?;
                Ok(TaggedFile { known, tagged_at })
            })
            .collect()
    }

    /// How many files of each kind (with a known path) have the tag `tag`.
    pub fn tag_kind_counts(&self, tag: i64) -> Result<TagKindCounts> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT m.kind, COUNT(*) FROM file_tag f
                 JOIN media m ON m.id = f.media
                 WHERE f.tag = ?1 AND EXISTS (SELECT 1 FROM media_path p WHERE p.media = m.id)
                 GROUP BY m.kind",
            )
            .db()?;
        let rows: Vec<(i64, i64)> = query_rows(&mut stmt, [tag], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut counts = TagKindCounts::default();
        for (kind, n) in rows {
            let n = usize::try_from(n).unwrap_or(0);
            match StoredKind::from_id(kind) {
                Some(StoredKind::Video) => counts.video += n,
                Some(StoredKind::Image) => counts.image += n,
                Some(StoredKind::Audio) => counts.audio += n,
                None => {}
            }
        }
        Ok(counts)
    }

    /// The tags that share files with `tag` (co-occurrence), most shared files first, then the
    /// most used, then by name; at most `limit`.
    pub fn related_tags(&self, tag: i64, limit: usize) -> Result<Vec<RelatedTag>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT t.id, t.name, (SELECT COUNT(*) FROM file_tag c WHERE c.tag = t.id),
                        t.created_at, COUNT(*) AS shared
                 FROM file_tag a
                 JOIN file_tag b ON b.media = a.media AND b.tag <> a.tag
                 JOIN tag t ON t.id = b.tag
                 WHERE a.tag = ?1
                 GROUP BY t.id
                 ORDER BY shared DESC, 3 DESC, t.norm
                 LIMIT ?2",
            )
            .db()?;
        query_rows(&mut stmt, params![tag, sql_int(limit)], |row| {
            Ok(RelatedTag {
                tag: tag_row(row)?,
                shared: usize::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            })
        })
    }

    /// Every tag that a file has, with its files of each kind and when it was last used, most
    /// used first, then by name. One query for the whole list. Only files with a known path
    /// count, in the kinds and in `tag.count` alike (as [`Library::files_with_tag`] lists them),
    /// so a tag whose files are all unknown shows 0.
    pub fn tag_overview(&self) -> Result<Vec<TagOverview>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT t.id, t.name, SUM(f.known), t.created_at, MAX(f.added_at),
                        SUM(m.kind = 0 AND f.known), SUM(m.kind = 1 AND f.known),
                        SUM(m.kind = 2 AND f.known)
                 FROM tag t
                 JOIN (SELECT tag, media, added_at,
                              EXISTS (SELECT 1 FROM media_path p WHERE p.media = file_tag.media)
                                  AS known
                       FROM file_tag) f ON f.tag = t.id
                 LEFT JOIN media m ON m.id = f.media
                 GROUP BY t.id
                 ORDER BY 3 DESC, t.norm",
            )
            .db()?;
        let n = |row: &rusqlite::Row<'_>, i: usize| -> rusqlite::Result<usize> {
            Ok(usize::try_from(row.get::<_, Option<i64>>(i)?.unwrap_or(0)).unwrap_or(0))
        };
        query_rows(&mut stmt, [], |row| {
            Ok(TagOverview {
                tag: tag_row(row)?,
                last_tagged: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                counts: TagKindCounts {
                    video: n(row, 5)?,
                    image: n(row, 6)?,
                    audio: n(row, 7)?,
                },
            })
        })
    }

    /// Media of the given kinds whose memo contains `word`, or that have a tag whose key
    /// contains it, most recently seen first; at most `limit`. Width and case are folded on both
    /// sides (`ｔｒａｖｅｌ` in a memo is found by `Travel`), as tag keys are ([`tag_key`]). The
    /// search box adds these to the files it finds by name. A blank word finds nothing. The
    /// memo and tag tables (small) are read first, then only the media they name.
    pub fn search_notes(
        &self,
        word: &str,
        kinds: StoredKinds,
        limit: usize,
    ) -> Result<Vec<KnownMedia>> {
        let Some(key) = tag_key(word) else {
            return Ok(Vec::new());
        };
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(kinds: $kinds),
                    "
                 WHERE m.id IN (SELECT media FROM memo WHERE vuna_folded_contains(text, ?1)
                                UNION
                                SELECT f.media FROM file_tag f JOIN tag t ON t.id = f.tag
                                WHERE instr(t.norm, ?1) > 0)
                 ORDER BY p.seq DESC, m.id
                 LIMIT ?2"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        known_media(&mut stmt, params![key, sql_int(limit)])
    }

    /// The play count and the date vuna first saw `media`.
    pub fn play_facts(&self, media: &MediaId) -> Result<PlayFacts> {
        let conn = self.lock();
        conn.query_row(
            "SELECT (SELECT play_count FROM playback WHERE media = ?1),
                    (SELECT first_seen FROM media WHERE id = ?1)",
            [media.as_str()],
            |row| {
                Ok(PlayFacts {
                    play_count: u32::try_from(row.get::<_, Option<i64>>(0)?.unwrap_or(0).max(0))
                        .unwrap_or(u32::MAX),
                    added_at: row.get(1)?,
                })
            },
        )
        .db()
    }

    /// The media most recently seen at `path` (opened or remembered), if any. Nothing is read
    /// from the file: the caller fingerprints it when this is `None` (a photo known only by its
    /// provisional id is found here, so its memo and tags stay on that id until it is resolved).
    pub fn media_at(&self, path: &Path) -> Result<Option<MediaId>> {
        let conn = self.lock();
        let id: Option<String> = conn
            .query_row(
                "SELECT media FROM media_path WHERE path = ?1 ORDER BY seq DESC LIMIT 1",
                [path_to_db(path)],
                |row| row.get(0),
            )
            .optional()
            .db()?;
        id.map(parse_id).transpose()
    }

    /// Every media with at least one known path: what the caches keyed by media id keep when
    /// they are pruned.
    pub fn media_with_paths(&self) -> Result<Vec<MediaId>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT DISTINCT media FROM media_path").db()?;
        let ids: Vec<String> = query_rows(&mut stmt, [], |row| row.get(0))?;
        ids.into_iter().map(parse_id).collect()
    }
}

fn tag_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Tag> {
    Ok(Tag {
        id: row.get(0)?,
        name: row.get(1)?,
        count: usize::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
        created_at: row.get(3)?,
    })
}

fn tag_by_id(conn: &Connection, id: i64) -> Result<Tag> {
    conn.query_row(concat!(tag_select!(), " WHERE t.id = ?1"), [id], tag_row)
        .optional()
        .db()?
        .ok_or(Error::NotFound)
}

fn tag_id_by_key(conn: &Connection, key: &str) -> Result<Option<i64>> {
    conn.query_row("SELECT id FROM tag WHERE norm = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
    .db()
}

fn tag_id_or_create(conn: &Connection, name: &str, key: &str, now: i64) -> Result<i64> {
    if let Some(id) = tag_id_by_key(conn, key)? {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO tag (name, norm, created_at) VALUES (?1, ?2, ?3)",
        params![name, key, now],
    )
    .db()?;
    Ok(conn.last_insert_rowid())
}

fn delete_if_unused(conn: &Connection, tag: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM tag WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM file_tag WHERE tag = ?1)",
        [tag],
    )
    .db()?;
    Ok(())
}

/// The shown name and the key of a name typed for a tag, or why it cannot be one.
fn checked_name(raw: &str) -> Result<(String, String)> {
    let name = tag_name(raw).ok_or_else(|| Error::InvalidInput("a tag needs a name".into()))?;
    if name.chars().count() > TAG_NAME_MAX {
        return Err(Error::InvalidInput(format!(
            "a tag name has at most {TAG_NAME_MAX} characters"
        )));
    }
    let key = name.to_lowercase();
    Ok((name, key))
}

/// Full-width ASCII (U+FF01–FF5E) and the ideographic space to ASCII; half-width katakana
/// (U+FF61–FF9F) to full-width, a following ﾞ or ﾟ joined to the kana before it.
pub(crate) fn fold_width(text: &str) -> String {
    /// U+FF61 to U+FF9F, in order.
    const HALF_KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜";
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let code = c as u32;
        let folded = match code {
            0xFF01..=0xFF5E => char::from_u32(code - 0xFEE0).unwrap_or(c),
            0x3000 => ' ',
            0xFF61..=0xFF9F => HALF_KANA.chars().nth((code - 0xFF61) as usize).unwrap_or(c),
            _ => c,
        };
        let joined = match (folded, out.chars().last()) {
            ('゛', Some('ウ')) => Some('ヴ'),
            ('゛', Some(base)) if "カキクケコサシスセソタチツテトハヒフヘホ".contains(base) => {
                char::from_u32(base as u32 + 1)
            }
            ('゜', Some(base)) if "ハヒフヘホ".contains(base) => {
                char::from_u32(base as u32 + 2)
            }
            _ => None,
        };
        // Only a mark that came from a half-width ﾞ / ﾟ is joined.
        match joined {
            Some(j) if (0xFF9E..=0xFF9F).contains(&code) => {
                out.pop();
                out.push(j);
            }
            _ => out.push(folded),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fold_widths_hash_and_spaces() {
        assert_eq!(tag_name("  #Travel  ").as_deref(), Some("Travel"));
        assert_eq!(tag_name("＃ｔｒａｖｅｌ").as_deref(), Some("travel"));
        assert_eq!(tag_name("ｶﾞｲﾄﾞ").as_deref(), Some("ガイド"));
        assert_eq!(tag_name("ﾊﾟﾘ ｳﾞｪﾙ").as_deref(), Some("パリ ヴェル"));
        assert_eq!(tag_name("a\u{3000}　b   c").as_deref(), Some("a b c"));
        assert_eq!(tag_name("##"), None);
        assert_eq!(tag_name("   "), None);
        assert_eq!(tag_key("ＴＲＡＶＥＬ").as_deref(), Some("travel"));
        assert_eq!(tag_key("Ärger").as_deref(), Some("ärger"));
        // A lone voicing mark stays.
        assert_eq!(tag_name("ﾞa").as_deref(), Some("゛a"));
    }

    #[test]
    fn search_queries_name_a_tag() {
        assert_eq!(tag_query("#travel").as_deref(), Some("travel"));
        assert_eq!(tag_query("  ＃旅行 ").as_deref(), Some("旅行"));
        assert_eq!(tag_query("travel"), None);
        assert_eq!(tag_query("#"), None);
        assert_eq!(tag_query("# "), None);
    }
}
