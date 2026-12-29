//! What the streams of a PDF unpack to, found out before they are unpacked by a library that has no limit.

use crate::{Cx, Error, Limits, Result};
use hayro_interpret::hayro_syntax::object::{Array, Dict, Name, Object, ObjectIdentifier, Stream};
use hayro_interpret::hayro_syntax::{Filter, Pdf};
use std::collections::HashMap;

const OVER: Error = Error::Limit("unpacked bytes");

/// Before the file is opened: opening it unpacks streams of objects, of which nothing is known yet but their bytes.
pub fn before(file: &[u8], left: u64) -> Result<()> {
    let (mut at, mut left) = (0, left);
    while let Some(i) = memchr::memmem::find(&file[at..], b"stream") {
        let dict = names(&file[at..at + i]);
        at += i + 6;
        let has = |all: &[&[u8]]| {
            let ends = |i: usize| dict.get(i).is_none_or(|b| !b.is_ascii_alphanumeric());
            let of = |n: &&[u8]| {
                memchr::memmem::find_iter(&dict, *n)
                    .filter(|i| ends(i + n.len()))
                    .count()
            };
            all.iter().map(of).sum::<usize>()
        };
        if has(&[b"/ObjStm", b"/XRef"]) == 0 {
            continue;
        }
        let body = &file[at..];
        let body = body.strip_prefix(b"\r").unwrap_or(body);
        let body = body.strip_prefix(b"\n").unwrap_or(body);
        // (every program that writes them packs them once; more than that makes little of a lot of zeros)
        let other = has(&[b"/LZWDecode", b"/LZW", b"/RunLengthDecode", b"/RL"]);
        if other > 0 || has(&[b"/FlateDecode", b"/Fl"]) > 1 {
            return Err(Error::Broken(
                "a stream of objects is packed in a way that is not read".into(),
            ));
        }
        left -= inflated(body, left, None)?;
    }
    Ok(())
}

/// The bytes with the names in them written plainly: `/Obj#53tm` is `/ObjStm`.
fn names(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(i + k).and_then(|c| char::from(*c).to_digit(16));
        match (b[i], hex(1), hex(2)) {
            (b'#', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// The sizes of the streams of an open file.
pub struct Sizes {
    of: HashMap<ObjectIdentifier, u64>,
    /// What the pages may still unpack to: the same content can stand on many of them.
    pages: u64,
}

impl Sizes {
    pub fn new(pdf: &Pdf, cx: &Cx) -> Result<Sizes> {
        let mut of = HashMap::new();
        for o in pdf.objects() {
            let Some(s) = o.into_stream() else { continue };
            let kind = s.dict().get::<Name>("Subtype");
            let kind = kind.as_ref().map_or(&b""[..], |k| k.as_ref());
            // (pictures are not unpacked; one that is taken for something else keeps to the limit by itself)
            let limit = match kind {
                b"Image" => cx.limits.unpacked,
                b"Form" => cx.left.get().min(form(cx.limits)),
                _ => cx.left.get(),
            };
            let size = unpacked(&s, limit)?;
            if kind != b"Image" {
                cx.left.set(cx.left.get().saturating_sub(size));
            }
            of.insert(s.obj_id(), size);
        }
        Ok(Sizes {
            of,
            pages: cx.limits.unpacked,
        })
    }

    /// Takes the content of a page from what is left.
    pub fn page(&mut self, page: &Dict) -> Result<()> {
        let size = |s: Stream| self.of.get(&s.obj_id()).copied().unwrap_or(u64::MAX).saturating_add(1);
        let all = match page.get::<Object>("Contents") {
            Some(Object::Stream(s)) => size(s),
            Some(Object::Array(a)) => sum(&a, size),
            _ => 0,
        };
        self.pages = self.pages.checked_sub(all).ok_or(OVER)?;
        Ok(())
    }
}

fn sum(all: &Array, size: impl Fn(Stream) -> u64) -> u64 {
    all.filter_iter::<Stream>().fold(0, |n, s| n.saturating_add(size(s)))
}

/// A form can draw itself, and is unpacked anew each time, up to 50 within each other.
fn form(limits: &Limits) -> u64 {
    limits.unpacked / 16
}

/// What a stream unpacks to at most.
fn unpacked(s: &Stream, limit: u64) -> Result<u64> {
    let raw = s.raw_data();
    let filters = s.filters();
    if let [Filter::FlateDecode] = filters[..] {
        return inflated(&raw, limit, None);
    }
    let mut data = raw.into_owned();
    for f in filters {
        data = match f {
            Filter::FlateDecode => {
                let mut to = Vec::new();
                inflated(&data, limit, Some(&mut to))?;
                to
            }
            Filter::LzwDecode => lzw(&data, limit)?,
            Filter::RunLengthDecode => runs(&data, limit)?,
            Filter::AsciiHexDecode => hex(&data),
            Filter::Ascii85Decode => ascii85(&data),
            Filter::Crypt => data,
            // (pictures)
            _ => break,
        };
    }
    match data.len() as u64 {
        n if n > limit => Err(OVER),
        n => Ok(n),
    }
}

/// How much comes out of a deflate stream, and what, if that is asked for. A broken one counts up to where it breaks.
fn inflated(data: &[u8], limit: u64, mut to: Option<&mut Vec<u8>>) -> Result<u64> {
    let zlib = data.len() > 1 && data[0] & 15 == 8 && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0;
    // (the head is left out, so that a wrong checksum is no error, as with the library)
    let data = if zlib { &data[2..] } else { data };
    let mut state = flate2::Decompress::new(false);
    let mut buf = vec![0; 64 << 10];
    loop {
        let (read, made) = (state.total_in(), state.total_out());
        let rest = &data[(read as usize).min(data.len())..];
        let status = state.decompress(rest, &mut buf, flate2::FlushDecompress::None);
        if state.total_out() > limit {
            return Err(OVER);
        }
        if let Some(to) = &mut to {
            to.extend_from_slice(&buf[..(state.total_out() - made) as usize]);
        }
        let stuck = state.total_in() == read && state.total_out() == made;
        if stuck || !matches!(status, Ok(flate2::Status::Ok)) {
            return Ok(state.total_out());
        }
    }
}

/// LZW as PDF has it: codes of 9 to 12 bits, the highest first. An entry of the table is a piece of what was written.
fn lzw(data: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut table: Vec<(usize, usize)> = Vec::new();
    let mut last: Option<(usize, usize)> = None;
    let (mut bits, mut have) = (0u32, 0u32);
    for b in data {
        bits = bits << 8 | u32::from(*b);
        have += 8;
        let wide = match table.len() + 259 {
            0..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
        if have < wide {
            continue;
        }
        have -= wide;
        let code = (bits >> have & ((1 << wide) - 1)) as usize;
        let at = out.len();
        match code {
            0..=255 => out.push(code as u8),
            256 => {
                table.clear();
                last = None;
                continue;
            }
            257 => break,
            _ => {
                // (the one being made is what came last and its first byte again)
                let made = table.get(code - 258).copied();
                let Some((from, n)) = made.or(last.map(|(f, n)| (f, n + 1))) else {
                    break;
                };
                for i in from..from + n {
                    out.push(out[i]);
                }
            }
        }
        if out.len() as u64 > limit {
            return Err(OVER);
        }
        if let Some((from, n)) = last.filter(|_| table.len() < 4096 - 258) {
            table.push((from, n + 1));
        }
        last = Some((at, out.len() - at));
    }
    Ok(out)
}

fn runs(data: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    while let [n, tail @ ..] = rest {
        let n = usize::from(*n);
        match n {
            0..=127 => {
                let (piece, after) = tail.split_at((n + 1).min(tail.len()));
                out.extend_from_slice(piece);
                rest = after;
            }
            128 => break,
            _ => {
                let [b, after @ ..] = tail else { break };
                out.resize(out.len() + 257 - n, *b);
                rest = after;
            }
        }
        if out.len() as u64 > limit {
            return Err(OVER);
        }
    }
    Ok(out)
}

fn hex(data: &[u8]) -> Vec<u8> {
    let digits = data.iter().take_while(|b| **b != b'>');
    let digits: Vec<u8> = digits
        .filter_map(|b| char::from(*b).to_digit(16))
        .map(|d| d as u8)
        .collect();
    let byte = |p: &[u8]| p[0] << 4 | p.get(1).copied().unwrap_or(0);
    digits.chunks(2).map(byte).collect()
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let (mut n, mut have) = (0u32, 0);
    for b in data {
        match b {
            b'~' => break,
            b'z' if have == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                n = n.wrapping_mul(85).wrapping_add(u32::from(b - b'!'));
                have += 1;
                if have == 5 {
                    out.extend_from_slice(&n.to_be_bytes());
                    (n, have) = (0, 0);
                }
            }
            _ => {}
        }
    }
    if have > 1 {
        for _ in have..5 {
            n = n.wrapping_mul(85).wrapping_add(84);
        }
        out.extend_from_slice(&n.to_be_bytes()[..have - 1]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_to_pack() {
        assert_eq!(hex(b"61 6 2 7>99"), b"abp");
        assert_eq!(ascii85(b"87cUR\nD]i,\"Ebo7z~>x"), b"Hello World\0\0\0\0"[..11].to_vec());
        assert_eq!(runs(&[1, b'a', b'b', 254, b'c', 128, 9], 9).unwrap(), b"abccc");
        assert_eq!(runs(&[129, 0, 129, 0], 255), Err(OVER));
        // (the example of the PDF reference)
        let packed = [0x80, 0x0b, 0x60, 0x50, 0x22, 0x0c, 0x0c, 0x85, 0x01];
        assert_eq!(lzw(&packed, 99).unwrap(), [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
        assert_eq!(lzw(&packed, 9), Err(OVER));
    }

    #[test]
    fn a_stream_of_objects_is_seen_by_any_name() {
        let zeros = {
            use std::io::Write;
            let mut w = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
            w.write_all(&vec![0; 1 << 20]).unwrap();
            w.finish().unwrap()
        };
        let file = |dict: &str| [dict.as_bytes(), b" stream\r\n", &zeros, b"\nendstream"].concat();
        for kind in ["ObjStm", "Obj#53tm", "XRef"] {
            let one = file(&format!("1 0 obj <</Type/{kind}/Filter/FlateDecode>>"));
            assert_eq!(before(&one, 1000), Err(OVER));
            assert_eq!(before(&one, 1 << 20), Ok(()));
            assert_eq!(before(&[&one[..], &one].concat(), 1 << 20), Err(OVER));
            let two = file(&format!("1 0 obj <</Filter[/Fl/FlateDecode]/Type/{kind}>>"));
            assert!(matches!(before(&two, 1 << 20), Err(Error::Broken(_))));
        }
    }
}
