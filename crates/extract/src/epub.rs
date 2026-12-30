//! Books: a package of pages in HTML, and a part that says their order.

use crate::ooxml::place;
use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Node};
use crate::{Cx, Document, Error, Limits, Result};
use std::collections::{HashMap, HashSet};

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let pack = Pack::open(file, cx)?;
    let mut book = None;
    walk(&pack.must("META-INF/container.xml")?, cx.limits, |n| {
        if let Node::Open("rootfile", a) = n {
            book = a.get("full-path").map(str::to_string);
        }
        Ok(book.is_none())
    })?;
    let book = book.ok_or_else(|| Error::Broken("the book names no content".into()))?;
    let dir = book.rsplit_once('/').map_or("", |(d, _)| d);
    let mut doc = Document::default();
    let (mut parts, mut order) = (HashMap::new(), Vec::new());
    let (mut said, mut words) = (String::new(), Vec::new());
    walk(&pack.must(&book)?, cx.limits, |n| {
        match n {
            Node::Open(name, a) => {
                said.clear();
                let get = |k: &str| a.get(k).unwrap_or("").to_string();
                match name {
                    "item" => {
                        parts.insert(get("id"), (place(dir, &unescaped(&get("href"))), get("media-type")));
                    }
                    "itemref" => order.push(get("idref")),
                    "meta" if a.get("property") == Some("dcterms:modified") => doc.modified = Some(String::new()),
                    _ => {}
                }
            }
            Node::Text(t) => said.push_str(t),
            Node::Close(name) => {
                let t = Some(said.trim().to_string()).filter(|t| !t.is_empty());
                match name {
                    "title" if doc.title.is_none() => doc.title = t,
                    "creator" => doc.authors.extend(t),
                    "identifier" | "publisher" | "contributor" | "rights" | "source" | "relation" | "coverage"
                    | "type" => {
                        let key = crate::more(name).zip(t);
                        // (of several the first)
                        if let Some((k, t)) = key {
                            doc.more.entry(k).or_insert(t);
                        }
                    }
                    "subject" => words.extend(t),
                    "description" if doc.description.is_none() => doc.description = t,
                    "date" if doc.created.is_none() => doc.created = t,
                    "language" if doc.language.is_none() => doc.language = t,
                    "meta" if doc.modified.as_deref() == Some("") => doc.modified = t,
                    _ => {}
                }
                said.clear();
            }
        }
        Ok(true)
    })?;
    doc.keywords = (!words.is_empty()).then(|| words.join(", "));
    if let Some(xml) = pack.part("META-INF/encryption.xml")? {
        if pages_locked(&xml, &parts, cx.limits)? {
            return Err(Error::Encrypted);
        }
    }
    // (each page once, however often it is named)
    for id in order {
        let Some((part, kind)) = parts.remove(&id) else {
            continue;
        };
        if out.is_full() || !kind.contains("html") {
            continue;
        }
        if let Some(page) = pack.part(&part)? {
            crate::html::read(&page, cx, out)?;
            out.push("\n");
        }
    }
    Ok(doc)
}

/// Whether pages are encrypted; that fonts are is usual and harms nobody.
fn pages_locked(xml: &[u8], parts: &HashMap<String, (String, String)>, limits: &Limits) -> Result<bool> {
    let pages = parts.values().filter(|(_, kind)| kind.contains("html"));
    let pages: HashSet<&str> = pages.map(|(part, _)| part.as_str()).collect();
    let mut locked = false;
    walk(xml, limits, |n| {
        if let Node::Open("CipherReference", a) = n {
            locked = pages.contains(unescaped(a.get("URI").unwrap_or("")).as_str());
        }
        Ok(!locked)
    })?;
    Ok(locked)
}

/// `a%20b` as `a b`.
fn unescaped(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = |k: usize| b.get(i + k).and_then(|c| char::from(*c).to_digit(16));
        match (b[i], hex(1), hex(2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
