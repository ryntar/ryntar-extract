//! Workbooks that Excel encrypts with the password it knows itself, made with Apache POI: two sheets with three rows each.

use ryntar_extract::{extract, Error, Limits};

const ALL: [(&str, &[u8]); 5] = [
    ("standard", include_bytes!("locked/standard.xlsx")),
    ("agile", include_bytes!("locked/agile512.xlsx")),
    ("CryptoAPI", include_bytes!("locked/cryptoAPI.xls")),
    ("RC4", include_bytes!("locked/binaryRC4.xls")),
    ("XOR", include_bytes!("locked/xor.xls")),
];

#[test]
fn a_workbook_that_is_only_protected_is_read() {
    let sheet =
        |n: usize| format!("Sheet {n}\n\tword {n} 0 привет\t0\n\tword {n} 1 привет\t1.5\n\tword {n} 2 привет\t3\n");
    for (name, file) in ALL {
        let d = extract(file, &Limits::default()).unwrap();
        let text: Vec<&str> = d.text.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(text.join("\n") + "\n", sheet(0) + &sheet(1), "{name}");
    }
}

#[test]
fn another_password_is_asked_for() {
    let file = include_bytes!("locked/other-password.xlsx");
    assert_eq!(extract(file, &Limits::default()), Err(Error::Encrypted));
}

/// The description of a file is not trusted: wherever it is changed there is an answer, and no long one.
#[test]
fn a_broken_one_gives_an_answer() {
    for (name, file) in ALL {
        // (each of the new ones hashes the password anew)
        let times = if matches!(name, "standard" | "agile") { 8 } else { 100 };
        for n in (0..file.len()).step_by(file.len() / times) {
            let mut other = file.to_vec();
            other[n..].iter_mut().take(3).for_each(|b| *b ^= 0x55);
            let _ = extract(&other, &Limits::default());
            let _ = extract(&file[..n], &Limits::default());
        }
    }
    // (a password that is to be hashed a billion times)
    let (_, agile) = ALL[1];
    let (from, to) = (b"spinCount=\"100000\"", b"spinCount=\"999999\"");
    let at = agile.windows(from.len()).position(|w| w == from).unwrap();
    let mut slow = agile.to_vec();
    slow[at..at + to.len()].copy_from_slice(to);
    let limits = Limits {
        unpacked: 8 << 20,
        ..Default::default()
    };
    assert_eq!(extract(&slow, &limits), Err(Error::Limit("unpacked bytes")));
}
