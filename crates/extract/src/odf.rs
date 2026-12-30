//! OpenDocument: texts, sheets and slides, all of one kind of XML. Footnotes stand in brackets where they are referred to;
//! what lies over a paragraph, such as a comment or a text box, follows it.

use crate::numbering::counted;
use crate::ooxml::place;
use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Attrs, Node};
use crate::{Cx, Document, Error, Limits, Result};
use std::collections::{HashMap, HashSet};

pub fn read(file: &[u8], sheets: bool, cx: &Cx, out: &mut Out) -> Result<Document> {
    let pack = Pack::open(file, cx)?;
    let manifest = pack.part("META-INF/manifest.xml")?.unwrap_or_default();
    if memchr::memmem::find(&manifest, b"encryption-data").is_some() {
        return Err(Error::Encrypted);
    }
    let content = pack.must("content.xml")?;
    let styles = pack.part("styles.xml")?;
    let mut lists = Lists::default();
    for xml in styles.iter().chain([&content]) {
        lists.read(xml, cx.limits)?;
    }
    let mut doc = Document::default();
    if let Some(xml) = pack.part("meta.xml")? {
        properties(&xml, cx.limits, &mut doc)?;
    }
    let mut text = Text::new(out, lists, sheets);
    text.read(&content, "body", cx.limits)?;
    // (the lines above and below the pages, and what lies on every slide)
    if let Some(xml) = styles {
        text.read(&xml, "master-styles", cx.limits)?;
    }
    let mut waiting: Vec<String> = text.within.drain(..).rev().collect();
    let mut seen = HashSet::new();
    while let Some(name) = waiting.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if seen.len() > cx.limits.parts {
            return Err(Error::Limit("parts"));
        }
        // (a formula, a chart or a sheet is a directory, a file of another program is a part)
        if let Some(xml) = pack.part(&format!("{name}/content.xml"))? {
            let mut text = Text::new(out, Lists::default(), false);
            text.at.clone_from(&name);
            text.read(&xml, "body", cx.limits)?;
            waiting.extend(text.within.drain(..).rev());
        } else if let Some(file) = pack.part(&name)? {
            crate::inner::text(&file, &name, cx, out)?;
        }
    }
    Ok(doc)
}

fn properties(xml: &[u8], limits: &Limits, doc: &mut Document) -> Result<()> {
    let mut said = String::new();
    let (mut first, mut words) = (None, Vec::new());
    walk(xml, limits, |n| {
        match n {
            Node::Open(..) => said.clear(),
            Node::Text(t) => said.push_str(t),
            Node::Close(name) => {
                let t = Some(said.trim().to_string()).filter(|t| !t.is_empty());
                match name {
                    "title" => doc.title = t,
                    "creator" => doc.authors = t.into_iter().collect(),
                    "initial-creator" => first = t,
                    "description" => doc.description = t,
                    "keyword" => words.extend(t),
                    "creation-date" => doc.created = t,
                    "date" => doc.modified = t,
                    _ => {}
                }
                said.clear();
            }
        }
        Ok(true)
    })?;
    if let Some(first) = first {
        doc.authors = vec![first];
    }
    doc.keywords = (!words.is_empty()).then(|| words.join(", "));
    Ok(())
}

/// How a level of a list is counted.
#[derive(Clone, Default)]
struct Level {
    format: &'static str,
    before: String,
    after: String,
    /// How many levels are shown, this one the last.
    shown: usize,
    start: u32,
}

const LEVELS: usize = 10;

#[derive(Default)]
struct Lists {
    kinds: HashMap<String, [Level; LEVELS]>,
    /// The numbers of headings.
    outline: [Level; LEVELS],
}

impl Lists {
    fn read(&mut self, xml: &[u8], limits: &Limits) -> Result<()> {
        // (`Some(None)`: the style of headings)
        let mut of: Option<Option<String>> = None;
        walk(xml, limits, |n| {
            match n {
                Node::Open("list-style", a) => of = Some(Some(short(a.get("name")))),
                Node::Open("outline-style", _) => of = Some(None),
                Node::Close("list-style" | "outline-style") => of = None,
                Node::Open("list-level-style-number" | "outline-level-style", a) => {
                    let level = a.get("level").and_then(|l| l.parse::<usize>().ok()).unwrap_or(0);
                    let kind = match &of {
                        Some(Some(name)) => self.kinds.entry(name.clone()).or_default(),
                        Some(None) => &mut self.outline,
                        None => return Ok(true),
                    };
                    if let Some(l) = level.checked_sub(1).and_then(|l| kind.get_mut(l)) {
                        *l = Level::new(a);
                    }
                }
                Node::Open("list-level-style-bullet", a) => {
                    let level = a.get("level").and_then(|l| l.parse::<usize>().ok()).unwrap_or(0);
                    if let (Some(Some(name)), true) = (&of, (1..=LEVELS).contains(&level)) {
                        self.kinds.entry(name.clone()).or_default()[level - 1].format = "bullet";
                    }
                }
                _ => {}
            }
            Ok(true)
        })
    }
}

impl Level {
    fn new(a: &Attrs) -> Level {
        let number = |k: &str| a.get(k).and_then(|v| v.parse().ok());
        Level {
            format: match a.get("num-format") {
                Some("1") => "decimal",
                Some("a") => "lowerLetter",
                Some("A") => "upperLetter",
                Some("i") => "lowerRoman",
                Some("I") => "upperRoman",
                _ => "",
            },
            before: short(a.get("num-prefix")),
            after: short(a.get("num-suffix")),
            shown: number("display-levels").map_or(1, |n| (n as usize).clamp(1, LEVELS)),
            start: number("start-value").unwrap_or(1),
        }
    }
}

/// A name, which is copied for each item of a list, or what stands around its number.
fn short(s: Option<&str>) -> String {
    s.unwrap_or("").chars().take(200).collect()
}

/// What stands before a paragraph of this level.
fn label(kind: &[Level; LEVELS], level: usize, counts: &[u32; LEVELS]) -> String {
    let l = &kind[level];
    match l.format {
        "" => return String::new(),
        "bullet" => return "· ".into(),
        _ => {}
    }
    let first = (level + 1).saturating_sub(l.shown);
    let shown = (first..=level).filter(|i| !matches!(kind[*i].format, "" | "bullet"));
    let numbers: Vec<String> = shown.map(|i| counted(counts[i], kind[i].format)).collect();
    format!("{}{}{} ", l.before, numbers.join("."), l.after)
}

/// A list that is open.
struct Open {
    style: String,
    level: usize,
}

/// An element that is open.
struct Around {
    is_text: bool,
    is_formula: bool,
}

struct Text<'o> {
    out: &'o mut Out,
    lists: Lists,
    sheets: bool,
    /// The directory of the package that the names of objects are seen from.
    at: String,
    around: Vec<Around>,
    /// Paragraphs that are open, each within the one before it.
    open: Vec<String>,
    /// What lies over the paragraph that is open.
    later: Vec<String>,
    /// Footnotes that are open.
    notes: usize,
    /// How many paragraphs were open where the comment began that is open.
    comment: Option<usize>,
    /// Elements that are open within one whose text is not read.
    silent: usize,
    tables: usize,
    /// Tabs that wait for a cell with text, and whether the cell has some.
    tabs: usize,
    filled: bool,
    row: bool,
    list: Vec<Open>,
    /// The numbers of a list go on while its style stays.
    counts: HashMap<String, [u32; LEVELS]>,
    headings: [u32; LEVELS],
    /// The number of the item that is open, until its first paragraph.
    number: Option<String>,
    /// The objects within, by their places in the package.
    within: Vec<String>,
}

impl<'o> Text<'o> {
    fn new(out: &'o mut Out, lists: Lists, sheets: bool) -> Self {
        Text {
            out,
            lists,
            sheets,
            at: String::new(),
            around: Vec::new(),
            open: Vec::new(),
            later: Vec::new(),
            notes: 0,
            comment: None,
            silent: 0,
            tables: 0,
            tabs: 0,
            filled: false,
            row: false,
            list: Vec::new(),
            counts: HashMap::new(),
            headings: [0; LEVELS],
            number: None,
            within: Vec::new(),
        }
    }

    /// Reads what lies in elements of this name, or in a formula.
    fn read(&mut self, xml: &[u8], of: &str, limits: &Limits) -> Result<()> {
        let mut reads = 0usize;
        walk(xml, limits, |n| {
            match n {
                Node::Open(name, a) => {
                    let begins = name == of || name == "math";
                    if reads > 0 || begins {
                        reads += 1;
                        // (`title` is a field of a text, or the words for who cannot see a picture)
                        match name == "title" && !self.around.last().is_some_and(|n| n.is_text)
                            || name == "annotation" && self.formula()
                        {
                            true => self.silent += 1,
                            false => self.begin(name, a),
                        }
                        self.around.push(Around {
                            is_text: matches!(name, "p" | "h" | "span" | "a"),
                            is_formula: name == "math" || self.formula(),
                        });
                    }
                }
                Node::Close(name) if reads > 0 => {
                    reads -= 1;
                    self.around.pop();
                    self.end(name);
                }
                Node::Text(t) if reads > 0 && self.silent == 0 => {
                    if let Some(p) = self.open.last_mut() {
                        spaced(p, t);
                    }
                }
                _ => {}
            }
            Ok(!self.out.is_full())
        })
    }

    fn formula(&self) -> bool {
        self.around.last().is_some_and(|n| n.is_formula)
    }

    fn begin(&mut self, name: &str, a: &Attrs) {
        if self.silent > 0 {
            self.silent += 1;
            return;
        }
        let count = |k: &str| a.get(k).and_then(|c| c.parse::<usize>().ok()).unwrap_or(1);
        match name {
            // (text that was deleted, what a sheet says of wrong values, numbers of notes, places that a program fills)
            "tracked-changes"
            | "content-validations"
            | "note-citation"
            | "page-number"
            | "page-count"
            | "sheet-name"
            | "event-listeners" => self.silent = 1,
            // (of a comment who wrote it and when; of a formula its form in another language)
            "date-string" | "annotation-xml" => self.silent = 1,
            "date" | "creator" if self.comment == Some(self.open.len()) => self.silent = 1,
            "annotation" => self.comment = Some(self.open.len()),
            // (the words for who cannot see a picture)
            "desc" => self.silent = 1,
            "p" | "h" | "math" => {
                let mut begins = String::new();
                if self.open.is_empty() {
                    begins = self.number.take().unwrap_or_default();
                    if name == "h" && begins.is_empty() {
                        begins = self.heading(count("outline-level"));
                    }
                }
                self.open.push(begins);
            }
            "s" => self.add(&" ".repeat(count("c").min(10))),
            "tab" => self.add("\t"),
            "line-break" => self.add("\n"),
            "note" => {
                self.notes += 1;
                self.add(" [");
            }
            "list" => {
                let outer = self.list.last();
                let level = outer.map_or(0, |l| (l.level + 1).min(LEVELS - 1));
                let style = a.get("style-name").or(outer.map(|l| l.style.as_str()));
                let style = short(style);
                let goes_on = a.get("continue-numbering") == Some("true") || a.get("continue-list").is_some();
                let start = self.lists.kinds.get(&style).map_or(1, |k| k[level].start);
                let counts = self.counts.entry(style.clone()).or_default();
                if !goes_on || counts[level] == 0 {
                    counts[level] = start.saturating_sub(1);
                }
                self.list.push(Open { style, level });
            }
            "list-item" => {
                if let Some(l) = self.list.last() {
                    let counts = self.counts.entry(l.style.clone()).or_default();
                    let start = a.get("start-value").and_then(|v| v.parse().ok());
                    counts[l.level] = start.unwrap_or(counts[l.level].saturating_add(1));
                    let kind = self.lists.kinds.get(&l.style);
                    self.number = kind.map(|k| label(k, l.level, counts));
                }
            }
            "table" => {
                self.tables += 1;
                if self.sheets && self.tables == 1 && self.open.is_empty() {
                    if let Some(name) = a.get("name") {
                        self.out.push(name);
                        self.out.push("\n");
                    }
                }
            }
            "table-row" if self.open.is_empty() => (self.tabs, self.row) = (0, false),
            "table-cell" | "covered-table-cell" if self.open.is_empty() => {
                self.tabs = self.tabs.saturating_add(count("number-columns-repeated"));
                self.filled = false;
            }
            "object" | "object-ole" => {
                if let Some(at) = a.get("href") {
                    self.within.push(place(&self.at, at));
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        if self.silent > 0 {
            self.silent -= 1;
            return;
        }
        match name {
            "p" | "h" | "math" => {
                let Some(text) = self.open.pop() else { return };
                let text = text.trim_end_matches([' ', '\n']);
                match self.open.last_mut() {
                    None => self.paragraph(text),
                    Some(p) if self.notes > 0 || name == "math" => {
                        if !p.ends_with(['[', ' ']) {
                            p.push(' ');
                        }
                        p.push_str(text);
                    }
                    Some(_) => self.later.push(text.to_string()),
                }
            }
            "note" => {
                self.notes = self.notes.saturating_sub(1);
                self.add("]");
            }
            "list" => {
                self.list.pop();
            }
            "list-item" => self.number = None,
            "annotation" => self.comment = None,
            "table" => {
                self.tables = self.tables.saturating_sub(1);
                if self.open.is_empty() {
                    self.out.push("\n");
                }
            }
            "table-row" if self.row && self.open.is_empty() => self.out.push("\n"),
            "page" if self.open.is_empty() => self.out.push("\n"),
            _ => {}
        }
    }

    fn add(&mut self, s: &str) {
        if let Some(p) = self.open.last_mut() {
            p.push_str(s);
        }
    }

    fn paragraph(&mut self, text: &str) {
        if self.tables == 0 {
            self.out.push(text);
            self.out.push("\n");
        } else if !text.is_empty() {
            if self.filled {
                self.out.push("\n");
            }
            // (no sheet is read for its empty columns)
            let tabs = std::mem::take(&mut self.tabs).min(100);
            self.out.push(&"\t".repeat(tabs));
            self.out.push(text);
            (self.filled, self.row) = (true, true);
        }
        for t in std::mem::take(&mut self.later) {
            if !t.is_empty() {
                self.out.push(if self.tables == 0 { "" } else { "\n" });
                self.out.push(&t);
                self.out.push(if self.tables == 0 { "\n" } else { "" });
                self.row |= self.tables > 0;
            }
        }
    }

    fn heading(&mut self, level: usize) -> String {
        let level = level.clamp(1, LEVELS) - 1;
        let start = self.lists.outline[level].start;
        self.headings[level] = match self.headings[level] {
            0 => start.max(1),
            n => n.saturating_add(1),
        };
        self.headings[level + 1..].fill(0);
        label(&self.lists.outline, level, &self.headings)
    }
}

/// Adds text as XML has it here: spaces and ends of lines in a row are one space, and none at the beginning.
fn spaced(to: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                if !to.is_empty() && !to.ends_with([' ', '\n', '\t']) {
                    to.push(' ');
                }
            }
            c => to.push(c),
        }
    }
}
