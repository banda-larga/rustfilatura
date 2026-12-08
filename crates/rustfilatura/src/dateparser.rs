//! Port of dateparser 1.5.1 `DateDataParser(...).get_date_data(string)` as configured by
//! htmldate's external parser:
//!
//! ```python
//! DateDataParser(languages=None, locales=None, region=None, settings={
//!     "NORMALIZE": True, "PARSERS": ["custom-formats", "absolute-time"],
//!     "PREFER_DATES_FROM": "past", "PREFER_LOCALE_DATE_ORDER": True,
//!     "RETURN_AS_TIMEZONE_AWARE": False, "STRICT_PARSING": True})
//! ```
//!
//! Locale data is exported from the installed package by `tools/gen_dateparser.py`.
//! Patterns compiled by the `regex` module use the `pyre::RX` flavor.

use crate::errors::{Error, ErrorKind, Result};
use crate::json::{self, JsonValue};
use crate::pydatetime::{self, DateTime};
use crate::pyre::{self, Match, Regex};
use crate::pystr;
use crate::pystrptime;
use indexmap::{IndexMap, IndexSet};
use std::collections::HashSet;
use std::sync::{LazyLock, OnceLock};

const RX: u32 = pyre::RX;
const RXI: u32 = pyre::RX | pyre::I;

// --- settings (htmldate configuration) ---------------------------------------------------

const DATE_ORDER: &str = "MDY";
const PREFER_DATES_FROM: &str = "past";
const STRICT_PARSING: bool = true;
const SKIP_TOKENS: [&str; 1] = ["t"];
const PARSERS: [&str; 2] = ["custom-formats", "absolute-time"];
const MAX_TRANSLATIONS: usize = 16;

// --- data ----------------------------------------------------------------------------

struct Data {
    language_order: Vec<String>,
    languages: IndexMap<String, JsonValue>,
    month_words: HashSet<String>,
    tz_families: Vec<TzFamily>,
    tz_names: Vec<String>,
}

struct TzFamily {
    reverse: bool,
    template: String,
    alternatives: Vec<String>,
    timezones: Vec<(String, i64)>,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let raw = include_str!("data/dateparser.json");
    let v = json::loads(raw, true).expect("dateparser data");
    let language_order = v.get("language_order").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    let languages = v.get("languages").unwrap().as_dict().unwrap().clone();
    let month_words = v.get("month_words").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    let mut tz_families = Vec::new();
    for f in v.get("tz_families").unwrap().as_list().unwrap() {
        tz_families.push(TzFamily {
            reverse: matches!(f.get("reverse"), Some(JsonValue::Bool(true))),
            template: f.get("template").unwrap().as_str().unwrap().to_string(),
            alternatives: f.get("alternatives").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
            timezones: f
                .get("timezones")
                .unwrap()
                .as_list()
                .unwrap()
                .iter()
                .map(|t| {
                    let l = t.as_list().unwrap();
                    let off = match &l[1] {
                        JsonValue::Int(s) => s.parse::<i64>().unwrap(),
                        JsonValue::Float(f) => *f as i64,
                        _ => 0,
                    };
                    (l[0].as_str().unwrap().to_string(), off)
                })
                .collect(),
        });
    }
    let tz_names = v.get("tz_names").unwrap().as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    Data { language_order, languages, month_words, tz_families, tz_names }
});

/// htmldate.extractors.month_words()
pub fn month_words() -> &'static HashSet<String> {
    &DATA.month_words
}

// --- helpers -------------------------------------------------------------------------

/// dateparser.utils.normalize_unicode (NFKD, drop Mn)
pub fn normalize_unicode(s: &str) -> String {
    // ASCII is NFKD-stable and has no combining marks
    if s.is_ascii() {
        return s.to_string();
    }
    // the same string is normalized once per candidate locale: remember the last one
    thread_local! {
        static LAST: std::cell::RefCell<(String, String)> = const { std::cell::RefCell::new((String::new(), String::new())) };
    }
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.0 != s {
            let out: String = crate::unicode_norm::nfkd(s).chars().filter(|c| pystr::category(*c) != "Mn").collect();
            *last = (s.to_string(), out);
        }
        last.1.clone()
    })
}

fn translate_letters_str(s: &str) -> String {
    s.chars().map(|c| match c {
        'ی' => 'ي',
        'ک' => 'ك',
        o => o,
    }).collect()
}

fn translate_letters(v: &JsonValue) -> JsonValue {
    match v {
        JsonValue::Str(s) => JsonValue::Str(translate_letters_str(s)),
        JsonValue::Dict(d) => {
            let mut out = IndexMap::new();
            for (k, x) in d {
                out.insert(translate_letters_str(k), translate_letters(x));
            }
            JsonValue::Dict(out)
        }
        JsonValue::List(l) => JsonValue::List(l.iter().map(translate_letters).collect()),
        o => o.clone(),
    }
}

fn str_list(info: &JsonValue, key: &str) -> Vec<String> {
    match info.get(key) {
        Some(JsonValue::List(l)) => l.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
        _ => Vec::new(),
    }
}

fn json_scalar_str(v: &JsonValue) -> String {
    match v {
        JsonValue::Str(s) => s.clone(),
        JsonValue::Int(s) => s.clone(),
        other => other.py_str(),
    }
}

/// Python str.strip(chars)
fn strip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

const PUNCTUATION: &str = "()\"'{}[],.،";

const KNOWN_WORD_TOKENS: [&str; 38] = [
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february", "march",
    "april", "may", "june", "july", "august", "september", "october", "november", "december", "century", "decade",
    "fortnight", "year", "month", "week", "day", "hour", "minute", "second", "ago", "in", "am", "pm",
    "early_morning", "morning", "afternoon", "evening", "night",
];
const PARSER_KNOWN_TOKENS: [&str; 6] = ["am", "pm", "UTC", "GMT", "Z", "early_morning"];
const ALWAYS_KEEP_TOKENS: [&str; 6] = ["+", ":", ".", " ", "-", "/"];
const MONTHS: [&str; 12] = [
    "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november",
    "december",
];
const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const WEEKDAY_MODIFIERS: [&str; 3] = ["last", "this", "next"];

crate::lazy_re!(NUMERAL_PATTERN, r"(\d+)", RX);
crate::lazy_re!(KEEP_TOKEN_PATTERN, r"^.*[^\W_].*$", RX);
crate::lazy_re!(PARENTHESES_PATTERN, r"[\(\)]", RX);

/// `regex.split(r"(\d+)", s)` (regex module digits): the text between digit runs and the runs
fn split_digit_runs(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut run_start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        let digit = if c.is_ascii() { c.is_ascii_digit() } else { rx_is_digit(c) };
        match (digit, run_start) {
            (true, None) => run_start = Some(i),
            (false, Some(r)) => {
                out.push(&s[last..r]);
                out.push(&s[r..i]);
                last = i;
                run_start = None;
            }
            _ => {}
        }
    }
    if let Some(r) = run_start {
        out.push(&s[last..r]);
        out.push(&s[r..]);
        last = s.len();
    }
    out.push(&s[last..]);
    if *CHECK_DP {
        let reference: Vec<&str> = NUMERAL_PATTERN.split(s, 0).into_iter().map(|t| t.unwrap_or("")).collect();
        assert_eq!(out, reference, "split_digit_runs {:?}", s);
    }
    out
}

/// `KEEP_TOKEN_PATTERN.match(token)` for `^.*[^\W_].*$` (no DOTALL): one line (a single trailing
/// newline is allowed by `$`) holding a word character other than `_`
fn keep_token(token: &str) -> bool {
    let line = token.strip_suffix('\n').unwrap_or(token);
    let found = !line.contains('\n') && line.chars().any(|c| c != '_' && rx_is_word(c));
    if *CHECK_DP {
        assert_eq!(found, KEEP_TOKEN_PATTERN.matches_at_start(token), "keep_token {:?}", token);
    }
    found
}

static CHECK_DP: LazyLock<bool> = LazyLock::new(|| std::env::var_os("RUSTFILATURA_CHECK_DP").is_some());

/// `regex` module `\d` membership
fn rx_is_digit(c: char) -> bool {
    static RANGES: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| pyre::parse_class_ranges(crate::rx_tables::RX_DIGIT_CLASS));
    let cp = c as u32;
    RANGES.binary_search_by(|&(a, b)| if cp < a { std::cmp::Ordering::Greater } else if cp > b { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }).is_ok()
}

/// `regex` module `\w` membership
fn rx_is_word(c: char) -> bool {
    static RANGES: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| pyre::parse_class_ranges(crate::rx_tables::RX_WORD_CLASS));
    let cp = c as u32;
    let r = &*RANGES;
    match r.binary_search_by(|&(a, b)| if cp < a { std::cmp::Ordering::Greater } else if cp > b { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }) {
        Ok(_) => true,
        Err(_) => false,
    }
}

// --- Dictionary (NormalizedDictionary bound to the settings) -------------------------------

struct Dictionary {
    name: String,
    dict: IndexMap<String, Option<String>>,
    meanings: IndexMap<String, Vec<String>>,
    month_translations: HashSet<String>,
    weekday_month_conflicts: IndexMap<String, String>,
    no_word_spacing: bool,
    relative_strings: Vec<String>,
    split_regex: OnceLock<Regex>,
    /// `(?:words)(?:\Z|\W|_|\d)` (or `(?:words)` without word spacing): DFA-only
    /// equivalent of split_regex's capture groups (see known_word_match)
    word_regex: OnceLock<Regex>,
    /// `(?:words)\Z`, only needed when a match reaches the end of the string
    word_at_end_regex: OnceLock<Regex>,
    split_relative_regex: OnceLock<Regex>,
    match_relative_regex: OnceLock<Regex>,
}

fn parse_bool(v: Option<&JsonValue>) -> bool {
    match v {
        Some(JsonValue::Bool(b)) => *b,
        Some(JsonValue::Str(s)) => matches!(pystr::lower(pystr::strip(s)).as_str(), "true" | "1" | "yes"),
        _ => false,
    }
}

impl Dictionary {
    fn new(info: &JsonValue) -> Dictionary {
        let mut dictionary: IndexMap<String, Option<String>> = IndexMap::new();
        for w in str_list(info, "skip") {
            dictionary.insert(pystr::lower(&w), None);
        }
        for w in str_list(info, "pertain") {
            dictionary.insert(pystr::lower(&w), None);
        }
        let mut meanings: IndexMap<String, Vec<String>> = IndexMap::new();
        for word in KNOWN_WORD_TOKENS {
            if info.get(word).is_some() {
                let translations: Vec<String> = str_list(info, word).iter().map(|t| pystr::lower(t)).collect();
                for t in &translations {
                    dictionary.insert(t.clone(), Some(word.to_string()));
                }
                for t in &translations {
                    meanings.entry(t.clone()).or_default().push(word.to_string());
                }
            }
        }
        let mut weekday_translations: IndexMap<String, String> = IndexMap::new();
        for word in &KNOWN_WORD_TOKENS[0..7] {
            for t in str_list(info, word) {
                weekday_translations.insert(pystr::lower(&t), word.to_string());
            }
        }
        let mut month_translations = HashSet::new();
        for word in &KNOWN_WORD_TOKENS[7..19] {
            for t in str_list(info, word) {
                month_translations.insert(pystr::lower(&t));
            }
        }
        let weekday_month_conflicts = weekday_translations
            .iter()
            .filter(|(t, _)| month_translations.contains(*t))
            .map(|(t, w)| (t.clone(), w.clone()))
            .collect();
        for t in ALWAYS_KEEP_TOKENS {
            dictionary.insert(t.to_string(), Some(t.to_string()));
        }
        for t in PARSER_KNOWN_TOKENS {
            dictionary.insert(pystr::lower(t), Some(t.to_string()));
        }
        if let Some(JsonValue::Dict(rt)) = info.get("relative-type") {
            for (key, value) in rt {
                if let JsonValue::List(l) = value {
                    for t in l {
                        if let Some(s) = t.as_str() {
                            dictionary.insert(pystr::lower(s), Some(key.clone()));
                        }
                    }
                }
            }
        }
        let no_word_spacing = parse_bool(info.get("no_word_spacing"));
        let mut relative_strings = Vec::new();
        if let Some(JsonValue::Dict(rtr)) = info.get("relative-type-regex") {
            for (_, value) in rtr {
                if let JsonValue::List(l) = value {
                    for t in l {
                        if let Some(s) = t.as_str() {
                            relative_strings.push(s.to_string());
                        }
                    }
                }
            }
        }
        let mut d = Dictionary {
            name: info.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
            dict: dictionary,
            meanings,
            month_translations,
            weekday_month_conflicts,
            no_word_spacing,
            relative_strings,
            split_regex: OnceLock::new(),
            word_regex: OnceLock::new(),
            word_at_end_regex: OnceLock::new(),
            split_relative_regex: OnceLock::new(),
            match_relative_regex: OnceLock::new(),
        };
        d.normalize(info);
        d
    }

    /// NormalizedDictionary._normalize
    fn normalize(&mut self, info: &JsonValue) {
        let mut new_dict: IndexMap<String, Option<String>> = IndexMap::new();
        let mut conflicting = Vec::new();
        for (key, value) in &self.dict {
            let normalized = normalize_unicode(key);
            if *key != normalized && self.dict.contains_key(&normalized) {
                conflicting.push(key.clone());
            } else {
                new_dict.insert(normalized, value.clone());
            }
        }
        let mut skip_pertain = str_list(info, "skip");
        skip_pertain.extend(str_list(info, "pertain"));
        for key in conflicting {
            let normalized = normalize_unicode(&key);
            if skip_pertain.contains(&key) {
                new_dict.insert(normalized, self.dict[&key].clone());
            }
        }
        self.dict = new_dict;
        let mut meanings: IndexMap<String, Vec<String>> = IndexMap::new();
        for (key, km) in &self.meanings {
            let nm = meanings.entry(normalize_unicode(key)).or_default();
            for m in km {
                if !nm.contains(m) {
                    nm.push(m.clone());
                }
            }
        }
        self.meanings = meanings;
        self.relative_strings = self.relative_strings.iter().map(|s| normalize_unicode(s)).collect();
    }

    fn is_unambiguous_month(&self, token: &str) -> bool {
        self.month_translations.contains(token) && !self.weekday_month_conflicts.contains_key(token)
    }

    fn contains(&self, key: &str) -> bool {
        SKIP_TOKENS.contains(&key) || self.dict.contains_key(key)
    }

    /// self[key] (caller checked membership)
    fn get(&self, key: &str) -> Option<String> {
        if SKIP_TOKENS.contains(&key) {
            return None;
        }
        self.dict.get(key).cloned().flatten()
    }

    fn iter_keys(&self) -> impl Iterator<Item = &str> {
        SKIP_TOKENS.iter().copied().chain(self.dict.keys().map(|k| k.as_str()))
    }

    fn get_meanings(&self, key: &str) -> Vec<String> {
        let default = match self.get(key) {
            None => return Vec::new(),
            Some(d) => d,
        };
        let mut out = vec![default.clone()];
        if let Some(ms) = self.meanings.get(key) {
            for m in ms {
                if *m != default {
                    out.push(m.clone());
                }
            }
        }
        out
    }

    fn sorted_relative_strings(&self) -> Vec<String> {
        let mut v: Vec<String> = self.relative_strings.iter().map(|k| PARENTHESES_PATTERN.sub("", k, 0)).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
        v
    }

    fn match_relative_regex(&self) -> &Regex {
        self.match_relative_regex.get_or_init(|| {
            let group = self.sorted_relative_strings().join("|");
            Regex::with_flags(&format!("^({})$", group), RXI).expect("match relative regex")
        })
    }

    fn split_relative_regex(&self) -> &Regex {
        self.split_relative_regex.get_or_init(|| {
            let group = self.sorted_relative_strings().join("|");
            let regex = if self.no_word_spacing {
                format!(r"(?!(?<=\d)\d)({})", group)
            } else {
                format!(r"(?<=(?:\A|\W|_))({})(?=(?:\Z|\W|_))", group)
            };
            Regex::with_flags(&regex, RXI).expect("split relative regex")
        })
    }

    fn split_regex(&self) -> &Regex {
        self.split_regex.get_or_init(|| {
            let mut words: Vec<&str> = self.iter_keys().collect();
            words.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
            let group = words.iter().map(|w| pyre::escape(w)).collect::<Vec<_>>().join("|");
            // `(.*?(?:\G|\W|_|\d))(words)(?=\Z|\W|_|\d)` used with match(string, pos) is
            // rewritten without \G and lookahead (same priorities, the trailing boundary is
            // consumed and ignored) so that it runs on the DFA engine.
            let regex = if self.no_word_spacing {
                format!(r"(.*?)({})", group)
            } else {
                format!(r"((?:.*?(?:\W|_|\d))??)({})(?:\Z|\W|_|\d)", group)
            };
            Regex::with_flags(&regex, RXI | pyre::S).expect("split regex")
        })
    }

    fn word_alternation(&self) -> String {
        let mut words: Vec<&str> = self.iter_keys().collect();
        words.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
        words.iter().map(|w| pyre::escape(w)).collect::<Vec<_>>().join("|")
    }

    fn word_regex(&self) -> &Regex {
        self.word_regex.get_or_init(|| {
            let group = self.word_alternation();
            let pattern = if self.no_word_spacing {
                format!(r"(?:{})", group)
            } else {
                format!(r"(?:{})(?:\Z|\W|_|\d)", group)
            };
            Regex::with_flags(&pattern, RXI | pyre::S).expect("word regex")
        })
    }

    fn word_at_end_regex(&self) -> &Regex {
        self.word_at_end_regex.get_or_init(|| {
            Regex::with_flags(&format!(r"(?:{})\Z", self.word_alternation()), RXI | pyre::S).expect("word regex at end")
        })
    }

    /// (group 1 end = group 2 start, group 2 end) of `split_regex.match(string, pos)`, from
    /// anchored DFA searches only. Group 1 (`(?:.*?(?:\W|_|\d))??`, lazy) ends at the first
    /// candidate position (pos, or right after a \W/_/\d character) where a word followed by
    /// the boundary matches; the chosen word is the first alternative that does. Its end is
    /// the match end minus the consumed boundary character, except at the end of the string,
    /// where `\Z` and a final boundary character are both possible: words are sorted longest
    /// first, so the word ends at the end of the string iff some word matches exactly there.
    fn known_word_match(&self, string: &str, pos: usize) -> Option<(usize, usize)> {
        let followed = self.word_regex();
        let len = string.len();
        if self.no_word_spacing {
            // `(.*?)(words)`: first position where any word matches
            let mut p = pos;
            loop {
                if let Some((_, e)) = followed.match_span_at(string, p) {
                    return Some((p, e));
                }
                match string[p..].chars().next() {
                    Some(c) => p += c.len_utf8(),
                    None => return None,
                }
            }
        }
        let boundary = |c: char| c == '_' || !rx_is_word(c) || rx_is_digit(c);
        let try_at = |p: usize| -> Option<(usize, usize)> {
            let (_, e) = followed.match_span_at(string, p)?;
            let last = string[..e].chars().next_back().unwrap();
            let word_end = if e < len {
                e - last.len_utf8()
            } else if !boundary(last) || self.word_at_end_regex().match_span_at(string, p).is_some() {
                len
            } else {
                len - last.len_utf8()
            };
            Some((p, word_end))
        };
        if let Some(r) = try_at(pos) {
            return Some(r);
        }
        for (i, c) in string[pos..].char_indices() {
            if boundary(c) {
                if let Some(r) = try_at(pos + i + c.len_utf8()) {
                    return Some(r);
                }
            }
        }
        None
    }

    fn is_known_token(&self, token: &str) -> bool {
        pystr::isdigit(token) || self.match_relative_regex().matches_at_start(token) || self.contains(token)
    }

    fn are_tokens_valid(&self, tokens: &[String]) -> bool {
        if tokens.iter().all(|t| ALWAYS_KEEP_TOKENS.contains(&t.as_str())) {
            return false;
        }
        tokens.iter().all(|t| self.is_known_token(t))
    }

    fn split(&self, string: &str, keep_formatting: bool) -> Vec<String> {
        if string.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let rel = self.match_relative_regex();
        let pieces: Vec<&str> = if self.relative_strings.is_empty() && !self.no_word_spacing {
            // `(?<=(?:\A|\W|_))()(?=(?:\Z|\W|_))`: empty matches at every position whose
            // neighbours are string edges, non-word characters or underscores
            let boundary = |c: char| c == '_' || !rx_is_word(c);
            let mut v = Vec::new();
            let mut last = 0;
            let mut prev: Option<char> = None;
            let mut iter = string.char_indices().peekable();
            loop {
                let (p, next) = match iter.peek() {
                    Some(&(p, c)) => (p, Some(c)),
                    None => (string.len(), None),
                };
                if prev.map_or(true, boundary) && next.map_or(true, boundary) {
                    v.push(&string[last..p]);
                    v.push("");
                    last = p;
                }
                match iter.next() {
                    Some((_, c)) => prev = Some(c),
                    None => break,
                }
            }
            v.push(&string[last..]);
            v
        } else {
            self.split_relative_regex().split(string, 0).into_iter().map(|t| t.unwrap_or("")).collect()
        };
        for token in pieces {
            if rel.matches_at_start(token) {
                if !token.is_empty() {
                    out.push(token.to_string());
                }
                continue;
            }
            for t in self.split_by_known_words(token, keep_formatting) {
                if !t.is_empty() {
                    out.push(t);
                }
            }
        }
        out
    }

    fn should_capture(token: &str, keep_formatting: bool) -> bool {
        keep_formatting || ALWAYS_KEEP_TOKENS.contains(&token) || keep_token(token)
    }

    fn split_by_numerals(string: &str, keep_formatting: bool) -> Vec<String> {
        split_digit_runs(string)
            .into_iter()
            .filter(|t| Self::should_capture(t, keep_formatting))
            .map(|t| t.to_string())
            .collect()
    }

    fn split_by_known_words(&self, string: &str, keep_formatting: bool) -> Vec<String> {
        let mut splitted: Vec<String> = Vec::new();
        let (mut pos, end) = (0usize, string.len());
        while pos < end {
            let curr_split: Vec<String>;
            let found = self.known_word_match(string, pos);
            if *CHECK_DP {
                let reference = self.split_regex().match_at(string, pos).map(|m| (m.span(1).map_or(m.start(), |x| x.1), m.span(2).map(|x| x.1).unwrap_or(m.end())));
                assert_eq!(found, reference, "known_word_match {:?} at {}", string, pos);
            }
            match found {
                None => {
                    let rest = &string[pos..];
                    curr_split = if Self::should_capture(rest, keep_formatting) {
                        Self::split_by_numerals(rest, keep_formatting)
                    } else {
                        Vec::new()
                    };
                    pos = end;
                }
                Some((known_start, known_end)) => {
                    let unparsed = &string[pos..known_start];
                    let known = &string[known_start..known_end];
                    let mut cs: Vec<String> =
                        if Self::should_capture(known, keep_formatting) { vec![known.to_string()] } else { Vec::new() };
                    if !unparsed.is_empty() && Self::should_capture(unparsed, keep_formatting) {
                        let mut v = Self::split_by_numerals(unparsed, keep_formatting);
                        v.extend(cs);
                        cs = v;
                    }
                    curr_split = cs;
                    pos = if known_end > pos { known_end } else { end };
                }
            }
            for token in curr_split {
                if let Some(last) = splitted.last() {
                    if pystr::isdigit(last) && matches!(token.as_str(), "st" | "nd" | "rd" | "th") {
                        continue;
                    }
                }
                splitted.push(token);
            }
        }
        splitted
    }
}

// --- Locale ----------------------------------------------------------------------------

pub struct Locale {
    pub shortname: String,
    info: JsonValue,
    translates_letters: bool,
    native: Option<Box<Locale>>,
    dictionary: OnceLock<Dictionary>,
    simplifications: OnceLock<Vec<(Regex, String)>>,
    relative_translations: OnceLock<Vec<(Regex, String)>>,
}

impl Locale {
    fn new(shortname: &str, language_info: &JsonValue, letter_variants: bool) -> Locale {
        let translates_letters =
            letter_variants && matches!(shortname.split('-').next().unwrap_or(""), "ar" | "fa");
        let mut info = language_info.clone();
        if translates_letters {
            info = translate_letters(&info);
        }
        let native = if translates_letters {
            let mut n = Locale::new(shortname, language_info, false);
            if let JsonValue::Dict(d) = &mut n.info {
                let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                d.insert("name".into(), JsonValue::Str(format!("{}~native", name)));
            }
            Some(Box::new(n))
        } else {
            None
        };
        Locale {
            shortname: shortname.to_string(),
            info,
            translates_letters,
            native,
            dictionary: OnceLock::new(),
            simplifications: OnceLock::new(),
            relative_translations: OnceLock::new(),
        }
    }

    fn native(&self) -> &Locale {
        self.native.as_deref().unwrap_or(self)
    }

    fn date_order_info(&self) -> Option<&str> {
        self.info.get("date_order").and_then(|x| x.as_str())
    }

    fn name(&self) -> &str {
        self.info.get("name").and_then(|x| x.as_str()).unwrap_or("")
    }

    fn dictionary(&self) -> &Dictionary {
        self.dictionary.get_or_init(|| Dictionary::new(&self.info))
    }

    fn simplifications(&self) -> &Vec<(Regex, String)> {
        self.simplifications.get_or_init(|| {
            let no_word_spacing = parse_bool(self.info.get("no_word_spacing"));
            let mut out = Vec::new();
            if let Some(JsonValue::List(l)) = self.info.get("simplifications") {
                for s in l {
                    if let Some(d) = s.as_dict() {
                        if let Some((k, v)) = d.iter().next() {
                            let key = normalize_unicode(k);
                            let value = match v {
                                JsonValue::Int(_) => json_scalar_str(v),
                                _ => normalize_unicode(&json_scalar_str(v)),
                            };
                            let pattern = if no_word_spacing {
                                format!(r"(?!(?<=\d)\d){}", key)
                            } else {
                                format!(r"(?<=\A|\W|_){}(?=\Z|\W|_)", key)
                            };
                            out.push((Regex::with_flags(&pattern, RXI).expect("simplification"), value));
                        }
                    }
                }
            }
            out
        })
    }

    fn relative_translations(&self) -> &Vec<(Regex, String)> {
        self.relative_translations.get_or_init(|| {
            let mut out = Vec::new();
            if let Some(JsonValue::Dict(d)) = self.info.get("relative-type-regex") {
                for (key, value) in d {
                    let mut translations: Vec<String> = match value {
                        JsonValue::List(l) => l.iter().filter_map(|x| x.as_str()).map(normalize_unicode).collect(),
                        _ => Vec::new(),
                    };
                    translations.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
                    let pattern = translations.join("|").replace(r"(\d+", r"(?P<n>\d+");
                    let re = Regex::with_flags(&format!("^(?:{})$", pattern), RXI).expect("relative translation");
                    out.push((re, key.clone()));
                }
            }
            out
        })
    }

    fn translate_numerals(date_string: &str) -> String {
        let mut out = String::new();
        for token in NUMERAL_PATTERN.split(date_string, 0) {
            let token = token.unwrap_or("");
            if pystr::isdecimal(token) && !pystr::isascii(token) {
                for c in token.chars() {
                    out.push_str(&pystr::decimal_value(c).unwrap().to_string());
                }
            } else {
                out.push_str(token);
            }
        }
        out
    }

    fn apply_simplifications(&self, date_string: String) -> String {
        let mut s = date_string;
        for (pattern, replacement) in self.simplifications() {
            s = pystr::lower(&pattern.sub(replacement, &s, 0));
        }
        s
    }

    fn simplify(&self, date_string: &str) -> String {
        let mut s = pystr::lower(date_string);
        if self.translates_letters {
            s = translate_letters_str(&s);
        }
        if self.name() == "ru" {
            let s = self.apply_simplifications(s);
            crate::lazy_re!(PAIRS, r"\b(\d+)\s+(\d+)\b", RX);
            PAIRS.sub_fn(&s, 0, |m: &Match| {
                let first = m.group(1).unwrap_or("");
                let second = m.group(2).unwrap_or("");
                if !matches!(first, "20" | "30") || second.chars().count() != 1 {
                    return m.as_str().to_string();
                }
                let (a, b) = match (pystr::py_int(first), pystr::py_int(second)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => return m.as_str().to_string(),
                };
                let result = a + b;
                if second != "0" && result <= 31 {
                    result.to_string()
                } else {
                    m.as_str().to_string()
                }
            })
        } else {
            self.apply_simplifications(s)
        }
    }

    /// Locale.is_applicable(date_string, strip_timezone=False, settings)
    fn is_applicable(&self, date_string: &str) -> bool {
        let s = Self::translate_numerals(date_string);
        let s = normalize_unicode(&s);
        let s = self.simplify(&s);
        let dictionary = self.dictionary();
        let tokens = dictionary.split(&s, false);
        dictionary.are_tokens_valid(&tokens)
    }

    fn clear_future_words(words: &mut [String]) {
        const FRESHNESS: [&str; 10] =
            ["century", "decade", "fortnight", "day", "week", "month", "year", "hour", "minute", "second"];
        let disjoint =
            !words.iter().filter(|w| !w.is_empty()).any(|w| FRESHNESS.contains(&strip_chars(w, PUNCTUATION)));
        if disjoint {
            if let Some(i) = words.iter().position(|w| w == "in") {
                words[i] = String::new();
            }
        }
    }

    fn join(tokens: &[String], separator: &str) -> String {
        if tokens.is_empty() {
            return String::new();
        }
        let mut joined = tokens[0].clone();
        for i in 1..tokens.len() {
            let (left, right) = (&tokens[i - 1], &tokens[i]);
            if !ALWAYS_KEEP_TOKENS.contains(&left.as_str()) && !ALWAYS_KEEP_TOKENS.contains(&right.as_str()) {
                joined.push_str(separator);
            }
            joined.push_str(right);
        }
        joined
    }

    /// Locale._translate
    fn translate_inner(&self, date_string: &str, keep_formatting: bool, alternative: usize) -> Option<String> {
        if alternative >= MAX_TRANSLATIONS {
            return None;
        }
        let s = Self::translate_numerals(date_string);
        let s = normalize_unicode(&s);
        let s = self.simplify(&s);
        let dictionary = self.dictionary();
        let mut tokens = dictionary.split(&s, keep_formatting);
        let relative_translations = self.relative_translations();
        let mut ambiguous: Vec<(usize, Vec<String>)> = Vec::new();
        let has_unambiguous_month = tokens.iter().any(|t| dictionary.is_unambiguous_month(&pystr::lower(t)));
        for i in 0..tokens.len() {
            let word = pystr::lower(&tokens[i]);
            let mut done = false;
            for (pattern, replacement) in relative_translations {
                if let Some(m) = pattern.match_(&word) {
                    // duplicate (?P<n>...) groups share group 1 in the regex module
                    let g1 = (1..=pattern.groups_count()).find_map(|k| m.group(k)).unwrap_or("");
                    let expanded = expand_backref1(replacement, g1);
                    // pattern is anchored at both ends: a single replacement of the whole word
                    tokens[i] = format!("{}{}{}", &word[..m.start()], expanded, &word[m.end()..]);
                    done = true;
                    break;
                }
            }
            if done {
                continue;
            }
            if has_unambiguous_month && dictionary.weekday_month_conflicts.contains_key(&word) {
                tokens[i] = dictionary.weekday_month_conflicts[&word].clone();
            } else if dictionary.contains(&word) {
                let fallback = if keep_formatting && !pystr::isalpha(&word) { word.clone() } else { String::new() };
                tokens[i] = dictionary.get(&word).filter(|x| !x.is_empty()).unwrap_or(fallback);
                let meanings = dictionary.get_meanings(&word);
                if meanings.len() > 1 {
                    ambiguous.push((i, meanings));
                }
            }
        }
        if alternative > 0 {
            // next(islice(product(*ambiguous.values()), alternative, None), None)
            let mut total: usize = 1;
            for (_, m) in &ambiguous {
                total = total.saturating_mul(m.len());
            }
            if alternative >= total {
                return None;
            }
            let mut rem = alternative;
            let mut picks = vec![0usize; ambiguous.len()];
            for k in (0..ambiguous.len()).rev() {
                let n = ambiguous[k].1.len();
                picks[k] = rem % n;
                rem /= n;
            }
            for (k, (i, meanings)) in ambiguous.iter().enumerate() {
                tokens[*i] = meanings[picks[k]].clone();
            }
        }
        if tokens.iter().any(|t| t == "in") {
            Self::clear_future_words(&mut tokens);
        }
        let mut filtered: Vec<String> = Vec::new();
        let mut trailing_spaces = 0usize;
        let mut i = 0;
        while i < tokens.len() {
            let token = &tokens[i];
            if token.is_empty() {
                let mut next_spaces = 0;
                let mut j = i + 1;
                while j < tokens.len() && tokens[j] == " " {
                    next_spaces += 1;
                    j += 1;
                }
                if trailing_spaces > 0 && next_spaces > 0 {
                    if next_spaces > trailing_spaces {
                        for _ in 0..(next_spaces - trailing_spaces) {
                            filtered.push(" ".to_string());
                        }
                        trailing_spaces = next_spaces;
                    }
                    i += next_spaces + 1;
                    continue;
                }
                i += 1;
                continue;
            }
            filtered.push(token.clone());
            if tokens[i] == " " {
                trailing_spaces += 1;
            } else {
                trailing_spaces = 0;
            }
            i += 1;
        }
        Some(Self::join(&filtered, if keep_formatting { "" } else { " " }))
    }

    /// Locale.translate
    fn translate(&self, date_string: &str) -> String {
        self.translate_inner(date_string, false, 0).unwrap_or_default()
    }
}

/// expand a replacement template referencing only group 1 (`\1`, `\g<1>`, `\g<n>`)
fn expand_backref1(template: &str, g1: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let e = chars[i + 1];
            if e == '1' {
                out.push_str(g1);
                i += 2;
                continue;
            }
            if e == 'g' && i + 2 < chars.len() && chars[i + 2] == '<' {
                if let Some(close) = chars[i + 3..].iter().position(|c| *c == '>') {
                    out.push_str(g1);
                    i += 3 + close + 1;
                    continue;
                }
            }
            match e {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                o => {
                    out.push('\\');
                    out.push(o);
                }
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

struct Locales {
    list: Vec<Locale>,
}

static LOCALES: LazyLock<Locales> = LazyLock::new(|| {
    let list = DATA
        .language_order
        .iter()
        .map(|lang| Locale::new(lang, &DATA.languages[lang], true))
        .collect();
    Locales { list }
});

fn locale_by_shortname(name: &str) -> Option<&'static Locale> {
    LOCALES.list.iter().find(|l| l.shortname == name)
}

// --- timezone parser -------------------------------------------------------------------

struct TzCompiled {
    reverse: bool,
    /// forward: the whole pattern; reverse: the combined prefilter
    pattern: Regex,
    /// reverse family: one anchored pattern per alternative
    alternatives: Vec<(Regex, Regex)>,
    timezones: Vec<(String, i64)>,
    ngroups: usize,
}

struct TzRegexes {
    families: Vec<TzCompiled>,
    names: Regex,
    names_ignorecase: Regex,
}

static TZ: LazyLock<TzRegexes> = LazyLock::new(|| {
    let mut families = Vec::new();
    for f in &DATA.tz_families {
        let alts: Vec<String> = f.alternatives.iter().enumerate().map(|(i, v)| format!("(?P<tz{}>{})", i, v)).collect();
        if f.reverse {
            // template "(.)%s$": emulate regex.REVERSE by trying alternatives in order
            assert_eq!(f.template, "(.)%s$");
            let pattern = Regex::with_flags(&format!("(.)(?:{})$", f.alternatives.join("|")), RXI).expect("tz prefilter");
            let alternatives = f
                .alternatives
                .iter()
                .map(|v| {
                    (
                        Regex::with_flags(&format!(r"(.)(?:{})\Z", v), RXI).expect("tz alt"),
                        Regex::with_flags(&format!("(.)(?:{})(?=\\n\\Z)", v), RXI).expect("tz alt nl"),
                    )
                })
                .collect();
            families.push(TzCompiled { reverse: true, pattern, alternatives, timezones: f.timezones.clone(), ngroups: 0 });
        } else {
            let full = f.template.replacen("%s", &format!("(?:{})", alts.join("|")), 1);
            let pattern = Regex::with_flags(&full, RXI).expect("tz family");
            let ngroups = pattern.groups_count();
            families.push(TzCompiled { reverse: false, pattern, alternatives: Vec::new(), timezones: f.timezones.clone(), ngroups });
        }
    }
    let names_pattern = DATA.tz_names.join("|");
    TzRegexes {
        families,
        names: Regex::new(&names_pattern).expect("tz names"),
        names_ignorecase: Regex::with_flags(&names_pattern, pyre::I).expect("tz names i"),
    }
});

/// _find_tz: ((start, stop) byte span, name, offset seconds)
fn find_tz(string: &str) -> Option<((usize, usize), String, i64)> {
    for fam in &TZ.families {
        if fam.reverse {
            if !fam.pattern.is_search_match(string) {
                continue;
            }
            // at the very end first, then before a final newline
            let mut found = None;
            for pass in 0..2 {
                for (k, (at_end, before_nl)) in fam.alternatives.iter().enumerate() {
                    let re = if pass == 0 { at_end } else { before_nl };
                    if let Some(m) = re.search(string) {
                        found = Some((k, (m.start(), m.end())));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            if let Some((index, span)) = found {
                let (name, offset) = fam.timezones[index].clone();
                return Some((span, name, offset));
            }
        } else {
            let mut best: Option<(usize, (usize, usize))> = None;
            let mut indexes: IndexMap<String, usize> = IndexMap::new();
            let mut pos = 0usize;
            while pos <= string.len() {
                let m = match fam.pattern.search_at(string, pos) {
                    Some(m) => m,
                    None => break,
                };
                let e1 = m.span(1).map(|s| s.1).unwrap_or(0);
                let last = m.span(fam.ngroups).map(|s| s.0);
                let text = match last {
                    Some(st) if st >= e1 => pystr::lower(&string[e1..st]),
                    Some(_) => String::new(),
                    None => {
                        // string[end(1):-1]
                        let end = string.char_indices().last().map(|(i, _)| i).unwrap_or(0);
                        if end >= e1 { pystr::lower(&string[e1..end]) } else { String::new() }
                    }
                };
                let index = match indexes.get(&text) {
                    Some(i) => *i,
                    None => {
                        let g = (2..fam.ngroups).find(|k| m.group(*k).is_some()).unwrap_or(2) - 2;
                        indexes.insert(text, g);
                        g
                    }
                };
                if best.map_or(true, |b| index < b.0) {
                    best = Some((index, (m.start(), m.end())));
                }
                // overlapped=True: next search starts one character after this match's start
                let s = m.start();
                pos = s + string[s..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            }
            if let Some((index, span)) = best {
                let (name, offset) = fam.timezones[index].clone();
                return Some((span, name, offset));
            }
        }
    }
    None
}

fn search_and_pop_tz(date_string: &str) -> Option<(String, String, i64)> {
    let ((start, stop), name, offset) = find_tz(date_string)?;
    // date_string[: start + 1]: keep the first (captured) character
    let first_len = date_string[start..].chars().next().map(|c| c.len_utf8()).unwrap_or(0);
    let glued = stop < date_string.len() && {
        let prev = date_string[..stop].chars().last().unwrap();
        pystr::is_alpha_c(prev)
    };
    let sep = if glued { " " } else { "" };
    Some((format!("{}{}{}", &date_string[..start + first_len], sep, &date_string[stop..]), name, offset))
}

/// pop_tz_offset_from_string: (string, Some((name, offset)))
pub fn pop_tz_offset_from_string(date_string: &str) -> (String, Option<(String, i64)>) {
    let (mut s, name, offset) = match search_and_pop_tz(date_string) {
        None => return (date_string.to_string(), None),
        Some(x) => x,
    };
    for _ in 0..2 {
        match search_and_pop_tz(pystr::rstrip(&s)) {
            Some((rest, _, off)) if off == offset => s = rest,
            _ => break,
        }
    }
    (s, Some((name, offset)))
}

fn word_is_tz(word: &str) -> bool {
    TZ.names.matches_at_start(word)
}

#[allow(dead_code)]
fn is_timezone_token(token: &str) -> bool {
    TZ.names_ignorecase.fullmatch(pystr::strip(token)).is_some()
}

// --- strptime (dateparser.utils.strptime) ------------------------------------------------

fn inspect_format(og_format: &str) -> (bool, bool) {
    crate::lazy_re!(ESC, r"([\\.^$*+?\(\){}\[\]|])");
    crate::lazy_re!(WS, r"\s+");
    crate::lazy_re!(DIRECTIVE, r"%[-_0^#]*[0-9]*([OE]?\\?.?)");
    let f = ESC.sub(r"\\\1", og_format, 0);
    let f = WS.sub(r"\\s+", &f, 0);
    let f = f.replace('\'', "['\u{2bc}]");
    let (mut year, mut dom, mut doy) = (false, false, false);
    for m in DIRECTIVE.find_iter(&f) {
        match m.group(1).unwrap_or("") {
            "Y" | "y" | "G" => year = true,
            "d" => dom = true,
            "j" => doy = true,
            _ => {}
        }
    }
    (dom && !year, doy)
}

/// dateparser.utils.strptime.strptime(date_string, format)
fn dp_strptime(date_string: &str, format: &str) -> Result<DateTime> {
    let (missing_year, doy) = inspect_format(format);
    let (ds, fmt) = if missing_year {
        let year = DateTime::now_local().year;
        (format!("{} {}", year, date_string), format!("%Y {}", format))
    } else {
        (date_string.to_string(), format.to_string())
    };
    let raw = pystrptime::strptime_raw(&ds, &fmt)?;
    let mut obj = DateTime::new(raw.year, raw.month, raw.day, raw.hour, raw.minute, raw.second, 0, None)?;
    if let Some(off) = raw.gmtoff {
        if off.abs() >= 86400 {
            return Err(Error::value("offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24)."));
        }
        obj.tz = Some(pydatetime::Tz { offset_us: off * 1_000_000, name: None });
    }
    if doy && raw.julian != obj.yday() as i64 {
        return Err(Error::value(format!("day of year {} is out of range for year {}", raw.julian, obj.year - 1)));
    }
    if fmt.contains("%f") {
        crate::lazy_re!(TIME_MATCHER, r".*?(?P<hour>2[0-3]|[0-1]\d|\d):(?P<minute>[0-5]\d|\d):(?P<second>6[0-1]|[0-5]\d|\d)\.(?P<microsecond>[0-9]{1,6})", RX);
        crate::lazy_re!(MS_SEARCHER, r"\.(?P<microsecond>[0-9]{1,6})", RX);
        let ms = match TIME_MATCHER.match_(&ds) {
            Some(m) => m.name("microsecond").unwrap_or("").to_string(),
            None => match MS_SEARCHER.search(&ds) {
                Some(m) => m.name("microsecond").unwrap_or("").to_string(),
                // AttributeError in Python: not caught by the callers' ValueError handlers
                None => return Err(Error::new(ErrorKind::Attribute, "'NoneType' object has no attribute 'groupdict'")),
            },
        };
        let mut ms = ms;
        while ms.chars().count() < 6 {
            ms.push('0');
        }
        obj.microsecond = pystr::py_int(&ms).unwrap_or(0) as u32;
    }
    Ok(obj)
}

// --- parser._parser --------------------------------------------------------------------

#[derive(Clone, Debug)]
enum TokVal {
    /// (token, token_type)
    Tok(String, i32),
    /// plain string (set when resolving unset tokens)
    Str(String),
    /// int (set by _correct_for_time_frame)
    #[allow(dead_code)]
    Int(i64),
}

impl TokVal {
    /// value[0]
    fn first(&self) -> Option<String> {
        match self {
            TokVal::Tok(s, _) => Some(s.clone()),
            TokVal::Str(s) => s.chars().next().map(|c| c.to_string()),
            TokVal::Int(_) => None,
        }
    }
    fn truthy(&self) -> bool {
        match self {
            TokVal::Tok(..) => true,
            TokVal::Str(s) => !s.is_empty(),
            TokVal::Int(i) => *i != 0,
        }
    }
}

fn tokenize(ds: &str) -> Vec<(String, i32)> {
    let isdigit = |c: char| "0123456789:".contains(c);
    let isletter = |c: char| c.is_ascii_alphabetic();
    let switch = |a: char, b: Option<char>| -> (i32, bool) {
        if isdigit(a) {
            (0, !b.map_or(false, isdigit))
        } else if isletter(a) {
            (1, !b.map_or(false, isletter))
        } else {
            (2, b.map_or(false, |b| isdigit(b) || isletter(b)))
        }
    };
    let mut out = Vec::new();
    let mut token = String::new();
    for c in ds.chars() {
        if !token.is_empty() {
            let (tt, sw) = switch(token.chars().last().unwrap(), Some(c));
            if !sw {
                token.push(c);
            } else {
                out.push((std::mem::take(&mut token), tt));
                token.push(c);
            }
        } else {
            token.push(c);
        }
    }
    if let Some(last) = token.chars().last() {
        let (tt, _) = switch(last, None);
        out.push((token, tt));
    }
    out
}

const HOUR_MINUTE_RE: &str = r"^([0-9]|0[0-9]|1[0-9]|2[0-3]):[0-5][0-9]$";

fn time_parser(timestring: &str) -> Result<(u32, u32, u32, u32)> {
    const DIRECTIVES: [&str; 8] =
        ["%H:%M:%S", "%I:%M:%S %p", "%H:%M", "%I:%M %p", "%I %p", "%H:%M:%S.%f", "%I:%M:%S.%f %p", "%H:%M %p"];
    for d in DIRECTIVES {
        match dp_strptime(pystr::strip(timestring), d) {
            Ok(t) => return Ok((t.hour, t.minute, t.second, t.microsecond)),
            Err(e) if e.kind == ErrorKind::Value => continue,
            Err(e) => return Err(e),
        }
    }
    Err(Error::value(format!("{} does not seem to be a valid time string", timestring)))
}

struct Parser {
    tokens: Vec<(String, i32)>,
    filtered: Vec<(String, i32, usize)>,
    unset_tokens: Vec<(String, i32, String)>,
    day: Option<i64>,
    month: Option<i64>,
    year: Option<i64>,
    weekday_set: bool,
    time: Option<String>,
    auto_order: Vec<String>,
    token_day: Option<TokVal>,
    token_month: Option<TokVal>,
    token_year: Option<TokVal>,
    token_time: Option<String>,
    token_weekday: Option<TokVal>,
    weekday_modifier: Option<String>,
    date_order: String,
    ordered_num_directives: Vec<(&'static str, Vec<&'static str>)>,
    now: Option<DateTime>,
    tz_offset: Option<i64>,
}

fn num_directives(component: &str) -> Vec<&'static str> {
    match component {
        "month" => vec!["%m"],
        "day" => vec!["%d"],
        _ => vec!["%y", "%Y"],
    }
}

fn resolve_order_list(order: &str) -> Vec<&'static str> {
    match order {
        "DMY" => vec!["day", "month", "year"],
        "DYM" => vec!["day", "year", "month"],
        "MDY" => vec!["month", "day", "year"],
        "MYD" => vec!["month", "year", "day"],
        "YDM" => vec!["year", "day", "month"],
        _ => vec!["year", "month", "day"],
    }
}

fn get_attr_component(do_: &DateTime, component: &str) -> i64 {
    match component {
        "day" => do_.day as i64,
        "month" => do_.month as i64,
        "year" => do_.year as i64,
        _ => 0,
    }
}

impl Parser {
    fn get(&self, component: &str) -> Option<i64> {
        match component {
            "day" => self.day,
            "month" => self.month,
            "year" => self.year,
            _ => None,
        }
    }
    fn set(&mut self, component: &str, v: i64) {
        match component {
            "day" => self.day = Some(v),
            "month" => self.month = Some(v),
            "year" => self.year = Some(v),
            "weekday" => self.weekday_set = true,
            _ => {}
        }
    }
    fn token_of(&self, component: &str) -> Option<&TokVal> {
        match component {
            "day" => self.token_day.as_ref(),
            "month" => self.token_month.as_ref(),
            "year" => self.token_year.as_ref(),
            "weekday" => self.token_weekday.as_ref(),
            _ => None,
        }
    }
    fn set_token(&mut self, component: &str, v: TokVal) {
        match component {
            "day" => self.token_day = Some(v),
            "month" => self.token_month = Some(v),
            "year" => self.token_year = Some(v),
            "weekday" => self.token_weekday = Some(v),
            _ => {}
        }
    }

    fn is_range(&self, first: &str, last: &str) -> bool {
        let is_dash = |index: isize| -> bool {
            index >= 0
                && (index as usize) < self.tokens.len()
                && matches!(self.tokens[index as usize].0.trim_start_matches('.'), "-" | "–")
        };
        let n = self.tokens.len();
        (0..n.saturating_sub(2)).any(|index| {
            let i = index as isize;
            self.tokens[index].0 == first
                && is_dash(i + 1)
                && self.tokens[index + 2].0 == last
                && !is_dash(i - 1)
                && !is_dash(i + 3)
        })
    }

    fn new(tokens: Vec<(String, i32)>, date_order: &str, tz_offset: Option<i64>) -> Result<Parser> {
        let tokens: Vec<(String, i32)> = tokens.into_iter().map(|(t, ty)| (pystr::strip(&t).to_string(), ty)).collect();
        let mut filtered: Vec<(String, i32, usize)> =
            tokens.iter().enumerate().filter(|(_, t)| t.1 <= 1).map(|(i, t)| (t.0.clone(), t.1, i)).collect();
        if !filtered.is_empty() {
            for i in 0..filtered.len() - 1 {
                let preceding = if i > 0 { filtered[i - 1].0.clone() } else { String::new() };
                if matches!(filtered[i].0.as_str(), "am" | "pm") && filtered[i + 1].0.contains(':') && !preceding.contains(':') {
                    filtered.swap(i, i + 1);
                }
            }
        }
        let mut p = Parser {
            tokens,
            filtered,
            unset_tokens: Vec::new(),
            day: None,
            month: None,
            year: None,
            weekday_set: false,
            time: None,
            auto_order: Vec::new(),
            token_day: None,
            token_month: None,
            token_year: None,
            token_time: None,
            token_weekday: None,
            weekday_modifier: None,
            date_order: date_order.to_string(),
            ordered_num_directives: resolve_order_list(date_order).into_iter().map(|k| (k, num_directives(k))).collect(),
            now: None,
            tz_offset,
        };
        let mut numbers: Vec<&String> =
            p.filtered.iter().filter(|t| t.1 == 0 && pystr::isdigit(&t.0)).map(|t| &t.0).collect();
        numbers.sort_by_key(|s| s.chars().count());
        if !p.filtered.iter().any(|t| t.1 == 1)
            && numbers.len() == 2
            && numbers[0].chars().count() <= 2
            && numbers[1].chars().count() == 4
        {
            p.ordered_num_directives = ["month", "day", "year"].iter().map(|k| (*k, num_directives(k))).collect();
        }
        let mut skip_index: Vec<usize> = Vec::new();
        let mut skip_component: Option<&'static str> = None;
        let skip_tokens = ["t", "year", "hour", "minute"];
        let mut nothing_to_parse = true;
        let hm = Regex::cached(HOUR_MINUTE_RE, RX)?;
        crate::lazy_re!(MICROSECOND, r"\d{1,6}", RX);
        crate::lazy_re!(MERIDIAN, r"am|pm", RX);
        for index in 0..p.filtered.len() {
            if skip_index.contains(&index) {
                continue;
            }
            let (mut token, token_type, original_index) = p.filtered[index].clone();
            if skip_tokens.contains(&token.as_str()) {
                continue;
            }
            nothing_to_parse = false;
            if WEEKDAY_MODIFIERS.contains(&token.as_str()) {
                if p.weekday_modifier.is_some() {
                    return Err(Error::value(format!("Unable to parse: {}", token)));
                }
                p.weekday_modifier = Some(token);
                continue;
            }
            if p.time.is_none() {
                let mut meridian_index = index + 1;
                // with contextlib.suppress(Exception)
                (|| -> Option<()> {
                    let is_before_period = p.tokens.get(original_index + 1)?.0 == ".";
                    let is_after_period = original_index != 0 && p.tokens[original_index - 1].0 == ".";
                    if is_before_period && !is_after_period {
                        let index_next_token = index + 1;
                        let next_token = p.filtered.get(index_next_token)?.0.clone();
                        let idx_in_tokens = p.filtered[index_next_token].2;
                        let next_is_last = index_next_token == p.filtered.len() - 1;
                        if next_is_last || p.tokens.get(idx_in_tokens + 1)?.0 != "." {
                            let new_token = format!("{}:{}", token, next_token);
                            if hm.matches_at_start(&new_token) {
                                token = new_token;
                                skip_index.push(index + 1);
                                meridian_index += 1;
                            }
                        }
                    }
                    Some(())
                })();
                let microsecond: Option<String> = (|| -> Option<String> {
                    let ms = MICROSECOND.search(&p.filtered.get(index + 1)?.0)?.as_str().to_string();
                    token.find(':')?;
                    let pos = p.tokens.iter().position(|t| t.0 == token && t.1 == 0)?;
                    p.tokens.get(pos + 1)?.0.find('.')?;
                    Some(ms)
                })();
                let microsecond = microsecond.filter(|m| !m.is_empty());
                if microsecond.is_some() {
                    meridian_index += 1;
                }
                let meridian: Option<String> = (|| -> Option<String> {
                    Some(MERIDIAN.search(&p.filtered.get(meridian_index)?.0)?.as_str().to_string())
                })()
                .filter(|m| !m.is_empty());
                if token.contains(':') || meridian.is_some() || microsecond.is_some() {
                    let tt = match (&meridian, &microsecond) {
                        (Some(mer), None) => {
                            skip_index.push(meridian_index);
                            format!("{} {}", token, mer)
                        }
                        (None, Some(ms)) => {
                            skip_index.push(index + 1);
                            format!("{}.{}", token, ms)
                        }
                        (Some(mer), Some(ms)) => {
                            skip_index.push(index + 1);
                            skip_index.push(meridian_index);
                            format!("{}.{} {}", token, ms, mer)
                        }
                        (None, None) => token.clone(),
                    };
                    p.token_time = Some(tt.clone());
                    p.time = Some(tt);
                    continue;
                }
            }
            let results = p.parse_token(token_type, &token, skip_component)?;
            for (component, value) in results {
                if token.chars().count() == 4 && component == "year" {
                    skip_component = Some("year");
                }
                p.set(component, value);
            }
        }
        if nothing_to_parse {
            return Err(Error::value("Nothing to parse"));
        }
        let known: Vec<&str> = ["year", "month", "day"].into_iter().filter(|a| p.get(a).is_some()).collect();
        let unknown: Vec<&str> = ["year", "month", "day"].into_iter().filter(|a| p.get(a).is_none()).collect();
        let _ = known;
        let unset: Vec<(String, i32, String)> = p
            .unset_tokens
            .iter()
            .filter(|u| {
                !(p.token_day.as_ref().map_or(false, |t| t.truthy())
                    && p.token_day.as_ref().and_then(|t| t.first()).map_or(false, |f| p.is_range(&f, &u.0)))
            })
            .cloned()
            .collect();
        if unset.len() > unknown.len() {
            return Err(Error::value("Too many numbers in date string"));
        }
        for attr in unknown {
            for (token, token_type, _) in &unset {
                if *token_type == 0 {
                    let v = pystr::py_int(token).ok_or_else(|| Error::value("invalid literal for int()"))?;
                    p.set_token(attr, TokVal::Str(token.clone()));
                    p.set(attr, v);
                }
            }
        }
        Ok(p)
    }

    fn unparsed_number_error(&self, token: &str) -> Error {
        Error::value(format!("Unable to parse: {}", token))
    }

    fn set_and_return(&mut self, token: &str, token_type: i32, component: &'static str, do_: &DateTime, skip_date_order: bool) -> Vec<(&'static str, i64)> {
        if !skip_date_order {
            self.auto_order.push(component.to_string());
        }
        self.set_token(component, TokVal::Tok(token.to_string(), token_type));
        vec![(component, get_attr_component(do_, component))]
    }

    fn parse_token(&mut self, token_type: i32, token: &str, skip_component: Option<&'static str>) -> Result<Vec<(&'static str, i64)>> {
        if token_type == 0 {
            self.parse_number(token, skip_component)
        } else {
            self.parse_alpha(token, skip_component)
        }
    }

    fn try_directives(
        &mut self,
        token: &str,
        num_directives: &[(&'static str, Vec<&'static str>)],
        skip_component: Option<&'static str>,
        skip_directive: Option<&str>,
    ) -> Result<Vec<(&'static str, i64)>> {
        let token_type = 0;
        for (component, directives) in num_directives {
            if skip_component == Some(*component) {
                continue;
            }
            for directive in directives {
                if Some(*directive) == skip_directive {
                    continue;
                }
                let do_ = match dp_strptime(token, directive) {
                    Ok(d) => d,
                    Err(e) if e.kind == ErrorKind::Value => continue,
                    Err(e) => return Err(e),
                };
                let prev_value = self.get(component);
                if prev_value.map_or(true, |v| v == 0) {
                    return Ok(self.set_and_return(token, token_type, component, &do_, false));
                }
                // prev_token, prev_type = getattr(self, f"_token_{component}")
                let (prev_token, prev_type) = match self.token_of(component) {
                    Some(TokVal::Tok(t, ty)) => (t.clone(), *ty),
                    Some(TokVal::Str(s)) => {
                        // unpacking a string of length 2 yields its characters
                        let cs: Vec<char> = s.chars().collect();
                        if cs.len() != 2 {
                            continue; // ValueError caught by the outer handler
                        }
                        (cs[0].to_string(), -1)
                    }
                    _ => continue,
                };
                if prev_type == token_type {
                    match dp_strptime(&prev_token, directive) {
                        Ok(_) => {}
                        Err(e) if e.kind == ErrorKind::Value => {
                            self.unset_tokens.push((prev_token, prev_type, component.to_string()));
                            return Ok(self.set_and_return(token, token_type, component, &do_, false));
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        Err(self.unparsed_number_error(token))
    }

    fn parse_number(&mut self, token: &str, skip_component: Option<&'static str>) -> Result<Vec<(&'static str, i64)>> {
        let mut nd = self.ordered_num_directives.clone();
        if skip_component == Some("year") && self.day.is_none() && self.month.is_none() && !self.date_order.starts_with('Y') {
            nd = ["month", "day", "year"].iter().map(|k| (*k, num_directives(k))).collect();
        }
        let order: Vec<&str> = self.ordered_num_directives.iter().map(|x| x.0).collect();
        let yi = order.iter().position(|x| *x == "year").unwrap();
        let passed = order[yi + 1..].iter().any(|c| self.get(c).is_some());
        if passed {
            match self.try_directives(token, &nd, skip_component, Some("%y")) {
                Ok(r) => return Ok(r),
                Err(e) if e.kind == ErrorKind::Value => {}
                Err(e) => return Err(e),
            }
        }
        self.try_directives(token, &nd, skip_component, None)
    }

    fn parse_alpha(&mut self, token: &str, skip_component: Option<&'static str>) -> Result<Vec<(&'static str, i64)>> {
        let token_type = 1;
        for (component, directives) in [("weekday", ["%A", "%a"]), ("month", ["%B", "%b"])] {
            if skip_component == Some(component) {
                continue;
            }
            for directive in directives {
                // with contextlib.suppress(Exception)
                let do_ = match dp_strptime(token, directive) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let prev_value: Option<i64> = if component == "weekday" {
                    if self.weekday_set { Some(1) } else { None }
                } else {
                    self.get(component)
                };
                if prev_value.map_or(true, |v| v == 0) {
                    return Ok(self.set_and_return(token, token_type, component, &do_, true));
                }
                if component == "month" {
                    let cond = self.day.map_or(true, |d| d == 0) || {
                        let a = self.token_month.as_ref().and_then(|t| t.first());
                        let b = self.token_day.as_ref().and_then(|t| t.first());
                        match (a, b) {
                            (Some(a), Some(b)) => self.is_range(&a, &b),
                            _ => continue, // TypeError/AttributeError suppressed
                        }
                    };
                    if cond {
                        // _month_number_becomes_day
                        if self.day.map_or(false, |d| d != 0) {
                            if let Some(i) = self.auto_order.iter().position(|x| x == "day") {
                                self.auto_order.remove(i);
                            } else {
                                continue;
                            }
                        }
                        match self.auto_order.iter().position(|x| x == "month") {
                            Some(i) => self.auto_order[i] = "day".to_string(),
                            None => continue, // ValueError suppressed
                        }
                        self.token_day = self.token_month.clone();
                        self.token_month = Some(TokVal::Tok(token.to_string(), token_type));
                        return Ok(vec![("month", do_.month as i64), ("day", prev_value.unwrap())]);
                    }
                }
            }
        }
        Err(Error::value(format!("Unable to parse: {}", token)))
    }

    fn now(&self) -> DateTime {
        // _now(settings, tz): datetime.now(tz).replace(tzinfo=None) or local now
        match self.tz_offset {
            Some(off) => {
                let utc = chrono::Utc::now().naive_utc() + chrono::Duration::seconds(off);
                use chrono::{Datelike, Timelike};
                DateTime {
                    year: utc.year(),
                    month: utc.month(),
                    day: utc.day(),
                    hour: utc.hour(),
                    minute: utc.minute(),
                    second: utc.second(),
                    microsecond: utc.and_utc().timestamp_subsec_micros(),
                    tz: None,
                }
            }
            None => DateTime::now_local(),
        }
    }

    fn results(&mut self) -> Result<DateTime> {
        let missing: Vec<&str> = ["day", "month", "year"].into_iter().filter(|f| self.get(f).map_or(true, |v| v == 0)).collect();
        if STRICT_PARSING && !missing.is_empty() {
            return Err(Error::value(format!("Fields missing from the date string: {}", missing.join(", "))));
        }
        let now = self.now();
        self.now = Some(now.clone());
        let time = match &self.time {
            Some(t) => Some(time_parser(t)?),
            None => None,
        };
        let day = self.day.filter(|v| *v != 0).unwrap_or(now.day as i64);
        let month = self.month.filter(|v| *v != 0).unwrap_or(now.month as i64);
        let mut year = self.year.filter(|v| *v != 0).unwrap_or(now.year as i64);
        let (h, mi, s, us) = time.unwrap_or((0, 0, 0, 0));
        match DateTime::new(year, month, day, h as i64, mi as i64, s as i64, us as i64, None) {
            Ok(d) => Ok(d),
            Err(e) => {
                if e.msg.contains("day is out of range") {
                    if !(self.token_day.as_ref().map_or(false, |t| t.truthy()) || self.token_weekday.is_some()) {
                        let last = pydatetime::days_in_month(year as i32, month as u32) as i64;
                        return DateTime::new(year, month, last, h as i64, mi as i64, s as i64, us as i64, None);
                    }
                    if !self.token_year.as_ref().map_or(false, |t| t.truthy())
                        && day == 29
                        && month == 2
                        && !pydatetime::is_leap(year as i32)
                    {
                        year = correct_leap_year(year);
                        return DateTime::new(year, month, day, h as i64, mi as i64, s as i64, us as i64, None);
                    }
                }
                Err(e)
            }
        }
    }

    fn correct_for_time_frame(&mut self, dateobj: DateTime) -> Result<DateTime> {
        let mut dateobj = dateobj;
        let now = self.now.clone().unwrap();
        let tok_y = self.token_year.as_ref().map_or(false, |t| t.truthy());
        let tok_m = self.token_month.as_ref().map_or(false, |t| t.truthy());
        let tok_d = self.token_day.as_ref().map_or(false, |t| t.truthy());
        if let Some(tw) = self.token_weekday.clone().filter(|_| !(tok_y || tok_m || tok_d)) {
            let days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
            let tname = tw.first().unwrap_or_default();
            let lower3: String = pystr::lower(&tname.chars().take(3).collect::<String>());
            let target = days.iter().position(|d| *d == lower3).ok_or_else(|| Error::value("not in list"))? as i64;
            let wd = dateobj.weekday() as i64;
            let steps_forward = (target - wd).rem_euclid(7);
            let steps_back = (wd - target).rem_euclid(7);
            let modifier = self.weekday_modifier.as_deref();
            let steps = if modifier == Some("next") {
                if steps_forward == 0 { 7 } else { steps_forward }
            } else if modifier == Some("this") {
                steps_forward
            } else if modifier == Some("last") || PREFER_DATES_FROM == "past" {
                -(if steps_back == 0 { 7 } else { steps_back })
            } else {
                -steps_back
            };
            let ord = dateobj.ordinal() + steps;
            if !(1..=pydatetime::ymd2ord(9999, 12, 31)).contains(&ord) {
                return Err(Error::new(ErrorKind::Overflow, "date value out of range"));
            }
            let (y, m, d) = pydatetime::ord2ymd(ord);
            dateobj.year = y;
            dateobj.month = m;
            dateobj.day = d;
            self.token_month = Some(TokVal::Int(m as i64));
        } else if self.weekday_modifier.is_some() && !(self.token_weekday.is_some() && tok_d) {
            return Err(Error::value(format!("Unable to parse: {}", self.weekday_modifier.as_deref().unwrap())));
        }
        if self.month.map_or(false, |m| m != 0) && self.year.map_or(true, |y| y == 0) {
            // not reachable with STRICT_PARSING (year is always set)
        }
        if let Some(TokVal::Tok(t, _)) = &self.token_year {
            if t.chars().count() == 2 {
                if naive_lt(&now, &dateobj) {
                    if PREFER_DATES_FROM.contains("past") {
                        dateobj = replace_year(&dateobj, dateobj.year as i64 - 100)?;
                    }
                } else if PREFER_DATES_FROM.contains("future") {
                    dateobj = replace_year(&dateobj, dateobj.year as i64 + 100)?;
                }
            }
        } else if let Some(TokVal::Str(s)) = &self.token_year {
            // len(self._token_year[0]) is the length of one character
            let _ = s;
        }
        if self.token_time.is_some() && !(tok_y || self.token_month.as_ref().map_or(false, |t| t.truthy()) || tok_d || self.token_weekday.is_some()) {
            if naive_lt(&now, &dateobj) {
                dateobj = add_days(&dateobj, -1)?;
            }
        }
        Ok(dateobj)
    }

    fn period(&self) -> &'static str {
        if self.time.is_some() || self.day.map_or(false, |d| d != 0) {
            return "day";
        }
        if self.month.map_or(false, |m| m != 0) {
            return "month";
        }
        if self.year.map_or(false, |y| y != 0) {
            return "year";
        }
        "day"
    }
}

fn naive_lt(a: &DateTime, b: &DateTime) -> bool {
    a.naive_key() < b.naive_key()
}

fn replace_year(d: &DateTime, year: i64) -> Result<DateTime> {
    DateTime::new(year, d.month as i64, d.day as i64, d.hour as i64, d.minute as i64, d.second as i64, d.microsecond as i64, d.tz.clone())
}

fn add_days(d: &DateTime, n: i64) -> Result<DateTime> {
    let ord = d.ordinal() + n;
    if !(1..=pydatetime::ymd2ord(9999, 12, 31)).contains(&ord) {
        return Err(Error::new(ErrorKind::Overflow, "date value out of range"));
    }
    let (y, m, dd) = pydatetime::ord2ymd(ord);
    let mut out = d.clone();
    out.year = y;
    out.month = m;
    out.day = dd;
    Ok(out)
}

fn correct_leap_year(current: i64) -> i64 {
    // PREFER_DATES_FROM == "past": previous leap year
    let mut y = current - 1;
    while !pydatetime::is_leap(y as i32) {
        y -= 1;
    }
    y
}

/// date_parser._parse_with_parts(translated, _parse_absolute, settings, date_order)
fn parse_with_parts(date_string: &str, date_order: &str) -> Result<(DateTime, &'static str)> {
    if pystr::strip(date_string).is_empty() {
        return Err(Error::value("Empty string"));
    }
    crate::lazy_re!(BRACES, r"[{}()<>\[\]]+", RX);
    let ds = BRACES.sub("", date_string, 0);
    let (ds, ptz) = pop_tz_offset_from_string(&ds);
    let tokens = tokenize(&ds);
    if tokens.is_empty() {
        // tokenizer on an empty string: token[-1] raises IndexError
        return Err(Error::new(ErrorKind::Index, "string index out of range"));
    }
    let mut po = Parser::new(tokens, date_order, ptz.as_ref().map(|p| p.1))?;
    let dateobj = po.results()?;
    let dateobj = po.correct_for_time_frame(dateobj)?;
    // _correct_for_month / _correct_for_day: tokens are always present under STRICT_PARSING
    let period = po.period();
    // timezone handling: TIMEZONE is "local", RETURN_AS_TIMEZONE_AWARE False -> naive result
    Ok((dateobj, period))
}

// --- _replace_part_of_day ---------------------------------------------------------------

fn replace_part_of_day(translated: &str) -> String {
    crate::lazy_re!(PART_OF_DAY, r"(?<!\S)(early_morning|morning|afternoon|evening|night)(?!\S)", RX);
    crate::lazy_re!(TIME_PATTERN, r"\d\s*(?::|(?:am|pm)(?!\S))", RX);
    crate::lazy_re!(
        TRAILING_NUMBER,
        r"(?<![\d:/.-])(?P<month>(?<!\d\s*)(?:january|february|march|april|may|june|july|august|september|october|november|december)\s+)?(?P<hour>\d{1,2})(?P<minutes>:\d{2})?\s*$",
        RX
    );
    let m = match PART_OF_DAY.search(translated) {
        None => return translated.to_string(),
        Some(m) => m,
    };
    let part = m.group(1).unwrap_or("").to_string();
    let before = &translated[..m.start()];
    let after = &translated[m.end()..];
    if let Some(number) = TRAILING_NUMBER.search(before) {
        if number.name("month").is_none() {
            let hour = match pystr::py_int(number.name("hour").unwrap_or("")) {
                Some(h) => h,
                None => return translated.to_string(),
            };
            if hour > 12 {
                return translated.to_string();
            }
            let meridiem = if matches!(part.as_str(), "early_morning" | "morning") {
                "am"
            } else if part == "night" && !(6..=11).contains(&hour) {
                "am"
            } else {
                "pm"
            };
            let minutes = number.name("minutes").unwrap_or(":00");
            let minutes = if minutes.is_empty() { ":00" } else { minutes };
            let time_string = format!("{}{} {}", hour, minutes, meridiem);
            return format!("{}{} {}", &before[..number.start()], time_string, after);
        }
    }
    let rest = format!("{} {}", before, after);
    if pystr::strip(&rest).is_empty() {
        return translated.to_string();
    }
    if TIME_PATTERN.is_search_match(&rest) {
        return rest;
    }
    let part_time = match part.as_str() {
        "early_morning" => "03:00:00",
        "morning" => "09:00:00",
        "afternoon" => "15:00:00",
        "evening" => "18:00:00",
        _ => "20:00:00",
    };
    format!("{} {}", rest, part_time)
}

// --- _DateLocaleParser -------------------------------------------------------------------

fn locale_date_order(locale: &Locale) -> String {
    // PREFER_LOCALE_DATE_ORDER and DATE_ORDER not modified
    locale.date_order_info().unwrap_or(DATE_ORDER).to_string()
}

type FailedKey = (String, String);

fn parse_using_locale(
    locale: &Locale,
    date_string: &str,
    alternatives: bool,
    failed: &mut HashSet<FailedKey>,
) -> Result<Option<DateTime>> {
    let order = locale_date_order(locale);
    let attempt = |translated: &str, failed: &mut HashSet<FailedKey>| -> Result<Option<DateTime>> {
        let key = (translated.to_string(), order.clone());
        if !failed.is_empty() && failed.contains(&key) {
            return Ok(None);
        }
        // _parse_translation: custom-formats yields nothing without date_formats
        let mut result = None;
        for parser in PARSERS {
            if parser == "absolute-time" {
                match parse_with_parts(translated, &order) {
                    Ok((d, _period)) => {
                        result = Some(d);
                        break;
                    }
                    Err(e) if e.is_value_error() => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if result.is_none() {
            failed.insert(key);
        }
        Ok(result)
    };
    if !alternatives {
        let translated = match locale.translate_inner(date_string, false, 0) {
            Some(t) => replace_part_of_day(&t),
            None => return Ok(None),
        };
        return attempt(&translated, failed);
    }
    let mut alternative = 1;
    loop {
        let translated = match locale.translate_inner(date_string, false, alternative) {
            None => return Ok(None),
            Some(t) => replace_part_of_day(&t),
        };
        if let Some(d) = attempt(&translated, failed)? {
            return Ok(Some(d));
        }
        alternative += 1;
    }
}

fn parse_using_applicable_locales(date_string: &str) -> Result<Option<(DateTime, &'static Locale)>> {
    let mut failed: HashSet<FailedKey> = HashSet::new();
    let mut tried: Vec<&'static Locale> = Vec::new();
    // date_strings(): the string, then the one with a timezone popped (lazily computed)
    let mut stripped: Option<Option<String>> = None;
    let letter_free = !date_string.chars().any(pystr::is_alpha_c);
    let mut yielded_orders: IndexSet<Option<String>> = IndexSet::new();
    let mut yielded: Vec<*const Locale> = Vec::new();
    let mut letter_variant: Vec<&'static Locale> = Vec::new();
    let has_variant_letters = date_string.chars().any(|c| matches!(c, 'ی' | 'ک' | 'ي' | 'ك'));
    let mut candidates: Vec<(&'static Locale, bool)> = Vec::new();
    for l in &LOCALES.list {
        candidates.push((l, false));
        if l.native.is_some() {
            letter_variant.push(l);
        }
    }
    if has_variant_letters {
        for l in letter_variant {
            candidates.push((l, true));
        }
    }
    for (locale, self_applicable) in candidates {
        let order = locale.date_order_info().map(|s| s.to_string());
        if yielded.contains(&(locale as *const Locale)) || (letter_free && yielded_orders.contains(&order)) {
            continue;
        }
        let applicable = if self_applicable { locale } else { locale.native() };
        let mut ok = applicable.is_applicable(date_string);
        if !ok {
            if stripped.is_none() {
                let (s, _) = pop_tz_offset_from_string(date_string);
                stripped = Some(if s == date_string { None } else { Some(s) });
            }
            if let Some(Some(s)) = &stripped {
                ok = applicable.is_applicable(s);
            }
        }
        if !ok {
            continue;
        }
        yielded_orders.insert(order);
        yielded.push(locale as *const Locale);
        tried.push(locale);
        if let Some(d) = parse_using_locale(locale, date_string, false, &mut failed)? {
            return Ok(Some((d, locale)));
        }
    }
    for locale in tried {
        if let Some(d) = parse_using_locale(locale, date_string, true, &mut failed)? {
            return Ok(Some((d, locale)));
        }
    }
    Ok(None)
}

// --- DateDataParser.get_date_data -----------------------------------------------------------

fn sanitize_spaces(s: &str) -> String {
    crate::lazy_re!(SPACES, r"\s+", RX);
    crate::lazy_re!(TRIM_SPACES, r"^\s+(\S.*?)\s+$", RX);
    let s = s.replace('\u{a0}', " ");
    let s = SPACES.sub(" ", &s, 0);
    TRIM_SPACES.sub(r"\1", &s, 0)
}

crate::lazy_re!(ROMAN_YEAR, r"\bM{1,3}(?:CM|CD|D?C{0,4})(?:XC|XL|L?X{0,4})(?:IX|IV|V?I{0,4})\b", RX);

fn roman_to_int(numeral: &str) -> i64 {
    let v = |c: char| match c {
        'M' => 1000,
        'D' => 500,
        'C' => 100,
        'L' => 50,
        'X' => 10,
        'V' => 5,
        _ => 1,
    };
    let values: Vec<i64> = numeral.chars().map(v).collect();
    let mut total = 0;
    for i in 0..values.len() {
        let next = values.get(i + 1).copied().unwrap_or(0);
        total += if values[i] < next { -values[i] } else { values[i] };
    }
    total
}

fn is_short_roman_year(numeral: &str) -> bool {
    let n = numeral.chars().count();
    (3..5).contains(&n) && !numeral.starts_with("MMM")
}

/// dateparser.date.sanitize_date
pub fn sanitize_date(date_string: &str) -> String {
    crate::lazy_re!(SKIP, r"\t|\n|\r|\u00bb|,\s\u0432\b|\u200e|\xb7|\u200f|\u064e|\u064f", RX | pyre::M);
    crate::lazy_re!(RUSSIAN, r"([\W\d])\u0433\.", RXI);
    crate::lazy_re!(CROATIAN, r"(?<!\d)(\d+)\.\s?(\d+)\.\s?(\d+)\.( u)?", RXI);
    crate::lazy_re!(PERIOD, r"(?<=[^0-9\s])\.", RX);
    crate::lazy_re!(FOUR_DIGITS, r"\d{4}", RX);
    crate::lazy_re!(DECIMAL_COMMA, r"(?<=\d:\d{2}:\d{2}),(?=(\d{3,})(\s*[ap]\.?m\b)?)", RXI);
    crate::lazy_re!(ON, r"^.*?on:\s+(.*)", RX);
    crate::lazy_re!(COPYRIGHT, r"(?:©|\(c\)|\bcopyright)\s*$", RXI);
    let s = SKIP.sub(" ", date_string, 0);
    let s = RUSSIAN.sub(r"\1 ", &s, 0);
    let s = CROATIAN.sub(r"\1.\2.\3 ", &s, 0);
    let s = sanitize_spaces(&s);
    let s = PERIOD.sub("", &s, 0);
    let s = ROMAN_YEAR.sub_fn(&s, 0, |m: &Match| {
        let numeral = m.as_str();
        let n = numeral.chars().count();
        let copyright = || {
            let start = m.start();
            // search(string, max(0, start - 10), start)
            let prefix = &s[..start];
            let nchars = prefix.chars().count();
            let from_char = nchars.saturating_sub(10);
            let from = prefix.char_indices().nth(from_char).map(|x| x.0).unwrap_or(prefix.len());
            COPYRIGHT.search_at(prefix, from).is_some()
        };
        if n >= 5 || (is_short_roman_year(numeral) && copyright()) {
            roman_to_int(numeral).to_string()
        } else {
            numeral.to_string()
        }
    });
    let year_end = FOUR_DIGITS.search(&s).map(|m| m.end()).unwrap_or(s.len());
    let s = DECIMAL_COMMA.sub_fn(&s, 0, |m: &Match| {
        let g1 = m.group(1).unwrap_or("");
        let g2 = m.group(2);
        if g1.chars().count() == 4 && g2.map_or(true, |x| x.is_empty()) && year_end > m.start() {
            ",".to_string()
        } else {
            ".".to_string()
        }
    });
    let s = ON.sub(r"\1", &s, 0);
    let s = s.trim_end_matches(':').to_string();
    let s: String = s
        .chars()
        .map(|c| match c {
            '\u{2019}' | '\u{02bc}' | '\u{02bb}' | '\u{055a}' | '\u{a78c}' | '\u{2032}' | '\u{2035}' | '\u{02b9}' | '\u{ff07}' => '\'',
            '\u{058a}' | '\u{05be}' | '\u{1400}' | '\u{1806}' | '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}'
            | '\u{2014}' | '\u{2015}' | '\u{2053}' | '\u{207b}' | '\u{208b}' | '\u{2212}' | '\u{2e17}' | '\u{2e1a}'
            | '\u{2e3a}' | '\u{2e3b}' | '\u{2e40}' | '\u{2e5d}' | '\u{301c}' | '\u{3030}' | '\u{30a0}' | '\u{fe31}'
            | '\u{fe32}' | '\u{fe58}' | '\u{fe63}' | '\u{ff0d}' | '\u{10d6e}' | '\u{10ead}' => '-',
            o => o,
        })
        .collect();
    pystr::strip(&s).to_string()
}

fn replace_quarter(date_string: &str) -> Option<String> {
    crate::lazy_re!(
        QUARTER,
        r"\s*(?:(?P<year>(?:19|20)\d\d)[-\s]?Q0?(?P<quarter>[1-4])|Q0?(?P<quarter2>[1-4])[-\s]?(?P<year2>(?:19|20)\d\d))\s*",
        RXI
    );
    let m = QUARTER.fullmatch(date_string)?;
    let now = DateTime::now_local();
    // PREFER_MONTH_OF_YEAR "current"
    let offset = (now.month as i64 - 1) % 3;
    let year = m.name("year").or(m.name("year2")).unwrap_or("");
    let quarter = pystr::py_int(m.name("quarter").or(m.name("quarter2")).unwrap_or("1")).unwrap_or(1);
    Some(format!("{}-{:02}", year, 3 * quarter - 2 + offset))
}

fn parse_with_short_roman_year(date_string: &str) -> Result<Option<DateTime>> {
    let numerals: Vec<(usize, usize, String)> = ROMAN_YEAR
        .find_iter(date_string)
        .into_iter()
        .filter(|m| is_short_roman_year(m.as_str()))
        .map(|m| (m.start(), m.end(), m.as_str().to_string()))
        .collect();
    if numerals.len() != 1 {
        return Ok(None);
    }
    let (start, end, numeral) = &numerals[0];
    let rest_string = format!("{} {}", &date_string[..*start], &date_string[*end..]);
    let (rest, locale) = match parse_using_applicable_locales(&rest_string)? {
        None => return Ok(None),
        Some(x) => x,
    };
    let _ = rest;
    // "year" in rest.parts: the absolute parser always reports year/month/day under
    // STRICT_PARSING, so the numeral cannot be the year
    let parts_have_year = true;
    if parts_have_year {
        return Ok(None);
    }
    let locale = locale_by_shortname(&locale.shortname).unwrap();
    let translated = locale.translate(&rest_string);
    if !pystr::split_ws(&translated).iter().any(|w| MONTHS.contains(w)) {
        return Ok(None);
    }
    let s = format!("{}{}{}", &date_string[..*start], roman_to_int(numeral), &date_string[*end..]);
    Ok(parse_using_applicable_locales(&s)?.map(|x| x.0))
}

/// `DateDataParser.get_date_data(date_string)["date_obj"]` with htmldate's settings
pub fn get_date_obj(date_string: &str) -> Result<Option<DateTime>> {
    let ds = sanitize_date(date_string);
    let quarter = replace_quarter(&ds);
    let ds = quarter.clone().unwrap_or(ds);
    let parsed = match parse_using_applicable_locales(&ds)? {
        Some((d, _)) => Some(d),
        None => parse_with_short_roman_year(&ds)?,
    };
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_locale_regexes_compile() {
        for l in &LOCALES.list {
            for loc in [l, l.native()] {
                let d = loc.dictionary();
                d.split_regex().force();
                d.split_relative_regex().force();
                d.match_relative_regex().force();
                for (r, _) in loc.simplifications() {
                    r.force();
                }
                for (r, _) in loc.relative_translations() {
                    r.force();
                }
            }
        }
        let _ = &TZ.names;
        for c in ['a', '_', ' ', '1', 'é', '\u{300}', '\u{b2}', '-'] {
            let p = Regex::with_flags(r"\w", RX).unwrap();
            assert_eq!(rx_is_word(c), p.is_match(&c.to_string()), "{:?}", c);
        }
    }

    #[test]
    fn samples() {
        let d = get_date_obj("16 marca 2021").unwrap().unwrap();
        assert_eq!((d.year, d.month, d.day), (2021, 3, 16));
        let d = get_date_obj("Jueves 28 de Abril de 2022 5:03 PM").unwrap().unwrap();
        assert_eq!((d.year, d.month, d.day, d.hour, d.minute), (2022, 4, 28, 17, 3));
    }
}
