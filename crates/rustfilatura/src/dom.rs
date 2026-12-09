//! lxml-compatible element API implemented directly on libxml2 nodes.
//!
//! Every function mirrors the corresponding lxml 6.2.1 code path (apihelpers.pxi,
//! etree.pyx, cleanup.pxi, serializer.pxi) and calls the same libxml2 functions,
//! so that the resulting trees are identical to what trafilatura gets from lxml.

use crate::errors::{Error, Result};
use libc::{c_char, c_int, c_void};
use libxml2_sys as x;
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::ptr;
use std::rc::Rc;
use std::sync::Once;

static INIT: Once = Once::new();

#[cfg(feature = "mimalloc")]
pub fn init() {
    INIT.call_once(|| unsafe {
        crate::xmlalloc::init_mode_from_env();
        CHECK_SKIP_ON.store(std::env::var_os("RUSTFILATURA_CHECK_SKIP").is_some(), std::sync::atomic::Ordering::Relaxed);
        // libxml2 allocations through xmlalloc (installed before any libxml2 allocation)
        x::xmlMemSetup(
            Some(crate::xmlalloc::x_free),
            Some(crate::xmlalloc::x_malloc),
            Some(crate::xmlalloc::x_realloc),
            Some(crate::xmlalloc::x_strdup),
        );
        x::trs_set_region_check(Some(crate::xmlalloc::region_check));
        x::trs_init()
    });
    thread_local! {
        static THREAD_INIT: () = unsafe { x::trs_thread_init() };
    }
    THREAD_INIT.with(|_| {});
}

// ---------------------------------------------------------------------------
// Arena: owns all documents (and detached nodes) of one extraction
// ---------------------------------------------------------------------------

pub struct Arena {
    /// libxml2 memory comes from the thread's bump region (fast mode): nothing is freed
    /// individually, the region is reset when the outermost scope ends
    bump: bool,
    dict: *mut x::xmlDict,
    docs: RefCell<Vec<*mut x::xmlDoc>>,
    orphans: RefCell<Vec<*mut x::xmlNode>>,
}

impl Arena {
    fn new() -> Self {
        // libxml2's per-thread state is set up by init(), before the scope starts, so that it
        // never lives in the bump region
        init();
        let bump = crate::xmlalloc::enter_scope();
        let dict = unsafe { x::xmlDictCreate() };
        // Tags::may_match_in relies on every element name being present in the document's
        // dictionary. The HTML parser looks up every tag it reads in it, but creates the
        // elements it implies (htmlCheckImplied) from C literals: intern those names too.
        unsafe {
            for name in [&b"html"[..], b"head", b"body"] {
                x::xmlDictLookup(dict, name.as_ptr(), name.len() as c_int);
            }
        }
        Arena { bump, dict, docs: RefCell::new(Vec::new()), orphans: RefCell::new(Vec::new()) }
    }

    pub fn dict(&self) -> *mut x::xmlDict {
        self.dict
    }

    fn register_doc(&self, doc: *mut x::xmlDoc) {
        self.docs.borrow_mut().push(doc);
    }

    fn adopt_dict(&self, doc: *mut x::xmlDoc) {
        unsafe {
            let d = &mut *doc;
            if d.dict != self.dict {
                if !d.dict.is_null() {
                    x::xmlDictFree(d.dict);
                }
                d.dict = self.dict;
                x::xmlDictReference(self.dict);
            }
        }
    }

    fn register_orphan(&self, node: *mut x::xmlNode) {
        self.orphans.borrow_mut().push(node);
    }
}

/// Pointers owned by a finished arena (raw addresses, so the job is Send)
struct FreeJob {
    orphans: Vec<usize>,
    docs: Vec<usize>,
    dict: usize,
}

unsafe fn free_job(job: FreeJob) {
    let mut orphans = job.orphans;
    orphans.sort_unstable();
    orphans.dedup();
    // free detached subtrees first (they reference the dict of their docs)
    for &n in orphans.iter() {
        let n = n as *mut x::xmlNode;
        if (*n).parent.is_null() {
            let doc = (*n).doc;
            // a node set as document root has parent == doc, never NULL
            if doc.is_null() || (*doc).children != n {
                x::xmlFreeNode(n);
            }
        }
    }
    for &d in job.docs.iter() {
        x::xmlFreeDoc(d as *mut x::xmlDoc);
    }
    x::xmlDictFree(job.dict as *mut x::xmlDict);
}

/// Background thread freeing finished arenas (bounded queue; producers free inline when
/// it is full). Disabled with RUSTFILATURA_SYNC_FREE=1.
fn freer() -> Option<&'static std::sync::mpsc::SyncSender<FreeJob>> {
    static FREER: std::sync::OnceLock<Option<std::sync::mpsc::SyncSender<FreeJob>>> = std::sync::OnceLock::new();
    FREER
        .get_or_init(|| {
            if std::env::var_os("RUSTFILATURA_SYNC_FREE").is_some() {
                return None;
            }
            let (tx, rx) = std::sync::mpsc::sync_channel::<FreeJob>(4);
            std::thread::Builder::new()
                .name("rustfilatura-free".into())
                .spawn(move || {
                    init();
                    while let Ok(job) = rx.recv() {
                        unsafe { free_job(job) };
                    }
                })
                .ok()?;
            Some(tx)
        })
        .as_ref()
}

impl Drop for Arena {
    fn drop(&mut self) {
        if !self.bump {
            let job = FreeJob {
                orphans: std::mem::take(&mut *self.orphans.borrow_mut()).into_iter().map(|p| p as usize).collect(),
                docs: std::mem::take(&mut *self.docs.borrow_mut()).into_iter().map(|p| p as usize).collect(),
                dict: self.dict as usize,
            };
            let job = match freer() {
                Some(tx) => match tx.try_send(job) {
                    Ok(()) => None,
                    Err(std::sync::mpsc::TrySendError::Full(j)) | Err(std::sync::mpsc::TrySendError::Disconnected(j)) => Some(j),
                },
                None => Some(job),
            };
            if let Some(job) = job {
                unsafe { free_job(job) };
            }
        }
        // the outermost bump scope resets the region here: every tree of the extraction goes at once
        crate::xmlalloc::leave_scope();
    }
}

thread_local! {
    static ARENAS: RefCell<Vec<Rc<Arena>>> = const { RefCell::new(Vec::new()) };
}

/// RAII scope: all nodes created while it is alive live until it is dropped.
pub struct ArenaScope {
    _arena: Rc<Arena>,
}

impl ArenaScope {
    pub fn new() -> Self {
        let arena = Rc::new(Arena::new());
        ARENAS.with(|a| a.borrow_mut().push(arena.clone()));
        ArenaScope { _arena: arena }
    }
}

impl Default for ArenaScope {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ArenaScope {
    fn drop(&mut self) {
        ARENAS.with(|a| {
            a.borrow_mut().pop();
        });
    }
}

pub fn with_arena<R>(f: impl FnOnce(&Arena) -> R) -> R {
    ARENAS.with(|a| {
        let a = a.borrow();
        let arena = a.last().expect("no active ArenaScope");
        f(arena)
    })
}

static CHECK_COPY: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("RUSTFILATURA_CHECK_COPY").is_some());

/// Position in the current arena's allocation log (see `release_since`).
#[derive(Clone, Copy, Debug)]
pub struct ArenaMark {
    docs: usize,
    orphans: usize,
}

/// Current position of the arena's document and detached-node logs.
pub fn arena_mark() -> ArenaMark {
    with_arena(|a| ArenaMark { docs: a.docs.borrow().len(), orphans: a.orphans.borrow().len() })
}

/// Free now, instead of at the end of the extraction, the documents created since `mark`
/// except the ones holding a node of `keep`, together with their detached nodes.
///
/// Contract: no `Node` handle into a released document is used afterwards. Nodes that were
/// moved into a kept document belong to that document (moves re-home the whole subtree), so
/// they are not affected. This mirrors Python freeing intermediate trees once unreferenced.
pub fn release_since(mark: ArenaMark, keep: &[Node]) {
    with_arena(|a| unsafe {
        if a.bump {
            // fast mode: frees are no-ops, the region is reset at the end of the extraction
            return;
        }
        let kept: Vec<*mut x::xmlDoc> = keep.iter().map(|n| (*n.0).doc).collect();
        let mut docs = a.docs.borrow_mut();
        let released: Vec<*mut x::xmlDoc> = docs[mark.docs..].iter().copied().filter(|d| !kept.contains(d)).collect();
        if released.is_empty() {
            return;
        }
        docs.retain(|d| !released.contains(d));
        // detached nodes of the released documents (re-attached ones have a parent and stay)
        let mut orphans = a.orphans.borrow_mut();
        let mut i = mark.orphans.min(orphans.len());
        let mut freed: Vec<*mut x::xmlNode> = Vec::new();
        while i < orphans.len() {
            let n = orphans[i];
            if (*n).parent.is_null() && released.contains(&(*n).doc) && (*(*n).doc).children != n {
                if !freed.contains(&n) {
                    freed.push(n);
                }
                orphans.swap_remove(i);
            } else {
                i += 1;
            }
        }
        for n in freed {
            x::xmlFreeNode(n);
        }
        for d in released {
            x::xmlFreeDoc(d);
        }
    })
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn is_element_like(n: *mut x::xmlNode) -> bool {
    let t = (*n).type_;
    t == x::XML_ELEMENT_NODE || t == x::XML_COMMENT_NODE || t == x::XML_ENTITY_REF_NODE || t == x::XML_PI_NODE
}

#[inline]
unsafe fn is_element_or_xinclude(n: *mut x::xmlNode) -> bool {
    is_element_like(n) || (*n).type_ == x::XML_XINCLUDE_START || (*n).type_ == x::XML_XINCLUDE_END
}

#[inline]
unsafe fn text_node_or_skip(mut n: *mut x::xmlNode) -> *mut x::xmlNode {
    while !n.is_null() {
        let t = (*n).type_;
        if t == x::XML_TEXT_NODE || t == x::XML_CDATA_SECTION_NODE {
            return n;
        } else if t == x::XML_XINCLUDE_START || t == x::XML_XINCLUDE_END {
            n = (*n).next;
        } else {
            return ptr::null_mut();
        }
    }
    ptr::null_mut()
}

#[inline]
unsafe fn next_element(n: *mut x::xmlNode) -> *mut x::xmlNode {
    if n.is_null() {
        return n;
    }
    let mut c = (*n).next;
    while !c.is_null() {
        if is_element_like(c) {
            return c;
        }
        c = (*c).next;
    }
    ptr::null_mut()
}

#[inline]
unsafe fn previous_element(n: *mut x::xmlNode) -> *mut x::xmlNode {
    if n.is_null() {
        return n;
    }
    let mut c = (*n).prev;
    while !c.is_null() {
        if is_element_like(c) {
            return c;
        }
        c = (*c).prev;
    }
    ptr::null_mut()
}

#[inline]
unsafe fn parent_element(n: *mut x::xmlNode) -> *mut x::xmlNode {
    if n.is_null() || !is_element_like(n) {
        return ptr::null_mut();
    }
    let p = (*n).parent;
    if p.is_null() || !is_element_like(p) {
        return ptr::null_mut();
    }
    p
}

unsafe fn find_child_forwards(n: *mut x::xmlNode, index: usize) -> *mut x::xmlNode {
    let mut c = (*n).children;
    let mut i = 0usize;
    while !c.is_null() {
        if is_element_like(c) {
            if i == index {
                return c;
            }
            i += 1;
        }
        c = (*c).next;
    }
    ptr::null_mut()
}

unsafe fn find_child_backwards(n: *mut x::xmlNode, index: usize) -> *mut x::xmlNode {
    let mut c = (*n).last;
    let mut i = 0usize;
    while !c.is_null() {
        if is_element_like(c) {
            if i == index {
                return c;
            }
            i += 1;
        }
        c = (*c).prev;
    }
    ptr::null_mut()
}

unsafe fn is_ancestor_or_same(anc: *mut x::xmlNode, mut n: *mut x::xmlNode) -> bool {
    while !n.is_null() {
        if n == anc {
            return true;
        }
        n = (*n).parent;
    }
    false
}

unsafe fn cstr_to_string(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p as *const c_char);
    match s.to_str() {
        Ok(v) => v.to_owned(),
        Err(_) => String::from_utf8_lossy(s.to_bytes()).into_owned(),
    }
}

/// NUL-terminated `p` equals `s`, without strlen: stops at the first differing byte
#[inline]
unsafe fn cstr_eq(p: *const u8, s: &str) -> bool {
    if p.is_null() {
        return false;
    }
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if *p.add(i) != c {
            return false;
        }
    }
    *p.add(b.len()) == 0
}

unsafe fn take_xml_string(p: *mut u8) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = cstr_to_string(p);
    x::trs_free(p as *mut c_void);
    Some(s)
}

/// lxml `_is_valid_xml_utf8`
pub fn is_valid_xml_str(s: &str) -> bool {
    for c in s.chars() {
        let u = c as u32;
        if u < 0x20 {
            if !(u == 0x9 || u == 0xa || u == 0xd) {
                return false;
            }
        } else if u == 0xfffe || u == 0xffff {
            return false;
        }
    }
    true
}

/// lxml's `_utf8(s)` on a str with lone surrogates (carried as private-use characters): the
/// UTF-8 encoding fails first, with the run of consecutive surrogates
fn check_surrogates(s: &str) -> Result<()> {
    if !s.chars().any(crate::json::is_surrogate_char) {
        return Ok(());
    }
    let chars: Vec<char> = s.chars().collect();
    let start = chars.iter().position(|c| crate::json::is_surrogate_char(*c)).unwrap();
    let mut end = start;
    while end < chars.len() && crate::json::is_surrogate_char(chars[end]) {
        end += 1;
    }
    Err(Error::new(crate::errors::ErrorKind::UnicodeEncode, format!("{}\0{}\0{}", start, end, s)))
}

/// lxml's checks on a string set as text, tail or attribute value: encodable, XML compatible
pub fn check_xml_str(s: &str) -> Result<()> {
    check_surrogates(s)?;
    if !is_valid_xml_str(s) {
        return Err(Error::value(
            "All strings must be XML compatible: Unicode or ASCII, no NULL bytes or control characters",
        ));
    }
    Ok(())
}

fn utf8_cstring(s: &str) -> Result<CString> {
    check_surrogates(s)?;
    if !is_valid_xml_str(s) {
        return Err(Error::value(
            "All strings must be XML compatible: Unicode or ASCII, no NULL bytes or control characters",
        ));
    }
    // NUL is rejected above
    Ok(CString::new(s).unwrap())
}

/// lxml `_getNsTag` (only the parts relevant for plain names)
fn split_ns_tag(tag: &str) -> Result<(Option<&str>, &str)> {
    if let Some(rest) = tag.strip_prefix('{') {
        match rest.find('}') {
            None => Err(Error::value("Invalid tag name")),
            Some(end) => {
                let ns = &rest[..end];
                let name = &rest[end + 1..];
                if name.is_empty() {
                    return Err(Error::value("Empty tag name"));
                }
                Ok((if ns.is_empty() { None } else { Some(ns) }, name))
            }
        }
    } else if tag.is_empty() {
        Err(Error::value("Empty tag name"))
    } else {
        Ok((None, tag))
    }
}

fn xml_name_is_valid(name: &str) -> bool {
    if name.contains(':') {
        return false;
    }
    let c = match CString::new(name) {
        Ok(c) => c,
        Err(_) => return false,
    };
    unsafe { x::xmlValidateNameValue(c.as_ptr() as *const u8) != 0 }
}

fn html_name_is_valid(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    !name.bytes().any(|b| b"&<>/\"'\t\n\x0B\x0C\r ".contains(&b))
}

// ---------------------------------------------------------------------------
// Node handle
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Node(*mut x::xmlNode);

/// A tag selector as accepted by lxml iterators (`iter("p", "div")`, `iter(Element)`, `iter()`).
#[derive(Clone, Debug)]
pub enum Tags<'a> {
    /// no selection: elements, comments, PIs and entities
    Any,
    /// only element nodes (`Element` / `"*"`)
    Elements,
    /// element names (no namespace)
    Names(&'a [&'a str]),
    /// comments and processing instructions (`Comment, ProcessingInstruction`)
    CommentsPis,
    /// element names resolved to the document dictionary's interned pointers (see
    /// `Tags::resolve`); the original names are kept for the check mode
    #[doc(hidden)]
    Interned(InternedNames, &'a [&'a str]),
}

/// Up to 8 interned name pointers.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub struct InternedNames {
    ptrs: [*const u8; 8],
    n: usize,
}

/// RUSTFILATURA_CHECK_SKIP (read once): verify every skipped scan and every pointer comparison
static CHECK_SKIP_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[inline]
fn check_skip() -> bool {
    CHECK_SKIP_ON.load(std::sync::atomic::Ordering::Relaxed)
}

#[cold]
#[inline(never)]
unsafe fn check_interned_match(name: *const u8, hit: bool, names: &[&str]) {
    if hit != names.iter().any(|s| cstr_eq(name, s)) {
        panic!("CHECK_SKIP: pointer match {} differs for <{}>", hit, CStr::from_ptr(name as *const c_char).to_string_lossy());
    }
}

/// check mode: every element name of the tree is owned by the document's dictionary
unsafe fn assert_names_interned(root: *mut x::xmlNode) {
    let doc = (*root).doc;
    let dict = (*doc).dict;
    let mut c = root;
    while !c.is_null() {
        if (*c).type_ == x::XML_ELEMENT_NODE && x::xmlDictOwns(dict, (*c).name) != 1 {
            panic!("CHECK_SKIP: element name not interned: <{}>", CStr::from_ptr((*c).name as *const c_char).to_string_lossy());
        }
        c = traverse_to_next(root, c);
    }
}

impl<'a> Tags<'a> {
    /// Selector for a scan of the tree containing `n`; None when nothing can match.
    ///
    /// Every element name is interned in its document's dictionary (HTML parser via
    /// trs_html_start_document plus the implied names pre-interned by Arena::new, XML parser,
    /// xmlNewDocNode, xmlNodeSetName, xmlSetTreeDoc, xmlStaticCopyNode, trs_fast_copy), so:
    /// a name absent from the dictionary matches no element, and the others compare by pointer.
    /// Present names are interned with xmlDictLookup (canonical pointers), so elements renamed
    /// during the scan compare correctly too.
    unsafe fn resolve(self, n: *mut x::xmlNode) -> Option<Tags<'a>> {
        let Tags::Names(names) = self else { return Some(self) };
        let doc = (*n).doc;
        if names.len() > 8 || doc.is_null() || (*doc).dict.is_null() {
            return Some(self);
        }
        let dict = (*doc).dict;
        if !names.iter().any(|s| !x::xmlDictExists(dict, s.as_ptr(), s.len() as c_int).is_null()) {
            return None;
        }
        if check_skip() {
            assert_names_interned(n);
        }
        let mut set = InternedNames { ptrs: [ptr::null(); 8], n: 0 };
        for s in names {
            let p = x::xmlDictLookup(dict, s.as_ptr(), s.len() as c_int);
            if p.is_null() {
                return Some(self);
            }
            set.ptrs[set.n] = p;
            set.n += 1;
        }
        Some(Tags::Interned(set, names))
    }

    #[inline(always)]
    unsafe fn matches(&self, n: *mut x::xmlNode) -> bool {
        let t = (*n).type_;
        match self {
            Tags::Any => is_element_like(n),
            Tags::Elements => t == x::XML_ELEMENT_NODE,
            Tags::Names(names) => {
                if t != x::XML_ELEMENT_NODE {
                    return false;
                }
                let ns = (*n).ns;
                if !ns.is_null() && !(*ns).href.is_null() && *(*ns).href != 0 {
                    return false;
                }
                let name = (*n).name as *const u8;
                names.iter().any(|s| cstr_eq(name, s))
            }
            Tags::Interned(set, names) => {
                if t != x::XML_ELEMENT_NODE {
                    return false;
                }
                let ns = (*n).ns;
                if !ns.is_null() && !(*ns).href.is_null() && *(*ns).href != 0 {
                    return false;
                }
                let name = (*n).name as *const u8;
                let hit = set.ptrs[..set.n].contains(&name);
                if check_skip() {
                    check_interned_match(name, hit, names);
                }
                hit
            }
            Tags::CommentsPis => t == x::XML_COMMENT_NODE || t == x::XML_PI_NODE,
        }
    }
}

impl Node {
    #[inline]
    pub fn ptr(self) -> *mut x::xmlNode {
        self.0
    }

    #[inline]
    pub unsafe fn from_ptr(p: *mut x::xmlNode) -> Option<Node> {
        if p.is_null() {
            None
        } else {
            Some(Node(p))
        }
    }

    #[inline]
    pub fn node_type(self) -> c_int {
        unsafe { (*self.0).type_ }
    }

    /// `isinstance(elem.tag, str)`
    #[inline]
    pub fn is_element(self) -> bool {
        self.node_type() == x::XML_ELEMENT_NODE
    }

    #[inline]
    pub fn is_comment(self) -> bool {
        self.node_type() == x::XML_COMMENT_NODE
    }

    #[inline]
    pub fn is_text_node(self) -> bool {
        matches!(self.node_type(), x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE)
    }

    #[inline]
    pub fn is_pi(self) -> bool {
        self.node_type() == x::XML_PI_NODE
    }

    /// libxml2 node name of any node kind (PI target, entity name, element local name)
    pub fn node_name(self) -> String {
        unsafe {
            if (*self.0).name.is_null() {
                return String::new();
            }
            CStr::from_ptr((*self.0).name as *const c_char).to_string_lossy().into_owned()
        }
    }

    /// Tag name as bytes (elements only; empty for other node types).
    #[inline]
    pub fn tag_bytes(&self) -> &[u8] {
        unsafe {
            if (*self.0).type_ != x::XML_ELEMENT_NODE || (*self.0).name.is_null() {
                return b"";
            }
            CStr::from_ptr((*self.0).name as *const c_char).to_bytes()
        }
    }

    /// Tag name (element local name, as lxml `_namespacedName` without namespace).
    #[inline]
    pub fn tag(&self) -> &str {
        unsafe { std::str::from_utf8_unchecked(self.tag_bytes()) }
    }

    /// lxml tag with namespace in Clark notation.
    pub fn qtag(&self) -> String {
        unsafe {
            let ns = (*self.0).ns;
            if !ns.is_null() && !(*ns).href.is_null() {
                format!("{{{}}}{}", cstr_to_string((*ns).href), self.tag())
            } else {
                self.tag().to_string()
            }
        }
    }

    #[inline]
    pub fn has_tag(&self, t: &str) -> bool {
        unsafe { (*self.0).type_ == x::XML_ELEMENT_NODE && cstr_eq((*self.0).name as *const u8, t) }
    }

    #[inline]
    pub fn tag_in(&self, tags: &[&str]) -> bool {
        unsafe {
            if (*self.0).type_ != x::XML_ELEMENT_NODE {
                return false;
            }
            let name = (*self.0).name as *const u8;
            tags.iter().any(|t| cstr_eq(name, t))
        }
    }

    #[inline]
    pub fn doc_ptr(self) -> *mut x::xmlDoc {
        unsafe { (*self.0).doc }
    }

    /// Kind of document, as the Python layer rebuilds it: 0 XML, 1 HTML with the default DTD
    /// (`html_element`), 2 parsed HTML, 3 deep copy of parsed HTML
    pub fn doc_kind(self) -> u8 {
        unsafe { x::trs_doc_kind(self.0) as u8 }
    }

    /// The document's root element if this node is in its tree (None if detached)
    pub fn attached_root(self) -> Option<Node> {
        let r = unsafe { x::trs_attached_root(self.0) };
        (!r.is_null()).then_some(Node(r))
    }

    fn doc_is_html(self) -> bool {
        unsafe {
            let d = (*self.0).doc;
            !d.is_null() && (*d).type_ == x::XML_HTML_DOCUMENT_NODE
        }
    }

    // ---------------- tag ----------------

    /// `elem.tag = value`
    pub fn set_tag(self, value: &str) -> Result<()> {
        let (ns, name) = split_ns_tag(value)?;
        if self.doc_is_html() {
            if !html_name_is_valid(name) {
                return Err(Error::value(format!("Invalid HTML tag name '{}'", name)));
            }
        } else if !xml_name_is_valid(name) {
            return Err(Error::value(format!("Invalid tag name '{}'", name)));
        }
        if ns.is_some() {
            return Err(Error::value("namespaced tags are not supported"));
        }
        let c = CString::new(name).map_err(|_| Error::value("Invalid tag name"))?;
        unsafe {
            x::xmlNodeSetName(self.0, c.as_ptr() as *const u8);
            (*self.0).ns = ptr::null_mut();
        }
        Ok(())
    }

    // ---------------- text / tail ----------------

    unsafe fn collect_text(start: *mut x::xmlNode) -> Option<String> {
        let first = text_node_or_skip(start);
        let mut cur = first;
        let mut count = 0usize;
        let mut nonempty: *const u8 = ptr::null();
        while !cur.is_null() {
            let content = (*cur).content;
            if !content.is_null() && *content != 0 {
                nonempty = content;
            }
            count += 1;
            cur = text_node_or_skip((*cur).next);
        }
        if nonempty.is_null() {
            return if count > 0 { Some(String::new()) } else { None };
        }
        if count == 1 {
            return Some(cstr_to_string(nonempty));
        }
        let mut result: Vec<u8> = Vec::new();
        let mut cur = first;
        while !cur.is_null() {
            let content = (*cur).content;
            if !content.is_null() {
                result.extend_from_slice(CStr::from_ptr(content as *const c_char).to_bytes());
            }
            cur = text_node_or_skip((*cur).next);
        }
        Some(match String::from_utf8(result) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    }

    /// `elem.text`
    pub fn text(self) -> Option<String> {
        unsafe {
            match (*self.0).type_ {
                x::XML_ELEMENT_NODE => Self::collect_text((*self.0).children),
                x::XML_COMMENT_NODE | x::XML_PI_NODE => {
                    let c = (*self.0).content;
                    if c.is_null() {
                        Some(String::new())
                    } else {
                        Some(cstr_to_string(c))
                    }
                }
                _ => None,
            }
        }
    }

    /// `elem.tail`
    pub fn tail(self) -> Option<String> {
        unsafe { Self::collect_text((*self.0).next) }
    }

    /// True if `elem.text` is truthy (non-empty), without allocating.
    pub fn has_text(self) -> bool {
        unsafe {
            if (*self.0).type_ != x::XML_ELEMENT_NODE {
                return self.text().map_or(false, |t| !t.is_empty());
            }
            Self::any_nonempty((*self.0).children)
        }
    }

    /// True if `elem.tail` is truthy.
    pub fn has_tail(self) -> bool {
        unsafe { Self::any_nonempty((*self.0).next) }
    }

    unsafe fn any_nonempty(start: *mut x::xmlNode) -> bool {
        let mut cur = text_node_or_skip(start);
        while !cur.is_null() {
            let content = (*cur).content;
            if !content.is_null() && *content != 0 {
                return true;
            }
            cur = text_node_or_skip((*cur).next);
        }
        false
    }

    /// the text run starting at `start` already is exactly `value` (one plain text node with the
    /// same content, or no text for None): assigning it would rebuild an identical tree
    unsafe fn text_run_is(start: *mut x::xmlNode, value: Option<&str>) -> bool {
        let first = text_node_or_skip(start);
        match value {
            None => first.is_null(),
            Some(v) => {
                if first.is_null() || first != start || (*first).type_ != x::XML_TEXT_NODE || (*first).content.is_null() {
                    return false;
                }
                if !text_node_or_skip((*first).next).is_null() {
                    return false;
                }
                cstr_eq((*first).content as *const u8, v) && !v.as_bytes().contains(&0)
            }
        }
    }

    unsafe fn remove_text(start: *mut x::xmlNode) {
        let mut cur = text_node_or_skip(start);
        while !cur.is_null() {
            let next = text_node_or_skip((*cur).next);
            x::xmlUnlinkNode(cur);
            x::xmlFreeNode(cur);
            cur = next;
        }
    }

    unsafe fn create_text_node(doc: *mut x::xmlDoc, value: &str) -> Result<*mut x::xmlNode> {
        let c = utf8_cstring(value)?;
        let n = x::xmlNewDocText(doc, c.as_ptr() as *const u8);
        if n.is_null() {
            return Err(Error::new(crate::errors::ErrorKind::Runtime, "MemoryError"));
        }
        Ok(n)
    }

    /// `elem.text = value`
    pub fn set_text(self, value: Option<&str>) -> Result<()> {
        unsafe {
            if (*self.0).type_ == x::XML_COMMENT_NODE || (*self.0).type_ == x::XML_PI_NODE {
                let c = utf8_cstring(value.unwrap_or(""))?;
                x::xmlNodeSetContent(self.0, c.as_ptr() as *const u8);
                return Ok(());
            }
            if Self::text_run_is((*self.0).children, value) {
                return Ok(());
            }
            // validate before removing anything (lxml encodes before _setNodeText)
            if let Some(v) = value {
                check_xml_str(v)?;
            }
            Self::remove_text((*self.0).children);
            let v = match value {
                None => return Ok(()),
                Some(v) => v,
            };
            let t = Self::create_text_node((*self.0).doc, v)?;
            if (*self.0).children.is_null() {
                x::xmlAddChild(self.0, t);
            } else {
                x::xmlAddPrevSibling((*self.0).children, t);
            }
        }
        Ok(())
    }

    pub fn set_text_str(self, value: &str) -> Result<()> {
        self.set_text(Some(value))
    }

    /// `elem.tail = value`
    pub fn set_tail(self, value: Option<&str>) -> Result<()> {
        unsafe {
            if Self::text_run_is((*self.0).next, value) {
                return Ok(());
            }
            if let Some(v) = value {
                check_xml_str(v)?;
            }
            Self::remove_text((*self.0).next);
            let v = match value {
                None => return Ok(()),
                Some(v) => v,
            };
            let t = Self::create_text_node((*self.0).doc, v)?;
            x::xmlAddNextSibling(self.0, t);
        }
        Ok(())
    }

    // ---------------- attributes ----------------

    /// `elem.get(key)`
    pub fn get(self, key: &str) -> Option<String> {
        if self.node_type() != x::XML_ELEMENT_NODE {
            return None;
        }
        if key.as_bytes().contains(&0) {
            return None;
        }
        unsafe {
            // xmlGetNsProp(node, key, NULL) without its allocations: the first attribute without
            // namespace named `key`; its value is the text of its children
            let mut a = (*self.0).properties;
            while !a.is_null() {
                if (*a).ns.is_null() && cstr_eq((*a).name as *const u8, key) {
                    let c = (*a).children;
                    if c.is_null() {
                        return Some(String::new());
                    }
                    if (*c).next.is_null() && (*c).type_ == x::XML_TEXT_NODE && !(*c).content.is_null() {
                        return Some(cstr_to_string((*c).content));
                    }
                    break;
                }
                a = (*a).next;
            }
            // not found: the DTD may supply a default; other value shapes: libxml2
            if a.is_null() && x::trs_doc_has_attr_decls((*self.0).doc) == 0 {
                return None;
            }
            let c = CString::new(key).ok()?;
            take_xml_string(x::xmlGetNsProp(self.0, c.as_ptr() as *const u8, ptr::null()))
        }
    }

    /// `elem.get(key, "")`
    #[inline]
    pub fn get_or_empty(self, key: &str) -> String {
        self.get(key).unwrap_or_default()
    }

    /// `key in elem.attrib`
    pub fn has_attr(self, key: &str) -> bool {
        if self.node_type() != x::XML_ELEMENT_NODE {
            return false;
        }
        let c = match CString::new(key) {
            Ok(c) => c,
            Err(_) => return false,
        };
        unsafe { !x::xmlHasNsProp(self.0, c.as_ptr() as *const u8, ptr::null()).is_null() }
    }

    /// `elem.set(key, value)`
    pub fn set(self, key: &str, value: &str) -> Result<()> {
        let (ns, name) = split_ns_tag(key)?;
        if !self.doc_is_html() && !xml_name_is_valid(name) {
            return Err(Error::value(format!("Invalid attribute name '{}'", name)));
        }
        if ns.is_some() {
            return Err(Error::value("namespaced attributes are not supported"));
        }
        let cv = utf8_cstring(value)?;
        let cn = CString::new(name).map_err(|_| Error::value("Invalid attribute name"))?;
        unsafe {
            x::xmlSetNsProp(self.0, ptr::null_mut(), cn.as_ptr() as *const u8, cv.as_ptr() as *const u8);
        }
        Ok(())
    }

    /// attribute names in document order (`list(elem.attrib)`)
    pub fn attrib_keys(self) -> Vec<String> {
        let mut out = Vec::new();
        if self.node_type() != x::XML_ELEMENT_NODE {
            return out;
        }
        unsafe {
            let mut a = (*self.0).properties;
            while !a.is_null() {
                if (*a).type_ == x::XML_ATTRIBUTE_NODE {
                    out.push(Self::attr_qname(a));
                }
                a = (*a).next;
            }
        }
        out
    }

    unsafe fn attr_qname(a: *mut x::xmlAttr) -> String {
        let name = cstr_to_string((*a).name);
        let ns = (*a).ns;
        if !ns.is_null() && !(*ns).href.is_null() {
            format!("{{{}}}{}", cstr_to_string((*ns).href), name)
        } else {
            name
        }
    }

    unsafe fn attr_value(&self, a: *mut x::xmlAttr) -> String {
        // lxml _attributeValue: xmlNodeListGetString(doc, children, 1)? it uses
        // xmlNodeGetContent on the attribute node
        let v = x::xmlNodeGetContent(a as *mut x::xmlNode as *const x::xmlNode);
        take_xml_string(v).unwrap_or_default()
    }

    /// `elem.attrib.items()`
    pub fn attrib_items(self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.node_type() != x::XML_ELEMENT_NODE {
            return out;
        }
        unsafe {
            let mut a = (*self.0).properties;
            while !a.is_null() {
                if (*a).type_ == x::XML_ATTRIBUTE_NODE {
                    out.push((Self::attr_qname(a), self.attr_value(a)));
                }
                a = (*a).next;
            }
        }
        out
    }

    pub fn attrib_len(self) -> usize {
        let mut n = 0;
        if self.node_type() != x::XML_ELEMENT_NODE {
            return 0;
        }
        unsafe {
            let mut a = (*self.0).properties;
            while !a.is_null() {
                if (*a).type_ == x::XML_ATTRIBUTE_NODE {
                    n += 1;
                }
                a = (*a).next;
            }
        }
        n
    }

    /// `elem.attrib.clear()`
    pub fn attrib_clear(self) {
        if self.node_type() != x::XML_ELEMENT_NODE {
            return;
        }
        unsafe {
            let mut a = (*self.0).properties;
            while !a.is_null() {
                let next = (*a).next;
                x::xmlRemoveProp(a);
                a = next;
            }
        }
    }

    /// `elem.attrib.pop(key, None)`
    pub fn attrib_pop(self, key: &str) -> Option<String> {
        let v = self.get(key)?;
        self.del_attr(key);
        Some(v)
    }

    /// `del elem.attrib[key]` (no error if missing)
    pub fn del_attr(self, key: &str) -> bool {
        let c = match CString::new(key) {
            Ok(c) => c,
            Err(_) => return false,
        };
        unsafe {
            let a = x::xmlHasNsProp(self.0, c.as_ptr() as *const u8, ptr::null());
            if a.is_null() {
                return false;
            }
            x::xmlRemoveProp(a);
        }
        true
    }

    /// `elem.attrib.update(other.attrib)`
    pub fn attrib_update(self, items: &[(String, String)]) -> Result<()> {
        for (k, v) in items {
            self.set(k, v)?;
        }
        Ok(())
    }

    // ---------------- navigation ----------------

    /// `len(elem)`
    pub fn len(self) -> usize {
        let mut n = 0;
        unsafe {
            let mut c = (*self.0).children;
            while !c.is_null() {
                if is_element_like(c) {
                    n += 1;
                }
                c = (*c).next;
            }
        }
        n
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        unsafe { find_child_forwards(self.0, 0).is_null() }
    }

    /// `elem[i]` (negative indexes count from the end)
    pub fn child(self, i: isize) -> Option<Node> {
        unsafe {
            let p = if i < 0 {
                find_child_backwards(self.0, (-i - 1) as usize)
            } else {
                find_child_forwards(self.0, i as usize)
            };
            Node::from_ptr(p)
        }
    }

    pub fn first_child(self) -> Option<Node> {
        self.child(0)
    }

    pub fn last_child(self) -> Option<Node> {
        self.child(-1)
    }

    /// `list(elem)`
    pub fn children(self) -> Vec<Node> {
        let mut out = Vec::new();
        unsafe {
            let mut c = (*self.0).children;
            while !c.is_null() {
                if is_element_like(c) {
                    out.push(Node(c));
                }
                c = (*c).next;
            }
        }
        out
    }

    /// `elem.getparent()`
    pub fn parent(self) -> Option<Node> {
        unsafe { Node::from_ptr(parent_element(self.0)) }
    }

    /// `elem.getnext()`
    pub fn next(self) -> Option<Node> {
        unsafe { Node::from_ptr(next_element(self.0)) }
    }

    /// `elem.getprevious()`
    pub fn prev(self) -> Option<Node> {
        unsafe { Node::from_ptr(previous_element(self.0)) }
    }

    /// `elem.getroottree().getroot()`
    pub fn root(self) -> Option<Node> {
        unsafe {
            let d = (*self.0).doc;
            if d.is_null() {
                return None;
            }
            Node::from_ptr(x::xmlDocGetRootElement(d))
        }
    }

    // ---------------- iteration ----------------

    /// `elem.iter(tags)` (live iterator with lxml semantics)
    pub fn iter<'a>(self, tags: Tags<'a>) -> DepthFirstIter<'a> {
        DepthFirstIter::new(self, tags, true)
    }

    /// `elem.iterdescendants(tags)`
    pub fn iter_descendants<'a>(self, tags: Tags<'a>) -> DepthFirstIter<'a> {
        DepthFirstIter::new(self, tags, false)
    }

    pub fn iter_tags<'a>(self, names: &'a [&'a str]) -> DepthFirstIter<'a> {
        DepthFirstIter::new(self, Tags::Names(names), true)
    }

    pub fn descendants_tags<'a>(self, names: &'a [&'a str]) -> DepthFirstIter<'a> {
        DepthFirstIter::new(self, Tags::Names(names), false)
    }

    /// `elem.iterancestors(tags)`
    pub fn iter_ancestors<'a>(self, tags: Tags<'a>) -> AncestorIter<'a> {
        AncestorIter::new(self, tags)
    }

    /// `elem.itersiblings(tags, preceding=...)`
    pub fn iter_siblings<'a>(self, tags: Tags<'a>, preceding: bool) -> SiblingIter<'a> {
        SiblingIter::new(self, tags, preceding)
    }

    /// `elem.iterchildren(tags, reversed=...)`
    pub fn iter_children<'a>(self, tags: Tags<'a>, reversed: bool) -> ChildIter<'a> {
        ChildIter::new(self, tags, reversed)
    }

    /// `next(elem.iterancestors(tags), None) is not None`
    pub fn has_ancestor(self, names: &[&str]) -> bool {
        self.iter_ancestors(Tags::Names(names)).next().is_some()
    }

    /// Calls `f` for every string yielded by `elem.itertext()`.
    pub fn for_each_text<F: FnMut(&str)>(self, mut f: F) {
        unsafe {
            Self::itertext_rec(self.0, true, &mut f);
        }
    }

    unsafe fn itertext_rec<F: FnMut(&str)>(n: *mut x::xmlNode, is_root: bool, f: &mut F) {
        // iterwalk events: comment/pi -> tail only; element: start -> text, end -> tail
        let t = (*n).type_;
        if t == x::XML_ELEMENT_NODE {
            if let Some(s) = Self::collect_text((*n).children) {
                f(&s);
            }
            let mut c = (*n).children;
            while !c.is_null() {
                if is_element_like(c) {
                    Self::itertext_rec(c, false, f);
                }
                c = (*c).next;
            }
            if !is_root {
                if let Some(s) = Self::collect_text((*n).next) {
                    f(&s);
                }
            }
        } else if !is_root {
            // comment / PI / entity: "comment"/"pi" event -> tail
            if let Some(s) = Self::collect_text((*n).next) {
                f(&s);
            }
        }
    }

    /// `list(elem.itertext())`
    pub fn itertext(self) -> Vec<String> {
        let mut v = Vec::new();
        self.for_each_text(|s| v.push(s.to_string()));
        v
    }

    /// `"".join(elem.itertext())`
    pub fn itertext_concat(self) -> String {
        let mut s = String::new();
        self.for_each_text(|t| s.push_str(t));
        s
    }

    /// `sep.join(elem.itertext())`
    pub fn itertext_join(self, sep: &str) -> String {
        let mut s = String::new();
        let mut first = true;
        self.for_each_text(|t| {
            if !first {
                s.push_str(sep);
            }
            first = false;
            s.push_str(t);
        });
        s
    }

    /// lxml.html `text_content()` (XPath string())
    pub fn text_content(self) -> String {
        unsafe { take_xml_string(x::xmlNodeGetContent(self.0)).unwrap_or_default() }
    }

    /// `len(trim(elem.text_content()))` without building either string: the text and CDATA
    /// nodes of the subtree are streamed through a whitespace tokenizer (Python str.split()).
    pub fn trimmed_text_len(self) -> usize {
        let mut st = crate::pystr::SplitLen::default();
        unsafe {
            if (*self.0).type_ == x::XML_TEXT_NODE || (*self.0).type_ == x::XML_CDATA_SECTION_NODE {
                return crate::pystr::trim_len(&self.text_content());
            }
            let root = self.0;
            let mut n = (*root).children;
            while !n.is_null() {
                let t = (*n).type_;
                if t == x::XML_TEXT_NODE || t == x::XML_CDATA_SECTION_NODE {
                    if !(*n).content.is_null() {
                        st.push_cstr((*n).content as *const u8);
                    }
                } else if t == x::XML_ENTITY_REF_NODE {
                    // entity content: let libxml2 resolve it
                    return crate::pystr::trim_len(&self.text_content());
                } else if t == x::XML_ELEMENT_NODE && !(*n).children.is_null() {
                    n = (*n).children;
                    continue;
                }
                // next in document order within the subtree
                while (*n).next.is_null() {
                    n = (*n).parent;
                    if n == root || n.is_null() {
                        return st.len();
                    }
                }
                n = (*n).next;
            }
        }
        st.len()
    }

    // ---------------- mutation ----------------

    /// `parent.append(child)`
    pub fn append(self, child: Node) -> Result<()> {
        unsafe {
            let c_node = child.0;
            let source_doc = (*c_node).doc;
            if is_ancestor_or_same(c_node, self.0) {
                return Err(Error::value("cannot append parent to itself"));
            }
            let c_next = (*c_node).next;
            x::xmlUnlinkNode(c_node);
            link_child(self.0, c_node);
            move_tail(c_next, c_node);
            move_node_to_document((*self.0).doc, source_doc, c_node);
        }
        Ok(())
    }

    /// `parent.extend(children)`
    pub fn extend(self, children: &[Node]) -> Result<()> {
        for &c in children {
            self.append(c)?;
        }
        Ok(())
    }

    /// `parent.insert(index, child)`
    pub fn insert(self, index: isize, child: Node) -> Result<()> {
        unsafe {
            let c_node = child.0;
            if is_ancestor_or_same(c_node, self.0) {
                return Err(Error::value("cannot append parent to itself"));
            }
            // lxml: index < 0 -> index += len (clamped at 0)
            let mut idx = index;
            if idx < 0 {
                idx += self.len() as isize;
                if idx < 0 {
                    idx = 0;
                }
            }
            let c_next_sib = find_child_forwards(self.0, idx as usize);
            if c_next_sib.is_null() {
                return self.append(child);
            }
            let source_doc = (*c_node).doc;
            let c_next = (*c_node).next;
            x::xmlAddPrevSibling(c_next_sib, c_node);
            move_tail(c_next, c_node);
            move_node_to_document((*self.0).doc, source_doc, c_node);
        }
        Ok(())
    }

    /// `parent.remove(child)`
    pub fn remove(self, child: Node) -> Result<()> {
        unsafe {
            let c_node = child.0;
            if (*c_node).parent != self.0 {
                return Err(Error::value("Element is not a child of this node."));
            }
            let c_next = (*c_node).next;
            x::xmlUnlinkNode(c_node);
            move_tail(c_next, c_node);
            // lxml: attemptDeallocation or moveNodeToDocument (no-op here)
            with_arena(|a| a.register_orphan(c_node));
        }
        Ok(())
    }

    /// `parent.replace(old, new)`
    pub fn replace(self, old: Node, new: Node) -> Result<()> {
        unsafe {
            let c_old = old.0;
            if (*c_old).parent != self.0 {
                return Err(Error::value("Element is not a child of this node."));
            }
            let c_new = new.0;
            if is_ancestor_or_same(c_new, self.0) {
                return Err(Error::value("cannot add ancestor as replacement"));
            }
            let c_new_next = (*c_new).next;
            let source_doc = (*c_new).doc;
            let c_old_next = (*c_old).next;
            x::xmlReplaceNode(c_old, c_new);
            move_tail(c_new_next, c_new);
            move_tail(c_old_next, c_old);
            move_node_to_document((*self.0).doc, source_doc, c_new);
            with_arena(|a| a.register_orphan(c_old));
        }
        Ok(())
    }

    /// `elem.addnext(sibling)`
    pub fn addnext(self, sibling: Node) -> Result<()> {
        self.add_sibling(sibling, true)
    }

    /// `elem.addprevious(sibling)`
    pub fn addprevious(self, sibling: Node) -> Result<()> {
        self.add_sibling(sibling, false)
    }

    fn add_sibling(self, sibling: Node, as_next: bool) -> Result<()> {
        unsafe {
            // lxml addnext/addprevious on a root element (parent is document) only
            // accepts PIs/comments; trafilatura never does that.
            let c_node = sibling.0;
            let source_doc = (*c_node).doc;
            if is_ancestor_or_same(c_node, self.0) {
                if self.0 == c_node {
                    return Ok(());
                }
                return Err(Error::value("cannot add ancestor as sibling, please break cycle first"));
            }
            let c_next = (*c_node).next;
            if as_next {
                let mut c_next_node = next_element(self.0);
                if c_next_node.is_null() {
                    c_next_node = self.0;
                    while !(*c_next_node).next.is_null() {
                        c_next_node = (*c_next_node).next;
                    }
                    x::xmlAddNextSibling(c_next_node, c_node);
                } else {
                    x::xmlAddPrevSibling(c_next_node, c_node);
                }
            } else {
                x::xmlAddPrevSibling(self.0, c_node);
            }
            move_tail(c_next, c_node);
            move_node_to_document((*self.0).doc, source_doc, c_node);
        }
        Ok(())
    }

    /// lxml.html `drop_tree()` / trafilatura `delete_element(keep_tail=True)` with assert
    pub fn drop_tree(self) -> Result<()> {
        let parent = self.parent().ok_or_else(|| Error::assertion("drop_tree on root"))?;
        if let Some(tail) = self.tail().filter(|t| !t.is_empty()) {
            match self.prev() {
                None => {
                    let t = parent.text().unwrap_or_default() + &tail;
                    parent.set_text(Some(&t))?;
                }
                Some(p) => {
                    let t = p.tail().unwrap_or_default() + &tail;
                    p.set_tail(Some(&t))?;
                }
            }
        }
        parent.remove(self)
    }

    // ---------------- copy ----------------

    /// `copy(elem)` / `deepcopy(elem)`: new document with a copy of the element (and its tail)
    pub fn deepcopy(self) -> Node {
        unsafe {
            let src_doc = (*self.0).doc;
            let result = x::xmlCopyDoc(src_doc, 0);
            with_arena(|a| {
                a.adopt_dict(result);
                a.register_doc(result);
            });
            // fast mode: direct copy sharing the interned names (see trs_fast_copy)
            let fast = if (*self.0).type_ == x::XML_ELEMENT_NODE && crate::xmlalloc::bump_active() {
                x::trs_fast_copy(self.0, result)
            } else {
                ptr::null_mut()
            };
            let c_node = if fast.is_null() { x::xmlDocCopyNode(self.0, result, 1) } else { fast };
            if !fast.is_null() && *CHECK_COPY {
                let reference = x::xmlDocCopyNode(self.0, result, 1);
                let a = Node(fast).tostring(Method::Xml, None, false, false);
                let b = Node(reference).tostring(Method::Xml, None, false, false);
                assert_eq!(a, b, "trs_fast_copy differs from xmlDocCopyNode");
                assert_eq!(Node(fast).empty_text_marks(), Node(reference).empty_text_marks(), "trs_fast_copy text nodes");
            }
            x::xmlDocSetRootElement(result, c_node);
            copy_tail((*self.0).next, c_node);
            // root element (comments/PIs are not copied as roots by trafilatura)
            Node(c_node)
        }
    }

    /// Nodes of the subtree (document order, as `elem.iter()`) whose text or tail is the
    /// empty string rather than None: `index * 2` for text, `index * 2 + 1` for tail. XML
    /// serialization cannot carry this distinction (`<p></p>` parses back without text).
    pub fn empty_text_marks(self) -> Vec<u32> {
        unsafe fn run_is_empty(start: *mut x::xmlNode) -> bool {
            let mut n = text_node_or_skip(start);
            if n.is_null() {
                return false;
            }
            while !n.is_null() {
                if !(*n).content.is_null() && *(*n).content != 0 {
                    return false;
                }
                n = text_node_or_skip((*n).next);
            }
            true
        }
        let mut out = Vec::new();
        unsafe {
            for (i, n) in self.iter(Tags::Any).enumerate() {
                if (*n.0).type_ == x::XML_ELEMENT_NODE && run_is_empty((*n.0).children) {
                    out.push(i as u32 * 2);
                }
                if n != self && run_is_empty((*n.0).next) {
                    out.push(i as u32 * 2 + 1);
                }
            }
        }
        out
    }

    /// `elem.nsmap` items in lxml order (prefix None = default namespace)
    pub fn nsmap_items(self) -> Vec<(Option<String>, Option<String>)> {
        let mut out: Vec<(Option<String>, Option<String>)> = Vec::new();
        unsafe {
            let mut n = self.0;
            while !n.is_null() && ((*n).type_ == x::XML_ELEMENT_NODE) {
                let mut ns = (*n).nsDef;
                while !ns.is_null() {
                    if !(*ns).prefix.is_null() || !(*ns).href.is_null() {
                        let p = if (*ns).prefix.is_null() { None } else { Some(cstr_to_string((*ns).prefix)) };
                        if !out.iter().any(|(q, _)| *q == p) {
                            let h = if (*ns).href.is_null() { None } else { Some(cstr_to_string((*ns).href)) };
                            out.push((p, h));
                        }
                    }
                    ns = (*ns).next;
                }
                n = (*n).parent;
            }
        }
        out
    }

    /// prefixes of `elem.nsmap` (in-scope namespace declarations), None = default namespace
    pub fn nsmap_prefixes(self) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        unsafe {
            let mut n = self.0;
            while !n.is_null() && ((*n).type_ == x::XML_ELEMENT_NODE) {
                let mut ns = (*n).nsDef;
                while !ns.is_null() {
                    let p = if (*ns).prefix.is_null() { None } else { Some(cstr_to_string((*ns).prefix)) };
                    if !out.contains(&p) {
                        out.push(p);
                    }
                    ns = (*ns).next;
                }
                n = (*n).parent;
            }
        }
        out
    }

    // ---------------- serialization ----------------

    /// `etree.tostring(elem, method=..., encoding=..., pretty_print=..., with_tail=...)`
    /// `encoding=None` means "unicode".
    pub fn tostring(self, method: Method, encoding: Option<&str>, pretty_print: bool, with_tail: bool) -> String {
        unsafe {
            if method == Method::Text {
                let mut len: c_int = 0;
                let p = x::trs_text_tostring(self.0, with_tail as c_int, &mut len);
                if p.is_null() {
                    return String::new();
                }
                let bytes = std::slice::from_raw_parts(p, len as usize);
                let s = String::from_utf8_lossy(bytes).into_owned();
                x::trs_free(p as *mut c_void);
                return s;
            }
            let enc_c = encoding.map(|e| CString::new(e).unwrap());
            let write_decl = match encoding {
                None => false,
                Some(e) => !matches!(e.to_ascii_uppercase().as_str(), "ASCII" | "UTF-8" | "UTF8" | "US-ASCII"),
            };
            let mut len: c_int = 0;
            let p = x::trs_tostring(
                self.0,
                if method == Method::Html { 1 } else { 0 },
                enc_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                write_decl as c_int,
                pretty_print as c_int,
                with_tail as c_int,
                &mut len,
            );
            if p.is_null() {
                return String::new();
            }
            let bytes = std::slice::from_raw_parts(p, len as usize);
            let s = String::from_utf8_lossy(bytes).into_owned();
            x::trs_free(p as *mut c_void);
            s
        }
    }

    /// `tostring(elem, encoding="unicode")`
    pub fn to_xml_string(self) -> String {
        self.tostring(Method::Xml, None, false, true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Xml,
    Html,
    Text,
}

// ---------------------------------------------------------------------------
// lxml internals ports
// ---------------------------------------------------------------------------

unsafe fn link_child(parent: *mut x::xmlNode, node: *mut x::xmlNode) {
    (*node).parent = parent;
    if (*parent).children.is_null() {
        (*parent).children = node;
        (*parent).last = node;
    } else {
        (*node).prev = (*parent).last;
        (*(*parent).last).next = node;
        (*parent).last = node;
    }
    set_tree_doc(node, (*parent).doc);
}

/// lxml `_setTreeDoc`: set the doc of a subtree (names stay valid: one dict per arena)
unsafe fn set_tree_doc(node: *mut x::xmlNode, doc: *mut x::xmlDoc) {
    if (*node).doc == doc {
        return;
    }
    x::xmlSetTreeDoc(node, doc);
}

unsafe fn move_tail(tail: *mut x::xmlNode, mut target: *mut x::xmlNode) {
    let mut t = text_node_or_skip(tail);
    while !t.is_null() {
        let next = text_node_or_skip((*t).next);
        target = x::xmlAddNextSibling(target, t);
        t = next;
    }
}

unsafe fn copy_tail(tail: *mut x::xmlNode, mut target: *mut x::xmlNode) {
    let mut t = text_node_or_skip(tail);
    while !t.is_null() {
        let new_tail = if (*target).doc != (*t).doc {
            x::xmlDocCopyNode(t, (*target).doc, 0)
        } else {
            x::xmlCopyNode(t, 0)
        };
        target = x::xmlAddNextSibling(target, new_tail);
        t = text_node_or_skip((*t).next);
    }
}

/// lxml `moveNodeToDocument`, restricted to what is needed with a shared dict and
/// without namespaces in HTML trees: update the doc pointers of the subtree.
unsafe fn move_node_to_document(doc: *mut x::xmlDoc, _source_doc: *mut x::xmlDoc, node: *mut x::xmlNode) {
    if !is_element_or_xinclude(node) {
        return;
    }
    if (*node).doc != doc {
        x::xmlSetTreeDoc(node, doc);
    }
}

// ---------------------------------------------------------------------------
// iterators (lxml ElementDepthFirstIterator & co., precomputing the next node)
// ---------------------------------------------------------------------------

/// _LX__TRAVERSE_TO_NEXT with only_elements = 1 (lxml _isElement)
unsafe fn traverse_to_next(stop: *mut x::xmlNode, mut node: *mut x::xmlNode) -> *mut x::xmlNode {
    let mut next = (*node).children;
    if !next.is_null() {
        if (*node).type_ == x::XML_ENTITY_REF_NODE || (*node).type_ == x::XML_DTD_NODE {
            next = ptr::null_mut();
        } else {
            while !next.is_null() && !is_element_like(next) {
                next = (*next).next;
            }
        }
    }
    if next.is_null() && node != stop {
        next = (*node).next;
        while !next.is_null() && !is_element_like(next) {
            next = (*next).next;
        }
        while next.is_null() {
            node = (*node).parent;
            if node.is_null() || node == stop || !is_element_like(node) {
                break;
            }
            next = (*node).next;
            while !next.is_null() && !is_element_like(next) {
                next = (*next).next;
            }
        }
    }
    next
}

pub struct DepthFirstIter<'a> {
    top: *mut x::xmlNode,
    next: *mut x::xmlNode,
    tags: Tags<'a>,
}

impl<'a> DepthFirstIter<'a> {
    fn new(node: Node, tags: Tags<'a>, inclusive: bool) -> Self {
        match unsafe { tags.clone().resolve(node.0) } {
            Some(resolved) => Self::new_walk(node, resolved, inclusive),
            None => {
                if check_skip() {
                    let mut full = Self::new_walk(node, tags.clone(), inclusive);
                    if let Some(n) = full.next() {
                        panic!("CHECK_SKIP: skipped scan would match <{}>", n.tag());
                    }
                }
                DepthFirstIter { top: node.0, next: ptr::null_mut(), tags }
            }
        }
    }

    fn new_walk(node: Node, tags: Tags<'a>, inclusive: bool) -> Self {
        let mut it = DepthFirstIter { top: node.0, next: node.0, tags };
        unsafe {
            if !inclusive || !it.tags.matches(node.0) {
                it.advance();
            }
        }
        it
    }

    /// BEGIN_FOR_EACH_ELEMENT_FROM(top, c_node, 0) ... first match
    unsafe fn advance(&mut self) {
        let mut c = self.next;
        if c.is_null() {
            return;
        }
        // "make sure we start at an element" + skip the first node (inclusive=0)
        if !is_element_like(c) {
            if c == self.top {
                self.next = ptr::null_mut();
                return;
            }
            c = (*c).next;
            while !c.is_null() && !is_element_like(c) {
                c = (*c).next;
            }
        } else {
            c = traverse_to_next(self.top, c);
        }
        while !c.is_null() {
            if self.tags.matches(c) {
                self.next = c;
                return;
            }
            c = traverse_to_next(self.top, c);
        }
        self.next = ptr::null_mut();
    }
}

impl<'a> Iterator for DepthFirstIter<'a> {
    type Item = Node;
    fn next(&mut self) -> Option<Node> {
        if self.next.is_null() {
            return None;
        }
        let current = self.next;
        unsafe { self.advance() };
        Some(Node(current))
    }
}

pub struct AncestorIter<'a> {
    next: *mut x::xmlNode,
    tags: Tags<'a>,
}

impl<'a> AncestorIter<'a> {
    fn new(node: Node, tags: Tags<'a>) -> Self {
        let mut it = AncestorIter { next: ptr::null_mut(), tags };
        unsafe {
            let mut c = parent_element(node.0);
            while !c.is_null() && !it.tags.matches(c) {
                c = parent_element(c);
            }
            it.next = c;
        }
        it
    }
}

impl<'a> Iterator for AncestorIter<'a> {
    type Item = Node;
    fn next(&mut self) -> Option<Node> {
        if self.next.is_null() {
            return None;
        }
        let current = self.next;
        unsafe {
            let mut c = parent_element(current);
            while !c.is_null() && !self.tags.matches(c) {
                c = parent_element(c);
            }
            self.next = c;
        }
        Some(Node(current))
    }
}

pub struct SiblingIter<'a> {
    next: *mut x::xmlNode,
    tags: Tags<'a>,
    preceding: bool,
}

impl<'a> SiblingIter<'a> {
    fn new(node: Node, tags: Tags<'a>, preceding: bool) -> Self {
        let mut it = SiblingIter { next: ptr::null_mut(), tags, preceding };
        unsafe {
            it.next = it.step(node.0);
        }
        it
    }
    unsafe fn step(&self, from: *mut x::xmlNode) -> *mut x::xmlNode {
        let mut c = if self.preceding { previous_element(from) } else { next_element(from) };
        while !c.is_null() && !self.tags.matches(c) {
            c = if self.preceding { previous_element(c) } else { next_element(c) };
        }
        c
    }
}

impl<'a> Iterator for SiblingIter<'a> {
    type Item = Node;
    fn next(&mut self) -> Option<Node> {
        if self.next.is_null() {
            return None;
        }
        let current = self.next;
        unsafe {
            self.next = self.step(current);
        }
        Some(Node(current))
    }
}

pub struct ChildIter<'a> {
    next: *mut x::xmlNode,
    tags: Tags<'a>,
    reversed: bool,
}

impl<'a> ChildIter<'a> {
    fn new(node: Node, tags: Tags<'a>, reversed: bool) -> Self {
        let mut it = ChildIter { next: ptr::null_mut(), tags, reversed };
        unsafe {
            let mut c = if reversed {
                find_child_backwards(node.0, 0)
            } else {
                find_child_forwards(node.0, 0)
            };
            while !c.is_null() && !it.tags.matches(c) {
                c = if it.reversed { previous_element(c) } else { next_element(c) };
            }
            it.next = c;
        }
        it
    }
}

impl<'a> Iterator for ChildIter<'a> {
    type Item = Node;
    fn next(&mut self) -> Option<Node> {
        if self.next.is_null() {
            return None;
        }
        let current = self.next;
        unsafe {
            let mut c = if self.reversed { previous_element(current) } else { next_element(current) };
            while !c.is_null() && !self.tags.matches(c) {
                c = if self.reversed { previous_element(c) } else { next_element(c) };
            }
            self.next = c;
        }
        Some(Node(current))
    }
}

// ---------------------------------------------------------------------------
// element creation
// ---------------------------------------------------------------------------

/// `etree.Element(tag)` (html=false) or `lxml.html.Element(tag)` (html=true)
pub fn new_element_ext(tag: &str, html: bool, attrs: &[(&str, &str)]) -> Result<Node> {
    let (ns, name) = split_ns_tag(tag)?;
    if html {
        if !html_name_is_valid(name) {
            return Err(Error::value(format!("Invalid HTML tag name '{}'", name)));
        }
    } else if !xml_name_is_valid(name) {
        return Err(Error::value(format!("Invalid tag name '{}'", name)));
    }
    if ns.is_some() {
        return Err(Error::value("namespaced tags are not supported"));
    }
    unsafe {
        let doc = if html {
            x::htmlNewDocNoDtD(
                b"http://www.w3.org/TR/REC-html40/loose.dtd\0".as_ptr(),
                b"-//W3C//DTD HTML 4.0 Transitional//EN\0".as_ptr(),
            )
        } else {
            let d = x::xmlNewDoc(ptr::null());
            if (*d).encoding.is_null() {
                (*d).encoding = x::xmlStrdup(b"UTF-8\0".as_ptr());
            }
            d
        };
        with_arena(|a| {
            a.adopt_dict(doc);
            a.register_doc(doc);
        });
        let cname = CString::new(name).map_err(|_| Error::value("Invalid tag name"))?;
        let node = x::xmlNewDocNode(doc, ptr::null_mut(), cname.as_ptr() as *const u8, ptr::null());
        x::xmlDocSetRootElement(doc, node);
        let n = Node(node);
        init_attributes(n, html, attrs)?;
        Ok(n)
    }
}

/// Kind of a node in a flattened tree (see `build_html_tree`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlatKind {
    Element,
    Text,
    Comment,
    Pi,
    Entity,
}

/// One node of a tree given in pre-order; `parent` indexes an earlier node, -1 marks the
/// root element and -2 a document-level node following the root (its tail).
#[derive(Clone, Debug)]
pub struct FlatNode {
    pub kind: FlatKind,
    pub parent: isize,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub content: Option<String>,
}

/// build_html_tree_nodes(flatten_foreign(target, whole_doc)) in one pass: the native copy of an
/// lxml tree, read in place, made with the same libxml2 calls in the same order, without the
/// intermediate strings. Ok(None) where flatten_foreign returns None (the caller then uses the
/// Python walk). Returns the copy of `target` and the node of each flattened position.
///
/// # Safety
/// As flatten_foreign; called inside an ArenaScope.
pub unsafe fn copy_foreign(target: *const c_void, whole_doc: bool) -> Result<Option<(Node, Vec<Node>)>> {
    let target = target as *const x::xmlNode;
    /// NUL-terminated UTF-8 (as the Python walk requires), or None
    unsafe fn ok(p: *const u8) -> Option<*const u8> {
        if p.is_null() {
            return Some(b"\0".as_ptr());
        }
        std::str::from_utf8(CStr::from_ptr(p as *const c_char).to_bytes()).ok().map(|_| p)
    }
    /// "{href}name" for namespaced names (owned), else the name itself
    unsafe fn qname(name: *const u8, ns: *mut x::xmlNs, buf: &mut Option<CString>) -> Option<*const u8> {
        let name = ok(name)?;
        if !ns.is_null() && !(*ns).href.is_null() {
            let href = CStr::from_ptr(ok((*ns).href)? as *const c_char).to_str().ok()?;
            let local = CStr::from_ptr(name as *const c_char).to_str().ok()?;
            *buf = Some(CString::new(format!("{{{}}}{}", href, local)).ok()?);
            return Some(buf.as_ref().unwrap().as_ptr() as *const u8);
        }
        Some(name)
    }
    if target.is_null() || (*target).type_ != x::XML_ELEMENT_NODE {
        return Ok(None);
    }
    let root: *const x::xmlNode = if whole_doc {
        let fdoc = (*target).doc;
        if fdoc.is_null() {
            return Ok(None);
        }
        let mut c = (*fdoc).children as *const x::xmlNode;
        while !c.is_null() && (*c).type_ != x::XML_ELEMENT_NODE {
            c = (*c).next;
        }
        let mut a = target;
        while !a.is_null() && a != c {
            a = (*a).parent;
        }
        if c.is_null() || a.is_null() {
            return Ok(None);
        }
        c
    } else {
        target
    };
    let doc = x::htmlNewDocNoDtD(ptr::null(), ptr::null());
    if (*doc).encoding.is_null() {
        (*doc).encoding = x::xmlStrdup(b"UTF-8\0".as_ptr());
    }
    with_arena(|a| {
        a.adopt_dict(doc);
        a.register_doc(doc);
    });
    let mut ptrs: Vec<*mut x::xmlNode> = Vec::new();
    let mut found: Option<usize> = None;
    let mut stack: Vec<(*const x::xmlNode, isize)> = vec![(root, -1)];
    let mut kids: Vec<*const x::xmlNode> = Vec::new();
    let mut buf: Option<CString> = None;
    let mut abuf: Option<CString> = None;
    while let Some((n, parent)) = stack.pop() {
        let node: *mut x::xmlNode = match (*n).type_ {
            x::XML_ELEMENT_NODE => {
                if n == target {
                    found = Some(ptrs.len());
                }
                let Some(name) = qname((*n).name, (*n).ns, &mut buf) else { return Ok(None) };
                let el = x::xmlNewDocNode(doc, ptr::null_mut(), name, ptr::null());
                let mut a = (*n).properties;
                while !a.is_null() {
                    if (*a).type_ != x::XML_ATTRIBUTE_NODE {
                        return Ok(None);
                    }
                    let c = (*a).children;
                    let value = if c.is_null() {
                        b"\0".as_ptr()
                    } else if (*c).next.is_null() && (*c).type_ == x::XML_TEXT_NODE {
                        match ok((*c).content) {
                            Some(v) => v,
                            None => return Ok(None),
                        }
                    } else {
                        return Ok(None);
                    };
                    let Some(aname) = qname((*a).name, (*a).ns, &mut abuf) else { return Ok(None) };
                    if !el.is_null() {
                        x::xmlNewProp(el, aname, value);
                    }
                    a = (*a).next;
                }
                if !el.is_null() {
                    kids.clear();
                    let mut c = (*n).children as *const x::xmlNode;
                    while !c.is_null() {
                        kids.push(c);
                        c = (*c).next;
                    }
                    let me = ptrs.len() as isize;
                    for c in kids.iter().rev() {
                        stack.push((*c, me));
                    }
                }
                el
            }
            x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE => match ok((*n).content) {
                Some(c) => x::xmlNewDocText(doc, c),
                None => return Ok(None),
            },
            x::XML_COMMENT_NODE => match ok((*n).content) {
                Some(c) => x::xmlNewDocComment(doc, c),
                None => return Ok(None),
            },
            x::XML_PI_NODE => match (ok((*n).name), ok((*n).content)) {
                (Some(name), Some(c)) => x::xmlNewDocPI(doc, name, c),
                _ => return Ok(None),
            },
            x::XML_ENTITY_REF_NODE => {
                let Some(name) = ok((*n).name) else { return Ok(None) };
                let r = CString::new(format!("&{};", CStr::from_ptr(name as *const c_char).to_str().unwrap_or(""))).unwrap();
                x::xmlNewReference(doc, r.as_ptr() as *const u8)
            }
            _ => return Ok(None),
        };
        if node.is_null() {
            return Err(Error::value("could not create node"));
        }
        if parent == -1 {
            x::xmlDocSetRootElement(doc, node);
        } else {
            link_last(ptrs[parent as usize], node);
        }
        ptrs.push(node);
    }
    // root.tail: one text node after the root, as build_html_tree makes it
    let mut c = (*root).next as *const x::xmlNode;
    let mut tail: Option<Vec<u8>> = None;
    while !c.is_null() {
        match (*c).type_ {
            x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE => {
                let Some(p) = ok((*c).content) else { return Ok(None) };
                tail.get_or_insert_with(Vec::new).extend_from_slice(CStr::from_ptr(p as *const c_char).to_bytes());
            }
            x::XML_XINCLUDE_START | x::XML_XINCLUDE_END => {}
            _ => break,
        }
        c = (*c).next;
    }
    if let Some(t) = tail {
        let ct = CString::new(t).map_err(|_| Error::value("NUL in text"))?;
        let node = x::xmlNewDocText(doc, ct.as_ptr() as *const u8);
        let r = ptrs[0];
        let mut last = r;
        while !(*last).next.is_null() {
            last = (*last).next;
        }
        (*node).parent = (*r).parent;
        (*last).next = node;
        (*node).prev = last;
        (*doc).last = node;
        ptrs.push(node);
    }
    let Some(t) = found else { return Ok(None) };
    Ok(Some((Node(ptrs[t]), ptrs.into_iter().map(Node).collect())))
}

/// Is `p` the xmlNode of an element named `name`? (probing lxml's element layout)
///
/// # Safety
/// `p` is null or points to readable memory at least as large as an xmlNode header.
pub unsafe fn is_element_named(p: *const c_void, name: &str) -> bool {
    let n = p as *const x::xmlNode;
    if n.is_null() || (n as usize) % std::mem::align_of::<x::xmlNode>() != 0 || (*n).type_ != x::XML_ELEMENT_NODE {
        return false;
    }
    !(*n).name.is_null() && CStr::from_ptr((*n).name as *const c_char).to_bytes() == name.as_bytes()
}

/// The flat node list `_convert._flatten` builds from an lxml tree, read directly from the
/// libxml2 nodes of that tree (lxml's own libxml2: the node structures are only read).
///
/// `whole_doc`: flatten the document root element containing `target` (else `target` itself,
/// with its tail). Returns the nodes and the index of `target`, or None when the tree holds
/// something the Python walk would represent differently (attribute values that are not a
/// single text node, XInclude markers, invalid UTF-8, a target outside the root element):
/// the caller then uses the Python walk.
///
/// # Safety
/// `target` is the live xmlNode of an lxml element; the GIL is held (no concurrent changes).
pub unsafe fn flatten_foreign(target: *const c_void, whole_doc: bool) -> Option<(Vec<FlatNode>, usize)> {
    let target = target as *const x::xmlNode;
    unsafe fn s(p: *const u8) -> Option<String> {
        if p.is_null() {
            return Some(String::new());
        }
        CStr::from_ptr(p as *const c_char).to_str().ok().map(|v| v.to_string())
    }
    unsafe fn qname(name: *const u8, ns: *mut x::xmlNs) -> Option<String> {
        let local = s(name)?;
        if !ns.is_null() && !(*ns).href.is_null() {
            return Some(format!("{{{}}}{}", s((*ns).href)?, local));
        }
        Some(local)
    }
    if target.is_null() || (*target).type_ != x::XML_ELEMENT_NODE {
        return None;
    }
    let root: *const x::xmlNode = if whole_doc {
        let doc = (*target).doc;
        if doc.is_null() {
            return None;
        }
        // xmlDocGetRootElement
        let mut c = (*doc).children as *const x::xmlNode;
        while !c.is_null() && (*c).type_ != x::XML_ELEMENT_NODE {
            c = (*c).next;
        }
        // the target must be inside it
        let mut a = target;
        while !a.is_null() && a != c {
            a = (*a).parent;
        }
        if c.is_null() || a.is_null() {
            return None;
        }
        c
    } else {
        target
    };
    let mut out: Vec<FlatNode> = Vec::new();
    let mut found: Option<usize> = None;
    let mut stack: Vec<(*const x::xmlNode, isize)> = vec![(root, -1)];
    while let Some((n, parent)) = stack.pop() {
        let idx = out.len();
        match (*n).type_ {
            x::XML_ELEMENT_NODE => {
                if n == target {
                    found = Some(idx);
                }
                let mut attrs = Vec::new();
                let mut a = (*n).properties;
                while !a.is_null() {
                    if (*a).type_ != x::XML_ATTRIBUTE_NODE {
                        return None;
                    }
                    let value = {
                        let c = (*a).children;
                        if c.is_null() {
                            String::new()
                        } else if (*c).next.is_null() && (*c).type_ == x::XML_TEXT_NODE {
                            s((*c).content)?
                        } else {
                            return None;
                        }
                    };
                    attrs.push((qname((*a).name, (*a).ns)?, value));
                    a = (*a).next;
                }
                out.push(FlatNode { kind: FlatKind::Element, parent, name: qname((*n).name, (*n).ns)?, attrs, content: None });
                // children in reverse onto the stack: popped in document order
                let mut kids: Vec<*const x::xmlNode> = Vec::new();
                let mut c = (*n).children as *const x::xmlNode;
                while !c.is_null() {
                    kids.push(c);
                    c = (*c).next;
                }
                for c in kids.into_iter().rev() {
                    stack.push((c, idx as isize));
                }
            }
            x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE => {
                out.push(FlatNode { kind: FlatKind::Text, parent, name: String::new(), attrs: vec![], content: Some(s((*n).content)?) });
            }
            x::XML_COMMENT_NODE => {
                out.push(FlatNode { kind: FlatKind::Comment, parent, name: String::new(), attrs: vec![], content: Some(s((*n).content)?) });
            }
            x::XML_PI_NODE => {
                out.push(FlatNode { kind: FlatKind::Pi, parent, name: s((*n).name)?, attrs: vec![], content: Some(s((*n).content)?) });
            }
            x::XML_ENTITY_REF_NODE => {
                out.push(FlatNode { kind: FlatKind::Entity, parent, name: s((*n).name)?, attrs: vec![], content: None });
            }
            _ => return None,
        }
    }
    // root.tail: the text siblings following the root (lxml _collectText, XInclude markers skipped)
    let mut c = (*root).next as *const x::xmlNode;
    let mut tail: Option<String> = None;
    while !c.is_null() {
        match (*c).type_ {
            x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE => {
                tail.get_or_insert_with(String::new).push_str(&s((*c).content)?);
            }
            x::XML_XINCLUDE_START | x::XML_XINCLUDE_END => {}
            _ => break,
        }
        c = (*c).next;
    }
    if let Some(t) = tail {
        out.push(FlatNode { kind: FlatKind::Text, parent: -2, name: String::new(), attrs: vec![], content: Some(t) });
    }
    Some((out, found?))
}

/// link `node` as the last child of `parent` without merging adjacent text nodes
unsafe fn link_last(parent: *mut x::xmlNode, node: *mut x::xmlNode) {
    (*node).parent = parent;
    (*node).doc = (*parent).doc;
    let last = (*parent).last;
    if last.is_null() {
        (*parent).children = node;
        (*parent).last = node;
    } else {
        (*last).next = node;
        (*node).prev = last;
        (*parent).last = node;
    }
}

/// Build an HTML document reproducing a tree node by node (used to import lxml trees):
/// returns the root element.
pub fn build_html_tree(nodes: &[FlatNode]) -> Result<Node> {
    build_html_tree_nodes(nodes).map(|(root, _)| root)
}

/// build_html_tree, also returning the node built for each entry (in input order), so that a
/// call can operate on a given element of the rebuilt document
pub fn build_html_tree_nodes(nodes: &[FlatNode]) -> Result<(Node, Vec<Node>)> {
    let cstr = |s: &str| CString::new(s).map_err(|_| Error::value("All strings must be XML compatible: Unicode or ASCII, no NULL bytes or control characters"));
    unsafe {
        let doc = x::htmlNewDocNoDtD(ptr::null(), ptr::null());
        if (*doc).encoding.is_null() {
            (*doc).encoding = x::xmlStrdup(b"UTF-8\0".as_ptr());
        }
        with_arena(|a| {
            a.adopt_dict(doc);
            a.register_doc(doc);
        });
        let mut ptrs: Vec<*mut x::xmlNode> = Vec::with_capacity(nodes.len());
        let mut root: *mut x::xmlNode = ptr::null_mut();
        for n in nodes {
            let node = match n.kind {
                FlatKind::Element => {
                    let name = cstr(&n.name)?;
                    let el = x::xmlNewDocNode(doc, ptr::null_mut(), name.as_ptr() as *const u8, ptr::null());
                    for (k, v) in &n.attrs {
                        let ck = cstr(k)?;
                        let cv = cstr(v)?;
                        x::xmlNewProp(el, ck.as_ptr() as *const u8, cv.as_ptr() as *const u8);
                    }
                    el
                }
                FlatKind::Text => {
                    let c = cstr(n.content.as_deref().unwrap_or(""))?;
                    x::xmlNewDocText(doc, c.as_ptr() as *const u8)
                }
                FlatKind::Comment => {
                    let c = cstr(n.content.as_deref().unwrap_or(""))?;
                    x::xmlNewDocComment(doc, c.as_ptr() as *const u8)
                }
                FlatKind::Pi => {
                    let name = cstr(&n.name)?;
                    let c = n.content.as_deref().map(cstr).transpose()?;
                    x::xmlNewDocPI(doc, name.as_ptr() as *const u8, c.as_ref().map_or(ptr::null(), |c| c.as_ptr() as *const u8))
                }
                FlatKind::Entity => {
                    let name = cstr(&format!("&{};", n.name))?;
                    x::xmlNewReference(doc, name.as_ptr() as *const u8)
                }
            };
            if node.is_null() {
                return Err(Error::value("could not create node"));
            }
            match n.parent {
                -1 => {
                    x::xmlDocSetRootElement(doc, node);
                    root = node;
                }
                -2 => {
                    if root.is_null() {
                        return Err(Error::value("tail without root"));
                    }
                    let mut last = root;
                    while !(*last).next.is_null() {
                        last = (*last).next;
                    }
                    (*node).parent = (*root).parent;
                    (*last).next = node;
                    (*node).prev = last;
                    (*doc).last = node;
                }
                p if p >= 0 && (p as usize) < ptrs.len() => link_last(ptrs[p as usize], node),
                _ => return Err(Error::value("invalid parent index")),
            }
            ptrs.push(node);
        }
        if root.is_null() {
            return Err(Error::value("no root element"));
        }
        Ok((Node(root), ptrs.into_iter().map(Node).collect()))
    }
}

/// `etree.Element(tag)`
pub fn element(tag: &str) -> Result<Node> {
    new_element_ext(tag, false, &[])
}

/// `lxml.html.Element(tag)`
pub fn html_element(tag: &str) -> Result<Node> {
    new_element_ext(tag, true, &[])
}

fn init_attributes(n: Node, is_html: bool, attrs: &[(&str, &str)]) -> Result<()> {
    let mut seen: Vec<&str> = Vec::new();
    for &(k, v) in attrs {
        if seen.contains(&k) {
            continue;
        }
        seen.push(k);
        let (ns, name) = split_ns_tag(k)?;
        if !is_html && !xml_name_is_valid(name) {
            return Err(Error::value(format!("Invalid attribute name '{}'", name)));
        }
        if ns.is_some() {
            return Err(Error::value("namespaced attributes are not supported"));
        }
        let cv = utf8_cstring(v)?;
        let cn = CString::new(name).map_err(|_| Error::value("Invalid attribute name"))?;
        unsafe {
            x::xmlNewProp(n.0, cn.as_ptr() as *const u8, cv.as_ptr() as *const u8);
        }
    }
    Ok(())
}

/// `etree.SubElement(parent, tag, attrib)` (attributes in the given order)
pub fn sub_element_attrs(parent: Node, tag: &str, attrs: &[(&str, &str)]) -> Result<Node> {
    let (ns, name) = split_ns_tag(tag)?;
    let is_html = parent.doc_is_html();
    if is_html {
        if !html_name_is_valid(name) {
            return Err(Error::value(format!("Invalid HTML tag name '{}'", name)));
        }
    } else if !xml_name_is_valid(name) {
        return Err(Error::value(format!("Invalid tag name '{}'", name)));
    }
    if ns.is_some() {
        return Err(Error::value("namespaced tags are not supported"));
    }
    let cname = CString::new(name).map_err(|_| Error::value("Invalid tag name"))?;
    unsafe {
        let node = x::xmlNewDocNode(parent.doc_ptr(), ptr::null_mut(), cname.as_ptr() as *const u8, ptr::null());
        x::xmlAddChild(parent.0, node);
        let n = Node(node);
        init_attributes(n, is_html, attrs)?;
        Ok(n)
    }
}

pub fn sub_element(parent: Node, tag: &str) -> Result<Node> {
    sub_element_attrs(parent, tag, &[])
}

// ---------------------------------------------------------------------------
// strip_tags / strip_elements (cleanup.pxi)
// ---------------------------------------------------------------------------

/// `etree.strip_tags(elem, *tags)` (on an element, not an ElementTree)
pub fn strip_tags(root: Node, tags: Tags) {
    if let Tags::Names(n) = tags {
        if n.is_empty() {
            return;
        }
    }
    // nothing to strip when none of the names occurs in the document (see Tags::resolve)
    let tags = match unsafe { tags.clone().resolve(root.0) } {
        Some(t) => t,
        None if check_skip() => tags,
        None => return,
    };
    unsafe {
        let top = root.0;
        let mut c_node = top;
        // BEGIN_FOR_EACH_ELEMENT_FROM(c_node, c_node, 1)
        if !is_element_like(c_node) {
            return;
        }
        while !c_node.is_null() {
            if (*c_node).type_ == x::XML_ELEMENT_NODE {
                let mut c_child = find_child_forwards(c_node, 0);
                while !c_child.is_null() {
                    if !tags.matches(c_child) {
                        c_child = next_element(c_child);
                        continue;
                    }
                    if (*c_child).type_ == x::XML_ELEMENT_NODE {
                        let mut c_next = find_child_forwards(c_child, 0);
                        if c_next.is_null() {
                            c_next = next_element(c_child);
                        }
                        replace_node_by_children(c_child);
                        with_arena(|a| a.register_orphan(c_child));
                        c_child = c_next;
                    } else {
                        let c_next = next_element(c_child);
                        x::xmlUnlinkNode(c_child);
                        with_arena(|a| a.register_orphan(c_child));
                        c_child = c_next;
                    }
                }
            }
            c_node = traverse_to_next(top, c_node);
        }
    }
}

unsafe fn replace_node_by_children(c_node: *mut x::xmlNode) {
    if (*c_node).children.is_null() {
        x::xmlUnlinkNode(c_node);
        return;
    }
    let c_parent = (*c_node).parent;
    let mut c_child = (*c_node).children;
    while !c_child.is_null() {
        (*c_child).parent = c_parent;
        c_child = (*c_child).next;
    }
    if (*c_node).prev.is_null() {
        (*c_parent).children = (*c_node).children;
    } else {
        (*(*c_node).prev).next = (*c_node).children;
        (*(*c_node).children).prev = (*c_node).prev;
    }
    if (*c_node).next.is_null() {
        (*c_parent).last = (*c_node).last;
    } else {
        (*(*c_node).next).prev = (*c_node).last;
        (*(*c_node).last).next = (*c_node).next;
    }
    (*c_node).children = ptr::null_mut();
    (*c_node).last = ptr::null_mut();
    (*c_node).parent = ptr::null_mut();
    (*c_node).next = ptr::null_mut();
    (*c_node).prev = ptr::null_mut();
}

/// `etree.strip_elements(elem, *tags, with_tail=...)`
pub fn strip_elements(root: Node, tags: Tags, with_tail: bool) {
    if let Tags::Names(n) = tags {
        if n.is_empty() {
            return;
        }
    }
    unsafe {
        let top = root.0;
        let mut c_node = top;
        if !is_element_like(c_node) {
            return;
        }
        while !c_node.is_null() {
            if (*c_node).type_ == x::XML_ELEMENT_NODE {
                let mut c_child = find_child_forwards(c_node, 0);
                while !c_child.is_null() {
                    let c_next = next_element(c_child);
                    if tags.matches(c_child) {
                        if (*c_child).type_ == x::XML_ELEMENT_NODE {
                            if !with_tail {
                                x::xmlUnlinkNode(c_child);
                            }
                            // _removeNode
                            let tail_next = (*c_child).next;
                            x::xmlUnlinkNode(c_child);
                            move_tail(tail_next, c_child);
                            with_arena(|a| a.register_orphan(c_child));
                        } else {
                            if with_tail {
                                Node::remove_text((*c_child).next);
                            }
                            x::xmlUnlinkNode(c_child);
                            with_arena(|a| a.register_orphan(c_child));
                        }
                    }
                    c_child = c_next;
                }
            }
            c_node = traverse_to_next(top, c_node);
        }
    }
}

// ---------------------------------------------------------------------------
// parsing
// ---------------------------------------------------------------------------

pub const HTML_DEFAULT_OPTIONS: c_int = x::HTML_PARSE_RECOVER | x::HTML_PARSE_NONET | x::HTML_PARSE_COMPACT;

/// Parse an HTML document (UTF-8 bytes) like lxml's HTMLParser used by trafilatura.
/// Returns the document root element, or Err(ParserError) like `etree.fromstring`.
pub fn parse_html_document(data: &[u8], encoding: Option<&str>, remove_comments: bool, remove_pis: bool,
                           default_doctype: bool) -> Result<Option<Node>> {
    let enc = encoding.map(|e| CString::new(e).unwrap());
    let mut options = HTML_DEFAULT_OPTIONS;
    if !default_doctype {
        options |= x::HTML_PARSE_NODEFDTD;
    }
    unsafe {
        let dict = with_arena(|a| a.dict());
        let doc = x::trs_parse_html(
            data.as_ptr() as *const c_char,
            data.len() as c_int,
            enc.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            options,
            dict,
            remove_comments as c_int,
            remove_pis as c_int,
        );
        if doc.is_null() {
            return Err(Error::parser("Document is empty"));
        }
        with_arena(|a| {
            a.adopt_dict(doc);
            a.register_doc(doc);
        });
        Ok(Node::from_ptr(x::xmlDocGetRootElement(doc)))
    }
}

/// `etree.fromstring(text, XMLParser(remove_blank_text=...))`
pub fn parse_xml_document(data: &[u8], remove_blank_text: bool) -> Result<Node> {
    let mut options = x::XML_PARSE_NOENT | x::XML_PARSE_NOCDATA | x::XML_PARSE_NONET | x::XML_PARSE_COMPACT
        | x::XML_PARSE_BIG_LINES;
    if remove_blank_text {
        options |= x::XML_PARSE_NOBLANKS;
    }
    unsafe {
        let dict = with_arena(|a| a.dict());
        let doc = x::trs_parse_xml(
            data.as_ptr() as *const c_char,
            data.len() as c_int,
            ptr::null(),
            options,
            dict,
            0,
            0,
            1,
        );
        if doc.is_null() {
            return Err(Error::parser("XMLSyntaxError"));
        }
        with_arena(|a| {
            a.adopt_dict(doc);
            a.register_doc(doc);
        });
        Node::from_ptr(x::xmlDocGetRootElement(doc)).ok_or_else(|| Error::parser("Document is empty"))
    }
}

/// `etree.fromstring(text.encode("utf-8"), XMLParser(encoding="utf-8", resolve_entities=False,
/// no_network=True, recover=True))`: None on XMLSyntaxError or without a root element
pub fn parse_xml_recover(data: &[u8]) -> Option<Node> {
    let options = x::XML_PARSE_NOCDATA | x::XML_PARSE_NONET | x::XML_PARSE_COMPACT | x::XML_PARSE_BIG_LINES | x::XML_PARSE_RECOVER;
    let enc = CString::new("utf-8").unwrap();
    unsafe {
        let dict = with_arena(|a| a.dict());
        let doc = x::trs_parse_xml(data.as_ptr() as *const c_char, data.len() as c_int, enc.as_ptr(), options, dict, 0, 0, 1);
        if doc.is_null() {
            return None;
        }
        with_arena(|a| {
            a.adopt_dict(doc);
            a.register_doc(doc);
        });
        Node::from_ptr(x::xmlDocGetRootElement(doc))
    }
}

pub fn validate_dtd(root: Node, dtd_path: &str) -> bool {
    validate_dtd_err(root, dtd_path).0
}

/// DTD validation with lxml's `error_log.last_error` as text when invalid
/// ("<string>:1:0:ERROR:VALID:DTD_UNKNOWN_ELEM: No declaration for element foo")
pub fn validate_dtd_err(root: Node, dtd_path: &str) -> (bool, Option<String>) {
    let p = CString::new(dtd_path).unwrap();
    let ok = unsafe { x::trs_validate_dtd_file(root.doc_ptr(), p.as_ptr()) == 1 };
    if ok {
        return (true, None);
    }
    unsafe {
        let (mut code, mut domain, mut level, mut line, mut col) = (0, 0, 0, 0, 0);
        let (mut msg, mut file): (*const c_char, *const c_char) = (ptr::null(), ptr::null());
        if x::trs_last_error(&mut code, &mut domain, &mut level, &mut line, &mut col, &mut msg, &mut file) == 0 {
            return (false, None);
        }
        let mut message = if msg.is_null() { "unknown error".to_string() } else { CStr::from_ptr(msg).to_string_lossy().into_owned() };
        if message.ends_with('\n') {
            message.pop();
        }
        let filename = if file.is_null() { "<string>".to_string() } else { CStr::from_ptr(file).to_string_lossy().into_owned() };
        let text = format!(
            "{}:{}:{}:{}:{}:{}: {}",
            filename,
            line,
            col,
            crate::xmlerror_names::level_name(level),
            crate::xmlerror_names::domain_name(domain),
            crate::xmlerror_names::type_name(code),
            message
        );
        (false, Some(text))
    }
}

#[cfg(test)]
mod libxml2_patch_tests {
    #[test]
    fn html_lookup_tables_match_bsearch() {
        super::init();
        assert_eq!(unsafe { libxml2_sys::trs_html_lookup_selftest() }, 0);
    }
}
