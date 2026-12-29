//! Presentations: the slides in their order, each with its notes and comments.

use crate::ooxml;
use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Node};
use crate::{inner, Cx, Document, Limits, Result};
use std::collections::HashMap;

pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let limits = cx.limits;
    let pack = Pack::open(file, cx)?;
    let mut doc = Document::default();
    ooxml::properties(&pack, limits, &mut doc)?;
    let main = ooxml::main_part(&pack, "ppt/presentation.xml", limits)?;
    let all = ooxml::relations(&pack, &main, limits)?;
    let mut ids = Vec::new();
    walk(&pack.must(&main)?, limits, |n| {
        if let Node::Open("sldId", a) = n {
            ids.extend(a.relation("id").map(str::to_string));
        }
        Ok(true)
    })?;
    let mut seen = std::collections::HashSet::new();
    let authors = match all
        .iter()
        .find(|r| r.kind == "commentAuthors")
        .and_then(|r| r.part.as_deref())
    {
        Some(p) => pack
            .part(p)?
            .map_or(Ok(Default::default()), |xml| authors(&xml, limits))?,
        None => Default::default(),
    };
    let mut files = Vec::new();
    for id in ids {
        let slide = all.iter().find(|r| r.id == id).and_then(|r| r.part.as_deref());
        // (a slide is shown once, however often the list names it)
        let Some(slide) = slide.filter(|s| seen.insert(s.to_string())) else {
            continue;
        };
        let Some(xml) = pack.part(slide)? else { continue };
        ooxml::drawing(&xml, limits, out)?;
        let own = ooxml::relations(&pack, slide, limits)?;
        ooxml::drawings(&pack, &own, limits, out)?;
        for r in &own {
            if let ("notesSlide" | "comments", Some(part)) = (r.kind.as_str(), &r.part) {
                if let Some(xml) = pack.part(part)? {
                    match r.kind.as_str() {
                        "comments" => comments(&xml, &authors, limits, out)?,
                        _ => ooxml::drawing(&xml, limits, out)?,
                    }
                }
            }
        }
        // (what the slide shows of its layout and master: their own words, not the places for those of the slide)
        for layout in own
            .iter()
            .filter(|r| r.kind == "slideLayout")
            .filter_map(|r| r.part.as_deref())
        {
            let above = ooxml::relations(&pack, layout, limits)?;
            let master = above
                .iter()
                .find(|r| r.kind == "slideMaster")
                .and_then(|r| r.part.as_deref());
            for part in [Some(layout), master].into_iter().flatten() {
                if seen.insert(part.to_string()) {
                    if let Some(xml) = pack.part(part)? {
                        fixed(&xml, limits, out)?;
                    }
                }
            }
        }
        for part in own
            .iter()
            .filter(|r| r.kind == "vmlDrawing")
            .filter_map(|r| r.part.as_deref())
        {
            inner::read(&pack, &ooxml::relations(&pack, part, limits)?, cx, &mut files, out)?;
        }
        inner::read(&pack, &own, cx, &mut files, out)?;
        out.push("\n");
    }
    Ok(doc)
}

/// The names of those who comment, by their ids.
fn authors(xml: &[u8], limits: &Limits) -> Result<HashMap<String, String>> {
    let mut all = HashMap::new();
    walk(xml, limits, |n| {
        if let Node::Open("cmAuthor", a) = n {
            let name = format!(
                "{} ({}) - ",
                a.get("name").unwrap_or(""),
                a.get("initials").unwrap_or("")
            );
            all.insert(a.get("id").unwrap_or("").to_string(), name);
        }
        Ok(true)
    })?;
    Ok(all)
}

/// The words of a layout that are no placeholders.
fn fixed(xml: &[u8], limits: &Limits, out: &mut Out) -> Result<()> {
    let (mut place, mut reads) = (false, false);
    walk(xml, limits, |n| {
        match n {
            Node::Open("sp", _) => place = false,
            Node::Open("ph", _) => place = true,
            Node::Open("t", _) => reads = !place,
            Node::Close("t") => reads = false,
            Node::Close("p") if !place => out.push("\n"),
            Node::Text(t) if reads => out.push(t),
            // (what follows are styles, without words)
            Node::Close("cSld") => return Ok(false),
            _ => {}
        }
        Ok(!out.is_full())
    })
}

fn comments(xml: &[u8], authors: &HashMap<String, String>, limits: &Limits, out: &mut Out) -> Result<()> {
    let mut reads = false;
    walk(xml, limits, |n| {
        match n {
            Node::Open("cm", a) => {
                if let Some(who) = a.get("authorId").and_then(|i| authors.get(i)) {
                    out.push(who);
                }
            }
            Node::Open("text" | "t", _) => reads = true,
            Node::Close("text" | "t") => {
                reads = false;
                out.push("\n");
            }
            Node::Text(t) if reads => out.push(t),
            _ => {}
        }
        Ok(!out.is_full())
    })
}
