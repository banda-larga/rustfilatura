//! CPython 3.12 `str` semantics (whitespace, character classes, case mappings,
//! splitting/stripping) based on tables generated from CPython itself.

use crate::unicode_tables as t;

#[inline]
fn lookup(c: char) -> (u16, u8) {
    let cp = c as u32;
    if cp < 0x80 {
        // fast path for ASCII (table starts with fine-grained ASCII ranges)
    }
    let idx = match t::RANGES.binary_search_by(|r| r.0.cmp(&cp)) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    let r = t::RANGES[idx];
    (r.1, r.2)
}

#[inline]
pub fn flags(c: char) -> u16 {
    lookup(c).0
}

/// unicodedata.category(c)
pub fn category(c: char) -> &'static str {
    t::CATS[lookup(c).1 as usize]
}

#[inline]
pub fn is_space(c: char) -> bool {
    match c {
        ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f' => true,
        _ if (c as u32) < 0x80 => false,
        _ => flags(c) & t::SPACE != 0,
    }
}

#[inline]
pub fn is_printable_c(c: char) -> bool {
    if (' '..='~').contains(&c) {
        return true;
    }
    if (c as u32) < 0x80 {
        return false;
    }
    flags(c) & t::PRINTABLE != 0
}

#[inline]
pub fn is_alpha_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    flags(c) & t::ALPHA != 0
}

#[inline]
pub fn is_decimal_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    flags(c) & t::DECIMAL != 0
}

#[inline]
pub fn is_digit_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    flags(c) & t::DIGIT != 0
}

#[inline]
pub fn is_numeric_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    flags(c) & t::NUMERIC != 0
}

#[inline]
pub fn is_alnum_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    flags(c) & (t::ALPHA | t::DECIMAL | t::DIGIT | t::NUMERIC) != 0
}

/// Python regex `\w` (str patterns): alnum or underscore
#[inline]
pub fn is_word_c(c: char) -> bool {
    c == '_' || is_alnum_c(c)
}

#[inline]
pub fn is_upper_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_uppercase();
    }
    flags(c) & t::UPPER != 0
}

#[inline]
pub fn is_lower_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_lowercase();
    }
    flags(c) & t::LOWER != 0
}

#[inline]
pub fn is_title_c(c: char) -> bool {
    flags(c) & t::TITLE != 0
}

fn in_ranges(ranges: &[(u32, u32)], c: char) -> bool {
    let cp = c as u32;
    match ranges.binary_search_by(|r| {
        if r.1 < cp {
            std::cmp::Ordering::Less
        } else if r.0 > cp {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(_) => true,
        Err(_) => false,
    }
}

#[inline]
pub fn is_cased_c(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    in_ranges(&t::CASED_RANGES, c)
}

#[inline]
pub fn is_case_ignorable_c(c: char) -> bool {
    in_ranges(&t::CASE_IGNORABLE_RANGES, c)
}

fn map_lookup(map: &'static [(u32, &'static str)], c: char) -> Option<&'static str> {
    let cp = c as u32;
    map.binary_search_by(|r| r.0.cmp(&cp)).ok().map(|i| map[i].1)
}

// ---------------------------------------------------------------------------
// string predicates
// ---------------------------------------------------------------------------

/// str.isspace()
pub fn isspace(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_space)
}

/// str.isprintable()
pub fn isprintable(s: &str) -> bool {
    s.chars().all(is_printable_c)
}

pub fn isalnum(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_alnum_c)
}

pub fn isalpha(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_alpha_c)
}

pub fn isdigit(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_digit_c)
}

pub fn isdecimal(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_decimal_c)
}

pub fn isnumeric(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_numeric_c)
}

pub fn isascii(s: &str) -> bool {
    s.is_ascii()
}

/// str.isupper()
pub fn isupper(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if is_lower_c(c) || is_title_c(c) {
            return false;
        } else if !cased && is_upper_c(c) {
            cased = true;
        }
    }
    cased
}

/// str.islower()
pub fn islower(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if is_upper_c(c) || is_title_c(c) {
            return false;
        } else if !cased && is_lower_c(c) {
            cased = true;
        }
    }
    cased
}

// ---------------------------------------------------------------------------
// case mappings
// ---------------------------------------------------------------------------

fn handle_capital_sigma(chars: &[char], i: usize) -> char {
    let mut j = i as isize - 1;
    let mut c = '\0';
    while j >= 0 {
        c = chars[j as usize];
        if !is_case_ignorable_c(c) {
            break;
        }
        j -= 1;
    }
    let mut final_sigma = j >= 0 && is_cased_c(c);
    if final_sigma && i + 1 < chars.len() {
        let mut j = i + 1;
        while j < chars.len() {
            c = chars[j];
            if !is_case_ignorable_c(c) {
                break;
            }
            j += 1;
        }
        final_sigma = j == chars.len() || !is_cased_c(c);
    }
    if final_sigma {
        '\u{3c2}'
    } else {
        '\u{3c3}'
    }
}

/// str.lower()
pub fn lower(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '\u{3a3}' {
            out.push(handle_capital_sigma(&chars, i));
        } else if let Some(m) = map_lookup(&t::LOWER_MAP, c) {
            out.push_str(m);
        } else {
            out.push(c);
        }
    }
    out
}

/// str.upper()
pub fn upper(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_uppercase();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if let Some(m) = map_lookup(&t::UPPER_MAP, c) {
            out.push_str(m);
        } else {
            out.push(c);
        }
    }
    out
}

/// str.casefold()
pub fn casefold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if let Some(m) = map_lookup(&t::CASEFOLD_MAP, c) {
            out.push_str(m);
        } else {
            out.push(c);
        }
    }
    out
}

/// str.title()
pub fn title(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut previous_is_cased = false;
    for (i, &c) in chars.iter().enumerate() {
        if previous_is_cased {
            if c == '\u{3a3}' {
                out.push(handle_capital_sigma(&chars, i));
            } else if let Some(m) = map_lookup(&t::LOWER_MAP, c) {
                out.push_str(m);
            } else {
                out.push(c);
            }
        } else if let Some(m) = map_lookup(&t::TITLE_MAP, c) {
            out.push_str(m);
        } else {
            out.push(c);
        }
        previous_is_cased = is_cased_c(c);
    }
    out
}

/// str.capitalize()
pub fn capitalize(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if i == 0 {
            if let Some(m) = map_lookup(&t::TITLE_MAP, c) {
                out.push_str(m);
            } else {
                out.push(c);
            }
        } else if c == '\u{3a3}' {
            out.push(handle_capital_sigma(&chars, i));
        } else if let Some(m) = map_lookup(&t::LOWER_MAP, c) {
            out.push_str(m);
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// splitting / stripping
// ---------------------------------------------------------------------------

/// str.split() (whitespace, no empty strings)
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|p| !p.is_empty()).collect()
}

/// iterator version of str.split()
pub fn split_ws_iter(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_space).filter(|p| !p.is_empty())
}

/// " ".join(s.split())
/// Length (in code points) of `" ".join(text.split())` for text fed in pieces.
#[derive(Default)]
pub struct SplitLen {
    chars: usize,
    tokens: usize,
    in_token: bool,
}

impl SplitLen {
    #[inline]
    pub fn push_char(&mut self, c: char) {
        if is_space(c) {
            self.in_token = false;
        } else {
            if !self.in_token {
                self.tokens += 1;
                self.in_token = true;
            }
            self.chars += 1;
        }
    }
    /// Feed UTF-8 bytes (one pass, no allocation). Blocks of 16 ASCII bytes are classified
    /// branch-free (vectorized); blocks with non-ASCII bytes go through the scalar decoder.
    pub fn push_bytes(&mut self, b: &[u8]) {
        #[inline(always)]
        fn ascii_ws(c: u8) -> bool {
            // Python whitespace in ASCII: \t \n \x0b \x0c \r (9-13), \x1c-\x1f, space
            (c == b' ') | (c.wrapping_sub(9) < 5) | (c.wrapping_sub(0x1c) < 4)
        }
        let n = b.len();
        let mut st = Scan { prev_ws: (!self.in_token) as u32, chars: 0, tokens: 0, fed: false };
        let mut i = 0;
        while i + 16 <= n {
            let c: &[u8; 16] = b[i..i + 16].try_into().unwrap();
            let mut hi = 0u8;
            let mut ws = 0u32;
            for (k, &ch) in c.iter().enumerate() {
                hi |= ch;
                ws |= (ascii_ws(ch) as u32) << k;
            }
            if hi & 0x80 != 0 {
                st.scalar(b, i, i + 16);
            } else {
                let word = !ws & 0xFFFF;
                st.chars += word.count_ones() as usize;
                // a token starts at a non-space whose predecessor is a space (or the start)
                st.tokens += (word & ((ws << 1) | st.prev_ws)).count_ones() as usize;
                st.prev_ws = (ws >> 15) & 1;
                st.fed = true;
            }
            i += 16;
        }
        st.scalar(b, i, n);
        self.chars += st.chars;
        self.tokens += st.tokens;
        if st.fed {
            self.in_token = st.prev_ws == 0;
        }
    }

    /// Feed a NUL-terminated UTF-8 buffer (libxml2 text).
    ///
    /// # Safety
    /// `p` points to a NUL-terminated buffer.
    #[inline]
    pub unsafe fn push_cstr(&mut self, p: *const u8) {
        let len = libc::strlen(p as *const libc::c_char);
        self.push_bytes(std::slice::from_raw_parts(p, len));
    }

    pub fn push_str(&mut self, s: &str) {
        self.push_bytes(s.as_bytes());
    }
    pub fn len(&self) -> usize {
        self.chars + self.tokens.saturating_sub(1)
    }
}

/// State of SplitLen::push_bytes
struct Scan {
    /// 1 when the previous character was whitespace (or nothing came before)
    prev_ws: u32,
    chars: usize,
    tokens: usize,
    fed: bool,
}

impl Scan {
    /// Characters starting in b[from..to] (a multi-byte character may extend past `to`;
    /// its continuation bytes are skipped wherever they are scanned).
    #[inline]
    fn scalar(&mut self, b: &[u8], from: usize, to: usize) {
        let at = |i: usize| if i < b.len() { b[i] } else { 0 };
        for i in from..to {
            let c = b[i];
            let ws = if c < 0x80 {
                ((c == b' ') | (c.wrapping_sub(9) < 5) | (c.wrapping_sub(0x1c) < 4)) as u32
            } else if c < 0xC0 {
                continue; // continuation byte
            } else {
                // Python's non-ASCII whitespace: U+0085 U+00A0 U+1680 U+2000-U+200A U+2028 U+2029
                // U+202F U+205F U+3000
                (match c {
                    0xC2 => matches!(at(i + 1), 0x85 | 0xA0),
                    0xE1 => at(i + 1) == 0x9A && at(i + 2) == 0x80,
                    0xE2 => match at(i + 1) {
                        0x80 => matches!(at(i + 2), 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF),
                        0x81 => at(i + 2) == 0x9F,
                        _ => false,
                    },
                    0xE3 => at(i + 1) == 0x80 && at(i + 2) == 0x80,
                    _ => false,
                }) as u32
            };
            self.chars += (1 - ws) as usize;
            self.tokens += (self.prev_ws & (1 - ws)) as usize;
            self.prev_ws = ws;
            self.fed = true;
        }
    }
}

/// `len(trim(s))` without allocating
pub fn trim_len(s: &str) -> usize {
    let mut st = SplitLen::default();
    st.push_str(s);
    st.len()
}

/// Is `s` already `" ".join(s.split())`? (no leading/trailing whitespace, whitespace only as
/// single spaces) — one pass, Python's whitespace including the non-ASCII characters
pub fn is_normalized(s: &str) -> bool {
    let b = s.as_bytes();
    let n = b.len();
    if n == 0 {
        return true;
    }
    let at = |i: usize| if i < n { b[i] } else { 0 };
    let mut prev_space = true; // a leading space is not allowed
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c < 0x80 {
            if matches!(c, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | 0x1c..=0x1f) {
                return false;
            }
            if c == b' ' {
                if prev_space {
                    return false;
                }
                prev_space = true;
            } else {
                prev_space = false;
            }
        } else if c >= 0xC0 {
            let ws = match c {
                0xC2 => matches!(at(i + 1), 0x85 | 0xA0),
                0xE1 => at(i + 1) == 0x9A && at(i + 2) == 0x80,
                0xE2 => match at(i + 1) {
                    0x80 => matches!(at(i + 2), 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF),
                    0x81 => at(i + 2) == 0x9F,
                    _ => false,
                },
                0xE3 => at(i + 1) == 0x80 && at(i + 2) == 0x80,
                _ => false,
            };
            if ws {
                return false;
            }
            prev_space = false;
        }
        i += 1;
    }
    !prev_space // no trailing space
}

/// trim(s): `" ".join(s.split()).strip()`
pub fn trim(s: &str) -> String {
    if is_normalized(s) {
        return s.to_string();
    }
    trim_slow(s)
}

/// trim() of an owned string: returned as is (no copy) when already normalized
pub fn trim_owned(s: String) -> String {
    if is_normalized(&s) {
        return s;
    }
    trim_slow(&s)
}

fn trim_slow(s: &str) -> String {
    #[inline]
    fn ws(c: u8) -> bool {
        matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | 0x1c..=0x1f)
    }
    if s.is_ascii() {
        let mut out: Vec<u8> = Vec::with_capacity(s.len());
        let mut pending_space = false;
        for &c in s.as_bytes() {
            if ws(c) {
                pending_space = !out.is_empty();
            } else {
                if pending_space {
                    out.push(b' ');
                    pending_space = false;
                }
                out.push(c);
            }
        }
        // ASCII in, ASCII out
        return unsafe { String::from_utf8_unchecked(out) };
    }
    let mut out = String::with_capacity(s.len());
    for part in split_ws_iter(s) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// str.strip()
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// str.lstrip()
pub fn lstrip(s: &str) -> &str {
    s.trim_start_matches(is_space)
}

/// str.rstrip()
pub fn rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// str.strip(chars)
pub fn strip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

pub fn lstrip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_start_matches(|c| chars.contains(c))
}

pub fn rstrip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_end_matches(|c| chars.contains(c))
}

#[inline]
pub fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// str.splitlines() (keepends=False)
pub fn splitlines(s: &str) -> Vec<&str> {
    splitlines_iter(s).collect()
}

/// lazy str.splitlines() (keepends=False)
pub fn splitlines_iter(s: &str) -> SplitLines<'_> {
    SplitLines { s, pos: 0 }
}

pub struct SplitLines<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Iterator for SplitLines<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<&'a str> {
        let s = self.s;
        let b = s.as_bytes();
        let start = self.pos;
        if start >= b.len() {
            return None;
        }
        let mut i = start;
        while i < b.len() {
            let c = b[i];
            if c < 0x80 {
                if matches!(c, b'\n' | b'\r' | 0x0b | 0x0c | 0x1c | 0x1d | 0x1e) {
                    let mut end = i + 1;
                    if c == b'\r' && end < b.len() && b[end] == b'\n' {
                        end += 1;
                    }
                    self.pos = end;
                    return Some(&s[start..i]);
                }
                i += 1;
            } else {
                // non-ASCII line breaks: U+0085 (C2 85), U+2028/U+2029 (E2 80 A8/A9)
                let ch = s[i..].chars().next().unwrap();
                if is_line_break(ch) {
                    self.pos = i + ch.len_utf8();
                    return Some(&s[start..i]);
                }
                i += ch.len_utf8();
            }
        }
        self.pos = b.len();
        Some(&s[start..])
    }
}

/// len(s) in code points
#[inline]
pub fn len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().count()
    }
}

/// s[:n] in code points
pub fn prefix_chars(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    if s.as_bytes()[..n].is_ascii() {
        return &s[..n];
    }
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// s[n:] in code points
pub fn suffix_from_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[i..],
        None => "",
    }
}

/// s[a:b] with Python semantics for non-negative bounds (in code points)
pub fn slice_chars(s: &str, a: usize, b: usize) -> &str {
    if a >= b {
        return "";
    }
    let mut start = s.len();
    let mut end = s.len();
    for (n, (i, _)) in s.char_indices().enumerate() {
        if n == a {
            start = i;
        }
        if n == b {
            end = i;
            break;
        }
    }
    if start > end {
        return "";
    }
    &s[start..end]
}

/// last n chars: s[-n:]
pub fn last_chars(s: &str, n: usize) -> &str {
    let total = len(s);
    if n >= total {
        return s;
    }
    suffix_from_chars(s, total - n)
}

/// str.zfill(width)
pub fn zfill(s: &str, width: usize) -> String {
    let l = len(s);
    if l >= width {
        return s.to_string();
    }
    let fill = width - l;
    let mut out = String::new();
    let mut rest = s;
    if let Some(c) = s.chars().next() {
        if c == '+' || c == '-' {
            out.push(c);
            rest = &s[1..];
        }
    }
    for _ in 0..fill {
        out.push('0');
    }
    out.push_str(rest);
    out
}

/// Python `int(s)` for a decimal string (with optional sign and surrounding whitespace,
/// Unicode digits and underscores between digits allowed). None on ValueError.
pub fn py_int(s: &str) -> Option<i64> {
    let s = strip(s);
    if s.is_empty() {
        return None;
    }
    let (neg, digits) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut v: i64 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let d = decimal_value(c)?;
        v = v.checked_mul(10)?.checked_add(d as i64)?;
    }
    Some(if neg { -v } else { v })
}

/// numeric value of a Unicode decimal digit (Nd)
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    if !is_decimal_c(c) {
        return None;
    }
    let cp = c as u32;
    let idx = match t::DECIMAL_ZEROS.binary_search(&cp) {
        Ok(i) => i,
        Err(i) => i.checked_sub(1)?,
    };
    let d = cp - t::DECIMAL_ZEROS[idx];
    if d <= 9 {
        Some(d)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        assert_eq!(trim("  a \u{a0} b\x1c c "), "a b c");
        assert!(isspace("\u{3000}"));
        assert_eq!(lower("ΣΑΣ"), "σας");
        assert_eq!(title("hello wORLD"), "Hello World");
        assert_eq!(splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(py_int(" 12 "), Some(12));
        assert_eq!(py_int("١٢"), Some(12));
        assert!(!isprintable("\u{200b}"));
    }
}

#[cfg(test)]
mod splitlines_tests {
    use super::*;
    #[test]
    fn matches_python() {
        // expected values from Python's str.splitlines()
        let cases: &[(&str, &[&str])] = &[
            ("", &[]),
            ("a", &["a"]),
            ("a\n", &["a"]),
            ("a\n\nb", &["a", "", "b"]),
            ("a\r\nb\rc\x0bd\x0ce\x1cf\x1dg\x1eh", &["a", "b", "c", "d", "e", "f", "g", "h"]),
            ("x\u{85}y\u{2028}z\u{2029}", &["x", "y", "z"]),
            ("\r\n\r\n", &["", ""]),
            ("é\nü\r", &["é", "ü"]),
            ("\x1f\x0a", &["\x1f"]),
        ];
        for (s, want) in cases {
            assert_eq!(&splitlines(s)[..], *want, "{:?}", s);
        }
        assert_eq!(prefix_chars("héllo", 2), "hé");
        assert_eq!(prefix_chars("hello", 3), "hel");
        assert_eq!(prefix_chars("hé", 5), "hé");
    }
}

#[cfg(test)]
mod splitlen_tests {
    use super::*;

    fn reference(s: &str) -> usize {
        let tokens: Vec<&str> = s.split(is_space).filter(|t| !t.is_empty()).collect();
        tokens.iter().map(|t| t.chars().count()).sum::<usize>() + tokens.len().saturating_sub(1)
    }

    #[test]
    fn matches_split_join() {
        let alphabet: Vec<char> = "ab é😀\t\n\r\x0b\x0c\x1c\x1f\u{85}\u{a0}\u{1680}\u{2000}\u{200a}\u{200b}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{1fff}\u{e000}x"
            .chars()
            .collect();
        let mut seed = 0x2545F4914F6CDD1Du64;
        for _ in 0..200_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = (seed % 12) as usize;
            let mut parts = Vec::new();
            // long ASCII runs exercise the 16-byte blocks
            let pad = "word and  more\twords ".repeat(((seed >> 40) % 4) as usize);
            let mut st = SplitLen::default();
            let mut whole = String::new();
            for k in 0..n {
                let c = alphabet[((seed >> (k * 5)) as usize) % alphabet.len()];
                let mut piece = String::new();
                piece.push(c);
                if k % 3 == 0 {
                    piece.push('y');
                }
                if k % 4 == 1 {
                    piece.push_str(&pad);
                }
                whole.push_str(&piece);
                parts.push(piece);
            }
            // fed in pieces, through both entry points
            for (k, p) in parts.iter().enumerate() {
                if k % 2 == 0 {
                    st.push_bytes(p.as_bytes());
                } else {
                    let c = std::ffi::CString::new(p.as_str()).unwrap();
                    unsafe { st.push_cstr(c.as_ptr() as *const u8) };
                }
            }
            assert_eq!(st.len(), reference(&whole), "{:?}", whole);
            assert_eq!(trim_len(&whole), reference(&whole), "{:?}", whole);
        }
    }
}

#[cfg(test)]
mod trim_tests {
    use super::*;

    #[test]
    fn trim_matches_split_join() {
        let alphabet: Vec<char> = "ab é😀  \t\n\r\x0b\x0c\x1c\x1f\u{85}\u{a0}\u{1680}\u{2000}\u{200a}\u{200b}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{1fff}x".chars().collect();
        let mut seed = 0x9E3779B97F4A7C15u64;
        for _ in 0..200_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = (seed % 10) as usize;
            let s: String = (0..n).map(|k| alphabet[((seed >> (k * 6)) as usize) % alphabet.len()]).collect();
            let want = s.split(is_space).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
            assert_eq!(trim(&s), want, "{:?}", s);
            assert_eq!(trim_owned(s.clone()), want, "{:?}", s);
            assert_eq!(is_normalized(&s), s == want, "{:?}", s);
        }
    }
}
