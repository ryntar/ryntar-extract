//! Workbooks of Excel 5 to 2003: the sheets in their order, a line for each row, the values as the sheet shows them.

use crate::ole::{codepage, spend, u16_at, u32_at, utf16, Folder};
use crate::out::Out;
use crate::xlsx::margin_text;
use crate::{numfmt, Cx, Error, Result};
use encoding_rs::Encoding;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const BOF: u16 = 0x809;
const EOF: u16 = 0x0a;
const CONTINUE: u16 = 0x3c;

pub fn read(at: &Folder, cx: &Cx, out: &mut Out) -> Result<()> {
    let book = match at.stream("Workbook")? {
        Some(b) => b,
        None => at.stream("Book")?.unwrap_or_default(),
    };
    let mut w = Workbook::globals(&book)?;
    let mut seen = HashSet::new();
    for (name, place) in std::mem::take(&mut w.sheets) {
        out.push(&name);
        out.push("\n");
        if seen.insert(place) {
            // (sheets that lie within each other are read again and again)
            spend(cx.left, w.sheet(book.get(place..).unwrap_or(&[]), out) as u64)?;
        }
        out.push("\n");
        if out.is_full() {
            return Ok(());
        }
    }
    for held in at.folders() {
        if held.name().starts_with("MBD") {
            held.object(cx, out)?;
        }
    }
    Ok(())
}

/// The records of a stream: a kind and its bytes.
struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (kind, n) = (u16_at(self.0, 0)?, u16_at(self.0, 2)? as usize);
        let rest = &self.0[4..];
        // (the last one of a file that was cut)
        let (own, rest) = rest.split_at(n.min(rest.len()));
        self.0 = rest;
        Some((kind, own))
    }
}

impl<'a> Records<'a> {
    /// The records that go on with the one before.
    fn more(&mut self) -> Vec<&'a [u8]> {
        let mut all = Vec::new();
        while u16_at(self.0, 0) == Some(CONTINUE) {
            // (its head may be cut)
            let Some((_, own)) = self.next() else { break };
            all.push(own);
        }
        all
    }
}

/// Texts that lie across several records: where one is cut, the next begins with the width of its characters.
struct Parts<'a> {
    parts: Vec<&'a [u8]>,
    next: usize,
    now: &'a [u8],
}

impl<'a> Parts<'a> {
    fn new(first: &'a [u8], parts: Vec<&'a [u8]>) -> Self {
        Parts {
            parts,
            next: 0,
            now: first,
        }
    }

    fn turn(&mut self) -> Option<()> {
        self.now = self.parts.get(self.next)?;
        self.next += 1;
        Some(())
    }

    fn byte(&mut self) -> Option<u8> {
        while self.now.is_empty() {
            self.turn()?;
        }
        let (b, rest) = self.now.split_first()?;
        self.now = rest;
        Some(*b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte()?, self.byte()?]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from(self.u16()?) | u32::from(self.u16()?) << 16)
    }

    fn skip(&mut self, mut n: usize) -> Option<()> {
        while n > self.now.len() {
            n -= self.now.len();
            self.turn()?;
        }
        self.now = &self.now[n..];
        Some(())
    }

    /// `n` characters, of what there is of them.
    fn characters(&mut self, mut n: usize, mut wide: bool) -> String {
        let mut units: Vec<u16> = Vec::new();
        while n > 0 {
            if self.now.is_empty() {
                if self.turn().is_none() {
                    break;
                }
                let Some((flags, rest)) = self.now.split_first() else {
                    continue;
                };
                wide = flags & 1 != 0;
                self.now = rest;
            }
            let size = if wide { 2 } else { 1 };
            let here = n.min(self.now.len() / size);
            let (own, rest) = self.now.split_at(here * size);
            match wide {
                true => units.extend(own.as_chunks().0.iter().map(|p| u16::from_le_bytes(*p))),
                false => units.extend(own.iter().map(|b| u16::from(*b))),
            }
            n -= here;
            // (half a character is none)
            self.now = if here == 0 { &[] } else { rest };
        }
        String::from_utf16_lossy(&units)
    }

    /// A text after its length: its flags, then the characters, then how it is written and spoken.
    fn text(&mut self, n: usize) -> Option<String> {
        let flags = self.byte()?;
        let runs = if flags & 8 != 0 { self.u16()? as usize } else { 0 };
        let spoken = if flags & 4 != 0 { self.u32()? as usize } else { 0 };
        let mut text = self.characters(n, flags & 1 != 0);
        // (the last one may be cut there)
        let _ = self.skip(runs * 4);
        // (how it is spoken: two heads, the number of its characters twice, the characters)
        let head = 14.min(spoken);
        let mut n = 0;
        for i in 0..head {
            let b = self.byte()?;
            if i == 10 {
                n = b as usize;
            }
        }
        let n = n.min((spoken - head) / 2);
        if n > 0 {
            text.push(' ');
            for _ in 0..n {
                text.extend(char::from_u32(u32::from(self.u16()?)));
            }
        }
        let _ = self.skip(spoken - head - n * 2);
        Some(text)
    }
}

struct Workbook {
    /// The names, and where they begin.
    sheets: Vec<(String, usize)>,
    texts: Vec<String>,
    /// The number format of each style of cells.
    formats: Vec<Rc<str>>,
    from_1904: bool,
    /// Excel 5 and 95, whose texts are bytes of this encoding.
    old: bool,
    page: &'static Encoding,
}

impl Workbook {
    fn globals(book: &[u8]) -> Result<Self> {
        let mut w = Workbook {
            sheets: Vec::new(),
            texts: Vec::new(),
            formats: Vec::new(),
            from_1904: false,
            old: false,
            page: encoding_rs::WINDOWS_1252,
        };
        let mut own: HashMap<u16, Rc<str>> = HashMap::new();
        let mut styles = Vec::new();
        let mut names = Vec::new();
        let mut all = Records(book);
        match all.next() {
            Some((BOF, b)) => w.old = u16_at(b, 0).is_none_or(|v| v < 0x600),
            _ => return Err(Error::Broken("no workbook begins here".into())),
        }
        while let Some((kind, b)) = all.next() {
            match kind {
                EOF => break,
                0x2f => return Err(Error::Encrypted),
                0x22 => w.from_1904 = u16_at(b, 0) == Some(1),
                0x42 => w.page = codepage(u16_at(b, 0).unwrap_or(1252)),
                0x85 => names.push(b),
                0xe0 => styles.push(u16_at(b, 2).unwrap_or(0)),
                0x41e => {
                    let code = match w.old {
                        true => w.short(b.get(2..).unwrap_or(&[])),
                        false => w.long(b.get(2..).unwrap_or(&[]), Vec::new()),
                    };
                    let code: String = code.unwrap_or_default().chars().take(1000).collect();
                    own.insert(u16_at(b, 0).unwrap_or(0), code.into());
                }
                0xfc => {
                    let mut p = Parts::new(b.get(8..).unwrap_or(&[]), all.more());
                    while let Some(n) = p.u16() {
                        let Some(text) = p.text(n as usize) else { break };
                        w.texts.push(text);
                    }
                }
                _ => {}
            }
        }
        let code = |id: &u16| match own.get(id) {
            Some(code) => code.clone(),
            None => numfmt::built_in(u32::from(*id)).into(),
        };
        w.formats = styles.iter().map(code).collect();
        for b in names {
            if let Some((name, place)) = w.short(b.get(6..).unwrap_or(&[])).zip(u32_at(b, 0)) {
                w.sheets.push((name, place as usize));
            }
        }
        // (a chart of its own program, or a file whose list is lost: what follows the first part is one sheet)
        if w.sheets.is_empty() {
            let place = book.len() - all.0.len();
            w.sheets
                .push((String::new(), if place < book.len() { place } else { 0 }));
        }
        Ok(w)
    }

    /// A text whose length is one byte.
    fn short(&self, b: &[u8]) -> Option<String> {
        let (n, rest) = b.split_first()?;
        match self.old {
            true => Some(self.bytes(rest, *n as usize)),
            false => Parts::new(rest, Vec::new()).text(*n as usize),
        }
    }

    /// A text whose length is two bytes.
    fn long(&self, b: &[u8], more: Vec<&[u8]>) -> Option<String> {
        let n = u16_at(b, 0)? as usize;
        match self.old {
            true => Some(self.bytes(&b[2..], n)),
            false => Parts::new(&b[2..], more).text(n),
        }
    }

    fn bytes(&self, b: &[u8], n: usize) -> String {
        let b = &b[..n.min(b.len())];
        match self.page == encoding_rs::UTF_16LE {
            true => utf16(b),
            false => self.page.decode_without_bom_handling(b).0.into_owned(),
        }
    }

    /// Gives how many bytes it took.
    fn sheet(&self, b: &[u8], out: &mut Out) -> usize {
        let whole = b.len();
        let mut all = Records(b);
        let (mut depth, mut row) = (0usize, None);
        // (the object whose text comes next, the texts of objects, and whose comments they are)
        let (mut object, mut boxes, mut notes) = (0, Vec::<(u16, String)>::new(), Vec::<(u16, String)>::new());
        let mut lines = Vec::new();
        while let Some((kind, b)) = all.next() {
            if out.is_full() {
                return whole;
            }
            let mut cell = |text: &str, out: &mut Out| {
                if text.is_empty() {
                    return;
                }
                let this = u16_at(b, 0);
                if row.is_some() && row != this {
                    out.push("\n");
                }
                row = this;
                out.push("\t");
                out.push(text);
            };
            match kind {
                BOF => depth += 1,
                EOF => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                0xfd => {
                    let text = u32_at(b, 6).and_then(|i| self.texts.get(i as usize));
                    cell(text.map_or("", String::as_str), out);
                }
                0x204 | 0xd6 => cell(
                    &b.get(6..).and_then(|t| self.long(t, all.more())).unwrap_or_default(),
                    out,
                ),
                0x203 => cell(&self.number(b, 4, double(b, 6)), out),
                0x27e => cell(&self.number(b, 4, u32_at(b, 6).map(short_number)), out),
                0xbd => {
                    for i in 0..b.len().saturating_sub(6) / 6 {
                        cell(&self.number(b, 4 + i * 6, u32_at(b, 6 + i * 6).map(short_number)), out);
                    }
                }
                0x205 => {
                    if let Some([v, error]) = b.get(6..8) {
                        cell(said(*v, *error != 0), out);
                    }
                }
                0x06 | 0x206 | 0x406 => match b.get(6..14) {
                    // (the text follows in a record of its own)
                    Some([0, .., 0xff, 0xff]) => {
                        let mut ahead = Records(all.0);
                        let mut near = ahead.by_ref().take(4);
                        if let Some((_, t)) = near.find(|r| r.0 == 0x207) {
                            cell(&self.long(t, ahead.more()).unwrap_or_default(), out);
                        }
                    }
                    Some([how @ (1 | 2), _, v, .., 0xff, 0xff]) => cell(said(*v, *how == 2), out),
                    Some([.., 0xff, 0xff]) | None => {}
                    Some(_) => cell(&self.number(b, 4, double(b, 6)), out),
                },
                0x14 | 0x15 => {
                    let text = match self.old {
                        true => self.short(b),
                        false => self.long(b, Vec::new()),
                    };
                    lines.push(margin_text(&text.unwrap_or_default()));
                }
                // (words of a chart)
                0x100d => lines.push(b.get(2..).and_then(|t| self.short(t)).unwrap_or_default()),
                0x5d if u16_at(b, 0) == Some(0x15) => object = u16_at(b, 6).unwrap_or(0),
                0x1b6 => {
                    let n = u16_at(b, 10).unwrap_or(0) as usize;
                    let mut more = all.more().into_iter();
                    if let Some(first) = more.next().filter(|_| n > 0) {
                        let mut p = Parts::new(first, more.collect());
                        let wide = p.byte().is_some_and(|f| f & 1 != 0);
                        boxes.push((object, p.characters(n, wide)));
                    }
                }
                0x1c if self.old => match u16_at(b, 0) {
                    // (a long one goes on in the next record)
                    Some(0xffff) => {
                        if let Some((_, text)) = notes.last_mut() {
                            text.push_str(&self.bytes(b.get(6..).unwrap_or(&[]), b.len()));
                        }
                    }
                    _ => notes.push((0, self.bytes(b.get(6..).unwrap_or(&[]), b.len()))),
                },
                0x1c => {
                    let who = b.get(8..).and_then(|t| self.long(t, Vec::new()));
                    notes.push((u16_at(b, 6).unwrap_or(0), who.unwrap_or_default()));
                }
                _ => {}
            }
        }
        if row.is_some() {
            out.push("\n");
        }
        let notes: HashMap<u16, String> = match self.old {
            true => {
                lines.extend(notes.into_iter().map(|n| n.1));
                HashMap::new()
            }
            false => notes.into_iter().collect(),
        };
        for (id, text) in boxes {
            match notes.get(&id).filter(|who| !who.is_empty()) {
                Some(who) => lines.push(format!("{who}: {text}")),
                None => lines.push(text),
            }
        }
        for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
            out.push(line);
            out.push("\n");
        }
        whole - all.0.len()
    }

    /// A number in the format of the style whose number stands at `style`.
    fn number(&self, b: &[u8], style: usize, v: Option<f64>) -> String {
        let code = u16_at(b, style).and_then(|s| self.formats.get(s as usize));
        let code = code.map_or("General", |c| c);
        v.map_or(String::new(), |v| numfmt::show(v, code, self.from_1904))
    }
}

fn double(b: &[u8], at: usize) -> Option<f64> {
    Some(f64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// A number in four bytes: the high ones of a double or a whole number, or a hundredth of either.
fn short_number(n: u32) -> f64 {
    let v = match n & 2 {
        0 => f64::from_bits(u64::from(n & !3) << 32),
        _ => f64::from((n as i32) >> 2),
    };
    if n & 1 == 0 {
        v
    } else {
        v / 100.0
    }
}

fn said(v: u8, error: bool) -> &'static str {
    match (error, v) {
        (false, 0) => "FALSE",
        (false, _) => "TRUE",
        (_, 0) => "#NULL!",
        (_, 7) => "#DIV/0!",
        (_, 15) => "#VALUE!",
        (_, 23) => "#REF!",
        (_, 29) => "#NAME?",
        (_, 36) => "#NUM!",
        _ => "#N/A",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_numbers() {
        let whole = |n: i32, more: u32| (n << 2) as u32 | 2 | more;
        assert_eq!(short_number(whole(-7, 0)), -7.0);
        assert_eq!(short_number(whole(1234, 1)), 12.34);
        assert_eq!(short_number((1.5f64.to_bits() >> 32) as u32), 1.5);
    }

    #[test]
    fn a_text_across_records() {
        let wide = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        // (the width changes where the record is cut; then a text with runs, and one that is cut off)
        let one = [&[5, 0, 0][..], b"ab"].concat();
        let two = [&[1][..], &wide("жzя"), &[1, 0, 8, 1, 0, b'x', 9, 9]].concat();
        let three = [&[9, 9, 4, 0, 0][..], b"cu"].concat();
        let mut p = Parts::new(&one, vec![&two, &three]);
        let mut all = Vec::new();
        while let Some(n) = p.u16() {
            all.extend(p.text(n as usize));
        }
        assert_eq!(all, ["abжzя", "x", "cu"]);
    }
}
