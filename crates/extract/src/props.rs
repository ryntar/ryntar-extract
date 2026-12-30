//! Title, author and dates of old Office: a stream of numbered values.

use crate::ole::{codepage, u16_at, u32_at, utf16, Folder};
use crate::{date, Document, Result};

pub fn read(at: &Folder, doc: &mut Document) -> Result<()> {
    if let Some(b) = at.stream("\u{5}SummaryInformation")? {
        summary(&b, doc);
    }
    Ok(())
}

fn summary(b: &[u8], doc: &mut Document) -> Option<()> {
    // (the head, then the kind of the first section and where it lies)
    let section = b.get(u32_at(b, 44)? as usize..)?;
    let count = u32_at(section, 4)?.min(100) as usize;
    let place = |id: u32| {
        let i = (0..count).find(|i| u32_at(section, 8 + i * 8) == Some(id))?;
        section.get(u32_at(section, 12 + i * 8)? as usize..)
    };
    let page = place(1).and_then(|v| u16_at(v, 4)).unwrap_or(1252);
    let text = |id: u32| {
        let v = place(id)?;
        let n = u32_at(v, 4)? as usize;
        let said = match u32_at(v, 0)? {
            0x1e if page == 1200 => utf16(v.get(8..)?.get(..n)?),
            0x1e => codepage(page)
                .decode_without_bom_handling(v.get(8..)?.get(..n)?)
                .0
                .into_owned(),
            0x1f => utf16(v.get(8..)?.get(..n.checked_mul(2)?)?),
            _ => return None,
        };
        let said = said.split('\0').next()?.trim();
        (!said.is_empty()).then(|| said.to_string())
    };
    let time = |id: u32| {
        let v = place(id).filter(|v| u32_at(v, 0) == Some(0x40))?;
        // (tenths of microseconds since 1601)
        let seconds = (u64::from(u32_at(v, 8)?) << 32 | u64::from(u32_at(v, 4)?)) / 10_000_000;
        let (day, second) = ((seconds / 86_400) as i64, (seconds % 86_400) as i64);
        (seconds > 0).then(|| date::utc(1601, 1, 1 + day, second, 0))
    };
    doc.title = text(2);
    let authors = text(4).unwrap_or_default();
    doc.authors = authors
        .split(';')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(String::from)
        .collect();
    doc.keywords = text(5);
    doc.created = time(12);
    doc.modified = time(13);
    let more = [
        ("subject", text(3)),
        ("comments", text(6)),
        ("modifier", text(8)),
        ("print_date", time(11)),
    ];
    doc.more.extend(more.into_iter().filter_map(|(k, v)| Some((k, v?))));
    Some(())
}
