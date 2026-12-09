//! Native core of the `rustfilatura` Python package. The pure-Python layer
//! (python/rustfilatura) mirrors trafilatura's modules and signatures and calls
//! these functions with resolved options; heavy work runs without the GIL.

use pyo3::exceptions::*;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyString, PyTuple};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use rustfilatura::dedup::LruCache;
use rustfilatura::dom::{ArenaScope, FlatKind, FlatNode, Method, Node};
use rustfilatura::errors::{Error, ErrorKind};
use rustfilatura::settings::{DateParams, Dedup, Document, Extractor, Focus};
use rustfilatura::utils::HtmlInput;

mod internals;
mod net;

// --- errors --------------------------------------------------------------------------------------

pub(crate) fn to_py_err(py: Python<'_>, e: Error) -> PyErr {
    let msg = e.msg.clone();
    let lxml = |name: &str| -> Option<PyErr> {
        let m = py.import("lxml.etree").ok()?;
        let cls = m.getattr(name).ok()?;
        Some(PyErr::from_value(cls.call1((msg.clone(),)).ok()?))
    };
    match e.kind {
        ErrorKind::Value | ErrorKind::JsonDecode => PyValueError::new_err(msg),
        ErrorKind::Type => PyTypeError::new_err(msg),
        ErrorKind::Key => PyKeyError::new_err(msg),
        ErrorKind::Index => PyIndexError::new_err(msg),
        ErrorKind::Assertion => PyAssertionError::new_err(msg),
        ErrorKind::Overflow => PyOverflowError::new_err(msg),
        ErrorKind::OS => PyOSError::new_err(msg),
        ErrorKind::FileNotFound => PyFileNotFoundError::new_err(msg),
        ErrorKind::Lookup => PyLookupError::new_err(msg),
        ErrorKind::Attribute => PyAttributeError::new_err(msg),
        ErrorKind::XPath => lxml("XPathEvalError").unwrap_or_else(|| PyValueError::new_err(msg)),
        ErrorKind::Parser => lxml("ParserError").unwrap_or_else(|| PyValueError::new_err(msg)),
        ErrorKind::Regex => match py.import("re").and_then(|m| m.getattr("error")) {
            Ok(cls) => match cls.call1((msg.clone(),)) {
                Ok(v) => PyErr::from_value(v),
                Err(err) => err,
            },
            Err(_) => PyValueError::new_err(msg),
        },
        ErrorKind::Runtime => PyRuntimeError::new_err(msg),
        ErrorKind::UnicodeEncode => {
            let mut parts = msg.splitn(3, '\0');
            let start: usize = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
            let end: usize = parts.next().and_then(|p| p.parse().ok()).unwrap_or(start + 1);
            let text = parts.next().unwrap_or("");
            let made = (|| -> PyResult<PyErr> {
                let obj = str_to_py(py, text)?;
                let cls = py.import("builtins")?.getattr("UnicodeEncodeError")?;
                Ok(PyErr::from_value(cls.call1(("utf-8", obj, start, end, "surrogates not allowed"))?))
            })();
            made.unwrap_or_else(|e| e)
        }
    }
}

// --- strings (lone surrogates are mapped to private-use characters in Rust) ------------------------

pub(crate) fn py_to_string(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    let s = obj.downcast::<PyString>()?;
    // ASCII str: the compact data is UTF-8 already (no cache is created)
    if let Some((ptr, len)) = ascii_str_buffer(s) {
        // SAFETY: buffer of a live, immutable ASCII str
        return Ok(unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr, len)) }.to_string());
    }
    // otherwise encode to a temporary bytes object: PyUnicode_AsUTF8AndSize (to_str/to_cow)
    // would keep a UTF-8 copy attached to the str for its whole lifetime
    match s.encode_utf8() {
        Ok(b) => Ok(unsafe { std::str::from_utf8_unchecked(b.as_bytes()) }.to_string()),
        Err(_) => {
            // contains lone surrogates: decode the surrogatepass encoding by hand
            let b = s.call_method1("encode", ("utf-8", "surrogatepass"))?;
            let bytes: &[u8] = b.downcast::<PyBytes>()?.as_bytes();
            let mut out = String::with_capacity(bytes.len());
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == 0xED && i + 2 < bytes.len() && (0xA0..=0xBF).contains(&bytes[i + 1]) {
                    let cp = 0xD000 | ((bytes[i + 1] as u32 & 0x3F) << 6) | (bytes[i + 2] as u32 & 0x3F);
                    out.push(rustfilatura::json::surrogate_char(cp));
                    i += 3;
                    continue;
                }
                let len = match bytes[i] {
                    b if b < 0x80 => 1,
                    b if b >= 0xF0 => 4,
                    b if b >= 0xE0 => 3,
                    _ => 2,
                };
                out.push_str(std::str::from_utf8(&bytes[i..i + len]).unwrap_or("\u{FFFD}"));
                i += len;
            }
            Ok(out)
        }
    }
}

/// A str argument that may hold lone surrogates (mapped as by py_to_string)
#[derive(Clone)]
pub(crate) struct PyStr(pub String);

impl<'py> FromPyObject<'py> for PyStr {
    fn extract_bound(ob: &Bound<'py, PyAny>) -> PyResult<Self> {
        Ok(PyStr(py_to_string(ob)?))
    }
}

impl std::ops::Deref for PyStr {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

pub(crate) fn opt_string(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Option<String>> {
    match obj {
        None => Ok(None),
        Some(o) if o.is_none() => Ok(None),
        Some(o) => Ok(Some(py_to_string(o)?)),
    }
}

/// Rust string to Python, restoring lone surrogates
pub(crate) fn str_to_py<'py>(py: Python<'py>, s: &str) -> PyResult<Bound<'py, PyAny>> {
    if !s.chars().any(rustfilatura::json::is_surrogate_char) {
        return Ok(PyString::new(py, s).into_any());
    }
    let mut wtf8: Vec<u8> = Vec::with_capacity(s.len());
    for c in s.chars() {
        if rustfilatura::json::is_surrogate_char(c) {
            let cp = rustfilatura::json::surrogate_value(c);
            wtf8.push(0xED);
            wtf8.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            wtf8.push(0x80 | (cp & 0x3F) as u8);
        } else {
            let mut buf = [0u8; 4];
            wtf8.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    PyBytes::new(py, &wtf8).call_method1("decode", ("utf-8", "surrogatepass"))
}

pub(crate) fn opt_str_to_py(py: Python<'_>, s: &Option<String>) -> PyResult<PyObject> {
    Ok(match s {
        None => py.None(),
        Some(v) => str_to_py(py, v)?.unbind(),
    })
}

// --- inputs ----------------------------------------------------------------------------------------

/// GIL-free view of the accepted inputs. Bytes and str (ASCII in place, otherwise its UTF-8
/// encoding) are read without a further copy:
/// the object is kept alive by a strong reference and both are immutable. Other str values
/// are converted to UTF-8, eagerly or (batch API) just before processing.
pub(crate) enum OwnedInput {
    Borrowed { _owner: Py<PyAny>, ptr: *const u8, len: usize, is_str: bool },
    LazyStr(Py<PyString>),
    Str(String),
    Tree(Vec<FlatNode>),
}

// SAFETY: `ptr` points into the buffer of `_owner`, an immutable bytes/str object kept alive
// by the strong reference; it is only read.
unsafe impl Send for OwnedInput {}
unsafe impl Sync for OwnedInput {}

/// UTF-8 buffer of an ASCII str, without copying (PyUnicode_AsUTF8AndSize returns the
/// compact ASCII data itself)
fn ascii_str_buffer(s: &Bound<'_, PyString>) -> Option<(*const u8, usize)> {
    if !s.call_method0("isascii").ok()?.is_truthy().ok()? {
        return None;
    }
    let mut size: pyo3::ffi::Py_ssize_t = 0;
    let p = unsafe { pyo3::ffi::PyUnicode_AsUTF8AndSize(s.as_ptr(), &mut size) };
    if p.is_null() {
        unsafe { pyo3::ffi::PyErr_Clear() };
        return None;
    }
    Some((p as *const u8, size as usize))
}

pub(crate) fn convert_input(obj: &Bound<'_, PyAny>) -> PyResult<OwnedInput> {
    convert_input_mode(obj, false)
}

/// `lazy`: non-ASCII str are converted when processed instead of now
fn convert_input_mode(obj: &Bound<'_, PyAny>, lazy: bool) -> PyResult<OwnedInput> {
    if let Ok(s) = obj.downcast::<PyString>() {
        if let Some((ptr, len)) = ascii_str_buffer(s) {
            return Ok(OwnedInput::Borrowed { _owner: obj.clone().unbind(), ptr, len, is_str: true });
        }
        if lazy {
            return Ok(OwnedInput::LazyStr(s.clone().unbind()));
        }
        // non-ASCII: borrow the UTF-8 of a temporary bytes object (lone surrogates make the
        // encoding fail and take the converting path)
        if let Ok(b) = s.encode_utf8() {
            let data = b.as_bytes();
            let (ptr, len) = (data.as_ptr(), data.len());
            return Ok(OwnedInput::Borrowed { _owner: b.into_any().unbind(), ptr, len, is_str: true });
        }
        return Ok(OwnedInput::Str(py_to_string(obj)?));
    }
    if let Ok(b) = obj.downcast::<PyBytes>() {
        let data = b.as_bytes();
        return Ok(OwnedInput::Borrowed { _owner: obj.clone().unbind(), ptr: data.as_ptr(), len: data.len(), is_str: false });
    }
    if let Ok(t) = obj.downcast::<PyTuple>() {
        if t.len() == 3 && t.get_item(0)?.extract::<String>().ok().as_deref() == Some("__lxml__") {
            return Ok(OwnedInput::Tree(tree_input(obj, 0)?.0));
        }
        if t.len() == 2 && t.get_item(0)?.extract::<String>().ok().as_deref() == Some("__tree__") {
            let list = t.get_item(1)?;
            let list = list.downcast::<PyList>()?;
            let mut nodes = Vec::with_capacity(list.len());
            for item in list.iter() {
                let tup = item.downcast::<PyTuple>()?;
                let kind = match tup.get_item(0)?.extract::<u8>()? {
                    0 => FlatKind::Element,
                    1 => FlatKind::Text,
                    2 => FlatKind::Comment,
                    3 => FlatKind::Pi,
                    _ => FlatKind::Entity,
                };
                let parent: isize = tup.get_item(1)?.extract()?;
                let name = opt_string(Some(&tup.get_item(2)?))?.unwrap_or_default();
                let mut attrs = Vec::new();
                let a = tup.get_item(3)?;
                if !a.is_none() {
                    for kv in a.downcast::<PyList>()?.iter() {
                        let kv = kv.downcast::<PyTuple>()?;
                        attrs.push((py_to_string(&kv.get_item(0)?)?, py_to_string(&kv.get_item(1)?)?));
                    }
                }
                let content = opt_string(Some(&tup.get_item(4)?))?;
                nodes.push(FlatNode { kind, parent, name, attrs, content });
            }
            return Ok(OwnedInput::Tree(nodes));
        }
    }
    Err(PyTypeError::new_err(format!("incompatible input type: {}", obj.get_type().name()?)))
}


// --- lxml trees read in place ----------------------------------------------------------------------

/// Offset of `_c_node` in lxml's element objects (public struct LxmlElement: PyObject_HEAD,
/// _doc, _c_node, _tag), checked once on a probe element; None: use the Python walk.
static LXML_NODE_OFFSET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();

fn lxml_node(py: Python<'_>, el: &Bound<'_, PyAny>) -> Option<*const std::ffi::c_void> {
    let offset = (*LXML_NODE_OFFSET.get_or_init(|| {
        let probe = py.import("lxml.etree").ok()?.getattr("Element").ok()?.call1(("trsprobe",)).ok()?;
        let base = probe.as_ptr() as *const u8;
        // the documented position first; the others only if it does not hold the node
        for off in [24usize, 16, 32] {
            let p = unsafe { *(base.add(off) as *const *const std::ffi::c_void) };
            if unsafe { rustfilatura::dom::is_element_named(p, "trsprobe") } {
                return Some(off);
            }
        }
        None
    }))?;
    let etree = py.import("lxml.etree").ok()?;
    if !el.is_instance(&etree.getattr("_Element").ok()?).ok()? {
        return None;
    }
    let p = unsafe { *((el.as_ptr() as *const u8).add(offset) as *const *const std::ffi::c_void) };
    if p.is_null() {
        return None;
    }
    Some(p)
}

pub(crate) fn lxml_node_pub(py: Python<'_>, el: &Bound<'_, PyAny>) -> Option<*const std::ffi::c_void> {
    lxml_node(py, el)
}

fn parse_flat(t: &Bound<'_, PyTuple>) -> PyResult<Vec<FlatNode>> {
    let list = t.get_item(1)?;
    let list = list.downcast::<PyList>()?;
    let mut nodes = Vec::with_capacity(list.len());
    for item in list.iter() {
        let tup = item.downcast::<PyTuple>()?;
        let kind = match tup.get_item(0)?.extract::<u8>()? {
            0 => FlatKind::Element,
            1 => FlatKind::Text,
            2 => FlatKind::Comment,
            3 => FlatKind::Pi,
            _ => FlatKind::Entity,
        };
        let parent: isize = tup.get_item(1)?.extract()?;
        let name = opt_string(Some(&tup.get_item(2)?))?.unwrap_or_default();
        let mut attrs = Vec::new();
        let a = tup.get_item(3)?;
        if !a.is_none() {
            for kv in a.downcast::<PyList>()?.iter() {
                let kv = kv.downcast::<PyTuple>()?;
                attrs.push((py_to_string(&kv.get_item(0)?)?, py_to_string(&kv.get_item(1)?)?));
            }
        }
        let content = opt_string(Some(&tup.get_item(4)?))?;
        nodes.push(FlatNode { kind, parent, name, attrs, content });
    }
    Ok(nodes)
}

/// A tree argument built in the current arena: (copy of the element to operate on, node of
/// each flattened position). lxml trees are copied directly from their libxml2 nodes when
/// possible (the same tree as building from the flattened description).
pub(crate) fn build_tree_arg(obj: &Bound<'_, PyAny>, idx: usize) -> PyResult<(Node, Vec<Node>)> {
    let py = obj.py();
    if let Ok(t) = obj.downcast::<PyTuple>() {
        if t.len() == 3 && t.get_item(0)?.extract::<String>().ok().as_deref() == Some("__lxml__") {
            let el = t.get_item(1)?;
            let whole: bool = t.get_item(2)?.extract()?;
            if let Some(p) = lxml_node(py, &el) {
                if let Some(built) = unsafe { rustfilatura::dom::copy_foreign(p, whole) }.map_err(|e| to_py_err(py, e))? {
                    return Ok(built);
                }
            }
        }
    }
    let (nodes, idx) = tree_input(obj, idx)?;
    let (_, all) = rustfilatura::dom::build_html_tree_nodes(&nodes).map_err(|e| to_py_err(py, e))?;
    let node = *all.get(idx).ok_or_else(|| PyValueError::new_err("element index out of range"))?;
    Ok((node, all))
}

/// A tree argument: ("__lxml__", element, whole_doc) (read in place, Python walk as fallback) or
/// a flattened tree with the index of the element to operate on.
pub(crate) fn tree_input(obj: &Bound<'_, PyAny>, idx: usize) -> PyResult<(Vec<FlatNode>, usize)> {
    let py = obj.py();
    let t = obj.downcast::<PyTuple>().map_err(|_| PyTypeError::new_err("expected a tree"))?;
    let tag: String = t.get_item(0)?.extract()?;
    if tag == "__lxml__" {
        let el = t.get_item(1)?;
        let whole: bool = t.get_item(2)?.extract()?;
        if let Some(p) = lxml_node(py, &el) {
            if let Some(found) = unsafe { rustfilatura::dom::flatten_foreign(p, whole) } {
                return Ok(found);
            }
        }
        let fallback = py.import("rustfilatura._convert")?.getattr("_flatten_fallback")?.call1((el, whole))?;
        let (flat, i): (Bound<'_, PyTuple>, usize) = fallback.extract()?;
        return Ok((parse_flat(&flat)?, i));
    }
    Ok((parse_flat(t)?, idx))
}

/// Run `f` with the input loaded into the current arena
pub(crate) fn with_input<T>(input: &OwnedInput, f: impl FnOnce(HtmlInput) -> rustfilatura::errors::Result<T>) -> rustfilatura::errors::Result<T> {
    match input {
        OwnedInput::Borrowed { ptr, len, is_str, .. } => {
            // SAFETY: see OwnedInput
            let data = unsafe { std::slice::from_raw_parts(*ptr, *len) };
            if *is_str {
                // ASCII, hence UTF-8
                f(HtmlInput::Str(unsafe { std::str::from_utf8_unchecked(data) }))
            } else {
                f(HtmlInput::Bytes(data))
            }
        }
        OwnedInput::LazyStr(obj) => {
            let s = Python::with_gil(|py| py_to_string(obj.bind(py).as_any()))
                .map_err(|e| Error::new(ErrorKind::Value, e.to_string()))?;
            f(HtmlInput::Str(&s))
        }
        OwnedInput::Str(s) => f(HtmlInput::Str(s)),
        OwnedInput::Tree(nodes) => {
            let root = rustfilatura::dom::build_html_tree(nodes)?;
            f(HtmlInput::Tree(root))
        }
    }
}

// --- options ----------------------------------------------------------------------------------------

#[pyclass(name = "LRUCache", module = "rustfilatura._rustfilatura")]
#[derive(Clone)]
struct PyLruCache {
    inner: Arc<LruCache>,
}

#[pymethods]
impl PyLruCache {
    #[new]
    #[pyo3(signature = (maxsize = 128))]
    fn new(maxsize: i64) -> PyResult<Self> {
        if maxsize < 1 {
            return Err(PyValueError::new_err("maxsize must be at least 1"));
        }
        let inner = LruCache::new(maxsize as usize).map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(PyLruCache { inner: Arc::new(inner) })
    }
    /// Retrieve a value from the cache, or -1 if the key is absent.
    fn get(&self, key: &str) -> i64 {
        self.inner.get(key)
    }
    /// Store a given key in the cache, evicting the oldest entry if full.
    fn put(&self, key: &str, value: i64) {
        self.inner.put(key, value)
    }
    /// Increment the stored count, return the previous count or -1.
    fn increment(&self, key: &str) -> i64 {
        self.inner.increment(key)
    }
    /// Delete all cache content.
    fn clear(&self) {
        self.inner.clear()
    }
    #[getter]
    fn maxsize(&self) -> usize {
        self.inner.maxsize
    }
    /// Snapshot of the contents as an OrderedDict, oldest first (trafilatura's `cache`
    /// attribute; changes to the snapshot do not reach the cache).
    #[getter]
    fn cache<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let od = py.import("collections")?.getattr("OrderedDict")?.call0()?;
        for (k, v) in self.inner.items() {
            od.set_item(k, v)?;
        }
        Ok(od)
    }
    /// Always true, even when empty: instances passed as dedup option enable deduplication.
    fn __bool__(&self) -> bool {
        true
    }
    fn __len__(&self) -> usize {
        self.inner.len()
    }
    fn items(&self) -> Vec<(String, i64)> {
        self.inner.items()
    }
    /// Pickling and copying: maxsize and contents (a copy, as in trafilatura).
    fn __getstate__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("maxsize", self.inner.maxsize)?;
        d.set_item("cache", self.cache(py)?)?;
        Ok(d)
    }
    fn __setstate__(&mut self, state: &Bound<'_, PyDict>) -> PyResult<()> {
        let maxsize: i64 = get(state, "maxsize")?.extract()?;
        let fresh = Self::new(maxsize)?;
        for item in get(state, "cache")?.call_method0("items")?.try_iter()? {
            let (k, v): (String, i64) = item?.extract()?;
            fresh.inner.put(&k, v);
        }
        self.inner = fresh.inner;
        Ok(())
    }
}

/// Send-able description of an Extractor (built per thread)
#[derive(Clone)]
pub(crate) struct OptsSpec {
    format: String,
    fast: bool,
    focus: Focus,
    comments: bool,
    formatting: bool,
    links: bool,
    images: bool,
    tables: bool,
    dedup: Dedup,
    lang: Option<String>,
    sizes: [i64; 7],
    max_tree_size: Option<i64>,
    source: Option<String>,
    url: Option<String>,
    with_metadata: bool,
    only_with_metadata: bool,
    tei_validation: bool,
    date_params: DateParams,
    author_blacklist: Vec<String>,
    url_blacklist: Vec<String>,
    tag_lists: Option<Arc<rustfilatura::settings::TagLists>>,
}

/// Last seen state of the tag collections: copies of the Python objects and the parsed result.
struct TagListsMemo {
    seen: [Py<PyAny>; 3],
    lists: Option<Arc<rustfilatura::settings::TagLists>>,
}

static TAG_LISTS_MEMO: std::sync::Mutex<Option<TagListsMemo>> = std::sync::Mutex::new(None);

/// The tag collections trafilatura reads at call time (htmlprocessing's MANUALLY_CLEANED,
/// MANUALLY_STRIPPED, CUT_EMPTY_ELEMS), None while they hold the defaults. Unchanged
/// collections cost one comparison each with the copies made at the last change.
fn current_tag_lists(py: Python<'_>) -> PyResult<Option<Arc<rustfilatura::settings::TagLists>>> {
    use rustfilatura::settings::{TagLists, CUT_EMPTY_ELEMS, MANUALLY_CLEANED, MANUALLY_STRIPPED};
    let m = py.import("rustfilatura.htmlprocessing")?;
    let cur = [m.getattr("MANUALLY_CLEANED")?, m.getattr("MANUALLY_STRIPPED")?, m.getattr("CUT_EMPTY_ELEMS")?];
    let mut memo = TAG_LISTS_MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mm) = memo.as_ref() {
        let mut same = true;
        for (c, s) in cur.iter().zip(mm.seen.iter()) {
            if !c.eq(s.bind(py))? {
                same = false;
                break;
            }
        }
        if same {
            return Ok(mm.lists.clone());
        }
    }
    let strings = |o: &Bound<'_, PyAny>| -> PyResult<Vec<String>> {
        let mut v = Vec::new();
        for item in o.try_iter()? {
            v.push(item?.extract::<String>()?);
        }
        Ok(v)
    };
    let cleaned = strings(&cur[0])?;
    let stripped = strings(&cur[1])?;
    let cut_empty = strings(&cur[2])?;
    fn same_set(v: &[String], d: &[&str]) -> bool {
        let a: std::collections::HashSet<&str> = v.iter().map(|s| s.as_str()).collect();
        let b: std::collections::HashSet<&str> = d.iter().copied().collect();
        a == b
    }
    let lists = if same_set(&cleaned, MANUALLY_CLEANED)
        && same_set(&stripped, MANUALLY_STRIPPED)
        && same_set(&cut_empty, CUT_EMPTY_ELEMS)
    {
        None
    } else {
        Some(Arc::new(TagLists { cleaned, stripped, cut_empty }))
    };
    // copies of the same type, so that later in-place changes are noticed
    let copy = |o: &Bound<'_, PyAny>| -> PyResult<Py<PyAny>> { Ok(o.get_type().call1((o,))?.unbind()) };
    *memo = Some(TagListsMemo { seen: [copy(&cur[0])?, copy(&cur[1])?, copy(&cur[2])?], lists: lists.clone() });
    Ok(lists)
}

fn get<'py>(d: &Bound<'py, PyDict>, k: &str) -> PyResult<Bound<'py, PyAny>> {
    d.get_item(k)?.ok_or_else(|| PyKeyError::new_err(k.to_string()))
}

fn date_params_from(obj: &Bound<'_, PyAny>) -> PyResult<DateParams> {
    let d = obj.downcast::<PyDict>()?;
    let mut p = rustfilatura::settings::set_date_params(true);
    for (k, v) in d.iter() {
        let key: String = k.extract()?;
        match key.as_str() {
            "original_date" => p.original_date = v.is_truthy()?,
            "extensive_search" => p.extensive_search = v.is_truthy()?,
            "max_date" => p.max_date = opt_string(Some(&v))?,
            "min_date" => p.min_date = opt_string(Some(&v))?,
            "outputformat" => p.outputformat = py_to_string(&v)?,
            "url" => p.url = opt_string(Some(&v))?,
            "deferred_url_extractor" => p.deferred_url_extractor = v.is_truthy()?,
            "verbose" => p.verbose = v.is_truthy()?,
            other => return Err(PyTypeError::new_err(format!("find_date() got an unexpected keyword argument '{}'", other))),
        }
    }
    Ok(p)
}

fn strings_of(obj: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    let mut v = Vec::new();
    if obj.is_none() {
        return Ok(v);
    }
    for item in obj.try_iter()? {
        v.push(py_to_string(&item?)?);
    }
    Ok(v)
}

pub(crate) fn opts_from(d: &Bound<'_, PyDict>) -> PyResult<OptsSpec> {
    let dedup_obj = get(d, "dedup")?;
    let dedup = if let Ok(c) = dedup_obj.extract::<PyLruCache>() {
        Dedup::Cache(c.inner)
    } else if dedup_obj.is_truthy()? {
        // trafilatura reads deduplication.LRU_TEST at call time: honor a reassigned module cache
        let py = d.py();
        let current = py
            .import("sys")?
            .getattr("modules")?
            .get_item("rustfilatura.deduplication")
            .ok()
            .and_then(|m| m.getattr("LRU_TEST").ok())
            .and_then(|c| c.extract::<PyLruCache>().ok());
        match current {
            Some(c) if !Arc::ptr_eq(&c.inner, &rustfilatura::dedup::LRU_TEST) => Dedup::Cache(c.inner),
            _ => Dedup::Global,
        }
    } else {
        Dedup::Off
    };
    let focus = match get(d, "focus")?.extract::<String>()?.as_str() {
        "precision" => Focus::Precision,
        "recall" => Focus::Recall,
        _ => Focus::Balanced,
    };
    let int = |k: &str| -> PyResult<i64> { get(d, k)?.extract::<i64>() };
    let max_tree = get(d, "max_tree_size")?;
    Ok(OptsSpec {
        format: get(d, "format")?.extract()?,
        fast: get(d, "fast")?.is_truthy()?,
        focus,
        comments: get(d, "comments")?.is_truthy()?,
        formatting: get(d, "formatting")?.is_truthy()?,
        links: get(d, "links")?.is_truthy()?,
        images: get(d, "images")?.is_truthy()?,
        tables: get(d, "tables")?.is_truthy()?,
        dedup,
        lang: opt_string(Some(&get(d, "lang")?))?,
        sizes: [
            int("min_extracted_size")?,
            int("min_output_size")?,
            int("min_output_comm_size")?,
            int("min_duplcheck_size")?,
            int("max_repetitions")?,
            int("max_file_size")?,
            int("min_file_size")?,
        ],
        max_tree_size: if max_tree.is_none() { None } else { Some(max_tree.extract()?) },
        source: opt_string(Some(&get(d, "source")?))?,
        url: opt_string(Some(&get(d, "url")?))?,
        with_metadata: get(d, "with_metadata")?.is_truthy()?,
        only_with_metadata: get(d, "only_with_metadata")?.is_truthy()?,
        tei_validation: get(d, "tei_validation")?.is_truthy()?,
        date_params: date_params_from(&get(d, "date_params")?)?,
        author_blacklist: strings_of(&get(d, "author_blacklist")?)?,
        url_blacklist: strings_of(&get(d, "url_blacklist")?)?,
        tag_lists: current_tag_lists(d.py())?,
    })
}

impl OptsSpec {
    pub(crate) fn build(&self) -> Extractor {
        Extractor {
            tag_lists: self.tag_lists.clone(),
            config: rustfilatura::settings::DEFAULT_CONFIG.clone(),
            format: self.format.clone(),
            fast: self.fast,
            focus: self.focus,
            comments: self.comments,
            formatting: self.formatting,
            links: self.links,
            images: self.images,
            tables: self.tables,
            dedup: self.dedup.clone(),
            dedup_seen: None,
            lang: self.lang.clone(),
            min_extracted_size: self.sizes[0],
            min_output_size: self.sizes[1],
            min_output_comm_size: self.sizes[2],
            min_duplcheck_size: self.sizes[3],
            max_repetitions: self.sizes[4],
            max_file_size: self.sizes[5],
            min_file_size: self.sizes[6],
            max_tree_size: self.max_tree_size,
            source: self.source.clone(),
            url: self.url.clone(),
            with_metadata: self.with_metadata,
            only_with_metadata: self.only_with_metadata,
            tei_validation: self.tei_validation,
            date_params: self.date_params.clone(),
            author_blacklist: self.author_blacklist.clone(),
            url_blacklist: self.url_blacklist.clone(),
        }
    }
}

// --- documents -----------------------------------------------------------------------------------------

/// GIL-free snapshot of a Document (trees serialized as XML)
struct DocOut {
    fields: Vec<(&'static str, Option<String>)>,
    categories: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    body: Option<TreeOut>,
    commentsbody: Option<TreeOut>,
}

/// A tree for Python: XML plus the empty-string texts/tails XML cannot carry
/// (see Node::empty_text_marks; rebuilt by _convert.tree_from_native)
/// A tree for Python: (XML, empty text/tail marks, kind of document, place of the node).
/// The kind is `Node::doc_kind`; the place is -1 when the node is its document's root, -2 when
/// it is detached from its document's tree, else its position (in iter() order) in the
/// document's root tree, which the XML then holds (lxml keeps an element's document and
/// ancestors, which trafilatura's results show through getparent() and docinfo).
pub(crate) type TreeOut = (String, Vec<u32>, u8, i64);

pub(crate) fn tree_out(n: Node) -> TreeOut {
    let kind = n.doc_kind();
    match n.attached_root() {
        Some(root) if root == n => (n.tostring(Method::Xml, None, false, false), n.empty_text_marks(), kind, -1),
        Some(root) => {
            let pos = root.iter(rustfilatura::dom::Tags::Any).position(|m| m == n).map_or(-1, |p| p as i64);
            (root.tostring(Method::Xml, None, false, false), root.empty_text_marks(), kind, pos)
        }
        None => (n.tostring(Method::Xml, None, false, false), n.empty_text_marks(), kind, -2),
    }
}

fn tree_xml(n: &Option<Node>) -> Option<TreeOut> {
    n.map(tree_out)
}

fn tree_to_py(py: Python<'_>, t: &Option<TreeOut>) -> PyResult<PyObject> {
    match t {
        None => Ok(py.None()),
        Some((xml, marks, kind, place)) => {
            Ok((str_to_py(py, xml)?, marks.clone(), *kind, *place).into_pyobject(py)?.into_any().unbind())
        }
    }
}

fn snapshot(d: Document) -> DocOut {
    DocOut {
        body: tree_xml(&d.body),
        commentsbody: tree_xml(&d.commentsbody),
        categories: d.categories.clone(),
        tags: d.tags.clone(),
        fields: vec![
            ("title", d.title),
            ("author", d.author),
            ("url", d.url),
            ("hostname", d.hostname),
            ("description", d.description),
            ("sitename", d.sitename),
            ("date", d.date),
            ("fingerprint", d.fingerprint),
            ("id", d.id),
            ("license", d.license),
            ("comments", d.comments),
            ("raw_text", d.raw_text),
            ("text", d.text),
            ("language", d.language),
            ("image", d.image),
            ("pagetype", d.pagetype),
            ("filedate", d.filedate),
        ],
    }
}

fn doc_to_py(py: Python<'_>, d: DocOut) -> PyResult<PyObject> {
    let out = PyDict::new(py);
    for (k, v) in &d.fields {
        out.set_item(k, opt_str_to_py(py, v)?)?;
    }
    for (k, v) in [("categories", &d.categories), ("tags", &d.tags)] {
        match v {
            None => out.set_item(k, py.None())?,
            Some(list) => {
                let l = PyList::empty(py);
                for s in list {
                    l.append(str_to_py(py, s)?)?;
                }
                out.set_item(k, l)?;
            }
        }
    }
    out.set_item("body", tree_to_py(py, &d.body)?)?;
    out.set_item("commentsbody", tree_to_py(py, &d.commentsbody)?)?;
    Ok(out.into_any().unbind())
}

fn prune_of(prune: Option<Vec<String>>) -> Option<rustfilatura::core::PruneXpath> {
    prune.map(rustfilatura::core::PruneXpath)
}

// --- extraction entry points ------------------------------------------------------------------------------

/// bare_extraction(...) -> dict | None
#[pyfunction]
#[pyo3(signature = (filecontent, url, opts, prune_xpath=None))]
fn bare_extraction(py: Python<'_>, filecontent: &Bound<'_, PyAny>, url: Option<PyStr>, opts: &Bound<'_, PyDict>, prune_xpath: Option<Vec<String>>) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let spec = opts_from(opts)?;
    let prune = prune_of(prune_xpath);
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        let options = spec.build();
        with_input(&input, |i| rustfilatura::core::bare_extraction(i, url.as_deref(), &options, prune.as_ref())).map(|d| d.map(snapshot))
    });
    match res {
        Ok(Some(d)) => doc_to_py(py, d),
        Ok(None) => Ok(py.None()),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// internal_extraction(...) -> dict | None (Document with text set)
#[pyfunction]
#[pyo3(signature = (filecontent, url, record_id, opts, prune_xpath=None))]
fn internal_extraction(
    py: Python<'_>,
    filecontent: &Bound<'_, PyAny>,
    url: Option<PyStr>,
    record_id: Option<PyStr>,
    opts: &Bound<'_, PyDict>,
    prune_xpath: Option<Vec<String>>,
) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let spec = opts_from(opts)?;
    let prune = prune_of(prune_xpath);
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        let options = spec.build();
        with_input(&input, |i| rustfilatura::core::internal_extraction(i, url.as_deref(), record_id.as_deref(), &options, prune.as_ref()))
            .map(|d| d.map(snapshot))
    });
    match res {
        Ok(Some(d)) => doc_to_py(py, d),
        Ok(None) => Ok(py.None()),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// extract(...) -> str | None
#[pyfunction]
#[pyo3(signature = (filecontent, url, record_id, opts, prune_xpath=None))]
fn extract(
    py: Python<'_>,
    filecontent: &Bound<'_, PyAny>,
    url: Option<PyStr>,
    record_id: Option<PyStr>,
    opts: &Bound<'_, PyDict>,
    prune_xpath: Option<Vec<String>>,
) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let spec = opts_from(opts)?;
    let prune = prune_of(prune_xpath);
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        let options = spec.build();
        with_input(&input, |i| rustfilatura::core::extract(i, url.as_deref(), record_id.as_deref(), &options, prune.as_ref()))
    });
    match res {
        Ok(s) => opt_str_to_py(py, &s),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// extract_many(inputs, urls, record_ids, opts, prune_xpath, workers) -> list
/// Each item is a str, None (nothing extracted) or an exception instance.
#[pyfunction]
#[pyo3(signature = (inputs, urls, record_ids, opts, prune_xpath=None, workers=0))]
fn extract_many(
    py: Python<'_>,
    inputs: &Bound<'_, PyList>,
    urls: Option<Vec<Option<PyStr>>>,
    record_ids: Option<Vec<Option<PyStr>>>,
    opts: &Bound<'_, PyDict>,
    prune_xpath: Option<Vec<String>>,
    workers: usize,
) -> PyResult<PyObject> {
    let mut owned = Vec::with_capacity(inputs.len());
    for item in inputs.iter() {
        owned.push(convert_input_mode(&item, true)?);
    }
    let n = owned.len();
    let spec = opts_from(opts)?;
    let prune = prune_of(prune_xpath);
    let workers = if workers == 0 { std::thread::available_parallelism().map(|x| x.get()).unwrap_or(1) } else { workers }.min(n.max(1));
    let results: Vec<Mutex<Option<rustfilatura::errors::Result<Option<String>>>>> = (0..n).map(|_| Mutex::new(None)).collect();
    // log records of each document, kept in input order
    let threshold = rustfilatura::log::threshold();
    let logs: Vec<Mutex<Vec<rustfilatura::log::Record>>> = (0..n).map(|_| Mutex::new(Vec::new())).collect();
    let next = AtomicUsize::new(0);
    py.allow_threads(|| {
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let url = urls.as_ref().and_then(|u| u.get(i).cloned().flatten());
                    let rid = record_ids.as_ref().and_then(|u| u.get(i).cloned().flatten());
                    let (r, records) = rustfilatura::log::on_worker(threshold, || {
                        let _scope = ArenaScope::new();
                        let options = spec.build();
                        with_input(&owned[i], |inp| rustfilatura::core::extract(inp, url.as_deref(), rid.as_deref(), &options, prune.as_ref()))
                    });
                    *results[i].lock().unwrap() = Some(r);
                    *logs[i].lock().unwrap() = records;
                });
            }
        });
    });
    for l in logs {
        rustfilatura::log::extend(l.into_inner().unwrap());
    }
    let out = PyList::empty(py);
    for r in results {
        match r.into_inner().unwrap() {
            Some(Ok(s)) => out.append(opt_str_to_py(py, &s)?)?,
            Some(Err(e)) => out.append(to_py_err(py, e).into_value(py))?,
            None => out.append(py.None())?,
        }
    }
    Ok(out.into_any().unbind())
}

/// extract_metadata(filecontent, default_url, date_config, extensive, author_blacklist) -> dict
#[pyfunction]
#[pyo3(signature = (filecontent, default_url=None, date_config=None, extensive=true, author_blacklist=None))]
fn extract_metadata(
    py: Python<'_>,
    filecontent: &Bound<'_, PyAny>,
    default_url: Option<PyStr>,
    date_config: Option<&Bound<'_, PyAny>>,
    extensive: bool,
    author_blacklist: Option<&Bound<'_, PyAny>>,
) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let date = match date_config {
        Some(d) if !d.is_none() => Some(date_params_from(d)?),
        _ => None,
    };
    let blacklist = match author_blacklist {
        Some(b) => strings_of(b)?,
        None => Vec::new(),
    };
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        with_input(&input, |i| rustfilatura::metadata::extract_metadata(i, default_url.as_deref(), date.as_ref(), extensive, &blacklist)).map(snapshot)
    });
    match res {
        Ok(d) => doc_to_py(py, d),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// baseline(filecontent) -> (body_xml, text, length)
#[pyfunction]
fn baseline(py: Python<'_>, filecontent: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        with_input(&input, |i| rustfilatura::baseline::baseline(i).map(|(body, text, len)| (tree_out(body), text, len)))
    });
    match res {
        Ok((b, t, l)) => Ok((tree_to_py(py, &Some(b))?, str_to_py(py, &t)?, l).into_pyobject(py)?.into_any().unbind()),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// html2txt(filecontent, clean) -> str
#[pyfunction]
#[pyo3(signature = (filecontent, clean=true))]
fn html2txt(py: Python<'_>, filecontent: &Bound<'_, PyAny>, clean: bool) -> PyResult<PyObject> {
    let input = convert_input(filecontent)?;
    let res = py.allow_threads(|| {
        let _scope = ArenaScope::new();
        with_input(&input, |i| rustfilatura::baseline::html2txt(i, clean))
    });
    match res {
        Ok(s) => Ok(str_to_py(py, &s)?.unbind()),
        Err(e) => Err(to_py_err(py, e)),
    }
}

/// decode_file(bytes, max_size) -> str (handle_compressed_file + detect_encoding + decode)
#[pyfunction]
#[pyo3(signature = (filecontent, max_size=None))]
fn decode_file(py: Python<'_>, filecontent: &[u8], max_size: Option<usize>) -> PyResult<PyObject> {
    let data = filecontent.to_vec();
    let s = py.allow_threads(|| rustfilatura::utils::decode_file_bytes(&data, max_size));
    Ok(str_to_py(py, &s)?.unbind())
}

/// detect_encoding(bytes) -> list[str]
#[pyfunction]
fn detect_encoding(py: Python<'_>, bytesobject: &[u8]) -> Vec<String> {
    let data = bytesobject.to_vec();
    py.allow_threads(|| rustfilatura::utils::detect_encoding(&data))
}

/// handle_compressed_file(bytes, max_size) -> bytes
#[pyfunction]
#[pyo3(signature = (filecontent, max_size=None))]
fn handle_compressed_file(py: Python<'_>, filecontent: &[u8], max_size: Option<usize>) -> PyObject {
    let out = rustfilatura::utils::handle_compressed_file(filecontent, max_size);
    PyBytes::new(py, &out).into_any().unbind()
}

/// content_fingerprint(text) -> str
#[pyfunction]
fn content_fingerprint(content: &str) -> String {
    rustfilatura::dedup::content_fingerprint(content)
}

/// set_memory_mode("fast" | "low"): libxml2 memory strategy for extractions started afterwards
#[pyfunction]
fn set_memory_mode(mode: &str) -> PyResult<()> {
    match mode {
        "fast" => rustfilatura::xmlalloc::set_low_memory(false),
        "low" => rustfilatura::xmlalloc::set_low_memory(true),
        other => return Err(PyValueError::new_err(format!("memory mode must be 'fast' or 'low', not {:?}", other))),
    }
    Ok(())
}

/// get_memory_mode() -> "fast" | "low"
#[pyfunction]
fn get_memory_mode() -> &'static str {
    rustfilatura::dom::init();
    if rustfilatura::xmlalloc::low_memory() { "low" } else { "fast" }
}

/// courlan.fix_relative_urls(baseurl, url)
#[pyfunction]
fn fix_relative_urls(py: Python<'_>, baseurl: &str, url: &str) -> PyResult<String> {
    rustfilatura::courlan::fix_relative_urls(baseurl, url).map_err(|e| to_py_err(py, e))
}

/// Start recording the native log records of this thread at `threshold` and above
#[pyfunction]
fn log_start(threshold: u8) {
    rustfilatura::log::start(threshold);
}

/// The records made since log_start: [(module, level, msg, args)]
#[pyfunction]
fn log_take(py: Python<'_>) -> PyResult<Vec<(&'static str, u8, &'static str, Py<PyTuple>)>> {
    use rustfilatura::log::Arg;
    let mut out = Vec::new();
    for r in rustfilatura::log::take() {
        let mut args: Vec<PyObject> = Vec::with_capacity(r.args.len());
        for a in r.args {
            args.push(match a {
                Arg::Str(s) => str_to_py(py, &s)?.unbind(),
                Arg::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
                Arg::Float(f) => f.into_pyobject(py)?.into_any().unbind(),
                Arg::Bool(b) => b.into_pyobject(py)?.to_owned().into_any().unbind(),
                Arg::None => py.None(),
            });
        }
        out.push((r.module, r.level, r.msg, PyTuple::new(py, args)?.unbind()));
    }
    Ok(out)
}

/// set_language_detector(classify, languages): the language detector the native pipeline uses
/// (py3langid when installed); classify(None) removes it
#[pyfunction]
#[pyo3(signature = (classify, languages=None))]
fn set_language_detector(classify: Option<Py<PyAny>>, languages: Option<Vec<String>>) {
    let detector = classify.map(|f| rustfilatura::utils::LangDetector {
        classify: Box::new(move |text: &str| {
            Python::with_gil(|py| {
                let arg = str_to_py(py, text).ok()?;
                f.call1(py, (arg,)).ok()?.extract::<String>(py).ok()
            })
        }),
        languages: languages.unwrap_or_default().into_iter().collect(),
    });
    rustfilatura::utils::set_lang_detector(detector);
}

#[pymodule]
fn _rustfilatura(m: &Bound<'_, PyModule>) -> PyResult<()> {
    internals::register(m)?;
    m.add_function(wrap_pyfunction!(set_language_detector, m)?)?;
    m.add_function(wrap_pyfunction!(log_start, m)?)?;
    m.add_function(wrap_pyfunction!(log_take, m)?)?;
    m.add_class::<PyLruCache>()?;
    m.add("LRU_TEST", PyLruCache { inner: rustfilatura::dedup::LRU_TEST.clone() })?;
    m.add_function(wrap_pyfunction!(bare_extraction, m)?)?;
    m.add_function(wrap_pyfunction!(internal_extraction, m)?)?;
    m.add_function(wrap_pyfunction!(extract, m)?)?;
    m.add_function(wrap_pyfunction!(extract_many, m)?)?;
    m.add_function(wrap_pyfunction!(extract_metadata, m)?)?;
    m.add_function(wrap_pyfunction!(baseline, m)?)?;
    m.add_function(wrap_pyfunction!(html2txt, m)?)?;
    m.add_function(wrap_pyfunction!(decode_file, m)?)?;
    m.add_function(wrap_pyfunction!(detect_encoding, m)?)?;
    m.add_function(wrap_pyfunction!(handle_compressed_file, m)?)?;
    m.add_function(wrap_pyfunction!(content_fingerprint, m)?)?;
    m.add_function(wrap_pyfunction!(fix_relative_urls, m)?)?;
    m.add_function(wrap_pyfunction!(set_memory_mode, m)?)?;
    m.add_function(wrap_pyfunction!(get_memory_mode, m)?)?;
    net::register(m)?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    // the trafilatura release whose behaviour is reproduced
    m.add("__trafilatura_version__", rustfilatura::xmlout::PKG_VERSION)?;
    Ok(())
}
