//! Port of trafilatura/feeds.py: examining feeds and extracting links for further processing.

use crate::courlan::{check_url, clean_url, filter_urls, get_hostinfo, is_valid_url, py_str_cmp};
use crate::dedup::is_similar_domain;
use crate::downloads::fetch_url;
use crate::json::{self, JsonValue};
use crate::pyre::Regex;
use crate::pystr;
use crate::settings::{Config, MAX_FEEDS_CHECKED, MAX_LINKS};
use crate::utils::{document_base_url, load_html, safe_relative_url, HtmlInput};
use crate::xpath::xpath_nodes;
use std::sync::LazyLock;

pub const FEED_TYPES: [&str; 19] = [
    "application/atom",
    "application/atom+xml",
    "application/feed+json",
    "application/json",
    "application/rdf",
    "application/rdf+xml",
    "application/rss",
    "application/rss+xml",
    "application/x.atom+xml",
    "application/x-atom+xml",
    "application/xml",
    "text/atom",
    "text/atom+xml",
    "text/plain",
    "text/rdf",
    "text/rdf+xml",
    "text/rss",
    "text/rss+xml",
    "text/xml",
];

pub static FEED_OPENING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(feed|rss|\?xml)").unwrap());
pub static CHAR_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&#?\w+;").unwrap());
pub static RSS_ROOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(?:rss|(?:\w+:)?RDF)\b").unwrap());
pub static FEED_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(?:[\w.-]+:)?(?:item|entry)\b").unwrap());
pub static LINK_ATTRS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<link\s+(?:[^>"']|"[^"]*"|'[^']*')*["']?/?>"#).unwrap());
pub static LINK_ATTRIBUTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::with_flags(r#"\s([\w:-]+)\s*=\s*(["'])(.*?)\2"#, crate::pyre::S).unwrap());
pub static LINK_ELEMENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::with_flags(r"<link>(?:\s*)(?:<!\[CDATA\[)?(.+?)(?:\]\]>)?(?:\s*)</link>", crate::pyre::S).unwrap()
});
pub static BLACKLIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bcomments\b|/wp-json/|[?&]rest_route=").unwrap());
pub static LINK_VALIDATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.(?:atom|rdf|rss|xml)$|\b(?:atom|rss)\b|\?type=100$|feeds/posts/default/?$|\?feed=(?:atom|rdf|rss|rss2)|feed$").unwrap()
});

/// FeedParameters
#[derive(Clone, Debug)]
pub struct FeedParameters {
    pub base: String,
    pub domain: String,
    pub ext: bool,
    pub lang: Option<String>,
    pub reference: String,
}

impl FeedParameters {
    pub fn new(baseurl: &str, domain: &str, reference: &str, external: bool, target_lang: Option<&str>) -> Self {
        FeedParameters {
            base: baseurl.to_string(),
            domain: domain.to_string(),
            ext: external,
            lang: target_lang.map(|s| s.to_string()),
            reference: reference.to_string(),
        }
    }
}

/// finditer(text, pos) for patterns that cannot match the empty string, at most `limit` matches
fn finditer_from<'t>(re: &Regex, text: &'t str, start: usize, limit: usize) -> Vec<crate::pyre::Match<'t>> {
    let mut out = Vec::new();
    let mut pos = start;
    while out.len() < limit {
        match re.search_at(text, pos) {
            Some(m) => {
                pos = if m.end() > m.start() { m.end() } else { next_boundary(text, m.end()) };
                out.push(m);
                if pos > text.len() {
                    break;
                }
            }
            None => break,
        }
    }
    out
}

fn next_boundary(s: &str, i: usize) -> usize {
    let mut j = i + 1;
    while j < s.len() && !s.is_char_boundary(j) {
        j += 1;
    }
    j
}

/// is_potential_feed(feed_string)
pub fn is_potential_feed(feed_string: &str) -> bool {
    if FEED_OPENING.matches_at_start(feed_string) || has_rss_root(feed_string) {
        return true;
    }
    let beginning = pystr::prefix_chars(feed_string, 100);
    beginning.contains("<rss") || beginning.contains("<feed")
}

/// has_rss_root(feed_string)
pub fn has_rss_root(feed_string: &str) -> bool {
    let mut pos = 0usize;
    let len = feed_string.len();
    loop {
        while pos < len {
            let c = feed_string[pos..].chars().next().unwrap();
            if pystr::is_space(c) || c == '\u{feff}' {
                pos += c.len_utf8();
            } else {
                break;
            }
        }
        let rest = &feed_string[pos..];
        if !(rest.starts_with("<?") || rest.starts_with("<!")) {
            return RSS_ROOT.match_at(feed_string, pos).is_some();
        }
        let closing = if rest.starts_with("<!--") { "-->" } else { ">" };
        match rest.find(closing) {
            None => return false,
            Some(i) => pos += i + closing.len(),
        }
    }
}

/// handle_link_list(linklist, params)
pub fn handle_link_list(linklist: &[String], params: &FeedParameters) -> Vec<String> {
    let mut items: Vec<&String> = linklist.iter().collect::<std::collections::HashSet<_>>().into_iter().collect();
    items.sort_by(|a, b| py_str_cmp(a, b));
    let mut output = Vec::new();
    for item in items {
        let link = safe_relative_url(&params.base, item);
        match check_url(&link, false, false, params.lang.as_deref(), false, true) {
            Some((url, domain)) => {
                if !params.ext && !link.contains("feed") && !is_similar_domain(&params.domain, &domain, 0.5) {
                    crate::pylog!(WARNING, "feeds", "Rejected, diverging domain names: %s %s", &params.domain, &domain);
                } else {
                    output.push(url);
                }
            }
            None => {
                if item.contains("feedburner") || item.contains("feedproxy") {
                    output.push(item.clone());
                }
            }
        }
    }
    output
}

fn json_feed_links(feed_string: &str) -> Vec<String> {
    let v = match json::loads(feed_string, true) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let items = match &v {
        JsonValue::Dict(d) => match d.get("items") {
            None => return vec![],
            Some(JsonValue::List(l)) => l,
            Some(_) => return vec![],
        },
        // .get on a non-dict raises AttributeError in Python; "{" guarantees a dict
        _ => return vec![],
    };
    let mut candidates = Vec::new();
    for item in items {
        if let JsonValue::Dict(d) = item {
            for key in ["url", "id"] {
                if let Some(JsonValue::Str(s)) = d.get(key) {
                    if !s.is_empty() {
                        candidates.push(s.clone());
                        break;
                    }
                }
            }
        }
    }
    candidates
}

/// find_links(feed_string, params)
pub fn find_links(feed_string: &str, _params: &FeedParameters) -> Vec<String> {
    if !is_potential_feed(feed_string) {
        if feed_string.starts_with('{') {
            return json_feed_links(feed_string);
        }
        return vec![];
    }
    let start = FEED_ITEM.search(feed_string).map_or(0, |m| m.start());
    let rss_links = |s: &str| -> Vec<String> {
        finditer_from(&LINK_ELEMENTS, s, start, MAX_LINKS).iter().map(|m| pystr::strip(m.group(1).unwrap_or("")).to_string()).collect()
    };
    if feed_string.contains("<link>") && has_rss_root(feed_string) {
        return rss_links(feed_string);
    }
    if LINK_ATTRS.is_search_match(feed_string) {
        let mut links = Vec::new();
        for m in finditer_from(&LINK_ATTRS, feed_string, start, MAX_LINKS) {
            let mut attributes: indexmap::IndexMap<&str, &str> = indexmap::IndexMap::new();
            for a in LINK_ATTRIBUTES.find_iter(m.as_str()) {
                attributes.insert(a.group(1).unwrap_or(""), a.group(3).unwrap_or(""));
            }
            let rel = pystr::lower(pystr::strip(attributes.get("rel").copied().unwrap_or("")));
            let href = attributes.get("href").copied().unwrap_or("");
            if !href.is_empty()
                && matches!(rel.as_str(), "" | "alternate" | "related")
                && !attributes.get("type").copied().unwrap_or("").contains("atom+xml")
            {
                links.push(href.to_string());
            }
        }
        return links;
    }
    if feed_string.contains("<link>") {
        return rss_links(feed_string);
    }
    vec![]
}

/// extract_links(feed_string, params)
pub fn extract_links(feed_string: &str, params: &FeedParameters) -> Vec<String> {
    if feed_string.is_empty() {
        return vec![];
    }
    let feed_links: Vec<String> = find_links(pystr::strip(feed_string), params)
        .iter()
        .map(|link| CHAR_REF.sub_fn(link, 0, |m| crate::htmlentities::unescape(m.as_str())))
        .collect();
    handle_link_list(&feed_links, params)
        .into_iter()
        .filter(|link| *link != params.reference && link.matches('/').count() > 2)
        .collect()
}

/// determine_feed(htmlstring, params)
pub fn determine_feed(htmlstring: &str, params: &FeedParameters) -> Vec<String> {
    let _scope = crate::dom::ArenaScope::new();
    let tree = match load_html(HtmlInput::Str(htmlstring), None) {
        Ok(Some(t)) => t,
        _ => return vec![],
    };
    let mut feed_urls: Vec<String> = Vec::new();
    for link in xpath_nodes(tree, "//link[@rel][@href]").unwrap_or_default() {
        let rel = pystr::lower(&link.get_or_empty("rel"));
        if !pystr::split_ws(&rel).contains(&"alternate") {
            continue;
        }
        let href = link.get_or_empty("href");
        let ty = link.get_or_empty("type");
        let ty = pystr::lower(pystr::strip(ty.split(';').next().unwrap_or("")));
        if FEED_TYPES.contains(&ty.as_str()) || LINK_VALIDATION_RE.is_search_match(&href) {
            feed_urls.push(href);
        }
    }
    if feed_urls.is_empty() {
        for link in xpath_nodes(tree, "//a[@href]").unwrap_or_default() {
            let href = link.get_or_empty("href");
            if LINK_VALIDATION_RE.is_search_match(&href) {
                feed_urls.push(href);
            }
        }
    }
    let base_url = document_base_url(tree, Some(&params.base)).filter(|b| !b.is_empty()).unwrap_or_else(|| params.base.clone());
    let mut seen = std::collections::HashSet::new();
    let mut output = Vec::new();
    for link in feed_urls {
        if !seen.insert(link.clone()) {
            continue;
        }
        let link = safe_relative_url(&base_url, &link);
        if let Some(link) = clean_url(&link, None).filter(|l| !l.is_empty()) {
            if link != params.reference && is_valid_url(Some(&link)) && !BLACKLIST.is_search_match(&link) {
                output.push(link);
            }
        }
    }
    output
}

/// probe_gnews(params, urlfilter, config)
pub fn probe_gnews(params: &FeedParameters, urlfilter: Option<&str>, config: &Config) -> Vec<String> {
    if let Some(lang) = params.lang.as_deref().filter(|l| !l.is_empty()) {
        let url = format!("https://news.google.com/rss/search?q=site:{}&hl={}&scoring=n&num=100", params.domain, lang);
        if let Some(downloaded) = fetch_url(&url, false, Some(config), None).filter(|d| !d.is_empty()) {
            let links = extract_links(&downloaded, params);
            return filter_urls(&links, urlfilter);
        }
    }
    vec![]
}

fn sleep_secs(t: f64) {
    if t > 0.0 && t.is_finite() {
        std::thread::sleep(std::time::Duration::from_secs_f64(t));
    }
}

/// find_feed_urls(url, target_lang, external, sleep_time, config)
pub fn find_feed_urls(url: &str, target_lang: Option<&str>, external: bool, sleep_time: Option<f64>, config: &Config) -> Vec<String> {
    let (domain, baseurl) = get_hostinfo(url);
    let domain = match domain {
        Some(d) => d,
        None => {
            crate::pylog!(WARNING, "feeds", "Invalid URL: %s", url);
            return vec![];
        }
    };
    let sleep_time = sleep_time.unwrap_or_else(|| config.getfloat("DEFAULT", "SLEEP_TIME").unwrap_or(5.0));
    let params = FeedParameters::new(url, &domain, url, external, target_lang);
    let mut urlfilter: Option<String> = None;
    match fetch_url(url, false, Some(config), None) {
        Some(downloaded) => {
            let mut feed_links = extract_links(&downloaded, &params);
            if feed_links.is_empty() {
                let feeds = determine_feed(&downloaded, &params);
                for (i, feed) in feeds.iter().take(MAX_FEEDS_CHECKED).enumerate() {
                    if i > 0 {
                        sleep_secs(sleep_time);
                    }
                    if let Some(feed_string) = fetch_url(feed, false, Some(config), None).filter(|f| !f.is_empty()) {
                        let feed_params = FeedParameters::new(feed, &domain, url, external, target_lang);
                        feed_links.extend(extract_links(&feed_string, &feed_params));
                    }
                }
                if url.chars().count() > baseurl.chars().count() + 2 {
                    urlfilter = Some(url.to_string());
                }
            }
            if !feed_links.is_empty() {
                return filter_urls(&feed_links, urlfilter.as_deref());
            }
        }
        None => {
            crate::pylog!(ERROR, "feeds", "Could not download web page: %s", url);
            if pystr::strip_chars(url, "/") != baseurl {
                sleep_secs(sleep_time);
                return try_homepage(&baseurl, target_lang, external, sleep_time, config);
            }
        }
    }
    probe_gnews(&params, urlfilter.as_deref(), config)
}

/// try_homepage(baseurl, target_lang, external, sleep_time, config)
pub fn try_homepage(baseurl: &str, target_lang: Option<&str>, external: bool, sleep_time: f64, config: &Config) -> Vec<String> {
    find_feed_urls(baseurl, target_lang, external, Some(sleep_time), config)
}

