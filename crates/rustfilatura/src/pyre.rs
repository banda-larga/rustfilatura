//! Python `re` compatible regular expressions on top of fancy-regex.
//!
//! Python patterns are translated so that `\w \d \s \b` use CPython's definitions,
//! `$` keeps its "end or before final newline" meaning, `\Z`, `{,n}` and character
//! class quirks are handled. Iteration/substitution follow CPython's empty-match rules.

use crate::errors::{Error, ErrorKind, Result};
use crate::rx_tables::{RX_DIGIT_CLASS, RX_SPACE_CLASS, RX_WORD_CLASS};
use crate::unicode_tables::{PY_DIGIT_CLASS, PY_SPACE_CLASS, PY_WORD_CLASS};
use fancy_regex::{Regex as FRegex, RegexBuilder, RegexInput};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub const I: u32 = 2;
pub const M: u32 = 8;
pub const S: u32 = 16;
pub const X: u32 = 64;
/// Flavor flag: third-party `regex` module semantics (its \\w \\d \\s tables, `\\G`).
pub const RX: u32 = 1 << 20;

#[derive(Clone, Copy)]
struct Cls {
    w: &'static str,
    d: &'static str,
    s: &'static str,
}

fn classes(flags: u32) -> Cls {
    if flags & RX != 0 {
        Cls { w: RX_WORD_CLASS, d: RX_DIGIT_CLASS, s: RX_SPACE_CLASS }
    } else {
        Cls { w: PY_WORD_CLASS, d: PY_DIGIT_CLASS, s: PY_SPACE_CLASS }
    }
}

/// IGNORECASE: the engine's case folding is kept, except where Python differs (the i/I/İ/ı
/// group, ranges above U+FFFF and lowered categories in `re`): those literals and classes are
/// expanded to the exact Python sets inside `(?-i:...)` (see case_special.rs).
fn engine_icase(flags: u32) -> bool {
    flags & I != 0
}

fn translate(pat: &str, flags: u32) -> Result<String> {
    let icase = flags & I != 0;
    let rx = flags & RX != 0;
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::with_capacity(pat.len() * 2);
    let multiline = flags & M != 0;
    let mut i = 0;
    let n = chars.len();
    let cls = classes(flags);
    let w = format!("[{}]", cls.w);
    while i < n {
        let c = chars[i];
        match c {
            '\\' => {
                i += 1;
                if i >= n {
                    return Err(Error::new(ErrorKind::Regex, "bad escape (end of pattern)"));
                }
                let e = chars[i];
                match e {
                    'd' => out.push_str(&format!("[{}]", cls.d)),
                    'D' => out.push_str(&format!("[^{}]", cls.d)),
                    'w' => out.push_str(&w),
                    'W' => out.push_str(&format!("[^{}]", cls.w)),
                    's' => out.push_str(&format!("[{}]", cls.s)),
                    'S' => out.push_str(&format!("[^{}]", cls.s)),
                    'G' if flags & RX != 0 => out.push_str("\\G"),
                    'b' => out.push_str(&format!("(?:(?<={w})(?!{w})|(?<!{w})(?={w}))", w = w)),
                    'B' => out.push_str(&format!("(?:(?<={w})(?={w})|(?<!{w})(?!{w}))", w = w)),
                    'A' => out.push_str("\\A"),
                    'Z' => out.push_str("\\z"),
                    '1'..='9' => {
                        // backreference
                        let mut num = String::new();
                        num.push(e);
                        if i + 1 < n && chars[i + 1].is_ascii_digit() {
                            i += 1;
                            num.push(chars[i]);
                        }
                        out.push('\\');
                        out.push_str(&num);
                    }
                    _ => {
                        let (lit, consumed) = escape_literal(&chars, i)?;
                        i += consumed - 1;
                        if icase {
                            pyicase::push_literal(&mut out, lit, rx);
                        } else {
                            push_literal(&mut out, lit);
                        }
                    }
                }
                i += 1;
            }
            '[' => {
                let (cl, next) = translate_class(&chars, i, cls, icase, rx)?;
                out.push_str(&cl);
                i = next;
            }
            '$' => {
                if multiline {
                    out.push_str("(?m:$)");
                } else {
                    out.push_str("(?:(?=\\n\\z)|\\z)");
                }
                i += 1;
            }
            '^' => {
                if multiline {
                    out.push_str("(?m:^)");
                } else {
                    out.push_str("\\A");
                }
                i += 1;
            }
            '{' => {
                // quantifier or literal
                let mut j = i + 1;
                let mut body = String::new();
                while j < n && chars[j] != '}' {
                    body.push(chars[j]);
                    j += 1;
                }
                let valid = j < n && is_quantifier_body(&body) && !out.is_empty();
                if valid {
                    out.push('{');
                    if body.starts_with(',') {
                        out.push('0');
                    }
                    out.push_str(&body);
                    out.push('}');
                    i = j + 1;
                } else {
                    out.push_str("\\{");
                    i += 1;
                }
            }
            '}' => {
                out.push_str("\\}");
                i += 1;
            }
            '(' => {
                // group syntax
                if i + 2 < n && chars[i + 1] == '?' && chars[i + 2] == 'P' {
                    if i + 3 < n && chars[i + 3] == '<' {
                        // copy the group name verbatim up to '>'
                        let mut j = i + 4;
                        let mut name = String::new();
                        while j < n && chars[j] != '>' {
                            name.push(chars[j]);
                            j += 1;
                        }
                        if j >= n {
                            return Err(Error::new(ErrorKind::Regex, "missing >, unterminated name"));
                        }
                        out.push_str("(?P<");
                        out.push_str(&name);
                        out.push('>');
                        i = j + 1;
                        continue;
                    } else if i + 3 < n && chars[i + 3] == '=' {
                        // (?P=name) backreference
                        let mut j = i + 4;
                        let mut name = String::new();
                        while j < n && chars[j] != ')' {
                            name.push(chars[j]);
                            j += 1;
                        }
                        out.push_str(&format!("\\k<{}>", name));
                        i = j + 1;
                        continue;
                    }
                }
                if i + 1 < n && chars[i + 1] == '?' {
                    let rest: String = chars[i + 2..].iter().take(3).collect();
                    if rest.starts_with(':') || rest.starts_with('=') || rest.starts_with('!') {
                        out.push_str("(?");
                        out.push(chars[i + 2]);
                        i += 3;
                        continue;
                    }
                    if rest.starts_with("<=") || rest.starts_with("<!") {
                        out.push_str("(?<");
                        out.push(chars[i + 3]);
                        i += 4;
                        continue;
                    }
                    if rest.starts_with('#') {
                        let mut j = i + 2;
                        while j < n && chars[j] != ')' {
                            j += 1;
                        }
                        i = j + 1;
                        continue;
                    }
                    // inline flags (?aiLmsux-imsx:...) or (?imsx)
                    let mut j = i + 2;
                    let mut fl = String::new();
                    while j < n && "aiLmsux-".contains(chars[j]) {
                        if !"auL".contains(chars[j]) {
                            fl.push(chars[j]);
                        }
                        j += 1;
                    }
                    if j < n && (chars[j] == ':' || chars[j] == ')') {
                        let fl = fl.trim_end_matches('-').to_string();
                        if fl.is_empty() {
                            out.push_str(if chars[j] == ':' { "(?:" } else { "" });
                        } else {
                            out.push_str("(?");
                            out.push_str(&fl);
                            out.push(chars[j]);
                        }
                        i = j + 1;
                        continue;
                    }
                }
                out.push('(');
                i += 1;
            }
            ' ' | '\n' | '\t' | '#' if flags & X != 0 => {
                if c == '#' {
                    while i < n && chars[i] != '\n' {
                        i += 1;
                    }
                }
                i += 1;
            }
            _ => {
                if icase && !"()|.*+?".contains(c) {
                    pyicase::push_literal(&mut out, c, rx);
                } else if c.is_ascii() && !c.is_ascii_alphanumeric() && !"()|.*+?".contains(c) && c != '_' {
                    push_literal(&mut out, c);
                } else {
                    out.push(c);
                }
                i += 1;
            }
        }
    }
    Ok(out)
}

fn is_quantifier_body(b: &str) -> bool {
    if b.is_empty() {
        return false;
    }
    let parts: Vec<&str> = b.splitn(2, ',').collect();
    let num_ok = |s: &str| s.is_empty() || s.chars().all(|c| c.is_ascii_digit());
    if parts.len() == 1 {
        return !parts[0].is_empty() && parts[0].chars().all(|c| c.is_ascii_digit());
    }
    num_ok(parts[0]) && num_ok(parts[1])
}

fn push_literal(out: &mut String, c: char) {
    if c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() {
        out.push(c);
    } else {
        out.push_str(&format!("\\x{{{:X}}}", c as u32));
    }
}

/// Parse an escape (chars[i] is the char after the backslash) that denotes a literal.
/// Returns the char and the number of pattern chars consumed (>= 1).
fn escape_literal(chars: &[char], i: usize) -> Result<(char, usize)> {
    let e = chars[i];
    let hex = |s: &[char]| -> Option<char> {
        let st: String = s.iter().collect();
        u32::from_str_radix(&st, 16).ok().and_then(char::from_u32)
    };
    Ok(match e {
        'n' => ('\n', 1),
        't' => ('\t', 1),
        'r' => ('\r', 1),
        'f' => ('\x0c', 1),
        'v' => ('\x0b', 1),
        'a' => ('\x07', 1),
        '0' => {
            // octal escape \0, \0o, \0oo
            let mut v = 0u32;
            let mut k = 1;
            while k < 3 && i + k < chars.len() && ('0'..='7').contains(&chars[i + k]) {
                v = v * 8 + chars[i + k].to_digit(8).unwrap();
                k += 1;
            }
            (char::from_u32(v).unwrap(), k)
        }
        'x' => {
            if i + 2 < chars.len() + 0 && i + 2 <= chars.len() - 1 {
                match hex(&chars[i + 1..i + 3]) {
                    Some(c) => (c, 3),
                    None => return Err(Error::new(ErrorKind::Regex, "bad escape \\x")),
                }
            } else {
                return Err(Error::new(ErrorKind::Regex, "bad escape \\x"));
            }
        }
        'u' => match chars.get(i + 1..i + 5).and_then(hex) {
            Some(c) => (c, 5),
            None => return Err(Error::new(ErrorKind::Regex, "bad escape \\u")),
        },
        'U' => match chars.get(i + 1..i + 9).and_then(hex) {
            Some(c) => (c, 9),
            None => return Err(Error::new(ErrorKind::Regex, "bad escape \\U")),
        },
        c if c.is_ascii_alphanumeric() => {
            return Err(Error::new(ErrorKind::Regex, format!("bad escape \\{}", c)));
        }
        c => (c, 1),
    })
}

/// Translate a character class starting at chars[start] == '['. Returns (class, next index).
fn translate_class(chars: &[char], start: usize, cls: Cls, icase: bool, rx: bool) -> Result<(String, usize)> {
    let n = chars.len();
    let mut i = start + 1;
    let mut out = String::from("[");
    let mut negate = false;
    let mut py_items: Vec<pyicase::Item> = Vec::new();
    if i < n && chars[i] == '^' {
        out.push('^');
        negate = true;
        i += 1;
    }
    let mut first = true;
    // items: we emit chars escaped; ranges a-b kept
    let mut items: Vec<String> = Vec::new();
    loop {
        if i >= n {
            return Err(Error::new(ErrorKind::Regex, "unterminated character set"));
        }
        let c = chars[i];
        if c == ']' && !first {
            i += 1;
            break;
        }
        first = false;
        if c == '\\' && i + 1 < n && "dDwWsS".contains(chars[i + 1]) {
            let e = chars[i + 1];
            let body = match e.to_ascii_lowercase() {
                'd' => cls.d,
                'w' => cls.w,
                _ => cls.s,
            };
            py_items.push(pyicase::Item::Cat(body, e.is_ascii_uppercase()));
        }
        // single element
        let (elem, lit, next) = class_elem(chars, i, cls)?;
        i = next;
        // range?
        if let Some(lo) = lit {
            if i + 1 < n && chars[i] == '-' && chars[i + 1] != ']' {
                let (_e2, lit2, next2) = class_elem(chars, i + 1, cls)?;
                match lit2 {
                    Some(hi) => {
                        if (hi as u32) < (lo as u32) {
                            return Err(Error::new(ErrorKind::Regex, "bad character range"));
                        }
                        items.push(format!("\\x{{{:X}}}-\\x{{{:X}}}", lo as u32, hi as u32));
                        py_items.push(pyicase::Item::Range(lo as u32, hi as u32));
                        i = next2;
                        continue;
                    }
                    None => return Err(Error::new(ErrorKind::Regex, "bad character range")),
                }
            }
        }
        if let Some(l) = lit {
            py_items.push(pyicase::Item::Lit(l as u32));
        }
        items.push(elem);
    }
    if icase {
        if pyicase::needs_exact(&py_items, rx) {
            let cl = if rx { pyicase::rx_class(&py_items, negate) } else { pyicase::class(&py_items, negate) };
            let cl = cl.unwrap_or_else(|| {
                let mut plain = String::from(if negate { "[^" } else { "[" });
                for it in &items {
                    plain.push_str(it);
                }
                plain.push(']');
                plain
            });
            return Ok((format!("(?-i:{})", cl), i));
        }
    }
    for it in items {
        out.push_str(&it);
    }
    out.push(']');
    Ok((out, i))
}

/// CPython sre IGNORECASE semantics (Unicode, not LOCALE): a literal c matches ch iff
/// lower(ch) is in {lower(c)} + _EXTRA_CASES; a class with cased members matches ch iff the
/// optimized charset (lowered members, fixes, RANGE_UNI_IGNORE tail, categories) contains lower(ch).
/// exact set of characters a case-insensitive literal matches (`re` or `regex` flavor)
pub fn icase_literal_set(c: u32, rx: bool) -> Vec<u32> {
    pyicase::literal_set(c, rx)
}

mod pyicase {
    use crate::case_special::{PY_ICASE_SPECIAL, RX_ICASE_SPECIAL};
    use crate::case_tables::{PY_EXTRA_CASES, PY_LOWER, PY_UPPER, RX_CASES};

    fn rx_set(c: u32) -> Option<&'static [u32]> {
        RX_CASES.binary_search_by_key(&c, |e| e.0).ok().map(|i| RX_CASES[i].1)
    }

    /// regex module: a class member m matches every character of its case set S(m)
    pub fn rx_class(items: &[Item], negate: bool) -> Option<String> {
        let mut touched = false;
        let mut m: Vec<(u32, u32)> = Vec::new();
        for it in items {
            match *it {
                Item::Lit(c) => {
                    m.push((c, c));
                    if let Some(set) = rx_set(c) {
                        touched = true;
                        m.extend(set.iter().map(|&x| (x, x)));
                    }
                }
                Item::Range(a, b) => {
                    m.push((a, b));
                    let i0 = RX_CASES.partition_point(|e| e.0 < a);
                    for e in RX_CASES[i0..].iter().take_while(|e| e.0 <= b) {
                        touched = true;
                        m.extend(e.1.iter().map(|&x| (x, x)));
                    }
                }
                Item::Cat(body, neg) => {
                    let r = normalize(crate::pyre::parse_class_ranges(body));
                    if neg {
                        m.extend(complement(&r));
                    } else {
                        m.extend(r);
                    }
                }
            }
        }
        if !touched {
            return None;
        }
        let mut m = normalize(m);
        if negate {
            m = complement(&m);
        }
        Some(emit(&m))
    }

    pub enum Item {
        Lit(u32),
        Range(u32, u32),
        Cat(&'static str, bool),
    }

    fn map(t: &[(u32, u32)], c: u32) -> u32 {
        match t.binary_search_by_key(&c, |e| e.0) {
            Ok(i) => t[i].1,
            Err(_) => c,
        }
    }
    pub fn lower(c: u32) -> u32 {
        map(PY_LOWER, c)
    }
    pub fn upper(c: u32) -> u32 {
        map(PY_UPPER, c)
    }
    fn has_key_in(t: &[(u32, u32)], a: u32, b: u32) -> bool {
        let i = t.partition_point(|e| e.0 < a);
        i < t.len() && t[i].0 <= b
    }
    pub fn iscased(c: u32) -> bool {
        lower(c) != c || upper(c) != c
    }
    fn extra(c: u32) -> &'static [u32] {
        match PY_EXTRA_CASES.binary_search_by_key(&c, |e| e.0) {
            Ok(i) => PY_EXTRA_CASES[i].1,
            Err(_) => &[],
        }
    }

    fn normalize(mut v: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
        v.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(v.len());
        for (a, b) in v {
            if let Some(last) = out.last_mut() {
                if a <= last.1.saturating_add(1) {
                    last.1 = last.1.max(b);
                    continue;
                }
            }
            out.push((a, b));
        }
        out
    }
    fn complement(v: &[(u32, u32)]) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut next = 0u32;
        for &(a, b) in v {
            if a > next {
                out.push((next, a - 1));
            }
            next = b.saturating_add(1);
        }
        if next <= 0x10FFFF {
            out.push((next, 0x10FFFF));
        }
        out
    }
    fn contains(v: &[(u32, u32)], c: u32) -> bool {
        let i = v.partition_point(|r| r.1 < c);
        i < v.len() && v[i].0 <= c
    }
    fn emit(v: &[(u32, u32)]) -> String {
        // drop the surrogate block (not scalar values)
        let mut parts = String::new();
        for &(a, b) in v {
            for (x, y) in [(a, b.min(0xD7FF)), (a.max(0xE000), b)] {
                if x <= y {
                    if x == y {
                        parts.push_str(&format!("\\x{{{:X}}}", x));
                    } else {
                        parts.push_str(&format!("\\x{{{:X}}}-\\x{{{:X}}}", x, y));
                    }
                }
            }
        }
        if parts.is_empty() {
            return "[^\\x{0}-\\x{10FFFF}]".to_string();
        }
        format!("[{}]", parts)
    }

    /// all x with lower(x) in `targets`
    fn preimage(targets: &[u32]) -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> = Vec::new();
        for &t in targets {
            if lower(t) == t {
                v.push((t, t));
            }
        }
        for &(x, l) in PY_LOWER {
            if targets.contains(&l) {
                v.push((x, x));
            }
        }
        normalize(v)
    }

    pub fn literal_set(c: u32, rx: bool) -> Vec<u32> {
        if rx {
            return rx_set(c).map(|s| s.to_vec()).unwrap_or_else(|| vec![c]);
        }
        if !iscased(c) {
            return vec![c];
        }
        let lo = lower(c);
        let mut targets = vec![lo];
        targets.extend_from_slice(extra(lo));
        let mut out = Vec::new();
        for (a, b) in preimage(&targets) {
            out.extend(a..=b);
        }
        out
    }

    fn is_special(c: u32, rx: bool) -> bool {
        let t = if rx { RX_ICASE_SPECIAL } else { PY_ICASE_SPECIAL };
        t.binary_search(&c).is_ok()
    }

    /// does the class need the exact Python set instead of the engine's case folding?
    pub fn needs_exact(items: &[Item], rx: bool) -> bool {
        let t = if rx { RX_ICASE_SPECIAL } else { PY_ICASE_SPECIAL };
        let mut cased = false;
        let mut cat = false;
        for it in items {
            match *it {
                Item::Lit(c) => {
                    if is_special(c, rx) {
                        return true;
                    }
                    cased |= iscased(lower(c));
                }
                Item::Range(a, b) => {
                    if t.iter().any(|&s| a <= s && s <= b) || (!rx && b >= 0x10000) {
                        return true;
                    }
                    cased |= has_key_in(PY_LOWER, a, b) || has_key_in(PY_UPPER, a, b);
                }
                Item::Cat(..) => cat = true,
            }
        }
        !rx && cat && cased
    }

    pub fn push_literal(out: &mut String, c: char, rx: bool) {
        let cp = c as u32;
        if !is_special(cp, rx) {
            if c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() {
                out.push(c);
            } else {
                super::push_literal(out, c);
            }
            return;
        }
        let set = literal_set(cp, rx);
        out.push_str("(?-i:");
        out.push_str(&emit(&normalize(set.iter().map(|&x| (x, x)).collect())));
        out.push(')');
    }

    /// translated class, or None when the class has no cased member (plain IN)
    pub fn class(items: &[Item], negate: bool) -> Option<String> {
        let mut hascased = false;
        let mut charmap: Vec<(u32, u32)> = Vec::new();
        let mut tail_lits: Vec<u32> = Vec::new();
        let mut rui: Vec<(u32, u32)> = Vec::new();
        let mut cats: Vec<(&'static str, bool)> = Vec::new();
        for it in items {
            match *it {
                Item::Lit(c) => {
                    let lo = lower(c);
                    if lo < 0x10000 {
                        charmap.push((lo, lo));
                        for &k in extra(lo) {
                            charmap.push((k, k));
                        }
                    } else {
                        tail_lits.push(lo);
                    }
                    if !hascased && iscased(lo) {
                        hascased = true;
                    }
                }
                Item::Range(a, b) => {
                    let mut overflow = false;
                    for i in a..=b {
                        if (0xD800..=0xDFFF).contains(&i) {
                            charmap.push((i, i));
                            continue;
                        }
                        let l = lower(i);
                        if l >= 0x10000 {
                            overflow = true;
                            break;
                        }
                        charmap.push((l, l));
                        for &k in extra(l) {
                            charmap.push((k, k));
                        }
                    }
                    if overflow {
                        rui.push((a, b));
                        hascased = true;
                    } else if !hascased {
                        hascased = has_key_in(PY_LOWER, a, b) || has_key_in(PY_UPPER, a, b);
                    }
                }
                Item::Cat(body, neg) => cats.push((body, neg)),
            }
        }
        if !hascased {
            return None;
        }
        // M: membership of the optimized charset for an already lowered character
        let mut m: Vec<(u32, u32)> = charmap;
        for l in tail_lits {
            m.push((l, l));
        }
        for &(a, b) in &rui {
            m.push((a, b));
            for &(x, u) in PY_UPPER {
                if a <= u && u <= b {
                    m.push((x, x));
                }
            }
        }
        for (body, neg) in cats {
            let r = normalize(crate::pyre::parse_class_ranges(body));
            if neg {
                m.extend(complement(&r));
            } else {
                m.extend(r);
            }
        }
        let mut m = normalize(m);
        if negate {
            m = complement(&m);
        }
        // F(ch) = M(lower(ch)): adjust the characters whose lowercase differs
        let mut remove: Vec<(u32, u32)> = Vec::new();
        let mut add: Vec<(u32, u32)> = Vec::new();
        for &(x, l) in PY_LOWER {
            let inm = contains(&m, x);
            let want = contains(&m, l);
            if inm && !want {
                remove.push((x, x));
            } else if !inm && want {
                add.push((x, x));
            }
        }
        let mut f = m;
        if !remove.is_empty() {
            let rm = normalize(remove);
            let keep = complement(&rm);
            // intersection f ∩ keep
            let mut out = Vec::new();
            let (mut i, mut j) = (0, 0);
            while i < f.len() && j < keep.len() {
                let a = f[i].0.max(keep[j].0);
                let b = f[i].1.min(keep[j].1);
                if a <= b {
                    out.push((a, b));
                }
                if f[i].1 < keep[j].1 {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            f = out;
        }
        f.extend(add);
        Some(emit(&normalize(f)))
    }
}

/// One class element: returns (translated, literal char if any, next index)
fn class_elem(chars: &[char], i: usize, cls: Cls) -> Result<(String, Option<char>, usize)> {
    let c = chars[i];
    if c == '\\' {
        let e = *chars.get(i + 1).ok_or_else(|| Error::new(ErrorKind::Regex, "bad escape"))?;
        let s = match e {
            'd' => Some(cls.d.to_string()),
            'D' => Some(format!("[^{}]", cls.d)),
            'w' => Some(cls.w.to_string()),
            'W' => Some(format!("[^{}]", cls.w)),
            's' => Some(cls.s.to_string()),
            'S' => Some(format!("[^{}]", cls.s)),
            _ => None,
        };
        if let Some(s) = s {
            return Ok((s, None, i + 2));
        }
        if e == 'b' {
            return Ok(("\\x{8}".to_string(), Some('\x08'), i + 2));
        }
        let (lit, consumed) = escape_literal(chars, i + 1)?;
        return Ok((format!("\\x{{{:X}}}", lit as u32), Some(lit), i + 1 + consumed));
    }
    Ok((format!("\\x{{{:X}}}", c as u32), Some(c), i + 1))
}

// ---------------------------------------------------------------------------

struct Compiled {
    re: FRegex,
    ngroups: usize,
    names: Vec<Option<String>>,
}

pub struct Regex {
    compiled: OnceLock<Compiled>,
    translated: String,
    /// for patterns needing fancy-regex's backtracking VM: a relaxed (lookarounds removed,
    /// possessive -> greedy) DFA-backed pattern matching a superset; the fancy pattern is
    /// only compiled and run when the prefilter finds a candidate.
    prefilter: Option<regex::Regex>,
    /// pattern uses \G (search start matters)
    has_g: bool,
    pub pattern: String,
    flags: u32,
    full: OnceLock<Box<Regex>>,
}

fn build_fancy(translated: &str, flags: u32) -> std::result::Result<Compiled, fancy_regex::Error> {
    let mut b = RegexBuilder::new(translated);
    b.case_insensitive(engine_icase(flags))
        .dot_matches_new_line(flags & S != 0)
        .backtrack_limit(100_000_000)
        .delegate_size_limit(1 << 28)
        .delegate_dfa_size_limit(1 << 28);
    let re = b.build()?;
    let names: Vec<Option<String>> = re.capture_names().map(|n| n.map(|s| s.to_string())).collect();
    let ngroups = names.len();
    Ok(Compiled { re, ngroups, names })
}

/// Relax a translated pattern: drop lookaround groups and `\G`, make possessive quantifiers
/// greedy and atomic groups plain. Returns None when the pattern needs no relaxation
/// (fancy-regex then delegates to the DFA engine anyway) or cannot be relaxed (backrefs).
fn relax(t: &str) -> Option<String> {
    let c: Vec<char> = t.chars().collect();
    let n = c.len();
    let mut out = String::with_capacity(t.len());
    let mut fancy = false;
    let mut last_quant = false;
    let mut i = 0;
    // index just after the class starting at j ('[')
    fn skip_class(c: &[char], mut j: usize) -> usize {
        let n = c.len();
        let mut depth = 0;
        while j < n {
            match c[j] {
                '\\' => {
                    j += 2;
                    continue;
                }
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return j + 1;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        n
    }
    // index just after the group starting at j ('(')
    fn skip_group(c: &[char], mut j: usize) -> usize {
        let n = c.len();
        let mut depth = 0;
        while j < n {
            match c[j] {
                '\\' => {
                    j += 2;
                    continue;
                }
                '[' => {
                    j = skip_class(c, j);
                    continue;
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return j + 1;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        n
    }
    let starts = |i: usize, p: &str| -> bool {
        let pc: Vec<char> = p.chars().collect();
        i + pc.len() <= n && c[i..i + pc.len()] == pc[..]
    };
    while i < n {
        match c[i] {
            '\\' => {
                let e = *c.get(i + 1)?;
                if e.is_ascii_digit() && e != '0' || e == 'k' {
                    return None;
                }
                if e == 'G' {
                    fancy = true;
                    i += 2;
                    last_quant = false;
                    continue;
                }
                if e == 'x' && c.get(i + 2) == Some(&'{') {
                    let mut j = i;
                    while j < n && c[j] != '}' {
                        out.push(c[j]);
                        j += 1;
                    }
                    out.push('}');
                    i = j + 1;
                } else {
                    out.push('\\');
                    out.push(e);
                    i += 2;
                }
                last_quant = false;
            }
            '[' => {
                let j = skip_class(&c, i);
                out.extend(&c[i..j]);
                i = j;
                last_quant = false;
            }
            '(' => {
                if starts(i, "(?=") || starts(i, "(?!") || starts(i, "(?<=") || starts(i, "(?<!") {
                    let j = skip_group(&c, i);
                    if j < n && matches!(c[j], '*' | '+' | '?' | '{') {
                        return None;
                    }
                    fancy = true;
                    i = j;
                    last_quant = false;
                } else if starts(i, "(?>") {
                    out.push_str("(?:");
                    fancy = true;
                    i += 3;
                    last_quant = false;
                } else {
                    out.push('(');
                    i += 1;
                    last_quant = false;
                }
            }
            '*' | '+' | '?' => {
                if last_quant && c[i] == '+' {
                    fancy = true;
                    last_quant = false;
                    i += 1;
                    continue;
                }
                if last_quant && c[i] == '?' {
                    out.push('?');
                    last_quant = false;
                    i += 1;
                    continue;
                }
                out.push(c[i]);
                last_quant = true;
                i += 1;
            }
            '{' => {
                let mut j = i;
                while j < n && c[j] != '}' {
                    out.push(c[j]);
                    j += 1;
                }
                out.push('}');
                i = j + 1;
                last_quant = true;
            }
            ch => {
                out.push(ch);
                last_quant = false;
                i += 1;
            }
        }
    }
    if fancy {
        Some(out)
    } else {
        None
    }
}

impl std::fmt::Debug for Regex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "re.compile({:?})", self.pattern)
    }
}

#[derive(Clone, Debug)]
pub struct Match<'t> {
    pub text: &'t str,
    /// byte spans of groups (0 = whole match)
    pub spans: Vec<Option<(usize, usize)>>,
    names: Vec<Option<String>>,
}

impl<'t> Match<'t> {
    pub fn start(&self) -> usize {
        self.spans[0].unwrap().0
    }
    pub fn end(&self) -> usize {
        self.spans[0].unwrap().1
    }
    pub fn as_str(&self) -> &'t str {
        let (a, b) = self.spans[0].unwrap();
        &self.text[a..b]
    }
    /// match[i] / match.group(i): None if the group did not participate
    pub fn group(&self, i: usize) -> Option<&'t str> {
        self.spans.get(i).copied().flatten().map(|(a, b)| &self.text[a..b])
    }
    pub fn name(&self, name: &str) -> Option<&'t str> {
        // duplicate names (regex module) share one group: the last participating one
        let mut found = None;
        let mut any = false;
        for (idx, n) in self.names.iter().enumerate() {
            if n.as_deref() == Some(name) {
                any = true;
                if let Some(g) = self.group(idx) {
                    found = Some(g);
                }
            }
        }
        if any {
            found
        } else {
            None
        }
    }
    pub fn span(&self, i: usize) -> Option<(usize, usize)> {
        self.spans.get(i).copied().flatten()
    }
    /// match.groups()
    pub fn groups(&self) -> Vec<Option<&'t str>> {
        (1..self.spans.len()).map(|i| self.group(i)).collect()
    }
    pub fn len(&self) -> usize {
        self.spans.len()
    }
    /// match.lastindex (index of the last closed group)
    pub fn lastindex(&self) -> Option<usize> {
        let mut best: Option<(usize, usize, usize)> = None; // (end, start, idx)
        for i in 1..self.spans.len() {
            if let Some((s, e)) = self.spans[i] {
                best = match best {
                    None => Some((e, s, i)),
                    Some((be, bs, bi)) => {
                        if e > be || (e == be && (s < bs || (s == bs && i < bi))) {
                            Some((e, s, i))
                        } else {
                            Some((be, bs, bi))
                        }
                    }
                };
            }
        }
        best.map(|b| b.2)
    }
    /// match.lastgroup
    pub fn lastgroup(&self) -> Option<&str> {
        let i = self.lastindex()?;
        self.names.get(i).and_then(|n| n.as_deref())
    }
}

/// RUSTFILATURA_REGEX_DUMP=<file>: append every distinct compiled pattern (flags, JSON string) for
/// the conformance test (tools/regex_conformance.py)
fn dump_pattern(pattern: &str, flags: u32) {
    static TARGET: OnceLock<Option<Mutex<(std::fs::File, std::collections::HashSet<(String, u32)>)>>> = OnceLock::new();
    let t = TARGET.get_or_init(|| {
        let path = std::env::var_os("RUSTFILATURA_REGEX_DUMP")?;
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Mutex::new((f, std::collections::HashSet::new())))
    });
    if let Some(m) = t {
        use std::io::Write;
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        if g.1.insert((pattern.to_string(), flags)) {
            let mut js = String::new();
            crate::jsonw::dump_str(pattern, &mut js);
            let _ = writeln!(g.0, "{}\t{}", flags, js);
        }
    }
}

fn regex_cache() -> &'static Mutex<HashMap<(String, u32), &'static Regex>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u32), &'static Regex>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex> {
        Self::with_flags(pattern, 0)
    }

    pub fn with_flags(pattern: &str, flags: u32) -> Result<Regex> {
        dump_pattern(pattern, flags);
        let translated = translate(pattern, flags)?;
        let prefilter = relax(&translated).and_then(|r| {
            regex::RegexBuilder::new(&r)
                .case_insensitive(engine_icase(flags))
                .dot_matches_new_line(flags & S != 0)
                .size_limit(1 << 28)
                .dfa_size_limit(1 << 28)
                .build()
                .ok()
        });
        let compiled = OnceLock::new();
        if prefilter.is_none() {
            let c = build_fancy(&translated, flags).map_err(|e| Error::new(ErrorKind::Regex, format!("{} in {:?}", e, pattern)))?;
            let _ = compiled.set(c);
        }
        let has_g = translated.contains("\\G");
        Ok(Regex { compiled, translated, prefilter, has_g, pattern: pattern.to_string(), flags, full: OnceLock::new() })
    }

    /// Python `re` flags of the pattern (I, M, S, X share Python's values)
    pub fn flags(&self) -> u32 {
        self.flags
    }

    fn c(&self) -> &Compiled {
        self.compiled.get_or_init(|| {
            build_fancy(&self.translated, self.flags).unwrap_or_else(|e| panic!("regex compile {:?}: {}", self.pattern, e))
        })
    }

    /// compile now (validation)
    pub fn force(&self) {
        self.c();
    }

    /// cached compile, like Python's re module cache (used for dynamic patterns)
    pub fn cached(pattern: &str, flags: u32) -> Result<&'static Regex> {
        let key = (pattern.to_string(), flags);
        if let Some(r) = regex_cache().lock().unwrap().get(&key) {
            return Ok(r);
        }
        let r: &'static Regex = Box::leak(Box::new(Regex::with_flags(pattern, flags)?));
        regex_cache().lock().unwrap().insert(key, r);
        Ok(r)
    }

    pub fn groups_count(&self) -> usize {
        self.c().ngroups - 1
    }

    fn mk<'t>(&self, text: &'t str, caps: &fancy_regex::Captures<'t, str>) -> Match<'t> {
        let c = self.c();
        let mut spans = Vec::with_capacity(c.ngroups);
        for i in 0..c.ngroups {
            spans.push(caps.get(i).map(|m| (m.start(), m.end())));
        }
        Match { text, spans, names: c.names.clone() }
    }

    fn captures_input<'t>(&self, input: RegexInput<'t, str>, text: &'t str) -> Option<Match<'t>> {
        match self.c().re.captures_input(input) {
            Ok(Some(c)) => Some(self.mk(text, &c)),
            Ok(None) => None,
            Err(e) => {
                // backtrack limit: behave as no match (Python would just be slow)
                eprintln!("regex error {:?} on {:?}", e, self.pattern);
                None
            }
        }
    }

    /// pattern.search(text, pos) with pos in bytes
    pub fn search_at<'t>(&self, text: &'t str, pos: usize) -> Option<Match<'t>> {
        if pos > text.len() {
            return None;
        }
        let mut start = pos;
        if let Some(p) = &self.prefilter {
            match p.find_at(text, pos) {
                None => return None,
                Some(m) => {
                    if !self.has_g {
                        start = m.start();
                    }
                }
            }
        }
        self.captures_input(RegexInput::new(text).from_pos(start), text)
    }

    /// pattern.search(text)
    pub fn search<'t>(&self, text: &'t str) -> Option<Match<'t>> {
        self.search_at(text, 0)
    }

    /// bool(pattern.search(text))
    pub fn is_match(&self, text: &str) -> bool {
        if let Some(p) = &self.prefilter {
            if !p.is_match(text) {
                return false;
            }
        }
        match self.c().re.is_match(text) {
            Ok(b) => b,
            Err(_) => false,
        }
    }

    /// pattern.match(text, pos)
    pub fn match_at<'t>(&self, text: &'t str, pos: usize) -> Option<Match<'t>> {
        if pos > text.len() {
            return None;
        }
        if let Some(p) = &self.prefilter {
            if !p.is_match_at(text, pos) {
                return None;
            }
        }
        self.captures_input(RegexInput::new(text).from_pos(pos).anchored(true), text)
    }

    /// `pattern.match(text) is not None`, without capture groups
    #[inline]
    pub fn matches_at_start(&self, text: &str) -> bool {
        self.match_span_at(text, 0).is_some()
    }

    /// `pattern.search(text) is not None`
    #[inline]
    pub fn is_search_match(&self, text: &str) -> bool {
        self.is_match(text)
    }

    /// span of pattern.match(text, pos) without capture groups (runs on the DFA engines)
    pub fn match_span_at(&self, text: &str, pos: usize) -> Option<(usize, usize)> {
        if pos > text.len() {
            return None;
        }
        if let Some(p) = &self.prefilter {
            if !p.is_match_at(text, pos) {
                return None;
            }
        }
        match self.c().re.find_input(RegexInput::new(text).from_pos(pos).anchored(true)) {
            Ok(Some(m)) => Some((m.start(), m.end())),
            Ok(None) => None,
            Err(e) => {
                eprintln!("regex error {:?} on {:?}", e, self.pattern);
                None
            }
        }
    }

    /// pattern.match(text)
    pub fn match_<'t>(&self, text: &'t str) -> Option<Match<'t>> {
        self.match_at(text, 0)
    }

    /// pattern.fullmatch(text)
    pub fn fullmatch<'t>(&self, text: &'t str) -> Option<Match<'t>> {
        // need a variant anchored at the end: compile lazily
        self.full_regex().match_at(text, 0)
    }

    fn full_regex(&self) -> &Regex {
        self.full.get_or_init(|| {
            Box::new(Regex::with_flags(&format!("(?:{})\\Z", self.pattern), self.flags).expect("fullmatch compile"))
        })
    }

    /// Iterate matches with CPython's empty-match semantics (byte positions).
    pub fn find_iter<'t>(&self, text: &'t str) -> Vec<Match<'t>> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut must_advance = false;
        while pos <= text.len() {
            let m = match self.search_at(text, pos) {
                Some(m) => m,
                None => break,
            };
            let (s, e) = (m.start(), m.end());
            if must_advance && s == pos && e == pos {
                // empty match at the same place: retry one char further
                let next = next_char_boundary(text, pos);
                if next > text.len() || next == pos {
                    break;
                }
                match self.search_at(text, next) {
                    Some(m2) => {
                        let (s2, e2) = (m2.start(), m2.end());
                        must_advance = s2 == e2;
                        pos = e2;
                        out.push(m2);
                        continue;
                    }
                    None => break,
                }
            }
            must_advance = s == e;
            pos = e;
            out.push(m);
        }
        out
    }

    /// pattern.findall(text): list of whole matches (no groups), group 1 (one group),
    /// or tuples (several groups); unmatched groups give "".
    pub fn findall<'t>(&self, text: &'t str) -> Vec<Vec<&'t str>> {
        self.find_iter(text)
            .into_iter()
            .map(|m| {
                if self.c().ngroups <= 1 {
                    vec![m.as_str()]
                } else {
                    (1..self.c().ngroups).map(|i| m.group(i).unwrap_or("")).collect()
                }
            })
            .collect()
    }

    /// findall for patterns without or with exactly one group
    pub fn findall_str<'t>(&self, text: &'t str) -> Vec<&'t str> {
        self.findall(text).into_iter().map(|v| v[0]).collect()
    }

    /// pattern.sub(repl, text, count) with a Python replacement template
    pub fn sub(&self, repl: &str, text: &str, count: usize) -> String {
        let template = parse_template(repl);
        self.sub_fn(text, count, |m| expand_template(&template, m))
    }

    /// pattern.sub(func, text, count)
    pub fn sub_fn<F: FnMut(&Match) -> String>(&self, text: &str, count: usize, mut f: F) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        let mut n = 0;
        let mut pos = 0usize;
        let mut must_advance = false;
        while pos <= text.len() && (count == 0 || n < count) {
            let mut m = match self.search_at(text, pos) {
                Some(m) => m,
                None => break,
            };
            if must_advance && m.start() == pos && m.end() == pos {
                let next = next_char_boundary(text, pos);
                if next > text.len() || next == pos {
                    break;
                }
                m = match self.search_at(text, next) {
                    Some(m2) => m2,
                    None => break,
                };
            }
            let (s, e) = (m.start(), m.end());
            out.push_str(&text[last..s]);
            out.push_str(&f(&m));
            last = e;
            n += 1;
            must_advance = s == e;
            pos = e;
        }
        out.push_str(&text[last..]);
        out
    }

    /// pattern.split(text, maxsplit): with groups, the captured texts are interleaved
    /// (None for unmatched groups)
    pub fn split<'t>(&self, text: &'t str, maxsplit: usize) -> Vec<Option<&'t str>> {
        let mut out = Vec::new();
        let mut last = 0;
        let mut n = 0;
        for m in self.find_iter(text) {
            if maxsplit != 0 && n >= maxsplit {
                break;
            }
            out.push(Some(&text[last..m.start()]));
            for i in 1..self.c().ngroups {
                out.push(m.group(i));
            }
            last = m.end();
            n += 1;
        }
        out.push(Some(&text[last..]));
        out
    }

    /// split for patterns without groups
    pub fn split_str<'t>(&self, text: &'t str) -> Vec<&'t str> {
        self.split(text, 0).into_iter().map(|s| s.unwrap_or("")).collect()
    }
}

fn next_char_boundary(text: &str, pos: usize) -> usize {
    if pos >= text.len() {
        return pos + 1;
    }
    let mut p = pos + 1;
    while p < text.len() && !text.is_char_boundary(p) {
        p += 1;
    }
    p
}

enum TemplatePart {
    Lit(String),
    Group(usize),
    Named(String),
}

fn parse_template(repl: &str) -> Vec<TemplatePart> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    let chars: Vec<char> = repl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let e = chars[i + 1];
            if e.is_ascii_digit() {
                let mut num = e.to_digit(10).unwrap() as usize;
                i += 2;
                if i < chars.len() && chars[i].is_ascii_digit() {
                    num = num * 10 + chars[i].to_digit(10).unwrap() as usize;
                    i += 1;
                }
                if !lit.is_empty() {
                    parts.push(TemplatePart::Lit(std::mem::take(&mut lit)));
                }
                parts.push(TemplatePart::Group(num));
                continue;
            } else if e == 'g' && i + 2 < chars.len() && chars[i + 2] == '<' {
                let mut j = i + 3;
                let mut name = String::new();
                while j < chars.len() && chars[j] != '>' {
                    name.push(chars[j]);
                    j += 1;
                }
                if !lit.is_empty() {
                    parts.push(TemplatePart::Lit(std::mem::take(&mut lit)));
                }
                if let Ok(num) = name.parse::<usize>() {
                    parts.push(TemplatePart::Group(num));
                } else {
                    parts.push(TemplatePart::Named(name));
                }
                i = j + 1;
                continue;
            } else {
                let r = match e {
                    'n' => Some('\n'),
                    't' => Some('\t'),
                    'r' => Some('\r'),
                    '\\' => Some('\\'),
                    'f' => Some('\x0c'),
                    'v' => Some('\x0b'),
                    'a' => Some('\x07'),
                    'b' => Some('\x08'),
                    _ => None,
                };
                match r {
                    Some(r) => lit.push(r),
                    None => {
                        lit.push('\\');
                        lit.push(e);
                    }
                }
                i += 2;
                continue;
            }
        }
        lit.push(c);
        i += 1;
    }
    if !lit.is_empty() {
        parts.push(TemplatePart::Lit(lit));
    }
    parts
}

fn expand_template(t: &[TemplatePart], m: &Match) -> String {
    let mut s = String::new();
    for p in t {
        match p {
            TemplatePart::Lit(l) => s.push_str(l),
            TemplatePart::Group(i) => s.push_str(m.group(*i).unwrap_or("")),
            TemplatePart::Named(n) => s.push_str(m.name(n).unwrap_or("")),
        }
    }
    s
}

/// Lazily compiled static regex: `lazy_re!(NAME, r"pattern")` or with flags.
#[macro_export]
macro_rules! lazy_re {
    ($name:ident, $pat:expr) => {
        pub static $name: std::sync::LazyLock<$crate::pyre::Regex> =
            std::sync::LazyLock::new(|| $crate::pyre::Regex::new($pat).expect($pat));
    };
    ($name:ident, $pat:expr, $flags:expr) => {
        pub static $name: std::sync::LazyLock<$crate::pyre::Regex> =
            std::sync::LazyLock::new(|| $crate::pyre::Regex::with_flags($pat, $flags).expect($pat));
    };
}

/// Parse a generated class body (`a-z\\x{5F}...`: literal chars or `\\x{HEX}`, optional `-` ranges)
pub fn parse_class_ranges(s: &str) -> Vec<(u32, u32)> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let read = |i: &mut usize| -> u32 {
        if c[*i] == '\\' && c.get(*i + 1) == Some(&'x') && c.get(*i + 2) == Some(&'{') {
            let mut j = *i + 3;
            let mut hex = String::new();
            while c[j] != '}' {
                hex.push(c[j]);
                j += 1;
            }
            *i = j + 1;
            u32::from_str_radix(&hex, 16).unwrap()
        } else {
            *i += 1;
            c[*i - 1] as u32
        }
    };
    let mut out = Vec::new();
    while i < c.len() {
        let a = read(&mut i);
        if i < c.len() && c[i] == '-' {
            i += 1;
            let b = read(&mut i);
            out.push((a, b));
        } else {
            out.push((a, a));
        }
    }
    out
}

/// re.escape (Python 3.7+: escapes special characters only)
pub fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        let r = Regex::new(r"\w+").unwrap();
        assert_eq!(r.findall_str("héllo wörld_1"), vec!["héllo", "wörld_1"]);
        let r = Regex::new(r"x*").unwrap();
        assert_eq!(r.sub("-", "abxd", 0), "-a-b--d-");
        let r = Regex::new(r"a$").unwrap();
        assert!(r.search("ba\n").is_some());
        let r = Regex::new(r"[^\W\d_]{3,}").unwrap();
        assert_eq!(r.findall_str("ab1 abc d_ef"), vec!["abc"]);
        let r = Regex::new(r".{,8}$").unwrap();
        assert!(r.search("abc").is_some());
        let r = Regex::new(r"(a)(b)?").unwrap();
        let m = r.search("a").unwrap();
        assert_eq!(m.lastindex(), Some(1));
        let r = Regex::new(r"\s*[\n\r]\s*").unwrap();
        assert_eq!(r.sub("\n", "a \n b", 0), "a\nb");
        let r = Regex::new(r"[,;]").unwrap();
        assert_eq!(r.split_str("a,b;c"), vec!["a", "b", "c"]);
    }
}

