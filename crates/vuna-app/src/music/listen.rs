//! Listening to the audio files whose tags do not say whether they are music or speech (D-083).
//!
//! After each walk of the music scan, the rows it has not listened to yet are looked at once
//! each. A file whose tags settle it (a spoken or a music genre, an audiobook, a numbered album
//! track: `vuna_audio::spoken::tags_decide`) is only marked as settled. Any other is listened to:
//! three windows of 5 s, decoded by one headless mpv as 8 kHz mono (`vuna_player::PcmReader`),
//! measured and scored (`vuna_audio::content`), and the answer kept with the row, which gets its
//! `spoken` again from the tags and that answer (`vuna_audio::spoken::decide`). An answer that is
//! not clear leaves `spoken` as the tags made it.
//!
//! It runs on the scan's thread, at its low priority, with its pauses, and waits while a video
//! plays. A file of a removable volume outside the saved folders, a file still in the cloud
//! (reading it would download it), one being ejected or one changed since its row was written is
//! left for a later pass. A file that could not be decoded (or took too long, or the decoder
//! broke) is listened to again at the next passes, three times in all, then kept as unknown, so
//! it is not tried on every pass.

use super::scan::Options;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use vuna_audio::AudioTags;
use vuna_audio::content::{self, Content};
use vuna_library::{AudioEntry, AudioMeta, CONTENT_BY_TAGS, CONTENT_FAILED, Library};

/// Rows asked of the library at a time.
const PAGE: usize = 200;
/// Answers written in one transaction.
const BATCH: usize = 50;

/// What a pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// Rows settled by their tags, without listening.
    pub by_tags: usize,
    /// Files listened to, and what came of it.
    pub music: usize,
    pub speech: usize,
    pub unknown: usize,
    /// Files that could not be listened to this time (listened to again at a later pass).
    pub failed: usize,
    /// Rows whose `spoken` changed.
    pub flipped: usize,
}

/// The tags of a row, as far as the spoken rule needs them.
pub fn tags_of(meta: &AudioMeta) -> AudioTags {
    AudioTags {
        album: meta.album.clone(),
        track_no: meta.track_no,
        genre: meta.genre.clone(),
        duration: meta.duration,
        ..AudioTags::default()
    }
}

/// What a fresh row's `content` is: settled by its tags, or not looked at yet.
pub fn content_of_new(tags: &AudioTags, path: &Path) -> Option<u8> {
    vuna_audio::spoken::tags_decide(tags, path).then_some(CONTENT_BY_TAGS)
}

/// Looks at every row not looked at yet. `allowed` says whether a path may be read; `scratch`
/// is a folder of the app's own for the decoder's pieces (none: nothing is listened to, the
/// rows the tags settle are still marked). Blocking: the scan's thread.
pub fn listen_pass(
    lib: &Library,
    allowed: impl Fn(&Path) -> bool,
    scratch: Option<&Path>,
    opts: &Options,
) -> Heard {
    let mut heard = Heard::default();
    // The pieces a crashed run left behind.
    if let Some(dir) = scratch {
        vuna_player::sweep_pcm_pieces(dir);
    }
    let mut reader: Option<vuna_player::PcmReader> = None;
    let mut broken = scratch.is_none();
    let mut answers: Vec<(AudioEntry, u8, bool)> = Vec::with_capacity(BATCH);
    let mut after: Option<std::path::PathBuf> = None;
    let flush = |answers: &mut Vec<(AudioEntry, u8, bool)>, heard: &mut Heard| {
        if answers.is_empty() {
            return;
        }
        match lib.set_audio_content(answers) {
            Ok(flipped) => {
                heard.flipped += flipped;
                if flipped > 0 {
                    super::scan::bump_generation();
                }
            }
            Err(e) => tracing::warn!("set_audio_content: {e}"),
        }
        answers.clear();
    };
    loop {
        let rows = match lib.audio_unheard(after.as_deref(), PAGE) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("audio_unheard: {e}");
                break;
            }
        };
        let Some(last) = rows.last() else { break };
        after = Some(last.path.clone());
        for row in rows {
            let tags = tags_of(&row.meta);
            let duration = row.meta.duration;
            if vuna_audio::spoken::tags_decide(&tags, &row.path) {
                let spoken = vuna_audio::spoken::is_spoken(&tags, &row.path, duration);
                heard.by_tags += 1;
                answers.push((row, CONTENT_BY_TAGS, spoken));
            } else if broken || !may_listen(&row, &allowed) {
                continue;
            } else {
                opts.pause(opts.file_pause);
                let found = crate::crashlog::caught(AssertUnwindSafe(|| {
                    listen(&mut reader, scratch, &row.path, duration)
                }));
                let listened = match found {
                    Ok(Some(listened)) => listened,
                    Ok(None) => {
                        // mpv cannot be started here: nothing more is listened to this pass.
                        broken = true;
                        continue;
                    }
                    Err(_) => {
                        tracing::warn!("listening to {} panicked", row.path.display());
                        reader = None;
                        Listened::Failed
                    }
                };
                let code = match listened {
                    Listened::Heard(found) => {
                        match found {
                            Content::Music => heard.music += 1,
                            Content::Speech => heard.speech += 1,
                            Content::Unknown => heard.unknown += 1,
                        }
                        found.code()
                    }
                    Listened::Failed => {
                        heard.failed += 1;
                        after_failure(row.meta.content)
                    }
                };
                // Until it is heard, the tags decide.
                let found = Content::from_code(code);
                let spoken = vuna_audio::spoken::decide(&tags, &row.path, duration, found);
                answers.push((row, code, spoken));
            }
            if answers.len() >= BATCH {
                flush(&mut answers, &mut heard);
            }
        }
    }
    flush(&mut answers, &mut heard);
    heard
}

/// Whether the file of `row` may be read now, and is the file the row describes.
fn may_listen(row: &AudioEntry, allowed: &impl Fn(&Path) -> bool) -> bool {
    if crate::volumes::is_released(&row.path) || !allowed(&row.path) {
        return false;
    }
    if vuna_core::cloud::is_placeholder(&row.path) {
        return false;
    }
    std::fs::metadata(&row.path)
        .is_ok_and(|m| m.len() == row.size && vuna_library::mtime_ns(&m) == row.mtime_ns)
}

/// What came of listening to one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listened {
    /// An answer, for good: what it sounds like, or unknown when the sound does not say or the
    /// file is too short (or of unknown length) to be listened to.
    Heard(Content),
    /// It could not be decoded, or not in time: maybe only this time.
    Failed,
}

/// The `content` of a row listening to which failed again, after `before`: failed once, then
/// twice, then unknown for good.
fn after_failure(before: Option<u8>) -> u8 {
    match before {
        Some(c) if c == CONTENT_FAILED[1] => Content::Unknown.code(),
        Some(c) if c == CONTENT_FAILED[0] => CONTENT_FAILED[1],
        _ => CONTENT_FAILED[0],
    }
}

/// Listens to the file at `path`. `None` when no decoder can be made (mpv does not start).
fn listen(
    reader: &mut Option<vuna_player::PcmReader>,
    scratch: Option<&Path>,
    path: &Path,
    duration: Option<f64>,
) -> Option<Listened> {
    let starts = content::windows(duration);
    if starts.is_empty() {
        return Some(Listened::Heard(Content::Unknown));
    }
    if reader.is_none() {
        let dir = scratch?;
        std::fs::create_dir_all(dir).ok()?;
        *reader = Some(vuna_player::PcmReader::new(dir, content::RATE)?);
    }
    let r = reader.as_mut()?;
    // An eject waits for this read to end.
    let _reading = crate::volumes::read_guard(path);
    let mut windows = Vec::with_capacity(starts.len());
    for start in starts {
        match r.read(path, start, content::WINDOW_SECONDS) {
            Some(samples) => windows.push(content::features(&samples)),
            None => {
                // A file that does not decode: its other windows will not either. A decoder
                // that timed out is made again for the next file.
                *reader = None;
                return Some(Listened::Failed);
            }
        }
    }
    Some(Listened::Heard(content::classify(&windows)))
}

/// Where the decoder writes its pieces: a folder of the app's cache.
pub fn scratch_dir() -> Option<std::path::PathBuf> {
    crate::png_cache::dir("audio-listen")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quick() -> Options {
        Options {
            dir_pause: std::time::Duration::ZERO,
            file_pause: std::time::Duration::ZERO,
            ..Options::app()
        }
    }

    /// A WAV file of 8 kHz mono from `samples`.
    fn wav(path: &Path, samples: &[f32]) {
        let rate = 8000u32;
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            bytes.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// Chords with a drum hit every half second, `secs` long.
    fn music(secs: f32) -> Vec<f32> {
        let mut seed = 7u32;
        (0..(secs * 8000.0) as usize)
            .map(|i| {
                let t = i as f32 / 8000.0;
                let chord: f32 = [220.0f32, 277.2, 329.6]
                    .iter()
                    .map(|f| (std::f32::consts::TAU * f * t).sin())
                    .sum::<f32>()
                    * 0.15;
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let since = t % 0.5;
                let kick = if since < 0.06 {
                    ((seed as f32 / u32::MAX as f32) * 2.0 - 1.0) * 0.5 * (1.0 - since / 0.06)
                } else {
                    0.0
                };
                chord + kick
            })
            .collect()
    }

    fn row(lib: &Library, path: &Path, meta: impl FnOnce(&mut AudioMeta)) {
        let m = std::fs::metadata(path).unwrap();
        let mut am = AudioMeta::new(vuna_library::fingerprint(path).unwrap());
        am.duration = Some(m.len() as f64 / 16000.0);
        meta(&mut am);
        lib.upsert_audio_scans(&[AudioEntry {
            path: path.to_path_buf(),
            size: m.len(),
            mtime_ns: vuna_library::mtime_ns(&m),
            meta: am,
        }])
        .unwrap();
    }

    #[test]
    fn rows_the_tags_settle_are_marked_and_the_others_listened_to_once() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let dir = tmp.path().join("m");
        std::fs::create_dir_all(&dir).unwrap();
        // A long mix without tags (the old rule calls it spoken), a tagged song, a broken file.
        let mix = dir.join("mix.wav");
        wav(&mix, &music(40.0));
        let song = dir.join("song.wav");
        wav(&song, &music(10.0));
        let broken = dir.join("broken.mp3");
        std::fs::write(&broken, vec![0u8; 4000]).unwrap();
        row(&lib, &mix, |m| m.duration = Some(1500.0));
        row(&lib, &song, |m| m.genre = Some("Rock".into()));
        row(&lib, &broken, |m| m.duration = Some(60.0));
        let scratch = tmp.path().join("scratch");
        let heard = listen_pass(&lib, |_| true, Some(&scratch), &quick());
        let get = |p: &Path| {
            let m = std::fs::metadata(p).unwrap();
            lib.audio_scan(p, m.len(), vuna_library::mtime_ns(&m))
                .unwrap()
                .unwrap()
                .meta
        };
        assert_eq!(get(&song).content, Some(CONTENT_BY_TAGS));
        assert_eq!(heard.by_tags, 1);
        if heard.music + heard.speech + heard.unknown + heard.failed == 0 {
            eprintln!("skipping the rest: libmpv could not be started");
            return;
        }
        // The mix sounds like music, past the windows of its claimed length: its windows past the
        // end decode nothing, so it failed, as the broken file did, and keeps the old answer.
        assert_eq!(heard.failed, 2);
        let mix_meta = get(&mix);
        assert_eq!(mix_meta.content, Some(CONTENT_FAILED[0]));
        assert!(mix_meta.spoken, "a failure keeps the rule of the tags");
        assert_eq!(get(&broken).content, Some(CONTENT_FAILED[0]));
        // A failure may be a sleeping disk: listened to again at the next passes, three times
        // in all, then unknown for good.
        let again = listen_pass(&lib, |_| true, Some(&scratch), &quick());
        assert_eq!(again.failed, 2);
        assert_eq!(get(&broken).content, Some(CONTENT_FAILED[1]));
        let last = listen_pass(&lib, |_| true, Some(&scratch), &quick());
        assert_eq!(last.failed, 2);
        assert_eq!(get(&broken).content, Some(Content::Unknown.code()));
        let mix_meta = get(&mix);
        assert_eq!(mix_meta.content, Some(Content::Unknown.code()));
        assert!(mix_meta.spoken, "unknown keeps the rule of the tags");
        // Nothing is listened to again.
        let again = listen_pass(&lib, |_| true, Some(&scratch), &quick());
        assert_eq!(again, Heard::default());
        // A long piece of music the old rule called spoken is music once heard.
        let long = dir.join("long.wav");
        wav(&long, &music(40.0));
        row(&lib, &long, |m| m.duration = Some(40.0));
        let mut was = get(&long);
        assert!(!was.spoken);
        was.spoken = true;
        let m = std::fs::metadata(&long).unwrap();
        lib.upsert_audio_scans(&[AudioEntry {
            path: long.clone(),
            size: m.len(),
            mtime_ns: vuna_library::mtime_ns(&m),
            meta: was,
        }])
        .unwrap();
        let heard = listen_pass(&lib, |_| true, Some(&scratch), &quick());
        assert_eq!((heard.music, heard.flipped), (1, 1));
        let now = get(&long);
        assert_eq!(now.content, Some(Content::Music.code()));
        assert!(!now.spoken);
        // A file that may not be read is left for later.
        let later = dir.join("later.wav");
        wav(&later, &music(12.0));
        row(&lib, &later, |_| {});
        let heard = listen_pass(
            &lib,
            |p| !p.ends_with("later.wav"),
            Some(&scratch),
            &quick(),
        );
        assert_eq!(heard, Heard::default());
        assert_eq!(get(&later).content, None);
        // The decoder's pieces are gone.
        assert!(
            std::fs::read_dir(&scratch)
                .unwrap()
                .filter_map(|e| e.ok())
                .next()
                .is_none()
        );
    }

    /// Not a test: the measure of the classifier on a labelled set. `VUNA_LISTEN_EVAL` names a
    /// folder with one folder of audio files per label (`speech`, `music`, anything else); each
    /// file is listened to as the scan would, with the length from its tags, and the answers
    /// and the time each took are printed. Run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn listen_to_a_labelled_set() {
        let Some(root) = std::env::var_os("VUNA_LISTEN_EVAL") else {
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let mut reader = None;
        let mut times = Vec::new();
        let mut table: std::collections::BTreeMap<(String, &str), usize> = Default::default();
        let mut labels: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        labels.sort();
        for dir in labels {
            let label = crate::folder::file_name(&dir);
            let mut files: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .collect();
            files.sort();
            for file in files {
                let duration = vuna_audio::tags::read(&file).ok().and_then(|t| t.duration);
                let began = std::time::Instant::now();
                let found = listen(&mut reader, Some(scratch.path()), &file, duration);
                let ms = began.elapsed().as_secs_f64() * 1000.0;
                times.push(ms);
                let name = match found {
                    Some(Listened::Heard(Content::Music)) => "music",
                    Some(Listened::Heard(Content::Speech)) => "speech",
                    Some(Listened::Heard(Content::Unknown)) => "unknown",
                    Some(Listened::Failed) | None => "failed",
                };
                *table.entry((label.clone(), name)).or_default() += 1;
                println!(
                    "{label}\t{name}\t{ms:.1} ms\t{}",
                    crate::folder::file_name(&file)
                );
            }
        }
        for ((label, found), n) in &table {
            println!("{label} -> {found}: {n}");
        }
        times.sort_by(f64::total_cmp);
        if !times.is_empty() {
            let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
            println!(
                "files {} wall ms: median {:.1}, p95 {:.1}, max {:.1}",
                times.len(),
                at(0.5),
                at(0.95),
                at(1.0)
            );
        }
    }

    #[test]
    fn a_failure_is_tried_again_twice_then_left_as_unknown() {
        assert_eq!(after_failure(None), CONTENT_FAILED[0]);
        assert_eq!(after_failure(Some(CONTENT_FAILED[0])), CONTENT_FAILED[1]);
        assert_eq!(
            after_failure(Some(CONTENT_FAILED[1])),
            Content::Unknown.code()
        );
        // A failed row is not known yet: the tags decide.
        assert_eq!(Content::from_code(CONTENT_FAILED[0]), Content::Unknown);
        // A file too short to be listened to is unknown at once, with no decoder made.
        let mut reader = None;
        assert_eq!(
            listen(&mut reader, None, Path::new("/nowhere.mp3"), Some(5.0)),
            Some(Listened::Heard(Content::Unknown))
        );
        assert_eq!(
            listen(&mut reader, None, Path::new("/nowhere.mp3"), None),
            Some(Listened::Heard(Content::Unknown))
        );
    }

    #[test]
    fn a_new_row_is_settled_by_its_tags_or_left_to_be_heard() {
        let p = Path::new("/m/a.mp3");
        let rock = AudioTags {
            genre: Some("Rock".into()),
            ..AudioTags::default()
        };
        assert_eq!(content_of_new(&rock, p), Some(CONTENT_BY_TAGS));
        assert_eq!(content_of_new(&AudioTags::default(), p), None);
        let meta = AudioMeta {
            genre: Some("Podcast".into()),
            track_no: Some(3),
            ..AudioMeta::new(vuna_core::MediaId::v1(10, 7))
        };
        let tags = tags_of(&meta);
        assert_eq!(
            (tags.genre.as_deref(), tags.track_no),
            (Some("Podcast"), Some(3))
        );
    }
}
