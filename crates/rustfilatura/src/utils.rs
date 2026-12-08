//! Port of trafilatura/utils.py

use crate::dom::{self, Node, Tags};
use crate::errors::{Error, Result};
use crate::lazy_re;
use crate::pystr;
use crate::settings::Extractor;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{LazyLock, Mutex};

/// accepted input for HTML loading
#[derive(Clone, Copy, Debug)]
pub enum HtmlInput<'a> {
    Str(&'a str),
    Bytes(&'a [u8]),
    Tree(Node),
}

pub const UNICODE_ALIASES: [&str; 2] = ["utf-8", "utf_8"];

lazy_re!(DOCTYPE_TAG, "^< ?! ?DOCTYPE[^>]*/[^<>]*>", crate::pyre::I);
lazy_re!(FAULTY_HTML, r"(<html.*?)\s*/>", crate::pyre::I);
lazy_re!(HTML_STRIP_TAGS, r"(<!--.*?-->|<[^>]*>)");
// control characters: bytes(range(9)) + b"\x0b\x0c" + bytes(range(14, 32)) + "\ufffe\uffff"
lazy_re!(INVALID_XML_CHARS, "[\\x00-\\x08\\x0b\\x0c\\x0e-\\x1f\\ufffe\\uffff]");
lazy_re!(
    INVALID_XML_CHARREFS,
    r"&#(?:0*(?:[0-8]|1[124-9]|2[0-9]|3[01]|6553[45])(?![0-9])|[xX]0*(?:[0-8bBcCeEfF]|1[0-9a-fA-F]|[fF]{3}[eEfF])(?![0-9a-fA-F]));?"
);
lazy_re!(URL_BLACKLIST_REGEX, r"^https?://|/+$");
lazy_re!(IMAGE_EXTENSION, r"\S\.(avif|bmp|gif|hei[cf]|jpe?g|png|webp)(\b|$)", crate::pyre::I);
lazy_re!(RE_HTML_LANG, r"([a-z]{2})");
lazy_re!(
    RE_FILTER,
    r"\W*(Drucken|E-?Mail|Facebook|Flipboard|Google|Instagram|Linkedin|Mail|PDF|Pinterest|Pocket|Print|QQ|Reddit|Twitter|WeChat|WeiBo|Whatsapp|Xing|Mehr zum Thema:?|More on this.{,8}$)$",
    crate::pyre::I
);
lazy_re!(LANG_SPLIT_RE, r"[\s,;]+");
lazy_re!(LANG_PART_RE, r"[-_]");
lazy_re!(LOOKS_FULL_HTML, r"^\s*<(?:html|!doctype)", crate::pyre::I);
lazy_re!(LOOKS_FULL_HTML_BYTES, r"^[ \t\n\r\x0b\x0c]*<(?:html|!doctype)", crate::pyre::I);
lazy_re!(HAS_XML_ENCODING, "^(<\\?xml[^>]+)\\s+encoding\\s*=\\s*[\"'][^\"']*[\"'](\\s*\\?>|)");

pub const FORMATTING_PROTECTED: &[&str] = &["cell", "head", "hi", "item", "p", "quote", "ref", "td"];
pub const SPACING_PROTECTED: &[&str] = &["code", "pre"];
pub const TARGET_LANG_ATTRS: [&str; 2] = ["http-equiv=\"content-language\"", "property=\"og:locale\""];
pub const LINK_FARM_RATIO: f64 = 0.9;
pub const MAX_MEMBERS: usize = 1000;

// ---------------------------------------------------------------------------
// decompression
// ---------------------------------------------------------------------------

fn bounded_gzip_members(mut raw: &[u8], max_size: usize) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    for _ in 0..MAX_MEMBERS {
        let mut dec = flate2::bufread::GzDecoder::new(raw);
        let limit = (max_size + 1).saturating_sub(out.len());
        let mut buf = Vec::new();
        let res = (&mut dec).take(limit as u64).read_to_end(&mut buf);
        out.extend_from_slice(&buf);
        if res.is_err() || out.len() > max_size {
            return None;
        }
        // the member must be complete (eof): check there is no more data to read
        let mut probe = [0u8; 1];
        match dec.read(&mut probe) {
            Ok(0) => {}
            _ => return None,
        }
        raw = dec.into_inner();
        while let Some((&0, rest)) = raw.split_first() {
            raw = rest;
        }
        if raw.is_empty() {
            return Some(out);
        }
    }
    None
}

fn bounded_inflate(raw: &[u8], max_size: usize) -> Option<Vec<u8>> {
    let mut dec = flate2::bufread::ZlibDecoder::new(raw);
    let mut buf = Vec::new();
    let res = (&mut dec).take((max_size + 1) as u64).read_to_end(&mut buf);
    if res.is_err() || buf.len() > max_size {
        return None;
    }
    let mut probe = [0u8; 1];
    match dec.read(&mut probe) {
        Ok(0) => Some(buf),
        _ => None,
    }
}

/// handle_compressed_file (no brotli / zstd: optional dependencies of trafilatura)
pub fn handle_compressed_file(filecontent: &[u8], max_size: Option<usize>) -> Vec<u8> {
    let max_size = max_size.unwrap_or_else(|| {
        crate::settings::DEFAULT_CONFIG.getint("DEFAULT", "MAX_FILE_SIZE").unwrap_or(20_000_000) as usize
    });
    if filecontent.len() >= 3 && &filecontent[..3] == b"\x1f\x8b\x08" {
        if let Some(v) = bounded_gzip_members(filecontent, max_size) {
            return v;
        }
        crate::pylog!(WARNING, "utils", "invalid or oversized GZ file");
    } else if let Some(v) = bounded_inflate(filecontent, max_size) {
        return v;
    }
    filecontent.to_vec()
}

/// detect_encoding: list of encodings guessed for non-UTF-8 input
pub fn detect_encoding(bytesobject: &[u8]) -> Vec<String> {
    if std::str::from_utf8(bytesobject).is_ok() {
        return vec!["utf-8".to_string()];
    }
    let guesses = crate::charset::guesses_trafilatura(bytesobject);
    guesses.into_iter().filter(|g| !UNICODE_ALIASES.contains(&g.as_str())).collect()
}

/// decode_file
pub fn decode_file_bytes(filecontent: &[u8], max_size: Option<usize>) -> String {
    let filecontent = handle_compressed_file(filecontent, max_size);
    if let Ok(s) = String::from_utf8(filecontent.clone()) {
        return s;
    }
    for enc in detect_encoding(&filecontent) {
        if let Some(s) = crate::codecs::decode_strict(&filecontent, &enc) {
            // `htmltext or str(filecontent, "utf-8", errors="replace")`
            if s.is_empty() {
                break;
            }
            return s;
        }
        crate::pylog!(WARNING, "utils", "wrong encoding detected: %s", &enc);
    }
    crate::surrogates::decode_utf8_replace(&filecontent)
}

pub fn is_dubious_html(beginning: &str) -> bool {
    !beginning.contains("html")
}

fn is_invalid_xml_byte(b: u8) -> bool {
    // C0 controls except \t \n \r (non-short-circuiting, so that it vectorizes)
    (b < 32) & (b != b'\t') & (b != b'\n') & (b != b'\r')
}

/// any byte of INVALID_XML_CHARS: C0 controls other than \t \n \r, or U+FFFE / U+FFFF
/// (UTF-8 EF BF BE / EF BF BF), in one pass
fn has_invalid_xml_chars(b: &[u8]) -> bool {
    // branch-free over 64-byte blocks (vectorized), early exit between blocks
    let mut blocks = b.chunks_exact(64);
    for blk in &mut blocks {
        let mut hit = false;
        for &c in blk {
            hit |= is_invalid_xml_byte(c);
        }
        if hit {
            return true;
        }
    }
    if blocks.remainder().iter().any(|&c| is_invalid_xml_byte(c)) {
        return true;
    }
    memchr::memmem::find_iter(b, b"\xEF\xBF").any(|i| matches!(b.get(i + 2), Some(0xBE) | Some(0xBF)))
}

/// repair_faulty_html
pub fn repair_faulty_html(htmlstring: String, beginning: &str) -> String {
    repair_faulty_html_cow(std::borrow::Cow::Owned(htmlstring), beginning).into_owned()
}

/// repair_faulty_html, copying the document only when a repair changes it
pub fn repair_faulty_html_cow<'a>(htmlstring: std::borrow::Cow<'a, str>, beginning: &str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let mut htmlstring = htmlstring;
    // data = htmlstring.encode("ascii", "replace"): only ASCII bytes matter below
    if has_invalid_xml_chars(htmlstring.as_bytes()) {
        htmlstring = Cow::Owned(INVALID_XML_CHARS.sub("", &htmlstring, 0));
    }
    // INVALID_XML_CHARREFS.search / .sub, with an exact hand-written scanner
    let spans = invalid_charref_spans(&htmlstring);
    if !spans.is_empty() {
        let mut out = String::with_capacity(htmlstring.len());
        let mut last = 0;
        for (a, b) in spans {
            out.push_str(&htmlstring[last..a]);
            last = b;
        }
        out.push_str(&htmlstring[last..]);
        htmlstring = Cow::Owned(out);
    }
    if beginning.contains("doctype") {
        let (firstline, rest, has_newline) = match htmlstring.find('\n') {
            Some(i) => (&htmlstring[..i], &htmlstring[i + 1..], true),
            None => (&htmlstring[..], "", false),
        };
        let cleaned = DOCTYPE_TAG.sub("", firstline, 1);
        // firstline + "\n" + rest is the original text when nothing was removed and the
        // newline existed: keep it as is
        if !(has_newline && cleaned == firstline) {
            htmlstring = Cow::Owned(format!("{}\n{}", cleaned, rest));
        }
    }
    let head = pystr::prefix_chars(&htmlstring, 4096);
    let mut do_fix = false;
    for line in pystr::splitlines_iter(head).take(4) {
        if line.contains("<html") && line.ends_with("/>") {
            do_fix = true;
            break;
        }
    }
    if do_fix {
        htmlstring = Cow::Owned(FAULTY_HTML.sub("\\1>", &htmlstring, 1));
    }
    htmlstring
}

/// Spans matched by INVALID_XML_CHARREFS (non-overlapping, left to right).
/// The regex matches "&#" + a full ASCII digit run (decimal) or "x"/"X" + a full hex digit run
/// whose value is a forbidden control/non-character code point, plus an optional ";".
pub fn invalid_charref_spans(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let finder = memchr::memmem::Finder::new(b"&#");
    let mut pos = 0;
    while let Some(off) = finder.find(&b[pos..]) {
        let p = pos + off;
        let q = p + 2;
        let mut end = None;
        if q < b.len() && b[q].is_ascii_digit() {
            let mut e = q;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            let run = &s[q..e];
            let stripped = run.trim_start_matches('0');
            let ok = if stripped.len() > 5 {
                false
            } else {
                let v: u32 = if stripped.is_empty() { 0 } else { stripped.parse().unwrap() };
                v <= 8 || v == 11 || v == 12 || (14..=31).contains(&v) || v == 65534 || v == 65535
            };
            if ok {
                end = Some(e);
            }
        } else if q < b.len() && (b[q] == b'x' || b[q] == b'X') {
            let h = q + 1;
            let mut e = h;
            while e < b.len() && b[e].is_ascii_hexdigit() {
                e += 1;
            }
            if e > h {
                let stripped = s[h..e].trim_start_matches('0');
                let ok = if stripped.len() > 4 {
                    false
                } else {
                    let v = if stripped.is_empty() { 0 } else { u32::from_str_radix(stripped, 16).unwrap() };
                    v <= 8 || v == 0xb || v == 0xc || v == 0xe || v == 0xf || (0x10..=0x1f).contains(&v) || v == 0xfffe || v == 0xffff
                };
                if ok {
                    end = Some(e);
                }
            }
        }
        match end {
            Some(mut e) => {
                if e < b.len() && b[e] == b';' {
                    e += 1;
                }
                out.push((p, e));
                pos = e;
            }
            None => pos = p + 1,
        }
    }
    out
}

pub const BLOCK_TAGS: &[&str] = &[
    "address", "blockquote", "caption", "center", "col", "colgroup", "dd", "del", "dir", "div", "dl", "dt",
    "fieldset", "form", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "ins", "isindex", "legend", "li", "menu",
    "noscript", "ol", "optgroup", "option", "p", "pre", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul",
];

/// lxml.html.fromstring(text, parser=trafilatura's HTML parser)
pub fn html_fromstring(text: &str, remove_comments: bool) -> Result<Node> {
    html_fromstring_mode(text, remove_comments, false)
}

/// Lone surrogates (from Python str input or JSON escapes) are carried as plane-16 private-use
/// characters (json::surrogate_char): U+100000..U+1007FF, UTF-8 F4 80 80..9F xx
#[inline]
fn has_surrogate_chars(text: &str) -> bool {
    let b = text.as_bytes();
    memchr::memchr_iter(0xF4, b).any(|i| b.get(i + 1) == Some(&0x80) && b.get(i + 2).is_some_and(|&c| c < 0xA0))
}

/// What libxml2 receives when lxml parses a Python str: the PEP-393 buffer is decoded as
/// Latin-1/UCS-2/UCS-4, so surrogate pairs combine and decoding stops at the first unpaired
/// surrogate (the rest of the input is not seen).
pub fn lxml_unicode_view(text: &str) -> std::borrow::Cow<'_, str> {
    if !has_surrogate_chars(text) {
        return std::borrow::Cow::Borrowed(text);
    }
    use crate::json::{is_surrogate_char, surrogate_value};
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !is_surrogate_char(c) {
            out.push(c);
            continue;
        }
        let hi = surrogate_value(c);
        match chars.peek() {
            Some(&n) if (0xD800..0xDC00).contains(&hi) && is_surrogate_char(n) && (0xDC00..0xE000).contains(&surrogate_value(n)) => {
                let lo = surrogate_value(n);
                chars.next();
                out.push(char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)).unwrap());
            }
            _ => break,
        }
    }
    std::borrow::Cow::Owned(out)
}

/// `text.encode("utf-8", "surrogatepass")`: surrogates become ED A0..BF xx
pub fn surrogatepass_bytes(text: &str) -> std::borrow::Cow<'_, [u8]> {
    if !has_surrogate_chars(text) {
        return std::borrow::Cow::Borrowed(text.as_bytes());
    }
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        if crate::json::is_surrogate_char(c) {
            let u = crate::json::surrogate_value(c);
            out.extend_from_slice(&[0xE0 | (u >> 12) as u8, 0x80 | ((u >> 6) & 0x3F) as u8, 0x80 | (u & 0x3F) as u8]);
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    std::borrow::Cow::Owned(out)
}

/// lxml.html.fromstring on str (bytes_mode=false) or on its UTF-8 bytes (bytes_mode=true)
pub fn html_fromstring_mode(text: &str, remove_comments: bool, bytes_mode: bool) -> Result<Node> {
    let is_full_html = if bytes_mode {
        LOOKS_FULL_HTML_BYTES.matches_at_start(text)
    } else {
        LOOKS_FULL_HTML.matches_at_start(text)
    };
    let data: std::borrow::Cow<'_, [u8]> = if bytes_mode {
        surrogatepass_bytes(text)
    } else {
        match lxml_unicode_view(text) {
            std::borrow::Cow::Borrowed(s) => std::borrow::Cow::Borrowed(s.as_bytes()),
            std::borrow::Cow::Owned(s) => std::borrow::Cow::Owned(s.into_bytes()),
        }
    };
    let doc = dom::parse_html_document(&data, Some("UTF-8"), remove_comments, true, false)?
        .ok_or_else(|| Error::parser("Document is empty"))?;
    lxml_html_postprocess(doc, is_full_html)
}

/// the part of lxml.html.fromstring after document_fromstring()
pub fn lxml_html_postprocess(doc: Node, is_full_html: bool) -> Result<Node> {
    if is_full_html {
        return Ok(doc);
    }
    let bodies = doc.findall("body");
    let body = if !bodies.is_empty() {
        let body = bodies[0];
        for other in bodies.iter().skip(1) {
            if let Some(t) = other.text() {
                if body.len() > 0 {
                    let last = body.child(-1).unwrap();
                    let v = last.tail().unwrap_or_default() + &t;
                    last.set_tail(Some(&v))?;
                } else {
                    let v = body.text().unwrap_or_default() + &t;
                    body.set_text(Some(&v))?;
                }
            }
            body.extend(&other.children())?;
            other.drop_tree()?;
        }
        Some(body)
    } else {
        None
    };
    let heads = doc.findall("head");
    if !heads.is_empty() {
        let head = heads[0];
        for other in heads.iter().skip(1) {
            head.extend(&other.children())?;
            other.drop_tree()?;
        }
        return Ok(doc);
    }
    let body = match body {
        None => return Ok(doc),
        Some(b) => b,
    };
    let body_text_blank = body.text().map_or(true, |t| pystr::strip(&t).is_empty());
    if body.len() == 1
        && body_text_blank
        && body.child(-1).unwrap().tail().map_or(true, |t| pystr::strip(&t).is_empty())
    {
        return Ok(body.child(0).unwrap());
    }
    let has_block = body.iter(Tags::Elements).any(|e| BLOCK_TAGS.contains(&e.tag()));
    body.set_tag(if has_block { "div" } else { "span" })?;
    Ok(body)
}

/// fromstring_bytes(htmlobject)
pub fn fromstring_bytes(htmlobject: &str) -> Option<Node> {
    match html_fromstring_mode(htmlobject, true, true) {
        Ok(t) => Some(t),
        Err(e) => {
            crate::pylog!(ERROR, "utils", "lxml parser bytestring %s", e.msg);
            None
        }
    }
}

/// same, used by external.try_readability
pub fn fromstring_bytes_bytesmode(htmlobject: &str) -> Option<Node> {
    fromstring_bytes(htmlobject)
}

pub const HEAD_CONTENT_TAGS: &[&str] = &["base", "link", "meta", "noscript", "script", "style", "template", "title"];

fn relocate_head_content(tree: Node) -> Result<()> {
    let head = match tree.find("head") {
        Some(h) => h,
        None => return Ok(()),
    };
    let moved: Vec<Node> =
        head.children().into_iter().filter(|c| c.is_element() && !HEAD_CONTENT_TAGS.contains(&c.tag())).collect();
    if moved.is_empty() {
        return Ok(());
    }
    let body = match tree.find("body") {
        Some(b) => b,
        None => {
            // tree.makeelement("body"): element in the same (HTML) document context
            let b = dom::html_element("body")?;
            tree.append(b)?;
            b
        }
    };
    if let Some(t) = body.text().filter(|t| !t.is_empty()) {
        let last = *moved.last().unwrap();
        let v = last.tail().unwrap_or_default() + &t;
        last.set_tail(Some(&v))?;
        body.set_text(None)?;
    }
    for (index, child) in moved.iter().enumerate() {
        body.insert(index as isize, *child)?;
    }
    Ok(())
}

/// load_html(htmlobject, max_size)
pub fn load_html(input: HtmlInput, max_size: Option<usize>) -> Result<Option<Node>> {
    // borrowed str input is only copied if a repair changes it
    let text: std::borrow::Cow<'_, str> = match input {
        HtmlInput::Tree(n) => return Ok(Some(n)),
        HtmlInput::Str(s) => std::borrow::Cow::Borrowed(s),
        HtmlInput::Bytes(b) => std::borrow::Cow::Owned(decode_file_bytes(b, max_size)),
    };
    let beginning = pystr::lower(pystr::prefix_chars(&text, 50));
    let check_flag = is_dubious_html(&beginning);
    let text = repair_faulty_html_cow(text, &beginning);
    let mut fallback_parse = false;
    let mut tree: Option<Node>;
    if HAS_XML_ENCODING.matches_at_start(&text) {
        tree = fromstring_bytes(&text);
        fallback_parse = true;
    } else {
        tree = match html_fromstring(&text, true) {
            Ok(t) => Some(t),
            Err(e) => {
                // a ValueError goes to the bytes parser silently, other errors are logged
                if !e.is_value_error() {
                    crate::pylog!(ERROR, "utils", "lxml parsing failed: %s", e.msg);
                }
                None
            }
        };
    }
    if (tree.is_none() || tree.unwrap().len() < 1) && !fallback_parse {
        tree = fromstring_bytes(&text);
    }
    if let Some(t) = tree {
        if check_flag && t.len() < 2 {
            crate::pylog!(ERROR, "utils", "parsed tree length: %s, wrong data type or not valid HTML", t.len());
            tree = None;
        }
    }
    if let Some(t) = tree {
        relocate_head_content(t)?;
    }
    Ok(tree)
}

/// copy_clean_tree(tree)
pub fn copy_clean_tree(tree: Node) -> Result<Node> {
    let tree = tree.deepcopy();
    dom::strip_tags(tree, Tags::CommentsPis);
    if INVALID_XML_CHARS.is_match(&tree.itertext_concat()) {
        let elems: Vec<Node> = tree.iter(Tags::Any).collect();
        for elem in elems {
            if let Some(t) = elem.text().filter(|t| !t.is_empty()) {
                elem.set_text(Some(&INVALID_XML_CHARS.sub("", &t, 0)))?;
            }
            if let Some(t) = elem.tail().filter(|t| !t.is_empty()) {
                elem.set_tail(Some(&INVALID_XML_CHARS.sub("", &t, 0)))?;
            }
        }
    }
    Ok(tree)
}

/// safe_relative_url(baseurl, url)
pub fn safe_relative_url(baseurl: &str, url: &str) -> String {
    crate::courlan::fix_relative_urls(baseurl, url).unwrap_or_default()
}

/// document_base_url(tree, url)
pub fn document_base_url(tree: Node, url: Option<&str>) -> Option<String> {
    for elem in tree.iter(Tags::Names(&["base"])) {
        if let Some(href) = elem.get("href") {
            let href = pystr::strip(&href);
            let base = match url {
                Some(u) if !u.is_empty() => safe_relative_url(u, href),
                _ => href.to_string(),
            };
            return match crate::urlparse::urlsplit(&base) {
                Ok(parts) if (parts.scheme == "http" || parts.scheme == "https") && !parts.netloc.is_empty() => {
                    Some(base)
                }
                Ok(_) => url.map(|s| s.to_string()),
                // urlsplit raising ValueError propagates in Python
                Err(_) => url.map(|s| s.to_string()),
            };
        }
    }
    url.map(|s| s.to_string())
}

pub const ZERO_WIDTH_JOINERS: [char; 2] = ['\u{200c}', '\u{200d}'];

#[inline]
fn printable_or_space(c: char) -> bool {
    pystr::is_printable_c(c) || pystr::is_space(c) || c == '\u{200c}' || c == '\u{200d}'
}

/// remove_control_characters(string)
pub fn remove_control_characters(s: &str) -> String {
    if pystr::isprintable(s) || s.chars().filter(|c| !pystr::is_space(*c)).all(pystr::is_printable_c) {
        return s.to_string();
    }
    s.chars().filter(|c| printable_or_space(*c)).collect()
}

pub fn normalize_unicode(s: &str) -> String {
    crate::unicode_norm::nfc(s)
}

/// line_processing(line, preserve_space, trailing_space)
pub fn line_processing(line: &str, preserve_space: bool, trailing_space: bool) -> Option<String> {
    let replaced = line.replace("&#13;", "\r").replace("&#10;", "\n").replace("&nbsp;", "\u{a0}");
    let cleaned = remove_control_characters(&replaced);
    let mut new_line: Option<String> = Some(cleaned.clone());
    if !preserve_space {
        let t = pystr::trim(&cleaned);
        if t.is_empty() {
            new_line = None;
        } else if trailing_space {
            let first = line.chars().next().unwrap();
            let last = line.chars().last().unwrap();
            let before = if pystr::is_space(first) { " " } else { "" };
            let after = if pystr::is_space(last) { " " } else { "" };
            new_line = Some(format!("{}{}{}", before, t, after));
        } else {
            new_line = Some(t);
        }
    }
    if let Some(nl) = &new_line {
        if nl.contains('\u{200c}') || nl.contains('\u{200d}') {
            let removed: String = nl.chars().filter(|c| *c != '\u{200c}' && *c != '\u{200d}').collect();
            if pystr::strip(&removed).is_empty() {
                new_line = None;
            }
        }
    }
    new_line
}

/// sanitize(text, preserve_space, trailing_space)
pub fn sanitize(text: &str, preserve_space: bool, trailing_space: bool) -> Option<String> {
    if trailing_space {
        return line_processing(text, preserve_space, true);
    }
    let mut out = String::with_capacity(text.len());
    let mut first = true;
    for line in pystr::splitlines(text) {
        if let Some(l) = line_processing(line, preserve_space, false) {
            if l.is_empty() {
                continue;
            }
            if !first {
                out.push('\n');
            }
            first = false;
            out.push_str(&l);
        }
    }
    Some(out.replace('\u{2424}', ""))
}

/// sanitize_tree(tree)
pub fn sanitize_tree(tree: Node) -> Result<Node> {
    let elems: Vec<Node> = tree.iter(Tags::Any).collect();
    // tree.iter() is live in Python but nothing structural changes here
    for elem in elems {
        let parent_tag = elem.parent().map(|p| p.tag().to_string()).unwrap_or_default();
        let preserve_space = SPACING_PROTECTED.contains(&elem.tag()) || SPACING_PROTECTED.contains(&parent_tag.as_str());
        let trailing_space = FORMATTING_PROTECTED.contains(&elem.tag())
            || FORMATTING_PROTECTED.contains(&parent_tag.as_str())
            || preserve_space;
        for (attribute, value) in elem.attrib_items() {
            if attribute.contains(':') {
                // tree.nsmap: trafilatura output trees carry no namespace declarations
                let prefix = attribute.split(':').next().unwrap();
                if value.is_empty() || !tree_nsmap_has(tree, prefix) {
                    elem.del_attr(&attribute);
                }
            }
        }
        if let Some(t) = elem.text().filter(|t| !t.is_empty()) {
            elem.set_text(sanitize(&t, preserve_space, trailing_space).as_deref())?;
        }
        if let Some(t) = elem.tail().filter(|t| !t.is_empty()) {
            elem.set_tail(sanitize(&t, preserve_space, trailing_space).as_deref())?;
        }
    }
    Ok(tree)
}

fn tree_nsmap_has(tree: Node, prefix: &str) -> bool {
    tree.nsmap_prefixes().iter().any(|p| p.as_deref() == Some(prefix))
}

/// trim(string): " ".join(string.split())
#[inline]
pub fn trim(s: &str) -> String {
    pystr::trim(s)
}

/// trim() of an owned string (no copy when already normalized)
#[inline]
pub fn trim_owned(s: String) -> String {
    pystr::trim_owned(s)
}

pub const PLACEHOLDER_IMAGES: [&str; 7] = ["blank", "dummy", "spacer", "placeholder", "pixel", "1x1", "transparent"];

/// image_src(element)
pub fn image_src(element: Node) -> Option<String> {
    let mut placeholder = None;
    for attr in ["data-src", "data-lazy-src", "data-original", "src"] {
        let src_raw = element.get(attr).unwrap_or_default();
        let src = pystr::strip(&src_raw);
        if is_image_file(Some(src)) {
            if attr == "src" {
                let first = src.split('?').next().unwrap();
                let fname = first.rsplit('/').next().unwrap();
                let low = pystr::lower(fname);
                if PLACEHOLDER_IMAGES.iter().any(|p| low.starts_with(p)) {
                    placeholder = Some(src.to_string());
                    continue;
                }
            }
            return Some(src.to_string());
        }
    }
    let items = element.attrib_items();
    for (a, v) in items.iter() {
        if a.starts_with("data-src") && !a.contains("srcset") && is_image_file(Some(v)) {
            return Some(v.clone());
        }
    }
    let mut srcset_attrs: Vec<String> = vec!["data-srcset".into(), "srcset".into()];
    for (a, _) in items.iter() {
        if a.contains("srcset") && a != "data-srcset" && a != "srcset" {
            srcset_attrs.push(a.clone());
        }
    }
    for attr in srcset_attrs {
        let val = element.get(&attr).unwrap_or_default();
        for url in pystr::split_ws_iter(&val) {
            let u = url.trim_end_matches(',');
            if is_image_file(Some(u)) {
                return Some(u.to_string());
            }
        }
    }
    placeholder
}

/// is_image_file(imagesrc)
pub fn is_image_file(imagesrc: Option<&str>) -> bool {
    match imagesrc {
        None => false,
        Some(s) => {
            if pystr::len(s) > 8192 {
                return false;
            }
            IMAGE_EXTENSION.is_match(s)
        }
    }
}

/// is_acceptable_length(my_len, options, url), with trafilatura's log records
pub fn is_acceptable_length_logged(my_len: usize, options: &Extractor, url: Option<&str>) -> bool {
    let url = url.filter(|u| !u.is_empty()).or(options.url.as_deref());
    if (my_len as i64) < options.min_file_size {
        crate::pylog!(ERROR, "utils", "too small/incorrect for URL %s", url);
        return false;
    }
    if (my_len as i64) > options.max_file_size {
        crate::pylog!(ERROR, "utils", "too large: length %s for URL %s", my_len, url);
        return false;
    }
    true
}

pub fn is_acceptable_length(my_len: usize, options: &Extractor) -> bool {
    (my_len as i64) >= options.min_file_size && (my_len as i64) <= options.max_file_size
}

/// check_html_lang(tree, target_language, strict)
pub fn check_html_lang(tree: Node, target_language: &str, strict: bool) -> bool {
    for attr in TARGET_LANG_ATTRS {
        let elems = tree.findall(&format!(".//meta[@{}][@content]", attr));
        if !elems.is_empty() {
            for elem in &elems {
                let content = pystr::lower(&elem.get_or_empty("content"));
                if RE_HTML_LANG.split(&content, 0).iter().any(|p| *p == Some(target_language)) {
                    return true;
                }
            }
            return false;
        }
    }
    if strict {
        if let Ok(elems) = crate::xpath::xpath_nodes(tree, "//html[@lang]") {
            if !elems.is_empty() {
                for elem in &elems {
                    let content = pystr::lower(&elem.get_or_empty("lang"));
                    if RE_HTML_LANG.split(&content, 0).iter().any(|p| *p == Some(target_language)) {
                        return true;
                    }
                }
                return false;
            }
        }
    }
    true
}

/// language_code(value)
pub fn language_code(value: Option<&str>) -> Option<String> {
    let value = value?;
    for part in LANG_SPLIT_RE.split_str(value) {
        let first = LANG_PART_RE.split(part, 1)[0].unwrap_or("");
        let code = pystr::lower(first);
        if pystr::len(&code) == 2 && code.is_ascii() && pystr::isalpha(&code) {
            return Some(code);
        }
    }
    None
}

/// The language detector (py3langid in trafilatura, an optional dependency): `classify`
/// returns the language of a text, `languages` are the codes it can return. Installed by the
/// Python package when py3langid is importable; absent otherwise (LANGID_FLAG False).
pub struct LangDetector {
    pub classify: Box<dyn Fn(&str) -> Option<String> + Send + Sync>,
    pub languages: std::collections::HashSet<String>,
}

static LANG_DETECTOR: std::sync::RwLock<Option<std::sync::Arc<LangDetector>>> = std::sync::RwLock::new(None);

pub fn set_lang_detector(detector: Option<LangDetector>) {
    *LANG_DETECTOR.write().unwrap_or_else(|e| e.into_inner()) = detector.map(std::sync::Arc::new);
}

fn lang_detector() -> Option<std::sync::Arc<LangDetector>> {
    LANG_DETECTOR.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// LANGID_FLAG: a language detector is installed
pub fn langid_flag() -> bool {
    lang_detector().is_some()
}

/// language_classifier(temp_text, temp_comments): the language of the longer of the two
pub fn language_classifier(temp_text: &str, temp_comments: &str) -> Option<String> {
    let Some(d) = lang_detector() else {
        crate::pylog!(WARNING, "utils", "Language detector not installed, skipping detection");
        return None;
    };
    if pystr::len(temp_text) > pystr::len(temp_comments) {
        (d.classify)(temp_text)
    } else {
        (d.classify)(temp_comments)
    }
}

/// detectable_languages(): None without a detector
pub fn detectable_languages() -> Option<std::collections::HashSet<String>> {
    lang_detector().map(|d| d.languages.clone())
}

/// language_filter(temp_text, temp_comments, target_language, docmeta) -> is_not_target
pub fn language_filter(temp_text: &str, temp_comments: &str, target_language: &str, language: &mut Option<String>, url: Option<&str>) -> bool {
    let detected = language_classifier(temp_text, temp_comments);
    if detected.is_some() {
        *language = detected.clone();
    }
    if let Some(available) = detectable_languages() {
        if !available.contains(target_language) {
            // the detector can never return this language: no filtering
            crate::pylog!(WARNING, "utils", "target language not available in the detector, skipping filter: %s", target_language);
            return false;
        }
    }
    if matches!(&detected, Some(d) if d != target_language) {
        crate::pylog!(WARNING, "utils", "wrong language: %s %s", language.as_deref(), url);
        return true;
    }
    false
}

/// textfilter(element)
pub fn textfilter(element: Node) -> bool {
    let testtext = match element.text() {
        None => element.tail(),
        Some(t) => Some(t),
    };
    match testtext {
        None => true,
        Some(t) => {
            if t.is_empty() || pystr::isspace(&t) {
                return true;
            }
            pystr::splitlines_iter(&t).any(|line| RE_FILTER.matches_at_start(line))
        }
    }
}

/// text_chars_test(string)
pub fn text_chars_test(s: Option<&str>) -> bool {
    match s {
        None => false,
        Some(s) => {
            if s.is_empty() {
                return false;
            }
            if s.contains('\u{200c}') || s.contains('\u{200d}') {
                let r: String = s.chars().filter(|c| *c != '\u{200c}' && *c != '\u{200d}').collect();
                return !r.is_empty() && !pystr::isspace(&r);
            }
            !pystr::isspace(s)
        }
    }
}

// cache for line_processing (lru_cache(maxsize=1024) in Python: pure function)
#[allow(dead_code)]
static LINE_CACHE: LazyLock<Mutex<HashMap<String, Option<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn error_kind_is_value(e: &Error) -> bool {
    e.is_value_error()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn charrefs_equal_regex() {
        let samples = [
            "a&#0;b&#00;c&#9;d&#10;e&#11;&#13;&#14&#31;&#32;&#65534;&#65535;&#065535;&#655350;&#x0;&#x00;&#x9;&#xA;&#xb;&#xC;&#xd;&#xE;&#x1f;&#x20;&#xFFFE;&#x0ffff;&#xfffff;&#x;&#;&#&#1",
            "&#12;;&#x1F;x&#xFFFF",
        ];
        for s in samples {
            let a: Vec<(usize, usize)> = INVALID_XML_CHARREFS.find_iter(s).iter().map(|m| (m.start(), m.end())).collect();
            assert_eq!(a, invalid_charref_spans(s), "{}", s);
        }
    }
}
