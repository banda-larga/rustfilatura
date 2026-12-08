//! Port of CPython 3.12 `_strptime` (C locale) for datetime.strptime.

use crate::errors::{Error, Result};
use crate::pydatetime::{ord2ymd, ymd2ord, DateTime, Tz};
use crate::pyre::{self, Regex};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const A_WEEKDAY: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const F_WEEKDAY: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const A_MONTH: [&str; 13] = ["", "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const F_MONTH: [&str; 13] = [
    "", "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november",
    "december",
];

/// LocaleTime.timezone: (no_saving, has_saving) name sets
fn local_tznames() -> (Vec<String>, Vec<String>) {
    let lt = crate::pydatetime::local_tz();
    let mut std_names = vec!["utc".to_string(), "gmt".to_string()];
    let n0 = crate::pystr::lower(&lt.tzname.0);
    if !std_names.contains(&n0) {
        std_names.push(n0);
    }
    let dst_names = if lt.daylight { vec![crate::pystr::lower(&lt.tzname.1)] } else { vec![] };
    (std_names, dst_names)
}

fn seq_to_re(items: &[&str], directive: &str) -> String {
    let mut v: Vec<&str> = items.to_vec();
    v.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()));
    if v.iter().all(|s| s.is_empty()) {
        return String::new();
    }
    let alts: Vec<String> = v.iter().map(|s| pyre::escape(s)).collect();
    format!("(?P<{}>{})", directive, alts.join("|"))
}

fn directive_re(d: &str) -> Option<String> {
    Some(match d {
        "d" => r"(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])".into(),
        "f" => r"(?P<f>[0-9]{1,6})".into(),
        "H" => r"(?P<H>2[0-3]|[0-1]\d|\d)".into(),
        "I" => r"(?P<I>1[0-2]|0[1-9]|[1-9]| [1-9])".into(),
        "G" => r"(?P<G>\d\d\d\d)".into(),
        "j" => r"(?P<j>36[0-6]|3[0-5]\d|[1-2]\d\d|0[1-9]\d|00[1-9]|[1-9]\d|0[1-9]|[1-9])".into(),
        "m" => r"(?P<m>1[0-2]|0[1-9]|[1-9])".into(),
        "M" => r"(?P<M>[0-5]\d|\d)".into(),
        "S" => r"(?P<S>6[0-1]|[0-5]\d|\d)".into(),
        "U" => r"(?P<U>5[0-3]|[0-4]\d|\d)".into(),
        "W" => r"(?P<W>5[0-3]|[0-4]\d|\d)".into(),
        "w" => r"(?P<w>[0-6])".into(),
        "u" => r"(?P<u>[1-7])".into(),
        "V" => r"(?P<V>5[0-3]|0[1-9]|[1-4]\d|\d)".into(),
        "y" => r"(?P<y>\d\d)".into(),
        "Y" => r"(?P<Y>\d\d\d\d)".into(),
        "z" => r"(?P<z>[+-]\d\d:?[0-5]\d(:?[0-5]\d(\.\d{1,6})?)?|(?-i:Z))".into(),
        "A" => seq_to_re(&F_WEEKDAY, "A"),
        "a" => seq_to_re(&A_WEEKDAY, "a"),
        "B" => seq_to_re(&F_MONTH[1..], "B"),
        "b" => seq_to_re(&A_MONTH[1..], "b"),
        "p" => seq_to_re(&["am", "pm"], "p"),
        "Z" => {
            let (s, d) = local_tznames();
            let all: Vec<String> = s.into_iter().chain(d).collect();
            let refs: Vec<&str> = all.iter().map(|x| x.as_str()).collect();
            seq_to_re(&refs, "Z")
        }
        "%" => "%".into(),
        "Od" | "Om" | "Oy" | "OH" | "OI" | "OM" | "OS" => {
            format!(r"(?P<{}>\d\d|\d| \d)", &d[1..])
        }
        "Ow" => r"(?P<w>\d)".into(),
        "X" => pattern("%H:%M:%S").ok()?,
        "x" => pattern("%m/%d/%y").ok()?,
        "c" => pattern("%a %b %d %H:%M:%S %Y").ok()?,
        _ => return None,
    })
}

/// TimeRE.pattern(format)
fn pattern(format: &str) -> Result<String> {
    // escape regex syntax characters
    let mut esc = String::new();
    for c in format.chars() {
        if "\\.^$*+?(){}[]|".contains(c) {
            esc.push('\\');
        }
        esc.push(c);
    }
    // whitespace runs -> \s+
    let ws = pyre::Regex::cached(r"\s+", 0)?;
    let esc = ws.sub("\\\\s+", &esc, 0);
    let esc = esc.replace('\'', "['\u{2bc}]");
    // directives
    let chars: Vec<char> = esc.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if i + 1 >= chars.len() {
                return Err(Error::value(format!("stray % in format '{}'", format)));
            }
            let mut d = chars[i + 1].to_string();
            let mut consumed = 2;
            if chars[i + 1] == 'O' && i + 2 < chars.len() {
                d.push(chars[i + 2]);
                consumed = 3;
            }
            match directive_re(&d) {
                Some(r) => out.push_str(&r),
                None => {
                    let bad = if d == "\\" { "%".to_string() } else { d };
                    return Err(Error::value(format!("'{}' is a bad directive in format '{}'", bad, format)));
                }
            }
            i += consumed;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    Ok(out)
}

static CACHE: LazyLock<Mutex<HashMap<String, Arc<Regex>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn compiled(format: &str) -> Result<Arc<Regex>> {
    if let Some(r) = CACHE.lock().unwrap().get(format) {
        return Ok(r.clone());
    }
    let p = pattern(format)?;
    let r = Arc::new(Regex::with_flags(&p, pyre::I)?);
    CACHE.lock().unwrap().insert(format.to_string(), r.clone());
    Ok(r)
}

fn pyint(s: &str) -> Result<i64> {
    crate::pystr::py_int(s).ok_or_else(|| Error::value(format!("invalid literal for int() with base 10: {:?}", s)))
}

/// Result of CPython `_strptime._strptime` (the time tuple fields that matter)
#[derive(Clone, Debug)]
pub struct Raw {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    pub julian: i64,
    pub tzname: Option<String>,
    pub gmtoff: Option<i64>,
    pub fraction: i64,
    pub gmtoff_fraction: i64,
}

/// datetime.strptime(data_string, format)
pub fn strptime_datetime(data_string: &str, format: &str) -> Result<DateTime> {
    let r = strptime_raw(data_string, format)?;
    let tz = r.gmtoff.map(|off| {
        let us = off * 1_000_000 + r.gmtoff_fraction;
        Tz { offset_us: us, name: r.tzname.clone().filter(|n| !n.is_empty()) }
    });
    if let Some(t) = &tz {
        if t.offset_us.abs() >= 86_400_000_000 {
            return Err(Error::value("offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24)."));
        }
    }
    DateTime::new(r.year, r.month, r.day, r.hour, r.minute, r.second, r.fraction, tz)
}

/// CPython `_strptime._strptime(data_string, format)`
pub fn strptime_raw(data_string: &str, format: &str) -> Result<Raw> {
    let re = compiled(format)?;
    let found = re
        .match_(data_string)
        .ok_or_else(|| Error::value(format!("time data {:?} does not match format {:?}", data_string, format)))?;
    if found.end() != data_string.len() {
        return Err(Error::value(format!("unconverted data remains: {}", &data_string[found.end()..])));
    }
    let g = |k: &str| found.name(k);
    let mut year: Option<i64> = None;
    let mut iso_year: Option<i64> = None;
    let (mut month, mut day) = (1i64, 1i64);
    let (mut hour, mut minute, mut second, mut fraction) = (0i64, 0i64, 0i64, 0i64);
    let mut gmtoff: Option<i64> = None;
    let mut gmtoff_fraction = 0i64;
    let mut iso_week: Option<i64> = None;
    let mut week_of_year: Option<i64> = None;
    let mut week_of_year_start: Option<i64> = None;
    let mut weekday: Option<i64> = None;
    let mut julian: Option<i64> = None;
    // groupdict() order follows group numbering in the pattern; process like Python
    let names: Vec<&str> = ["y", "Y", "G", "m", "B", "b", "d", "H", "I", "M", "S", "f", "A", "a", "w", "u", "j", "U", "W", "V", "z", "Z", "p"]
        .into_iter()
        .collect();
    // Python iterates found_dict.keys() in pattern order; only key presence matters except
    // for 'I' (reads 'p'), so the processing order is irrelevant for the result.
    for key in names {
        let v = match g(key) {
            None => {
                // groups that exist but did not match have value None: Python would crash on
                // int(None); patterns built here always match all their groups
                continue;
            }
            Some(v) => v,
        };
        match key {
            "y" => {
                let y = pyint(v)?;
                year = Some(if y <= 68 { y + 2000 } else { y + 1900 });
            }
            "Y" => year = Some(pyint(v)?),
            "G" => iso_year = Some(pyint(v)?),
            "m" => month = pyint(v)?,
            "B" => month = F_MONTH.iter().position(|m| *m == crate::pystr::lower(v)).unwrap() as i64,
            "b" => month = A_MONTH.iter().position(|m| *m == crate::pystr::lower(v)).unwrap() as i64,
            "d" => day = pyint(v)?,
            "H" => hour = pyint(v)?,
            "I" => {
                hour = pyint(v)?;
                let ampm = crate::pystr::lower(g("p").unwrap_or(""));
                if ampm.is_empty() || ampm == "am" {
                    if hour == 12 {
                        hour = 0;
                    }
                } else if ampm == "pm" && hour != 12 {
                    hour += 12;
                }
            }
            "M" => minute = pyint(v)?,
            "S" => second = pyint(v)?,
            "f" => {
                let mut s = v.to_string();
                while s.chars().count() < 6 {
                    s.push('0');
                }
                fraction = pyint(&s)?;
            }
            "A" => weekday = Some(F_WEEKDAY.iter().position(|m| *m == crate::pystr::lower(v)).unwrap() as i64),
            "a" => weekday = Some(A_WEEKDAY.iter().position(|m| *m == crate::pystr::lower(v)).unwrap() as i64),
            "w" => {
                let w = pyint(v)?;
                weekday = Some(if w == 0 { 6 } else { w - 1 });
            }
            "u" => weekday = Some(pyint(v)? - 1),
            "j" => julian = Some(pyint(v)?),
            "U" | "W" => {
                week_of_year = Some(pyint(v)?);
                week_of_year_start = Some(if key == "U" { 6 } else { 0 });
            }
            "V" => iso_week = Some(pyint(v)?),
            "z" => {
                if v == "Z" {
                    gmtoff = Some(0);
                } else {
                    let mut z: Vec<char> = v.chars().collect();
                    if z.len() > 3 && z[3] == ':' {
                        z.remove(3);
                        if z.len() > 5 {
                            if z[5] != ':' {
                                return Err(Error::value(format!("Inconsistent use of : in {}", v)));
                            }
                            z.remove(5);
                        }
                    }
                    let zs: String = z.iter().collect();
                    let sub = |a: usize, b: usize| -> String { zs.chars().skip(a).take(b - a).collect() };
                    let hours = pyint(&sub(1, 3))?;
                    let minutes = pyint(&sub(3, 5))?;
                    let secs_s = sub(5, 7);
                    let seconds = if secs_s.is_empty() { 0 } else { pyint(&secs_s)? };
                    let mut off = hours * 3600 + minutes * 60 + seconds;
                    let rem: String = zs.chars().skip(8).collect();
                    let mut remp = rem.clone();
                    while remp.chars().count() < 6 {
                        remp.push('0');
                    }
                    let mut frac = pyint(&remp)?;
                    if zs.starts_with('-') {
                        off = -off;
                        frac = -frac;
                    }
                    gmtoff = Some(off);
                    gmtoff_fraction = frac;
                }
            }
            _ => {}
        }
    }
    if iso_year.is_some() {
        if julian.is_some() {
            return Err(Error::value("Day of the year directive '%j' is not compatible with ISO year directive '%G'. Use '%Y' instead."));
        } else if iso_week.is_none() || weekday.is_none() {
            return Err(Error::value("ISO year directive '%G' must be used with the ISO week directive '%V' and a weekday directive ('%A', '%a', '%w', or '%u')."));
        }
    } else if iso_week.is_some() {
        if year.is_none() || weekday.is_none() {
            return Err(Error::value("ISO week directive '%V' must be used with the ISO year directive '%G' and a weekday directive ('%A', '%a', '%w', or '%u')."));
        } else {
            return Err(Error::value("ISO week directive '%V' is incompatible with the year directive '%Y'. Use the ISO year '%G' instead."));
        }
    }
    let mut leap_year_fix = false;
    let mut year = match year {
        Some(y) => y,
        None => {
            if month == 2 && day == 29 {
                leap_year_fix = true;
                1904
            } else {
                1900
            }
        }
    };
    if julian.is_none() {
        if let Some(wd) = weekday {
            if let Some(woy) = week_of_year {
                let week_starts_mon = week_of_year_start == Some(0);
                let first_weekday = DateTime::ymd(year, 1, 1)?.weekday() as i64;
                let wd2 = if week_starts_mon { wd } else { (wd + 1) % 7 };
                let fw2 = if week_starts_mon { first_weekday } else { (first_weekday + 1) % 7 };
                let week_0_length = (7 - fw2) % 7;
                julian = Some(if woy == 0 { 1 + wd2 - fw2 } else { 1 + week_0_length + 7 * (woy - 1) + wd2 });
            } else if let (Some(iy), Some(iw)) = (iso_year, iso_week) {
                // date.fromisocalendar
                let dt = DateTime::fromisoformat(&format!("{:04}-W{:02}-{}", iy, iw, wd + 1))?;
                year = dt.year as i64;
                month = dt.month as i64;
                day = dt.day as i64;
            }
            if let Some(j) = julian {
                if j <= 0 {
                    year -= 1;
                    let yday = if crate::pydatetime::is_leap(year as i32) { 366 } else { 365 };
                    julian = Some(j + yday);
                }
            }
        }
    }
    let julian = match julian {
        None => {
            // datetime_date(year, month, day) validates the date
            DateTime::ymd(year, month, day)?;
            ymd2ord(year as i32, month as u32, day as u32) - ymd2ord(year as i32, 1, 1) + 1
        }
        Some(j) => {
            let base = ymd2ord(year as i32, 1, 1);
            let ord = j - 1 + base;
            if !(1..=3_652_059).contains(&ord) {
                return Err(Error::value(format!("ordinal must be in 1..3652059")));
            }
            let (y, m, d) = ord2ymd(ord);
            year = y as i64;
            month = m as i64;
            day = d as i64;
            j
        }
    };
    if leap_year_fix {
        year = 1900;
    }
    Ok(Raw {
        year,
        month,
        day,
        hour,
        minute,
        second,
        julian,
        tzname: g("Z").map(|s| s.to_string()),
        gmtoff,
        fraction,
        gmtoff_fraction,
    })
}
