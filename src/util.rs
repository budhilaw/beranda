use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the OS random source is unavailable");
    buf
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

pub fn random_token() -> String {
    hex(&random_bytes::<32>())
}

pub fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    hex(&h.finalize())
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// Base64 in the URL alphabet, without padding.
pub fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Standard base64, with or without padding. Line breaks are skipped; anything else odd is refused.
pub fn unbase64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u8);
    for b in input.bytes().filter(|b| !matches!(b, b'\r' | b'\n')) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (bits < 6 && acc == 0).then_some(out)
}

pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    out.truncate(80);
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "untitled".into() } else { out }
}

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    days: i64,
}

/// Unix seconds to calendar fields (Howard Hinnant's days-from-civil, inverted).
pub fn civil(ts: i64) -> Civil {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil { year, month, day, hour: (secs / 3600) as u32, minute: (secs % 3600 / 60) as u32, second: (secs % 60) as u32, days }
}

pub fn unix_from_civil(year: i64, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60
}

pub fn date_long(ts: i64, offset_min: i64) -> String {
    let c = civil(ts + offset_min * 60);
    format!("{} {} {}", c.day, MONTHS[(c.month - 1) as usize], c.year)
}

/// "3 December 2026, 14:13"
pub fn date_time(ts: i64, offset_min: i64) -> String {
    let c = civil(ts + offset_min * 60);
    format!("{} {} {}, {:02}:{:02}", c.day, MONTHS[(c.month - 1) as usize], c.year, c.hour, c.minute)
}

/// How long ago `ts` was, in the largest unit that fits. Anything past a month gets the date.
pub fn ago(ts: i64, now: i64, offset_min: i64) -> String {
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match now - ts {
        d if d < 120 => "Just now".to_string(),
        d if d < 3600 => plural(d / 60, "minute"),
        d if d < 86_400 => plural(d / 3600, "hour"),
        d if d < 30 * 86_400 => plural(d / 86_400, "day"),
        _ => date_long(ts, offset_min),
    }
}

pub fn year_of(ts: i64, offset_min: i64) -> i64 {
    civil(ts + offset_min * 60).year
}

pub fn rfc3339(ts: i64) -> String {
    let c = civil(ts);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

/// "20261202-134500", for file names that sort by time.
pub fn stamp(ts: i64) -> String {
    let c = civil(ts);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

pub fn rfc822(ts: i64) -> String {
    let c = civil(ts);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
        DOW[c.days.rem_euclid(7) as usize],
        c.day,
        MON[(c.month - 1) as usize],
        c.year,
        c.hour,
        c.minute,
        c.second
    )
}

pub fn datetime_local(ts: i64, offset_min: i64) -> String {
    let c = civil(ts + offset_min * 60);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute)
}

pub fn parse_datetime_local(s: &str, offset_min: i64) -> Option<i64> {
    let (date, time) = s.trim().split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let mut t = time.split(':');
    let (h, min) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || min > 59 {
        return None;
    }
    Some(unix_from_civil(y, m, day, h, min) - offset_min * 60)
}

pub fn human_bytes(n: i64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{} KB", n >> 10),
        n => format!("{n} B"),
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_uses_the_largest_unit_that_fits() {
        let now = unix_from_civil(2026, 6, 15, 12, 0);
        assert_eq!(ago(now - 30, now, 0), "Just now");
        assert_eq!(ago(now - 180, now, 0), "3 minutes ago");
        assert_eq!(ago(now - 3600, now, 0), "1 hour ago");
        assert_eq!(ago(now - 2 * 86_400, now, 0), "2 days ago");
        assert_eq!(ago(now - 40 * 86_400, now, 0), date_long(now - 40 * 86_400, 0));
    }

    #[test]
    fn base64_reads_both_alphabets_and_refuses_junk() {
        assert_eq!(unbase64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(unbase64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(unbase64("-_-_").unwrap(), unbase64("+/+/").unwrap());
        assert_eq!(unbase64("").unwrap(), b"");
        assert!(unbase64("aGVsbG8*").is_none());
        assert!(unbase64("a").is_none());
        assert!(unbase64("aGVsbG9=").is_none());
    }

    #[test]
    fn dates_round_trip() {
        let ts = 1_796_169_600; // 2026-12-02T00:00:00Z
        assert_eq!(rfc3339(ts), "2026-12-02T00:00:00Z");
        assert_eq!(rfc822(ts), "Wed, 02 Dec 2026 00:00:00 +0000");
        assert_eq!(date_long(ts, 420), "2 December 2026");
        assert_eq!(unix_from_civil(2026, 12, 2, 0, 0), ts);
        assert_eq!(parse_datetime_local("2026-12-02T07:00", 420), Some(ts));
        assert_eq!(datetime_local(ts, 420), "2026-12-02T07:00");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Hello, World!"), "hello-world");
        assert_eq!(slugify("  Rust & SQLite  "), "rust-sqlite");
        assert_eq!(slugify("日本語"), "untitled");
    }
}
