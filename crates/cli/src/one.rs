//! One file, read in this process.

use crate::Options;
use ryntar_extract::{Document, Error};
use serde_json::{json, Map, Value};
use std::io::{Read, Write};

#[derive(Clone, Copy, PartialEq)]
pub enum Show {
    Text,
    Meta,
    Type,
    Json,
}

pub fn show(name: &str, o: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = Vec::new();
    match name {
        "-" => std::io::stdin().lock().read_to_end(&mut file)?,
        _ => std::fs::File::open(name)?.read_to_end(&mut file)?,
    };
    let name = match name {
        "-" => o.name.as_deref(),
        _ => Some(name),
    };
    let mut out = std::io::stdout().lock();
    if o.show == Show::Type {
        writeln!(out, "{}", ryntar_extract::detect(&file, name))?;
        return Ok(());
    }
    let read = ryntar_extract::extract_named(&file, name, &o.limits);
    drop(file);
    match (o.show, read) {
        (Show::Json, Ok(d)) => {
            serde_json::to_writer(&mut out, &document(d))?;
            writeln!(out)?;
        }
        (Show::Json, Err(e)) => {
            writeln!(out, "{}", json!({"error": kind(&e), "reason": e.to_string()}))?;
            return Err(e.into());
        }
        (_, Err(e)) => return Err(e.into()),
        (Show::Meta, Ok(d)) => {
            for (k, v) in said(&d) {
                if let Some(v) = v {
                    writeln!(out, "{k}: {v}")?;
                }
            }
        }
        (_, Ok(d)) => writeln!(out, "{}", d.text.trim_end())?,
    }
    Ok(())
}

fn said(d: &Document) -> Vec<(&'static str, Option<String>)> {
    let authors = (!d.authors.is_empty()).then(|| d.authors.join(", "));
    let first = [
        ("content_type", Some(d.content_type.clone())),
        ("title", d.title.clone()),
        ("author", authors),
        ("keywords", d.keywords.clone()),
        ("description", d.description.clone()),
        ("created", d.created.clone()),
        ("modified", d.modified.clone()),
        ("language", d.language.clone()),
        ("charset", d.charset.map(String::from)),
    ];
    let more = d.more.iter().map(|(k, v)| (*k, Some(v.clone())));
    first.into_iter().chain(more).collect()
}

fn document(d: Document) -> Value {
    let mut all = Map::new();
    for (k, v) in said(&d) {
        if let Some(v) = v {
            all.insert(k.into(), v.into());
        }
    }
    if d.authors.len() > 1 {
        all.insert("author".into(), json!(d.authors));
    }
    if d.truncated {
        all.insert("truncated".into(), true.into());
    }
    all.insert("text".into(), d.text.into());
    all.into()
}

/// The kinds of errors, for programs.
fn kind(e: &Error) -> &'static str {
    match e {
        Error::Unsupported(_) => "unsupported",
        Error::Encrypted => "encrypted",
        Error::Broken(_) => "broken",
        Error::Limit(_) => "limit",
        _ => "other",
    }
}
