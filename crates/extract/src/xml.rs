//! XML as a stream of elements and text. Nothing is expanded but the five entities of XML itself and characters by
//! number, so that no document can grow by being read.

use crate::out::Out;
use crate::{text, Cx, Document, Error, Limits, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

pub enum Node<'a> {
    Open(&'a str, &'a Attrs),
    Text(&'a str),
    /// Also comes for an element without content.
    Close(&'a str),
}

/// Attributes by their names as written, with the prefix.
pub struct Attrs(Vec<(String, String)>);

impl Attrs {
    /// The attribute of this local name, whatever its prefix; one without a prefix goes first.
    pub fn get(&self, local: &str) -> Option<&str> {
        let bare = self.0.iter().find(|(k, _)| k == local);
        bare.or_else(|| self.0.iter().find(|(k, _)| after_prefix(k) == local && k != local))
            .map(|(_, v)| v.as_str())
    }

    /// The attribute that names a relation: `r:id` beside a plain `id`.
    pub fn relation(&self, local: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k != local && after_prefix(k) == local)
            .map(|(_, v)| v.as_str())
    }
}

/// XML of any kind: the text of each element on a line of its own.
pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let mut said = String::new();
    walk(file, cx.limits, |n| {
        match n {
            Node::Text(t) => said.push_str(t),
            Node::Open(..) | Node::Close(_) => {
                let t = said.trim();
                if !t.is_empty() {
                    out.push(t);
                    out.push("\n");
                }
                said.clear();
            }
        }
        Ok(!out.is_full())
    })?;
    Ok(Document::default())
}

fn after_prefix(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Gives the elements by their local names. `f` says whether to go on.
pub fn walk(xml: &[u8], limits: &Limits, mut f: impl FnMut(Node) -> Result<bool>) -> Result<()> {
    let xml = text::decode_xml(xml);
    let broken = |e: &dyn std::fmt::Display| Error::Broken(format!("XML: {e}"));
    let mut r = Reader::from_str(&xml);
    let mut depth = 0usize;
    loop {
        let e = r.read_event().map_err(|e| broken(&e))?;
        let on = match e {
            Event::Start(ref s) | Event::Empty(ref s) => {
                let (name, attrs) = opened(s).map_err(|e| broken(&e))?;
                let local = after_prefix(&name);
                depth += 1;
                if depth > limits.depth {
                    return Err(Error::Limit("nested elements"));
                }
                let mut on = f(Node::Open(local, &attrs))?;
                if matches!(e, Event::Empty(_)) {
                    depth -= 1;
                    on = on && f(Node::Close(local))?;
                }
                on
            }
            Event::End(s) => {
                depth = depth.saturating_sub(1);
                f(Node::Close(after_prefix(s.name().as_ref())))?
            }
            Event::Text(t) => f(Node::Text(&t))?,
            Event::CData(t) => f(Node::Text(&t))?,
            Event::GeneralRef(t) => match entity(&t) {
                Some(c) => f(Node::Text(c.encode_utf8(&mut [0; 4])))?,
                None => true,
            },
            Event::Eof if depth > 0 => return Err(Error::Broken("XML ends within an element".into())),
            Event::Eof => return Ok(()),
            _ => true,
        };
        if !on {
            return Ok(());
        }
    }
}

fn opened(s: &BytesStart) -> std::result::Result<(String, Attrs), quick_xml::events::attributes::AttrError> {
    let mut attrs = Vec::new();
    for a in s.attributes().with_checks(false) {
        let a = a?;
        attrs.push((a.key.as_ref().to_string(), unescape(&a.value)));
    }
    Ok((s.name().as_ref().to_string(), Attrs(attrs)))
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            let n = name.strip_prefix('#')?;
            let n = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(n)?
        }
    })
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let named = rest.find(';').and_then(|end| Some((entity(&rest[1..end])?, end)));
        match named {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(xml: &str, depth: usize) -> Result<String> {
        let limits = Limits {
            depth,
            ..Default::default()
        };
        let mut out = String::new();
        walk(xml.as_bytes(), &limits, |n| {
            match n {
                Node::Open(n, a) => out += &format!("<{n} {}>", a.get("v").unwrap_or("")),
                Node::Close(n) => out += &format!("</{n}>"),
                Node::Text(t) => out += t,
            }
            Ok(true)
        })?;
        Ok(out)
    }

    #[test]
    fn elements_entities_and_attributes() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE a [<!ENTITY e "xx">]><w:a w:v="1&amp;2">b&lt;&#x44F;&e;<c/></w:a>"#;
        assert_eq!(seen(xml, 9).unwrap(), "<a 1&2>b<я<c ></c></a>");
    }

    #[test]
    fn a_file_of_any_kind() {
        let xml = b"<?xml version='1.0'?><a>one <b c='no'>two</b>\n three&amp;</a>";
        let d = crate::extract(xml, &Limits::default()).unwrap();
        assert_eq!(
            (d.text.as_str(), d.content_type.as_str()),
            ("one\ntwo\nthree&\n", "application/xml")
        );
    }

    #[test]
    fn what_is_too_deep_or_broken_is_refused() {
        assert_eq!(seen("<a><a><a/></a></a>", 2), Err(Error::Limit("nested elements")));
        assert!(matches!(seen("<a><b></a>", 9), Err(Error::Broken(_))));
        assert!(matches!(seen("<a>", 9), Err(Error::Broken(_))));
    }
}
