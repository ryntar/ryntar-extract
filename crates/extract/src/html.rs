//! HTML as browsers read it: whatever is wrong with it, something comes out. Only the words of the page are kept, not its
//! tree, so that nothing in it can lie too deep.

use crate::out::Out;
use crate::{Cx, Document, Result};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::TokenizerResult;
use std::cell::RefCell;

pub fn read(file: &[u8], _: &Cx, to: &mut Out) -> Result<Document> {
    let named = said_encoding(&file[..file.len().min(8192)]);
    let (text, charset) = crate::text::decode_as(file, named);
    let sink = Page(RefCell::new(State {
        out: Out::new(to.room()),
        doc: Document::default(),
        title: None,
        silent: None,
        pre: 0,
        blank: true,
    }));
    let page = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(&text));
    // (it stops where a browser would run a script or start again in another encoding)
    while !matches!(page.feed(&input), TokenizerResult::Done) {}
    page.end();
    let state = page.sink.0.into_inner();
    to.push(state.out.text());
    if state.out.is_full() {
        to.fill();
    }
    Ok(Document {
        charset: Some(charset),
        ..state.doc
    })
}

/// The encoding that a page names in its head.
fn said_encoding(head: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    head.match_indices("charset")
        .chain(head.match_indices("encoding"))
        .find_map(|(at, m)| {
            let rest = head[at + m.len()..].trim_start().strip_prefix('=')?;
            let rest = rest.trim_start().trim_start_matches(['"', '\'']);
            let name = rest
                .split(|c: char| !(c.is_ascii_alphanumeric() || "-_:.".contains(c)))
                .next()?;
            let e = encoding_rs::Encoding::for_label(name.as_bytes())?;
            // (who can read this name does not read UTF-16)
            Some(match e == encoding_rs::UTF_16LE || e == encoding_rs::UTF_16BE {
                true => encoding_rs::UTF_8,
                false => e,
            })
        })
}

struct Page(RefCell<State>);

struct State {
    out: Out,
    doc: Document,
    /// The title while it is read.
    title: Option<String>,
    /// The element whose content is not shown.
    silent: Option<&'static str>,
    pre: usize,
    /// The text ends with a blank, or has not begun.
    blank: bool,
}

const SILENT: [&str; 6] = ["script", "style", "noframes", "template", "iframe", "noembed"];

impl TokenSink for Page {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut s = self.0.borrow_mut();
        match token {
            Token::CharacterTokens(t) => s.words(&t),
            Token::TagToken(tag) => return s.tag(&tag),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

impl State {
    fn words(&mut self, t: &str) {
        if let Some(title) = &mut self.title {
            return title.push_str(t);
        }
        if self.silent.is_some() {
            return;
        }
        if self.pre > 0 {
            self.blank = t.ends_with(char::is_whitespace);
            return self.out.push(t);
        }
        for piece in t.split_inclusive(|c: char| c.is_ascii_whitespace()) {
            let word = piece.trim_end_matches(|c: char| c.is_ascii_whitespace());
            if !word.is_empty() {
                self.out.push(word);
                self.blank = false;
            }
            if word.len() < piece.len() && !self.blank {
                self.out.push(" ");
                self.blank = true;
            }
        }
    }

    fn line(&mut self) {
        self.out.push("\n");
        self.blank = true;
    }

    fn tag(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        let opens = tag.kind == TagKind::StartTag;
        if let Some(of) = self.silent {
            if !opens && of == name {
                self.silent = None;
            }
            return TokenSinkResult::Continue;
        }
        if let Some(of) = SILENT.iter().find(|s| **s == name) {
            if opens && !tag.self_closing {
                self.silent = Some(of);
                return match *of {
                    "template" => TokenSinkResult::Continue,
                    "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                    _ => TokenSinkResult::RawData(RawKind::Rawtext),
                };
            }
            return TokenSinkResult::Continue;
        }
        match name {
            "title" if opens => {
                self.title = Some(String::new());
                return TokenSinkResult::RawData(RawKind::Rcdata);
            }
            "title" => {
                let t = self.title.take().unwrap_or_default();
                let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
                // (a drawing within the page has a title of its own)
                if self.doc.title.is_none() && !t.is_empty() {
                    self.doc.title = Some(t);
                }
            }
            "textarea" if opens => return TokenSinkResult::RawData(RawKind::Rcdata),
            "meta" => self.meta(tag),
            "pre" => {
                self.pre = if opens {
                    self.pre + 1
                } else {
                    self.pre.saturating_sub(1)
                };
                self.line();
            }
            "br" | "hr" => self.line(),
            "td" | "th" if opens => {
                self.out.push("\t");
                self.blank = true;
            }
            "tr" | "option" if !opens => self.line(),
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "li" | "dl" | "dt" | "dd"
            | "table" | "blockquote" | "address" | "article" | "aside" | "section" | "header" | "footer" | "main"
            | "nav" | "figure" | "figcaption" | "form" | "fieldset" | "legend" | "caption" | "body" | "details"
            | "summary" => {
                // (one line between blocks, not one for each that ends)
                if !self.out.text().ends_with('\n') && !self.out.text().is_empty() {
                    self.line();
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn meta(&mut self, tag: &Tag) {
        let get = |k: &str| {
            tag.attrs
                .iter()
                .find(|a| &*a.name.local == k)
                .map(|a| a.value.trim().to_string())
        };
        let (Some(name), Some(content)) = (get("name"), get("content").filter(|c| !c.is_empty())) else {
            return;
        };
        let field = match name.to_ascii_lowercase().as_str() {
            "author" => return self.doc.authors.push(content),
            "geo.position" | "icbm" => {
                let mut at = content.split([',', ';']).map(str::trim);
                if let (Some(lat), Some(lon)) = (at.next(), at.next()) {
                    if lat.parse::<f64>().is_ok() && lon.parse::<f64>().is_ok() {
                        self.doc.more.insert("latitude", lat.to_string());
                        self.doc.more.insert("longitude", lon.to_string());
                    }
                }
                return;
            }
            "keywords" => &mut self.doc.keywords,
            "description" => &mut self.doc.description,
            _ => return,
        };
        field.get_or_insert(content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(s: &str) -> Document {
        crate::extract_named(s.as_bytes(), Some("a.html"), &Default::default()).unwrap()
    }

    #[test]
    fn words_of_a_page() {
        let d = page(
            "<html><head><title> A &amp;\n b</title><meta name=Author content=Ann><style>x{}</style></head>
             <body><script>if (a<b) '</p>'</script><h1>Head</h1><p>one  <b>t</b>wo<br>three<table><tr><td>1<td>2</tr></table>
             <pre>a\n  b</pre>&nbsp;&copy;<template><p>no</template></body></html>",
        );
        assert_eq!(d.title.as_deref(), Some("A & b"));
        assert_eq!(d.authors, ["Ann"]);
        assert_eq!(d.text, "Head\none two\nthree\n\t1\t2\n\na\n  b\n\u{a0}©\n");
    }

    #[test]
    fn deep_and_unfinished_pages() {
        let deep = "<div>".repeat(200_000) + "end";
        assert_eq!(page(&deep).text, "end");
        assert_eq!(page("a<!-- never").text, "a");
        assert_eq!(page("a<b class='").text, "a");
        assert_eq!(page("a<script>never").text, "a");
    }

    #[test]
    fn the_encoding_a_page_names() {
        let b = encoding_rs::WINDOWS_1251
            .encode("<meta http-equiv=x content='text/html; charset=windows-1251'><p>Да")
            .0;
        assert_eq!(
            crate::extract_named(&b, Some("a.html"), &Default::default())
                .unwrap()
                .text,
            "Да"
        );
    }
}
