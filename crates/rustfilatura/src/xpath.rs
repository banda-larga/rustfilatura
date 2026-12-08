//! XPath evaluation with lxml semantics: libxml2 evaluates the expression, the
//! EXSLT `re:test()` extension function uses Python `re` semantics like lxml's.

use crate::dom::{init, Node};
use crate::errors::{Error, ErrorKind, Result};
use crate::pyre;
use libc::{c_int, c_void};
use libxml2_sys as x;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::ptr;

pub const REGEXP_NS: &str = "http://exslt.org/regular-expressions";

/// One item of a node-set result, as lxml unwraps it.
#[derive(Clone, Debug)]
pub enum XItem {
    /// element, comment, PI
    Node(Node),
    /// attribute value or text node content ("smart string")
    Str(String),
}

#[derive(Clone, Debug)]
pub enum XValue {
    NodeSet(Vec<XItem>),
    Bool(bool),
    Number(f64),
    Str(String),
}

impl XValue {
    /// element results only (lxml returns elements for element nodes)
    pub fn nodes(self) -> Vec<Node> {
        match self {
            XValue::NodeSet(v) => v
                .into_iter()
                .filter_map(|i| match i {
                    XItem::Node(n) => Some(n),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    pub fn strings(self) -> Vec<String> {
        match self {
            XValue::NodeSet(v) => v
                .into_iter()
                .filter_map(|i| match i {
                    XItem::Str(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    pub fn items(self) -> Vec<XItem> {
        match self {
            XValue::NodeSet(v) => v,
            _ => Vec::new(),
        }
    }
    /// Python truthiness of the result
    pub fn truthy(&self) -> bool {
        match self {
            XValue::NodeSet(v) => !v.is_empty(),
            XValue::Bool(b) => *b,
            XValue::Number(f) => *f != 0.0,
            XValue::Str(s) => !s.is_empty(),
        }
    }
}

// ---------------------------------------------------------------------------
// re:test
// ---------------------------------------------------------------------------

struct CallbackState {
    error: Option<Error>,
}

thread_local! {
    static CB_STATE: RefCell<CallbackState> = const { RefCell::new(CallbackState { error: None }) };
    static RE_CACHE: RefCell<HashMap<(String, bool), std::rc::Rc<pyre::Regex>>> = RefCell::new(HashMap::new());
}

/// Python `str(float)` (repr) for XPath numbers passed to re functions
fn py_float_str(f: f64) -> String {
    crate::pyfmt::float_repr(f)
}

/// lxml `_ExsltRegExp._make_string` on an unwrapped XPath object
unsafe fn make_string(obj: *mut x::xmlXPathObject) -> Option<String> {
    if obj.is_null() {
        return Some(String::new());
    }
    let o = &*obj;
    match o.type_ {
        x::XPATH_NODESET => {
            let ns = o.nodesetval;
            if ns.is_null() || (*ns).nodeNr == 0 {
                return Some(String::new());
            }
            let first = *(*ns).nodeTab;
            if (*first).type_ == x::XML_NAMESPACE_DECL {
                // tuple (prefix, href) -> unicode(tuple); not used by trafilatura
                return Some(String::new());
            }
            let c = x::xmlNodeGetContent(first);
            if c.is_null() {
                return Some(String::new());
            }
            let s = CStr::from_ptr(c as *const libc::c_char).to_string_lossy().into_owned();
            x::trs_free(c as *mut c_void);
            Some(s)
        }
        x::XPATH_STRING => {
            if o.stringval.is_null() {
                Some(String::new())
            } else {
                Some(CStr::from_ptr(o.stringval as *const libc::c_char).to_string_lossy().into_owned())
            }
        }
        x::XPATH_BOOLEAN => Some(if o.boolval != 0 { "True".into() } else { "False".into() }),
        x::XPATH_NUMBER => Some(py_float_str(o.floatval)),
        _ => None,
    }
}

fn compile_cached(rexp: &str, ignore_case: bool) -> Result<std::rc::Rc<pyre::Regex>> {
    RE_CACHE.with(|c| {
        let key = (rexp.to_string(), ignore_case);
        if let Some(r) = c.borrow().get(&key) {
            return Ok(r.clone());
        }
        let r = std::rc::Rc::new(pyre::Regex::with_flags(rexp, if ignore_case { pyre::I } else { 0 })?);
        c.borrow_mut().insert(key, r.clone());
        Ok(r)
    })
}

unsafe extern "C" fn re_test(ctxt: *mut x::xmlXPathParserContext, nargs: c_int) {
    if !(2..=3).contains(&nargs) {
        x::trs_xpath_set_error(ctxt, x::XPATH_INVALID_ARITY);
        return;
    }
    // pop in reverse order
    let mut args: Vec<*mut x::xmlXPathObject> = Vec::with_capacity(nargs as usize);
    for _ in 0..nargs {
        args.push(x::xmlXPathValuePop(ctxt));
    }
    args.reverse();
    let s = make_string(args[0]);
    let rexp = make_string(args[1]);
    let flags = if nargs == 3 { make_string(args[2]) } else { Some(String::new()) };
    for a in args {
        if !a.is_null() {
            x::xmlXPathFreeObject(a);
        }
    }
    let (s, rexp, flags) = match (s, rexp, flags) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => {
            x::trs_xpath_set_error(ctxt, x::XPATH_INVALID_TYPE);
            return;
        }
    };
    let result = match compile_cached(&rexp, flags.contains('i')) {
        Ok(re) => re.is_match(&s),
        Err(e) => {
            CB_STATE.with(|st| st.borrow_mut().error = Some(e));
            x::trs_xpath_set_error(ctxt, x::XPATH_INVALID_ARITY);
            return;
        }
    };
    x::xmlXPathValuePush(ctxt, x::xmlXPathNewBoolean(result as c_int));
}

unsafe fn register_functions(ctxt: *mut x::xmlXPathContext, namespaces: &[(&str, &str)]) {
    let ns_uri = CString::new(REGEXP_NS).unwrap();
    x::xmlXPathRegisterFuncNS(ctxt, b"test\0".as_ptr(), ns_uri.as_ptr() as *const u8, Some(re_test));
    for (prefix, uri) in namespaces {
        let p = CString::new(*prefix).unwrap();
        let u = CString::new(*uri).unwrap();
        x::xmlXPathRegisterNs(ctxt, p.as_ptr() as *const u8, u.as_ptr() as *const u8);
    }
}

// ---------------------------------------------------------------------------
// result conversion (lxml _unwrapXPathObject)
// ---------------------------------------------------------------------------

unsafe fn unwrap_object(obj: *mut x::xmlXPathObject) -> Result<XValue> {
    let o = &*obj;
    Ok(match o.type_ {
        x::XPATH_NODESET => {
            let mut v = Vec::new();
            let ns = o.nodesetval;
            if !ns.is_null() {
                for i in 0..(*ns).nodeNr {
                    let n = *(*ns).nodeTab.offset(i as isize);
                    let t = (*n).type_;
                    if t == x::XML_ELEMENT_NODE || t == x::XML_COMMENT_NODE || t == x::XML_PI_NODE
                        || t == x::XML_ENTITY_REF_NODE
                    {
                        v.push(XItem::Node(Node::from_ptr(n).unwrap()));
                    } else if t == x::XML_TEXT_NODE || t == x::XML_CDATA_SECTION_NODE || t == x::XML_ATTRIBUTE_NODE {
                        let c = if t == x::XML_ATTRIBUTE_NODE {
                            let p = x::xmlNodeGetContent(n);
                            let s = if p.is_null() {
                                String::new()
                            } else {
                                CStr::from_ptr(p as *const libc::c_char).to_string_lossy().into_owned()
                            };
                            if !p.is_null() {
                                x::trs_free(p as *mut c_void);
                            }
                            s
                        } else if (*n).content.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr((*n).content as *const libc::c_char).to_string_lossy().into_owned()
                        };
                        v.push(XItem::Str(c));
                    } else if t == x::XML_DOCUMENT_NODE || t == x::XML_HTML_DOCUMENT_NODE {
                        // lxml: document nodes are skipped? it raises for unknown types; keep root
                        if let Some(r) = Node::from_ptr(x::xmlDocGetRootElement(n as *mut x::xmlDoc)) {
                            v.push(XItem::Node(r));
                        }
                    }
                }
            }
            XValue::NodeSet(v)
        }
        x::XPATH_BOOLEAN => XValue::Bool(o.boolval != 0),
        x::XPATH_NUMBER => XValue::Number(o.floatval),
        x::XPATH_STRING => XValue::Str(if o.stringval.is_null() {
            String::new()
        } else {
            CStr::from_ptr(o.stringval as *const libc::c_char).to_string_lossy().into_owned()
        }),
        _ => return Err(Error::xpath("Unknown xpath result")),
    })
}

// ---------------------------------------------------------------------------
// compiled XPath (lxml.etree.XPath)
// ---------------------------------------------------------------------------

struct Compiled {
    ctxt: *mut x::xmlXPathContext,
    comp: *mut x::xmlXPathCompExpr,
}

thread_local! {
    static COMPILED: RefCell<HashMap<usize, Compiled>> = RefCell::new(HashMap::new());
    static EVAL_CTXT: RefCell<Option<usize>> = const { RefCell::new(None) };
}

/// A compiled XPath expression (`lxml.etree.XPath`). Thread-local compiled state.
pub struct XPath {
    pub expr: String,
    namespaces: Vec<(&'static str, &'static str)>,
    id: usize,
    fast: std::sync::OnceLock<Option<crate::fastxpath::Compiled>>,
}

/// RUSTFILATURA_XPATH_CHECK=1: evaluate with both engines and compare results
pub fn check_mode() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("RUSTFILATURA_XPATH_CHECK").map_or(false, |v| v == "1"))
}

/// RUSTFILATURA_XPATH_LIBXML=1: always use libxml2 (reference engine)
pub fn libxml_only() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("RUSTFILATURA_XPATH_LIBXML").map_or(false, |v| v == "1"))
}

fn same_result(a: &Result<XValue>, b: &Result<XValue>) -> bool {
    match (a, b) {
        (Ok(XValue::NodeSet(x)), Ok(XValue::NodeSet(y))) => {
            x.len() == y.len()
                && x.iter().zip(y.iter()).all(|(p, q)| match (p, q) {
                    (XItem::Node(m), XItem::Node(n)) => m == n,
                    (XItem::Str(m), XItem::Str(n)) => m == n,
                    _ => false,
                })
        }
        (Ok(XValue::Bool(x)), Ok(XValue::Bool(y))) => x == y,
        (Ok(XValue::Number(x)), Ok(XValue::Number(y))) => x == y || (x.is_nan() && y.is_nan()),
        (Ok(XValue::Str(x)), Ok(XValue::Str(y))) => x == y,
        (Err(_), Err(_)) => true,
        _ => false,
    }
}

static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

impl XPath {
    pub fn new(expr: &str) -> XPath {
        Self::with_ns(expr, &[])
    }

    /// `XPath(expr, namespaces={"re": REGEXP_NS})`
    pub fn re(expr: &str) -> XPath {
        Self::with_ns(expr, &[("re", REGEXP_NS)])
    }

    pub fn with_ns(expr: &str, namespaces: &[(&'static str, &'static str)]) -> XPath {
        XPath {
            expr: expr.to_string(),
            namespaces: namespaces.to_vec(),
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            fast: std::sync::OnceLock::new(),
        }
    }

    fn fast(&self) -> Option<&crate::fastxpath::Compiled> {
        if libxml_only() {
            return None;
        }
        self.fast.get_or_init(|| crate::fastxpath::compile(&self.expr, &self.namespaces)).as_ref()
    }

    /// Check that the expression compiles (lxml raises XPathSyntaxError in the constructor).
    pub fn compile_check(&self) -> Result<()> {
        init();
        // the compiled expression and its context are cached across extractions
        crate::xmlalloc::outside_arena(|| COMPILED.with(|c| self.ensure(&mut c.borrow_mut()).map(|_| ())))
    }

    fn ensure<'a>(&self, map: &'a mut HashMap<usize, Compiled>) -> Result<&'a Compiled> {
        if !map.contains_key(&self.id) {
            unsafe {
                let ctxt = x::xmlXPathNewContext(ptr::null_mut());
                register_functions(ctxt, &self.namespaces);
                let e = CString::new(self.expr.as_str()).map_err(|_| Error::xpath("Invalid expression"))?;
                let comp = x::xmlXPathCtxtCompile(ctxt, e.as_ptr() as *const u8);
                if comp.is_null() {
                    x::xmlXPathFreeContext(ctxt);
                    return Err(Error::new(ErrorKind::XPath, format!("Invalid expression: {}", self.expr)));
                }
                map.insert(self.id, Compiled { ctxt, comp });
            }
        }
        Ok(map.get(&self.id).unwrap())
    }

    /// `xpath(element)`
    pub fn eval(&self, node: Node) -> Result<XValue> {
        if profile_mode() {
            let t = std::time::Instant::now();
            let r = self.eval_inner(node);
            profile_add(&self.expr, t.elapsed());
            return r;
        }
        self.eval_inner(node)
    }

    fn eval_inner(&self, node: Node) -> Result<XValue> {
        if let Some(c) = self.fast() {
            let r = crate::fastxpath::evaluate(c, node);
            if check_mode() {
                let reference = self.eval_libxml(node);
                if !same_result(&r, &reference) {
                    panic!("XPATH MISMATCH for {:?}\nfast: {:?}\nlibxml2: {:?}", self.expr, r, reference);
                }
            }
            return r;
        }
        self.eval_libxml(node)
    }

    pub fn eval_libxml(&self, node: Node) -> Result<XValue> {
        init();
        // cached compiled expression/context (and its object cache) must not live in the region
        crate::xmlalloc::outside_arena(|| COMPILED.with(|c| {
            let mut map = c.borrow_mut();
            let comp = self.ensure(&mut map)?;
            unsafe {
                x::trs_xpath_ctxt_set_node(comp.ctxt, node.doc_ptr(), node.ptr());
                CB_STATE.with(|s| s.borrow_mut().error = None);
                let obj = x::xmlXPathCompiledEval(comp.comp, comp.ctxt);
                x::trs_xpath_ctxt_set_node(comp.ctxt, ptr::null_mut(), ptr::null_mut());
                finish(obj)
            }
        }))
    }

    /// `bool(xpath(element))`
    pub fn truthy(&self, node: Node) -> Result<bool> {
        if let Some(c) = self.fast() {
            if !check_mode() {
                return crate::fastxpath::evaluate_bool(c, node);
            }
        }
        Ok(self.eval(node)?.truthy())
    }

    /// element results of `xpath(element)`
    pub fn nodes(&self, node: Node) -> Result<Vec<Node>> {
        Ok(self.eval(node)?.nodes())
    }
}

unsafe fn finish(obj: *mut x::xmlXPathObject) -> Result<XValue> {
    if let Some(e) = CB_STATE.with(|s| s.borrow_mut().error.take()) {
        if !obj.is_null() {
            x::xmlXPathFreeObject(obj);
        }
        return Err(e);
    }
    if obj.is_null() {
        return Err(Error::xpath("Error in xpath expression"));
    }
    let r = unwrap_object(obj);
    x::xmlXPathFreeObject(obj);
    r
}

thread_local! {
    static ELEM_XPATHS: RefCell<HashMap<String, Option<std::rc::Rc<crate::fastxpath::Compiled>>>> = RefCell::new(HashMap::new());
}

/// `elem.xpath(expr, namespaces=...)` (XPathElementEvaluator: xmlXPathEvalExpression)
pub fn xpath_eval_ns(node: Node, expr: &str, namespaces: &[(&str, &str)]) -> Result<XValue> {
    if namespaces.is_empty() && !libxml_only() {
        let c = ELEM_XPATHS.with(|m| {
            let mut m = m.borrow_mut();
            if let Some(c) = m.get(expr) {
                return c.clone();
            }
            let c = crate::fastxpath::compile(expr, &[]).map(std::rc::Rc::new);
            m.insert(expr.to_string(), c.clone());
            c
        });
        if let Some(c) = c {
            let r = crate::fastxpath::evaluate(&c, node);
            if check_mode() {
                let reference = xpath_eval_libxml(node, expr, namespaces);
                if !same_result(&r, &reference) {
                    panic!("XPATH MISMATCH for {:?}\nfast: {:?}\nlibxml2: {:?}", expr, r, reference);
                }
            }
            return r;
        }
    }
    xpath_eval_libxml(node, expr, namespaces)
}

pub fn xpath_eval_libxml(node: Node, expr: &str, namespaces: &[(&str, &str)]) -> Result<XValue> {
    init();
    unsafe {
        let ctxt = x::xmlXPathNewContext(node.doc_ptr());
        register_functions(ctxt, namespaces);
        x::trs_xpath_ctxt_set_node(ctxt, node.doc_ptr(), node.ptr());
        let e = CString::new(expr).map_err(|_| Error::xpath("Invalid expression"))?;
        CB_STATE.with(|s| s.borrow_mut().error = None);
        let obj = x::xmlXPathEvalExpression(e.as_ptr() as *const u8, ctxt);
        x::xmlXPathFreeContext(ctxt);
        finish(obj)
    }
}

pub fn xpath_eval(node: Node, expr: &str) -> Result<XValue> {
    xpath_eval_ns(node, expr, &[])
}

/// element results of `elem.xpath(expr)`
pub fn xpath_nodes(node: Node, expr: &str) -> Result<Vec<Node>> {
    Ok(xpath_eval(node, expr)?.nodes())
}


// --- optional profiling (RUSTFILATURA_XPATH_PROFILE=1): time per expression, printed at exit
fn profile_mode() -> bool {
    static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *P.get_or_init(|| std::env::var_os("RUSTFILATURA_XPATH_PROFILE").is_some())
}

static PROFILE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, (u64, std::time::Duration)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn profile_add(expr: &str, d: std::time::Duration) {
    let mut m = PROFILE.lock().unwrap();
    let e = m.entry(expr.to_string()).or_insert((0, std::time::Duration::ZERO));
    e.0 += 1;
    e.1 += d;
}

/// print the XPath profile (most expensive first)
pub fn profile_report() {
    if !profile_mode() {
        return;
    }
    let m = PROFILE.lock().unwrap();
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
    for (expr, (n, d)) in v.iter().take(25) {
        let short: String = expr.chars().take(150).collect();
        eprintln!("{:8.1}ms {:7} {}", d.as_secs_f64() * 1000.0, n, short);
    }
}
