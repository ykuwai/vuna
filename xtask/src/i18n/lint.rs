//! The checks of `cargo xtask i18n check`: a stand-in for `msgfmt --check` that also knows what
//! Slint needs and what the project asks of the texts.

use super::plural::PluralForms;
use rspolib::{POEntry, POFile};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

#[derive(Debug, Clone)]
pub struct Issue {
    pub level: Level,
    /// Where: the context and the English text, or `header`.
    pub place: String,
    pub what: String,
}

fn issue(level: Level, entry: &POEntry, what: impl Into<String>) -> Issue {
    Issue {
        level,
        place: format!(
            "{} / {}",
            entry.msgctxt.as_deref().unwrap_or("-"),
            shorten(&entry.msgid)
        ),
        what: what.into(),
    }
}

fn shorten(text: &str) -> String {
    let one_line = text.replace('\n', "\\n");
    if one_line.chars().count() > 60 {
        let cut: String = one_line.chars().take(57).collect();
        format!("{cut}...")
    } else {
        one_line
    }
}

/// The placeholders of a Slint text: `{}` and `{0}`. Anything else with braces is reported.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Placeholders {
    /// `{}` in order of appearance.
    pub plain: usize,
    /// The numbers in `{N}`.
    pub numbered: Vec<usize>,
    /// A `{` or `}` that does not belong to a placeholder.
    pub stray: bool,
}

pub fn placeholders(text: &str) -> Placeholders {
    let mut out = Placeholders::default();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'{' => {
                let close = text[at..].find('}').map(|i| at + i);
                match close {
                    Some(end) if end == at + 1 => {
                        out.plain += 1;
                        at = end + 1;
                    }
                    Some(end) if text[at + 1..end].bytes().all(|b| b.is_ascii_digit()) => {
                        out.numbered
                            .push(text[at + 1..end].parse().unwrap_or(usize::MAX));
                        at = end + 1;
                    }
                    _ => {
                        out.stray = true;
                        at += 1;
                    }
                }
            }
            b'}' => {
                out.stray = true;
                at += 1;
            }
            _ => at += 1,
        }
    }
    out
}

/// Whether the language is held to the Japanese rules of the project: no colons or dashes inside
/// a sentence. They are rules of the Japanese texts only (see `docs/translating.md`).
fn japanese_rules(code: &str) -> bool {
    code == "ja"
}

/// What is wrong with the colons and dashes of a Japanese text, if anything. A time (`1:30`), a
/// key chord (`Ctrl+K`) and the long vowel mark are not what the rule means.
pub fn japanese_punctuation(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).map(|j| chars[j]);
        let after = chars.get(i + 1).copied();
        let bad = match c {
            '：' | '—' | '–' | '―' | '－' => true,
            ':' => {
                !(before.is_some_and(|b| b.is_ascii_digit() || b == '}')
                    && after.is_some_and(|a| a.is_ascii_digit() || a == '{'))
            }
            // A hyphen between two letters or digits is a word (`A-B`, `x-y`); it is a dash when
            // spaces stand around it.
            '-' => before == Some(' ') && after == Some(' '),
            _ => false,
        };
        if bad {
            return Some(format!("`{c}`"));
        }
    }
    None
}

/// Every problem of one catalogue.
pub fn check(code: &str, po: &POFile) -> Vec<Issue> {
    let mut issues = Vec::new();
    let header = |level, what: String| Issue {
        level,
        place: "header".into(),
        what,
    };
    let language = vuna_core::i18n::Language::find(code);
    match language {
        None => issues.push(header(
            Level::Error,
            format!("`{code}` is not a row of vuna_core::i18n::LANGUAGES"),
        )),
        Some(l) if l.code == vuna_core::i18n::SOURCE.code => issues.push(header(
            Level::Error,
            "English is the source language and has no catalogue".into(),
        )),
        Some(_) => {}
    }
    match po.metadata.get("Language") {
        Some(l) if l.replace('_', "-").eq_ignore_ascii_case(code) => {}
        other => issues.push(header(
            Level::Error,
            format!("`Language` is {other:?} but the folder is `{code}`"),
        )),
    }
    if !po
        .metadata
        .get("Content-Type")
        .is_some_and(|c| c.to_ascii_lowercase().contains("charset=utf-8"))
    {
        issues.push(header(
            Level::Error,
            "`Content-Type` must say charset=UTF-8".into(),
        ));
    }
    let rule = match po
        .metadata
        .get("Plural-Forms")
        .map(|h| PluralForms::parse(h))
    {
        None => {
            issues.push(header(Level::Error, "no Plural-Forms".into()));
            None
        }
        Some(Err(e)) => {
            issues.push(header(Level::Error, format!("Plural-Forms: {e}")));
            None
        }
        Some(Ok(rule)) => {
            if let Err(e) = rule.is_consistent() {
                issues.push(header(Level::Error, format!("Plural-Forms: {e}")));
            }
            Some(rule)
        }
    };
    if let (Some(l), Some(have)) = (language, po.metadata.get("Plural-Forms"))
        && squeeze(have) != squeeze(l.plural_forms)
    {
        issues.push(header(
            Level::Error,
            format!(
                "Plural-Forms `{have}` differs from the table's `{}`",
                l.plural_forms
            ),
        ));
    }

    let mut seen = HashSet::new();
    for entry in &po.entries {
        if entry.obsolete || (entry.msgid.is_empty() && entry.msgctxt.is_none()) {
            continue;
        }
        if !seen.insert((entry.msgctxt.clone(), entry.msgid.clone())) {
            issues.push(issue(Level::Error, entry, "listed twice"));
            continue;
        }
        if entry.msgctxt.is_none() {
            issues.push(issue(
                Level::Warning,
                entry,
                "no msgctxt, so Slint never finds it (its texts all have one)",
            ));
        }
        if entry.fuzzy() {
            issues.push(issue(Level::Warning, entry, "fuzzy, so it is not shown"));
            continue;
        }
        check_entry(code, entry, rule.as_ref(), &mut issues);
    }
    issues
}

fn squeeze(header: &str) -> String {
    header.chars().filter(|c| !c.is_whitespace()).collect()
}

fn check_entry(code: &str, entry: &POEntry, rule: Option<&PluralForms>, issues: &mut Vec<Issue>) {
    let source = placeholders(&entry.msgid);
    if source.stray {
        issues.push(issue(
            Level::Warning,
            entry,
            "English text has a stray brace",
        ));
    }
    let plural = entry.msgid_plural.is_some();
    let translations: Vec<&String> = if plural {
        entry.msgstr_plural.iter().collect()
    } else {
        entry.msgstr.iter().collect()
    };
    if plural
        && let Some(rule) = rule
        && !entry.msgstr_plural.is_empty()
        && entry.msgstr_plural.len() != rule.count
    {
        issues.push(issue(
            Level::Error,
            entry,
            format!(
                "{} plural forms but the language has {}",
                entry.msgstr_plural.len(),
                rule.count
            ),
        ));
    }
    let any_text = translations.iter().any(|t| !t.is_empty());
    if plural && any_text && translations.iter().any(|t| t.is_empty()) {
        issues.push(issue(
            Level::Error,
            entry,
            "a plural form is empty and another is not",
        ));
    }
    for text in translations.into_iter().filter(|t| !t.is_empty()) {
        let found = placeholders(text);
        if found.stray {
            issues.push(issue(Level::Error, entry, "a stray `{` or `}`"));
        }
        let want = source.plain + source.numbered.len();
        let have = found.plain + found.numbered.len();
        // A plural form may leave the number out ("one group"); a single text may not lose or
        // gain a placeholder.
        if (!plural && have != want) || (plural && have > want.max(1)) {
            issues.push(issue(
                Level::Error,
                entry,
                format!("{have} placeholders in the translation, {want} in the English"),
            ));
        } else if found.numbered.iter().any(|n| *n >= want.max(1)) {
            issues.push(issue(
                Level::Error,
                entry,
                "a numbered placeholder is out of range",
            ));
        }
        if japanese_rules(code)
            && let Some(what) = japanese_punctuation(text)
        {
            issues.push(issue(
                Level::Warning,
                entry,
                format!("Japanese text with {what}, which the style leaves out"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn po(code: &str, plural: &str, entries: &str) -> POFile {
        let text = format!(
            "msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\"Language: {code}\\n\"\n\"Plural-Forms: {plural}\\n\"\n\n{entries}"
        );
        rspolib::pofile(text.as_str()).unwrap()
    }

    fn errors(code: &str, plural: &str, entries: &str) -> Vec<String> {
        check(code, &po(code, plural, entries))
            .into_iter()
            .filter(|i| i.level == Level::Error)
            .map(|i| i.what)
            .collect()
    }

    const ES: &str = "nplurals=2; plural=(n != 1);";

    #[test]
    fn placeholders_are_counted() {
        assert_eq!(placeholders("a {} b {}").plain, 2);
        assert_eq!(placeholders("{1} {0}").numbered, [1, 0]);
        assert!(placeholders("a { b").stray);
        assert!(placeholders("a } b").stray);
        assert!(!placeholders("{} {2}").stray);
    }

    #[test]
    fn a_lost_or_added_placeholder_is_an_error() {
        let entry = |id: &str, s: &str| format!("msgctxt \"C\"\nmsgid \"{id}\"\nmsgstr \"{s}\"\n");
        assert!(errors("es", ES, &entry("Hello {}", "Hola {}")).is_empty());
        assert!(errors("es", ES, &entry("Hello {}", "Hola")).len() == 1);
        assert!(errors("es", ES, &entry("Hello", "Hola {}")).len() == 1);
        assert!(errors("es", ES, &entry("{} of {}", "{1} / {0}")).is_empty());
        assert!(errors("es", ES, &entry("{} of {}", "{2} / {0}")).len() == 1);
        assert!(errors("es", ES, &entry("Hello", "Hola {")).len() == 1);
        // An empty translation is not translated yet, not wrong.
        assert!(errors("es", ES, &entry("Hello {}", "")).is_empty());
    }

    #[test]
    fn plural_entries_need_every_form() {
        let one = "msgctxt \"C\"\nmsgid \"{} file\"\nmsgid_plural \"{} files\"\n";
        assert!(
            errors(
                "es",
                ES,
                &format!("{one}msgstr[0] \"{{}} archivo\"\nmsgstr[1] \"{{}} archivos\"\n")
            )
            .is_empty()
        );
        assert_eq!(
            errors("es", ES, &format!("{one}msgstr[0] \"{{}} archivo\"\n")).len(),
            1
        );
        assert_eq!(
            errors(
                "es",
                ES,
                &format!("{one}msgstr[0] \"{{}} archivo\"\nmsgstr[1] \"\"\n")
            )
            .len(),
            1
        );
        // A form without the number is fine ("one file").
        assert!(
            errors(
                "es",
                ES,
                &format!("{one}msgstr[0] \"un archivo\"\nmsgstr[1] \"{{}} archivos\"\n")
            )
            .is_empty()
        );
        // All empty: not translated yet.
        assert!(errors("es", ES, &format!("{one}msgstr[0] \"\"\nmsgstr[1] \"\"\n")).is_empty());
    }

    #[test]
    fn the_header_must_match_the_folder_and_the_table() {
        assert!(errors("es", ES, "").is_empty());
        assert!(
            !errors("fr", ES, "").is_empty(),
            "French is (n > 1), not (n != 1)"
        );
        let wrong = po("de", ES, "");
        assert!(
            !check("es", &wrong).is_empty(),
            "the Language header says de"
        );
        assert!(!errors("es", "nplurals=2; plural=(n != 1;", "").is_empty());
        assert!(!errors("xx", ES, "").is_empty(), "xx is not in the table");
    }

    #[test]
    fn japanese_has_no_colons_or_dashes_inside_a_sentence() {
        for ok in [
            "再生位置は 1:30 です",
            "Ctrl+K で開く",
            "ミュート解除",
            "A-B リピート",
            "{}:{}",
            "コーヒー",
        ] {
            assert_eq!(japanese_punctuation(ok), None, "{ok}");
        }
        for bad in [
            "注意：開けません",
            "注意: 開けません",
            "再生 — 一時停止",
            "再生 - 停止",
            "a – b",
        ] {
            assert!(japanese_punctuation(bad).is_some(), "{bad}");
        }
        // Only the Japanese catalogue is held to it.
        let entry = "msgctxt \"C\"\nmsgid \"Note\"\nmsgstr \"a: b\"\n";
        let warnings = |code: &str, plural: &str| {
            check(code, &po(code, plural, entry))
                .into_iter()
                .filter(|i| i.level == Level::Warning)
                .count()
        };
        assert_eq!(warnings("ja", "nplurals=1; plural=0;"), 1);
        assert_eq!(warnings("es", ES), 0);
    }
}
