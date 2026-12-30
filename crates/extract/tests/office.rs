//! Files of old Office made here, no larger than what is read of them.

use ryntar_extract::{extract, Document, Error, Limits};
use std::io::{Cursor, Write};

fn compound(streams: &[(&str, &[u8])]) -> Vec<u8> {
    let mut all = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    for (name, data) in streams {
        if let Some((dir, _)) = name.trim_start_matches('/').rsplit_once('/') {
            all.create_storage_all(format!("/{dir}")).unwrap();
        }
        all.create_stream(name).unwrap().write_all(data).unwrap();
    }
    all.into_inner().into_inner()
}

fn read(file: &[u8]) -> Document {
    extract(file, &Limits::default()).unwrap()
}

/// A stream that is cut or has zeros anywhere gives an answer.
fn survives(name: &str, data: &[u8], more: &[(&str, &[u8])]) {
    for n in (0..data.len()).step_by(1 + data.len() / 300) {
        let mut zeros = data.to_vec();
        zeros[n..].iter_mut().take(8).for_each(|b| *b = 0);
        let ones: Vec<u8> = (0..data.len())
            .map(|i| if (n..n + 4).contains(&i) { 255 } else { data[i] })
            .collect();
        for data in [&data[..n], &zeros, &ones] {
            let streams = [&[(name, data)], more].concat();
            let _ = extract(&compound(&streams), &Limits::default());
        }
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

// ------------------------------------------------------------------ Word

/// The streams of a document: the body, its footnotes, and which words of the body are deleted.
fn word(body: &str, notes: &str, deleted: &str) -> [Vec<u8>; 2] {
    const TEXT: usize = 1024;
    let text = format!("{body}{notes}");
    let place = |cp: usize| (TEXT + cp * 2) as u32;
    let mut main = vec![0u8; TEXT];
    main.extend(wide(&text));
    main.resize(main.len().next_multiple_of(512), 0);
    let mut put = |at: usize, v: u32| main[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let count = |s: &str| s.encode_utf16().count();
    put(0, 0xa5ec);
    put(0x4c, count(body) as u32);
    put(0x50, count(notes) as u32);
    let mut table = Vec::new();
    let mut part = |i: usize, b: &[u8], put: &mut dyn FnMut(usize, u32)| {
        put(154 + i * 8, table.len() as u32);
        put(158 + i * 8, b.len() as u32);
        table.extend_from_slice(b);
    };
    let words = |all: &[u32]| all.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
    let end = count(&text) as u32;
    // (the text is one piece)
    let piece = cat(&[
        &[2, 16, 0, 0, 0],
        &words(&[0, end]),
        &[0, 0],
        &words(&[TEXT as u32]),
        &[0, 0],
    ]);
    part(33, &piece, &mut put);
    if let Some(at) = body.find('\u{2}') {
        let at = count(&body[..at]) as u32;
        part(2, &cat(&[&words(&[at, count(body) as u32]), &[1, 0]]), &mut put);
        part(3, &words(&[0, count(notes) as u32]), &mut put);
    }
    let pages = main.len() as u32 / 512;
    let from = body.find(deleted).map_or(0, |i| count(&body[..i]));
    let to = from + count(deleted);
    part(12, &words(&[place(0), place(end as usize), pages]), &mut |a, v| {
        main[a..a + 4].copy_from_slice(&v.to_le_bytes())
    });
    let mut page = words(&[place(0), place(from), place(to), place(end as usize)]);
    page.extend([0, 200, 0]);
    page.resize(512, 0);
    page[400..404].copy_from_slice(&[3, 0, 8, 1]);
    page[511] = 3;
    main.extend(page);
    [main, table]
}

#[test]
fn a_document() {
    let body = "One\ttwo gone 😀\u{2}\rsee \u{13}HYPERLINK x\u{14}here\u{15}, page \u{13}PAGE\u{15}\u{1f}\r";
    let [main, table] = word(body, "\u{2} a note\r", "gone ");
    let d = read(&compound(&[("/WordDocument", &main), ("/0Table", &table)]));
    assert_eq!(d.content_type, "application/msword");
    assert_eq!(d.text, "One\ttwo 😀 [a note]\nsee here, page \u{ad}\n");
    survives("/WordDocument", &main, &[("/0Table", &table)]);
    survives("/0Table", &table, &[("/WordDocument", &main)]);

    let mut locked = main.clone();
    locked[11] |= 1;
    let locked = compound(&[("/WordDocument", &locked), ("/0Table", &table)]);
    assert_eq!(extract(&locked, &Limits::default()), Err(Error::Encrypted));
}

#[test]
fn a_document_of_word_95_in_russian() {
    let (text, _, _) = encoding_rs::WINDOWS_1251.encode("Привет, мир\r");
    let mut main = vec![0u8; 768];
    let mut put = |at: usize, v: u32| main[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 0xa5dc);
    put(6, 0x419);
    put(0x18, 768);
    put(0x1c, 768 + text.len() as u32);
    put(0x34, text.len() as u32);
    main.extend_from_slice(&text);
    assert_eq!(read(&compound(&[("/WordDocument", &main)])).text, "Привет, мир\n");
}

// ------------------------------------------------------------------ Excel

fn record(kind: u16, data: &[u8]) -> Vec<u8> {
    cat(&[&kind.to_le_bytes(), &(data.len() as u16).to_le_bytes(), data])
}

fn workbook() -> Vec<u8> {
    let begin = record(0x809, &[0, 6, 5, 0, 0, 0, 0, 0]);
    let end = record(0x0a, &[]);
    let texts = [
        // (two texts, the second across two records)
        record(
            0xfc,
            &cat(&[&[2, 0, 0, 0, 2, 0, 0, 0], &[4, 0, 0], b"Name", &[5, 0, 0], b"ab"]),
        ),
        record(0x3c, &cat(&[&[1], &wide("жзи")])),
    ]
    .concat();
    let style = |format: u16| record(0xe0, &cat(&[&[0, 0], &format.to_le_bytes(), &[0; 16]]));
    let head = |place: u32| {
        let sheet = record(0x85, &cat(&[&place.to_le_bytes(), &[0, 0], &[5, 0], b"Sales"]));
        cat(&[&begin, &style(0), &style(14), &style(10), &sheet, &texts, &end])
    };
    let place = head(0).len() as u32;
    let cell = |kind: u16, row: u16, column: u16, style: u16, value: &[u8]| {
        let at = [row, column, style].map(u16::to_le_bytes).concat();
        record(kind, &cat(&[&at, value]))
    };
    let sheet = [
        begin.clone(),
        record(0x14, &cat(&[&[6, 0, 0], b"&LHead"])),
        cell(0xfd, 0, 0, 0, &[0, 0, 0, 0]),
        cell(0xfd, 0, 1, 0, &[1, 0, 0, 0]),
        cell(0x203, 1, 0, 1, &45_292f64.to_le_bytes()),
        // (a half, as a hundredth of 50, in per cent)
        cell(0x27e, 1, 1, 2, &(50u32 << 2 | 3).to_le_bytes()),
        cell(0x205, 1, 2, 0, &[7, 1]),
        cell(0x06, 2, 0, 0, &[0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0]),
        record(0x207, &cat(&[&[4, 0, 0], b"made"])),
        cell(0x06, 2, 1, 0, &cat(&[&2.5f64.to_le_bytes(), &[0; 6]])),
        end.clone(),
    ];
    cat(&[&head(place), &sheet.concat()])
}

#[test]
fn a_workbook() {
    let book = workbook();
    let d = read(&compound(&[("/Workbook", &book)]));
    assert_eq!(d.content_type, "application/vnd.ms-excel");
    let want = "Sales\n\tName\tabжзи\n\t1/1/24\t50.00%\t#DIV/0!\n\tmade\t2.5\nHead\n\n";
    assert_eq!(d.text, want);
    survives("/Workbook", &book, &[]);

    let locked = cat(&[&book[..12], &record(0x2f, &[0, 0]), &book[12..]]);
    let locked = extract(&compound(&[("/Workbook", &locked)]), &Limits::default());
    assert_eq!(locked, Err(Error::Encrypted));
}

/// Many names for one large sheet: it is read once for each place, and all of it together has a limit.
#[test]
fn sheets_within_each_other_are_not_read_without_end() {
    let begin = record(0x809, &[0, 6, 5, 0, 0, 0, 0, 0]);
    let rest: Vec<u8> = record(0x203, &[]).repeat(400_000);
    let names: Vec<u8> = (0..20_000u32)
        .flat_map(|i| record(0x85, &cat(&[&(400_000 + i * 4).to_le_bytes(), &[0, 0], &[1, 0], b"S"])))
        .collect();
    let book = cat(&[&begin, &names, &record(0x0a, &[]), &rest]);
    let limits = Limits {
        unpacked: 32 << 20,
        ..Default::default()
    };
    let got = extract(&compound(&[("/Workbook", &book)]), &limits);
    assert_eq!(got, Err(Error::Limit("unpacked bytes")));
}

// ------------------------------------------------------------------ PowerPoint

fn atom(how: u16, kind: u16, data: &[u8]) -> Vec<u8> {
    cat(&[
        &how.to_le_bytes(),
        &kind.to_le_bytes(),
        &(data.len() as u32).to_le_bytes(),
        data,
    ])
}

fn group(which: u16, kind: u16, parts: &[Vec<u8>]) -> Vec<u8> {
    atom(which << 4 | 15, kind, &parts.concat())
}

fn numbers(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|n| n.to_le_bytes()).collect()
}

fn show() -> [Vec<u8>; 2] {
    let shape = |parts: &[Vec<u8>]| group(0, 0xf004, &[group(0, 0xf00d, parts)]);
    let head = || atom(0, 3999, &[0; 4]);
    let listed = |place: u32, id: u32| atom(0, 1011, &numbers(&[place, 0, 1, id, 0]));
    // (the title stands in the list of slides, the shape refers to it)
    let slides = group(0, 4080, &[listed(2, 256), head(), atom(0, 4000, &wide("Заголовок"))]);
    let notes = group(2, 4080, &[listed(3, 300)]);
    // (it is packed without its end, as PowerPoint does)
    let held = compound(&[("/Workbook", &workbook())]);
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&held).unwrap();
    let packed = z.finish().unwrap();
    let packed = cat(&[&numbers(&[held.len() as u32]), &packed[..packed.len() - 4]]);
    let object = group(0, 4044, &[atom(0, 4035, &numbers(&[1, 0, 1, 0, 4, 0]))]);
    let comment = [(0, "Ann"), (1, "why?"), (2, "A")].map(|(i, t)| atom(i << 4, 4026, &wide(t)));
    let comment = group(0, 5002, &[atom(0, 5003, &group(0, 12000, &comment))]);
    let parts = [
        group(0, 1000, &[slides, notes, group(0, 1033, &[object])]),
        group(
            0,
            1006,
            &[
                atom(0, 1007, &numbers(&[0, 0, 0, 0, 300, 0])),
                group(
                    0,
                    0xf003,
                    &[
                        shape(&[atom(0, 3998, &[0; 4])]),
                        shape(&[head(), atom(0, 4008, b"left\rright")]),
                        shape(&[head(), atom(0, 4008, b"*")]),
                    ],
                ),
                group(0, 5000, &[comment]),
            ],
        ),
        group(0, 1008, &[shape(&[head(), atom(0, 4008, b"to say")])]),
        atom(1 << 4, 4113, &packed),
    ];
    let mut all = Vec::new();
    let mut places = vec![4 << 20 | 1];
    for p in parts {
        places.push(all.len() as u32);
        all.extend(p);
    }
    let list = all.len() as u32;
    all.extend(atom(0, 6002, &numbers(&places)));
    let edit = all.len() as u32;
    all.extend(atom(0, 4085, &numbers(&[0, 0, 0, list, 1, 5, 0])));
    let now = cat(&[&atom(0, 4086, &numbers(&[20, 0xe391_c05f, edit]))]);
    [all, now]
}

#[test]
fn a_presentation() {
    let [all, now] = show();
    let d = read(&compound(&[("/PowerPoint Document", &all), ("/Current User", &now)]));
    assert_eq!(d.content_type, "application/vnd.ms-powerpoint");
    let want = "Заголовок\nleft\nright\nAnn (A) - why?\nto say\n\nSales\n\tName";
    assert!(d.text.starts_with(want), "{}", d.text);
    survives("/PowerPoint Document", &all, &[("/Current User", &now)]);

    let mut locked = now.clone();
    locked[12..16].copy_from_slice(&0xf3d1_c4dfu32.to_le_bytes());
    let locked = compound(&[("/PowerPoint Document", &all), ("/Current User", &locked)]);
    assert_eq!(extract(&locked, &Limits::default()), Err(Error::Encrypted));
}

#[test]
fn title_and_dates() {
    let text = |s: &str| {
        let (b, _, _) = encoding_rs::WINDOWS_1251.encode(s);
        cat(&[&numbers(&[0x1e, b.len() as u32 + 1]), &b, &[0; 8]])
    };
    // (2024-01-01, in tenths of microseconds since 1601)
    let time = 133_485_408_000_000_000u64;
    let values = [
        (1, numbers(&[2, 1251])),
        (2, text("Отчёт")),
        (4, text("Ann; Bob")),
        (12, numbers(&[0x40, time as u32, (time >> 32) as u32])),
        (13, numbers(&[0x40, 0, 0])),
    ];
    let mut list = numbers(&[0, values.len() as u32]);
    let mut data = Vec::new();
    for (id, v) in &values {
        list.extend(numbers(&[*id, (8 + values.len() * 8 + data.len()) as u32]));
        data.extend(v);
    }
    let about = cat(&[&[0; 44], &numbers(&[48]), &list, &data]);
    let d = read(&compound(&[
        ("/Workbook", &workbook()),
        ("/\u{5}SummaryInformation", &about),
    ]));
    assert_eq!(d.title.as_deref(), Some("Отчёт"));
    assert_eq!(d.authors, ["Ann", "Bob"]);
    assert_eq!(d.created.as_deref(), Some("2024-01-01T00:00:00Z"));
    assert_eq!(d.modified, None);
    survives("/\u{5}SummaryInformation", &about, &[("/Workbook", &workbook())]);
}
