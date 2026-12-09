/*
 * Small C shim for trafilatura-rs: reproduces the exact libxml2 call
 * sequences used by lxml 6.2.1 (parser setup, serialization helpers).
 */
#include "libxml.h"
#include <string.h>
#include <libxml/parser.h>
#include <libxml/parserInternals.h>
#include <libxml/HTMLparser.h>
#include <libxml/HTMLtree.h>
#include <libxml/tree.h>
#include <libxml/xmlsave.h>
#include <libxml/xmlIO.h>
#include <libxml/xmlerror.h>
#include <libxml/dict.h>
#include <libxml/SAX2.h>
#include <libxml/xpath.h>
#include <libxml/xpathInternals.h>
#include <libxml/valid.h>

static void trs_silent_error(void *ctx, const xmlError *error) {
    (void)ctx; (void)error;
}

static void trs_generic_silent(void *ctx, const char *msg, ...) {
    (void)ctx; (void)msg;
}

void trs_html_build_lookup_tables(void);

void trs_init(void) {
    xmlInitParser();
    trs_html_build_lookup_tables();
    /* lxml routes errors to its own error log; we just silence them */
    xmlSetStructuredErrorFunc(NULL, trs_silent_error);
    xmlSetGenericErrorFunc(NULL, trs_generic_silent);
}

void trs_thread_init(void) {
    xmlSetStructuredErrorFunc(NULL, trs_silent_error);
    xmlSetGenericErrorFunc(NULL, trs_generic_silent);
}

void trs_free(void *p) { xmlFree(p); }

/*
 * HTML parsing as done by lxml.html.HTMLParser(collect_ids=False, default_doctype=False,
 * encoding="utf-8", remove_comments=True, remove_pis=True) and _parseUnicodeDoc/_parseDoc.
 * Returns NULL if libxml2 returned no document.
 */
/* startDocument for HTML: the document gets the parser's dictionary from the start, so that
   xmlNewDocNode/xmlNewPropInternal intern element and attribute names (libxml2 leaves HTML
   documents without one: "It would be useful to allow this feature"). Text handling depends on
   ctxt->dictNames, which stays 0: only where names are stored changes, not the tree. */
static void trs_html_start_document(void *ctx) {
    xmlParserCtxtPtr ctxt = (xmlParserCtxtPtr) ctx;
    xmlSAX2StartDocument(ctx);
    if (ctxt->myDoc != NULL && ctxt->myDoc->dict == NULL && ctxt->dict != NULL) {
        ctxt->myDoc->dict = ctxt->dict;
        xmlDictReference(ctxt->dict);
    }
}

xmlDocPtr trs_parse_html(const char *buf, int len, const char *encoding, int options,
                         xmlDictPtr dict, int remove_comments, int remove_pis) {
    htmlParserCtxtPtr ctxt;
    xmlDocPtr result;
    int orig_options;

    ctxt = htmlNewParserCtxt();
    if (ctxt == NULL)
        return NULL;
    xmlCtxtSetErrorHandler(ctxt, trs_silent_error, NULL);
    if (dict != NULL)
        xmlCtxtSetDict(ctxt, dict);
    if (remove_comments)
        ctxt->sax->comment = NULL;
    if (remove_pis)
        ctxt->sax->processingInstruction = NULL;
    /* strip_cdata */
    ctxt->sax->cdataBlock = NULL;
    if (dict != NULL)
        ctxt->sax->startDocument = trs_html_start_document;
    orig_options = ctxt->options;
    result = htmlCtxtReadMemory(ctxt, buf, len, NULL, encoding, options);
    ctxt->options = orig_options;
    if (result != NULL && result->encoding == NULL)
        result->encoding = xmlStrdup((const xmlChar *)"UTF-8");
    htmlFreeParserCtxt(ctxt);
    return result;
}

/*
 * XML parsing (lxml XMLParser). recover: whether XML_PARSE_RECOVER is set;
 * on non-recover parse with errors the document is discarded like lxml does.
 */
xmlDocPtr trs_parse_xml(const char *buf, int len, const char *encoding, int options,
                        xmlDictPtr dict, int remove_comments, int remove_pis,
                        int strip_cdata) {
    xmlParserCtxtPtr ctxt;
    xmlDocPtr result;
    int orig_options;
    int recover = options & XML_PARSE_RECOVER;

    ctxt = xmlNewParserCtxt();
    if (ctxt == NULL)
        return NULL;
    xmlCtxtSetErrorHandler(ctxt, trs_silent_error, NULL);
    if (dict != NULL)
        xmlCtxtSetDict(ctxt, dict);
    if (remove_comments)
        ctxt->sax->comment = NULL;
    if (remove_pis)
        ctxt->sax->processingInstruction = NULL;
    if (strip_cdata)
        ctxt->sax->cdataBlock = NULL;
    orig_options = ctxt->options;
    result = xmlCtxtReadMemory(ctxt, buf, len, NULL, encoding, options);
    ctxt->options = orig_options;
    if (result != NULL && !recover) {
        if (!(ctxt->wellFormed && ctxt->lastError.level < XML_ERR_ERROR)) {
            xmlFreeDoc(result);
            result = NULL;
        }
    }
    if (result != NULL && result->encoding == NULL)
        result->encoding = xmlStrdup((const xmlChar *)"UTF-8");
    xmlFreeParserCtxt(ctxt);
    return result;
}

/* ---- serialization: port of lxml serializer.pxi (_writeNodeToBuffer etc.) ---- */

#define TRS_METHOD_XML 0
#define TRS_METHOD_HTML 1

static int trs_is_element(xmlNodePtr n) {
    return n->type == XML_ELEMENT_NODE || n->type == XML_COMMENT_NODE ||
           n->type == XML_ENTITY_REF_NODE || n->type == XML_PI_NODE;
}

static int trs_is_element_or_xinclude(xmlNodePtr n) {
    return trs_is_element(n) || n->type == XML_XINCLUDE_START || n->type == XML_XINCLUDE_END;
}

static void trs_copy_parent_namespaces(xmlNodePtr from, xmlNodePtr to) {
    xmlNodePtr parent = from->parent;
    while (parent && (trs_is_element_or_xinclude(parent) || parent->type == XML_DOCUMENT_NODE)) {
        xmlNsPtr ns = parent->nsDef;
        while (ns) {
            xmlNewNs(to, ns->href, ns->prefix);
            ns = ns->next;
        }
        parent = parent->parent;
    }
}

static void trs_write_tail(xmlOutputBufferPtr buf, xmlNodePtr node, const char *encoding,
                           int method, int pretty) {
    node = node->next;
    while (node && !buf->error &&
           (node->type == XML_TEXT_NODE || node->type == XML_CDATA_SECTION_NODE)) {
        if (method == TRS_METHOD_HTML)
            htmlNodeDumpFormatOutput(buf, node->doc, node, encoding, pretty);
        else
            xmlNodeDumpOutput(buf, node->doc, node, 0, pretty, encoding);
        node = node->next;
    }
}

/*
 * Serialize an element like lxml's _tostring() for an _Element (write_complete_document=0,
 * no doctype). encoding NULL means "unicode" (raw UTF-8 output).
 * Returns a malloc'ed (xmlMalloc) buffer and its length, or NULL on error.
 */
xmlChar *trs_tostring(xmlNodePtr node, int method, const char *encoding, int write_declaration,
                      int pretty, int with_tail, int *out_len) {
    xmlCharEncodingHandlerPtr enchandler = NULL;
    xmlOutputBufferPtr buf;
    xmlNodePtr nsdecl;
    xmlBufPtr result_buffer;
    xmlChar *result = NULL;
    const xmlChar *content;
    size_t use;
    xmlDocPtr doc = node->doc;

    *out_len = 0;
    /* lxml: xmlFindCharEncodingHandler(c_enc), NULL for unicode output */
    enchandler = xmlFindCharEncodingHandler(encoding);
    if (enchandler == NULL && encoding != NULL)
        return NULL;
    buf = xmlAllocOutputBuffer(enchandler);
    if (buf == NULL)
        return NULL;

    if (write_declaration && method == TRS_METHOD_XML) {
        const xmlChar *version = doc->version ? doc->version : (const xmlChar *)"1.0";
        xmlOutputBufferWrite(buf, 15, "<?xml version='");
        xmlOutputBufferWriteString(buf, (const char *)version);
        xmlOutputBufferWrite(buf, 12, "' encoding='");
        xmlOutputBufferWriteString(buf, encoding);
        xmlOutputBufferWrite(buf, 4, "'?>\n");
    }

    nsdecl = node;
    if (!node->parent || node->parent->type != XML_DOCUMENT_NODE) {
        nsdecl = xmlCopyNode(node, 2);
        if (!nsdecl) {
            xmlOutputBufferClose(buf);
            return NULL;
        }
        trs_copy_parent_namespaces(node, nsdecl);
        nsdecl->parent = node->parent;
        nsdecl->children = node->children;
        nsdecl->last = node->last;
    }

    if (method == TRS_METHOD_HTML)
        htmlNodeDumpFormatOutput(buf, doc, nsdecl, encoding, pretty);
    else
        xmlNodeDumpOutput(buf, doc, nsdecl, 0, pretty, encoding);

    if (nsdecl != node) {
        nsdecl->children = nsdecl->last = NULL;
        xmlFreeNode(nsdecl);
    }

    if (!buf->error) {
        if (with_tail)
            trs_write_tail(buf, node, encoding, method, pretty);
        if (pretty)
            xmlOutputBufferWrite(buf, 1, "\n");
    }
    xmlOutputBufferFlush(buf);
    if (buf->error) {
        xmlOutputBufferClose(buf);
        return NULL;
    }
    result_buffer = buf->conv != NULL ? buf->conv : buf->buffer;
    content = xmlBufContent(result_buffer);
    use = xmlBufUse(result_buffer);
    result = (xmlChar *)xmlMalloc(use + 1);
    if (result != NULL) {
        memcpy(result, content, use);
        result[use] = 0;
        *out_len = (int)use;
    }
    xmlOutputBufferClose(buf);
    return result;
}

/* lxml _textToString: xmlNodeBufGetContent + tail text nodes */
xmlChar *trs_text_tostring(xmlNodePtr node, int with_tail, int *out_len) {
    xmlBufferPtr buffer = xmlBufferCreate();
    xmlChar *result;
    int len;
    if (buffer == NULL)
        return NULL;
    if (xmlNodeBufGetContent(buffer, node) < 0) {
        xmlBufferFree(buffer);
        return NULL;
    }
    if (with_tail) {
        xmlNodePtr t = node->next;
        while (t) {
            if (t->type == XML_TEXT_NODE || t->type == XML_CDATA_SECTION_NODE) {
                xmlBufferWriteChar(buffer, (const char *)t->content);
            } else if (t->type == XML_XINCLUDE_START || t->type == XML_XINCLUDE_END) {
                /* skip */
            } else {
                break;
            }
            t = t->next;
        }
    }
    len = xmlBufferLength(buffer);
    result = (xmlChar *)xmlMalloc(len + 1);
    if (result != NULL) {
        memcpy(result, xmlBufferContent(buffer), len);
        result[len] = 0;
        *out_len = len;
    }
    xmlBufferFree(buffer);
    return result;
}

/* helpers to access the XPath parser context from Rust without struct layouts */
xmlXPathContextPtr trs_xpath_parser_context(xmlXPathParserContextPtr ctxt) { return ctxt->context; }
void trs_xpath_set_error(xmlXPathParserContextPtr ctxt, int err) { xmlXPathErr(ctxt, err); }
int trs_xpath_value_nr(xmlXPathParserContextPtr ctxt) { return ctxt->valueNr; }
void trs_xpath_ctxt_set_node(xmlXPathContextPtr ctxt, xmlDocPtr doc, xmlNodePtr node) {
    ctxt->doc = doc;
    ctxt->node = node;
}
void *trs_xpath_ctxt_user_data(xmlXPathContextPtr ctxt) { return ctxt->userData; }
void trs_xpath_ctxt_set_user_data(xmlXPathContextPtr ctxt, void *data) { ctxt->userData = data; }

/* DTD validation (TEI) */
int trs_validate_dtd_file(xmlDocPtr doc, const char *path) {
    xmlDtdPtr dtd = xmlParseDTD(NULL, (const xmlChar *)path);
    xmlValidCtxtPtr vctxt;
    int ret;
    if (dtd == NULL)
        return -1;
    vctxt = xmlNewValidCtxt();
    if (vctxt == NULL) {
        xmlFreeDtd(dtd);
        return -1;
    }
    vctxt->error = trs_generic_silent;
    vctxt->warning = trs_generic_silent;
    /* every raised error also becomes the thread's last error: lxml's error_log.last_error */
    xmlResetLastError();
    ret = xmlValidateDtd(vctxt, doc, dtd);
    xmlFreeValidCtxt(vctxt);
    xmlFreeDtd(dtd);
    return ret;
}

/*
 * Deep copy of an element subtree into `doc`, equivalent to xmlDocCopyNode(node, doc, 1) for
 * the trees trafilatura builds, without name dictionary lookups: names are shared with the source
 * (only valid when the allocator never frees, i.e. rustfilatura's bump region). Text content is
 * duplicated, element line numbers kept, IDs registered as xmlCopyPropInternal does.
 * Returns NULL (nothing to free in the region) when the subtree holds anything else
 * (namespaces, entity references, XInclude nodes...): the caller then uses xmlDocCopyNode.
 */
/* set by rustfilatura: is `p` a block of the calling thread's bump region? */
static int (*trs_region_check)(const void *p) = NULL;

void trs_set_region_check(int (*f)(const void *p)) { trs_region_check = f; }

static xmlNodePtr trs_copy_one(xmlNodePtr node, xmlDocPtr doc, xmlNodePtr parent) {
    xmlNodePtr ret;
    switch (node->type) {
        case XML_ELEMENT_NODE:
            if ((node->ns != NULL) || (node->nsDef != NULL))
                return NULL;
            break;
        case XML_TEXT_NODE:
        case XML_CDATA_SECTION_NODE:
        case XML_PI_NODE:
        case XML_COMMENT_NODE:
            break;
        default:
            return NULL;
    }
    ret = (xmlNodePtr) xmlMalloc(sizeof(xmlNode));
    if (ret == NULL)
        return NULL;
    memset(ret, 0, sizeof(xmlNode));
    ret->type = node->type;
    ret->doc = doc;
    ret->parent = parent;
    ret->name = node->name; /* xmlStringText & co. are static, other names are shared */
    /* names of elements and PIs belong to the target document's dictionary (rustfilatura skips
       tree scans for names absent from it): re-intern when the dictionaries differ */
    if ((node->type == XML_ELEMENT_NODE || node->type == XML_PI_NODE) && node->name != NULL &&
        doc != NULL && doc->dict != NULL &&
        (node->doc == NULL || node->doc->dict != doc->dict)) {
        ret->name = xmlDictLookup(doc->dict, node->name, -1);
        if (ret->name == NULL) {
            xmlFree(ret);
            return NULL;
        }
    }
    if (node->type != XML_ELEMENT_NODE) {
        if (node->content != NULL) {
            /* region text is never freed nor written in place (appends realloc into a new
               block): share it; inline (compact) and other buffers are duplicated */
            /* same dictionary only: dictionary-interned text stays recognizable as such
               (xmlTextAddContent tests xmlDictOwns(doc->dict, content)) */
            if (node->content != (xmlChar *) &node->properties && trs_region_check != NULL &&
                node->doc != NULL && doc != NULL && node->doc->dict == doc->dict &&
                trs_region_check(node->content))
                ret->content = node->content;
            else {
                ret->content = xmlStrdup(node->content);
                if (ret->content == NULL)
                    return NULL;
            }
        }
        return ret;
    }
    ret->line = node->line;
    {
        xmlAttrPtr attr = node->properties, prev = NULL;
        while (attr != NULL) {
            xmlAttrPtr a;
            xmlNodePtr child, last = NULL;
            if (attr->ns != NULL)
                return NULL;
            a = (xmlAttrPtr) xmlMalloc(sizeof(xmlAttr));
            if (a == NULL)
                return NULL;
            memset(a, 0, sizeof(xmlAttr));
            a->type = XML_ATTRIBUTE_NODE;
            a->name = attr->name;
            a->doc = doc;
            a->parent = ret;
            for (child = attr->children; child != NULL; child = child->next) {
                xmlNodePtr c;
                if (child->type != XML_TEXT_NODE)
                    return NULL;
                c = trs_copy_one(child, doc, (xmlNodePtr) a);
                if (c == NULL)
                    return NULL;
                if (last == NULL)
                    a->children = c;
                else {
                    last->next = c;
                    c->prev = last;
                }
                last = c;
            }
            a->last = last;
            if (prev == NULL)
                ret->properties = a;
            else {
                prev->next = a;
                a->prev = prev;
            }
            prev = a;
            /* IDs, as xmlCopyPropInternal */
            if ((doc != NULL) && (node->doc != NULL) && (attr->children != NULL)) {
                int res = xmlIsID(node->doc, node, attr);
                if (res < 0)
                    return NULL;
                if (res != 0) {
                    xmlChar *id = xmlNodeGetContent((xmlNodePtr) attr);
                    if (id == NULL)
                        return NULL;
                    res = xmlAddIDSafe(a, id);
                    xmlFree(id);
                    if (res < 0)
                        return NULL;
                }
            }
            attr = attr->next;
        }
    }
    return ret;
}

xmlNodePtr trs_fast_copy(xmlNodePtr node, xmlDocPtr doc) {
    xmlNodePtr ret, cur, insert;
    ret = trs_copy_one(node, doc, NULL);
    if (ret == NULL)
        return NULL;
    if (node->type != XML_ELEMENT_NODE || node->children == NULL)
        return ret;
    /* iterative depth-first walk, as xmlStaticCopyNode */
    cur = node->children;
    insert = ret;
    while (cur != NULL) {
        xmlNodePtr copy = trs_copy_one(cur, doc, insert);
        if (copy == NULL)
            return NULL;
        if (insert->last == NULL)
            insert->children = copy;
        else {
            copy->prev = insert->last;
            insert->last->next = copy;
        }
        insert->last = copy;
        if (cur->type == XML_ELEMENT_NODE && cur->children != NULL) {
            cur = cur->children;
            insert = copy;
            continue;
        }
        while (1) {
            if (cur->next != NULL) {
                cur = cur->next;
                break;
            }
            cur = cur->parent;
            insert = insert->parent;
            if (cur == node) {
                cur = NULL;
                break;
            }
        }
    }
    return ret;
}

/* does the document declare attributes in a DTD (xmlGetNsProp then also returns defaults)? */
int trs_doc_has_attr_decls(xmlDocPtr doc) {
    if (doc == NULL)
        return 0;
    return (doc->intSubset != NULL && doc->intSubset->attributes != NULL) ||
           (doc->extSubset != NULL && doc->extSubset->attributes != NULL);
}

/* the thread's last libxml2 error (after a failed validation): fields of lxml's _LogEntry */
int trs_last_error(int *code, int *domain, int *level, int *line, int *col, const char **msg, const char **file) {
    const xmlError *e = xmlGetLastError();
    if (e == NULL || e->code == 0)
        return 0;
    *code = e->code;
    *domain = e->domain;
    *level = e->level;
    *line = e->line;
    *col = e->int2;
    *msg = e->message;
    *file = e->file;
    return 1;
}

/* rustfilatura: the kind of document of `node`, as Python rebuilds it (see _convert.py):
 * 0 XML document, 1 HTML document with the default DTD (lxml.html.Element), 2 HTML document
 * from the parser (no version), 3 HTML document copied by deepcopy (version "1.0") */
int trs_doc_kind(xmlNodePtr node) {
    xmlDocPtr doc;
    xmlDtdPtr dtd;
    if (node == NULL || (doc = node->doc) == NULL || doc->type != XML_HTML_DOCUMENT_NODE)
        return 0;
    dtd = doc->intSubset;
    if (dtd != NULL && dtd->ExternalID != NULL &&
        xmlStrEqual(dtd->ExternalID, BAD_CAST "-//W3C//DTD HTML 4.0 Transitional//EN"))
        return 1;
    return doc->version == NULL ? 2 : 3;
}

/* rustfilatura: the document's root element if `node` is in its tree, NULL if detached */
xmlNodePtr trs_attached_root(xmlNodePtr node) {
    xmlNodePtr n = node;
    if (node == NULL || node->doc == NULL)
        return NULL;
    while (n->parent != NULL && n->parent->type == XML_ELEMENT_NODE)
        n = n->parent;
    if (n->parent == (xmlNodePtr) node->doc)
        return n;
    return NULL;
}
