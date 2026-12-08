//! Port of trafilatura/settings.py

use crate::dedup::LruCache;
use crate::dom::Node;
use crate::errors::{Error, ErrorKind, Result};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

pub const DEFAULT_SETTINGS_CFG: &str = include_str!("settings.cfg");

/// Minimal configparser.ConfigParser (DEFAULT section + others, case-insensitive keys)
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub sections: Vec<(String, HashMap<String, String>)>,
}

impl Config {
    pub fn parse_into(&mut self, text: &str) {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut current = String::from("DEFAULT");
        let mut last_key: Option<String> = None;
        let mut cur_indent = 0usize;
        for raw in text.split('\n') {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let stripped = line.trim();
            let indent = line.len() - line.trim_start().len();
            if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with(';') {
                // empty lines inside a multiline value are kept by configparser
                // (empty_lines_in_values=True); comments are skipped
                if stripped.is_empty() {
                    if let Some(k) = &last_key {
                        let sec = self.section_mut(&current);
                        if let Some(v) = sec.get_mut(k) {
                            v.push('\n');
                        }
                    }
                }
                continue;
            }
            if let Some(k) = &last_key {
                if indent > cur_indent {
                    let sec = self.section_mut(&current);
                    if let Some(v) = sec.get_mut(k) {
                        v.push('\n');
                        v.push_str(stripped);
                    }
                    continue;
                }
            }
            if stripped.starts_with('[') && stripped.ends_with(']') {
                current = stripped[1..stripped.len() - 1].to_string();
                self.section_mut(&current);
                last_key = None;
                continue;
            }
            let pos = stripped.find(['=', ':']);
            if let Some(p) = pos {
                let key = stripped[..p].trim().to_lowercase();
                let value = stripped[p + 1..].trim().to_string();
                cur_indent = indent;
                self.section_mut(&current).insert(key.clone(), value);
                last_key = Some(key);
            }
        }
        // configparser strips trailing empty lines of multiline values
        for (_, sec) in self.sections.iter_mut() {
            for v in sec.values_mut() {
                while v.ends_with('\n') {
                    v.pop();
                }
            }
        }
    }

    fn section_mut(&mut self, name: &str) -> &mut HashMap<String, String> {
        if let Some(i) = self.sections.iter().position(|(n, _)| n == name) {
            return &mut self.sections[i].1;
        }
        self.sections.push((name.to_string(), HashMap::new()));
        &mut self.sections.last_mut().unwrap().1
    }

    pub fn get(&self, section: &str, option: &str) -> Option<String> {
        let key = option.to_lowercase();
        for (n, s) in &self.sections {
            if n == section {
                if let Some(v) = s.get(&key) {
                    return Some(v.clone());
                }
            }
        }
        if section != "DEFAULT" {
            return self.get("DEFAULT", option);
        }
        None
    }

    pub fn getint(&self, section: &str, option: &str) -> Result<i64> {
        let v = self.get(section, option).ok_or_else(|| Error::new(ErrorKind::Key, option.to_string()))?;
        crate::pystr::py_int(&v).ok_or_else(|| Error::value(format!("invalid literal for int(): {:?}", v)))
    }

    pub fn getfloat(&self, section: &str, option: &str) -> Result<f64> {
        let v = self.get(section, option).ok_or_else(|| Error::new(ErrorKind::Key, option.to_string()))?;
        v.trim().parse::<f64>().map_err(|_| Error::value(format!("could not convert string to float: {:?}", v)))
    }

    pub fn getboolean(&self, section: &str, option: &str) -> Result<bool> {
        let v = self.get(section, option).ok_or_else(|| Error::new(ErrorKind::Key, option.to_string()))?;
        match v.to_lowercase().as_str() {
            "1" | "yes" | "true" | "on" => Ok(true),
            "0" | "no" | "false" | "off" => Ok(false),
            _ => Err(Error::value(format!("Not a boolean: {}", v))),
        }
    }

    pub fn set(&mut self, section: &str, option: &str, value: &str) {
        self.section_mut(section).insert(option.to_lowercase(), value.to_string());
    }
}

/// use_config(filename, config)
pub fn use_config(filename: Option<&str>) -> Result<Config> {
    let mut config = Config::default();
    config.parse_into(DEFAULT_SETTINGS_CFG);
    if let Some(f) = filename {
        let p = std::path::Path::new(f);
        if !p.is_file() {
            return Err(Error::new(ErrorKind::FileNotFound, "The given config file does not exist"));
        }
        let text = std::fs::read_to_string(p).map_err(|e| Error::new(ErrorKind::OS, e.to_string()))?;
        config.parse_into(&text);
    }
    Ok(config)
}

pub static DEFAULT_CONFIG: LazyLock<Arc<Config>> = LazyLock::new(|| Arc::new(use_config(None).unwrap()));

pub const SUPPORTED_FMT_CLI: [&str; 7] = ["csv", "json", "html", "markdown", "txt", "xml", "xmltei"];

pub fn is_supported_format(f: &str) -> bool {
    f == "python" || SUPPORTED_FMT_CLI.contains(&f)
}

/// sanitize_source: encode("utf-8", "replace").decode() (Rust strings are always valid)
pub fn sanitize_source(source: Option<&str>) -> Option<String> {
    source.map(|s| s.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Balanced,
    Precision,
    Recall,
}

/// htmldate parameters (the subset of find_date keywords)
#[derive(Clone, Debug)]
pub struct DateParams {
    pub original_date: bool,
    pub extensive_search: bool,
    pub max_date: Option<String>,
    pub min_date: Option<String>,
    pub outputformat: String,
    pub url: Option<String>,
    pub deferred_url_extractor: bool,
    pub verbose: bool,
}

/// set_date_params(extensive)
pub fn set_date_params(extensive: bool) -> DateParams {
    DateParams {
        original_date: true,
        extensive_search: extensive,
        max_date: Some(crate::pydatetime::today_local_ymd()),
        min_date: None,
        outputformat: "%Y-%m-%d".to_string(),
        url: None,
        deferred_url_extractor: false,
        verbose: false,
    }
}

/// Deduplication setting: False, True (global cache) or a dedicated LRUCache
#[derive(Clone, Debug)]
pub enum Dedup {
    Off,
    Global,
    Cache(Arc<LruCache>),
}

impl Dedup {
    pub fn is_on(&self) -> bool {
        !matches!(self, Dedup::Off)
    }
}

#[derive(Clone, Debug)]
pub struct Extractor {
    pub config: Arc<Config>,
    pub format: String,
    pub fast: bool,
    pub focus: Focus,
    pub comments: bool,
    pub formatting: bool,
    pub links: bool,
    pub images: bool,
    pub tables: bool,
    pub dedup: Dedup,
    pub dedup_seen: Option<Rc<RefCell<HashSet<String>>>>,
    pub lang: Option<String>,
    pub min_extracted_size: i64,
    pub min_output_size: i64,
    pub min_output_comm_size: i64,
    pub min_duplcheck_size: i64,
    pub max_repetitions: i64,
    pub max_file_size: i64,
    pub min_file_size: i64,
    pub max_tree_size: Option<i64>,
    pub source: Option<String>,
    pub url: Option<String>,
    pub with_metadata: bool,
    pub only_with_metadata: bool,
    pub tei_validation: bool,
    pub date_params: DateParams,
    pub author_blacklist: Vec<String>,
    pub url_blacklist: Vec<String>,
    /// MANUALLY_CLEANED / MANUALLY_STRIPPED / CUT_EMPTY_ELEMS as modified by the user (trafilatura
    /// reads the module-level collections at call time); None: the defaults
    pub tag_lists: Option<Arc<TagLists>>,
}

/// User versions of the tag collections of trafilatura.settings
#[derive(Clone, Debug, PartialEq)]
pub struct TagLists {
    pub cleaned: Vec<String>,
    pub stripped: Vec<String>,
    pub cut_empty: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ExtractorArgs {
    pub config: Option<Arc<Config>>,
    pub output_format: Option<String>,
    pub fast: bool,
    pub precision: bool,
    pub recall: bool,
    pub comments: Option<bool>,
    pub formatting: Option<bool>,
    pub links: bool,
    pub images: bool,
    pub tables: Option<bool>,
    pub dedup: Option<Dedup>,
    pub lang: Option<String>,
    pub url: Option<String>,
    pub source: Option<String>,
    pub with_metadata: bool,
    pub only_with_metadata: bool,
    pub tei_validation: bool,
    pub author_blacklist: Option<Vec<String>>,
    pub url_blacklist: Option<Vec<String>>,
    pub date_params: Option<DateParamsOverride>,
}

/// user-supplied htmldate parameters merged over the defaults
#[derive(Clone, Debug, Default)]
pub struct DateParamsOverride {
    pub original_date: Option<bool>,
    pub extensive_search: Option<bool>,
    pub max_date: Option<Option<String>>,
    pub min_date: Option<Option<String>>,
    pub outputformat: Option<String>,
    pub url: Option<Option<String>>,
    pub deferred_url_extractor: Option<bool>,
    pub verbose: Option<bool>,
}

impl DateParams {
    pub fn merge(mut self, o: &DateParamsOverride) -> DateParams {
        if let Some(v) = o.original_date {
            self.original_date = v;
        }
        if let Some(v) = o.extensive_search {
            self.extensive_search = v;
        }
        if let Some(v) = &o.max_date {
            self.max_date = v.clone();
        }
        if let Some(v) = &o.min_date {
            self.min_date = v.clone();
        }
        if let Some(v) = &o.outputformat {
            self.outputformat = v.clone();
        }
        if let Some(v) = &o.url {
            self.url = v.clone();
        }
        if let Some(v) = o.deferred_url_extractor {
            self.deferred_url_extractor = v;
        }
        if let Some(v) = o.verbose {
            self.verbose = v;
        }
        self
    }
}

fn get_optional_int(config: &Config, option: &str) -> Option<i64> {
    let v = config.get("DEFAULT", option).unwrap_or_default();
    let v = crate::pystr::strip(&v);
    if crate::pystr::isdigit(v) {
        crate::pystr::py_int(v)
    } else {
        None
    }
}

impl Extractor {
    pub fn new(a: ExtractorArgs) -> Result<Extractor> {
        let output_format = a.output_format.clone().unwrap_or_else(|| "txt".to_string());
        if !is_supported_format(&output_format) {
            return Err(Error::value(
                "Cannot set format, must be one of: csv, html, json, markdown, python, txt, xml, xmltei",
            ));
        }
        // url or source
        let source = sanitize_source(match a.url.as_deref() {
            Some(u) if !u.is_empty() => Some(u),
            _ => a.source.as_deref(),
        });
        let config = a.config.clone().unwrap_or_else(|| DEFAULT_CONFIG.clone());
        let formatting = match a.formatting {
            None => output_format == "markdown",
            Some(f) => f,
        };
        let date_params = set_date_params(config.getboolean("DEFAULT", "EXTENSIVE_DATE_SEARCH")?);
        let date_params = match &a.date_params {
            Some(o) => date_params.merge(o),
            None => date_params,
        };
        let url_blacklist = a.url_blacklist.clone().unwrap_or_default();
        let author_blacklist = a.author_blacklist.clone().unwrap_or_default();
        Ok(Extractor {
            min_extracted_size: config.getint("DEFAULT", "MIN_EXTRACTED_SIZE")?,
            min_output_size: config.getint("DEFAULT", "MIN_OUTPUT_SIZE")?,
            min_output_comm_size: config.getint("DEFAULT", "MIN_OUTPUT_COMM_SIZE")?,
            min_duplcheck_size: config.getint("DEFAULT", "MIN_DUPLCHECK_SIZE")?,
            max_repetitions: config.getint("DEFAULT", "MAX_REPETITIONS")?,
            max_file_size: config.getint("DEFAULT", "MAX_FILE_SIZE")?,
            min_file_size: config.getint("DEFAULT", "MIN_FILE_SIZE")?,
            max_tree_size: get_optional_int(&config, "MAX_TREE_SIZE"),
            fast: a.fast,
            focus: if a.recall {
                Focus::Recall
            } else if a.precision {
                Focus::Precision
            } else {
                Focus::Balanced
            },
            comments: a.comments.unwrap_or(true),
            formatting,
            links: a.links,
            images: a.images,
            tables: a.tables.unwrap_or(true),
            dedup: a.dedup.clone().unwrap_or(Dedup::Off),
            dedup_seen: None,
            lang: a.lang.clone(),
            url: a.url.clone(),
            only_with_metadata: a.only_with_metadata,
            tei_validation: a.tei_validation,
            with_metadata: a.with_metadata
                || a.only_with_metadata
                || !url_blacklist.is_empty()
                || !author_blacklist.is_empty()
                || output_format == "xmltei",
            author_blacklist,
            url_blacklist,
            date_params,
            source,
            format: output_format,
            config,
            tag_lists: None,
        })
    }
}

/// trafilatura.settings.Document
#[derive(Clone, Debug, Default)]
pub struct Document {
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: Option<String>,
    pub hostname: Option<String>,
    pub description: Option<String>,
    pub sitename: Option<String>,
    pub date: Option<String>,
    pub categories: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub fingerprint: Option<String>,
    pub id: Option<String>,
    pub license: Option<String>,
    pub body: Option<Node>,
    pub comments: Option<String>,
    pub commentsbody: Option<Node>,
    pub raw_text: Option<String>,
    pub text: Option<String>,
    pub language: Option<String>,
    pub image: Option<String>,
    pub pagetype: Option<String>,
    pub filedate: Option<String>,
}

pub const LIST_SLOTS: [&str; 2] = ["categories", "tags"];

// Safety checks
pub const LRU_SIZE: usize = 4096;
pub const MAX_FILES_PER_DIRECTORY: usize = 1000;
pub const FILENAME_LEN: usize = 8;
pub const MAX_LINKS: usize = 1_000_000;
pub const MAX_FEEDS_CHECKED: usize = 1000;
pub const MAX_SITEMAPS_SEEN: usize = 10_000;

pub const CUT_EMPTY_ELEMS: &[&str] = &[
    "article", "b", "blockquote", "dd", "div", "dt", "em", "h1", "h2", "h3", "h4", "h5", "h6", "i", "li", "main",
    "p", "pre", "q", "section", "span", "strong",
];

pub const MANUALLY_CLEANED: &[&str] = &[
    "aside", "embed", "fencedframe", "footer", "form", "head", "iframe", "menu", "object", "script", "applet",
    "audio", "canvas", "figure", "map", "picture", "svg", "video", "area", "blink", "button", "datalist", "dialog",
    "frame", "frameset", "fieldset", "link", "input", "label", "legend", "marquee", "math", "menuitem", "nav",
    "noindex", "noscript", "optgroup", "option", "output", "param", "progress", "rp", "rt", "rtc", "select",
    "source", "style", "track", "textarea", "time", "use",
];

pub const MANUALLY_STRIPPED: &[&str] = &[
    "abbr", "acronym", "address", "bdi", "bdo", "big", "cite", "data", "dfn", "font", "hgroup", "img", "ins",
    "mark", "meta", "nobr", "ruby", "small", "tbody", "template", "tfoot", "thead", "wbr",
];

pub const COOKIE_CONSENT_RE: &str = "cookie[-_]?(?:banner|bar|consent|law|notice|policy|description)|notice[-_]{0,2}cookie|consent[-_]?(?:banner|manager|sdk)|borlabs|cookiebot|cmplz|onetrust|moove[-_]?gdpr";

pub const TAG_CATALOG: &[&str] = &["code", "del", "head", "hi", "lb", "list", "p", "quote"];

pub const MIN_DUPLICATE_LENGTH: usize = 50;
pub const DEDUPE_SCAN_CAP: usize = 200_000;

pub const INLINE_CONSUMING: &[&str] = &["hi", "ref", "del"];
pub const INLINE_FORMATTABLE: &[&str] = &["hi", "ref", "del", "code"];
pub const INLINE_CARRIED: &[&str] = &["hi", "ref", "del", "code", "graphic"];
