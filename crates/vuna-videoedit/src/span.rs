//! Time ranges `(from, to)`, seconds: joined and cut.

/// `ranges` sorted, those that overlap or come within `gap` of each other joined.
pub(crate) fn merge(mut ranges: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 + gap => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// `spans` minus the union of `holes` (both any order), the pieces shorter than `min` left out.
pub(crate) fn subtract(spans: &[(f64, f64)], holes: &[(f64, f64)], min: f64) -> Vec<(f64, f64)> {
    let holes = merge(holes.iter().copied().filter(|h| h.1 > h.0).collect(), 0.0);
    let mut out = Vec::new();
    for &(a, b) in spans {
        let mut start = a;
        for &(h0, h1) in &holes {
            if h1 <= start || h0 >= b {
                continue;
            }
            if h0 > start {
                out.push((start, h0.min(b)));
            }
            start = start.max(h1);
            if start >= b {
                break;
            }
        }
        if start < b {
            out.push((start, b));
        }
    }
    out.retain(|(a, b)| b - a >= min);
    out
}

/// Whether `[a0, a1)` and `[b0, b1)` share more than a hair.
pub(crate) fn overlaps(a: (f64, f64), b: (f64, f64)) -> bool {
    a.0 < b.1 - 1e-9 && a.1 > b.0 + 1e-9
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_join_where_they_overlap_or_touch() {
        assert_eq!(
            merge(vec![(6.0, 7.0), (1.0, 3.0), (2.0, 4.0)], 0.0),
            vec![(1.0, 4.0), (6.0, 7.0)]
        );
        assert_eq!(merge(vec![(0.0, 1.0), (1.0, 2.0)], 0.0), vec![(0.0, 2.0)]);
        assert_eq!(
            merge(vec![(0.0, 1.0), (1.0000005, 2.0)], 1e-6),
            vec![(0.0, 2.0)]
        );
        assert!(merge(Vec::new(), 0.0).is_empty());
    }

    #[test]
    fn subtraction_cuts_holes_out_of_spans() {
        let min = 0.001;
        assert_eq!(subtract(&[(0.0, 10.0)], &[], min), vec![(0.0, 10.0)]);
        assert_eq!(
            subtract(&[(0.0, 10.0)], &[(6.0, 8.0), (2.0, 3.0)], min),
            vec![(0.0, 2.0), (3.0, 6.0), (8.0, 10.0)]
        );
        // Overlapping holes, holes over the ends, a hole that covers everything.
        assert_eq!(
            subtract(
                &[(0.0, 10.0)],
                &[(2.0, 5.0), (4.0, 6.0), (-1.0, 1.0), (9.0, 12.0)],
                min
            ),
            vec![(1.0, 2.0), (6.0, 9.0)]
        );
        assert!(subtract(&[(3.0, 4.0)], &[(0.0, 10.0)], min).is_empty());
    }

    #[test]
    fn overlapping_needs_more_than_a_touch() {
        assert!(overlaps((0.0, 2.0), (1.0, 3.0)));
        assert!(!overlaps((0.0, 1.0), (1.0, 3.0)));
        assert!(!overlaps((2.0, 3.0), (0.0, 1.0)));
    }
}
