//! What docx, xlsx and pptx have in common: relations between parts, properties, text of drawings.

use crate::out::Out;
use crate::pack::Pack;
use crate::xml::{walk, Node};
use crate::{Document, Limits, Result};

pub struct Relation {
    pub id: String,
    /// The last word of the type, such as `footnotes`.
    pub kind: String,
    /// The name of the part in the package; `None` for a place outside.
    pub part: Option<String>,
}

/// The relations of a part; those of the package itself for `""`.
pub fn relations(pack: &Pack, of: &str, limits: &Limits) -> Result<Vec<Relation>> {
    let (dir, file) = of.rsplit_once('/').map_or(("", of), |(d, f)| (d, f));
    let slash = if dir.is_empty() { "" } else { "/" };
    let Some(xml) = pack.part(&format!("{dir}{slash}_rels/{file}.rels"))? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    walk(&xml, limits, |n| {
        if let Node::Open("Relationship", a) = n {
            let target = a.get("Target").unwrap_or("");
            let outside = a.get("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external"));
            out.push(Relation {
                id: a.get("Id").unwrap_or("").to_string(),
                kind: a.get("Type").unwrap_or("").rsplit('/').next().unwrap_or("").to_string(),
                part: (!outside).then(|| place(dir, target)),
            });
        }
        Ok(true)
    })?;
    Ok(out)
}

/// A place as seen from a directory of the package.
pub fn place(dir: &str, target: &str) -> String {
    let target = target.split('#').next().unwrap_or("");
    let mut at: Vec<&str> = match target.starts_with('/') {
        true => Vec::new(),
        false => dir.split('/').filter(|d| !d.is_empty()).collect(),
    };
    for step in target.split('/') {
        match step {
            "" | "." => {}
            ".." => {
                at.pop();
            }
            s => at.push(s),
        }
    }
    at.join("/")
}

/// The part that the package is about.
pub fn main_part(pack: &Pack, usual: &str, limits: &Limits) -> Result<String> {
    let all = relations(pack, "", limits)?;
    let main = all.into_iter().find(|r| r.kind == "officeDocument");
    Ok(main.and_then(|r| r.part).unwrap_or_else(|| usual.to_string()))
}

/// Title, author, dates, company.
pub fn properties(pack: &Pack, limits: &Limits, doc: &mut Document) -> Result<()> {
    let all = relations(pack, "", limits)?;
    let read = |kind: &str, usual: &str| {
        let part = all.iter().find(|r| r.kind == kind).and_then(|r| r.part.as_deref());
        pack.part(part.unwrap_or(usual))
    };
    let mut company = None;
    if let Some(xml) = read("extended-properties", "docProps/app.xml")? {
        let mut said = String::new();
        walk(&xml, limits, |n| {
            match n {
                Node::Open(..) => said.clear(),
                Node::Text(t) => said.push_str(t),
                Node::Close("Company") if !said.trim().is_empty() => company = Some(said.trim().to_string()),
                Node::Close(_) => {}
            }
            Ok(company.is_none())
        })?;
    }
    doc.more.extend(company.map(|c| ("publisher", c)));
    let Some(xml) = read("core-properties", "docProps/core.xml")? else {
        return Ok(());
    };
    let mut said = String::new();
    walk(&xml, limits, |n| {
        match n {
            Node::Open(..) => said.clear(),
            Node::Text(t) => said.push_str(t),
            Node::Close(name) => {
                let t = Some(said.trim().to_string()).filter(|t| !t.is_empty());
                let field = match name {
                    "title" => &mut doc.title,
                    "creator" => {
                        let all = t.as_deref().unwrap_or("").split(';').map(str::trim);
                        doc.authors = all.filter(|a| !a.is_empty()).map(String::from).collect();
                        return Ok(true);
                    }
                    "lastModifiedBy" | "lastPrinted" | "subject" => {
                        let key = match name {
                            "lastPrinted" => "print_date",
                            "subject" => "subject",
                            _ => "modifier",
                        };
                        doc.more.extend(t.map(|t| (key, t)));
                        return Ok(true);
                    }
                    "keywords" => &mut doc.keywords,
                    "description" => &mut doc.description,
                    "created" => &mut doc.created,
                    "modified" => &mut doc.modified,
                    _ => return Ok(true),
                };
                *field = t;
            }
        }
        Ok(true)
    })
}

/// The text of a drawing: slides, shapes on a sheet, diagrams and charts.
pub fn drawing(xml: &[u8], limits: &Limits, out: &mut Out) -> Result<()> {
    let (mut reads, mut hidden) = (false, 0usize);
    walk(xml, limits, |n| {
        match n {
            // (the same once more, for programs that do not know the new form)
            Node::Open("Fallback", _) => hidden += 1,
            Node::Close("Fallback") => hidden -= 1,
            _ if hidden > 0 => {}
            // (`v`: the values of a chart)
            Node::Open("t" | "v", _) => reads = true,
            Node::Close("t") => reads = false,
            Node::Close("v") => {
                reads = false;
                out.push("\n");
            }
            Node::Open("br", _) => out.push("\n"),
            Node::Open("tab", _) => {}
            Node::Close("p") => out.push("\n"),
            Node::Open("tc", _) => out.push("\t"),
            Node::Text(t) if reads => out.push(t),
            _ => {}
        }
        Ok(!out.is_full())
    })
}

/// The drawings, charts and diagrams that a part refers to.
pub fn drawings(pack: &Pack, all: &[Relation], limits: &Limits, out: &mut Out) -> Result<()> {
    for r in all {
        if let ("chart" | "diagramData" | "drawing", Some(part)) = (r.kind.as_str(), &r.part) {
            if let Some(xml) = pack.part(part)? {
                drawing(&xml, limits, out)?;
            }
            if r.kind == "drawing" {
                let inner = relations(pack, part, limits)?;
                let inner: Vec<Relation> = inner.into_iter().filter(|r| r.kind != "drawing").collect();
                drawings(pack, &inner, limits, out)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn places_stay_in_the_package() {
        assert_eq!(place("word", "footnotes.xml"), "word/footnotes.xml");
        assert_eq!(place("ppt/slides", "../notesSlides/n1.xml#a"), "ppt/notesSlides/n1.xml");
        assert_eq!(place("a/b", "/c/d.xml"), "c/d.xml");
        assert_eq!(place("", "../../x"), "x");
    }
}
