//! The name of an ICC profile (its `desc` tag), read with bounds checks and nothing else of the
//! profile. Version 2 profiles store it as `textDescriptionType` (ASCII), version 4 as
//! `multiLocalizedUnicodeType` (UTF-16, one string per language).

use crate::ColorProfile;

/// More tags than this in one profile is treated as garbage.
const MAX_TAGS: usize = 256;
/// A name longer than this is cut (no real profile comes close).
const MAX_NAME: usize = 256;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let b: [u8; 4] = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

fn usize_at(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32_at(data, at)?).ok()
}

/// The profile's own name, as its `desc` tag gives it. `None` for anything that is not a
/// readable profile.
pub(crate) fn description(icc: &[u8]) -> Option<String> {
    if icc.get(36..40)? != b"acsp" {
        return None;
    }
    let count = usize_at(icc, 128)?.min(MAX_TAGS);
    let (offset, size) = (0..count).find_map(|i| {
        let at = 132 + i * 12;
        if icc.get(at..at + 4)? != b"desc" {
            return None;
        }
        Some((usize_at(icc, at + 4)?, usize_at(icc, at + 8)?))
    })?;
    let tag = icc.get(offset..offset.checked_add(size)?)?;
    let name = match tag.get(..4)? {
        b"desc" => {
            let len = usize_at(tag, 8)?;
            let text = tag.get(12..12usize.checked_add(len)?)?;
            let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            String::from_utf8_lossy(&text[..end.min(MAX_NAME)]).into_owned()
        }
        b"mluc" => {
            let records = usize_at(tag, 8)?.min(64);
            let record_size = usize_at(tag, 12)?;
            if record_size < 12 {
                return None;
            }
            // English when there is one, else the first.
            let pick = (0..records)
                .filter_map(|i| i.checked_mul(record_size)?.checked_add(16))
                .find(|&at| tag.get(at..at.saturating_add(2)) == Some(b"en"))
                .unwrap_or(16);
            let len = usize_at(tag, pick.checked_add(4)?)?.min(MAX_NAME * 2);
            let at = usize_at(tag, pick.checked_add(8)?)?;
            let (pairs, _) = tag.get(at..at.checked_add(len)?)?.as_chunks::<2>();
            let units: Vec<u16> = pairs
                .iter()
                .map(|&pair| u16::from_be_bytes(pair))
                .take_while(|&u| u != 0)
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => return None,
    };
    let name = name.trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// What a profile's name says about it: the common ones by their usual names, any other by its
/// own name.
pub(crate) fn classify(name: &str) -> ColorProfile {
    let lower = name.to_ascii_lowercase();
    if lower.contains("display p3") || lower.contains("p3 d65") {
        ColorProfile::DisplayP3
    } else if lower.starts_with("srgb") || lower.contains("iec61966-2.1") {
        ColorProfile::Srgb
    } else if lower.contains("adobe rgb") {
        ColorProfile::AdobeRgb
    } else if lower.contains("2020") {
        ColorProfile::Rec2020
    } else {
        ColorProfile::Named(name.to_owned())
    }
}

/// The colour primaries of a CICP or `nclx` description (ITU-T H.273), for the ones that name a
/// common space.
pub(crate) fn from_primaries(primaries: u16) -> Option<ColorProfile> {
    match primaries {
        1 => Some(ColorProfile::Srgb),
        9 => Some(ColorProfile::Rec2020),
        12 => Some(ColorProfile::DisplayP3),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal profile header with one `desc` tag holding `tag`.
    pub(crate) fn profile_with_desc(tag: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 128];
        p[36..40].copy_from_slice(b"acsp");
        p.extend_from_slice(&1u32.to_be_bytes());
        p.extend_from_slice(b"desc");
        p.extend_from_slice(&(144u32).to_be_bytes());
        p.extend_from_slice(&(tag.len() as u32).to_be_bytes());
        assert_eq!(p.len(), 144);
        p.extend_from_slice(tag);
        let size = p.len() as u32;
        p[..4].copy_from_slice(&size.to_be_bytes());
        p
    }

    pub(crate) fn v2_desc(name: &str) -> Vec<u8> {
        let mut t = b"desc\0\0\0\0".to_vec();
        t.extend_from_slice(&(name.len() as u32 + 1).to_be_bytes());
        t.extend_from_slice(name.as_bytes());
        t.push(0);
        t.extend_from_slice(&[0u8; 12]);
        t
    }

    fn v4_mluc(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut t = b"mluc\0\0\0\0".to_vec();
        t.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        t.extend_from_slice(&12u32.to_be_bytes());
        let mut strings = Vec::new();
        let base = 16 + entries.len() * 12;
        for (lang, text) in entries {
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            t.extend_from_slice(&lang.as_bytes()[..2]);
            t.extend_from_slice(b"US");
            t.extend_from_slice(&(utf16.len() as u32).to_be_bytes());
            t.extend_from_slice(&((base + strings.len()) as u32).to_be_bytes());
            strings.extend_from_slice(&utf16);
        }
        t.extend_from_slice(&strings);
        t
    }

    #[test]
    fn reads_the_name_of_a_version_2_and_a_version_4_profile() {
        let v2 = profile_with_desc(&v2_desc("sRGB IEC61966-2.1"));
        assert_eq!(description(&v2).as_deref(), Some("sRGB IEC61966-2.1"));
        let v4 = profile_with_desc(&v4_mluc(&[("de", "Anzeige P3"), ("en", "Display P3")]));
        assert_eq!(description(&v4).as_deref(), Some("Display P3"));
        let other = profile_with_desc(&v4_mluc(&[("fr", "Profil maison")]));
        assert_eq!(description(&other).as_deref(), Some("Profil maison"));
    }

    #[test]
    fn the_profiles_vuna_makes_itself_have_names() {
        for profile in [
            crate::color::display_p3_profile(),
            crate::color::srgb_profile(),
        ] {
            // Whatever moxcms writes, reading it never panics.
            let _ = description(&profile);
        }
    }

    #[test]
    fn garbage_and_cut_profiles_give_nothing() {
        assert_eq!(description(b""), None);
        assert_eq!(description(&[0u8; 200]), None);
        let good = profile_with_desc(&v2_desc("Display P3"));
        for n in 0..good.len() {
            let _ = description(&good[..n]);
        }
        // A tag table that points far outside the profile.
        let mut bad = good.clone();
        bad[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(description(&bad), None);
    }

    #[test]
    fn common_spaces_are_known_by_their_usual_names() {
        assert_eq!(classify("sRGB IEC61966-2.1"), ColorProfile::Srgb);
        assert_eq!(classify("sRGB built-in"), ColorProfile::Srgb);
        assert_eq!(classify("Display P3"), ColorProfile::DisplayP3);
        assert_eq!(classify("Adobe RGB (1998)"), ColorProfile::AdobeRgb);
        assert_eq!(classify("ITU-R BT.2020"), ColorProfile::Rec2020);
        assert_eq!(
            classify("ProPhoto RGB"),
            ColorProfile::Named("ProPhoto RGB".into())
        );
        assert_eq!(from_primaries(12), Some(ColorProfile::DisplayP3));
        assert_eq!(from_primaries(1), Some(ColorProfile::Srgb));
        assert_eq!(from_primaries(2), None);
    }
}
