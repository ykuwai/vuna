//! A small XML tree for the three kinds of documents DLNA deals in (device descriptions, SOAP
//! envelopes, DIDL-Lite), and the escaping that goes back the other way.
//!
//! Names are compared by their local part (`s:Envelope`, `SOAP-ENV:Envelope` and `Envelope` are
//! the same here), because real devices use every prefix there is. Text is unescaped, CDATA is
//! kept as text, and nothing is ever fetched or expanded from a DOCTYPE, so a hostile device
//! can do no more than send a document that does not parse.

use quick_xml::Reader;
use quick_xml::events::Event;

/// A document larger than this is refused (a description is a few KiB).
pub const MAX_XML_BYTES: usize = 1024 * 1024;
/// Nesting deeper than this is refused.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    /// The local name, without a prefix.
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// The text directly inside the element, trimmed.
    pub text: String,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of the first child with this name, empty text counted as absent.
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name)
            .map(|c| c.text.as_str())
            .filter(|t| !t.is_empty())
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The first descendant (depth first, this node excluded) with this name.
    pub fn find(&self, name: &str) -> Option<&Node> {
        for c in &self.children {
            if c.name == name {
                return Some(c);
            }
            if let Some(n) = c.find(name) {
                return Some(n);
            }
        }
        None
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("bad XML: {0}")]
pub struct XmlError(pub String);

fn err(e: impl std::fmt::Display) -> XmlError {
    XmlError(e.to_string())
}

/// Parses a document and returns its root element.
pub fn parse(input: &str) -> Result<Node, XmlError> {
    if input.len() > MAX_XML_BYTES {
        return Err(XmlError("the document is too large".into()));
    }
    let mut reader = Reader::from_str(input);
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    loop {
        match reader.read_event().map_err(err)? {
            Event::Start(e) => {
                if stack.len() >= MAX_DEPTH {
                    return Err(XmlError("nested too deep".into()));
                }
                stack.push(open(&e)?);
            }
            Event::Empty(e) => {
                let node = open(&e)?;
                close(node, &mut stack, &mut root);
            }
            Event::End(_) => {
                let node = stack
                    .pop()
                    .ok_or_else(|| XmlError("an end tag without a start".into()))?;
                close(node, &mut stack, &mut root);
            }
            Event::Text(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t.xml10_content().map_err(err)?);
                }
            }
            Event::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t.decode().map_err(err)?);
                }
            }
            Event::GeneralRef(r) => {
                let piece = match r.resolve_char_ref().map_err(err)? {
                    Some(c) => c.to_string(),
                    None => match &*r.decode().map_err(err)? {
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "amp" => "&".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        // An entity that a DOCTYPE would define: not expanded.
                        _ => String::new(),
                    },
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&piece);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(XmlError("the document ends inside an element".into()));
    }
    let mut root = root.ok_or_else(|| XmlError("no root element".into()))?;
    trim_all(&mut root);
    Ok(root)
}

fn open(e: &quick_xml::events::BytesStart<'_>) -> Result<Node, XmlError> {
    let mut node = Node {
        name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
        ..Node::default()
    };
    for a in e.attributes().with_checks(false) {
        let a = a.map_err(err)?;
        let key = String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned();
        let value = a
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(err)?
            .into_owned();
        node.attrs.push((key, value));
    }
    Ok(node)
}

fn close(node: Node, stack: &mut [Node], root: &mut Option<Node>) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(node),
        None => {
            if root.is_none() {
                *root = Some(node);
            }
        }
    }
}

fn trim_all(n: &mut Node) {
    n.text = n.text.trim().to_string();
    n.children.iter_mut().for_each(trim_all);
}

/// Escapes text or an attribute value for putting inside an element or a double-quoted
/// attribute. Characters XML 1.0 cannot carry at all are dropped.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_names_text_attributes_and_cdata() {
        let n = parse(
            r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="x" s:a="1 &amp; 2"><s:Body><u:Foo xmlns:u="y"> a &lt;b&gt; &#26085; <![CDATA[<raw>]]></u:Foo><Empty/></s:Body></s:Envelope>"#,
        )
        .unwrap();
        assert_eq!(n.name, "Envelope");
        assert_eq!(n.attr("a"), Some("1 & 2"));
        let foo = n.find("Foo").unwrap();
        assert_eq!(foo.text, "a <b> 日 <raw>");
        assert!(n.find("Empty").is_some());
    }

    #[test]
    fn broken_documents_are_errors_not_panics() {
        assert!(parse("").is_err());
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("plain").is_err());
        assert!(parse(&"<a>".repeat(200)).is_err());
        let big = format!("<a>{}</a>", "x".repeat(MAX_XML_BYTES));
        assert!(parse(&big).is_err());
    }

    #[test]
    fn a_doctype_entity_is_not_expanded() {
        let n =
            parse(r#"<!DOCTYPE a [<!ENTITY e SYSTEM "file:///etc/passwd">]><a>x&e;y</a>"#).unwrap();
        assert_eq!(n.text, "xy");
    }

    #[test]
    fn escape_round_trips_through_parse() {
        let s = "a & <b> \"c\" 'd' 日本語 \u{1}x";
        let n = parse(&format!("<t a=\"{}\">{}</t>", escape(s), escape(s))).unwrap();
        let want = "a & <b> \"c\" 'd' 日本語 x";
        assert_eq!(n.text, want);
        assert_eq!(n.attr("a"), Some(want));
    }
}
