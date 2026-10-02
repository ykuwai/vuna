//! ICC profile to sRGB conversion with `moxcms` (pure Rust).

use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use crate::resize::Channels;

/// Colours that show whether a profile is, for practical purposes, sRGB: grey steps and the
/// saturated primaries and secondaries.
const PROBES: [[u8; 4]; 10] = [
    [0, 0, 0, 255],
    [64, 64, 64, 255],
    [128, 128, 128, 255],
    [220, 220, 220, 255],
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
    [0, 255, 255, 255],
    [200, 120, 40, 255],
];

/// Largest per colour difference, after conversion, at which a profile still counts as sRGB.
const SRGB_TOLERANCE: u8 = 2;

/// Rows of pixels converted per call, to bound the scratch memory.
const CHUNK_PIXELS: usize = 1 << 18;

/// Converts 8 bit pixels tagged with the ICC profile `icc`
/// to sRGB, in place. Returns whether the pixels changed. A profile that is not an RGB profile,
/// cannot be parsed, or is sRGB already leaves the pixels alone (and returns false): a colour
/// problem never fails a decode.
pub(crate) fn to_srgb(pixels: &mut [u8], icc: &[u8], channels: Channels) -> bool {
    convert(pixels, icc, channels).unwrap_or(false)
}

fn convert(pixels: &mut [u8], icc: &[u8], channels: Channels) -> Option<bool> {
    let layout = match channels {
        Channels::Rgb => Layout::Rgb,
        Channels::Rgba { .. } => Layout::Rgba,
    };
    let source = ColorProfile::new_from_slice(icc).ok()?;
    if source.color_space != DataColorSpace::Rgb {
        return None;
    }
    let srgb = ColorProfile::new_srgb();
    let transform = source
        .create_transform_8bit(layout, &srgb, layout, TransformOptions::default())
        .ok()?;

    let step = channels.bytes();
    let probes: Vec<u8> = PROBES
        .iter()
        .flat_map(|p| p[..step].iter().copied())
        .collect();
    let mut converted = vec![0u8; probes.len()];
    transform.transform(&probes, &mut converted).ok()?;
    if probes
        .iter()
        .zip(&converted)
        .all(|(a, b)| a.abs_diff(*b) <= SRGB_TOLERANCE)
    {
        return Some(false);
    }

    let mut scratch = vec![0u8; CHUNK_PIXELS.min(pixels.len() / step).max(1) * step];
    for chunk in pixels.chunks_mut(CHUNK_PIXELS * step) {
        let out = &mut scratch[..chunk.len()];
        transform.transform(chunk, out).ok()?;
        chunk.copy_from_slice(out);
    }
    Some(true)
}

#[cfg(test)]
pub(crate) fn display_p3_profile() -> Vec<u8> {
    ColorProfile::new_display_p3().encode().expect("encode P3")
}

#[cfg(test)]
pub(crate) fn srgb_profile() -> Vec<u8> {
    ColorProfile::new_srgb().encode().expect("encode sRGB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_p3_green_becomes_a_more_saturated_srgb_value() {
        // The P3 primary green is outside sRGB, so it clips to full green and gains negative
        // red and blue, which clip to zero; a mid grey stays put.
        let mut px = [0u8, 255, 0, 255, 128, 128, 128, 255, 255, 0, 0, 200];
        assert!(to_srgb(
            &mut px,
            &display_p3_profile(),
            Channels::Rgba { transparent: true }
        ));
        assert!(
            px[0] <= 2 && px[1] >= 253 && px[2] <= 2,
            "green: {:?}",
            &px[..4]
        );
        assert!(px[4].abs_diff(128) <= 2 && px[5].abs_diff(128) <= 2 && px[6].abs_diff(128) <= 2);
        assert_eq!(px[3], 255);
        // P3 red (255,0,0) is outside sRGB too and stays at the red corner; alpha is kept.
        assert!(px[8] >= 253 && px[9] <= 2 && px[10] <= 2);
        assert_eq!(px[11], 200);
    }

    #[test]
    fn a_mid_p3_colour_changes_by_a_visible_amount() {
        // P3 (200, 100, 50) is a brownish orange; in sRGB it must be more saturated, so red
        // goes up and blue goes down.
        let mut px = [200u8, 100, 50, 255];
        assert!(to_srgb(
            &mut px,
            &display_p3_profile(),
            Channels::Rgba { transparent: true }
        ));
        assert!(px[0] > 205, "red {}", px[0]);
        assert!(px[2] < 45, "blue {}", px[2]);
    }

    #[test]
    fn rgb_layout_converts_the_same_way() {
        let mut px = [0u8, 255, 0, 128, 128, 128];
        assert!(to_srgb(&mut px, &display_p3_profile(), Channels::Rgb));
        assert!(px[0] <= 2 && px[1] >= 253 && px[2] <= 2);
        assert!(px[3].abs_diff(128) <= 2);
    }

    #[test]
    fn an_srgb_profile_leaves_the_pixels_alone() {
        let mut px = [200u8, 100, 50, 255, 1, 2, 3, 4];
        let before = px;
        assert!(!to_srgb(
            &mut px,
            &srgb_profile(),
            Channels::Rgba { transparent: true }
        ));
        assert_eq!(px, before);
    }

    #[test]
    fn garbage_profiles_are_ignored() {
        let mut px = [200u8, 100, 50, 255];
        assert!(!to_srgb(
            &mut px,
            b"definitely not an icc profile",
            Channels::Rgba { transparent: true }
        ));
        assert!(!to_srgb(&mut px, &[], Channels::Rgba { transparent: true }));
        assert_eq!(px, [200, 100, 50, 255]);
    }
}
