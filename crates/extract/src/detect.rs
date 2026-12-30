//! The media type of a file, from its bytes, and from its name where the bytes leave it open.

pub const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub const DOCM: &str = "application/vnd.ms-word.document.macroenabled.12";
pub const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
pub const XLSM: &str = "application/vnd.ms-excel.sheet.macroenabled.12";
pub const PPTX: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
pub const PPTM: &str = "application/vnd.ms-powerpoint.presentation.macroenabled.12";
pub const ENCRYPTED_OOXML: &str = "application/x-tika-ooxml-protected";
pub const ODT: &str = "application/vnd.oasis.opendocument.text";
pub const ODS: &str = "application/vnd.oasis.opendocument.spreadsheet";
pub const ODP: &str = "application/vnd.oasis.opendocument.presentation";
/// The compound files of old Office.
pub const OFFICE: &str = "application/x-tika-msoffice";
pub const RTF: &str = "application/rtf";
pub const EPUB: &str = "application/epub+zip";
pub const PDF: &str = "application/pdf";
pub const XML: &str = "application/xml";
pub const JSON: &str = "application/json";
pub const HTML: &str = "text/html";
pub const XHTML: &str = "application/xhtml+xml";

/// The media type of a file. `application/octet-stream` when it is not known.
pub fn detect(file: &[u8], name: Option<&str>) -> &'static str {
    let starts = |m: &[u8]| file.starts_with(m);
    let head = &file[..file.len().min(1024)];
    match () {
        _ if file.is_empty() => "application/octet-stream",
        _ if head.windows(5).any(|w| w == b"%PDF-") => PDF,
        _ if starts(b"{\\rtf") => RTF,
        _ if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") => package(file),
        _ if starts(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) => compound(file),
        _ if starts(b"\x89PNG\r\n\x1a\n") => "image/png",
        _ if starts(&[0xff, 0xd8, 0xff]) => "image/jpeg",
        _ if starts(b"GIF8") => "image/gif",
        _ if starts(&[0x1f, 0x8b]) => "application/gzip",
        _ => words(file, name),
    }
}

/// A zip file: what it is stands in its list of types, or in its part `mimetype`.
fn package(file: &[u8]) -> &'static str {
    let limits = crate::Limits {
        unpacked: 4 << 20,
        ..Default::default()
    };
    let left = std::cell::Cell::new(limits.unpacked);
    let cx = crate::Cx {
        limits: &limits,
        left: &left,
        inner: 0,
    };
    let Ok(pack) = crate::pack::Pack::open(file, &cx) else {
        return "application/zip";
    };
    if let Ok(Some(t)) = pack.part("mimetype") {
        return match String::from_utf8_lossy(&t).trim() {
            EPUB => EPUB,
            // (a template is read as what is made of it)
            t if t.starts_with(ODT) => ODT,
            t if t.starts_with(ODS) => ODS,
            t if t.starts_with(ODP) => ODP,
            _ => "application/zip",
        };
    }
    let Ok(Some(types)) = pack.part("[Content_Types].xml") else {
        return "application/zip";
    };
    let types = crate::text::decode_xml(&types).to_ascii_lowercase();
    let main = [
        ("wordprocessingml.document.main+xml", DOCX),
        ("wordprocessingml.template.main+xml", DOCX),
        ("ms-word.document.macroenabled.main+xml", DOCM),
        ("ms-word.template.macroenabledtemplate.main+xml", DOCM),
        ("spreadsheetml.sheet.main+xml", XLSX),
        ("spreadsheetml.template.main+xml", XLSX),
        ("ms-excel.sheet.macroenabled.main+xml", XLSM),
        ("ms-excel.template.macroenabled.main+xml", XLSM),
        ("presentationml.presentation.main+xml", PPTX),
        ("presentationml.slideshow.main+xml", PPTX),
        ("presentationml.template.main+xml", PPTX),
        ("ms-powerpoint.presentation.macroenabled.main+xml", PPTM),
        ("ms-powerpoint.slideshow.macroenabled.main+xml", PPTM),
    ];
    main.iter()
        .find(|(m, _)| types.contains(m))
        .map_or("application/zip", |(_, t)| t)
}

/// The compound files of old Office; an encrypted new one lies in such a file, too.
fn compound(file: &[u8]) -> &'static str {
    let wide: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
    match file.windows(wide.len()).step_by(1).any(|w| w == wide) {
        true => ENCRYPTED_OOXML,
        false => OFFICE,
    }
}

fn words(file: &[u8], name: Option<&str>) -> &'static str {
    let head = &file[..file.len().min(8192)];
    let marked = encoding_rs::Encoding::for_bom(head).is_some();
    if !marked && !crate::text::is_wide(head) {
        let odd = |b: &&u8| matches!(**b, 0..=8 | 14..=26 | 28..=31);
        if head.contains(&0) || head.iter().filter(odd).count() * 50 > head.len() {
            return "application/octet-stream";
        }
    }
    let text = crate::text::decode(head, None).to_ascii_lowercase();
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let ends = |e: &[&str]| {
        let name = name.unwrap_or("").to_ascii_lowercase();
        e.iter().any(|e| name.ends_with(e))
    };
    let root = |t: &str| {
        text.match_indices(t).any(|(i, _)| {
            let after = text[i + t.len()..].chars().next();
            after.is_none_or(|c| c == '>' || c.is_whitespace())
        })
    };
    let marks = ["<html", "<head", "<body", "<title", "<!doctype html"];
    match () {
        _ if text.starts_with("<?xml") && root("<html") => XHTML,
        _ if text.starts_with("<?xml") => XML,
        _ if text.starts_with('<') && root("<html") && text.contains("\"http://www.w3.org/1999/xhtml\"") => XHTML,
        _ if text.starts_with('<') && marks.iter().any(|m| root(m)) => HTML,
        _ if ends(&[".html", ".htm"]) => HTML,
        _ if ends(&[".xhtml"]) => XHTML,
        _ if marks[..3].iter().any(|m| root(m)) && text.contains("</") => HTML,
        _ if ends(&[".csv"]) => "text/csv",
        _ if ends(&[".tsv"]) => "text/tab-separated-values",
        _ if ends(&[".md"]) => "text/x-web-markdown",
        _ if ends(&[".json"]) => JSON,
        _ => "text/plain",
    }
}

#[cfg(test)]
mod tests {
    use super::detect;

    #[test]
    fn types_by_bytes_and_names() {
        for (file, name, want) in [
            (&b"%PDF-1.4"[..], None, "application/pdf"),
            (b"{\\rtf1 a}", None, "application/rtf"),
            (b"\n<!DOCTYPE html><p>a", None, "text/html"),
            (b"<?xml version='1.0'?><html xmlns='x'/>", None, "application/xhtml+xml"),
            (b"<p>a", None, "text/plain"),
            (b"<p>a", Some("A.HTM"), "text/html"),
            (b"just words", None, "text/plain"),
            (b"a\0\0\x01b", None, "application/octet-stream"),
            (b"PK\x03\x04 cut", None, "application/zip"),
            (b"", None, "application/octet-stream"),
        ] {
            assert_eq!(detect(file, name), want, "{:?}", String::from_utf8_lossy(file));
        }
    }
}
