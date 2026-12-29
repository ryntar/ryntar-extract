//! Files within a file: a workbook in a document, a picture on a slide. Each gives its name and its text.

use crate::ooxml::Relation;
use crate::out::Out;
use crate::pack::Pack;
use crate::{Cx, Error, Result};

/// The files that a part refers to, each once.
pub fn read(pack: &Pack, all: &[Relation], cx: &Cx, seen: &mut Vec<String>, out: &mut Out) -> Result<()> {
    for r in all {
        let known = matches!(
            r.kind.as_str(),
            "image" | "package" | "oleObject" | "aFChunk" | "audio" | "video" | "media"
        );
        let Some(part) = r.part.as_ref().filter(|p| known && !seen.contains(p)) else {
            continue;
        };
        seen.push(part.clone());
        let name = part.rsplit('/').next().unwrap_or(part);
        out.push("\n");
        out.push(name);
        out.push("\n");
        if !matches!(r.kind.as_str(), "package" | "oleObject" | "aFChunk") {
            continue;
        }
        let Some(file) = pack.part(part)? else { continue };
        text(&file, name, cx, out)?;
    }
    Ok(())
}

/// The text of a file that lies within the one that is read.
pub fn text(file: &[u8], name: &str, cx: &Cx, out: &mut Out) -> Result<()> {
    if cx.inner == 0 {
        return Ok(());
    }
    let inner = cx.inner - 1;
    match crate::read(file, Some(name), &Cx { inner, ..*cx }, out) {
        Ok(_) => out.push("\n"),
        // (one that asks for too much ends the whole; one that is not read leaves its name)
        Err(e @ Error::Limit(_)) => return Err(e),
        Err(_) => {}
    }
    Ok(())
}
