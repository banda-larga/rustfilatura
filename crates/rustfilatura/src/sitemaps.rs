//! Port of trafilatura/sitemaps.py: deriving link info from sitemaps.

use crate::courlan::{clean_url, extract_domain, filter_urls, get_hostinfo, lang_filter};
use crate::dedup::is_similar_domain;
use crate::dom::{self, Node, Tags};
use crate::downloads::{fetch_url, is_live_page};
use crate::pyre::Regex;
use crate::pystr;
use crate::settings::{Config, DEFAULT_CONFIG, MAX_LINKS, MAX_SITEMAPS_SEEN};
use crate::utils::safe_relative_url;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const SITEMAP_NAMESPACE: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";
pub const XHTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

pub static SITEMAP_NAMESPACE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://(?:www\.)?(?:sitemaps\.org|google\.com)/schemas/sitemap/[\d.]+/?$").unwrap());
pub static SCHEME_AND_WWW: LazyLock<Regex> = LazyLock::new(|| Regex::with_flags(r"^https?://(?:www\.)?", crate::pyre::I).unwrap());
pub static WHITELISTED_PLATFORMS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:blogger|blogpost|ghost|hubspot|livejournal|medium|typepad|squarespace|tumblr|weebly|wix|wordpress)\.").unwrap()
});
pub const LEADING_SPACE: &str = "\u{feff} \t\r\n";
pub static SITEMAP_FORMAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^.{0,5}<\?xml|<(?:[\w.-]+:)?(?:sitemapindex|sitemap|urlset)\b").unwrap());
pub static DETECT_SITEMAP_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.xml(\..{2,4})?$|\.xml[?#]").unwrap());
pub static DETECT_LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s<"]+(?<!\')"#).unwrap());
pub static HTML_START: LazyLock<Regex> = LazyLock::new(|| Regex::with_flags(r"<!doctype html|<html", crate::pyre::I).unwrap());
pub static SCRUB_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\?.*$|#.*$").unwrap());
pub static POTENTIAL_SITEMAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.xml\b").unwrap());

pub const GUESSES: [&str; 5] = ["sitemap.xml", "sitemap.xml.gz", "sitemap", "sitemap_index.xml", "sitemap_news.xml"];
pub const MAX_SITEMAP_SIZE: i64 = 52_428_800;

/// SitemapObject
pub struct SitemapObject {
    pub base_url: String,
    pub config: Config,
    pub content: String,
    pub current_url: String,
    pub domain: String,
    pub external: bool,
    pub seen: HashSet<String>,
    pub sitemap_urls: Vec<String>,
    pub target_lang: Option<String>,
    pub urls: Vec<String>,
    /// the content holds lone surrogates: encoding it for the XML parser failed
    /// (UnicodeEncodeError in trafilatura, raised by extract_sitemap_links)
    pub encode_error: bool,
}

impl SitemapObject {
    pub fn new(base_url: &str, domain: &str, sitemapsurls: Vec<String>, target_lang: Option<&str>, external: bool, config: Config) -> Self {
        SitemapObject {
            base_url: base_url.to_string(),
            config,
            content: String::new(),
            current_url: String::new(),
            domain: domain.to_string(),
            external,
            seen: HashSet::new(),
            sitemap_urls: sitemapsurls,
            target_lang: target_lang.map(|s| s.to_string()),
            urls: Vec::new(),
            encode_error: false,
        }
    }

    /// fetch()
    pub fn fetch(&mut self) {
        let content = fetch_url(&self.current_url, false, Some(&self.config), None).unwrap_or_default();
        self.content = pystr::lstrip_chars(&content, LEADING_SPACE).to_string();
        self.seen.insert(self.current_url.clone());
    }

    /// handle_link(link, is_sitemap)
    pub fn handle_link(&mut self, link: &str, is_sitemap: Option<bool>) -> bool {
        if link == self.current_url {
            return false;
        }
        let link = safe_relative_url(&self.base_url, link);
        if !lang_filter(&link, self.target_lang.as_deref(), false, true) {
            return false;
        }
        let link = clean_url(&link, self.target_lang.as_deref()).unwrap_or_default();
        if link.is_empty() {
            return false;
        }
        let newdomain = match extract_domain(&link, None) {
            Some(d) => d,
            None => {
                crate::pylog!(ERROR, "sitemaps", "couldn't extract domain: %s", &link);
                return false;
            }
        };
        if !self.external && !WHITELISTED_PLATFORMS.is_search_match(&newdomain) && !is_similar_domain(&self.domain, &newdomain, 0.5) {
            crate::pylog!(WARNING, "sitemaps", "link discarded, diverging domain names: %s %s", &self.domain, &newdomain);
            return false;
        }
        let is_sitemap = is_sitemap.unwrap_or_else(|| DETECT_SITEMAP_LINK.is_search_match(&link));
        if is_sitemap {
            self.sitemap_urls.push(link);
        } else {
            self.urls.push(link);
        }
        true
    }

    /// extract_links(DETECT_LINKS, 0, handle_link)
    fn extract_text_links(&mut self) {
        let content = std::mem::take(&mut self.content);
        for m in DETECT_LINKS.find_iter(&content).into_iter().take(MAX_LINKS) {
            self.handle_link(m.as_str(), None);
        }
        self.content = content;
    }

    /// lang_candidates for an entry without children
    pub fn lang_candidates_none(&self, location: &str) -> Vec<String> {
        vec![location.to_string()]
    }

    /// lang_candidates(entry, location)
    pub fn lang_candidates(&self, entry: Node, location: &str) -> Vec<String> {
        let lang = match &self.target_lang {
            None => return vec![location.to_string()],
            Some(l) => pystr::lower(l),
        };
        let qname = format!("{{{}}}link", XHTML_NAMESPACE);
        let mut ranked: [Vec<String>; 3] = [vec![], vec![], vec![]];
        for link in entry.children() {
            if !link.is_element() || link.qtag() != qname {
                continue;
            }
            let hreflang = pystr::lower(pystr::strip(&link.get("hreflang").unwrap_or_default())).replace('_', "-");
            let href = pystr::strip(&link.get("href").unwrap_or_default()).to_string();
            if href.is_empty() {
                continue;
            }
            if hreflang == lang {
                ranked[0].push(href);
            } else if hreflang.starts_with(&format!("{}-", lang)) {
                ranked[1].push(href);
            } else if hreflang == "x-default" {
                ranked[2].push(href);
            }
        }
        let mut out: Vec<String> = Vec::new();
        for c in ranked.iter().flatten().cloned().chain(std::iter::once(location.to_string())) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// extract_sitemap_links()
    pub fn extract_sitemap_links(&mut self) {
        // self.content.encode("utf-8") fails on lone surrogates
        if self.content.chars().any(crate::json::is_surrogate_char) {
            self.encode_error = true;
            return;
        }
        let _scope = crate::dom::ArenaScope::new();
        let tree = match dom::parse_xml_recover(self.content.as_bytes()) {
            Some(t) => t,
            None => return,
        };
        let mut prefixes: Vec<String> = vec![String::new(), format!("{{{}}}", SITEMAP_NAMESPACE)];
        for (_, ns) in tree.nsmap_items() {
            if let Some(ns) = ns.filter(|n| !n.is_empty()) {
                if SITEMAP_NAMESPACE_REGEX.matches_at_start(&ns) {
                    let p = format!("{{{}}}", ns);
                    if !prefixes.contains(&p) {
                        prefixes.push(p);
                    }
                }
            }
        }
        let sitemap_tags: HashSet<String> = prefixes.iter().map(|p| format!("{}sitemap", p)).collect();
        let url_tags: HashSet<String> = prefixes.iter().map(|p| format!("{}url", p)).collect();
        let loc_tags: HashSet<String> = prefixes.iter().map(|p| format!("{}loc", p)).collect();
        let elements: Vec<Node> = tree.iter(Tags::Elements).filter(|e| loc_tags.contains(&e.qtag())).take(MAX_LINKS).collect();
        for element in elements {
            let location = pystr::strip(&element.text().unwrap_or_default()).to_string();
            if element.len() == 0 && location.starts_with("http") {
                let parent = element.parent();
                let parent_tag = parent.map(|p| p.qtag());
                let is_sitemap = match parent_tag {
                    Some(ref t) if sitemap_tags.contains(t) => Some(true),
                    Some(ref t) if url_tags.contains(t) => Some(false),
                    _ => None,
                };
                let (parent, is_sitemap) = match (parent, is_sitemap) {
                    (Some(p), Some(s)) => (p, s),
                    (_, s) => {
                        self.handle_link(&location, s);
                        continue;
                    }
                };
                for candidate in self.lang_candidates(parent, &location) {
                    if self.handle_link(&candidate, Some(is_sitemap)) {
                        break;
                    }
                }
            }
        }
    }

    /// process()
    pub fn process(&mut self) {
        if !is_plausible_sitemap(&self.current_url, Some(&self.content)) {
            return;
        }
        if !SITEMAP_FORMAT.matches_at_start(&self.content) {
            self.extract_text_links();
            return;
        }
        self.extract_sitemap_links();
    }
}

/// parse_sitemap(content, url, target_lang, external)
pub fn parse_sitemap(content: &str, url: &str, target_lang: Option<&str>, external: bool) -> Vec<String> {
    let (domainname, baseurl) = get_hostinfo(url);
    let domainname = match domainname {
        Some(d) => d,
        None => {
            crate::pylog!(WARNING, "sitemaps", "invalid URL: %s", url);
            return vec![];
        }
    };
    let mut sitemap = SitemapObject::new(&baseurl, &domainname, vec![], target_lang, external, (**DEFAULT_CONFIG).clone());
    sitemap.current_url = url.to_string();
    sitemap.content = pystr::lstrip_chars(content, LEADING_SPACE).to_string();
    sitemap.process();
    if sitemap.encode_error {
        crate::pylog!(WARNING, "sitemaps", "invalid Unicode in sitemap: %s", url);
        return vec![];
    }
    let mut all = sitemap.urls;
    all.extend(sitemap.sitemap_urls);
    filter_urls(&all, None)
}

fn sleep_secs(t: f64) {
    if t > 0.0 && t.is_finite() {
        std::thread::sleep(std::time::Duration::from_secs_f64(t));
    }
}

/// sitemap_search(url, target_lang, external, sleep_time, max_sitemaps, config)
pub fn sitemap_search(
    url: &str,
    target_lang: Option<&str>,
    external: bool,
    sleep_time: Option<f64>,
    max_sitemaps: Option<usize>,
    config: &Config,
) -> Vec<String> {
    let max_sitemaps = max_sitemaps.unwrap_or(MAX_SITEMAPS_SEEN);
    let (domainname, baseurl) = get_hostinfo(url);
    let domainname = match domainname {
        Some(d) => d,
        None => {
            crate::pylog!(WARNING, "sitemaps", "invalid URL: %s", url);
            return vec![];
        }
    };
    let sleep_time = sleep_time.unwrap_or_else(|| config.getfloat("DEFAULT", "SLEEP_TIME").unwrap_or(5.0));
    if !is_live_page(&baseurl, config) {
        crate::pylog!(WARNING, "sitemaps", "base URL unreachable, dropping sitemap: %s", url);
        return vec![];
    }
    let mut urlfilter: Option<String> = None;
    let path = match crate::urlparse::urlsplit(url) {
        Ok(p) => pystr::rstrip_chars(&p.path, "/").to_string(),
        Err(_) => return vec![],
    };
    let sitemapurls = if path.ends_with(".gz") || path.ends_with("sitemap") || path.ends_with(".xml") || path.ends_with(".txt") || path.contains("/sitemap/") {
        vec![url.to_string()]
    } else {
        if url.chars().count() > baseurl.chars().count() + 2 {
            urlfilter = Some(url.to_string());
        }
        vec![]
    };
    let mut sitemap_config = config.clone();
    if config.getint("DEFAULT", "MAX_FILE_SIZE").unwrap_or(0) < MAX_SITEMAP_SIZE {
        sitemap_config.set("DEFAULT", "MAX_FILE_SIZE", &MAX_SITEMAP_SIZE.to_string());
    }
    let mut sitemap = SitemapObject::new(&baseurl, &domainname, sitemapurls, target_lang, external, sitemap_config);
    let prefix = urlfilter.as_ref().map(|f| SCHEME_AND_WWW.sub("", f, 0));
    let mut guesses: Vec<String> = Vec::new();
    let mut guess_pos = 0usize;
    if sitemap.sitemap_urls.is_empty() {
        sitemap.sitemap_urls = find_robots_sitemaps(&baseurl, config);
        if sitemap.sitemap_urls.is_empty() {
            guesses = GUESSES.iter().map(|g| format!("{}/{}", baseurl, g)).collect();
        }
    }
    while sitemap.seen.len() < max_sitemaps {
        if let Some(u) = sitemap.sitemap_urls.pop() {
            sitemap.current_url = u;
        } else {
            // the generator of guesses is consumed progressively
            let mut next_guess = None;
            while guess_pos < guesses.len() {
                let g = &guesses[guess_pos];
                guess_pos += 1;
                if !sitemap.seen.contains(g) {
                    next_guess = Some(g.clone());
                    break;
                }
            }
            let found = sitemap.urls.iter().any(|u| match &prefix {
                None => true,
                Some(p) => SCHEME_AND_WWW.sub("", u, 0).starts_with(p.as_str()),
            });
            match next_guess {
                Some(g) if !found => sitemap.current_url = g,
                _ => break,
            }
        }
        if !sitemap.seen.is_empty() {
            sleep_secs(sleep_time);
        }
        sitemap.fetch();
        sitemap.process();
        let seen = &sitemap.seen;
        sitemap.sitemap_urls.retain(|s| !seen.contains(s));
    }
    if let Some(p) = &prefix {
        sitemap.urls.retain(|u| SCHEME_AND_WWW.sub("", u, 0).starts_with(p.as_str()));
    }
    filter_urls(&sitemap.urls, None)
}

/// is_plausible_sitemap(url, contents)
pub fn is_plausible_sitemap(url: &str, contents: Option<&str>) -> bool {
    let contents = match contents {
        None => return false,
        Some(c) => c,
    };
    let url = SCRUB_REGEX.sub("", url, 0);
    let contents = pystr::lstrip_chars(contents, LEADING_SPACE);
    if (POTENTIAL_SITEMAP.is_search_match(&url) && !SITEMAP_FORMAT.matches_at_start(contents))
        || HTML_START.is_search_match(pystr::prefix_chars(contents, 150))
    {
        crate::pylog!(WARNING, "sitemaps", "not a valid XML sitemap: %s", &url);
        return false;
    }
    true
}

/// find_robots_sitemaps(baseurl, config)
pub fn find_robots_sitemaps(baseurl: &str, config: &Config) -> Vec<String> {
    let robotstxt = fetch_url(&format!("{}/robots.txt", baseurl), false, Some(config), None);
    extract_robots_sitemaps(robotstxt.as_deref(), baseurl, config)
}

/// extract_robots_sitemaps(robotstxt, baseurl, config)
pub fn extract_robots_sitemaps(robotstxt: Option<&str>, baseurl: &str, config: &Config) -> Vec<String> {
    let robotstxt = match robotstxt {
        None => return vec![],
        Some(r) => r,
    };
    if robotstxt.chars().count() as i64 > config.getint("DEFAULT", "MAX_FILE_SIZE").unwrap_or(0) {
        return vec![];
    }
    let mut candidates: Vec<String> = Vec::new();
    for line in pystr::splitlines(robotstxt) {
        let line = match line.find('#') {
            Some(i) => &line[..i],
            None => line,
        };
        let line = pystr::strip(line);
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            if pystr::lower(pystr::strip(key)) == "sitemap" {
                let v = pystr::strip(value).to_string();
                if !candidates.contains(&v) {
                    candidates.push(v);
                }
            }
        }
    }
    candidates
        .iter()
        .filter(|u| !u.is_empty())
        .map(|u| safe_relative_url(baseurl, u))
        .filter(|u| !u.is_empty())
        .collect()
}
