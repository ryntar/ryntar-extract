//! PDFs made here: what is read out of them, and those that ask for too much.

use ryntar_extract::{extract, Error, Limits};
use std::io::Write;
use std::time::Duration;

/// Objects 1 (the catalog), 2 (the pages), 3 (a page), 4 (its content), 5 (a font) and more.
struct Pdf(Vec<Vec<u8>>);

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<<{dict}/Length {}>>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut w = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

impl Pdf {
    fn new(content: &str) -> Pdf {
        Pdf::with(stream("", content.as_bytes()))
    }

    fn with(content: Vec<u8>) -> Pdf {
        Pdf(vec![
            b"<</Type/Catalog/Pages 2 0 R/Outlines 6 0 R/Metadata 7 0 R/Names<</EmbeddedFiles 8 0 R>>>>".to_vec(),
            b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents 4 0 R/Annots 9 0 R/Resources<</Font<</F 5 0 R>>/XObject<</X 10 0 R>>>>>>".to_vec(),
            content,
            b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica/ToUnicode 11 0 R>>".to_vec(),
        ])
    }

    fn set(mut self, n: usize, object: impl Into<Vec<u8>>) -> Pdf {
        self.0.resize(self.0.len().max(n), b"null".to_vec());
        self.0[n - 1] = object.into();
        self
    }

    fn file(&self) -> Vec<u8> {
        let mut b = b"%PDF-1.7\n".to_vec();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", self.0.len() + 1);
        for (i, o) in self.0.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", b.len());
            b.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            b.extend_from_slice(o);
            b.extend_from_slice(b"\nendobj\n");
        }
        let at = b.len();
        let end = format!(
            "trailer <</Size {}/Root 1 0 R/Info 12 0 R>>\nstartxref\n{at}\n%%EOF",
            self.0.len() + 1
        );
        b.extend_from_slice(table.as_bytes());
        b.extend_from_slice(end.as_bytes());
        b
    }

    fn text(&self) -> String {
        extract(&self.file(), &Limits::default())
            .unwrap()
            .text
            .trim_end()
            .to_string()
    }
}

#[test]
fn words_lines_and_paragraphs() {
    let lines = Pdf::new("BT /F 10 Tf 50 700 Td (One) Tj 25 0 Td (two) Tj 0 -12 Td (three) Tj 0 -40 Td (four) Tj ET");
    assert_eq!(lines.text(), "One two\nthree\n\nfour");
    // a word in pieces, with the letters moved together or apart; spaces made by moving only
    let pieces = Pdf::new("BT /F 10 Tf 50 700 Td [(W) 60 (or) -20 (d) -300 (next)] TJ ET");
    assert_eq!(pieces.text(), "Word next");
    // turned by a quarter, and invisible, as over a scanned page
    let turned = Pdf::new("BT /F 10 Tf 3 Tr 0 1 -1 0 50 100 Tm (up the page) Tj ET");
    assert_eq!(turned.text(), "up the page");
    // drawn twice for a shadow, and filled and outlined at once
    let twice = Pdf::new("BT /F 10 Tf 50 700 Td (bold) Tj 0.3 0 Td (bold) Tj 0 -12 Td 2 Tr (cocoon) Tj ET");
    assert_eq!(twice.text(), "bold\ncocoon");
}

#[test]
fn letters_by_the_map_of_the_font() {
    let map = "begincmap 1 begincodespacerange <00><ff> endcodespacerange
        4 beginbfchar <61><05E9> <62><05DC> <63><FB01> <64><D83DDE00> endbfchar endcmap";
    let of = |content: &str| Pdf::new(content).set(11, stream("", map.as_bytes())).text();
    assert_eq!(
        of("BT /F 10 Tf 50 700 Td (cd) Tj ET"),
        "\u{fb01}\u{1f600}".replace('\u{fb01}', "fi")
    );
    // right to left: drawn from the left as it is seen, read from the right
    assert_eq!(of("BT /F 10 Tf 50 700 Td (ba) Tj ET"), "\u{5e9}\u{5dc}");
}

#[test]
fn what_lies_beside_the_pages() {
    let xmp = "<x><rdf:Description pdf:Keywords='k1, k2'><dc:title><rdf:Alt><rdf:li>A title</rdf:li><rdf:li>Ein Titel</rdf:li></rdf:Alt></dc:title>
        <dc:creator><rdf:Seq><rdf:li>Ann</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator></rdf:Description></x>";
    let of = |tree: &str, limits: &Limits| {
        let d = Pdf::new("BT /F 10 Tf 50 700 Td (page) Tj ET")
            .set(6, "<</First 13 0 R>>")
            .set(13, "<</Title(Chapter 1)/Next 14 0 R/First 15 0 R>>")
            .set(14, "<</Title<FEFF0413>/Next 13 0 R>>")
            .set(15, "<</Title(Part 1.1)>>")
            .set(7, stream("", xmp.as_bytes()))
            .set(8, tree)
            .set(18, "<</Kids[8 0 R]>>")
            .set(16, "<</Names[(x) <</F(note.html)/EF<</F 17 0 R>>>>]>>")
            .set(17, stream("/Filter/FlateDecode", &zlib(b"<html><p>within</p></html>")))
            .set(
                9,
                "[<</Subtype/Text/T(Ann)/Contents(a note)>> <</Subtype/Link/A<</URI(http://a.b)>>>> <</Subtype/Widget/V(filled)>>]",
            )
            .set(12, "<</Title(old)/Subject(what \\205)/CreationDate(D:20240229233000-01'30')/ModDate(D:20250101003000+01'00')>>");
        extract(&d.file(), limits)
    };
    // (a tree with one branch many times)
    let few = Limits {
        parts: 50,
        ..Limits::default()
    };
    assert_eq!(
        of(&format!("<</Kids[{}]>>", "16 0 R ".repeat(60)), &few),
        Err(Error::Limit("parts"))
    );
    let d = of("<</Kids[18 0 R 16 0 R]>>", &few).unwrap();
    let words: Vec<&str> = d.text.lines().filter(|l| !l.is_empty()).collect();
    let all = [
        "page",
        "Ann",
        "a note",
        "http://a.b",
        "Chapter 1",
        "Part 1.1",
        "Г",
        "note.html",
        "within",
    ];
    assert_eq!(words, all);
    assert_eq!(d.content_type, "application/pdf");
    assert_eq!(d.title.as_deref(), Some("A title"));
    assert_eq!(d.authors, ["Ann", "Bob"]);
    assert_eq!(d.keywords.as_deref(), Some("k1, k2"));
    assert_eq!(d.more["subject"], "what –");
    assert!(d.more["format"].starts_with("application/pdf; version=1."));
    assert_eq!(d.created.as_deref(), Some("2024-03-01T01:00:00Z"));
    assert_eq!(d.modified.as_deref(), Some("2024-12-31T23:30:00Z"));
}

#[test]
fn a_file_that_asks_for_too_much_is_refused() {
    let limits = Limits {
        unpacked: 1 << 20,
        text: 1000,
        time: Duration::from_millis(300),
        ..Limits::default()
    };
    let of = |p: Pdf| extract(&p.file(), &limits).map(|d| (d.text.len(), d.truncated));
    let over = Err(Error::Limit("unpacked bytes"));
    let zeros = zlib(&vec![b' '; 2 << 20]);
    assert_eq!(of(Pdf::with(stream("/Filter/FlateDecode", &zeros))), over);
    assert_eq!(
        of(Pdf::with(stream("/Filter[/FlateDecode/FlateDecode]", &zlib(&zeros)))),
        over
    );
    assert_eq!(of(Pdf::with(stream("/Filter/RL", &[129, 0].repeat(20_000)))), over);
    // one content of half the limit, three times on a page
    let half = stream("/Filter/FlateDecode", &zlib(&vec![b' '; 500 << 10]));
    let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Contents[4 0 R 4 0 R 4 0 R]>>";
    assert_eq!(of(Pdf::with(half).set(3, page)), over);
    // forms that draw each other ten times, 30 deep
    let mut forms = Pdf::new("/X Do");
    for n in 0..30 {
        let next = if n == 0 { 14 } else { 14 + n };
        let form = format!("/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</X {next} 0 R>>>>");
        forms = forms.set(if n == 0 { 10 } else { 13 + n }, stream(&form, &b"/X Do ".repeat(10)));
    }
    assert_eq!(of(forms), Err(Error::Limit("time")));
    // more text than is asked for is left out
    let long = format!("BT /F 9 Tf {} ET", "0 -10 Td (abcdefgh) Tj ".repeat(1000));
    assert_eq!(of(Pdf::new(&long)), Ok((1000, true)));
}

#[test]
fn a_broken_file_is_an_error() {
    let is_broken = |b: &[u8]| matches!(extract(b, &Limits::default()), Err(Error::Broken(_)));
    assert!(is_broken(b"%PDF-1.7\nnothing"));
    // without its table the objects are looked for
    let file = Pdf::new("BT /F 9 Tf (found) Tj ET").file();
    let cut = file.windows(4).rposition(|w| w == b"xref").unwrap() - 5;
    assert_eq!(
        extract(&file[..cut], &Limits::default()).map(|d| d.text.trim().to_string()),
        Ok("found".into())
    );
}

/// What Elasticsearch gives for the same forms, but for the class of Java it writes before the value of a group.
#[test]
fn the_fields_of_a_form() {
    let form = "<</Fields[14 0 R 15 0 R 16 0 R 17 0 R 20 0 R 22 0 R 23 0 R 24 0 R]>>";
    let drawn = "/Rect[20 50 120 70]/AP<</N 25 0 R>>";
    let file = Pdf::new("")
        .set(1, "<</Type/Catalog/Pages 2 0 R/AcroForm 13 0 R>>")
        .set(13, form)
        // (what has no name is the place of the field above)
        .set(14, "<</T(who)/FT/Tx/V(Ann)/Kids[18 0 R]>>")
        .set(15, "<</T(sure)/FT/Btn/V/Yes>>")
        .set(16, "<</T(days)/FT/Ch/V[(Mon)(Tue)]>>")
        // (one that holds itself)
        .set(17, "<</T(group)/Kids[17 0 R 19 0 R]>>")
        .set(18, format!("<</Subtype/Widget{drawn}>>").as_str())
        .set(19, "<</T(f1)/TU(Your name)/FT/Tx>>")
        // (what is not said is said above)
        .set(20, "<</T(up)/FT/Tx/V(v)/Kids[21 0 R]>>")
        .set(21, "<</T(own)>>")
        .set(22, "<</T(one of)/FT/Btn/Ff 32768/V/1/Opt[(zero)(first)]>>")
        .set(23, "<</T(signature)/FT/Sig>>")
        .set(24, "<</T(by)/FT/Sig/V<</Name(Bo)/M(D:20240101120000+02'00')>>>>");
    let d = extract(&file.file(), &Limits::default()).unwrap();
    let want = "\n\twho: Ann\n\tsure: Yes\n\tdays: [Mon, Tue]\n\tgroup: \n\tf1: \n\tup: v\n\town: v\n\tone of: first\n\
                \t2024-01-01T10:00:00Z\n\tBo\n";
    assert!(d.text.ends_with(want), "{:?}", d.text);

    // (fields that hold each other)
    let file = file.set(19, "<</T(f1)/Kids[17 0 R 17 0 R]>>");
    let limits = Limits {
        parts: 50,
        ..Default::default()
    };
    let d = extract(&file.file(), &limits).unwrap();
    assert!(d.text.lines().count() < 60, "{:?}", d.text);
}

fn with_xfa(xml: &str, form: &str) -> Result<String, Error> {
    let (a, b) = xml.split_at(xml.find("<template").unwrap_or(0));
    let file = Pdf::new("")
        .set(
            1,
            format!("<</Type/Catalog/Pages 2 0 R/AcroForm<<{form}/Fields[20 0 R]>>>>").as_str(),
        )
        .set(18, stream("", a.as_bytes()))
        .set(19, stream("/Filter/FlateDecode", &zlib(b.as_bytes())))
        .set(20, "<</T(old)/FT/Tx/V(value)>>");
    extract(&file.file(), &Limits::default()).map(|d| d.text)
}

/// Every answer was seen from Elasticsearch.
#[test]
fn a_form_that_lies_in_the_file_as_xml() {
    const FORM: &str = "/XFA[(a)18 0 R(b)19 0 R]";
    let whole = |template: &str, data: &str| {
        format!(
            "<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><text>before</text>\
             <template xmlns=\"http://www.xfa.org/schema/xfa-template/2.5/\">{template}</template>\
             <xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>{data}</xfa:data></xfa:datasets></xdp:xdp>"
        )
    };
    let tip = |t: &str| format!("<assist><toolTip>{t}</toolTip></assist>");
    let template = format!(
        "<draw><value><exData><body><p>Rich <b>words</b></p><p>more</p></body></exData></value></draw>\
         <field name=\"b\">{}</field><field name=\"a\"><caption><text>no</text></caption></field>\
         <draw><text>end</text></draw><field name=\"b\"/><field name=\"none\"/>",
        tip("Name &amp; all")
    );
    let xml = whole(
        &template,
        "<f><a>1</a><x>no field</x><b>2</b><b/><b>3<i/></b><b>4</b></f>",
    );
    let want = "before\nRich words\nmore\n\nend\n\tName & all: 2\n\tName & all: 4\n\ta: 1\n\tnone: \n";
    let got = with_xfa(&xml, FORM).unwrap();
    assert!(got.ends_with(want), "{got:?}");

    // (one that is broken leaves the fields of the older form)
    let old = "\told: value\n";
    for cut in (1..xml.len()).step_by(7) {
        let got = with_xfa(&xml[..cut], FORM).unwrap();
        assert!(got.ends_with(old), "{cut}: {got:?}");
    }
    let risky = format!("<!DOCTYPE x [<!ENTITY e \"zz\">]>{xml}");
    assert!(with_xfa(&risky, FORM).unwrap().ends_with(old));
    assert!(with_xfa(&xml, "/XFA 99 0 R").unwrap().ends_with(old));
    let deep = whole(&"<a>".repeat(100_000), "");
    assert_eq!(with_xfa(&deep, FORM), Err(Error::Limit("nested elements")));
}
