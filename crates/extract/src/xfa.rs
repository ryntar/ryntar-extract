//! Forms of LiveCycle within a PDF: a template with the fields and their words, and the data that was filled in.

use crate::out::Out;
use crate::xml::{walk, Node};
use crate::{Cx, Error, Result};
use std::collections::HashMap;

/// Words that stand in the form, and the fields with their values. `None` when this is not such a form.
pub fn read(xml: &[u8], cx: &Cx) -> Result<Option<Form>> {
    // (nobody writes one with a DTD but to do harm)
    if memchr::memmem::find(xml, b"<!DOCTYPE").is_some() {
        return Ok(None);
    }
    let mut form = Form::default();
    let mut at = Place::default();
    match walk(xml, cx.limits, |n| {
        at.node(n, &mut form);
        Ok(true)
    }) {
        Ok(()) if at.path.is_empty() => Ok(Some(form)),
        Err(e @ Error::Limit(_)) => Err(e),
        _ => Ok(None),
    }
}

#[derive(Default)]
pub struct Form {
    words: String,
    /// The names, in their order, and what people are shown in place of each.
    fields: Vec<(String, Option<String>)>,
    by_name: HashMap<String, usize>,
    values: HashMap<String, Vec<String>>,
}

impl Form {
    pub fn write(&self, out: &mut Out) {
        out.push(&self.words);
        for (name, shown) in &self.fields {
            let none = [String::new()];
            for value in self.values.get(name).map_or(&none[..], |v| v) {
                if out.is_full() {
                    return;
                }
                out.push("\t");
                out.push(shown.as_ref().unwrap_or(name));
                out.push(": ");
                out.push(value);
                out.push("\n");
            }
        }
    }

    fn field(&mut self, name: String, shown: Option<String>) {
        match self.by_name.get(&name) {
            Some(i) => self.fields[*i].1 = shown.or(self.fields[*i].1.take()),
            None => {
                self.by_name.insert(name.clone(), self.fields.len());
                self.fields.push((name, shown));
            }
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Part {
    Data,
    Template,
    Other,
}

/// Where the reading is.
#[derive(Default)]
struct Place {
    /// What each open element is.
    path: Vec<Part>,
    /// The field that is open: its name, and what it shows.
    field: Option<(String, Option<String>)>,
    /// The element whose words are taken.
    words: Option<&'static str>,
    said: String,
}

const WORDS: [&str; 4] = ["text", "exData", "toolTip", "speak"];

impl Place {
    fn node(&mut self, n: Node, form: &mut Form) {
        let part = self.path.last().copied().unwrap_or(Part::Other);
        match n {
            Node::Open(name, a) => {
                self.path.push(match name {
                    _ if part != Part::Other => part,
                    "template" => Part::Template,
                    "data" => Part::Data,
                    _ => Part::Other,
                });
                if part == Part::Data {
                    self.said.clear();
                } else if name == "field" && part == Part::Template && self.field.is_none() {
                    self.field = Some((a.get("name").unwrap_or("").to_string(), None));
                } else if self.words.is_none() {
                    self.words = WORDS.into_iter().find(|w| *w == name);
                    self.said.clear();
                }
            }
            Node::Text(t) if part == Part::Data || self.words.is_some() => self.said.push_str(t),
            Node::Text(_) => {}
            Node::Close(name) => {
                self.path.pop();
                if part == Part::Data {
                    // (a name may lie within another: each has what stands right before its end)
                    let said = std::mem::take(&mut self.said);
                    if !said.is_empty() {
                        form.values.entry(name.to_string()).or_default().push(said);
                    }
                } else if name == "field" && part == Part::Template {
                    if let Some((name, shown)) = self.field.take() {
                        form.field(name, shown);
                    }
                } else if self.words == Some(name) {
                    self.words = None;
                    let said = std::mem::take(&mut self.said);
                    match &mut self.field {
                        // (of a field only what it shows when it is pointed at)
                        Some((_, shown)) if name == "toolTip" && !said.is_empty() => *shown = Some(said),
                        Some(_) => {}
                        None => {
                            form.words.push_str(&said);
                            form.words.push('\n');
                        }
                    }
                } else if name == "p" && self.words.is_some() {
                    self.said.push('\n');
                }
            }
        }
    }
}
