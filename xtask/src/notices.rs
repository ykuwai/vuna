//! The licences of the software inside a vuna.app, gathered into one text file
//! (`Contents/Resources/Licenses.txt`, opened from About vuna): the crates compiled into vuna, the
//! libraries in Frameworks, the font and the icons. Permissive licences ask for their text to go
//! with every copy, and the LGPL for a word on where the source is.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// One piece of software and what its licence files say.
struct Part {
    /// `serde 1.0.0`.
    title: String,
    /// `MIT OR Apache-2.0`; empty when only the files say it.
    license: String,
    source: String,
    texts: Vec<String>,
}

/// Writes the file for the build that `cargo_args` made and the libraries in `frameworks`.
pub fn write(
    root: &Path,
    cargo_args: &[&str],
    frameworks: &Path,
    app_store: bool,
    dest: &Path,
) -> Result<()> {
    let mut parts = crates(root, cargo_args, app_store)?;
    parts.extend(libraries(root, frameworks)?);
    for (title, license, source, file) in [
        (
            "Inter (font)",
            "OFL-1.1",
            "https://github.com/rsms/inter",
            "assets/fonts/Inter-LICENSE.txt",
        ),
        // The text of the Apache licence is in the file anyway, from the crates under it.
        (
            "Material Symbols (icons)",
            "Apache-2.0",
            "https://github.com/google/material-design-icons",
            "",
        ),
    ] {
        parts.push(Part {
            title: title.into(),
            license: license.into(),
            source: source.into(),
            texts: match file {
                "" => Vec::new(),
                file => vec![fs::read_to_string(root.join(file))?],
            },
        });
    }
    let count = parts.len();
    fs::write(dest, render(&parts))?;
    println!("  licenses of {count} pieces of software");
    Ok(())
}

/// The crates compiled into vuna, without vuna's own and without what only builds it.
fn crates(root: &Path, cargo_args: &[&str], app_store: bool) -> Result<Vec<Part>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let rustc = Command::new("rustc").arg("-vV").output()?;
    let host = String::from_utf8_lossy(&rustc.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .context("rustc -vV names no host")?;
    let out = Command::new(cargo)
        .current_dir(root)
        .args(["metadata", "--format-version", "1", "--locked"])
        .args(["--filter-platform", &host])
        .args(["--manifest-path", "crates/vuna-app/Cargo.toml"])
        .args(cargo_args)
        .output()?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let meta: Value = serde_json::from_slice(&out.stdout)?;
    let used = compiled_in(&meta, "vuna-app")?;
    let mut parts = Vec::new();
    for package in meta["packages"].as_array().into_iter().flatten() {
        let text = |key: &str| package[key].as_str().unwrap_or_default().to_owned();
        let name = text("name");
        if !used.contains(&text("id")) || name.starts_with("vuna-") {
            continue;
        }
        let manifest = PathBuf::from(text("manifest_path"));
        let dir = manifest.parent().unwrap_or(root);
        let slint = text("license").contains("LicenseRef-Slint");
        parts.push(Part {
            title: format!("{name} {}", text("version")),
            license: if slint && app_store {
                "Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0 \
                 (https://slint.dev/agreements/slint-royalty-free-license.pdf)"
                    .into()
            } else {
                text("license")
            },
            source: text("repository"),
            // Slint's files hold all three of its licences: the line above says which one.
            texts: if slint { Vec::new() } else { texts_in(dir) },
        });
    }
    Ok(parts)
}

/// The ids of the packages `from` is linked with, itself included (no build or dev dependencies).
fn compiled_in(meta: &Value, from: &str) -> Result<BTreeSet<String>> {
    let nodes: HashMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let first = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["name"] == from)
        .and_then(|p| p["id"].as_str())
        .with_context(|| format!("no package {from}"))?;
    let mut seen = BTreeSet::from([first.to_owned()]);
    let mut queue = VecDeque::from([first]);
    while let Some(id) = queue.pop_front() {
        let deps = nodes.get(id).and_then(|n| n["deps"].as_array());
        for dep in deps.into_iter().flatten() {
            let linked = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| k["kind"].is_null());
            if let Some(id) = dep["pkg"].as_str()
                && linked
                && seen.insert(id.to_owned())
            {
                queue.push_back(id);
            }
        }
    }
    Ok(seen)
}

/// The libraries in Frameworks: vuna's own LGPL build of mpv and FFmpeg, and Homebrew's.
fn libraries(root: &Path, frameworks: &Path) -> Result<Vec<Part>> {
    let brew = Command::new("brew").arg("--prefix").output();
    let brew = brew
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .context("brew --prefix did not run")?;
    let own = root.join("vendor/mpv-lgpl/lib");
    let mut kegs = BTreeSet::new();
    let mut unknown = Vec::new();
    for entry in fs::read_dir(frameworks)? {
        let name = entry?.file_name();
        if own.join(&name).exists() {
            continue;
        }
        match keg_of(&brew, Path::new(&name)) {
            Some(keg) => {
                kegs.insert(keg);
            }
            None => unknown.push(name.to_string_lossy().into_owned()),
        }
    }
    if !unknown.is_empty() {
        bail!(
            "no Homebrew formula found for {}: its licence cannot be shipped",
            unknown.join(", ")
        );
    }
    let mut parts = vec![own_build(
        root,
        "FFmpeg",
        "ffmpeg",
        ".tar.xz",
        "COPYING.LGPLv2.1",
    )?];
    parts.push(own_build(root, "mpv", "mpv", ".tar.gz", "LICENSE.LGPL")?);
    for keg in kegs {
        let version = file_name(&keg);
        let name = keg.parent().map(file_name).unwrap_or_default();
        // Only gettext's libintl is in the app, which is LGPL (its text comes with FFmpeg's); the
        // formula's own file is the GPL of the programs.
        let intl = name == "gettext";
        let texts = if intl { Vec::new() } else { texts_in(&keg) };
        if !intl && texts.is_empty() {
            bail!("no licence file in {}", keg.display());
        }
        parts.push(Part {
            title: if intl {
                format!("libintl from gettext {version}")
            } else {
                format!("{name} {version}")
            },
            license: match name.as_str() {
                "gettext" => "LGPL-2.1-or-later".into(),
                // Its file holds the texts of all three it may be used under.
                "uchardet" => {
                    "MPL-1.1 (chosen from MPL-1.1, GPL-2.0-or-later or LGPL-2.1-or-later)".into()
                }
                _ => String::new(),
            },
            source: format!(
                "https://formulae.brew.sh/formula/{name} (the source, unchanged: brew fetch \
                 --build-from-source {name})"
            ),
            texts,
        });
    }
    Ok(parts)
}

/// `…/Cellar/<formula>/<version>` of the library called `name`.
fn keg_of(brew: &Path, name: &Path) -> Option<PathBuf> {
    let linked = brew.join("lib").join(name);
    let file = if linked.exists() {
        linked
    } else {
        // A formula Homebrew does not link into lib.
        fs::read_dir(brew.join("opt"))
            .ok()?
            .flatten()
            .map(|e| e.path().join("lib").join(name))
            .find(|p| p.exists())?
    };
    let cellar = fs::canonicalize(brew.join("Cellar")).ok()?;
    let real = fs::canonicalize(file).ok()?;
    let mut inside = real.strip_prefix(&cellar).ok()?.components();
    Some(cellar.join(inside.next()?).join(inside.next()?))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// FFmpeg or mpv, as scripts/build-libmpv-lgpl.sh built it: the licence is in its source archive.
fn own_build(root: &Path, name: &str, slug: &str, suffix: &str, file: &str) -> Result<Part> {
    let built = fs::read_to_string(root.join("vendor/mpv-lgpl/BUILT-FROM.txt"))
        .context("vendor/mpv-lgpl/BUILT-FROM.txt")?;
    let version = built
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|rest| rest.split_whitespace().next())
        .with_context(|| format!("BUILT-FROM.txt names no {name}"))?;
    let archive = root
        .join("vendor/archives")
        .join(format!("{slug}-{version}{suffix}"));
    let out = Command::new("tar")
        .arg("-xOf")
        .arg(&archive)
        .arg(format!("{slug}-{version}/{file}"))
        .output()?;
    if !out.status.success() || out.stdout.is_empty() {
        bail!("no {file} in {}", archive.display());
    }
    Ok(Part {
        title: format!("{name} {version}"),
        license: "LGPL-2.1-or-later".into(),
        source: "built from the unchanged release by scripts/build-libmpv-lgpl.sh in \
                 https://github.com/ykuwai/vuna"
            .into(),
        texts: vec![String::from_utf8_lossy(&out.stdout).into_owned()],
    })
}

/// The licence files of a source folder: at its top and one level down (a library a crate brings
/// along, such as whisper.cpp, keeps its own there).
fn texts_in(dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut look = vec![dir.to_path_buf()];
    look.extend(
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir()),
    );
    for dir in look {
        files.extend(
            fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_license_file(&file_name(p))),
        );
    }
    files.sort();
    files
        .iter()
        .filter_map(|p| fs::read(p).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

fn is_license_file(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let code = [
        ".RS", ".PY", ".C", ".H", ".SH", ".TOML", ".JSON", ".HTML", ".CFG",
    ];
    [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "COPYRIGHT",
        "NOTICE",
        "UNLICENSE",
        "LGPL-",
    ]
    .iter()
    .any(|start| name.starts_with(start))
        && !code.iter().any(|end| name.ends_with(end))
}

/// The list of all parts, then each licence text once, under the parts it belongs to.
fn render(parts: &[Part]) -> String {
    let mut out = String::from(
        "vuna is built with the software below. Each belongs to its authors and is used under its \
         own license. The texts of the licenses follow the list.\n\n",
    );
    let mut texts: BTreeMap<String, (String, Vec<&str>)> = BTreeMap::new();
    for part in parts {
        out.push_str(&part.title);
        for more in [&part.license, &part.source] {
            if !more.is_empty() {
                out.push_str("\n    ");
                out.push_str(more);
            }
        }
        out.push('\n');
        for text in &part.texts {
            // The same text with other line breaks is the same text.
            let key = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if key.is_empty() {
                continue;
            }
            let entry = texts
                .entry(key)
                .or_insert_with(|| (text.trim().replace("\r\n", "\n"), Vec::new()));
            if !entry.1.contains(&part.title.as_str()) {
                entry.1.push(&part.title);
            }
        }
    }
    for (text, of) in texts.values() {
        out.push_str(&format!(
            "\n{}\n{}\n\n{text}\n",
            "=".repeat(80),
            of.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn licence_files_are_told_from_code() {
        for name in [
            "LICENSE",
            "License-MIT",
            "COPYING.LGPLv2.1",
            "UNLICENSE",
            "LICENCE.txt",
            "LGPL-2.1-or-later.txt",
        ] {
            assert!(is_license_file(name), "{name}");
        }
        for name in [
            "license.rs",
            "README.md",
            "licenses.json",
            "license-checker.cfg",
        ] {
            assert!(!is_license_file(name), "{name}");
        }
    }

    #[test]
    fn a_shared_text_is_written_once_under_every_name() {
        let part = |title: &str, text: &str| Part {
            title: title.into(),
            license: "MIT".into(),
            source: String::new(),
            texts: vec![text.into()],
        };
        let out = render(&[
            part("a 1", "Do what\r\nyou like"),
            part("b 2", "Do what you\nlike"),
        ]);
        assert!(out.contains("a 1\n    MIT\n"));
        assert!(out.contains("a 1, b 2\n\nDo what\nyou like\n"));
        assert_eq!(out.matches("you like").count(), 1);
    }

    #[test]
    fn only_what_is_linked_counts() {
        let meta = serde_json::json!({
            "packages": [{ "name": "app", "id": "app" }],
            "resolve": { "nodes": [
                { "id": "app", "deps": [
                    { "pkg": "lib", "dep_kinds": [{ "kind": null }] },
                    { "pkg": "gen", "dep_kinds": [{ "kind": "build" }] },
                    { "pkg": "check", "dep_kinds": [{ "kind": "dev" }] },
                ] },
                { "id": "lib", "deps": [{ "pkg": "deep", "dep_kinds": [{ "kind": null }] }] },
            ] },
        });
        let ids: Vec<_> = compiled_in(&meta, "app").unwrap().into_iter().collect();
        assert_eq!(ids, ["app", "deep", "lib"]);
    }

    /// The crates of this very build: found, and nearly all with their licence text.
    #[test]
    fn the_crates_of_vuna_come_with_their_licences() {
        let parts = crates(&crate::util::repo_root(), &[], true).unwrap();
        assert!(parts.len() > 100, "{}", parts.len());
        assert!(parts.iter().all(|p| !p.title.starts_with("vuna-")));
        let slint = parts
            .iter()
            .find(|p| p.title.starts_with("slint "))
            .unwrap();
        assert!(slint.license.contains("Royalty-free"));
        let bare = parts.iter().filter(|p| p.texts.is_empty()).count();
        assert!(
            bare * 4 < parts.len(),
            "{bare} of {} without a text",
            parts.len()
        );
    }
}
