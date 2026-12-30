//! The numbers and marks before the paragraphs of lists: Word keeps only how they are counted.

use crate::xml::{walk, Node};
use crate::{Limits, Result};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Level {
    pub start: u32,
    pub format: String,
    /// `%1.%2)`: the numbers of the levels, and what stands between them.
    pub text: String,
    /// The numbers of the levels above are shown as plain ones.
    pub legal: bool,
}

impl Default for Level {
    fn default() -> Self {
        Level {
            start: 1,
            format: "decimal".into(),
            text: String::new(),
            legal: false,
        }
    }
}

pub type Levels = HashMap<usize, Level>;

#[derive(Default)]
struct List {
    of: String,
    starts: HashMap<usize, u32>,
    levels: Levels,
}

#[derive(Default)]
pub struct Numbering {
    kinds: HashMap<String, Levels>,
    lists: HashMap<String, List>,
    /// List and level of the paragraphs of a style.
    styles: HashMap<String, (Option<String>, usize, Option<String>)>,
    counts: HashMap<String, [Option<u32>; 9]>,
    begun: std::collections::HashSet<(String, usize)>,
}

impl Numbering {
    pub fn read(numbering: Option<&[u8]>, styles: Option<&[u8]>, limits: &Limits) -> Result<Self> {
        let mut all = Numbering::default();
        if let Some(xml) = numbering {
            all.lists(xml, limits)?;
        }
        if let Some(xml) = styles {
            all.styles(xml, limits)?;
        }
        Ok(all)
    }

    /// A kind of lists.
    pub fn kind(&mut self, id: String, levels: Levels) {
        self.kinds.insert(id, levels);
    }

    /// A list of a kind, with the levels where it is counted otherwise.
    pub fn list(&mut self, id: String, of: String, starts: HashMap<usize, u32>, levels: Levels) {
        self.lists.insert(id, List { of, starts, levels });
    }

    /// The list and level of a style, and the style it stands on.
    pub fn style(&mut self, id: String, list: Option<String>, level: usize, base: Option<String>) {
        self.styles.insert(id, (list, level, base));
    }

    fn lists(&mut self, xml: &[u8], limits: &Limits) -> Result<()> {
        let (mut kind, mut list): (Option<String>, Option<String>) = (None, None);
        let (mut at, mut level) = (0usize, None::<Level>);
        walk(xml, limits, |n| {
            let own = |a: &crate::xml::Attrs, k: &str| a.get(k).unwrap_or("").to_string();
            match n {
                Node::Open("abstractNum", a) => kind = Some(own(a, "abstractNumId")),
                Node::Close("abstractNum") => kind = None,
                Node::Open("num", a) => {
                    let id = own(a, "numId");
                    self.lists.insert(id.clone(), List::default());
                    list = Some(id);
                }
                Node::Close("num") => list = None,
                Node::Open("abstractNumId", a) => {
                    if let Some(l) = list.as_ref().and_then(|l| self.lists.get_mut(l)) {
                        l.of = own(a, "val");
                    }
                }
                Node::Open("lvlOverride", a) => at = number(a.get("ilvl")).unwrap_or(0) as usize,
                Node::Open("startOverride", a) => {
                    if let Some(l) = list.as_ref().and_then(|l| self.lists.get_mut(l)) {
                        l.starts.insert(at, number(a.get("val")).unwrap_or(1));
                    }
                }
                Node::Open("lvl", a) => {
                    at = number(a.get("ilvl")).unwrap_or(0) as usize;
                    level = Some(Level::default());
                }
                Node::Close("lvl") => {
                    let to = match (&kind, &list) {
                        (Some(k), _) => Some(self.kinds.entry(k.clone()).or_default()),
                        (_, Some(l)) => self.lists.get_mut(l).map(|l| &mut l.levels),
                        _ => None,
                    };
                    if let (Some(to), Some(l)) = (to, level.take()) {
                        to.insert(at, l);
                    }
                }
                Node::Open(name @ ("start" | "numFmt" | "lvlText" | "isLgl"), a) => {
                    if let Some(l) = &mut level {
                        match name {
                            "start" => l.start = number(a.get("val")).unwrap_or(1),
                            "numFmt" => l.format = own(a, "val"),
                            "lvlText" => l.text = own(a, "val").chars().take(100).collect(),
                            _ => l.legal = !matches!(a.get("val"), Some("0" | "false")),
                        }
                    }
                }
                _ => {}
            }
            Ok(true)
        })
    }

    fn styles(&mut self, xml: &[u8], limits: &Limits) -> Result<()> {
        let mut style: Option<String> = None;
        walk(xml, limits, |n| {
            match n {
                Node::Open("style", a) => style = a.get("styleId").map(str::to_string),
                Node::Close("style") => style = None,
                Node::Open(name @ ("numId" | "ilvl" | "basedOn"), a) => {
                    if let Some(s) = &style {
                        let of = self.styles.entry(s.clone()).or_default();
                        match name {
                            "numId" => of.0 = a.get("val").map(str::to_string),
                            "ilvl" => of.1 = number(a.get("val")).unwrap_or(0) as usize,
                            _ => of.2 = a.get("val").map(str::to_string),
                        }
                    }
                }
                _ => {}
            }
            Ok(true)
        })
    }

    /// What stands before the next paragraph of this list or style.
    pub fn next(&mut self, list: Option<&str>, level: Option<usize>, style: Option<&str>) -> Option<String> {
        let (list, level) = match list {
            Some(l) => (l.to_string(), level.unwrap_or(0)),
            None => {
                let mut style = style?;
                // (styles may stand on each other in a circle)
                let found = (0..20).find_map(|_| {
                    let (list, level, base) = self.styles.get(style)?;
                    match list {
                        Some(l) => Some(Some((l.clone(), *level))),
                        None => {
                            style = base.as_deref()?;
                            None
                        }
                    }
                });
                found.flatten()?
            }
        };
        let l = self.lists.get(&list)?;
        let kind = self.kinds.get(&l.of)?;
        let levels = |i: usize| l.levels.get(&i).or_else(|| kind.get(&i));
        let this = levels(level).filter(|_| level < 9)?;
        let counts = self.counts.entry(l.of.clone()).or_insert([None; 9]);
        if let Some(start) = l.starts.get(&level) {
            if self.begun.insert((list.clone(), level)) {
                counts[level] = None;
            }
            counts[level].get_or_insert(start.saturating_sub(1));
        }
        let now = counts[level].map_or(this.start, |c| c.saturating_add(1));
        counts[level] = Some(now);
        for (i, c) in counts.iter_mut().enumerate() {
            match i {
                // (a level that was passed over counts as begun)
                _ if i < level => {
                    c.get_or_insert(levels(i).map_or(1, |l| l.start));
                }
                _ if i > level => *c = None,
                _ => {}
            }
        }
        if this.format == "bullet" {
            return Some("· ".into());
        }
        let mut out = String::new();
        let mut c = this.text.chars().peekable();
        while let Some(x) = c.next() {
            match c.peek().and_then(|d| d.to_digit(10)).filter(|d| x == '%' && *d > 0) {
                Some(d) => {
                    c.next();
                    let i = d as usize - 1;
                    let of = levels(i).map_or("decimal", |l| l.format.as_str());
                    let of = if this.legal && i != level { "decimal" } else { of };
                    out.push_str(&counted(counts[i].unwrap_or(1), of));
                }
                None => out.push(x),
            }
        }
        (!out.is_empty()).then(|| out + " ")
    }
}

fn number(v: Option<&str>) -> Option<u32> {
    v?.trim().parse().ok()
}

pub fn counted(n: u32, format: &str) -> String {
    let letters = |a: u8| {
        let i = n.checked_sub(1)?;
        let times = (i / 26 + 1) as usize;
        (times < 100).then(|| char::from(a + (i % 26) as u8).to_string().repeat(times))
    };
    let shown = match format {
        "lowerLetter" => letters(b'a'),
        "upperLetter" => letters(b'A'),
        "lowerRoman" => roman(n).map(|r| r.to_lowercase()),
        "upperRoman" => roman(n),
        "decimalZero" => Some(format!("{n:02}")),
        "ordinal" => Some(match (n % 10, n % 100) {
            (_, 11..=13) => format!("{n}th"),
            (1, _) => format!("{n}st"),
            (2, _) => format!("{n}nd"),
            (3, _) => format!("{n}rd"),
            _ => format!("{n}th"),
        }),
        "none" => Some(String::new()),
        _ => None,
    };
    shown.unwrap_or_else(|| n.to_string())
}

fn roman(mut n: u32) -> Option<String> {
    if !(1..4000).contains(&n) {
        return None;
    }
    let mut out = String::new();
    for (v, s) in [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ] {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_counted() {
        let xml = r#"<n><abstractNum abstractNumId="0"><lvl ilvl="0"><start val="1"/><numFmt val="decimal"/><lvlText val="%1)"/></lvl>
            <lvl ilvl="1"><start val="1"/><numFmt val="lowerRoman"/><lvlText val="%1.%2"/></lvl></abstractNum>
            <num numId="5"><abstractNumId val="0"/></num>
            <num numId="6"><abstractNumId val="0"/><lvlOverride ilvl="0"><startOverride val="4"/></lvlOverride></num></n>"#;
        let styles = r#"<s><style styleId="A"><basedOn val="B"/></style><style styleId="B"><numId val="5"/></style>
            <style styleId="C"><basedOn val="C"/></style></s>"#;
        let mut n = Numbering::read(Some(xml.as_bytes()), Some(styles.as_bytes()), &Limits::default()).unwrap();
        let mut at = |l: &str, i| n.next(Some(l), Some(i), None).unwrap_or_default();
        assert_eq!([at("5", 0), at("5", 1), at("5", 1)], ["1) ", "1.i ", "1.ii "]);
        assert_eq!(
            [at("5", 0), at("5", 1), at("6", 0), at("6", 0)],
            ["2) ", "2.i ", "4) ", "5) "]
        );
        assert_eq!(at("7", 0), "");
        assert_eq!(n.next(None, None, Some("A")).as_deref(), Some("6) "));
        assert_eq!(n.next(None, None, Some("C")), None);
    }

    #[test]
    fn large_numbers_stay_short() {
        for f in ["lowerLetter", "upperRoman", "decimalZero", "ordinal"] {
            assert!(counted(u32::MAX, f).len() < 20);
            counted(0, f);
        }
        assert_eq!(
            [counted(27, "lowerLetter"), counted(1994, "upperRoman")],
            ["aa", "MCMXCIV"]
        );
    }
}
