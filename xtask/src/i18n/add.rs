//! Starting a language and keeping a catalogue up with the template.

use super::catalog;
use super::slint_tr::{Message, Template};
use anyhow::{Context, Result, bail};
use std::fmt::Write as _;
use std::path::Path;
use vuna_core::i18n::{LANGUAGES, Language, SOURCE};

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn header(code: &str, plural_forms: &str) -> String {
    format!(
        "msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\"Language: {code}\\n\"\n\"Plural-Forms: {plural_forms}\\n\"\n"
    )
}

/// One entry, its translation empty. A plural entry gets `forms` empty forms.
fn entry(out: &mut String, m: &Message, forms: usize, with_places: bool) {
    out.push('\n');
    if with_places {
        for place in m.places.iter().take(3) {
            let _ = writeln!(out, "#: {place}");
        }
    }
    let _ = writeln!(out, "msgctxt {}", quote(&m.context));
    let _ = writeln!(out, "msgid {}", quote(&m.id));
    match &m.plural {
        Some(plural) => {
            let _ = writeln!(out, "msgid_plural {}", quote(plural));
            for i in 0..forms {
                let _ = writeln!(out, "msgstr[{i}] \"\"");
            }
        }
        None => out.push_str("msgstr \"\"\n"),
    }
}

/// The template (`.pot`): every text, untranslated.
pub fn render_pot(template: &Template) -> String {
    let mut out = header("", "nplurals=2; plural=(n != 1);");
    for m in template.values() {
        entry(&mut out, m, 2, true);
    }
    out
}

fn one_code<'a>(args: &'a [String], command: &str) -> Result<&'a str> {
    match args {
        [code] if !code.starts_with("--") => Ok(code),
        _ => bail!("usage: cargo xtask i18n {command} <code>"),
    }
}

/// `cargo xtask i18n add <code>`
pub fn add(root: &Path, args: &[String]) -> Result<()> {
    let code = one_code(args, "add")?;
    if code == SOURCE.code {
        bail!("English is the language of the source texts; it has no catalogue");
    }
    let Some(language) = Language::find(code) else {
        let known: Vec<&str> = LANGUAGES.iter().map(|l| l.code).collect();
        bail!(
            "`{code}` is not in the table of languages. Add a row for it to LANGUAGES in \
             crates/vuna-core/src/i18n.rs first (code, its own name, script, plural forms, \
             enabled: false). Known rows: {}",
            known.join(", ")
        );
    };
    let path = catalog::po_path(root, language.code);
    if path.exists() {
        bail!(
            "{} exists already (use `sync` to bring it up to date)",
            path.display()
        );
    }
    let template = super::template(root);
    let forms = super::plural::PluralForms::parse(language.plural_forms)
        .map_err(anyhow::Error::msg)
        .context("the plural forms of the table")?
        .count;
    let mut text = header(language.code, language.plural_forms);
    for m in template.values() {
        entry(&mut text, m, forms, false);
    }
    std::fs::create_dir_all(path.parent().expect("a file in a folder"))?;
    std::fs::write(&path, text)?;
    println!(
        "{} texts written to {}, none translated.",
        template.len(),
        path.display()
    );
    println!("Next:");
    println!("  1. Translate the msgstr lines (docs/translating.md has the rules).");
    println!("  2. cargo xtask i18n check {}", language.code);
    println!(
        "  3. Run the app with VUNA_LANGUAGE={} and look at every screen.",
        language.code
    );
    println!(
        "  4. When it is done, set `enabled: true` on the row of `{}` in crates/vuna-core/src/i18n.rs.",
        language.code
    );
    Ok(())
}

/// `cargo xtask i18n sync <code>`
pub fn sync(root: &Path, args: &[String]) -> Result<()> {
    let code = one_code(args, "sync")?;
    let Some(language) = Language::find(code) else {
        bail!("`{code}` is not in the table of languages");
    };
    let path = catalog::po_path(root, code);
    let po = catalog::load(root, code)?;
    let template = super::template(root);
    let report = catalog::compare(&po, &template);
    if report.missing.is_empty() {
        println!("{code} has every text already.");
        return Ok(());
    }
    let forms = super::plural::PluralForms::parse(language.plural_forms)
        .map_err(anyhow::Error::msg)?
        .count;
    let mut text = std::fs::read_to_string(&path)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    for m in &report.missing {
        entry(&mut text, m, forms, false);
    }
    std::fs::write(&path, text)?;
    println!(
        "{} text(s) added at the end of {}.",
        report.missing.len(),
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_escapes_what_a_po_needs() {
        assert_eq!(quote("a \"b\"\n\\"), "\"a \\\"b\\\"\\n\\\\\"");
    }

    #[test]
    fn a_scaffold_is_a_catalogue_the_parser_reads_back() {
        let mut template = Template::new();
        template.insert(
            ("Ctx".into(), "One {}".into()),
            Message {
                context: "Ctx".into(),
                id: "One {}".into(),
                plural: None,
                places: vec!["a.slint:1".into()],
            },
        );
        template.insert(
            ("Ctx".into(), "{} file".into()),
            Message {
                context: "Ctx".into(),
                id: "{} file".into(),
                plural: Some("{} files".into()),
                places: vec![],
            },
        );
        let es = Language::find("es").unwrap();
        let mut text = header(es.code, es.plural_forms);
        for m in template.values() {
            entry(&mut text, m, 2, false);
        }
        let po = rspolib::pofile(text.as_str()).expect("the scaffold parses");
        let report = catalog::compare(&po, &template);
        assert_eq!(report.untranslated.len(), 2, "{text}");
        assert!(report.missing.is_empty() && report.orphans.is_empty());
        assert!(super::super::lint::check("es", &po).is_empty());
    }
}
