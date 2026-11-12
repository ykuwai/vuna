//! SubRip (`.srt`), the subtitle format every player reads.

use crate::segment::Cue;
use std::fmt::Write;

/// `cues` as SubRip text (UTF-8, numbered from 1).
pub fn to_srt(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (i, c) in cues.iter().enumerate() {
        let _ = write!(
            out,
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            stamp(c.start),
            stamp(c.end),
            c.text
        );
    }
    out
}

/// `HH:MM:SS,mmm`.
fn stamp(secs: f64) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_numbered_and_timed() {
        let s = to_srt(&[
            Cue {
                start: 0.5,
                end: 2.0,
                text: "こんにちは。".into(),
            },
            Cue {
                start: 3661.2345,
                end: 3662.0,
                text: "one\ntwo".into(),
            },
        ]);
        assert_eq!(
            s,
            "1\n00:00:00,500 --> 00:00:02,000\nこんにちは。\n\n\
             2\n01:01:01,235 --> 01:01:02,000\none\ntwo\n\n"
        );
    }
}
