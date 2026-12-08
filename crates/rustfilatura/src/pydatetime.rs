//! Python `datetime` semantics used by htmldate: construction/validation, C-level
//! `fromisoformat`, `strftime` (C locale, macOS/glibc behaviour for common directives),
//! `_strptime`, naive (local) and aware timestamps.

use crate::errors::{Error, Result};
use chrono::{Datelike, Local, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike};

/// datetime.now().astimezone().strftime("%Y-%m-%d")
pub fn today_local_ymd() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// tzinfo of an aware datetime
#[derive(Clone, Debug, PartialEq)]
pub struct Tz {
    /// UTC offset in microseconds
    pub offset_us: i64,
    /// tzname() result (None -> datetime.timezone default "UTC±HH:MM")
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub microsecond: u32,
    pub tz: Option<Tz>,
}

pub fn is_leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_before_year(y: i32) -> i64 {
    let y = (y - 1) as i64;
    y * 365 + y / 4 - y / 100 + y / 400
}

fn days_before_month(y: i32, m: u32) -> i64 {
    let mut d = 0;
    for mm in 1..m {
        d += days_in_month(y, mm) as i64;
    }
    d
}

/// proleptic Gregorian ordinal, 0001-01-01 is day 1
pub fn ymd2ord(y: i32, m: u32, d: u32) -> i64 {
    days_before_year(y) + days_before_month(y, m) + d as i64
}

pub fn ord2ymd(n: i64) -> (i32, u32, u32) {
    let nd = NaiveDate::from_num_days_from_ce_opt(n as i32).unwrap();
    (nd.year(), nd.month(), nd.day())
}

impl DateTime {
    /// datetime(year, month, day, hour, minute, second, microsecond, tzinfo)
    #[allow(clippy::too_many_arguments)]
    pub fn new(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64, us: i64, tz: Option<Tz>) -> Result<DateTime> {
        if !(1..=9999).contains(&year) {
            return Err(Error::value(format!("year {} is out of range", year)));
        }
        if !(1..=12).contains(&month) {
            return Err(Error::value("month must be in 1..12"));
        }
        let dim = days_in_month(year as i32, month as u32) as i64;
        if !(1..=dim).contains(&day) {
            return Err(Error::value("day is out of range for month"));
        }
        if !(0..=23).contains(&hour) {
            return Err(Error::value("hour must be in 0..23"));
        }
        if !(0..=59).contains(&minute) {
            return Err(Error::value("minute must be in 0..59"));
        }
        if !(0..=59).contains(&second) {
            return Err(Error::value("second must be in 0..59"));
        }
        if !(0..=999_999).contains(&us) {
            return Err(Error::value("microsecond must be in 0..999999"));
        }
        Ok(DateTime {
            year: year as i32,
            month: month as u32,
            day: day as u32,
            hour: hour as u32,
            minute: minute as u32,
            second: second as u32,
            microsecond: us as u32,
            tz,
        })
    }

    pub fn ymd(year: i64, month: i64, day: i64) -> Result<DateTime> {
        Self::new(year, month, day, 0, 0, 0, 0, None)
    }

    /// datetime.now() (naive, local)
    pub fn now_local() -> DateTime {
        let n = Local::now().naive_local();
        DateTime {
            year: n.year(),
            month: n.month(),
            day: n.day(),
            hour: n.hour(),
            minute: n.minute(),
            second: n.second(),
            microsecond: n.and_utc().timestamp_subsec_micros(),
            tz: None,
        }
    }

    pub fn replace_tz(&self, tz: Option<Tz>) -> DateTime {
        let mut d = self.clone();
        d.tz = tz;
        d
    }

    pub fn ordinal(&self) -> i64 {
        ymd2ord(self.year, self.month, self.day)
    }

    /// weekday(): Monday = 0
    pub fn weekday(&self) -> u32 {
        ((self.ordinal() + 6) % 7) as u32
    }

    /// day of the year (1-366)
    pub fn yday(&self) -> u32 {
        (self.ordinal() - ymd2ord(self.year, 1, 1) + 1) as u32
    }

    fn naive_seconds(&self) -> i64 {
        // seconds since 0001-01-01 00:00 of the naive wall clock
        (self.ordinal() - 1) * 86400 + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }

    /// datetime.timestamp()
    pub fn timestamp(&self) -> f64 {
        let epoch_ord = ymd2ord(1970, 1, 1);
        match &self.tz {
            Some(tz) => {
                let secs = self.naive_seconds() - (epoch_ord - 1) * 86400;
                let us = secs as i128 * 1_000_000 + self.microsecond as i128 - tz.offset_us as i128;
                us as f64 / 1e6
            }
            None => {
                // local time, fold=0 like CPython's local_to_seconds
                let ndt = NaiveDateTime::new(
                    NaiveDate::from_ymd_opt(self.year, self.month, self.day).unwrap(),
                    chrono::NaiveTime::from_hms_micro_opt(self.hour, self.minute, self.second, 0).unwrap(),
                );
                let ts = match Local.from_local_datetime(&ndt) {
                    LocalResult::Single(t) => t.timestamp(),
                    LocalResult::Ambiguous(a, _) => a.timestamp(),
                    LocalResult::None => {
                        // gap: CPython uses the offset before the transition
                        let before = ndt - chrono::Duration::hours(3);
                        let off = match Local.from_local_datetime(&before) {
                            LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t.offset().local_minus_utc() as i64,
                            LocalResult::None => 0,
                        };
                        ndt.and_utc().timestamp() - off
                    }
                };
                ts as f64 + self.microsecond as f64 / 1e6
            }
        }
    }

    /// value used for min/max with key=lambda d: d.replace(tzinfo=None)
    pub fn naive_key(&self) -> (i64, u32) {
        (self.naive_seconds(), self.microsecond)
    }

    /// datetime.fromtimestamp(ts, tz=timezone.utc)
    pub fn from_timestamp_utc(ts: i64) -> Result<DateTime> {
        let n = chrono::DateTime::from_timestamp(ts, 0).ok_or_else(|| Error::new(crate::errors::ErrorKind::Overflow, "timestamp out of range"))?;
        let n = n.naive_utc();
        if n.year() < 1 || n.year() > 9999 {
            return Err(Error::value("year is out of range"));
        }
        Ok(DateTime {
            year: n.year(),
            month: n.month(),
            day: n.day(),
            hour: n.hour(),
            minute: n.minute(),
            second: n.second(),
            microsecond: 0,
            tz: Some(Tz { offset_us: 0, name: Some("UTC".into()) }),
        })
    }

    fn tzname(&self) -> Option<String> {
        self.tz.as_ref().map(|tz| match &tz.name {
            Some(n) => n.clone(),
            None => timezone_default_name(tz.offset_us),
        })
    }

    /// datetime.strftime(fmt)
    pub fn strftime(&self, fmt: &str) -> String {
        let mut out = String::new();
        let mut chars = fmt.chars().peekable();
        const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
            "November", "December",
        ];
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let d = match chars.next() {
                None => {
                    out.push('%');
                    break;
                }
                Some(d) => d,
            };
            let wd = self.weekday();
            match d {
                'Y' => out.push_str(&format!("{}", self.year)),
                'y' => out.push_str(&format!("{:02}", self.year % 100)),
                'C' => out.push_str(&format!("{:02}", self.year / 100)),
                'm' => out.push_str(&format!("{:02}", self.month)),
                'd' => out.push_str(&format!("{:02}", self.day)),
                'e' => out.push_str(&format!("{:>2}", self.day)),
                'H' => out.push_str(&format!("{:02}", self.hour)),
                'k' => out.push_str(&format!("{:>2}", self.hour)),
                'I' => out.push_str(&format!("{:02}", if self.hour % 12 == 0 { 12 } else { self.hour % 12 })),
                'l' => out.push_str(&format!("{:>2}", if self.hour % 12 == 0 { 12 } else { self.hour % 12 })),
                'M' => out.push_str(&format!("{:02}", self.minute)),
                'S' => out.push_str(&format!("{:02}", self.second)),
                'f' => out.push_str(&format!("{:06}", self.microsecond)),
                'p' => out.push_str(if self.hour < 12 { "AM" } else { "PM" }),
                'j' => out.push_str(&format!("{:03}", self.yday())),
                'a' => out.push_str(&DAYS[wd as usize][..3]),
                'A' => out.push_str(DAYS[wd as usize]),
                'b' | 'h' => out.push_str(&MONTHS[self.month as usize - 1][..3]),
                'B' => out.push_str(MONTHS[self.month as usize - 1]),
                'w' => out.push_str(&format!("{}", (wd + 1) % 7)),
                'u' => out.push_str(&format!("{}", wd + 1)),
                'U' => {
                    let yd = self.yday() as i64 - 1;
                    let sunday_wd = ((wd + 1) % 7) as i64;
                    out.push_str(&format!("{:02}", (yd + 7 - sunday_wd) / 7));
                }
                'W' => {
                    let yd = self.yday() as i64 - 1;
                    out.push_str(&format!("{:02}", (yd + 7 - wd as i64) / 7));
                }
                'G' | 'g' | 'V' => {
                    let nd = NaiveDate::from_ymd_opt(self.year, self.month, self.day).unwrap();
                    let iw = nd.iso_week();
                    match d {
                        'G' => out.push_str(&format!("{}", iw.year())),
                        'g' => out.push_str(&format!("{:02}", iw.year() % 100)),
                        _ => out.push_str(&format!("{:02}", iw.week())),
                    }
                }
                'D' => out.push_str(&self.strftime("%m/%d/%y")),
                'F' => out.push_str(&self.strftime("%Y-%m-%d")),
                'T' => out.push_str(&self.strftime("%H:%M:%S")),
                'R' => out.push_str(&self.strftime("%H:%M")),
                'r' => out.push_str(&self.strftime("%I:%M:%S %p")),
                'c' => out.push_str(&self.strftime("%a %b %e %H:%M:%S %Y")),
                'x' => out.push_str(&self.strftime("%m/%d/%y")),
                'X' => out.push_str(&self.strftime("%H:%M:%S")),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '%' => out.push('%'),
                'z' => {
                    if let Some(tz) = &self.tz {
                        out.push_str(&format_offset(tz.offset_us, false));
                    }
                }
                ':' => {
                    if chars.peek() == Some(&'z') {
                        chars.next();
                        if let Some(tz) = &self.tz {
                            out.push_str(&format_offset(tz.offset_us, true));
                        }
                    } else {
                        out.push_str("%:");
                    }
                }
                'Z' => {
                    if let Some(n) = self.tzname() {
                        out.push_str(&n.replace('%', "%%"));
                    }
                }
                's' => out.push_str(&format!("{}", self.timestamp() as i64)),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
        }
        out
    }

    /// datetime.isoformat()
    pub fn isoformat(&self) -> String {
        let mut s = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        );
        if self.microsecond != 0 {
            s.push_str(&format!(".{:06}", self.microsecond));
        }
        if let Some(tz) = &self.tz {
            s.push_str(&format_offset(tz.offset_us, true));
        }
        s
    }

    /// datetime.fromisoformat(s) with the C implementation's rules
    pub fn fromisoformat(s: &str) -> Result<DateTime> {
        let err = || Error::value(format!("Invalid isoformat string: {:?}", s));
        let b = s.as_bytes();
        if s.chars().count() < 7 {
            return Err(err());
        }
        // NUL-terminated buffer like the C code expects
        let mut buf = b.to_vec();
        buf.push(0);
        let len = b.len();
        let sep = find_isoformat_separator(&buf, len).ok_or_else(err)?;
        let (y, m, d) = parse_isoformat_date(&buf[..sep.min(len)], sep).ok_or_else(err)?;
        let mut time = (0, 0, 0, 0);
        let mut tz: Option<Tz> = None;
        if len > sep {
            let (t, z) = parse_isoformat_time(&buf[sep + 1..], len - sep - 1).ok_or_else(err)?;
            time = t;
            tz = z;
        }
        if let Some(t) = &tz {
            if t.offset_us.abs() >= 86_400_000_000 {
                return Err(Error::value("offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24)"));
            }
        }
        DateTime::new(y as i64, m as i64, d as i64, time.0, time.1, time.2, time.3, tz)
    }

    /// datetime.strptime(s, fmt)
    pub fn strptime(s: &str, fmt: &str) -> Result<DateTime> {
        crate::pystrptime::strptime_datetime(s, fmt)
    }
}

fn format_offset(offset_us: i64, colon: bool) -> String {
    let sign = if offset_us < 0 { '-' } else { '+' };
    let mut off = offset_us.abs();
    let us = off % 1_000_000;
    off /= 1_000_000;
    let h = off / 3600;
    let m = (off % 3600) / 60;
    let sec = off % 60;
    let sepr = if colon { ":" } else { "" };
    let mut s = format!("{}{:02}{}{:02}", sign, h, sepr, m);
    if sec != 0 || us != 0 {
        s.push_str(&format!("{}{:02}", sepr, sec));
        if us != 0 {
            s.push_str(&format!(".{:06}", us));
        }
    }
    s
}

/// name of datetime.timezone(offset) without explicit name
pub fn timezone_default_name(offset_us: i64) -> String {
    if offset_us == 0 {
        return "UTC".into();
    }
    let sign = if offset_us < 0 { '-' } else { '+' };
    let mut off = offset_us.abs();
    let us = off % 1_000_000;
    off /= 1_000_000;
    let h = off / 3600;
    let m = (off % 3600) / 60;
    let sec = off % 60;
    let mut s = format!("UTC{}{:02}:{:02}", sign, h, m);
    if sec != 0 || us != 0 {
        s.push_str(&format!(":{:02}", sec));
        if us != 0 {
            s.push_str(&format!(".{:06}", us));
        }
    }
    s
}

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

fn find_isoformat_separator(s: &[u8], len: usize) -> Option<usize> {
    if len == 7 {
        return Some(7);
    }
    if s[4] == b'-' {
        if s[5] == b'W' {
            if len < 8 {
                return None;
            }
            if len > 8 && s[8] == b'-' {
                if len == 9 {
                    return None;
                }
                if len > 10 && is_digit(s[10]) {
                    return Some(8);
                }
                return Some(10);
            }
            return Some(8);
        }
        Some(10)
    } else if s[4] == b'W' {
        let mut idx = 7;
        while idx < len {
            if !is_digit(s[idx]) {
                break;
            }
            idx += 1;
        }
        if idx < 9 {
            return Some(idx);
        }
        if idx % 2 == 0 {
            Some(7)
        } else {
            Some(8)
        }
    } else {
        Some(8)
    }
}

/// parse_digits(p, n): Some((value, new_pos)) for exactly n ASCII digits
fn parse_digits(s: &[u8], pos: usize, n: usize) -> Option<(i64, usize)> {
    let mut v: i64 = 0;
    for i in 0..n {
        let c = *s.get(pos + i)?;
        if !is_digit(c) {
            return None;
        }
        v = v * 10 + (c - b'0') as i64;
    }
    Some((v, pos + n))
}

fn parse_isoformat_date(s: &[u8], len: usize) -> Option<(i32, u32, u32)> {
    // s is NUL padded by the caller's slicing semantics: use get() bounds
    let at = |i: usize| -> u8 { if i < s.len() { s[i] } else { 0 } };
    let (year, mut p) = parse_digits(s, 0, 4)?;
    let uses_sep = at(p) == b'-';
    if uses_sep {
        p += 1;
    }
    if at(p) == b'W' {
        p += 1;
        let (week, np) = parse_digits(s, p, 2)?;
        p = np;
        let day;
        if p < len {
            if uses_sep {
                if at(p) != b'-' {
                    return None;
                }
                p += 1;
            }
            let (dd, _) = parse_digits(s, p, 1)?;
            day = dd;
        } else {
            day = 1;
        }
        return isoweek_to_gregorian(year as i32, week as u32, day as u32);
    }
    let (month, np) = parse_digits(s, p, 2)?;
    p = np;
    if uses_sep {
        if at(p) != b'-' {
            return None;
        }
        p += 1;
    }
    let (day, _) = parse_digits(s, p, 2)?;
    Some((year as i32, month as u32, day as u32))
}

fn isoweek_to_gregorian(year: i32, week: u32, day: u32) -> Option<(i32, u32, u32)> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    if !(1..53).contains(&week) {
        let mut out_of_range = true;
        if week == 53 {
            let first_weekday = ymd2ord(year, 1, 1) % 7;
            if first_weekday == 4 || (first_weekday == 3 && is_leap(year)) {
                out_of_range = false;
            }
        }
        if out_of_range {
            return None;
        }
    }
    if !(1..8).contains(&day) {
        return None;
    }
    let day_offset = (week as i64 - 1) * 7 + (day as i64 - 1);
    let first_day = ymd2ord(year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    let mut week1monday = first_day - first_weekday;
    if first_weekday > 3 {
        week1monday += 7;
    }
    let (y, m, d) = ord2ymd(week1monday + day_offset);
    Some((y, m, d))
}

/// C parse_hh_mm_ss_ff: returns (rv, [h, m, s, us]) with rv 0/1, None on error
fn parse_hh_mm_ss_ff(s: &[u8], start: usize, end: usize) -> Option<(i32, [i64; 4])> {
    let at = |i: usize| -> u8 { if i < s.len() { s[i] } else { 0 } };
    let mut vals = [0i64; 4];
    let mut p = start;
    let mut has_sep = true;
    let mut i = 0;
    while i < 3 {
        let (v, np) = parse_digits(s, p, 2)?;
        vals[i] = v;
        p = np;
        let c = at(p);
        p += 1;
        if i == 0 {
            has_sep = c == b':';
        }
        if p >= end {
            return Some(((c != 0) as i32, vals));
        } else if has_sep && c == b':' {
            i += 1;
            continue;
        } else if c == b'.' || c == b',' {
            if i < 2 {
                return None;
            }
            break;
        } else if !has_sep {
            p -= 1;
        } else {
            return None;
        }
        i += 1;
    }
    let len_remains = end.saturating_sub(p);
    let to_parse = len_remains.min(6);
    let (mut us, np) = parse_digits(s, p, to_parse)?;
    p = np;
    let correction = [100000, 10000, 1000, 100, 10];
    if to_parse < 6 {
        if to_parse == 0 {
            // C: correction[-1] is undefined behaviour; parse_digits(…, 0) yields 0
            us = 0;
        } else {
            us *= correction[to_parse - 1];
        }
    }
    vals[3] = us;
    while is_digit(at(p)) {
        p += 1;
    }
    Some(((at(p) != 0) as i32, vals))
}

fn parse_isoformat_time(s: &[u8], len: usize) -> Option<((i64, i64, i64, i64), Option<Tz>)> {
    let at = |i: usize| -> u8 { if i < s.len() { s[i] } else { 0 } };
    let p_end = len;
    let mut tzpos = 0usize;
    loop {
        let c = at(tzpos);
        if c == b'Z' || c == b'+' || c == b'-' {
            break;
        }
        tzpos += 1;
        if tzpos >= p_end {
            break;
        }
    }
    let (rv, vals) = parse_hh_mm_ss_ff(s, 0, tzpos)?;
    let time = (vals[0], vals[1], vals[2], vals[3]);
    if tzpos == p_end {
        if rv == 1 {
            return None;
        }
        return Some((time, None));
    }
    if at(tzpos) == b'Z' {
        if at(tzpos + 1) != 0 {
            return None;
        }
        return Some((time, Some(Tz { offset_us: 0, name: Some("UTC".into()) })));
    }
    let sign: i64 = if at(tzpos) == b'-' { -1 } else { 1 };
    let (rv2, tzv) = parse_hh_mm_ss_ff(s, tzpos + 1, p_end)?;
    if rv2 != 0 {
        return None;
    }
    let off = sign * (tzv[0] * 3600 + tzv[1] * 60 + tzv[2]) * 1_000_000 + sign * tzv[3];
    let tz = if off == 0 { Tz { offset_us: 0, name: Some("UTC".into()) } } else { Tz { offset_us: off, name: None } };
    Some((time, Some(tz)))
}

/// CPython `time` module timezone globals (init_timezone with tm_zone/tm_gmtoff)
#[derive(Clone, Debug)]
pub struct LocalTz {
    /// time.tzname
    pub tzname: (String, String),
    /// -time.timezone (seconds east of UTC, standard time)
    pub std_offset: i64,
    /// -time.altzone
    pub dst_offset: i64,
    /// time.daylight
    pub daylight: bool,
}

#[cfg(not(windows))]
fn localtime(t: i64) -> Option<libc::tm> {
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return None;
        }
        Some(tm)
    }
}

/// localtime() of the CRT (time.localtime on Windows); fails before 1970 like CPython's
#[cfg(windows)]
fn localtime(t: i64) -> Option<libc::tm> {
    extern "C" {
        fn _localtime64_s(tm: *mut libc::tm, time: *const i64) -> libc::c_int;
    }
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if _localtime64_s(&mut tm, &t) != 0 {
            return None;
        }
        Some(tm)
    }
}

#[cfg(not(windows))]
fn tm_zone(tm: &libc::tm) -> String {
    if tm.tm_zone.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned() }
}

#[cfg(not(windows))]
pub fn local_tz() -> &'static LocalTz {
    static TZ: std::sync::OnceLock<LocalTz> = std::sync::OnceLock::new();
    TZ.get_or_init(|| {
        extern "C" {
            fn tzset();
        }
        unsafe { tzset() };
        const YEAR: i64 = (365 * 24 + 6) * 3600;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let t = (now / YEAR) * YEAR;
        let (jan, jul) = (localtime(t), localtime(t + YEAR / 2));
        let janoff = jan.map(|tm| tm.tm_gmtoff as i64).unwrap_or(0);
        let julyoff = jul.map(|tm| tm.tm_gmtoff as i64).unwrap_or(0);
        let janname = jan.map(|tm| tm_zone(&tm)).unwrap_or_default();
        let julyname = jul.map(|tm| tm_zone(&tm)).unwrap_or_default();
        if janoff < julyoff {
            // DST is reversed in the southern hemisphere
            LocalTz { tzname: (janname, julyname), std_offset: janoff, dst_offset: julyoff, daylight: true }
        } else {
            LocalTz { tzname: (julyname, janname), std_offset: julyoff, dst_offset: janoff, daylight: janoff != julyoff }
        }
    })
}

/// CPython on Windows (init_timezone, HAVE_DECL_TZNAME and MS_WINDOWS): timezone and daylight
/// from the CRT after tzset(), altzone = timezone - 3600, tzname from GetTimeZoneInformation
#[cfg(windows)]
pub fn local_tz() -> &'static LocalTz {
    #[repr(C)]
    struct SystemTime {
        w: [u16; 8],
    }
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }
    extern "C" {
        fn _tzset();
        fn _get_timezone(seconds: *mut libc::c_long) -> libc::c_int;
        fn _get_daylight(hours: *mut libc::c_int) -> libc::c_int;
    }
    extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }
    fn wide(s: &[u16]) -> String {
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end])
    }
    static TZ: std::sync::OnceLock<LocalTz> = std::sync::OnceLock::new();
    TZ.get_or_init(|| unsafe {
        _tzset();
        let mut timezone: libc::c_long = 0;
        let mut daylight: libc::c_int = 0;
        _get_timezone(&mut timezone);
        _get_daylight(&mut daylight);
        let mut info: TimeZoneInformation = std::mem::zeroed();
        GetTimeZoneInformation(&mut info);
        let timezone = timezone as i64;
        LocalTz {
            tzname: (wide(&info.standard_name), wide(&info.daylight_name)),
            std_offset: -timezone,
            dst_offset: -(timezone - 3600),
            daylight: daylight != 0,
        }
    })
}

/// time.localtime(t).tm_isdst > 0
pub fn localtime_isdst(t: i64) -> bool {
    localtime(t).map_or(false, |tm| tm.tm_isdst > 0)
}

impl LocalTz {
    /// dateutil tz.tzlocal()._naive_is_dst
    fn naive_is_dst(&self, dt: &DateTime) -> bool {
        let epoch = ymd2ord(1970, 1, 1);
        let ts = (dt.ordinal() - epoch) * 86400 + dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64;
        localtime_isdst(ts - self.std_offset)
    }

    /// dateutil tz.tzlocal()._isdst for a naive wall time with the given fold
    pub fn dateutil_isdst(&self, dt: &DateTime, fold: bool) -> bool {
        let hasdst = self.dst_offset != self.std_offset;
        if !hasdst {
            return false;
        }
        let dstval = self.naive_is_dst(dt);
        // is_ambiguous: not naive_dst and naive_dst != naive_is_dst(dt - dst_saved)
        let saved = self.dst_offset - self.std_offset;
        let shifted = add_seconds(dt, -saved);
        let ambiguous = !dstval && shifted.map_or(false, |s| dstval != self.naive_is_dst(&s));
        if ambiguous {
            return !fold;
        }
        dstval
    }
}

fn add_seconds(dt: &DateTime, secs: i64) -> Option<DateTime> {
    let total = (dt.ordinal() - 1) * 86400 + dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64 + secs;
    if total < 0 {
        return None;
    }
    let ord = total / 86400 + 1;
    if ord > ymd2ord(9999, 12, 31) {
        return None;
    }
    let rem = total % 86400;
    let (y, m, d) = ord2ymd(ord);
    Some(DateTime {
        year: y,
        month: m,
        day: d,
        hour: (rem / 3600) as u32,
        minute: ((rem % 3600) / 60) as u32,
        second: (rem % 60) as u32,
        microsecond: dt.microsecond,
        tz: dt.tz.clone(),
    })
}
