//! Port of trafilatura/external.py

use crate::dom::{self, strip_tags, Method, Node, Tags};
use crate::errors::Result;
use crate::htmlprocessing::{convert_tags, prune_unwanted_nodes, tree_cleaning};
use crate::justext_lite::{extract_paragraphs, tidy_spacing, HEADINGS};
use crate::main_extractor::handle_image;
use crate::pystr;
use crate::readability::Readability;
use crate::settings::{Extractor, Focus};
use crate::utils::{trim, trim_owned};
use crate::xmlout::{delete_element, TEI_VALID_TAGS};
use crate::xpaths_gen::OVERALL_DISCARD_XPATH;
use std::collections::HashSet;

const SANITIZED_XPATH: &str = ".//aside|.//audio|.//button|.//fencedframe|.//fieldset|.//figure|.//footer|.//iframe|.//input|.//label|.//link|.//nav|.//noindex|.//noscript|.//object|.//option|.//select|.//source|.//svg|.//time";
const JUSTEXT_OVERRIDE_RATIO: usize = 3;

/// HtmlElement() created on failure
fn empty_html_element() -> Result<Node> {
    dom::html_element("HtmlElement")
}

/// try_readability(htmlinput)
pub fn try_readability(htmlinput: Node) -> Result<Node> {
    let r = (|| -> Result<Option<Node>> {
        let doc = Readability::new(htmlinput, 25);
        let s = doc.summary()?;
        Ok(crate::utils::fromstring_bytes_bytesmode(&s))
    })();
    match r {
        Ok(Some(n)) => Ok(n),
        Ok(None) => empty_html_element(),
        Err(_) => empty_html_element(),
    }
}

fn prefer_readability(
    body: Node,
    algo_body: Node,
    algo_text: &str,
    len_text: usize,
    len_algo: usize,
    options: &Extractor,
) -> Result<bool> {
    if len_algo == 0 || len_algo == len_text {
        return Ok(false);
    }
    if len_text > 2 * len_algo {
        return Ok(false);
    }
    if len_text == 0 {
        return Ok(true);
    }
    if len_algo > 2 * len_text && !algo_text.starts_with('{') {
        return Ok(true);
    }
    if (len_algo as i64) > options.min_extracted_size * 2 {
        let no_p_text = !crate::xpath::xpath_eval(body, ".//p//text()")?.truthy();
        if no_p_text || body.findall(".//table").len() > body.findall(".//p").len() {
            return Ok(true);
        }
    }
    if options.focus == Focus::Recall && len_algo as f64 > 1.5 * len_text as f64 && !algo_text.starts_with('{') {
        return Ok(true);
    }
    if options.focus == Focus::Recall
        && !crate::xpath::xpath_eval(body, ".//head")?.truthy()
        && algo_body.iter(Tags::Names(&["h2", "h3", "h4"])).next().is_some()
        && len_algo > len_text
    {
        return Ok(true);
    }
    Ok(false)
}

/// compare_extraction(tree, body, text, options)
pub fn compare_extraction(tree: Node, body: Node, text: String, options: &Extractor) -> Result<(Node, String)> {
    let mut body = body;
    let mut text = text;
    let mut len_text = pystr::len(&text);
    if options.focus == Focus::Recall && (len_text as i64) > options.min_extracted_size * 10 {
        return Ok((body, text));
    }
    // readability works on a copy and returns a re-parsed summary: its working documents
    // are released as soon as it is done
    let mark = crate::dom::arena_mark();
    let mut raw_tree = tree.deepcopy();
    if options.focus == Focus::Precision {
        let v: Vec<&crate::xpath::XPath> = OVERALL_DISCARD_XPATH.iter().collect();
        raw_tree = prune_unwanted_nodes(raw_tree, &v, false)?;
    }
    let temppost_algo = try_readability(raw_tree)?;
    crate::dom::release_since(mark, &[temppost_algo, body]);
    let algo_text = trim_owned(temppost_algo.tostring(Method::Text, Some("utf-8"), false, true));
    let len_algo = pystr::len(&algo_text);
    let mut use_readability = prefer_readability(body, temppost_algo, &algo_text, len_text, len_algo, options)?;
    if use_readability {
        body = temppost_algo;
        text = algo_text;
        len_text = len_algo;
    }
    let unclean = crate::xpath::xpath_eval(body, SANITIZED_XPATH)?.truthy();
    if unclean || (len_text as i64) < options.min_extracted_size {
        let mark = crate::dom::arena_mark();
        let cleaned = tree_cleaning(tree.deepcopy(), options)?;
        let (body2, text2) = justext_rescue(cleaned, options)?;
        // the justext body owns its paragraphs (moved in): the cleaned copy can go
        crate::dom::release_since(mark, &[body2, body, temppost_algo]);
        let len_text2 = pystr::len(&text2);
        let accept = len_text2 > len_text
            || (unclean
                && len_text <= JUSTEXT_OVERRIDE_RATIO * len_text2
                && (!options.images || body.find(".//graphic").is_none()));
        if !text2.is_empty() && accept {
            body = body2;
            text = text2;
            use_readability = false;
        }
    }
    if use_readability {
        let (b, t) = sanitize_tree(body, options)?;
        body = b;
        text = t;
    }
    Ok((body, text))
}

/// _blocks(body)
fn blocks(body: Node) -> Vec<Node> {
    let mut out = Vec::new();
    for elem in body.children() {
        if elem.has_tag("list") {
            out.extend(elem.children());
        } else {
            out.push(elem);
        }
    }
    out
}

/// try_justext(tree, url, options)
pub fn try_justext(tree: Node, options: &Extractor) -> Result<Node> {
    let result_body = dom::html_element("body")?;
    let r = (|| -> Result<()> {
        let mut current_list: Option<Node> = None;
        let mut current_id = 0usize;
        for para in extract_paragraphs(tree)? {
            let kind = para.kind.as_str();
            let block = para.block;
            if kind == "ol" || kind == "ul" {
                if current_list.is_none() || para.list_id != current_id {
                    current_list = Some(dom::sub_element_attrs(result_body, "list", &[("rend", kind)])?);
                    current_id = para.list_id;
                }
                block.set_tag("item")?;
                current_list.unwrap().append(block)?;
                continue;
            }
            current_list = None;
            if HEADINGS.contains(&kind) {
                block.set_tag("head")?;
                block.set("rend", kind)?;
            } else {
                block.set_tag(kind)?;
            }
            result_body.append(block)?;
        }
        convert_markup(result_body, options)?;
        for elem in blocks(result_body) {
            if !elem.has_tag("code") {
                tidy_spacing(elem)?;
            }
        }
        Ok(())
    })();
    match r {
        Ok(()) => Ok(result_body),
        Err(_) => dom::html_element("body"),
    }
}

/// justext_rescue(tree, options)
pub fn justext_rescue(tree: Node, options: &Extractor) -> Result<(Node, String)> {
    let temppost_algo = try_justext(tree, options)?;
    let parts: Vec<String> = blocks(temppost_algo).into_iter().map(|b| b.itertext_concat()).collect();
    Ok((temppost_algo, trim(&parts.join(" "))))
}

/// sanitize_tree(tree, options) (external.py)
pub fn sanitize_tree(tree: Node, options: &Extractor) -> Result<(Node, String)> {
    let cleaned = convert_markup(tree_cleaning(tree, options)?, options)?;
    let t = trim_owned(cleaned.itertext_join(" "));
    Ok((cleaned, t))
}

/// convert_markup(tree, options)
pub fn convert_markup(tree: Node, options: &Extractor) -> Result<Node> {
    if options.links {
        strip_tags(tree, Tags::Names(&["span"]));
    } else {
        strip_tags(tree, Tags::Names(&["span", "a"]));
    }
    let url = options.url.clone();
    let tree = convert_tags(tree, options, url.as_deref())?;
    let graphics: Vec<Node> = tree.iter(Tags::Names(&["graphic"])).collect();
    for elem in graphics {
        match handle_image(elem, Some(options))? {
            None => delete_element(elem, true)?,
            Some(image) => {
                elem.attrib_clear();
                elem.attrib_update(&image.attrib_items())?;
            }
        }
    }
    let mut seen: HashSet<Option<Node>> = HashSet::new();
    let mut it = tree.iter(Tags::Names(&["tr"]));
    while let Some(tr) = it.next() {
        let parent = tr.parent();
        if !seen.contains(&parent) && tr.find("th").is_some() {
            seen.insert(parent);
            for c in tr.iter_children(Tags::Names(&["th"]), false) {
                c.set("role", "head")?;
            }
        }
    }
    let mut it = tree.iter(Tags::Names(&["td", "th", "tr"]));
    while let Some(elem) = it.next() {
        let t = if elem.has_tag("tr") { "row" } else { "cell" };
        elem.set_tag(t)?;
    }
    let mut tags: Vec<String> = Vec::new();
    for e in tree.iter(Tags::Elements) {
        let t = e.tag();
        if !TEI_VALID_TAGS.contains(&t) && !tags.iter().any(|x| x == t) {
            tags.push(t.to_string());
        }
    }
    if !tags.is_empty() {
        let refs: Vec<&str> = tags.iter().map(|s| s.as_str()).collect();
        strip_tags(tree, Tags::Names(&refs));
    }
    Ok(tree)
}
