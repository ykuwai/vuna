//! Content fingerprint `v1` — see docs/ja/architecture.md §6 for the exact byte-level definition.
//! Never change what `v1` computes: saved bookmarks and positions are keyed by it.

use std::path::Path;
use vuna_core::MediaId;

/// Reads at most 3 MiB. Blocking I/O: never call on the UI thread (network shares can be slow).
pub fn fingerprint(_path: &Path) -> std::io::Result<MediaId> {
    todo!()
}
