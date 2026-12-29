//! Files that OLE put into documents: the compound file around them, and the older form RTF has.

use crate::out::Out;
use crate::{detect, inner, Cx, Document, Error, Result};
use std::io::{Cursor, Read};

/// A compound file, if it does nothing but hold another file.
pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let broken = |e: std::io::Error| Error::Broken(e.to_string());
    let mut all = cfb::CompoundFile::open(Cursor::new(file)).map_err(broken)?;
    // (a document of the new Office; one that has no program of its own; what Acrobat and others put there)
    for name in ["/Package", "/\u{1}Ole10Native", "/CONTENTS"] {
        if !all.is_stream(name) {
            continue;
        }
        let mut held = Vec::new();
        // (no more than the file has)
        let stream = all.open_stream(name).map_err(broken)?;
        stream.take(file.len() as u64).read_to_end(&mut held).map_err(broken)?;
        match name {
            "/\u{1}Ole10Native" => package(held.get(4..).unwrap_or(&[]), cx, out)?,
            _ => inner::text(&held, "", cx, out)?,
        }
        return Ok(Document::default());
    }
    Err(Error::Unsupported(detect::OFFICE))
}

/// The data of an object of RTF: its class, and what the program of that class gave.
pub fn object(data: &[u8], cx: &Cx, out: &mut Out) -> Result<()> {
    let mut r = Bytes(data);
    let mut parts = || {
        r.number()?;
        // (1 is a link to a file elsewhere)
        let kind = r.number()?;
        let class = r.counted()?;
        r.counted()?;
        r.counted()?;
        (kind == 2).then_some((class, r.counted()?))
    };
    match parts() {
        Some((b"Package\0", held)) => package(held, cx, out),
        Some((_, held)) => inner::text(held, "", cx, out),
        None => Ok(()),
    }
}

/// A file with its name and the place it was taken from.
fn package(data: &[u8], cx: &Cx, out: &mut Out) -> Result<()> {
    let mut r = Bytes(data);
    let mut parts = || {
        r.take(2)?;
        let name = r.ended()?;
        r.ended()?;
        r.take(4)?;
        r.counted()?;
        let file = r.counted()?;
        // (then the same names in Unicode)
        r.wide();
        Some((
            r.wide().unwrap_or_else(|| crate::text::decode(name, None).into_owned()),
            file,
        ))
    };
    let Some((name, file)) = parts() else { return Ok(()) };
    out.push("\n");
    out.push(&name);
    out.push("\n");
    inner::text(file, &name, cx, out)
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn number(&mut self) -> Option<usize> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    fn counted(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.take(n)
    }

    /// Up to a zero.
    fn ended(&mut self) -> Option<&'a [u8]> {
        let n = self.0.iter().position(|b| *b == 0)?;
        let s = self.take(n);
        self.take(1)?;
        s
    }

    fn wide(&mut self) -> Option<String> {
        let n = self.number()?;
        let b = self.take(n.checked_mul(2)?)?;
        let units: Vec<u16> = b.as_chunks().0.iter().map(|p| u16::from_le_bytes(*p)).collect();
        Some(String::from_utf16_lossy(&units)).filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;

    #[test]
    fn a_file_with_its_name() {
        let counted = |b: &[u8]| [&(b.len() as u32).to_le_bytes()[..], b].concat();
        let held = [
            b"\x02\0a.txt\0C:\\a.txt\0\0\0\x03\0".to_vec(),
            counted(b"C:\\tmp\0"),
            counted(b"within"),
        ];
        let held = held.concat();
        let object_ = [
            &[1, 5, 0, 0, 2, 0, 0, 0][..],
            &counted(b"Package\0"),
            &counted(b""),
            &counted(b""),
            &counted(&held),
        ];
        let data = object_.concat();
        let read = |data: &[u8]| {
            let limits = Limits::default();
            let left = std::cell::Cell::new(9);
            let cx = Cx {
                limits: &limits,
                left: &left,
                inner: 2,
            };
            let mut out = Out::new(99);
            object(data, &cx, &mut out).map(|()| out.done().0)
        };
        assert_eq!(read(&data).unwrap(), "\na.txt\nwithin\n");
        for n in 0..data.len() {
            assert_eq!(read(&data[..n]).unwrap(), "");
        }
    }
}
