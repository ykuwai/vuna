//! Names for the audio and subtitle tracks in the settings menu (D-095).
//!
//! The menu shows what a person would call a track: its title when the file gives one, else the
//! language by name, else a plain "Default" or "Track 2". The raw ids and language codes stay in
//! `PlayerState` (and in the MCP output); only the window turns them into words.

use vuna_core::{Track, TrackKind};

/// ISO 639-1 and 639-2 codes (both the bibliographic and the terminology spelling) with the
/// English name, which is also the key the catalogues translate it by (`Strings.track-language`).
const LANGUAGES: &[(&[&str], &str)] = &[
    (&["ja", "jpn"], "Japanese"),
    (&["en", "eng"], "English"),
    (&["zh", "chi", "zho"], "Chinese"),
    (&["ko", "kor"], "Korean"),
    (&["fr", "fre", "fra"], "French"),
    (&["de", "ger", "deu"], "German"),
    (&["es", "spa"], "Spanish"),
    (&["it", "ita"], "Italian"),
    (&["pt", "por"], "Portuguese"),
    (&["ru", "rus"], "Russian"),
    (&["ar", "ara"], "Arabic"),
    (&["hi", "hin"], "Hindi"),
    (&["th", "tha"], "Thai"),
    (&["vi", "vie"], "Vietnamese"),
    (&["id", "ind"], "Indonesian"),
    (&["nl", "dut", "nld"], "Dutch"),
    (&["sv", "swe"], "Swedish"),
    (&["tr", "tur"], "Turkish"),
    (&["pl", "pol"], "Polish"),
    (&["uk", "ukr"], "Ukrainian"),
];

/// What a language tag says about the track.
#[derive(Debug, PartialEq, Eq)]
enum Lang {
    /// Empty, `und` (undetermined) and the like.
    None,
    Known(&'static str),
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
        .find(|(codes, _)| codes.contains(&base.as_str()))
        .map_or_else(
            || Lang::Code(base.to_uppercase()),
            |&(_, en)| Lang::Known(en),
        )
}

/// The words the names are made of, in the language showing.
pub trait Words {
    /// The name of a language, by its English name.
    fn language(&self, english: &str) -> String;
    /// A track with nothing to call it by, alone in its kind.
    fn default_track(&self) -> String;
    fn subtitles(&self) -> String;
    /// The `number`th of several tracks with nothing to call them by.
    fn track(&self, number: usize) -> String;
    fn subtitles_numbered(&self, number: usize) -> String;
}

impl Words for crate::Strings<'_> {
    fn language(&self, english: &str) -> String {
        self.invoke_track_language(english.into()).into()
    }
    fn default_track(&self) -> String {
        self.get_track_default().into()
    }
    fn subtitles(&self) -> String {
        self.get_track_subtitles().into()
    }
    fn track(&self, number: usize) -> String {
        self.invoke_track_number(number as i32).into()
    }
    fn subtitles_numbered(&self, number: usize) -> String {
        self.invoke_subtitles_number(number as i32).into()
    }
}

/// The menu labels of `tracks`, all of one kind, in order. `external_mark` is added to tracks
/// loaded from a separate file.
pub fn track_names(tracks: &[&Track], words: &dyn Words, external_mark: &str) -> Vec<String> {
    let base: Vec<String> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| base_name(t, i + 1, tracks.len(), words))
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

fn base_name(t: &Track, number: usize, count: usize, words: &dyn Words) -> String {
    if let Some(title) = t.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return title.to_owned();
    }
    match t.language.as_deref().map_or(Lang::None, language) {
        Lang::Known(english) => words.language(english),
        Lang::Code(code) => code,
        Lang::None => unnamed(t.kind, number, count, words),
    }
}

/// A track with nothing to call it by: "Default" when it is the only one, else its number.
fn unnamed(kind: TrackKind, number: usize, count: usize, words: &dyn Words) -> String {
    let single = count <= 1;
    match (kind, single) {
        (TrackKind::Subtitle, true) => words.subtitles(),
        (TrackKind::Subtitle, false) => words.subtitles_numbered(number),
        (_, true) => words.default_track(),
        (_, false) => words.track(number),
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
            file: None,
            ff_index: None,
        }
    }
    /// The words of the two languages these tests read, Japanese or English.
    struct Fixed(bool);

    impl Words for Fixed {
        fn language(&self, english: &str) -> String {
            let ja = match english {
                "Japanese" => "日本語",
                "English" => "英語",
                "Chinese" => "中国語",
                "German" => "ドイツ語",
                "Korean" => "韓国語",
                other => other,
            };
            (if self.0 { ja } else { english }).to_owned()
        }
        fn default_track(&self) -> String {
            (if self.0 { "標準" } else { "Default" }).to_owned()
        }
        fn subtitles(&self) -> String {
            (if self.0 { "字幕" } else { "Subtitles" }).to_owned()
        }
        fn track(&self, number: usize) -> String {
            format!("{} {number}", if self.0 { "音声" } else { "Track" })
        }
        fn subtitles_numbered(&self, number: usize) -> String {
            format!("{} {number}", self.subtitles())
        }
    }

    fn names(tracks: &[Track], japanese: bool) -> Vec<String> {
        let refs: Vec<&Track> = tracks.iter().collect();
        track_names(&refs, &Fixed(japanese), "file")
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
