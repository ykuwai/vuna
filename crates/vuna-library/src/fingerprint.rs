//! Content fingerprint `v1` — see docs/ja/architecture.md §6 for the exact byte-level definition.
//! Never change what `v1` computes: saved bookmarks and positions are keyed by it.
//!
//! v1, byte for byte:
//! 1. `size` = file size from the metadata (u64), `C` = 1 MiB.
//! 2. xxh3-128 with seed 0, fed first with `size` as 8 little-endian bytes.
//! 3. If `size <= 3C`: the whole file. Otherwise, in this order: head `[0, C)`,
//!    middle `[(size - C) / 2, +C)` (integer division), tail `[size - C, size)`.
//! 4. `MediaId::v1(size, hash)`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use vuna_core::MediaId;
use xxhash_rust::xxh3::Xxh3;

/// Sample chunk size `C`.
const CHUNK: u64 = 1024 * 1024;

/// Reads at most 3 MiB. Blocking I/O: never call on the UI thread (network shares can be slow).
pub fn fingerprint(path: &Path) -> std::io::Result<MediaId> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();

    let mut hasher = Xxh3::new();
    hasher.update(&size.to_le_bytes());

    let mut buf = vec![0u8; size.min(CHUNK) as usize];
    let mut feed = |file: &mut File, offset: u64, len: u64| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(offset))?;
        let chunk = &mut buf[..len as usize];
        file.read_exact(chunk)?;
        hasher.update(chunk);
        Ok(())
    };

    if size <= 3 * CHUNK {
        // The whole file, streamed in chunks of at most C.
        let mut offset = 0;
        while offset < size {
            let len = (size - offset).min(CHUNK);
            feed(&mut file, offset, len)?;
            offset += len;
        }
    } else {
        feed(&mut file, 0, CHUNK)?;
        feed(&mut file, (size - CHUNK) / 2, CHUNK)?;
        feed(&mut file, size - CHUNK, CHUNK)?;
    }

    Ok(MediaId::v1(size, hasher.digest128()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    const MIB: usize = 1024 * 1024;

    /// Deterministic test bytes: byte i = (i * 31 + 7) % 251.
    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        File::create(&path).unwrap().write_all(bytes).unwrap();
        path
    }

    /// Pins the v1 algorithm. The literals were cross-checked against an independent Python
    /// implementation (the `xxhash` package) of the spec in architecture.md §6.
    /// If this test fails, the algorithm changed and every saved bookmark
    /// and position would detach: do not update the literals, introduce `v2` instead.
    #[test]
    fn golden_v1() {
        let dir = tempfile::tempdir().unwrap();
        let cases: [(usize, &str); 5] = [
            (0, "v1:0:2c0a8a99dc147d5445c3b49d035665b2"),
            (5, "v1:5:6d60806728fb3bb68149d4aff6063533"),
            (3 * MIB, "v1:300000:64489935b88d93648173dde0b3b4f58c"),
            (3 * MIB + 1, "v1:300001:8c2134ac132f9616e026d293c5c19527"),
            (5 * MIB, "v1:500000:9680a39d57c288a3fc2df0ca44432bff"),
        ];
        for (len, expected) in cases {
            let path = write(dir.path(), &format!("f{len}"), &pattern(len));
            let id = fingerprint(&path).unwrap();
            assert_eq!(id.as_str(), expected, "size {len}");
            assert_eq!(id.size(), len as u64);
        }
    }

    #[test]
    fn same_content_same_id_regardless_of_path() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(4 * MIB + 123);
        let a = write(dir.path(), "a.mkv", &bytes);
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let b = write(&dir.path().join("sub"), "renamed.mp4", &bytes);
        assert_eq!(fingerprint(&a).unwrap(), fingerprint(&b).unwrap());
    }

    #[test]
    fn one_byte_change_in_a_sampled_chunk_changes_id() {
        let dir = tempfile::tempdir().unwrap();
        let size = 5 * MIB;
        let bytes = pattern(size);
        let original = fingerprint(&write(dir.path(), "orig", &bytes)).unwrap();
        let middle_start = (size - MIB) / 2;
        for (name, offset) in [
            ("head", 10),
            ("middle", middle_start + 100),
            ("tail", size - 1),
        ] {
            let mut changed = bytes.clone();
            changed[offset] ^= 0xff;
            let id = fingerprint(&write(dir.path(), name, &changed)).unwrap();
            assert_ne!(id, original, "{name}");
        }
        // Outside the samples the id is intentionally blind to changes.
        let mut unsampled = bytes.clone();
        unsampled[MIB + 10] ^= 0xff;
        let id = fingerprint(&write(dir.path(), "unsampled", &unsampled)).unwrap();
        assert_eq!(id, original);
    }

    #[test]
    fn small_file_change_anywhere_changes_id() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(2 * MIB + 5);
        let original = fingerprint(&write(dir.path(), "orig", &bytes)).unwrap();
        let mut changed = bytes;
        changed[MIB + 3] ^= 1;
        assert_ne!(
            fingerprint(&write(dir.path(), "changed", &changed)).unwrap(),
            original
        );
    }

    #[test]
    fn missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(fingerprint(&dir.path().join("nope")).is_err());
    }
}
