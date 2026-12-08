//! Port of trafilatura/deduplication.py

use crate::dom::Node;
use crate::lazy_re;
use crate::pystr;
use crate::settings::{Dedup, Extractor, LRU_SIZE};
use crate::utils::trim_owned;
use blake2::digest::{Update, VariableOutput};
use blake2::Blake2bVar;
use indexmap::IndexMap;
use std::sync::{Arc, LazyLock, Mutex};

lazy_re!(STRIP_EXTENSION, r"\.[^/?#]{2,63}$");

const ASCII_PUNCTUATION: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

/// LRUCache backed by an ordered map
#[derive(Debug)]
pub struct LruCache {
    pub maxsize: usize,
    cache: Mutex<IndexMap<String, i64>>,
}

impl LruCache {
    pub fn new(maxsize: usize) -> crate::errors::Result<LruCache> {
        if maxsize < 1 {
            return Err(crate::errors::Error::value("maxsize must be at least 1"));
        }
        Ok(LruCache { maxsize, cache: Mutex::new(IndexMap::new()) })
    }

    fn put_locked(map: &mut IndexMap<String, i64>, maxsize: usize, key: &str, value: i64) {
        map.shift_remove(key);
        map.insert(key.to_string(), value);
        if map.len() > maxsize {
            map.shift_remove_index(0);
        }
    }

    pub fn get(&self, key: &str) -> i64 {
        let mut m = self.cache.lock().unwrap();
        if let Some(v) = m.shift_remove(key) {
            m.insert(key.to_string(), v);
            return v;
        }
        -1
    }

    pub fn put(&self, key: &str, value: i64) {
        let mut m = self.cache.lock().unwrap();
        Self::put_locked(&mut m, self.maxsize, key, value);
    }

    /// increment(key): previous count or -1
    pub fn increment(&self, key: &str) -> i64 {
        let mut m = self.cache.lock().unwrap();
        let previous = m.shift_remove(key).unwrap_or(-1);
        Self::put_locked(&mut m, self.maxsize, key, previous.max(0) + 1);
        previous
    }

    pub fn clear(&self) {
        self.cache.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn items(&self) -> Vec<(String, i64)> {
        self.cache.lock().unwrap().iter().map(|(k, v)| (k.clone(), *v)).collect()
    }
}

pub static LRU_TEST: LazyLock<Arc<LruCache>> = LazyLock::new(|| Arc::new(LruCache::new(LRU_SIZE).unwrap()));

/// duplicate_test(element, options)
pub fn duplicate_test(element: Node, options: &Extractor) -> bool {
    let teststring = trim_owned(element.itertext_join(" "));
    let lru: Arc<LruCache> = match &options.dedup {
        Dedup::Cache(c) => c.clone(),
        _ => LRU_TEST.clone(),
    };
    let previous = match &options.dedup_seen {
        None => lru.increment(&teststring),
        Some(seen) => {
            let mut s = seen.borrow_mut();
            if s.contains(&teststring) {
                lru.get(&teststring) - 1
            } else {
                s.insert(teststring.clone());
                lru.increment(&teststring)
            }
        }
    };
    pystr::len(&teststring) as i64 > options.min_duplcheck_size && previous > options.max_repetitions
}

fn is_word_with_marks(token: &str) -> bool {
    let mut has_alnum = false;
    for c in token.chars() {
        if pystr::is_alnum_c(c) {
            has_alnum = true;
        } else if !pystr::category(c).starts_with('M') {
            return false;
        }
    }
    has_alnum
}

fn token_ok(t: &str) -> bool {
    pystr::isalnum(t) || (!t.is_ascii() && is_word_with_marks(t))
}

/// sample_tokens(inputstring, length)
pub fn sample_tokens(inputstring: &str, length: usize) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for token in pystr::split_ws_iter(inputstring) {
        let t = pystr::strip_chars(token, ASCII_PUNCTUATION);
        if token_ok(t) {
            tokens.push(t.to_string());
        }
    }
    if tokens.is_empty() {
        let translated: String =
            inputstring.chars().map(|c| if pystr::category(c).starts_with('P') { ' ' } else { c }).collect();
        for t in pystr::split_ws_iter(&translated) {
            if token_ok(t) {
                tokens.push(t.to_string());
            }
        }
    }
    for i in (1..=4).rev() {
        let sample: Vec<String> = tokens.iter().filter(|t| pystr::len(t) > i).cloned().collect();
        if sample.len() as f64 >= length as f64 / 2.0 {
            return sample;
        }
    }
    tokens
}

fn blake2b(data: &[u8], size: usize) -> Vec<u8> {
    let mut h = Blake2bVar::new(size).unwrap();
    h.update(data);
    let mut out = vec![0u8; size];
    h.finalize_variable(&mut out).unwrap();
    out
}

/// generate_bow_hash(inputstring, length)
pub fn generate_bow_hash(inputstring: &str, length: usize) -> Vec<u8> {
    let teststring = sample_tokens(inputstring, 64).join(" ");
    blake2b(teststring.as_bytes(), length)
}

/// Simhash
#[derive(Clone, Debug)]
pub struct Simhash {
    pub hash: u64,
    pub length: u32,
}

impl Simhash {
    pub fn new(inputstring: &str, length: u32) -> Simhash {
        Simhash { hash: Self::create_hash(inputstring, length), length }
    }

    pub fn from_existing(inputstring: &str, length: u32, existing: Option<&str>) -> Simhash {
        if let Some(e) = existing {
            if let Some(v) = Self::validate_str(e, length) {
                return Simhash { hash: v, length };
            }
        }
        Self::new(inputstring, length)
    }

    pub fn validate_str(inputhash: &str, length: u32) -> Option<u64> {
        let v: u128 = if pystr::isdecimal(inputhash) && (18..=22).contains(&pystr::len(inputhash)) {
            let digits: String = inputhash.chars().map(|c| char::from_digit(pystr::decimal_value(c).unwrap(), 10).unwrap()).collect();
            digits.parse::<u128>().ok()?
        } else {
            parse_int_base16(inputhash)?
        };
        if length < 128 && v < (1u128 << length) {
            Some(v as u64)
        } else {
            None
        }
    }

    pub fn validate_int(v: i128, length: u32) -> Option<u64> {
        if v >= 0 && length < 128 && (v as u128) < (1u128 << length) {
            Some(v as u64)
        } else {
            None
        }
    }

    pub fn create_hash(inputstring: &str, length: u32) -> u64 {
        let mut vector = vec![0i64; length as usize];
        for token in sample_tokens(inputstring, length as usize) {
            let digest = blake2b(token.as_bytes(), 8);
            let token_hash = u64::from_be_bytes(digest[..8].try_into().unwrap());
            for i in 0..length as usize {
                vector[i] += if i < 64 && token_hash & (1u64 << i) != 0 { 1 } else { -1 };
            }
        }
        let mut h: u64 = 0;
        for i in 0..length.min(64) as usize {
            if vector[i] >= 0 {
                h |= 1u64 << i;
            }
        }
        h
    }

    pub fn to_hex(&self) -> String {
        format!("{:x}", self.hash)
    }

    pub fn similarity(&self, other: &Simhash) -> f64 {
        (self.length as f64 - (self.hash ^ other.hash).count_ones() as f64) / self.length as f64
    }
}

/// Python int(s, 16): optional sign, whitespace, 0x prefix, underscores
fn parse_int_base16(s: &str) -> Option<u128> {
    let s = pystr::strip(s);
    let s = s.strip_prefix('+').unwrap_or(s);
    if s.starts_with('-') {
        // negative values are rejected by validate() anyway
        return None;
    }
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if s.is_empty() || s.starts_with('_') || s.ends_with('_') || s.contains("__") {
        return None;
    }
    let digits: String = s.chars().filter(|c| *c != '_').collect();
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let d = digits.trim_start_matches('0');
    if d.len() > 32 {
        return Some(u128::MAX);
    }
    u128::from_str_radix(if d.is_empty() { "0" } else { d }, 16).ok()
}

/// content_fingerprint(content)
pub fn content_fingerprint(content: &str) -> String {
    Simhash::new(content, 64).to_hex()
}

/// is_similar_domain(reference, new_string, threshold)
pub fn is_similar_domain(reference: &str, new_string: &str, threshold: f64) -> bool {
    let a = STRIP_EXTENSION.sub("", reference, 0);
    let b = STRIP_EXTENSION.sub("", new_string, 0);
    crate::difflib::SequenceMatcher::new(&a, &b).ratio() >= threshold
}
