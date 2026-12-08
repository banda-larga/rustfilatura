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
#include <libxml/xpath.h>
#include <libxml/xpathInternals.h>
#include <libxml/valid.h>

static void trs_silent_error(void *ctx, const xmlError *error) {
    (void)ctx; (void)error;
}

static void trs_generic_silent(void *ctx, const char *msg, ...) {
    (void)ctx; (void)msg;
}

void trs_init(void) {
    xmlInitParser();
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
    ret = xmlValidateDtd(vctxt, doc, dtd);
    xmlFreeValidCtxt(vctxt);
    xmlFreeDtd(dtd);
    return ret;
}
