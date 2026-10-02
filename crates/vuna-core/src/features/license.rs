//! Offline licence tokens (D-110).
//!
//! A token is `base64url(payload) "." base64url(signature)`, both without padding. The payload
//! is a JSON object ([`License`]) and the signature is Ed25519 over the payload bytes exactly as
//! they appear in the token (no canonical form is needed). Verification needs only the public
//! key, so the app never contacts a server.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// The only product name accepted.
pub const PRODUCT: &str = "vuna";
/// The payload format this build reads.
pub const FORMAT_VERSION: u32 = 1;

/// A calendar date, `YYYY-MM-DD`. Ordered by year, month, day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl Date {
    pub fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (year >= 1 && (1..=days).contains(&day)).then_some(Date { year, month, day })
    }
}

impl FromStr for Date {
    type Err = LicenseError;
    fn from_str(s: &str) -> Result<Self, LicenseError> {
        let bad = || LicenseError::Malformed(format!("bad date {s:?}"));
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return Err(bad());
        }
        let digits = |r: std::ops::Range<usize>| -> Option<u32> {
            let part = s.get(r)?;
            if part.bytes().all(|c| c.is_ascii_digit()) {
                part.parse().ok()
            } else {
                None
            }
        };
        let year = digits(0..4).ok_or_else(bad)?;
        let month = digits(5..7).ok_or_else(bad)?;
        let day = digits(8..10).ok_or_else(bad)?;
        Date::new(year as u16, month as u8, day as u8).ok_or_else(bad)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl Serialize for Date {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The signed payload. Unknown JSON fields are ignored so a newer signer can add some.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct License {
    /// Payload format version, [`FORMAT_VERSION`].
    #[serde(rename = "v")]
    pub version: u32,
    /// Always [`PRODUCT`].
    pub product: String,
    /// A label for the edition ("pro"); informational, the features decide what opens.
    pub tier: String,
    /// Feature ids ([`super::Feature::id`]), or `"*"` for every feature. Unknown ids are kept
    /// here and ignored when the entitlements are built.
    pub features: Vec<String>,
    /// Name or email of the buyer (shown in the licence screen, never sent anywhere).
    pub issued_to: String,
    /// The licence id, for support and revocation lists.
    pub license_id: String,
    pub issued_at: Date,
    /// Builds dated on or before this day are covered (see `Entitlements::from_license`).
    pub updates_until: Date,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LicenseError {
    #[error("the licence key is malformed: {0}")]
    Malformed(String),
    #[error("the licence key signature does not match")]
    BadSignature,
    #[error("the licence key is for another product")]
    WrongProduct,
    #[error("the licence key format version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("the public key is invalid")]
    BadKey,
}

/// Checks `token` against the Ed25519 public key and returns the payload. Surrounding
/// whitespace is ignored. This checks authenticity and the product only, dates are compared by
/// the caller through `Entitlements::from_license`.
pub fn verify(token: &[u8], public_key: &[u8; 32]) -> Result<License, LicenseError> {
    let token = std::str::from_utf8(token)
        .map_err(|_| LicenseError::Malformed("not text".into()))?
        .trim();
    let (payload_b64, sig_b64) = token
        .split_once('.')
        .filter(|(_, s)| !s.contains('.'))
        .ok_or_else(|| LicenseError::Malformed("expected payload.signature".into()))?;
    let payload = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| LicenseError::Malformed("payload is not base64url".into()))?;
    let sig = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| LicenseError::Malformed("signature is not base64url".into()))?;
    let key =
        ed25519_compact::PublicKey::from_slice(public_key).map_err(|_| LicenseError::BadKey)?;
    let sig = ed25519_compact::Signature::from_slice(&sig)
        .map_err(|_| LicenseError::Malformed("signature has the wrong length".into()))?;
    key.verify(&payload, &sig)
        .map_err(|_| LicenseError::BadSignature)?;

    let license: License = serde_json::from_slice(&payload)
        .map_err(|e| LicenseError::Malformed(format!("payload: {e}")))?;
    if license.version != FORMAT_VERSION {
        return Err(LicenseError::UnsupportedVersion(license.version));
    }
    if license.product != PRODUCT {
        return Err(LicenseError::WrongProduct);
    }
    Ok(license)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_compact::{KeyPair, Seed};

    fn pair(n: u8) -> KeyPair {
        KeyPair::from_seed(Seed::new([n; 32]))
    }

    fn pk(kp: &KeyPair) -> [u8; 32] {
        *kp.pk
    }

    fn sample() -> License {
        License {
            version: 1,
            product: PRODUCT.into(),
            tier: "pro".into(),
            features: vec!["image.crop".into(), "*".into()],
            issued_to: "someone@example.com".into(),
            license_id: "L-42".into(),
            issued_at: "2026-10-01".parse().unwrap(),
            updates_until: "2027-10-01".parse().unwrap(),
        }
    }

    fn sign_raw(kp: &KeyPair, payload: &[u8]) -> String {
        let sig = kp.sk.sign(payload, None);
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(*sig)
        )
    }

    fn sign(kp: &KeyPair, l: &License) -> String {
        sign_raw(kp, &serde_json::to_vec(l).unwrap())
    }

    #[test]
    fn round_trip() {
        let kp = pair(1);
        let token = sign(&kp, &sample());
        assert_eq!(verify(token.as_bytes(), &pk(&kp)).unwrap(), sample());
        // Whitespace around a pasted key is fine.
        let padded = format!("  {token}\n");
        assert!(verify(padded.as_bytes(), &pk(&kp)).is_ok());
    }

    #[test]
    fn wrong_key_is_rejected() {
        let token = sign(&pair(1), &sample());
        assert_eq!(
            verify(token.as_bytes(), &pk(&pair(2))),
            Err(LicenseError::BadSignature)
        );
    }

    #[test]
    fn tampering_is_detected() {
        let kp = pair(1);
        let token = sign(&kp, &sample());
        // A different payload with the old signature.
        let mut other = sample();
        other.updates_until = "2099-01-01".parse().unwrap();
        let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&other).unwrap());
        let sig = token.split_once('.').unwrap().1;
        let forged = format!("{forged_payload}.{sig}");
        assert_eq!(
            verify(forged.as_bytes(), &pk(&kp)),
            Err(LicenseError::BadSignature)
        );
        // A flipped signature character.
        let mut bytes = token.clone().into_bytes();
        let last = bytes.len() - 3;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        assert!(verify(&bytes, &pk(&kp)).is_err());
    }

    #[test]
    fn malformed_tokens_are_errors_not_panics() {
        let key = pk(&pair(1));
        for t in ["", ".", "abc", "a.b.c", "!!!.???", "YWJj.", ".YWJj"] {
            assert!(
                matches!(verify(t.as_bytes(), &key), Err(LicenseError::Malformed(_))),
                "{t:?}"
            );
        }
        assert!(verify(&[0xff, 0xfe], &key).is_err());
    }

    #[test]
    fn product_and_version_are_checked_after_the_signature() {
        let kp = pair(1);
        let mut l = sample();
        l.product = "other".into();
        assert_eq!(
            verify(sign(&kp, &l).as_bytes(), &pk(&kp)),
            Err(LicenseError::WrongProduct)
        );
        let mut l = sample();
        l.version = 2;
        assert_eq!(
            verify(sign(&kp, &l).as_bytes(), &pk(&kp)),
            Err(LicenseError::UnsupportedVersion(2))
        );
    }

    #[test]
    fn unknown_json_fields_are_tolerated() {
        let kp = pair(1);
        let mut v = serde_json::to_value(sample()).unwrap();
        v["seats"] = 3.into();
        let token = sign_raw(&kp, &serde_json::to_vec(&v).unwrap());
        assert_eq!(verify(token.as_bytes(), &pk(&kp)).unwrap(), sample());
    }

    #[test]
    fn dates_parse_strictly_and_order() {
        assert!("2026-02-29".parse::<Date>().is_err());
        assert!("2028-02-29".parse::<Date>().is_ok());
        assert!("2026-13-01".parse::<Date>().is_err());
        assert!("2026-1-01".parse::<Date>().is_err());
        assert!("2026-01-+1".parse::<Date>().is_err());
        assert!("２０２６-01-01".parse::<Date>().is_err());
        let a: Date = "2026-12-31".parse().unwrap();
        let b: Date = "2027-01-01".parse().unwrap();
        assert!(a < b);
        assert_eq!(a.to_string(), "2026-12-31");
    }
}
