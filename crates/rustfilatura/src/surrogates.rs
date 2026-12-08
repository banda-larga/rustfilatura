//! Helpers for Python byte<->str codecs that Rust strings cannot express directly.
//!
//! Python's "surrogateescape" maps an undecodable byte b to the lone surrogate
//! U+DC00+b. Rust `char` cannot hold surrogates, so such bytes are mapped to the
//! supplementary private use code point U+10FF00+b instead (and back).

const ESCAPE_BASE: u32 = 0x10FF00;

pub fn escape_byte(b: u8) -> char {
    char::from_u32(ESCAPE_BASE + b as u32).unwrap()
}

pub fn is_escaped(c: char) -> Option<u8> {
    let u = c as u32;
    if (ESCAPE_BASE + 0x80..=ESCAPE_BASE + 0xFF).contains(&u) {
        Some((u - ESCAPE_BASE) as u8)
    } else {
        None
    }
}

/// bytes.decode("utf-8", "surrogateescape")
pub fn decode_surrogateescape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                out.push_str(unsafe { std::str::from_utf8_unchecked(&rest[..valid]) });
                let bad = e.error_len().unwrap_or(rest.len() - valid);
                for &b in &rest[valid..valid + bad] {
                    out.push(escape_byte(b));
                }
                rest = &rest[valid + bad..];
            }
        }
    }
    out
}

/// str.encode("utf-8", "surrogateescape")
pub fn encode_surrogateescape(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if let Some(b) = is_escaped(c) {
            out.push(b);
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

/// bytes.decode("utf-8", "replace"), CPython semantics (maximal subparts -> U+FFFD)
pub fn decode_utf8_replace(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
