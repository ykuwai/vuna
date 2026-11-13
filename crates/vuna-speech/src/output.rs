//! Where a made subtitle file goes.
//!
//! Next to the video, named as players look for subtitles: `<video name>.<language>.srt`
//! (`movie.ja.srt`), which the player loads by itself whenever the video opens and names by its
//! language. A file of that name the user already has is never replaced: the new one is then
//! `<video name>.auto.<language>.srt`. One that vuna made earlier is replaced (a new run is meant
//! to replace it), but only while it is as vuna left it: the ledger of the files vuna made (in
//! its data folder) keeps the size and time of each, and a file the user has corrected or put in
//! its place since is theirs.
//!
//! When the video's folder cannot be written (a disc, a share, a folder of another user), the file
//! goes to vuna's cache instead, in a folder of its own per video; the ledger remembers it, and
//! the app adds it to the video whenever the video opens.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The files vuna made, by video.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    made: Vec<Made>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Made {
    video: PathBuf,
    file: PathBuf,
    /// The file as vuna wrote it: its length, and when it was written (nanoseconds since 1970).
    /// An entry of an older ledger has neither, and its file counts as the user's.
    #[serde(default)]
    size: u64,
    #[serde(default)]
    modified_ns: u64,
}

/// The length and the time of change of `file`, if it is there.
fn stamp(file: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(file).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((
        meta.len(),
        u64::try_from(modified.as_nanos()).unwrap_or(u64::MAX),
    ))
}

impl Ledger {
    /// The ledger kept in `data` (vuna's data folder); empty when there is none yet.
    pub fn load(data: &Path) -> Ledger {
        let path = data.join("speech-subtitles.json");
        let mut ledger: Ledger = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        ledger.path = Some(path);
        ledger
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, path);
            }
        }
    }

    /// `file` is one vuna made, still as vuna wrote it.
    fn made_here(&self, file: &Path) -> bool {
        let Some((size, modified_ns)) = stamp(file) else {
            return false;
        };
        self.made
            .iter()
            .any(|m| m.file == file && m.size == size && m.modified_ns == modified_ns)
    }

    fn record(&mut self, video: &Path, file: &Path) {
        // Files that are gone are forgotten on the way.
        self.made.retain(|m| m.file != file && m.file.exists());
        let (size, modified_ns) = stamp(file).unwrap_or_default();
        self.made.push(Made {
            video: video.to_path_buf(),
            file: file.to_path_buf(),
            size,
            modified_ns,
        });
        self.save();
    }

    /// Every file vuna made for `video` that is still there (next to it or in the cache),
    /// newest last.
    pub fn made_for(&self, video: &Path) -> Vec<PathBuf> {
        self.made
            .iter()
            .filter(|m| m.video == video && m.file.is_file())
            .map(|m| m.file.clone())
            .collect()
    }

    /// The files vuna made for `video` in its cache (not next to it, where the player finds them
    /// by itself), newest last, those still there.
    pub fn cached_for(&self, video: &Path, cache: &Path) -> Vec<PathBuf> {
        self.made
            .iter()
            .filter(|m| m.video == video && m.file.starts_with(cache) && m.file.is_file())
            .map(|m| m.file.clone())
            .collect()
    }
}

/// The name of the file for `video` in `language` (a code such as `ja`, or none).
fn name(video: &Path, language: Option<&str>, extra: Option<&str>) -> String {
    let stem = video
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "subtitles".into());
    let mut parts = vec![stem];
    parts.extend(extra.map(str::to_owned));
    parts.extend(language.map(str::to_owned));
    parts.push("srt".into());
    parts.join(".")
}

/// Where the file goes next to `video`: the plain name unless the user already has a file there
/// that vuna did not make.
fn beside(video: &Path, language: Option<&str>, ledger: &Ledger) -> Option<PathBuf> {
    let dir = video.parent()?;
    let mut extras = vec![None, Some("auto".to_owned())];
    extras.extend((2..10).map(|n| Some(format!("auto{n}"))));
    extras
        .into_iter()
        .map(|extra| dir.join(name(video, language, extra.as_deref())))
        .find(|p| !p.exists() || ledger.made_here(p))
}

/// The folder in `cache` for the files of `video`.
fn cache_folder(video: &Path, cache: &Path) -> PathBuf {
    let digest = Sha256::digest(video.to_string_lossy().as_bytes());
    let id: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    cache.join("subtitles").join(id)
}

/// Writes `text` as the subtitles of `video` (see the module) and returns where it went.
pub fn save(
    video: &Path,
    language: Option<&str>,
    text: &str,
    cache: &Path,
    ledger: &mut Ledger,
) -> io::Result<PathBuf> {
    if let Some(path) = beside(video, language, ledger) {
        match write_atomically(&path, text) {
            Ok(()) => {
                ledger.record(video, &path);
                return Ok(path);
            }
            Err(e) => tracing::info!("subtitles not written next to the video ({e}); in the cache"),
        }
    }
    let dir = cache_folder(video, cache);
    fs::create_dir_all(&dir)?;
    let path = dir.join(name(video, language, None));
    write_atomically(&path, text)?;
    ledger.record(video, &path);
    Ok(path)
}

fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.vuna-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let written = fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_goes_next_to_the_video_by_language() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("movie.mp4");
        let mut ledger = Ledger::load(&dir.path().join("data"));
        let cache = dir.path().join("cache");
        let p = save(&video, Some("ja"), "1\n", &cache, &mut ledger).unwrap();
        assert_eq!(p, dir.path().join("movie.ja.srt"));
        // Made again: replaced.
        let again = save(&video, Some("ja"), "2\n", &cache, &mut ledger).unwrap();
        assert_eq!(again, p);
        assert_eq!(fs::read_to_string(&p).unwrap(), "2\n");
        // Without a language.
        let plain = save(&video, None, "3\n", &cache, &mut ledger).unwrap();
        assert_eq!(plain, dir.path().join("movie.srt"));
        // The ledger is kept on disk.
        let reread = Ledger::load(&dir.path().join("data"));
        assert!(reread.made_here(&p));
        // Both files are the video's, and one that is gone is not.
        assert_eq!(reread.made_for(&video), vec![p.clone(), plain.clone()]);
        fs::remove_file(&plain).unwrap();
        assert_eq!(reread.made_for(&video), vec![p]);
        assert!(reread.made_for(&dir.path().join("other.mp4")).is_empty());
    }

    #[test]
    fn a_made_file_the_user_changed_is_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("talk.mp4");
        let cache = dir.path().join("cache");
        let mut ledger = Ledger::load(&dir.path().join("data"));
        let p = save(&video, Some("ja"), "made\n", &cache, &mut ledger).unwrap();
        // Corrected by hand: the next run leaves it alone.
        fs::write(&p, "corrected by hand\n").unwrap();
        let again = save(&video, Some("ja"), "made again\n", &cache, &mut ledger).unwrap();
        assert_eq!(again, dir.path().join("talk.auto.ja.srt"));
        assert_eq!(fs::read_to_string(&p).unwrap(), "corrected by hand\n");
        // The new one is vuna's, and is replaced by the run after.
        let third = save(&video, Some("ja"), "third\n", &cache, &mut ledger).unwrap();
        assert_eq!(third, again);
        assert_eq!(fs::read_to_string(&third).unwrap(), "third\n");
    }

    #[test]
    fn a_file_of_the_user_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("movie.mkv");
        let own = dir.path().join("movie.en.srt");
        fs::write(&own, "mine").unwrap();
        let mut ledger = Ledger::load(&dir.path().join("data"));
        let p = save(
            &video,
            Some("en"),
            "made",
            &dir.path().join("c"),
            &mut ledger,
        )
        .unwrap();
        assert_eq!(p, dir.path().join("movie.auto.en.srt"));
        assert_eq!(fs::read_to_string(&own).unwrap(), "mine");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_sends_it_to_the_cache() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let videos = dir.path().join("videos");
        fs::create_dir(&videos).unwrap();
        let video = videos.join("clip.mov");
        fs::set_permissions(&videos, fs::Permissions::from_mode(0o555)).unwrap();
        let cache = dir.path().join("cache");
        let mut ledger = Ledger::load(&dir.path().join("data"));
        let p = save(&video, Some("ja"), "x", &cache, &mut ledger).unwrap();
        fs::set_permissions(&videos, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(p.starts_with(&cache), "{p:?}");
        assert_eq!(p.file_name().unwrap(), "clip.ja.srt");
        assert_eq!(ledger.cached_for(&video, &cache), vec![p]);
    }
}
