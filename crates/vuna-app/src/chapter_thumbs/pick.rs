//! Choosing a chapter's start frame that is not black. A chapter that starts in a fade, after a
//! cut to black or at the head of a clip begins with frames that say nothing about it, so a
//! frame that is too dark is replaced by one a little later in the chapter.

/// A frame whose average brightness (0 to 255) is below this is too dark to show.
const DARK_BELOW: f32 = 45.0;

/// A replacement this bright is taken at once; a dimmer one is kept only if no later one is
/// brighter (a frame in the middle of a fade is not a good picture of the chapter).
const GOOD_FROM: f32 = 70.0;

/// How far into the chapter, in seconds, the frames to try instead are.
const OFFSETS: [f64; 5] = [0.5, 1.0, 2.0, 3.5, 5.0];

/// The latest a replacement may be taken before the end of its chapter.
const END_MARGIN: f64 = 0.25;

/// Average brightness of RGBA pixels, 0 to 255 (Rec. 601 weights). Empty is 0.
pub fn mean_luma(rgba: &[u8]) -> f32 {
    let (pixels, _) = rgba.as_chunks::<4>();
    if pixels.is_empty() {
        return 0.0;
    }
    let sum: u64 = pixels
        .iter()
        .map(|p| 299 * u64::from(p[0]) + 587 * u64::from(p[1]) + 114 * u64::from(p[2]))
        .sum();
    (sum as f64 / 1000.0 / pixels.len() as f64) as f32
}

pub fn is_dark(luma: f32) -> bool {
    luma < DARK_BELOW
}

/// Bright enough to stop looking.
pub fn is_good(luma: f32) -> bool {
    luma >= GOOD_FROM
}

/// The moments, in seconds and in the order to try them, to take a frame from when the one at
/// the start of a chapter is dark. They lie inside the chapter, which ends at `end` (`None` for
/// the last one, whose frames are only taken a few seconds in).
pub fn retry_times(start: f64, end: Option<f64>) -> Vec<f64> {
    let last = end.map_or(f64::INFINITY, |e| e - END_MARGIN);
    OFFSETS
        .iter()
        .map(|o| start + o)
        .take_while(|t| *t < last)
        .collect()
}

/// The frame to keep out of those tried, given their brightness: the first one that is good,
/// else the brightest (a video that is dark all through still gets its best frame).
pub fn choose(lumas: &[f32]) -> Option<usize> {
    lumas.iter().position(|l| is_good(*l)).or_else(|| {
        lumas
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(value: u8, pixels: usize) -> Vec<u8> {
        [value, value, value, 255].repeat(pixels)
    }

    #[test]
    fn luma_is_the_weighted_average() {
        assert_eq!(mean_luma(&[]), 0.0);
        assert_eq!(mean_luma(&flat(0, 10)), 0.0);
        assert!((mean_luma(&flat(255, 10)) - 255.0).abs() < 0.01);
        let mut half = flat(0, 5);
        half.extend(flat(200, 5));
        assert!((mean_luma(&half) - 100.0).abs() < 0.01);
        // Green counts for more than blue.
        assert!(mean_luma(&[0, 255, 0, 255]) > mean_luma(&[0, 0, 255, 255]));
    }

    #[test]
    fn black_and_near_black_are_dark_and_ordinary_pictures_are_not() {
        assert!(is_dark(mean_luma(&flat(0, 4))));
        assert!(is_dark(mean_luma(&flat(12, 4))));
        assert!(!is_dark(mean_luma(&flat(60, 4))));
        assert!(is_dark(mean_luma(&flat(40, 4))));
    }

    #[test]
    fn replacements_stay_inside_the_chapter() {
        assert_eq!(
            retry_times(10.0, Some(30.0)),
            [10.5, 11.0, 12.0, 13.5, 15.0]
        );
        assert_eq!(retry_times(10.0, Some(11.6)), [10.5, 11.0]);
        assert_eq!(retry_times(10.0, Some(10.5)), Vec::<f64>::new());
        assert_eq!(retry_times(0.0, None), [0.5, 1.0, 2.0, 3.5, 5.0]);
    }

    #[test]
    fn the_first_bright_frame_wins_else_the_brightest() {
        assert_eq!(choose(&[0.0, 5.0, 80.0, 120.0]), Some(2));
        assert_eq!(choose(&[90.0, 5.0]), Some(0));
        assert_eq!(choose(&[3.0, 20.0, 9.0]), Some(1));
        // A frame in a fade (50) is passed over for a brighter one that comes later.
        assert_eq!(choose(&[2.0, 50.0, 100.0]), Some(2));
        assert_eq!(choose(&[2.0, 50.0, 60.0, 55.0]), Some(2));
        assert_eq!(choose(&[]), None);
    }
}
