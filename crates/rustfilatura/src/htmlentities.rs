//! Port of CPython `html.unescape` and `html.entities.html5`.

use crate::entities_table::{HTML5, INVALID_CHARREFS, INVALID_CODEPOINTS};
use crate::lazy_re;

lazy_re!(CHARREF, r"&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\f <&#;]{1,32};?)");

/// html.entities.html5[name]
pub fn html5_get(name: &str) -> Option<&'static str> {
    HTML5.binary_search_by(|(k, _)| (*k).cmp(name)).ok().map(|i| HTML5[i].1)
}

fn replace_charref(s: &str) -> String {
    if let Some(rest) = s.strip_prefix('#') {
        let num: Option<u64> = if rest.starts_with('x') || rest.starts_with('X') {
            let digits = rest[1..].trim_end_matches(';');
            // arbitrary precision in Python: saturate
            let d = digits.trim_start_matches('0');
            if d.len() > 12 { Some(u64::MAX) } else { u64::from_str_radix(if d.is_empty() { "0" } else { d }, 16).ok() }
        } else {
            let digits = rest.trim_end_matches(';');
            let d = digits.trim_start_matches('0');
            if d.len() > 15 { Some(u64::MAX) } else { (if d.is_empty() { "0" } else { d }).parse::<u64>().ok() }
        };
        let num = num.unwrap_or(u64::MAX);
        if num <= u32::MAX as u64 {
            if let Ok(i) = INVALID_CHARREFS.binary_search_by(|(k, _)| (*k as u64).cmp(&num)) {
                return INVALID_CHARREFS[i].1.to_string();
            }
        }
        if (0xD800..=0xDFFF).contains(&num) || num > 0x10FFFF {
            return "\u{FFFD}".to_string();
        }
        if INVALID_CODEPOINTS.binary_search(&(num as u32)).is_ok() {
            return String::new();
        }
        return char::from_u32(num as u32).map(|c| c.to_string()).unwrap_or_default();
    }
    if let Some(v) = html5_get(s) {
        return v.to_string();
    }
    // longest matching prefix
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let n = chars.len();
    let mut x = n as isize - 1;
    while x > 1 {
        let end = chars[x as usize].0;
        if let Some(v) = html5_get(&s[..end]) {
            return format!("{}{}", v, &s[end..]);
        }
        x -= 1;
    }
    format!("&{}", s)
}

/// html.unescape(s)
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    CHARREF.sub_fn(s, 0, |m| replace_charref(m.group(1).unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unesc() {
        assert_eq!(unescape("a &amp; b &lt;c&gt; &#233; &#x41; &notit; &region=us"), "a & b <c> é A ¬it; ®ion=us");
        assert_eq!(unescape("&#128;"), "\u{20ac}");
        assert_eq!(unescape("&#0;"), "\u{fffd}");
    }
}
