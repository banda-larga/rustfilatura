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
pub fn parse_sitemap(py: Python<'_>, content: crate::PyStr, url: String, target_lang: Option<String>, external: bool) -> Vec<String> {
    py.allow_threads(|| rustfilatura::sitemaps::parse_sitemap(&content, &url, target_lang.as_deref(), external))
}

#[pyfunction]
pub fn is_plausible_sitemap(url: &str, contents: Option<crate::PyStr>) -> bool {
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
    /// prune_xpath was given as a single string (trafilatura keeps the value as given)
    pub prune_is_str: bool,
}

#[pymethods]
impl PyCrawlParameters {
    /// CrawlParameters(start, lang=None, rules=None, prune_xpath=None, config=DEFAULT_CONFIG, blacklist=None);
    /// without rules, robots.txt is fetched (as in trafilatura)
    #[new]
    #[pyo3(signature = (start, lang=None, rules=None, prune_xpath=None, config=None, blacklist=None))]
    fn new(
        py: Python<'_>,
        start: String,
        lang: Option<String>,
        rules: Option<&Bound<'_, PyAny>>,
        prune_xpath: Option<&Bound<'_, PyAny>>,
        config: Option<&Bound<'_, PyAny>>,
        blacklist: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let helpers = py.import("rustfilatura._net")?;
        let rules: Option<RulesSpec> = match rules {
            Some(r) if !r.is_none() => helpers.getattr("rules_spec")?.call1((r,))?.extract()?,
            _ => None,
        };
        let cfg = match config {
            Some(c) if !c.is_none() => config_from(Some(&helpers.getattr("config_dict")?.call1((c,))?))?,
            _ => config_from(None)?,
        };
        let mut prune_is_str = false;
        let prune: Option<Vec<String>> = match prune_xpath {
            Some(p) if !p.is_none() => {
                if let Ok(s) = p.extract::<String>() {
                    prune_is_str = true;
                    Some(vec![s])
                } else {
                    Some(p.extract()?)
                }
            }
            _ => None,
        };
        let blacklist: Option<Vec<String>> = match blacklist {
            Some(b) if !b.is_none() => Some(b.try_iter()?.map(|x| x.and_then(|x| x.extract::<String>())).collect::<PyResult<_>>()?),
            _ => None,
        };
        let inner = py
            .allow_threads(|| {
                rustfilatura::spider::CrawlParameters::new(&start, lang.as_deref(), rules_from(rules), prune, &cfg, blacklist.as_deref())
            })
            .map_err(|e| crate::to_py_err(py, e))?;
        Ok(PyCrawlParameters { inner, prune_is_str })
    }
    /// the robots.txt rules as a RobotFileParser
    #[getter]
    fn rules(&self, py: Python<'_>) -> PyResult<PyObject> {
        let spec = self.inner.rules.as_ref().map(rules_to);
        Ok(py.import("rustfilatura._net")?.getattr("rules_from_spec")?.call1((spec,))?.unbind())
    }
    /// the configuration as a ConfigParser
    #[getter]
    fn config(&self, py: Python<'_>) -> PyResult<PyObject> {
        let parser = py.import("configparser")?.getattr("ConfigParser")?.call0()?;
        let d = PyDict::new(py);
        for (section, items) in &self.inner.config.sections {
            let inner = PyDict::new(py);
            let mut keys: Vec<&String> = items.keys().collect();
            keys.sort();
            for k in keys {
                inner.set_item(k, &items[k])?;
            }
            d.set_item(section, inner)?;
        }
        parser.call_method1("read_dict", (d,))?;
        Ok(parser.unbind())
    }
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
    fn prune_xpath(&self, py: Python<'_>) -> PyResult<PyObject> {
        Ok(match &self.inner.prune_xpath {
            None => py.None(),
            Some(v) if self.prune_is_str && v.len() == 1 => v[0].clone().into_pyobject(py)?.into_any().unbind(),
            Some(v) => v.clone().into_pyobject(py)?.into_any().unbind(),
        })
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
    .map(|inner| PyCrawlParameters { inner, prune_is_str: false })
    .map_err(|e| crate::to_py_err(py, e))
}

/// spider.crawl_page(params, initial) on the given store
#[pyfunction]
#[pyo3(signature = (store, params, initial=false))]
pub fn crawl_page(py: Python<'_>, store: PyRef<'_, PyUrlStore>, params: PyCrawlParameters, initial: bool) -> PyResult<PyCrawlParameters> {
    let store = store.inner.clone();
    let prune_is_str = params.prune_is_str;
    py.allow_threads(|| rustfilatura::spider::crawl_page(&store, params.inner, initial))
        .map(|inner| PyCrawlParameters { inner, prune_is_str })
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
    #[allow(clippy::type_complexity)]
    fn _domain_entries(&self) -> Vec<(String, i64, usize, Option<RulesSpec>, u8, Option<i64>, usize, Vec<(String, bool)>)> {
        self.s()
            .domain_entries()
            .into_iter()
            .map(|(d, c, cur, rules, st, ts, total, tuples)| (d, c, cur, rules.as_ref().map(rules_to), st, ts, total, tuples))
            .collect()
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
    m.add_function(wrap_pyfunction!(feeds_is_potential_feed, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_has_rss_root, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_handle_link_list, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_find_links, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_probe_gnews, m)?)?;
    m.add_function(wrap_pyfunction!(feeds_constants, m)?)?;
    m.add_function(wrap_pyfunction!(spider_refresh_detection, m)?)?;
    m.add_function(wrap_pyfunction!(spider_probe_alternative_homepage, m)?)?;
    m.add_function(wrap_pyfunction!(spider_is_disallowed_by_robots, m)?)?;
    m.add_function(wrap_pyfunction!(spider_is_still_navigation, m)?)?;
    m.add_function(wrap_pyfunction!(spider_process_links, m)?)?;
    m.add_function(wrap_pyfunction!(spider_constants, m)?)?;
    m.add_function(wrap_pyfunction!(spider_is_target_language, m)?)?;
    m.add_function(wrap_pyfunction!(sitemaps_run, m)?)?;
    m.add_function(wrap_pyfunction!(sitemaps_lang_candidates, m)?)?;
    m.add_function(wrap_pyfunction!(sitemaps_constants, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_ssrf_active, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_normalize_ip, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_vet_peer, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_determine_headers, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_send_urllib_request, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_urllib3_is_live_page, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_parse_curl_headers, m)?)?;
    m.add_function(wrap_pyfunction!(downloads_constants, m)?)?;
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

// --- feeds internals --------------------------------------------------------------------------------

fn feed_params(base: &str, domain: &str, reference: &str, external: bool, target_lang: Option<&str>) -> rustfilatura::feeds::FeedParameters {
    rustfilatura::feeds::FeedParameters::new(base, domain, reference, external, target_lang)
}

#[pyfunction]
pub fn feeds_is_potential_feed(feed_string: String) -> bool {
    rustfilatura::feeds::is_potential_feed(&feed_string)
}

#[pyfunction]
pub fn feeds_has_rss_root(feed_string: String) -> bool {
    rustfilatura::feeds::has_rss_root(&feed_string)
}

#[pyfunction]
#[pyo3(signature = (linklist, base, domain, reference, external=false, target_lang=None))]
pub fn feeds_handle_link_list(linklist: Vec<String>, base: String, domain: String, reference: String, external: bool, target_lang: Option<String>) -> Vec<String> {
    rustfilatura::feeds::handle_link_list(&linklist, &feed_params(&base, &domain, &reference, external, target_lang.as_deref()))
}

#[pyfunction]
#[pyo3(signature = (feed_string, base, domain, reference, external=false, target_lang=None))]
pub fn feeds_find_links(feed_string: String, base: String, domain: String, reference: String, external: bool, target_lang: Option<String>) -> Vec<String> {
    rustfilatura::feeds::find_links(&feed_string, &feed_params(&base, &domain, &reference, external, target_lang.as_deref()))
}

#[pyfunction]
#[pyo3(signature = (base, domain, reference, external, target_lang, urlfilter, config=None))]
#[allow(clippy::too_many_arguments)]
pub fn feeds_probe_gnews(
    py: Python<'_>,
    base: String,
    domain: String,
    reference: String,
    external: bool,
    target_lang: Option<String>,
    urlfilter: Option<String>,
    config: Option<&Bound<'_, PyAny>>,
) -> PyResult<Vec<String>> {
    let cfg = config_from(config)?;
    let params = feed_params(&base, &domain, &reference, external, target_lang.as_deref());
    Ok(py.allow_threads(|| rustfilatura::feeds::probe_gnews(&params, urlfilter.as_deref(), &cfg)))
}

fn re_spec<'py>(py: Python<'py>, r: &rustfilatura::pyre::Regex) -> PyResult<Bound<'py, pyo3::types::PyTuple>> {
    pyo3::types::PyTuple::new(py, [("re").into_pyobject(py)?.into_any(), r.pattern.as_str().into_pyobject(py)?.into_any(), (r.flags() & 0xff).into_pyobject(py)?.into_any()])
}

#[pyfunction]
pub fn feeds_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    use rustfilatura::feeds as f;
    let d = PyDict::new(py);
    d.set_item("FEED_TYPES", ("set", f::FEED_TYPES.to_vec()))?;
    for (name, r) in [
        ("FEED_OPENING", &*f::FEED_OPENING),
        ("CHAR_REF", &*f::CHAR_REF),
        ("RSS_ROOT", &*f::RSS_ROOT),
        ("FEED_ITEM", &*f::FEED_ITEM),
        ("LINK_ATTRS", &*f::LINK_ATTRS),
        ("LINK_ATTRIBUTES", &*f::LINK_ATTRIBUTES),
        ("LINK_ELEMENTS", &*f::LINK_ELEMENTS),
        ("BLACKLIST", &*f::BLACKLIST),
        ("LINK_VALIDATION_RE", &*f::LINK_VALIDATION_RE),
    ] {
        d.set_item(name, re_spec(py, r)?)?;
    }
    Ok(d)
}

// --- spider internals -------------------------------------------------------------------------------

#[pyfunction]
#[pyo3(signature = (htmlstring, homepage, config=None, rules=None, crawl_delay=0.0))]
pub fn spider_refresh_detection(
    py: Python<'_>,
    htmlstring: String,
    homepage: String,
    config: Option<&Bound<'_, PyAny>>,
    rules: Option<RulesSpec>,
    crawl_delay: f64,
) -> PyResult<(Option<String>, Option<String>)> {
    let cfg = config_from(config)?;
    let rules = rules_from(rules);
    Ok(py.allow_threads(|| rustfilatura::spider::refresh_detection(&htmlstring, &homepage, &cfg, rules.as_ref(), crawl_delay)))
}

#[pyfunction]
#[pyo3(signature = (homepage, config=None, rules=None, crawl_delay=0.0))]
pub fn spider_probe_alternative_homepage(
    py: Python<'_>,
    homepage: String,
    config: Option<&Bound<'_, PyAny>>,
    rules: Option<RulesSpec>,
    crawl_delay: f64,
) -> PyResult<(Option<String>, Option<String>, Option<String>)> {
    let cfg = config_from(config)?;
    let rules = rules_from(rules);
    Ok(py.allow_threads(|| rustfilatura::spider::probe_alternative_homepage(&homepage, &cfg, rules.as_ref(), crawl_delay)))
}

#[pyfunction]
#[pyo3(signature = (rules, reference, url))]
pub fn spider_is_disallowed_by_robots(rules: Option<RulesSpec>, reference: String, url: String) -> bool {
    rustfilatura::spider::is_disallowed_by_robots(rules_from(rules).as_ref(), &reference, &url)
}

#[pyfunction]
pub fn spider_is_still_navigation(todo: Vec<String>) -> bool {
    rustfilatura::spider::is_still_navigation(&todo)
}

#[pyfunction]
#[pyo3(signature = (store, htmlstring, params, url=None))]
pub fn spider_process_links(
    py: Python<'_>,
    store: PyRef<'_, PyUrlStore>,
    htmlstring: String,
    params: PyRef<'_, PyCrawlParameters>,
    url: Option<String>,
) -> PyResult<()> {
    let store = store.inner.clone();
    let p = params.inner.clone();
    py.allow_threads(|| rustfilatura::spider::process_links(&store, &htmlstring, &p, url.as_deref())).map_err(|e| crate::to_py_err(py, e))
}

#[pyfunction]
pub fn spider_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("REFRESH_CONTENT_REGEX", re_spec(py, &rustfilatura::spider::REFRESH_CONTENT_REGEX)?)?;
    Ok(d)
}

// --- sitemaps internals -----------------------------------------------------------------------------

/// (base_url, domain, sitemap_urls, target_lang, external, config, content, current_url, seen, urls)
type SitemapState = (String, String, Vec<String>, Option<String>, bool, Option<Py<PyAny>>, crate::PyStr, String, Vec<String>, Vec<String>);

fn sitemap_in(py: Python<'_>, st: &SitemapState) -> PyResult<rustfilatura::sitemaps::SitemapObject> {
    let cfg = config_from(st.5.as_ref().map(|c| c.bind(py)))?;
    let mut s = rustfilatura::sitemaps::SitemapObject::new(&st.0, &st.1, st.2.clone(), st.3.as_deref(), st.4, cfg);
    s.content = st.6 .0.clone();
    s.current_url = st.7.clone();
    s.seen = st.8.iter().cloned().collect();
    s.urls = st.9.clone();
    Ok(s)
}

/// SitemapObject.<method>(*args) on the given state: (result, content, current_url, seen, sitemap_urls, urls)
#[pyfunction]
#[pyo3(signature = (state, method, link=None, is_sitemap=None))]
#[allow(clippy::type_complexity)]
pub fn sitemaps_run(
    py: Python<'_>,
    state: SitemapState,
    method: &str,
    link: Option<String>,
    is_sitemap: Option<bool>,
) -> PyResult<(bool, PyObject, String, Vec<String>, Vec<String>, Vec<String>, bool)> {
    let mut s = sitemap_in(py, &state)?;
    let method = method.to_string();
    let result = py.allow_threads(|| match method.as_str() {
        "fetch" => {
            s.fetch();
            Ok(false)
        }
        "handle_link" => Ok(s.handle_link(link.as_deref().unwrap_or(""), is_sitemap)),
        "extract_sitemap_links" => {
            s.extract_sitemap_links();
            Ok(false)
        }
        "process" => {
            s.process();
            Ok(false)
        }
        other => Err(other.to_string()),
    });
    let result = result.map_err(|m| pyo3::exceptions::PyValueError::new_err(format!("unknown method {}", m)))?;
    let mut seen: Vec<String> = s.seen.into_iter().collect();
    seen.sort();
    let content = crate::str_to_py(py, &s.content)?.unbind();
    Ok((result, content, s.current_url, seen, s.sitemap_urls, s.urls, s.encode_error))
}

/// SitemapObject.lang_candidates(entry, location) with the entry serialized as XML
#[pyfunction]
#[pyo3(signature = (target_lang, entry_xml, location))]
pub fn sitemaps_lang_candidates(target_lang: Option<String>, entry_xml: Vec<u8>, location: String) -> Vec<String> {
    let _scope = rustfilatura::dom::ArenaScope::new();
    let s = rustfilatura::sitemaps::SitemapObject::new("", "", vec![], target_lang.as_deref(), false, rustfilatura::settings::Config::default());
    match rustfilatura::dom::parse_xml_recover(&entry_xml) {
        Some(entry) => s.lang_candidates(entry, &location),
        None => s.lang_candidates_none(&location),
    }
}

#[pyfunction]
pub fn sitemaps_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    use rustfilatura::sitemaps as sm;
    let d = PyDict::new(py);
    for (name, r) in [
        ("SITEMAP_NAMESPACE_REGEX", &*sm::SITEMAP_NAMESPACE_REGEX),
        ("SCHEME_AND_WWW", &*sm::SCHEME_AND_WWW),
        ("WHITELISTED_PLATFORMS", &*sm::WHITELISTED_PLATFORMS),
        ("SITEMAP_FORMAT", &*sm::SITEMAP_FORMAT),
        ("DETECT_SITEMAP_LINK", &*sm::DETECT_SITEMAP_LINK),
        ("DETECT_LINKS", &*sm::DETECT_LINKS),
        ("HTML_START", &*sm::HTML_START),
        ("SCRUB_REGEX", &*sm::SCRUB_REGEX),
        ("POTENTIAL_SITEMAP", &*sm::POTENTIAL_SITEMAP),
    ] {
        d.set_item(name, re_spec(py, r)?)?;
    }
    d.set_item("LEADING_SPACE", ("value", sm::LEADING_SPACE))?;
    d.set_item("SITEMAP_NAMESPACE", ("value", sm::SITEMAP_NAMESPACE))?;
    d.set_item("XHTML_NAMESPACE", ("value", sm::XHTML_NAMESPACE))?;
    d.set_item("GUESSES", ("list", sm::GUESSES.to_vec()))?;
    d.set_item("MAX_SITEMAP_SIZE", ("value", sm::MAX_SITEMAP_SIZE))?;
    Ok(d)
}

// --- downloads internals ----------------------------------------------------------------------------

#[pyfunction]
#[pyo3(signature = (config=None))]
pub fn downloads_ssrf_active(config: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
    Ok(rustfilatura::downloads::ssrf_active(&config_from(config)?))
}

#[pyfunction]
pub fn downloads_normalize_ip(addr: String) -> Option<String> {
    rustfilatura::downloads::normalize_ip(&addr)
}

/// None: valid and global; ("invalid", ""): ValueError; ("blocked", message): OSError
#[pyfunction]
pub fn downloads_vet_peer(host: String) -> Option<(String, String)> {
    match rustfilatura::downloads::vet_peer(&host) {
        None => Some(("invalid".into(), String::new())),
        Some(Ok(())) => None,
        Some(Err(msg)) => Some(("blocked".into(), msg)),
    }
}

#[pyfunction]
#[pyo3(signature = (config=None, url=None))]
pub fn downloads_determine_headers(config: Option<&Bound<'_, PyAny>>, url: Option<String>) -> PyResult<Vec<(String, String)>> {
    Ok(rustfilatura::downloads::determine_headers(&config_from(config)?, url.as_deref()))
}

/// _send_urllib_request: (data, headers, status, url) | None, or ("ssl", message) for an SSL retry
#[pyfunction]
#[pyo3(signature = (url, no_ssl, config=None))]
#[allow(clippy::type_complexity)]
pub fn downloads_send_urllib_request(
    py: Python<'_>,
    url: String,
    no_ssl: bool,
    config: Option<&Bound<'_, PyAny>>,
) -> PyResult<(Option<String>, Option<(PyObject, Vec<(String, String)>, u16, String)>)> {
    let cfg = config_from(config)?;
    let res = py.allow_threads(|| rustfilatura::downloads::send_urllib_request_checked(&url, no_ssl, &cfg));
    Ok(match res {
        Err(msg) => (Some(msg), None),
        Ok(None) => (None, None),
        Ok(Some(r)) => {
            let data = pyo3::types::PyBytes::new(py, r.data.as_deref().unwrap_or(&[])).into_any().unbind();
            let headers = r.headers.clone().unwrap_or_default().into_iter().collect();
            (None, Some((data, headers, r.status, r.url.clone())))
        }
    })
}

#[pyfunction]
#[pyo3(signature = (url, config=None))]
pub fn downloads_urllib3_is_live_page(py: Python<'_>, url: String, config: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
    let cfg = config_from(config)?;
    Ok(py.allow_threads(|| rustfilatura::downloads::is_live_page(&url, &cfg)))
}

#[pyfunction]
pub fn downloads_parse_curl_headers(raw: Vec<u8>) -> Vec<(String, String)> {
    rustfilatura::downloads::parse_curl_headers(&raw)
}

#[pyfunction]
pub fn downloads_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("CURL_PROXY_VARS", ("tuple", rustfilatura::downloads::CURL_PROXY_VARS.to_vec()))?;
    d.set_item("CURL_SSL_ERRORS", ("set", rustfilatura::downloads::CURL_SSL_ERRORS.to_vec()))?;
    Ok(d)
}

#[pyfunction]
#[pyo3(signature = (htmlstring, language=None))]
pub fn spider_is_target_language(py: Python<'_>, htmlstring: crate::PyStr, language: Option<String>) -> bool {
    py.allow_threads(|| rustfilatura::spider::is_target_language(&htmlstring, language.as_deref()))
}
