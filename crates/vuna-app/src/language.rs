//! The language of the interface: which one shows, chosen from the settings or from the system,
//! and switched while the app runs.
//!
//! The table of languages is `vuna_core::i18n`. The texts are `@tr` calls in the `.slint` files,
//! translated by Slint from the catalogues it bundles; Slint's choice is global to the thread, so
//! one call changes every window and every binding that reads a translated text. What Rust set
//! from a translated text earlier (a title, a model) keeps the old language until it is set
//! again (see `App::language_changed`).

use crate::{AppWindow, LanguageRow};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::atomic::{AtomicBool, Ordering};
use vuna_core::i18n::{Language, SOURCE};

/// The system's preferred locales, most preferred first (the OS's own list: the `LANGUAGE`,
/// `LC_ALL`, `LC_MESSAGES` and `LANG` variables on Linux, the user's preferred languages on
/// Windows and macOS).
pub fn system_locales() -> Vec<String> {
    sys_locale::get_locales().collect()
}

/// Shows the language `setting` stands for (empty: the system's, else a code of
/// `vuna_core::i18n`), and returns it. Only after the first window exists, which is when Slint
/// has its catalogues.
///
/// Slint chooses a language by itself when the first window is made, from the system locale and
/// among every catalogue bundled, enabled or not. This is called right after, so that choice never
/// stands: the language is one the table has enabled.
pub fn select(setting: &str) -> &'static Language {
    apply(vuna_core::i18n::resolve(setting, &system_locales()))
}

/// Shows `language`, which has to have a catalogue in the binary (enabled or not).
fn apply(language: &'static Language) -> &'static Language {
    if let Err(e) = slint::select_bundled_translation(language.bundle_name()) {
        tracing::warn!("language {}: {e:?}", language.code);
        // Back to the source texts, which every build has.
        let _ = slint::select_bundled_translation("");
        *SHOWING.lock().unwrap_or_else(|e| e.into_inner()) = SOURCE.code;
        return SOURCE;
    }
    *SHOWING.lock().unwrap_or_else(|e| e.into_inner()) = language.code;
    language
}

/// The code of the language showing.
static SHOWING: std::sync::Mutex<&'static str> = std::sync::Mutex::new("en");

/// A font of the system that has the letters of the language showing and digits and Latin
/// letters drawn to sit with them, for a short line that mixes both (the play page's "再生 36 回
/// · 2026/11/12 追加"): drawn with the app's font, the digits are Inter's and the kanji the
/// system's, which stand on the baseline differently, so the digits look raised. Empty when the
/// app's font has the language's letters.
pub fn mixed_line_font() -> &'static str {
    let code = *SHOWING.lock().unwrap_or_else(|e| e.into_inner());
    cjk_font(code, std::env::consts::OS)
}

fn cjk_font(code: &str, os: &str) -> &'static str {
    let fonts: [&'static str; 3] = match code {
        "ja" => ["Hiragino Sans", "Yu Gothic UI", "Noto Sans CJK JP"],
        "ko" => ["Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans CJK KR"],
        "zh-Hans" => ["PingFang SC", "Microsoft YaHei UI", "Noto Sans CJK SC"],
        "zh-Hant" => ["PingFang TC", "Microsoft JhengHei UI", "Noto Sans CJK TC"],
        _ => return "",
    };
    match os {
        "macos" => fonts[0],
        "windows" => fonts[1],
        _ => fonts[2],
    }
}

/// [`select`] for the first window; later windows find the choice made (it is the thread's).
///
/// `VUNA_LANGUAGE=<code>` shows that language for this run whatever the settings say, and also
/// one that is not enabled yet: how a translator looks at a catalogue in progress.
pub fn select_once(setting: &str) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    match std::env::var("VUNA_LANGUAGE")
        .ok()
        .as_deref()
        .and_then(Language::find)
    {
        Some(forced) => apply(forced),
        None => select(setting),
    };
}

/// What a row of the picker stands for: the setting it saves.
fn setting_of(row: usize) -> Option<&'static str> {
    match row {
        0 => Some(""),
        n => Language::enabled().nth(n - 1).map(|l| l.code),
    }
}

/// The setting row `row` of the picker saves (empty for Automatic), if there is such a row.
pub fn setting_of_row(row: i32) -> Option<&'static str> {
    usize::try_from(row).ok().and_then(setting_of)
}

/// The picker's rows: Automatic, then each enabled language in its own name. `automatic` is how
/// Automatic is called in the language showing.
pub fn rows(setting: &str, automatic: &str) -> Vec<LanguageRow> {
    let chosen = Language::find_enabled(setting);
    let following = vuna_core::i18n::from_system(&system_locales());
    let auto = LanguageRow {
        name: automatic.into(),
        detail: following.native_name.into(),
        selected: chosen.is_none(),
    };
    std::iter::once(auto)
        .chain(Language::enabled().map(|l| LanguageRow {
            name: l.native_name.into(),
            detail: "".into(),
            selected: chosen.is_some_and(|c| c.code == l.code),
        }))
        .collect()
}

/// Gives a window the picker's rows.
pub fn publish(ui: &AppWindow, setting: &str) {
    let automatic = ui.global::<crate::Strings>().get_language_automatic();
    ui.set_languages(ModelRc::new(VecModel::from(rows(setting, &automatic))));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every language the picker offers has a catalogue in the binary that Slint accepts, and
    /// choosing it changes a translated text; English is the empty name.
    #[test]
    fn every_enabled_language_is_a_catalogue_slint_has() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        // Slint chose a language from this machine's locale when the window was made.
        select(SOURCE.code);
        let english = ui.global::<crate::Strings>().get_no_subtitles();
        assert_eq!(english, "No subtitles");
        for language in Language::enabled() {
            let chosen = select(language.code);
            assert_eq!(chosen.code, language.code);
            let text = ui.global::<crate::Strings>().get_no_subtitles();
            assert_eq!(
                text == english,
                language.code == SOURCE.code,
                "{} shows {text}",
                language.code
            );
        }
    }

    #[test]
    fn a_language_that_is_not_enabled_is_never_selected() {
        i_slint_backend_testing::init_no_event_loop();
        let _ui = AppWindow::new().unwrap();
        let chosen = select("es");
        // Automatic, here whatever the machine running the test has: an enabled language anyway.
        assert!(chosen.enabled);
    }

    #[test]
    fn the_picker_starts_with_automatic_and_marks_one_row() {
        for setting in ["", "en", "ja", "no-such-language"] {
            let rows = rows(setting, "Automatic");
            assert_eq!(rows.len(), 1 + Language::enabled().count());
            assert_eq!(rows[0].name, "Automatic");
            assert_eq!(rows.iter().filter(|r| r.selected).count(), 1);
            let auto = matches!(setting, "" | "no-such-language");
            assert_eq!(rows[0].selected, auto, "{setting}");
        }
        assert_eq!(setting_of_row(0), Some(""));
        assert_eq!(setting_of_row(1), Some("en"));
        assert_eq!(setting_of_row(2), Some("ja"));
        assert_eq!(setting_of_row(99), None);
        assert_eq!(setting_of_row(-1), None);
    }

    #[test]
    fn a_line_of_mixed_scripts_gets_a_font_only_for_cjk_languages() {
        assert_eq!(cjk_font("ja", "macos"), "Hiragino Sans");
        assert_eq!(cjk_font("ja", "windows"), "Yu Gothic UI");
        assert_eq!(cjk_font("ja", "linux"), "Noto Sans CJK JP");
        assert_eq!(cjk_font("ko", "macos"), "Apple SD Gothic Neo");
        assert_eq!(cjk_font("en", "macos"), "");
        assert_eq!(cjk_font("es", "windows"), "");
    }
}
