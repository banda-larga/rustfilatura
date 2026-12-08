//! Network-side bindings: downloads, feeds, sitemaps, spider and courlan's UrlStore.
//! Network calls release the GIL.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyTuple};
use std::sync::{Arc, Mutex};
use rustfilatura::courlan_store::{Entry, RobotFileParser, RuleLine, UrlStore};
use rustfilatura::settings::{Config, Extractor, ExtractorArgs};

/// {section: {key: value}} (raw ConfigParser values) -> Config; None -> DEFAULT_CONFIG
fn config_from(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Config> {
    let obj = match obj {
        None => return Ok((**rustfilatura::settings::DEFAULT_CONFIG).clone()),
        Some(o) if o.is_none() => return Ok((**rustfilatura::settings::DEFAULT_CONFIG).clone()),
        Some(o) => o,
    };
    let d = obj.downcast::<PyDict>()?;
    let mut cfg = Config::default();
    for (section, values) in d.iter() {
        let section: String = section.extract()?;
        for (k, v) in values.downcast::<PyDict>()?.iter() {
            let k: String = k.extract()?;
            let v: String = v.extract()?;
            cfg.set(&section, &k, &v);
        }
    }
    Ok(cfg)
}

/// fetch_response(url, decode, no_ssl, config) -> (data, headers, html, status, url) | None
#[pyfunction]
#[pyo3(signature = (url, decode=false, no_ssl=false, config=None))]
pub fn fetch_response(py: Python<'_>, url: String, decode: bool, no_ssl: bool, config: Option<&Bound<'_, PyAny>>) -> PyResult<PyObject> {
    let cfg = config_from(config)?;
    let r = py.allow_threads(|| rustfilatura::downloads::fetch_response(&url, decode, no_ssl, &cfg));
    match r {
        None => Ok(py.None()),
        Some(r) => {
            let headers = PyList::empty(py);
            for (k, v) in r.headers.iter().flatten() {
                headers.append((k.as_str(), v.as_str()))?;
            }
            let data: PyObject = match &r.data {
                Some(d) => PyBytes::new(py, d).into_any().unbind(),
                None => py.None(),
            };
            let html: PyObject = match &r.html {
                Some(h) => crate::str_to_py(py, h)?.unbind(),
                None => py.None(),
            };
            Ok(PyTuple::new(py, [data, headers.into_any().unbind(), html, r.status.into_pyobject(py)?.into_any().unbind(), crate::str_to_py(py, &r.url)?.unbind()])?.into_any().unbind())
        }
    }
}

/// fetch_url(url, no_ssl, config, min_file_size, max_file_size) -> str | None
#[pyfunction]
#[pyo3(signature = (url, no_ssl=false, config=None, min_file_size=None, max_file_size=None))]
pub fn fetch_url(
    py: Python<'_>,
    url: String,
    no_ssl: bool,
    config: Option<&Bound<'_, PyAny>>,
    min_file_size: Option<i64>,
    max_file_size: Option<i64>,
) -> PyResult<PyObject> {
    let cfg = Arc::new(config_from(config)?);
    let r = py.allow_threads(|| -> rustfilatura::errors::Result<Option<String>> {
        let mut opts = Extractor::new(ExtractorArgs { config: Some(cfg.clone()), ..Default::default() })?;
        if let Some(v) = min_file_size {
            opts.min_file_size = v;
        }
        if let Some(v) = max_file_size {
            opts.max_file_size = v;
        }
        Ok(rustfilatura::downloads::fetch_url(&url, no_ssl, None, Some(&opts)))
    });
    match r.map_err(|e| crate::to_py_err(py, e))? {
        None => Ok(py.None()),
        Some(s) => Ok(crate::str_to_py(py, &s)?.unbind()),
    }
}

#[pyfunction]
#[pyo3(signature = (url, config=None))]
pub fn is_live_page(py: Python<'_>, url: String, config: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
    let cfg = config_from(config)?;
    Ok(py.allow_threads(|| rustfilatura::downloads::is_live_page(&url, &cfg)))
}

/// courlan.network.redirection_test(url)
#[pyfunction]
pub fn redirection_test(py: Python<'_>, url: String) -> PyResult<String> {
    py.allow_threads(|| rustfilatura::downloads::redirection_test(&url)).ok_or_else(|| PyValueError::new_err(format!("cannot reach URL: {}", url)))
}

#[pyfunction]
#[pyo3(signature = (url, target_lang=None, external=false, sleep_time=None, config=None))]
pub fn find_feed_urls(
    py: Python<'_>,
    url: String,
    target_lang: Option<String>,
    external: bool,
    sleep_time: Option<f64>,
    config: Option<&Bound<'_, PyAny>>,
) -> PyResult<Vec<String>> {
    let cfg = config_from(config)?;
    Ok(py.allow_threads(|| rustfilatura::feeds::find_feed_urls(&url, target_lang.as_deref(), external, sleep_time, &cfg)))
}

/// feeds.extract_links(feed_string, params) with params given as fields
#[pyfunction]
#[pyo3(signature = (feed_string, base, domain, reference, external=false, target_lang=None))]
pub fn feeds_extract_links(
    py: Python<'_>,
    feed_string: String,
    base: String,
    domain: String,
    reference: String,
    external: bool,
    target_lang: Option<String>,
) -> Vec<String> {
    let params = rustfilatura::feeds::FeedParameters::new(&base, &domain, &reference, external, target_lang.as_deref());
    py.allow_threads(|| rustfilatura::feeds::extract_links(&feed_string, &params))
}

/// feeds.determine_feed(htmlstring, params) with params given as fields
#[pyfunction]
#[pyo3(signature = (htmlstring, base, domain, reference, external=false, target_lang=None))]
pub fn feeds_determine_feed(
    py: Python<'_>,
    htmlstring: String,
    base: String,
    domain: String,
    reference: String,
    external: bool,
    target_lang: Option<String>,
) -> Vec<String> {
    let params = rustfilatura::feeds::FeedParameters::new(&base, &domain, &reference, external, target_lang.as_deref());
    py.allow_threads(|| rustfilatura::feeds::determine_feed(&htmlstring, &params))
}

#[pyfunction]
#[pyo3(signature = (url, target_lang=None, external=false, sleep_time=None, max_sitemaps=None, config=None))]
pub fn sitemap_search(
    py: Python<'_>,
    url: String,
    target_lang: Option<String>,
    external: bool,
    sleep_time: Option<f64>,
    max_sitemaps: Option<usize>,
    config: Option<&Bound<'_, PyAny>>,
) -> PyResult<Vec<String>> {
    let cfg = config_from(config)?;
    Ok(py.allow_threads(|| rustfilatura::sitemaps::sitemap_search(&url, target_lang.as_deref(), external, sleep_time, max_sitemaps, &cfg)))
}

#[pyfunction]
#[pyo3(signature = (content, url, target_lang=None, external=false))]
pub fn parse_sitemap(py: Python<'_>, content: String, url: String, target_lang: Option<String>, external: bool) -> Vec<String> {
    py.allow_threads(|| rustfilatura::sitemaps::parse_sitemap(&content, &url, target_lang.as_deref(), external))
}

#[pyfunction]
pub fn is_plausible_sitemap(url: &str, contents: Option<String>) -> bool {
    rustfilatura::sitemaps::is_plausible_sitemap(url, contents.as_deref())
}

#[pyfunction]
#[pyo3(signature = (robotstxt, baseurl, config=None))]
pub fn extract_robots_sitemaps(robotstxt: Option<String>, baseurl: &str, config: Option<&Bound<'_, PyAny>>) -> PyResult<Vec<String>> {
    let cfg = config_from(config)?;
    Ok(rustfilatura::sitemaps::extract_robots_sitemaps(robotstxt.as_deref(), baseurl, &cfg))
}

// --- robots.txt rules: exchanged as plain tuples with urllib.robotparser objects ------------------

type EntrySpec = (Vec<String>, Vec<(String, bool)>, Option<i64>, Option<(i64, i64)>);
type RulesSpec = (Vec<EntrySpec>, Option<EntrySpec>, bool, bool, String, String, String, f64, Option<Vec<String>>);

fn entry_from(e: EntrySpec) -> Entry {
    Entry {
        useragents: e.0,
        rulelines: e.1.into_iter().map(|(path, allowance)| RuleLine { path, allowance }).collect(),
        delay: e.2,
        req_rate: e.3,
    }
}

fn entry_to(e: &Entry) -> EntrySpec {
    (e.useragents.clone(), e.rulelines.iter().map(|r| (r.path.clone(), r.allowance)).collect(), e.delay, e.req_rate)
}

pub fn rules_from(spec: Option<RulesSpec>) -> Option<RobotFileParser> {
    let s = spec?;
    Some(RobotFileParser {
        entries: s.0.into_iter().map(entry_from).collect(),
        default_entry: s.1.map(entry_from),
        disallow_all: s.2,
        allow_all: s.3,
        url: s.4,
        host: s.5,
        path: s.6,
        last_checked: s.7,
        sitemaps: s.8.unwrap_or_default(),
    })
}

pub fn rules_to(r: &RobotFileParser) -> RulesSpec {
    (
        r.entries.iter().map(entry_to).collect(),
        r.default_entry.as_ref().map(entry_to),
        r.disallow_all,
        r.allow_all,
        r.url.clone(),
        r.host.clone(),
        r.path.clone(),
        r.last_checked,
        Some(r.sitemaps.clone()),
    )
}

/// focused_crawler(...) -> (todo, known_links)
#[pyfunction]
#[pyo3(signature = (store, homepage, max_seen_urls=10, max_known_urls=100000, todo=None, known_links=None, lang=None, config=None, rules=None, prune_xpath=None))]
#[allow(clippy::too_many_arguments)]
pub fn focused_crawler(
    py: Python<'_>,
    store: PyRef<'_, PyUrlStore>,
    homepage: String,
    max_seen_urls: usize,
    max_known_urls: usize,
    todo: Option<Vec<String>>,
    known_links: Option<Vec<String>>,
    lang: Option<String>,
    config: Option<&Bound<'_, PyAny>>,
    rules: Option<RulesSpec>,
    prune_xpath: Option<Vec<String>>,
) -> PyResult<(Vec<String>, Vec<String>)> {
    let cfg = config_from(config)?;
    let rules = rules_from(rules);
    let store = store.inner.clone();
    py.allow_threads(|| {
        rustfilatura::spider::focused_crawler_in(
            &store,
            &homepage,
            max_seen_urls,
            max_known_urls,
            todo.as_deref(),
            known_links.as_deref(),
            lang.as_deref(),
            &cfg,
            rules,
            prune_xpath,
        )
    })
    .map_err(|e| crate::to_py_err(py, e))
}

/// spider.CrawlParameters
#[pyclass(name = "CrawlParameters", module = "rustfilatura._rustfilatura")]
#[derive(Clone)]
pub struct PyCrawlParameters {
    pub inner: rustfilatura::spider::CrawlParameters,
}

#[pymethods]
impl PyCrawlParameters {
    #[getter]
    fn start(&self) -> String {
        self.inner.start.clone()
    }
    #[getter]
    fn base(&self) -> String {
        self.inner.base.clone()
    }
    #[getter(r#ref)]
    fn reference(&self) -> String {
        self.inner.reference.clone()
    }
    #[getter]
    fn lang(&self) -> Option<String> {
        self.inner.lang.clone()
    }
    #[getter]
    fn i(&self) -> usize {
        self.inner.i
    }
    #[setter]
    fn set_i(&mut self, v: usize) {
        self.inner.i = v;
    }
    #[getter]
    fn known_num(&self) -> usize {
        self.inner.known_num
    }
    #[getter]
    fn is_on(&self) -> bool {
        self.inner.is_on
    }
    #[setter]
    fn set_is_on(&mut self, v: bool) {
        self.inner.is_on = v;
    }
    #[getter]
    fn prune_xpath(&self) -> Option<Vec<String>> {
        self.inner.prune_xpath.clone()
    }
    #[getter]
    fn blacklist(&self) -> std::collections::HashSet<String> {
        self.inner.blacklist.clone()
    }
    #[getter]
    fn _sleep_time(&self) -> f64 {
        self.inner.config.getfloat("DEFAULT", "SLEEP_TIME").unwrap_or(5.0)
    }
    #[getter]
    fn _rules(&self) -> Option<RulesSpec> {
        self.inner.rules.as_ref().map(rules_to)
    }
    fn update_metadata(&mut self, store: PyRef<'_, PyUrlStore>) {
        let s = store.s();
        self.inner.update_metadata(&s);
    }
    #[pyo3(signature = (todo=None))]
    fn filter_list(&self, todo: Option<Vec<String>>) -> Vec<String> {
        self.inner.filter_list(todo.as_deref())
    }
    fn is_valid_link(&self, link: &str) -> bool {
        self.inner.is_valid_link(link)
    }
}

/// spider.init_crawl(...) on the given store
#[pyfunction]
#[pyo3(signature = (store, start, lang=None, rules=None, todo=None, known=None, prune_xpath=None, config=None, blacklist=None))]
#[allow(clippy::too_many_arguments)]
pub fn init_crawl(
    py: Python<'_>,
    store: PyRef<'_, PyUrlStore>,
    start: String,
    lang: Option<String>,
    rules: Option<RulesSpec>,
    todo: Option<Vec<String>>,
    known: Option<Vec<String>>,
    prune_xpath: Option<Vec<String>>,
    config: Option<&Bound<'_, PyAny>>,
    blacklist: Option<Vec<String>>,
) -> PyResult<PyCrawlParameters> {
    let cfg = config_from(config)?;
    let rules = rules_from(rules);
    let store = store.inner.clone();
    py.allow_threads(|| {
        rustfilatura::spider::init_crawl(&store, &start, lang.as_deref(), rules, todo.as_deref(), known.as_deref(), prune_xpath, &cfg, blacklist.as_deref())
    })
    .map(|inner| PyCrawlParameters { inner })
    .map_err(|e| crate::to_py_err(py, e))
}

/// spider.crawl_page(params, initial) on the given store
#[pyfunction]
#[pyo3(signature = (store, params, initial=false))]
pub fn crawl_page(py: Python<'_>, store: PyRef<'_, PyUrlStore>, params: PyCrawlParameters, initial: bool) -> PyResult<PyCrawlParameters> {
    let store = store.inner.clone();
    py.allow_threads(|| rustfilatura::spider::crawl_page(&store, params.inner, initial))
        .map(|inner| PyCrawlParameters { inner })
        .map_err(|e| crate::to_py_err(py, e))
}

/// spider.process_response(response, params) with the response given as (data, status, url)
#[pyfunction]
#[pyo3(signature = (store, data, status, url, params))]
pub fn process_response(
    py: Python<'_>,
    store: PyRef<'_, PyUrlStore>,
    data: Option<Vec<u8>>,
    status: u16,
    url: String,
    params: PyRef<'_, PyCrawlParameters>,
) -> PyResult<()> {
    let store = store.inner.clone();
    let p = params.inner.clone();
    let resp = rustfilatura::downloads::Response { data, headers: None, html: None, status, url };
    py.allow_threads(|| rustfilatura::spider::process_response(&store, Some(&resp), &p)).map_err(|e| crate::to_py_err(py, e))
}

/// courlan.get_base_url(url)
#[pyfunction]
pub fn get_base_url(url: &str) -> String {
    rustfilatura::courlan::get_base_url(url)
}

/// spider.get_rules(base_url, config)
#[pyfunction]
#[pyo3(signature = (base_url, config=None))]
pub fn get_rules(py: Python<'_>, base_url: String, config: Option<&Bound<'_, PyAny>>) -> PyResult<Option<RulesSpec>> {
    let cfg = config_from(config)?;
    Ok(py.allow_threads(|| rustfilatura::spider::get_rules(&base_url, &cfg)).as_ref().map(rules_to))
}

// --- courlan.UrlStore -------------------------------------------------------------------------------

#[pyclass(name = "UrlStore", module = "rustfilatura._rustfilatura")]
pub struct PyUrlStore {
    pub inner: Arc<Mutex<UrlStore>>,
}

impl PyUrlStore {
    fn s(&self) -> std::sync::MutexGuard<'_, UrlStore> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[pymethods]
impl PyUrlStore {
    #[new]
    #[pyo3(signature = (compressed=false, language=None, strict=false, trailing_slash=true, verbose=false))]
    fn new(compressed: bool, language: Option<String>, strict: bool, trailing_slash: bool, verbose: bool) -> Self {
        let _ = verbose;
        PyUrlStore { inner: Arc::new(Mutex::new(UrlStore::new(compressed, language.as_deref(), strict, trailing_slash))) }
    }

    #[getter]
    fn done(&self) -> bool {
        self.s().done
    }
    #[setter]
    fn set_done(&self, v: bool) {
        self.s().done = v;
    }
    #[getter]
    fn compressed(&self) -> bool {
        self.s().compressed
    }
    #[getter]
    fn language(&self) -> Option<String> {
        self.s().language.clone()
    }
    #[getter]
    fn strict(&self) -> bool {
        self.s().strict
    }
    #[getter]
    fn trailing_slash(&self) -> bool {
        self.s().trailing_slash
    }

    #[pyo3(signature = (urls=None, appendleft=None, visited=false))]
    fn add_urls(&self, urls: Option<Vec<String>>, appendleft: Option<Vec<String>>, visited: bool) {
        self.s().add_urls(urls.as_deref(), appendleft.as_deref(), visited)
    }
    #[pyo3(signature = (htmlstring, url, external=false, lang=None, with_nav=true))]
    fn add_from_html(&self, py: Python<'_>, htmlstring: String, url: String, external: bool, lang: Option<String>, with_nav: bool) {
        let inner = self.inner.clone();
        py.allow_threads(|| inner.lock().unwrap_or_else(|e| e.into_inner()).add_from_html(&htmlstring, &url, external, lang.as_deref(), with_nav))
    }
    fn discard(&self, domains: Vec<String>) {
        self.s().discard(&domains)
    }
    fn reset(&self) {
        self.s().reset()
    }
    fn get_known_domains(&self) -> Vec<String> {
        self.s().get_known_domains()
    }
    fn get_unvisited_domains(&self) -> Vec<String> {
        self.s().get_unvisited_domains()
    }
    fn is_known_domain(&self, domain: &str) -> bool {
        self.s().is_known_domain(domain)
    }
    fn is_exhausted_domain(&self, domain: &str) -> bool {
        self.s().is_exhausted_domain(domain)
    }
    fn unvisited_websites_number(&self) -> usize {
        self.s().unvisited_websites_number()
    }
    fn find_known_urls(&self, domain: &str) -> Vec<String> {
        self.s().find_known_urls(domain)
    }
    fn find_unvisited_urls(&self, domain: &str) -> Vec<String> {
        self.s().find_unvisited_urls(domain)
    }
    fn filter_unknown_urls(&self, urls: Vec<String>) -> Vec<String> {
        self.s().filter_unknown_urls(&urls)
    }
    fn filter_unvisited_urls(&self, urls: Vec<String>) -> Vec<String> {
        self.s().filter_unvisited_urls(&urls)
    }
    fn has_been_visited(&self, url: &str) -> bool {
        self.s().has_been_visited(url)
    }
    fn is_known(&self, url: &str) -> bool {
        self.s().is_known(url)
    }
    #[pyo3(signature = (domain, as_visited=true))]
    fn get_url(&self, domain: &str, as_visited: bool) -> Option<String> {
        self.s().get_url(domain, as_visited)
    }
    #[pyo3(signature = (time_limit=10.0, max_urls=10000))]
    fn get_download_urls(&self, time_limit: f64, max_urls: usize) -> Vec<String> {
        self.s().get_download_urls(time_limit, max_urls)
    }
    #[pyo3(signature = (max_urls=100, time_limit=10))]
    fn establish_download_schedule(&self, max_urls: usize, time_limit: i64) -> Vec<(f64, String)> {
        self.s().establish_download_schedule(max_urls, time_limit)
    }
    /// rules given as a spec tuple (see rustfilatura._convert)
    fn _store_rules(&self, website: &str, rules: Option<RulesSpec>) {
        self.s().store_rules(website, rules_from(rules))
    }
    fn _get_rules(&self, website: &str) -> Option<RulesSpec> {
        self.s().get_rules(website).as_ref().map(rules_to)
    }
    #[pyo3(signature = (website, default=5.0))]
    fn get_crawl_delay(&self, website: &str, default: f64) -> f64 {
        self.s().get_crawl_delay(website, default)
    }
    fn get_all_counts(&self) -> Vec<i64> {
        self.s().get_all_counts()
    }
    fn total_url_number(&self) -> usize {
        self.s().total_url_number()
    }
    fn download_threshold_reached(&self, threshold: f64) -> bool {
        self.s().download_threshold_reached(threshold)
    }
    fn dump_urls(&self) -> Vec<String> {
        self.s().dump_urls()
    }
    fn _unvisited_urls(&self) -> Vec<String> {
        self.s().unvisited_urls()
    }
    fn _url_lines(&self) -> Vec<String> {
        self.s().url_lines()
    }
}

/// spider.URL_STORE (shared with the native crawler)
#[pyfunction]
pub fn spider_url_store() -> PyUrlStore {
    PyUrlStore { inner: rustfilatura::spider::URL_STORE.clone() }
}

/// the native store behind a UrlStore object, for the crawler helpers
#[allow(dead_code)]
pub fn store_of(obj: &Bound<'_, PyAny>) -> PyResult<Arc<Mutex<UrlStore>>> {
    Ok(obj.downcast::<PyUrlStore>()?.borrow().inner.clone())
}

/// meta.reset_caches(): native caches whose content can change results
#[pyfunction]
pub fn reset_caches() {
    rustfilatura::cookies::clear_cookie_cache();
}

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(reset_caches, m)?)?;
    m.add_class::<PyUrlStore>()?;
    m.add_function(wrap_pyfunction!(fetch_response, m)?)?;
    m.add_function(wrap_pyfunction!(fetch_url, m)?)?;
    m.add_function(wrap_pyfunction!(is_live_page, m)?)?;
    m.add_function(wrap_pyfunction!(redirection_test, m)?)?;
    m.add_function(wrap_pyfunction!(find_feed_urls, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_extract_links, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_determine_feed, m)?)?;
    m.add_function(wrap_pyfunction!(sitemap_search, m)?)?;
    m.add_function(wrap_pyfunction!(parse_sitemap, m)?)?;
    m.add_function(wrap_pyfunction!(is_plausible_sitemap, m)?)?;
    m.add_function(wrap_pyfunction!(extract_robots_sitemaps, m)?)?;
    m.add_function(wrap_pyfunction!(focused_crawler, m)?)?;
    m.add_class::<PyCrawlParameters>()?;
    m.add_function(wrap_pyfunction!(init_crawl, m)?)?;
    m.add_function(wrap_pyfunction!(crawl_page, m)?)?;
    m.add_function(wrap_pyfunction!(process_response, m)?)?;
    m.add_function(wrap_pyfunction!(get_base_url, m)?)?;
    m.add_function(wrap_pyfunction!(get_rules, m)?)?;
    m.add_function(wrap_pyfunction!(spider_url_store, m)?)?;
    Ok(())
}
