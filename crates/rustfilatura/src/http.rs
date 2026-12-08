//! HTTP client reproducing the urllib3 2.8 behaviour used by trafilatura and courlan:
//! `parse_url` normalization, `Retry` accounting (total/connect/read/redirect/status/other,
//! status_forcelist, Retry-After, backoff), PoolManager redirect handling (303 -> GET,
//! header stripping on cross-host redirects), content decoding (gzip/x-gzip/deflate,
//! multi-member gzip), and trafilatura's SSRF protection. Transport: a std::net HTTP/1.1 client + rustls.

use crate::pyre::Regex;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Mutex;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

// --- urllib3.util.url.parse_url -----------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Url3 {
    pub scheme: Option<String>,
    pub auth: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Url3 {
    pub fn request_uri(&self) -> String {
        let mut uri = self.path.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "/".into());
        if let Some(q) = &self.query {
            uri.push('?');
            uri.push_str(q);
        }
        uri
    }

    pub fn url(&self) -> String {
        let mut url = String::new();
        if let Some(s) = &self.scheme {
            url.push_str(s);
            url.push_str("://");
        }
        if let Some(a) = &self.auth {
            url.push_str(a);
            url.push('@');
        }
        if let Some(h) = &self.host {
            url.push_str(h);
        }
        if let Some(p) = self.port {
            url.push(':');
            url.push_str(&p.to_string());
        }
        if let Some(p) = &self.path {
            url.push_str(p);
        }
        if let Some(q) = &self.query {
            url.push('?');
            url.push_str(q);
        }
        if let Some(f) = &self.fragment {
            url.push('#');
            url.push_str(f);
        }
        url
    }
}

const UNRESERVED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-~";
const SUB_DELIMS: &str = "!$&'()*+,;=";

fn userinfo_chars(c: char) -> bool {
    UNRESERVED.contains(c) || SUB_DELIMS.contains(c) || c == ':'
}
fn path_chars(c: char) -> bool {
    userinfo_chars(c) || c == '@' || c == '/'
}
fn query_chars(c: char) -> bool {
    path_chars(c) || c == '?'
}

static PERCENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%[a-fA-F0-9]{2}").unwrap());
static HOST_PERCENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%[a-fA-F0-9]{2}|%").unwrap());
static SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[a-zA-Z][a-zA-Z0-9+-]*:|/)").unwrap());
static HOST_INVALID_CHAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\\x00-\\x20\\x7f]").unwrap());
static URI_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::with_flags(r"^(?:([a-zA-Z][a-zA-Z0-9+.-]*):)?(?://([^\\/?#]*))?([^?#]*)(?:\?([^#]*))?(?:#(.*))?$", crate::pyre::S).unwrap()
});
const IPV4_PAT: &str = r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}";
fn ipv6_pat() -> String {
    let hex = "[0-9A-Fa-f]{1,4}";
    let ls32 = format!("(?:{hex}:{hex}|{ipv4})", hex = hex, ipv4 = IPV4_PAT);
    let v = [
        format!("(?:{h}:){{6}}{l}", h = hex, l = ls32),
        format!("::(?:{h}:){{5}}{l}", h = hex, l = ls32),
        format!("(?:{h})?::(?:{h}:){{4}}{l}", h = hex, l = ls32),
        format!("(?:(?:{h}:)?{h})?::(?:{h}:){{3}}{l}", h = hex, l = ls32),
        format!("(?:(?:{h}:){{0,2}}{h})?::(?:{h}:){{2}}{l}", h = hex, l = ls32),
        format!("(?:(?:{h}:){{0,3}}{h})?::{h}:{l}", h = hex, l = ls32),
        format!("(?:(?:{h}:){{0,4}}{h})?::{l}", h = hex, l = ls32),
        format!("(?:(?:{h}:){{0,5}}{h})?::{h}", h = hex),
        format!("(?:(?:{h}:){{0,6}}{h})?::", h = hex),
    ];
    format!("(?:{})", v.join("|"))
}
fn zone_id_pat() -> String {
    format!(r"(?:%25|%)(?:[{}]|%[a-fA-F0-9]{{2}})+", r"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._\-~")
}
fn ipv6_addrz_pat() -> String {
    format!(r"\[{}(?:{})?\]", ipv6_pat(), zone_id_pat())
}
static TARGET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(/[^?#]*)(?:\?([^#]*))?(?:#.*)?$").unwrap());
static IPV4_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:0[xX][0-9a-fA-F]+|[0-9]+)(?:\.(?:0[xX][0-9a-fA-F]+|[0-9]+)){0,3}$").unwrap());
static IPV6_ADDRZ_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{}$", ipv6_addrz_pat())).unwrap());
static ZONE_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"({})\]$", zone_id_pat())).unwrap());
static HOST_PORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    let reg_name = r"(?:[^\[\]%:/?#]|%[a-fA-F0-9]{2})*";
    Regex::with_flags(&format!(r"^({}|{}|{})(?::0*?(|0|[1-9][0-9]{{0,4}}))?$", reg_name, IPV4_PAT, ipv6_addrz_pat()), crate::pyre::S).unwrap()
});

/// LocationParseError
#[derive(Clone, Debug)]
pub struct LocationParseError(pub String);

fn encode_invalid_chars(component: &str, allowed: fn(char) -> bool) -> String {
    if !component.contains('%') && component.is_ascii() && component.chars().all(allowed) {
        return component.to_string();
    }
    let mut n_pct = 0usize;
    let component = PERCENT_RE.sub_fn(component, 0, |m| {
        n_pct += 1;
        m.as_str().to_uppercase()
    });
    let bytes = crate::surrogates::encode_surrogateescape(&component);
    let is_percent_encoded = n_pct == bytes.iter().filter(|b| **b == b'%').count();
    let mut out = String::new();
    for &b in &bytes {
        if (is_percent_encoded && b == 0x25) || (b < 128 && allowed(b as char)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn remove_path_dot_segments(path: &str) -> String {
    let mut output: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment == "." {
            continue;
        }
        if segment != ".." {
            output.push(segment);
        } else if !output.is_empty() {
            output.pop();
        }
    }
    let mut out: Vec<&str> = output;
    if path.starts_with('/') && (out.is_empty() || !out[0].is_empty()) {
        out.insert(0, "");
    }
    if path.ends_with("/.") || path.ends_with("/..") {
        out.push("");
    }
    out.join("/")
}

fn idna_encode(name: &str) -> std::result::Result<String, LocationParseError> {
    if !name.is_ascii() {
        // the `idna` package is not installed in the reference environment
        return Err(LocationParseError("Unable to parse URL without the 'idna' module".into()));
    }
    Ok(PERCENT_RE.sub_fn(&name.to_lowercase(), 0, |m| m.as_str().to_uppercase()))
}

fn normalize_host(host: Option<String>, scheme: Option<&str>) -> std::result::Result<Option<String>, LocationParseError> {
    let host = match host {
        Some(h) if !h.is_empty() => h,
        other => return Ok(other),
    };
    if let Some(m) = HOST_INVALID_CHAR_RE.search(&host) {
        return Err(LocationParseError(format!("Host {:?} contains invalid character {:?}", host, m.as_str())));
    }
    if matches!(scheme, None | Some("http") | Some("https")) {
        if IPV6_ADDRZ_RE.matches_at_start(&host) {
            if let Some(m) = ZONE_ID_RE.search(&host) {
                let (start, end) = m.span(1).unwrap();
                let mut zone_id = &host[start..end];
                if zone_id.starts_with("%25") && zone_id != "%25" {
                    zone_id = &zone_id[3..];
                } else {
                    zone_id = &zone_id[1..];
                }
                let z = PERCENT_RE.sub_fn(zone_id, 0, |mm| mm.as_str().to_uppercase());
                let z = encode_invalid_chars(&z, |c| UNRESERVED.contains(c));
                return Ok(Some(format!("{}%{}{}", host[..start].to_lowercase(), z, &host[end..])));
            }
            return Ok(Some(host.to_lowercase()));
        } else if !IPV4_RE.matches_at_start(&host) {
            let mut h = host.clone();
            if h.contains('%') {
                let mut err = None;
                h = HOST_PERCENT_RE.sub_fn(&h, 0, |m| {
                    if m.as_str() == "%" {
                        err = Some(LocationParseError(format!("{:?} is not a valid host", host)));
                        return String::new();
                    }
                    let v = u8::from_str_radix(&m.as_str()[1..], 16).unwrap();
                    if v < 0x20 || v == 0x7f {
                        err = Some(LocationParseError(format!("Host {:?} contains invalid percent-encoded control character", host)));
                        return String::new();
                    }
                    let c = char::from_u32(v as u32).unwrap();
                    if UNRESERVED.contains(c) {
                        c.to_string()
                    } else {
                        m.as_str().to_uppercase()
                    }
                });
                if let Some(e) = err {
                    return Err(e);
                }
            }
            let labels: std::result::Result<Vec<String>, _> = h.split('.').map(idna_encode).collect();
            return Ok(Some(labels?.join(".")));
        }
    }
    Ok(Some(host))
}

/// urllib3.util.url.parse_url
pub fn parse_url(url: &str) -> std::result::Result<Url3, LocationParseError> {
    if url.is_empty() {
        return Ok(Url3::default());
    }
    let source_url = if !SCHEME_RE.is_search_match(url) { format!("//{}", url) } else { url.to_string() };
    let m = URI_RE.match_(&source_url).ok_or_else(|| LocationParseError(url.to_string()))?;
    let mut scheme = m.group(1).map(|s| s.to_string());
    let authority = m.group(2).map(|s| s.to_string());
    let mut path = m.group(3).map(|s| s.to_string());
    let mut query = m.group(4).map(|s| s.to_string());
    let mut fragment = m.group(5).map(|s| s.to_string());
    let normalize_uri = scheme.as_deref().map_or(true, |s| matches!(s.to_lowercase().as_str(), "http" | "https"));
    if let Some(s) = &scheme {
        if !s.is_empty() {
            scheme = Some(s.to_lowercase());
        }
    }
    let (mut auth, host, port): (Option<String>, Option<String>, Option<String>);
    match authority.as_deref() {
        Some(a) if !a.is_empty() => {
            let (au, _, host_port) = crate::urlparse::rpartition(a, "@");
            auth = if au.is_empty() { None } else { Some(au.to_string()) };
            let hp = HOST_PORT_RE.fullmatch(host_port).ok_or_else(|| {
                if let Some(c) = HOST_INVALID_CHAR_RE.search(host_port) {
                    LocationParseError(format!("Host {:?} contains invalid character {:?}", host_port, c.as_str()))
                } else {
                    LocationParseError(format!("{:?} is not a valid host or port", host_port))
                }
            })?;
            host = hp.group(1).map(|s| s.to_string());
            let p = hp.group(2).map(|s| s.to_string());
            if auth.is_some() && normalize_uri {
                auth = auth.map(|a| encode_invalid_chars(&a, userinfo_chars));
            }
            port = p.filter(|p| !p.is_empty());
        }
        _ => {
            auth = None;
            host = None;
            port = None;
        }
    }
    let port_int = match port {
        Some(p) => {
            let v: u32 = p.parse().map_err(|_| LocationParseError(url.to_string()))?;
            if v > 65535 {
                return Err(LocationParseError(url.to_string()));
            }
            Some(v as u16)
        }
        None => None,
    };
    let host = normalize_host(host, scheme.as_deref())?;
    if normalize_uri {
        if let Some(p) = path.as_ref().filter(|p| !p.is_empty()) {
            path = Some(encode_invalid_chars(&remove_path_dot_segments(p), path_chars));
        }
        if let Some(q) = query.as_ref().filter(|q| !q.is_empty()) {
            query = Some(encode_invalid_chars(q, query_chars));
        }
        if let Some(f) = fragment.as_ref().filter(|f| !f.is_empty()) {
            fragment = Some(encode_invalid_chars(f, query_chars));
        }
    }
    if path.as_deref().map_or(true, |p| p.is_empty()) {
        path = if query.is_some() || fragment.is_some() { Some(String::new()) } else { None };
    }
    let mut out = Url3 { scheme, auth, host, port: port_int, path, query, fragment };
    if let Some(p) = &out.path {
        if !p.is_empty() && !p.starts_with('/') {
            out.path = Some(format!("/{}", p));
        }
    }
    Ok(out)
}

/// _encode_target for request targets
pub fn encode_target(target: &str) -> String {
    match TARGET_RE.match_(target) {
        None => target.to_string(),
        Some(m) => {
            let mut t = encode_invalid_chars(m.group(1).unwrap_or(""), path_chars);
            if let Some(q) = m.group(2) {
                t.push('?');
                t.push_str(&encode_invalid_chars(q, query_chars));
            }
            t
        }
    }
}

// --- Retry ----------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Hop {
    pub method: String,
    pub url: String,
    pub error: bool,
    pub status: Option<u16>,
    pub redirect_location: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Retry {
    pub total: Option<i64>,
    pub connect: Option<i64>,
    pub read: Option<i64>,
    pub redirect: Option<i64>,
    pub status: Option<i64>,
    pub other: Option<i64>,
    pub raise_on_redirect: bool,
    pub raise_on_status: bool,
    pub status_forcelist: Vec<u16>,
    pub backoff_factor: f64,
    pub backoff_max: f64,
    pub retry_after_max: f64,
    pub history: Vec<Hop>,
}

impl Default for Retry {
    fn default() -> Self {
        // urllib3 Retry() defaults
        Retry {
            total: Some(10),
            connect: None,
            read: None,
            redirect: None,
            status: None,
            other: None,
            raise_on_redirect: true,
            raise_on_status: true,
            status_forcelist: Vec::new(),
            backoff_factor: 0.0,
            backoff_max: 120.0,
            retry_after_max: 21600.0,
            history: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrKind {
    Connection,
    Read,
    Ssl,
    Other,
}

#[derive(Clone, Debug)]
pub enum HttpError {
    /// MaxRetryError(reason)
    MaxRetry { reason: String, ssl: bool },
    LocationParse(String),
    Other(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::MaxRetry { reason, .. } => write!(f, "Max retries exceeded ({})", reason),
            HttpError::LocationParse(s) => write!(f, "Failed to parse: {}", s),
            HttpError::Other(s) => write!(f, "{}", s),
        }
    }
}

const RETRY_AFTER_STATUS_CODES: [u16; 3] = [413, 429, 503];

impl Retry {
    fn is_exhausted(&self) -> bool {
        let counts: Vec<i64> = [self.total, self.connect, self.read, self.redirect, self.status, self.other].into_iter().flatten().filter(|x| *x != 0).collect();
        if counts.is_empty() {
            return false;
        }
        counts.into_iter().min().unwrap() < 0
    }

    fn is_retry(&self, method: &str, status: u16, has_retry_after: bool) -> bool {
        // default allowed methods include GET and HEAD
        if !matches!(method, "GET" | "HEAD" | "PUT" | "DELETE" | "OPTIONS" | "TRACE") {
            return false;
        }
        if self.status_forcelist.contains(&status) {
            return true;
        }
        self.total.map_or(false, |t| t != 0) && has_retry_after && RETRY_AFTER_STATUS_CODES.contains(&status)
    }

    /// Retry.increment: Err(reason) when exhausted
    fn increment(&self, method: &str, url: &str, error: Option<(ErrKind, &str)>, response: Option<(u16, Option<&str>)>) -> std::result::Result<Retry, (String, bool)> {
        let mut new = self.clone();
        if let Some(t) = new.total.as_mut() {
            *t -= 1;
        }
        let mut cause = "unknown".to_string();
        let mut status = None;
        let mut redirect_location = None;
        let mut ssl = false;
        match (error, response) {
            (Some((ErrKind::Connection, msg)), _) => {
                if let Some(c) = new.connect.as_mut() {
                    *c -= 1;
                }
                cause = msg.to_string();
            }
            (Some((ErrKind::Read, msg)), _) => {
                if let Some(r) = new.read.as_mut() {
                    *r -= 1;
                }
                cause = msg.to_string();
            }
            (Some((kind, msg)), _) => {
                if let Some(o) = new.other.as_mut() {
                    *o -= 1;
                }
                ssl = kind == ErrKind::Ssl;
                cause = msg.to_string();
            }
            (None, Some((st, Some(loc)))) if !loc.is_empty() => {
                if let Some(r) = new.redirect.as_mut() {
                    *r -= 1;
                }
                cause = "too many redirects".into();
                redirect_location = Some(loc.to_string());
                status = Some(st);
            }
            (None, Some((st, _))) => {
                cause = "too many error responses".into();
                if st != 0 {
                    if let Some(s) = new.status.as_mut() {
                        *s -= 1;
                    }
                    cause = format!("too many {} error responses", st);
                    status = Some(st);
                }
            }
            (None, None) => {}
        }
        new.history.push(Hop { method: method.into(), url: url.into(), error: error.is_some(), status, redirect_location });
        if new.is_exhausted() {
            return Err((cause, ssl));
        }
        Ok(new)
    }

    fn backoff_time(&self) -> f64 {
        let consecutive = self.history.iter().rev().take_while(|h| h.redirect_location.is_none()).count();
        if consecutive <= 1 {
            return 0.0;
        }
        let v = self.backoff_factor * 2f64.powi(consecutive as i32 - 1);
        v.min(self.backoff_max).max(0.0)
    }

    /// Retry.sleep(response): Retry-After (when non-zero) wins over backoff; an invalid
    /// header raises InvalidHeader
    fn sleep(&self, retry_after: Option<&str>) -> std::result::Result<(), HttpError> {
        if let Some(ra) = retry_after {
            let secs = parse_retry_after(ra).ok_or_else(|| HttpError::Other(format!("Invalid Retry-After header: {}", ra)))?;
            let secs = secs.max(0.0).min(self.retry_after_max);
            if secs > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(secs));
                return Ok(());
            }
        }
        let b = self.backoff_time();
        if b > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(b));
        }
        Ok(())
    }
}

/// Retry.parse_retry_after (seconds or HTTP date)
fn parse_retry_after(v: &str) -> Option<f64> {
    let t = v.trim();
    if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
        return t.parse::<f64>().ok();
    }
    let dt = chrono::DateTime::parse_from_rfc2822(t).ok()?;
    let secs = (dt.timestamp() - chrono::Utc::now().timestamp()) as f64;
    Some(secs.max(0.0))
}

// --- transport --------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PoolCfg {
    pub verify: bool,
    pub ssrf: bool,
    pub timeout: Duration,
}

/// HTTPHeaderDict: one entry per received value; get() joins duplicates with ", "
#[derive(Clone, Debug, Default)]
pub struct Headers(pub Vec<(String, String)>);

impl Headers {
    pub fn get(&self, name: &str) -> Option<String> {
        let vals: Vec<&str> = self.0.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.join(", "))
        }
    }
}

pub struct RawResponse {
    pub status: u16,
    pub headers: Headers,
    reader: Option<Box<dyn Read + Send>>,
    pub retries: Retry,
    /// request URI of the last request (HTTPResponse.geturl())
    pub request_uri: String,
}

impl RawResponse {
    fn redirect_location(&self) -> Option<String> {
        if [301, 302, 303, 307, 308].contains(&self.status) {
            self.headers.get("location")
        } else {
            None
        }
    }

    /// response.stream(decode_content=True) collected with a cap on decoded bytes
    pub fn read_decoded(&mut self, max_size: usize) -> std::result::Result<Vec<u8>, String> {
        let mut raw = Vec::new();
        if let Some(r) = self.reader.as_mut() {
            // compressed data can only expand: stop reading raw bytes well past the cap
            let limit = (max_size as u64).saturating_mul(2).saturating_add(1 << 20);
            r.take(limit).read_to_end(&mut raw).map_err(|e| e.to_string())?;
        }
        let enc = self.headers.get("content-encoding").unwrap_or_default().to_lowercase();
        let decoders = ["gzip", "x-gzip", "deflate"];
        let decoded = if decoders.contains(&enc.as_str()) {
            decode_body(&raw, &enc)?
        } else if enc.contains(',') && enc.split(',').any(|e| decoders.contains(&e.trim())) {
            let modes: Vec<&str> = enc.split(',').map(|m| m.trim()).collect();
            let mut data = raw;
            for m in modes.iter().rev() {
                data = decode_body(&data, m)?;
            }
            data
        } else {
            raw
        };
        if decoded.len() > max_size {
            return Err("decompressed content exceeds MAX_FILE_SIZE".into());
        }
        Ok(decoded)
    }
}

fn decode_body(data: &[u8], mode: &str) -> std::result::Result<Vec<u8>, String> {
    use flate2::bufread::{DeflateDecoder, GzDecoder, ZlibDecoder};
    if mode == "gzip" || mode == "x-gzip" {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut first = true;
        while pos < data.len() {
            let mut cursor = std::io::Cursor::new(&data[pos..]);
            let mut dec = GzDecoder::new(&mut cursor);
            let mut buf = Vec::new();
            match dec.read_to_end(&mut buf) {
                Ok(_) => {
                    out.extend_from_slice(&buf);
                    drop(dec);
                    let consumed = cursor.position() as usize;
                    if consumed == 0 {
                        break;
                    }
                    pos += consumed;
                    first = false;
                }
                Err(e) => {
                    if first {
                        return Err(format!("Received response with content-encoding: gzip, but failed to decode it: {}", e));
                    }
                    break;
                }
            }
        }
        return Ok(out);
    }
    // deflate: zlib first, raw deflate if the first attempt fails immediately
    let mut out = Vec::new();
    match ZlibDecoder::new(data).read_to_end(&mut out) {
        Ok(_) => Ok(out),
        Err(_) if out.is_empty() => {
            let mut out2 = Vec::new();
            DeflateDecoder::new(data).read_to_end(&mut out2).map_err(|e| e.to_string())?;
            Ok(out2)
        }
        Err(e) => Err(e.to_string()),
    }
}

/// ipaddress is_global (CPython 3.12) after mapping IPv4-mapped IPv6 to IPv4
pub fn is_global(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    let in4 = |a: u32, net: [u8; 4], prefix: u32| -> bool {
        let n = u32::from_be_bytes(net);
        let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
        a & mask == n & mask
    };
    let v4 = |a: std::net::Ipv4Addr| -> bool {
        let x = u32::from(a);
        if in4(x, [100, 64, 0, 0], 10) {
            return false;
        }
        let private = [
            ([0, 0, 0, 0], 8),
            ([10, 0, 0, 0], 8),
            ([127, 0, 0, 0], 8),
            ([169, 254, 0, 0], 16),
            ([172, 16, 0, 0], 12),
            ([192, 0, 0, 0], 24),
            ([192, 0, 0, 170], 31),
            ([192, 0, 2, 0], 24),
            ([192, 168, 0, 0], 16),
            ([198, 18, 0, 0], 15),
            ([198, 51, 100, 0], 24),
            ([203, 0, 113, 0], 24),
            ([240, 0, 0, 0], 4),
            ([255, 255, 255, 255], 32),
        ];
        let exceptions = [([192, 0, 0, 9], 32), ([192, 0, 0, 10], 32)];
        let is_private = private.iter().any(|(n, p)| in4(x, *n, *p)) && !exceptions.iter().any(|(n, p)| in4(x, *n, *p));
        !is_private
    };
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return v4(m);
            }
            let x = u128::from(a);
            let in6 = |net: u128, prefix: u32| -> bool {
                let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
                x & mask == net & mask
            };
            let p = |s: &str| -> u128 { u128::from(s.parse::<std::net::Ipv6Addr>().unwrap()) };
            let private = [
                ("::1", 128), ("::", 128), ("::ffff:0:0", 96), ("64:ff9b:1::", 48), ("100::", 64), ("2001::", 23),
                ("2001:db8::", 32), ("2002::", 16), ("3fff::", 20), ("fc00::", 7), ("fe80::", 10),
            ];
            let exceptions = [("2001:1::1", 128), ("2001:1::2", 128), ("2001:3::", 32), ("2001:4:112::", 48), ("2001:20::", 28), ("2001:30::", 28)];
            let is_private = private.iter().any(|(n, pr)| in6(p(n), *pr)) && !exceptions.iter().any(|(n, pr)| in6(p(n), *pr));
            !is_private
        }
    }
}

#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_config(verify: bool) -> Arc<rustls::ClientConfig> {
    static VERIFIED: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    static UNVERIFIED: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let provider = Arc::new(#[allow(deprecated)] rustls::crypto::ring::default_provider());
    if verify {
        VERIFIED
            .get_or_init(|| {
                let mut roots = rustls::RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                Arc::new(
                    rustls::ClientConfig::builder_with_provider(provider)
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .with_root_certificates(roots)
                        .with_no_client_auth(),
                )
            })
            .clone()
    } else {
        UNVERIFIED
            .get_or_init(|| {
                Arc::new(
                    rustls::ClientConfig::builder_with_provider(provider.clone())
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
                        .with_no_client_auth(),
                )
            })
            .clone()
    }
}

// --- HTTP/1.1 transport (http.client + urllib3.connection semantics) -------------------------------

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => match s.read(buf) {
                // servers closing without close_notify: treat as EOF like Python's ssl module
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

type PoolKey = (String, String, u16, bool, bool);

struct Conn {
    io: BufReader<Stream>,
    key: PoolKey,
}

static POOL: LazyLock<Mutex<HashMap<PoolKey, Vec<Conn>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const POOL_MAXSIZE: usize = 4;

impl Conn {
    /// urllib3 is_connection_dropped: readable (data or EOF) means unusable
    fn is_dropped(&self) -> bool {
        if !self.io.buffer().is_empty() {
            return true;
        }
        let tcp = self.io.get_ref().tcp();
        if tcp.set_nonblocking(true).is_err() {
            return true;
        }
        let mut b = [0u8; 1];
        let r = tcp.peek(&mut b);
        let _ = tcp.set_nonblocking(false);
        !matches!(r, Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock)
    }

    fn release(self) {
        let mut pool = POOL.lock().unwrap();
        let v = pool.entry(self.key.clone()).or_default();
        if v.len() < POOL_MAXSIZE {
            v.push(self);
        }
    }
}

fn get_conn(key: &PoolKey) -> Option<Conn> {
    let mut pool = POOL.lock().unwrap();
    let v = pool.get_mut(key)?;
    while let Some(c) = v.pop() {
        if !c.is_dropped() {
            return Some(c);
        }
    }
    None
}

/// urllib3.util.connection.create_connection + _SafeHTTPConnection vetting + TLS handshake
fn new_conn(key: &PoolKey, timeout: Duration) -> std::result::Result<Conn, (ErrKind, String)> {
    let (scheme, host, port, verify, ssrf) = key;
    if timeout.is_zero() {
        return Err((ErrKind::Connection, "Failed to establish a new connection: [Errno 35] Resource temporarily unavailable".into()));
    }
    let dns_host = host.trim_start_matches('[').trim_end_matches(']');
    let resolved_host = resolve_override(dns_host).unwrap_or_else(|| dns_host.to_string());
    let addrs: Vec<SocketAddr> = match (resolved_host.as_str(), *port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => return Err((ErrKind::Connection, format!("Failed to resolve '{}' ({})", host, e))),
    };
    if addrs.is_empty() {
        return Err((ErrKind::Connection, "getaddrinfo returns an empty list".into()));
    }
    let mut last_err = None;
    let mut sock = None;
    for a in &addrs {
        match TcpStream::connect_timeout(a, timeout) {
            Ok(s) => {
                sock = Some(s);
                break;
            }
            Err(e) => {
                let kind = if e.kind() == std::io::ErrorKind::TimedOut { "Connection timed out" } else { "Failed to establish a new connection" };
                last_err = Some(format!("{}: {}", kind, e));
            }
        }
    }
    let sock = match sock {
        Some(s) => s,
        None => return Err((ErrKind::Connection, last_err.unwrap_or_default())),
    };
    if *ssrf {
        let peer = sock.peer_addr().map(|a| a.ip());
        match peer {
            Ok(ip) if is_global(ip) => {}
            Ok(ip) => {
                return Err((ErrKind::Connection, format!("SSRF protection: connection to non-public address blocked: {}", ip)));
            }
            Err(e) => return Err((ErrKind::Connection, e.to_string())),
        }
    }
    let _ = sock.set_nodelay(true);
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));
    let stream = if scheme == "https" {
        let name = match rustls::pki_types::ServerName::try_from(dns_host.to_string()) {
            Ok(n) => n,
            Err(e) => return Err((ErrKind::Ssl, e.to_string())),
        };
        let conn = rustls::ClientConnection::new(tls_config(*verify), name).map_err(|e| (ErrKind::Ssl, e.to_string()))?;
        let mut tls = rustls::StreamOwned::new(conn, sock);
        while tls.conn.is_handshaking() {
            if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
                let kind = if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) { ErrKind::Read } else { ErrKind::Ssl };
                return Err((kind, e.to_string()));
            }
        }
        Stream::Tls(Box::new(tls))
    } else {
        Stream::Plain(sock)
    };
    Ok(Conn { io: BufReader::with_capacity(1 << 16, stream), key: key.clone() })
}

/// RUSTFILATURA_RESOLVE="host=ip,host2=ip2": static host overrides (like curl --resolve), for tests
fn resolve_override(host: &str) -> Option<String> {
    static MAP: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
        std::env::var("RUSTFILATURA_RESOLVE")
            .unwrap_or_default()
            .split(',')
            .filter_map(|e| e.split_once('=').map(|(h, ip)| (h.trim().to_lowercase(), ip.trim().to_string())))
            .collect()
    });
    MAP.iter().find(|(h, _)| h == &host.to_lowercase()).map(|(_, ip)| ip.clone())
}

const MAXLINE: usize = 65536;

fn read_line(r: &mut BufReader<Stream>, what: &str) -> std::result::Result<Vec<u8>, (ErrKind, String)> {
    let mut line = Vec::new();
    let mut limited = r.by_ref().take(MAXLINE as u64 + 1);
    limited.read_until(b'\n', &mut line).map_err(io_err)?;
    if line.len() > MAXLINE {
        return Err((ErrKind::Read, format!("got more than {} bytes when reading {}", MAXLINE, what)));
    }
    Ok(line)
}

fn io_err(e: std::io::Error) -> (ErrKind, String) {
    let msg = if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
        "Read timed out.".to_string()
    } else {
        format!("('Connection aborted.', {})", e)
    };
    (ErrKind::Read, msg)
}

/// http.client.parse_headers -> email.feedparser (compat32) -> HTTPMessage.items()
fn parse_header_block(lines: &[Vec<u8>]) -> Vec<(String, String)> {
    let hstring: String = lines.iter().flat_map(|l| l.iter().map(|&b| b as char)).collect();
    // universal newlines split keeping ends
    let mut parts: Vec<&str> = Vec::new();
    let bytes = hstring.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            let end = if i + 1 < bytes.len() && bytes[i + 1] == b'\n' { i + 2 } else { i + 1 };
            parts.push(&hstring[start..end]);
            start = end;
            i = end;
        } else if bytes[i] == b'\n' {
            parts.push(&hstring[start..i + 1]);
            start = i + 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    if start < hstring.len() {
        parts.push(&hstring[start..]);
    }
    let is_header_line = |l: &str| -> bool {
        // headerRE = ^(From |[\041-\071\073-\176]*:|[\t ])
        if l.starts_with("From ") || l.starts_with('\t') || l.starts_with(' ') {
            return true;
        }
        for c in l.chars() {
            if c == ':' {
                return true;
            }
            if !(('\x21'..='\x39').contains(&c) || ('\x3b'..='\x7e').contains(&c)) {
                return false;
            }
        }
        false
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let mut last: Option<Vec<&str>> = None;
    let flush = |last: &mut Option<Vec<&str>>, out: &mut Vec<(String, String)>| {
        if let Some(src) = last.take() {
            let (name, value) = src[0].split_once(':').unwrap();
            let mut v = value.trim_start_matches([' ', '\t']).to_string();
            for s in &src[1..] {
                v.push_str(s);
            }
            out.push((name.to_string(), v.trim_end_matches(['\r', '\n']).to_string()));
        }
    };
    for (lineno, line) in parts.iter().enumerate() {
        let bare = line.trim_end_matches(['\r', '\n']);
        if bare.is_empty() {
            break;
        }
        if !is_header_line(line) {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(l) = last.as_mut() {
                l.push(line);
            }
            continue;
        }
        if line.starts_with("From ") {
            flush(&mut last, &mut out);
            let _ = lineno;
            continue;
        }
        flush(&mut last, &mut out);
        match line.find(':') {
            Some(0) | None => continue,
            Some(_) => last = Some(vec![line]),
        }
    }
    flush(&mut last, &mut out);
    out
}

enum BodyKind {
    Length(u64),
    Chunked { left: Option<u64>, done: bool },
    UntilClose,
}

/// http.client.HTTPResponse body reader; returns the connection to the pool once complete
struct Body {
    conn: Option<Conn>,
    kind: BodyKind,
    will_close: bool,
    /// urllib3 enforce_content_length with a valid Content-Length
    enforce: bool,
}

impl Body {
    fn finish(&mut self) {
        if let Some(c) = self.conn.take() {
            if !self.will_close {
                c.release();
            }
        }
    }

    fn read_chunk_size(io: &mut BufReader<Stream>) -> std::io::Result<u64> {
        let mut line = Vec::new();
        io.by_ref().take(MAXLINE as u64 + 1).read_until(b'\n', &mut line)?;
        if line.len() > MAXLINE {
            return Err(std::io::Error::other("chunk size line too long"));
        }
        let s: String = line.iter().map(|&b| b as char).collect();
        let s = s.split(';').next().unwrap_or("");
        match py_int(s, 16) {
            Some(v) if v >= 0 && v <= u64::MAX as i128 => Ok(v as u64),
            _ if s.is_empty() => Err(std::io::Error::other("Response ended prematurely")),
            _ => Err(std::io::Error::other(format!("Invalid chunk length {:?}", s))),
        }
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let (res, fin, close) = self.read_inner(buf);
        if close {
            self.will_close = true;
        }
        if fin {
            self.finish();
        }
        res
    }
}

impl Body {
    /// (result, finished, must_close)
    fn read_inner(&mut self, buf: &mut [u8]) -> (std::io::Result<usize>, bool, bool) {
        let Some(conn) = self.conn.as_mut() else { return (Ok(0), false, false) };
        let io = &mut conn.io;
        match &mut self.kind {
            BodyKind::Length(n) => {
                if *n == 0 {
                    return (Ok(0), true, false);
                }
                let want = (*n).min(buf.len() as u64) as usize;
                let got = match io.read(&mut buf[..want]) {
                    Ok(g) => g,
                    Err(e) => return (Err(e), true, true),
                };
                if got == 0 {
                    if !self.enforce {
                        return (Ok(0), true, true);
                    }
                    return (Err(std::io::Error::other(format!("IncompleteRead({} bytes remaining)", n))), true, true);
                }
                *n -= got as u64;
                (Ok(got), *n == 0, false)
            }
            BodyKind::UntilClose => match io.read(buf) {
                Ok(0) => (Ok(0), true, true),
                Ok(g) => (Ok(g), false, false),
                Err(e) => (Err(e), true, true),
            },
            BodyKind::Chunked { left, done } => {
                if *done {
                    return (Ok(0), false, false);
                }
                if left.is_none() || *left == Some(0) {
                    if *left == Some(0) {
                        let mut crlf = [0u8; 2];
                        if io.read_exact(&mut crlf).is_err() {
                            return (Err(std::io::Error::other("IncompleteRead")), true, true);
                        }
                    }
                    let size = match Body::read_chunk_size(io) {
                        Ok(s) => s,
                        Err(e) => return (Err(e), true, true),
                    };
                    if size == 0 {
                        loop {
                            let mut line = Vec::new();
                            if io.by_ref().take(MAXLINE as u64 + 1).read_until(b'\n', &mut line).is_err() {
                                return (Ok(0), true, true);
                            }
                            if line.is_empty() || line == b"\r\n" || line == b"\n" {
                                break;
                            }
                        }
                        *done = true;
                        return (Ok(0), true, false);
                    }
                    *left = Some(size);
                }
                let n = left.unwrap();
                let want = n.min(buf.len() as u64) as usize;
                match io.read(&mut buf[..want]) {
                    Ok(0) => (Err(std::io::Error::other("IncompleteRead")), true, true),
                    Ok(got) => {
                        *left = Some(n - got as u64);
                        (Ok(got), false, false)
                    }
                    Err(e) => (Err(e), true, true),
                }
            }
        }
    }
}

static OBSOLETE_FOLD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:(?<![ \t])[ \t]+)?\r\n[ \t]+").unwrap());

/// Python int(s, base) for ASCII digit strings (whitespace, sign, single underscores, 0x prefix)
fn py_int(s: &str, base: u32) -> Option<i128> {
    let t = s.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c));
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let t = if base == 16 && (t.starts_with("0x") || t.starts_with("0X")) {
        let r = &t[2..];
        r.strip_prefix('_').unwrap_or(r)
    } else {
        t
    };
    if t.is_empty() || t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    let mut v: i128 = 0;
    for c in t.chars() {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(base)? as i128;
        v = v.checked_mul(base as i128)?.checked_add(d)?;
    }
    Some(if neg { -v } else { v })
}

const DEFAULT_UA: &str = "python-urllib3/2.8.0";

fn latin1(s: &str) -> Option<Vec<u8>> {
    s.chars().map(|c| if (c as u32) < 256 { Some(c as u32 as u8) } else { None }).collect()
}

/// HTTPConnection.request + getresponse (one attempt, no retries)
fn send_once(method: &str, u: &Url3, headers: &[(String, String)], cfg: &PoolCfg) -> std::result::Result<RawResponse, SendErr> {
    let scheme = u.scheme.clone().unwrap_or_else(|| "http".into());
    let host = u.host.clone().unwrap_or_default();
    let port = u.port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    let default_port = if scheme == "https" { 443 } else { 80 };
    let key: PoolKey = (scheme.clone(), host.clone(), port, cfg.verify, cfg.ssrf);
    // request bytes
    let target = encode_target(&u.request_uri());
    let mut req: Vec<u8> = Vec::with_capacity(256);
    req.extend_from_slice(method.as_bytes());
    req.push(b' ');
    req.extend_from_slice(target.as_bytes());
    req.extend_from_slice(b" HTTP/1.1\r\n");
    let lower: Vec<String> = headers.iter().map(|(k, _)| k.to_lowercase()).collect();
    let mut put = |k: &str, v: &str| -> std::result::Result<(), SendErr> {
        let vb = latin1(v).ok_or_else(|| SendErr::Fatal(format!("'latin-1' codec can't encode header value {:?}", v)))?;
        // _is_illegal_header_value
        for (i, &b) in vb.iter().enumerate() {
            let next = vb.get(i + 1).copied();
            if (b == b'\n' && !matches!(next, Some(b' ') | Some(b'\t'))) || (b == b'\r' && !matches!(next, Some(b' ') | Some(b'\t') | Some(b'\n'))) {
                return Err(SendErr::Fatal(format!("Invalid header value {:?}", v)));
            }
        }
        req.extend_from_slice(k.as_bytes());
        req.extend_from_slice(b": ");
        req.extend_from_slice(&vb);
        req.extend_from_slice(b"\r\n");
        Ok(())
    };
    if !lower.iter().any(|k| k == "host") {
        let h = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
        let h = if h.contains(':') { format!("[{}]", h) } else { h.to_string() };
        if port == default_port {
            put("Host", &h)?;
        } else {
            put("Host", &format!("{}:{}", h, port))?;
        }
    }
    if !lower.iter().any(|k| k == "accept-encoding") {
        put("Accept-Encoding", "identity")?;
    }
    if !lower.iter().any(|k| k == "user-agent") {
        put("User-Agent", DEFAULT_UA)?;
    }
    for (k, v) in headers {
        put(k, v)?;
    }
    req.extend_from_slice(b"\r\n");

    let mut conn = match get_conn(&key) {
        Some(c) => c,
        None => new_conn(&key, cfg.timeout).map_err(SendErr::Retryable)?,
    };
    {
        let s = conn.io.get_mut();
        if let Err(e) = s.write_all(&req).and_then(|_| s.flush()) {
            if e.kind() != std::io::ErrorKind::BrokenPipe && e.kind() != std::io::ErrorKind::ConnectionReset {
                return Err(SendErr::Retryable(io_err(e)));
            }
        }
    }
    // response
    let (status, version) = loop {
        let line = read_line(&mut conn.io, "status line").map_err(SendErr::Retryable)?;
        let line: String = line.iter().map(|&b| b as char).collect();
        if line.is_empty() {
            return Err(SendErr::Retryable((ErrKind::Read, "('Connection aborted.', RemoteDisconnected('Remote end closed connection without response'))".into())));
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let version = parts.first().copied().unwrap_or("");
        if !version.starts_with("HTTP/") || parts.len() < 2 {
            return Err(SendErr::Retryable((ErrKind::Read, format!("('Connection aborted.', BadStatusLine({:?}))", line))));
        }
        let st: i64 = match crate::pystr::strip(parts[1]).parse::<i64>() {
            Ok(v) if (100..=999).contains(&v) => v,
            _ => return Err(SendErr::Retryable((ErrKind::Read, format!("('Connection aborted.', BadStatusLine({:?}))", line)))),
        };
        if st != 100 {
            break (st as u16, version.to_string());
        }
        // skip the 100-continue headers
        loop {
            let l = read_line(&mut conn.io, "header line").map_err(SendErr::Retryable)?;
            if l.is_empty() || l == b"\r\n" || l == b"\n" {
                break;
            }
        }
    };
    let ver11 = if version == "HTTP/1.0" || version == "HTTP/0.9" {
        false
    } else if version.starts_with("HTTP/1.") {
        true
    } else {
        return Err(SendErr::Retryable((ErrKind::Read, format!("('Connection aborted.', UnknownProtocol({:?}))", version))));
    };
    let mut raw_lines = Vec::new();
    loop {
        let l = read_line(&mut conn.io, "header line").map_err(SendErr::Retryable)?;
        let end = l.is_empty() || l == b"\r\n" || l == b"\n";
        raw_lines.push(l);
        if raw_lines.len() > 100 {
            return Err(SendErr::Retryable((ErrKind::Read, "('Connection aborted.', HTTPException('got more than 100 headers'))".into())));
        }
        if end {
            break;
        }
    }
    let items = parse_header_block(&raw_lines);
    let first = |name: &str| items.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
    let joined = |name: &str| -> Option<String> {
        let v: Vec<&str> = items.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
        if v.is_empty() {
            None
        } else {
            Some(v.join(", "))
        }
    };
    let hc_chunked = first("transfer-encoding").map_or(false, |t| t.to_lowercase() == "chunked");
    let u3_chunked = joined("transfer-encoding").map_or(false, |t| t.to_lowercase().split(',').any(|e| crate::pystr::strip(e) == "chunked"));
    let mut will_close = {
        let c = first("connection");
        if ver11 {
            c.map_or(false, |c| c.to_lowercase().contains("close"))
        } else if first("keep-alive").map_or(false, |v| !v.is_empty()) || c.map_or(false, |c| c.to_lowercase().contains("keep-alive")) {
            false
        } else {
            !first("proxy-connection").map_or(false, |c| c.to_lowercase().contains("keep-alive"))
        }
    };
    let no_body = status == 204 || status == 304 || (100..200).contains(&status) || method == "HEAD";
    // http.client length (first Content-Length value)
    let mut hc_length: Option<u64> = None;
    if !hc_chunked {
        if let Some(l) = first("content-length").filter(|l| !l.is_empty()) {
            if let Some(v) = py_int(l, 10) {
                if v >= 0 {
                    hc_length = Some(v as u64);
                }
            }
        }
    }
    if no_body {
        hc_length = Some(0);
    }
    if !will_close && !hc_chunked && hc_length.is_none() {
        will_close = true;
    }
    // urllib3 HTTPResponse._init_length (InvalidHeader is not retried)
    let mut enforce = false;
    if let Some(cl) = joined("content-length") {
        if !u3_chunked {
            let vals: Option<Vec<i128>> = cl.split(',').map(|v| py_int(v, 10)).collect();
            if let Some(vals) = vals {
                if vals.iter().any(|v| *v != vals[0]) {
                    return Err(SendErr::Fatal(format!("Content-Length contained multiple unmatching values ({})", cl)));
                }
                enforce = vals[0] >= 0;
            }
        }
    }
    let kind = if no_body {
        BodyKind::Length(0)
    } else if u3_chunked {
        BodyKind::Chunked { left: None, done: false }
    } else if let Some(n) = hc_length {
        BodyKind::Length(n)
    } else {
        BodyKind::UntilClose
    };
    if u3_chunked && !hc_chunked {
        will_close = true;
    }
    let mut hdrs = Headers::default();
    for (k, v) in items.iter() {
        let v = if v.contains("\r\n") { OBSOLETE_FOLD_RE.sub(" ", v, 0) } else { v.clone() };
        hdrs.0.push((k.clone(), v));
    }
    let mut body = Body { conn: Some(conn), kind, will_close, enforce };
    if matches!(body.kind, BodyKind::Length(0)) {
        body.finish();
    }
    Ok(RawResponse { status, headers: hdrs, reader: Some(Box::new(body)), retries: Retry::default(), request_uri: u.request_uri() })
}

enum SendErr {
    Retryable((ErrKind, String)),
    Fatal(String),
}

/// HTTPConnectionPool.urlopen(redirect=False)
fn pool_urlopen(method: &str, url: &str, headers: &[(String, String)], retries: Retry, cfg: &PoolCfg) -> std::result::Result<RawResponse, HttpError> {
    let u = parse_url(url).map_err(|e| HttpError::LocationParse(e.0))?;
    let mut retries = retries;
    loop {
        match send_once(method, &u, headers, cfg) {
            Err(SendErr::Fatal(msg)) => return Err(HttpError::Other(msg)),
            Err(SendErr::Retryable((kind, msg))) => {
                retries = retries.increment(method, url, Some((kind, &msg)), None).map_err(|(reason, ssl)| HttpError::MaxRetry { reason, ssl: ssl || kind == ErrKind::Ssl })?;
                retries.sleep(None)?;
            }
            Ok(mut resp) => {
                let retry_after = resp.headers.get("retry-after");
                let has_retry_after = retry_after.as_deref().map_or(false, |s| !s.is_empty());
                if retries.is_retry(method, resp.status, has_retry_after) {
                    match retries.increment(method, url, None, Some((resp.status, None))) {
                        Err((reason, ssl)) => {
                            if retries.raise_on_status {
                                return Err(HttpError::MaxRetry { reason, ssl });
                            }
                            resp.retries = retries;
                            return Ok(resp);
                        }
                        Ok(r) => {
                            retries = r;
                            retries.sleep(retry_after.as_deref())?;
                            continue;
                        }
                    }
                }
                resp.retries = retries;
                return Ok(resp);
            }
        }
    }
}

fn host_tuple(u: &Url3) -> (String, String, u16) {
    let scheme = u.scheme.clone().unwrap_or_else(|| "http".into());
    let port = u.port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    (scheme, u.host.clone().unwrap_or_default(), port)
}

/// PoolManager.urlopen (redirect=True); `final_url` mirrors trafilatura's _final_url
pub fn urlopen(method: &str, url: &str, headers: Vec<(String, String)>, retries: Retry, cfg: &PoolCfg) -> std::result::Result<RawResponse, HttpError> {
    let mut method = method.to_string();
    let mut url = url.to_string();
    let mut headers = headers;
    let mut retries = retries;
    loop {
        // PoolManager.connection_from_url: scheme and host checks happen before any retry
        let u = parse_url(&url).map_err(|e| HttpError::LocationParse(e.0))?;
        let scheme = u.scheme.as_deref().unwrap_or("http");
        if scheme != "http" && scheme != "https" {
            return Err(HttpError::Other(format!("Not supported URL scheme {}", scheme)));
        }
        if u.host.as_deref().map_or(true, |h| h.is_empty()) {
            return Err(HttpError::Other("No host specified.".into()));
        }
        let resp = pool_urlopen(&method, &url, &headers, retries.clone(), cfg)?;
        let redirect_location = match resp.redirect_location() {
            Some(l) if !l.is_empty() => l,
            _ => return Ok(resp),
        };
        let location = crate::urlparse::urljoin(&url, &redirect_location).unwrap_or(redirect_location.clone());
        if resp.status == 303 {
            method = "GET".into();
            headers.retain(|(k, _)| {
                let k = k.to_ascii_lowercase();
                !matches!(k.as_str(), "content-encoding" | "content-language" | "content-location" | "content-type" | "content-length" | "digest" | "last-modified")
            });
        }
        // strip unsafe headers on cross-host redirects
        let same_host = if location.starts_with('/') {
            true
        } else {
            match (parse_url(&url), parse_url(&location)) {
                (Ok(a), Ok(b)) => host_tuple(&a) == host_tuple(&b),
                _ => false,
            }
        };
        if !same_host {
            headers.retain(|(k, _)| !matches!(k.to_ascii_lowercase().as_str(), "cookie" | "authorization" | "proxy-authorization"));
        }
        match retries.increment(&method, &url, None, Some((resp.status, Some(&redirect_location)))) {
            Err((reason, ssl)) => {
                if retries.raise_on_redirect {
                    return Err(HttpError::MaxRetry { reason, ssl });
                }
                return Ok(resp);
            }
            Ok(r) => retries = r,
        }
        url = location;
    }
}

/// trafilatura.downloads._final_url
pub fn final_url(resp: &RawResponse, url: &str) -> String {
    for hop in resp.retries.history.iter().rev() {
        if let Some(loc) = &hop.redirect_location {
            let base = if hop.url.is_empty() { url } else { &hop.url };
            return crate::urlparse::urljoin(base, loc).unwrap_or_else(|_| loc.clone());
        }
    }
    let geturl = if resp.request_uri.is_empty() { url.to_string() } else { resp.request_uri.clone() };
    crate::urlparse::urljoin(url, &geturl).unwrap_or(geturl)
}
