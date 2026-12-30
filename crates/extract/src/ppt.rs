//! Presentations of PowerPoint 97 to 2003: the slides in their order, each with its comments and notes, then what their
//! masters show, headers and footers, and the files within.

use crate::ole::{spend, u16_at, u32_at, utf16, Folder};
use crate::out::Out;
use crate::{inner, Cx, Error, Result};
use std::collections::{HashMap, HashSet};
use std::io::Read;

const DOCUMENT: u16 = 1000;
const SLIDE: u16 = 1006;
const NOTES: u16 = 1008;
const TEXT: [u16; 2] = [4000, 4008];
const STRING: u16 = 4026;

pub fn read(at: &Folder, cx: &Cx, out: &mut Out) -> Result<()> {
    // (a file for PowerPoint 95 and 97 has the newer form in a folder)
    let both = at.folder("PP97_DUALSTORAGE");
    let at = if both.has("PowerPoint Document") { &both } else { at };
    let b = at.stream("PowerPoint Document")?.unwrap_or_default();
    let now = at.stream("Current User")?.unwrap_or_default();
    if u32_at(&now, 12) == Some(0xf3d1_c4df) {
        return Err(Error::Encrypted);
    }
    let mut show = Show {
        places: HashMap::new(),
        b: &b,
    };
    let document = show.places(u32_at(&now, 16).unwrap_or(0) as usize)?;
    let document = match document.and_then(|id| show.at(id)).filter(|r| r.kind == DOCUMENT) {
        Some(d) => d,
        // (the list of places is lost: the last one written)
        None => records(&b)
            .filter(|r| r.kind == DOCUMENT)
            .last()
            .ok_or_else(|| Error::Broken("no presentation begins here".into()))?,
    };
    show.document(document, cx, out)
}

#[derive(Clone, Copy)]
struct Record<'a> {
    kind: u16,
    /// Which of several of one kind it is.
    which: u16,
    holds: bool,
    data: &'a [u8],
}

/// The records that lie one behind the other.
fn records(mut b: &[u8]) -> impl Iterator<Item = Record<'_>> {
    std::iter::from_fn(move || {
        let (how, kind, n) = (u16_at(b, 0)?, u16_at(b, 2)?, u32_at(b, 4)? as usize);
        let rest = &b[8..];
        let (data, rest) = rest.split_at(n.min(rest.len()));
        b = rest;
        Some(Record {
            kind,
            which: how >> 4,
            holds: how & 15 == 15,
            data,
        })
    })
}

/// The first record of a kind within another.
fn first(b: &[u8], kind: u16) -> Option<Record<'_>> {
    records(b).find(|r| r.kind == kind)
}

fn text(r: &Record) -> String {
    let all = match r.kind {
        4008 => r.data.iter().map(|b| char::from(*b)).collect(),
        _ => utf16(r.data),
    };
    let shown = all.chars().filter_map(|c| match c {
        '\r' | '\u{b}' => Some('\n'),
        '\t' => Some(c),
        c if c < ' ' => None,
        c => Some(c),
    });
    shown.collect()
}

/// A slide in the list of slides.
struct Listed {
    place: u32,
    id: u32,
    /// The texts of its places for title and text.
    texts: Vec<String>,
}

struct Show<'a> {
    b: &'a [u8],
    /// Where the parts lie, by their numbers.
    places: HashMap<u32, u32>,
}

impl<'a> Show<'a> {
    /// Reads where the parts lie, the last time it was written first; gives the number of the document.
    fn places(&mut self, mut edit: usize) -> Result<Option<u32>> {
        let mut document = None;
        let mut seen = HashSet::new();
        while seen.insert(edit) {
            let Some(e) = self.b.get(edit..).and_then(|b| records(b).next()) else {
                break;
            };
            if e.kind != 4085 {
                break;
            }
            if e.data.len() >= 32 && u32_at(e.data, 28) != Some(0) {
                return Err(Error::Encrypted);
            }
            document = document.or(u32_at(e.data, 16));
            let list = u32_at(e.data, 12).unwrap_or(0) as usize;
            let list = self.b.get(list..).and_then(|b| records(b).next());
            // (each list once, or a file could ask for much work)
            if let Some(list) = list.filter(|l| l.kind == 6002 && seen.insert(l.data.as_ptr() as usize)) {
                let mut all = list.data.as_chunks().0.iter().map(|n| u32::from_le_bytes(*n));
                while let Some(head) = all.next() {
                    for i in 0..head >> 20 {
                        let Some(place) = all.next() else { break };
                        self.places.entry((head & 0xf_ffff) + i).or_insert(place);
                    }
                }
            }
            edit = u32_at(e.data, 8).unwrap_or(0) as usize;
            if edit == 0 {
                break;
            }
        }
        Ok(document)
    }

    fn at(&self, id: u32) -> Option<Record<'a>> {
        records(self.b.get(*self.places.get(&id)? as usize..)?).next()
    }

    /// The slides, their masters, or their notes.
    fn list(&self, document: &Record, which: u16) -> Vec<Listed> {
        let mut all: Vec<Listed> = Vec::new();
        for list in records(document.data).filter(|r| r.kind == 4080 && r.which == which) {
            for r in records(list.data) {
                match r.kind {
                    1011 => all.push(Listed {
                        place: u32_at(r.data, 0).unwrap_or(0),
                        id: u32_at(r.data, 12).unwrap_or(0),
                        texts: Vec::new(),
                    }),
                    // (a head of no text stands for an empty one)
                    3999 => all
                        .iter_mut()
                        .last()
                        .into_iter()
                        .for_each(|s| s.texts.push(String::new())),
                    k if TEXT.contains(&k) => {
                        if let Some(t) = all.last_mut().and_then(|s| s.texts.last_mut()) {
                            t.push_str(&text(&r));
                        }
                    }
                    _ => {}
                }
            }
        }
        all
    }

    fn document(&self, document: Record, cx: &Cx, out: &mut Out) -> Result<()> {
        let mut slides = self.list(&document, 0);
        let masters = self.list(&document, 1);
        let notes = self.list(&document, 2);
        if self.places.is_empty() {
            slides.clear();
        }
        let mut seen = HashSet::new();
        let mut ends = Vec::new();
        for r in records(document.data).filter(|r| r.kind == 4057) {
            margins(&r, &mut ends);
        }
        let by_id = |l: &[Listed]| -> HashMap<u32, usize> { l.iter().enumerate().map(|(i, n)| (n.id, i)).collect() };
        let (of_notes, of_masters) = (by_id(&notes), by_id(&masters));
        for s in &slides {
            let Some(slide) = self.at(s.place).filter(|_| seen.insert(s.place)) else {
                continue;
            };
            // (many numbers may name one place)
            spend(cx.left, slide.data.len() as u64)?;
            shapes(slide.data, &s.texts, false, out);
            comments(slide.data, out);
            records(slide.data)
                .filter(|r| r.kind == 4057)
                .for_each(|r| margins(&r, &mut ends));
            let about = first(slide.data, 1007).map_or(&[][..], |r| r.data);
            for (list, ids, at, fixed) in [(&notes, &of_notes, 16, false), (&masters, &of_masters, 12, true)] {
                let found = u32_at(about, at).filter(|id| *id != 0).and_then(|id| ids.get(&id));
                if let Some(n) = found.map(|i| &list[*i]).filter(|n| seen.insert(n.place)) {
                    if let Some(r) = self.at(n.place) {
                        spend(cx.left, r.data.len() as u64)?;
                        shapes(r.data, &n.texts, fixed, out);
                    }
                }
            }
            out.push("\n");
            if out.is_full() {
                return Ok(());
            }
        }
        if slides.is_empty() {
            for r in records(self.b).filter(|r| matches!(r.kind, SLIDE | NOTES)) {
                shapes(r.data, &[], false, out);
            }
        }
        for line in ends {
            out.push(&line);
            out.push("\n");
        }
        for r in records(document.data).filter(|r| r.kind == 1033) {
            for held in records(r.data).filter(|r| r.kind == 4044) {
                let place = first(held.data, 4035).and_then(|a| u32_at(a.data, 16));
                if let Some(r) = place.filter(|p| seen.insert(*p)).and_then(|p| self.at(p)) {
                    object(&r, cx, out)?;
                }
            }
        }
        Ok(())
    }
}

/// The texts of the shapes: a line for each paragraph. `listed`: the texts that the shapes only refer to; `fixed`: without
/// the places for the texts of slides.
fn shapes(b: &[u8], listed: &[String], fixed: bool, out: &mut Out) {
    // (what is open, for groups lie in groups)
    let mut open: Vec<Box<dyn Iterator<Item = Record>>> = vec![Box::new(records(b))];
    let mut place = false;
    while let Some(now) = open.last_mut() {
        let Some(r) = now.next() else {
            open.pop();
            continue;
        };
        match r.kind {
            0xf004 => {
                let about = first(r.data, 0xf011);
                // (headers and footers of a master are its own words)
                let kind = about.and_then(|c| first(c.data, 3011)).map(|r| r.data.get(4).copied());
                place = kind.is_some_and(|k| !matches!(k, Some(9 | 10)));
                open.push(Box::new(records(r.data)));
            }
            0xf00d if fixed && place => {}
            0xf00d => {
                for t in records(r.data) {
                    let said = match t.kind {
                        3998 => u32_at(t.data, 0).and_then(|i| listed.get(i as usize)).cloned(),
                        k if TEXT.contains(&k) => Some(text(&t)),
                        _ => None,
                    };
                    // (a star stands for a date or a number)
                    if let Some(said) = said.filter(|s| !matches!(s.trim(), "" | "*")) {
                        out.push(&said);
                        out.push("\n");
                    }
                }
            }
            // (what is open is no more than its size allows, and it is let go here)
            _ if r.holds && open.len() < 100 => open.push(Box::new(records(r.data))),
            _ => {}
        }
        if out.is_full() {
            return;
        }
    }
}

/// Headers and footers, each once.
fn margins(r: &Record, all: &mut Vec<String>) {
    for t in records(r.data).filter(|t| t.kind == STRING) {
        let said = text(&t).trim().to_string();
        if !said.is_empty() && all.len() < 1000 && !all.contains(&said) {
            all.push(said);
        }
    }
}

/// The comments of a slide, which lie among what later versions added.
fn comments(slide: &[u8], out: &mut Out) {
    let tags = records(slide).filter(|r| r.kind == 5000);
    let tags = tags.flat_map(|r| records(r.data)).filter(|r| r.kind == 5002);
    let data = tags.flat_map(|r| records(r.data)).filter(|r| r.kind == 5003);
    for c in data.flat_map(|r| records(r.data)).filter(|r| r.kind == 12000) {
        let part = |which: u16| {
            let r = records(c.data).find(|r| r.kind == STRING && r.which == which);
            r.map_or(String::new(), |r| text(&r))
        };
        out.push(&format!("{} ({}) - {}\n", part(0), part(2), part(1)));
    }
}

/// A file within: it may be packed.
fn object(r: &Record, cx: &Cx, out: &mut Out) -> Result<()> {
    if r.kind != 4113 {
        return Ok(());
    }
    spend(cx.left, r.data.len() as u64)?;
    if r.which == 0 {
        return inner::text(r.data, "", cx, out);
    }
    let left = cx.left.get();
    let mut held = Vec::new();
    let packed = flate2::read::ZlibDecoder::new(r.data.get(4..).unwrap_or(&[]));
    let read = packed.take(left + 1).read_to_end(&mut held);
    if held.len() as u64 > left {
        return Err(Error::Limit("unpacked bytes"));
    }
    cx.left.set(left - held.len() as u64);
    // (PowerPoint leaves out the end of what it packs; a file that is broken is as one that is not read)
    match (read, held.len()) {
        (Err(_), 0) => Ok(()),
        _ => inner::text(&held, "", cx, out),
    }
}
