use std::time::{SystemTime, UNIX_EPOCH};

/// Days since 1970-01-01 for a civil date.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Seconds east of UTC for "+hh", "+hhmm" or "+hh:mm" (hours 00-23, minutes 00-59).
fn parse_offset(r: &str) -> Option<i64> {
    let b = r.as_bytes();
    let sign = match b.first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let two = |a: usize| -> Option<i64> {
        let d = b.get(a..a + 2)?;
        d.iter().all(u8::is_ascii_digit).then(|| i64::from(d[0] - b'0') * 10 + i64::from(d[1] - b'0'))
    };
    let h = two(1)?;
    let m = match b.len() {
        3 => 0,
        5 => two(3)?,
        6 if b[3] == b':' => two(4)?,
        _ => return None,
    };
    (h <= 23 && m <= 59).then_some(sign * (h * 3600 + m * 60))
}

/// Parse "YYYY-MM-DDTHH:MM:SS[.fff]Z" or with a UTC offset into epoch seconds.
pub fn parse_iso(s: &str) -> Option<f64> {
    let n = |a: usize, l: usize| s.get(a..a + l)?.parse::<i64>().ok();
    let (y, m, d, h, mi, se) = (n(0, 4)?, n(5, 2)?, n(8, 2)?, n(11, 2)?, n(14, 2)?, n(17, 2)?);
    let frac = if s.get(19..20) == Some(".") {
        let digits: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        format!("0.{digits}").parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    };
    // A trailing offset (+hh:mm, +hhmm or +hh) moves the instant to UTC; anything malformed is ignored.
    let rest = s[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let off = parse_offset(rest).unwrap_or(0);
    Some((days(y, m, d) * 86400 + h * 3600 + mi * 60 + se - off) as f64 + frac)
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Clock time as HH:MM in UTC.
pub fn clock(epoch: f64) -> String {
    let s = (epoch as i64).rem_euclid(86400);
    format!("{:02}:{:02}Z", s / 3600, s % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_dates() {
        assert_eq!(parse_iso("1970-01-02T00:00:00Z"), Some(86400.0));
        assert_eq!(parse_iso("2000-03-01T00:00:00Z"), Some(951868800.0));
        assert_eq!(parse_iso("2000-03-01T00:00:01.500Z"), Some(951868801.5));
        assert_eq!(parse_iso("garbage"), None);
    }

    #[test]
    fn offsets_move_to_utc() {
        let z = parse_iso("2026-01-01T12:00:00Z").unwrap();
        assert_eq!(parse_iso("2026-01-01T14:00:00+02:00"), Some(z));
        assert_eq!(parse_iso("2026-01-01T07:30:00.5-04:30"), Some(z + 0.5));
    }

    #[test]
    fn formats_clock() {
        assert_eq!(clock(3600.0 * 6.0 + 60.0), "06:01Z");
    }
}
