//! The loudness mpv reports for the generated visual (D-083): the `astats` filter the player
//! puts on an audio tab (`vuna_player::Player::set_audio_view`) writes the RMS level of each window of sound into the filter's metadata, which
//! the player reads as text. This turns that text into a number for
//! [`crate::mood::LevelSmoother`].

/// The metadata key of the overall RMS level, in dBFS.
pub const RMS_KEY: &str = "lavfi.astats.Overall.RMS_level";

/// The RMS level in dBFS from the value of `af-metadata/<label>` (or of the key itself): a
/// number, `-inf` for silence (as `f32::NEG_INFINITY`), `None` when there is none.
///
/// mpv gives the whole metadata of the filter as JSON when a map is read as a string, other
/// paths give `key=value` pairs (one per line or separated by commas), and the bare value comes
/// when the key is asked for directly: all three are read.
pub fn parse_rms_dbfs(text: &str) -> Option<f32> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let value = if text.contains(['=', ':']) {
        text.split(['\n', ',', '{', '}'])
            .filter_map(|pair| pair.split_once(['=', ':']))
            .find(|(k, _)| k.trim().trim_matches('"') == RMS_KEY)
            .map(|(_, v)| v.trim().trim_matches('"'))?
    } else {
        text
    };
    number(value)
}

fn number(value: &str) -> Option<f32> {
    match value.to_ascii_lowercase().as_str() {
        "-inf" | "-infinity" => Some(f32::NEG_INFINITY),
        "inf" | "nan" | "" => None,
        v => v.parse::<f32>().ok().filter(|n| n.is_finite()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rms_level_is_read_from_whatever_form_mpv_gives() {
        assert_eq!(parse_rms_dbfs("-18.25"), Some(-18.25));
        assert_eq!(parse_rms_dbfs(" -6 \n"), Some(-6.0));
        assert_eq!(parse_rms_dbfs("-inf"), Some(f32::NEG_INFINITY));
        assert_eq!(
            parse_rms_dbfs("lavfi.astats.Overall.RMS_level=-21.5"),
            Some(-21.5)
        );
        assert_eq!(
            parse_rms_dbfs(
                "lavfi.astats.Overall.Peak_level=-3.0\nlavfi.astats.Overall.RMS_level=-30.1\n"
            ),
            Some(-30.1)
        );
        assert_eq!(
            parse_rms_dbfs(
                "lavfi.astats.Overall.Peak_level=-1,lavfi.astats.Overall.RMS_level=-inf"
            ),
            Some(f32::NEG_INFINITY)
        );
        assert_eq!(
            parse_rms_dbfs(r#"{"lavfi.astats.Overall.RMS_level":"-12.0"}"#),
            Some(-12.0)
        );
    }

    #[test]
    fn nothing_to_read_is_no_level() {
        assert_eq!(parse_rms_dbfs(""), None);
        assert_eq!(parse_rms_dbfs("   "), None);
        assert_eq!(parse_rms_dbfs("nan"), None);
        assert_eq!(parse_rms_dbfs("garbage"), None);
        assert_eq!(parse_rms_dbfs("lavfi.astats.Overall.Peak_level=-3.0"), None);
    }
}
