//! Port of htmldate 1.11.0 (core, extractors, validators, utils).

use crate::dom::{Method, Node, Tags};
use crate::errors::{Error, ErrorKind, Result};
use crate::pydatetime::DateTime;
use crate::pyre::{self, Match, Regex};
use crate::pystr;
use crate::settings::DateParams;
use crate::utils::HtmlInput;
use crate::xpath;
use indexmap::IndexMap;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;

// --- settings -------------------------------------------------------------------------

const MAX_POSSIBLE_CANDIDATES: usize = 1000;
const MIN_SEGMENT_LEN: usize = 6;
const MAX_SEGMENT_LEN: usize = 52;
const CACHE_SIZE: usize = 8192;
const CLEANING_LIST: [&str; 18] = [
    "applet", "audio", "canvas", "datalist", "embed", "frame", "frameset", "iframe", "label", "map", "math",
    "noframes", "object", "picture", "rdf", "svg", "track", "video",
];

fn min_date_default() -> DateTime {
    DateTime::ymd(1995, 1, 1).unwrap()
}

/// Extraction options (htmldate.utils.Extractor)
#[derive(Clone, Debug)]
pub struct Extractor {
    pub extensive: bool,
    pub max: DateTime,
    pub min: DateTime,
    pub original: bool,
    pub format: String,
}

// --- regexes ---------------------------------------------------------------------------

const DAY_RE: &str = "[0-3]?[0-9]";
const MONTH_RE: &str = "[0-1]?[0-9]";
const YEAR_RE: &str = "(?:199[0-9]|20[0-3][0-9])";
const TIME_TZ_RE: &str = r"[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?";
const MONTH_WORD: &str = r"(?<![^\W\d_])[^\W\d_]{3,}";

fn re(p: String) -> Regex {
    Regex::new(&p).unwrap_or_else(|e| panic!("{}: {:?}", p, e))
}
fn re_i(p: String) -> Regex {
    Regex::with_flags(&p, pyre::I).unwrap_or_else(|e| panic!("{}: {:?}", p, e))
}

static YMD_NO_SEP_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"\b(\d{8})\b".into()));
static YMD_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    re(format!(
        r"(?:\D|^)(?:(?P<year>{y})[\-/.](?P<month>{m})[\-/.](?P<day>{d})|(?P<day2>{d})[\-/.](?P<month2>{m})[\-/.](?P<year2>\d{{2,4}}))(?:\D|$)",
        y = YEAR_RE,
        m = MONTH_RE,
        d = DAY_RE
    ))
});
static YM_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    re(format!(
        r"(?:\D|^)(?:(?P<year>{y})[\-/.](?P<month>{m})|(?P<month2>{m})[\-/.](?P<year2>{y}))(?:\D|$)",
        y = YEAR_RE,
        m = MONTH_RE
    ))
});
static LONG_TEXT_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    re_i(format!(
        r"(?P<month>{mw})\s(?P<day>{d})(?:st|nd|rd|th)?,? (?P<year>{y})|(?P<day2>{d})(?:st|nd|rd|th|\.)? (?:of )?(?P<month2>{mw})[,.]? (?P<year2>{y})",
        mw = MONTH_WORD,
        d = DAY_RE,
        y = YEAR_RE
    ))
});
static COMPLETE_URL: LazyLock<Regex> =
    LazyLock::new(|| re(format!(r"\D({y})[/_-]({m})[/_-]({d})(?:\D|$)", y = YEAR_RE, m = MONTH_RE, d = DAY_RE)));
static JSON_MODIFIED: LazyLock<Regex> = LazyLock::new(|| {
    re_i(format!(r#""dateModified": ?"({y}-{m}-{d})({t})?"#, y = YEAR_RE, m = MONTH_RE, d = DAY_RE, t = TIME_TZ_RE))
});
static JSON_PUBLISHED: LazyLock<Regex> = LazyLock::new(|| {
    re_i(format!(r#""datePublished": ?"({y}-{m}-{d})({t})?"#, y = YEAR_RE, m = MONTH_RE, d = DAY_RE, t = TIME_TZ_RE))
});

const MONTHS: [&[&str]; 12] = [
    &["jan", "januar", "jänner", "january", "januari", "janvier", "ocak", "oca"],
    &["feb", "februar", "feber", "february", "februari", "février", "şubat", "şub"],
    &["mar", "mär", "märz", "march", "maret", "mart", "mars"],
    &["apr", "april", "avril", "nisan", "nis"],
    &["may", "mai", "mei", "mayıs"],
    &["jun", "juni", "june", "juin", "haziran", "haz"],
    &["jul", "juli", "july", "juillet", "temmuz", "tem"],
    &["aug", "august", "agustus", "ağustos", "ağu", "aout"],
    &["sep", "september", "septembre", "eylül", "eyl"],
    &["oct", "oktober", "october", "octobre", "okt", "ekim", "eki"],
    &["nov", "november", "kasım", "kas", "novembre"],
    &["dec", "dez", "dezember", "december", "desember", "décembre", "aralık", "ara"],
];

fn fold_month_name(token: &str) -> String {
    pystr::lower(&token.replace('ı', "i").replace('İ', "i"))
}

static MONTH_NUMBERS: LazyLock<HashMap<String, u32>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    for (i, names) in MONTHS.iter().enumerate() {
        for n in names.iter() {
            m.insert(fold_month_name(n), i as u32 + 1);
        }
    }
    m
});

static TEXT_DATE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"[.:,_/ -]".into()));
static YEAR_OR_MONTH: LazyLock<Regex> = LazyLock::new(|| {
    let names: Vec<String> = MONTHS.iter().flat_map(|t| t.iter()).map(|n| pyre::escape(n)).collect();
    re_i(format!(r"(?<!\d)\d{{4}}(?!\d)|\b(?:{})\b", names.join("|")))
});
static DAY_TOKEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?<!\d)\d{1,2}(?!\d)".into()));
static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[^\W\d_]{3,}".into()));
static DISCARD_PATTERNS: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^\d{2}:\d{2}(?: |:|$)|",
        r"^\D*\d{4}\D*$|",
        r"[$€¥Ұ£¢₽₱฿#₹]|",
        r"[A-Z]{3}[^A-Z]|",
        r"(?:^|\D)(?:\+\d{2}|\d{3}|\d{5})\D|",
        r"ftps?|https?|sftp|",
        r"\.(?:com|net|org|info|gov|edu|de|fr|io)\b|",
        r"IBAN|[A-Z]{2}[0-9]{2}|",
        r"®"
    )
    .into())
});
static DATE_CORE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"[0-9]{1,4}[./][0-9]{1,2}[./][0-9]{2,4}".into()));
static TEXT_PATTERNS: LazyLock<Regex> = LazyLock::new(|| {
    re_i(concat!(
        r#"(?:date[^0-9"]{,20}|updated|last-modified|published|posted|on)[ :]{0,9}?([0-9]{1,4})[./]([0-9]{1,2})[./]([0-9]{2,4})|"#,
        r"(?:Datum|Stand|Veröffentlicht am):? ?([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{2,4})|",
        r"(?:güncellen?me|yayı(?:m|n)lan?ma) {0,9}?(?:tarihi)? {0,9}?:? {0,9}?([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4})|",
        r"([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4}) {0,9}?(?:'de|'da|'te|'ta|’de|’da|’te|’ta|tarihinde) {0,9}(?:güncellendi|yayı(?:m|n)landı)"
    )
    .into())
});

// core.py patterns
static NON_DIGITS_REGEX: LazyLock<Regex> = LazyLock::new(|| re(r"\D+$".into()));
static TIMESTAMP_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(format!("({y}-{m}-{d})({t})", y = YEAR_RE, m = MONTH_RE, d = DAY_RE, t = TIME_TZ_RE)));
static TIMESTAMP_LOOSE_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(format!("({y}-{m}-{d})({t})?", y = YEAR_RE, m = MONTH_RE, d = DAY_RE, t = TIME_TZ_RE)));
static THREE_COMP_REGEX_A: LazyLock<Regex> =
    LazyLock::new(|| re(format!("({d})[/.-]({m})[/.-]({y})", d = DAY_RE, m = MONTH_RE, y = YEAR_RE)));
static THREE_COMP_REGEX_B: LazyLock<Regex> = LazyLock::new(|| {
    re(format!("({d})/({m})/([0-9]{{2}})|({d})[.-]({m})[.-]([0-9]{{2}})", d = DAY_RE, m = MONTH_RE))
});
static TWO_COMP_REGEX: LazyLock<Regex> = LazyLock::new(|| re(format!("({m})[/.-]({y})", m = MONTH_RE, y = YEAR_RE)));
static YEAR_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(format!(r"^\D?({})", YEAR_RE)));
static COPYRIGHT_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(format!(r"(?:©|\&copy;|Copyright|\(c\))\D{{0,99}}(?:{y})?-?({y})\D", y = YEAR_RE)));
static THREE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"/([0-9]{4}/[0-9]{2}/[0-9]{2})[01/]".into()));
static THREE_LOOSE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"\D([0-9]{4}[/.-][0-9]{2}[/.-][0-9]{2})\D".into()));
static THREE_LOOSE_CATCH: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{4})[/.-]([0-9]{2})[/.-]([0-9]{2})".into()));
static SELECT_YMD_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(format!(r"\D({d}[/.-]{m}[/.-][0-9]{{4}})\D", d = DAY_RE, m = MONTH_RE)));
static SELECT_YMD_YEAR: LazyLock<Regex> = LazyLock::new(|| re(format!(r"({})\D?$", YEAR_RE)));
static DATESTRINGS_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(r"(\D19[0-9]{2}[01][0-9][0-3][0-9]\D|\D20[0-9]{2}[01][0-9][0-3][0-9]\D)".into()));
static DATESTRINGS_CATCH: LazyLock<Regex> = LazyLock::new(|| re(format!("({})([01][0-9])([0-3][0-9])", YEAR_RE)));
static SLASHES_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    re(format!(r"\D({d}/{m}/[0129][0-9]|[0-3][0-9]\.[01][0-9]\.[0129][0-9])\D", d = DAY_RE, m = MONTH_RE))
});
static SLASHES_YEAR: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{2})$".into()));
static YYYYMM_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"\D([12][0-9]{3}[/.-](?:1[0-2]|0[1-9]))\D".into()));
static YYYYMM_CATCH: LazyLock<Regex> = LazyLock::new(|| re(format!("({})[/.-](1[0-2]|0[1-9])", YEAR_RE)));
static MMYYYY_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(format!(r"\D({m}[/.-][12][0-9]{{3}})\D", m = MONTH_RE)));
static SIMPLE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(format!(r"(?<!w3.org)\D({})\D", YEAR_RE)));
static ID_CLASS_CUES: LazyLock<Regex> = LazyLock::new(|| re("[Mm]eta|time|publish|footer".into()));
static CLASS_CUES: LazyLock<Regex> = LazyLock::new(|| {
    re("info|post_detail|block-content|byline|subline|posted|submitted|created-post|publication|author|autor|field-content|fa-clock-o|fa-calendar|fecha|parution".into())
});

const FAST_TAGS: [&str; 9] = ["div", "h2", "h3", "h4", "li", "p", "span", "time", "ul"];
const ALWAYS_TAGS: [&str; 2] = ["footer", "small"];
const FREE_TEXT_EXPRESSIONS: &str =
    ".//*[self::div or self::h2 or self::h3 or self::h4 or self::li or self::p or self::span or self::time or self::ul]/text()";
const DISCARD_EXPRESSIONS: &str = r#".//div[@id="wm-ipp-base" or @id="wm-ipp"]"#;
const TIME_TZ_DIRECTIVES: [&str; 10] = ["%H", "%I", "%M", "%S", "%f", "%z", "%Z", "%p", "%X", "%c"];
const REFERENCE_FORMAT: &str = "%Y-%m-%dT%H:%M:%S.%f%z";

const DATE_ATTRIBUTES: &[&str] = &[
    "analyticsattributes.articledate", "article.created", "article_date_original", "article:post_date",
    "article.published", "article:published", "article:published_date", "article:published_time",
    "article:publicationdate", "bt:pubdate", "citation_date", "citation_publication_date", "content_create_date",
    "created", "cxenseparse:recs:publishtime", "date", "date_created", "date_published", "datecreated",
    "dateposted", "datepublished", "dc.date", "dc.created", "dc.date.created", "dc.date.issued",
    "dc.date.publication", "dcsext.articlefirstpublished", "dcterms.created", "dcterms.date", "dcterms.issued",
    "dc:created", "dc:date", "displaydate", "doc_date", "field-name-post-date", "gentime",
    "mediator_published_time", "meta", "og:article:published", "og:article:published_time", "og:datepublished",
    "og:pubdate", "og:publish_date", "og:published_time", "og:question:published_time", "og:regdate",
    "originalpublicationdate", "parsely-pub-date", "pdate", "ptime", "pubdate", "publishdate", "publish_date",
    "publish_time", "publish-date", "published-date", "published_date", "published_time", "publisheddate",
    "publication_date", "rbpubdate", "release_date", "rnews:datepublished", "sailthru.date",
    "shareaholic:article_published_time", "timestamp", "twt-published-at", "video:release_date",
    "vr:published_time",
];
const NAME_MODIFIED: &[&str] = &["lastdate", "lastmod", "lastmodified", "last-modified", "modified", "utime"];
const PROPERTY_MODIFIED: &[&str] = &[
    "article:modified", "article:modified_date", "article:modified_time", "article:post_modified", "bt:moddate",
    "datemodified", "dc.modified", "dcterms.modified", "lastmodified", "modified_time", "modificationdate",
    "og:article:modified_time", "og:modified_time", "og:updated_time", "release_date", "revision_date",
    "updated_time",
];
const ITEMPROP_ATTRS_ORIGINAL: &[&str] = &["datecreated", "datepublished", "pubyear"];
const ITEMPROP_ATTRS_MODIFIED: &[&str] = &["datemodified", "dateupdate"];
const CLASS_ATTRS: &[&str] = &["date-published", "published", "time published"];

// --- small Python helpers ------------------------------------------------------------------

fn trim_text(s: &str) -> String {
    pystr::split_ws(s).join(" ")
}

fn int(s: &str) -> Result<i64> {
    pystr::py_int(s).ok_or_else(|| Error::value(format!("invalid literal for int() with base 10: {:?}", s)))
}

fn slice(s: &str, a: usize, b: usize) -> &str {
    pystr::slice_chars(s, a, b)
}

/// byte offset `n` characters before `pos` (saturating)
fn back_chars(s: &str, pos: usize, n: usize) -> usize {
    let mut p = pos;
    for _ in 0..n {
        if p == 0 {
            break;
        }
        p -= 1;
        while !s.is_char_boundary(p) {
            p -= 1;
        }
    }
    p
}

/// byte offset `n` characters after `pos` (saturating)
fn fwd_chars(s: &str, pos: usize, n: usize) -> usize {
    let mut p = pos;
    for _ in 0..n {
        if p >= s.len() {
            break;
        }
        p += s[p..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    p
}

fn next_char(s: &str, pos: usize) -> usize {
    fwd_chars(s, pos, 1)
}

fn dt_key(d: &DateTime) -> String {
    format!("{:?}", d)
}

// --- validators -----------------------------------------------------------------------------

fn is_in_range(d: &DateTime, earliest: &DateTime, latest: &DateTime) -> bool {
    if !(earliest.year <= d.year && d.year <= latest.year) {
        return false;
    }
    let t = d.timestamp();
    earliest.timestamp() <= t && t <= latest.timestamp()
}

thread_local! {
    static PARSE_VALIDATE_CACHE: RefCell<HashMap<(String, String, String, String), bool>> = RefCell::new(HashMap::new());
    static TRY_DATE_CACHE: RefCell<HashMap<(String, String, bool, String, String), Option<String>>> = RefCell::new(HashMap::new());
    static FILTER_YMD_CACHE: RefCell<HashMap<(Option<Vec<Option<String>>>, i64, String, String, String), Option<String>>> = RefCell::new(HashMap::new());
}

/// is_valid_date with a string input (cached `_parse_and_validate`)
fn is_valid_date_str(date_input: &str, outputformat: &str, earliest: &DateTime, latest: &DateTime) -> bool {
    let key = (date_input.to_string(), outputformat.to_string(), dt_key(earliest), dt_key(latest));
    if let Some(v) = PARSE_VALIDATE_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return v;
    }
    let parsed = if outputformat == "%Y-%m-%d" {
        let positional = (|| -> Result<DateTime> {
            DateTime::ymd(int(slice(date_input, 0, 4))?, int(slice(date_input, 5, 7))?, int(slice(date_input, 8, 10))?)
        })();
        match positional {
            Ok(d) => Ok(d),
            Err(_) => DateTime::strptime(date_input, outputformat),
        }
    } else {
        DateTime::strptime(date_input, outputformat)
    };
    let result = match parsed {
        Ok(d) => is_in_range(&d, earliest, latest),
        Err(_) => false,
    };
    PARSE_VALIDATE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= CACHE_SIZE {
            c.clear();
        }
        c.insert(key, result);
    });
    result
}

fn validate_and_convert(date_input: Option<&DateTime>, outputformat: &str, earliest: &DateTime, latest: &DateTime) -> Option<String> {
    let d = date_input?;
    if is_in_range(d, earliest, latest) {
        Some(d.strftime(outputformat))
    } else {
        None
    }
}

fn is_valid_format(outputformat: &str) -> bool {
    // datetime(2017, 9, 1).strftime() does not fail for str formats on this platform
    outputformat.contains('%')
}

fn correct_year(year: i64) -> i64 {
    if year < 100 {
        year + if year >= 90 { 1900 } else { 2000 }
    } else {
        year
    }
}

/// Counter preserving first-insertion order
type Counter = IndexMap<String, usize>;

fn plausible_year_filter(htmlstring: &str, pattern: &Regex, yearpat: &Regex, earliest: &DateTime, latest: &DateTime) -> Result<Counter> {
    let mut occurrences: Counter = IndexMap::new();
    for m in pattern.findall(htmlstring) {
        // patterns used here have exactly one group
        let item = m.first().copied().unwrap_or("");
        *occurrences.entry(item.to_string()).or_insert(0) += 1;
    }
    let (min_year, max_year) = (earliest.year as i64, latest.year as i64);
    let keys: Vec<String> = occurrences.keys().cloned().collect();
    for item in keys {
        let year_match = match yearpat.search(&item) {
            None => {
                occurrences.shift_remove(&item);
                continue;
            }
            Some(m) => m,
        };
        let potential_year = correct_year(int(year_match.group(1).unwrap_or(""))?);
        if !(min_year <= potential_year && potential_year <= max_year) {
            occurrences.shift_remove(&item);
        }
    }
    Ok(occurrences)
}

fn update_reference(reference: Option<DateTime>, candidate: DateTime, original: bool) -> DateTime {
    match reference {
        None => candidate,
        Some(r) => {
            if original {
                if candidate.naive_key() < r.naive_key() { candidate } else { r }
            } else if candidate.naive_key() > r.naive_key() {
                candidate
            } else {
                r
            }
        }
    }
}

fn compare_values(reference: Option<DateTime>, attempt: &str, options: &Extractor) -> Option<DateTime> {
    let candidate = match DateTime::fromisoformat(attempt) {
        Ok(c) => c,
        Err(_) => match DateTime::strptime(attempt, REFERENCE_FORMAT) {
            Ok(c) => c,
            Err(_) => return reference,
        },
    };
    Some(update_reference(reference, candidate, options.original))
}

fn convert_date(datestring: &str, inputformat: &str, outputformat: &str) -> Result<String> {
    Ok(DateTime::strptime(datestring, inputformat)?.strftime(outputformat))
}

fn filter_ymd_candidate(bestmatch: Option<Vec<Option<String>>>, copyear: i64, options: &Extractor) -> Result<Option<String>> {
    let key = (bestmatch.clone(), copyear, options.format.clone(), dt_key(&options.min), dt_key(&options.max));
    if let Some(v) = FILTER_YMD_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(v);
    }
    let result = (|| -> Result<Option<String>> {
        let bm = match &bestmatch {
            None => return Ok(None),
            Some(b) => b,
        };
        let mut parts = Vec::new();
        for g in bm.iter().take(3) {
            match g {
                Some(s) => parts.push(s.clone()),
                None => return Err(Error::type_("sequence item: expected str instance, NoneType found")),
            }
        }
        let pagedate = parts.join("-");
        if is_valid_date_str(&pagedate, "%Y-%m-%d", &options.min, &options.max)
            && (copyear == 0 || int(bm[0].as_deref().unwrap_or(""))? >= copyear)
        {
            return Ok(Some(convert_date(&pagedate, "%Y-%m-%d", &options.format)?));
        }
        Ok(None)
    })()?;
    FILTER_YMD_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= CACHE_SIZE {
            c.clear();
        }
        c.insert(key, result.clone());
    });
    Ok(result)
}

fn check_extracted_reference(reference: Option<&DateTime>, options: &Extractor) -> Option<String> {
    let r = reference?;
    if is_in_range(r, &options.min, &options.max) {
        Some(r.strftime(&options.format))
    } else {
        None
    }
}

fn check_date_input(date_object: Option<&str>, default: DateTime) -> DateTime {
    match date_object {
        Some(s) => DateTime::fromisoformat(s).unwrap_or(default),
        None => default,
    }
}

fn get_max_date(max_date: Option<&str>) -> DateTime {
    let now = DateTime::now_local();
    let end = DateTime::new(now.year as i64, now.month as i64, now.day as i64, 23, 59, 59, 999_999, None).unwrap();
    check_date_input(max_date, end)
}

fn get_min_date(min_date: Option<&str>) -> DateTime {
    check_date_input(min_date, min_date_default())
}

// --- extractors -----------------------------------------------------------------------------

fn try_swap_values(day: i64, month: i64) -> (i64, i64) {
    if month > 12 && day <= 12 {
        (month, day)
    } else {
        (day, month)
    }
}

fn build_dmy(day: i64, month: i64, year: i64) -> Result<DateTime> {
    let year = correct_year(year);
    let (day, month) = try_swap_values(day, month);
    DateTime::ymd(year, month, day)
}

/// regex_parse(string)
pub fn regex_parse(string: &str) -> Result<Option<DateTime>> {
    let mut pos = 0usize;
    while pos <= string.len() {
        let m = match LONG_TEXT_PATTERN.search_at(string, pos) {
            None => break,
            Some(m) => m,
        };
        let raw = m.name("month").or(m.name("month2")).unwrap_or("");
        let mut word = fold_month_name(raw);
        if m.name("month").is_some() {
            let n = word.chars().count();
            word = pystr::suffix_from_chars(&word, n.saturating_sub(12)).to_string();
            let n = word.chars().count();
            let mut found = None;
            for i in 0..n.saturating_sub(2) {
                let suf = pystr::suffix_from_chars(&word, i);
                if MONTH_NUMBERS.contains_key(suf) {
                    found = Some(suf.to_string());
                    break;
                }
            }
            if let Some(f) = found {
                word = f;
            }
        }
        let month = match MONTH_NUMBERS.get(&word) {
            None => {
                pos = next_char(string, m.start());
                continue;
            }
            Some(mo) => *mo as i64,
        };
        let day = int(m.name("day").or(m.name("day2")).unwrap_or(""))?;
        let year = int(m.name("year").or(m.name("year2")).unwrap_or(""))?;
        match build_dmy(day, month, year) {
            Ok(d) => return Ok(Some(d)),
            Err(e) if e.is_value_error() => {
                pos = m.end();
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

fn parse_yyyymmdd(digits: &str) -> Result<DateTime> {
    DateTime::ymd(int(slice(digits, 0, 4))?, int(slice(digits, 4, 6))?, int(slice(digits, 6, 8))?)
}

/// custom_parse: candidates in decreasing priority, first valid one wins
fn custom_parse(string: &str, outputformat: &str, min_date: &DateTime, max_date: &DateTime) -> Result<Option<String>> {
    let check = |c: Option<DateTime>| validate_and_convert(c.as_ref(), outputformat, min_date, max_date);
    // 1. shortcut
    let first4 = slice(string, 0, 4);
    if pystr::isdigit(first4) {
        let mut candidate = None;
        if pystr::isdigit(slice(string, 4, 8)) {
            if let Ok(d) = parse_yyyymmdd(string) {
                candidate = Some(d);
            }
        } else {
            match DateTime::fromisoformat(string) {
                Ok(d) => candidate = Some(d),
                Err(_) => match crate::dateutil_parser::parse(string) {
                    Ok(d) => candidate = Some(d),
                    Err(e) if matches!(e.kind, ErrorKind::Overflow | ErrorKind::Type | ErrorKind::Value) => {}
                    Err(e) => return Err(e),
                },
            }
        }
        if let Some(r) = check(candidate) {
            return Ok(Some(r));
        }
    }
    // 2. YYYYMMDD
    if let Some(m) = YMD_NO_SEP_PATTERN.search(string) {
        if let Ok(d) = parse_yyyymmdd(m.group(1).unwrap_or("")) {
            if let Some(r) = check(Some(d)) {
                return Ok(Some(r));
            }
        }
    }
    // 3. YMD / DMY
    if let Some(m) = YMD_PATTERN.search(string) {
        let c = if m.lastgroup() == Some("day") {
            (|| DateTime::ymd(int(m.name("year").unwrap_or(""))?, int(m.name("month").unwrap_or(""))?, int(m.name("day").unwrap_or(""))?))()
        } else {
            (|| build_dmy(int(m.name("day2").unwrap_or(""))?, int(m.name("month2").unwrap_or(""))?, int(m.name("year2").unwrap_or(""))?))()
        };
        if let Ok(d) = c {
            if let Some(r) = check(Some(d)) {
                return Ok(Some(r));
            }
        }
    }
    // 4. Y-M / M-Y
    if let Some(m) = YM_PATTERN.search(string) {
        let year = m.name("year").or(m.name("year2")).unwrap_or("");
        let month = m.name("month").or(m.name("month2")).unwrap_or("");
        if let Ok(d) = (|| DateTime::ymd(int(year)?, int(month)?, 1))() {
            if let Some(r) = check(Some(d)) {
                return Ok(Some(r));
            }
        }
    }
    // 5. text patterns
    Ok(check(regex_parse(string)?))
}

fn has_date_cue(string: &str, min_date: &DateTime, max_date: &DateTime) -> Result<bool> {
    if let Some(m) = YEAR_OR_MONTH.search(string) {
        let s = m.as_str();
        if !pystr::isdigit(s) {
            return Ok(true);
        }
        let y = int(s)?;
        return Ok(min_date.year as i64 <= y && y <= max_date.year as i64);
    }
    let words = crate::dateparser::month_words();
    Ok(WORD.findall_str(string).iter().any(|w| words.contains(&fold_month_name(w))))
}

fn external_date(string: &str) -> Result<Option<DateTime>> {
    match crate::dateparser::get_date_obj(string) {
        Ok(d) => Ok(d),
        Err(e) if matches!(e.kind, ErrorKind::Overflow | ErrorKind::Value | ErrorKind::JsonDecode) => Ok(None),
        Err(e) => Err(e),
    }
}

/// try_date_expr (lru-cached in Python)
pub fn try_date_expr(string: Option<&str>, outputformat: &str, extensive_search: bool, min_date: &DateTime, max_date: &DateTime) -> Result<Option<String>> {
    let string = match string {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(None),
    };
    let key = (string.to_string(), outputformat.to_string(), extensive_search, dt_key(min_date), dt_key(max_date));
    if let Some(v) = TRY_DATE_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(v);
    }
    let result = try_date_expr_inner(string, outputformat, extensive_search, min_date, max_date)?;
    TRY_DATE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= CACHE_SIZE {
            c.clear();
        }
        c.insert(key, result.clone());
    });
    Ok(result)
}

fn try_date_expr_inner(string: &str, outputformat: &str, extensive_search: bool, min_date: &DateTime, max_date: &DateTime) -> Result<Option<String>> {
    let trimmed = trim_text(string);
    let string = pystr::prefix_chars(&trimmed, MAX_SEGMENT_LEN);
    let ndigits = string.chars().filter(|c| pystr::is_digit_c(*c)).count();
    if string.is_empty() || !(4..=18).contains(&ndigits) {
        return Ok(None);
    }
    if DISCARD_PATTERNS.is_search_match(string) {
        return Ok(None);
    }
    if let Some(r) = custom_parse(string, outputformat, min_date, max_date)? {
        return Ok(Some(r));
    }
    if extensive_search
        && TEXT_DATE_PATTERN.is_search_match(string)
        && DAY_TOKEN.is_search_match(string)
        && has_date_cue(string, min_date, max_date)?
    {
        let d = external_date(string)?;
        return Ok(validate_and_convert(d.as_ref(), outputformat, min_date, max_date));
    }
    Ok(None)
}

fn try_date_expr_opts(string: Option<&str>, options: &Extractor) -> Result<Option<String>> {
    try_date_expr(string, &options.format, options.extensive, &options.min, &options.max)
}

fn extract_url_date(testurl: Option<&str>, options: &Extractor) -> Option<String> {
    let url = testurl?;
    let m = COMPLETE_URL.search(url)?;
    let d = (|| DateTime::ymd(int(m.group(1)?).ok()?, int(m.group(2)?).ok()?, int(m.group(3)?).ok()?).ok())()?;
    validate_and_convert(Some(&d), &options.format, &options.min, &options.max)
}

fn img_search(tree: Node, options: &Extractor) -> Option<String> {
    let element = tree.find(r#".//meta[@property="og:image"][@content]"#)?;
    extract_url_date(element.get("content").as_deref(), options)
}

fn pattern_search(text: &str, date_pattern: &Regex, options: &Extractor) -> Result<Option<String>> {
    let m = match date_pattern.search(text) {
        None => return Ok(None),
        Some(m) => m,
    };
    let g1 = m.group(1).unwrap_or("");
    if !is_valid_date_str(g1, "%Y-%m-%d", &options.min, &options.max) {
        return Ok(None);
    }
    let full = if m.lastindex().map_or(false, |li| li >= 2)
        && m.group(2).map_or(false, |g| !g.is_empty())
        && TIME_TZ_DIRECTIVES.iter().any(|d| options.format.contains(d))
    {
        custom_parse(&format!("{}{}", g1, m.group(2).unwrap()), &options.format, &options.min, &options.max)?
    } else {
        None
    };
    match full {
        Some(f) if !f.is_empty() => Ok(Some(f)),
        _ => Ok(Some(convert_date(g1, "%Y-%m-%d", &options.format)?)),
    }
}

fn json_search(tree: Node, options: &Extractor) -> Result<Option<String>> {
    let pattern: &Regex = if options.original { &JSON_PUBLISHED } else { &JSON_MODIFIED };
    for elem in xpath::xpath_nodes(tree, r#".//script[@type="application/ld+json" or @type="application/settings+json"]"#)? {
        let text = match elem.text() {
            Some(t) if !t.is_empty() => t,
            _ => continue,
        };
        if !text.contains("\"date") {
            continue;
        }
        if let Some(r) = pattern_search(&text, pattern, options)? {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

fn idiosyncrasies_search(htmlstring: &str, options: &Extractor) -> Result<Option<String>> {
    let cores = DATE_CORE_PATTERN.find_iter(htmlstring);
    let mut m: Option<Match> = None;
    let mut broke = false;
    for core in cores.iter().take(1000) {
        let start = back_chars(htmlstring, core.start(), 60);
        let end = fwd_chars(htmlstring, core.end(), 60);
        if TEXT_PATTERNS.search_at(&htmlstring[..end], start).is_some() {
            m = TEXT_PATTERNS.search_at(htmlstring, start);
            broke = true;
            break;
        }
    }
    if !broke && cores.len() > 1000 {
        m = TEXT_PATTERNS.search(htmlstring);
    }
    let m = match m {
        None => return Ok(None),
        Some(m) => m,
    };
    let parts: Vec<&str> = m.groups().into_iter().flatten().filter(|s| !s.is_empty()).collect();
    let candidate = (|| -> Result<DateTime> {
        let p = |i: usize| -> Result<&str> { parts.get(i).copied().ok_or_else(|| Error::new(ErrorKind::Index, "list index out of range")) };
        if p(0)?.chars().count() == 4 {
            DateTime::ymd(int(p(0)?)?, int(p(1)?)?, int(p(2)?)?)
        } else {
            build_dmy(int(p(0)?)?, int(p(1)?)?, int(p(2)?)?)
        }
    })();
    match candidate {
        Ok(d) => Ok(validate_and_convert(Some(&d), &options.format, &options.min, &options.max)),
        Err(e) if matches!(e.kind, ErrorKind::Index | ErrorKind::Value) => Ok(None),
        Err(e) => Err(e),
    }
}

// --- core -------------------------------------------------------------------------------------

fn examine_text(text: &str, options: &Extractor) -> Result<Option<String>> {
    let text = trim_text(text);
    if text.chars().count() <= MIN_SEGMENT_LEN {
        return Ok(None);
    }
    let text = NON_DIGITS_REGEX.sub("", pystr::prefix_chars(&text, MAX_SEGMENT_LEN), 0);
    try_date_expr_opts(Some(&text), options)
}

fn has_plausible_candidates(n: usize) -> bool {
    0 < n && n <= MAX_POSSIBLE_CANDIDATES
}

fn is_date_candidate(elem: Node) -> bool {
    let mut first: Option<String> = None;
    let mut itemprop: Option<String> = None;
    for (key, value) in elem.attrib_items() {
        if key == "itemprop" {
            itemprop = Some(value);
        } else if first.is_none() && (key == "id" || key == "class") {
            first = Some(value);
        }
    }
    for cue in [&first, &itemprop].into_iter().flatten() {
        let folded = cue.replace('D', "d");
        if folded.contains("date") || folded.contains("datum") {
            return true;
        }
    }
    let first = match first {
        None => return false,
        Some(f) => f,
    };
    if ID_CLASS_CUES.is_search_match(&first) {
        return true;
    }
    if let Some(cls) = elem.get("class") {
        if CLASS_CUES.is_search_match(&cls) {
            return true;
        }
    }
    elem.get("id").map_or(false, |i| i.contains("footer-info-lastmod"))
}

fn date_candidates(tree: Node, extensive_search: bool) -> Vec<Node> {
    let tags: Vec<&str> = FAST_TAGS.iter().chain(ALWAYS_TAGS.iter()).copied().collect();
    let elements: Vec<Node> = if extensive_search {
        tree.iter_descendants(Tags::Elements).collect()
    } else {
        tree.iter_descendants(Tags::Names(&tags)).collect()
    };
    elements.into_iter().filter(|e| ALWAYS_TAGS.contains(&e.tag()) || is_date_candidate(*e)).collect()
}

fn examine_elements(elements: &[Node], options: &Extractor) -> Result<Option<String>> {
    if !has_plausible_candidates(elements.len()) {
        return Ok(None);
    }
    for elem in elements {
        for text in [elem.text_content(), elem.get("title").unwrap_or_default()] {
            if let Some(a) = examine_text(&text, options)? {
                if !a.is_empty() {
                    return Ok(Some(a));
                }
            }
        }
    }
    Ok(None)
}

fn examine_header(tree: Node, options: &Extractor) -> Result<Option<String>> {
    let mut headerdate: Option<String> = None;
    let mut reserve: Option<String> = None;
    let tryfunc = |c: Option<&str>| try_date_expr_opts(c, options);
    for elem in tree.findall(".//meta") {
        if !elem.has_attr("content") && !elem.has_attr("datetime") {
            continue;
        }
        let content = elem.get("content");
        if elem.has_attr("name") {
            let attribute = pystr::lower(&elem.get("name").unwrap_or_default());
            if attribute == "og:url" {
                reserve = extract_url_date(content.as_deref(), options).or(reserve);
            } else if DATE_ATTRIBUTES.contains(&attribute.as_str()) {
                headerdate = tryfunc(content.as_deref())?;
            } else if NAME_MODIFIED.contains(&attribute.as_str()) {
                if !options.original {
                    headerdate = tryfunc(content.as_deref())?;
                } else {
                    reserve = tryfunc(content.as_deref())?.or(reserve);
                }
            }
        } else if elem.has_attr("property") {
            let attribute = pystr::lower(&elem.get("property").unwrap_or_default());
            if DATE_ATTRIBUTES.contains(&attribute.as_str()) || PROPERTY_MODIFIED.contains(&attribute.as_str()) {
                if let Some(attempt) = tryfunc(content.as_deref())? {
                    let set = if options.original { DATE_ATTRIBUTES } else { PROPERTY_MODIFIED };
                    if set.contains(&attribute.as_str()) {
                        headerdate = Some(attempt);
                    } else {
                        reserve = Some(attempt);
                    }
                }
            }
        } else if elem.has_attr("itemprop") {
            let attribute = pystr::lower(&elem.get("itemprop").unwrap_or_default());
            if ITEMPROP_ATTRS_ORIGINAL.contains(&attribute.as_str()) || ITEMPROP_ATTRS_MODIFIED.contains(&attribute.as_str()) {
                let dt = elem.get("datetime").filter(|s| !s.is_empty()).or(content.clone());
                if let Some(attempt) = tryfunc(dt.as_deref())? {
                    let set = if options.original { ITEMPROP_ATTRS_ORIGINAL } else { ITEMPROP_ATTRS_MODIFIED };
                    if set.contains(&attribute.as_str()) {
                        headerdate = Some(attempt);
                    }
                }
            } else if attribute == "copyrightyear" {
                if let Some(c) = &content {
                    let attempt = format!("{}-01-01", c);
                    if is_valid_date_str(&attempt, "%Y-%m-%d", &options.min, &options.max) {
                        let y = int(slice(&attempt, 0, 4))?;
                        reserve = Some(DateTime::ymd(y, 1, 1)?.strftime(&options.format));
                    }
                }
            }
        } else if elem.has_attr("pubdate") {
            if pystr::lower(&elem.get("pubdate").unwrap_or_default()) == "pubdate" {
                headerdate = tryfunc(content.as_deref())?;
            }
        } else if elem.has_attr("http-equiv") {
            let attribute = pystr::lower(&elem.get("http-equiv").unwrap_or_default());
            if attribute == "date" || attribute == "last-modified" {
                let attempt = tryfunc(content.as_deref())?;
                if (attribute == "date") == options.original {
                    headerdate = attempt;
                } else {
                    reserve = attempt.or(reserve);
                }
            }
        }
        if headerdate.is_some() {
            break;
        }
    }
    if headerdate.is_none() && reserve.is_some() {
        headerdate = reserve;
    }
    Ok(headerdate)
}

/// select_candidate: returns the groups of the chosen `catch` match
fn select_candidate(occurrences: &Counter, catch: &Regex, yearpat: &Regex, options: &Extractor) -> Result<Option<Vec<Option<String>>>> {
    if !has_plausible_candidates(occurrences.len()) {
        return Ok(None);
    }
    let groups_of = |s: &str| -> Option<Vec<Option<String>>> {
        catch.search(s).map(|m| {
            let mut v = vec![Some(m.as_str().to_string())];
            v.extend(m.groups().into_iter().map(|g| g.map(|x| x.to_string())));
            v
        })
    };
    if occurrences.len() == 1 {
        return Ok(groups_of(occurrences.keys().next().unwrap()));
    }
    // most_common(10): stable sort by count, descending
    let mut items: Vec<(&String, usize)> = occurrences.iter().map(|(k, v)| (k, *v)).collect();
    items.sort_by(|a, b| b.1.cmp(&a.1));
    items.truncate(10);
    // sorted(firstselect, reverse=not original)[:2]
    items.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
    if !options.original {
        items.reverse();
    }
    items.truncate(2);
    let patterns: Vec<&String> = items.iter().map(|x| x.0).collect();
    let counts: Vec<usize> = items.iter().map(|x| x.1).collect();
    let mut years: Vec<String> = Vec::new();
    for p in &patterns {
        if let Some(m) = yearpat.search(p) {
            years.push(m.group(1).unwrap_or("").to_string());
        }
    }
    let (min_year, max_year) = (options.min.year as i64, options.max.year as i64);
    let mut validation = Vec::new();
    for y in &years {
        let y = int(y)?;
        validation.push(min_year <= y && y <= max_year);
    }
    let idx_err = || Error::new(ErrorKind::Index, "list index out of range");
    let m = if validation.iter().all(|v| *v) {
        let c1 = *counts.get(1).ok_or_else(idx_err)?;
        let c0 = counts[0];
        let differ = c0 != c1 && {
            let y1 = years.get(1).ok_or_else(idx_err)?;
            let y0 = years.first().ok_or_else(idx_err)?;
            y1 != y0 && (c1 as f64 / c0 as f64) > 0.5
        };
        if differ {
            groups_of(patterns[1])
        } else {
            groups_of(patterns[0])
        }
    } else if let Some(i) = validation.iter().position(|v| *v) {
        groups_of(patterns[i])
    } else {
        years.get(1).ok_or_else(idx_err)?;
        None
    };
    Ok(m)
}

fn search_pattern(htmlstring: &str, pattern: &Regex, catch: &Regex, yearpat: &Regex, options: &Extractor) -> Result<Option<Vec<Option<String>>>> {
    let candidates = plausible_year_filter(htmlstring, pattern, yearpat, &options.min, &options.max)?;
    select_candidate(&candidates, catch, yearpat, options)
}

fn compare_reference(reference: Option<DateTime>, expression: &str, options: &Extractor) -> Result<Option<DateTime>> {
    let attempt = try_date_expr(Some(expression), REFERENCE_FORMAT, options.extensive, &options.min, &options.max)?;
    Ok(match attempt {
        Some(a) => compare_values(reference, &a, options),
        None => reference,
    })
}

fn examine_abbr_elements(tree: Node, options: &Extractor) -> Result<Option<String>> {
    let elements = tree.findall(".//abbr");
    if !has_plausible_candidates(elements.len()) {
        return Ok(None);
    }
    let mut reference: Option<DateTime> = None;
    for elem in &elements {
        if elem.has_attr("data-utime") {
            let v = elem.get("data-utime").unwrap_or_default();
            let ts = match pystr::py_int(&v) {
                Some(t) => t,
                None => continue,
            };
            let candidate = match DateTime::from_timestamp_utc(ts) {
                Ok(c) => c,
                Err(_) => continue,
            };
            reference = Some(update_reference(reference, candidate, options.original));
        } else if elem.get("class").map_or(false, |c| CLASS_ATTRS.contains(&c.as_str())) {
            if let Some(trytext) = elem.get("title") {
                if options.original {
                    if let Some(a) = try_date_expr_opts(Some(&trytext), options)? {
                        return Ok(Some(a));
                    }
                } else {
                    reference = compare_reference(reference, &trytext, options)?;
                    if reference.is_some() {
                        break;
                    }
                }
            } else if let Some(t) = elem.text() {
                if t.chars().count() > 10 {
                    reference = compare_reference(reference, &t, options)?;
                }
            }
        }
    }
    if let Some(r) = check_extracted_reference(reference.as_ref(), options) {
        return Ok(Some(r));
    }
    examine_elements(&elements, options)
}

fn examine_time_elements(tree: Node, options: &Extractor) -> Result<Option<String>> {
    let elements = tree.findall(".//time");
    if !has_plausible_candidates(elements.len()) {
        return Ok(None);
    }
    let mut reference: Option<DateTime> = None;
    for elem in &elements {
        let datetime_attr = elem.get("datetime").unwrap_or_default();
        if datetime_attr.chars().count() > 6 {
            let class_attr = elem.get("class").unwrap_or_default();
            let shortcut_flag = if options.original {
                elem.get("pubdate").as_deref() == Some("pubdate")
                    || class_attr.starts_with("entry-date")
                    || class_attr.starts_with("entry-time")
            } else {
                class_attr == "updated"
            };
            if shortcut_flag {
                if let Some(a) = try_date_expr_opts(Some(&datetime_attr), options)? {
                    return Ok(Some(a));
                }
            } else {
                reference = compare_reference(reference, &datetime_attr, options)?;
            }
        } else if let Some(t) = elem.text() {
            if t.chars().count() > 6 {
                reference = compare_reference(reference, &t, options)?;
            }
        }
    }
    Ok(check_extracted_reference(reference.as_ref(), options))
}

fn normalize_match(pattern: &Regex, item: &str) -> Result<String> {
    let m = pattern.match_(item).ok_or_else(|| Error::new(ErrorKind::Attribute, "'NoneType' object has no attribute 'groups'"))?;
    let vals: Vec<String> = m.groups().into_iter().flatten().filter(|g| !g.is_empty()).map(|g| pystr::zfill(g, 2)).collect();
    if vals.len() != 3 {
        return Err(Error::value("not enough values to unpack"));
    }
    let (day, month, mut year) = (vals[0].clone(), vals[1].clone(), vals[2].clone());
    if year.chars().count() == 2 {
        year = correct_year(int(&year)?).to_string();
    }
    Ok(format!("{}-{}-{}", year, month, day))
}

fn normalize_two_comp(item: &str) -> Result<String> {
    let m = TWO_COMP_REGEX.match_(item).ok_or_else(|| Error::type_("'NoneType' object is not subscriptable"))?;
    let month = pystr::zfill(m.group(1).unwrap_or(""), 2);
    Ok(format!("{}-{}-01", m.group(2).unwrap_or(""), month))
}

enum Normalizer {
    MatchA,
    MatchB,
    TwoComp,
}

fn search_normalized(htmlstring: &str, pattern: &Regex, yearpat: &Regex, normalizer: Normalizer, copyear: i64, options: &Extractor) -> Result<Option<String>> {
    let candidates = plausible_year_filter(htmlstring, pattern, yearpat, &options.min, &options.max)?;
    let mut normalized: Counter = IndexMap::new();
    for (item, count) in &candidates {
        let n = match normalizer {
            Normalizer::MatchA => normalize_match(&THREE_COMP_REGEX_A, item)?,
            Normalizer::MatchB => normalize_match(&THREE_COMP_REGEX_B, item)?,
            Normalizer::TwoComp => normalize_two_comp(item)?,
        };
        *normalized.entry(n).or_insert(0) += count;
    }
    let bestmatch = select_candidate(&normalized, &YMD_PATTERN, &YEAR_PATTERN, options)?;
    filter_ymd(bestmatch, copyear, options)
}

/// _filter_ymd: bestmatch.groups() (without the whole match)
fn filter_ymd(bestmatch: Option<Vec<Option<String>>>, copyear: i64, options: &Extractor) -> Result<Option<String>> {
    filter_ymd_candidate(bestmatch.map(|v| v.into_iter().skip(1).collect()), copyear, options)
}

fn search_and_filter(htmlstring: &str, pattern: &Regex, catch: &Regex, copyear: i64, options: &Extractor) -> Result<Option<String>> {
    let bestmatch = search_pattern(htmlstring, pattern, catch, &YEAR_PATTERN, options)?;
    filter_ymd(bestmatch, copyear, options)
}

fn finalize_candidate(dateobject: Option<DateTime>, copyear: i64, options: &Extractor) -> Option<String> {
    let d = dateobject?;
    if copyear == 0 || d.year as i64 >= copyear {
        validate_and_convert(Some(&d), &options.format, &options.min, &options.max)
    } else {
        None
    }
}

fn search_page(htmlstring: &str, options: &Extractor) -> Result<Option<String>> {
    let mut copyear = 0i64;
    if let Some(bm) = search_pattern(htmlstring, &COPYRIGHT_PATTERN, &YEAR_PATTERN, &YEAR_PATTERN, options)? {
        let year = int(bm[1].as_deref().unwrap_or(""))?;
        let d = DateTime::ymd(year, 1, 1)?;
        if is_in_range(&d, &options.min, &options.max) {
            copyear = year;
        }
    }
    for pattern in [&*THREE_PATTERN, &*THREE_LOOSE_PATTERN] {
        if let Some(r) = search_and_filter(htmlstring, pattern, &THREE_LOOSE_CATCH, copyear, options)? {
            return Ok(Some(r));
        }
    }
    if let Some(r) = search_normalized(htmlstring, &SELECT_YMD_PATTERN, &SELECT_YMD_YEAR, Normalizer::MatchA, copyear, options)? {
        return Ok(Some(r));
    }
    if let Some(r) = search_and_filter(htmlstring, &DATESTRINGS_PATTERN, &DATESTRINGS_CATCH, copyear, options)? {
        return Ok(Some(r));
    }
    if let Some(r) = search_normalized(htmlstring, &SLASHES_PATTERN, &SLASHES_YEAR, Normalizer::MatchB, copyear, options)? {
        return Ok(Some(r));
    }
    if let Some(bm) = search_pattern(htmlstring, &YYYYMM_PATTERN, &YYYYMM_CATCH, &YEAR_PATTERN, options)? {
        let d = DateTime::ymd(int(bm[1].as_deref().unwrap_or(""))?, int(bm[2].as_deref().unwrap_or(""))?, 1)?;
        if let Some(r) = finalize_candidate(Some(d), copyear, options) {
            return Ok(Some(r));
        }
    }
    if let Some(r) = search_normalized(htmlstring, &MMYYYY_PATTERN, &SELECT_YMD_YEAR, Normalizer::TwoComp, copyear, options)? {
        return Ok(Some(r));
    }
    if let Some(r) = finalize_candidate(regex_parse(htmlstring)?, copyear, options) {
        return Ok(Some(r));
    }
    if copyear != 0 {
        return Ok(Some(DateTime::ymd(copyear, 1, 1)?.strftime(&options.format)));
    }
    if let Some(bm) = search_pattern(htmlstring, &SIMPLE_PATTERN, &YEAR_PATTERN, &YEAR_PATTERN, options)? {
        let d = DateTime::ymd(int(bm[1].as_deref().unwrap_or(""))?, 1, 1)?;
        return Ok(finalize_candidate(Some(d), copyear, options));
    }
    Ok(None)
}

fn clean_html(tree: Node, elemlist: &[&str]) -> Result<()> {
    // live iteration like lxml's ElementDepthFirstIterator (next node prefetched)
    let mut it = tree.iter(Tags::Names(elemlist));
    while let Some(element) = it.next() {
        if element.parent().is_some() {
            element.drop_tree()?;
        } else {
            return Err(Error::assertion("drop_tree on root"));
        }
    }
    Ok(())
}

fn discard_unwanted(tree: Node) -> Result<()> {
    for subtree in xpath::xpath_nodes(tree, DISCARD_EXPRESSIONS)? {
        if let Some(parent) = subtree.parent() {
            parent.remove(subtree)?;
        }
    }
    Ok(())
}

fn serialize(tree: Node) -> String {
    tree.tostring(Method::Html, None, false, true)
}

/// htmldate.utils.load_html
pub fn load_html(input: HtmlInput) -> Result<Option<Node>> {
    let text: String = match input {
        HtmlInput::Tree(t) => return Ok(Some(t)),
        HtmlInput::Str(s) => {
            if s.starts_with("http") && !s.contains(' ') {
                // downloads are handled by the network layer
                return Err(Error::value(format!("URL couldn't be processed: {}", s)));
            }
            s.to_string()
        }
        HtmlInput::Bytes(b) => match String::from_utf8(b.to_vec()) {
            Ok(s) => s,
            Err(_) => {
                let mut out = None;
                let guesses: Vec<String> = crate::charset_normalizer::detect_htmldate(b)
                    .into_iter()
                    .filter(|g| g != "utf-8" && g != "utf_8")
                    .collect();
                for enc in guesses {
                    if let Some(s) = crate::codecs::decode_strict(b, &enc) {
                        out = Some(s);
                        break;
                    }
                }
                match out {
                    Some(s) if !s.is_empty() => s,
                    _ => crate::surrogates::decode_utf8_replace(b),
                }
            }
        },
    };
    let beginning = pystr::lower(pystr::prefix_chars(&text, 50));
    let text = repair_faulty_html(text, &beginning);
    let mut tree = crate::utils::html_fromstring_mode(&text, false, false).ok();
    if tree.map_or(true, |t| t.len() < 1) {
        tree = crate::utils::html_fromstring_mode(&text, false, true).ok();
    }
    if let Some(t) = tree {
        if !beginning.contains("html") && t.len() < 2 {
            tree = None;
        }
    }
    Ok(tree)
}

fn repair_faulty_html(htmlstring: String, beginning: &str) -> String {
    crate::lazy_re!(DOCTYPE_TAG, "^< ?! ?DOCTYPE.+?/ ?>", pyre::I);
    crate::lazy_re!(FAULTY_HTML, r"(<html.*?)\s*/>", pyre::I);
    let mut s = htmlstring;
    if beginning.contains("doctype") {
        let (first, rest) = match s.find('\n') {
            Some(i) => (s[..i].to_string(), s[i + 1..].to_string()),
            None => (s.clone(), String::new()),
        };
        s = format!("{}\n{}", DOCTYPE_TAG.sub("", &first, 1), rest);
    }
    for line in s.splitn(5, '\n').take(4) {
        if line.contains("<html") && line.trim_end_matches('\r').ends_with("/>") {
            s = FAULTY_HTML.sub(r"\1>", &s, 1);
            break;
        }
    }
    s
}

/// Parameters of htmldate.find_date
#[derive(Clone, Debug)]
pub struct FindDateArgs<'a> {
    pub extensive_search: bool,
    pub original_date: bool,
    pub outputformat: &'a str,
    pub url: Option<&'a str>,
    pub min_date: Option<&'a str>,
    pub max_date: Option<&'a str>,
    pub deferred_url_extractor: bool,
}

impl Default for FindDateArgs<'_> {
    fn default() -> Self {
        FindDateArgs {
            extensive_search: true,
            original_date: false,
            outputformat: "%Y-%m-%d",
            url: None,
            min_date: None,
            max_date: None,
            deferred_url_extractor: false,
        }
    }
}

/// trafilatura: find_date(tree, **date_config)
pub fn find_date(input: HtmlInput, params: &DateParams) -> Result<Option<String>> {
    find_date_args(
        input,
        &FindDateArgs {
            extensive_search: params.extensive_search,
            original_date: params.original_date,
            outputformat: &params.outputformat,
            url: params.url.as_deref(),
            min_date: params.min_date.as_deref(),
            max_date: params.max_date.as_deref(),
            deferred_url_extractor: params.deferred_url_extractor,
        },
    )
}

/// htmldate.find_date
pub fn find_date_args(input: HtmlInput, args: &FindDateArgs) -> Result<Option<String>> {
    let is_tree_input = matches!(input, HtmlInput::Tree(_));
    let tree = match load_html(input)? {
        None => return Ok(None),
        Some(t) => t,
    };
    if args.outputformat != "%Y-%m-%d" && !is_valid_format(args.outputformat) {
        return Ok(None);
    }
    let options = Extractor {
        extensive: args.extensive_search,
        max: get_max_date(args.max_date),
        min: get_min_date(args.min_date),
        original: args.original_date,
        format: args.outputformat.to_string(),
    };
    let mut url: Option<String> = args.url.map(|s| s.to_string());
    if url.is_none() {
        if let Some(urlelem) = tree.find(r#".//link[@rel="canonical"]"#) {
            url = urlelem.get("href");
        }
    }
    let url_result = extract_url_date(url.as_deref(), &options);
    if url_result.is_some() && !args.deferred_url_extractor {
        return Ok(url_result);
    }
    let result = match examine_header(tree, &options)? {
        Some(r) if !r.is_empty() => Some(r),
        _ => json_search(tree, &options)?,
    };
    if result.is_some() {
        return Ok(result);
    }
    if args.deferred_url_extractor && url_result.is_some() {
        return Ok(url_result);
    }
    if let Some(r) = examine_abbr_elements(tree, &options)? {
        return Ok(Some(r));
    }
    let pruning_tree = if is_tree_input { tree.deepcopy() } else { tree };
    let search_tree = match clean_html(pruning_tree, &CLEANING_LIST).and_then(|_| discard_unwanted(pruning_tree)) {
        Ok(()) => pruning_tree,
        Err(e) if e.is_value_error() => pruning_tree,
        Err(e) => return Err(e),
    };
    let mut result = examine_elements(&date_candidates(search_tree, args.extensive_search), &options)?;
    if result.as_deref().map_or(true, |s| s.is_empty()) {
        result = examine_elements(&xpath::xpath_nodes(search_tree, ".//title|.//h1")?, &options)?;
    }
    if result.as_deref().map_or(true, |s| s.is_empty()) {
        result = examine_time_elements(search_tree, &options)?;
    }
    if result.is_some() {
        return Ok(result);
    }
    let htmlstring = serialize(search_tree);
    let mut result = pattern_search(&htmlstring, &TIMESTAMP_PATTERN, &options)?;
    if result.as_deref().map_or(true, |s| s.is_empty()) {
        result = img_search(search_tree, &options);
    }
    if result.as_deref().map_or(true, |s| s.is_empty()) {
        result = idiosyncrasies_search(&htmlstring, &options)?;
    }
    if result.is_some() {
        return Ok(result);
    }
    if !args.extensive_search {
        clean_html(search_tree, &["script", "style"])?;
        let text = search_tree.itertext_join(" ");
        return pattern_search(&text, &TIMESTAMP_LOOSE_PATTERN, &options);
    }
    let mut reference: Option<DateTime> = None;
    for segment in xpath::xpath_eval(search_tree, FREE_TEXT_EXPRESSIONS)?.strings() {
        let segment = pystr::strip(&segment);
        let n = segment.chars().count();
        if !(MIN_SEGMENT_LEN < n && n < MAX_SEGMENT_LEN) {
            continue;
        }
        reference = compare_reference(reference, segment, &options)?;
    }
    if let Some(c) = check_extracted_reference(reference.as_ref(), &options) {
        if !c.is_empty() {
            return Ok(Some(c));
        }
    }
    search_page(&htmlstring, &options)
}
