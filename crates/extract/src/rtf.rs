//! RTF. A footnote stands in brackets where it is referred to; comments, text boxes, headers and footers follow the
//! paragraph they are bound to.

use crate::out::Out;
use crate::{Cx, Document, Error, Result};
use encoding_rs::Encoding;
use std::collections::HashMap;

/// What the text of a group is for.
#[derive(Clone, Copy, PartialEq)]
enum For {
    Text,
    Nothing,
    Fonts,
    Info,
    /// A property of the document, by its place in [`PROPERTIES`].
    Property(usize),
    Created,
    Modified,
    /// A file within, in hexadecimal digits.
    Object,
}

const HEX: [u8; 16] = *b"0123456789abcdef";

const PROPERTIES: [&str; 6] = ["title", "author", "keywords", "subject", "doccomm", "comment"];

/// Groups that hold no text of the document. Others that are not known say so themselves by `\*`.
const NOTHING: [&str; 23] = [
    "colortbl",
    "stylesheet",
    "pict",
    "listtable",
    "listoverridetable",
    "fldinst",
    "filetbl",
    "revtbl",
    "rsidtbl",
    "generator",
    "private1",
    "nonshppict",
    "shprslt",
    "template",
    "bkmkstart",
    "bkmkend",
    "xe",
    "tc",
    "themedata",
    "atnid",
    "atndate",
    "atnref",
    "sp",
];

#[derive(Clone)]
struct Group {
    of: For,
    /// How many characters stand after `\u` for programs that do not know it.
    spare: usize,
    font: Option<i64>,
    /// Hidden, or deleted while changes were tracked.
    hidden: bool,
    deleted: bool,
    in_table: bool,
    /// This group began a paragraph of its own.
    own: bool,
    note: bool,
    /// The group lies in a footnote.
    in_note: bool,
    /// What the group is for in which one comes twice, the second time in Unicode.
    twice: Option<For>,
}

struct Reader<'o> {
    out: &'o mut Out,
    group: Group,
    stack: Vec<Group>,
    /// The encoding of the file, and those of its fonts.
    page: &'static Encoding,
    fonts: HashMap<i64, &'static Encoding>,
    /// Bytes that wait to be read as text: a character can be of two.
    bytes: Vec<u8>,
    /// The first half of a character by `\u`.
    half: Option<u16>,
    /// Characters still to pass over after `\u`.
    skip: usize,
    /// The paragraph, and those it lies over.
    open: Vec<String>,
    later: Vec<String>,
    row: Vec<String>,
    /// What a property or a font says.
    said: String,
    properties: [Option<String>; 6],
    time: [i64; 5],
    times: [Option<String>; 2],
}

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let mut r = Reader {
        out,
        group: Group {
            of: For::Text,
            spare: 1,
            font: None,
            hidden: false,
            deleted: false,
            in_table: false,
            own: false,
            note: false,
            in_note: false,
            twice: None,
        },
        stack: Vec::new(),
        page: encoding_rs::WINDOWS_1252,
        fonts: HashMap::new(),
        bytes: Vec::new(),
        half: None,
        skip: 0,
        open: vec![String::new()],
        later: Vec::new(),
        row: Vec::new(),
        said: String::new(),
        properties: Default::default(),
        time: [0; 5],
        times: [None, None],
    };
    r.all(file, cx)?;
    // (some files are cut off)
    while !r.stack.is_empty() {
        r.close();
    }
    if r.open.iter().chain(&r.later).any(|p| !p.trim().is_empty()) {
        r.paragraph();
    }
    r.end_row();
    let [title, author, keywords, subject, comment, remark] = r.properties;
    let [created, modified] = r.times;
    Ok(Document {
        title,
        authors: author.into_iter().collect(),
        keywords,
        more: [("comments", comment.or(remark)), ("subject", subject)]
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect(),
        created,
        modified,
        ..Document::default()
    })
}

impl Reader<'_> {
    fn all(&mut self, file: &[u8], cx: &Cx) -> Result<()> {
        let mut at = 0;
        // (`\*` first in a group: who does not know the next word passes over the group)
        let (mut first, mut optional) = (false, false);
        while let Some(b) = file.get(at) {
            at += 1;
            let begins = std::mem::replace(&mut first, *b == b'{');
            match b {
                b'{' => {
                    self.flush();
                    self.skip = 0;
                    if self.stack.len() >= cx.limits.depth {
                        return Err(Error::Limit("nested groups"));
                    }
                    let inner = Group {
                        own: false,
                        note: false,
                        ..self.group.clone()
                    };
                    self.stack.push(std::mem::replace(&mut self.group, inner));
                    optional = false;
                }
                b'}' => {
                    self.skip = 0;
                    self.object(cx)?;
                    self.close();
                    optional = false;
                    if self.stack.is_empty() || self.out.is_full() {
                        return Ok(());
                    }
                }
                b'\\' => {
                    let Some(c) = file.get(at) else { return Ok(()) };
                    if !c.is_ascii_alphabetic() {
                        at += 1;
                        match c {
                            b'*' => optional = begins,
                            b'\'' => {
                                let hex = |i: usize| file.get(at + i).and_then(|c| char::from(*c).to_digit(16));
                                if let (Some(h), Some(l)) = (hex(0), hex(1)) {
                                    at += 2;
                                    self.byte((h * 16 + l) as u8);
                                }
                            }
                            b'\\' | b'{' | b'}' => self.byte(*c),
                            b'~' => self.say(" "),
                            b'_' => self.say("-"),
                            b'\r' | b'\n' => self.word("par", None, false),
                            b'\t' => self.say("\t"),
                            // (`\-` is a place where a word may be broken)
                            _ => {}
                        }
                        continue;
                    }
                    let letters = file[at..]
                        .iter()
                        .take(40)
                        .take_while(|c| c.is_ascii_alphabetic())
                        .count();
                    let word = std::str::from_utf8(&file[at..at + letters]).unwrap_or("");
                    at += letters;
                    let minus = file.get(at) == Some(&b'-') && file.get(at + 1).is_some_and(u8::is_ascii_digit);
                    at += usize::from(minus);
                    let digits = file[at..].iter().take(10).take_while(|c| c.is_ascii_digit()).count();
                    let number = std::str::from_utf8(&file[at..at + digits])
                        .ok()
                        .and_then(|d| d.parse::<i64>().ok());
                    let number = number.map(|n| if minus { -n } else { n });
                    at += digits;
                    at += usize::from(file.get(at) == Some(&b' '));
                    if word == "bin" {
                        // (as many bytes that are no RTF)
                        let end = at.saturating_add(number.unwrap_or(0).max(0) as usize).min(file.len());
                        if self.group.of == For::Object {
                            self.bytes.extend(
                                file[at..end]
                                    .iter()
                                    .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]),
                            );
                        }
                        at = end;
                        continue;
                    }
                    self.word(word, number, optional);
                    optional = false;
                }
                b'\r' | b'\n' | 0 => {}
                c => self.byte(*c),
            }
        }
        Ok(())
    }

    /// Reads the file within, at the end of its group.
    fn object(&mut self, cx: &Cx) -> Result<()> {
        if self.group.of != For::Object || self.bytes.is_empty() {
            return Ok(());
        }
        let digit = |b: &u8| char::from(*b).to_digit(16).map(|d| d as u8);
        let digits: Vec<u8> = std::mem::take(&mut self.bytes).iter().filter_map(digit).collect();
        let data: Vec<u8> = digits.as_chunks::<2>().0.iter().map(|[h, l]| h << 4 | l).collect();
        let mut out = Out::new(self.out.room());
        crate::ole::object(&data, cx, &mut out)?;
        let (text, full) = out.done();
        self.later.push(text);
        if full {
            self.out.fill();
        }
        Ok(())
    }

    fn reads(&self) -> bool {
        self.group.of == For::Text && !self.group.hidden && !self.group.deleted
    }

    fn byte(&mut self, b: u8) {
        if self.skip > 0 {
            self.skip -= 1;
        } else if self.group.of != For::Nothing {
            self.bytes.push(b);
        }
    }

    /// Reads the bytes that wait.
    fn flush(&mut self) {
        if self.bytes.is_empty() || self.group.of == For::Object {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        let font = self.group.font.and_then(|f| self.fonts.get(&f)).copied();
        let encoding = font.filter(|_| self.group.of == For::Text).unwrap_or(self.page);
        self.put(&encoding.decode_without_bom_handling(&bytes).0);
    }

    fn say(&mut self, s: &str) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        self.flush();
        self.put(s);
    }

    fn put(&mut self, s: &str) {
        self.half = None;
        match self.group.of {
            For::Text if self.reads() => {
                if let Some(p) = self.open.last_mut() {
                    p.push_str(s);
                }
            }
            For::Property(_) | For::Fonts => self.said.push_str(s),
            _ => {}
        }
    }

    fn unicode(&mut self, n: i64) {
        self.flush();
        self.skip = self.group.spare;
        // (numbers above 32767 are written as negative ones)
        let unit = n as u16;
        match (self.half.take(), unit) {
            (_, 0xd800..=0xdbff) => self.half = Some(unit),
            (Some(high), 0xdc00..=0xdfff) => self.put(&String::from_utf16_lossy(&[high, unit])),
            // (letters of symbol fonts, kept from the time before Unicode)
            (_, 0xf020..=0xf0ff) => self.put(if unit == 0xf0b7 { "·" } else { "" }),
            _ => self.put(&String::from_utf16_lossy(&[unit])),
        }
    }

    fn word(&mut self, word: &str, n: Option<i64>, optional: bool) {
        if word == "u" {
            return self.unicode(n.unwrap_or(0));
        }
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        self.flush();
        if let ("ud", Some(of)) = (word, self.group.twice) {
            self.group.of = of;
            return;
        }
        if self.group.of == For::Nothing {
            return;
        }
        if word == "upr" {
            self.group.twice = Some(self.group.of);
            self.group.of = For::Nothing;
            return;
        }
        let on = n != Some(0);
        match word {
            "uc" => self.group.spare = n.unwrap_or(1).clamp(0, 100) as usize,
            "ansicpg" => self.page = code_page(n.unwrap_or(0)).unwrap_or(self.page),
            "mac" => self.page = encoding_rs::MACINTOSH,
            "f" => self.group.font = n,
            "fcharset" if self.group.of == For::Fonts => {
                if let (Some(f), Some(e)) = (self.group.font, charset(n.unwrap_or(0))) {
                    self.fonts.insert(f, e);
                }
            }
            "cpg" if self.group.of == For::Fonts => {
                if let (Some(f), Some(e)) = (self.group.font, code_page(n.unwrap_or(0))) {
                    self.fonts.insert(f, e);
                }
            }
            "fonttbl" => self.group.of = For::Fonts,
            "info" => self.group.of = For::Info,
            "creatim" | "revtim" if self.group.of == For::Info => {
                self.time = [0; 5];
                self.group.of = if word == "creatim" { For::Created } else { For::Modified };
            }
            "yr" | "mo" | "dy" | "hr" | "min" if matches!(self.group.of, For::Created | For::Modified) => {
                let i = ["yr", "mo", "dy", "hr", "min"]
                    .iter()
                    .position(|w| *w == word)
                    .unwrap_or(0);
                self.time[i] = n.unwrap_or(0).clamp(0, 9999);
            }
            _ if self.group.of == For::Info => {
                if let Some(i) = PROPERTIES.iter().position(|w| *w == word) {
                    self.said.clear();
                    self.group.of = For::Property(i);
                } else {
                    self.group.of = For::Nothing;
                }
            }
            _ if self.group.of != For::Text => {}
            _ if NOTHING.contains(&word) => self.group.of = For::Nothing,
            "objdata" => self.group.of = For::Object,
            "footnote" => {
                (self.group.note, self.group.in_note) = (true, true);
                self.put(" [");
            }
            "annotation" | "shptxt" | "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl"
            | "footerr" | "footerf" | "atnauthor" => self.apart(),
            "shppict" | "shpinst" | "do" | "dptxbxtext" | "objemb" | "result" | "fldrslt" | "listtext" | "pntext" => {}
            "plain" => (self.group.hidden, self.group.deleted) = (false, false),
            "v" => self.group.hidden = on,
            "deleted" => self.group.deleted = on,
            "pard" => self.group.in_table = false,
            "intbl" => self.group.in_table = true,
            "par" | "sect" | "page" => match self.group.in_table || self.group.in_note || self.open.len() > 1 {
                true => self.put("\n"),
                false => self.paragraph(),
            },
            "line" | "softline" | "column" => self.put("\n"),
            "tab" => self.put("\t"),
            "cell" | "nestcell" if self.open.len() == 1 => {
                let text = self.open.last_mut().map(std::mem::take).unwrap_or_default();
                self.row.push(text);
            }
            "row" if self.open.len() == 1 => self.end_row(),
            "emdash" => self.put("—"),
            "endash" => self.put("–"),
            "bullet" => self.put("•"),
            "lquote" => self.put("‘"),
            "rquote" => self.put("’"),
            "ldblquote" => self.put("“"),
            "rdblquote" => self.put("”"),
            "emspace" | "enspace" | "qmspace" => self.put(" "),
            _ if optional => self.group.of = For::Nothing,
            _ => {}
        }
    }

    /// What follows is a paragraph of its own, that lies over the one that is open.
    fn apart(&mut self) {
        if !self.group.own {
            self.group.own = true;
            self.group.in_table = false;
            self.open.push(String::new());
        }
    }

    fn close(&mut self) {
        self.flush();
        let Some(outer) = self.stack.pop() else { return };
        match self.group.of {
            For::Property(i) if outer.of != self.group.of => {
                let said = std::mem::take(&mut self.said);
                self.properties[i] = Some(said.trim().to_string()).filter(|s| !s.is_empty());
            }
            For::Created | For::Modified if outer.of == For::Info && self.time[0] > 0 => {
                let [y, mo, d, h, mi] = self.time;
                let time = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:00Z");
                self.times[usize::from(self.group.of == For::Modified)] = Some(time);
            }
            _ => {}
        }
        if self.group.note {
            self.group = outer.clone();
            if let Some(p) = self.open.last_mut() {
                let end = p.trim_end().len();
                p.truncate(end);
            }
            self.put("]");
        }
        if self.group.own && self.open.len() > 1 {
            self.later.extend(self.open.pop());
        }
        self.group = outer;
    }

    fn paragraph(&mut self) {
        self.end_row();
        while self.open.len() > 1 {
            self.later.extend(self.open.pop());
        }
        let text = self.open.last_mut().map(std::mem::take).unwrap_or_default();
        self.out.push(text.trim_end());
        self.out.push("\n");
        self.after();
    }

    fn end_row(&mut self) {
        if self.row.is_empty() {
            return;
        }
        for cell in std::mem::take(&mut self.row) {
            self.out.push("\t");
            self.out.push(cell.trim_end());
        }
        self.out.push("\n");
        self.after();
    }

    /// What lay over the paragraph.
    fn after(&mut self) {
        for t in std::mem::take(&mut self.later) {
            let t = t.trim();
            if !t.is_empty() {
                self.out.push(t);
                self.out.push("\n");
            }
        }
    }
}

fn code_page(n: i64) -> Option<&'static Encoding> {
    let label = match n {
        932 => "shift_jis".to_string(),
        936 => "gbk".into(),
        949 => "euc-kr".into(),
        950 => "big5".into(),
        10_000 => "macintosh".into(),
        65_001 => "utf-8".into(),
        874 | 1250..=1258 => format!("windows-{n}"),
        866 => "ibm866".into(),
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

fn charset(n: i64) -> Option<&'static Encoding> {
    code_page(match n {
        77 => 10_000,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        0 => 1252,
        // (1: the one of the file)
        _ => return None,
    })
}
