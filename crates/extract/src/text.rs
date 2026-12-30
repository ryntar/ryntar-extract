//! Plain text, its encoding and its language.

use crate::{Cx, Document, Result};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use std::borrow::Cow;

pub fn read(file: &[u8], _: &Cx, out: &mut crate::out::Out) -> Result<Document> {
    let (text, charset) = decode_as(file, None);
    out.push(&text);
    Ok(Document {
        charset: Some(charset),
        ..Document::default()
    })
}

/// Bytes as text: by the mark at their beginning, else by what they say of themselves, else as they look.
pub fn decode<'a>(bytes: &'a [u8], named: Option<&'static Encoding>) -> Cow<'a, str> {
    decode_as(bytes, named).0
}

/// [`decode`], and the name of the encoding.
pub fn decode_as<'a>(bytes: &'a [u8], named: Option<&'static Encoding>) -> (Cow<'a, str>, &'static str) {
    // (what Latin-1 has is called so, as it is usual)
    let latin = || match bytes.iter().any(|b| matches!(b, b'\r' | 0x80..=0x9f)) {
        true => "windows-1252",
        false => "ISO-8859-1",
    };
    if let Some((e, skip)) = Encoding::for_bom(bytes) {
        return (e.decode_without_bom_handling(&bytes[skip..]).0, e.name());
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        // (ISO-2022-JP looks like ASCII and is told by its escapes, UTF-16 by its zeros)
        if !bytes.contains(&0x1b) && !bytes.contains(&0) {
            let name = match named {
                Some(e) if e != encoding_rs::WINDOWS_1252 && s.is_ascii() => e.name(),
                _ if s.is_ascii() => latin(),
                _ => "UTF-8",
            };
            return (Cow::Borrowed(s), name);
        }
    }
    let e = named.or_else(|| wide(bytes)).unwrap_or_else(|| {
        let mut d = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
        d.feed(&bytes[..bytes.len().min(1 << 20)], true);
        d.guess(None, chardetng::Utf8Detection::Allow)
    });
    let name = if e == encoding_rs::WINDOWS_1252 {
        latin()
    } else {
        e.name()
    };
    (e.decode_without_bom_handling(bytes).0, name)
}

/// UTF-16 without a mark: every other byte of its spaces, digits and Latin letters is zero.
fn wide(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(4096) & !1];
    let zeros = |at: usize| head.iter().skip(at).step_by(2).filter(|b| **b == 0).count();
    let (even, zero, half) = (zeros(0), zeros(1), head.len() / 2);
    // (bytes of any kind have zeros, too, but no text has marks that no text has)
    let odd = |of: fn([u8; 2]) -> u16| {
        head.as_chunks::<2>()
            .0
            .iter()
            .any(|u| matches!(of(*u), 1..=8 | 14..=26))
    };
    match () {
        _ if half < 2 => None,
        _ if even == 0 && zero * 10 > half && !odd(u16::from_le_bytes) => Some(UTF_16LE),
        _ if zero == 0 && even * 10 > half && !odd(u16::from_be_bytes) => Some(UTF_16BE),
        _ => None,
    }
}

pub fn is_wide(bytes: &[u8]) -> bool {
    wide(bytes).is_some()
}

/// XML says its encoding in its first line.
pub fn decode_xml(bytes: &[u8]) -> Cow<'_, str> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
    let named = head
        .split_once("?>")
        .and_then(|(h, _)| h.split_once("encoding="))
        .and_then(|(_, e)| e.get(1..)?.split(['"', '\'']).next().map(str::to_string));
    decode(
        bytes,
        Some(named.and_then(|n| Encoding::for_label(n.as_bytes())).unwrap_or(UTF_8)),
    )
}

pub fn language(text: &str) -> Option<String> {
    let end = (0..=text.len().min(20_000)).rev().find(|i| text.is_char_boundary(*i))?;
    let found = whatlang::detect(&text[..end])?;
    if !found.is_reliable() {
        return None;
    }
    use whatlang::Lang::*;
    let code = match found.lang() {
        Eng => "en",
        Rus => "ru",
        Cmn => "zh",
        Spa => "es",
        Por => "pt",
        Ita => "it",
        Fra => "fr",
        Deu => "de",
        Ukr => "uk",
        Kat => "ka",
        Ara => "ar",
        Hin => "hi",
        Jpn => "ja",
        Heb => "he",
        Yid => "yi",
        Pol => "pl",
        Amh => "am",
        Jav => "jv",
        Kor => "ko",
        Nob => "no",
        Dan => "da",
        Swe => "sv",
        Fin => "fi",
        Tur => "tr",
        Nld => "nl",
        Hun => "hu",
        Ces => "cs",
        Ell => "el",
        Bul => "bg",
        Bel => "be",
        Mar => "mr",
        Kan => "kn",
        Ron => "ro",
        Slv => "sl",
        Hrv => "hr",
        Srp => "sr",
        Mkd => "mk",
        Lit => "lt",
        Lav => "lv",
        Est => "et",
        Tam => "ta",
        Vie => "vi",
        Urd => "ur",
        Tha => "th",
        Guj => "gu",
        Uzb => "uz",
        Pan => "pa",
        Aze => "az",
        Ind => "id",
        Tel => "te",
        Pes => "fa",
        Mal => "ml",
        Ori => "or",
        Mya => "my",
        Nep => "ne",
        Sin => "si",
        Khm => "km",
        Tuk => "tk",
        Aka => "ak",
        Zul => "zu",
        Sna => "sn",
        Afr => "af",
        Lat => "la",
        Slk => "sk",
        Cat => "ca",
        Tgl => "tl",
        Hye => "hy",
        Cym => "cy",
        Ben => "bn",
        Epo => "eo",
        #[allow(unreachable_patterns)]
        other => other.code(),
    };
    Some(code.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_are_found_out() {
        let ru = "Привет, это обычный русский текст без всяких отметок о кодировке.";
        for e in [encoding_rs::WINDOWS_1251, encoding_rs::KOI8_R, UTF_8] {
            assert_eq!(decode(&e.encode(ru).0, None), ru, "{}", e.name());
        }
        let wide = |f: fn(u16) -> [u8; 2], s: &str| s.encode_utf16().flat_map(f).collect::<Vec<u8>>();
        assert_eq!(decode(&wide(u16::to_le_bytes, "plain words"), None), "plain words");
        assert_eq!(decode(&wide(u16::to_be_bytes, "\u{feff}да"), None), "да");
        assert!(!is_wide(&[0, 1, 2, 3]) && !is_wide(&[1, 0, 2, 0]));
        assert_eq!(decode(b"", None), "");
        let named = |b: &[u8]| decode_as(b, None).1;
        assert_eq!(
            [named(b"a"), named(b"a\r\n"), named("я".as_bytes())],
            ["ISO-8859-1", "windows-1252", "UTF-8"]
        );
    }

    #[test]
    fn languages_have_short_codes() {
        let l = |s: &str| language(s);
        assert_eq!(
            l("Это довольно длинное предложение на русском языке, чтобы его узнать.").as_deref(),
            Some("ru")
        );
        assert_eq!(
            l("This is quite a long sentence in the English language, to be recognised.").as_deref(),
            Some("en")
        );
        assert_eq!(l(""), None);
    }
}
