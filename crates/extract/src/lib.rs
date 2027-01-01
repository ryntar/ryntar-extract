//! Text and metadata out of files: docx, xlsx, pptx, HTML and plain text.
//!
//! ```
//! let doc = ryntar_extract::extract(b"<title>Hi</title><p>there", &Default::default()).unwrap();
//! assert_eq!(doc.title.as_deref(), Some("Hi"));
//! assert_eq!(doc.text.trim(), "there");
//! ```
//!
//! Files are not trusted. Whatever a file says, [`Limits`] hold what is unpacked, how deep things lie in each other and
//! how much text comes out; a file that goes past them, or is broken, gives an [`Error`].

mod crypt;
mod date;
mod detect;
mod doc;
mod docx;
mod epub;
mod html;
mod inner;
mod numbering;
mod numfmt;
mod odf;
mod ole;
mod ooxml;
mod out;
mod pack;
mod pdf;
mod pdfsize;
mod ppt;
mod pptx;
mod props;
mod rtf;
mod text;
mod xfa;
mod xls;
mod xlsx;
mod xml;

pub use detect::detect;

/// What is known of a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    /// The media type, such as `application/pdf`.
    pub content_type: String,
    pub text: String,
    /// The text goes on in the file: [`Limits::text`] ended it.
    pub truncated: bool,
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub keywords: Option<String>,
    pub description: Option<String>,
    /// As the file has it: ISO 8601 in the formats that are read here.
    pub created: Option<String>,
    pub modified: Option<String>,
    /// ISO 639-1 where there is such a code. Found from the text; `None` when the text is too short to tell.
    pub language: Option<String>,
    /// The encoding of a text or a page, such as `UTF-8`; bytes that are the same in many are `ISO-8859-1`.
    pub charset: Option<&'static str>,
    /// What only some formats know: `modifier`, `publisher`, `creator_tool`, `print_date`, `subject`, `comments`, `identifier`,
    /// `contributor`, `coverage`, `relation`, `rights`, `source`, `type`, `format`, `metadata_date`, `latitude`, `longitude`.
    pub more: std::collections::BTreeMap<&'static str, String>,
}

/// How much a file may ask for.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    /// Bytes unpacked from the file, all its parts together.
    pub unpacked: u64,
    /// How deep elements lie in each other.
    pub depth: usize,
    /// Bytes of text; what is past them is left out, and [`Document::truncated`] says so.
    pub text: usize,
    /// Parts of a package.
    pub parts: usize,
    /// How deep files lie in each other: 0 reads none of those within the file.
    pub inner: usize,
    /// How long the pages of a PDF may take.
    pub time: std::time::Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            unpacked: 256 << 20,
            depth: 512,
            text: 64 << 20,
            parts: 10_000,
            inner: 10,
            time: std::time::Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Files of this media type are not read.
    Unsupported(&'static str),
    /// The file needs a password.
    Encrypted,
    /// The file is not what it should be.
    Broken(String),
    /// The file goes past one of the [`Limits`].
    Limit(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(t) => write!(f, "files of type {t} are not supported"),
            Error::Encrypted => f.write_str("the file is encrypted"),
            Error::Broken(why) => write!(f, "the file is broken: {why}"),
            Error::Limit(what) => write!(f, "the file goes past the limit of {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Reads a file of any type that is known here.
pub fn extract(file: &[u8], limits: &Limits) -> Result<Document> {
    extract_named(file, None, limits)
}

/// As [`extract`]; the name of the file helps where its bytes leave the type open.
pub fn extract_named(file: &[u8], name: Option<&str>, limits: &Limits) -> Result<Document> {
    let left = std::cell::Cell::new(limits.unpacked);
    let mut out = out::Out::new(limits.text);
    let mut doc = read(
        file,
        name,
        &Cx {
            limits,
            left: &left,
            inner: limits.inner,
        },
        &mut out,
    )?;
    (doc.text, doc.truncated) = out.done();
    if doc.language.is_none() {
        doc.language = text::language(&doc.text);
    }
    Ok(doc)
}

/// The name in [`Document::more`] of a word of the Dublin Core.
fn more(name: &str) -> Option<&'static str> {
    const WORDS: [&str; 8] = [
        "identifier",
        "publisher",
        "contributor",
        "rights",
        "source",
        "relation",
        "coverage",
        "type",
    ];
    WORDS.into_iter().find(|w| *w == name)
}

/// What a file and all the files within it share.
struct Cx<'a> {
    limits: &'a Limits,
    /// Bytes that may still be unpacked.
    left: &'a std::cell::Cell<u64>,
    /// How many files deep it may still go.
    inner: usize,
}

/// Writes the text to `out`; gives all else but the language.
fn read(file: &[u8], name: Option<&str>, cx: &Cx, out: &mut out::Out) -> Result<Document> {
    let kind = detect(file, name);
    if kind == detect::ENCRYPTED_OOXML {
        let file = crypt::package(file, cx)?;
        // (nothing but a package is kept this way)
        return match file.starts_with(b"PK") {
            true => read(&file, name, cx, out),
            false => Err(Error::Encrypted),
        };
    }
    let mut doc = match kind {
        detect::DOCX | detect::DOCM => docx::read(file, cx, out)?,
        detect::XLSX | detect::XLSM => xlsx::read(file, cx, out)?,
        detect::PPTX | detect::PPTM => pptx::read(file, cx, out)?,
        detect::ODT | detect::ODP => odf::read(file, false, cx, out)?,
        detect::ODS => odf::read(file, true, cx, out)?,
        detect::RTF => rtf::read(file, cx, out)?,
        detect::DOC | detect::XLS | detect::PPT | detect::OFFICE => ole::read(file, cx, out)?,
        detect::EPUB => epub::read(file, cx, out)?,
        detect::PDF => pdf::read(file, cx, out)?,
        detect::HTML | detect::XHTML => html::read(file, cx, out)?,
        detect::XML => xml::read(file, cx, out)?,
        detect::JSON => text::read(file, cx, out)?,
        t if t.starts_with("text/") => text::read(file, cx, out)?,
        t => return Err(Error::Unsupported(t)),
    };
    for key in ["print_date", "metadata_date"] {
        if let Some(d) = doc.more.get_mut(key) {
            *d = date::plain(std::mem::take(d));
        }
    }
    doc.created = doc.created.map(date::plain);
    doc.modified = doc.modified.map(date::plain);
    doc.content_type = kind.to_string();
    Ok(doc)
}
