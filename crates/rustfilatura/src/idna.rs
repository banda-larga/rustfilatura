//! CPython's "punycode" and "idna" (IDNA 2003, nameprep) codecs.

use crate::stringprep_tables as sp;
use crate::unicode_norm::UCD_3_2;

#[derive(Debug, Clone)]
pub struct UnicodeError(pub String);

// ------------------------------------------------------------------ punycode

const DIGITS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

fn t(j: i64, bias: i64) -> i64 {
    let res = 36 * (j + 1) - bias;
    res.clamp(1, 26)
}

fn adapt(mut delta: i64, first: bool, numchars: i64) -> i64 {
    if first {
        delta /= 700;
    } else {
        delta /= 2;
    }
    delta += delta / numchars;
    let mut divisions = 0;
    while delta > 455 {
        delta /= 35;
        divisions += 36;
    }
    divisions + (36 * delta / (delta + 38))
}

/// str.encode("punycode")
pub fn punycode_encode(text: &str) -> Vec<u8> {
    let chars: Vec<char> = text.chars().collect();
    let mut base: Vec<u8> = Vec::new();
    let mut extended: Vec<char> = Vec::new();
    for &c in &chars {
        if (c as u32) < 128 {
            base.push(c as u8);
        } else if !extended.contains(&c) {
            extended.push(c);
        }
    }
    extended.sort();
    // insertion_unsort
    let mut deltas: Vec<i64> = Vec::new();
    let mut oldchar: i64 = 0x80;
    let mut oldindex: i64 = -1;
    for &c in &extended {
        let ch = c as i64;
        let curlen = chars.iter().filter(|x| (**x as i64) < ch).count() as i64;
        let mut delta = (curlen + 1) * (ch - oldchar);
        let mut index: i64 = -1;
        let mut pos: i64 = -1;
        loop {
            // selective_find
            let l = chars.len() as i64;
            let mut found = false;
            loop {
                pos += 1;
                if pos == l {
                    break;
                }
                let cc = chars[pos as usize];
                if cc == c {
                    index += 1;
                    found = true;
                    break;
                } else if (cc as i64) < ch {
                    index += 1;
                }
            }
            if !found {
                break;
            }
            delta += index - oldindex;
            deltas.push(delta - 1);
            oldindex = index;
            delta = 0;
        }
        oldchar = ch;
    }
    // generate_integers
    let mut result: Vec<u8> = Vec::new();
    let mut bias = 72;
    let baselen = base.len() as i64;
    for (points, &d) in deltas.iter().enumerate() {
        let mut n = d;
        let mut j = 0;
        loop {
            let tt = t(j, bias);
            if n < tt {
                result.push(DIGITS[n as usize]);
                break;
            }
            result.push(DIGITS[(tt + ((n - tt) % (36 - tt))) as usize]);
            n = (n - tt) / (36 - tt);
            j += 1;
        }
        bias = adapt(d, points == 0, baselen + points as i64 + 1);
    }
    if !base.is_empty() {
        let mut out = base;
        out.push(b'-');
        out.extend(result);
        out
    } else {
        result
    }
}

/// Result of punycode decoding: chars may include lone surrogates (as u32).
pub fn punycode_decode(text: &str) -> Result<Vec<u32>, UnicodeError> {
    if !text.is_ascii() {
        return Err(UnicodeError("ordinal not in range(128)".into()));
    }
    let (base, extended) = match text.rfind('-') {
        None => (String::new(), text.to_ascii_uppercase()),
        Some(p) => (text[..p].to_string(), text[p + 1..].to_ascii_uppercase()),
    };
    let mut base: Vec<u32> = base.chars().map(|c| c as u32).collect();
    let ext: Vec<u8> = extended.into_bytes();
    let mut ch: i64 = 0x80;
    let mut pos: i64 = -1;
    let mut bias: i64 = 72;
    let mut extpos = 0usize;
    while extpos < ext.len() {
        let start_extpos = extpos;
        // decode_generalized_number
        let mut result: i64 = 0;
        let mut w: i64 = 1;
        let mut j: i64 = 0;
        let delta;
        loop {
            if extpos >= ext.len() {
                return Err(UnicodeError("incomplete punicode string".into()));
            }
            let c = ext[extpos];
            extpos += 1;
            let digit = if c.is_ascii_uppercase() {
                (c - b'A') as i64
            } else if c.is_ascii_digit() {
                c as i64 - 22
            } else {
                return Err(UnicodeError("Invalid extended code point".into()));
            };
            let tt = t(j, bias);
            result += digit * w;
            if digit < tt {
                delta = result;
                break;
            }
            w *= 36 - tt;
            j += 1;
            if result > (1i64 << 50) {
                return Err(UnicodeError("Invalid character".into()));
            }
        }
        pos += delta + 1;
        let blen = base.len() as i64 + 1;
        ch += pos / blen;
        if ch > 0x10FFFF {
            return Err(UnicodeError(format!("Invalid character U+{:x}", ch)));
        }
        pos %= blen;
        base.insert(pos as usize, ch as u32);
        bias = adapt(delta, start_extpos == 0, base.len() as i64);
    }
    Ok(base)
}

// ------------------------------------------------------------------ nameprep / idna

#[inline]
fn flags(c: char) -> u16 {
    let cp = c as u32;
    let i = match sp::RANGES.binary_search_by(|r| r.0.cmp(&cp)) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    sp::RANGES[i].1
}

fn map_b2(c: char) -> Option<&'static str> {
    let cp = c as u32;
    sp::MAP_B2.binary_search_by(|r| r.0.cmp(&cp)).ok().map(|i| sp::MAP_B2[i].1)
}

pub fn nameprep(label: &str) -> Result<String, UnicodeError> {
    let mut newlabel = String::new();
    for c in label.chars() {
        if flags(c) & sp::B1 != 0 {
            continue;
        }
        match map_b2(c) {
            Some(m) => newlabel.push_str(m),
            None => newlabel.push(c),
        }
    }
    let label = UCD_3_2.nfkc(&newlabel);
    let prohibited = sp::C12 | sp::C22 | sp::C3 | sp::C4 | sp::C5 | sp::C6 | sp::C7 | sp::C8 | sp::C9;
    for c in label.chars() {
        if flags(c) & prohibited != 0 {
            return Err(UnicodeError(format!("Invalid character {:?}", c)));
        }
    }
    let randal: Vec<bool> = label.chars().map(|c| flags(c) & sp::D1 != 0).collect();
    if randal.iter().any(|b| *b) {
        if label.chars().any(|c| flags(c) & sp::D2 != 0) {
            return Err(UnicodeError("Violation of BIDI requirement 2".into()));
        }
        if !randal[0] || !randal[randal.len() - 1] {
            return Err(UnicodeError("Violation of BIDI requirement 3".into()));
        }
    }
    Ok(label)
}

fn to_ascii(label: &str) -> Result<Vec<u8>, UnicodeError> {
    if label.is_ascii() {
        let n = label.len();
        if n > 0 && n < 64 {
            return Ok(label.as_bytes().to_vec());
        }
        return Err(UnicodeError("label empty or too long".into()));
    }
    let label = nameprep(label)?;
    if label.is_ascii() {
        let n = label.len();
        if n > 0 && n < 64 {
            return Ok(label.into_bytes());
        }
        return Err(UnicodeError("label empty or too long".into()));
    }
    if label.starts_with("xn--") {
        return Err(UnicodeError("Label starts with ACE prefix".into()));
    }
    let mut out = b"xn--".to_vec();
    out.extend(punycode_encode(&label));
    if !out.is_empty() && out.len() < 64 {
        return Ok(out);
    }
    Err(UnicodeError("label empty or too long".into()))
}

/// str.encode("idna")
pub fn idna_encode(input: &str) -> Result<Vec<u8>, UnicodeError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if input.is_ascii() {
        let labels: Vec<&str> = input.split('.').collect();
        for label in &labels[..labels.len() - 1] {
            if !(0 < label.len() && label.len() < 64) {
                return Err(UnicodeError("label empty or too long".into()));
            }
        }
        if labels.last().unwrap().len() >= 64 {
            return Err(UnicodeError("label too long".into()));
        }
        return Ok(input.as_bytes().to_vec());
    }
    let mut labels: Vec<&str> = input.split(['.', '\u{3002}', '\u{ff0e}', '\u{ff61}']).collect();
    let trailing_dot = if !labels.is_empty() && labels.last().unwrap().is_empty() {
        labels.pop();
        true
    } else {
        false
    };
    let mut result: Vec<u8> = Vec::new();
    for label in labels {
        if !result.is_empty() {
            result.push(b'.');
        }
        result.extend(to_ascii(label)?);
    }
    if trailing_dot {
        result.push(b'.');
    }
    Ok(result)
}
