//! Packages made here: what is read out of them, and those that ask for too much.

use ryntar_extract::{extract, Error, Limits};
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;

fn pack(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, part) in parts {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(part).unwrap();
    }
    z.finish().unwrap().into_inner()
}

const TYPES: &[u8] = b"<Types><Override ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml'/></Types>";

fn docx(body: &str, more: &[(&str, &[u8])]) -> Vec<u8> {
    let body = format!("<w:document xmlns:w='w'><w:body>{body}</w:body></w:document>");
    let mut parts = vec![("[Content_Types].xml", TYPES), ("word/document.xml", body.as_bytes())];
    parts.extend_from_slice(more);
    pack(&parts)
}

fn relations(kind: &str, part: &str) -> String {
    format!("<Relationships><Relationship Id='r1' Type='x/{kind}' Target='{part}'/></Relationships>")
}

#[test]
fn a_document() {
    let core = "<p><dc:title>A title</dc:title><dc:creator>Ann</dc:creator><dcterms:created>2026-01-02T03:04:05Z</dcterms:created></p>";
    let d = docx(
        "<w:p><w:r><w:t>One</w:t><w:tab/><w:t>two</w:t></w:r><w:del><w:r><w:t>gone</w:t></w:r></w:del></w:p>
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        &[("docProps/core.xml", core.as_bytes())],
    );
    let d = extract(&d, &Limits::default()).unwrap();
    assert_eq!(d.text, "One\ttwo\n\ta\n\n");
    assert_eq!(
        (d.title.as_deref(), d.authors.first().map(String::as_str)),
        (Some("A title"), Some("Ann"))
    );
    assert_eq!(d.created.as_deref(), Some("2026-01-02T03:04:05Z"));
}

#[test]
fn what_unpacks_to_too_much_is_refused() {
    let bomb = "<w:p/>".repeat(2_000_000);
    let limits = Limits {
        unpacked: 1 << 20,
        ..Default::default()
    };
    assert_eq!(extract(&docx(&bomb, &[]), &limits), Err(Error::Limit("unpacked bytes")));
    let deep = "<w:p>".repeat(100_000) + &"</w:p>".repeat(100_000);
    assert_eq!(
        extract(&docx(&deep, &[]), &Limits::default()),
        Err(Error::Limit("nested elements"))
    );
}

#[test]
fn text_ends_at_its_limit() {
    let words = "<w:p><w:r><w:t>word</w:t></w:r></w:p>".repeat(1000);
    let d = extract(
        &docx(&words, &[]),
        &Limits {
            text: 100,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!((d.text.len(), d.truncated), (100, true));
}

/// A document in a document in a document: each is opened once, all of them out of one budget.
#[test]
fn files_within_files_share_the_limits() {
    let mut file = docx("<w:p><w:r><w:t>level0</w:t></w:r></w:p>", &[]);
    let rels = relations("package", "embeddings/inner.docx");
    for i in 1..=20 {
        let body = format!("<w:p><w:r><w:t>level{i}</w:t></w:r></w:p>");
        file = docx(
            &body,
            &[
                ("word/_rels/document.xml.rels", rels.as_bytes()),
                ("word/embeddings/inner.docx", &file),
            ],
        );
    }
    let d = extract(&file, &Limits::default()).unwrap();
    assert!(
        d.text.contains("level20") && d.text.contains("level10") && !d.text.contains("level9"),
        "{}",
        d.text
    );
    let alone = extract(
        &file,
        &Limits {
            inner: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(alone.text, "level20\n\ninner.docx\n");
    let tight = Limits {
        unpacked: 20_000,
        ..Default::default()
    };
    assert_eq!(extract(&file, &tight), Err(Error::Limit("unpacked bytes")));
}

/// A part that refers to itself is read once.
#[test]
fn circles_end() {
    let rels = relations("package", "document.xml");
    let own = relations("header", "document.xml");
    for r in [rels, own] {
        let f = docx(
            "<w:p><w:headerReference r:id='r1'/><w:r><w:t>x</w:t></w:r></w:p>",
            &[("word/_rels/document.xml.rels", r.as_bytes())],
        );
        // (as a file within the document it is read once more, as the plain text it looks like)
        assert!(extract(&f, &Limits::default()).unwrap().text.len() < 300);
    }
}
