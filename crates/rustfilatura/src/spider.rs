//! Port of trafilatura/spider.py: website navigation and focused crawling.
//! The module-level URL_STORE is shared by all crawls of the process, as in Python.

use crate::courlan::{extract_links, get_base_url, is_navigation_page, is_not_crawlable};
use crate::courlan_store::{RobotFileParser, UrlStore};
use crate::downloads::{fetch_response, fetch_url, Response, USER_AGENT};
use crate::dom::Method;
use crate::errors::{Error, Result};
use crate::htmlprocessing::prune_unwanted_nodes;
use crate::pyre::Regex;
use crate::pystr;
use crate::settings::Config;
use crate::urlparse::{urljoin, urlsplit};
use crate::utils::{decode_file_bytes, load_html, HtmlInput};
use crate::xpath::XPath;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

pub static URL_STORE: LazyLock<Arc<Mutex<UrlStore>>> = LazyLock::new(|| Arc::new(Mutex::new(UrlStore::new(false, None, false, true))));

pub type Store = Arc<Mutex<UrlStore>>;

pub fn lock(store: &Store) -> MutexGuard<'_, UrlStore> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}

pub const ROBOTS_TXT_URL: &str = "/robots.txt";
pub const MAX_SEEN_URLS: usize = 10;
pub const MAX_KNOWN_URLS: usize = 100_000;

pub static REFRESH_CONTENT_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::with_flags(r"[^;,]*[;,]\s*(?:url\s*=\s*)?(.*)", crate::pyre::I).unwrap());
static URL_BLACKLIST_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://|/+$").unwrap());

/// CrawlParameters
#[derive(Clone)]
pub struct CrawlParameters {
    pub start: String,
    pub base: String,
    pub reference: String,
    pub lang: Option<String>,
    pub config: Config,
    pub rules: Option<RobotFileParser>,
    pub i: usize,
    pub known_num: usize,
    pub is_on: bool,
    pub prune_xpath: Option<Vec<String>>,
    pub blacklist: std::collections::HashSet<String>,
}

impl CrawlParameters {
    pub fn new(
        start: &str,
        lang: Option<&str>,
        rules: Option<RobotFileParser>,
        prune_xpath: Option<Vec<String>>,
        config: &Config,
        blacklist: Option<&[String]>,
    ) -> Result<Self> {
        let base = get_base_url(start);
        if base.is_empty() {
            return Err(Error::value(format!("cannot start crawl: {}", start)));
        }
        let path = urlsplit(start)?.path;
        let reference = format!("{}{}", base, path.rsplit_once('/').map_or(path.as_str(), |(a, _)| a));
        let rules = match rules {
            Some(r) => Some(r),
            None => get_rules(&base, config),
        };
        Ok(CrawlParameters {
            start: start.to_string(),
            base,
            reference,
            lang: lang.map(|s| s.to_string()),
            config: config.clone(),
            rules,
            i: 0,
            known_num: 0,
            is_on: true,
            prune_xpath,
            blacklist: blacklist.unwrap_or(&[]).iter().map(|b| URL_BLACKLIST_REGEX.sub("", b, 0)).collect(),
        })
    }

    fn is_within_reference(&self, link: &str) -> bool {
        let (candidate, reference) = match (urlsplit(link), urlsplit(&self.reference)) {
            (Ok(c), Ok(r)) => (c, r),
            _ => return false,
        };
        pystr::lower(&candidate.scheme) == pystr::lower(&reference.scheme)
            && pystr::lower(&candidate.netloc) == pystr::lower(&reference.netloc)
            && (candidate.path == reference.path || candidate.path.starts_with(&format!("{}/", reference.path)))
    }

    pub fn update_metadata(&mut self, store: &UrlStore) {
        self.is_on = store.is_known_domain(&self.base) && !store.is_exhausted_domain(&self.base);
        self.known_num = store.find_known_urls(&self.base).len();
    }

    pub fn filter_list(&self, todo: Option<&[String]>) -> Vec<String> {
        match todo {
            None => vec![],
            Some(t) => t.iter().filter(|u| **u != self.start && self.is_within_reference(u)).cloned().collect(),
        }
    }

    pub fn is_valid_link(&self, link: &str) -> bool {
        self.rules.as_ref().map_or(true, |r| r.can_fetch(USER_AGENT, link))
            && self.is_within_reference(link)
            && !is_not_crawlable(link)
            && !self.blacklist.contains(&URL_BLACKLIST_REGEX.sub("", link, 0))
    }
}

fn sleep_secs(t: f64) {
    if t > 0.0 && t.is_finite() {
        std::thread::sleep(std::time::Duration::from_secs_f64(t));
    }
}

/// refresh_detection(htmlstring, homepage, config, rules, crawl_delay):
/// (None, None) for a failed redirect
pub fn refresh_detection(
    htmlstring: &str,
    homepage: &str,
    config: &Config,
    rules: Option<&RobotFileParser>,
    crawl_delay: f64,
) -> (Option<String>, Option<String>) {
    let _scope = crate::dom::ArenaScope::new();
    let unchanged = (Some(htmlstring.to_string()), Some(homepage.to_string()));
    if !pystr::lower(htmlstring).contains("refresh") {
        return unchanged;
    }
    let tree = match load_html(HtmlInput::Str(htmlstring), None) {
        Ok(Some(t)) => t,
        _ => return unchanged,
    };
    let mut result = String::new();
    for e in crate::xpath::xpath_nodes(tree, "//meta[not(ancestor::noscript)]").unwrap_or_default() {
        if pystr::lower(&e.get_or_empty("http-equiv")) == "refresh" {
            result = e.get_or_empty("content");
            break;
        }
    }
    let url2 = match REFRESH_CONTENT_REGEX.match_(&result) {
        Some(m) => pystr::strip(pystr::strip_chars(pystr::strip(m.group(1).unwrap_or("")), "'\"")).to_string(),
        None => String::new(),
    };
    if url2.is_empty() || pystr::lower(&url2).starts_with("javascript:") {
        crate::pylog!(INFO, "spider", "no redirect found: %s", homepage);
        return unchanged;
    }
    let url2 = match urljoin(homepage, &url2) {
        Ok(u) => u,
        Err(_) => return unchanged,
    };
    if pystr::rstrip_chars(&url2, "/") == pystr::rstrip_chars(homepage, "/") {
        crate::pylog!(INFO, "spider", "refresh to the same page, skipping: %s", &url2);
        return unchanged;
    }
    if is_disallowed_by_robots(rules, homepage, &url2) {
        crate::pylog!(INFO, "spider", "refresh target disallowed by robots.txt: %s", &url2);
        return unchanged;
    }
    sleep_secs(crawl_delay);
    let response = match fetch_response(&url2, false, false, config) {
        Some(r) if r.data.as_ref().map_or(false, |d| !d.is_empty()) && r.status == 200 => r,
        _ => {
            crate::pylog!(WARNING, "spider", "failed redirect: %s", &url2);
            return (None, None);
        }
    };
    if is_disallowed_by_robots(rules, homepage, &response.url) {
        crate::pylog!(INFO, "spider", "refresh target redirected to a path disallowed by robots.txt: %s", &response.url);
        return unchanged;
    }
    crate::pylog!(INFO, "spider", "successful redirect: %s", &response.url);
    (Some(decode_file_bytes(response.data.as_ref().unwrap(), None)), Some(response.url))
}

/// probe_alternative_homepage(homepage, config, rules, crawl_delay)
pub fn probe_alternative_homepage(
    homepage: &str,
    config: &Config,
    rules: Option<&RobotFileParser>,
    crawl_delay: f64,
) -> (Option<String>, Option<String>, Option<String>) {
    let response = match fetch_response(homepage, false, false, config) {
        Some(r) if r.data.as_ref().map_or(false, |d| !d.is_empty()) && r.status == 200 => r,
        _ => return (None, None, None),
    };
    let mut homepage = homepage.to_string();
    if response.url != homepage {
        if is_disallowed_by_robots(rules, &homepage, &response.url) {
            crate::pylog!(INFO, "spider", "homepage redirected to a path disallowed by robots.txt: %s", &response.url);
            return (None, None, None);
        }
        crate::pylog!(INFO, "spider", "followed homepage redirect: %s", &response.url);
        homepage = response.url.clone();
    }
    let htmlstring = decode_file_bytes(response.data.as_ref().unwrap(), None);
    let (new_htmlstring, new_homepage) = refresh_detection(&htmlstring, &homepage, config, rules, crawl_delay);
    match new_homepage {
        None => (None, None, None),
        Some(h) => {
            let base = get_base_url(&h);
            (new_htmlstring, Some(h), Some(base))
        }
    }
}

/// is_same_site(base_url, new_base_url)
pub fn is_same_site(base_url: &str, new_base_url: &str) -> bool {
    let a = pystr::lower(base_url);
    let b = pystr::lower(new_base_url);
    let (scheme, host) = a.split_once("://").unwrap_or((a.as_str(), ""));
    let (new_scheme, new_host) = b.split_once("://").unwrap_or((b.as_str(), ""));
    host.strip_prefix("www.").unwrap_or(host) == new_host.strip_prefix("www.").unwrap_or(new_host)
        && (scheme == new_scheme || (scheme == "http" && new_scheme == "https"))
}

/// is_disallowed_by_robots(rules, reference, url)
pub fn is_disallowed_by_robots(rules: Option<&RobotFileParser>, reference: &str, url: &str) -> bool {
    match rules {
        None => false,
        Some(r) => is_same_site(&get_base_url(reference), &get_base_url(url)) && !r.can_fetch(USER_AGENT, url),
    }
}

/// parse_robots(robots_url, data)
pub fn parse_robots(robots_url: &str, data: &str) -> Option<RobotFileParser> {
    let mut rules = RobotFileParser::new("");
    rules.set_url(robots_url);
    let lines = pystr::splitlines(data);
    match rules.parse(&lines) {
        Ok(()) => Some(rules),
        Err(e) => {
            crate::pylog!(ERROR, "spider", "cannot read robots.txt: %s", e.to_string());
            None
        }
    }
}

/// get_rules(base_url, config)
pub fn get_rules(base_url: &str, config: &Config) -> Option<RobotFileParser> {
    let robots_url = format!("{}{}", base_url, ROBOTS_TXT_URL);
    let data = fetch_url(&robots_url, false, Some(config), None)?;
    if data.is_empty() {
        return None;
    }
    parse_robots(&robots_url, &data)
}

/// is_target_language(htmlstring, language): baseline text classified by the language detector;
/// true when the check is bypassed (no detector, no language, or one it cannot return)
pub fn is_target_language(htmlstring: &str, language: Option<&str>) -> bool {
    let Some(language) = language.filter(|l| !l.is_empty()) else { return true };
    if htmlstring.is_empty() || !crate::utils::langid_flag() {
        return true;
    }
    if !crate::utils::detectable_languages().is_some_and(|a| a.contains(language)) {
        return true;
    }
    let _scope = crate::dom::ArenaScope::new();
    let text = match crate::baseline::baseline(HtmlInput::Str(htmlstring)) {
        Ok((_, text, _)) => text,
        Err(_) => return true,
    };
    crate::utils::language_classifier(&text, "").as_deref() == Some(language)
}

/// is_still_navigation(todo)
pub fn is_still_navigation(todo: &[String]) -> bool {
    todo.iter().any(|u| is_navigation_page(u))
}

/// process_links(htmlstring, params, url)
pub fn process_links(store: &Store, htmlstring: &str, params: &CrawlParameters, url: Option<&str>) -> Result<()> {
    let _scope = crate::dom::ArenaScope::new();
    if !is_target_language(htmlstring, params.lang.as_deref()) {
        return Ok(());
    }
    let mut htmlstring = htmlstring.to_string();
    if let Some(xpaths) = params.prune_xpath.as_ref().filter(|x| !x.is_empty()) {
        if !htmlstring.is_empty() {
            if let Some(tree) = load_html(HtmlInput::Str(&htmlstring), None)? {
                let compiled: Vec<XPath> = xpaths.iter().map(|x| XPath::new(x)).collect();
                let refs: Vec<&XPath> = compiled.iter().collect();
                let tree = prune_unwanted_nodes(tree, &refs, false)?;
                htmlstring = tree.tostring(Method::Xml, Some("ASCII"), false, true);
            }
        }
    }
    let base = url.filter(|u| !u.is_empty()).unwrap_or(&params.base);
    let candidates = extract_links(&htmlstring, Some(base), false, false, params.lang.as_deref(), false, true, true, false, None);
    let mut links = Vec::new();
    let mut links_priority = Vec::new();
    for link in candidates {
        let link = link.split('#').next().unwrap_or("").to_string();
        if !params.is_valid_link(&link) {
            continue;
        }
        if is_navigation_page(&link) {
            links_priority.push(link);
        } else {
            links.push(link);
        }
    }
    lock(store).add_urls(Some(&links), Some(&links_priority), false);
    Ok(())
}

/// process_response(response, params)
pub fn process_response(store: &Store, response: Option<&Response>, params: &CrawlParameters) -> Result<()> {
    let response = match response {
        Some(r) if r.data.as_ref().map_or(false, |d| !d.is_empty()) => r,
        _ => return Ok(()),
    };
    lock(store).add_urls(Some(&[response.url.clone()]), None, true);
    if response.status != 200 {
        return Ok(());
    }
    let final_base = get_base_url(&response.url);
    if !is_same_site(&params.base, &final_base) {
        return Ok(());
    }
    if is_disallowed_by_robots(params.rules.as_ref(), &params.base, &response.url) {
        crate::pylog!(INFO, "spider", "redirected to a path disallowed by robots.txt: %s", &response.url);
        return Ok(());
    }
    let url = if final_base == params.base { response.url.clone() } else { params.base.clone() };
    process_links(store, &decode_file_bytes(response.data.as_ref().unwrap(), None), params, Some(&url))
}

/// get_crawl_delay(params)
pub fn get_crawl_delay(store: &Store, params: &CrawlParameters) -> f64 {
    let default = params.config.getfloat("DEFAULT", "SLEEP_TIME").unwrap_or(5.0);
    lock(store).get_crawl_delay(&params.base, default)
}

/// init_crawl(start, lang, rules, todo, known, prune_xpath, config, blacklist)
#[allow(clippy::too_many_arguments)]
pub fn init_crawl(
    store: &Store,
    start: &str,
    lang: Option<&str>,
    rules: Option<RobotFileParser>,
    todo: Option<&[String]>,
    known: Option<&[String]>,
    prune_xpath: Option<Vec<String>>,
    config: &Config,
    blacklist: Option<&[String]>,
) -> Result<CrawlParameters> {
    let mut start = start.to_string();
    if let Some(t) = todo.filter(|t| !t.is_empty()) {
        let base = get_base_url(&start);
        let todo_base = get_base_url(&t[0]);
        if !todo_base.is_empty() && todo_base != base && is_same_site(&base, &todo_base) {
            start = start.replacen(&base, &todo_base, 1);
        }
    }
    let rules_given = rules.is_some();
    let mut params = CrawlParameters::new(&start, lang, rules, prune_xpath, config, blacklist)?;
    let pending: std::collections::HashSet<&String> = todo.unwrap_or(&[]).iter().collect();
    let known_filtered: Vec<String> = known.unwrap_or(&[]).iter().filter(|u| !pending.contains(u)).cloned().collect();
    {
        let mut store = lock(store);
        store.add_urls(Some(&known_filtered), None, true);
        store.add_urls(Some(&params.filter_list(todo)), None, false);
        store.store_rules(&params.base, params.rules.clone());
    }
    if !rules_given {
        sleep_secs(get_crawl_delay(store, &params));
    }
    if todo.map_or(true, |t| t.is_empty()) {
        lock(store).add_urls(Some(&[params.start.clone()]), None, false);
        params = crawl_page(store, params, true)?;
    } else {
        let store = lock(store);
        params.update_metadata(&store);
    }
    Ok(params)
}

/// crawl_page(params, initial)
pub fn crawl_page(store: &Store, mut params: CrawlParameters, initial: bool) -> Result<CrawlParameters> {
    let url = lock(store).get_url(&params.base, true);
    let url = match url {
        Some(u) if !u.is_empty() && params.rules.as_ref().map_or(true, |r| r.can_fetch(USER_AGENT, &u)) => u,
        _ => {
            let store = lock(store);
            params.update_metadata(&store);
            return Ok(params);
        }
    };
    if initial {
        let delay = get_crawl_delay(store, &params);
        let (htmlstring, homepage, new_base_url) = probe_alternative_homepage(&url, &params.config, params.rules.as_ref(), delay);
        if let (Some(htmlstring), Some(homepage), Some(new_base_url)) = (
            htmlstring.filter(|h| !h.is_empty()),
            homepage.filter(|h| !h.is_empty()),
            new_base_url.filter(|b| !b.is_empty()),
        ) {
            params.i += 1;
            lock(store).add_urls(Some(&[homepage.clone()]), None, true);
            if is_same_site(&params.base, &new_base_url) {
                params.reference = params.reference.replacen(&params.base, &new_base_url, 1);
                params.base = new_base_url;
                lock(store).store_rules(&params.base, params.rules.clone());
                process_links(store, &htmlstring, &params, Some(&homepage))?;
            }
        }
    } else {
        params.i += 1;
        let response = fetch_response(&url, false, false, &params.config);
        process_response(store, response.as_ref(), &params)?;
    }
    {
        let store = lock(store);
        params.update_metadata(&store);
    }
    Ok(params)
}

/// focused_crawler(homepage, max_seen_urls, max_known_urls, todo, known_links, lang, config, rules, prune_xpath)
#[allow(clippy::too_many_arguments)]
pub fn focused_crawler(
    homepage: &str,
    max_seen_urls: usize,
    max_known_urls: usize,
    todo: Option<&[String]>,
    known_links: Option<&[String]>,
    lang: Option<&str>,
    config: &Config,
    rules: Option<RobotFileParser>,
    prune_xpath: Option<Vec<String>>,
) -> Result<(Vec<String>, Vec<String>)> {
    focused_crawler_in(&URL_STORE, homepage, max_seen_urls, max_known_urls, todo, known_links, lang, config, rules, prune_xpath)
}

/// focused_crawler with an explicit store (spider.URL_STORE may be replaced, e.g. by the CLI)
#[allow(clippy::too_many_arguments)]
pub fn focused_crawler_in(
    store: &Store,
    homepage: &str,
    max_seen_urls: usize,
    max_known_urls: usize,
    todo: Option<&[String]>,
    known_links: Option<&[String]>,
    lang: Option<&str>,
    config: &Config,
    rules: Option<RobotFileParser>,
    prune_xpath: Option<Vec<String>>,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut params = init_crawl(store, homepage, lang, rules, todo, known_links, prune_xpath, config, None)?;
    let sleep_time = get_crawl_delay(store, &params);
    let mut fetched = 0usize;
    while params.is_on && params.i < max_seen_urls && params.known_num < max_known_urls {
        if params.i > fetched {
            sleep_secs(sleep_time);
            fetched = params.i;
        }
        params = crawl_page(store, params, false)?;
    }
    let store = lock(store);
    let mut todo_out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for u in store.find_unvisited_urls(&params.base) {
        if seen.insert(u.clone()) {
            todo_out.push(u);
        }
    }
    let mut known_out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for u in store.find_known_urls(&params.base) {
        if seen.insert(u.clone()) {
            known_out.push(u);
        }
    }
    Ok((todo_out, known_out))
}
