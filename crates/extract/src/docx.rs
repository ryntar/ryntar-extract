//! Word documents. The order of the text: headers, the body with notes and comments where they are referred
//! to, footers, then charts and the files within the document. What was deleted while changes were tracked is left out.

use crate::numbering::Numbering;
use crate::ooxml::{self, Relation};
use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Node};
use crate::{inner, Cx, Document, Limits, Result};
use std::collections::HashMap;

/// Text of notes by their ids.
type Notes = HashMap<String, String>;

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let limits = cx.limits;
    let pack = Pack::open(file, cx)?;
    let mut doc = Document::default();
    ooxml::properties(&pack, limits, &mut doc)?;
    let main = ooxml::main_part(&pack, "word/document.xml", limits)?;
    let all = ooxml::relations(&pack, &main, limits)?;
    let body = pack.must(&main)?;

    let (heads, feet) = heads_and_feet(&body, &all, limits)?;
    let of = |kind: &str| -> Result<Option<Vec<u8>>> {
        Ok(part_of(&all, kind).map(|p| pack.part(p)).transpose()?.flatten())
    };
    let notes = |kind: &str, name: &str| of(kind)?.map_or(Ok(Notes::new()), |xml| notes(&xml, name, limits));
    let mut w = Writer {
        foot: notes("footnotes", "footnote")?,
        end: notes("endnotes", "endnote")?,
        comments: notes("comments", "comment")?,
        numbers: Numbering::read(of("numbering")?.as_deref(), of("styles")?.as_deref(), limits)?,
        ..Default::default()
    };
    let mut seen = Vec::new();
    let (first, last) = (heads.len(), feet.len());
    for (i, part) in heads.iter().chain(&feet).enumerate() {
        if i == first {
            w.story(&body, limits, out)?;
        }
        if let Some(xml) = pack.part(part)? {
            w.story(&xml, limits, out)?;
        }
    }
    if last == 0 {
        w.story(&body, limits, out)?;
    }
    ooxml::drawings(&pack, &all, limits, out)?;
    for part in heads.iter().chain(&feet) {
        inner::read(&pack, &ooxml::relations(&pack, part, limits)?, cx, &mut seen, out)?;
    }
    inner::read(&pack, &all, cx, &mut seen, out)?;
    Ok(doc)
}

fn part_of<'a>(all: &'a [Relation], kind: &str) -> Option<&'a str> {
    all.iter().find(|r| r.kind == kind)?.part.as_deref()
}

/// The parts of headers and footers that the sections use, each once.
fn heads_and_feet(body: &[u8], all: &[Relation], limits: &Limits) -> Result<(Vec<String>, Vec<String>)> {
    let (mut heads, mut feet) = (Vec::new(), Vec::new());
    walk(body, limits, |n| {
        if let Node::Open(name @ ("headerReference" | "footerReference"), a) = n {
            let id = a.relation("id").unwrap_or("");
            let list = if name == "headerReference" {
                &mut heads
            } else {
                &mut feet
            };
            if let Some(part) = all.iter().find(|r| r.id == id).and_then(|r| r.part.clone()) {
                if !list.contains(&part) {
                    list.push(part);
                }
            }
        }
        Ok(true)
    })?;
    Ok((heads, feet))
}

/// Notes, or comments, which also say whose they are.
fn notes(xml: &[u8], of: &str, limits: &Limits) -> Result<Notes> {
    let mut all = Notes::new();
    let mut w = Writer::default();
    let mut left = limits.text;
    let mut note: Option<(String, Out)> = None;
    walk(xml, limits, |n| {
        match n {
            // (the lines above the notes are kept as notes, too)
            Node::Open(name, a) if name == of => {
                let real = matches!(a.get("type"), None | Some("normal"));
                note = real.then(|| (a.get("id").unwrap_or("").to_string(), Out::new(left)));
                if let (Some((_, out)), "comment") = (&mut note, of) {
                    out.push("\tComment by ");
                    out.push(a.get("author").unwrap_or(""));
                    out.push(": ");
                }
            }
            Node::Close(name) if name == of => {
                if let Some((id, out)) = note.take() {
                    let text = out.done().0;
                    left -= text.len();
                    all.insert(id, text.trim_end().to_string());
                }
            }
            n => {
                if let Some((_, out)) = &mut note {
                    w.node(n, out);
                }
            }
        }
        Ok(true)
    })?;
    Ok(all)
}

#[derive(Default)]
struct Writer {
    foot: Notes,
    end: Notes,
    comments: Notes,
    numbers: Numbering,
    /// Within `w:t`.
    reads: bool,
    /// Within something that is not shown: a deletion, or the older form of a drawing.
    hidden: usize,
    /// Within the properties of a paragraph: its style, list and level.
    about: Option<(Option<String>, Option<String>, Option<usize>)>,
}

impl Writer {
    fn story(&mut self, xml: &[u8], limits: &Limits, out: &mut Out) -> Result<()> {
        walk(xml, limits, |n| {
            self.node(n, out);
            Ok(!out.is_full())
        })
    }

    fn node(&mut self, n: Node, out: &mut Out) {
        const HIDDEN: [&str; 4] = ["Fallback", "del", "moveFrom", "pPrChange"];
        match n {
            Node::Open(name, _) if HIDDEN.contains(&name) => self.hidden += 1,
            Node::Close(name) if HIDDEN.contains(&name) => self.hidden = self.hidden.saturating_sub(1),
            _ if self.hidden > 0 => {}
            Node::Open("pPr", _) => self.about = Some(Default::default()),
            Node::Close("pPr") => {
                if let Some((style, list, level)) = self.about.take() {
                    if let Some(n) = self.numbers.next(list.as_deref(), level, style.as_deref()) {
                        out.push(&n);
                    }
                }
            }
            Node::Open(name, a) if self.about.is_some() => {
                let (style, list, level) = self.about.get_or_insert_with(Default::default);
                let val = a.get("val").map(str::to_string);
                match name {
                    "pStyle" => *style = val,
                    "numId" => *list = val,
                    "ilvl" => *level = val.and_then(|v| v.parse().ok()),
                    _ => {}
                }
            }
            Node::Open("t", _) => self.reads = true,
            Node::Close("t") => self.reads = false,
            Node::Text(t) if self.reads => out.push(t),
            Node::Open("tab", _) => out.push("\t"),
            Node::Open("br" | "cr", _) => out.push("\n"),
            Node::Open("noBreakHyphen", _) => out.push("\u{2011}"),
            Node::Open("softHyphen", _) => out.push("\u{ad}"),
            Node::Open(name @ ("footnoteReference" | "endnoteReference" | "commentReference"), a) => {
                let (notes, around) = match name {
                    "footnoteReference" => (&self.foot, [" [", "]"]),
                    "endnoteReference" => (&self.end, [" [", "]"]),
                    _ => (&self.comments, ["", ""]),
                };
                if let Some(text) = a.get("id").and_then(|id| notes.get(id)) {
                    out.push(around[0]);
                    out.push(text);
                    out.push(around[1]);
                }
            }
            // (how a word is spoken, above it)
            Node::Open("rt", _) => out.push(" ("),
            Node::Close("rt") => out.push(") "),
            // (a text box lies within a paragraph)
            Node::Open("txbxContent", _) => out.push("\n"),
            Node::Close("p" | "tr") => out.push("\n"),
            Node::Open("tc", _) => out.push("\t"),
            _ => {}
        }
    }
}
