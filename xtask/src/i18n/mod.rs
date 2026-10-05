//! `cargo xtask i18n`: the tools for translating the interface.
//!
//! The texts are `@tr(...)` calls in `crates/vuna-app/ui/*.slint`, translated by the catalogues
//! `locales/<code>/LC_MESSAGES/vuna-app.po` that Slint bundles. The table of languages is
//! `vuna_core::i18n::LANGUAGES`. `docs/translating.md` is the guide for translators.

mod add;
mod catalog;
mod lint;
mod plural;
mod slint_tr;

use crate::util::repo_root;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
Usage: cargo xtask i18n <command>

Commands:
  pot [--out FILE]        Write the template (every text of the UI, no translations) to FILE
                          (default target/i18n/vuna-app.pot)
  status [CODE] [--list]  Per language: how much is translated, and what is missing, untranslated,
                          fuzzy, stale or has the wrong number of plural forms. --list names them
  check [CODE] [--strict] Check the catalogues (syntax, header, plural forms, placeholders, Japanese
                          punctuation). Exits with an error on a problem; --strict makes warnings
                          errors too
  add CODE                Start a language: write an empty catalogue with the right header. CODE is
                          a row of vuna_core::i18n::LANGUAGES (`es`, `pt-BR`, `zh-Hans`)
  sync CODE               Add the texts a catalogue lacks, at its end, translation empty. Nothing is
                          moved or removed
";

pub fn run(args: Vec<String>) -> Result<()> {
    let root = repo_root();
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        print!("{USAGE}");
        return Ok(());
    };
    let rest: Vec<String> = args.collect();
    match command.as_str() {
        "pot" => pot(&root, &rest),
        "status" => status(&root, &rest),
        "check" => check(&root, &rest),
        "add" => add::add(&root, &rest),
        "sync" => add::sync(&root, &rest),
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => {
            eprint!("{USAGE}");
            bail!("unknown i18n command `{other}`")
        }
    }
}

/// Where the sources of the texts are.
pub fn ui_dir(root: &Path) -> PathBuf {
    root.join("crates").join("vuna-app").join("ui")
}

pub fn template(root: &Path) -> slint_tr::Template {
    let files = slint_tr::slint_files(&ui_dir(root));
    slint_tr::template_of(&files, root)
}

/// Splits `args` into the flags it holds from `flags` and the rest.
fn split_flags<'a>(args: &'a [String], flags: &[&str]) -> Result<(Vec<&'a str>, Vec<&'a str>)> {
    let (mut found, mut rest) = (Vec::new(), Vec::new());
    for a in args {
        if a.starts_with("--") {
            if !flags.contains(&a.as_str()) {
                bail!("unknown option `{a}`");
            }
            found.push(a.as_str());
        } else {
            rest.push(a.as_str());
        }
    }
    Ok((found, rest))
}

fn pot(root: &Path, args: &[String]) -> Result<()> {
    let mut out = root.join("target").join("i18n").join("vuna-app.pot");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => match it.next() {
                Some(p) => out = PathBuf::from(p),
                None => bail!("--out needs a file"),
            },
            other => bail!("unknown option `{other}`"),
        }
    }
    let template = template(root);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&out, add::render_pot(&template))?;
    println!("{} texts written to {}", template.len(), out.display());
    Ok(())
}

fn status(root: &Path, args: &[String]) -> Result<()> {
    let (flags, rest) = split_flags(args, &["--list"])?;
    let list = flags.contains(&"--list");
    let template = template(root);
    let codes: Vec<String> = match rest.as_slice() {
        [] => catalog::codes_on_disk(root),
        [code] => vec![(*code).to_owned()],
        _ => bail!("status takes one language at most"),
    };
    println!("{} texts in the UI", template.len());
    println!(
        "{:<9} {:<22} {:>6} {:>8} {:>7} {:>6} {:>6} {:>7} {:>6}  shown",
        "code", "language", "done", "untrans.", "missing", "fuzzy", "stale", "plurals", "rate"
    );
    for code in codes {
        let po = catalog::load(root, &code)?;
        let report = catalog::compare(&po, &template);
        let language = vuna_core::i18n::Language::find(&code);
        println!(
            "{:<9} {:<22} {:>6} {:>8} {:>7} {:>6} {:>6} {:>7} {:>5.1}%  {}",
            code,
            language.map_or("(not in the table)", |l| l.english_name),
            report.translated,
            report.untranslated.len(),
            report.missing.len(),
            report.fuzzy.len(),
            report.orphans.len(),
            report.plural_gaps.len(),
            report.percent(),
            match language {
                Some(l) if l.enabled => "yes",
                Some(_) => "no (not enabled)",
                None => "no",
            }
        );
        if list {
            let show = |title: &str, items: &[slint_tr::Message]| {
                if !items.is_empty() {
                    println!("  {title}");
                    for m in items {
                        println!("    [{}] {}", m.context, m.id.replace('\n', "\\n"));
                    }
                }
            };
            show("missing (not in the catalogue)", &report.missing);
            show("untranslated", &report.untranslated);
            show("fuzzy", &report.fuzzy);
            show("wrong plural forms", &report.plural_gaps);
            if !report.orphans.is_empty() {
                println!("  stale (the English text is gone from the UI)");
                for (ctx, id) in &report.orphans {
                    println!("    [{ctx}] {}", id.replace('\n', "\\n"));
                }
            }
        }
    }
    Ok(())
}

fn check(root: &Path, args: &[String]) -> Result<()> {
    let (flags, rest) = split_flags(args, &["--strict"])?;
    let strict = flags.contains(&"--strict");
    let template = template(root);
    let codes: Vec<String> = match rest.as_slice() {
        [] => catalog::codes_on_disk(root),
        [code] => vec![(*code).to_owned()],
        _ => bail!("check takes one language at most"),
    };
    let (mut errors, mut warnings) = (0, 0);
    for code in &codes {
        let po = catalog::load(root, code)?;
        let mut issues = lint::check(code, &po);
        let report = catalog::compare(&po, &template);
        for (ctx, id) in &report.orphans {
            issues.push(lint::Issue {
                level: lint::Level::Warning,
                place: format!("{ctx} / {id}"),
                what: "stale: the English text is no longer in the UI".into(),
            });
        }
        println!("{code}: {} problem(s)", issues.len());
        for i in &issues {
            let tag = match i.level {
                lint::Level::Error => {
                    errors += 1;
                    "error"
                }
                lint::Level::Warning => {
                    warnings += 1;
                    "warning"
                }
            };
            println!("  {tag}: {}: {}", i.place, i.what);
        }
    }
    println!("{errors} error(s), {warnings} warning(s)");
    if errors > 0 || (strict && warnings > 0) {
        bail!("the catalogues have problems");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::i18n::{LANGUAGES, Language, SOURCE};

    fn root() -> PathBuf {
        repo_root()
    }

    #[test]
    fn the_template_is_what_the_ui_asks_to_translate() {
        let template = template(&root());
        assert!(template.len() > 1000, "found only {} texts", template.len());
        // A text with a context of its own, one of a global, one of a component, a plural.
        assert!(template.contains_key(&("Strings".into(), "Muted".into())));
        assert!(template.contains_key(&("Preferences".into(), "Accent color".into())));
        assert!(template.values().any(|m| m.plural.is_some()));
        assert!(
            template.values().all(|m| !m.context.is_empty()),
            "a text without a context"
        );
    }

    #[test]
    fn every_catalogue_on_disk_is_a_row_of_the_table_and_every_enabled_language_has_one() {
        let on_disk = catalog::codes_on_disk(&root());
        for code in &on_disk {
            let language = Language::find(code)
                .unwrap_or_else(|| panic!("locales/{code} is not a row of LANGUAGES"));
            assert_ne!(language.code, SOURCE.code, "English has no catalogue");
        }
        for language in LANGUAGES
            .iter()
            .filter(|l| l.enabled && l.code != SOURCE.code)
        {
            assert!(
                on_disk.iter().any(|c| c == language.code),
                "{} is enabled but has no catalogue",
                language.code
            );
        }
    }

    #[test]
    fn every_catalogue_passes_the_checks() {
        for code in catalog::codes_on_disk(&root()) {
            let po = catalog::load(&root(), &code).unwrap();
            let errors: Vec<String> = lint::check(&code, &po)
                .into_iter()
                .filter(|i| i.level == lint::Level::Error)
                .map(|i| format!("{}: {}", i.place, i.what))
                .collect();
            assert!(errors.is_empty(), "{code}:\n{}", errors.join("\n"));
        }
    }

    #[test]
    fn an_enabled_catalogue_has_every_text_and_nothing_stale() {
        let template = template(&root());
        for language in LANGUAGES
            .iter()
            .filter(|l| l.enabled && l.code != SOURCE.code)
        {
            let po = catalog::load(&root(), language.code).unwrap();
            let report = catalog::compare(&po, &template);
            let names = |items: &[slint_tr::Message]| -> Vec<String> {
                items
                    .iter()
                    .map(|m| format!("[{}] {}", m.context, m.id))
                    .collect()
            };
            assert!(
                report.missing.is_empty(),
                "{} lacks texts (cargo xtask i18n sync {}):\n{}",
                language.code,
                language.code,
                names(&report.missing).join("\n")
            );
            assert!(
                report.orphans.is_empty(),
                "{} has texts the UI no longer has:\n{:?}",
                language.code,
                report.orphans
            );
            assert!(
                report.plural_gaps.is_empty() && report.fuzzy.is_empty(),
                "{} has plural or fuzzy problems",
                language.code
            );
        }
    }

    #[test]
    fn a_catalogue_in_progress_keeps_the_header_and_the_plural_forms_of_the_table() {
        // The checks above cover this for every catalogue; this one names the rule for a
        // language that is not enabled, whose texts may be empty.
        for code in catalog::codes_on_disk(&root()) {
            let language = Language::find(&code).unwrap();
            let po = catalog::load(&root(), &code).unwrap();
            let have = po
                .metadata
                .get("Plural-Forms")
                .expect("a Plural-Forms header");
            let squeeze = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(squeeze(have), squeeze(language.plural_forms), "{code}");
        }
    }
}
