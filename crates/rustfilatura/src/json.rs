//! Python `json.loads` compatible parser (C scanner semantics, strict=False optional).

use crate::errors::{Error, ErrorKind, Result};
use indexmap::IndexMap;

pub use crate::jsonw::JsonWriter;

#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    /// integer, kept as its decimal representation (Python ints are unbounded)
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<JsonValue>),
    Dict(IndexMap<String, JsonValue>),
}

/// Lone surrogates decoded from \uXXXX escapes are mapped to this private range
/// (U+10FD00 + offset in the surrogate block) since Rust strings cannot hold them.
pub const SURROGATE_BASE: u32 = 0x10F800 - 0xD800 + 0x0;

pub fn surrogate_char(u: u32) -> char {
    // 0xD800..=0xDFFF -> 0x10F800..=0x10FFFF is out of range: use plane 16 PUA 0x100000+...
    char::from_u32(0x100000 + (u - 0xD800)).unwrap()
}

/// inverse of `surrogate_char`
pub fn surrogate_value(c: char) -> u32 {
    c as u32 - 0x100000 + 0xD800
}

pub fn is_surrogate_char(c: char) -> bool {
    let u = c as u32;
    (0x100000..0x100000 + 0x800).contains(&u)
}

impl JsonValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_dict(&self) -> Option<&IndexMap<String, JsonValue>> {
        match self {
            JsonValue::Dict(d) => Some(d),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&Vec<JsonValue>> {
        match self {
            JsonValue::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn is_dict(&self) -> bool {
        matches!(self, JsonValue::Dict(_))
    }
    pub fn is_str(&self) -> bool {
        matches!(self, JsonValue::Str(_))
    }
    pub fn is_list(&self) -> bool {
        matches!(self, JsonValue::List(_))
    }
    /// dict.get(key)
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Dict(d) => d.get(key),
            _ => None,
        }
    }
    /// Python truthiness
    pub fn truthy(&self) -> bool {
        match self {
            JsonValue::Null => false,
            JsonValue::Bool(b) => *b,
            JsonValue::Int(s) => s.trim_start_matches('-').trim_start_matches('0') != "",
            JsonValue::Float(f) => *f != 0.0,
            JsonValue::Str(s) => !s.is_empty(),
            JsonValue::List(l) => !l.is_empty(),
            JsonValue::Dict(d) => !d.is_empty(),
        }
    }
    /// as_list(value): None -> [], list -> itself, other -> [value]
    pub fn as_list_items(&self) -> Vec<&JsonValue> {
        match self {
            JsonValue::Null => vec![],
            JsonValue::List(l) => l.iter().collect(),
            v => vec![v],
        }
    }
    /// Python str(value)
    pub fn py_str(&self) -> String {
        match self {
            JsonValue::Null => "None".into(),
            JsonValue::Bool(b) => if *b { "True".into() } else { "False".into() },
            JsonValue::Int(s) => s.clone(),
            JsonValue::Float(f) => crate::pyfmt::float_repr(*f),
            JsonValue::Str(s) => s.clone(),
            JsonValue::List(l) => {
                let parts: Vec<String> = l.iter().map(|v| v.py_repr()).collect();
                format!("[{}]", parts.join(", "))
            }
            JsonValue::Dict(d) => {
                let parts: Vec<String> =
                    d.iter().map(|(k, v)| format!("{}: {}", crate::pyfmt::str_repr(k), v.py_repr())).collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }
    /// Python repr(value)
    pub fn py_repr(&self) -> String {
        match self {
            JsonValue::Str(s) => crate::pyfmt::str_repr(s),
            v => v.py_str(),
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    pos: usize,
    strict: bool,
}

fn err(msg: &str, pos: usize) -> Error {
    Error::new(ErrorKind::JsonDecode, format!("{}: char {}", msg, pos))
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\n' | b'\r') {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue> {
        if depth > 900 {
            return Err(Error::new(ErrorKind::Runtime, "RecursionError: maximum recursion depth exceeded"));
        }
        if self.pos >= self.s.len() {
            return Err(err("Expecting value", self.pos));
        }
        match self.s[self.pos] {
            b'"' => {
                self.pos += 1;
                Ok(JsonValue::Str(self.string()?))
            }
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'n' if self.s[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonValue::Null)
            }
            b't' if self.s[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            b'f' if self.s[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            b'N' if self.s[self.pos..].starts_with(b"NaN") => {
                self.pos += 3;
                Ok(JsonValue::Float(f64::NAN))
            }
            b'I' if self.s[self.pos..].starts_with(b"Infinity") => {
                self.pos += 8;
                Ok(JsonValue::Float(f64::INFINITY))
            }
            b'-' if self.s[self.pos..].starts_with(b"-Infinity") => {
                self.pos += 9;
                Ok(JsonValue::Float(f64::NEG_INFINITY))
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(err("Expecting value", self.pos)),
        }
    }

    fn number(&mut self) -> Result<JsonValue> {
        let start = self.pos;
        let s = self.s;
        let mut i = self.pos;
        if i < s.len() && s[i] == b'-' {
            i += 1;
        }
        if i < s.len() && s[i] == b'0' {
            i += 1;
        } else if i < s.len() && (b'1'..=b'9').contains(&s[i]) {
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
        } else {
            return Err(err("Expecting value", start));
        }
        let int_end = i;
        let mut is_float = false;
        if i + 1 < s.len() && s[i] == b'.' && s[i + 1].is_ascii_digit() {
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            is_float = true;
        }
        if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
            let mut j = i + 1;
            if j < s.len() && (s[j] == b'-' || s[j] == b'+') {
                j += 1;
            }
            if j < s.len() && s[j].is_ascii_digit() {
                while j < s.len() && s[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
                is_float = true;
            }
        }
        self.pos = i;
        let txt = &self.text[start..i];
        if is_float {
            Ok(JsonValue::Float(txt.parse::<f64>().unwrap_or(f64::INFINITY)))
        } else {
            let t = &self.text[start..int_end];
            // normalize "-0" -> "0" like int("-0")
            let norm = if t == "-0" { "0".to_string() } else { t.to_string() };
            Ok(JsonValue::Int(norm))
        }
    }

    fn string(&mut self) -> Result<String> {
        let s = self.s;
        let mut out = String::new();
        let begin = self.pos - 1;
        loop {
            // copy chunk
            let chunk_start = self.pos;
            while self.pos < s.len() && s[self.pos] != b'"' && s[self.pos] != b'\\' {
                if self.strict && s[self.pos] < 0x20 {
                    return Err(err("Invalid control character at", self.pos));
                }
                self.pos += 1;
            }
            out.push_str(&self.text[chunk_start..self.pos]);
            if self.pos >= s.len() {
                return Err(err("Unterminated string starting at", begin));
            }
            if s[self.pos] == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            // backslash
            self.pos += 1;
            if self.pos >= s.len() {
                return Err(err("Unterminated string starting at", begin));
            }
            let c = s[self.pos];
            self.pos += 1;
            match c {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let u = self.hex4()?;
                    if (0xD800..=0xDBFF).contains(&u)
                        && self.pos + 1 < s.len()
                        && s[self.pos] == b'\\'
                        && s[self.pos + 1] == b'u'
                    {
                        let save = self.pos;
                        self.pos += 2;
                        let u2 = self.hex4()?;
                        if (0xDC00..=0xDFFF).contains(&u2) {
                            let cp = 0x10000 + (((u - 0xD800) << 10) | (u2 - 0xDC00));
                            out.push(char::from_u32(cp).unwrap());
                        } else {
                            out.push(surrogate_char(u));
                            self.pos = save;
                        }
                    } else if (0xD800..=0xDFFF).contains(&u) {
                        out.push(surrogate_char(u));
                    } else {
                        out.push(char::from_u32(u).unwrap());
                    }
                }
                _ => return Err(err("Invalid \\escape", self.pos - 2)),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32> {
        if self.pos + 4 > self.s.len() {
            return Err(err("Invalid \\uXXXX escape", self.pos - 1));
        }
        let h = &self.text.get(self.pos..self.pos + 4).ok_or_else(|| err("Invalid \\uXXXX escape", self.pos))?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err("Invalid \\uXXXX escape", self.pos - 1));
        }
        self.pos += 4;
        Ok(u32::from_str_radix(h, 16).unwrap())
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue> {
        self.pos += 1;
        let mut d: IndexMap<String, JsonValue> = IndexMap::new();
        self.ws();
        if self.pos < self.s.len() && self.s[self.pos] == b'}' {
            self.pos += 1;
            return Ok(JsonValue::Dict(d));
        }
        loop {
            if self.pos >= self.s.len() || self.s[self.pos] != b'"' {
                return Err(err("Expecting property name enclosed in double quotes", self.pos));
            }
            self.pos += 1;
            let key = self.string()?;
            self.ws();
            if self.pos >= self.s.len() || self.s[self.pos] != b':' {
                return Err(err("Expecting ':' delimiter", self.pos));
            }
            self.pos += 1;
            self.ws();
            let v = self.value(depth + 1)?;
            d.insert(key, v);
            self.ws();
            if self.pos < self.s.len() && self.s[self.pos] == b'}' {
                self.pos += 1;
                return Ok(JsonValue::Dict(d));
            }
            if self.pos >= self.s.len() || self.s[self.pos] != b',' {
                return Err(err("Expecting ',' delimiter", self.pos));
            }
            self.pos += 1;
            self.ws();
        }
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue> {
        self.pos += 1;
        let mut v = Vec::new();
        self.ws();
        if self.pos < self.s.len() && self.s[self.pos] == b']' {
            self.pos += 1;
            return Ok(JsonValue::List(v));
        }
        loop {
            v.push(self.value(depth + 1)?);
            self.ws();
            if self.pos < self.s.len() && self.s[self.pos] == b']' {
                self.pos += 1;
                return Ok(JsonValue::List(v));
            }
            if self.pos >= self.s.len() || self.s[self.pos] != b',' {
                return Err(err("Expecting ',' delimiter", self.pos));
            }
            self.pos += 1;
            self.ws();
        }
    }
}

/// json.loads(text, strict=...)
pub fn loads(text: &str, strict: bool) -> Result<JsonValue> {
    if text.starts_with('\u{feff}') {
        return Err(err("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let mut p = Parser { s: text.as_bytes(), text, pos: 0, strict };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.pos != p.s.len() {
        return Err(err("Extra data", p.pos));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        let v = loads(r#" {"a": [1, 2.5, "xé", null, true], "a": {"b": NaN}} "#, true).unwrap();
        assert_eq!(v.get("a").unwrap().get("b").unwrap().py_str(), "nan");
        assert!(loads("{\"a\": \"x\ny\"}", true).is_err());
        assert!(loads("{\"a\": \"x\ny\"}", false).is_ok());
        assert!(loads("[1] x", false).is_err());
    }
}
