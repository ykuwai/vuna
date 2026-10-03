//! What the integration tests share: finding the media `cargo xtask testdata` makes.

use std::path::PathBuf;

/// `testdata/<rel>` of the repository, or `None` (with a note) when it was not made, so the test
/// skips instead of failing.
pub fn testdata(rel: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(rel);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata`)",
            path.display()
        );
        None
    }
}
