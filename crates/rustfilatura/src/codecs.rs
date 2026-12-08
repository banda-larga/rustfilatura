//! CPython 3.12 codecs (decoding side): exact output and error ranges for `strict`,
//! `ignore` and `replace`. Tables are extracted from CPython by tools/gen_codecs.py;
//! the stateful decoders (UTF-7/16/32, ISO-2022, HZ, gb18030 4-byte, EUC-KR make-up
//! sequences) are ported from Objects/unicodeobject.c and Modules/cjkcodecs.

use std::collections::HashMap;
use std::io::Read;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Errors {
    Strict,
    Ignore,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// LookupError: unknown encoding
    Lookup(String),
    /// UnicodeDecodeError(start, end, reason)
    Decode { start: usize, end: usize, reason: &'static str },
}

const UNDEF: u32 = 0xFFFF_FFFF;
const MORE: u32 = 0x8000_0000;
const ERR: u32 = 0x4000_0000;
const MULTI: u32 = 0x2000_0000;
const GB4: u32 = 0x1000_0000;
const EUCKR8: u32 = 0x1000_0001;

struct Tables {
    single: HashMap<String, usize>,
    trie: HashMap<String, usize>,
    gb18030_bmp4: usize,
    iso: HashMap<String, (usize, usize)>,
    hz: usize,
    aliases: HashMap<String, String>,
    modules: Vec<String>,
    multi: Vec<String>,
    data: Vec<u32>,
    /// codecs (single-byte or trie) whose bytes 0x00..0x7F decode to themselves
    ascii_identity: std::collections::HashSet<String>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let raw = include_bytes!("data/codecs.bin");
    let mut blob = Vec::new();
    flate2::read::ZlibDecoder::new(&raw[..]).read_to_end(&mut blob).expect("codecs blob");
    assert_eq!(&blob[0..4], b"TRSC");
    let hlen = u32::from_le_bytes(blob[4..8].try_into().unwrap()) as usize;
    let header = std::str::from_utf8(&blob[8..8 + hlen]).unwrap();
    let h = crate::json::loads(header, true).expect("codecs header");
    let rest = &blob[8 + hlen..];
    let data: Vec<u32> = rest.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let int = |v: &crate::json::JsonValue| -> usize {
        match v {
            crate::json::JsonValue::Int(s) => s.parse().unwrap(),
            _ => panic!("int expected"),
        }
    };
    let mut single = HashMap::new();
    for (k, v) in h.get("single").unwrap().as_dict().unwrap() {
        single.insert(k.clone(), int(v));
    }
    let mut trie = HashMap::new();
    for (k, v) in h.get("trie").unwrap().as_dict().unwrap() {
        trie.insert(k.clone(), int(v.get("offset").unwrap()));
    }
    let mut iso = HashMap::new();
    for (k, v) in h.get("iso").unwrap().as_dict().unwrap() {
        iso.insert(k.clone(), (int(v.get("offset").unwrap()), int(v.get("width").unwrap())));
    }
    let mut aliases = HashMap::new();
    for (k, v) in h.get("aliases").unwrap().as_dict().unwrap() {
        aliases.insert(k.clone(), v.as_str().unwrap().to_string());
    }
    let mut ascii_identity = std::collections::HashSet::new();
    for (k, off) in single.iter().chain(trie.iter()) {
        if (0..0x80u32).all(|b| data[*off + b as usize] == b) {
            ascii_identity.insert(k.clone());
        }
    }
    Tables {
        ascii_identity,
        single,
        trie,
        gb18030_bmp4: int(h.get("gb18030_bmp4").unwrap().get("offset").unwrap()),
        iso,
        hz: int(h.get("hz").unwrap()),
        aliases,
        modules: h.get("modules").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
        multi: h.get("multi").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
        data,
    }
});

// --- codec lookup -----------------------------------------------------------------------------

/// Codec identifiers (Python module names in `encodings`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Codec {
    Ascii,
    Latin1,
    Utf8,
    Utf8Sig,
    Utf16(i8),
    Utf32(i8),
    Utf7,
    Single(String),
    Trie(String),
    Iso2022(&'static str),
    Hz,
}

impl Codec {
    /// the codec's module name
    pub fn name(&self) -> String {
        match self {
            Codec::Ascii => "ascii".into(),
            Codec::Latin1 => "latin_1".into(),
            Codec::Utf8 => "utf_8".into(),
            Codec::Utf8Sig => "utf_8_sig".into(),
            Codec::Utf16(0) => "utf_16".into(),
            Codec::Utf16(b) => if *b < 0 { "utf_16_le".into() } else { "utf_16_be".into() },
            Codec::Utf32(0) => "utf_32".into(),
            Codec::Utf32(b) => if *b < 0 { "utf_32_le".into() } else { "utf_32_be".into() },
            Codec::Utf7 => "utf_7".into(),
            Codec::Single(n) | Codec::Trie(n) => n.clone(),
            Codec::Iso2022(n) => n.to_string(),
            Codec::Hz => "hz".into(),
        }
    }
}

/// encodings.normalize_encoding after the C-level normalizestring
fn normalize_encoding(name: &str) -> String {
    // C: lower-case ASCII, collapse runs of non-alnum (except '.') to '_'
    let mut out = String::new();
    let mut punct = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || (!c.is_ascii() && crate::pystr::is_alnum_c(c)) {
            if punct && !out.is_empty() {
                out.push('_');
            }
            punct = false;
            if c.is_ascii() {
                out.push(c.to_ascii_lowercase());
            }
        } else {
            punct = true;
        }
    }
    out
}

fn module_codec(m: &str) -> Option<Codec> {
    let t = &*TABLES;
    Some(match m {
        "ascii" => Codec::Ascii,
        "latin_1" => Codec::Latin1,
        "utf_8" => Codec::Utf8,
        "utf_8_sig" => Codec::Utf8Sig,
        "utf_16" => Codec::Utf16(0),
        "utf_16_le" => Codec::Utf16(-1),
        "utf_16_be" => Codec::Utf16(1),
        "utf_32" => Codec::Utf32(0),
        "utf_32_le" => Codec::Utf32(-1),
        "utf_32_be" => Codec::Utf32(1),
        "utf_7" => Codec::Utf7,
        "hz" => Codec::Hz,
        "iso2022_kr" => Codec::Iso2022("iso2022_kr"),
        "iso2022_jp" => Codec::Iso2022("iso2022_jp"),
        "iso2022_jp_1" => Codec::Iso2022("iso2022_jp_1"),
        "iso2022_jp_2" => Codec::Iso2022("iso2022_jp_2"),
        "iso2022_jp_2004" => Codec::Iso2022("iso2022_jp_2004"),
        "iso2022_jp_3" => Codec::Iso2022("iso2022_jp_3"),
        "iso2022_jp_ext" => Codec::Iso2022("iso2022_jp_ext"),
        _ if t.single.contains_key(m) => Codec::Single(m.to_string()),
        _ if t.trie.contains_key(m) => Codec::Trie(m.to_string()),
        _ => return None,
    })
}

/// codecs.lookup(name) restricted to text decoders
pub fn lookup(name: &str) -> Result<Codec, CodecError> {
    let t = &*TABLES;
    let norm = normalize_encoding(name);
    let aliased = t.aliases.get(&norm).or_else(|| t.aliases.get(&norm.replace('.', "_"))).cloned();
    let mut candidates = Vec::new();
    if let Some(a) = aliased {
        candidates.push(a);
    }
    candidates.push(norm.clone());
    for m in candidates {
        if m.is_empty() || m.contains('.') {
            continue;
        }
        if let Some(c) = module_codec(&m) {
            return Ok(c);
        }
        if t.modules.contains(&m) {
            // existing module we do not implement (binary transforms, idna, ...)
            return Err(CodecError::Lookup(format!("unsupported encoding: {}", name)));
        }
    }
    Err(CodecError::Lookup(format!("unknown encoding: {}", name)))
}

// --- output helpers ---------------------------------------------------------------------------

struct Out {
    s: String,
    errors: Errors,
}

impl Out {
    fn push_cp(&mut self, cp: u32) {
        match char::from_u32(cp) {
            Some(c) => self.s.push(c),
            None => self.s.push(crate::json::surrogate_char(cp)),
        }
    }
    fn push_value(&mut self, v: u32) {
        if v & MULTI != 0 && v != UNDEF && v & (MORE | ERR) == 0 {
            let idx = (v & !MULTI) as usize;
            self.s.push_str(&TABLES.multi[idx]);
        } else {
            self.push_cp(v);
        }
    }
    /// handle an error [start, end): Ok(resume position) or Err for strict
    fn error(&mut self, start: usize, end: usize, reason: &'static str) -> Result<usize, CodecError> {
        match self.errors {
            Errors::Strict => Err(CodecError::Decode { start, end, reason }),
            Errors::Ignore => Ok(end),
            Errors::Replace => {
                self.s.push('\u{FFFD}');
                Ok(end)
            }
        }
    }
}

// --- decoders ------------------------------------------------------------------------------------

/// length of the ASCII run starting at `i`
#[inline]
fn ascii_run(bytes: &[u8], i: usize) -> usize {
    let rest = &bytes[i..];
    rest.iter().position(|b| *b >= 0x80).unwrap_or(rest.len())
}

/// bytes.decode(encoding, errors)
pub fn decode(bytes: &[u8], encoding: &str, errors: Errors) -> Result<String, CodecError> {
    // PyUnicode_Decode returns "" for empty input before looking the codec up
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let codec = lookup(encoding)?;
    decode_codec(bytes, &codec, errors)
}

pub fn decode_codec(bytes: &[u8], codec: &Codec, errors: Errors) -> Result<String, CodecError> {
    let mut out = Out { s: String::with_capacity(bytes.len()), errors };
    match codec {
        Codec::Ascii => {
            let mut i = 0;
            while i < bytes.len() {
                let b = bytes[i];
                if b < 0x80 {
                    let n = ascii_run(bytes, i);
                    out.s.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + n]) });
                    i += n;
                } else {
                    i = out.error(i, i + 1, "ordinal not in range(128)")?;
                }
            }
        }
        Codec::Latin1 => {
            for &b in bytes {
                out.s.push(b as char);
            }
        }
        Codec::Utf8 => utf8(bytes, &mut out)?,
        Codec::Utf8Sig => {
            let b = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { bytes };
            // error positions are relative to the stripped input in CPython's utf_8_sig decode
            utf8(b, &mut out)?;
        }
        Codec::Utf16(bo) => utf16(bytes, *bo, &mut out)?,
        Codec::Utf32(bo) => utf32(bytes, *bo, &mut out)?,
        Codec::Utf7 => utf7(bytes, &mut out)?,
        Codec::Single(name) => {
            let off = TABLES.single[name];
            let table = &TABLES.data[off..off + 256];
            let identity = TABLES.ascii_identity.contains(name.as_str());
            let mut i = 0;
            while i < bytes.len() {
                if identity && bytes[i] < 0x80 {
                    let n = ascii_run(bytes, i);
                    out.s.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + n]) });
                    i += n;
                    continue;
                }
                let v = table[bytes[i] as usize];
                if v == UNDEF {
                    i = out.error(i, i + 1, "character maps to <undefined>")?;
                } else {
                    out.push_value(v);
                    i += 1;
                }
            }
        }
        Codec::Trie(name) => trie(bytes, name, &mut out)?,
        Codec::Iso2022(name) => iso2022(bytes, name, &mut out)?,
        Codec::Hz => hz(bytes, &mut out)?,
    }
    Ok(out.s)
}

fn utf8(bytes: &[u8], out: &mut Out) -> Result<(), CodecError> {
    let mut i = 0;
    while i < bytes.len() {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(s) => {
                out.s.push_str(s);
                break;
            }
            Err(e) => {
                let good = e.valid_up_to();
                out.s.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + good]) });
                let start = i + good;
                match e.error_len() {
                    Some(n) => {
                        let first = bytes[start];
                        let reason = if (0x80..0xC2).contains(&first) || first > 0xF4 || n == 1 && !(0xC2..=0xF4).contains(&first) {
                            "invalid start byte"
                        } else {
                            "invalid continuation byte"
                        };
                        i = out.error(start, start + n, reason)?;
                    }
                    None => {
                        out.error(start, bytes.len(), "unexpected end of data")?;
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn utf16(bytes: &[u8], bo: i8, out: &mut Out) -> Result<(), CodecError> {
    let mut q = 0usize;
    let e = bytes.len();
    let mut bo = bo;
    if bo == 0 && e >= 2 {
        let bom = (bytes[1] as u32) << 8 | bytes[0] as u32;
        if bom == 0xFEFF {
            q = 2;
            bo = -1;
        } else if bom == 0xFFFE {
            q = 2;
            bo = 1;
        }
    }
    let le = bo <= 0;
    let unit = |p: usize| -> u32 {
        if le {
            (bytes[p + 1] as u32) << 8 | bytes[p] as u32
        } else {
            (bytes[p] as u32) << 8 | bytes[p + 1] as u32
        }
    };
    while q < e {
        if e - q < 2 {
            out.error(q, e, "truncated data")?;
            break;
        }
        let ch = unit(q);
        q += 2;
        if !(0xD800..0xE000).contains(&ch) {
            out.push_cp(ch);
            continue;
        }
        if ch >= 0xDC00 {
            q = out.error(q - 2, q, "illegal encoding")?;
            continue;
        }
        // high surrogate
        if e - q < 2 {
            q -= 2;
            out.error(q, e, "unexpected end of data")?;
            break;
        }
        let ch2 = unit(q);
        q += 2;
        if (0xDC00..0xE000).contains(&ch2) {
            out.push_cp(0x10000 + ((ch - 0xD800) << 10) + (ch2 - 0xDC00));
        } else {
            let start = q - 4;
            q = out.error(start, start + 2, "illegal UTF-16 surrogate")?;
        }
    }
    Ok(())
}

fn utf32(bytes: &[u8], bo: i8, out: &mut Out) -> Result<(), CodecError> {
    let mut q = 0usize;
    let e = bytes.len();
    let mut bo = bo;
    if bo == 0 && e >= 4 {
        let bom = (bytes[3] as u32) << 24 | (bytes[2] as u32) << 16 | (bytes[1] as u32) << 8 | bytes[0] as u32;
        if bom == 0x0000FEFF {
            bo = -1;
            q = 4;
        } else if bom == 0xFFFE0000 {
            bo = 1;
            q = 4;
        }
    }
    let le = bo <= 0;
    while q < e {
        if e - q < 4 {
            out.error(q, e, "truncated data")?;
            break;
        }
        let b = &bytes[q..q + 4];
        let ch = if le {
            (b[3] as u32) << 24 | (b[2] as u32) << 16 | (b[1] as u32) << 8 | b[0] as u32
        } else {
            (b[0] as u32) << 24 | (b[1] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32
        };
        if (0xD800..0xE000).contains(&ch) {
            q = out.error(q, q + 4, "code point in surrogate code point range(0xd800, 0xe000)")?;
        } else if ch >= 0x110000 {
            q = out.error(q, q + 4, "code point not in range(0x110000)")?;
        } else {
            out.push_cp(ch);
            q += 4;
        }
    }
    Ok(())
}

fn utf7(bytes: &[u8], out: &mut Out) -> Result<(), CodecError> {
    let is_b64 = |c: u8| c.is_ascii_alphanumeric() || c == b'+' || c == b'/';
    let from_b64 = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a') as u32 + 26,
            b'0'..=b'9' => (c - b'0') as u32 + 52,
            b'+' => 62,
            _ => 63,
        }
    };
    let decode_direct = |c: u8| c <= 127 && c != b'+';
    let e = bytes.len();
    let mut s = 0usize;
    let mut in_shift = false;
    let mut base64bits: u32 = 0;
    let mut base64buffer: u64 = 0;
    let mut surrogate: u32 = 0;
    let mut startinpos = 0usize;
    'outer: loop {
        while s < e {
            let ch = bytes[s];
            let mut err: Option<&'static str> = None;
            if in_shift {
                if is_b64(ch) {
                    base64buffer = (base64buffer << 6) | from_b64(ch) as u64;
                    base64bits += 6;
                    s += 1;
                    if base64bits >= 16 {
                        let out_ch = (base64buffer >> (base64bits - 16)) as u32;
                        base64bits -= 16;
                        base64buffer &= (1u64 << base64bits) - 1;
                        if surrogate != 0 {
                            if (0xDC00..0xE000).contains(&out_ch) {
                                out.push_cp(0x10000 + ((surrogate - 0xD800) << 10) + (out_ch - 0xDC00));
                                surrogate = 0;
                                continue;
                            } else {
                                out.push_cp(surrogate);
                                surrogate = 0;
                            }
                        }
                        if (0xD800..0xDC00).contains(&out_ch) {
                            surrogate = out_ch;
                        } else {
                            out.push_cp(out_ch);
                        }
                    }
                } else {
                    in_shift = false;
                    if base64bits > 0 {
                        if base64bits >= 6 {
                            s += 1;
                            err = Some("partial character in shift sequence");
                        } else if base64buffer != 0 {
                            s += 1;
                            err = Some("non-zero padding bits in shift sequence");
                        }
                    }
                    if err.is_none() {
                        if surrogate != 0 && decode_direct(ch) {
                            out.push_cp(surrogate);
                        }
                        surrogate = 0;
                        if ch == b'-' {
                            s += 1;
                        }
                    }
                }
            } else if ch == b'+' {
                startinpos = s;
                s += 1;
                if s < e && bytes[s] == b'-' {
                    s += 1;
                    out.s.push('+');
                } else if s < e && !is_b64(bytes[s]) {
                    s += 1;
                    err = Some("ill-formed sequence");
                } else {
                    in_shift = true;
                    surrogate = 0;
                    base64bits = 0;
                    base64buffer = 0;
                }
            } else if decode_direct(ch) {
                s += 1;
                out.s.push(ch as char);
            } else {
                startinpos = s;
                s += 1;
                err = Some("unexpected special character");
            }
            if let Some(reason) = err {
                s = out.error(startinpos, s, reason)?;
            }
        }
        // end of string
        if in_shift {
            in_shift = false;
            if surrogate != 0 || base64bits >= 6 || (base64bits > 0 && base64buffer != 0) {
                s = out.error(startinpos, e, "unterminated shift sequence")?;
                if s < e {
                    continue 'outer;
                }
            }
        }
        break;
    }
    Ok(())
}

fn trie(bytes: &[u8], name: &str, out: &mut Out) -> Result<(), CodecError> {
    let t = &*TABLES;
    let base = t.trie[name];
    let data = &t.data;
    let n = bytes.len();
    let identity = t.ascii_identity.contains(name);
    let mut i = 0usize;
    while i < n {
        if identity && bytes[i] < 0x80 {
            let k = ascii_run(bytes, i);
            out.s.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + k]) });
            i += k;
            continue;
        }
        let mut node = 0usize;
        let mut depth = 0usize;
        loop {
            if i + depth >= n {
                // MBERR_TOOFEW: the rest of the input
                out.error(i, n, "incomplete multibyte sequence")?;
                return Ok(());
            }
            let v = data[base + node * 256 + bytes[i + depth] as usize];
            depth += 1;
            if v == GB4 {
                // gb18030 four-byte sequence: REQUIRE_INBUF(4)
                if i + 4 > n {
                    out.error(i, n, "incomplete multibyte sequence")?;
                    return Ok(());
                }
                let (b1, b2, b3, b4) = (bytes[i] as u32, bytes[i + 1] as u32, bytes[i + 2] as u32, bytes[i + 3] as u32);
                let mut cp = UNDEF;
                if (0x81..=0xFE).contains(&b3) && (0x30..=0x39).contains(&b4) {
                    let lin = |base_b1: u32| (((b1 - base_b1) * 10 + (b2 - 0x30)) * 126 + (b3 - 0x81)) * 10 + (b4 - 0x30);
                    if (0x81..=0x84).contains(&b1) {
                        cp = data[t.gb18030_bmp4 + lin(0x81) as usize];
                    } else if (0x90..=0xE3).contains(&b1) {
                        let c = 0x10000 + lin(0x90);
                        if c <= 0x10FFFF {
                            cp = c;
                        }
                    }
                }
                if cp == UNDEF {
                    i = out.error(i, i + 1, "illegal multibyte sequence")?;
                } else {
                    out.push_cp(cp);
                    i += 4;
                }
                break;
            }
            if v == EUCKR8 {
                if i + 8 > n {
                    out.error(i, n, "incomplete multibyte sequence")?;
                    return Ok(());
                }
                match euckr_makeup(&bytes[i..i + 8]) {
                    Some(cp) => {
                        out.push_cp(cp);
                        i += 8;
                    }
                    None => i = out.error(i, i + 1, "illegal multibyte sequence")?,
                }
                break;
            }
            if v & MORE != 0 && v != UNDEF {
                node = (v & !MORE) as usize;
                continue;
            }
            if v & ERR != 0 && v != UNDEF && v & MORE == 0 {
                let len = (v & !ERR) as usize;
                i = out.error(i, i + len, "illegal multibyte sequence")?;
                break;
            }
            out.push_value(v);
            i += depth;
            break;
        }
    }
    Ok(())
}

fn euckr_makeup(b: &[u8]) -> Option<u32> {
    const NONE: u8 = 127;
    const CHO: [u8; 30] = [0, 1, NONE, 2, NONE, NONE, 3, 4, 5, NONE, NONE, NONE, NONE, NONE, NONE, NONE, 6, 7, 8, NONE, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18];
    const JONG: [u8; 30] = [1, 2, 3, 4, 5, 6, 7, NONE, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, NONE, 18, 19, 20, 21, 22, NONE, 23, 24, 25, 26, 27];
    if b[2] != 0xA4 || b[4] != 0xA4 || b[6] != 0xA4 {
        return None;
    }
    let c = b[3];
    let cho = if (0xA1..=0xBE).contains(&c) { CHO[(c - 0xA1) as usize] } else { NONE };
    let c = b[5];
    let jung = if (0xBF..=0xD3).contains(&c) { c - 0xBF } else { NONE };
    let c = b[7];
    let jong = if c == 0xD4 {
        0
    } else if (0xA1..=0xBE).contains(&c) {
        JONG[(c - 0xA1) as usize]
    } else {
        NONE
    };
    if cho == NONE || jung == NONE || jong == NONE {
        return None;
    }
    Some(0xAC00 + cho as u32 * 588 + jung as u32 * 28 + jong as u32)
}

// --- ISO-2022 ------------------------------------------------------------------------------------

const ESC: u8 = 0x1B;
const SO: u8 = 0x0E;
const SI: u8 = 0x0F;
const LF: u8 = 0x0A;
const CHARSET_DBCS: u8 = 0x80;
const CHARSET_ASCII: u8 = b'B';
const CHARSET_ISO8859_1: u8 = b'A';
const CHARSET_ISO8859_7: u8 = b'F';
const NO_SHIFT: u8 = 1;
const USE_G2: u8 = 2;
const USE_JISX0208_EXT: u8 = 4;

/// (mark, table name) of a designation; table "" = dummy decoder
fn iso_config(name: &str) -> (u8, &'static [(u8, &'static str)]) {
    const KR: &[(u8, &str)] = &[(b'C' | CHARSET_DBCS, "ksx1001")];
    const JP: &[(u8, &str)] = &[(b'B' | CHARSET_DBCS, "jisx0208"), (b'J', "jisx0201_r"), (b'@' | CHARSET_DBCS, "jisx0208")];
    const JP1: &[(u8, &str)] = &[
        (b'B' | CHARSET_DBCS, "jisx0208"),
        (b'D' | CHARSET_DBCS, "jisx0212"),
        (b'J', "jisx0201_r"),
        (b'@' | CHARSET_DBCS, "jisx0208"),
    ];
    const JP2: &[(u8, &str)] = &[
        (b'B' | CHARSET_DBCS, "jisx0208"),
        (b'D' | CHARSET_DBCS, "jisx0212"),
        (b'C' | CHARSET_DBCS, "ksx1001"),
        (b'A' | CHARSET_DBCS, "gb2312"),
        (b'J', "jisx0201_r"),
        (b'@' | CHARSET_DBCS, "jisx0208"),
        (CHARSET_ISO8859_1, ""),
        (CHARSET_ISO8859_7, ""),
    ];
    const JP2004: &[(u8, &str)] = &[
        (b'Q' | CHARSET_DBCS, "jisx0213_2004_1"),
        (b'B' | CHARSET_DBCS, "jisx0208"),
        (b'Q' | CHARSET_DBCS, "jisx0213_2004_1"),
        (b'P' | CHARSET_DBCS, "jisx0213_2004_2"),
    ];
    const JP3: &[(u8, &str)] = &[
        (b'O' | CHARSET_DBCS, "jisx0213_2000_1"),
        (b'B' | CHARSET_DBCS, "jisx0208"),
        (b'O' | CHARSET_DBCS, "jisx0213_2000_1"),
        (b'P' | CHARSET_DBCS, "jisx0213_2000_2"),
    ];
    const JPEXT: &[(u8, &str)] = &[
        (b'B' | CHARSET_DBCS, "jisx0208"),
        (b'D' | CHARSET_DBCS, "jisx0212"),
        (b'J', "jisx0201_r"),
        (b'I', "jisx0201_k"),
        (b'@' | CHARSET_DBCS, "jisx0208"),
    ];
    match name {
        "iso2022_kr" => (0, KR),
        "iso2022_jp" => (NO_SHIFT | USE_JISX0208_EXT, JP),
        "iso2022_jp_1" => (NO_SHIFT | USE_JISX0208_EXT, JP1),
        "iso2022_jp_2" => (NO_SHIFT | USE_G2 | USE_JISX0208_EXT, JP2),
        "iso2022_jp_2004" => (NO_SHIFT | USE_JISX0208_EXT, JP2004),
        "iso2022_jp_3" => (NO_SHIFT | USE_JISX0208_EXT, JP3),
        _ => (NO_SHIFT | USE_JISX0208_EXT, JPEXT),
    }
}

fn iso_lookup(table: &str, data: &[u8]) -> u32 {
    if table.is_empty() {
        return UNDEF;
    }
    let t = &*TABLES;
    let (off, width) = t.iso[table];
    let c = data[0];
    if !(0x20..0x80).contains(&c) {
        return UNDEF;
    }
    if width == 2 {
        t.data[off + (c as usize - 0x20) * 256 + data[1] as usize]
    } else {
        t.data[off + (c as usize - 0x20)]
    }
}

fn iso_width(table: &str) -> usize {
    if table.is_empty() {
        1
    } else {
        TABLES.iso[table].1
    }
}

fn iso2022(bytes: &[u8], name: &str, out: &mut Out) -> Result<(), CodecError> {
    let (flags, designations) = iso_config(name);
    let is_escend = |c: u8| c.is_ascii_uppercase() || c == b'@';
    let is_iso2022esc = |c2: u8| c2 == b'(' || c2 == b')' || c2 == b'$' || c2 == b'.' || c2 == b'&';
    let mut g = [CHARSET_ASCII, CHARSET_ASCII, CHARSET_ASCII, 0u8];
    let mut shifted = false;
    let mut escthroughout = false;
    let n = bytes.len();
    let mut i = 0usize;
    // returns Err(code) like the C decoder: code > 0 = illegal length, -1 = TOOFEW
    while i < n {
        let inleft = n - i;
        let r: Result<(), isize> = (|| {
            let c = bytes[i];
            if escthroughout {
                out.s.push(c as char);
                i += 1;
                if is_escend(c) {
                    escthroughout = false;
                }
                return Ok(());
            }
            match c {
                ESC => {
                    if inleft < 2 {
                        return Err(-1);
                    }
                    let c2 = bytes[i + 1];
                    if is_iso2022esc(c2) {
                        // iso2022processesc
                        let inb = &bytes[i..];
                        let mut esclen = 0usize;
                        let mut k = 1usize;
                        while k < 16 {
                            if k >= inleft {
                                return Err(-1);
                            }
                            if is_escend(inb[k]) {
                                esclen = k + 1;
                                break;
                            } else if flags & USE_JISX0208_EXT != 0 && k + 1 < inleft && inb[k] == b'&' && inb[k + 1] == b'@' {
                                k += 2;
                            }
                            k += 1;
                        }
                        let (charset, designation): (u8, usize);
                        match esclen {
                            0 => return Err(1),
                            3 => {
                                if inb[1] == b'$' {
                                    charset = inb[2] | CHARSET_DBCS;
                                    designation = 0;
                                } else {
                                    charset = inb[2];
                                    if inb[1] == b'(' {
                                        designation = 0;
                                    } else if inb[1] == b')' {
                                        designation = 1;
                                    } else if flags & USE_G2 != 0 && inb[1] == b'.' {
                                        designation = 2;
                                    } else {
                                        return Err(3);
                                    }
                                }
                            }
                            4 => {
                                if inb[1] != b'$' {
                                    return Err(4);
                                }
                                charset = inb[3] | CHARSET_DBCS;
                                if inb[2] == b'(' {
                                    designation = 0;
                                } else if inb[2] == b')' {
                                    designation = 1;
                                } else {
                                    return Err(4);
                                }
                            }
                            6 => {
                                if flags & USE_JISX0208_EXT != 0 && inb[3] == ESC && inb[4] == b'$' && inb[5] == b'B' {
                                    charset = b'B' | CHARSET_DBCS;
                                    designation = 0;
                                } else {
                                    return Err(6);
                                }
                            }
                            l => return Err(l as isize),
                        }
                        if charset != CHARSET_ASCII && !designations.iter().any(|d| d.0 == charset) {
                            return Err(esclen as isize);
                        }
                        g[designation] = charset;
                        i += esclen;
                    } else if flags & USE_G2 != 0 && c2 == b'N' {
                        if inleft < 3 {
                            return Err(-1);
                        }
                        // iso2022processg2
                        let c3 = bytes[i + 2];
                        if g[2] == CHARSET_ISO8859_1 {
                            if c3 < 0x80 {
                                out.s.push(char::from_u32(c3 as u32 + 0x80).unwrap());
                            } else {
                                return Err(3);
                            }
                        } else if g[2] == CHARSET_ISO8859_7 {
                            let c = (c3 ^ 0x80) as u32;
                            if c < 0xa0 {
                                out.push_cp(c);
                            } else if c < 0xc0 && (0x288f3bc9u32 & (1u32 << (c - 0xa0))) != 0 {
                                out.push_cp(c);
                            } else if (0xb4..=0xfe).contains(&c) && (c >= 0xd4 || (0xbffffd77u32 & (1u32 << (c - 0xb4))) != 0) {
                                out.push_cp(0x02d0 + c);
                            } else if c == 0xa1 {
                                out.push_cp(0x2018);
                            } else if c == 0xa2 {
                                out.push_cp(0x2019);
                            } else if c == 0xaf {
                                out.push_cp(0x2015);
                            } else {
                                return Err(3);
                            }
                        } else if g[2] == CHARSET_ASCII {
                            if c3 & 0x80 != 0 {
                                return Err(3);
                            }
                            out.s.push(c3 as char);
                        } else {
                            return Err(-2);
                        }
                        i += 3;
                    } else {
                        out.s.push(ESC as char);
                        escthroughout = true;
                        i += 1;
                    }
                    Ok(())
                }
                SI if flags & NO_SHIFT == 0 => {
                    shifted = false;
                    i += 1;
                    Ok(())
                }
                SO if flags & NO_SHIFT == 0 => {
                    shifted = true;
                    i += 1;
                    Ok(())
                }
                LF => {
                    shifted = false;
                    out.s.push('\n');
                    i += 1;
                    Ok(())
                }
                _ => {
                    if c < 0x20 {
                        out.s.push(c as char);
                        i += 1;
                        return Ok(());
                    }
                    if c >= 0x80 {
                        return Err(1);
                    }
                    let charset = if shifted { g[1] } else { g[0] };
                    if charset == CHARSET_ASCII {
                        out.s.push(c as char);
                        i += 1;
                        return Ok(());
                    }
                    let dsg = designations.iter().find(|d| d.0 == charset).expect("designated charset");
                    let width = iso_width(dsg.1);
                    if inleft < width {
                        return Err(-1);
                    }
                    let decoded = iso_lookup(dsg.1, &bytes[i..i + width]);
                    if decoded == UNDEF {
                        return Err(width as isize);
                    }
                    out.push_value(decoded);
                    i += width;
                    Ok(())
                }
            }
        })();
        match r {
            Ok(()) => {}
            Err(-1) => {
                out.error(i, n, "incomplete multibyte sequence")?;
                break;
            }
            Err(-2) => {
                return Err(CodecError::Decode { start: i, end: i + 1, reason: "internal codec error" });
            }
            Err(len) => {
                i = out.error(i, i + len as usize, "illegal multibyte sequence")?;
            }
        }
    }
    Ok(())
}

fn hz(bytes: &[u8], out: &mut Out) -> Result<(), CodecError> {
    let t = &*TABLES;
    let n = bytes.len();
    let mut i = 0usize;
    let mut gb = false;
    while i < n {
        let c = bytes[i];
        let inleft = n - i;
        let mut err: isize = 0;
        if c == b'~' {
            if inleft < 2 {
                err = -1;
            } else {
                let c2 = bytes[i + 1];
                if c2 == b'~' && !gb {
                    out.s.push('~');
                    i += 2;
                } else if c2 == b'{' && !gb {
                    gb = true;
                    i += 2;
                } else if c2 == b'\n' && !gb {
                    i += 2;
                } else if c2 == b'}' && gb {
                    gb = false;
                    i += 2;
                } else {
                    err = 1;
                }
            }
        } else if c & 0x80 != 0 {
            err = 1;
        } else if !gb {
            out.s.push(c as char);
            i += 1;
        } else if inleft < 2 {
            err = -1;
        } else {
            let v = t.data[t.hz + c as usize * 256 + bytes[i + 1] as usize];
            if v == UNDEF {
                err = 1;
            } else {
                out.push_value(v);
                i += 2;
            }
        }
        if err == -1 {
            out.error(i, n, "incomplete multibyte sequence")?;
            break;
        } else if err > 0 {
            i = out.error(i, i + err as usize, "illegal multibyte sequence")?;
        }
    }
    Ok(())
}

/// bytes.decode(encoding) with errors="strict": None on LookupError or UnicodeDecodeError
pub fn decode_strict(bytes: &[u8], encoding: &str) -> Option<String> {
    decode(bytes, encoding, Errors::Strict).ok()
}

/// is `encoding` a known (decodable) codec
pub fn is_known(encoding: &str) -> bool {
    lookup(encoding).is_ok()
}
