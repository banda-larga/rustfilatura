//! Port of trafilatura/xml.py

use crate::dom::{self, element, sub_element, sub_element_attrs, Method, Node, Tags};
use crate::errors::Result;
use crate::lazy_re;
use crate::pystr;
use crate::settings::{Document, Extractor, INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE};
use crate::utils::{sanitize, sanitize_tree, text_chars_test};
use std::collections::HashMap;

pub const PKG_VERSION: &str = "2.4.0";

pub const TEI_VALID_TAGS: &[&str] = &[
    "ab", "body", "cell", "code", "del", "div", "graphic", "head", "hi", "item", "lb", "list", "p", "quote", "ref",
    "row", "table",
];
pub const TEI_VALID_ATTRS: &[&str] = &["rend", "rendition", "role", "target", "type", "url"];
pub const TEI_REMOVE_TAIL: &[&str] = &["ab", "p"];
pub const TEI_DIV_SIBLINGS: &[&str] = &["p", "list", "table", "quote", "ab"];

pub const NEWLINE_ELEMS: &[&str] = &["graphic", "head", "lb", "list", "p", "quote", "row", "table"];
pub const SPECIAL_FORMATTING: &[&str] = &["code", "del", "head", "hi", "ref", "item", "cell"];
pub const WITH_ATTRIBUTES: &[&str] = &["cell", "row", "del", "graphic", "head", "hi", "item", "list", "ref"];
pub const XML_VALID_ATTRS: &[&str] = &["alt", "rend", "role", "src", "target", "title"];
pub const NESTING_WHITELIST: &[&str] = &["cell", "figure", "item", "note", "quote"];

pub const META_ATTRIBUTES: &[&str] = &[
    "title", "author", "url", "hostname", "description", "sitename", "date", "categories", "tags", "fingerprint",
    "id", "license", "language", "image", "pagetype", "filedate",
];

fn hi_formatting(rend: &str) -> Option<&'static str> {
    match rend {
        "#b" => Some("**"),
        "#i" => Some("*"),
        "#t" => Some("`"),
        _ => None,
    }
}

fn hi_html_tag(rend: &str) -> Option<&'static str> {
    match rend {
        "#sup" => Some("sup"),
        "#sub" => Some("sub"),
        "#u" => Some("u"),
        _ => None,
    }
}

const MERGEABLE_RENDS: &[&str] = &["#b", "#i", "#t", "#u"];
const SEPARATORS: &[&str] = &[" ", "\n", "|", ""];
const INLINE_SPECIAL_CHARS: &[char] = &['*', '_', '`', '~', '[', ']', '<'];

lazy_re!(RUN_STAR, r"\\*\*");
lazy_re!(RUN_UNDERSCORE, r"\\*_");
lazy_re!(RUN_BACKTICK, r"\\*`");
lazy_re!(RUN_TILDE, r"\\*~");
lazy_re!(RUN_LBRACKET, r"\\*\[");
lazy_re!(RUN_RBRACKET, r"\\*\]");
lazy_re!(RUN_LT, r"\\*<");

lazy_re!(HEADING_START_RE, r"^( {0,3})(#{1,6})(?=[ \t]|$)");
lazy_re!(QUOTE_START_RE, r"^( {0,3})(>)");
lazy_re!(BULLET_START_RE, r"^( {0,3})([-+])(?=[ \t]|$)");
lazy_re!(ORDERED_START_RE, r"^( {0,3})(\d{1,9})([.)])(?=[ \t]|$)");
lazy_re!(
    UNESCAPED_BRACKET_RE,
    r"((?<![\\`])(`+)(?!`).+?(?<!`)\2(?!`))|(?<!\\)([\[\]])",
    crate::pyre::S
);
lazy_re!(MATH_BLOCK_RE, r"(?<!\S)\\\[(.+?)\\\]", crate::pyre::S);
lazy_re!(MATH_INLINE_RE, r"\\\((.+?)\\\)");
const DOLLAR_MATH: &str =
    r"(?<![\\$])\$\$[^$]+?\$\$|(?<![\\$])\$(?=[^\s$])[^$\n]*?(?<=[^\s\\])\$(?![\w({])";
pub static MATH_SPAN_RE: std::sync::LazyLock<crate::pyre::Regex> = std::sync::LazyLock::new(|| {
    crate::pyre::Regex::new(&format!(r"((?s:(?<!\S)\\\[.+?\\\])|\\\(.+?\\\)|{})", DOLLAR_MATH)).unwrap()
});
lazy_re!(HTML_ENTITY_RE, r"&(#(?:[0-9]+|[xX][0-9a-fA-F]+);|[A-Za-z][A-Za-z0-9]+;)");

/// delete_element(element, keep_tail)
pub fn delete_element(element: Node, keep_tail: bool) -> Result<()> {
    let parent = match element.parent() {
        None => return Ok(()),
        Some(p) => p,
    };
    if keep_tail {
        if let Some(tail) = element.tail().filter(|t| !t.is_empty()) {
            match element.prev() {
                None => {
                    let v = parent.text().unwrap_or_default() + &tail;
                    parent.set_text(Some(&v))?;
                }
                Some(prev) => {
                    let v = prev.tail().unwrap_or_default() + &tail;
                    prev.set_tail(Some(&v))?;
                }
            }
        }
    }
    parent.remove(element)
}

/// merge_with_parent(element, include_formatting)
pub fn merge_with_parent(element: Node, include_formatting: bool) -> Result<()> {
    let parent = match element.parent() {
        None => return Ok(()),
        Some(p) => p,
    };
    let mut full_text = replace_element_text(element, include_formatting, false)?;
    if let Some(t) = element.tail() {
        full_text.push_str(&t);
    }
    match element.prev() {
        Some(previous) => {
            let v = match previous.tail().filter(|t| !t.is_empty()) {
                Some(t) => format!("{} {}", t, full_text),
                None => full_text,
            };
            previous.set_tail(Some(&v))?;
        }
        None => match parent.text() {
            Some(t) => parent.set_text(Some(&format!("{} {}", t, full_text)))?,
            None => parent.set_text(Some(&full_text))?,
        },
    }
    parent.remove(element)
}

/// separates_inline(element)
pub fn separates_inline(element: Node) -> bool {
    if !element.has_tag("lb") {
        return false;
    }
    match element.next() {
        Some(n) => INLINE_CARRIED.contains(&n.tag()),
        None => false,
    }
}

/// remove_empty_elements(tree)
pub fn remove_empty_elements(tree: Node) -> Result<Node> {
    let elems: Vec<Node> = tree.iter(Tags::Elements).collect();
    for element in elems.into_iter().rev() {
        if element.len() == 0
            && !text_chars_test(element.text().as_deref())
            && !text_chars_test(element.tail().as_deref())
            && !keeps_empty(element)
        {
            delete_element(element, false)?;
        }
    }
    Ok(tree)
}

/// keeps_empty(element)
pub fn keeps_empty(element: Node) -> bool {
    let parent = element.parent();
    match parent {
        None => true,
        Some(p) => {
            element.has_tag("graphic") || p.has_tag("code") || separates_inline(element) || is_padding_cell(element)
        }
    }
}

/// is_padding_cell(element)
pub fn is_padding_cell(element: Node) -> bool {
    match element.parent() {
        Some(p) if element.has_tag("cell") => text_chars_test(Some(&p.itertext_concat())),
        _ => false,
    }
}

/// strip_double_tags(tree)
pub fn strip_double_tags(tree: Node) -> Result<Node> {
    let elems = crate::xpath::xpath_nodes(tree, ".//head | .//code | .//p")?;
    for elem in elems.into_iter().rev() {
        // live iteration over descendants while merging
        let mut it = elem.iter_descendants(Tags::Names(&["code", "head", "p"]));
        while let Some(subelem) = it.next() {
            if subelem.tag() == elem.tag() {
                let ptag = subelem.parent().map(|p| p.tag().to_string()).unwrap_or_default();
                if !NESTING_WHITELIST.contains(&ptag.as_str()) {
                    merge_with_parent(subelem, false)?;
                }
            }
        }
    }
    Ok(tree)
}

/// build_json_output(docmeta, with_metadata)
pub fn build_json_output(docmeta: &Document, with_metadata: bool) -> Result<String> {
    let mut out = crate::jsonw::JsonWriter::new();
    if with_metadata {
        // order: slots minus url/sitename/description/categories/tags/body/commentsbody/raw_text,
        // then the renamed keys, then comments
        let text = xmltotxt(docmeta.body, false)?;
        out.field_opt("title", docmeta.title.as_deref());
        out.field_opt("author", docmeta.author.as_deref());
        out.field_opt("hostname", docmeta.hostname.as_deref());
        out.field_opt("date", docmeta.date.as_deref());
        out.field_opt("fingerprint", docmeta.fingerprint.as_deref());
        out.field_opt("id", docmeta.id.as_deref());
        out.field_opt("license", docmeta.license.as_deref());
        out.field_opt("comments", docmeta.comments.as_deref());
        out.field_opt("text", docmeta.text.as_deref());
        out.field_opt("language", docmeta.language.as_deref());
        out.field_opt("image", docmeta.image.as_deref());
        out.field_opt("pagetype", docmeta.pagetype.as_deref());
        out.field_opt("filedate", docmeta.filedate.as_deref());
        out.field_opt("source", docmeta.url.as_deref());
        out.field_opt("source-hostname", docmeta.sitename.as_deref());
        out.field_opt("excerpt", docmeta.description.as_deref());
        out.field_str("categories", &docmeta.categories.clone().unwrap_or_default().join(";"));
        out.field_str("tags", &docmeta.tags.clone().unwrap_or_default().join(";"));
        out.replace_str("text", &text);
        let comments = xmltotxt(docmeta.commentsbody, false)?;
        out.replace_str("comments", &comments);
    } else {
        let text = xmltotxt(docmeta.body, false)?;
        out.field_str("text", &text);
        let comments = xmltotxt(docmeta.commentsbody, false)?;
        out.field_str("comments", &comments);
    }
    Ok(out.finish())
}

/// clean_attributes(tree)
pub fn clean_attributes(tree: Node) -> Result<Node> {
    let elems: Vec<Node> = tree.iter(Tags::Elements).collect();
    for elem in elems {
        if WITH_ATTRIBUTES.contains(&elem.tag()) {
            for attribute in elem.attrib_keys() {
                if !XML_VALID_ATTRS.contains(&attribute.as_str()) {
                    elem.del_attr(&attribute);
                }
            }
            continue;
        }
        let language = if elem.has_tag("code") { elem.get("rend") } else { None };
        elem.attrib_clear();
        if let Some(l) = language.filter(|l| !l.is_empty()) {
            elem.set("rend", &l)?;
        }
    }
    Ok(tree)
}

/// build_xml_output(docmeta)
pub fn build_xml_output(docmeta: &Document) -> Result<Node> {
    let output = element("doc")?;
    add_xml_meta(output, docmeta)?;
    let body = docmeta.body.unwrap();
    body.set_tag("main")?;
    output.append(clean_attributes(body)?)?;
    let cb = docmeta.commentsbody.unwrap();
    cb.set_tag("comments")?;
    output.append(clean_attributes(cb)?)?;
    Ok(output)
}

/// control_xml_output(document, options)
pub fn control_xml_output(document: &Document, options: &Extractor) -> Result<String> {
    control_xml_output_tree(document, options).map(|(s, _)| s)
}

/// control_xml_output, with the output tree the document's body and comments were moved into
/// (before its re-parsed copy is serialized)
pub fn control_xml_output_tree(document: &Document, options: &Extractor) -> Result<(String, Node)> {
    strip_double_tags(document.body.unwrap())?;
    remove_empty_elements(document.body.unwrap())?;
    let output_tree = if options.format == "xml" { build_xml_output(document)? } else { build_tei_output(document)? };
    let output_tree = sanitize_tree(output_tree)?;
    let built = output_tree;
    let serialized = output_tree.tostring(Method::Xml, None, false, true);
    let output_tree = dom::parse_xml_document(serialized.as_bytes(), true)?;
    if options.format == "xmltei" && options.tei_validation {
        let _ = validate_tei(output_tree);
    }
    Ok((pystr::strip(&output_tree.tostring(Method::Xml, None, true, true)).to_string(), built))
}

/// meta_items(docmeta)
pub fn meta_items(docmeta: &Document) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for &attribute in META_ATTRIBUTES {
        if let Some(v) = meta_value(docmeta, attribute) {
            out.push((attribute, v));
        }
    }
    out
}

/// getattr(docmeta, attribute) as a string (lists joined with ";"), None if falsy
pub fn meta_value(d: &Document, attribute: &str) -> Option<String> {
    let s = |v: &Option<String>| v.clone().filter(|x| !x.is_empty());
    let l = |v: &Option<Vec<String>>| v.clone().filter(|x| !x.is_empty()).map(|x| x.join(";"));
    match attribute {
        "title" => s(&d.title),
        "author" => s(&d.author),
        "url" => s(&d.url),
        "hostname" => s(&d.hostname),
        "description" => s(&d.description),
        "sitename" => s(&d.sitename),
        "date" => s(&d.date),
        "categories" => l(&d.categories),
        "tags" => l(&d.tags),
        "fingerprint" => s(&d.fingerprint),
        "id" => s(&d.id),
        "license" => s(&d.license),
        "language" => s(&d.language),
        "image" => s(&d.image),
        "pagetype" => s(&d.pagetype),
        "filedate" => s(&d.filedate),
        _ => None,
    }
}

pub fn add_xml_meta(output: Node, docmeta: &Document) -> Result<()> {
    for (attribute, value) in meta_items(docmeta) {
        output.set(attribute, &value)?;
    }
    Ok(())
}

pub fn build_tei_output(docmeta: &Document) -> Result<Node> {
    check_tei(write_teitree(docmeta)?, docmeta.url.as_deref())
}

/// check_tei(xmldoc, url)
pub fn check_tei(xmldoc: Node, url: Option<&str>) -> Result<Node> {
    // convert head tags (live iteration)
    let mut it = xmldoc.iter(Tags::Names(&["head"]));
    while let Some(mut elem) = it.next() {
        elem.set_tag("ab")?;
        elem.set("type", "header")?;
        let parent = match elem.parent() {
            None => continue,
            Some(p) => p,
        };
        if elem.len() > 0 {
            let new_elem = tei_handle_complex_head(elem)?;
            parent.replace(elem, new_elem)?;
            elem = new_elem;
        }
        if parent.has_tag("p") {
            move_element_one_level_up(elem)?;
        }
    }
    for elem in xmldoc.findall(".//text/body//div/lb") {
        if let Some(t) = elem.tail() {
            if !pystr::strip(&t).is_empty() {
                elem.set_tag("p")?;
                elem.set_text(Some(&t))?;
                elem.set_tail(None)?;
            }
        }
    }
    for elem in xmldoc.findall(".//text/body//*") {
        if !TEI_VALID_TAGS.contains(&elem.tag()) {
            crate::pylog!(WARNING, "xml", "not a TEI element, removing: %s %s", elem.tag(), url);
            merge_with_parent(elem, false)?;
            continue;
        }
        if TEI_REMOVE_TAIL.contains(&elem.tag()) {
            handle_unwanted_tails(elem)?;
        } else if elem.has_tag("div") {
            handle_text_content_of_div_nodes(elem)?;
            wrap_unwanted_siblings_of_div(elem)?;
        } else if elem.has_tag("graphic") && elem.has_attr("src") {
            let src = elem.attrib_pop("src").unwrap();
            elem.set("url", &src)?;
        }
        for attribute in elem.attrib_keys() {
            if !TEI_VALID_ATTRS.contains(&attribute.as_str()) {
                crate::pylog!(WARNING, "xml", "not a valid TEI attribute, removing: %s in %s %s", &attribute, elem.tag(), url);
                elem.del_attr(&attribute);
            }
        }
    }
    Ok(xmldoc)
}

pub fn validate_tei(xmldoc: Node) -> bool {
    let path = crate::resources::tei_dtd_path();
    let (ok, last_error) = dom::validate_dtd_err(xmldoc, &path);
    if !ok {
        crate::pylog!(WARNING, "xml", "not a valid TEI document: %s", last_error);
    }
    ok
}

fn code_fence(text: &str, min_len: usize) -> String {
    let mut fence_len = min_len;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            if run >= fence_len {
                fence_len = run + 1;
            }
        } else {
            run = 0;
        }
    }
    "`".repeat(fence_len)
}

fn code_span(text: &str) -> String {
    let fence = code_fence(text, 1);
    let t = if text.starts_with('`') || text.ends_with('`') { format!(" {} ", text) } else { text.to_string() };
    format!("{}{}{}", fence, t, fence)
}

/// str.replace(old, new, 1)
fn replace_first(text: &str, old: &str, new: &str) -> String {
    if old.is_empty() {
        return format!("{}{}", new, text);
    }
    match text.find(old) {
        Some(i) => format!("{}{}{}", &text[..i], new, &text[i + old.len()..]),
        None => text.to_string(),
    }
}

fn md_wrap(text: &str, opening: &str, closing: Option<&str>) -> String {
    let stripped = pystr::strip(text);
    if stripped.is_empty() {
        return text.to_string();
    }
    let closing = closing.unwrap_or(opening);
    replace_first(text, stripped, &format!("{}{}{}", opening, stripped, closing))
}

fn md_code(text: &str) -> String {
    let stripped = pystr::strip(text);
    if stripped.is_empty() {
        return text.to_string();
    }
    replace_first(text, stripped, &code_span(stripped))
}

fn convert_math(text: &str) -> String {
    let t = MATH_BLOCK_RE.sub_fn(text, 0, |m| format!("\n$$\n{}\n$$\n", pystr::strip(m.group(1).unwrap())));
    MATH_INLINE_RE.sub_fn(&t, 0, |m| format!("${}$", m.group(1).unwrap()))
}

fn collapse_emphasis(element: Node, active: &[&'static str]) -> Result<()> {
    let mut active: Vec<&'static str> = active.to_vec();
    if element.has_tag("hi") {
        let here = hi_formatting(&element.get("rend").unwrap_or_default());
        if let Some(h) = here {
            if !active.contains(&h) {
                active.push(h);
            }
        }
        loop {
            let text_blank = pystr::strip(&element.text().unwrap_or_default()).is_empty();
            if !(text_blank && element.len() == 1) {
                break;
            }
            let child = element.child(0).unwrap();
            if !child.has_tag("hi") || !pystr::strip(&child.tail().unwrap_or_default()).is_empty() {
                break;
            }
            match hi_formatting(&child.get("rend").unwrap_or_default()) {
                Some(f) if active.contains(&f) => {}
                _ => break,
            }
            let v = element.text().unwrap_or_default() + &child.text().unwrap_or_default();
            element.set_text(Some(&v))?;
            element.extend(&child.children())?;
            element.remove(child)?;
        }
    }
    // `for child in element`: live child iterator
    let mut it = element.iter_children(Tags::Any, false);
    while let Some(child) = it.next() {
        collapse_emphasis(child, &active)?;
    }
    Ok(())
}

/// _strip_block_whitespace(element)
pub fn strip_block_whitespace(element: Node) -> Result<()> {
    let mut it = element.iter(Tags::Names(&["p", "quote", "head"]));
    while let Some(p) = it.next() {
        if let Some(t) = p.text().filter(|t| !t.is_empty()) {
            if p.len() > 0 {
                p.set_text(Some(pystr::lstrip(&t)))?;
            } else {
                p.set_text(Some(pystr::strip(&t)))?;
            }
        }
        if p.len() > 0 {
            let last = p.child(-1).unwrap();
            if let Some(t) = last.tail().filter(|t| !t.is_empty()) {
                last.set_tail(Some(pystr::rstrip(&t)))?;
            }
        }
    }
    Ok(())
}

fn merge_adjacent_hi(element: Node) -> Result<()> {
    let mut it = element.iter_children(Tags::Any, false);
    while let Some(child) = it.next() {
        merge_adjacent_hi(child)?;
    }
    let children = element.children();
    if children.len() >= 2 {
        let mut i = children.len() as isize - 2;
        while i >= 0 {
            let curr = children[i as usize];
            let nxt = children[i as usize + 1];
            let rend_c = curr.get("rend");
            if curr.has_tag("hi")
                && nxt.has_tag("hi")
                && rend_c == nxt.get("rend")
                && rend_c.as_deref().map_or(false, |r| MERGEABLE_RENDS.contains(&r))
                && curr.len() == 0
                && nxt.len() == 0
                && pystr::strip(&curr.tail().unwrap_or_default()).is_empty()
            {
                let v = curr.text().unwrap_or_default()
                    + &curr.tail().unwrap_or_default()
                    + &nxt.text().unwrap_or_default();
                curr.set_text(Some(&v))?;
                curr.set_tail(nxt.tail().as_deref())?;
                element.remove(nxt)?;
            }
            i -= 1;
        }
    }
    Ok(())
}

fn escape_run(run: &str) -> String {
    let backslashes = run.matches('\\').count();
    let last = run.chars().last().unwrap();
    format!("{}{}", "\\".repeat(2 * backslashes + 1), last)
}

/// _escape_inline_specials(text)
pub fn escape_inline_specials(text: &str) -> String {
    if !text.contains(INLINE_SPECIAL_CHARS) {
        return text.to_string();
    }
    let mut text = text.to_string();
    for (ch, re) in [
        ('*', &*RUN_STAR),
        ('_', &*RUN_UNDERSCORE),
        ('`', &*RUN_BACKTICK),
        ('~', &*RUN_TILDE),
        ('[', &*RUN_LBRACKET),
        (']', &*RUN_RBRACKET),
        ('<', &*RUN_LT),
    ] {
        if text.contains(ch) {
            text = re.sub_fn(&text, 0, |m| escape_run(m.as_str()));
        }
    }
    text
}

fn escape_and_convert_math(text: &str) -> String {
    if !text.contains('\\') && !text.contains('$') {
        return escape_inline_specials(text);
    }
    let parts = MATH_SPAN_RE.split(text, 0);
    let mut out = String::with_capacity(text.len());
    for (i, p) in parts.iter().enumerate() {
        let p = p.unwrap_or("");
        if i % 2 == 0 {
            out.push_str(&escape_inline_specials(p));
        } else {
            out.push_str(&convert_math(p));
        }
    }
    out
}

fn escape_and_convert_math_tree(element: Node) -> Result<()> {
    if element.has_tag("code")
        || (element.has_tag("hi") && hi_formatting(&element.get("rend").unwrap_or_default()) == Some("`"))
    {
        return Ok(());
    }
    if let Some(t) = element.text().filter(|t| !t.is_empty()) {
        element.set_text(Some(&escape_and_convert_math(&t)))?;
    }
    let mut it = element.iter_children(Tags::Any, false);
    while let Some(child) = it.next() {
        escape_and_convert_math_tree(child)?;
        if let Some(t) = child.tail().filter(|t| !t.is_empty()) {
            child.set_tail(Some(&escape_and_convert_math(&t)))?;
        }
    }
    Ok(())
}

fn escape_block_start(text: &str) -> String {
    let first = pystr::lstrip_chars(text, " ").chars().next();
    match first {
        None => return text.to_string(),
        Some(c) => {
            if !"#>-+".contains(c) && !pystr::is_decimal_c(c) {
                return text.to_string();
            }
        }
    }
    for re in [&*HEADING_START_RE, &*QUOTE_START_RE, &*BULLET_START_RE, &*ORDERED_START_RE] {
        if let Some(m) = re.match_(text) {
            if let Some(li) = m.lastindex() {
                let pos = m.span(li).unwrap().0;
                return format!("{}\\{}", &text[..pos], &text[pos..]);
            }
        }
    }
    text.to_string()
}

fn last_char(returnlist: &[String]) -> String {
    match returnlist.last() {
        Some(s) => s.chars().last().map(|c| c.to_string()).unwrap_or_default(),
        None => String::new(),
    }
}

fn list_marker(item: Node, include_formatting: bool, list_positions: &mut HashMap<Node, usize>) -> String {
    let outer = item.iter_ancestors(Tags::Names(&["item"])).next();
    let indent = match outer {
        Some(o) => " ".repeat(pystr::len(&list_marker(o, include_formatting, list_positions))),
        None => {
            let n = item.iter_ancestors(Tags::Names(&["list"])).count() as isize - 1;
            "  ".repeat(n.max(0) as usize)
        }
    };
    let parent = item.parent();
    if include_formatting {
        if let Some(p) = parent {
            if p.get("rend").as_deref() == Some("ol") {
                if !list_positions.contains_key(&item) {
                    let mut position = 1;
                    for child in p.iter_children(Tags::Any, false) {
                        list_positions.insert(child, position);
                        if child.has_tag("item") {
                            position += 1;
                        }
                    }
                }
                return format!("{}{}. ", indent, list_positions[&item]);
            }
        }
    }
    if let Some(p) = parent {
        if p.get("rend").as_deref() == Some("dl") && item.get("rend").unwrap_or_default().starts_with("dd-") {
            return format!("{}  ", indent);
        }
    }
    format!("{}- ", indent)
}

fn md_link(text: &str, url: Option<&str>, image: bool) -> String {
    let esc = UNESCAPED_BRACKET_RE.sub_fn(text, 0, |m| match m.group(1) {
        Some(g) if !g.is_empty() => g.to_string(),
        _ => format!("\\{}", m.group(3).unwrap_or("")),
    });
    let prefix = if image { "!" } else { "" };
    match url {
        None => format!("{}[{}]", prefix, esc),
        Some(url) => {
            let safe = if url.contains([' ', '<', '>', '(', ')']) {
                let inner = url.replace('\\', "\\\\").replace('<', "\\<").replace('>', "\\>");
                format!("<{}>", inner)
            } else {
                url.to_string()
            };
            format!("{}[{}]({})", prefix, esc, safe)
        }
    }
}

fn consumes_inline_children(element: Node) -> bool {
    INLINE_CONSUMING.contains(&element.tag()) && element.len() > 0
}

fn heading_prefix(element: Node) -> String {
    let level = element.get("rend").unwrap_or_default();
    let second: Option<char> = level.chars().nth(1);
    let number = match second {
        Some(c) if "123456".contains(c) && level.chars().count() >= 2 => {
            // level[1:2] in HEADING_LEVELS
            c.to_digit(10).unwrap() as usize
        }
        _ => 2,
    };
    "#".repeat(number)
}

fn image_markup(element: Node, include_formatting: bool) -> String {
    let alt_raw = format!("{} {}", element.get("title").unwrap_or_default(), element.get("alt").unwrap_or_default());
    let mut alt = pystr::strip(&alt_raw).to_string();
    if include_formatting {
        alt = escape_inline_specials(&alt);
    }
    md_link(&alt, Some(&element.get("src").unwrap_or_default()), true)
}

fn collect_inline_text(element: Node, include_formatting: bool) -> Result<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = element.text().filter(|t| !t.is_empty()) {
        parts.push(t);
    }
    let mut it = element.iter_children(Tags::Any, false);
    while let Some(child) = it.next() {
        if child.has_tag("graphic") {
            parts.push(image_markup(child, include_formatting));
        } else if child.has_tag("lb") {
            parts.push("\n".into());
        } else if INLINE_FORMATTABLE.contains(&child.tag()) {
            parts.push(replace_element_text(child, include_formatting, false)?);
        } else if let Some(t) = child.text().filter(|t| !t.is_empty()) {
            parts.push(t);
        }
        if let Some(t) = child.tail().filter(|t| !t.is_empty()) {
            parts.push(t);
        }
    }
    Ok(parts.concat())
}

fn closes_container(element: Node, tag: &str) -> bool {
    if element.tag() == tag {
        return element.len() == 0;
    }
    let nxt = element.next();
    match nxt {
        None => true,
        Some(n) => tag == "item" && n.has_tag("item"),
    }
}

fn opens_item(mut element: Node) -> bool {
    while !element.has_tag("item") {
        let parent = match element.parent() {
            None => return false,
            Some(p) => p,
        };
        if element.prev().is_some() || text_chars_test(parent.text().as_deref()) {
            return false;
        }
        element = parent;
    }
    true
}

fn item_needs_marker(item: Node) -> bool {
    if text_chars_test(item.text().as_deref()) {
        return true;
    }
    for child in item.children() {
        if child.has_tag("list") {
            return false;
        }
        let s = child.itertext_concat() + &child.tail().unwrap_or_default();
        if text_chars_test(Some(&s)) || child.iter(Tags::Names(&["graphic"])).next().is_some() {
            return true;
        }
    }
    false
}

fn escape_cell(text: &str, in_cell: bool) -> String {
    if in_cell {
        text.replace('|', "\\|").replace('\n', " ")
    } else {
        text.to_string()
    }
}

/// replace_element_text(element, include_formatting, in_cell)
pub fn replace_element_text(element: Node, include_formatting: bool, in_cell: bool) -> Result<String> {
    let mut elem_text = if consumes_inline_children(element) {
        collect_inline_text(element, include_formatting)?
    } else {
        element.text().unwrap_or_default()
    };
    let tag = element.tag().to_string();
    if include_formatting && !elem_text.is_empty() && !in_cell && ["p", "quote", "item"].contains(&tag.as_str()) {
        elem_text = escape_block_start(&elem_text);
    }
    if include_formatting && !elem_text.is_empty() {
        if ["article", "list", "table"].contains(&tag.as_str()) {
            elem_text = pystr::strip(&elem_text).to_string();
        } else if tag == "head" && !in_cell {
            elem_text = format!("{} {}", heading_prefix(element), elem_text);
        } else if tag == "del" {
            elem_text = md_wrap(&elem_text, "~~", None);
        } else if tag == "hi" {
            let rend = element.get("rend").unwrap_or_default();
            match hi_formatting(&rend) {
                Some("`") => elem_text = md_code(&elem_text),
                Some(marker) => elem_text = md_wrap(&elem_text, marker, None),
                None => {
                    if let Some(t) = hi_html_tag(&rend) {
                        elem_text = md_wrap(&elem_text, &format!("<{}>", t), Some(&format!("</{}>", t)));
                    }
                }
            }
        } else if tag == "code" {
            let lbs = crate::xpath::xpath_nodes(element, ".//lb")?;
            if elem_text.contains('\n') || !lbs.is_empty() {
                for lb in lbs {
                    elem_text = format!("{}\n{}", elem_text, lb.tail().unwrap_or_default());
                    if let Some(p) = lb.parent() {
                        p.remove(lb)?;
                    }
                }
                let fence = code_fence(&elem_text, 3);
                let language = element.get("rend").unwrap_or_default();
                elem_text = format!("{}{}\n{}\n{}\n", fence, language, elem_text, fence);
            } else {
                elem_text = md_code(&elem_text);
            }
        }
    }
    if tag == "ref" {
        let stripped = pystr::strip(&elem_text).to_string();
        if !stripped.is_empty() {
            let target = element.get("target").filter(|t| !t.is_empty());
            if target.is_none() {
                crate::pylog!(WARNING, "xml", "missing link attribute: %s %s'", &elem_text, crate::pyfmt::dict_repr(&element.attrib_items()));
            }
            let link_text = md_link(&stripped, target.as_deref(), false);
            elem_text = replace_first(&elem_text, &stripped, &link_text);
        } else {
            crate::pylog!(WARNING, "xml", "empty link: %s %s", &elem_text, crate::pyfmt::dict_repr(&element.attrib_items()));
        }
    }
    if tag == "cell" {
        elem_text = pystr::strip(&elem_text).to_string();
        if !elem_text.is_empty() && element.len() > 0 {
            elem_text.push(' ');
        }
    }
    Ok(elem_text)
}

fn append_spaced(returnlist: &mut Vec<String>, text: &str) {
    let mut t = text;
    if t.starts_with(' ') && SEPARATORS.contains(&last_char(returnlist).as_str()) {
        t = &t[1..];
    }
    if !t.is_empty() {
        returnlist.push(t.to_string());
    }
}

fn append_tail(
    element: Node,
    returnlist: &mut Vec<String>,
    in_cell: bool,
    in_item: bool,
    include_formatting: bool,
    list_positions: &mut HashMap<Node, usize>,
) {
    let tail = match element.tail().filter(|t| !t.is_empty()) {
        None => return,
        Some(t) => t,
    };
    let parent = element.parent();
    if include_formatting && element.has_tag("list") && in_item && !in_cell && parent.is_some()
        && !pystr::strip(&tail).is_empty()
    {
        let marker = list_marker(parent.unwrap(), true, list_positions);
        returnlist.push(format!("\u{2424}\n{}{}", " ".repeat(pystr::len(&marker)), pystr::strip(&tail)));
        return;
    }
    if in_cell || in_item || element.has_tag("list") {
        let mut core = pystr::strip(&tail).to_string();
        let first = tail.chars().next().unwrap();
        if !core.is_empty() && (pystr::is_space(first) || !INLINE_FORMATTABLE.contains(&element.tag())) {
            core = format!(" {}", core);
        }
        let last = tail.chars().last().unwrap();
        if pystr::is_space(last) {
            if let Some(n) = element.next() {
                if INLINE_CARRIED.contains(&n.tag()) {
                    core.push(' ');
                }
            }
        }
        append_spaced(returnlist, &escape_cell(&core, in_cell));
        return;
    }
    let tail = if NEWLINE_ELEMS.contains(&element.tag()) { pystr::lstrip(&tail).to_string() } else { tail };
    returnlist.push(tail);
}

/// process_element(...)
pub fn process_element(
    element: Node,
    returnlist: &mut Vec<String>,
    include_formatting: bool,
    in_cell: bool,
    in_item: bool,
    list_positions: &mut HashMap<Node, usize>,
    quote_body: bool,
) -> Result<()> {
    let tag = element.tag().to_string();
    if tag == "quote"
        && include_formatting
        && !in_cell
        && !in_item
        && !quote_body
        && element.get("rend").as_deref() != Some("pre")
    {
        return process_quote(element, returnlist, list_positions);
    }
    let in_cell = in_cell || tag == "cell";
    let in_item = in_item || tag == "item";
    if tag == "cell" && element.prev().is_none() {
        returnlist.push("| ".into());
    }
    let lc = last_char(returnlist);
    if NEWLINE_ELEMS.contains(&tag.as_str()) && !in_cell && !in_item && !SEPARATORS.contains(&lc.as_str()) {
        returnlist.push("\n".into());
    } else if ["head", "p", "quote", "table"].contains(&tag.as_str())
        && !(lc.chars().next().map_or(false, pystr::is_space))
        && !SEPARATORS.contains(&lc.as_str())
        && (element.has_text() || element.len() == 0 || !element.child(0).unwrap().has_tag("lb"))
    {
        returnlist.push(" ".into());
    }

    let consumes_children = consumes_inline_children(element);
    let renders_inline = element.has_text() || consumes_children;

    if tag == "item" && !in_cell && item_needs_marker(element) {
        returnlist.push(list_marker(element, include_formatting, list_positions));
    }

    if renders_inline && (tag != "item" || consumes_children || text_chars_test(element.text().as_deref())) {
        let t = replace_element_text(element, include_formatting, in_cell)?;
        returnlist.push(escape_cell(&t, in_cell));
    } else if include_formatting && tag == "head" && !in_cell && element.len() > 0 {
        returnlist.push(format!("{} ", heading_prefix(element)));
    }

    if tag == "list" && in_item {
        let lc = last_char(returnlist);
        if lc != "\n" && !lc.is_empty() {
            returnlist.push("\n".into());
        }
    }

    if !consumes_children {
        let mut it = element.iter_children(Tags::Any, false);
        while let Some(child) = it.next() {
            process_element(child, returnlist, include_formatting, in_cell, in_item, list_positions, false)?;
        }
    }

    if !renders_inline {
        if tag == "graphic" {
            returnlist.push(escape_cell(&image_markup(element, include_formatting), in_cell));
            if let Some(t) = element.tail().filter(|t| !t.is_empty()) {
                returnlist.push(escape_cell(&format!(" {}", pystr::strip(&t)), in_cell));
            }
        } else if NEWLINE_ELEMS.contains(&tag.as_str()) {
            if tag == "row" {
                let cells = element.findall("cell");
                if cells.iter().any(|c| c.get("role").as_deref() == Some("head")) {
                    returnlist.push(format!("\n|{}\n", "---|".repeat(cells.len())));
                }
            } else if !in_cell && !(tag == "lb" && in_item && opens_item(element)) {
                returnlist.push("\n".into());
            }
        } else if tag != "cell" && tag != "item" {
            if in_cell || text_chars_test(element.tail().as_deref()) {
                append_tail(element, returnlist, in_cell, in_item, include_formatting, list_positions);
            }
            return Ok(());
        }
    }

    let last_in_item = in_item && closes_container(element, "item");
    let last_in_cell = in_cell && closes_container(element, "cell");
    if NEWLINE_ELEMS.contains(&tag.as_str()) && !in_cell && !in_item {
        returnlist.push(if include_formatting && tag != "row" { "\n\u{2424}\n".into() } else { "\n".into() });
    } else if tag == "cell" {
        returnlist.push(" | ".into());
    } else if (tag == "head" || tag == "item") && in_cell && !last_in_cell {
        append_spaced(returnlist, " ");
    } else if !SPECIAL_FORMATTING.contains(&tag.as_str()) && !last_in_item && !last_in_cell {
        append_spaced(returnlist, " ");
    }

    if tag != "graphic" {
        append_tail(element, returnlist, in_cell, in_item, include_formatting, list_positions);
    }

    if last_in_item && !in_cell {
        returnlist.push("\n".into());
    }
    Ok(())
}

fn process_quote(element: Node, returnlist: &mut Vec<String>, list_positions: &mut HashMap<Node, usize>) -> Result<()> {
    let lc = last_char(returnlist);
    if lc != "\n" && !lc.is_empty() {
        returnlist.push("\n".into());
    }
    let tail = element.tail();
    element.set_tail(None)?;
    let mut quoted: Vec<String> = Vec::new();
    process_element(element, &mut quoted, true, false, false, list_positions, true)?;
    element.set_tail(tail.as_deref())?;
    let mut lines: Vec<String> = Vec::new();
    let joined = quoted.concat();
    for line in pystr::splitlines(&joined) {
        if line.is_empty() {
            continue;
        }
        if !line.trim_matches('\u{2424}').is_empty() {
            lines.push(format!("> {}", line));
        } else if !lines.is_empty() && lines.last().unwrap() != ">" {
            lines.push(">".into());
        }
    }
    while lines.last().map(|l| l == ">").unwrap_or(false) {
        lines.pop();
    }
    returnlist.push(lines.join("\n"));
    returnlist.push("\n\u{2424}\n".into());
    append_tail(element, returnlist, false, false, true, list_positions);
    Ok(())
}

fn unescape_text(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    HTML_ENTITY_RE.sub_fn(text, 0, |m| {
        let g1 = m.group(1).unwrap();
        if g1.starts_with('#') {
            crate::htmlentities::unescape(m.as_str())
        } else {
            match crate::htmlentities::html5_get(g1) {
                Some(v) => v.to_string(),
                None => m.as_str().to_string(),
            }
        }
    })
}

/// xmltotxt(xmloutput, include_formatting)
pub fn xmltotxt(xmloutput: Option<Node>, include_formatting: bool) -> Result<String> {
    let xmloutput = match xmloutput {
        None => return Ok(String::new()),
        Some(x) => x,
    };
    let mut returnlist: Vec<String> = Vec::new();
    let xmloutput = xmloutput.deepcopy();
    let elems: Vec<Node> = xmloutput.iter(Tags::Any).collect();
    for element in elems {
        if let Some(t) = element.text().filter(|t| !t.is_empty()) {
            element.set_text(Some(&unescape_text(&t)))?;
        }
        if let Some(t) = element.tail().filter(|t| !t.is_empty()) {
            element.set_tail(Some(&unescape_text(&t)))?;
        }
        if element.has_tag("graphic") {
            for attribute in ["title", "alt"] {
                if let Some(v) = element.get(attribute).filter(|v| !v.is_empty()) {
                    element.set(attribute, &unescape_text(&v))?;
                }
            }
        }
    }
    if include_formatting {
        escape_and_convert_math_tree(xmloutput)?;
        collapse_emphasis(xmloutput, &[])?;
        merge_adjacent_hi(xmloutput)?;
        strip_block_whitespace(xmloutput)?;
    }
    let mut positions = HashMap::new();
    process_element(xmloutput, &mut returnlist, include_formatting, false, false, &mut positions, false)?;
    Ok(sanitize(&returnlist.concat(), true, false).unwrap_or_default())
}

/// xmltocsv(document, include_formatting)
pub fn xmltocsv(document: &Document, include_formatting: bool) -> Result<String> {
    let null = "null";
    let posttext = xmltotxt(document.body, include_formatting)?;
    let posttext = if posttext.is_empty() { null.to_string() } else { posttext };
    let commentstext = xmltotxt(document.commentsbody, include_formatting)?;
    let commentstext = if commentstext.is_empty() { null.to_string() } else { commentstext };
    let o = |v: &Option<String>| v.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| null.to_string());
    let cats = document.categories.clone().unwrap_or_default().join(";");
    let tags = document.tags.clone().unwrap_or_default().join(";");
    let row: Vec<String> = vec![
        o(&document.url),
        o(&document.id),
        o(&document.fingerprint),
        o(&document.hostname),
        o(&document.title),
        o(&document.image),
        o(&document.date),
        posttext,
        commentstext,
        o(&document.license),
        o(&document.pagetype),
        o(&document.author),
        o(&document.description),
        o(&document.sitename),
        if cats.is_empty() { null.into() } else { cats },
        if tags.is_empty() { null.into() } else { tags },
        o(&document.language),
        o(&document.filedate),
    ];
    Ok(crate::csvw::write_row(&row, '\t'))
}

/// write_teitree(docmeta)
pub fn write_teitree(docmeta: &Document) -> Result<Node> {
    let teidoc = dom::new_element_ext("TEI", false, &[("xmlns", "http://www.tei-c.org/ns/1.0")])?;
    write_fullheader(teidoc, docmeta)?;
    let textelem = sub_element(teidoc, "text")?;
    let textbody = sub_element(textelem, "body")?;
    for (body, kind) in [(docmeta.body.unwrap(), "entry"), (docmeta.commentsbody.unwrap(), "comments")] {
        let b = clean_attributes(body)?;
        b.set_tag("div")?;
        body.set("type", kind)?;
        textbody.append(body)?;
    }
    Ok(teidoc)
}

fn define_publisher_string(docmeta: &Document) -> String {
    let host = docmeta.hostname.clone().filter(|s| !s.is_empty());
    let site = docmeta.sitename.clone().filter(|s| !s.is_empty());
    if let (Some(h), Some(s)) = (&host, &site) {
        let s_norm = pystr::lower(pystr::strip(s));
        let s_norm = s_norm.strip_prefix("www.").unwrap_or(&s_norm).to_string();
        let h_low = pystr::lower(h);
        let h_norm = h_low.strip_prefix("www.").unwrap_or(&h_low);
        if s_norm != h_norm {
            return format!("{} ({})", pystr::strip(s), h);
        }
    }
    let publisher = host.or(site).unwrap_or_else(|| "N/A".to_string());
    if publisher == "N/A" {
        crate::pylog!(WARNING, "xml", "no publisher for URL %s", docmeta.url.as_deref());
    }
    publisher
}

fn sub_text(parent: Node, tag: &str, attrs: &[(&str, &str)], text: Option<&str>) -> Result<Node> {
    let e = sub_element_attrs(parent, tag, attrs)?;
    e.set_text(text)?;
    Ok(e)
}

/// write_fullheader(teidoc, docmeta)
pub fn write_fullheader(teidoc: Node, docmeta: &Document) -> Result<Node> {
    let header = sub_element(teidoc, "teiHeader")?;
    let filedesc = sub_element(header, "fileDesc")?;
    let bib_titlestmt = sub_element(filedesc, "titleStmt")?;
    sub_text(bib_titlestmt, "title", &[("type", "main")], docmeta.title.as_deref())?;
    if let Some(a) = docmeta.author.as_deref().filter(|a| !a.is_empty()) {
        sub_text(bib_titlestmt, "author", &[], Some(a))?;
    }
    let publicationstmt_a = sub_element(filedesc, "publicationStmt")?;
    let publisher_string = define_publisher_string(docmeta);
    if let Some(l) = docmeta.license.as_deref().filter(|l| !l.is_empty()) {
        sub_text(publicationstmt_a, "publisher", &[], Some(&publisher_string))?;
        let availability = sub_element(publicationstmt_a, "availability")?;
        sub_text(availability, "p", &[], Some(l))?;
    } else {
        sub_element(publicationstmt_a, "p")?;
    }
    let notesstmt = sub_element(filedesc, "notesStmt")?;
    if let Some(id) = docmeta.id.as_deref().filter(|s| !s.is_empty()) {
        sub_text(notesstmt, "note", &[("type", "id")], Some(id))?;
    }
    sub_text(notesstmt, "note", &[("type", "fingerprint")], docmeta.fingerprint.as_deref())?;
    if let Some(i) = docmeta.image.as_deref().filter(|s| !s.is_empty()) {
        sub_text(notesstmt, "note", &[("type", "image")], Some(i))?;
    }
    if let Some(p) = docmeta.pagetype.as_deref().filter(|s| !s.is_empty()) {
        sub_text(notesstmt, "note", &[("type", "pagetype")], Some(p))?;
    }
    let sourcedesc = sub_element(filedesc, "sourceDesc")?;
    let source_bibl = sub_element(sourcedesc, "bibl")?;
    let sigle_parts: Vec<&str> = [docmeta.sitename.as_deref(), docmeta.date.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    let sigle = sigle_parts.join(", ");
    if sigle.is_empty() {
        crate::pylog!(WARNING, "xml", "no sigle for URL %s", docmeta.url.as_deref());
    }
    let title_parts: Vec<&str> =
        [docmeta.title.as_deref(), Some(sigle.as_str())].into_iter().flatten().filter(|s| !s.is_empty()).collect();
    source_bibl.set_text(Some(&title_parts.join(", ")))?;
    sub_text(sourcedesc, "bibl", &[("type", "sigle")], Some(&sigle))?;
    let biblfull = sub_element(sourcedesc, "biblFull")?;
    let bib_titlestmt = sub_element(biblfull, "titleStmt")?;
    sub_text(bib_titlestmt, "title", &[("type", "main")], docmeta.title.as_deref())?;
    if let Some(a) = docmeta.author.as_deref().filter(|a| !a.is_empty()) {
        sub_text(bib_titlestmt, "author", &[], Some(a))?;
    }
    let publicationstmt = sub_element(biblfull, "publicationStmt")?;
    sub_text(publicationstmt, "publisher", &[], Some(&publisher_string))?;
    if let Some(u) = docmeta.url.as_deref().filter(|s| !s.is_empty()) {
        sub_element_attrs(publicationstmt, "ptr", &[("type", "URL"), ("target", u)])?;
    }
    sub_text(publicationstmt, "date", &[], docmeta.date.as_deref())?;
    let profiledesc = sub_element(header, "profileDesc")?;
    let abstract_ = sub_element(profiledesc, "abstract")?;
    sub_text(abstract_, "p", &[], docmeta.description.as_deref())?;
    if let Some(l) = docmeta.language.as_deref().filter(|s| !s.is_empty()) {
        let langusage = sub_element(profiledesc, "langUsage")?;
        sub_text(langusage, "language", &[("ident", l)], Some(l))?;
    }
    let cats = docmeta.categories.clone().unwrap_or_default();
    let tags = docmeta.tags.clone().unwrap_or_default();
    if !cats.is_empty() || !tags.is_empty() {
        let textclass = sub_element(profiledesc, "textClass")?;
        let keywords = sub_element(textclass, "keywords")?;
        for c in &cats {
            sub_text(keywords, "term", &[("type", "categories")], Some(c))?;
        }
        for t in &tags {
            sub_text(keywords, "term", &[("type", "tags")], Some(t))?;
        }
    }
    let creation = sub_element(profiledesc, "creation")?;
    sub_text(creation, "date", &[("type", "download")], docmeta.filedate.as_deref())?;
    let encodingdesc = sub_element(header, "encodingDesc")?;
    let appinfo = sub_element(encodingdesc, "appInfo")?;
    let application = sub_element_attrs(appinfo, "application", &[("version", PKG_VERSION), ("ident", "Trafilatura")])?;
    sub_text(application, "label", &[], Some("Trafilatura"))?;
    sub_element_attrs(application, "ptr", &[("target", "https://github.com/adbar/trafilatura")])?;
    Ok(header)
}

fn handle_text_content_of_div_nodes(element: Node) -> Result<()> {
    if let Some(t) = element.text() {
        if !pystr::strip(&t).is_empty() {
            let first = element.child(0);
            if element.len() > 0 && first.unwrap().has_tag("p") {
                let f = first.unwrap();
                let v = format!("{} {}", t, f.text().unwrap_or_default());
                f.set_text(Some(pystr::strip(&v)))?;
            } else {
                let new_child = element_new("p")?;
                new_child.set_text(Some(&t))?;
                element.insert(0, new_child)?;
            }
            element.set_text(None)?;
        }
    }
    if let Some(t) = element.tail() {
        if !pystr::strip(&t).is_empty() {
            let last = element.child(-1);
            if element.len() > 0 && last.unwrap().has_tag("p") {
                let l = last.unwrap();
                let v = format!("{} {}", l.text().unwrap_or_default(), t);
                l.set_text(Some(pystr::strip(&v)))?;
            } else {
                let new_child = element_new("p")?;
                new_child.set_text(Some(&t))?;
                element.append(new_child)?;
            }
            element.set_tail(None)?;
        }
    }
    Ok(())
}

fn element_new(tag: &str) -> Result<Node> {
    element(tag)
}

fn handle_unwanted_tails(element: Node) -> Result<()> {
    let tail = element.tail().filter(|t| !t.is_empty()).map(|t| pystr::strip(&t).to_string());
    element.set_tail(tail.as_deref())?;
    let tail = match tail.filter(|t| !t.is_empty()) {
        None => return Ok(()),
        Some(t) => t,
    };
    if element.has_tag("p") {
        let parts: Vec<String> = [element.text(), Some(tail.clone())].into_iter().flatten().filter(|s| !s.is_empty()).collect();
        element.set_text(Some(&parts.join(" ")))?;
    } else {
        let new_sibling = element_new("p")?;
        new_sibling.set_text(Some(&tail))?;
        element.addnext(new_sibling)?;
    }
    element.set_tail(None)?;
    Ok(())
}

fn tei_handle_complex_head(element: Node) -> Result<Node> {
    let attrs = element.attrib_items();
    let attr_refs: Vec<(&str, &str)> = attrs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let new_element = dom::new_element_ext("ab", false, &attr_refs)?;
    let t = element.text().filter(|t| !t.is_empty()).map(|t| pystr::strip(&t).to_string());
    new_element.set_text(t.as_deref())?;
    let mut it = element.iter_children(Tags::Any, false);
    while let Some(child) = it.next() {
        if child.has_tag("p") {
            if new_element.len() > 0 || new_element.has_text() {
                if new_element.len() == 0 || new_element.child(-1).unwrap().has_tail() {
                    sub_element(new_element, "lb")?;
                }
                new_element.child(-1).unwrap().set_tail(child.text().as_deref())?;
            } else {
                new_element.set_text(child.text().as_deref())?;
            }
        } else {
            new_element.append(child)?;
        }
    }
    let tail = element.tail().filter(|t| !t.is_empty()).map(|t| pystr::strip(&t).to_string());
    if let Some(t) = tail.filter(|t| !t.is_empty()) {
        new_element.set_tail(Some(&t))?;
    }
    Ok(new_element)
}

fn wrap_unwanted_siblings_of_div(div_element: Node) -> Result<()> {
    let mut runs: Vec<Vec<Node>> = vec![vec![]];
    for sibling in div_element.iter_siblings(Tags::Any, false) {
        if sibling.has_tag("div") {
            break;
        }
        if TEI_DIV_SIBLINGS.contains(&sibling.tag()) {
            runs.last_mut().unwrap().push(sibling);
        } else if !runs.last().unwrap().is_empty() {
            runs.push(vec![]);
        }
    }
    for run in runs.into_iter().filter(|r| !r.is_empty()) {
        let wrapper = element_new("div")?;
        run[0].addprevious(wrapper)?;
        wrapper.extend(&run)?;
    }
    Ok(())
}

fn move_element_one_level_up(element: Node) -> Result<()> {
    let parent = element.parent();
    let grand_parent = parent.and_then(|p| p.parent());
    let (parent, grand_parent) = match (parent, grand_parent) {
        (Some(p), Some(g)) => (p, g),
        _ => return Ok(()),
    };
    let new_elem = element_new("p")?;
    let sibs: Vec<Node> = element.iter_siblings(Tags::Any, false).collect();
    new_elem.extend(&sibs)?;
    parent.addnext(element)?;
    let tail = element.tail().filter(|t| !t.is_empty()).map(|t| pystr::strip(&t).to_string());
    if let Some(t) = tail.filter(|t| !t.is_empty()) {
        new_elem.set_text(Some(&t))?;
        element.set_tail(None)?;
    }
    let tail = parent.tail().filter(|t| !t.is_empty()).map(|t| pystr::strip(&t).to_string());
    if let Some(t) = tail.filter(|t| !t.is_empty()) {
        new_elem.set_tail(Some(&t))?;
        parent.set_tail(None)?;
    }
    if new_elem.len() > 0 || new_elem.has_text() || new_elem.has_tail() {
        element.addnext(new_elem)?;
    }
    if parent.len() == 0 && !parent.has_text() {
        grand_parent.remove(parent)?;
    }
    Ok(())
}
