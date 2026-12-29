//! Packages: zip files whose parts are read within the limits.

use crate::{Cx, Error, Result};
use std::cell::{Cell, RefCell};
use std::io::{Cursor, Read};

pub struct Pack<'a> {
    zip: RefCell<zip::ZipArchive<Cursor<&'a [u8]>>>,
    left: &'a Cell<u64>,
}

impl<'a> Pack<'a> {
    pub fn open(file: &'a [u8], cx: &Cx<'a>) -> Result<Self> {
        let zip = zip::ZipArchive::new(Cursor::new(file)).map_err(broken)?;
        if zip.len() > cx.limits.parts {
            return Err(Error::Limit("parts"));
        }
        Ok(Pack {
            zip: RefCell::new(zip),
            left: cx.left,
        })
    }

    /// A part, or `None` if there is none of that name. Names are compared as Windows does if none is the same.
    pub fn part(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let name = name.trim_start_matches('/');
        let mut zip = self.zip.borrow_mut();
        let at = match zip.index_for_name(name) {
            Some(i) => i,
            None => {
                let mut names = zip.file_names().enumerate();
                match names.find_map(|(i, n)| n.is_ok_and(|n| n.eq_ignore_ascii_case(name)).then_some(i)) {
                    Some(i) => i,
                    None => return Ok(None),
                }
            }
        };
        let part = zip.by_index(at).map_err(broken)?;
        let left = self.left.get();
        let mut out = Vec::new();
        // (the size that the file states is not trusted: what comes out is counted)
        let read = part.take(left + 1).read_to_end(&mut out);
        if out.len() as u64 > left {
            return Err(Error::Limit("unpacked bytes"));
        }
        self.left.set(left - out.len() as u64);
        read.map_err(|e| Error::Broken(format!("[{name}]: {e}")))?;
        Ok(Some(out))
    }

    pub fn must(&self, name: &str) -> Result<Vec<u8>> {
        self.part(name)?
            .ok_or_else(|| Error::Broken(format!("[{name}] is missing")))
    }
}

fn broken(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::UnsupportedArchive(m) if m == zip::result::ZipError::PASSWORD_REQUIRED => {
            Error::Encrypted
        }
        e => Error::Broken(e.to_string()),
    }
}
