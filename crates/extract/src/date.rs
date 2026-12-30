//! Moments in one form: `2026-01-02T03:04:05Z`.

/// A day and seconds after its midnight, `away` seconds east of Greenwich.
pub fn utc(year: i64, month: i64, day: i64, seconds: i64, away: i64) -> String {
    // (days since 0000-03-01, so that the day a leap year has more comes last)
    let (y, m) = match month {
        1 | 2 => (year - 1, month + 9),
        m => (year, m - 3),
    };
    let day = y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + day - 1;
    let seconds = seconds - away;
    let day = day + seconds.div_euclid(86_400);
    let seconds = seconds.rem_euclid(86_400);
    let (era, day) = (day.div_euclid(146_097), day.rem_euclid(146_097));
    let y = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * y + y / 4 - y / 100);
    let m = (5 * day + 2) / 153;
    let date = day - (153 * m + 2) / 5 + 1;
    let (y, m) = if m < 10 { (y, m + 3) } else { (y + 1, m - 9) };
    format!(
        "{:04}-{m:02}-{date:02}T{:02}:{:02}:{:02}Z",
        y + era * 400,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// `2026-01-02T03:04:05.60+02:00` as `2026-01-02T01:04:05Z`; what is not written so stays as it is.
pub fn plain(date: String) -> String {
    read(&date).unwrap_or(date)
}

fn read(date: &str) -> Option<String> {
    let number = |a: usize, b: usize| {
        let n = date.get(a..b)?;
        n.bytes().all(|c| c.is_ascii_digit()).then(|| n.parse::<i64>().ok())?
    };
    let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if marks.iter().any(|(at, c)| date.as_bytes().get(*at) != Some(c)) {
        return None;
    }
    let (month, day) = (number(5, 7)?, number(8, 10)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let seconds = number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    let rest = date.get(19..)?;
    let rest = rest
        .strip_prefix('.')
        .map_or(rest, |r| r.trim_start_matches(|c: char| c.is_ascii_digit()));
    let at = date.len() - rest.len();
    let away = match rest.as_bytes() {
        b"Z" => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let away = number(at + 1, at + 3)? * 3600 + number(at + 4, at + 6)? * 60;
            if *sign == b'-' {
                -away
            } else {
                away
            }
        }
        _ => return None,
    };
    Some(utc(number(0, 4)?, month, day, seconds, away))
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_form() {
        for (from, to) in [
            ("2026-01-02T03:04:05Z", "2026-01-02T03:04:05Z"),
            ("2024-02-29T23:59:59.1234567Z", "2024-02-29T23:59:59Z"),
            ("2026-01-01T01:30:00+02:00", "2025-12-31T23:30:00Z"),
            ("2024-02-28T20:00:00.5-05:30", "2024-02-29T01:30:00Z"),
            ("2026-01-02T03:04:05", "2026-01-02T03:04:05"),
            ("2026-13-02T03:04:05Z", "2026-13-02T03:04:05Z"),
            ("2026-01-02", "2026-01-02"),
            ("2026-01-02T03:04:05+0é:0", "2026-01-02T03:04:05+0é:0"),
            ("", ""),
        ] {
            assert_eq!(super::plain(from.into()), to);
        }
    }
}
