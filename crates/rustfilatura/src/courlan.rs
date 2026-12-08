//! Port of courlan 1.5.0 (hosts, urlutils, clean, filters, core, langcodes).

use crate::courlan_data as data;
use crate::errors::{Error, Result};
use crate::idna;
use crate::ipaddress::canonical_ip;
use crate::lazy_re;
use crate::pystr;
use crate::urlparse::{parse_qsl, quote, quote_plus, rpartition, urljoin, urlsplit, urlunsplit, SplitResult};
use std::collections::HashSet;
use std::sync::LazyLock;

fn set_of(items: &'static [&'static str]) -> HashSet<&'static str> {
    items.iter().copied().collect()
}

static MULTI_PART_SUFFIXES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::MULTI_PART_SUFFIXES));
static WILDCARD_BASES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::WILDCARD_BASES));
static EXCEPTIONS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::EXCEPTIONS));
pub static BLACKLIST: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::BLACKLIST));
static ALLOWED_PARAMS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::ALLOWED_PARAMS));
static ISO_LANGS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| set_of(&data::ISO_LANGS));
const LANG_PARAMS: [&str; 2] = ["lang", "language"];

fn target_langs(language: &str) -> Option<&'static [&'static str]> {
    match language {
        "de" => Some(&["de", "deutsch", "ger", "german"]),
        "en" => Some(&["en", "english", "eng"]),
        _ => None,
    }
}

// ---------------------------------------------------------------- hosts.py

/// _split_port(hostport) -> (host, sep, port)
pub fn split_port_hosts(hostport: &str) -> (String, String, String) {
    let (host, sep, port) = rpartition(hostport, ":");
    if sep.is_empty()
        || (host.contains(':') && !host.ends_with(']'))
        || (!port.is_empty() && !(port.is_ascii() && pystr::isdecimal(port)))
    {
        return (hostport.to_string(), String::new(), String::new());
    }
    (host.to_string(), sep.to_string(), port.to_string())
}

/// _ascii_label(label)
pub fn ascii_label(label: &str) -> String {
    if label.is_ascii() {
        return label.to_string();
    }
    format!("xn--{}", String::from_utf8(idna::punycode_encode(label)).unwrap())
}

/// _unicode_label(label)
pub fn unicode_label(label: &str) -> String {
    let rest = match label.strip_prefix("xn--") {
        None => return label.to_string(),
        Some(r) => r,
    };
    let decoded = match idna::punycode_decode(rest) {
        Err(_) => return label.to_string(),
        Ok(v) => v,
    };
    if decoded.iter().any(|c| (0xD800..=0xDFFF).contains(c)) {
        // lone surrogates are prohibited by nameprep
        return label.to_string();
    }
    let decoded: String = decoded.into_iter().map(|c| char::from_u32(c).unwrap()).collect();
    if idna::idna_encode(&decoded).is_err() {
        return label.to_string();
    }
    if pystr::isprintable(&decoded) && ascii_label(&pystr::lower(&decoded)) == label {
        return decoded;
    }
    label.to_string()
}

/// _unicode_host(host)
pub fn unicode_host(host: &str) -> String {
    if !host.contains("xn--") {
        return host.to_string();
    }
    host.split('.').map(unicode_label).collect::<Vec<_>>().join(".")
}

/// _compared_host(host)
pub fn compared_host(host: Option<&str>) -> Option<String> {
    match host {
        None => None,
        Some(h) if h.is_empty() => Some(String::new()),
        Some(h) => Some(unicode_host(h)),
    }
}

/// _ascii_host(host)
pub fn ascii_host(host: &str) -> String {
    if host.is_ascii() {
        return host.to_string();
    }
    pystr::lower(host).split('.').map(ascii_label).collect::<Vec<_>>().join(".")
}

lazy_re!(NUMERIC_LABEL, r"[0-9]+|0[xX][0-9a-fA-F]*");

/// get_registrable_domain(host) -> (domain_label, registrable_domain)
pub fn get_registrable_domain(host: Option<&str>) -> (Option<String>, Option<String>) {
    let host = match host {
        Some(h) if !h.is_empty() && !h.contains(':') && !h.contains("..") => h,
        _ => return (None, None),
    };
    let labels: Vec<&str> = host.trim_matches('.').split('.').collect();
    let n = labels.len();
    if n < 2 || NUMERIC_LABEL.fullmatch(labels[n - 1]).is_some() {
        return (None, None);
    }
    let lookup: Vec<String> = if host.is_ascii() && pystr::islower(host) {
        labels.iter().map(|s| s.to_string()).collect()
    } else {
        labels.iter().map(|l| ascii_label(&pystr::lower(l))).collect()
    };
    let mut psl_len = 1usize;
    for i in n.saturating_sub(data::MAX_RULE_LABELS)..n {
        let cand = lookup[i..].join(".");
        if EXCEPTIONS.contains(cand.as_str()) {
            psl_len = n - i - 1;
            break;
        }
        if MULTI_PART_SUFFIXES.contains(cand.as_str()) {
            psl_len = n - i;
            break;
        }
        if i > 0 && WILDCARD_BASES.contains(cand.as_str()) {
            psl_len = n - i + 1;
            break;
        }
    }
    if psl_len >= n {
        let domain = labels.join(".");
        return (Some(domain.clone()), Some(domain));
    }
    let start = n - (psl_len + 1);
    (Some(labels[start].to_string()), Some(labels[start..].join(".")))
}

// ---------------------------------------------------------------- urlutils.py

lazy_re!(NUMERIC_AMP, r"&#0*38;|&#x0*26;", crate::pyre::I);
lazy_re!(FEED_WHITELIST_REGEX, r"(?:feed(?:burner|proxy))", crate::pyre::I);

/// _strip_trailing_dot(host)
pub fn strip_trailing_dot(host: &str) -> String {
    if host.ends_with('.') && !host.ends_with("..") {
        return host[..host.len() - 1].to_string();
    }
    let (head, sep, tail) = rpartition(host, ":");
    if !sep.is_empty() && !host.contains('@') && head.ends_with('.') && !head.ends_with("..") {
        return format!("{}:{}", &head[..head.len() - 1], tail);
    }
    host.to_string()
}

/// _parse(url)
pub fn parse_url(url: &str) -> SplitResult {
    let cleaned = NUMERIC_AMP.sub("&", &url.replace("&amp;", "&"), 0);
    urlsplit(&cleaned).unwrap_or_default()
}

/// get_tldinfo(url) -> (domain, full_domain)
pub fn get_tldinfo(url: &str) -> (Option<String>, Option<String>) {
    if url.is_empty() {
        return (None, None);
    }
    let parsed = parse_url(url);
    let host = parsed.hostname().map(|h| strip_trailing_dot(&h));
    if let Some(h) = host.as_deref() {
        if !h.is_empty() {
            let last = h.chars().last().unwrap();
            if h.contains(':') || pystr::is_digit_c(last) {
                if let Some(ip) = canonical_ip(h) {
                    return (Some(ip.clone()), Some(ip));
                }
            }
        }
    }
    if parsed.netloc.matches(':').count() >= 2 {
        let nh = strip_trailing_dot(parsed.netloc.rsplit('@').next().unwrap());
        if nh.matches(':').count() >= 2 {
            if let Some(ip) = canonical_ip(&nh) {
                return (Some(ip.clone()), Some(ip));
            }
        }
    }
    get_registrable_domain(host.as_deref())
}

/// extract_domain(url, blacklist, fast)
pub fn extract_domain(url: &str, blacklist: Option<&HashSet<String>>) -> Option<String> {
    let (domain, full_domain) = get_tldinfo(url);
    let full = full_domain.filter(|f| !f.is_empty())?;
    if let Some(bl) = blacklist {
        if !bl.is_empty()
            && (domain.as_ref().map_or(false, |d| bl.contains(d)) || bl.contains(&full))
        {
            return None;
        }
    }
    Some(full)
}

/// get_base_url(url)
pub fn get_base_url(url: &str) -> String {
    let p = parse_url(url);
    get_base_url_parsed(&p)
}

pub fn get_base_url_parsed(p: &SplitResult) -> String {
    if !p.scheme.is_empty() {
        format!("{}://{}", p.scheme, p.netloc)
    } else {
        p.netloc.clone()
    }
}

/// get_ascii_url(url)
pub fn get_ascii_url(url: &str) -> String {
    let netloc = match urlsplit(url) {
        Ok(p) => p.netloc,
        Err(_) => return url.to_string(),
    };
    let (userinfo, sep, hostport) = rpartition(&netloc, "@");
    let (host, colon, port) = split_port_hosts(hostport);
    let new = format!("{}{}{}{}{}", userinfo, sep, ascii_host(&host), colon, port);
    url.replacen(&netloc, &new, 1)
}

/// get_host_and_path(url)
pub fn get_host_and_path(url: &str) -> Result<(String, String)> {
    let p = parse_url(url);
    let hostname = get_base_url_parsed(&p);
    if hostname.is_empty() {
        return Err(Error::value(format!("incomplete URL: {}", url)));
    }
    let path = urlunsplit("", "", &p.path, &p.query, &p.fragment);
    Ok((hostname, if path.is_empty() { "/".to_string() } else { path }))
}

/// get_hostinfo(url)
pub fn get_hostinfo(url: &str) -> (Option<String>, String) {
    (extract_domain(url, None), get_base_url(url))
}

/// fix_relative_urls(baseurl, url): Err(ValueError) on malformed URLs
pub fn fix_relative_urls(baseurl: &str, url: &str) -> Result<String> {
    if url.starts_with('{') {
        return Ok(url.to_string());
    }
    let parsed_base = urlsplit(baseurl)?;
    let split_url = urlsplit(url)?;
    if !split_url.netloc.is_empty() && split_url.netloc != parsed_base.netloc {
        if !split_url.scheme.is_empty() {
            return Ok(url.to_string());
        }
        let scheme = if parsed_base.scheme.is_empty() { "http" } else { parsed_base.scheme.as_str() };
        return Ok(urlunsplit(scheme, &split_url.netloc, &split_url.path, &split_url.query, &split_url.fragment));
    }
    urljoin(baseurl, url)
}

/// filter_urls(link_list, urlfilter)
pub fn filter_urls(link_list: &[String], urlfilter: Option<&str>) -> Vec<String> {
    let mut list: Vec<String> = link_list.to_vec();
    if let Some(f) = urlfilter {
        let filtered: Vec<String> = list.iter().filter(|l| l.contains(f)).cloned().collect();
        list = if filtered.is_empty() {
            list.into_iter().filter(|l| FEED_WHITELIST_REGEX.is_match(l)).collect()
        } else {
            filtered
        };
    }
    let mut set: Vec<String> = list.into_iter().collect::<HashSet<_>>().into_iter().collect();
    set.sort_by(|a, b| py_str_cmp(a, b));
    set
}

/// is_external(url, reference, ignore_suffix)
pub fn is_external(url: &str, reference: &str, ignore_suffix: bool) -> bool {
    let a = get_tldinfo(url);
    let b = get_tldinfo(reference);
    let (x, y) = if ignore_suffix { (a.0, b.0) } else { (a.1, b.1) };
    compared_host(x.as_deref()) != compared_host(y.as_deref())
}

fn swap_scheme(url: &str) -> String {
    if url.starts_with("https") {
        format!("http{}", pystr::suffix_from_chars(url, 5))
    } else {
        format!("https{}", pystr::suffix_from_chars(url, 4))
    }
}

fn slash_variant(url: &str) -> String {
    if url.ends_with('/') {
        url.trim_end_matches('/').to_string()
    } else {
        format!("{}/", url)
    }
}

/// is_known_link(link, known_links)
pub fn is_known_link<F: Fn(&str) -> bool>(link: &str, known: F) -> bool {
    if link.is_empty() {
        return false;
    }
    if known(link) || known(&slash_variant(link)) {
        return true;
    }
    if !link.starts_with("http") {
        return false;
    }
    let swapped = swap_scheme(link);
    known(&swapped) || known(&slash_variant(&swapped))
}

/// Python str comparison (code points; surrogate-escaped bytes order as U+DC80-U+DCFF)
pub fn py_str_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |c: char| -> u32 {
        match crate::surrogates::is_escaped(c) {
            Some(byte) => 0xDC00 + byte as u32,
            None => c as u32,
        }
    };
    a.chars().map(key).cmp(b.chars().map(key))
}

// ---------------------------------------------------------------- clean.py

lazy_re!(PROTOCOLS_RE, r"https?://");
lazy_re!(SELECTION, r#"(https?://[^">&? ]+?)(?:https?://)"#);
lazy_re!(MIDDLE_URL, r"https?://.+?(https?://.+?)(?:https?://|$)");
lazy_re!(PATH1, r"/+");
lazy_re!(PATH2, r"^(?:/\.\.(?![^/]))+");
lazy_re!(REMAINING_MARKUP, r"</?[a-z]{,4}?>|{.+?}");
lazy_re!(TRAILING_AMP, r"/\&$");
lazy_re!(TRAILING_PARTS, r#"(.*?)[<>"\s]"#);
lazy_re!(
    TRACKERS_RE,
    r"^(?:dc|fbc|gc|twc|yc|ysc)lid|^(?:click|gbra|msclk|igsh|partner|wbra)id|^(?:ads?|mc|ga|gs|itm|mkt|ml|mtm|oly|pk|utm|vero)_|(?:\b|_)(?:aff|affi|affiliate|campaign|cl?id|eid|ga|gl|kwd|keyword|medium|ref|referr?er|session|source|uid|xtor)"
);

/// clean_url(url, language)
pub fn clean_url(url: &str, language: Option<&str>) -> Option<String> {
    normalize_url(&scrub_url(url), false, language, true).ok()
}

/// scrub_url(url)
pub fn scrub_url(url: &str) -> String {
    let joined: String = pystr::split_ws(url).concat();
    let mut url: String = joined.trim_matches(|c: char| (c as u32) < 0x20).to_string();
    if url.starts_with("<![CDATA[") {
        url = url.replace("<![CDATA[", "").replace("]]>", "");
    }
    url = REMAINING_MARKUP.sub("", &url, 0);
    url = TRAILING_AMP.sub("", &url.replace("&amp;", "&"), 0);
    let protocols = PROTOCOLS_RE.find_iter(&url).len();
    if protocols > 1 && !url.contains("web.archive.org") {
        let mut replaced = false;
        if let Some(m) = SELECTION.match_(&url) {
            let g = m.group(1).unwrap().to_string();
            if is_valid_url(Some(&g)) {
                url = g;
                replaced = true;
            }
        }
        if !replaced {
            if let Some(m) = MIDDLE_URL.match_(&url) {
                let g = m.group(1).unwrap().to_string();
                if is_valid_url(Some(&g)) {
                    url = g;
                }
            }
        }
    }
    if let Some(m) = TRAILING_PARTS.match_(&url) {
        url = m.group(1).unwrap().to_string();
    }
    if url.matches('/').count() == 3 || url.matches("://").count() > 1 {
        url = url.trim_end_matches('/').to_string();
    }
    url
}

fn encode_param(s: &str) -> String {
    quote_plus(s, "")
}

/// clean_query(querystring, strict, language)
pub fn clean_query(querystring: &str, strict: bool, language: Option<&str>) -> Result<String> {
    if querystring.is_empty() {
        return Ok(String::new());
    }
    let mut keys: Vec<String> = Vec::new();
    let mut qdict: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for segment in querystring.split('&') {
        for (key, value) in parse_qsl(segment, true, true) {
            if !value.is_empty() || !segment.contains('=') {
                if !qdict.contains_key(&key) {
                    keys.push(key.clone());
                }
                qdict.entry(key).or_default().push(value);
            }
        }
    }
    keys.sort_by(|a, b| py_str_cmp(a, b));
    let mut params: Vec<String> = Vec::new();
    for qelem in keys {
        let teststr = pystr::lower(&qelem);
        if strict {
            if !ALLOWED_PARAMS.contains(teststr.as_str()) && !LANG_PARAMS.contains(&teststr.as_str()) {
                continue;
            }
        } else if TRACKERS_RE.is_match(&teststr) {
            continue;
        }
        if let Some(lang) = language {
            if let Some(targets) = target_langs(lang) {
                if LANG_PARAMS.contains(&teststr.as_str()) {
                    if let Some(v) = qdict[&qelem].iter().find(|v| !v.is_empty()) {
                        if !targets.contains(&v.as_str()) {
                            return Err(Error::value("language mismatch"));
                        }
                    }
                }
            }
        }
        let key = encode_param(&qelem);
        for value in &qdict[&qelem] {
            if value.is_empty() {
                params.push(key.clone());
            } else {
                params.push(format!("{}={}", key, encode_param(value)));
            }
        }
    }
    Ok(params.join("&"))
}

/// decode_punycode(string)
pub fn decode_punycode(s: &str) -> String {
    unicode_host(s)
}

/// normalize_part(url_part)
pub fn normalize_part(url_part: &str) -> String {
    quote(url_part, "/%!=:,-")
}

/// normalize_fragment(fragment, language)
pub fn normalize_fragment(fragment: &str, language: Option<&str>) -> Result<String> {
    let mut f = fragment.to_string();
    if f.contains('=') {
        if f.contains('&') {
            f = clean_query(&f, false, language)?;
        } else if TRACKERS_RE.is_match(&f) {
            f = String::new();
        }
    }
    Ok(normalize_part(&f))
}

fn int_str(port: &str) -> String {
    // str(int(port)) for an ASCII decimal string
    let t = port.trim_start_matches('0');
    if t.is_empty() {
        "0".to_string()
    } else {
        t.to_string()
    }
}

/// normalize_netloc_parts(parsed_url) -> (scheme, netloc, hostport)
pub fn normalize_netloc_parts(p: &SplitResult) -> (String, String, String) {
    let (userinfo, _, hostport) = rpartition(&p.netloc, "@");
    let hostport = pystr::lower(hostport);
    let (mut host, _, mut port) = split_port_hosts(&hostport);
    if !port.is_empty() {
        port = int_str(&port);
    }
    let bracketed = host.starts_with('[') && host.ends_with(']') && host.len() >= 2;
    let ip = if bracketed { canonical_ip(&host[1..host.len() - 1]) } else { None };
    if let Some(ip) = ip {
        host = format!("[{}]", ip);
    } else {
        host = decode_punycode(&strip_trailing_dot(&host));
    }
    let scheme = pystr::lower(&p.scheme);
    let default_port = match scheme.as_str() {
        "http" => Some("80"),
        "https" => Some("443"),
        _ => None,
    };
    if !port.is_empty() && default_port == Some(port.as_str()) {
        port = String::new();
    }
    let hostport = if !port.is_empty() { format!("{}:{}", host, port) } else { host };
    let netloc = if !userinfo.is_empty() { format!("{}@{}", userinfo, hostport) } else { hostport.clone() };
    (scheme, netloc, hostport)
}

/// normalize_path(path)
pub fn normalize_path(path: &str) -> String {
    normalize_part(&PATH2.sub("", &PATH1.sub("/", path, 0), 0))
}

/// rebuild_url(...)
#[allow(clippy::too_many_arguments)]
pub fn rebuild_url(
    scheme: &str,
    netloc: &str,
    path: &str,
    query: &str,
    fragment: &str,
    strict: bool,
    language: Option<&str>,
    trailing_slash: bool,
) -> Result<String> {
    let newfragment = if strict { String::new() } else { normalize_fragment(fragment, language)? };
    let mut path = path.to_string();
    if !query.is_empty() && path.is_empty() {
        path = "/".into();
    } else if path == "/" && query.is_empty() && newfragment.is_empty() {
        path = String::new();
    } else if !trailing_slash && query.is_empty() && path.ends_with('/') {
        path = path.trim_end_matches('/').to_string();
    }
    Ok(urlunsplit(scheme, netloc, &path, query, &newfragment))
}

fn normalized(p: &SplitResult, strict: bool, language: Option<&str>, trailing_slash: bool) -> Result<(String, String, String)> {
    let (scheme, netloc, _) = normalize_netloc_parts(p);
    let path = normalize_path(&p.path);
    let query = clean_query(&p.query, strict, language)?;
    let url = rebuild_url(&scheme, &netloc, &path, &query, &p.fragment, strict, language, trailing_slash)?;
    Ok((url, scheme, netloc))
}

/// normalize_and_split(parsed_url, ...) -> (url, base, path)
pub fn normalize_and_split(
    p: &SplitResult,
    strict: bool,
    language: Option<&str>,
    trailing_slash: bool,
) -> Result<(String, String, String)> {
    let (url, scheme, netloc) = normalized(p, strict, language, trailing_slash)?;
    if netloc.is_empty() {
        return Err(Error::value(format!("no host to split off: {}", url)));
    }
    let prefix = format!("{}://{}", scheme, netloc);
    let path = pystr::suffix_from_chars(&url, pystr::len(&prefix)).to_string();
    let host = rpartition(&netloc, "@").2.to_string();
    Ok((url, format!("{}://{}", scheme, host), if path.is_empty() { "/".into() } else { path }))
}

/// normalize_url(url str, ...)
pub fn normalize_url(url: &str, strict: bool, language: Option<&str>, trailing_slash: bool) -> Result<String> {
    Ok(normalized(&parse_url(url), strict, language, trailing_slash)?.0)
}

/// normalize_url(SplitResult, ...)
pub fn normalize_url_parsed(p: &SplitResult, strict: bool, language: Option<&str>, trailing_slash: bool) -> Result<String> {
    Ok(normalized(p, strict, language, trailing_slash)?.0)
}

// ---------------------------------------------------------------- filters.py

lazy_re!(
    VALID_DOMAIN_PORT,
    r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-_]{0,61}[A-Za-z0-9])?\.)+[A-Za-z0-9][A-Za-z0-9-_]{0,61}[A-Za-z](\:(6553[0-5]|655[0-2][0-9]|65[0-4][0-9]{2}|6[0-4][0-9]{3}|[1-5][0-9]{4}|[1-9][0-9]{0,3}))?$",
    crate::pyre::I
);
lazy_re!(FEED_FILTER, r"(?:/(?:feed|rss)|_archive\.html)/*$");
lazy_re!(
    SITE_STRUCTURE,
    r"/(?:wp-(?:admin|content|includes|json|themes)|paged?|seite|search|suche|gall?er[a-z]{1,2}|labels|archives|uploads|modules|attachment|oembed)/|[/_-](?:tags?|schlagwort|[ck]ategor[a-z]{1,2}|[ck]at|auth?or|user)/[^/]+/?$",
    crate::pyre::I
);
lazy_re!(SITE_DATES, r"[^0-9]/[0-9]+/[0-9]+/$|[^0-9]/(?:19|20)[0-9]{2}/$");
const IMAGE_MARKER_PAT: &str = r"[/-](img|jpg|png)(\b|_)";
const FILE_EXTENSION_PAT: &str = r"\.(atom|json|css|xml|js|jpg|jpeg|png|svg|gif|tiff|pdf|ogg|mp3|m4a|aac|avi|mp4|mov|web[mp]|flv|ico|pls|zip|tar|gz|iso|swf|woff|eot|ttf)\b";
lazy_re!(IMAGE_MARKER, IMAGE_MARKER_PAT, crate::pyre::I);
lazy_re!(FILE_EXTENSION, FILE_EXTENSION_PAT, crate::pyre::I);
static FILE_TYPE: LazyLock<crate::pyre::Regex> = LazyLock::new(|| {
    crate::pyre::Regex::with_flags(&format!("{}|{}", FILE_EXTENSION_PAT, IMAGE_MARKER_PAT), crate::pyre::I).unwrap()
});
lazy_re!(
    ADULT_AND_VIDEOS,
    r"[/_-](?:bild-?kontakte|fick|gangbang|incest|live-?cams?|live-?chat|porno?|sexcam|sexyeroti[ck]|swinger|x{3})\b",
    crate::pyre::I
);
lazy_re!(PATH_LANG_FILTER, r"https?://[^/]+/[a-z]{2}(?:[_-][a-z]{2})?(?:/|$)", crate::pyre::I);
lazy_re!(ALL_PATH_LANGS, r"/([a-z]{2})(?:[_-][a-z]{2})?(?=/)", crate::pyre::I);
lazy_re!(ALL_PATH_LANGS_NO_TRAILING, r"/([a-z]{2})(?:[_-][a-z]{2})?(?=/|$)", crate::pyre::I);
lazy_re!(HOST_LANG_FILTER, r"https?://([a-z]{2})\.(?:[^.]{4,})\.(?:[^.]+)(?:\.[^.]+)?(?:/|$)", crate::pyre::I);
lazy_re!(
    NAVIGATION_FILTER,
    r"[/_-](archives|auth?or|[ck]at|category|kategorie|paged?|schlagwort|seite|tags?|topics?|user)/|\?p=[0-9]+",
    crate::pyre::I
);
lazy_re!(
    NOTCRAWLABLE,
    r"/([ck]onta[ck]t|datenschutzerkl(?:.|%[0-9a-f]{2}){1,2}rung|login|impressum|imprint)(\.[a-z]{3,4})?/?$|/login\?|/(javascript:|mailto:|tel\.?:|whatsapp:)",
    crate::pyre::I
);
lazy_re!(INDEX_PAGE_FILTER, r".{0,5}/(default|home|index)(\.[a-z]{3,5})?/?$", crate::pyre::I);
lazy_re!(EXTENSION_REGEX, r"\.[a-z]{2,5}$");

const WHITELISTED_EXTENSIONS: &[&str] = &[
    ".adp", ".amp", ".asp", ".aspx", ".cfm", ".cgi", ".do", ".htm", ".html", ".htx", ".jsp", ".mht", ".mhtml",
    ".php", ".php3", ".php4", ".php5", ".phtml", ".pl", ".shtml", ".stm", ".txt", ".xhtml", ".xml",
];

fn host_extension(ext: &str) -> bool {
    WHITELISTED_EXTENSIONS.contains(&ext) && ext != ".do" && ext != ".pl"
}

/// basic_filter(url)
pub fn basic_filter(url: &str) -> bool {
    let l = pystr::len(url);
    url.starts_with("http") && (10..500).contains(&l)
}

/// _valid_port(tail): Err for digits int() cannot read
fn valid_port(tail: &str) -> Result<bool> {
    if tail.is_empty() || tail.starts_with('0') || !pystr::isdigit(tail) {
        return Ok(false);
    }
    match pystr::py_int(tail) {
        Some(v) => Ok(v < 65536),
        None => {
            if tail.chars().all(pystr::is_decimal_c) {
                Ok(false) // huge number
            } else {
                Err(Error::value("invalid literal for int()"))
            }
        }
    }
}

/// filters._split_port(value)
fn split_port_filters(value: &str) -> Result<(String, String)> {
    let (host, sep, port) = rpartition(value, ":");
    if !sep.is_empty() && valid_port(port)? {
        Ok((host.to_string(), port.to_string()))
    } else {
        Ok((value.to_string(), String::new()))
    }
}

/// domain_filter(domain)
pub fn domain_filter(domain: &str) -> Result<bool> {
    let domain = strip_trailing_dot(domain);
    if pystr::len(&domain) > 253 {
        return Ok(false);
    }
    if domain.starts_with('[') {
        let end = match domain.find(']') {
            None => return Ok(false),
            Some(e) => e,
        };
        let host = &domain[1..end];
        let rest = &domain[end + 1..];
        if canonical_ip(host).is_none() {
            return Ok(false);
        }
        return Ok(rest.is_empty() || (rest.starts_with(':') && valid_port(&rest[1..])?));
    }
    if domain.chars().all(|c| "0123456789abcdef.:".contains(c)) {
        if canonical_ip(&domain).is_some() {
            return Ok(true);
        }
        let (head, port) = split_port_filters(&domain)?;
        if !port.is_empty() && canonical_ip(&head).is_some() {
            return Ok(true);
        }
    }
    if !VALID_DOMAIN_PORT.matches_at_start(&domain) {
        let (host, port) = split_port_filters(&domain)?;
        let ascii_domain = if host.is_ascii() {
            host
        } else {
            match idna::idna_encode(&host) {
                Ok(b) => String::from_utf8(b).unwrap(),
                Err(_) => return Ok(false),
            }
        };
        let ascii_domain = if !port.is_empty() { format!("{}:{}", ascii_domain, port) } else { ascii_domain };
        if !VALID_DOMAIN_PORT.matches_at_start(&ascii_domain) {
            return Ok(false);
        }
    }
    let tail = match domain.rfind('.') {
        Some(i) => &domain[i..],
        None => pystr::last_chars(&domain, 1),
    };
    if FILE_EXTENSION.is_match(tail) || IMAGE_MARKER.is_match(&domain) {
        return Ok(false);
    }
    let low = pystr::lower(&domain);
    match EXTENSION_REGEX.search(&low) {
        None => Ok(true),
        Some(m) => Ok(!host_extension(m.as_str())),
    }
}

/// extension_filter(urlpath)
pub fn extension_filter(urlpath: &str) -> bool {
    let low = pystr::lower(urlpath);
    match EXTENSION_REGEX.search(&low) {
        None => true,
        Some(m) => WHITELISTED_EXTENSIONS.contains(&m.as_str()),
    }
}

/// langcodes_score(language, segment)
pub fn langcodes_score(language: &str, segment: &str) -> i32 {
    let s = segment.replace('_', "-");
    let lang = pystr::lower(s.split('-').next().unwrap());
    if !ISO_LANGS.contains(lang.as_str()) {
        return 0;
    }
    if lang == language {
        1
    } else {
        -1
    }
}

/// lang_filter(url, language, strict, trailing_slash)
pub fn lang_filter(url: &str, language: Option<&str>, strict: bool, trailing_slash: bool) -> bool {
    let language = match language {
        None => return true,
        Some(l) => l,
    };
    let mut score = 0;
    if PATH_LANG_FILTER.matches_at_start(url) {
        let regex = if trailing_slash { &*ALL_PATH_LANGS } else { &*ALL_PATH_LANGS_NO_TRAILING };
        let occurrences = regex.findall_str(url);
        if !occurrences.is_empty() && occurrences.len() <= 2 {
            for code in occurrences {
                score += langcodes_score(language, code);
            }
        }
    }
    if strict {
        if let Some(m) = HOST_LANG_FILTER.match_(url) {
            score += langcodes_score(language, m.group(1).unwrap());
        }
    }
    score >= 0
}

/// path_filter(urlpath, query)
pub fn path_filter(urlpath: &str, query: &str) -> bool {
    if NOTCRAWLABLE.is_match(urlpath) {
        return false;
    }
    !INDEX_PAGE_FILTER.matches_at_start(urlpath) || !query.is_empty()
}

/// type_filter(url, strict, with_nav)
pub fn type_filter(url: &str, strict: bool, with_nav: bool) -> bool {
    let feeds = (url.contains("feed") || url.contains("rss") || url.contains("_archive.html")) && {
        let p = url.split('?').next().unwrap();
        let p = p.split('#').next().unwrap();
        FEED_FILTER.is_match(p)
    };
    if feeds {
        return false;
    }
    let structure = (SITE_STRUCTURE.is_match(url) || (url.ends_with('/') && SITE_DATES.is_match(url)))
        && (!with_nav || !is_navigation_page(url));
    if structure {
        return false;
    }
    if strict && (FILE_TYPE.is_match(url) || ADULT_AND_VIDEOS.is_match(url)) {
        return false;
    }
    true
}

/// validate_url(url) -> (bool, parsed)
pub fn validate_url(url: Option<&str>) -> (bool, Option<SplitResult>) {
    let url = match url {
        None => return (false, None),
        Some(u) => u,
    };
    let parsed = match urlsplit(url) {
        Ok(p) => p,
        Err(_) => return (false, None),
    };
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return (false, None);
    }
    let netloc = &parsed.netloc;
    let l = pystr::len(netloc);
    if l < 4 || (pystr::lower(netloc).starts_with("www.") && l < 8) || (!netloc.contains('.') && !netloc.contains(':')) {
        return (false, None);
    }
    (true, Some(parsed))
}

/// is_valid_url(url)
pub fn is_valid_url(url: Option<&str>) -> bool {
    validate_url(url).0
}

/// is_navigation_page(url)
pub fn is_navigation_page(url: &str) -> bool {
    NAVIGATION_FILTER.is_match(url)
}

/// is_not_crawlable(url)
pub fn is_not_crawlable(url: &str) -> bool {
    NOTCRAWLABLE.is_match(url)
}

// ---------------------------------------------------------------- core.py

lazy_re!(FIND_LINKS_REGEX, r"<a\s+[^<>]+?>", crate::pyre::I);
lazy_re!(HREFLANG_REGEX, r#"hreflang=["']?([a-z-]+)"#, crate::pyre::I);
lazy_re!(LINK_REGEX, r#"href=["']?([^ ]*?)(["' >])"#, crate::pyre::I);

type HostParts = (String, String, Option<String>, Option<String>);

/// _host_parts(scheme, netloc)
fn host_parts(scheme: &str, netloc: &str) -> Result<Option<HostParts>> {
    let sr = SplitResult { scheme: scheme.into(), netloc: netloc.into(), ..Default::default() };
    let (scheme, _, host) = normalize_netloc_parts(&sr);
    if host.is_empty() || !domain_filter(&host)? {
        return Ok(None);
    }
    let (label, domain) = get_tldinfo(&format!("{}://{}", scheme, host));
    Ok(Some((scheme, host, label, domain)))
}

/// check_url(url, strict, with_redirects, language, with_nav, trailing_slash)
pub fn check_url(
    url: &str,
    strict: bool,
    with_redirects: bool,
    language: Option<&str>,
    with_nav: bool,
    trailing_slash: bool,
) -> Option<(String, String)> {
    check_url_inner(url, strict, with_redirects, language, with_nav, trailing_slash, None, None)
}

#[allow(clippy::too_many_arguments)]
pub fn check_url_inner(
    url: &str,
    strict: bool,
    with_redirects: bool,
    language: Option<&str>,
    with_nav: bool,
    trailing_slash: bool,
    external: Option<bool>,
    ref_label: Option<&str>,
) -> Option<(String, String)> {
    let r = (|| -> Result<Option<(String, String)>> {
        if !basic_filter(url) {
            return Err(Error::value("basic filter"));
        }
        let mut url = scrub_url(url);
        if with_redirects {
            url = crate::downloads_net::redirection_test(&url)?;
        }
        let parsed = match validate_url(Some(&url)).1 {
            None => return Err(Error::value("invalid")),
            Some(p) => p,
        };
        let netloc_host = rpartition(&parsed.netloc, "@").2.to_string();
        let (scheme, host, label, domain) = match host_parts(&parsed.scheme, &netloc_host)? {
            None => return Err(Error::value("host")),
            Some(h) => h,
        };
        if let Some(ext) = external {
            if ext != (label.as_deref() != ref_label) {
                return Ok(None);
            }
        }
        let path = normalize_path(&parsed.path);
        if !extension_filter(&path) {
            return Err(Error::value("extension"));
        }
        let pre_normalized = url.clone();
        if !type_filter(&url, strict, with_nav) {
            return Err(Error::value("type"));
        }
        let query = clean_query(&parsed.query, strict, language)?;
        if strict && !path_filter(&path, &query) {
            return Err(Error::value("path"));
        }
        let url = rebuild_url(&scheme, &host, &path, &query, &parsed.fragment, strict, language, trailing_slash)?;
        if url != pre_normalized && !type_filter(&url, strict, with_nav) {
            return Err(Error::value("type"));
        }
        if language.is_some() && !lang_filter(&url, language, strict, trailing_slash) {
            return Err(Error::value("lang"));
        }
        let domain = match domain.filter(|d| !d.is_empty()) {
            None => return Ok(None),
            Some(d) => d,
        };
        if strict && (label.as_deref().map_or(false, |l| BLACKLIST.contains(l)) || BLACKLIST.contains(domain.as_str())) {
            return Ok(None);
        }
        Ok(Some((url, domain)))
    })();
    match r {
        Ok(v) => v,
        Err(_) => None,
    }
}

/// extract_links(pagecontent, url, external_bool, ...)
#[allow(clippy::too_many_arguments)]
pub fn extract_links(
    pagecontent: &str,
    url: Option<&str>,
    external_bool: bool,
    no_filter: bool,
    language: Option<&str>,
    strict: bool,
    trailing_slash: bool,
    with_nav: bool,
    redirects: bool,
    reference: Option<&str>,
) -> Vec<String> {
    let base_url = get_base_url(url.unwrap_or(""));
    let url: String = match url {
        Some(u) if !u.is_empty() => u.to_string(),
        _ => base_url.clone(),
    };
    if pagecontent.is_empty() {
        return vec![];
    }
    let mut candidates: Vec<String> = Vec::new();
    let mut cand_set: HashSet<String> = HashSet::new();
    let mut validlinks: Vec<String> = Vec::new();
    let mut valid_set: HashSet<String> = HashSet::new();
    let reference: Option<String> = match reference {
        Some(r) if !r.is_empty() => Some(r.to_string()),
        _ => if base_url.is_empty() { None } else { Some(base_url.clone()) },
    };
    let ref_label = reference.as_deref().and_then(|r| compared_host(get_tldinfo(r).0.as_deref()));
    for m in FIND_LINKS_REGEX.find_iter(pagecontent) {
        let link = m.as_str();
        if link.contains("rel=") && link.contains("nofollow") {
            continue;
        }
        if !no_filter {
            if let Some(language) = language {
                if link.contains("hreflang") {
                    match HREFLANG_REGEX.search(link) {
                        None => continue,
                        Some(lm) => {
                            let lang = pystr::lower(lm.group(1).unwrap());
                            if !(lang.starts_with(language) || lang == "x-default") {
                                continue;
                            }
                        }
                    }
                }
            }
        }
        if let Some(lm) = LINK_REGEX.search(link) {
            let c = lm.group(1).unwrap().to_string();
            if cand_set.insert(c.clone()) {
                candidates.push(c);
            }
        }
    }
    let n_candidates = candidates.len();
    for link in candidates {
        let mut link = link;
        if !link.starts_with("http") {
            match fix_relative_urls(&url, &link) {
                Ok(l) => link = l,
                Err(_) => continue,
            }
        }
        if !no_filter {
            let checked = check_url_inner(
                &link,
                strict,
                redirects,
                language,
                with_nav,
                trailing_slash,
                if reference.is_some() { Some(external_bool) } else { None },
                ref_label.as_deref(),
            );
            match checked {
                None => continue,
                Some((l, _)) => link = l,
            }
        }
        if is_known_link(&link, |l| valid_set.contains(l)) {
            continue;
        }
        valid_set.insert(link.clone());
        validlinks.push(link);
    }
    crate::pylog!(INFO, "courlan.core", "%s links found – %s valid links", n_candidates, validlinks.len());
    validlinks
}
