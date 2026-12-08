//! Port of trafilatura/downloads.py (urllib3 code path; pycurl and SOCKS proxies are not
//! installed in the reference environment) and courlan.network.redirection_test.

use crate::courlan_store::UrlStore;
use crate::http::{self, PoolCfg, Retry};
use crate::pyre::Regex;
use crate::settings::{Config, Extractor, DEFAULT_CONFIG};
use indexmap::IndexMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub const USER_AGENT: &str = "trafilatura/2.4.0 (+https://github.com/adbar/trafilatura)";
pub const FORCE_STATUS: [u16; 17] = [429, 499, 500, 502, 503, 504, 509, 520, 521, 522, 523, 524, 525, 526, 527, 530, 598];
const MAX_BACKOFF: f64 = 30.0;

static URL_BLACKLIST_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://|/+$").unwrap());

/// trafilatura.utils.Response
#[derive(Clone, Debug, Default)]
pub struct Response {
    pub data: Option<Vec<u8>>,
    pub headers: Option<IndexMap<String, String>>,
    pub html: Option<String>,
    pub status: u16,
    pub url: String,
}

impl Response {
    pub fn new(data: Vec<u8>, status: u16, url: &str) -> Response {
        Response { data: Some(data), headers: None, html: None, status, url: url.to_string() }
    }
    /// bool(response)
    pub fn truthy(&self) -> bool {
        self.data.is_some()
    }
    pub fn store_headers(&mut self, headers: &[(String, String)]) {
        let mut m = IndexMap::new();
        for (k, v) in headers {
            m.insert(k.to_lowercase(), v.clone());
        }
        self.headers = Some(m);
    }
    pub fn decode_data(&mut self, decode: bool, max_size: Option<usize>) {
        if decode {
            if let Some(d) = self.data.as_ref().filter(|d| !d.is_empty()) {
                self.html = Some(crate::utils::decode_file_bytes(d, max_size));
            }
        }
    }
}

fn cfg_int(config: &Config, key: &str) -> i64 {
    config.getint("DEFAULT", key).unwrap_or(0)
}

fn cfg_bool(config: &Config, key: &str, fallback: bool) -> bool {
    match config.get("DEFAULT", key) {
        None => fallback,
        Some(_) => config.getboolean("DEFAULT", key).unwrap_or(fallback),
    }
}

/// _ssrf_active(config) (no proxy support in the reference environment)
pub fn ssrf_active(config: &Config) -> bool {
    cfg_bool(config, "SSRF_PROTECTION", true)
}

fn random_index(n: usize) -> usize {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    (t as usize) % n.max(1)
}

/// _determine_headers(config, url)
pub fn determine_headers(config: &Config, url: Option<&str>) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = vec![("accept-encoding".into(), "gzip,deflate".into()), ("User-Agent".into(), USER_AGENT.into())];
    let agents = config.get("DEFAULT", "USER_AGENTS").unwrap_or_default();
    let agents = crate::pystr::strip(&agents).to_string();
    if !agents.is_empty() {
        let lines = crate::pystr::splitlines(&agents);
        headers[1].1 = lines[random_index(lines.len())].to_string();
    }
    let cookiefile = crate::pystr::strip(&config.get("DEFAULT", "COOKIE_FILE").unwrap_or_default()).to_string();
    if !cookiefile.is_empty() {
        if let Some(u) = url.filter(|u| !u.is_empty()) {
            let jar = crate::cookies::load_cookie_file(&cookiefile);
            let header = jar.lock().unwrap_or_else(|e| e.into_inner()).cookie_header(u);
            if let Ok(Some(c)) = header {
                headers.push(("Cookie".into(), c));
            }
        }
    } else if let Some(c) = config.get("DEFAULT", "COOKIE").filter(|c| !c.is_empty()) {
        headers.push(("Cookie".into(), c));
    }
    headers
}

fn get_retry_strategy(config: &Config) -> Retry {
    let max_redirects = cfg_int(config, "MAX_REDIRECTS");
    Retry {
        total: Some(max_redirects),
        redirect: Some(max_redirects),
        connect: Some(0),
        other: Some(0),
        read: Some(1),
        backoff_factor: cfg_int(config, "DOWNLOAD_TIMEOUT") as f64 / 2.0,
        backoff_max: MAX_BACKOFF,
        retry_after_max: MAX_BACKOFF,
        status_forcelist: FORCE_STATUS.to_vec(),
        ..Retry::default()
    }
}

enum SendError {
    SslRetry(String),
}

/// _send_urllib_request(url, no_ssl, config)
fn send_urllib_request(url: &str, no_ssl: bool, config: &Config) -> Result<Option<Response>, SendError> {
    let cfg = PoolCfg { verify: !no_ssl, ssrf: ssrf_active(config), timeout: Duration::from_secs(cfg_int(config, "DOWNLOAD_TIMEOUT").max(0) as u64) };
    let mut resp = match http::urlopen("GET", url, determine_headers(config, Some(url)), get_retry_strategy(config), &cfg) {
        Ok(r) => r,
        Err(http::HttpError::MaxRetry { reason, ssl }) => {
            if !no_ssl && ssl {
                return Err(SendError::SslRetry(reason));
            }
            crate::pylog!(ERROR, "downloads", "download error: %s %s", url, reason);
            return Ok(None);
        }
        Err(e) => {
            crate::pylog!(ERROR, "downloads", "download error: %s %s", url, e.to_string());
            return Ok(None);
        }
    };
    let max = cfg_int(config, "MAX_FILE_SIZE").max(0) as usize;
    let data = match resp.read_decoded(max) {
        Ok(d) => d,
        Err(e) => {
            crate::pylog!(ERROR, "downloads", "download error: %s %s", url, e.to_string());
            return Ok(None);
        }
    };
    let mut r = Response::new(data, resp.status, &http::final_url(&resp, url));
    r.store_headers(&resp.headers.0);
    Ok(Some(r))
}


/// fetch_response(url, decode, no_ssl, config)
pub fn fetch_response(url: &str, decode: bool, no_ssl: bool, config: &Config) -> Option<Response> {
    let response = match send_urllib_request(url, no_ssl, config) {
        Ok(r) => r,
        Err(SendError::SslRetry(err)) => {
            if !cfg_bool(config, "INSECURE_SSL_FALLBACK", true) {
                crate::pylog!(ERROR, "downloads", "SSL error, INSECURE_SSL_FALLBACK is off: %s %s", url, err);
                return None;
            }
            crate::pylog!(WARNING, "downloads", "retrying after SSL error: %s %s", url, err);
            send_urllib_request(url, true, config).unwrap_or(None)
        }
    };
    let mut response = response.filter(|r| r.truthy())?;
    response.decode_data(decode, Some(cfg_int(config, "MAX_FILE_SIZE").max(0) as usize));
    Some(response)
}

/// fetch_url(url, no_ssl, config, options)
pub fn fetch_url(url: &str, no_ssl: bool, config: Option<&Config>, options: Option<&Extractor>) -> Option<String> {
    let default = DEFAULT_CONFIG.clone();
    let config: Arc<Config> = match options {
        Some(o) => o.config.clone(),
        None => config.map(|c| Arc::new(c.clone())).unwrap_or(default),
    };
    let response = fetch_response(url, true, no_ssl, &config)?;
    if response.data.as_ref().map_or(true, |d| d.is_empty()) {
        return None;
    }
    let opts = match options {
        Some(o) => o.clone(),
        None => Extractor::new(crate::settings::ExtractorArgs { config: Some(config.clone()), ..Default::default() }).ok()?,
    };
    if response.status != 200 {
        crate::pylog!(ERROR, "downloads", "not a 200 response: %s for URL %s", response.status, url);
        return None;
    }
    let len = match &response.html {
        Some(h) if !h.is_empty() => h.chars().count(),
        _ => response.data.as_ref().map_or(0, |d| d.len()),
    };
    if crate::utils::is_acceptable_length_logged(len, &opts, Some(url)) {
        response.html
    } else {
        None
    }
}

/// is_live_page(url, config): HEAD request through the unverified pool
pub fn is_live_page(url: &str, config: &Config) -> bool {
    let cfg = PoolCfg { verify: false, ssrf: ssrf_active(config), timeout: Duration::from_secs(cfg_int(config, "DOWNLOAD_TIMEOUT").max(0) as u64) };
    let retries = Retry {
        total: Some(cfg_int(config, "MAX_REDIRECTS")),
        connect: Some(0),
        read: Some(1),
        raise_on_redirect: false,
        status_forcelist: FORCE_STATUS.to_vec(),
        backoff_factor: 1.0,
        backoff_max: MAX_BACKOFF,
        retry_after_max: MAX_BACKOFF,
        ..Retry::default()
    };
    match http::urlopen("HEAD", url, determine_headers(config, Some(url)), retries, &cfg) {
        Ok(r) => r.status < 400,
        Err(_) => false,
    }
}

/// courlan.network.redirection_test(url): final URL or None (ValueError)
pub fn redirection_test(url: &str) -> Option<String> {
    let cfg = PoolCfg { verify: false, ssrf: false, timeout: Duration::from_secs(10) };
    let retries = Retry {
        total: Some(2),
        redirect: Some(2),
        raise_on_redirect: false,
        status_forcelist: FORCE_STATUS.to_vec(),
        backoff_factor: 1.0,
        ..Retry::default()
    };
    let headers = vec![("User-Agent".to_string(), "python-urllib3/2.8.0".to_string()), ("Accept-Encoding".to_string(), "identity".to_string())];
    let rhead = http::urlopen("HEAD", &crate::courlan::get_ascii_url(url), headers, retries, &cfg).ok()?;
    if [200, 300, 301, 302, 303, 304, 305, 306, 307, 308].contains(&rhead.status) {
        let mut final_url = url.to_string();
        for hop in &rhead.retries.history {
            if let Some(loc) = &hop.redirect_location {
                let base = if hop.url.is_empty() { url } else { &hop.url };
                final_url = crate::urlparse::urljoin(base, loc).unwrap_or_else(|_| loc.clone());
            }
        }
        return Some(final_url);
    }
    None
}

/// filter_blacklist(urls, blacklist)
pub fn filter_blacklist(urls: Vec<String>, blacklist: Option<&[String]>) -> Vec<String> {
    let bl = match blacklist {
        Some(b) if !b.is_empty() => b,
        _ => return urls,
    };
    let keys: std::collections::HashSet<String> = bl.iter().map(|b| URL_BLACKLIST_REGEX.sub("", b, 0)).collect();
    urls.into_iter().filter(|u| !keys.contains(&URL_BLACKLIST_REGEX.sub("", u, 0))).collect()
}

/// add_to_compressed_dict(inputlist, blacklist, url_filter, url_store, compression)
pub fn add_to_compressed_dict(
    inputlist: &[String],
    blacklist: Option<&[String]>,
    url_filter: Option<&[String]>,
    url_store: Option<UrlStore>,
    compression: bool,
) -> UrlStore {
    let mut store = url_store.unwrap_or_else(|| UrlStore::new(compression, None, false, true));
    let mut seen = std::collections::HashSet::new();
    let mut list: Vec<String> = inputlist.iter().filter(|u| seen.insert((*u).clone())).cloned().collect();
    list = filter_blacklist(list, blacklist);
    if let Some(f) = url_filter.filter(|f| !f.is_empty()) {
        list.retain(|u| f.iter().any(|x| u.contains(x.as_str())));
    }
    store.add_urls(Some(&list), None, false);
    store
}

/// load_download_buffer(url_store, sleep_time)
pub fn load_download_buffer(url_store: &mut UrlStore, sleep_time: f64) -> Vec<String> {
    loop {
        let bufferlist = url_store.get_download_urls(sleep_time, 100_000);
        if !bufferlist.is_empty() || url_store.done {
            return bufferlist;
        }
        std::thread::sleep(Duration::from_secs_f64(sleep_time.max(0.0)));
    }
}

/// _buffered_downloads: results as completed (url, result), chunks of 10000 URLs
pub fn buffered_map<T: Send + 'static>(
    bufferlist: Vec<String>,
    download_threads: usize,
    worker: Arc<dyn Fn(&str) -> T + Send + Sync>,
) -> std::sync::mpsc::Receiver<(String, T)> {
    let (tx, rx) = std::sync::mpsc::channel();
    let threads = download_threads.max(1);
    std::thread::spawn(move || {
        for chunk in bufferlist.chunks(10_000) {
            let queue = Arc::new(std::sync::Mutex::new(chunk.to_vec().into_iter()));
            let mut handles = Vec::new();
            for _ in 0..threads {
                let queue = queue.clone();
                let tx = tx.clone();
                let worker = worker.clone();
                handles.push(std::thread::spawn(move || loop {
                    let next = queue.lock().unwrap().next();
                    match next {
                        None => break,
                        Some(url) => {
                            let r = worker(&url);
                            if tx.send((url, r)).is_err() {
                                break;
                            }
                        }
                    }
                }));
            }
            for h in handles {
                let _ = h.join();
            }
        }
    });
    rx
}

/// buffered_downloads(bufferlist, download_threads, options)
pub fn buffered_downloads(bufferlist: Vec<String>, download_threads: usize, options: Option<Extractor>) -> std::sync::mpsc::Receiver<(String, Option<String>)> {
    let config = options.as_ref().map(|o| o.config.clone()).unwrap_or_else(|| DEFAULT_CONFIG.clone());
    buffered_map(bufferlist, download_threads, Arc::new(move |u: &str| fetch_url(u, false, Some(&config), None)))
}

/// buffered_response_downloads(bufferlist, download_threads, options)
pub fn buffered_response_downloads(bufferlist: Vec<String>, download_threads: usize, options: Option<Extractor>) -> std::sync::mpsc::Receiver<(String, Option<Response>)> {
    let config = options.as_ref().map(|o| o.config.clone()).unwrap_or_else(|| DEFAULT_CONFIG.clone());
    buffered_map(bufferlist, download_threads, Arc::new(move |u: &str| fetch_response(u, false, false, &config)))
}

/// proxies libcurl reads from the environment on its own (trafilatura's CURL_PROXY_VARS)
pub const CURL_PROXY_VARS: [&str; 5] = ["http_proxy", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"];
/// SSL-related libcurl error codes (trafilatura's CURL_SSL_ERRORS)
pub const CURL_SSL_ERRORS: [i64; 11] = [35, 54, 58, 59, 60, 64, 66, 77, 82, 83, 91];

/// _send_urllib_request(url, no_ssl, config): Err(message) where trafilatura raises _SSLRetryError
pub fn send_urllib_request_checked(url: &str, no_ssl: bool, config: &Config) -> std::result::Result<Option<Response>, String> {
    match send_urllib_request(url, no_ssl, config) {
        Ok(r) => Ok(r),
        Err(SendError::SslRetry(msg)) => Err(msg),
    }
}

/// _normalize_ip(addr): the address in canonical form, IPv4-mapped IPv6 as IPv4 (an IPv6
/// zone id is kept, as ipaddress keeps it); None for invalid addresses
pub fn normalize_ip(addr: &str) -> Option<String> {
    use std::net::IpAddr;
    let (bare, zone) = match addr.split_once('%') {
        Some((a, z)) if a.contains(':') && !z.is_empty() && !z.contains('%') && !z.contains('/') => (a, Some(z)),
        _ => (addr, None),
    };
    let ip: IpAddr = bare.parse().ok()?;
    Some(match ip {
        IpAddr::V4(a) if zone.is_none() => a.to_string(),
        IpAddr::V4(_) => return None,
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(m) => m.to_string(),
            None => match zone {
                Some(z) => format!("{}%{}", a, z),
                None => a.to_string(),
            },
        },
    })
}

/// _vet_peer(host): Err(message) for a non-global address (OSError in trafilatura), None
/// (ValueError) for an invalid one
pub fn vet_peer(host: &str) -> Option<std::result::Result<(), String>> {
    let norm = normalize_ip(host)?;
    let bare = norm.split('%').next().unwrap_or("");
    let ip: std::net::IpAddr = bare.parse().ok()?;
    Some(if http::is_global(ip) {
        Ok(())
    } else {
        Err(format!("SSRF protection: connection to non-public address blocked: {}", host))
    })
}

/// _parse_curl_headers(raw): headers of the last response of a redirect chain
pub fn parse_curl_headers(raw: &[u8]) -> Vec<(String, String)> {
    // iso-8859-1: one character per byte
    let text: String = raw.iter().map(|&b| b as char).collect();
    let mut headers: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
    for line in crate::pystr::splitlines(&text) {
        if line.starts_with("HTTP/") {
            headers.clear();
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(crate::pystr::strip(name).to_string(), crate::pystr::strip(value).to_string());
        }
    }
    headers.into_iter().collect()
}
