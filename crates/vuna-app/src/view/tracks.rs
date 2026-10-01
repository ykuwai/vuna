//! Names for the audio and subtitle tracks in the settings menu (D-095).
//!
//! The menu shows what a person would call a track: its title when the file gives one, else the
//! language by name, else a plain "Default" or "Track 2". The raw ids and language codes stay in
//! `PlayerState` (and in the MCP output); only the window turns them into words.

use vuna_core::{Track, TrackKind};

/// ISO 639-1 and 639-2 codes (both the bibliographic and the terminology spelling) with the
/// name in Japanese and in English.
const LANGUAGES: &[(&[&str], &str, &str)] = &[
    (&["ja", "jpn"], "日本語", "Japanese"),
    (&["en", "eng"], "英語", "English"),
    (&["zh", "chi", "zho"], "中国語", "Chinese"),
    (&["ko", "kor"], "韓国語", "Korean"),
    (&["fr", "fre", "fra"], "フランス語", "French"),
    (&["de", "ger", "deu"], "ドイツ語", "German"),
    (&["es", "spa"], "スペイン語", "Spanish"),
    (&["it", "ita"], "イタリア語", "Italian"),
    (&["pt", "por"], "ポルトガル語", "Portuguese"),
    (&["ru", "rus"], "ロシア語", "Russian"),
    (&["ar", "ara"], "アラビア語", "Arabic"),
    (&["hi", "hin"], "ヒンディー語", "Hindi"),
    (&["th", "tha"], "タイ語", "Thai"),
    (&["vi", "vie"], "ベトナム語", "Vietnamese"),
    (&["id", "ind"], "インドネシア語", "Indonesian"),
    (&["nl", "dut", "nld"], "オランダ語", "Dutch"),
    (&["sv", "swe"], "スウェーデン語", "Swedish"),
    (&["tr", "tur"], "トルコ語", "Turkish"),
    (&["pl", "pol"], "ポーランド語", "Polish"),
    (&["uk", "ukr"], "ウクライナ語", "Ukrainian"),
];

/// What a language tag says about the track.
#[derive(Debug, PartialEq, Eq)]
enum Lang {
    /// Empty, `und` (undetermined) and the like.
    None,
    Known(&'static str, &'static str),
    /// A code the table does not have, upper-cased.
    Code(String),
}

fn language(tag: &str) -> Lang {
    // "ja-JP" and "pt_BR" name the language by what comes before the region.
    let base = tag
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    if matches!(base.as_str(), "" | "und" | "mis" | "zxx") {
        return Lang::None;
    }
    LANGUAGES
        .iter()
        .find(|(codes, _, _)| codes.contains(&base.as_str()))
        .map_or_else(
            || Lang::Code(base.to_uppercase()),
            |&(_, ja, en)| Lang::Known(ja, en),
        )
}

/// The menu labels of `tracks`, all of one kind, in order. `external_mark` is added to tracks
/// loaded from a separate file.
pub fn track_names(tracks: &[&Track], japanese: bool, external_mark: &str) -> Vec<String> {
    let base: Vec<String> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| base_name(t, i + 1, tracks.len(), japanese))
        .collect();
    base.iter()
        .enumerate()
        .zip(tracks)
        .map(|((i, name), t)| {
            let mut label = name.clone();
            // Two tracks that would read the same (two Japanese ones) are told apart by number.
            if base.iter().filter(|n| *n == name).count() > 1 {
                let nth = base[..=i].iter().filter(|n| *n == name).count();
                label.push_str(&format!(" {nth}"));
            }
            if t.external && !external_mark.is_empty() {
                label.push_str(" · ");
                label.push_str(external_mark);
            }
            label
        })
        .collect()
}

fn base_name(t: &Track, number: usize, count: usize, japanese: bool) -> String {
    if let Some(title) = t.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return title.to_owned();
    }
    match t.language.as_deref().map_or(Lang::None, language) {
        Lang::Known(ja, en) => (if japanese { ja } else { en }).to_owned(),
        Lang::Code(code) => code,
        Lang::None => unnamed(t.kind, number, count, japanese),
    }
}

/// A track with nothing to call it by: "Default" when it is the only one, else its number.
fn unnamed(kind: TrackKind, number: usize, count: usize, japanese: bool) -> String {
    let single = count <= 1;
    match (kind, single, japanese) {
        (TrackKind::Subtitle, true, true) => "字幕".to_owned(),
        (TrackKind::Subtitle, true, false) => "Subtitles".to_owned(),
        (TrackKind::Subtitle, false, true) => format!("字幕 {number}"),
        (TrackKind::Subtitle, false, false) => format!("Subtitles {number}"),
        (_, true, true) => "標準".to_owned(),
        (_, true, false) => "Default".to_owned(),
        (_, false, true) => format!("音声 {number}"),
        (_, false, false) => format!("Track {number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, kind: TrackKind, title: Option<&str>, lang: Option<&str>) -> Track {
        Track {
            id,
            kind,
            title: title.map(str::to_owned),
            language: lang.map(str::to_owned),
            codec: None,
            external: false,
            selected: false,
        }
    }
    fn names(tracks: &[Track], japanese: bool) -> Vec<String> {
        let refs: Vec<&Track> = tracks.iter().collect();
        track_names(&refs, japanese, "file")
    }
    fn audio(title: Option<&str>, lang: Option<&str>) -> Track {
        track(1, TrackKind::Audio, title, lang)
    }

    #[test]
    fn single_track_without_language_is_default() {
        assert_eq!(names(&[audio(None, None)], true), ["標準"]);
        assert_eq!(names(&[audio(None, None)], false), ["Default"]);
    }

    #[test]
    fn several_tracks_without_language_are_numbered() {
        let t = [
            audio(None, None),
            audio(None, None),
            audio(None, Some("und")),
        ];
        assert_eq!(names(&t, true), ["音声 1", "音声 2", "音声 3"]);
        assert_eq!(names(&t, false), ["Track 1", "Track 2", "Track 3"]);
    }

    #[test]
    fn language_codes_become_names_in_the_ui_language() {
        for code in ["ja", "jpn", "JA", "ja-JP", " jpn "] {
            assert_eq!(
                names(&[audio(None, Some(code))], true),
                ["日本語"],
                "{code}"
            );
            assert_eq!(
                names(&[audio(None, Some(code))], false),
                ["Japanese"],
                "{code}"
            );
        }
        for code in ["zh", "chi", "zho", "zh-Hans"] {
            assert_eq!(
                names(&[audio(None, Some(code))], true),
                ["中国語"],
                "{code}"
            );
        }
        assert_eq!(names(&[audio(None, Some("fre"))], false), ["French"]);
        assert_eq!(names(&[audio(None, Some("deu"))], true), ["ドイツ語"]);
        assert_eq!(names(&[audio(None, Some("kor"))], true), ["韓国語"]);
    }

    #[test]
    fn a_single_track_with_a_language_uses_the_name_not_default() {
        assert_eq!(names(&[audio(None, Some("eng"))], true), ["英語"]);
    }

    #[test]
    fn title_wins_over_language() {
        let t = [
            audio(Some("Commentary"), Some("eng")),
            audio(None, Some("jpn")),
        ];
        assert_eq!(names(&t, true), ["Commentary", "日本語"]);
        assert_eq!(names(&[audio(Some("  Stereo  "), None)], true), ["Stereo"]);
    }

    #[test]
    fn unknown_codes_fall_back_to_the_upper_case_code() {
        assert_eq!(names(&[audio(None, Some("tlh"))], true), ["TLH"]);
        assert_eq!(names(&[audio(None, Some("xx-YY"))], false), ["XX"]);
    }

    #[test]
    fn und_and_empty_strings_count_as_no_information() {
        for tag in ["und", "UND", "", "  ", "-", "mis", "zxx"] {
            assert_eq!(names(&[audio(None, Some(tag))], true), ["標準"], "{tag:?}");
        }
        // An empty title is no title.
        assert_eq!(names(&[audio(Some(""), Some("eng"))], false), ["English"]);
        assert_eq!(names(&[audio(Some("  "), None)], false), ["Default"]);
    }

    #[test]
    fn identical_names_get_a_number() {
        let t = [
            audio(None, Some("jpn")),
            audio(None, Some("eng")),
            audio(None, Some("ja")),
        ];
        assert_eq!(names(&t, true), ["日本語 1", "英語", "日本語 2"]);
    }

    #[test]
    fn subtitles_follow_the_same_rules() {
        let sub = |lang| track(1, TrackKind::Subtitle, None, lang);
        assert_eq!(names(&[sub(None)], true), ["字幕"]);
        assert_eq!(names(&[sub(None)], false), ["Subtitles"]);
        assert_eq!(names(&[sub(None), sub(None)], true), ["字幕 1", "字幕 2"]);
        assert_eq!(
            names(&[sub(Some("jpn")), sub(Some("eng"))], false),
            ["Japanese", "English"]
        );
    }

    #[test]
    fn external_files_are_marked() {
        let mut t = audio(None, Some("jpn"));
        t.external = true;
        assert_eq!(names(&[t], true), ["日本語 · file"]);
    }
}
