//! courlan.urlstore (UrlStore), courlan.sampling, courlan.core.filter_links and a port of
//! CPython's urllib.robotparser.RobotFileParser.

use crate::courlan::{self, get_base_url, is_navigation_page, is_not_crawlable, lang_filter, normalize_and_split, validate_url};
use crate::errors::{Error, Result};
use crate::pystr;
use crate::urlparse::{self, ParseResult};
use indexmap::IndexMap;
use std::sync::RwLock;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

// --- urllib.robotparser ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct RuleLine {
    pub path: String,
    pub allowance: bool,
}

impl RuleLine {
    fn new(path: &str, allowance: bool) -> RuleLine {
        let allowance = if path.is_empty() && !allowance { true } else { allowance };
        let p = urlparse::urlparse(path).map(|p| urlparse::urlunparse(&p)).unwrap_or_else(|_| path.to_string());
        RuleLine { path: urlparse::quote(&p, "/"), allowance }
    }

    fn applies_to(&self, filename: &str) -> bool {
        self.path == "*" || filename.starts_with(&self.path)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub useragents: Vec<String>,
    pub rulelines: Vec<RuleLine>,
    pub delay: Option<i64>,
    pub req_rate: Option<(i64, i64)>,
}

impl Entry {
    fn applies_to(&self, useragent: &str) -> bool {
        let ua = pystr::lower(useragent.split('/').next().unwrap_or(""));
        for agent in &self.useragents {
            if agent == "*" {
                return true;
            }
            if ua.contains(&pystr::lower(agent)) {
                return true;
            }
        }
        false
    }

    fn allowance(&self, filename: &str) -> bool {
        for line in &self.rulelines {
            if line.applies_to(filename) {
                return line.allowance;
            }
        }
        true
    }
}

/// urllib.robotparser.RobotFileParser
#[derive(Clone, Debug, Default)]
pub struct RobotFileParser {
    pub entries: Vec<Entry>,
    pub sitemaps: Vec<String>,
    pub default_entry: Option<Entry>,
    pub disallow_all: bool,
    pub allow_all: bool,
    pub url: String,
    pub host: String,
    pub path: String,
    pub last_checked: f64,
}

impl RobotFileParser {
    pub fn new(url: &str) -> RobotFileParser {
        let mut r = RobotFileParser::default();
        r.set_url(url);
        r
    }

    pub fn set_url(&mut self, url: &str) {
        self.url = url.to_string();
        let p = urlparse::urlparse(url).unwrap_or_default();
        self.host = p.netloc.clone();
        self.path = p.path.clone();
    }

    pub fn mtime(&self) -> f64 {
        self.last_checked
    }

    pub fn modified(&mut self) {
        self.last_checked = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    }

    fn add_entry(&mut self, entry: Entry) {
        if entry.useragents.iter().any(|a| a == "*") {
            if self.default_entry.is_none() {
                self.default_entry = Some(entry);
            }
        } else {
            self.entries.push(entry);
        }
    }

    /// RobotFileParser.parse(lines)
    pub fn parse(&mut self, lines: &[&str]) -> Result<()> {
        let mut state = 0;
        let mut entry = Entry::default();
        self.modified();
        for raw in lines {
            if raw.is_empty() {
                if state == 1 {
                    entry = Entry::default();
                    state = 0;
                } else if state == 2 {
                    self.add_entry(std::mem::take(&mut entry));
                    state = 0;
                }
            }
            let mut line: &str = raw;
            if let Some(i) = line.find('#') {
                line = &line[..i];
            }
            let line = pystr::strip(line);
            if line.is_empty() {
                continue;
            }
            let mut parts = line.splitn(2, ':');
            let (k, v) = match (parts.next(), parts.next()) {
                (Some(k), Some(v)) => (k, v),
                _ => continue,
            };
            let key = pystr::lower(pystr::strip(k));
            let value = urlparse::unquote(pystr::strip(v));
            match key.as_str() {
                "user-agent" => {
                    if state == 2 {
                        self.add_entry(std::mem::take(&mut entry));
                    }
                    entry.useragents.push(value);
                    state = 1;
                }
                "disallow" => {
                    if state != 0 {
                        entry.rulelines.push(RuleLine::new(&value, false));
                        state = 2;
                    }
                }
                "allow" => {
                    if state != 0 {
                        entry.rulelines.push(RuleLine::new(&value, true));
                        state = 2;
                    }
                }
                "crawl-delay" => {
                    if state != 0 {
                        if pystr::isdigit(pystr::strip(&value)) {
                            entry.delay = Some(pystr::py_int(&value).ok_or_else(|| Error::value(format!("invalid literal for int() with base 10: {:?}", value)))?);
                        }
                        state = 2;
                    }
                }
                "request-rate" => {
                    if state != 0 {
                        let numbers: Vec<&str> = value.split('/').collect();
                        if numbers.len() == 2 && pystr::isdigit(pystr::strip(numbers[0])) && pystr::isdigit(pystr::strip(numbers[1])) {
                            let a = pystr::py_int(numbers[0]).ok_or_else(|| Error::value("invalid literal for int()"))?;
                            let b = pystr::py_int(numbers[1]).ok_or_else(|| Error::value("invalid literal for int()"))?;
                            entry.req_rate = Some((a, b));
                        }
                        state = 2;
                    }
                }
                "sitemap" => self.sitemaps.push(value),
                _ => {}
            }
        }
        if state == 2 {
            self.add_entry(entry);
        }
        Ok(())
    }

    /// RobotFileParser.can_fetch(useragent, url)
    pub fn can_fetch(&self, useragent: &str, url: &str) -> bool {
        if self.disallow_all {
            return false;
        }
        if self.allow_all {
            return true;
        }
        if self.last_checked == 0.0 {
            return false;
        }
        let parsed = urlparse::urlparse(&urlparse::unquote(url)).unwrap_or_default();
        let u = urlparse::urlunparse(&ParseResult {
            scheme: String::new(),
            netloc: String::new(),
            path: parsed.path.clone(),
            params: parsed.params.clone(),
            query: parsed.query.clone(),
            fragment: parsed.fragment.clone(),
        });
        let mut u = urlparse::quote(&u, "/");
        if u.is_empty() {
            u = "/".into();
        }
        for entry in &self.entries {
            if entry.applies_to(useragent) {
                return entry.allowance(&u);
            }
        }
        if let Some(d) = &self.default_entry {
            return d.allowance(&u);
        }
        true
    }

    /// RobotFileParser.crawl_delay(useragent)
    pub fn crawl_delay(&self, useragent: &str) -> Option<i64> {
        if self.mtime() == 0.0 {
            return None;
        }
        for entry in &self.entries {
            if entry.applies_to(useragent) {
                return entry.delay;
            }
        }
        self.default_entry.as_ref().and_then(|d| d.delay)
    }

    pub fn request_rate(&self, useragent: &str) -> Option<(i64, i64)> {
        if self.mtime() == 0.0 {
            return None;
        }
        for entry in &self.entries {
            if entry.applies_to(useragent) {
                return entry.req_rate;
            }
        }
        self.default_entry.as_ref().and_then(|d| d.req_rate)
    }

    pub fn site_maps(&self) -> Option<Vec<String>> {
        if self.sitemaps.is_empty() {
            None
        } else {
            Some(self.sitemaps.clone())
        }
    }
}

// --- courlan.core.filter_links ---------------------------------------------------------------------

/// filter_links(htmlstring, url, lang, rules, external, strict, with_nav) -> (links, priority links)
pub fn filter_links(
    htmlstring: &str,
    url: Option<&str>,
    lang: Option<&str>,
    rules: Option<&RobotFileParser>,
    external: bool,
    strict: bool,
    with_nav: bool,
) -> (Vec<String>, Vec<String>) {
    let mut links = Vec::new();
    let mut priority = Vec::new();
    for link in courlan::extract_links(htmlstring, url, external, false, lang, strict, true, with_nav, false, None) {
        if is_not_crawlable(&link) || rules.map_or(false, |r| !r.can_fetch("*", &link)) {
            continue;
        }
        if is_navigation_page(&link) {
            priority.push(link);
        } else {
            links.push(link);
        }
    }
    (links, priority)
}

// --- courlan.urlstore ----------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    AllVisited,
    Busted,
}

#[derive(Debug)]
struct UrlPathTuple {
    urlpath: String,
    visited: bool,
}

type Tuple = Arc<RwLock<UrlPathTuple>>;

#[derive(Debug)]
struct DomainEntry {
    count: i64,
    cursor: usize,
    rules: Option<RobotFileParser>,
    state: State,
    /// datetime.now() in microseconds (naive local time)
    timestamp: Option<i64>,
    total: usize,
    tuples: VecDeque<Tuple>,
    /// path -> tuple (shared with the deque)
    index: HashMap<String, Tuple>,
}

impl DomainEntry {
    fn new(state: State) -> DomainEntry {
        DomainEntry { count: 0, cursor: 0, rules: None, state, timestamp: None, total: 0, tuples: VecDeque::new(), index: HashMap::new() }
    }
}

fn now_micros() -> i64 {
    let n = chrono::Local::now().naive_local();
    n.and_utc().timestamp_micros()
}

/// timedelta(0, seconds) rounded to microseconds (round half even)
fn secs_to_micros(secs: f64) -> i64 {
    let x = secs * 1_000_000.0;
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        // half-even
        let t = x.trunc();
        if (t as i64) % 2 == 0 {
            t as i64
        } else {
            r as i64
        }
    } else {
        r as i64
    }
}

fn swap_scheme(url: &str) -> String {
    if url.starts_with("https") {
        format!("http{}", &url[5..])
    } else {
        format!("https{}", url.get(4..).unwrap_or(""))
    }
}

fn slash_variant(url: &str) -> String {
    if url.ends_with('/') {
        url.trim_end_matches('/').to_string()
    } else {
        format!("{}/", url)
    }
}

fn lookup(path: &str, index: &HashMap<String, Tuple>) -> Option<Tuple> {
    index.get(path).cloned().or_else(|| if path.is_empty() { None } else { index.get(&slash_variant(path)).cloned() })
}

fn first_unvisited(urls: &VecDeque<Tuple>, start: usize) -> usize {
    (start..urls.len()).find(|&i| !urls[i].read().unwrap().visited).unwrap_or(urls.len())
}

/// _dedup_extend
fn dedup_extend(entry: &mut DomainEntry, tuples: Vec<(String, bool)>, left: bool) -> usize {
    let mut new: Vec<Tuple> = Vec::new();
    for (path, visited) in tuples {
        match lookup(&path, &entry.index) {
            None => {
                let t = Arc::new(RwLock::new(UrlPathTuple { urlpath: path.clone(), visited }));
                entry.index.insert(path, t.clone());
                new.push(t);
            }
            Some(known) => {
                if visited {
                    known.write().unwrap().visited = true;
                }
            }
        }
    }
    let n = new.len();
    if left {
        for t in new.into_iter().rev() {
            entry.tuples.push_front(t);
        }
    } else {
        entry.tuples.extend(new);
    }
    n
}

/// _host_key(domain)
fn host_key(domain: &str) -> String {
    let parsed = courlan::parse_url(domain);
    if parsed.netloc.is_empty() {
        return domain.to_string();
    }
    // str(int(port)) fails beyond 4300 digits: no key then
    let (_, _, hostport) = urlparse::rpartition(&parsed.netloc, "@");
    let (_, _, port) = courlan::split_port_hosts(&pystr::lower(hostport));
    if port.len() > 4300 {
        return domain.to_string();
    }
    let (scheme, _, hp) = courlan::normalize_netloc_parts(&parsed);
    format!("{}://{}", scheme, hp)
}

/// courlan.UrlStore
#[derive(Debug)]
pub struct UrlStore {
    pub compressed: bool,
    pub done: bool,
    pub language: Option<String>,
    pub strict: bool,
    pub trailing_slash: bool,
    urldict: IndexMap<String, DomainEntry>,
    offset: usize,
}

impl UrlStore {
    pub fn new(compressed: bool, language: Option<&str>, strict: bool, trailing_slash: bool) -> UrlStore {
        UrlStore {
            compressed,
            done: false,
            language: language.map(|s| s.to_string()),
            strict,
            trailing_slash,
            urldict: IndexMap::new(),
            offset: 0,
        }
    }

    fn split(&self, url: &str) -> Option<(String, String, String)> {
        let (_, parsed) = validate_url(Some(url));
        let parsed = parsed?;
        normalize_and_split(&parsed, self.strict, self.language.as_deref(), self.trailing_slash).ok()
    }

    fn buffer_urls(&self, data: &[String], visited: bool) -> IndexMap<String, Vec<(String, bool)>> {
        let mut seen = std::collections::HashSet::new();
        let mut inputdict: IndexMap<String, Vec<(String, bool)>> = IndexMap::new();
        for url in data {
            if !seen.insert(url.clone()) {
                continue;
            }
            let split = self.split(url);
            let keep = match &split {
                None => false,
                Some(s) => self.language.is_none() || lang_filter(&s.0, self.language.as_deref(), self.strict, self.trailing_slash),
            };
            if !keep {
                continue;
            }
            let s = split.unwrap();
            inputdict.entry(s.1).or_default().push((s.2, visited));
        }
        inputdict
    }

    fn find(&self, key: &str) -> Option<String> {
        if self.urldict.contains_key(key) {
            return Some(key.to_string());
        }
        if key.starts_with("http://") || key.starts_with("https://") {
            let twin = swap_scheme(key);
            if self.urldict.contains_key(&twin) {
                return Some(twin);
            }
        }
        None
    }

    fn bust(entry: &mut DomainEntry) {
        *entry = DomainEntry::new(State::Busted);
    }

    fn update(&mut self, key: &str) {
        let entry = self.urldict.get_mut(key).unwrap();
        if entry.state == State::Busted {
            return;
        }
        entry.total = entry.tuples.len();
        entry.cursor = first_unvisited(&entry.tuples, entry.cursor);
        if entry.cursor < entry.tuples.len() {
            entry.state = State::Open;
            self.done = false;
        } else {
            entry.state = State::AllVisited;
        }
    }

    fn set_done(&mut self) {
        if !self.done && self.urldict.values().all(|v| v.state != State::Open) {
            self.done = true;
        }
    }

    fn merge_entries(&mut self, target: &str, source: &str) {
        let busted = self.urldict[target].state == State::Busted || self.urldict[source].state == State::Busted;
        if busted {
            Self::bust(self.urldict.get_mut(target).unwrap());
            Self::bust(self.urldict.get_mut(source).unwrap());
            return;
        }
        let (src_tuples, src_count, src_rules, src_ts) = {
            let src = &self.urldict[source];
            let tuples: Vec<(String, bool)> = src.tuples.iter().map(|t| {
                let t = t.read().unwrap();
                (t.urlpath.clone(), t.visited)
            }).collect();
            (tuples, src.count, src.rules.clone(), src.timestamp)
        };
        let tgt = self.urldict.get_mut(target).unwrap();
        dedup_extend(tgt, src_tuples, false);
        tgt.count += src_count;
        if tgt.rules.is_none() {
            tgt.rules = src_rules;
        }
        if let Some(s) = src_ts {
            if tgt.timestamp.map_or(true, |t| s > t) {
                tgt.timestamp = Some(s);
            }
        }
        self.update(target);
    }

    fn merge_twin(&mut self, domain: &str) -> String {
        if !(domain.starts_with("http://") || domain.starts_with("https://")) {
            return domain.to_string();
        }
        let https_key = if domain.starts_with("https://") { domain.to_string() } else { swap_scheme(domain) };
        let http_key = swap_scheme(&https_key);
        if self.urldict.contains_key(&https_key) {
            if self.urldict.contains_key(&http_key) {
                self.merge_entries(&https_key, &http_key);
                self.urldict.shift_remove(&http_key);
            }
            return https_key;
        }
        if domain == https_key && self.urldict.contains_key(&http_key) {
            let e = self.urldict.shift_remove(&http_key).unwrap();
            self.urldict.insert(https_key.clone(), e);
            return https_key;
        }
        domain.to_string()
    }

    fn store_urls(&mut self, domain: &str, tuples: Vec<(String, bool)>, left: bool) {
        let domain = self.merge_twin(domain);
        if !self.urldict.contains_key(&domain) {
            self.urldict.insert(domain.clone(), DomainEntry::new(State::Open));
        }
        let entry = self.urldict.get_mut(&domain).unwrap();
        if entry.state == State::Busted {
            return;
        }
        let added = dedup_extend(entry, tuples, left);
        if left && added > 0 {
            entry.cursor = 0;
        }
        self.update(&domain);
    }

    fn search_urls(&self, urls: &[String], visited: bool) -> Vec<String> {
        let mut remaining = Vec::new();
        // {url: split for url in urls}: duplicates collapse to the first position
        let mut seen = std::collections::HashSet::new();
        for url in urls {
            if !seen.insert(url.as_str()) {
                continue;
            }
            if let Some(split) = self.split(url) {
                if let Some(key) = self.find(&split.1) {
                    let entry = &self.urldict[&key];
                    if let Some(known) = lookup(&split.2, &entry.index) {
                        if !visited || known.read().unwrap().visited {
                            continue;
                        }
                    }
                }
            }
            remaining.push(url.clone());
        }
        remaining
    }

    // ADDITIONS AND DELETIONS

    pub fn add_urls(&mut self, urls: Option<&[String]>, appendleft: Option<&[String]>, visited: bool) {
        let right = urls.map(|u| self.buffer_urls(u, visited)).unwrap_or_default();
        let left = appendleft.map(|u| self.buffer_urls(u, visited)).unwrap_or_default();
        for (host, t) in right {
            self.store_urls(&host, t, false);
        }
        for (host, t) in left {
            self.store_urls(&host, t, true);
        }
    }

    pub fn add_from_html(&mut self, htmlstring: &str, url: &str, external: bool, lang: Option<&str>, with_nav: bool) {
        let base_url = get_base_url(url);
        let rules = self.get_rules(&base_url);
        let language = lang.map(|s| s.to_string()).or_else(|| self.language.clone());
        let (links, priority) = filter_links(htmlstring, Some(url), language.as_deref(), rules.as_ref(), external, self.strict, with_nav);
        self.add_urls(Some(&links), Some(&priority), false);
    }

    pub fn discard(&mut self, domains: &[String]) {
        for d in domains {
            let key = self.merge_twin(&host_key(d));
            let e = self.urldict.entry(key).or_insert_with(|| DomainEntry::new(State::Open));
            Self::bust(e);
        }
        self.set_done();
    }

    pub fn reset(&mut self) {
        self.urldict = IndexMap::new();
    }

    // DOMAINS

    /// The domain entries (courlan's urldict): (domain, count, cursor, rules, state 1-3,
    /// timestamp in microseconds, total, [(path, visited)])
    #[allow(clippy::type_complexity)]
    pub fn domain_entries(&self) -> Vec<(String, i64, usize, Option<RobotFileParser>, u8, Option<i64>, usize, Vec<(String, bool)>)> {
        self.urldict
            .iter()
            .map(|(d, e)| {
                let state = match e.state {
                    State::Open => 1,
                    State::AllVisited => 2,
                    State::Busted => 3,
                };
                let tuples = e.tuples.iter().map(|t| {
                    let t = t.read().unwrap();
                    (t.urlpath.clone(), t.visited)
                }).collect();
                (d.clone(), e.count, e.cursor, e.rules.clone(), state, e.timestamp, e.total, tuples)
            })
            .collect()
    }

    pub fn get_known_domains(&self) -> Vec<String> {
        self.urldict.keys().cloned().collect()
    }

    pub fn get_unvisited_domains(&self) -> Vec<String> {
        self.urldict.iter().filter(|(_, v)| v.state == State::Open).map(|(k, _)| k.clone()).collect()
    }

    pub fn is_known_domain(&self, domain: &str) -> bool {
        self.find(&host_key(domain)).is_some()
    }

    pub fn is_exhausted_domain(&self, domain: &str) -> bool {
        match self.find(&host_key(domain)) {
            Some(k) => self.urldict[&k].state != State::Open,
            None => false,
        }
    }

    pub fn unvisited_websites_number(&self) -> usize {
        self.get_unvisited_domains().len()
    }

    // URL-BASED QUERIES

    pub fn find_known_urls(&self, domain: &str) -> Vec<String> {
        match self.find(&host_key(domain)) {
            Some(k) => self.urldict[&k].tuples.iter().map(|u| format!("{}{}", k, u.read().unwrap().urlpath)).collect(),
            None => Vec::new(),
        }
    }

    pub fn find_unvisited_urls(&self, domain: &str) -> Vec<String> {
        match self.find(&host_key(domain)) {
            Some(k) => self.unvisited(&k),
            None => Vec::new(),
        }
    }

    fn unvisited(&self, key: &str) -> Vec<String> {
        let e = &self.urldict[key];
        if e.state != State::Open {
            return Vec::new();
        }
        e.tuples.iter().filter(|u| !u.read().unwrap().visited).map(|u| format!("{}{}", key, u.read().unwrap().urlpath)).collect()
    }

    pub fn filter_unknown_urls(&self, urls: &[String]) -> Vec<String> {
        self.search_urls(urls, false)
    }

    pub fn filter_unvisited_urls(&self, urls: &[String]) -> Vec<String> {
        self.search_urls(urls, true)
    }

    pub fn has_been_visited(&self, url: &str) -> bool {
        self.filter_unvisited_urls(&[url.to_string()]).is_empty()
    }

    pub fn is_known(&self, url: &str) -> bool {
        self.filter_unknown_urls(&[url.to_string()]).is_empty()
    }

    // DOWNLOADS

    pub fn get_url(&mut self, domain: &str, as_visited: bool) -> Option<String> {
        self.get_url_key(&host_key(domain), as_visited)
    }

    fn get_url_key(&mut self, key: &str, as_visited: bool) -> Option<String> {
        let stored = self.find(key)?;
        let domain = self.merge_twin(&stored);
        let state = self.urldict[&domain].state;
        if state == State::Open {
            let entry = self.urldict.get_mut(&domain).unwrap();
            let i = first_unvisited(&entry.tuples, entry.cursor);
            if i < entry.tuples.len() {
                let path = entry.tuples[i].read().unwrap().urlpath.clone();
                if as_visited {
                    entry.tuples[i].write().unwrap().visited = true;
                    entry.cursor = i + 1;
                    entry.count += 1;
                    entry.timestamp = Some(now_micros());
                    self.update(&domain);
                }
                return Some(format!("{}{}", domain, path));
            }
            entry.state = State::AllVisited;
        }
        self.set_done();
        None
    }

    fn rotated(&self) -> Vec<(usize, String)> {
        let websites: Vec<String> = self.urldict.keys().cloned().collect();
        let start = if websites.is_empty() { 0 } else { self.offset % websites.len() };
        let mut v: Vec<String> = websites[start..].to_vec();
        v.extend_from_slice(&websites[..start]);
        v.into_iter().enumerate().map(|(i, w)| (i + start, w)).collect()
    }

    pub fn get_download_urls(&mut self, time_limit: f64, max_urls: usize) -> Vec<String> {
        let mut urls = Vec::new();
        for (position, website) in self.rotated() {
            let (state, ts) = match self.urldict.get(&website) {
                None => continue,
                Some(e) => (e.state, e.timestamp),
            };
            if state != State::Open {
                continue;
            }
            let ok = match ts {
                None => true,
                Some(t) => ((now_micros() - t) as f64 / 1e6) > time_limit,
            };
            if ok {
                if let Some(url) = self.get_url_key(&website, true) {
                    urls.push(url);
                    self.offset = position + 1;
                    if urls.len() >= max_urls {
                        break;
                    }
                }
            }
        }
        self.set_done();
        urls
    }

    pub fn establish_download_schedule(&mut self, max_urls: usize, time_limit: i64) -> Vec<(f64, String)> {
        let potential: Vec<(usize, String)> = self.rotated().into_iter().filter(|(_, d)| self.urldict[d].state == State::Open).collect();
        if potential.is_empty() {
            return Vec::new();
        }
        // max_urls // len(potential) or 1
        let per_domain = match max_urls / potential.len() {
            0 => 1,
            n => n,
        };
        let mut targets: Vec<(f64, String)> = Vec::new();
        for (position, domain) in potential {
            if targets.len() >= max_urls {
                break;
            }
            let domain = self.merge_twin(&domain);
            let limit = per_domain.min(max_urls - targets.len());
            let mut urlpaths: Vec<String> = Vec::new();
            {
                let entry = self.urldict.get_mut(&domain).unwrap();
                let start = entry.cursor;
                for i in start..entry.tuples.len() {
                    if urlpaths.len() == limit {
                        break;
                    }
                    let mut t = entry.tuples[i].write().unwrap();
                    if !t.visited {
                        t.visited = true;
                        urlpaths.push(t.urlpath.clone());
                        entry.cursor = i + 1;
                    }
                }
            }
            if !urlpaths.is_empty() {
                self.offset = position + 1;
            }
            let now = now_micros();
            let entry = self.urldict.get_mut(&domain).unwrap();
            let mut schedule_secs = match entry.timestamp {
                Some(orig) if ((now - orig) as f64 / 1e6) <= time_limit as f64 => {
                    time_limit as f64 - crate::charset_normalizer::py_round((now - orig) as f64 / 1e6, 2)
                }
                _ => 0.0,
            };
            for p in &urlpaths {
                targets.push((schedule_secs, format!("{}{}", domain, p)));
                schedule_secs += time_limit as f64;
            }
            entry.count += urlpaths.len() as i64;
            entry.timestamp = Some(now + secs_to_micros(schedule_secs - time_limit as f64));
            self.update(&domain);
        }
        self.set_done();
        targets.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        targets
    }

    // CRAWLING

    pub fn store_rules(&mut self, website: &str, rules: Option<RobotFileParser>) {
        let key = host_key(website);
        let website = match self.find(&key) {
            None => key,
            Some(s) => self.merge_twin(&s),
        };
        if !self.urldict.contains_key(&website) {
            self.urldict.insert(website.clone(), DomainEntry::new(State::AllVisited));
        }
        self.urldict.get_mut(&website).unwrap().rules = rules;
    }

    pub fn get_rules(&self, website: &str) -> Option<RobotFileParser> {
        let key = self.find(&host_key(website))?;
        self.urldict[&key].rules.clone()
    }

    pub fn get_crawl_delay(&self, website: &str, default: f64) -> f64 {
        match self.get_rules(website) {
            None => default,
            Some(r) => r.crawl_delay("*").map(|d| d as f64).unwrap_or(default),
        }
    }

    // GENERAL INFO

    pub fn get_all_counts(&self) -> Vec<i64> {
        self.urldict.values().map(|v| v.count).collect()
    }

    pub fn total_url_number(&self) -> usize {
        self.urldict.values().map(|v| v.total).sum()
    }

    pub fn download_threshold_reached(&self, threshold: f64) -> bool {
        self.urldict.values().any(|v| v.count as f64 >= threshold)
    }

    pub fn dump_urls(&self) -> Vec<String> {
        self.urldict.iter().flat_map(|(d, e)| e.tuples.iter().map(move |u| format!("{}{}", d, u.read().unwrap().urlpath))).collect()
    }

    pub fn unvisited_urls(&self) -> Vec<String> {
        self.urldict.keys().flat_map(|d| self.unvisited(d)).collect()
    }

    /// print_urls lines: URL + TAB + visited
    pub fn url_lines(&self) -> Vec<String> {
        self.urldict
            .iter()
            .flat_map(|(d, e)| {
                e.tuples.iter().map(move |u| {
                    let u = u.read().unwrap();
                    format!("{}{}\t{}", d, u.urlpath, if u.visited { "True" } else { "False" })
                })
            })
            .collect()
    }

    /// paths of a domain (for sampling)
    pub fn domain_paths(&self, domain: &str) -> Vec<String> {
        self.urldict.get(domain).map(|e| e.tuples.iter().map(|u| u.read().unwrap().urlpath.clone()).collect()).unwrap_or_default()
    }
}

// --- courlan.sampling ----------------------------------------------------------------------------------

/// small PRNG for random.sample (the order of a sample is sorted anyway)
fn rng_next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// sample_urls(input_urls, samplesize, exclude_min, exclude_max, strict)
pub fn sample_urls(input_urls: &[String], samplesize: usize, exclude_min: Option<usize>, exclude_max: Option<usize>, strict: bool) -> Vec<String> {
    let mut store = UrlStore::new(true, None, strict, true);
    store.add_urls(Some(input_urls), None, false);
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1) | 1;
    let mut out = Vec::new();
    for domain in store.get_known_domains() {
        let urlpaths: Vec<String> = store.domain_paths(&domain).into_iter().filter(|p| p != "/").collect();
        if urlpaths.is_empty() || exclude_min.map_or(false, |m| urlpaths.len() < m) || exclude_max.map_or(false, |m| urlpaths.len() > m) {
            continue;
        }
        let sample: Vec<String> = if urlpaths.len() > samplesize {
            let mut idx: Vec<usize> = (0..urlpaths.len()).collect();
            for i in 0..samplesize {
                let j = i + (rng_next(&mut seed) as usize) % (idx.len() - i);
                idx.swap(i, j);
            }
            let mut s: Vec<String> = idx[..samplesize].iter().map(|&i| urlpaths[i].clone()).collect();
            s.sort();
            s
        } else {
            urlpaths
        };
        out.extend(sample.into_iter().map(|p| format!("{}{}", domain, p)));
    }
    out
}
