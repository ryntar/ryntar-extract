//! Files that Excel encrypts although nobody gave a password: when a workbook is protected against changes only, its
//! password is one that is known, and every program that reads the format uses it. Written from the published description
//! of the formats (MS-OFFCRYPTO, MS-XLS).

use crate::ole::{spend, u16_at, u32_at, Files};
use crate::xml::{walk, Node};
use crate::{Cx, Error, Limits, Result};
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use md5::Md5;
use sha1::{Digest, Sha1};
use sha2::{Sha256, Sha384, Sha512};
use std::cell::Cell;

const PASSWORD: &str = "VelvetSweatshop";

/// How often a password may be hashed. Excel does it 100,000 times.
const MOST_ROUNDS: u32 = 1_000_000;

/// The package within a compound file of the new Office.
pub fn package(file: &[u8], cx: &Cx) -> Result<Vec<u8>> {
    let left = cx.left;
    let all = Files::open(file, left)?;
    let at = all.at("/");
    let info = at.stream("EncryptionInfo")?.ok_or(Error::Encrypted)?;
    let held = at.stream("EncryptedPackage")?.ok_or(Error::Encrypted)?;
    let (size, held) = held.split_first_chunk::<8>().ok_or(Error::Encrypted)?;
    let size = u64::from_le_bytes(*size);
    let mut plain = match (u16_at(&info, 0), u16_at(&info, 2)) {
        (Some(4), Some(4)) => Agile::read(&info[8.min(info.len())..])
            .ok_or(Error::Encrypted)?
            .package(held, left)?,
        (Some(2..=4), Some(2)) => {
            spend(left, 50_000 * 32)?;
            standard(&info, held).ok_or(Error::Encrypted)?
        }
        _ => return Err(Error::Encrypted),
    };
    // (the last block is filled up)
    plain.truncate(usize::try_from(size).unwrap_or(usize::MAX));
    Ok(plain)
}

fn units() -> Vec<u8> {
    PASSWORD.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn hash<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
    let mut h = D::new();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().to_vec()
}

/// The password with its salt, hashed again and again.
fn rounds<D: Digest>(salt: &[u8], n: u32) -> Vec<u8> {
    let mut h = hash::<D>(&[salt, &units()]);
    for i in 0..n {
        h = hash::<D>(&[&i.to_le_bytes(), &h]);
    }
    h
}

enum Aes {
    K128(aes::Aes128),
    K192(aes::Aes192),
    K256(aes::Aes256),
}

impl Aes {
    fn new(key: &[u8]) -> Option<Aes> {
        Some(match key.len() {
            16 => Aes::K128(KeyInit::new_from_slice(key).ok()?),
            24 => Aes::K192(KeyInit::new_from_slice(key).ok()?),
            32 => Aes::K256(KeyInit::new_from_slice(key).ok()?),
            _ => return None,
        })
    }

    /// Whole blocks, each for itself. What is left over at the end is no block, and goes.
    fn blocks(&self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for b in data.as_chunks::<16>().0 {
            let mut b = (*b).into();
            match self {
                Aes::K128(k) => k.decrypt_block(&mut b),
                Aes::K192(k) => k.decrypt_block(&mut b),
                Aes::K256(k) => k.decrypt_block(&mut b),
            }
            out.extend_from_slice(&b);
        }
        out
    }

    /// Blocks each of which was mixed with the one before.
    fn chain(&self, first: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = self.blocks(data);
        let before = first.iter().chain(data);
        out.iter_mut().zip(before).for_each(|(b, x)| *b ^= x);
        out
    }
}

/// Of Office 2007.
fn standard(info: &[u8], held: &[u8]) -> Option<Vec<u8>> {
    let (key, [salt, check, want]) = verifier(info, 4)?;
    let bytes = (key / 8) as usize;
    let h = rounds::<Sha1>(salt, 50_000);
    let h = hash::<Sha1>(&[&h, &[0; 4]]);
    let wide = |x: u8| {
        let mut b = [x; 64];
        b.iter_mut().zip(&h).for_each(|(b, h)| *b ^= h);
        hash::<Sha1>(&[&b])
    };
    let key = [wide(0x36), wide(0x5c)].concat();
    let aes = Aes::new(key.get(..bytes)?)?;
    let same = hash::<Sha1>(&[&aes.blocks(check)]) == aes.blocks(want).get(..20)?;
    same.then(|| aes.blocks(held))
}

/// The parts of the older description, which begins at `at` with the flags: bits of the key, the salt, and what the
/// password is checked by with its hash.
fn verifier(info: &[u8], at: usize) -> Option<(u32, [&[u8]; 3])> {
    let head = info.get(at + 4..)?;
    let (size, head) = (u32_at(head, 0)? as usize, head.get(4..)?);
    let (head, rest) = (head.get(..size)?, head.get(size..)?);
    let n = u32_at(rest, 0)? as usize;
    let salt = rest.get(4..)?.get(..n)?;
    let rest = rest.get(4 + n..)?;
    Some((u32_at(head, 16)?, [salt, rest.get(..16)?, rest.get(20..)?]))
}

#[derive(Clone, Copy, Debug)]
enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    fn of(self, parts: &[&[u8]]) -> Vec<u8> {
        match self {
            Hash::Sha1 => hash::<Sha1>(parts),
            Hash::Sha256 => hash::<Sha256>(parts),
            Hash::Sha384 => hash::<Sha384>(parts),
            Hash::Sha512 => hash::<Sha512>(parts),
        }
    }

    fn rounds(self, salt: &[u8], n: u32) -> Vec<u8> {
        match self {
            Hash::Sha1 => rounds::<Sha1>(salt, n),
            Hash::Sha256 => rounds::<Sha256>(salt, n),
            Hash::Sha384 => rounds::<Sha384>(salt, n),
            Hash::Sha512 => rounds::<Sha512>(salt, n),
        }
    }
}

/// How one thing is encrypted.
#[derive(Debug)]
struct Cipher {
    salt: Vec<u8>,
    /// bytes of the key
    key: usize,
    hash: Hash,
}

/// Since Office 2010: the description is XML.
#[derive(Debug)]
struct Agile {
    data: Cipher,
    /// of the key of the data, by the password
    own: Cipher,
    rounds: u32,
    check: Vec<u8>,
    want: Vec<u8>,
    key: Vec<u8>,
}

/// Made as long as asked for.
fn fit(mut b: Vec<u8>, n: usize) -> Vec<u8> {
    b.resize(n, 0x36);
    b
}

impl Agile {
    fn read(xml: &[u8]) -> Option<Agile> {
        let (mut data, mut own) = (None, None);
        let limits = Limits::default();
        walk(xml, &limits, |n| {
            let Node::Open(name, a) = n else { return Ok(true) };
            let bytes = |k: &str| from_base64(a.get(k)?);
            let cipher = || {
                let usual = a.get("cipherAlgorithm") == Some("AES")
                    && a.get("cipherChaining") == Some("ChainingModeCBC")
                    && a.get("blockSize") == Some("16");
                let hash = match a.get("hashAlgorithm")? {
                    "SHA1" | "SHA-1" => Hash::Sha1,
                    "SHA256" | "SHA-256" => Hash::Sha256,
                    "SHA384" | "SHA-384" => Hash::Sha384,
                    "SHA512" | "SHA-512" => Hash::Sha512,
                    _ => return None,
                };
                let key = a.get("keyBits")?.parse::<usize>().ok().filter(|n| *n <= 256)? / 8;
                let salt = bytes("saltValue")?;
                usual.then_some(Cipher { salt, key, hash })
            };
            match name {
                "keyData" => data = cipher(),
                "encryptedKey" if own.is_none() => {
                    own = cipher().and_then(|c| {
                        let rounds = a.get("spinCount")?.parse().ok()?;
                        let [check, want, key] = [
                            "encryptedVerifierHashInput",
                            "encryptedVerifierHashValue",
                            "encryptedKeyValue",
                        ]
                        .map(bytes);
                        Some((c, rounds, check?, want?, key?))
                    })
                }
                _ => {}
            }
            Ok(true)
        })
        .ok()?;
        let (own, rounds, check, want, key) = own?;
        Some(Agile {
            data: data?,
            own,
            rounds,
            check,
            want,
            key,
        })
    }

    fn package(&self, held: &[u8], left: &Cell<u64>) -> Result<Vec<u8>> {
        if self.rounds > MOST_ROUNDS {
            return Err(Error::Limit("rounds of a password"));
        }
        // (time that a file asks for; a document may hold many such files)
        spend(left, u64::from(self.rounds) * 32)?;
        let key = self.key().ok_or(Error::Encrypted)?;
        let mut out = Vec::with_capacity(held.len());
        for (i, part) in held.chunks(4096).enumerate() {
            let first = self.data.hash.of(&[&self.data.salt, &(i as u32).to_le_bytes()]);
            out.extend(key.chain(&fit(first, 16), part));
        }
        Ok(out)
    }

    /// The key of the data, if the password is the right one.
    fn key(&self) -> Option<Aes> {
        let c = &self.own;
        let h = c.hash.rounds(&c.salt, self.rounds);
        let first = fit(c.salt.clone(), 16);
        let open = |what: [u8; 8], data: &[u8]| {
            let key = fit(c.hash.of(&[&h, &what]), c.key);
            Some(Aes::new(&key)?.chain(&first, data))
        };
        let check = open([0xfe, 0xa7, 0xd2, 0x76, 0x3b, 0x4b, 0x9e, 0x79], &self.check)?;
        let want = open([0xd7, 0xaa, 0x0f, 0x6d, 0x30, 0x61, 0x34, 0x4e], &self.want)?;
        let got = c.hash.of(&[check.get(..c.salt.len())?]);
        if want.get(..got.len())? != got {
            return None;
        }
        let key = open([0x14, 0x6e, 0x0b, 0xe7, 0xab, 0xac, 0xd0, 0xd6], &self.key)?;
        Aes::new(key.get(..self.data.key)?)
    }
}

fn from_base64(t: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(t.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for b in t.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=') {
        let n = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(n);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ workbooks of Excel 95 to 2003

const FILEPASS: u16 = 0x2f;

/// The stream of a cipher that gives one byte after the other.
struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    fn new(key: &[u8]) -> Rc4 {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for (i, k) in (0..256).zip(key.iter().cycle()) {
            j = j.wrapping_add(s[i]).wrapping_add(*k);
            s.swap(i, j as usize);
        }
        Rc4 { s, i: 0, j: 0 }
    }

    fn apply(&mut self, data: &mut [u8]) {
        for b in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let at = self.s[self.i as usize].wrapping_add(self.s[self.j as usize]);
            *b ^= self.s[at as usize];
        }
    }
}

enum Old {
    /// What the password makes of each place.
    Xor([u8; 16]),
    Md5(Vec<u8>),
    /// with the bytes of the key
    Sha1(Vec<u8>, usize),
}

impl Old {
    fn read(pass: &[u8]) -> Option<Old> {
        // (Excel 95 has nothing but the two numbers)
        let (kind, rest) = match pass.len() {
            4 => (0, pass),
            _ => (u16_at(pass, 0)?, pass.get(2..)?),
        };
        if kind == 0 {
            // (key and check of the one password there is, made once as the description has it)
            const BYTES: [u8; 16] = [
                0x3c, 0x5b, 0xd4, 0x17, 0xf0, 0x1f, 0x28, 0x13, 0xf0, 0x4b, 0xb4, 0x03, 0xc4, 0x73, 0xa4, 0x20,
            ];
            let own = (u16_at(rest, 0)?, u16_at(rest, 2)?) == (0xb359, 0x9a0a);
            return own.then_some(Old::Xor(BYTES));
        }
        let (old, check, want, size) = match (u16_at(rest, 0)?, u16_at(rest, 2)?) {
            (1, 1) => {
                let salt = rest.get(4..20)?;
                let h = hash::<Md5>(&[&units()]);
                let all = [&h[..5], salt].concat().repeat(16);
                let h = hash::<Md5>(&[&all]);
                (Old::Md5(h[..5].to_vec()), rest.get(20..36)?, rest.get(36..52)?, 16)
            }
            (2..=4, 2) => {
                let (bits, [salt, check, want]) = verifier(rest, 4)?;
                let h = hash::<Sha1>(&[salt, &units()]);
                let bits = if bits == 0 { 40 } else { bits };
                (Old::Sha1(h, (bits / 8) as usize), check, want.get(..20)?, 20)
            }
            _ => return None,
        };
        let mut both = [check, want].concat();
        old.key(0)?.apply(&mut both);
        let (check, want) = both.split_at(16);
        let got = match size {
            16 => hash::<Md5>(&[check]),
            _ => hash::<Sha1>(&[check]),
        };
        (got == want).then_some(old)
    }

    /// The cipher of a block of 1024 bytes of the stream.
    fn key(&self, block: u32) -> Option<Rc4> {
        let block = block.to_le_bytes();
        match self {
            Old::Xor(_) => None,
            Old::Md5(h) => Some(Rc4::new(&hash::<Md5>(&[h, &block]))),
            Old::Sha1(h, n) => {
                let mut key = hash::<Sha1>(&[h, &block]).get(..*n).filter(|k| !k.is_empty())?.to_vec();
                // (one of 40 bits is filled up)
                if *n == 5 {
                    key.resize(16, 0);
                }
                Some(Rc4::new(&key))
            }
        }
    }
}

/// Decrypts the stream of a workbook, if it is encrypted: the heads of its records are as they were.
pub fn workbook(book: &mut [u8], left: &Cell<u64>) -> Result<()> {
    // (the record comes soon after the first)
    let (mut at, mut old) = (0, None);
    while let (Some(kind), Some(n)) = (u16_at(book, at), u16_at(book, at + 2)) {
        let own = at + 4..(at + 4 + n as usize).min(book.len());
        match kind {
            FILEPASS => {
                old = Some(Old::read(&book[own]).ok_or(Error::Encrypted)?);
                break;
            }
            0x0a | 0x85 => break,
            _ => at = own.end,
        }
    }
    let Some(old) = old else { return Ok(()) };
    spend(left, book.len() as u64)?;
    // (read as a record nobody knows)
    book[at..at + 2].fill(0);
    let mut plain = book.to_vec();
    if let Old::Xor(_) = old {
    } else {
        for (i, part) in plain.chunks_mut(1024).enumerate() {
            old.key(i as u32).ok_or(Error::Encrypted)?.apply(part);
        }
    }
    let mut at = 0;
    while let (Some(kind), Some(n)) = (u16_at(book, at), u16_at(book, at + 2)) {
        let own = at + 4..(at + 4 + n as usize).min(book.len());
        let next = own.end;
        let skipped = match kind {
            // (of a sheet: where it begins)
            0x85 => 4,
            // (what has to be read before the password is known)
            0x809 | 0x0 | 0x194 | 0x195 | 0xe1 | 0x196 | 0x138 => own.len(),
            _ => 0,
        };
        for (i, p) in own.clone().enumerate().skip(skipped) {
            book[p] = match &old {
                Old::Xor(k) => book[p].rotate_right(5) ^ k[(at + 4 + n as usize + i) % 16],
                _ => plain[p],
            };
        }
        at = next;
    }
    Ok(())
}
