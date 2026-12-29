//! Numbers of a sheet as its number formats show them.

/// The formats that files name by a number only.
pub fn built_in(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 | 37 | 38 => "#,##0",
        4 | 39 | 40 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 | 48 => "0.00E+00",
        14 => "m/d/yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yy h:mm",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        _ => "General",
    }
}

#[derive(Debug, PartialEq, Clone)]
enum Piece {
    Text(String),
    /// A run of the same letter: `yyyy`, `mm`.
    Date(char, usize),
    /// Hours, minutes or seconds that do not start again: `[h]`.
    Elapsed(char),
    AmPm,
    /// Digits: how many before and after the point at least, at most after it, with commas.
    Digits {
        whole: usize,
        least: usize,
        most: usize,
        commas: bool,
        scale: i32,
    },
    Exponent(usize),
    Percent,
    General,
}

/// A value by a format code; `from_1904`: how the workbook counts its days.
pub fn show(value: f64, code: &str, from_1904: bool) -> String {
    let sections = sections(code);
    let (section, value) = match sections.len() {
        0 => return general(value),
        1 => (&sections[0], value),
        2 if value < 0.0 => (&sections[1], -value),
        2 => (&sections[0], value),
        _ if value < 0.0 => (&sections[1], -value),
        _ if value == 0.0 => (&sections[2], value),
        _ => (&sections[0], value),
    };
    let pieces = pieces(section);
    let dates = pieces
        .iter()
        .any(|p| matches!(p, Piece::Date(..) | Piece::Elapsed(_) | Piece::AmPm));
    match dates {
        true => date(value, &pieces, from_1904).unwrap_or_else(|| general(value)),
        false => number(value, &pieces),
    }
}

/// The parts between `;` that stand neither in quotes nor behind `\`.
fn sections(code: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quoted, mut chars) = (false, code.chars());
    while let Some(c) = chars.next() {
        match c {
            ';' if !quoted => {
                out.push(String::new());
                continue;
            }
            '"' => quoted = !quoted,
            _ => {}
        }
        let last = out.last_mut().expect("one at least");
        last.push(c);
        if c == '\\' && !quoted {
            last.extend(chars.next());
        }
    }
    out
}

fn pieces(section: &str) -> Vec<Piece> {
    let c: Vec<char> = section.chars().collect();
    let mut out = Vec::new();
    let text = |out: &mut Vec<Piece>, s: &str| match out.last_mut() {
        Some(Piece::Text(t)) => t.push_str(s),
        _ => out.push(Piece::Text(s.to_string())),
    };
    let mut i = 0;
    while i < c.len() {
        let rest = |w: &str| {
            let n = w.chars().count();
            c.len() >= i + n && c[i..i + n].iter().collect::<String>().eq_ignore_ascii_case(w)
        };
        match c[i] {
            _ if rest("general") => {
                out.push(Piece::General);
                i += 7;
            }
            _ if rest("am/pm") => {
                out.push(Piece::AmPm);
                i += 5;
            }
            _ if rest("a/p") => {
                out.push(Piece::AmPm);
                i += 3;
            }
            '"' => {
                let end = (i + 1..c.len()).find(|j| c[*j] == '"').unwrap_or(c.len());
                text(&mut out, &c[i + 1..end].iter().collect::<String>());
                i = end + 1;
            }
            '\\' => {
                if let Some(x) = c.get(i + 1) {
                    text(&mut out, &x.to_string());
                }
                i += 2;
            }
            // (room as wide as a character, and a character that fills the cell)
            '_' => {
                text(&mut out, " ");
                i += 2;
            }
            '*' => i += 2,
            '[' => {
                let end = (i..c.len()).find(|j| c[*j] == ']').unwrap_or(c.len());
                let inner: String = c[i + 1..end].iter().collect();
                let low = inner.to_ascii_lowercase();
                if let Some(money) = inner.strip_prefix('$') {
                    text(&mut out, money.split('-').next().unwrap_or(""));
                } else if let Some(x) = low.chars().next().filter(|x| "hms".contains(*x)) {
                    if low.chars().all(|y| y == x) {
                        out.push(Piece::Elapsed(x));
                    }
                }
                i = end + 1;
            }
            x if "ymdhsYMDHS".contains(x) => {
                let x = x.to_ascii_lowercase();
                let n = c[i..].iter().take_while(|y| y.to_ascii_lowercase() == x).count();
                out.push(Piece::Date(x, n));
                i += n;
            }
            '0' | '#' | '?' => {
                let end = (i..c.len()).find(|j| !"0#?.,".contains(c[*j])).unwrap_or(c.len());
                let run: String = c[i..end].iter().collect();
                let bare = run.trim_end_matches(',');
                let (whole, part) = bare.split_once('.').unwrap_or((bare, ""));
                out.push(Piece::Digits {
                    whole: whole.matches('0').count(),
                    least: part.matches('0').count(),
                    most: part.chars().filter(|x| "0#?".contains(*x)).count(),
                    commas: whole.contains(','),
                    scale: -3 * (run.len() - bare.len()) as i32,
                });
                i = end;
            }
            'E' | 'e' if matches!(c.get(i + 1), Some('+' | '-')) => {
                let n = c[i + 2..].iter().take_while(|y| **y == '0').count();
                out.push(Piece::Exponent(n));
                i += 2 + n;
            }
            '%' => {
                out.push(Piece::Percent);
                i += 1;
            }
            '@' => {
                out.push(Piece::General);
                i += 1;
            }
            x => {
                text(&mut out, &x.to_string());
                i += 1;
            }
        }
    }
    out
}

/// As a cell without a format shows a number: at most 15 digits.
pub fn general(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return if v == 0.0 { "0".into() } else { v.to_string() };
    }
    let size = v.abs().log10().floor() as i32;
    if !(-10..15).contains(&size) {
        let s = format!("{v:.14e}");
        let (digits, power) = s.split_once('e').unwrap_or((&s, "0"));
        let power: i32 = power.parse().unwrap_or(0);
        let sign = if power < 0 { '-' } else { '+' };
        return format!("{}E{sign}{:02}", trimmed(digits), power.abs());
    }
    trimmed(&format!("{v:.*}", (14 - size).clamp(0, 14) as usize)).to_string()
}

fn trimmed(s: &str) -> &str {
    match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => s,
    }
}

fn number(value: f64, pieces: &[Piece]) -> String {
    let digits = pieces.iter().filter(|p| matches!(p, Piece::Digits { .. })).count();
    // (fractions, `# ?/?`, and numbers in groups, `000-00`: shown as they are)
    if digits > 1 {
        return general(value);
    }
    let percents = pieces.iter().filter(|p| **p == Piece::Percent).count() as i32;
    // (halves go up, also those that a binary number falls short of: 1.005 is shown as 1.01)
    let mut v = value.abs() * 100f64.powi(percents.min(3)) * (1.0 + 1e-15);
    let scientific = pieces.iter().any(|p| matches!(p, Piece::Exponent(_)));
    let mut power = 0;
    if scientific && v != 0.0 {
        power = v.log10().floor() as i32;
        v /= 10f64.powi(power);
    }
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    for p in pieces {
        match p {
            Piece::Text(t) => out.push_str(t),
            Piece::General => out.push_str(&general(value.abs())),
            Piece::Percent => out.push('%'),
            Piece::Exponent(n) => {
                out.push('E');
                out.push(if power < 0 { '-' } else { '+' });
                out.push_str(&format!("{:0n$}", power.abs(), n = (*n).min(10)));
            }
            Piece::Digits {
                whole,
                least,
                most,
                commas,
                scale,
            } => {
                let most = (*most).min(30);
                let s = format!("{:.most$}", v * 10f64.powi(*scale));
                let (w, part) = s.split_once('.').unwrap_or((&s, ""));
                let w = if w == "0" { "" } else { w };
                let w = format!("{}{w}", "0".repeat(whole.min(&30).saturating_sub(w.len())));
                match commas {
                    true => {
                        for (i, d) in w.char_indices() {
                            if i > 0 && (w.len() - i) % 3 == 0 {
                                out.push(',');
                            }
                            out.push(d);
                        }
                    }
                    false => out.push_str(&w),
                }
                let keep = part.trim_end_matches('0').len().max(*least).min(part.len());
                if keep > 0 {
                    out.push('.');
                    out.push_str(&part[..keep]);
                }
            }
            Piece::Date(..) | Piece::Elapsed(_) | Piece::AmPm => {}
        }
    }
    out
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn date(value: f64, pieces: &[Piece], from_1904: bool) -> Option<String> {
    // (the last day that a sheet knows is the end of the year 9999)
    if !(0.0..2_958_466.0).contains(&value) {
        return None;
    }
    let tenths = pieces.windows(2).any(|w| {
        matches!(&w[0], Piece::Date('s', _) | Piece::Elapsed('s')) && matches!(&w[1], Piece::Text(t) if t == ".")
    });
    let ticks = value * 86_400_000.0;
    let millis = if tenths {
        ticks.round()
    } else {
        (ticks / 1000.0).round() * 1000.0
    } as i64;
    let (day, rest) = (millis / 86_400_000, millis % 86_400_000);
    let (h, m, s) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60);
    // (days are counted as if 1900 had been a leap year: the 29th of February is day 60)
    let since_1970 = match from_1904 {
        true => day - 24_107,
        false if day < 60 => day - 25_568,
        false => day - 25_569,
    };
    let (year, month, of_month) = civil(since_1970);
    let of_week = (since_1970 + 4).rem_euclid(7) as usize;
    let half = pieces.contains(&Piece::AmPm);
    let shown_hour = match h % 12 {
        _ if !half => h,
        0 => 12,
        x => x,
    };
    let mut out = String::new();
    let two = |n: i64, len: usize| if len > 1 { format!("{n:02}") } else { n.to_string() };
    for (i, p) in pieces.iter().enumerate() {
        match p {
            Piece::Text(t) => out.push_str(t),
            Piece::AmPm => out.push_str(if h < 12 { "AM" } else { "PM" }),
            Piece::Date('y', n) if *n > 2 => out.push_str(&format!("{year:04}")),
            Piece::Date('y', _) => out.push_str(&two(year % 100, 2)),
            Piece::Date('d', n) => match n {
                1 | 2 => out.push_str(&two(of_month, *n)),
                3 => out.push_str(&DAYS[of_week][..3]),
                _ => out.push_str(DAYS[of_week]),
            },
            Piece::Date('h', n) => out.push_str(&two(shown_hour, *n)),
            Piece::Date('s', n) => out.push_str(&two(s, *n)),
            Piece::Date(_, n) => {
                let near = |p: Option<&Piece>, of: char| match p {
                    Some(Piece::Date(x, _) | Piece::Elapsed(x)) => *x == of,
                    _ => false,
                };
                let is_date = |p: &&Piece| matches!(p, Piece::Date(..) | Piece::Elapsed(_));
                // (`m` beside hours or seconds is minutes)
                let minutes = *n < 3
                    && (near(pieces[..i].iter().rev().find(is_date), 'h')
                        || near(pieces[i + 1..].iter().find(is_date), 's'));
                let name = MONTHS[month as usize - 1];
                match n {
                    _ if minutes => out.push_str(&two(m, *n)),
                    1 | 2 => out.push_str(&two(month, *n)),
                    3 => out.push_str(&name[..3]),
                    5 => out.push_str(&name[..1]),
                    _ => out.push_str(name),
                }
            }
            Piece::Elapsed('h') => out.push_str(&(millis / 3_600_000).to_string()),
            Piece::Elapsed('m') => out.push_str(&(millis / 60_000).to_string()),
            Piece::Elapsed(_) => out.push_str(&(millis / 1000).to_string()),
            Piece::Digits { least, .. } => {
                let part = format!("{:03}", rest % 1000);
                out.push_str(&part[..(*least).clamp(1, 3)]);
            }
            Piece::General | Piece::Percent | Piece::Exponent(_) => {}
        }
    }
    Some(out)
}

/// Year, month and day of a number of days since 1970-01-01 (H. Hinnant, `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + i64::from(month <= 2),
        month,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (v, code, want) in [
            (1234.5, "General", "1234.5"),
            (0.1 + 0.2, "General", "0.3"),
            (1e21, "General", "1E+21"),
            (-1234.567, "#,##0.00", "-1,234.57"),
            (1234567.0, "#,##0", "1,234,567"),
            (0.256, "0.0%", "25.6%"),
            (0.5, "#.##", ".5"),
            (5.0, "000", "005"),
            (-3.0, "0;(0)", "(3)"),
            (11111.25, "0.0", "11111.3"),
            (1.005, "0.00", "1.01"),
            (123456789012345.0, "General", "123456789012345"),
            (0.0, "0;-0;\"none\"", "none"),
            (12.5, "[$€-407]0.00", "€12.50"),
            (1234.0, "\"a;b\" 0", "a;b 1234"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (2500000.0, "0.0,,", "2.5"),
        ] {
            assert_eq!(show(v, code, false), want, "{v} as {code}");
        }
    }

    #[test]
    fn dates() {
        for (v, code, want) in [
            (39264.0, "yyyy-mm-dd", "2007-07-01"),
            (39264.75, "m/d/yy h:mm", "7/1/07 18:00"),
            (39264.75, "h:mm AM/PM", "6:00 PM"),
            (59.0, "d mmm yyyy", "28 Feb 1900"),
            (61.0, "d mmm yyyy", "1 Mar 1900"),
            (1.5, "[h]:mm:ss", "36:00:00"),
            (0.000011574 * 90.0, "mm:ss", "01:30"),
            (39264.0, "dddd, mmmm d", "Sunday, July 1"),
            (1e9, "yyyy", "1000000000"),
        ] {
            assert_eq!(show(v, code, false), want, "{v} as {code}");
        }
        assert_eq!(show(0.0, "yyyy-mm-dd", true), "1904-01-01");
    }

    #[test]
    fn odd_codes_do_no_harm() {
        for code in [
            "", ";", ";;;", "\"", "\\", "_", "*", "[", "[h", "[$", "0.", "E+", ".", "мм", "0.0.0", "%%%%%%",
        ] {
            for v in [0.0, -1.5, 1e300, f64::NAN, f64::INFINITY] {
                show(v, code, false);
            }
        }
    }
}
