//! Port of `dateutil.parser.parse(timestr, fuzzy=False)` (python-dateutil 4.0.0) with the
//! default `parserinfo`, no tzinfos, and a default of "today at midnight".

use crate::errors::{Error, ErrorKind, Result};
use crate::pydatetime::{DateTime, Tz};
use crate::pystr;

// --------------------------------------------------------------------------------------
// minimal exact decimal for the numeric tokens (Decimal(value_repr))

#[derive(Clone, Debug)]
struct Dec {
    /// integer part, saturated
    int: i128,
    /// fractional digits (trailing zeros removed), at most 36 kept
    frac: String,
}

const SAT: i128 = i128::MAX / 4;

impl Dec {
    /// Decimal(s) for finite values; Err for invalid or non-finite input
    fn parse(s: &str) -> Result<Dec> {
        let err = || Error::value(format!("Could not convert {} to decimal", s));
        let t = pystr::strip(s);
        let chars: Vec<char> = t.chars().collect();
        let mut i = 0;
        if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
            // tokens never carry a sign; keep strictness simple
            if chars[i] == '-' {
                return Err(err());
            }
            i += 1;
        }
        let mut digits_int = String::new();
        let mut digits_frac = String::new();
        let mut seen_digit = false;
        let mut prev_digit = false;
        // integer digits with single underscores between digits
        while i < chars.len() {
            let c = chars[i];
            if let Some(d) = pystr::decimal_value(c) {
                digits_int.push(char::from_digit(d, 10).unwrap());
                seen_digit = true;
                prev_digit = true;
            } else if c == '_' && prev_digit && i + 1 < chars.len() && pystr::decimal_value(chars[i + 1]).is_some() {
                prev_digit = false;
            } else {
                break;
            }
            i += 1;
        }
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            prev_digit = false;
            while i < chars.len() {
                let c = chars[i];
                if let Some(d) = pystr::decimal_value(c) {
                    digits_frac.push(char::from_digit(d, 10).unwrap());
                    seen_digit = true;
                    prev_digit = true;
                } else if c == '_' && prev_digit && i + 1 < chars.len() && pystr::decimal_value(chars[i + 1]).is_some() {
                    prev_digit = false;
                } else {
                    break;
                }
                i += 1;
            }
        }
        if !seen_digit {
            return Err(err());
        }
        let mut exp: i64 = 0;
        if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
            i += 1;
            let mut neg = false;
            if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                neg = chars[i] == '-';
                i += 1;
            }
            let mut any = false;
            let mut prev = false;
            while i < chars.len() {
                let c = chars[i];
                if let Some(d) = pystr::decimal_value(c) {
                    exp = exp.saturating_mul(10).saturating_add(d as i64);
                    any = true;
                    prev = true;
                } else if c == '_' && prev && i + 1 < chars.len() && pystr::decimal_value(chars[i + 1]).is_some() {
                    prev = false;
                } else {
                    break;
                }
                i += 1;
            }
            if !any {
                return Err(err());
            }
            if neg {
                exp = -exp;
            }
        }
        if i != chars.len() {
            return Err(err());
        }
        // shift by exponent
        let mut all = digits_int.clone();
        all.push_str(&digits_frac);
        let point = digits_int.len() as i64 + exp; // position of the decimal point in `all`
        let (ip, fp): (String, String) = if point <= 0 {
            (String::new(), "0".repeat((-point).min(64) as usize) + &all)
        } else if point as usize >= all.len() {
            let zeros = (point as usize - all.len()).min(64);
            (all.clone() + &"0".repeat(zeros), String::new())
        } else {
            (all[..point as usize].to_string(), all[point as usize..].to_string())
        };
        let ip = ip.trim_start_matches('0');
        let int = if ip.len() > 30 { SAT } else if ip.is_empty() { 0 } else { ip.parse::<i128>().unwrap_or(SAT) };
        let mut frac = fp.trim_end_matches('0').to_string();
        frac.truncate(36);
        Ok(Dec { int, frac })
    }

    fn has_frac(&self) -> bool {
        !self.frac.is_empty()
    }

    /// int(value)
    fn trunc(&self) -> i128 {
        self.int
    }

    /// int(60 * (value % 1))
    fn sixty_frac(&self) -> i128 {
        if self.frac.is_empty() {
            return 0;
        }
        let n = self.frac.len().min(36);
        let num: u128 = self.frac[..n].parse().unwrap_or(0);
        // 60 * num / 10^n, with num < 10^36 -> 60*num < 6e37 fits u128
        let den = 10u128.pow(n as u32);
        ((60 * num) / den) as i128
    }

    /// comparisons with integers (exact)
    fn gt(&self, n: i128) -> bool {
        self.int > n || (self.int == n && self.has_frac())
    }
    fn ge(&self, n: i128) -> bool {
        self.int >= n
    }
    fn lt(&self, n: i128) -> bool {
        self.int < n
    }
    fn le(&self, n: i128) -> bool {
        self.int < n || (self.int == n && !self.has_frac())
    }
}

/// Python float(s) succeeds
fn py_float_ok(s: &str) -> bool {
    let low = pystr::lower(pystr::strip(s));
    let t = low.trim_start_matches(['+', '-']);
    if matches!(t, "inf" | "infinity" | "nan") {
        return true;
    }
    // finite float() literals follow the same grammar as Decimal() for unsigned tokens
    Dec::parse(s).is_ok()
}

// --------------------------------------------------------------------------------------
// _timelex

fn timelex_split(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().filter(|c| *c != '\0').collect();
    let mut pos = 0;
    let mut charstack: Vec<char> = Vec::new();
    let mut tokenstack: Vec<String> = Vec::new();
    let mut out = Vec::new();
    let mut eof = false;
    let isword = |c: char| pystr::is_alpha_c(c);
    let isnum = |c: char| pystr::is_digit_c(c);
    loop {
        // get_token
        if !tokenstack.is_empty() {
            out.push(tokenstack.remove(0));
            continue;
        }
        if eof {
            break;
        }
        let mut seenletters = false;
        let mut token: Option<String> = None;
        let mut state: Option<&str> = None;
        while !eof {
            let nextchar = if !charstack.is_empty() {
                Some(charstack.remove(0))
            } else if pos < chars.len() {
                pos += 1;
                Some(chars[pos - 1])
            } else {
                None
            };
            let nextchar = match nextchar {
                None => {
                    eof = true;
                    break;
                }
                Some(c) => c,
            };
            match state {
                None => {
                    token = Some(nextchar.to_string());
                    if isword(nextchar) {
                        state = Some("a");
                    } else if isnum(nextchar) {
                        state = Some("0");
                    } else if pystr::is_space(nextchar) {
                        token = Some(" ".to_string());
                        break;
                    } else {
                        break;
                    }
                }
                Some("a") => {
                    seenletters = true;
                    let t = token.as_mut().unwrap();
                    if isword(nextchar) {
                        t.push(nextchar);
                    } else if nextchar == '.' {
                        t.push(nextchar);
                        state = Some("a.");
                    } else {
                        charstack.push(nextchar);
                        break;
                    }
                }
                Some("0") => {
                    let t = token.as_mut().unwrap();
                    if isnum(nextchar) {
                        t.push(nextchar);
                    } else if nextchar == '.' || (nextchar == ',' && t.chars().count() >= 2) {
                        t.push(nextchar);
                        state = Some("0.");
                    } else {
                        charstack.push(nextchar);
                        break;
                    }
                }
                Some("a.") => {
                    seenletters = true;
                    let t = token.as_mut().unwrap();
                    if nextchar == '.' || isword(nextchar) {
                        t.push(nextchar);
                    } else if isnum(nextchar) && t.ends_with('.') {
                        t.push(nextchar);
                        state = Some("0.");
                    } else {
                        charstack.push(nextchar);
                        break;
                    }
                }
                Some("0.") => {
                    let t = token.as_mut().unwrap();
                    if nextchar == '.' || isnum(nextchar) {
                        t.push(nextchar);
                    } else if isword(nextchar) && t.ends_with('.') {
                        t.push(nextchar);
                        state = Some("a.");
                    } else {
                        charstack.push(nextchar);
                        break;
                    }
                }
                _ => unreachable!(),
            }
        }
        let mut tok = match token {
            None => break,
            Some(t) => t,
        };
        if matches!(state, Some("a.") | Some("0."))
            && (seenletters || tok.matches('.').count() > 1 || tok.ends_with('.') || tok.ends_with(','))
        {
            // _split_decimal = re.compile("([.,])"); l = split(token)
            let mut parts: Vec<String> = Vec::new();
            let mut cur = String::new();
            for c in tok.chars() {
                if c == '.' || c == ',' {
                    parts.push(std::mem::take(&mut cur));
                    parts.push(c.to_string());
                } else {
                    cur.push(c);
                }
            }
            parts.push(cur);
            tok = parts[0].clone();
            for p in parts.into_iter().skip(1) {
                if !p.is_empty() {
                    tokenstack.push(p);
                }
            }
        }
        if state == Some("0.") && !tok.contains('.') {
            tok = tok.replace(',', ".");
        }
        out.push(tok);
    }
    out
}

// --------------------------------------------------------------------------------------
// parserinfo

const JUMP: [&str; 18] = [" ", ".", ",", ";", "-", "/", "'", "at", "on", "and", "ad", "m", "t", "of", "st", "nd", "rd", "th"];

fn jump(name: &str) -> bool {
    JUMP.contains(&pystr::lower(name).as_str())
}

fn weekday(name: &str) -> Option<u32> {
    const W: [(&str, &str); 7] = [
        ("mon", "monday"),
        ("tue", "tuesday"),
        ("wed", "wednesday"),
        ("thu", "thursday"),
        ("fri", "friday"),
        ("sat", "saturday"),
        ("sun", "sunday"),
    ];
    let l = pystr::lower(name);
    W.iter().position(|(a, b)| *a == l || *b == l).map(|p| p as u32)
}

fn month(name: &str) -> Option<i128> {
    const M: [&[&str]; 12] = [
        &["jan", "january"],
        &["feb", "february"],
        &["mar", "march"],
        &["apr", "april"],
        &["may"],
        &["jun", "june"],
        &["jul", "july"],
        &["aug", "august"],
        &["sep", "sept", "september"],
        &["oct", "october"],
        &["nov", "november"],
        &["dec", "december"],
    ];
    let l = pystr::lower(name);
    M.iter().position(|v| v.contains(&l.as_str())).map(|p| p as i128 + 1)
}

fn hms(name: &str) -> Option<u32> {
    match pystr::lower(name).as_str() {
        "h" | "hour" | "hours" => Some(0),
        "m" | "minute" | "minutes" => Some(1),
        "s" | "second" | "seconds" => Some(2),
        _ => None,
    }
}

fn ampm(name: &str) -> Option<u32> {
    match pystr::lower(name).as_str() {
        "am" | "a" => Some(0),
        "pm" | "p" => Some(1),
        _ => None,
    }
}

fn pertain(name: &str) -> bool {
    pystr::lower(name) == "of"
}

fn utczone(name: &str) -> bool {
    matches!(pystr::lower(name).as_str(), "utc" | "gmt" | "z")
}

const UTCZONE: [&str; 4] = ["UTC", "GMT", "Z", "z"];

/// parserinfo.tzoffset: `name in self._utczone` checks the lowercased keys
fn tzoffset(name: &str) -> Option<i64> {
    if matches!(name, "utc" | "gmt" | "z") {
        Some(0)
    } else {
        None
    }
}

fn this_year() -> i128 {
    DateTime::now_local().year as i128
}

fn convertyear(year: i128, century_specified: bool) -> i128 {
    let cur = this_year();
    let century = cur / 100 * 100;
    let mut year = year;
    if year < 100 && !century_specified {
        year += century;
        if year >= cur + 50 {
            year -= 100;
        } else if year < cur - 50 {
            year += 100;
        }
    }
    year
}

// --------------------------------------------------------------------------------------
// _ymd

#[derive(Default)]
struct Ymd {
    vals: Vec<i128>,
    century_specified: bool,
    dstridx: Option<usize>,
    mstridx: Option<usize>,
    ystridx: Option<usize>,
}

enum YVal<'a> {
    Str(&'a str),
    Num(&'a Dec),
    Int(i128),
}

fn monthrange_days(year: i128, month: i128) -> i128 {
    // calendar.monthrange(year, month)[1]; years outside 1..9999 are fine for isleap
    let leap = (year % 4 == 0) && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Ymd {
    fn len(&self) -> usize {
        self.vals.len()
    }

    fn could_be_day(&self, value: &Dec) -> bool {
        if self.dstridx.is_some() {
            false
        } else if self.mstridx.is_none() {
            value.ge(1) && value.le(31)
        } else if self.ystridx.is_none() {
            let m = self.vals[self.mstridx.unwrap()];
            value.ge(1) && value.le(monthrange_days(2000, m))
        } else {
            let m = self.vals[self.mstridx.unwrap()];
            let y = self.vals[self.ystridx.unwrap()];
            value.ge(1) && value.le(monthrange_days(y, m))
        }
    }

    fn append(&mut self, val: YVal, label: Option<char>) -> Result<()> {
        let mut label = label;
        let iv: i128 = match val {
            YVal::Str(s) => {
                if pystr::isdigit(s) && s.chars().count() > 2 {
                    self.century_specified = true;
                    if !matches!(label, None | Some('Y')) {
                        return Err(Error::value("label"));
                    }
                    label = Some('Y');
                }
                py_int_big(s)?
            }
            YVal::Num(d) => {
                if d.gt(100) {
                    self.century_specified = true;
                    if !matches!(label, None | Some('Y')) {
                        return Err(Error::value("label"));
                    }
                    label = Some('Y');
                }
                d.trunc()
            }
            YVal::Int(i) => {
                if i > 100 {
                    self.century_specified = true;
                    if !matches!(label, None | Some('Y')) {
                        return Err(Error::value("label"));
                    }
                    label = Some('Y');
                }
                i
            }
        };
        self.vals.push(iv);
        let idx = self.vals.len() - 1;
        match label {
            Some('M') => {
                if self.mstridx.is_some() {
                    return Err(Error::value("Month is already set"));
                }
                self.mstridx = Some(idx);
            }
            Some('D') => {
                if self.dstridx.is_some() {
                    return Err(Error::value("Day is already set"));
                }
                self.dstridx = Some(idx);
            }
            Some('Y') => {
                if self.ystridx.is_some() {
                    return Err(Error::value("Year is already set"));
                }
                self.ystridx = Some(idx);
            }
            _ => {}
        }
        Ok(())
    }

    fn resolve_ymd(&self, yearfirst: bool, dayfirst: bool) -> Result<(Option<i128>, Option<i128>, Option<i128>)> {
        let len_ymd = self.len();
        let mut strids: Vec<(char, usize)> = Vec::new();
        for (k, v) in [('y', self.ystridx), ('m', self.mstridx), ('d', self.dstridx)] {
            if let Some(v) = v {
                strids.push((k, v));
            }
        }
        if (len_ymd == strids.len() && !strids.is_empty()) || (len_ymd == 3 && strids.len() == 2) {
            // _resolve_from_stridxs
            if len_ymd == 3 && strids.len() == 2 {
                let used: Vec<usize> = strids.iter().map(|x| x.1).collect();
                let missing = (0..3).find(|x| !used.contains(x)).unwrap();
                let key = ['y', 'm', 'd'].into_iter().find(|k| !strids.iter().any(|s| s.0 == *k)).unwrap();
                strids.push((key, missing));
            }
            let get = |k: char| strids.iter().find(|s| s.0 == k).map(|s| self.vals[s.1]);
            return Ok((get('y'), get('m'), get('d')));
        }
        let (mut year, mut month, mut day) = (None, None, None);
        let s = &self.vals;
        let mstridx = self.mstridx;
        if len_ymd > 3 {
            return Err(Error::value("More than three YMD values"));
        } else if len_ymd == 1 || (mstridx.is_some() && len_ymd == 2) {
            let other;
            if let Some(mi) = mstridx {
                month = Some(s[mi]);
                // self[mstridx - 1]: index -1 wraps to the last element
                let oi = if mi == 0 { len_ymd - 1 } else { mi - 1 };
                other = s[oi];
            } else {
                other = s[0];
            }
            if len_ymd > 1 || mstridx.is_none() {
                if other > 31 {
                    year = Some(other);
                } else {
                    day = Some(other);
                }
            }
        } else if len_ymd == 2 {
            if s[0] > 31 {
                year = Some(s[0]);
                month = Some(s[1]);
            } else if s[1] > 31 {
                month = Some(s[0]);
                year = Some(s[1]);
            } else if dayfirst && s[1] <= 12 {
                day = Some(s[0]);
                month = Some(s[1]);
            } else {
                month = Some(s[0]);
                day = Some(s[1]);
            }
        } else if len_ymd == 3 {
            match mstridx {
                Some(0) => {
                    if s[1] > 31 {
                        month = Some(s[0]);
                        year = Some(s[1]);
                        day = Some(s[2]);
                    } else {
                        month = Some(s[0]);
                        day = Some(s[1]);
                        year = Some(s[2]);
                    }
                }
                Some(1) => {
                    if s[0] > 31 || (yearfirst && s[2] <= 31) {
                        year = Some(s[0]);
                        month = Some(s[1]);
                        day = Some(s[2]);
                    } else {
                        day = Some(s[0]);
                        month = Some(s[1]);
                        year = Some(s[2]);
                    }
                }
                Some(2) => {
                    if s[1] > 31 {
                        day = Some(s[0]);
                        year = Some(s[1]);
                        month = Some(s[2]);
                    } else {
                        year = Some(s[0]);
                        day = Some(s[1]);
                        month = Some(s[2]);
                    }
                }
                _ => {
                    if s[0] > 31 || self.ystridx == Some(0) || (yearfirst && s[1] <= 12 && s[2] <= 31) {
                        if dayfirst && s[2] <= 12 {
                            year = Some(s[0]);
                            day = Some(s[1]);
                            month = Some(s[2]);
                        } else {
                            year = Some(s[0]);
                            month = Some(s[1]);
                            day = Some(s[2]);
                        }
                    } else if s[0] > 12 || (dayfirst && s[1] <= 12) {
                        day = Some(s[0]);
                        month = Some(s[1]);
                        year = Some(s[2]);
                    } else {
                        month = Some(s[0]);
                        day = Some(s[1]);
                        year = Some(s[2]);
                    }
                }
            }
        }
        Ok((year, month, day))
    }
}

/// int(str) with Python semantics, saturating huge values
fn py_int_big(s: &str) -> Result<i128> {
    let t = pystr::strip(s);
    let mut digits = String::new();
    let mut prev = false;
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    let mut neg = false;
    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
        neg = chars[i] == '-';
        i += 1;
    }
    let start = i;
    while i < chars.len() {
        let c = chars[i];
        if let Some(d) = pystr::decimal_value(c) {
            digits.push(char::from_digit(d, 10).unwrap());
            prev = true;
        } else if c == '_' && prev && i > start && i + 1 < chars.len() && pystr::decimal_value(chars[i + 1]).is_some() {
            prev = false;
        } else {
            return Err(Error::value(format!("invalid literal for int() with base 10: {:?}", s)));
        }
        i += 1;
    }
    if digits.is_empty() {
        return Err(Error::value(format!("invalid literal for int() with base 10: {:?}", s)));
    }
    let d = digits.trim_start_matches('0');
    let v = if d.len() > 30 { SAT } else if d.is_empty() { 0 } else { d.parse::<i128>().unwrap() };
    Ok(if neg { -v } else { v })
}

// --------------------------------------------------------------------------------------
// parser._parse

#[derive(Default, Debug)]
struct Res {
    year: Option<i128>,
    month: Option<i128>,
    day: Option<i128>,
    weekday: Option<u32>,
    hour: Option<i128>,
    minute: Option<i128>,
    second: Option<i128>,
    microsecond: Option<i128>,
    tzname: Option<String>,
    tzoffset: Option<i64>,
    ampm: Option<u32>,
    century_specified: bool,
}

impl Res {
    fn len(&self) -> usize {
        [
            self.year.is_some(),
            self.month.is_some(),
            self.day.is_some(),
            self.weekday.is_some(),
            self.hour.is_some(),
            self.minute.is_some(),
            self.second.is_some(),
            self.microsecond.is_some(),
            self.tzname.is_some(),
            self.tzoffset.is_some(),
            self.ampm.is_some(),
        ]
        .iter()
        .filter(|b| **b)
        .count()
    }
}

/// Error kinds inside _parse that are caught: IndexError, ValueError
enum PErr {
    Caught,
    Other(Error),
}

impl From<Error> for PErr {
    fn from(e: Error) -> Self {
        match e.kind {
            ErrorKind::Value | ErrorKind::JsonDecode | ErrorKind::UnicodeEncode | ErrorKind::Index => PErr::Caught,
            _ => PErr::Other(e),
        }
    }
}

fn idx_err() -> PErr {
    PErr::Caught
}

fn tok(l: &[String], i: usize) -> std::result::Result<&str, PErr> {
    l.get(i).map(|s| s.as_str()).ok_or_else(idx_err)
}

fn parsems(value: &str) -> std::result::Result<(i128, i128), PErr> {
    if !value.contains('.') {
        return Ok((py_int_big(value)?, 0));
    }
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() != 2 {
        return Err(PErr::Caught);
    }
    let i = py_int_big(parts[0])?;
    let mut f: String = parts[1].to_string();
    while f.chars().count() < 6 {
        f.push('0');
    }
    let f: String = f.chars().take(6).collect();
    Ok((i, py_int_big(&f)?))
}

fn parse_min_sec(value: &Dec) -> (i128, Option<i128>) {
    let minute = value.trunc();
    let second = if value.has_frac() { Some(value.sixty_frac()) } else { None };
    (minute, second)
}

fn adjust_ampm(hour: i128, ampm: u32) -> i128 {
    if hour < 12 && ampm == 1 {
        hour + 12
    } else if hour == 12 && ampm == 0 {
        0
    } else {
        hour
    }
}

fn could_be_tzname(hour: Option<i128>, tzname: &Option<String>, tzoff: Option<i64>, token: &str) -> bool {
    hour.is_some()
        && tzname.is_none()
        && tzoff.is_none()
        && token.chars().count() <= 5
        && (token.chars().all(|c| c.is_ascii_uppercase()) || UTCZONE.contains(&token))
}

fn find_hms_idx(idx: usize, tokens: &[String], allow_jump: bool) -> Option<usize> {
    let len_l = tokens.len();
    if idx + 1 < len_l && hms(&tokens[idx + 1]).is_some() {
        Some(idx + 1)
    } else if allow_jump && idx + 2 < len_l && tokens[idx + 1] == " " && hms(&tokens[idx + 2]).is_some() {
        Some(idx + 2)
    } else if idx > 0 && hms(&tokens[idx - 1]).is_some() {
        Some(idx - 1)
    } else if 1 < idx && idx == len_l - 1 && tokens[idx - 1] == " " && hms(&tokens[idx - 2]).is_some() {
        Some(idx - 2)
    } else {
        None
    }
}

fn parse_numeric_token(tokens: &[String], idx: usize, ymd: &mut Ymd, res: &mut Res) -> std::result::Result<usize, PErr> {
    let mut idx = idx;
    let value_repr = tokens[idx].as_str();
    let value = Dec::parse(value_repr).map_err(|_| PErr::Caught)?;
    let len_li = value_repr.chars().count();
    let len_l = tokens.len();
    let sub = |s: &str, a: usize, b: Option<usize>| -> String {
        let cs: Vec<char> = s.chars().collect();
        let b = b.unwrap_or(cs.len()).min(cs.len());
        let a = a.min(b);
        cs[a..b].iter().collect()
    };
    if ymd.len() == 3
        && (len_li == 2 || len_li == 4)
        && res.hour.is_none()
        && (idx + 1 >= len_l || (tokens[idx + 1] != ":" && hms(&tokens[idx + 1]).is_none()))
    {
        let s = &tokens[idx];
        res.hour = Some(py_int_big(&sub(s, 0, Some(2)))?);
        if len_li == 4 {
            res.minute = Some(py_int_big(&sub(s, 2, None))?);
        }
    } else if len_li == 6 || (len_li > 6 && tokens[idx].chars().position(|c| c == '.') == Some(6)) {
        let s = &tokens[idx];
        if ymd.len() == 0 && !tokens[idx].contains('.') {
            ymd.append(YVal::Str(&sub(s, 0, Some(2))), None)?;
            ymd.append(YVal::Str(&sub(s, 2, Some(4))), None)?;
            ymd.append(YVal::Str(&sub(s, 4, None)), None)?;
        } else {
            res.hour = Some(py_int_big(&sub(s, 0, Some(2)))?);
            res.minute = Some(py_int_big(&sub(s, 2, Some(4)))?);
            let (sec, us) = parsems(&sub(s, 4, None))?;
            res.second = Some(sec);
            res.microsecond = Some(us);
        }
    } else if len_li == 8 || len_li == 12 || len_li == 14 {
        let s = &tokens[idx];
        ymd.append(YVal::Str(&sub(s, 0, Some(4))), Some('Y'))?;
        ymd.append(YVal::Str(&sub(s, 4, Some(6))), None)?;
        ymd.append(YVal::Str(&sub(s, 6, Some(8))), None)?;
        if len_li > 8 {
            res.hour = Some(py_int_big(&sub(s, 8, Some(10)))?);
            res.minute = Some(py_int_big(&sub(s, 10, Some(12)))?);
            if len_li > 12 {
                res.second = Some(py_int_big(&sub(s, 12, None))?);
            }
        }
    } else if let Some(hms_idx) = find_hms_idx(idx, tokens, true) {
        // _parse_hms
        let (new_idx, h) = if hms_idx > idx {
            (hms_idx, hms(&tokens[hms_idx]).unwrap())
        } else {
            (idx, hms(&tokens[hms_idx]).unwrap() + 1)
        };
        idx = new_idx;
        // _assign_hms(res, value_repr, hms)
        let value = Dec::parse(value_repr).map_err(|_| PErr::Caught)?;
        match h {
            0 => {
                res.hour = Some(value.trunc());
                if value.has_frac() {
                    res.minute = Some(value.sixty_frac());
                }
            }
            1 => {
                let (m, s) = parse_min_sec(&value);
                res.minute = Some(m);
                res.second = s;
            }
            2 => {
                let (s, us) = parsems(value_repr)?;
                res.second = Some(s);
                res.microsecond = Some(us);
            }
            _ => {}
        }
    } else if idx + 2 < len_l && tokens[idx + 1] == ":" {
        res.hour = Some(value.trunc());
        let v2 = Dec::parse(&tokens[idx + 2]).map_err(|_| PErr::Caught)?;
        let (m, s) = parse_min_sec(&v2);
        res.minute = Some(m);
        res.second = s;
        if idx + 4 < len_l && tokens[idx + 3] == ":" {
            let (s, us) = parsems(&tokens[idx + 4])?;
            res.second = Some(s);
            res.microsecond = Some(us);
            idx += 2;
        }
        idx += 2;
    } else if idx + 1 < len_l && matches!(tokens[idx + 1].as_str(), "-" | "/" | ".") {
        let sep = tokens[idx + 1].clone();
        ymd.append(YVal::Str(value_repr), None)?;
        if idx + 2 < len_l && !jump(&tokens[idx + 2]) {
            if pystr::isdigit(&tokens[idx + 2]) {
                ymd.append(YVal::Str(&tokens[idx + 2]), None)?;
            } else {
                match month(&tokens[idx + 2]) {
                    Some(v) => ymd.append(YVal::Int(v), Some('M'))?,
                    None => return Err(PErr::Caught),
                }
            }
            if idx + 3 < len_l && tokens[idx + 3] == sep {
                let t4 = tok(tokens, idx + 4)?;
                match month(t4) {
                    Some(v) => ymd.append(YVal::Int(v), Some('M'))?,
                    None => ymd.append(YVal::Str(t4), None)?,
                }
                idx += 2;
            }
            idx += 1;
        }
        idx += 1;
    } else if idx + 1 >= len_l || jump(&tokens[idx + 1]) {
        if idx + 2 < len_l && ampm(&tokens[idx + 2]).is_some() {
            let hour = value.trunc();
            res.hour = Some(adjust_ampm(hour, ampm(&tokens[idx + 2]).unwrap()));
            idx += 1;
        } else {
            ymd.append(YVal::Num(&value), None)?;
        }
        idx += 1;
    } else if ampm(&tokens[idx + 1]).is_some() && value.ge(0) && value.lt(24) {
        let hour = value.trunc();
        res.hour = Some(adjust_ampm(hour, ampm(&tokens[idx + 1]).unwrap()));
        idx += 1;
    } else if ymd.could_be_day(&value) {
        ymd.append(YVal::Num(&value), None)?;
    } else {
        return Err(PErr::Caught);
    }
    Ok(idx)
}

fn parse_inner(timestr: &str) -> std::result::Result<Option<Res>, Error> {
    let mut l = timelex_split(timestr);
    let mut res = Res::default();
    let mut ymd = Ymd::default();
    let len_l = l.len();
    let r: std::result::Result<(), PErr> = (|| {
        let mut i = 0;
        while i < len_l {
            let value_repr = l[i].clone();
            if py_float_ok(&value_repr) {
                i = parse_numeric_token(&l, i, &mut ymd, &mut res)?;
            } else if let Some(w) = weekday(&l[i]) {
                res.weekday = Some(w);
            } else if let Some(m) = month(&l[i]) {
                ymd.append(YVal::Int(m), Some('M'))?;
                if i + 1 < len_l {
                    if l[i + 1] == "-" || l[i + 1] == "/" {
                        let sep = l[i + 1].clone();
                        let t2 = tok(&l, i + 2)?.to_string();
                        ymd.append(YVal::Str(&t2), None)?;
                        if i + 3 < len_l && l[i + 3] == sep {
                            let t4 = tok(&l, i + 4)?.to_string();
                            ymd.append(YVal::Str(&t4), None)?;
                            i += 2;
                        }
                        i += 2;
                    } else if i + 4 < len_l && l[i + 1] == " " && l[i + 3] == " " && pertain(&l[i + 2]) {
                        if pystr::isdigit(&l[i + 4]) {
                            let value = py_int_big(&l[i + 4])?;
                            let year = convertyear(value, false).to_string();
                            ymd.append(YVal::Str(&year), Some('Y'))?;
                        }
                        i += 4;
                    }
                }
            } else if let Some(v) = ampm(&l[i]) {
                // _ampm_valid with fuzzy=False
                match res.hour {
                    None => return Err(PErr::Caught),
                    Some(h) if !(0..=12).contains(&h) => return Err(PErr::Caught),
                    _ => {}
                }
                res.hour = Some(adjust_ampm(res.hour.unwrap(), v));
                res.ampm = Some(v);
            } else if could_be_tzname(res.hour, &res.tzname, res.tzoffset, &l[i]) {
                res.tzname = Some(l[i].clone());
                res.tzoffset = tzoffset(&l[i]);
                if i + 1 < len_l && (l[i + 1] == "+" || l[i + 1] == "-") {
                    l[i + 1] = if l[i + 1] == "+" { "-".into() } else { "+".into() };
                    res.tzoffset = None;
                    if utczone(res.tzname.as_ref().unwrap()) {
                        res.tzname = None;
                    }
                }
            } else if res.hour.is_some() && (l[i] == "+" || l[i] == "-") {
                let signal: i64 = if l[i] == "+" { 1 } else { -1 };
                let next = tok(&l, i + 1)?.to_string();
                let len_li = next.chars().count();
                let (hour_offset, min_offset);
                let firstn = |s: &str, a: usize, b: Option<usize>| -> String {
                    let cs: Vec<char> = s.chars().collect();
                    let b = b.unwrap_or(cs.len()).min(cs.len());
                    cs[a.min(b)..b].iter().collect()
                };
                if len_li == 4 {
                    hour_offset = py_int_big(&firstn(&next, 0, Some(2)))?;
                    min_offset = py_int_big(&firstn(&next, 2, None))?;
                } else if i + 2 < len_l && l[i + 2] == ":" {
                    hour_offset = py_int_big(&next)?;
                    min_offset = py_int_big(tok(&l, i + 3)?)?;
                    i += 2;
                } else if len_li <= 2 {
                    hour_offset = py_int_big(&firstn(&next, 0, Some(2)))?;
                    min_offset = 0;
                } else {
                    return Err(PErr::Caught);
                }
                let off = (hour_offset * 3600 + min_offset * 60).clamp(i64::MIN as i128 / 2, i64::MAX as i128 / 2) as i64;
                res.tzoffset = Some(signal * off);
                if i + 5 < len_l
                    && jump(&l[i + 2])
                    && l[i + 3] == "("
                    && l[i + 5] == ")"
                    && 3 <= l[i + 4].chars().count()
                    && could_be_tzname(res.hour, &res.tzname, None, &l[i + 4])
                {
                    res.tzname = Some(l[i + 4].clone());
                    i += 4;
                }
                i += 1;
            } else if !jump(&l[i]) {
                return Err(PErr::Caught);
            }
            i += 1;
        }
        let (y, m, d) = ymd.resolve_ymd(false, false)?;
        res.century_specified = ymd.century_specified;
        res.year = y;
        res.month = m;
        res.day = d;
        Ok(())
    })();
    match r {
        Ok(()) => {}
        Err(PErr::Caught) => return Ok(None),
        Err(PErr::Other(e)) => return Err(e),
    }
    // info.validate(res)
    if let Some(y) = res.year {
        res.year = Some(convertyear(y, res.century_specified));
    }
    let tzn = res.tzname.clone();
    if (res.tzoffset == Some(0) && tzn.as_deref().map_or(true, |s| s.is_empty()))
        || matches!(tzn.as_deref(), Some("Z") | Some("z"))
    {
        res.tzname = Some("UTC".into());
        res.tzoffset = Some(0);
    } else if res.tzoffset != Some(0) && tzn.as_deref().map_or(false, |s| !s.is_empty()) && utczone(tzn.as_deref().unwrap()) {
        res.tzoffset = Some(0);
    }
    Ok(Some(res))
}

fn to_i64(v: i128) -> Result<i64> {
    if v > i32::MAX as i128 || v < i32::MIN as i128 {
        return Err(Error::new(ErrorKind::Overflow, "signed integer is greater than maximum"));
    }
    Ok(v as i64)
}

/// dateutil.parser.parse(timestr, fuzzy=False)
pub fn parse(timestr: &str) -> Result<DateTime> {
    let now = DateTime::now_local();
    let default = DateTime::new(now.year as i64, now.month as i64, now.day as i64, 0, 0, 0, 0, None)?;
    let res = match parse_inner(timestr)? {
        None => return Err(Error::value(format!("Unknown string format: {}", timestr))),
        Some(r) => r,
    };
    if res.len() == 0 {
        return Err(Error::value(format!("String does not contain a date: {}", timestr)));
    }
    // _build_naive
    let mut year = default.year as i128;
    let mut month = default.month as i128;
    let mut day = default.day as i128;
    let mut hour = 0i128;
    let mut minute = 0i128;
    let mut second = 0i128;
    let mut us = 0i128;
    if let Some(v) = res.year {
        year = v;
    }
    if let Some(v) = res.month {
        month = v;
    }
    if let Some(v) = res.day {
        day = v;
    } else {
        let cyear = res.year.unwrap_or(default.year as i128);
        let cmonth = res.month.unwrap_or(default.month as i128);
        let cday = default.day as i128;
        if !(1..=12).contains(&cmonth) {
            return Err(Error::value(format!("bad month number {}; must be 1-12", cmonth)));
        }
        let last = monthrange_days(cyear, cmonth);
        if cday > last {
            day = last;
        }
    }
    if let Some(v) = res.hour {
        hour = v;
    }
    if let Some(v) = res.minute {
        minute = v;
    }
    if let Some(v) = res.second {
        second = v;
    }
    if let Some(v) = res.microsecond {
        us = v;
    }
    let mut naive = DateTime::new(to_i64(year)?, to_i64(month)?, to_i64(day)?, to_i64(hour)?, to_i64(minute)?, to_i64(second)?, to_i64(us)?, None)
        .map_err(|e| Error::value(format!("{}: {}", e.msg, timestr)))?;
    if let Some(wd) = res.weekday {
        if res.day.map_or(true, |d| d == 0) {
            let ahead = (wd as i64 - naive.weekday() as i64).rem_euclid(7);
            if ahead != 0 {
                let ord = naive.ordinal() + ahead;
                if ord > crate::pydatetime::ymd2ord(9999, 12, 31) {
                    return Err(Error::new(ErrorKind::Overflow, "date value out of range"));
                }
                let (y, m, d) = crate::pydatetime::ord2ymd(ord);
                naive.year = y;
                naive.month = m;
                naive.day = d;
            }
        }
    }
    // _build_tzaware (no tzinfos)
    let local_names = &crate::pydatetime::local_tz().tzname;
    let aware = if let Some(name) = res.tzname.as_deref().filter(|n| !n.is_empty() && (*n == local_names.0 || *n == local_names.1)) {
        // tz.tzlocal(), then _assign_tzname picks the fold whose name matches
        let (off, nm) = local_offset_for(&naive, name);
        let mut a = naive.replace_tz(Some(Tz { offset_us: off * 1_000_000, name: Some(nm.clone()) }));
        if nm != name && UTCZONE.contains(&name) {
            a = naive.replace_tz(Some(Tz { offset_us: 0, name: Some("UTC".into()) }));
        }
        a
    } else if res.tzoffset == Some(0) {
        naive.replace_tz(Some(Tz { offset_us: 0, name: Some("UTC".into()) }))
    } else if let Some(off) = res.tzoffset.filter(|o| *o != 0) {
        if off.abs() >= 86400 {
            return Err(Error::value("offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24)."));
        }
        naive.replace_tz(Some(Tz { offset_us: off * 1_000_000, name: res.tzname.clone() }))
    } else {
        naive
    };
    Ok(aware)
}

/// tz.tzlocal() with dateutil's _assign_tzname: (utcoffset seconds, tzname)
fn local_offset_for(naive: &DateTime, want: &str) -> (i64, String) {
    let lt = crate::pydatetime::local_tz();
    let info = |fold: bool| {
        let dst = lt.dateutil_isdst(naive, fold);
        let off = if dst { lt.dst_offset } else { lt.std_offset };
        let name = if dst { lt.tzname.1.clone() } else { lt.tzname.0.clone() };
        (off, name)
    };
    let first = info(false);
    if first.1 != want {
        let folded = info(true);
        if folded.1 == want {
            return folded;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timelex() {
        assert_eq!(timelex_split("Sep.20.2009"), vec!["Sep", ".", "20", ".", "2009"]);
        assert_eq!(timelex_split("4:30:21.447"), vec!["4", ":", "30", ":", "21.447"]);
        assert_eq!(timelex_split("2016-03-08T13:24"), vec!["2016", "-", "03", "-", "08", "T", "13", ":", "24"]);
    }

    #[test]
    fn basic() {
        let d = parse("2016-03-08 13:24:05").unwrap();
        assert_eq!((d.year, d.month, d.day, d.hour, d.minute, d.second), (2016, 3, 8, 13, 24, 5));
        assert!(parse("2400.00").is_ok());
    }
}
