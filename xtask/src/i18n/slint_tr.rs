//! Finds the `@tr(...)` texts in `.slint` sources: the template of the catalogues.
//!
//! The context of a text is what Slint uses to look it up in a `.po`: the `"context" => ` written
//! in the call, else the name of the `component` or `global` the call is in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A text to translate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub context: String,
    pub id: String,
    /// The plural form of the English text, for a call with `| "..." % n`.
    pub plural: Option<String>,
    /// Where it is written (`file:line`), first place first.
    pub places: Vec<String>,
}

pub type Template = BTreeMap<(String, String), Message>;

/// Every `.slint` file under `dir`, in a stable order.
pub fn slint_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "slint") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The messages of every file, merged (the same text in the same context is one message).
pub fn template_of(files: &[PathBuf], root: &Path) -> Template {
    let mut template = Template::new();
    for file in files {
        let Ok(source) = std::fs::read_to_string(file) else {
            continue;
        };
        let name = file
            .strip_prefix(root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        for (message, line) in extract(&source) {
            let place = format!("{name}:{line}");
            template
                .entry((message.context.clone(), message.id.clone()))
                .and_modify(|m| {
                    m.places.push(place.clone());
                    if m.plural.is_none() {
                        m.plural = message.plural.clone();
                    }
                })
                .or_insert(Message {
                    places: vec![place],
                    ..message
                });
        }
    }
    template
}

/// The messages of one source, each with its line.
pub fn extract(source: &str) -> Vec<(Message, usize)> {
    let mut scan = Scanner {
        text: source.as_bytes(),
        at: 0,
        line: 1,
    };
    let mut out = Vec::new();
    // The context of each open brace: a component or global gives its name, anything else the
    // one outside it.
    let mut stack: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    let mut previous_word = String::new();
    while let Some(c) = scan.peek() {
        match c {
            b'/' if scan.starts_with("//") => scan.skip_line(),
            b'/' if scan.starts_with("/*") => scan.skip_block_comment(),
            b'"' => {
                scan.string();
            }
            b'{' => {
                let inherited = stack.last().cloned().unwrap_or_default();
                stack.push(pending.take().unwrap_or(inherited));
                scan.bump();
            }
            b'}' => {
                stack.pop();
                scan.bump();
            }
            b'@' if scan.starts_with("@tr") => {
                let line = scan.line;
                scan.at += 3;
                scan.skip_space();
                if scan.peek() == Some(b'(')
                    && let Some(call) = scan.tr_call()
                {
                    let context = call
                        .context
                        .unwrap_or_else(|| stack.last().cloned().unwrap_or_default());
                    out.push((
                        Message {
                            context,
                            id: call.id,
                            plural: call.plural,
                            places: Vec::new(),
                        },
                        line,
                    ));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let word = scan.word();
                if (previous_word == "component" || previous_word == "global") && pending.is_none()
                {
                    pending = Some(word.clone());
                }
                previous_word = word;
                continue;
            }
            _ => scan.bump(),
        }
        if !c.is_ascii_whitespace() && !(c.is_ascii_alphanumeric() || c == b'_') {
            previous_word.clear();
        }
    }
    out
}

struct Call {
    context: Option<String>,
    id: String,
    plural: Option<String>,
}

struct Scanner<'a> {
    text: &'a [u8],
    at: usize,
    line: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn bump(&mut self) {
        if self.peek() == Some(b'\n') {
            self.line += 1;
        }
        self.at += 1;
    }

    fn starts_with(&self, s: &str) -> bool {
        self.text[self.at..].starts_with(s.as_bytes())
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.bump();
        }
    }

    fn skip_line(&mut self) {
        while self.peek().is_some_and(|c| c != b'\n') {
            self.at += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        self.at += 2;
        while self.peek().is_some() && !self.starts_with("*/") {
            self.bump();
        }
        self.at = (self.at + 2).min(self.text.len());
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.text[start..self.at]).into_owned()
    }

    /// A string literal at the cursor, unescaped.
    fn string(&mut self) -> String {
        let mut out: Vec<u8> = Vec::new();
        self.bump(); // the opening quote
        while let Some(c) = self.peek() {
            match c {
                b'"' => {
                    self.bump();
                    break;
                }
                b'\\' => {
                    self.bump();
                    let Some(e) = self.peek() else { break };
                    self.bump();
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'u' if self.peek() == Some(b'{') => {
                            self.bump();
                            let start = self.at;
                            while self.peek().is_some_and(|c| c != b'}') {
                                self.at += 1;
                            }
                            let hex = std::str::from_utf8(&self.text[start..self.at]).unwrap_or("");
                            self.at += 1;
                            if let Some(ch) =
                                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                            {
                                let mut buf = [0; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                        }
                        other => out.push(other),
                    }
                }
                _ => {
                    out.push(c);
                    self.bump();
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// The call after `@tr`, the cursor on its `(`. Leaves the cursor after the `)`.
    fn tr_call(&mut self) -> Option<Call> {
        self.bump(); // (
        self.skip_space();
        if self.peek() != Some(b'"') {
            return None;
        }
        let first = self.string();
        self.skip_space();
        let (context, id) = if self.starts_with("=>") {
            self.at += 2;
            self.skip_space();
            if self.peek() != Some(b'"') {
                return None;
            }
            (Some(first), self.string())
        } else {
            (None, first)
        };
        self.skip_space();
        let mut plural = None;
        if self.peek() == Some(b'|') {
            self.bump();
            self.skip_space();
            if self.peek() == Some(b'"') {
                plural = Some(self.string());
            }
        }
        // The rest (`% n`, the arguments) up to the closing parenthesis.
        let mut depth = 1;
        while let Some(c) = self.peek() {
            match c {
                b'"' => {
                    self.string();
                }
                b'(' => {
                    depth += 1;
                    self.bump();
                }
                b')' => {
                    depth -= 1;
                    self.bump();
                    if depth == 0 {
                        break;
                    }
                }
                _ => self.bump(),
            }
        }
        Some(Call {
            context,
            id,
            plural,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(source: &str) -> Vec<(String, String, Option<String>)> {
        extract(source)
            .into_iter()
            .map(|(m, _)| (m.context, m.id, m.plural))
            .collect()
    }

    #[test]
    fn the_context_is_the_component_or_global() {
        let got = found(
            r#"
            // @tr("in a comment")
            export global Strings {
                out property <string> a: @tr("One");
                public pure function f(n: string) -> string { return @tr("Two {}", n); }
            }
            component Row inherits Rectangle {
                Text { text: @tr("Three"); }
                in property <[S]> xs: [{ label: @tr("Four") }];
            }
            "#,
        );
        assert_eq!(
            got,
            [
                ("Strings".into(), "One".into(), None),
                ("Strings".into(), "Two {}".into(), None),
                ("Row".into(), "Three".into(), None),
                ("Row".into(), "Four".into(), None),
            ]
        );
    }

    #[test]
    fn an_explicit_context_and_a_plural_are_read() {
        let got = found(
            r#"component A { x: @tr("Menu" => "Open \"it\"\n"); y: @tr("{} item" | "{} items" % n, n); }"#,
        );
        assert_eq!(
            got,
            [
                ("Menu".into(), "Open \"it\"\n".into(), None),
                ("A".into(), "{} item".into(), Some("{} items".into())),
            ]
        );
    }

    #[test]
    fn strings_and_comments_do_not_confuse_the_braces() {
        let got = found(
            r#"
            component A { t: "}{ @tr(\"no\")"; /* } */ u: @tr("Yes"); }
            component B { v: @tr("Also"); }
            "#,
        );
        assert_eq!(
            got,
            [
                ("A".into(), "Yes".into(), None),
                ("B".into(), "Also".into(), None),
            ]
        );
    }

    #[test]
    fn lines_are_counted() {
        let got = extract("component A {\n\n  x: @tr(\"L\");\n}");
        assert_eq!(got[0].1, 3);
    }
}
