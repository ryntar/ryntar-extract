//! Documents of Word 6 to 2003. The order of the text is that of [`crate::docx`]: headers, the body with notes and comments
//! where they are referred to, footers, text boxes, the files within. What was deleted while changes were tracked is left out.

use crate::numbering::{Level, Levels, Numbering};
use crate::ole::{codepage, spend, u16_at, u32_at, utf16, Folder};
use crate::out::Out;
use crate::{Cx, Error, Result};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub fn read(at: &Folder, cx: &Cx, out: &mut Out) -> Result<()> {
    let main = at.stream("WordDocument")?.unwrap_or_default();
    let flags = u16_at(&main, 10).unwrap_or(0);
    let old = match u16_at(&main, 0) {
        Some(0xa5ec) => false,
        Some(0xa5dc) => true,
        _ => return Err(Error::Broken("no document begins here".into())),
    };
    if flags & 0x100 != 0 {
        return Err(Error::Encrypted);
    }
    let table = match (old, flags & 0x200 != 0) {
        (true, _) => None,
        (_, true) => at.stream("1Table")?,
        (_, false) => at.stream("0Table")?,
    };
    let mut d = Doc {
        table: table.as_deref().unwrap_or(&main),
        pieces: Vec::new(),
        letters: letters(if old { u16_at(&main, 6).unwrap_or(0) } else { 0x409 }),
        paragraphs: Vec::new(),
        deleted: Vec::new(),
        old,
        left: cx.left,
        main: &main,
    };
    d.pieces = d.pieces(flags & 4 != 0);
    let mut numbers = Numbering::default();
    if !old {
        d.properties();
        d.lists(&mut numbers);
        d.styles(&mut numbers);
    }
    d.write(&mut numbers, out)?;
    for held in at.folder("ObjectPool").folders() {
        held.object(cx, out)?;
    }
    Ok(())
}

/// The characters of bytes in a document of Word 6 or 95, by its language.
fn letters(language: u16) -> [char; 256] {
    let page = match language & 0x3ff {
        0x19 | 0x22 | 0x23 | 0x02 | 0x2f | 0x3f => 1251,
        0x1a if language == 0xc1a => 1251,
        0x05 | 0x0e | 0x15 | 0x18 | 0x1a..=0x1c | 0x24 => 1250,
        0x08 => 1253,
        0x1f => 1254,
        0x0d => 1255,
        0x01 | 0x29 => 1256,
        0x25..=0x27 => 1257,
        0x1e => 874,
        _ => 1252,
    };
    std::array::from_fn(|b| {
        let one = [b as u8];
        let text = codepage(page).decode_without_bom_handling(&one).0;
        text.chars().next().unwrap_or(' ')
    })
}

/// Characters that lie together in the file.
struct Piece {
    at: Range<usize>,
    offset: usize,
    wide: bool,
}

/// What is known of a paragraph.
#[derive(Clone, Copy, Default)]
struct Paragraph {
    style: u16,
    list: Option<u16>,
    level: Option<u8>,
    in_table: bool,
    /// The mark that ends a row.
    row_end: bool,
}

struct Doc<'a> {
    left: &'a Cell<u64>,
    main: &'a [u8],
    table: &'a [u8],
    pieces: Vec<Piece>,
    letters: [char; 256],
    /// By where they lie in the file.
    paragraphs: Vec<(Range<usize>, Paragraph)>,
    deleted: Vec<Range<usize>>,
    old: bool,
}

impl Doc<'_> {
    /// How many characters the stories have: body, footnotes, headers, macros, comments, endnotes, text boxes, those of headers.
    fn stories(&self) -> [Range<usize>; 8] {
        let mut from = 0usize;
        std::array::from_fn(|i| {
            let n = u32_at(self.main, if self.old { 0x34 } else { 0x4c } + i * 4).unwrap_or(0) as usize;
            let story = from..from.saturating_add(n);
            from = story.end;
            story
        })
    }

    /// The table of number `i` that the head of the file names.
    fn part(&self, i: usize) -> &[u8] {
        let at = 154 + i * 8;
        let (Some(from), Some(n)) = (u32_at(self.main, at), u32_at(self.main, at + 4)) else {
            return &[];
        };
        let rest = self.table.get(from as usize..).unwrap_or(&[]);
        rest.get(..n as usize).unwrap_or(&[])
    }

    fn pieces(&self, complex: bool) -> Vec<Piece> {
        let mut b = match self.old {
            false => self.part(33),
            // (Word 6 has another head)
            true if complex => {
                let of = |at| u32_at(self.main, at).unwrap_or(0) as usize;
                let rest = self.main.get(of(0x160)..).unwrap_or(&[]);
                rest.get(..of(0x164)).unwrap_or(&[])
            }
            true => &[],
        };
        while let [1, rest @ ..] = b {
            let n = u16_at(rest, 0).unwrap_or(0) as usize;
            b = rest.get(2 + n..).unwrap_or(&[]);
        }
        let mut all = Vec::new();
        if let ([2, rest @ ..], true) = (b, b.len() > 5) {
            for (at, d) in plc(&rest[4..], 8) {
                let Some(offset) = u32_at(d, 2) else { continue };
                let (offset, wide) = match offset & 0x4000_0000 != 0 {
                    _ if self.old => (offset as usize, false),
                    true => ((offset & 0x3fff_ffff) as usize / 2, false),
                    false => (offset as usize, true),
                };
                all.push(Piece { at, offset, wide });
            }
        }
        if all.is_empty() {
            let of = |at| u32_at(self.main, at).unwrap_or(0) as usize;
            let (from, to) = (of(0x18), of(0x1c));
            // (before there were pieces the text was one)
            if to > from && (self.old || of(0x4c) > 0) {
                all.push(Piece {
                    at: 0..to - from,
                    offset: from,
                    wide: !self.old && self.stories()[0].len() * 2 <= to - from,
                });
            }
        }
        all
    }

    /// What is said of the characters and paragraphs, on pages of 512 bytes.
    fn properties(&mut self) {
        let pages = |i: usize| {
            let mut seen = HashSet::new();
            let list = plc(self.part(i), 4).filter_map(|(_, d)| Some(u32_at(d, 0)? & 0x3f_ffff));
            let list = list.filter(move |p| seen.insert(*p));
            list.filter_map(|p| {
                let page: &[u8; 512] = self.main.get(p as usize * 512..)?.first_chunk()?;
                Some(page)
            })
        };
        let run = |page: &[u8], i: usize| Some(u32_at(page, i * 4)? as usize..u32_at(page, i * 4 + 4)? as usize);
        let mut deleted = Vec::new();
        for page in pages(12) {
            let n = page[511] as usize;
            for i in 0..n {
                let at = page.get((n + 1) * 4 + i).map_or(0, |o| *o as usize * 2);
                if at == 0 {
                    continue;
                }
                let own = page.get(at + 1..).unwrap_or(&[]);
                let own = &own[..own.len().min(page[at] as usize)];
                // (1, or 0x81: other than its style, which cannot be deleted)
                let is = |code: u16| {
                    changes(own)
                        .filter(|c| c.0 == code)
                        .last()
                        .is_some_and(|c| c.1[0] & 1 != 0)
                };
                if is(0x800) {
                    deleted.extend(run(page, i));
                }
            }
        }
        let mut paragraphs = Vec::new();
        for page in pages(13) {
            let n = page[511] as usize;
            for i in 0..n {
                let at = page.get((n + 1) * 4 + i * 13).map_or(0, |o| *o as usize * 2);
                let own = match page.get(at..) {
                    Some([0, n, rest @ ..]) if at > 0 => rest.get(..*n as usize * 2),
                    Some([n, rest @ ..]) if at > 0 => rest.get(..*n as usize * 2 - 1),
                    _ => None,
                };
                let mut p = Paragraph::default();
                if let Some(own) = own {
                    p.style = u16_at(own, 0).unwrap_or(0);
                    p.change(own.get(2..).unwrap_or(&[]));
                }
                paragraphs.extend(run(page, i).map(|r| (r, p)));
            }
        }
        deleted.sort_by_key(|r| r.start);
        paragraphs.sort_by_key(|r| r.0.start);
        (self.deleted, self.paragraphs) = (deleted, paragraphs);
    }

    fn lists(&self, numbers: &mut Numbering) {
        // (the levels lie behind the table that names their lists)
        let from = u32_at(self.main, 154 + 73 * 8).unwrap_or(0) as usize;
        let size = u32_at(self.main, 158 + 73 * 8).unwrap_or(0) as usize;
        let b = self.table.get(from..).unwrap_or(&[]);
        if size > 0 {
            let n = u16_at(b, 0).unwrap_or(0) as usize;
            let mut rest = b.get(2 + n * 28..).unwrap_or(&[]);
            for i in 0..n {
                let Some(list) = b.get(2 + i * 28..30 + i * 28) else {
                    break;
                };
                let mut levels = Levels::new();
                for i in 0..if list[26] & 1 != 0 { 1 } else { 9 } {
                    levels.extend(level(&mut rest).map(|l| (i, l)));
                }
                numbers.kind(u32_at(list, 0).unwrap_or(0).to_string(), levels);
            }
        }
        let b = self.part(74);
        let n = u32_at(b, 0).unwrap_or(0) as usize;
        let mut rest = n.checked_mul(16).and_then(|n| b.get(n + 4..)).unwrap_or(&[]);
        for (i, list) in b.get(4..).unwrap_or(&[]).as_chunks::<16>().0.iter().take(n).enumerate() {
            let (mut starts, mut levels) = (HashMap::new(), Levels::new());
            rest = rest.get(4..).unwrap_or(&[]);
            for _ in 0..list[12].min(9) {
                let (Some(start), Some(flags)) = (u32_at(rest, 0), u32_at(rest, 4)) else {
                    break;
                };
                rest = &rest[8..];
                let at = flags as usize & 15;
                if flags & 0x20 != 0 {
                    levels.extend(level(&mut rest).map(|l| (at, l)));
                } else if flags & 0x10 != 0 {
                    starts.insert(at, start);
                }
            }
            let of = u32_at(list, 0).unwrap_or(0).to_string();
            numbers.list((i + 1).to_string(), of, starts, levels);
        }
    }

    fn styles(&self, numbers: &mut Numbering) {
        let b = self.part(1);
        let head = u16_at(b, 0).unwrap_or(0) as usize;
        let (count, fixed) = (u16_at(b, 2).unwrap_or(0), u16_at(b, 4).unwrap_or(10) as usize);
        let mut b = b.get(2 + head..).unwrap_or(&[]);
        for id in 0..count {
            let Some(n) = u16_at(b, 0).map(usize::from) else { return };
            let Some(own) = b.get(2..2 + n) else { return };
            b = &b[2 + n..];
            let Some(kind) = u16_at(own, 2) else { continue };
            if kind & 15 != 1 {
                continue;
            }
            // (its names, then what it says of paragraphs)
            let names = u16_at(own, fixed).unwrap_or(0) as usize * 2 + 4;
            let at = (fixed + names).next_multiple_of(2);
            let size = u16_at(own, at).unwrap_or(0) as usize;
            let mut p = Paragraph::default();
            if let Some(say) = own.get(at + 4..at + 2 + size) {
                p.change(say);
            }
            let base = Some(kind >> 4).filter(|b| *b != 0xfff).map(|b| b.to_string());
            let list = p.list.map(|l| l.to_string());
            numbers.style(id.to_string(), list, p.level.unwrap_or(0) as usize, base);
        }
    }

    fn write(&self, numbers: &mut Numbering, out: &mut Out) -> Result<()> {
        let [body, foot, heads, _, comments, end, boxes, head_boxes] = self.stories();
        if self.old {
            // (its notes are not told apart)
            for s in [body, foot, comments, end, heads] {
                self.story(s, &HashMap::new(), numbers, out)?;
            }
            return Ok(());
        }
        let mut notes: HashMap<usize, String> = HashMap::new();
        let mut left = out.room();
        let owners = self.owners();
        for (refs, texts, size, story) in [(2, 3, 2, foot), (46, 47, 2, end), (4, 5, 30, comments)] {
            let comment = refs == 4;
            let mut places = plc(self.part(texts), 0);
            for (at, d) in plc(self.part(refs), size) {
                let Some(r) = places.next() else { break };
                let mut one = Out::new(left);
                // (within its story)
                let r = story.start.saturating_add(r.0.start)..story.start.saturating_add(r.0.end).min(story.end);
                self.story(r, &HashMap::new(), numbers, &mut one)?;
                let text = one.done().0;
                left -= text.len();
                let who = u16_at(d, 20).and_then(|i| owners.get(i as usize));
                let note = notes.entry(at.start).or_default();
                match comment {
                    true => *note += &format!("\tComment by {}: {}", who.map_or("", String::as_str), text.trim()),
                    false => *note += &format!(" [{}]", text.trim()),
                }
            }
        }
        let (mut above, mut below, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
        for (i, (r, _)) in plc(self.part(11), 0).enumerate().skip(6) {
            let mut one = Out::new(left);
            let r = heads.start.saturating_add(r.start)..heads.start.saturating_add(r.end).min(heads.end);
            self.story(r, &HashMap::new(), numbers, &mut one)?;
            let text = one.done().0;
            if text.trim().is_empty() || !seen.insert(text.clone()) {
                continue;
            }
            left -= text.len();
            // (of each section: for even pages, for odd ones, their footers, then both of its first page)
            match i % 6 {
                0 | 1 | 4 => above.push(text),
                _ => below.push(text),
            }
        }
        above.iter().for_each(|t| out.push(t));
        self.story(body, &notes, numbers, out)?;
        below.iter().for_each(|t| out.push(t));
        self.story(boxes, &HashMap::new(), numbers, out)?;
        self.story(head_boxes, &HashMap::new(), numbers, out)
    }

    /// The names of those who comment.
    fn owners(&self) -> Vec<String> {
        let mut b = self.part(36);
        let mut all = Vec::new();
        while let Some(n) = u16_at(b, 0) {
            let Some(name) = b.get(2..2 + n as usize * 2) else {
                break;
            };
            all.push(utf16(name));
            b = &b[2 + name.len()..];
        }
        all
    }

    fn story(
        &self,
        range: Range<usize>,
        notes: &HashMap<usize, String>,
        numbers: &mut Numbering,
        out: &mut Out,
    ) -> Result<()> {
        let mut w = Writer::default();
        let first = self.pieces.partition_point(|p| p.at.end <= range.start);
        for piece in &self.pieces[first..] {
            if piece.at.start >= range.end || out.is_full() {
                break;
            }
            let (from, to) = (range.start.max(piece.at.start), range.end.min(piece.at.end));
            let size = if piece.wide { 2 } else { 1 };
            let start = piece.offset + from.saturating_sub(piece.at.start) * size;
            let b = self.main.get(start..).unwrap_or(&[]);
            let b = &b[..b.len().min(to.saturating_sub(from).saturating_mul(size))];
            spend(self.left, b.len() as u64)?;
            // (properties are asked for where they may change)
            let mut deleted = 0..0;
            for (i, c) in b.chunks_exact(size).enumerate() {
                let place = start + i * size;
                if !deleted.contains(&place) || deleted.end <= place {
                    deleted = find(&self.deleted, place, |r| r).cloned().unwrap_or(0..0);
                }
                if deleted.contains(&place) {
                    continue;
                }
                let unit = match *c {
                    [a, b] => u16::from_le_bytes([a, b]),
                    [b] if b < 0x20 => u16::from(b),
                    [b] => {
                        w.text.push(self.letters[b as usize]);
                        continue;
                    }
                    _ => continue,
                };
                let known = || find(&self.paragraphs, place, |p| &p.0).map(|p| p.1).unwrap_or_default();
                w.unit(unit, known, numbers, out);
                if matches!(unit, 2 | 5) {
                    if let Some(note) = notes.get(&(from + i)) {
                        w.text.push_str(note);
                    }
                }
                if w.text.len() > out.room() {
                    break;
                }
            }
        }
        w.flush(None, Paragraph::default(), numbers, out);
        Ok(())
    }
}

/// The range that holds `place`, of those in order.
fn find<T>(all: &[T], place: usize, range: impl Fn(&T) -> &Range<usize>) -> Option<&T> {
    let i = all.partition_point(|r| range(r).start <= place).checked_sub(1)?;
    Some(&all[i]).filter(|r| range(r).contains(&place))
}

#[derive(Default)]
struct Writer {
    text: String,
    /// The first half of a character.
    half: Option<u16>,
    /// The fields that are open: whether what they are made of is being read, not what they show.
    fields: Vec<(bool, usize)>,
    in_cell: bool,
}

impl Writer {
    fn unit(&mut self, unit: u16, known: impl Fn() -> Paragraph, numbers: &mut Numbering, out: &mut Out) {
        if let Some(half) = self.half.take() {
            let whole = char::decode_utf16([half, unit]).next().and_then(|c| c.ok());
            self.text.push(whole.unwrap_or('\u{fffd}'));
            if whole.is_some() {
                return;
            }
        }
        match unit {
            0x07 | 0x0d => self.flush(Some(unit), known(), numbers, out),
            0x09 => self.text.push('\t'),
            0x0b | 0x0c | 0x0e => self.text.push('\n'),
            0x13 => self.fields.push((true, self.text.len())),
            0x14 | 0x15 => {
                if let Some((made, from)) = self.fields.last_mut() {
                    if std::mem::take(made) {
                        let code = self.text.split_off(*from);
                        if unit == 0x15 {
                            self.text.push_str(&formula(&code));
                        }
                    }
                }
                if unit == 0x15 {
                    self.fields.pop();
                }
            }
            0x1e => self.text.push('\u{2011}'),
            0x1f => self.text.push('\u{ad}'),
            0..0x20 => {}
            0xd800..0xdc00 => self.half = Some(unit),
            u => self.text.push(char::from_u32(u32::from(u)).unwrap_or('\u{fffd}')),
        }
    }

    /// The end of a paragraph, or of the story.
    fn flush(&mut self, mark: Option<u16>, p: Paragraph, numbers: &mut Numbering, out: &mut Out) {
        // (what a field is made of ends with its paragraph, whatever the file says)
        if let Some((_, from)) = self.fields.iter().find(|f| f.0) {
            self.text.truncate(*from);
        }
        self.fields.clear();
        let text = std::mem::take(&mut self.text);
        let cell = p.in_table || mark == Some(7);
        if p.row_end || mark.is_none() && text.is_empty() {
            self.in_cell = false;
            if p.row_end {
                out.push("\n");
            }
            return;
        }
        if cell && !self.in_cell {
            out.push("\t");
        }
        self.in_cell = cell && mark != Some(7);
        let list = p.list.map(|l| l.to_string());
        let number = numbers.next(list.as_deref(), p.level.map(usize::from), Some(&p.style.to_string()));
        if let Some(n) = number {
            out.push(&n);
        }
        out.push(&text);
        out.push("\n");
    }
}

impl Paragraph {
    fn change(&mut self, b: &[u8]) {
        for (code, v) in changes(b) {
            let one = v.first().copied().unwrap_or(0);
            match code {
                0x4600 => self.style = u16_at(v, 0).unwrap_or(0),
                0x460b => self.list = u16_at(v, 0),
                0x260a => self.level = Some(one),
                0x2416 => self.in_table = one != 0,
                0x2417 => self.row_end = one != 0,
                _ => {}
            }
        }
    }
}

/// What a field `EQ` shows, such as a word with how it is spoken above it: its code without the switches.
fn formula(code: &str) -> String {
    let Some(code) = code.trim_start().strip_prefix("EQ ") else {
        return String::new();
    };
    let mut out = String::new();
    let mut c = code.chars().peekable();
    while let Some(x) = c.next() {
        match x {
            '\\' if c.next_if_eq(&'*').is_some() => {
                while c.next_if(|x| *x == ' ').is_some() {}
                match c.next_if_eq(&'"') {
                    Some(_) => while c.next().is_some_and(|x| x != '"') {},
                    None => while c.next_if(|x| !matches!(x, ' ' | '\\')).is_some() {},
                }
            }
            '\\' => {
                while c.next_if(char::is_ascii_alphabetic).is_some() {}
                while c.next_if(|x| *x == ' ').is_some() {}
                while c.next_if(char::is_ascii_digit).is_some() {}
            }
            '(' | ')' | ',' | ' ' if out.ends_with(' ') || out.is_empty() => {}
            '(' | ')' | ',' => out.push(' '),
            x => out.push(x),
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// The changes of properties: a code and what it takes.
fn changes(mut b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let code = u16_at(b, 0)?;
        let rest = &b[2..];
        let (skip, n) = match code >> 13 {
            0 | 1 => (0, 1),
            2 | 4 | 5 => (0, 2),
            3 => (0, 4),
            7 => (0, 3),
            _ if code == 0xd608 => (2, (u16_at(rest, 0)? as usize).saturating_sub(1)),
            // (one that tells its size in another way)
            _ if code == 0xc615 && rest.first() == Some(&255) => return None,
            _ => (1, *rest.first()? as usize),
        };
        let own = rest.get(skip..skip + n)?;
        b = &rest[skip + n..];
        Some((code, own))
    })
}

/// A table by places: `n + 1` of them, then what is said of the `n` ranges between, `size` bytes each.
fn plc(b: &[u8], size: usize) -> impl Iterator<Item = (Range<usize>, &[u8])> {
    let n = b.len().saturating_sub(4) / (4 + size);
    (0..n).filter_map(move |i| {
        let range = u32_at(b, i * 4)? as usize..u32_at(b, i * 4 + 4)? as usize;
        let data = (n + 1) * 4 + i * size;
        Some((range, b.get(data..data + size)?))
    })
}

/// A level of a list; `None` at the end of what is there.
fn level(b: &mut &[u8]) -> Option<Level> {
    let start = u32_at(b, 0)?;
    let (kind, flags) = (*b.get(4)?, *b.get(5)?);
    let said = *b.get(24)? as usize + *b.get(25)? as usize;
    let rest = b.get(28 + said..)?;
    let n = u16_at(rest, 0)? as usize;
    let text = rest.get(2..2 + n * 2)?;
    *b = &rest[2 + n * 2..];
    let mut shown = String::new();
    for c in utf16(text).chars().take(100) {
        match c as u32 {
            i @ 0..=8 => shown += &format!("%{}", i + 1),
            _ => shown.push(c),
        }
    }
    Some(Level {
        start,
        format: match kind {
            1 => "upperRoman",
            2 => "lowerRoman",
            3 => "upperLetter",
            4 => "lowerLetter",
            5 => "ordinal",
            22 => "decimalZero",
            23 => "bullet",
            255 => "none",
            _ => "decimal",
        }
        .into(),
        text: shown,
        legal: flags & 4 != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_formula_shows() {
        let code = r#" EQ \* jc2 \* "Font:MS Mincho" \* hps11 \o\ad(\s\up 10(とう),東京)"#;
        assert_eq!(formula(code), "とう 東京");
        assert_eq!(formula("PAGE"), "");
        assert_eq!(formula(" EQ \\* \"a"), "");
    }

    #[test]
    fn changes_by_their_sizes() {
        let b = [
            &[0, 8, 0x81][..],
            &[0x0b, 0x46, 3, 0],
            &[8, 0xd6, 3, 0, 7, 7],
            &[0x47, 0xca, 2, 1, 1],
            &[9, 0x6a, 1],
        ]
        .concat();
        let all: Vec<_> = changes(&b).map(|(c, v)| (c, v.len())).collect();
        assert_eq!(all, [(0x800, 1), (0x460b, 2), (0xd608, 2), (0xca47, 2)]);
    }

    #[test]
    fn a_table_by_places() {
        let b: Vec<u8> = [0u32, 5, 9, 70, 71].iter().flat_map(|n| n.to_le_bytes()).collect();
        let all: Vec<_> = plc(&b, 4).map(|(r, d)| (r, d[0])).collect();
        assert_eq!(all, [(0..5, 70), (5..9, 71)]);
        assert_eq!(plc(&b, 0).count(), 4);
        assert_eq!(plc(&[], 4).count(), 0);
    }
}
