//! Port of CPython 3.12 `urllib.parse` (the parts used by trafilatura and courlan).

use crate::errors::{Error, Result};

const USES_RELATIVE: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms", "prospero", "rtsp",
    "rtsps", "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
const USES_NETLOC: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "telnet", "imap", "wais", "file", "mms", "https", "shttp", "snews",
    "prospero", "rtsp", "rtsps", "rtspu", "rsync", "svn", "svn+ssh", "sftp", "nfs", "git", "git+ssh", "ws", "wss",
    "itms-services",
];
const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu", "sip", "sips", "mms",
    "sftp", "tel",
];

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SplitResult {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

impl SplitResult {
    fn hostinfo(&self) -> (String, Option<String>) {
        let hostinfo = rpartition(&self.netloc, "@").2;
        let (_, have_open_br, bracketed) = partition(hostinfo, "[");
        let (hostname, port) = if !have_open_br.is_empty() {
            let (h, _, p) = partition(bracketed, "]");
            let (_, _, p) = partition(p, ":");
            (h, p)
        } else {
            let (h, _, p) = partition(hostinfo, ":");
            (h, p)
        };
        (hostname.to_string(), if port.is_empty() { None } else { Some(port.to_string()) })
    }

    /// `.hostname`
    pub fn hostname(&self) -> Option<String> {
        let (hostname, _) = self.hostinfo();
        if hostname.is_empty() {
            return None;
        }
        let (h, percent, zone) = partition(&hostname, "%");
        Some(format!("{}{}{}", crate::pystr::lower(h), percent, zone))
    }

    /// `.port` (Err(ValueError) if not a valid port)
    pub fn port(&self) -> Result<Option<u32>> {
        let (_, port) = self.hostinfo();
        match port {
            None => Ok(None),
            Some(p) => {
                if crate::pystr::isdigit(&p) && p.is_ascii() {
                    let v: u64 = p.parse().map_err(|_| Error::value("Port out of range 0-65535"))?;
                    if v > 65535 {
                        return Err(Error::value("Port out of range 0-65535"));
                    }
                    Ok(Some(v as u32))
                } else {
                    Err(Error::value(format!("Port could not be cast to integer value as {:?}", p)))
                }
            }
        }
    }

    /// `.username`
    pub fn username(&self) -> Option<String> {
        let (userinfo, have_info, _) = rpartition(&self.netloc, "@");
        if have_info.is_empty() {
            return None;
        }
        Some(partition(userinfo, ":").0.to_string())
    }

    pub fn geturl(&self) -> String {
        urlunsplit(&self.scheme, &self.netloc, &self.path, &self.query, &self.fragment)
    }
}

/// str.partition
pub fn partition<'a>(s: &'a str, sep: &str) -> (&'a str, &'a str, &'a str) {
    match s.find(sep) {
        Some(i) => (&s[..i], &s[i..i + sep.len()], &s[i + sep.len()..]),
        None => (s, "", ""),
    }
}

/// str.rpartition
pub fn rpartition<'a>(s: &'a str, sep: &str) -> (&'a str, &'a str, &'a str) {
    match s.rfind(sep) {
        Some(i) => (&s[..i], &s[i..i + sep.len()], &s[i + sep.len()..]),
        None => ("", "", s),
    }
}

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.'
}

fn splitnetloc(url: &str, start: usize) -> (&str, &str) {
    let mut delim = url.len();
    for c in ['/', '?', '#'] {
        if let Some(w) = url[start..].find(c) {
            delim = delim.min(start + w);
        }
    }
    (&url[start..delim], &url[delim..])
}

fn checknetloc(netloc: &str) -> Result<()> {
    if netloc.is_empty() || netloc.is_ascii() {
        return Ok(());
    }
    let n: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let netloc2 = crate::unicode_norm::nfkc(&n);
    if n == netloc2 {
        return Ok(());
    }
    for c in ['/', '?', '#', '@', ':'] {
        if netloc2.contains(c) {
            return Err(Error::value(format!(
                "netloc '{}' contains invalid characters under NFKC normalization",
                netloc
            )));
        }
    }
    Ok(())
}

fn check_bracketed_host(hostname: &str) -> Result<()> {
    if hostname.starts_with('v') {
        static RE: std::sync::LazyLock<crate::pyre::Regex> =
            std::sync::LazyLock::new(|| crate::pyre::Regex::new(r"\Av[a-fA-F0-9]+\..+\Z").unwrap());
        if !RE.matches_at_start(hostname) {
            return Err(Error::value("IPvFuture address is invalid"));
        }
        Ok(())
    } else {
        match crate::ipaddress::ip_address(hostname) {
            Some(crate::ipaddress::IpAddr::V4(_)) => Err(Error::value("An IPv4 address cannot be in brackets")),
            Some(_) => Ok(()),
            None => Err(Error::value(format!("'{}' does not appear to be an IPv4 or IPv6 address", hostname))),
        }
    }
}

fn check_bracketed_netloc(netloc: &str) -> Result<()> {
    let hostname_and_port = rpartition(netloc, "@").2;
    let (before_bracket, have_open_br, bracketed) = partition(hostname_and_port, "[");
    let hostname = if !have_open_br.is_empty() {
        if !before_bracket.is_empty() {
            return Err(Error::value("Invalid IPv6 URL"));
        }
        let (hostname, _, port) = partition(bracketed, "]");
        if !port.is_empty() && !port.starts_with(':') {
            return Err(Error::value("Invalid IPv6 URL"));
        }
        hostname
    } else {
        partition(hostname_and_port, ":").0
    };
    check_bracketed_host(hostname)
}

/// urllib.parse.urlsplit
pub fn urlsplit(url: &str) -> Result<SplitResult> {
    urlsplit_scheme(url, "", true)
}

pub fn urlsplit_scheme(url: &str, scheme: &str, allow_fragments: bool) -> Result<SplitResult> {
    let url = url.trim_start_matches(|c: char| (c as u32) <= 0x20);
    let scheme = scheme.trim_matches(|c: char| (c as u32) <= 0x20);
    let mut url: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut scheme: String = scheme.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut netloc = String::new();
    let mut query = String::new();
    let mut fragment = String::new();
    if let Some(i) = url.find(':') {
        let first = url.chars().next().unwrap();
        if i > 0 && first.is_ascii() && first.is_ascii_alphabetic() && url[..i].chars().all(is_scheme_char) {
            scheme = url[..i].to_ascii_lowercase();
            url = url[i + 1..].to_string();
        }
    }
    if url.starts_with("//") {
        let (n, rest) = splitnetloc(&url, 2);
        netloc = n.to_string();
        url = rest.to_string();
        let has_open = netloc.contains('[');
        let has_close = netloc.contains(']');
        if (has_open && !has_close) || (has_close && !has_open) {
            return Err(Error::value("Invalid IPv6 URL"));
        }
        if has_open && has_close {
            check_bracketed_netloc(&netloc)?;
        }
    }
    if allow_fragments {
        if let Some(i) = url.find('#') {
            fragment = url[i + 1..].to_string();
            url.truncate(i);
        }
    }
    if let Some(i) = url.find('?') {
        query = url[i + 1..].to_string();
        url.truncate(i);
    }
    checknetloc(&netloc)?;
    Ok(SplitResult { scheme, netloc, path: url, query, fragment })
}

/// urllib.parse.urlunsplit
pub fn urlunsplit(scheme: &str, netloc: &str, url: &str, query: &str, fragment: &str) -> String {
    let mut url = url.to_string();
    if !netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{}", url);
        }
        url = format!("//{}{}", netloc, url);
    } else if url.starts_with("//") {
        url = format!("//{}", url);
    } else if !scheme.is_empty() && USES_NETLOC.contains(&scheme) && (url.is_empty() || url.starts_with('/')) {
        url = format!("//{}", url);
    }
    if !scheme.is_empty() {
        url = format!("{}:{}", scheme, url);
    }
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    if !fragment.is_empty() {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

#[derive(Clone, Debug, Default)]
pub struct ParseResult {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub params: String,
    pub query: String,
    pub fragment: String,
}

fn splitparams(url: &str) -> (String, String) {
    let i = if url.contains('/') {
        let start = url.rfind('/').unwrap();
        match url[start..].find(';') {
            Some(j) => start + j,
            None => return (url.to_string(), String::new()),
        }
    } else {
        match url.find(';') {
            Some(i) => i,
            None => {
                // Python: i = -1 -> url[:-1], url[0:]
                let n = url.chars().count();
                let head: String = url.chars().take(n.saturating_sub(1)).collect();
                return (head, url.to_string());
            }
        }
    };
    (url[..i].to_string(), url[i + 1..].to_string())
}

/// urllib.parse.urlparse
pub fn urlparse_scheme(url: &str, scheme: &str, allow_fragments: bool) -> Result<ParseResult> {
    let s = urlsplit_scheme(url, scheme, allow_fragments)?;
    let (path, params) = if USES_PARAMS.contains(&s.scheme.as_str()) && s.path.contains(';') {
        splitparams(&s.path)
    } else {
        (s.path.clone(), String::new())
    };
    Ok(ParseResult { scheme: s.scheme, netloc: s.netloc, path, params, query: s.query, fragment: s.fragment })
}

pub fn urlparse(url: &str) -> Result<ParseResult> {
    urlparse_scheme(url, "", true)
}

pub fn urlunparse(p: &ParseResult) -> String {
    let url = if !p.params.is_empty() { format!("{};{}", p.path, p.params) } else { p.path.clone() };
    urlunsplit(&p.scheme, &p.netloc, &url, &p.query, &p.fragment)
}

/// urllib.parse.urljoin
pub fn urljoin(base: &str, url: &str) -> Result<String> {
    if base.is_empty() {
        return Ok(url.to_string());
    }
    if url.is_empty() {
        return Ok(base.to_string());
    }
    let b = urlparse_scheme(base, "", true)?;
    let u = urlparse_scheme(url, &b.scheme, true)?;
    let (scheme, mut netloc, path, mut params, mut query, fragment) =
        (u.scheme, u.netloc, u.path, u.params, u.query, u.fragment);
    if scheme != b.scheme || !USES_RELATIVE.contains(&scheme.as_str()) {
        return Ok(url.to_string());
    }
    if USES_NETLOC.contains(&scheme.as_str()) {
        if !netloc.is_empty() {
            return Ok(urlunparse(&ParseResult { scheme, netloc, path, params, query, fragment }));
        }
        netloc = b.netloc.clone();
    }
    if path.is_empty() && params.is_empty() {
        let path = b.path.clone();
        params = b.params.clone();
        if query.is_empty() {
            query = b.query.clone();
        }
        return Ok(urlunparse(&ParseResult { scheme, netloc, path, params, query, fragment }));
    }
    let mut base_parts: Vec<&str> = b.path.split('/').collect();
    if base_parts.last() != Some(&"") {
        base_parts.pop();
    }
    let segments: Vec<String> = if path.starts_with('/') {
        path.split('/').map(|s| s.to_string()).collect()
    } else {
        let mut segs: Vec<String> = base_parts.iter().map(|s| s.to_string()).collect();
        segs.extend(path.split('/').map(|s| s.to_string()));
        // segments[1:-1] = filter(None, segments[1:-1])
        if segs.len() > 2 {
            let last = segs.pop().unwrap();
            let first = segs.remove(0);
            let mid: Vec<String> = segs.into_iter().filter(|s| !s.is_empty()).collect();
            let mut v = vec![first];
            v.extend(mid);
            v.push(last);
            v
        } else {
            segs
        }
    };
    let mut resolved: Vec<&str> = Vec::new();
    for seg in segments.iter() {
        if seg == ".." {
            resolved.pop();
        } else if seg == "." {
            continue;
        } else {
            resolved.push(seg);
        }
    }
    if let Some(last) = segments.last() {
        if last == "." || last == ".." {
            resolved.push("");
        }
    }
    let joined = resolved.join("/");
    let path = if joined.is_empty() { "/".to_string() } else { joined };
    Ok(urlunparse(&ParseResult { scheme, netloc, path, params, query, fragment }))
}

const ALWAYS_SAFE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.-~";

/// urllib.parse.quote_from_bytes
pub fn quote_from_bytes(bs: &[u8], safe: &str) -> String {
    let safe_bytes: Vec<u8> = safe.chars().filter(|c| c.is_ascii()).map(|c| c as u8).collect();
    let mut out = String::with_capacity(bs.len());
    for &b in bs {
        if b < 128 && (ALWAYS_SAFE.contains(&b) || safe_bytes.contains(&b)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// urllib.parse.quote (utf-8, strict)
pub fn quote(s: &str, safe: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    quote_from_bytes(&crate::surrogates::encode_surrogateescape(s), safe)
}

/// urllib.parse.quote_plus
pub fn quote_plus(s: &str, safe: &str) -> String {
    if !s.contains(' ') {
        return quote(s, safe);
    }
    let safe2 = format!("{} ", safe);
    quote(s, &safe2).replace(' ', "+")
}

fn hexval(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// urllib.parse.unquote_to_bytes on an ASCII-safe chunk
pub fn unquote_to_bytes(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' && i + 2 < s.len() + 0 && i + 2 <= s.len() - 1 {
            if let (Some(a), Some(b)) = (hexval(s[i + 1]), hexval(s[i + 2])) {
                out.push(a * 16 + b);
                i += 3;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// urllib.parse.unquote(string, errors="replace")
pub fn unquote(s: &str) -> String {
    unquote_errors(s, false)
}

/// unquote with errors="surrogateescape" when `surrogateescape` is set
pub fn unquote_errors(s: &str, surrogateescape: bool) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    // _generate_unquoted_parts: only ASCII runs are unquoted, then decoded
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] < 0x80 {
            let start = i;
            while i < bytes.len() && bytes[i] < 0x80 {
                i += 1;
            }
            let raw = unquote_to_bytes(&bytes[start..i]);
            if surrogateescape {
                out.push_str(&crate::surrogates::decode_surrogateescape(&raw));
            } else {
                out.push_str(&crate::surrogates::decode_utf8_replace(&raw));
            }
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] >= 0x80 {
                i += 1;
            }
            out.push_str(&s[start..i]);
        }
    }
    out
}

pub fn unquote_plus(s: &str) -> String {
    unquote(&s.replace('+', " "))
}

/// urllib.parse.parse_qsl(qs, keep_blank_values, errors=...)
pub fn parse_qsl(qs: &str, keep_blank_values: bool, surrogateescape: bool) -> Vec<(String, String)> {
    let mut r = Vec::new();
    if qs.is_empty() {
        return r;
    }
    for name_value in qs.split('&') {
        if name_value.is_empty() {
            continue;
        }
        let (name, _, value) = partition(name_value, "=");
        if !value.is_empty() || keep_blank_values {
            let n = unquote_errors(&name.replace('+', " "), surrogateescape);
            let v = unquote_errors(&value.replace('+', " "), surrogateescape);
            r.push((n, v));
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn join() {
        assert_eq!(urljoin("http://a/b/c/d;p?q", "../g").unwrap(), "http://a/b/g");
        assert_eq!(urljoin("http://a/b/c/d;p?q", "g?y").unwrap(), "http://a/b/c/g?y");
        assert_eq!(urljoin("https://example.org/a/", "//cdn.org/x.png").unwrap(), "https://cdn.org/x.png");
        assert_eq!(urljoin("http://a/b", "").unwrap(), "http://a/b");
        assert_eq!(quote("a b/ü", "/"), "a%20b/%C3%BC");
        assert_eq!(unquote("a%20b%C3%BC%zz"), "a bü%zz");
    }
}
