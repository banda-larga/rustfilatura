//! Native implementations of trafilatura's module internals (helpers and constants of the
//! modules whose pipeline runs in Rust), exposed so that the Python namespaces are complete.
//!
//! Tree arguments arrive as the flattened *whole document* of the given element plus the index of
//! that element (`_convert.flatten_doc`): absolute XPath expressions then see the same document
//! as with lxml. Functions that only read the tree return plain values.

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use rustfilatura::dom::{ArenaScope, Node};
use rustfilatura::json::JsonValue;
use rustfilatura::metadata::{self as md, MetaDoc, TitleVal};

use crate::{convert_input, opt_str_to_py, py_to_string, str_to_py, to_py_err};

/// Run `f` on element `idx` of a flattened document, inside an arena scope; `f` also gets the
/// index of every node of the rebuilt document (to report nodes back by index).
pub(crate) fn on_tree_indexed<T>(
    py: Python<'_>,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    f: impl FnOnce(Node, &std::collections::HashMap<Node, usize>) -> rustfilatura::errors::Result<T>,
) -> PyResult<T> {
    let _scope = ArenaScope::new();
    let (node, all) = crate::build_tree_arg(flat, idx)?;
    f(node, &index_of(&all)).map_err(|e| to_py_err(py, e))
}

/// Run `f` on element `idx` of a flattened document, inside an arena scope.
pub(crate) fn on_tree<T>(
    py: Python<'_>,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    f: impl FnOnce(Node) -> rustfilatura::errors::Result<T>,
) -> PyResult<T> {
    let _scope = ArenaScope::new();
    let (node, _all) = crate::build_tree_arg(flat, idx)?;
    f(node).map_err(|e| to_py_err(py, e))
}

// --- JSON values and metadata documents -------------------------------------------------------------

pub(crate) fn json_to_py(py: Python<'_>, v: &JsonValue) -> PyResult<PyObject> {
    Ok(match v {
        JsonValue::Null => py.None(),
        JsonValue::Bool(b) => b.into_pyobject(py)?.to_owned().into_any().unbind(),
        JsonValue::Int(s) => py.import("builtins")?.getattr("int")?.call1((s.as_str(),))?.unbind(),
        JsonValue::Float(f) => f.into_pyobject(py)?.into_any().unbind(),
        JsonValue::Str(s) => str_to_py(py, s)?.unbind(),
        JsonValue::List(items) => {
            let l = PyList::empty(py);
            for i in items {
                l.append(json_to_py(py, i)?)?;
            }
            l.into_any().unbind()
        }
        JsonValue::Dict(map) => {
            let d = PyDict::new(py);
            for (k, v) in map {
                d.set_item(str_to_py(py, k)?, json_to_py(py, v)?)?;
            }
            d.into_any().unbind()
        }
    })
}

pub(crate) fn py_to_json(obj: &Bound<'_, PyAny>) -> PyResult<JsonValue> {
    if obj.is_none() {
        return Ok(JsonValue::Null);
    }
    if let Ok(b) = obj.downcast::<pyo3::types::PyBool>() {
        return Ok(JsonValue::Bool(b.is_true()));
    }
    if obj.is_instance_of::<pyo3::types::PyInt>() {
        return Ok(JsonValue::Int(obj.str()?.to_string()));
    }
    if let Ok(f) = obj.extract::<f64>() {
        if obj.is_instance_of::<pyo3::types::PyFloat>() {
            return Ok(JsonValue::Float(f));
        }
    }
    if obj.is_instance_of::<pyo3::types::PyString>() {
        return Ok(JsonValue::Str(py_to_string(obj)?));
    }
    if let Ok(d) = obj.downcast::<PyDict>() {
        let mut map = indexmap::IndexMap::new();
        for (k, v) in d.iter() {
            map.insert(py_to_string(&k)?, py_to_json(&v)?);
        }
        return Ok(JsonValue::Dict(map));
    }
    if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        let mut v = Vec::new();
        for item in obj.try_iter()? {
            v.push(py_to_json(&item?)?);
        }
        return Ok(JsonValue::List(v));
    }
    Err(PyTypeError::new_err(format!("unsupported metadata value: {}", obj.get_type().name()?)))
}

const META_STR_FIELDS: [&str; 12] =
    ["author", "url", "hostname", "description", "sitename", "date", "license", "language", "image", "pagetype", "filedate", "title"];

fn str_field<'a>(m: &'a mut MetaDoc, k: &str) -> Option<&'a mut Option<String>> {
    Some(match k {
        "author" => &mut m.author,
        "url" => &mut m.url,
        "hostname" => &mut m.hostname,
        "description" => &mut m.description,
        "sitename" => &mut m.sitename,
        "date" => &mut m.date,
        "license" => &mut m.license,
        "language" => &mut m.language,
        "image" => &mut m.image,
        "pagetype" => &mut m.pagetype,
        "filedate" => &mut m.filedate,
        _ => return None,
    })
}

fn opt_list_to_py(py: Python<'_>, v: &Option<Vec<String>>) -> PyResult<PyObject> {
    Ok(match v {
        None => py.None(),
        Some(items) => {
            let l = PyList::empty(py);
            for s in items {
                l.append(str_to_py(py, s)?)?;
            }
            l.into_any().unbind()
        }
    })
}

/// MetaDoc -> {field: value} (the metadata attributes of a Document)
pub(crate) fn metadoc_to_py<'py>(py: Python<'py>, m: &MetaDoc) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    let title = match &m.title {
        TitleVal::None => py.None(),
        TitleVal::Str(s) => str_to_py(py, s)?.unbind(),
        TitleVal::Json(j) => json_to_py(py, j)?,
    };
    d.set_item("title", title)?;
    let mut m2 = m.clone();
    for k in META_STR_FIELDS.iter().filter(|k| **k != "title") {
        let v = str_field(&mut m2, k).unwrap().clone();
        d.set_item(*k, opt_str_to_py(py, &v)?)?;
    }
    d.set_item("categories", opt_list_to_py(py, &m.categories)?)?;
    d.set_item("tags", opt_list_to_py(py, &m.tags)?)?;
    Ok(d)
}

/// {field: value} -> MetaDoc
pub(crate) fn py_to_metadoc(d: &Bound<'_, PyDict>) -> PyResult<MetaDoc> {
    let mut m = MetaDoc::default();
    for (k, v) in d.iter() {
        let k: String = k.extract()?;
        match k.as_str() {
            "title" => {
                m.title = if v.is_none() {
                    TitleVal::None
                } else if v.is_instance_of::<pyo3::types::PyString>() {
                    TitleVal::Str(py_to_string(&v)?)
                } else {
                    TitleVal::Json(py_to_json(&v)?)
                }
            }
            "categories" | "tags" => {
                let list = if v.is_none() {
                    None
                } else {
                    let mut out = Vec::new();
                    for item in v.try_iter()? {
                        out.push(py_to_string(&item?)?);
                    }
                    Some(out)
                };
                if k == "categories" {
                    m.categories = list;
                } else {
                    m.tags = list;
                }
            }
            other => {
                if let Some(slot) = str_field(&mut m, other) {
                    *slot = if v.is_none() { None } else { Some(py_to_string(&v)?) };
                }
            }
        }
    }
    Ok(m)
}

// --- metadata ---------------------------------------------------------------------------------------

#[pyfunction]
fn metadata_normalize_tags(py: Python<'_>, tags: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    Ok(str_to_py(py, &md::normalize_tags(&py_to_string(tags)?))?.unbind())
}

#[pyfunction]
fn metadata_invert_citation_name(py: Python<'_>, name: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    Ok(str_to_py(py, &md::invert_citation_name(&py_to_string(name)?))?.unbind())
}

#[pyfunction]
fn metadata_check_authors(py: Python<'_>, authors: &Bound<'_, PyAny>, author_blacklist: Vec<String>) -> PyResult<PyObject> {
    opt_str_to_py(py, &md::check_authors(&py_to_string(authors)?, &author_blacklist))
}

#[pyfunction]
#[pyo3(signature = (flat, idx, fields, backup_sitename=None))]
fn metadata_extract_meta_json<'py>(
    py: Python<'py>,
    flat: &Bound<'py, PyAny>,
    idx: usize,
    fields: &Bound<'py, PyDict>,
    backup_sitename: Option<String>,
) -> PyResult<Bound<'py, PyDict>> {
    let mut m = py_to_metadoc(fields)?;
    on_tree(py, flat, idx, |n| md::extract_meta_json(n, &mut m, backup_sitename.as_deref()))?;
    metadoc_to_py(py, &m)
}

#[pyfunction]
fn metadata_extract_opengraph<'py>(py: Python<'py>, flat: &Bound<'py, PyAny>, idx: usize) -> PyResult<Bound<'py, PyDict>> {
    let m = on_tree(py, flat, idx, md::extract_opengraph)?;
    let all = metadoc_to_py(py, &m)?;
    let d = PyDict::new(py);
    for k in ["title", "author", "url", "description", "sitename", "image", "pagetype"] {
        d.set_item(k, all.get_item(k)?)?;
    }
    Ok(d)
}

#[pyfunction]
fn metadata_split_title(py: Python<'_>, title: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    Ok(match md::split_title(&py_to_string(title)?) {
        None => py.None(),
        Some((a, b)) => PyTuple::new(py, [str_to_py(py, &a)?, str_to_py(py, &b)?])?.into_any().unbind(),
    })
}

#[pyfunction]
fn metadata_names_site(name: &Bound<'_, PyAny>, segment: &Bound<'_, PyAny>, max_extra: i64) -> PyResult<bool> {
    Ok(md::names_site(&py_to_string(name)?, &py_to_string(segment)?, max_extra))
}

#[pyfunction]
#[pyo3(signature = (title, flat, idx, sitename=None))]
fn metadata_title_from_headline(
    py: Python<'_>,
    title: &Bound<'_, PyAny>,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    sitename: Option<String>,
) -> PyResult<PyObject> {
    let title = py_to_string(title)?;
    let out = on_tree(py, flat, idx, |n| md::title_from_headline(&title, n, sitename.as_deref()))?;
    Ok(str_to_py(py, &out)?.unbind())
}

#[pyfunction]
#[pyo3(signature = (title, sitename=None, hostname=None))]
fn metadata_strip_site_suffix(
    py: Python<'_>,
    title: &Bound<'_, PyAny>,
    sitename: Option<String>,
    hostname: Option<String>,
) -> PyResult<PyObject> {
    let out = md::strip_site_suffix(&py_to_string(title)?, sitename.as_deref(), hostname.as_deref());
    Ok(str_to_py(py, &out)?.unbind())
}

#[pyfunction]
fn metadata_extract_language(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, |n| Ok(md::extract_language(n)))?;
    opt_str_to_py(py, &out)
}

#[pyfunction]
fn metadata_examine_meta<'py>(py: Python<'py>, flat: &Bound<'py, PyAny>, idx: usize) -> PyResult<Bound<'py, PyTuple>> {
    let (m, backup) = on_tree(py, flat, idx, md::examine_meta)?;
    PyTuple::new(py, [metadoc_to_py(py, &m)?.into_any().unbind(), opt_str_to_py(py, &backup)?])
}

/// extract_metainfo with expressions given as ("xpath", path, uses_re_ns) or ("author", kind);
/// returns ("ok", value) or ("fallback", None) when a result is not a plain element list
#[pyfunction]
fn metadata_extract_metainfo<'py>(
    py: Python<'py>,
    flat: &Bound<'py, PyAny>,
    idx: usize,
    specs: Vec<(String, String, bool)>,
    len_limit: i64,
) -> PyResult<Bound<'py, PyTuple>> {
    let limit = len_limit.max(0) as usize;
    let res = on_tree(py, flat, idx, |tree| {
        for (kind, arg, re_ns) in &specs {
            let results: Vec<Node> = match kind.as_str() {
                "author" => match arg.as_str() {
                    "specific" => md::author_specific(tree),
                    "generic" => md::author_generic(tree),
                    "any" => md::author_any(tree),
                    _ => md::author_discard(tree),
                },
                _ => {
                    let ns: &[(&str, &str)] =
                        if *re_ns { &[("re", rustfilatura::xpath::REGEXP_NS)] } else { &[] };
                    let mut nodes = Vec::new();
                    match rustfilatura::xpath::xpath_eval_ns(tree, arg, ns)? {
                        rustfilatura::xpath::XValue::NodeSet(items) => {
                            for it in items {
                                match it {
                                    rustfilatura::xpath::XItem::Node(n) if n.is_element() => nodes.push(n),
                                    _ => return Ok(Err(())),
                                }
                            }
                        }
                        _ => return Ok(Err(())),
                    }
                    nodes
                }
            };
            if let Some(v) = md::extract_metainfo_nodes(results, limit) {
                return Ok(Ok(Some(v)));
            }
        }
        Ok(Ok(None))
    })?;
    match res {
        Ok(v) => PyTuple::new(py, [str_to_py(py, "ok")?.unbind(), opt_str_to_py(py, &v)?]),
        Err(()) => PyTuple::new(py, [str_to_py(py, "fallback")?.unbind(), py.None()]),
    }
}

#[pyfunction]
fn metadata_examine_title_element<'py>(py: Python<'py>, flat: &Bound<'py, PyAny>, idx: usize) -> PyResult<Bound<'py, PyTuple>> {
    let (t, a, b) = on_tree(py, flat, idx, |n| Ok(md::examine_title_element(n)))?;
    PyTuple::new(py, [str_to_py(py, &t)?.unbind(), opt_str_to_py(py, &a)?, opt_str_to_py(py, &b)?])
}

#[pyfunction]
fn metadata_extract_title(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, md::extract_title)?;
    opt_str_to_py(py, &out)
}

#[pyfunction]
fn metadata_extract_author(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, md::extract_author)?;
    opt_str_to_py(py, &out)
}

#[pyfunction]
#[pyo3(signature = (flat, idx, default_url=None))]
fn metadata_extract_url(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize, default_url: Option<String>) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, |n| md::extract_url(n, default_url.as_deref()))?;
    opt_str_to_py(py, &out)
}

#[pyfunction]
fn metadata_extract_catstags<'py>(py: Python<'py>, metatype: &Bound<'py, PyAny>, flat: &Bound<'py, PyAny>, idx: usize) -> PyResult<PyObject> {
    let metatype = py_to_string(metatype)?;
    let out = on_tree(py, flat, idx, |n| md::extract_catstags(&metatype, n))?;
    opt_list_to_py(py, &Some(out))
}

#[pyfunction]
#[pyo3(signature = (flat, idx, strict=false))]
fn metadata_parse_license_element(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize, strict: bool) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, |n| md::parse_license_element(n, strict))?;
    opt_str_to_py(py, &out)
}

#[pyfunction]
fn metadata_extract_license(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, md::extract_license)?;
    opt_str_to_py(py, &out)
}

// --- constants --------------------------------------------------------------------------------------

/// ("re", pattern, flags)
fn re_spec<'py>(py: Python<'py>, r: &rustfilatura::pyre::Regex) -> PyResult<Bound<'py, PyAny>> {
    Ok(PyTuple::new(py, [str_to_py(py, "re")?.unbind(), str_to_py(py, &r.pattern)?.unbind(), (r.flags() & 0xff).into_pyobject(py)?.into_any().unbind()])?.into_any())
}

fn str_list<'py>(py: Python<'py>, items: &[&str]) -> PyResult<Bound<'py, PyList>> {
    let l = PyList::empty(py);
    for s in items {
        l.append(str_to_py(py, s)?)?;
    }
    Ok(l)
}

/// ("set" | "list" | "tuple", [str])
fn coll<'py>(py: Python<'py>, kind: &str, items: &[&str]) -> PyResult<Bound<'py, PyAny>> {
    Ok(PyTuple::new(py, [str_to_py(py, kind)?.unbind(), str_list(py, items)?.into_any().unbind()])?.into_any())
}

/// The data constants of trafilatura.metadata, from the tables the native code uses:
/// {name: spec} with spec ("re", pattern, flags), ("xpath", path), ("set"|"list"|"tuple", items),
/// ("value", python value)
#[pyfunction]
fn metadata_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    for (name, r) in [
        ("META_URL", &*md::META_URL),
        ("JSON_MINIFY", &*md::JSON_MINIFY),
        ("JSON_WRAPPER", &*md::JSON_WRAPPER),
        ("TITLE_SPLIT", &*md::TITLE_SPLIT),
        ("NON_WORD", &*md::NON_WORD),
        ("HOSTNAME_REGEX", &*md::HOSTNAME_REGEX),
        ("CLEAN_META_TAGS", &*md::CLEAN_META_TAGS),
        ("LICENSE_REGEX", &*md::LICENSE_REGEX),
        ("TEXT_LICENSE_REGEX", &*md::TEXT_LICENSE_REGEX),
        ("TITLE_AFTER_HEADLINE", &*md::TITLE_AFTER_HEADLINE),
        ("TITLE_BEFORE_HEADLINE", &*md::TITLE_BEFORE_HEADLINE),
    ] {
        d.set_item(name, re_spec(py, r)?)?;
    }
    d.set_item("HEADLINE_CONTENT", PyTuple::new(py, ["xpath", md::HEADLINE_CONTENT.expr.as_str()])?)?;
    for (name, items) in [
        ("GENERIC_HOST_LABELS", md::GENERIC_HOST_LABELS),
        ("METANAME_AUTHOR", md::METANAME_AUTHOR),
        ("METANAME_DESCRIPTION", md::METANAME_DESCRIPTION),
        ("METANAME_PUBLISHER", md::METANAME_PUBLISHER),
        ("METANAME_TAG", md::METANAME_TAG),
        ("METANAME_TITLE", md::METANAME_TITLE),
        ("METANAME_IMAGE", md::METANAME_IMAGE),
        ("PROPERTY_AUTHOR", md::PROPERTY_AUTHOR),
        ("EXTRA_META", md::EXTRA_META),
        ("OG_AUTHOR", md::OG_AUTHOR),
    ] {
        d.set_item(name, coll(py, "set", items)?)?;
    }
    d.set_item("URL_SELECTORS", coll(py, "list", md::URL_SELECTORS)?)?;
    d.set_item("BACKUP_ORDER", coll(py, "tuple", md::BACKUP_ORDER)?)?;
    d.set_item("TITLE_SEPARATORS", PyTuple::new(py, [str_to_py(py, "value")?, str_to_py(py, md::TITLE_SEPARATORS)?])?)?;
    let og = PyDict::new(py);
    for (k, v) in md::OG_PROPERTIES {
        og.set_item(*k, *v)?;
    }
    d.set_item("OG_PROPERTIES", PyTuple::new(py, [str_to_py(py, "value")?.unbind(), og.into_any().unbind()])?)?;
    let typo = PyDict::new(py);
    for (c, r) in md::TITLE_TYPOGRAPHY {
        match r {
            Some(r) => typo.set_item(*c as u32, r.to_string())?,
            None => typo.set_item(*c as u32, py.None())?,
        }
    }
    d.set_item("TITLE_TYPOGRAPHY", PyTuple::new(py, [str_to_py(py, "value")?.unbind(), typo.into_any().unbind()])?)?;
    let fields = PyDict::new(py);
    for (attr, map) in md::META_FIELDS.iter() {
        let inner = PyDict::new(py);
        for (k, v) in map {
            inner.set_item(*k, *v)?;
        }
        fields.set_item(*attr, inner)?;
    }
    d.set_item("META_FIELDS", PyTuple::new(py, [str_to_py(py, "value")?.unbind(), fields.into_any().unbind()])?)?;
    Ok(d)
}

/// Debugging aid: the flat node list of a tree argument (lxml trees read in place) as the Python
/// walk describes it, and the element index (tools/internals_test.py compares both walks)
#[pyfunction]
#[pyo3(signature = (tree, idx=0))]
#[allow(clippy::type_complexity)]
fn _debug_tree_input(tree: &Bound<'_, PyAny>, idx: usize) -> PyResult<(Vec<(u8, isize, Option<String>, Option<Vec<(String, String)>>, Option<String>)>, usize)> {
    use rustfilatura::dom::FlatKind;
    let (nodes, i) = crate::tree_input(tree, idx)?;
    let out = nodes
        .into_iter()
        .map(|n| {
            let k = match n.kind {
                FlatKind::Element => 0,
                FlatKind::Text => 1,
                FlatKind::Comment => 2,
                FlatKind::Pi => 3,
                FlatKind::Entity => 4,
            };
            let name = if matches!(n.kind, FlatKind::Element | FlatKind::Pi | FlatKind::Entity) { Some(n.name) } else { None };
            let attrs = if k == 0 { Some(n.attrs) } else { None };
            (k, n.parent, name, attrs, n.content)
        })
        .collect();
    Ok((out, i))
}

/// Debugging aid: do the direct copy and the copy built from the flattened description give
/// the same tree? (XML and empty-text marks of both, target included)
#[pyfunction]
fn _debug_copy_check(py: Python<'_>, element: &Bound<'_, PyAny>, whole: bool) -> PyResult<Option<bool>> {
    let _scope = ArenaScope::new();
    let tree = PyTuple::new(py, [str_to_py(py, "__lxml__")?.unbind(), element.clone().unbind(), whole.into_pyobject(py)?.to_owned().into_any().unbind()])?;
    let Some(p) = crate::lxml_node_pub(py, element) else { return Ok(None) };
    let Some((a, a_all)) = (unsafe { rustfilatura::dom::copy_foreign(p, whole) }).map_err(|e| to_py_err(py, e))? else { return Ok(None) };
    let (nodes, idx) = crate::tree_input(tree.as_any(), 0)?;
    let (_, b_all) = rustfilatura::dom::build_html_tree_nodes(&nodes).map_err(|e| to_py_err(py, e))?;
    let b = b_all[idx];
    let root = |all: &Vec<Node>| all[0];
    let same = crate::tree_out(root(&a_all)) == crate::tree_out(root(&b_all))
        && crate::tree_out(a) == crate::tree_out(b)
        && a_all.len() == b_all.len()
        && index_of(&a_all).len() == index_of(&b_all).len();
    Ok(Some(same))
}

pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(_debug_tree_input, m)?)?;
    m.add_function(wrap_pyfunction!(_debug_copy_check, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_normalize_tags, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_invert_citation_name, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_check_authors, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_meta_json, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_opengraph, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_split_title, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_names_site, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_title_from_headline, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_strip_site_suffix, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_language, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_examine_meta, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_metainfo, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_examine_title_element, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_title, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_author, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_url, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_catstags, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_parse_license_element, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_extract_license, m)?)?;
    m.add_function(wrap_pyfunction!(metadata_constants, m)?)?;
    register_courlan(m)?;
    register_baseline(m)?;
    register_core(m)?;
    Ok(())
}

// --- courlan and htmldate (the functions trafilatura's modules import) -----------------------------

use rustfilatura::courlan as cl;
use rustfilatura::urlparse::SplitResult;

type Split = (String, String, String, String, String);

fn split_out(p: &SplitResult) -> Split {
    (p.scheme.clone(), p.netloc.clone(), p.path.clone(), p.query.clone(), p.fragment.clone())
}

/// a URL given as str or as a SplitResult (5-tuple)
fn split_in(obj: &Bound<'_, PyAny>) -> PyResult<SplitResult> {
    if obj.is_instance_of::<pyo3::types::PyString>() {
        return Ok(cl::parse_url(&py_to_string(obj)?));
    }
    let t: Split = obj.extract()?;
    Ok(SplitResult { scheme: t.0, netloc: t.1, path: t.2, query: t.3, fragment: t.4 })
}

#[pyfunction]
#[pyo3(signature = (url, blacklist=None))]
fn courlan_extract_domain(py: Python<'_>, url: &Bound<'_, PyAny>, blacklist: Option<Vec<String>>) -> PyResult<PyObject> {
    let bl: Option<std::collections::HashSet<String>> = blacklist.map(|v| v.into_iter().collect());
    opt_str_to_py(py, &cl::extract_domain(&py_to_string(url)?, bl.as_ref()))
}

#[pyfunction]
fn courlan_get_base_url(url: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(cl::get_base_url_parsed(&split_in(url)?))
}

#[pyfunction]
#[pyo3(signature = (url=None))]
fn courlan_is_valid_url(url: Option<String>) -> bool {
    cl::is_valid_url(url.as_deref())
}

#[pyfunction]
#[pyo3(signature = (parsed_url, strict=false, language=None, trailing_slash=true))]
fn courlan_normalize_url(py: Python<'_>, parsed_url: &Bound<'_, PyAny>, strict: bool, language: Option<String>, trailing_slash: bool) -> PyResult<String> {
    cl::normalize_url_parsed(&split_in(parsed_url)?, strict, language.as_deref(), trailing_slash).map_err(|e| to_py_err(py, e))
}

#[pyfunction]
#[pyo3(signature = (url=None))]
fn courlan_validate_url(url: Option<String>) -> (bool, Option<Split>) {
    let (ok, p) = cl::validate_url(url.as_deref());
    (ok, p.as_ref().map(split_out))
}

#[pyfunction]
#[pyo3(signature = (url, strict=false, with_redirects=false, language=None, with_nav=false, trailing_slash=true))]
fn courlan_check_url(url: String, strict: bool, with_redirects: bool, language: Option<String>, with_nav: bool, trailing_slash: bool) -> Option<(String, String)> {
    cl::check_url(&url, strict, with_redirects, language.as_deref(), with_nav, trailing_slash)
}

#[pyfunction]
#[pyo3(signature = (url, language=None))]
fn courlan_clean_url(url: String, language: Option<String>) -> Option<String> {
    cl::clean_url(&url, language.as_deref())
}

#[pyfunction]
#[pyo3(signature = (link_list, urlfilter=None))]
fn courlan_filter_urls(link_list: Vec<String>, urlfilter: Option<String>) -> Vec<String> {
    cl::filter_urls(&link_list, urlfilter.as_deref())
}

#[pyfunction]
fn courlan_get_hostinfo(url: String) -> (Option<String>, String) {
    cl::get_hostinfo(&url)
}

#[pyfunction]
#[pyo3(signature = (url, language=None, strict=false, trailing_slash=true))]
fn courlan_lang_filter(url: String, language: Option<String>, strict: bool, trailing_slash: bool) -> bool {
    cl::lang_filter(&url, language.as_deref(), strict, trailing_slash)
}

#[pyfunction]
#[pyo3(signature = (pagecontent, url=None, external_bool=false, no_filter=false, language=None, strict=true, trailing_slash=true, with_nav=false, redirects=false, reference=None))]
#[allow(clippy::too_many_arguments)]
fn courlan_extract_links(
    pagecontent: String,
    url: Option<String>,
    external_bool: bool,
    no_filter: bool,
    language: Option<String>,
    strict: bool,
    trailing_slash: bool,
    with_nav: bool,
    redirects: bool,
    reference: Option<String>,
) -> Vec<String> {
    cl::extract_links(&pagecontent, url.as_deref(), external_bool, no_filter, language.as_deref(), strict, trailing_slash, with_nav, redirects, reference.as_deref())
}

#[pyfunction]
fn courlan_is_navigation_page(url: String) -> bool {
    cl::is_navigation_page(&url)
}

#[pyfunction]
fn courlan_is_not_crawlable(url: String) -> bool {
    cl::is_not_crawlable(&url)
}

/// htmldate.find_date(htmlobject, ...) with dates given as ISO strings
#[pyfunction]
#[pyo3(signature = (htmlobject, extensive_search=true, original_date=false, outputformat="%Y-%m-%d".to_string(), url=None, min_date=None, max_date=None, deferred_url_extractor=false))]
#[allow(clippy::too_many_arguments)]
fn htmldate_find_date(
    py: Python<'_>,
    htmlobject: &Bound<'_, PyAny>,
    extensive_search: bool,
    original_date: bool,
    outputformat: String,
    url: Option<String>,
    min_date: Option<String>,
    max_date: Option<String>,
    deferred_url_extractor: bool,
) -> PyResult<PyObject> {
    let input = convert_input(htmlobject)?;
    let args = rustfilatura::htmldate::FindDateArgs {
        extensive_search,
        original_date,
        outputformat: &outputformat,
        url: url.as_deref(),
        min_date: min_date.as_deref(),
        max_date: max_date.as_deref(),
        deferred_url_extractor,
    };
    let res = {
        let _scope = ArenaScope::new();
        crate::with_input(&input, |i| rustfilatura::htmldate::find_date_args(i, &args))
    };
    opt_str_to_py(py, &res.map_err(|e| to_py_err(py, e))?)
}

pub(crate) fn register_courlan(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(courlan_extract_domain, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_get_base_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_is_valid_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_normalize_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_validate_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_check_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_clean_url, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_filter_urls, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_get_hostinfo, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_lang_filter, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_extract_links, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_is_navigation_page, m)?)?;
    m.add_function(wrap_pyfunction!(courlan_is_not_crawlable, m)?)?;
    m.add_function(wrap_pyfunction!(htmldate_find_date, m)?)?;
    Ok(())
}

// --- baseline ---------------------------------------------------------------------------------------

use rustfilatura::baseline as bl;

/// basic_cleaning: indices of the elements to delete (BASIC_CLEAN_XPATH, document order)
#[pyfunction]
fn baseline_basic_cleaning_targets(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<Vec<usize>> {
    on_tree_indexed(py, flat, idx, |n, index| {
        let found = rustfilatura::xpaths_gen::BASIC_CLEAN_XPATH.nodes(n)?;
        Ok(found.iter().filter_map(|e| index.get(e).copied()).collect())
    })
}

/// _walk_json(node, bodies, teasers): the texts to append to bodies and teasers
#[pyfunction]
fn baseline_walk_json(node: &Bound<'_, PyAny>) -> PyResult<(Vec<String>, Vec<String>)> {
    let v = py_to_json_lenient(node);
    let (mut bodies, mut teasers) = (Vec::new(), Vec::new());
    bl::walk_json(Some(&v), &mut bodies, &mut teasers);
    Ok((bodies, teasers))
}

/// py_to_json, with values JSON cannot hold mapped to null (only JSON types are inspected)
fn py_to_json_lenient(obj: &Bound<'_, PyAny>) -> JsonValue {
    if let Ok(d) = obj.downcast::<PyDict>() {
        let mut map = indexmap::IndexMap::new();
        for (k, v) in d.iter() {
            if let Ok(k) = py_to_string(&k) {
                map.insert(k, py_to_json_lenient(&v));
            }
        }
        return JsonValue::Dict(map);
    }
    if obj.is_instance_of::<PyList>() {
        return JsonValue::List(obj.try_iter().map(|it| it.filter_map(|x| x.ok()).map(|x| py_to_json_lenient(&x)).collect()).unwrap_or_default());
    }
    py_to_json(obj).unwrap_or(JsonValue::Null)
}

#[pyfunction]
fn baseline_discourse_texts(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<Vec<String>> {
    on_tree(py, flat, idx, |n| Ok(bl::discourse_texts(n)))
}

#[pyfunction]
fn baseline_render_text(py: Python<'_>, raw: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    let _scope = ArenaScope::new();
    Ok(str_to_py(py, &bl::render_text(&py_to_string(raw)?))?.unbind())
}

fn texts_of(texts: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    let mut v = Vec::new();
    for t in texts.try_iter()? {
        v.push(py_to_string(&t?)?);
    }
    Ok(v)
}

#[pyfunction]
#[pyo3(signature = (texts, dedupe=false))]
fn baseline_build_body(py: Python<'_>, texts: &Bound<'_, PyAny>, dedupe: bool) -> PyResult<(crate::TreeOut, PyObject)> {
    let texts = texts_of(texts)?;
    let _scope = ArenaScope::new();
    let (body, text) = bl::build_body(&texts, dedupe).map_err(|e| to_py_err(py, e))?;
    Ok((crate::tree_out(body), str_to_py(py, &text)?.unbind()))
}

#[pyfunction]
#[pyo3(signature = (texts, dedupe=false))]
fn baseline_attempt(py: Python<'_>, texts: &Bound<'_, PyAny>, dedupe: bool) -> PyResult<Option<(crate::TreeOut, PyObject, usize)>> {
    let texts = texts_of(texts)?;
    let _scope = ArenaScope::new();
    let res = bl::attempt(&texts, dedupe).map_err(|e| to_py_err(py, e))?;
    Ok(match res {
        None => None,
        Some((body, text, len)) => Some((crate::tree_out(body), str_to_py(py, &text)?.unbind(), len)),
    })
}

#[pyfunction]
fn baseline_collect_json_content(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<(Vec<String>, Vec<String>)> {
    on_tree(py, flat, idx, |n| Ok(bl::collect_json_content(n)))
}

#[pyfunction]
fn baseline_block_text(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<PyObject> {
    let out = on_tree(py, flat, idx, bl::block_text)?;
    Ok(str_to_py(py, &out)?.unbind())
}

/// _spaced_text(element): (result, [(index, new text, new tail)]) for the edits it makes in place
#[pyfunction]
fn baseline_spaced_text(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<(PyObject, Vec<(usize, PyObject, PyObject)>)> {
    let (text, edits) = on_tree_indexed(py, flat, idx, |n, index| {
        let blocks: Vec<Node> = n.iter(rustfilatura::dom::Tags::Names(bl::BLOCK_ELEMS)).collect();
        let text = bl::spaced_text(n)?;
        let edits: Vec<(usize, Option<String>, Option<String>)> =
            blocks.iter().filter_map(|b| index.get(b).map(|i| (*i, b.text(), b.tail()))).collect();
        Ok((text, edits))
    })?;
    let mut out = Vec::with_capacity(edits.len());
    for (i, t, tl) in edits {
        out.push((i, opt_str_to_py(py, &t)?, opt_str_to_py(py, &tl)?));
    }
    Ok((str_to_py(py, &text)?.unbind(), out))
}

#[pyfunction]
fn baseline_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("_HTML_TAG_NAMES", PyTuple::new(py, ["value", bl::HTML_TAG_NAMES])?)?;
    d.set_item("_HTML_MARKUP", re_spec(py, &bl::HTML_MARKUP)?)?;
    d.set_item("_JSON_TEXT_KEYS", coll(py, "tuple", &bl::JSON_TEXT_KEYS)?)?;
    d.set_item("_DESCRIPTION_TYPES", coll(py, "tuple", &bl::DESCRIPTION_TYPES)?)?;
    d.set_item("_JSON_HOOKS", coll(py, "tuple", &bl::JSON_HOOKS)?)?;
    d.set_item("_JSON_HOOKS_RE", re_spec(py, &bl::JSON_HOOKS_RE)?)?;
    d.set_item("_MIN_CONTENT_LENGTH", PyTuple::new(py, [str_to_py(py, "value")?.unbind(), bl::MIN_CONTENT_LENGTH.into_pyobject(py)?.into_any().unbind()])?)?;
    d.set_item("_BLOCK_ELEMS", coll(py, "set", bl::BLOCK_ELEMS)?)?;
    Ok(d)
}

pub(crate) fn register_baseline(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(baseline_basic_cleaning_targets, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_walk_json, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_discourse_texts, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_render_text, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_build_body, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_attempt, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_collect_json_content, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_block_text, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_spaced_text, m)?)?;
    m.add_function(wrap_pyfunction!(baseline_constants, m)?)?;
    Ok(())
}

// --- syncing in-place changes back to lxml ----------------------------------------------------------

/// A flattened document built in the current arena: (root, node of each flattened index)
pub(crate) fn build_flat(_py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<(Node, Vec<Node>)> {
    crate::build_tree_arg(flat, idx)
}

/// (kind, parent entry, original index or -1, tag/target, attributes, text, tail)
pub(crate) type SyncEntry = (u8, isize, isize, Option<String>, Option<Vec<(String, String)>>, Option<String>, Option<String>);

/// Final state of the tree under `root`, in pre-order, each node identified by its index in the
/// flattened input (or -1 when created natively): `_convert.apply_sync` patches the caller's lxml
/// tree to it, keeping the identity of the surviving nodes.
pub(crate) fn sync_out(root: Node, index: &std::collections::HashMap<Node, usize>) -> Vec<SyncEntry> {
    let mut out: Vec<SyncEntry> = Vec::new();
    let mut stack: Vec<(Node, isize)> = vec![(root, -1)];
    while let Some((n, parent)) = stack.pop() {
        let orig = index.get(&n).map_or(-1, |i| *i as isize);
        let me = out.len() as isize;
        let entry: SyncEntry = if n.is_element() {
            (0, parent, orig, Some(n.tag().to_string()), Some(n.attrib_items()), n.text(), n.tail())
        } else if n.is_comment() {
            (2, parent, orig, None, None, n.text(), n.tail())
        } else if n.is_pi() {
            (3, parent, orig, Some(n.node_name()), None, n.text(), n.tail())
        } else {
            (4, parent, orig, Some(n.node_name()), None, None, n.tail())
        };
        out.push(entry);
        if n.is_element() {
            for c in n.children().into_iter().rev() {
                stack.push((c, me));
            }
        }
    }
    out
}

/// Position of each element-like node (element, comment, PI, entity) among them, in document
/// order: the index of the same node in `list(root.iter())` on the Python side.
fn index_of(nodes: &[Node]) -> std::collections::HashMap<Node, usize> {
    nodes.iter().filter(|n| !n.is_text_node()).enumerate().map(|(i, n)| (*n, i)).collect()
}

// --- core -------------------------------------------------------------------------------------------

use rustfilatura::core as co;

#[pyfunction]
fn core_yaml_scalar(py: Python<'_>, value: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    Ok(str_to_py(py, &co::yaml_scalar(&py_to_string(value)?))?.unbind())
}

#[pyfunction]
fn core_forum_thread_page(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize) -> PyResult<bool> {
    on_tree(py, flat, idx, |n| Ok(co::forum_thread_page(n)))
}

#[pyfunction]
#[pyo3(signature = (flat, idx, opts, url=None))]
fn core_prepare_tree(py: Python<'_>, flat: &Bound<'_, PyAny>, idx: usize, opts: &Bound<'_, PyDict>, url: Option<String>) -> PyResult<Vec<SyncEntry>> {
    let options = crate::opts_from(opts)?.build();
    // a new HTML tree: sent node by node (see _convert.tree_from_entries)
    on_tree(py, flat, idx, |n| co::prepare_tree(n, &options, url.as_deref()).map(|t| sync_out(t, &std::collections::HashMap::new())))
}

/// _extract_and_compare(cleaned_tree, tree, options) -> (body, text, cleaned_tree sync, tree sync)
#[pyfunction]
#[allow(clippy::type_complexity)]
fn core_extract_and_compare(
    py: Python<'_>,
    cleaned_flat: &Bound<'_, PyAny>,
    cleaned_idx: usize,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    opts: &Bound<'_, PyDict>,
) -> PyResult<(crate::TreeOut, PyObject, Vec<SyncEntry>, Vec<SyncEntry>)> {
    let options = crate::opts_from(opts)?.build();
    let _scope = ArenaScope::new();
    let (c, cnodes) = build_flat(py, cleaned_flat, cleaned_idx)?;
    let (t, tnodes) = build_flat(py, flat, idx)?;
    let (body, text) = co::extract_and_compare(c, t, &options).map_err(|e| to_py_err(py, e))?;
    Ok((crate::tree_out(body), str_to_py(py, &text)?.unbind(), sync_out(c, &index_of(&cnodes)), sync_out(t, &index_of(&tnodes))))
}

/// _recall_retry(esc_tree, r_options, url) -> (body, text, esc_tree sync)
#[pyfunction]
#[pyo3(signature = (flat, idx, opts, url=None))]
fn core_recall_retry(
    py: Python<'_>,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    opts: &Bound<'_, PyDict>,
    url: Option<String>,
) -> PyResult<(crate::TreeOut, PyObject, Vec<SyncEntry>)> {
    let options = crate::opts_from(opts)?.build();
    let _scope = ArenaScope::new();
    let (t, nodes) = build_flat(py, flat, idx)?;
    let (body, text) = co::recall_retry(t, &options, url.as_deref()).map_err(|e| to_py_err(py, e))?;
    Ok((crate::tree_out(body), str_to_py(py, &text)?.unbind(), sync_out(t, &index_of(&nodes))))
}

/// trafilatura_sequence(tree, options, url) -> (body, text, commentsbody, comments, tree sync)
#[pyfunction]
#[pyo3(signature = (flat, idx, opts, url=None))]
#[allow(clippy::type_complexity)]
fn core_trafilatura_sequence(
    py: Python<'_>,
    flat: &Bound<'_, PyAny>,
    idx: usize,
    opts: &Bound<'_, PyDict>,
    url: Option<String>,
) -> PyResult<(crate::TreeOut, PyObject, crate::TreeOut, PyObject, Vec<SyncEntry>)> {
    let options = crate::opts_from(opts)?.build();
    let _scope = ArenaScope::new();
    let (t, nodes) = build_flat(py, flat, idx)?;
    let (body, text, cbody, ctext) = co::trafilatura_sequence(t, &options, url.as_deref()).map_err(|e| to_py_err(py, e))?;
    Ok((
        crate::tree_out(body),
        str_to_py(py, &text)?.unbind(),
        crate::tree_out(cbody),
        str_to_py(py, &ctext)?.unbind(),
        sync_out(t, &index_of(&nodes)),
    ))
}

/// determine_returnstring(document, options): the document's metadata fields, its body and
/// commentsbody trees (flattened, or None); returns (string, body sync, commentsbody sync)
#[pyfunction]
#[pyo3(signature = (fields, body, commentsbody, opts))]
#[allow(clippy::type_complexity)]
fn core_determine_returnstring(
    py: Python<'_>,
    fields: &Bound<'_, PyDict>,
    body: Option<(Bound<'_, PyAny>, usize)>,
    commentsbody: Option<(Bound<'_, PyAny>, usize)>,
    opts: &Bound<'_, PyDict>,
) -> PyResult<(PyObject, Option<Vec<SyncEntry>>, Option<Vec<SyncEntry>>, Option<(Vec<SyncEntry>, Option<usize>, Option<usize>)>)> {
    let options = crate::opts_from(opts)?.build();
    let _scope = ArenaScope::new();
    let mut doc = rustfilatura::settings::Document::default();
    for (k, v) in fields.iter() {
        let k: String = k.extract()?;
        if v.is_none() {
            continue;
        }
        if k == "categories" || k == "tags" {
            let mut list = Vec::new();
            for item in v.try_iter()? {
                list.push(py_to_string(&item?)?);
            }
            if k == "categories" {
                doc.categories = Some(list);
            } else {
                doc.tags = Some(list);
            }
            continue;
        }
        if !v.is_instance_of::<pyo3::types::PyString>() {
            return Err(PyTypeError::new_err(format!("Document.{} must be a string", k)));
        }
        let s = py_to_string(&v)?;
        let slot = match k.as_str() {
            "title" => &mut doc.title,
            "author" => &mut doc.author,
            "url" => &mut doc.url,
            "hostname" => &mut doc.hostname,
            "description" => &mut doc.description,
            "sitename" => &mut doc.sitename,
            "date" => &mut doc.date,
            "fingerprint" => &mut doc.fingerprint,
            "id" => &mut doc.id,
            "license" => &mut doc.license,
            "comments" => &mut doc.comments,
            "raw_text" => &mut doc.raw_text,
            "text" => &mut doc.text,
            "language" => &mut doc.language,
            "image" => &mut doc.image,
            "pagetype" => &mut doc.pagetype,
            "filedate" => &mut doc.filedate,
            _ => continue,
        };
        *slot = Some(s);
    }
    let mut built: Vec<Option<(Node, Vec<Node>)>> = Vec::new();
    for t in [&body, &commentsbody] {
        built.push(match t {
            None => None,
            Some((flat, idx)) => Some(build_flat(py, flat, *idx)?),
        });
    }
    doc.body = built[0].as_ref().map(|(n, _)| *n);
    doc.commentsbody = built[1].as_ref().map(|(n, _)| *n);
    let (out, output_tree) = co::determine_returnstring_tree(&mut doc, &options).map_err(|e| to_py_err(py, e))?;
    let syncs: Vec<Option<Vec<SyncEntry>>> = built.iter().map(|b| b.as_ref().map(|(n, nodes)| sync_out(*n, &index_of(nodes)))).collect();
    // the XML/TEI output tree, with the positions (in iter() order) of the body and comments
    // moved into it: the caller's objects take their places, as in trafilatura
    // (as node entries: the TEI root's xmlns is a plain attribute, as trafilatura sets it)
    let output = output_tree.map(|t| {
        let all: Vec<Node> = t.iter(rustfilatura::dom::Tags::Any).collect();
        let pos = |n: Option<Node>| n.and_then(|n| all.iter().position(|m| *m == n));
        (sync_out(t, &index_of(&[])), pos(doc.body), pos(doc.commentsbody))
    });
    Ok((str_to_py(py, &out)?.unbind(), syncs[0].clone(), syncs[1].clone(), output))
}

#[pyfunction]
fn core_constants(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("ESCALATION_MAX_LENGTH", ("value", co::ESCALATION_MAX_LENGTH))?;
    d.set_item("ESCALATION_PAGE_SHARE", ("value", co::ESCALATION_PAGE_SHARE))?;
    d.set_item("ESCALATION_ACCEPT_RATIO", ("value", co::ESCALATION_ACCEPT_RATIO))?;
    d.set_item("ESCALATION_JUSTEXT_RATIO", ("value", co::ESCALATION_JUSTEXT_RATIO))?;
    d.set_item("_YAML_RESERVED", coll(py, "frozenset", co::YAML_RESERVED)?)?;
    d.set_item("_DISCUSSION_FORUM_POSTING_RE", re_spec(py, &co::DISCUSSION_FORUM_POSTING_RE)?)?;
    d.set_item("TXT_FORMATS", coll(py, "set", co::TXT_FORMATS)?)?;
    Ok(d)
}

pub(crate) fn register_core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(core_yaml_scalar, m)?)?;
    m.add_function(wrap_pyfunction!(core_forum_thread_page, m)?)?;
    m.add_function(wrap_pyfunction!(core_prepare_tree, m)?)?;
    m.add_function(wrap_pyfunction!(core_extract_and_compare, m)?)?;
    m.add_function(wrap_pyfunction!(core_recall_retry, m)?)?;
    m.add_function(wrap_pyfunction!(core_trafilatura_sequence, m)?)?;
    m.add_function(wrap_pyfunction!(core_determine_returnstring, m)?)?;
    m.add_function(wrap_pyfunction!(core_constants, m)?)?;
    Ok(())
}
