//! Port of charset_normalizer 3.5.3 `from_bytes` (api.py, cd.py, md.py, utils.py, models.py)
//! with default arguments. Constants come from tools/gen_charset.py; decoding uses the
//! CPython-exact codecs of `crate::codecs`; result ordering uses the CPython TimSort port.

use crate::codecs::{self, CodecError, Errors};
use crate::json::{self, JsonValue};
use crate::pyre::Regex;
use crate::pystr;
use indexmap::IndexMap;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

// --- data -------------------------------------------------------------------------------------

struct Data {
    iana_supported: Vec<String>,
    iana_supported_mb_first: Vec<String>,
    similar: HashMap<String, Vec<String>>,
    iana_names: HashMap<String, String>,
    marks: Vec<(String, Vec<Vec<u8>>)>,
    single_byte: HashSet<String>,
    known_mb: HashSet<String>,
    cjk: HashSet<String>,
    jp: HashSet<String>,
    ko: HashSet<String>,
    zh: HashSet<String>,
    frequencies: Vec<(String, Vec<char>)>,
    freq_rank: HashMap<String, HashMap<char, usize>>,
    freq_set: HashMap<String, HashSet<char>>,
    range_starts: Vec<u32>,
    ranges: Vec<(u32, u32, String)>,
    families: HashMap<String, String>,
    compatible_pairs: HashSet<(String, String)>,
    compatible_any: HashSet<String>,
    basic_latin_compatible: HashSet<String>,
    secondary: HashSet<String>,
    common_cjk: HashSet<char>,
    common_safe_ascii: HashSet<char>,
    re_encoding: Regex,
    too_small: usize,
    too_big: usize,
    search_radius: usize,
    enc_languages: HashMap<String, Vec<String>>,
    flags: Vec<(u32, u32, u32)>,
    accent: HashMap<u32, u32>,
}

fn strs(v: &JsonValue) -> Vec<String> {
    v.as_list().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn int(v: &JsonValue) -> u64 {
    match v {
        JsonValue::Int(s) => s.parse().unwrap(),
        _ => panic!("int"),
    }
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let d = json::loads(include_str!("data/charset.json"), true).expect("charset data");
    let g = |k: &str| d.get(k).unwrap_or_else(|| panic!("{}", k));
    let mut similar = HashMap::new();
    for (k, v) in g("iana_supported_similar").as_dict().unwrap() {
        similar.insert(k.clone(), strs(v));
    }
    let mut iana_names = HashMap::new();
    for (k, v) in g("iana_names").as_dict().unwrap() {
        iana_names.insert(k.clone(), v.as_str().unwrap().to_string());
    }
    let mut marks = Vec::new();
    let md = g("encoding_marks");
    for k in strs(g("encoding_marks_order")) {
        let list: Vec<Vec<u8>> = strs(md.get(&k).unwrap())
            .iter()
            .map(|h| (0..h.len() / 2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect())
            .collect();
        marks.push((k, list));
    }
    let set = |k: &str| -> HashSet<String> { strs(g(k)).into_iter().collect() };
    let mut frequencies = Vec::new();
    let mut freq_rank = HashMap::new();
    let mut freq_set = HashMap::new();
    for (lang, chars) in g("frequencies").as_dict().unwrap() {
        let cs: Vec<char> = strs(chars).iter().map(|s| s.chars().next().unwrap()).collect();
        let mut rank = HashMap::new();
        for (i, c) in cs.iter().enumerate() {
            rank.insert(*c, i);
        }
        freq_set.insert(lang.clone(), cs.iter().copied().collect());
        freq_rank.insert(lang.clone(), rank);
        frequencies.push((lang.clone(), cs));
    }
    let mut ranges = Vec::new();
    for r in g("unicode_ranges").as_list().unwrap() {
        let l = r.as_list().unwrap();
        ranges.push((int(&l[0]) as u32, int(&l[1]) as u32, l[2].as_str().unwrap().to_string()));
    }
    let range_starts = ranges.iter().map(|r| r.0).collect();
    let mut families = HashMap::new();
    for (k, v) in g("range_families").as_dict().unwrap() {
        families.insert(k.clone(), v.as_str().unwrap().to_string());
    }
    let mut compatible_pairs = HashSet::new();
    for p in g("compatible_range_families").as_list().unwrap() {
        let l = strs(p);
        let (a, b) = if l.len() == 2 { (l[0].clone(), l[1].clone()) } else { (l[0].clone(), l[0].clone()) };
        compatible_pairs.insert((a.clone(), b.clone()));
        compatible_pairs.insert((b, a));
    }
    let mut enc_languages = HashMap::new();
    for (k, v) in g("encoding_languages").as_dict().unwrap() {
        enc_languages.insert(k.clone(), strs(v));
    }
    let mut flags = Vec::new();
    for r in g("char_flags").as_list().unwrap() {
        let l = r.as_list().unwrap();
        flags.push((int(&l[0]) as u32, int(&l[1]) as u32, int(&l[2]) as u32));
    }
    let mut accent = HashMap::new();
    for (k, v) in g("remove_accent").as_dict().unwrap() {
        accent.insert(k.parse::<u32>().unwrap(), int(v) as u32);
    }
    Data {
        iana_supported: strs(g("iana_supported")),
        iana_supported_mb_first: strs(g("iana_supported_mb_first")),
        similar,
        iana_names,
        marks,
        single_byte: set("single_byte_decoders"),
        known_mb: set("known_mb_decoders"),
        cjk: set("cjk_decoders"),
        jp: set("jp_names"),
        ko: set("ko_names"),
        zh: set("zh_names"),
        frequencies,
        freq_rank,
        freq_set,
        range_starts,
        ranges,
        families,
        compatible_pairs,
        compatible_any: set("compatible_with_any"),
        basic_latin_compatible: set("basic_latin_compatible"),
        secondary: set("secondary_range_names"),
        common_cjk: g("common_cjk").as_str().unwrap().chars().collect(),
        common_safe_ascii: g("common_safe_ascii").as_str().unwrap().chars().collect(),
        re_encoding: Regex::with_flags(g("re_possible_encoding_indication").as_str().unwrap(), crate::pyre::I).unwrap(),
        too_small: int(g("too_small_sequence")) as usize,
        too_big: int(g("too_big_sequence")) as usize,
        search_radius: int(g("multibyte_search_radius")) as usize,
        enc_languages,
        flags,
        accent,
    }
});

const LATIN: u32 = 1;
const ACCENTUATED: u32 = 1 << 1;
const CJK: u32 = 1 << 2;
const HANGUL: u32 = 1 << 3;
const KATAKANA: u32 = 1 << 4;
const HIRAGANA: u32 = 1 << 5;
const THAI: u32 = 1 << 6;
const ARABIC: u32 = 1 << 7;
const ARABIC_ISOLATED_FORM: u32 = 1 << 8;
const HALFWIDTH_KATAKANA: u32 = 1 << 9;
const LIGATURE: u32 = 1 << 10;
const SUPERSCRIPT: u32 = 1 << 11;
const SENTENCE_OPEN_PUNCTUATION: u32 = 1 << 12;
const GLYPH_MASK: u32 = CJK | HANGUL | KATAKANA | HIRAGANA | THAI;

/// CPython 3.12 builtin `sum()` of a list of floats (start=0): Neumaier compensated summation
pub fn py_sum(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut f_result = values[0]; // 0 + first float
    let mut c = 0.0f64;
    for &x in &values[1..] {
        let t = f_result + x;
        if f_result.abs() >= x.abs() {
            c += (f_result - t) + x;
        } else {
            c += (x - t) + f_result;
        }
        f_result = t;
    }
    if c != 0.0 && c.is_finite() {
        f_result += c;
    }
    f_result
}

/// Python round(x, n)
pub fn py_round(x: f64, n: usize) -> f64 {
    format!("{:.*}", n, x).parse().unwrap()
}

fn character_flags(c: char) -> u32 {
    let cp = c as u32;
    let f = &DATA.flags;
    match f.binary_search_by(|&(a, b, _)| {
        if cp < a {
            std::cmp::Ordering::Greater
        } else if cp > b {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(i) => f[i].2,
        Err(_) => 0,
    }
}

fn unicode_range(c: char) -> Option<&'static str> {
    let cp = c as u32;
    if cp < 32 {
        return Some("Control character");
    }
    if cp < 128 {
        return Some("Basic Latin");
    }
    let d = &*DATA;
    let idx = d.range_starts.partition_point(|&s| s <= cp);
    if idx == 0 {
        return None;
    }
    let (_, stop, name) = &d.ranges[idx - 1];
    if cp < *stop {
        Some(name.as_str())
    } else {
        None
    }
}

fn is_punctuation(c: char) -> bool {
    if pystr::category(c).contains('P') {
        return true;
    }
    unicode_range(c).map_or(false, |r| r.contains("Punctuation"))
}

fn is_symbol(c: char) -> bool {
    let cat = pystr::category(c);
    if cat.contains('S') || cat.contains('N') {
        return true;
    }
    unicode_range(c).map_or(false, |r| r.contains("Forms") && cat != "Lo")
}

fn is_separator(c: char) -> bool {
    if pystr::is_space(c) || matches!(c, '｜' | '+' | '<' | '>') {
        return true;
    }
    let cat = pystr::category(c);
    cat.contains('Z') || matches!(cat, "Po" | "Pd" | "Pc")
}

// --- CharInfo -----------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct CharInfo {
    printable: bool,
    alpha: bool,
    upper: bool,
    lower: bool,
    space: bool,
    digit: bool,
    is_ascii: bool,
    case_variable: bool,
    flags: u32,
    accentuated: bool,
    latin: bool,
    is_cjk: bool,
    is_katakana: bool,
    is_halfwidth_katakana: bool,
    is_arabic: bool,
    is_ligature: bool,
    is_superscript: bool,
    is_sentence_open_punctuation: bool,
    is_glyph: bool,
    punct: bool,
    sym: bool,
    range: Option<&'static str>,
    sep: bool,
    emoticon: bool,
    safe: bool,
    common_cjk: bool,
    unaccented: char,
}

impl CharInfo {
    fn new(c: char) -> CharInfo {
        let range = unicode_range(c);
        let o = c as u32;
        let mut ci = CharInfo {
            printable: false,
            alpha: false,
            upper: false,
            lower: false,
            space: false,
            digit: false,
            is_ascii: o < 128,
            case_variable: false,
            flags: 0,
            accentuated: false,
            latin: false,
            is_cjk: false,
            is_katakana: false,
            is_halfwidth_katakana: false,
            is_arabic: false,
            is_ligature: false,
            is_superscript: false,
            is_sentence_open_punctuation: false,
            is_glyph: false,
            punct: false,
            sym: false,
            range,
            sep: false,
            emoticon: false,
            safe: false,
            common_cjk: false,
            unaccented: c,
        };
        if o < 128 {
            ci.safe = DATA.common_safe_ascii.contains(&c);
            if (65..=90).contains(&o) || (97..=122).contains(&o) {
                ci.alpha = true;
                ci.upper = o <= 90;
                ci.lower = o >= 97;
                ci.printable = true;
                ci.case_variable = true;
                ci.flags = LATIN;
                ci.latin = true;
            } else if (48..=57).contains(&o) {
                ci.digit = true;
                ci.printable = true;
            } else if o == 32 || (9..=13).contains(&o) || (28..=31).contains(&o) {
                ci.space = true;
                ci.printable = o == 32;
            } else {
                ci.printable = pystr::is_printable_c(c);
                ci.punct = if ci.printable { is_punctuation(c) } else { false };
                ci.sym = if ci.printable { is_symbol(c) } else { false };
            }
            ci.sep = is_separator(c);
        } else {
            ci.printable = pystr::is_printable_c(c);
            ci.alpha = pystr::is_alpha_c(c);
            ci.upper = pystr::is_upper_c(c);
            ci.lower = pystr::is_lower_c(c);
            ci.space = pystr::is_space(c);
            ci.digit = pystr::is_digit_c(c);
            ci.case_variable = ci.lower != ci.upper;
            let flags = character_flags(c);
            ci.emoticon = if ci.alpha {
                false
            } else {
                range.map_or(false, |r| r.contains("Emoticons") || r.contains("Pictographs"))
            };
            ci.flags = flags;
            ci.accentuated = flags & ACCENTUATED != 0;
            ci.latin = flags & LATIN != 0;
            ci.is_cjk = flags & CJK != 0;
            ci.is_katakana = flags & KATAKANA != 0;
            ci.is_halfwidth_katakana = flags & HALFWIDTH_KATAKANA != 0;
            ci.is_arabic = flags & ARABIC != 0;
            ci.is_ligature = flags & LIGATURE != 0;
            ci.is_superscript = flags & SUPERSCRIPT != 0;
            ci.is_sentence_open_punctuation = flags & SENTENCE_OPEN_PUNCTUATION != 0;
            ci.is_glyph = flags & GLYPH_MASK != 0;
            if ci.latin && ci.accentuated {
                ci.unaccented = DATA.accent.get(&o).and_then(|v| char::from_u32(*v)).unwrap_or(c);
            }
            ci.common_cjk = ci.is_cjk && DATA.common_cjk.contains(&c);
            let category = pystr::category(c);
            if ci.printable {
                ci.punct = category.contains('P') || range.map_or(false, |r| r.contains("Punctuation"));
                ci.sym = category.contains('S')
                    || category.contains('N')
                    || range.map_or(false, |r| r.contains("Forms") && category != "Lo");
            }
            ci.sep = ci.space || matches!(c, '｜' | '+' | '<' | '>') || category.contains('Z') || matches!(category, "Po" | "Pd" | "Pc");
        }
        ci
    }
}

/// debug dump of CharInfo fields (same order as tools/charinfo_dump.py)
pub fn char_info_line(c: char) -> String {
    let i = CharInfo::new(c);
    let b = |x: bool| if x { '1' } else { '0' };
    format!(
        "{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{} {} {:?} {}",
        b(i.printable), b(i.alpha), b(i.upper), b(i.lower), b(i.space), b(i.digit), b(i.is_ascii), b(i.case_variable),
        b(i.accentuated), b(i.latin), b(i.is_cjk), b(i.is_katakana), b(i.is_halfwidth_katakana), b(i.is_arabic),
        b(i.is_ligature), b(i.is_superscript), b(i.is_sentence_open_punctuation), b(i.is_glyph), b(i.punct), b(i.sym),
        b(i.sep), b(i.emoticon), b(i.safe), i.flags, i.range.unwrap_or("None"), i.unaccented as u32
    )
}

static ASCII_INFO: LazyLock<Vec<CharInfo>> = LazyLock::new(|| (0u8..128).map(|b| CharInfo::new(b as char)).collect());

thread_local! {
    static INFO_CACHE: RefCell<HashMap<char, CharInfo>> = RefCell::new(HashMap::new());
}

fn char_info(c: char) -> CharInfo {
    if (c as u32) < 128 {
        return ASCII_INFO[c as usize].clone();
    }
    INFO_CACHE.with(|m| m.borrow_mut().entry(c).or_insert_with(|| CharInfo::new(c)).clone())
}

fn is_suspiciously_successive_range(a: Option<&str>, b: Option<&str>) -> bool {
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        _ => return true,
    };
    let d = &*DATA;
    let fa = &d.families[a];
    let fb = &d.families[b];
    if fa == fb {
        return false;
    }
    if d.compatible_any.contains(fa) || d.compatible_any.contains(fb) {
        return false;
    }
    if d.compatible_pairs.contains(&(fa.clone(), fb.clone())) {
        return false;
    }
    if a == "Basic Latin" {
        return !d.basic_latin_compatible.contains(fb);
    }
    if b == "Basic Latin" {
        return !d.basic_latin_compatible.contains(fa);
    }
    true
}

// --- mess detector ------------------------------------------------------------------------------

#[derive(Default)]
struct SymPunct {
    punctuation_count: u64,
    symbol_count: u64,
    character_count: u64,
    last_printable_char: Option<char>,
}
impl SymPunct {
    fn feed(&mut self, c: char, info: &CharInfo) {
        self.character_count += 1;
        if Some(c) != self.last_printable_char && !info.safe {
            if info.punct {
                self.punctuation_count += 1;
            } else if !info.digit && info.sym && !info.emoticon {
                self.symbol_count += 2;
            }
        }
        self.last_printable_char = Some(c);
    }
    fn ratio(&self) -> f64 {
        if self.character_count == 0 {
            return 0.0;
        }
        let r = (self.punctuation_count + self.symbol_count) as f64 / self.character_count as f64;
        if r >= 0.3 {
            r
        } else {
            0.0
        }
    }
}

#[derive(Default)]
struct TooManyAccentuated {
    character_count: u64,
    accentuated_count: u64,
}
impl TooManyAccentuated {
    fn feed(&mut self, info: &CharInfo) {
        self.character_count += 1;
        if info.accentuated {
            self.accentuated_count += 1;
        }
    }
    fn ratio(&self) -> f64 {
        if self.character_count < 8 {
            return 0.0;
        }
        let r = self.accentuated_count as f64 / self.character_count as f64;
        if r >= 0.35 {
            r
        } else {
            0.0
        }
    }
}

#[derive(Default)]
struct Unprintable {
    unprintable_count: u64,
    character_count: u64,
    has_escape: bool,
}
impl Unprintable {
    fn feed(&mut self, c: char, info: &CharInfo) {
        if c == '\x1b' {
            self.has_escape = true;
        }
        if !info.printable && !info.space && c != '\x1a' && c != '\u{feff}' {
            self.unprintable_count += 1;
        }
        self.character_count += 1;
    }
    fn ratio(&self) -> f64 {
        if self.character_count == 0 {
            return 0.0;
        }
        if self.has_escape {
            return 1.0;
        }
        (self.unprintable_count * 8) as f64 / self.character_count as f64
    }
}

#[derive(Default)]
struct DuplicateAccent {
    successive_count: u64,
    character_count: u64,
    last_latin: Option<CharInfo>,
    last_was_accentuated: bool,
}
impl DuplicateAccent {
    fn feed(&mut self, info: &CharInfo) {
        self.character_count += 1;
        if let Some(last) = &self.last_latin {
            if info.accentuated && self.last_was_accentuated {
                if info.upper && last.upper {
                    self.successive_count += 1;
                }
                if info.unaccented == last.unaccented {
                    self.successive_count += 1;
                }
            }
        }
        self.last_was_accentuated = info.accentuated;
        self.last_latin = Some(info.clone());
    }
    fn ratio(&self) -> f64 {
        if self.character_count == 0 {
            return 0.0;
        }
        (self.successive_count * 2) as f64 / self.character_count as f64
    }
}

#[derive(Default)]
struct SuspiciousRange {
    count: u64,
    character_count: u64,
    last_printable_seen: Option<char>,
    last_printable_range: Option<&'static str>,
}
impl SuspiciousRange {
    fn feed(&mut self, c: char, info: &CharInfo) {
        self.character_count += 1;
        if info.space || info.punct || info.safe {
            self.last_printable_seen = None;
            self.last_printable_range = None;
            return;
        }
        if self.last_printable_seen.is_none() {
            self.last_printable_seen = Some(c);
            self.last_printable_range = info.range;
            return;
        }
        let a = self.last_printable_range;
        let b = info.range;
        if (a != b || a.is_none()) && is_suspiciously_successive_range(a, b) {
            self.count += 1;
        }
        self.last_printable_seen = Some(c);
        self.last_printable_range = b;
    }
    fn ratio(&self) -> f64 {
        if self.character_count <= 13 {
            return 0.0;
        }
        (self.count * 2) as f64 / self.character_count as f64
    }
}

#[derive(Default)]
struct SuperWeirdWord {
    word_count: u64,
    bad_word_count: u64,
    foreign_long_count: u64,
    is_current_word_bad: bool,
    foreign_long_watch: bool,
    character_count: u64,
    bad_character_count: u64,
    buffer_length: u64,
    buffer_last_char: Option<char>,
    buffer_last_char_accentuated: bool,
    buffer_accent_count: u64,
    buffer_glyph_count: u64,
    buffer_upper_count: u64,
    buffer_first_lower: bool,
    buffer_has_non_ascii: bool,
    buffer_last_char_ligature: bool,
    buffer_has_internal_ligature: bool,
    is_current_word_invalid: bool,
    invalid_word_count: u64,
}
impl SuperWeirdWord {
    fn feed(&mut self, c: char, info: &CharInfo) {
        if info.alpha {
            if self.buffer_last_char_ligature {
                self.buffer_has_internal_ligature = true;
            }
            self.buffer_last_char_ligature = info.is_ligature;
            if self.buffer_length == 0 {
                self.buffer_first_lower = info.lower;
            }
            self.buffer_length += 1;
            self.buffer_last_char = Some(c);
            if info.upper {
                self.buffer_upper_count += 1;
            }
            if !info.is_ascii {
                self.buffer_has_non_ascii = true;
            }
            self.buffer_last_char_accentuated = info.accentuated;
            if info.accentuated {
                self.buffer_accent_count += 1;
            }
            if info.is_glyph {
                self.buffer_glyph_count += 1;
            } else if !self.foreign_long_watch && (!info.latin || info.accentuated) {
                self.foreign_long_watch = true;
            }
            return;
        }
        if self.buffer_length == 0 {
            return;
        }
        if info.is_sentence_open_punctuation || (info.is_superscript && self.buffer_has_internal_ligature) {
            self.is_current_word_bad = true;
            self.is_current_word_invalid = true;
        }
        if info.space || info.punct || info.sep {
            self.word_count += 1;
            let buffer_length = self.buffer_length;
            self.character_count += buffer_length;
            if buffer_length >= 4 {
                let last_upper = self.buffer_last_char.map_or(false, |c| pystr::is_upper_c(c));
                if self.buffer_accent_count as f64 / buffer_length as f64 >= 0.5 {
                    self.is_current_word_bad = true;
                } else if self.buffer_last_char_accentuated && last_upper && self.buffer_upper_count != buffer_length {
                    self.foreign_long_count += 1;
                    self.is_current_word_bad = true;
                } else if self.buffer_glyph_count == 1 {
                    self.is_current_word_bad = true;
                    self.foreign_long_count += 1;
                } else if self.buffer_has_non_ascii && self.buffer_first_lower && self.buffer_upper_count == buffer_length - 1 {
                    self.foreign_long_count += 1;
                    self.is_current_word_bad = true;
                }
            }
            if buffer_length >= 24 && self.foreign_long_watch {
                let probable_camel_cased =
                    self.buffer_upper_count > 0 && self.buffer_upper_count as f64 / buffer_length as f64 <= 0.3;
                if !probable_camel_cased {
                    self.foreign_long_count += 1;
                    self.is_current_word_bad = true;
                }
            }
            if self.is_current_word_bad {
                self.bad_word_count += 1;
                self.bad_character_count += buffer_length;
                self.is_current_word_bad = false;
            }
            if self.is_current_word_invalid {
                self.invalid_word_count += 1;
                self.is_current_word_invalid = false;
            }
            self.foreign_long_watch = false;
            self.buffer_length = 0;
            self.buffer_last_char = None;
            self.buffer_last_char_accentuated = false;
            self.buffer_accent_count = 0;
            self.buffer_glyph_count = 0;
            self.buffer_upper_count = 0;
            self.buffer_first_lower = false;
            self.buffer_has_non_ascii = false;
            self.buffer_last_char_ligature = false;
            self.buffer_has_internal_ligature = false;
        } else if !matches!(c, '<' | '>' | '-' | '=' | '~' | '|' | '_') && !info.digit && info.sym {
            self.is_current_word_bad = true;
            self.buffer_length += 1;
            self.buffer_last_char = Some(c);
            self.buffer_last_char_accentuated = false;
        }
    }
    fn ratio(&self) -> f64 {
        if self.invalid_word_count > 0 {
            return 1.0;
        }
        if self.word_count <= 10 && self.foreign_long_count == 0 {
            return 0.0;
        }
        self.bad_character_count as f64 / self.character_count as f64
    }
}

#[derive(Default)]
struct CjkUncommon {
    character_count: u64,
    uncommon_count: u64,
}
impl CjkUncommon {
    fn feed(&mut self, info: &CharInfo) {
        self.character_count += 1;
        if !info.common_cjk {
            self.uncommon_count += 1;
        }
    }
    fn ratio(&self) -> f64 {
        if self.character_count < 4 {
            return 0.0;
        }
        let u = (2.0 * self.uncommon_count as f64 - self.character_count as f64) / (5 * self.character_count.max(16)) as f64;
        u.max(0.0)
    }
}

#[derive(Default)]
struct SuspiciousKatakana {
    katakana_count: u64,
    halfwidth_katakana_count: u64,
    cjk_count: u64,
    uncommon_cjk_count: u64,
}
impl SuspiciousKatakana {
    fn feed(&mut self, info: &CharInfo) {
        if info.is_katakana {
            self.katakana_count += 1;
            if info.is_halfwidth_katakana {
                self.halfwidth_katakana_count += 1;
            }
            return;
        }
        self.cjk_count += 1;
        if !info.common_cjk {
            self.uncommon_cjk_count += 1;
        }
    }
    fn ratio(&self) -> f64 {
        if self.halfwidth_katakana_count >= 4
            && self.halfwidth_katakana_count == self.katakana_count
            && 3 <= self.cjk_count
            && self.cjk_count == self.uncommon_cjk_count
        {
            1.0
        } else {
            0.0
        }
    }
}

struct ArchaicUpperLower {
    buf: bool,
    since_last_sep: u64,
    successive: u64,
    successive_final: u64,
    character_count: u64,
    last_upper: bool,
    last_lower: bool,
    current_ascii_only: bool,
}
impl Default for ArchaicUpperLower {
    fn default() -> Self {
        ArchaicUpperLower {
            buf: false,
            since_last_sep: 0,
            successive: 0,
            successive_final: 0,
            character_count: 0,
            last_upper: false,
            last_lower: false,
            current_ascii_only: true,
        }
    }
}
impl ArchaicUpperLower {
    fn feed(&mut self, info: &CharInfo) {
        let is_concerned = info.alpha && info.case_variable;
        let chunk_sep = !is_concerned;
        if chunk_sep && self.since_last_sep > 0 {
            if self.since_last_sep <= 64 && !info.digit && !self.current_ascii_only {
                self.successive_final += self.successive;
            }
            self.successive = 0;
            self.since_last_sep = 0;
            self.buf = false;
            self.character_count += 1;
            self.current_ascii_only = true;
            return;
        }
        if self.current_ascii_only && !info.is_ascii {
            self.current_ascii_only = false;
        }
        if self.since_last_sep > 0 {
            if (info.upper && self.last_lower) || (info.lower && self.last_upper) {
                if self.buf {
                    self.successive += 2;
                    self.buf = false;
                } else {
                    self.buf = true;
                }
            } else {
                self.buf = false;
            }
        }
        self.character_count += 1;
        self.since_last_sep += 1;
        self.last_upper = info.upper;
        self.last_lower = info.lower;
    }
    fn ratio(&self) -> f64 {
        if self.character_count == 0 {
            return 0.0;
        }
        self.successive_final as f64 / self.character_count as f64
    }
}

#[derive(Default)]
struct ArabicIsolated {
    character_count: u64,
    isolated_count: u64,
}
impl ArabicIsolated {
    fn feed(&mut self, info: &CharInfo) {
        self.character_count += 1;
        if info.flags & ARABIC_ISOLATED_FORM != 0 {
            self.isolated_count += 1;
        }
    }
    fn ratio(&self) -> f64 {
        if self.character_count < 8 {
            return 0.0;
        }
        self.isolated_count as f64 / self.character_count as f64
    }
}

/// md.mess_ratio(decoded_sequence, maximum_threshold)
pub fn mess_ratio(seq: &str, maximum_threshold: f64) -> f64 {
    let chars: Vec<char> = seq.chars().collect();
    let seq_len = chars.len();
    let step = if seq_len < 511 {
        32
    } else if seq_len < 1024 {
        64
    } else {
        128
    };
    let is_pure_ascii = seq.is_ascii();
    let mut check_unprintable = true;
    let mut check_ranges = !is_pure_ascii;
    let mut check_case = !is_pure_ascii;
    if seq_len <= 5 * 512 {
        let replaced: String = seq.chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect();
        check_unprintable = !pystr::isprintable(&replaced);
        check_ranges = !is_pure_ascii && chars.iter().any(|&c| (c as u32) > 0x24f);
        check_case = !is_pure_ascii && !(pystr::islower(seq) || pystr::isupper(seq));
    }
    let mut sp = SymPunct::default();
    let mut ta = TooManyAccentuated::default();
    let mut up = Unprintable::default();
    let mut sda = DuplicateAccent::default();
    let mut sr = SuspiciousRange::default();
    let mut sw = SuperWeirdWord::default();
    let mut cu = CjkUncommon::default();
    let mut sk = SuspiciousKatakana::default();
    let mut au = ArchaicUpperLower::default();
    let mut ai = ArabicIsolated::default();
    let total = |sp: &SymPunct, ta: &TooManyAccentuated, up: &Unprintable, sda: &DuplicateAccent, sr: &SuspiciousRange, sw: &SuperWeirdWord, cu: &CjkUncommon, sk: &SuspiciousKatakana, au: &ArchaicUpperLower, ai: &ArabicIsolated| {
        sp.ratio() + ta.ratio() + up.ratio() + sda.ratio() + sr.ratio() + sw.ratio() + cu.ratio() + sk.ratio() + au.ratio() + ai.ratio()
    };
    let mut mean_mess_ratio = 0.0;
    let mut broke = false;
    let mut block_start = 0;
    while block_start < seq_len {
        let end = (block_start + step).min(seq_len);
        for &c in &chars[block_start..end] {
            let info = char_info(c);
            if check_unprintable {
                up.feed(c, &info);
            }
            sw.feed(c, &info);
            if is_pure_ascii {
                if info.printable {
                    sp.feed(c, &info);
                }
                continue;
            }
            if check_case {
                au.feed(&info);
            }
            if info.printable {
                sp.feed(c, &info);
                if check_ranges {
                    sr.feed(c, &info);
                }
            }
            if info.alpha {
                ta.feed(&info);
                if info.latin {
                    sda.feed(&info);
                }
                if info.is_cjk {
                    cu.feed(&info);
                    sk.feed(&info);
                } else if info.is_katakana {
                    sk.feed(&info);
                }
                if info.is_arabic {
                    ai.feed(&info);
                }
            }
        }
        mean_mess_ratio = total(&sp, &ta, &up, &sda, &sr, &sw, &cu, &sk, &au, &ai);
        if mean_mess_ratio >= maximum_threshold {
            broke = true;
            break;
        }
        block_start += step;
    }
    if !broke {
        let nl = char_info('\n');
        sw.feed('\n', &nl);
        if !is_pure_ascii {
            au.feed(&nl);
        }
        up.feed('\n', &nl);
        mean_mess_ratio = total(&sp, &ta, &up, &sda, &sr, &sw, &cu, &sk, &au, &ai);
    }
    if std::env::var("CN_MESS_DEBUG").is_ok() {
        eprintln!("sp {} ta {} up {} sda {} sr {} sw {} cu {} sk {} au {} ai {}", sp.ratio(), ta.ratio(), up.ratio(), sda.ratio(), sr.ratio(), sw.ratio(), cu.ratio(), sk.ratio(), au.ratio(), ai.ratio());
    }
    py_round(mean_mess_ratio, 3)
}

// --- coherence detector ----------------------------------------------------------------------

type CoherenceMatches = Vec<(String, f64)>;

fn encoding_languages(iana: &str) -> Vec<String> {
    DATA.enc_languages.get(iana).cloned().unwrap_or_default()
}

fn mb_encoding_languages(iana: &str) -> Vec<String> {
    let d = &*DATA;
    if d.jp.contains(iana) {
        vec!["Japanese".into()]
    } else if d.zh.contains(iana) {
        vec!["Chinese".into()]
    } else if d.ko.contains(iana) {
        vec!["Korean".into()]
    } else {
        vec![]
    }
}

fn get_target_features(language: &str) -> (bool, bool) {
    static CACHE: LazyLock<HashMap<String, (bool, bool)>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        for (lang, chars) in &DATA.frequencies {
            let mut have_accents = false;
            let mut pure_latin = true;
            for &c in chars {
                let info = CharInfo::new(c);
                if !have_accents && info.accentuated {
                    have_accents = true;
                }
                if pure_latin && !info.latin {
                    pure_latin = false;
                }
            }
            m.insert(lang.clone(), (have_accents, pure_latin));
        }
        m
    });
    CACHE.get(language).copied().unwrap_or((false, true))
}

fn alphabet_languages(characters: &[char], ignore_non_latin: bool) -> Vec<String> {
    let d = &*DATA;
    let set: HashSet<char> = characters.iter().copied().collect();
    let source_have_accents = characters.iter().any(|&c| char_info(c).accentuated);
    let mut languages: Vec<(String, f64)> = Vec::new();
    for (language, chars) in &d.frequencies {
        let (target_have_accents, target_pure_latin) = get_target_features(language);
        if ignore_non_latin && !target_pure_latin {
            continue;
        }
        if !target_have_accents && source_have_accents {
            continue;
        }
        let character_count = chars.len();
        let match_count = d.freq_set[language].intersection(&set).count();
        let ratio = match_count as f64 / character_count as f64;
        if ratio >= 0.2 {
            languages.push((language.clone(), ratio));
        }
    }
    languages.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    languages.into_iter().map(|x| x.0).collect()
}

fn characters_popularity_compare(language: &str, ordered: &[char]) -> f64 {
    let d = &*DATA;
    let lang_rank = &d.freq_rank[language];
    let ordered_count = ordered.len();
    let target_count = d.frequencies.iter().find(|x| x.0 == language).unwrap().1.len();
    let large_alphabet = target_count > 26;
    let large_alphabet_threshold = target_count as f64 / 3.0;
    let expected_projection_ratio = target_count as f64 / ordered_count as f64;
    let mut common_lr: Vec<usize> = Vec::new();
    let mut common_orr: Vec<usize> = Vec::new();
    for (rank, c) in ordered.iter().enumerate() {
        if let Some(lr) = lang_rank.get(c) {
            common_lr.push(*lr);
            common_orr.push(rank);
        }
    }
    let mut approved = 0usize;
    for (&rank_in_language, &rank) in common_lr.iter().zip(common_orr.iter()) {
        let projection = (rank as f64 * expected_projection_ratio) as i64;
        let diff = (projection - rank_in_language as i64).abs();
        if !large_alphabet && diff > 4 {
            continue;
        }
        if large_alphabet && (diff as f64) < large_alphabet_threshold {
            approved += 1;
            continue;
        }
        if rank_in_language == 0 {
            approved += 1;
            continue;
        }
        let after_len = target_count - rank_in_language;
        let mut before_match = 0usize;
        let mut after_match = 0usize;
        for (&lr_i, &orr_i) in common_lr.iter().zip(common_orr.iter()) {
            if lr_i < rank_in_language {
                if orr_i < rank {
                    before_match += 1;
                    if 5 * before_match >= 2 * rank_in_language {
                        approved += 1;
                        break;
                    }
                }
            } else if orr_i >= rank {
                after_match += 1;
                if 5 * after_match >= 2 * after_len {
                    approved += 1;
                    break;
                }
            }
        }
    }
    approved as f64 / ordered.len() as f64
}

fn alpha_unicode_split(seq: &str) -> Vec<String> {
    let mut layers: IndexMap<&'static str, String> = IndexMap::new();
    let mut single_layer_key: Option<&'static str> = None;
    let mut multi_layer = false;
    let mut prev_range: Option<&'static str> = None;
    let mut prev_target: Option<&'static str> = None;
    for c in seq.chars() {
        let info = char_info(c);
        if !info.alpha {
            continue;
        }
        let range = match info.range {
            None => continue,
            Some(r) => r,
        };
        if Some(range) == prev_range {
            if let Some(t) = prev_target {
                layers.get_mut(t).unwrap().push(c);
            }
            continue;
        }
        let mut target: Option<&'static str> = None;
        if multi_layer {
            for discovered in layers.keys() {
                if !is_suspiciously_successive_range(Some(discovered), Some(range)) {
                    target = Some(discovered);
                    break;
                }
            }
        } else if let Some(k) = single_layer_key {
            if !is_suspiciously_successive_range(Some(k), Some(range)) {
                target = Some(k);
            }
        }
        let target = target.unwrap_or(range);
        if !layers.contains_key(target) {
            layers.insert(target, String::new());
            if single_layer_key.is_none() {
                single_layer_key = Some(target);
            } else {
                multi_layer = true;
            }
        }
        layers.get_mut(target).unwrap().push(c);
        prev_range = Some(range);
        prev_target = Some(target);
    }
    layers.values().map(|s| pystr::lower(s)).collect()
}

fn merge_coherence_ratios(results: &[CoherenceMatches]) -> CoherenceMatches {
    let mut per: IndexMap<String, Vec<f64>> = IndexMap::new();
    for result in results {
        for (lang, ratio) in result {
            per.entry(lang.clone()).or_default().push(*ratio);
        }
    }
    let mut merge: Vec<(String, f64)> = per
        .iter()
        .map(|(l, v)| (l.clone(), py_round(py_sum(v) / v.len() as f64, 4)))
        .collect();
    merge.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    merge
}

fn filter_alt_coherence_matches(results: &[(String, f64)]) -> CoherenceMatches {
    let mut index: IndexMap<String, Vec<f64>> = IndexMap::new();
    for (lang, ratio) in results {
        index.entry(lang.replace('—', "")).or_default().push(*ratio);
    }
    index
        .into_iter()
        .map(|(l, v)| {
            let mut m = v[0];
            for x in &v[1..] {
                if *x > m {
                    m = *x;
                }
            }
            (l, m)
        })
        .collect()
}

fn coherence_ratio(seq: &str, threshold: f64, lg_inclusion: Option<&str>) -> CoherenceMatches {
    let d = &*DATA;
    let mut results: Vec<(String, f64)> = Vec::new();
    let mut ignore_non_latin = false;
    let mut sufficient = 0;
    let mut lg_list: Vec<String> = lg_inclusion.map(|s| s.split(',').map(|x| x.to_string()).collect()).unwrap_or_default();
    if let Some(pos) = lg_list.iter().position(|x| x == "Latin Based") {
        ignore_non_latin = true;
        lg_list.remove(pos);
    }
    for layer in alpha_unicode_split(seq) {
        let mut counts: IndexMap<char, usize> = IndexMap::new();
        let mut character_count = 0;
        for c in layer.chars() {
            *counts.entry(c).or_insert(0) += 1;
            character_count += 1;
        }
        if character_count <= d.too_small {
            continue;
        }
        let mut items: Vec<(char, usize)> = counts.into_iter().collect();
        items.sort_by(|a, b| b.1.cmp(&a.1));
        let popular: Vec<char> = items.iter().map(|x| x.0).collect();
        let langs: Vec<String> = if !lg_list.is_empty() { lg_list.clone() } else { alphabet_languages(&popular, ignore_non_latin) };
        for language in langs {
            let ratio = characters_popularity_compare(&language, &popular);
            if ratio < threshold {
                continue;
            } else if ratio >= 0.8 {
                sufficient += 1;
            }
            results.push((language, py_round(ratio, 4)));
            if sufficient >= 3 {
                break;
            }
        }
    }
    let mut out = filter_alt_coherence_matches(&results);
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    out
}

// --- utils ------------------------------------------------------------------------------------------

fn iana_name(cp_name: &str) -> String {
    let n = pystr::lower(cp_name).replace('-', "_");
    DATA.iana_names.get(&n).cloned().unwrap_or(n)
}

/// utils.any_specified_encoding
pub fn any_specified_encoding(sequence: &[u8]) -> Option<String> {
    let zone = &sequence[..sequence.len().min(8192)];
    let lowered: Vec<u8> = zone.iter().map(|b| b.to_ascii_lowercase()).collect();
    let has = |needle: &[u8]| lowered.windows(needle.len()).any(|w| w == needle);
    if !has(b"coding") && !has(b"charset") {
        return None;
    }
    let decoded: String = zone.iter().filter(|b| **b < 0x80).map(|b| *b as char).collect();
    for m in DATA.re_encoding.find_iter(&decoded) {
        let spec = pystr::lower(m.group(1).unwrap_or("")).replace('-', "_");
        if let Some(e) = DATA.iana_names.get(&spec) {
            return Some(e.clone());
        }
    }
    None
}

fn identify_sig_or_bom(sequence: &[u8]) -> (Option<String>, Vec<u8>) {
    for (enc, marks) in &DATA.marks {
        for mark in marks {
            if sequence.starts_with(mark) {
                return (Some(enc.clone()), mark.clone());
            }
        }
    }
    (None, Vec::new())
}

fn should_strip_sig_or_bom(enc: &str) -> bool {
    enc != "utf_16" && enc != "utf_32"
}

fn decode(bytes: &[u8], enc: &str, errors: Errors) -> Result<String, CodecError> {
    codecs::decode(bytes, enc, errors)
}

/// Python bytes slicing with possibly negative start
fn py_slice(b: &[u8], start: isize, end: usize) -> &[u8] {
    let n = b.len() as isize;
    let s = if start < 0 { (n + start).max(0) } else { start.min(n) } as usize;
    let e = end.min(b.len());
    if s >= e {
        &b[0..0]
    } else {
        &b[s..e]
    }
}

fn char_slice(s: &[char], a: usize, b: usize) -> String {
    let b = b.min(s.len());
    if a >= b {
        String::new()
    } else {
        s[a..b].iter().collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn cut_sequence_chunks(
    sequences: &[u8],
    enc: &str,
    offsets: &[usize],
    chunk_size: usize,
    bom_or_sig_available: bool,
    strip_sig_or_bom: bool,
    sig_payload: &[u8],
    is_multi_byte_decoder: bool,
    decoded_payload: Option<&str>,
    deferred_decoding: bool,
    mut f: impl FnMut(String) -> bool,
) -> Result<(), CodecError> {
    let d = &*DATA;
    if decoded_payload.is_some()
        && is_multi_byte_decoder
        && (!d.known_mb.contains(enc) || enc.starts_with("iso2022_") || enc == "utf_7")
    {
        let dp: Vec<char> = decoded_payload.unwrap().chars().collect();
        let decoded_length = dp.len();
        let sequence_length = sequences.len();
        if sequence_length == 0 {
            return Ok(());
        }
        for &i in offsets {
            let off = i * decoded_length / sequence_length;
            let chunk = char_slice(&dp, off, off + chunk_size);
            if chunk.is_empty() {
                break;
            }
            if !f(chunk) {
                break;
            }
        }
    } else if decoded_payload.map_or(false, |p| !p.is_empty()) && !is_multi_byte_decoder {
        let dp = decoded_payload.unwrap();
        // one forward scan: byte offsets of the needed char positions (offsets ascending)
        let mut wanted: Vec<usize> = Vec::new();
        for &i in offsets {
            wanted.push(i);
            wanted.push(i + chunk_size);
        }
        let mut sorted_wanted = wanted.clone();
        sorted_wanted.sort_unstable();
        sorted_wanted.dedup();
        let mut pos: HashMap<usize, usize> = HashMap::new();
        let mut it = sorted_wanted.iter().peekable();
        let mut ci = 0usize;
        for (bi, _) in dp.char_indices() {
            while let Some(&&w) = it.peek() {
                if w == ci {
                    pos.insert(w, bi);
                    it.next();
                } else {
                    break;
                }
            }
            if it.peek().is_none() {
                break;
            }
            ci += 1;
        }
        for w in it {
            pos.insert(*w, dp.len());
        }
        for &i in offsets {
            let a = pos[&i];
            let b = pos[&(i + chunk_size)];
            let chunk = if a >= b { String::new() } else { dp[a..b].to_string() };
            if chunk.is_empty() {
                break;
            }
            if !f(chunk) {
                break;
            }
        }
    } else if deferred_decoding {
        let base: &[u8] = if !strip_sig_or_bom { sequences } else { &sequences[sig_payload.len()..] };
        for &i in offsets {
            let cut = py_slice(base, i as isize, i + chunk_size);
            if cut.is_empty() {
                break;
            }
            let chunk = decode(cut, enc, Errors::Strict)?;
            if !f(chunk) {
                break;
            }
        }
    } else {
        let check_alignment = is_multi_byte_decoder && (!(enc == "utf_8" || enc == "utf_8_sig") || (bom_or_sig_available && !strip_sig_or_bom));
        let dp_chars_cell: std::cell::OnceCell<Vec<char>> = std::cell::OnceCell::new();
        for &i in offsets {
            let chunk_end = i + chunk_size;
            if chunk_end > sequences.len() + 8 {
                continue;
            }
            let mut cut: Vec<u8> = py_slice(sequences, i as isize, chunk_end).to_vec();
            if bom_or_sig_available && !strip_sig_or_bom {
                let mut v = sig_payload.to_vec();
                v.extend_from_slice(&cut);
                cut = v;
            }
            let mut chunk = decode(&cut, enc, if is_multi_byte_decoder { Errors::Ignore } else { Errors::Strict })?;
            if check_alignment && i > 0 {
                let chk = chunk_size.min(16);
                let prefix: String = chunk.chars().take(chk).collect();
                let mut found_nearby = false;
                if let Some(dp) = decoded_payload {
                    let dpc = dp_chars_cell.get_or_init(|| dp.chars().collect());
                    let decoded_length = dpc.len();
                    if decoded_length > d.search_radius {
                        let expected = i * decoded_length / sequences.len();
                        let ss = expected.saturating_sub(d.search_radius);
                        let se = (expected + d.search_radius).min(decoded_length);
                        found_nearby = str_find_in(dpc, &prefix, ss, se);
                    }
                    if !dp.is_empty() && !found_nearby && !dp.contains(prefix.as_str()) {
                        let mut j = i as isize - 1;
                        while j > i as isize - 4 {
                            let mut cut: Vec<u8> = py_slice(sequences, j, chunk_end).to_vec();
                            if bom_or_sig_available && !strip_sig_or_bom {
                                let mut v = sig_payload.to_vec();
                                v.extend_from_slice(&cut);
                                cut = v;
                            }
                            chunk = decode(&cut, enc, Errors::Ignore)?;
                            let p: String = chunk.chars().take(chk).collect();
                            if dp.contains(p.as_str()) {
                                break;
                            }
                            j -= 1;
                        }
                    }
                }
            }
            if !f(chunk) {
                break;
            }
        }
    }
    Ok(())
}

/// str.find(sub, start, end) >= 0 on a char vector
fn str_find_in(hay: &[char], needle: &str, start: usize, end: usize) -> bool {
    let n: Vec<char> = needle.chars().collect();
    if start > end {
        return false;
    }
    let window = &hay[start..end];
    if n.is_empty() {
        return true;
    }
    window.windows(n.len()).any(|w| w == n.as_slice())
}

// --- models ---------------------------------------------------------------------------------------------

pub struct CharsetMatch<'a> {
    payload: &'a [u8],
    pub encoding: String,
    pub mean_mess_ratio: f64,
    has_sig_or_bom: bool,
    languages: CoherenceMatches,
    string: std::cell::OnceCell<std::rc::Rc<String>>,
    char_count: std::cell::OnceCell<usize>,
    leaves: Vec<String>,
}

impl<'a> CharsetMatch<'a> {
    fn new(payload: &'a [u8], encoding: &str, mean_mess_ratio: f64, has_sig_or_bom: bool, languages: CoherenceMatches, decoded: Option<std::rc::Rc<String>>) -> Self {
        let string = std::cell::OnceCell::new();
        if let Some(d) = decoded {
            let _ = string.set(d);
        }
        CharsetMatch {
            payload,
            encoding: encoding.to_string(),
            mean_mess_ratio,
            has_sig_or_bom,
            languages,
            string,
            char_count: std::cell::OnceCell::new(),
            leaves: Vec::new(),
        }
    }

    /// str(match)
    pub fn text(&self) -> &str {
        self.string.get_or_init(|| {
            let mut s = decode(self.payload, &self.encoding, Errors::Strict).unwrap_or_default();
            if self.has_sig_or_bom && (self.encoding == "utf_7" || self.encoding == "gb18030") && s.starts_with('\u{feff}') {
                s = s.chars().skip(1).collect();
            }
            std::rc::Rc::new(s)
        })
    }

    fn text_len(&self) -> usize {
        *self.char_count.get_or_init(|| self.text().chars().count())
    }

    fn chaos(&self) -> f64 {
        self.mean_mess_ratio
    }

    fn coherence(&self) -> f64 {
        self.languages.first().map_or(0.0, |x| x.1)
    }

    fn multi_byte_usage(&self) -> f64 {
        let raw_len = self.payload.len();
        if raw_len == 0 {
            return 0.0;
        }
        1.0 - (self.text_len() as f64 / raw_len as f64)
    }

    /// CharsetMatch.__lt__
    fn lt(&self, other: &CharsetMatch) -> bool {
        let chaos_difference = (self.chaos() - other.chaos()).abs();
        let coherence_difference = (self.coherence() - other.coherence()).abs();
        if chaos_difference < 0.005 && coherence_difference > 0.02 {
            return self.coherence() > other.coherence();
        } else if chaos_difference < 0.005 && coherence_difference <= 0.02 {
            if self.payload.len() >= DATA.too_big {
                return self.chaos() < other.chaos();
            }
            return self.multi_byte_usage() > other.multi_byte_usage();
        }
        self.chaos() < other.chaos()
    }

    /// (chaos, coherence, len(str)) for debugging
    pub fn debug_info(&self) -> (f64, f64, usize, Vec<(String, f64)>) {
        (self.chaos(), self.coherence(), self.text_len(), self.languages.clone())
    }

    pub fn could_be_from_charset(&self) -> Vec<String> {
        let mut v = vec![self.encoding.clone()];
        v.extend(self.leaves.iter().cloned());
        v
    }
}

pub struct CharsetMatches<'a> {
    results: Vec<CharsetMatch<'a>>,
    sorted: bool,
}

impl<'a> CharsetMatches<'a> {
    fn new() -> Self {
        CharsetMatches { results: Vec::new(), sorted: true }
    }

    fn single(m: CharsetMatch<'a>) -> Self {
        CharsetMatches { results: vec![m], sorted: true }
    }

    fn ensure_sorted(&mut self) {
        if !self.sorted {
            let mut idx: Vec<usize> = (0..self.results.len()).collect();
            let results = &self.results;
            crate::timsort::list_sort(&mut idx, |a, b| results[a].lt(&results[b]));
            let mut old: Vec<Option<CharsetMatch<'a>>> = std::mem::take(&mut self.results).into_iter().map(Some).collect();
            self.results = idx.into_iter().map(|i| old[i].take().unwrap()).collect();
            self.sorted = true;
        }
    }

    fn append(&mut self, item: CharsetMatch<'a>) {
        if item.payload.len() < DATA.too_big {
            for m in self.results.iter_mut() {
                if m.chaos() == item.chaos() && m.text_len() == item.text_len() && m.text() == item.text() {
                    // add_submatch (other._string = None)
                    m.leaves.push(item.encoding.clone());
                    return;
                }
            }
        }
        self.results.push(item);
        self.sorted = false;
    }

    fn best_index(&mut self) -> Option<usize> {
        if self.results.is_empty() {
            return None;
        }
        self.ensure_sorted();
        Some(0)
    }

    /// results[name] (str key)
    fn take_by_name(mut self, name: &str) -> Option<CharsetMatch<'a>> {
        let item = iana_name(name);
        let pos = self.results.iter().position(|r| r.could_be_from_charset().contains(&item))?;
        Some(self.results.swap_remove(pos))
    }

    pub fn len(&self) -> usize {
        self.results.len()
    }

    pub fn is_empty(&self) -> bool {
        self.results.is_empty()
    }

    /// iteration order (sorted)
    pub fn into_sorted(mut self) -> Vec<CharsetMatch<'a>> {
        self.ensure_sorted();
        self.results
    }
}

// --- api ----------------------------------------------------------------------------------------------------

/// charset_normalizer.from_bytes(sequences) with default arguments
pub fn from_bytes(sequences: &[u8]) -> CharsetMatches<'_> {
    let d = &*DATA;
    let threshold = 0.2f64;
    let language_threshold = 0.1f64;
    let mut steps = 5usize;
    let mut chunk_size = 512usize;
    let length = sequences.len();
    if length == 0 {
        return CharsetMatches::single(CharsetMatch::new(sequences, "utf_8", 0.0, false, vec![], Some(std::rc::Rc::new(String::new()))));
    }
    if length <= chunk_size * steps {
        steps = 1;
        chunk_size = length;
    }
    if steps > 1 && (length as f64 / steps as f64) < chunk_size as f64 {
        chunk_size = (length as f64 / steps as f64) as usize;
    }
    let is_too_large_sequence = length >= d.too_big;
    let mut prioritized: Vec<String> = Vec::new();
    let specified_encoding = any_specified_encoding(sequences);
    if let Some(s) = &specified_encoding {
        prioritized.push(s.clone());
    }
    let mut tested: HashSet<String> = HashSet::new();
    let mut soft_failure_skip: HashSet<String> = HashSet::new();
    let mut mess_by_chunk: HashMap<String, f64> = HashMap::new();
    let mut coherence_by_chunk: HashMap<(String, Option<String>), CoherenceMatches> = HashMap::new();
    let mut definitive_match_found = false;
    let mut definitive_target_languages: HashSet<String> = HashSet::new();
    let mut post_definitive_sb_success_count = 0;
    const POST_DEFINITIVE_SB_CAP: usize = 7;
    let mut mb_definitive_match_found = false;
    let mut fallback_ascii: Option<CharsetMatch> = None;
    let mut fallback_u8: Option<CharsetMatch> = None;
    let mut fallback_specified: Option<CharsetMatch> = None;
    let mut results = CharsetMatches::new();
    let mut early_stop_results = CharsetMatches::new();
    let (sig_encoding, sig_payload) = identify_sig_or_bom(sequences);
    if let Some(s) = &sig_encoding {
        prioritized.insert(0, s.clone());
    }
    prioritized.push("ascii".into());
    if !prioritized.iter().any(|x| x == "utf_8") {
        prioritized.push("utf_8".into());
    }
    let mut sample_offsets: Option<(usize, Vec<usize>)> = None;
    let mut max_chunk_gave_up = 0usize;
    let candidates: Vec<String> = prioritized.iter().chain(d.iana_supported_mb_first.iter()).cloned().collect();
    for encoding_iana in candidates {
        let enc = encoding_iana.as_str();
        if tested.contains(enc) {
            continue;
        }
        tested.insert(enc.to_string());
        let mut decoded_payload: Option<std::rc::Rc<String>> = None;
        let bom_or_sig_available = sig_encoding.as_deref() == Some(enc);
        let strip_sig_or_bom = bom_or_sig_available && should_strip_sig_or_bom(enc);
        if (enc == "utf_16" || enc == "utf_32") && !bom_or_sig_available {
            continue;
        }
        if enc == "utf_7" && !bom_or_sig_available {
            continue;
        }
        if soft_failure_skip.contains(enc) {
            continue;
        }
        let is_multi_byte_decoder = !d.single_byte.contains(enc);
        if definitive_match_found && (!is_multi_byte_decoder || d.known_mb.contains(enc)) {
            let enc_languages = if !is_multi_byte_decoder { encoding_languages(enc) } else { mb_encoding_languages(enc) };
            if enc_languages.iter().all(|l| !definitive_target_languages.contains(l)) {
                continue;
            }
        }
        if definitive_match_found && !is_multi_byte_decoder && post_definitive_sb_success_count >= POST_DEFINITIVE_SB_CAP {
            continue;
        }
        if mb_definitive_match_found && !is_multi_byte_decoder {
            continue;
        }
        let deferred_decoding = !is_multi_byte_decoder && !is_too_large_sequence;
        let body: &[u8] = if !strip_sig_or_bom { sequences } else { &sequences[sig_payload.len()..] };
        let r: Result<(), CodecError> = (|| {
            if is_too_large_sequence && !is_multi_byte_decoder {
                let s = if !strip_sig_or_bom { py_slice(sequences, 0, 500_000) } else { py_slice(sequences, sig_payload.len() as isize, 500_000) };
                decode(s, enc, Errors::Strict)?;
            } else if !deferred_decoding {
                if enc == "utf_7" && bom_or_sig_available {
                    let mut s = decode(sequences, enc, Errors::Strict)?;
                    if s.starts_with('\u{feff}') {
                        s = s.chars().skip(1).collect();
                    }
                    decoded_payload = Some(std::rc::Rc::new(s));
                } else {
                    decoded_payload = Some(std::rc::Rc::new(decode(body, enc, Errors::Strict)?));
                }
            }
            Ok(())
        })();
        if r.is_err() {
            continue;
        }
        let sample_start = if bom_or_sig_available { sig_payload.len() } else { 0 };
        if sample_offsets.as_ref().map_or(true, |(s, _)| *s != sample_start) {
            let step = (length as f64 / steps as f64) as usize;
            let offs: Vec<usize> = (sample_start..length).step_by(step.max(1)).collect();
            max_chunk_gave_up = 2usize.max((offs.len() as f64 / 4.0) as usize);
            sample_offsets = Some((sample_start, offs));
        }
        let offsets = sample_offsets.as_ref().unwrap().1.clone();
        let payload_chars = decoded_payload.as_ref().map(|p| p.chars().count());
        let multi_byte_bonus = is_multi_byte_decoder && payload_chars.map_or(false, |n| n < length);
        let mut early_stop_count = 0usize;
        let mut lazy_str_hard_failure = false;
        let mut md_chunks: Vec<String> = Vec::new();
        let mut md_ratios: Vec<f64> = Vec::new();
        let res = cut_sequence_chunks(
            sequences,
            enc,
            &offsets,
            chunk_size,
            bom_or_sig_available,
            strip_sig_or_bom,
            &sig_payload,
            is_multi_byte_decoder,
            decoded_payload.as_ref().map(|r| r.as_str()),
            deferred_decoding,
            |chunk| {
                let chunk_mess = match mess_by_chunk.get(&chunk) {
                    Some(m) => *m,
                    None => {
                        let m = mess_ratio(&chunk, threshold);
                        if std::env::var("CN_DEBUG_ENC").ok().as_deref() == Some(enc) {
                            eprintln!("({}, {}, {:?})", chunk.chars().count(), m, chunk.chars().take(30).collect::<String>());
                        }
                        mess_by_chunk.insert(chunk.clone(), m);
                        m
                    }
                };
                md_chunks.push(chunk);
                md_ratios.push(chunk_mess);
                if chunk_mess >= threshold {
                    early_stop_count += 1;
                }
                !(early_stop_count >= max_chunk_gave_up || (bom_or_sig_available && !strip_sig_or_bom))
            },
        );
        if res.is_err() {
            if deferred_decoding {
                continue;
            }
            early_stop_count = max_chunk_gave_up;
            lazy_str_hard_failure = true;
        }
        let mean_mess_ratio = if md_ratios.is_empty() { 0.0 } else { py_sum(&md_ratios) / md_ratios.len() as f64 };
        if !lazy_str_hard_failure
            && is_too_large_sequence
            && !is_multi_byte_decoder
            && mean_mess_ratio < threshold
            && early_stop_count < max_chunk_gave_up
            && decode(py_slice(sequences, 50_000, sequences.len()), enc, Errors::Strict).is_err()
        {
            continue;
        }
        if mean_mess_ratio >= threshold || early_stop_count >= max_chunk_gave_up {
            if let Some(sim) = d.similar.get(enc) {
                for s in sim {
                    soft_failure_skip.insert(s.clone());
                }
            }
            let fallback_names = ["ascii", "utf_8", specified_encoding.as_deref().unwrap_or("\u{0}none"), "utf_16", "utf_32"];
            if fallback_names.contains(&enc) && !lazy_str_hard_failure {
                if decoded_payload.is_none() {
                    match decode(body, enc, Errors::Strict) {
                        Ok(s) => decoded_payload = Some(std::rc::Rc::new(s)),
                        Err(_) => continue,
                    }
                    if is_too_large_sequence {
                        decoded_payload = None;
                    }
                }
                let entry = CharsetMatch::new(sequences, enc, threshold, bom_or_sig_available, vec![], decoded_payload.clone());
                if Some(enc) == specified_encoding.as_deref() {
                    fallback_specified = Some(entry);
                } else if enc == "ascii" {
                    fallback_ascii = Some(entry);
                } else {
                    fallback_u8 = Some(entry);
                }
            }
            continue;
        }
        if deferred_decoding {
            match decode(body, enc, Errors::Strict) {
                Ok(s) => decoded_payload = Some(std::rc::Rc::new(s)),
                Err(_) => continue,
            }
        }
        let target_languages = if !is_multi_byte_decoder { encoding_languages(enc) } else { mb_encoding_languages(enc) };
        let mut cd_ratios: Vec<CoherenceMatches> = Vec::new();
        if enc != "ascii" {
            let lg_inclusion = if target_languages.is_empty() { None } else { Some(target_languages.join(",")) };
            for chunk in &md_chunks {
                let key = (chunk.clone(), lg_inclusion.clone());
                let langs = match coherence_by_chunk.get(&key) {
                    Some(l) => l.clone(),
                    None => {
                        let l = coherence_ratio(chunk, language_threshold, lg_inclusion.as_deref());
                        coherence_by_chunk.insert(key, l.clone());
                        l
                    }
                };
                cd_ratios.push(langs);
            }
        }
        let cd_ratios_merged = if cd_ratios.len() == 1 { cd_ratios[0].clone() } else { merge_coherence_ratios(&cd_ratios) };
        let keep_payload = !is_too_large_sequence || Some(enc) == specified_encoding.as_deref() || enc == "ascii" || enc == "utf_8";
        let current = CharsetMatch::new(
            sequences,
            enc,
            mean_mess_ratio,
            bom_or_sig_available,
            cd_ratios_merged.clone(),
            if keep_payload { decoded_payload.clone() } else { None },
        );
        let is_early = (Some(enc) == specified_encoding.as_deref() || enc == "ascii" || enc == "utf_8") && mean_mess_ratio < 0.1;
        if is_early && mean_mess_ratio == 0.0 {
            return CharsetMatches::single(current);
        }
        let early_copy = if is_early {
            Some(CharsetMatch::new(sequences, enc, mean_mess_ratio, bom_or_sig_available, cd_ratios_merged.clone(), current.string.get().cloned()))
        } else {
            None
        };
        results.append(current);
        if definitive_match_found && !is_multi_byte_decoder && mean_mess_ratio < 0.02 {
            post_definitive_sb_success_count += 1;
        }
        if let Some(c) = early_copy {
            early_stop_results.append(c);
        }
        if !early_stop_results.is_empty()
            && specified_encoding.as_ref().map_or(true, |s| tested.contains(s))
            && tested.contains("ascii")
            && tested.contains("utf_8")
        {
            let i = early_stop_results.best_index().unwrap();
            let best = early_stop_results.results.swap_remove(i);
            return CharsetMatches::single(best);
        }
        if !definitive_match_found && !is_multi_byte_decoder {
            let best_coherence = cd_ratios_merged.first().map_or(0.0, |x| x.1);
            if best_coherence >= 0.5 && tested.contains("ascii") && tested.contains("utf_8") {
                definitive_match_found = true;
                for l in &target_languages {
                    definitive_target_languages.insert(l.clone());
                }
            }
        }
        if !mb_definitive_match_found
            && is_multi_byte_decoder
            && multi_byte_bonus
            && payload_chars.map_or(false, |n| (n as f64) < length as f64 * 0.98)
            && d.cjk.contains(enc)
            && (mean_mess_ratio == 0.0 || !cd_ratios_merged.is_empty())
            && tested.contains("ascii")
            && tested.contains("utf_8")
        {
            mb_definitive_match_found = true;
        }
        if sig_encoding.as_deref() == Some(enc) {
            let m = results.take_by_name(enc).expect("sig result");
            return CharsetMatches::single(m);
        }
    }
    if results.is_empty() {
        if let Some(f) = fallback_specified {
            results.append(f);
        } else if let Some(f) = fallback_u8 {
            results.append(f);
        } else if let Some(f) = fallback_ascii {
            results.append(f);
        }
    }
    // logger.debug(..., results.best().encoding) sorts the results
    let _ = results.best_index();
    results
}

/// trafilatura.utils.detect_encoding (charset_normalizer part):
/// `from_bytes(b)` below 10000 bytes, else `from_bytes(b[:5000] + b[-5000:]) or from_bytes(b)`
pub fn detect_trafilatura(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 10000 {
        return guesses(bytes);
    }
    let mut sample = bytes[..5000].to_vec();
    sample.extend_from_slice(&bytes[bytes.len() - 5000..]);
    let first = from_bytes(&sample);
    if !first.is_empty() {
        return first.into_sorted().into_iter().map(|m| m.encoding).collect();
    }
    guesses(bytes)
}

/// htmldate.utils.detect_encoding (charset_normalizer part):
/// `from_bytes(b[:15000]) or from_bytes(b)`
pub fn detect_htmldate(bytes: &[u8]) -> Vec<String> {
    let first = from_bytes(&bytes[..bytes.len().min(15000)]);
    if !first.is_empty() {
        return first.into_sorted().into_iter().map(|m| m.encoding).collect();
    }
    guesses(bytes)
}

/// [r.encoding for r in from_bytes(b)]
pub fn guesses(bytes: &[u8]) -> Vec<String> {
    from_bytes(bytes).into_sorted().into_iter().map(|m| m.encoding).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding() {
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(0.2345, 3), 0.234);
        assert_eq!(py_round(2.675, 2), 2.67);
    }

    #[test]
    fn basics() {
        assert_eq!(guesses("héllo wörld".as_bytes())[0], "utf_8");
        let latin: Vec<u8> = "Grüße aus Köln, schöne Straße und Bäume überall".chars().map(|c| c as u32 as u8).collect();
        assert!(!guesses(&latin).is_empty());
    }
}
