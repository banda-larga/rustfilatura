//! Minimal hand-written FFI bindings to the vendored libxml2 2.14.6.
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use libc::{c_char, c_double, c_int, c_uint, c_ushort, c_void, size_t};

pub type xmlChar = u8;

pub const XML_ELEMENT_NODE: c_int = 1;
pub const XML_ATTRIBUTE_NODE: c_int = 2;
pub const XML_TEXT_NODE: c_int = 3;
pub const XML_CDATA_SECTION_NODE: c_int = 4;
pub const XML_ENTITY_REF_NODE: c_int = 5;
pub const XML_ENTITY_NODE: c_int = 6;
pub const XML_PI_NODE: c_int = 7;
pub const XML_COMMENT_NODE: c_int = 8;
pub const XML_DOCUMENT_NODE: c_int = 9;
pub const XML_DOCUMENT_TYPE_NODE: c_int = 10;
pub const XML_DOCUMENT_FRAG_NODE: c_int = 11;
pub const XML_NOTATION_NODE: c_int = 12;
pub const XML_HTML_DOCUMENT_NODE: c_int = 13;
pub const XML_DTD_NODE: c_int = 14;
pub const XML_NAMESPACE_DECL: c_int = 18;
pub const XML_XINCLUDE_START: c_int = 19;
pub const XML_XINCLUDE_END: c_int = 20;

// parser options
pub const XML_PARSE_RECOVER: c_int = 1 << 0;
pub const XML_PARSE_NOENT: c_int = 1 << 1;
pub const XML_PARSE_NOBLANKS: c_int = 1 << 8;
pub const XML_PARSE_NONET: c_int = 1 << 11;
pub const XML_PARSE_NOCDATA: c_int = 1 << 14;
pub const XML_PARSE_COMPACT: c_int = 1 << 16;
pub const XML_PARSE_HUGE: c_int = 1 << 19;
pub const XML_PARSE_BIG_LINES: c_int = 1 << 22;
pub const HTML_PARSE_RECOVER: c_int = 1 << 0;
pub const HTML_PARSE_NODEFDTD: c_int = 1 << 2;
pub const HTML_PARSE_NOBLANKS: c_int = 1 << 8;
pub const HTML_PARSE_NONET: c_int = 1 << 11;
pub const HTML_PARSE_COMPACT: c_int = 1 << 16;

#[repr(C)]
pub struct xmlNs {
    pub next: *mut xmlNs,
    pub type_: c_int,
    pub href: *const xmlChar,
    pub prefix: *const xmlChar,
    pub _private: *mut c_void,
    pub context: *mut xmlDoc,
}

#[repr(C)]
pub struct xmlAttr {
    pub _private: *mut c_void,
    pub type_: c_int,
    pub name: *const xmlChar,
    pub children: *mut xmlNode,
    pub last: *mut xmlNode,
    pub parent: *mut xmlNode,
    pub next: *mut xmlAttr,
    pub prev: *mut xmlAttr,
    pub doc: *mut xmlDoc,
    pub ns: *mut xmlNs,
    pub atype: c_int,
    pub psvi: *mut c_void,
    pub id: *mut c_void,
}

#[repr(C)]
pub struct xmlNode {
    pub _private: *mut c_void,
    pub type_: c_int,
    pub name: *const xmlChar,
    pub children: *mut xmlNode,
    pub last: *mut xmlNode,
    pub parent: *mut xmlNode,
    pub next: *mut xmlNode,
    pub prev: *mut xmlNode,
    pub doc: *mut xmlDoc,
    pub ns: *mut xmlNs,
    pub content: *mut xmlChar,
    pub properties: *mut xmlAttr,
    pub nsDef: *mut xmlNs,
    pub psvi: *mut c_void,
    pub line: c_ushort,
    pub extra: c_ushort,
}

#[repr(C)]
pub struct xmlDoc {
    pub _private: *mut c_void,
    pub type_: c_int,
    pub name: *mut c_char,
    pub children: *mut xmlNode,
    pub last: *mut xmlNode,
    pub parent: *mut xmlNode,
    pub next: *mut xmlNode,
    pub prev: *mut xmlNode,
    pub doc: *mut xmlDoc,
    pub compression: c_int,
    pub standalone: c_int,
    pub intSubset: *mut c_void,
    pub extSubset: *mut c_void,
    pub oldNs: *mut xmlNs,
    pub version: *const xmlChar,
    pub encoding: *const xmlChar,
    pub ids: *mut c_void,
    pub refs: *mut c_void,
    pub URL: *const xmlChar,
    pub charset: c_int,
    pub dict: *mut xmlDict,
    pub psvi: *mut c_void,
    pub parseFlags: c_int,
    pub properties: c_int,
}

#[repr(C)]
pub struct xmlDict {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct xmlXPathContext {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct xmlXPathParserContext {
    _opaque: [u8; 0],
}
#[repr(C)]
pub struct xmlXPathCompExpr {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct xmlNodeSet {
    pub nodeNr: c_int,
    pub nodeMax: c_int,
    pub nodeTab: *mut *mut xmlNode,
}

pub const XPATH_UNDEFINED: c_int = 0;
pub const XPATH_NODESET: c_int = 1;
pub const XPATH_BOOLEAN: c_int = 2;
pub const XPATH_NUMBER: c_int = 3;
pub const XPATH_STRING: c_int = 4;
pub const XPATH_INVALID_ARITY: c_int = 12;
pub const XPATH_INVALID_TYPE: c_int = 11;

#[repr(C)]
pub struct xmlXPathObject {
    pub type_: c_int,
    pub nodesetval: *mut xmlNodeSet,
    pub boolval: c_int,
    pub floatval: c_double,
    pub stringval: *mut xmlChar,
    pub user: *mut c_void,
    pub index: c_int,
    pub user2: *mut c_void,
    pub index2: c_int,
}

pub type xmlXPathFunction =
    Option<unsafe extern "C" fn(ctxt: *mut xmlXPathParserContext, nargs: c_int)>;

extern "C" {
    // shim
    pub fn trs_init();
    pub fn trs_fast_copy(node: *mut xmlNode, doc: *mut xmlDoc) -> *mut xmlNode;
    pub fn trs_html_lookup_selftest() -> c_int;
    pub fn trs_doc_has_attr_decls(doc: *mut xmlDoc) -> c_int;
    pub fn trs_set_region_check(f: Option<unsafe extern "C" fn(*const c_void) -> c_int>);
    pub fn trs_thread_init();
    pub fn trs_free(p: *mut c_void);
    pub fn trs_parse_html(buf: *const c_char, len: c_int, encoding: *const c_char, options: c_int,
                          dict: *mut xmlDict, remove_comments: c_int, remove_pis: c_int) -> *mut xmlDoc;
    pub fn trs_parse_xml(buf: *const c_char, len: c_int, encoding: *const c_char, options: c_int,
                         dict: *mut xmlDict, remove_comments: c_int, remove_pis: c_int,
                         strip_cdata: c_int) -> *mut xmlDoc;
    pub fn trs_tostring(node: *mut xmlNode, method: c_int, encoding: *const c_char,
                        write_declaration: c_int, pretty: c_int, with_tail: c_int,
                        out_len: *mut c_int) -> *mut xmlChar;
    pub fn trs_text_tostring(node: *mut xmlNode, with_tail: c_int, out_len: *mut c_int) -> *mut xmlChar;
    pub fn trs_xpath_parser_context(ctxt: *mut xmlXPathParserContext) -> *mut xmlXPathContext;
    pub fn trs_xpath_set_error(ctxt: *mut xmlXPathParserContext, err: c_int);
    pub fn trs_xpath_value_nr(ctxt: *mut xmlXPathParserContext) -> c_int;
    pub fn trs_xpath_ctxt_set_node(ctxt: *mut xmlXPathContext, doc: *mut xmlDoc, node: *mut xmlNode);
    pub fn trs_xpath_ctxt_user_data(ctxt: *mut xmlXPathContext) -> *mut c_void;
    pub fn trs_xpath_ctxt_set_user_data(ctxt: *mut xmlXPathContext, data: *mut c_void);
    pub fn trs_doc_kind(node: *mut xmlNode) -> c_int;
    pub fn trs_attached_root(node: *mut xmlNode) -> *mut xmlNode;
    pub fn trs_last_error(
        code: *mut c_int,
        domain: *mut c_int,
        level: *mut c_int,
        line: *mut c_int,
        col: *mut c_int,
        msg: *mut *const c_char,
        file: *mut *const c_char,
    ) -> c_int;
    pub fn trs_validate_dtd_file(doc: *mut xmlDoc, path: *const c_char) -> c_int;

    // dict
    pub fn xmlDictCreate() -> *mut xmlDict;
    pub fn xmlDictReference(dict: *mut xmlDict) -> c_int;
    pub fn xmlDictFree(dict: *mut xmlDict);
    pub fn xmlDictLookup(dict: *mut xmlDict, name: *const xmlChar, len: c_int) -> *const xmlChar;
    pub fn xmlDictOwns(dict: *mut xmlDict, s: *const xmlChar) -> c_int;
    pub fn xmlDictExists(dict: *mut xmlDict, name: *const xmlChar, len: c_int) -> *const xmlChar;
    pub fn xmlDictSize(dict: *mut xmlDict) -> size_t;

    // tree
    pub fn xmlNewDoc(version: *const xmlChar) -> *mut xmlDoc;
    pub fn htmlNewDocNoDtD(uri: *const xmlChar, external_id: *const xmlChar) -> *mut xmlDoc;
    pub fn xmlFreeDoc(doc: *mut xmlDoc);
    pub fn xmlCopyDoc(doc: *mut xmlDoc, recursive: c_int) -> *mut xmlDoc;
    pub fn xmlNewDocNode(doc: *mut xmlDoc, ns: *mut xmlNs, name: *const xmlChar,
                         content: *const xmlChar) -> *mut xmlNode;
    pub fn xmlNewDocText(doc: *const xmlDoc, content: *const xmlChar) -> *mut xmlNode;
    pub fn xmlNewReference(doc: *const xmlDoc, name: *const xmlChar) -> *mut xmlNode;
    pub fn xmlNewDocComment(doc: *mut xmlDoc, content: *const xmlChar) -> *mut xmlNode;
    pub fn xmlNewDocPI(doc: *mut xmlDoc, name: *const xmlChar, content: *const xmlChar) -> *mut xmlNode;
    pub fn xmlAddChild(parent: *mut xmlNode, cur: *mut xmlNode) -> *mut xmlNode;
    pub fn xmlAddNextSibling(cur: *mut xmlNode, elem: *mut xmlNode) -> *mut xmlNode;
    pub fn xmlAddPrevSibling(cur: *mut xmlNode, elem: *mut xmlNode) -> *mut xmlNode;
    pub fn xmlUnlinkNode(cur: *mut xmlNode);
    pub fn xmlFreeNode(cur: *mut xmlNode);
    pub fn xmlReplaceNode(old: *mut xmlNode, cur: *mut xmlNode) -> *mut xmlNode;
    pub fn xmlDocCopyNode(node: *mut xmlNode, doc: *mut xmlDoc, extended: c_int) -> *mut xmlNode;
    pub fn xmlCopyNode(node: *mut xmlNode, extended: c_int) -> *mut xmlNode;
    pub fn xmlDocSetRootElement(doc: *mut xmlDoc, root: *mut xmlNode) -> *mut xmlNode;
    pub fn xmlDocGetRootElement(doc: *const xmlDoc) -> *mut xmlNode;
    pub fn xmlNodeSetName(cur: *mut xmlNode, name: *const xmlChar);
    pub fn xmlNodeGetContent(cur: *const xmlNode) -> *mut xmlChar;
    pub fn xmlNodeSetContent(cur: *mut xmlNode, content: *const xmlChar) -> c_int;
    pub fn xmlSetTreeDoc(tree: *mut xmlNode, doc: *mut xmlDoc) -> c_int;
    pub fn xmlGetNsProp(node: *const xmlNode, name: *const xmlChar, ns: *const xmlChar) -> *mut xmlChar;
    pub fn xmlHasNsProp(node: *const xmlNode, name: *const xmlChar, ns: *const xmlChar) -> *mut xmlAttr;
    pub fn xmlSetNsProp(node: *mut xmlNode, ns: *mut xmlNs, name: *const xmlChar,
                        value: *const xmlChar) -> *mut xmlAttr;
    pub fn xmlRemoveProp(cur: *mut xmlAttr) -> c_int;
    pub fn xmlNewProp(node: *mut xmlNode, name: *const xmlChar, value: *const xmlChar) -> *mut xmlAttr;
    pub fn xmlNodeListGetString(doc: *mut xmlDoc, list: *const xmlNode, inLine: c_int) -> *mut xmlChar;
    pub fn xmlValidateNameValue(value: *const xmlChar) -> c_int;
    pub fn xmlValidateNCName(value: *const xmlChar, space: c_int) -> c_int;
    pub fn xmlNewNs(node: *mut xmlNode, href: *const xmlChar, prefix: *const xmlChar) -> *mut xmlNs;
    pub fn xmlSearchNsByHref(doc: *mut xmlDoc, node: *mut xmlNode, href: *const xmlChar) -> *mut xmlNs;
    pub fn xmlStrdup(s: *const xmlChar) -> *mut xmlChar;
    pub fn xmlResetLastError();
    pub fn xmlMemSetup(
        free_func: Option<unsafe extern "C" fn(*mut c_void)>,
        malloc_func: Option<unsafe extern "C" fn(usize) -> *mut c_void>,
        realloc_func: Option<unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void>,
        strdup_func: Option<unsafe extern "C" fn(*const c_char) -> *mut c_char>,
    ) -> c_int;

    // xpath
    pub fn xmlXPathNewContext(doc: *mut xmlDoc) -> *mut xmlXPathContext;
    pub fn xmlXPathFreeContext(ctxt: *mut xmlXPathContext);
    pub fn xmlXPathCtxtCompile(ctxt: *mut xmlXPathContext, s: *const xmlChar) -> *mut xmlXPathCompExpr;
    pub fn xmlXPathCompiledEval(comp: *mut xmlXPathCompExpr, ctxt: *mut xmlXPathContext) -> *mut xmlXPathObject;
    pub fn xmlXPathEvalExpression(s: *const xmlChar, ctxt: *mut xmlXPathContext) -> *mut xmlXPathObject;
    pub fn xmlXPathFreeCompExpr(comp: *mut xmlXPathCompExpr);
    pub fn xmlXPathFreeObject(obj: *mut xmlXPathObject);
    pub fn xmlXPathRegisterNs(ctxt: *mut xmlXPathContext, prefix: *const xmlChar,
                              ns_uri: *const xmlChar) -> c_int;
    pub fn xmlXPathRegisterFuncNS(ctxt: *mut xmlXPathContext, name: *const xmlChar,
                                  ns_uri: *const xmlChar, f: xmlXPathFunction) -> c_int;
    pub fn xmlXPathValuePop(ctxt: *mut xmlXPathParserContext) -> *mut xmlXPathObject;
    pub fn xmlXPathValuePush(ctxt: *mut xmlXPathParserContext, value: *mut xmlXPathObject) -> c_int;
    pub fn xmlXPathNewBoolean(val: c_int) -> *mut xmlXPathObject;
    pub fn xmlXPathCastNumberToString(val: c_double) -> *mut xmlChar;
    pub fn xmlXPathContextSetCache(ctxt: *mut xmlXPathContext, active: c_int, value: c_int,
                                   options: c_int) -> c_int;
}

pub fn version() -> &'static str {
    "2.14.6"
}

pub fn _unused(_: c_uint) {}
