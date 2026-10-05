//! The catalogues under `locales/` set against the template read from the `.slint` sources.

use super::plural::PluralForms;
use super::slint_tr::{Message, Template};
use anyhow::{Context, Result};
use rspolib::POFile;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file name of the catalogue (the domain Slint is given in `build.rs`).
pub const DOMAIN: &str = "vuna-app";

pub fn locales_dir(root: &Path) -> PathBuf {
    root.join("locales")
}

pub fn po_path(root: &Path, code: &str) -> PathBuf {
    locales_dir(root)
        .join(code)
        .join("LC_MESSAGES")
        .join(format!("{DOMAIN}.po"))
}

/// The language folders that hold a catalogue, sorted.
pub fn codes_on_disk(root: &Path) -> Vec<String> {
    let mut codes: Vec<String> = std::fs::read_dir(locales_dir(root))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| po_path(root, &e.file_name().to_string_lossy()).is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    codes.sort();
    codes
}

pub fn load(root: &Path, code: &str) -> Result<POFile> {
    let path = po_path(root, code);
    rspolib::pofile(path.as_path())
        .map_err(|e| anyhow::anyhow!("{e}"))
        .with_context(|| format!("reading {}", path.display()))
}

/// What one catalogue holds, in the terms of the template.
#[derive(Debug, Default)]
pub struct Report {
    /// Texts of the template in the catalogue with a translation.
    pub translated: usize,
    /// Texts of the template in the catalogue but not translated yet.
    pub untranslated: Vec<Message>,
    /// Texts of the template the catalogue does not have at all.
    pub missing: Vec<Message>,
    /// Entries marked fuzzy: Slint does not show them.
    pub fuzzy: Vec<Message>,
    /// Entries whose English text is no longer in the sources (stale, never shown).
    pub orphans: Vec<(String, String)>,
    /// Plural entries with a different number of forms than the language has, or an empty one,
    /// and entries whose plural-ness differs from the source's.
    pub plural_gaps: Vec<Message>,
    pub total: usize,
}

impl Report {
    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            100.0 * self.translated as f64 / self.total as f64
        }
    }
}

/// The plural rule of a catalogue, from its header.
pub fn plural_rule(po: &POFile) -> Option<PluralForms> {
    po.metadata
        .get("Plural-Forms")
        .and_then(|h| PluralForms::parse(h).ok())
}

pub fn compare(po: &POFile, template: &Template) -> Report {
    let rule = plural_rule(po);
    let mut by_key: BTreeMap<(String, String), &rspolib::POEntry> = BTreeMap::new();
    for e in &po.entries {
        if e.msgid.is_empty() && e.msgctxt.is_none() {
            continue;
        }
        by_key.insert((e.msgctxt.clone().unwrap_or_default(), e.msgid.clone()), e);
    }
    let mut report = Report {
        total: template.len(),
        ..Report::default()
    };
    for (key, message) in template {
        let Some(entry) = by_key.get(key) else {
            report.missing.push(message.clone());
            continue;
        };
        if entry.obsolete {
            report.missing.push(message.clone());
            continue;
        }
        if entry.fuzzy() {
            report.fuzzy.push(message.clone());
            continue;
        }
        let is_plural = message.plural.is_some();
        if is_plural != entry.msgid_plural.is_some() {
            report.plural_gaps.push(message.clone());
            continue;
        }
        if is_plural {
            let want = rule.as_ref().map(|r| r.count);
            let have = entry.msgstr_plural.len();
            if want.is_some_and(|w| w != have) || entry.msgstr_plural.iter().any(String::is_empty) {
                if entry.msgstr_plural.iter().all(String::is_empty) {
                    report.untranslated.push(message.clone());
                } else {
                    report.plural_gaps.push(message.clone());
                }
                continue;
            }
            report.translated += 1;
        } else if entry.msgstr.as_deref().is_none_or(str::is_empty) {
            report.untranslated.push(message.clone());
        } else {
            report.translated += 1;
        }
    }
    for (key, entry) in &by_key {
        if !template.contains_key(key) && !entry.obsolete {
            report.orphans.push(key.clone());
        }
    }
    report
}
