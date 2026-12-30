//! OpenDocument, books and RTF made here: what is read out of them, and those that ask for too much.

use ryntar_extract::{extract, Document, Error, Limits, Result};
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;

fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, part) in parts {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(part.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn open(kind: &str, body: &str, more: &[(&str, &str)]) -> Result<Document> {
    let kind = format!("application/vnd.oasis.opendocument.{kind}");
    let body = format!("<o:document-content><o:body>{body}</o:body></o:document-content>");
    let mut parts = vec![("mimetype", kind.as_str()), ("content.xml", &body)];
    parts.extend_from_slice(more);
    extract(&pack(&parts), &Limits::default())
}

#[test]
fn an_open_text() {
    let styles = "<s><t:outline-style><t:outline-level-style t:level='1' s:num-format='I' s:num-suffix='.'/></t:outline-style>
        <t:list-style s:name='L'><t:list-level-style-number t:level='1' s:num-format='1' s:num-suffix=')'/>
        <t:list-level-style-number t:level='2' s:num-format='a' s:num-prefix='(' s:num-suffix=')' t:display-levels='2'/></t:list-style>
        <o:master-styles><s:master-page><s:footer><t:p>below <t:page-number>1</t:page-number></t:p></s:footer></s:master-page></o:master-styles></s>";
    let meta = "<m><dc:title>A title</dc:title><m:initial-creator>Ann</m:initial-creator><dc:creator>Bob</dc:creator><m:keyword>k1</m:keyword>
        <m:keyword>k2</m:keyword><m:creation-date>2026-01-02T03:04:05</m:creation-date><dc:date>2026-02-03T04:05:06</dc:date></m>";
    let formula = "<math><semantics><mi>E</mi><annotation>none</annotation></semantics></math>";
    let d = open(
        "text",
        "<t:tracked-changes><t:p>gone</t:p></t:tracked-changes><t:h t:outline-level='1'>Head</t:h>
         <t:p>  One\n  <t:span>two</t:span><t:s t:c='2'/>three<t:tab/>x<t:note><t:note-citation>1</t:note-citation><t:note-body><t:p>a note</t:p></t:note-body></t:note>.
         <o:annotation><dc:creator>Ann</dc:creator><dc:date>2026</dc:date><t:p>a comment</t:p></o:annotation>On <t:date>May</t:date>
         <d:frame><s:title>unseen</s:title><s:desc>unseen</s:desc><d:object x:href='./Object 1'/></d:frame></t:p>
         <t:list t:style-name='L'><t:list-item><t:p>a</t:p><t:p>b</t:p><t:list><t:list-item><t:p>c</t:p></t:list-item></t:list></t:list-item>
         <t:list-item><t:p>d</t:p></t:list-item></t:list>
         <a:table><a:table-row><a:table-cell><t:p>1</t:p></a:table-cell><a:table-cell a:number-columns-repeated='2'/><a:table-cell><t:p>2</t:p></a:table-cell>
         <a:table-cell a:number-columns-repeated='99999999999'/></a:table-row></a:table>",
        &[("styles.xml", styles), ("meta.xml", meta), ("Object 1/content.xml", formula)],
    );
    let d = d.unwrap();
    let text =
        "I. Head\nOne two  three\tx [a note]. On May\na comment\n1) a\nb\n(1.a) c\n2) d\n\t1\t\t\t2\n\nbelow\nE\n";
    assert_eq!(d.text, text);
    assert_eq!(
        (d.title.as_deref(), d.authors.first().map(String::as_str)),
        (Some("A title"), Some("Ann"))
    );
    assert_eq!(d.keywords.as_deref(), Some("k1, k2"));
    assert_eq!(d.created.as_deref(), Some("2026-01-02T03:04:05"));
    assert_eq!(d.modified.as_deref(), Some("2026-02-03T04:05:06"));
    assert_eq!(d.content_type, "application/vnd.oasis.opendocument.text");
}

#[test]
fn an_open_sheet_and_an_encrypted_text() {
    let row = "<a:table-row><a:table-cell><t:p>1</t:p></a:table-cell><a:table-cell><t:p>2</t:p><t:p>3</t:p></a:table-cell></a:table-row>";
    let empty =
        "<a:table-row a:number-rows-repeated='1048576'><a:table-cell a:number-columns-repeated='16384'/></a:table-row>";
    let d = open(
        "spreadsheet",
        &format!("<a:table a:name='Sheet'>{row}{empty}{row}</a:table>"),
        &[],
    );
    assert_eq!(d.unwrap().text, "Sheet\n\t1\t2\n3\n\t1\t2\n3\n\n");
    let manifest = [(
        "META-INF/manifest.xml",
        "<m><m:file-entry><m:encryption-data/></m:file-entry></m>",
    )];
    assert_eq!(open("text", "", &manifest), Err(Error::Encrypted));
}

#[test]
fn files_within_an_open_text_end() {
    // (an object that holds itself)
    let itself = "<x><o:body><t:p>in<d:object x:href='.'/><d:object x:href='../Object 1'/></t:p></o:body></x>";
    let within = [("Object 1/content.xml", itself), ("Note", "<html><p>a page</p></html>")];
    let d = open(
        "text",
        "<t:p>out<d:object x:href='./Object 1'/><d:object-ole x:href='./Note'/></t:p>",
        &within,
    );
    let d = d.unwrap();
    assert_eq!(
        d.text.split_whitespace().collect::<Vec<_>>(),
        ["out", "in", "a", "page"]
    );
}

#[test]
fn a_book() {
    let of = |more: &[(&str, &str)]| {
        let mut parts = vec![
            ("mimetype", "application/epub+zip"),
            ("META-INF/container.xml", "<c><rootfile full-path='in/book.opf'/></c>"),
            (
                "in/book.opf",
                "<p><metadata><dc:title>A book</dc:title><dc:creator>Ann</dc:creator><dc:creator>Bob</dc:creator><dc:language>en</dc:language></metadata>
                 <manifest><item id='a' href='a%20b.html' media-type='application/xhtml+xml'/><item id='b' href='../b.html' media-type='application/xhtml+xml'/>
                 <item id='c' href='c.css' media-type='text/css'/></manifest>
                 <spine><itemref idref='b'/><itemref idref='a'/><itemref idref='b'/><itemref idref='c'/><itemref idref='none'/></spine></p>",
            ),
            ("in/a b.html", "<html><p>second</p></html>"),
            ("b.html", "<html><p>first</p></html>"),
            ("in/c.css", "p {}"),
        ];
        parts.extend_from_slice(more);
        extract(&pack(&parts), &Limits::default())
    };
    let d = of(&[]).unwrap();
    assert_eq!(d.text.split_whitespace().collect::<Vec<_>>(), ["first", "second"]);
    let said = (d.title.as_deref(), d.authors.join("+"), d.language.as_deref());
    assert_eq!(said, (Some("A book"), "Ann+Bob".into(), Some("en")));
    let locked = |part: &str| format!("<e><CipherReference URI='{part}'/></e>");
    assert!(of(&[("META-INF/encryption.xml", &locked("in/font.otf"))]).is_ok());
    let page = of(&[("META-INF/encryption.xml", &locked("in/a%20b.html"))]);
    assert_eq!(page, Err(Error::Encrypted));
}

fn rtf(body: &str) -> Document {
    let file = format!(r"{{\rtf1\ansi\ansicpg1252{body}}}");
    extract(file.as_bytes(), &Limits::default()).unwrap()
}

#[test]
fn rich_text() {
    let fonts = r"{\fonttbl{\f0\fcharset0 Arial;}{\f1\fcharset204 Arial;}{\f2\fcharset128 Gothic;}}";
    // the encoding of each font, of two bytes in one; what stands for others after `\u`; halves of a character
    let d = rtf(&format!(
        r"{fonts}\f0 caf\'e9 \f1\'ff{{\f2\'82\'a0}} \u1103?\uc2\u8364\'80\'80. \uc0\u-10179\u-8704\par}}"
    ));
    assert_eq!(d.text, "café яあ я€. \u{1f600}\n");
    let d = rtf(
        r"One\tab two\line three\~x opt\-ional{\*\unknown gone}{\v hidden}{\deleted gone}{\pict 0a0b}\par{\field{\*\fldinst HYPERLINK x}{\fldrslt link}}\emdash\{\}",
    );
    assert_eq!(d.text, "One\ttwo\nthree x optional\nlink—{}\n");
    // `\*` within a group is of no effect
    assert_eq!(rtf(r"{\b\*\unknown kept}").text, "kept\n");
    let d = rtf(r"\intbl a\cell b\par c\cell\row\pard after\par");
    assert_eq!(d.text, "\ta\tb\nc\nafter\n");
    let d = rtf(r"{\header top\par}Text{\footnote a note\par} on{\*\annotation a comment}.\par next\par");
    assert_eq!(d.text, "Text [a note] on.\ntop\na comment\nnext\n");
}

#[test]
fn what_rich_text_says_of_itself() {
    let d = rtf(
        r"{\info{\upr{\title ???}{\*\ud{\title \u1044?\u1072?}}}{\author Ann}{\subject what}{\creatim\yr2026\mo1\dy2\hr3\min4}{\nofpages3}}text",
    );
    assert_eq!(d.text, "text\n");
    assert_eq!(
        (d.title.as_deref(), d.authors.first().map(String::as_str)),
        (Some("Да"), Some("Ann"))
    );
    assert_eq!(
        (d.more.get("subject").map(String::as_str), d.created.as_deref()),
        (Some("what"), Some("2026-01-02T03:04:00Z"))
    );
}

#[test]
fn rich_text_that_is_odd() {
    let of = |s: &[u8]| extract(s, &Limits::default());
    // cut off, closed too often, a number of bytes that are not there
    assert_eq!(of(br"{\rtf1 a{b").unwrap().text, "ab\n");
    assert_eq!(of(br"{\rtf1 a}}}b").unwrap().text, "a\n");
    assert_eq!(of(br"{\rtf1 a\bin99999999999 b}").unwrap().text, "a\n");
    assert_eq!(of(b"{\\rtf1 a\\").unwrap().text, "a\n");
    let deep = [&br"{\rtf1 "[..], &b"{".repeat(100_000)].concat();
    assert_eq!(of(&deep), Err(Error::Limit("nested groups")));
}
