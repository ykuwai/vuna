//! Media identity. Bookmarks, favorites and resume positions attach to the file's content,
//! not its path, so they survive moves, renames, other drive letters and other computers.
//!
//! The fingerprint is computed by `vuna-library`; this crate only defines the type.
//! Format: `v1:<size in hex>:<32 hex digits>`. Never change what `v1` means — existing data would
//! detach. Introduce `v2` with a migration instead.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MediaId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid media id {0:?}")]
pub struct ParseMediaIdError(String);

impl MediaId {
    /// Builds a v1 id from the file size and the 128-bit content hash.
    pub fn v1(size: u64, hash: u128) -> Self {
        MediaId(format!("v1:{size:x}:{hash:032x}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// File size encoded in the id.
    pub fn size(&self) -> u64 {
        let size = self.0.split(':').nth(1).unwrap_or_default();
        u64::from_str_radix(size, 16).unwrap_or_default()
    }
}

impl FromStr for MediaId {
    type Err = ParseMediaIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = match s.split(':').collect::<Vec<_>>().as_slice() {
            ["v1", size, hash] => {
                u64::from_str_radix(size, 16).is_ok()
                    && hash.len() == 32
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            }
            _ => false,
        };
        valid
            .then(|| MediaId(s.to_owned()))
            .ok_or_else(|| ParseMediaIdError(s.to_owned()))
    }
}

impl TryFrom<String> for MediaId {
    type Error = ParseMediaIdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<MediaId> for String {
    fn from(id: MediaId) -> String {
        id.0
    }
}

impl fmt::Display for MediaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let id = MediaId::v1(156_765_003, 0xdead_beef);
        assert_eq!(id.as_str(), "v1:9580b4b:000000000000000000000000deadbeef");
        assert_eq!(id.size(), 156_765_003);
        assert_eq!(id.as_str().parse::<MediaId>().unwrap(), id);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<MediaId>(&json).unwrap(), id);
    }

    #[test]
    fn rejects_invalid() {
        for bad in [
            "",
            "v2:1:00",
            "v1:zz:000000000000000000000000deadbeef",
            "v1:1:DEADBEEF",
        ] {
            assert!(bad.parse::<MediaId>().is_err(), "{bad:?}");
        }
    }
}
