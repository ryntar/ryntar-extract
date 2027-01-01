//! PDF: characters with their places on the pages, put together to words and lines.
//!
//! The file is read by `hayro`, which has no limits and cannot be stopped. So what its streams unpack to is found out first
//! (see [`crate::pdfsize`]), and [`Page`], which gets all that is drawn, leaves by unwinding when the text is enough or the
//! time is up.

use crate::ole::spend;
use crate::out::Out;
use crate::xml::{walk, Node};
use crate::{pdfsize, Cx, Document, Error, Limits, Result};
use hayro_interpret::font::GlyphRun;
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::hayro_syntax::object::{Array, DateTime, Dict, Name, ObjectIdentifier, Stream, String as Text};
use hayro_interpret::hayro_syntax::xref::XRef;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect, Vec2};
use hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    InterpreterSettings, RenderContent, SoftMask,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::Instant;
use unicode_normalization::UnicodeNormalization;

const LATE: Error = Error::Limit("time");

/// The end of the work, thrown through `hayro`.
struct Stop;

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    pdfsize::before(file, cx.left.get())?;
    let done = catch_unwind(AssertUnwindSafe(|| pages(file, cx, out)));
    done.unwrap_or_else(|e| {
        failed(e);
        Err(Error::Broken("the PDF cannot be read".into()))
    })
}

/// Goes on after a panic. What else is thrown is not of the file but of the program around, such as the end of a request for
/// which there is no memory: that goes on its way.
fn failed(e: Box<dyn std::any::Any + Send>) {
    if !e.is::<&str>() && !e.is::<String>() {
        resume_unwind(e);
    }
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    memchr::memmem::find(all, what)
}

fn pages(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let pdf = Pdf::new(file.to_vec()).map_err(|e| match e {
        LoadPdfError::Decryption(_) => Error::Encrypted,
        LoadPdfError::Invalid if find(file, b"/Encrypt").is_some() => Error::Encrypted,
        LoadPdfError::Invalid => Error::Broken("no pages of a PDF are in it".into()),
    })?;
    let mut sizes = pdfsize::Sizes::new(&pdf, cx)?;
    let until = Instant::now() + cx.limits.time;
    let cache = InterpreterCache::new();
    let mut bad = 0;
    let mut files = HashSet::new();
    for page in pdf.pages().iter() {
        if Instant::now() > until {
            return Err(LATE);
        }
        sizes.page(page.raw())?;
        let mut state = Context::new(
            Affine::IDENTITY,
            Rect::new(0.0, 0.0, 1.0, 1.0),
            &cache,
            pdf.xref(),
            InterpreterSettings {
                // (the words of a note are read from it, and those of a field from the form)
                render_content: RenderContent::PAGE,
                ..Default::default()
            },
        );
        let mut on = Page {
            out: &mut *out,
            until,
            drawn: 0,
            line: Vec::new(),
            seen: HashMap::new(),
            last: None,
        };
        let done = catch_unwind(AssertUnwindSafe(|| {
            interpret_page(page, &mut state, &mut on);
            on.end_line();
        }));
        match done {
            Ok(()) => {}
            Err(e) if e.is::<Stop>() && out.is_full() => break,
            Err(e) if e.is::<Stop>() => return Err(LATE),
            // (the other pages may be good)
            Err(e) => {
                failed(e);
                bad += 1;
            }
        }
        out.push("\n");
        notes(page.raw(), cx, &mut files, out)?;
    }
    if bad > 0 && bad == pdf.pages().len() {
        return Err(Error::Broken("no page of the PDF can be read".into()));
    }
    let root = pdf.xref().get::<Dict>(pdf.xref().root_id()).unwrap_or_else(Dict::empty);
    outline(&root, pdf.xref(), cx, out);
    form(&root, cx, out)?;
    attached(&root, cx, &mut files, out)?;
    let m = pdf.metadata();
    let text = |t: &Option<Box<[u8]>>| t.as_ref().map(|t| string(t)).filter(|t| !t.trim().is_empty());
    let said = root.get::<Stream>("Metadata").and_then(|s| s.decoded_data().ok());
    let said = said.map_or_else(Document::default, |x| packet(&x, cx.limits));
    let mut more = said.more;
    if let Some(tool) = text(&m.creator) {
        more.entry("creator_tool").or_insert(tool);
    }
    more.extend(text(&m.subject).map(|s| ("subject", s)));
    let version = match pdf.version() as usize {
        n @ 0..=7 => format!("1.{n}"),
        n => format!("2.{}", n - 8),
    };
    more.insert("format", format!("application/pdf; version={version}"));
    Ok(Document {
        title: said.title.or_else(|| text(&m.title)),
        authors: match said.authors.is_empty() {
            true => text(&m.author).into_iter().collect(),
            false => said.authors,
        },
        more,
        keywords: said.keywords.or_else(|| text(&m.keywords)),
        description: said.description,
        created: m.creation_date.as_ref().map(date),
        modified: m.modification_date.as_ref().map(date),
        ..Document::default()
    })
}

/// What XMP, the newer form of the metadata, says. A broken one says what stands before the break.
fn packet(xml: &[u8], limits: &Limits) -> Document {
    let mut doc = Document::default();
    let (mut within, mut said) = ("", String::new());
    let _ = walk(xml, limits, |n| {
        match n {
            Node::Open(name, a) => {
                if let Some(k) = a.get("Keywords") {
                    doc.keywords = Some(k.to_string());
                }
                for (word, key) in [("CreatorTool", "creator_tool"), ("MetadataDate", "metadata_date")] {
                    if let Some(v) = a.get(word).filter(|v| !v.trim().is_empty()) {
                        doc.more.insert(key, v.trim().to_string());
                    }
                }
                within = match name {
                    "title" => "title",
                    "creator" => "creator",
                    "description" => "description",
                    "Keywords" => "Keywords",
                    "CreatorTool" => "creator_tool",
                    "MetadataDate" => "metadata_date",
                    _ => crate::more(name).unwrap_or(within),
                };
                said.clear();
            }
            Node::Text(t) => said.push_str(t),
            Node::Close(name) => {
                // (what a property is for is a `description` too, but that of the document lies in a list)
                let t = said.trim();
                let field = match within {
                    // (a string of a PDF put there as it is)
                    _ if t.is_empty() || t.starts_with("\\376\\377") => None,
                    "description" if name != "li" => None,
                    "title" => Some(&mut doc.title),
                    "description" => Some(&mut doc.description),
                    "Keywords" => Some(&mut doc.keywords),
                    "creator" => {
                        doc.authors.push(t.to_string());
                        None
                    }
                    "" => None,
                    key => {
                        doc.more.entry(key).or_insert_with(|| t.to_string());
                        None
                    }
                };
                // (of many languages the first, which is the default)
                if let Some(empty @ None) = field {
                    *empty = Some(t.to_string());
                }
                said.clear();
                if name == within || matches!(name, "CreatorTool" | "MetadataDate") {
                    within = "";
                }
            }
        }
        Ok(true)
    });
    doc
}

/// The words of the notes on a page.
fn notes(page: &Dict, cx: &Cx, files: &mut Files, out: &mut Out) -> Result<()> {
    let Some(all) = page.get::<Array>("Annots") else {
        return Ok(());
    };
    for a in all.filter_iter::<Dict>() {
        let kind = a.get::<Name>("Subtype");
        let kind = kind.as_ref().map_or(&b""[..], |k| k.as_ref());
        let mut say = |of: &Dict, key: &str| {
            if let Some(t) = of.get::<Text>(key) {
                out.push(&string(t.as_bytes()));
                out.push("\n");
            }
        };
        match kind {
            // (a popup is of another note)
            b"Popup" => continue,
            // (what is filled in stands in the list of the fields)
            b"Widget" => {}
            b"Link" => {
                if let Some(action) = a.get::<Dict>("A") {
                    say(&action, "URI");
                }
            }
            _ => {
                say(&a, "T");
                say(&a, "Subj");
                say(&a, "Contents");
            }
        }
        if let Some(f) = a.get::<Dict>("FS") {
            attachment(&f, cx, files, out)?;
        }
    }
    Ok(())
}

/// A field of a form, with what it takes from those it lies in.
struct Field<'a> {
    own: Dict<'a>,
    /// where its kind, its flags and its value stand
    kind: Option<Dict<'a>>,
    flags: Option<Dict<'a>>,
    value: Option<Dict<'a>>,
}

impl<'a> Field<'a> {
    fn new(own: Dict<'a>, of: Option<&Field<'a>>) -> Self {
        let place = |key: &str, above: Option<&Dict<'a>>| match own.contains_key(key) {
            true => Some(own.clone()),
            false => above.cloned(),
        };
        Field {
            kind: place("FT", of.and_then(|f| f.kind.as_ref())),
            flags: place("Ff", of.and_then(|f| f.flags.as_ref())),
            value: place("V", of.and_then(|f| f.value.as_ref())),
            own,
        }
    }

    /// The fields within. What has no name is only a place on a page, unless one beside it has one.
    fn within(&self, most: usize) -> Vec<Dict<'a>> {
        let all = self.own.get::<Array>("Kids");
        let all: Vec<Dict> = all.map_or(Vec::new(), |a| a.filter_iter::<Dict>().take(most).collect());
        match all.iter().any(|k| k.contains_key("T")) {
            true => all,
            false => Vec::new(),
        }
    }

    fn text(&self) -> Option<String> {
        Some(string(self.value.as_ref()?.get::<Text>("V")?.as_bytes()))
    }

    /// What is filled in, as Elasticsearch writes it. `None` for a field that is not shown.
    fn shown(&self, cx: &Cx) -> Result<Option<String>> {
        const PUSH: i32 = 1 << 16;
        let kind = self.kind.as_ref().and_then(|k| k.get::<Name>("FT"));
        let value = self.value.as_ref();
        Ok(Some(match kind.as_ref().map_or(&b""[..], |k| k.as_ref()) {
            b"Tx" => match value.and_then(|v| v.get::<Stream>("V")) {
                Some(long) => {
                    let long = long.decoded_data().unwrap_or_default();
                    spend(cx.left, long.len() as u64)?;
                    string(&long)
                }
                None => self.text().unwrap_or_default(),
            },
            b"Ch" => {
                let many = value.and_then(|v| v.get::<Array>("V"));
                let all: Vec<String> = match many {
                    Some(all) => all.filter_iter::<Text>().map(|t| string(t.as_bytes())).collect(),
                    None => self.text().into_iter().collect(),
                };
                format!("[{}]", all.join(", "))
            }
            b"Btn" => {
                let flags = self.flags.as_ref().and_then(|f| f.get::<i32>("Ff")).unwrap_or(0);
                let on = value.and_then(|v| v.get::<Name>("V"));
                let on = on.map(|n| String::from_utf8_lossy(n.as_ref()).into_owned());
                match on {
                    _ if flags & PUSH != 0 => String::new(),
                    // (a number is that of a word in a list)
                    Some(n) => {
                        let words = self.own.get::<Array>("Opt");
                        let word = words.and_then(|w| w.iter::<Text>().nth(n.parse().ok()?));
                        word.map_or(n, |w| string(w.as_bytes()))
                    }
                    None => "Off".into(),
                }
            }
            _ => return Ok(None),
        }))
    }

    fn write(&self, group: bool, cx: &Cx, out: &mut Out) -> Result<()> {
        let signed = self.value.as_ref().and_then(|v| v.get::<Dict>("V"));
        let kind = self.kind.as_ref().and_then(|k| k.get::<Name>("FT"));
        let value = match group {
            true => self
                .own
                .get::<Text>("V")
                .map_or(String::new(), |t| string(t.as_bytes())),
            // (who signed, and when)
            false if kind.is_some_and(|k| k.as_ref() == b"Sig") => {
                let Some(by) = signed else { return Ok(()) };
                for key in ["ContactInfo", "M", "Location", "Name", "Reason"] {
                    let said = match key {
                        "M" => by.get::<Text>(key).and_then(|t| moment(t.as_bytes())),
                        _ => by.get::<Text>(key).map(|t| string(t.as_bytes())),
                    };
                    if let Some(said) = said.filter(|s| !s.is_empty()) {
                        out.push("\t");
                        out.push(&said);
                        out.push("\n");
                    }
                }
                return Ok(());
            }
            false => match self.shown(cx)? {
                Some(v) => v,
                None => return Ok(()),
            },
        };
        out.push("\t");
        if let Some(name) = self.own.get::<Text>("T") {
            out.push(&string(name.as_bytes()));
            out.push(": ");
        }
        out.push(&value);
        out.push("\n");
        Ok(())
    }
}

/// The names and the values of the fields of a form.
fn form(root: &Dict, cx: &Cx, out: &mut Out) -> Result<()> {
    let most = cx.limits.parts;
    let Some(form) = root.get::<Dict>("AcroForm") else {
        return Ok(());
    };
    // (the fields are there once more as XML, with names for people)
    if let Some(newer) = packets(&form, cx)? {
        if let Some(f) = crate::xfa::read(&newer, cx)? {
            f.write(out);
            return Ok(());
        }
    }
    let first = form.get::<Array>("Fields");
    let first: Vec<Dict> = first.map_or(Vec::new(), |a| a.filter_iter::<Dict>().take(most).collect());
    // (in their order, the next is taken from the end)
    let mut waiting: Vec<Field> = first.into_iter().rev().map(|f| Field::new(f, None)).collect();
    // (fields may hold each other)
    for _ in 0..most {
        let Some(field) = waiting.pop().filter(|_| !out.is_full()) else {
            break;
        };
        let within = field.within(most);
        field.write(!within.is_empty(), cx, out)?;
        if waiting.len() < most {
            waiting.extend(within.into_iter().rev().map(|f| Field::new(f, Some(&field))));
        }
    }
    Ok(())
}

/// The XML of a form, which lies in one stream or in several that go on with each other.
fn packets(form: &Dict, cx: &Cx) -> Result<Option<Vec<u8>>> {
    let streams: Vec<Stream> = match form.get::<Stream>("XFA") {
        Some(one) => vec![one],
        None => match form.get::<Array>("XFA") {
            Some(all) => all.filter_iter::<Stream>().take(cx.limits.parts).collect(),
            None => return Ok(None),
        },
    };
    let mut xml = Vec::new();
    for s in streams {
        // (one that cannot be read leaves the XML broken)
        let part = s.decoded_data().unwrap_or_default();
        spend(cx.left, part.len() as u64)?;
        xml.extend_from_slice(&part);
    }
    Ok(Some(xml))
}

/// The files within the PDF that were read.
type Files = HashSet<ObjectIdentifier>;

/// The files that belong to the whole document: the leaves of a tree of names.
fn attached(root: &Dict, cx: &Cx, files: &mut Files, out: &mut Out) -> Result<()> {
    let tree = root.get::<Dict>("Names").and_then(|n| n.get::<Dict>("EmbeddedFiles"));
    let mut waiting: Vec<Dict> = tree.into_iter().collect();
    let mut nodes = 0;
    while let Some(node) = waiting.pop() {
        nodes += 1;
        if nodes + waiting.len() > cx.limits.parts {
            return Err(Error::Limit("parts"));
        }
        if let Some(names) = node.get::<Array>("Names") {
            for f in names.filter_iter::<Dict>() {
                attachment(&f, cx, files, out)?;
            }
        }
        if let Some(kids) = node.get::<Array>("Kids") {
            // (in their order, and no more than are read)
            let kids: Vec<Dict> = kids.filter_iter::<Dict>().take(cx.limits.parts).collect();
            waiting.extend(kids.into_iter().rev());
        }
    }
    Ok(())
}

/// The name and the text of a file within the PDF.
fn attachment(of: &Dict, cx: &Cx, files: &mut Files, out: &mut Out) -> Result<()> {
    let Some(held) = of.get::<Dict>("EF") else {
        return Ok(());
    };
    // (the last three: one of its own for each system, from the first versions of PDF)
    for key in ["UF", "F", "Unix", "Mac", "DOS"] {
        let Some(file) = held.get::<Stream>(key) else { continue };
        if !files.insert(file.obj_id()) {
            continue;
        }
        if files.len() > cx.limits.parts {
            return Err(Error::Limit("parts"));
        }
        let name = of.get::<Text>(key).or_else(|| of.get::<Text>("F"));
        let name = name.map_or(String::new(), |n| string(n.as_bytes()));
        out.push(&name);
        out.push("\n");
        if let Ok(bytes) = file.decoded() {
            crate::inner::text(&bytes, &name, cx, out)?;
        }
    }
    Ok(())
}

/// The titles of the outline of the document.
fn outline(root: &Dict, xref: &XRef, cx: &Cx, out: &mut Out) {
    let first = |d: &Dict| d.get_ref("First").map(ObjectIdentifier::from);
    let mut waiting: Vec<ObjectIdentifier> = root
        .get::<Dict>("Outlines")
        .as_ref()
        .and_then(first)
        .into_iter()
        .collect();
    let mut seen = HashSet::new();
    while let Some(id) = waiting.pop() {
        if !seen.insert(id) || seen.len() > cx.limits.parts || out.is_full() {
            continue;
        }
        let Some(item) = xref.get::<Dict>(id) else { continue };
        if let Some(t) = item.get::<Text>("Title") {
            out.push(&string(t.as_bytes()));
            out.push("\n");
        }
        waiting.extend(item.get_ref("Next").map(ObjectIdentifier::from));
        waiting.extend(first(&item));
    }
}

/// A string outside of the pages: UTF-16 or UTF-8 when it says so, else the encoding of the PDF reference, which is nearly
/// Latin-1.
fn string(b: &[u8]) -> String {
    let units = |b: &[u8], of: fn([u8; 2]) -> u16| {
        let all: Vec<u16> = b.as_chunks().0.iter().map(|p| of(*p)).collect();
        String::from_utf16_lossy(&all)
    };
    match b {
        [0xfe, 0xff, rest @ ..] => units(rest, u16::from_be_bytes),
        [0xff, 0xfe, rest @ ..] => units(rest, u16::from_le_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => b.iter().map(|b| latin(*b)).collect(),
    }
}

fn latin(b: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚', '™', 'ﬁ', 'ﬂ', 'Ł',
        'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{fffd}', '€',
    ];
    match b {
        0x18..=0x1f => LOW[usize::from(b - 0x18)],
        0x80..=0xa0 => HIGH[usize::from(b - 0x80)],
        b => char::from(b),
    }
}

/// The time in UTC.
fn date(d: &DateTime) -> String {
    let away = i64::from(d.utc_offset_hour) * 60;
    let away = away + i64::from(d.utc_offset_minute) * if d.utc_offset_hour < 0 { -1 } else { 1 };
    let seconds = (i64::from(d.hour) * 60 + i64::from(d.minute)) * 60 + i64::from(d.second);
    crate::date::utc(d.year.into(), d.month.into(), d.day.into(), seconds, away * 60)
}

/// A time as PDF writes it: `D:20240131235959+02'00'`, of which all after the year may be left out.
fn moment(t: &[u8]) -> Option<String> {
    let t = t.strip_prefix(b"D:").unwrap_or(t);
    let at = |from: usize, n: usize| -> Option<i64> { std::str::from_utf8(t.get(from..from + n)?).ok()?.parse().ok() };
    let year = at(0, 4)?;
    let part = |from: usize, least: i64| at(from, 2).unwrap_or(least);
    let seconds = (part(8, 0) * 60 + part(10, 0)) * 60 + part(12, 0);
    let away = (part(15, 0) * 60 + part(18, 0)) * 60;
    let away = match t.get(14) {
        Some(b'+') => away,
        Some(b'-') => -away,
        _ => 0,
    };
    Some(crate::date::utc(year, part(4, 1), part(6, 1), seconds, away))
}

/// A character of a line.
struct Mark {
    text: String,
    from: Point,
    to: Point,
    size: f64,
}

/// Where the text got to: the end of the last character, the way the line goes, the size.
#[derive(Clone, Copy)]
struct Last {
    end: Point,
    way: Vec2,
    size: f64,
    /// The last thing was a space.
    space: bool,
}

/// What is drawn on a page.
struct Page<'o> {
    out: &'o mut Out,
    until: Instant,
    /// Things drawn since the clock was looked at.
    drawn: u32,
    line: Vec<Mark>,
    /// Where a text was drawn the last times: a shadow or a bold made by drawing twice is no second word.
    seen: HashMap<String, VecDeque<Point>>,
    last: Option<Last>,
}

fn right_to_left(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')
}

impl Page<'_> {
    /// Counts what is drawn, and looks at the clock now and then.
    fn drawn(&mut self) {
        self.drawn += 1;
        if self.drawn >= 1000 {
            self.look();
        }
    }

    fn look(&mut self) {
        self.drawn = 0;
        if Instant::now() > self.until {
            resume_unwind(Box::new(Stop));
        }
    }

    fn mark(&mut self, text: String, at: Affine, advance: f64, down: bool) {
        let from = at * Point::ZERO;
        let to = match down {
            true => at * Point::new(0.0, -1000.0),
            false => at * Point::new(advance, 0.0),
        };
        let size = (at * Point::new(0.0, 1000.0) - from).hypot();
        if !(from.is_finite() && to.is_finite() && size.is_finite()) {
            return;
        }
        let ahead = match down {
            true => at * Point::new(0.0, -1.0) - from,
            false => at * Point::new(1.0, 0.0) - from,
        };
        let way = if ahead.hypot() > 0.0 {
            ahead / ahead.hypot()
        } else {
            Vec2::new(1.0, 0.0)
        };
        let space = text.chars().all(char::is_whitespace);
        if let Some(last) = self.last {
            let gone = from - last.end;
            let (along, off) = (gone.dot(last.way), gone.cross(last.way).abs());
            let high = size.max(last.size);
            if way.dot(last.way) < 0.98 || off > high * 0.5 {
                self.end_line();
                if off > high * 1.8 {
                    self.out.push("\n");
                }
            } else if !space && !last.space && (along > high * GAP || along < -high) && !self.goes_left(&text) {
                self.line.push(Mark {
                    text: " ".into(),
                    from: last.end,
                    to: from,
                    size,
                });
            }
        }
        if !(space && self.line.is_empty()) {
            self.line.push(Mark { text, from, to, size });
        }
        // (no page has such a line)
        if self.line.len() >= 100_000 {
            self.end_line();
        }
        self.last = Some(Last {
            end: to,
            way,
            size,
            space,
        });
    }

    /// Whether the text or what is before it is written from right to left.
    fn goes_left(&self, text: &str) -> bool {
        let last = self.line.last().map_or("", |m| m.text.as_str());
        text.chars().chain(last.chars()).any(right_to_left)
    }

    fn end_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        self.last = None;
        if line.is_empty() {
            return;
        }
        let mut text = match line.iter().any(|m| m.text.chars().any(right_to_left)) {
            true => leftward(line),
            false => line.into_iter().map(|m| m.text).collect(),
        };
        if text.contains(|c| matches!(c, '\u{fb00}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')) {
            text = text.nfkc().collect();
        }
        self.out.push(text.trim_end());
        self.out.push("\n");
        if self.out.is_full() {
            resume_unwind(Box::new(Stop));
        }
    }
}

/// How much of the size of the letters lies between two words at least.
const GAP: f64 = 0.13;

/// A line that has letters written from right to left: they are drawn in any order, so their places tell it.
fn leftward(mut line: Vec<Mark>) -> String {
    line.retain(|m| m.text != " ");
    let edge = |m: &Mark| (m.from.x.min(m.to.x), m.from.x.max(m.to.x));
    line.sort_by(|a, b| edge(b).1.total_cmp(&edge(a).1));
    let mut words: Vec<String> = Vec::new();
    let mut end: Option<f64> = None;
    for m in &line {
        let (left, right) = edge(m);
        if end.is_none_or(|e| e - right > m.size * GAP) {
            words.push(String::new());
        }
        if let Some(w) = words.last_mut() {
            w.push_str(&m.text);
        }
        end = Some(left);
    }
    // (words and numbers of the other direction were met from their ends)
    let mut out = String::new();
    let mut other: Vec<String> = Vec::new();
    let turn = |other: &mut Vec<String>, out: &mut String| {
        for w in other.drain(..).rev() {
            out.push_str(&w.chars().rev().collect::<String>());
            out.push(' ');
        }
    };
    for w in words {
        if w.chars().any(right_to_left) {
            turn(&mut other, &mut out);
            out.push_str(&w);
            out.push(' ');
        } else {
            other.push(w);
        }
    }
    turn(&mut other, &mut out);
    out
}

impl<'a> Device<'a> for Page<'_> {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {
        self.drawn();
    }

    // (every form begins with it, and may have taken long)
    fn push_clip_path(&mut self, _: &ClipPath) {
        self.look();
    }

    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {
        self.drawn();
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let down = matches!(run.writing_mode(), WritingMode::Vertical);
        let mut marks = Vec::with_capacity(run.glyphs().len());
        for g in run.glyphs() {
            self.drawn();
            let advance = match &**g {
                hayro_interpret::font::Glyph::Outline(g) => g.advance_width().unwrap_or(500.0),
                hayro_interpret::font::Glyph::Type3(g) => g.advance_width().unwrap_or(500.0),
            };
            let text = match g.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(s)) => s,
                None => String::new(),
            };
            let text = text.replace(|c: char| c.is_control() || c == '\u{a0}', " ");
            marks.push((text, props.transform * g.transform(), f64::from(advance)));
        }
        let text: String = marks.iter().map(|m| m.0.trim()).collect();
        let first = marks.iter().find(|m| !m.0.trim().is_empty());
        let again = first.is_some_and(|(_, at, _)| {
            let from = *at * Point::ZERO;
            let size = (*at * Point::new(0.0, 1000.0) - from).hypot();
            let places = self.seen.entry(text).or_default();
            let again = places.iter().any(|p| (*p - from).hypot() < size * 0.08);
            if places.len() == 8 {
                places.pop_front();
            }
            places.push_back(from);
            again
        });
        if !again {
            for (text, at, advance) in marks {
                self.mark(text, at, advance, down);
            }
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.drawn();
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}
