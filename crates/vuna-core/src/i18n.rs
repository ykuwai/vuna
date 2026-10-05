//! The languages of the interface: the one table the app, `cargo xtask i18n` and the tests share.
//!
//! A language is a row of [`LANGUAGES`]. The row that matters for the user is `enabled`: only an
//! enabled language is offered in Settings and picked from the operating system's locale. A row
//! with `enabled: false` is a candidate (its metadata is known, its translation is not ready), so
//! adding a language is: `cargo xtask i18n add <code>`, translate, flip `enabled` (see
//! `docs/translating.md`).
//!
//! The text itself is not here. It lives in `locales/<code>/LC_MESSAGES/vuna-app.po`, which Slint
//! bundles into the binary; `code` is the name of that folder, and the string Slint's
//! `select_bundled_translation` takes. English is the language of the source (the `msgid`s) and has
//! no `.po`.

/// The script a language is written in, which tells what font has to cover it. The bundled font
/// (Inter) covers Latin, Cyrillic, Greek and Vietnamese; every other script is drawn with a system
/// font that Slint finds by itself (see `docs/translating.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Latin,
    Cyrillic,
    Han,
    Hangul,
    Arabic,
    Devanagari,
    Thai,
}

impl Script {
    /// Whether the font that ships with the app has the letters of this script.
    pub fn bundled_font_covers(self) -> bool {
        matches!(self, Script::Latin | Script::Cyrillic)
    }
}

/// One language of the interface.
#[derive(Debug, Clone, Copy)]
pub struct Language {
    /// The name of the folder under `locales/`, and what is stored in the settings. A BCP 47 tag:
    /// `ja`, `es`, `pt-BR`, `zh-Hans`.
    pub code: &'static str,
    /// The name in the language itself, as the picker shows it.
    pub native_name: &'static str,
    /// The name in English, for the tools and the guide.
    pub english_name: &'static str,
    pub script: Script,
    /// The text runs from right to left. Slint draws such text correctly but does not mirror the
    /// layout, so a right to left language stays disabled until it does (see
    /// [`LAYOUT_MIRRORING`]).
    pub rtl: bool,
    /// The `Plural-Forms` header of the `.po`.
    pub plural_forms: &'static str,
    /// Offered in Settings and picked from the system's locale.
    pub enabled: bool,
}

/// Whether the toolkit can mirror a layout for a right to left language. Slint 1.18 cannot.
pub const LAYOUT_MIRRORING: bool = false;

const ONE: &str = "nplurals=1; plural=0;";
const GERMANIC: &str = "nplurals=2; plural=(n != 1);";
const FRENCH: &str = "nplurals=2; plural=(n > 1);";
const EAST_SLAVIC: &str = "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);";
const POLISH: &str =
    "nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);";
const ARABIC: &str = "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);";

const fn lang(
    code: &'static str,
    native_name: &'static str,
    english_name: &'static str,
    script: Script,
    plural_forms: &'static str,
    enabled: bool,
) -> Language {
    Language {
        code,
        native_name,
        english_name,
        script,
        rtl: false,
        plural_forms,
        enabled,
    }
}

const fn rtl(mut language: Language) -> Language {
    language.rtl = true;
    language
}

/// Every language the app knows, English first. The order is the order of the picker. To add one,
/// run `cargo xtask i18n add <code>`; it asks for a row here with `enabled: false`.
pub const LANGUAGES: &[Language] = &[
    lang("en", "English", "English", Script::Latin, GERMANIC, true),
    lang("ja", "日本語", "Japanese", Script::Han, ONE, true),
    // Candidates. Each is switched on when its translation is done and a native speaker checked it.
    lang("es", "Español", "Spanish", Script::Latin, GERMANIC, false),
    lang("fr", "Français", "French", Script::Latin, FRENCH, false),
    lang("de", "Deutsch", "German", Script::Latin, GERMANIC, false),
    lang("it", "Italiano", "Italian", Script::Latin, GERMANIC, false),
    lang(
        "pt-BR",
        "Português (Brasil)",
        "Portuguese (Brazil)",
        Script::Latin,
        FRENCH,
        false,
    ),
    lang("nl", "Nederlands", "Dutch", Script::Latin, GERMANIC, false),
    lang("pl", "Polski", "Polish", Script::Latin, POLISH, false),
    lang("tr", "Türkçe", "Turkish", Script::Latin, GERMANIC, false),
    lang("vi", "Tiếng Việt", "Vietnamese", Script::Latin, ONE, false),
    lang(
        "id",
        "Bahasa Indonesia",
        "Indonesian",
        Script::Latin,
        ONE,
        false,
    ),
    lang(
        "ru",
        "Русский",
        "Russian",
        Script::Cyrillic,
        EAST_SLAVIC,
        false,
    ),
    lang(
        "uk",
        "Українська",
        "Ukrainian",
        Script::Cyrillic,
        EAST_SLAVIC,
        false,
    ),
    lang("ko", "한국어", "Korean", Script::Hangul, ONE, false),
    lang(
        "zh-Hans",
        "中文（简体）",
        "Chinese (Simplified)",
        Script::Han,
        ONE,
        false,
    ),
    lang(
        "zh-Hant",
        "中文（繁體）",
        "Chinese (Traditional)",
        Script::Han,
        ONE,
        false,
    ),
    lang("hi", "हिन्दी", "Hindi", Script::Devanagari, GERMANIC, false),
    lang("th", "ไทย", "Thai", Script::Thai, ONE, false),
    rtl(lang(
        "ar",
        "العربية",
        "Arabic",
        Script::Arabic,
        ARABIC,
        false,
    )),
];

/// The language of the source texts, which is what an untranslated text shows.
pub const SOURCE: &Language = &LANGUAGES[0];

impl Language {
    /// The row for `code`, enabled or not.
    pub fn find(code: &str) -> Option<&'static Language> {
        LANGUAGES.iter().find(|l| l.code == code)
    }

    /// The language the user can choose in Settings (and Automatic can arrive at).
    pub fn find_enabled(code: &str) -> Option<&'static Language> {
        Self::find(code).filter(|l| l.enabled)
    }

    /// The languages Settings offers, in order.
    pub fn enabled() -> impl Iterator<Item = &'static Language> {
        LANGUAGES.iter().filter(|l| l.enabled)
    }

    /// The string for Slint's `select_bundled_translation`: English is the empty string.
    pub fn bundle_name(&self) -> &'static str {
        if self.code == SOURCE.code {
            ""
        } else {
            self.code
        }
    }

    /// The first subtag: `zh` of `zh-Hans`.
    pub fn primary(&self) -> &'static str {
        primary(self.code)
    }
}

fn primary(tag: &str) -> &str {
    tag.split('-').next().unwrap_or(tag)
}

/// What a language setting asks for: the language to follow the system for, or one of them.
pub fn resolve(setting: &str, system_locales: &[String]) -> &'static Language {
    match Language::find_enabled(setting) {
        Some(language) => language,
        // Empty is Automatic. A code this build does not have (a language a newer vuna had, or one
        // not enabled yet) is Automatic too, so one setting never breaks the interface.
        None => from_system(system_locales),
    }
}

/// The first of the system's preferred locales (most preferred first) that an enabled language
/// serves. English when none does.
pub fn from_system(system_locales: &[String]) -> &'static Language {
    system_locales
        .iter()
        .find_map(|tag| match_locale(tag))
        .unwrap_or(SOURCE)
}

/// The enabled language that serves a locale tag as an operating system writes it (`ja_JP.UTF-8`,
/// `ja-JP`, `zh-Hant-TW`, `pt_BR@euro`). The more exact match wins (`pt-BR` before `pt`), then any
/// enabled language of the same primary language (`pt-PT` gets Brazilian Portuguese when that is
/// the one there is). Chinese is told apart by script, or by region when the script is missing.
pub fn match_locale(tag: &str) -> Option<&'static Language> {
    match_among(tag, |l| l.enabled)
}

/// [`match_locale`] over the rows that `allowed` accepts.
fn match_among(tag: &str, allowed: impl Fn(&Language) -> bool) -> Option<&'static Language> {
    let candidates = || LANGUAGES.iter().filter(|l| allowed(l));
    let tag = tag.split(['.', '@']).next().unwrap_or(tag);
    let parts: Vec<&str> = tag.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let lang = parts.first()?.to_ascii_lowercase();
    if lang == "c" || lang == "posix" {
        return None;
    }
    let script = parts
        .iter()
        .skip(1)
        .find(|p| p.len() == 4 && p.chars().all(|c| c.is_ascii_alphabetic()));
    let region = parts
        .iter()
        .skip(1)
        .find(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()));
    let mut wanted: Vec<String> = Vec::new();
    if lang == "zh" {
        let traditional = match (script, region) {
            (Some(s), _) => s.eq_ignore_ascii_case("hant"),
            (None, Some(r)) => ["tw", "hk", "mo"].iter().any(|t| r.eq_ignore_ascii_case(t)),
            (None, None) => false,
        };
        wanted.push(if traditional { "zh-Hant" } else { "zh-Hans" }.to_owned());
    }
    if let Some(r) = region {
        wanted.push(format!("{lang}-{}", r.to_ascii_uppercase()));
    }
    wanted.push(lang.clone());
    let exact = wanted
        .iter()
        .find_map(|w| candidates().find(|l| l.code.eq_ignore_ascii_case(w)));
    exact.or_else(|| {
        // Chinese never falls back to the other script: Simplified text is not Traditional.
        (lang != "zh")
            .then(|| candidates().find(|l| l.primary().eq_ignore_ascii_case(&lang)))
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locales(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn codes_are_unique_and_english_comes_first() {
        assert_eq!(SOURCE.code, "en");
        assert!(SOURCE.enabled);
        for (i, l) in LANGUAGES.iter().enumerate() {
            assert!(!l.code.is_empty() && l.code.is_ascii());
            assert!(
                LANGUAGES[..i]
                    .iter()
                    .all(|o| !o.code.eq_ignore_ascii_case(l.code)),
                "{} is listed twice",
                l.code
            );
        }
    }

    #[test]
    fn a_right_to_left_language_waits_for_a_mirrored_layout() {
        for l in LANGUAGES.iter().filter(|l| l.rtl) {
            assert!(
                LAYOUT_MIRRORING || !l.enabled,
                "{} reads right to left but the layout cannot be mirrored",
                l.code
            );
        }
    }

    #[test]
    fn the_system_locale_picks_an_enabled_language() {
        for (tag, want) in [
            ("ja", "ja"),
            ("ja_JP.UTF-8", "ja"),
            ("ja-JP", "ja"),
            ("JA_jp", "ja"),
            ("en_US.UTF-8", "en"),
            ("en-GB", "en"),
        ] {
            assert_eq!(match_locale(tag).map(|l| l.code), Some(want), "{tag}");
        }
    }

    #[test]
    fn a_language_that_is_not_enabled_is_never_picked() {
        for tag in ["es", "es_ES.UTF-8", "fr-FR", "ru", "ar-EG"] {
            assert!(match_locale(tag).is_none(), "{tag}");
        }
        assert_eq!(from_system(&locales(&["es_ES.UTF-8"])).code, "en");
    }

    #[test]
    fn the_first_locale_that_has_a_language_wins() {
        // The user lists Spanish first and Japanese second: Spanish is not there, Japanese is.
        assert_eq!(from_system(&locales(&["es-ES", "ja-JP"])).code, "ja");
        assert_eq!(from_system(&locales(&["ja", "en"])).code, "ja");
        assert_eq!(from_system(&locales(&["en", "ja"])).code, "en");
        assert_eq!(from_system(&locales(&[])).code, "en");
        assert_eq!(from_system(&locales(&["C", "POSIX"])).code, "en");
        assert_eq!(from_system(&locales(&["C", "ja_JP"])).code, "ja");
    }

    #[test]
    fn a_setting_wins_over_the_system() {
        let sys = locales(&["ja-JP"]);
        assert_eq!(resolve("en", &sys).code, "en");
        assert_eq!(resolve("ja", &locales(&["en-US"])).code, "ja");
        // Automatic, and codes this build cannot show, follow the system.
        assert_eq!(resolve("", &sys).code, "ja");
        assert_eq!(resolve("es", &sys).code, "ja");
        assert_eq!(resolve("xx-nonsense", &locales(&["en"])).code, "en");
    }

    #[test]
    fn english_is_selected_with_the_empty_bundle_name() {
        assert_eq!(SOURCE.bundle_name(), "");
        assert_eq!(Language::find("ja").unwrap().bundle_name(), "ja");
    }

    #[test]
    fn the_chinese_scripts_and_the_portuguese_regions_are_told_apart() {
        // Over the whole table, so it does not depend on which languages are enabled today.
        let any = |tag: &str| match_among(tag, |_| true).map(|l| l.code);
        for (tag, want) in [
            ("zh", "zh-Hans"),
            ("zh_CN.UTF-8", "zh-Hans"),
            ("zh-Hans-CN", "zh-Hans"),
            ("zh-SG", "zh-Hans"),
            ("zh_TW", "zh-Hant"),
            ("zh-HK", "zh-Hant"),
            ("zh-Hant", "zh-Hant"),
            ("zh-Hant-TW", "zh-Hant"),
            ("pt-BR", "pt-BR"),
            ("pt_PT", "pt-BR"),
            ("pt", "pt-BR"),
            ("es_419", "es"),
        ] {
            assert_eq!(any(tag), Some(want), "{tag}");
        }
        // Chinese never falls back to the other script.
        let only_simplified = match_among("zh-TW", |l| l.code == "zh-Hans");
        assert!(only_simplified.is_none());
    }
}
