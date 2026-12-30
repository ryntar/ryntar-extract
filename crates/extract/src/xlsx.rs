//! Workbooks: the sheets in their order, a line for each row, the values as the sheet shows them.

use crate::ooxml;
use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Node};
use crate::{inner, numfmt, Cx, Document, Limits, Result};
use std::collections::HashMap;
use std::rc::Rc;

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let limits = cx.limits;
    let pack = Pack::open(file, cx)?;
    let mut doc = Document::default();
    ooxml::properties(&pack, limits, &mut doc)?;
    let main = ooxml::main_part(&pack, "xl/workbook.xml", limits)?;
    let all = ooxml::relations(&pack, &main, limits)?;
    let mut sheets: Vec<(String, String)> = Vec::new();
    let mut from_1904 = false;
    walk(&pack.must(&main)?, limits, |n| {
        match n {
            Node::Open("sheet", a) => {
                let id = a.relation("id").unwrap_or("").to_string();
                sheets.push((a.get("name").unwrap_or("").to_string(), id));
            }
            Node::Open("workbookPr", a) => from_1904 = matches!(a.get("date1904"), Some("1" | "true")),
            _ => {}
        }
        Ok(true)
    })?;
    let part = |kind: &str| -> Result<Option<Vec<u8>>> {
        let named = all.iter().find(|r| r.kind == kind).and_then(|r| r.part.as_deref());
        Ok(named.map(|p| pack.part(p)).transpose()?.flatten())
    };
    let texts = part("sharedStrings")?.map_or(Ok(Vec::new()), |x| shared(&x, limits))?;
    let formats = part("styles")?.map_or(Ok(Vec::new()), |x| formats(&x, limits))?;

    let mut seen = std::collections::HashSet::new();
    let mut files = Vec::new();
    for (name, id) in sheets {
        out.push(&name);
        out.push("\n");
        let sheet = all.iter().find(|r| r.id == id).and_then(|r| r.part.as_deref());
        let Some(sheet) = sheet.filter(|s| seen.insert(s.to_string())) else {
            continue;
        };
        let Some(xml) = pack.part(sheet)? else { continue };
        let book = Book {
            texts: &texts,
            formats: &formats,
            from_1904,
        };
        book.sheet(&xml, limits, out)?;
        let own = ooxml::relations(&pack, sheet, limits)?;
        for r in own.iter().filter(|r| r.kind == "comments") {
            if let Some(xml) = r.part.as_deref().map(|p| pack.part(p)).transpose()?.flatten() {
                comments(&xml, limits, out)?;
            }
        }
        ooxml::drawings(&pack, &own, limits, out)?;
        for part in own
            .iter()
            .filter(|r| matches!(r.kind.as_str(), "drawing" | "vmlDrawing"))
            .filter_map(|r| r.part.as_deref())
        {
            inner::read(&pack, &ooxml::relations(&pack, part, limits)?, cx, &mut files, out)?;
        }
        inner::read(&pack, &own, cx, &mut files, out)?;
        out.push("\n");
    }
    Ok(doc)
}

/// The texts that cells refer to by their numbers.
fn shared(xml: &[u8], limits: &Limits) -> Result<Vec<String>> {
    let mut all = Vec::new();
    let (mut one, mut reads, mut spoken) = (String::new(), false, false);
    walk(xml, limits, |n| {
        match n {
            // (how a text is spoken, in Japanese, stands beside it)
            Node::Open("rPh", _) => spoken = true,
            Node::Close("rPh") => spoken = false,
            Node::Open("t", _) => reads = !spoken,
            Node::Close("t") => reads = false,
            Node::Text(t) if reads => one.push_str(t),
            Node::Close("si") => all.push(std::mem::take(&mut one)),
            _ => {}
        }
        Ok(true)
    })?;
    Ok(all)
}

/// The number format of each style of cells.
fn formats(xml: &[u8], limits: &Limits) -> Result<Vec<Rc<str>>> {
    let mut own: HashMap<u32, Rc<str>> = HashMap::new();
    let (mut cells, mut within) = (Vec::new(), false);
    walk(xml, limits, |n| {
        match n {
            Node::Open("numFmt", a) => {
                if let Some(id) = a.get("numFmtId").and_then(|i| i.parse().ok()) {
                    let code: String = a.get("formatCode").unwrap_or("").chars().take(1000).collect();
                    own.insert(id, code.into());
                }
            }
            Node::Open("cellXfs", _) => within = true,
            Node::Close("cellXfs") => within = false,
            Node::Open("xf", a) if within => {
                cells.push(a.get("numFmtId").and_then(|i| i.parse::<u32>().ok()).unwrap_or(0));
            }
            _ => {}
        }
        Ok(true)
    })?;
    // (many styles of one format share it)
    let mut code = |id: &u32| {
        let code = own.entry(*id).or_insert_with(|| numfmt::built_in(*id).into());
        code.clone()
    };
    Ok(cells.iter().map(&mut code).collect())
}

struct Book<'a> {
    texts: &'a [String],
    formats: &'a [Rc<str>],
    from_1904: bool,
}

impl Book<'_> {
    fn sheet(&self, xml: &[u8], limits: &Limits, out: &mut Out) -> Result<()> {
        let (mut kind, mut style) = (String::new(), 0usize);
        let (mut value, mut reads, mut spoken) = (String::new(), false, false);
        let mut margin = false;
        walk(xml, limits, |n| {
            match n {
                Node::Open("c", a) => {
                    kind = a.get("t").unwrap_or("n").to_string();
                    style = a.get("s").and_then(|s| s.parse().ok()).unwrap_or(0);
                    value.clear();
                    out.push("\t");
                }
                Node::Open("rPh", _) => spoken = true,
                Node::Close("rPh") => spoken = false,
                Node::Open("v" | "t", _) => reads = !spoken,
                Node::Close("v" | "t") => reads = false,
                Node::Text(t) if reads => value.push_str(t),
                Node::Close("c") => self.cell(&kind, style, &value, out),
                Node::Close("row") => out.push("\n"),
                Node::Open(
                    "oddHeader" | "oddFooter" | "evenHeader" | "evenFooter" | "firstHeader" | "firstFooter",
                    _,
                ) => {
                    margin = true;
                    value.clear();
                }
                Node::Text(t) if margin => value.push_str(t),
                Node::Close(
                    "oddHeader" | "oddFooter" | "evenHeader" | "evenFooter" | "firstHeader" | "firstFooter",
                ) => {
                    margin = false;
                    let text = margin_text(&value);
                    if !text.trim().is_empty() {
                        out.push(text.trim());
                        out.push("\n");
                    }
                }
                _ => {}
            }
            Ok(!out.is_full())
        })
    }

    fn cell(&self, kind: &str, style: usize, value: &str, out: &mut Out) {
        match kind {
            "s" => {
                let text = value.trim().parse::<usize>().ok().and_then(|i| self.texts.get(i));
                out.push(text.map_or("", String::as_str));
            }
            "b" => out.push(match value.trim() {
                "" => "",
                "0" | "false" => "FALSE",
                _ => "TRUE",
            }),
            "n" => match value.trim().parse::<f64>() {
                Ok(v) => {
                    let code = self.formats.get(style).map_or("General", |c| c);
                    out.push(&numfmt::show(v, code, self.from_1904));
                }
                Err(_) => out.push(value),
            },
            _ => out.push(value),
        }
    }
}

/// The line above or below a printed sheet, without its marks: `&L` left, `&"Arial"` the font, `&12` its size.
pub fn margin_text(s: &str) -> String {
    let mut out = String::new();
    let mut c = s.chars().peekable();
    while let Some(x) = c.next() {
        if x != '&' {
            out.push(x);
            continue;
        }
        match c.next() {
            Some('&') => out.push('&'),
            Some('L' | 'C' | 'R') => out.push('\t'),
            Some('"') => while c.next().is_some_and(|x| x != '"') {},
            Some('K') => {
                for _ in 0..6 {
                    c.next_if(|x| x.is_ascii_hexdigit());
                }
            }
            Some(d) if d.is_ascii_digit() => while c.next_if(char::is_ascii_digit).is_some() {},
            _ => {}
        }
    }
    out
}

fn comments(xml: &[u8], limits: &Limits, out: &mut Out) -> Result<()> {
    let (mut reads, mut name, mut authors) = (false, None::<String>, Vec::new());
    walk(xml, limits, |n| {
        match n {
            Node::Open("author", _) => name = Some(String::new()),
            Node::Close("author") => authors.extend(name.take()),
            Node::Text(t) if name.is_some() => name.get_or_insert_default().push_str(t),
            Node::Open("comment", a) => {
                if let Some(who) = a.get("authorId").and_then(|i| authors.get(i.parse::<usize>().ok()?)) {
                    out.push(who);
                    out.push(": ");
                }
            }
            Node::Open("t", _) => reads = true,
            Node::Close("t") => reads = false,
            Node::Text(t) if reads => out.push(t),
            Node::Close("comment") => out.push("\n"),
            _ => {}
        }
        Ok(!out.is_full())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn margins_without_their_marks() {
        assert_eq!(
            super::margin_text("&L&\"Arial,Bold\"&12Left && more&RPage &P"),
            "\tLeft & more\tPage "
        );
    }
}
