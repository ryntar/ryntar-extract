//! Compound files: those of old Office, and those that OLE put into documents, with the older form RTF has.

use crate::out::Out;
use crate::{detect, doc, inner, ppt, xls, Cx, Document, Error, Result};
use std::cell::{Cell, RefCell};
use std::io::{Cursor, Read};

/// A compound file: old Office, or what an object that lies in a document is kept in.
pub fn read(file: &[u8], cx: &Cx, out: &mut Out) -> Result<Document> {
    let all = Files::open(file, cx.left)?;
    all.at("/").read(cx, out)
}

/// The media type of a compound file.
pub fn kind(file: &[u8]) -> &'static str {
    let left = Cell::new(0);
    let Ok(all) = Files::open(file, &left) else {
        return detect::OFFICE;
    };
    let at = all.at("/");
    match () {
        _ if at.has("EncryptedPackage") => detect::ENCRYPTED_OOXML,
        _ => at.kind().unwrap_or(detect::OFFICE),
    }
}

/// The streams of a compound file.
pub struct Files<'a> {
    all: RefCell<cfb::CompoundFile<Cursor<&'a [u8]>>>,
    size: u64,
    left: &'a Cell<u64>,
}

/// One of its folders; the outermost is `/`.
pub struct Folder<'a> {
    files: &'a Files<'a>,
    path: String,
}

impl<'a> Files<'a> {
    pub fn open(file: &'a [u8], left: &'a Cell<u64>) -> Result<Self> {
        Ok(Files {
            all: RefCell::new(cfb::CompoundFile::open(Cursor::new(file)).map_err(broken)?),
            size: file.len() as u64,
            left,
        })
    }

    pub fn at(&'a self, path: &str) -> Folder<'a> {
        Folder {
            files: self,
            path: path.trim_end_matches('/').to_string(),
        }
    }
}

/// Bytes that are read again and again count as unpacked ones.
pub fn spend(left: &Cell<u64>, n: u64) -> Result<()> {
    left.set(left.get().checked_sub(n).ok_or(Error::Limit("unpacked bytes"))?);
    Ok(())
}

fn broken(e: std::io::Error) -> Error {
    Error::Broken(e.to_string())
}

impl<'a> Folder<'a> {
    pub fn has(&self, name: &str) -> bool {
        self.files.all.borrow().is_stream(format!("{}/{name}", self.path))
    }

    pub fn stream(&self, name: &str) -> Result<Option<Vec<u8>>> {
        if !self.has(name) {
            return Ok(None);
        }
        let mut all = self.files.all.borrow_mut();
        let stream = all.open_stream(format!("{}/{name}", self.path)).map_err(broken)?;
        // (no more than the file has, whatever it says)
        let size = stream.len().min(self.files.size);
        spend(self.files.left, size)?;
        let mut held = Vec::new();
        stream.take(size).read_to_end(&mut held).map_err(broken)?;
        Ok(Some(held))
    }

    /// The folders within, in the order of their names.
    pub fn folders(&self) -> Vec<Folder<'a>> {
        let all = self.files.all.borrow();
        let path = if self.path.is_empty() { "/" } else { &self.path };
        let Ok(list) = all.read_storage(path) else {
            return Vec::new();
        };
        let mut names: Vec<String> = list.filter(|e| e.is_storage()).map(|e| e.name().to_string()).collect();
        names.sort();
        names
            .into_iter()
            .map(|n| self.files.at(&format!("{}/{n}", self.path)))
            .collect()
    }

    pub fn folder(&self, name: &str) -> Folder<'a> {
        self.files.at(&format!("{}/{name}", self.path))
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }

    fn kind(&self) -> Option<&'static str> {
        match () {
            _ if self.has("WordDocument") => Some(detect::DOC),
            _ if self.has("Workbook") || self.has("Book") => Some(detect::XLS),
            _ if self.has("PowerPoint Document") => Some(detect::PPT),
            _ => None,
        }
    }

    fn read(&self, cx: &Cx, out: &mut Out) -> Result<Document> {
        let mut doc = Document::default();
        match self.kind() {
            Some(detect::DOC) => doc::read(self, cx, out)?,
            Some(detect::XLS) => xls::read(self, cx, out)?,
            Some(_) => ppt::read(self, cx, out)?,
            None => return self.held(cx, out).map(|()| doc),
        }
        crate::props::read(self, &mut doc)?;
        Ok(doc)
    }

    /// The file of an object that does nothing but hold it.
    fn held(&self, cx: &Cx, out: &mut Out) -> Result<()> {
        // (a document of the new Office; one that has no program of its own; what Acrobat and others put there)
        for name in ["Package", "\u{1}Ole10Native", "CONTENTS"] {
            let Some(held) = self.stream(name)? else { continue };
            return match name {
                "\u{1}Ole10Native" => package(held.get(4..).unwrap_or(&[]), cx, out),
                _ => inner::text(&held, "", cx, out),
            };
        }
        Err(Error::Unsupported(detect::OFFICE))
    }

    /// The text of an object that lies in this folder of a document.
    pub fn object(&self, cx: &Cx, out: &mut Out) -> Result<()> {
        if cx.inner == 0 || out.is_full() {
            return Ok(());
        }
        out.push("\n");
        let inner = cx.inner - 1;
        match self.read(&Cx { inner, ..*cx }, out) {
            Ok(_) => out.push("\n"),
            Err(e @ Error::Limit(_)) => return Err(e),
            Err(_) => {}
        }
        Ok(())
    }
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

pub fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

pub fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.as_chunks().0.iter().map(|p| u16::from_le_bytes(*p)).collect();
    String::from_utf16_lossy(&units)
}

/// The encoding of a code page of Windows.
pub fn codepage(n: u16) -> &'static encoding_rs::Encoding {
    use encoding_rs::*;
    match n {
        874 => WINDOWS_874,
        932 => SHIFT_JIS,
        936 => GBK,
        949 => EUC_KR,
        950 => BIG5,
        1200 => UTF_16LE,
        1250 => WINDOWS_1250,
        1251 => WINDOWS_1251,
        1253 => WINDOWS_1253,
        1254 => WINDOWS_1254,
        1255 => WINDOWS_1255,
        1256 => WINDOWS_1256,
        1257 => WINDOWS_1257,
        1258 => WINDOWS_1258,
        10000 => MACINTOSH,
        10007 => X_MAC_CYRILLIC,
        20866 => KOI8_R,
        65001 => UTF_8,
        _ => WINDOWS_1252,
    }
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
        Some(utf16(b)).filter(|s| !s.is_empty())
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
