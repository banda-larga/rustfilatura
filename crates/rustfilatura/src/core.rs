//! Port of trafilatura/core.py

use crate::baseline::{baseline, html2txt, html2txt_len};
use crate::dedup::{content_fingerprint, duplicate_test};
use crate::dom::{element, strip_tags, Node, Tags};
use crate::errors::{Error, Result};
use crate::external::{compare_extraction, justext_rescue};
use crate::htmlprocessing::{build_html_output, convert_tags, prune_unwanted_nodes, tree_cleaning};
use crate::lazy_re;
use crate::main_extractor::{elem_text, extract_comments, extract_content, DEFERRED_ATTR};
use crate::pystr;
use crate::settings::{sanitize_source, Document, Extractor, Focus};
use crate::utils::{check_html_lang, copy_clean_tree, document_base_url, langid_flag, load_html, normalize_unicode, HtmlInput};
use crate::xmlout::{build_json_output, control_xml_output, delete_element, keeps_empty, xmltocsv, xmltotxt, META_ATTRIBUTES};
use crate::xpath::XPath;
use crate::xpaths_gen as xp;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

pub const ESCALATION_MAX_LENGTH: usize = 3000;
pub const ESCALATION_PAGE_SHARE: f64 = 0.2;
pub const ESCALATION_ACCEPT_RATIO: f64 = 1.5;
pub const ESCALATION_JUSTEXT_RATIO: f64 = 2.0;

pub const YAML_RESERVED: &[&str] = &["true", "false", "yes", "no", "on", "off", "y", "n", "null", "none", "~"];

/// _yaml_scalar(value)
pub fn yaml_scalar(value: &str) -> String {
    let ok = !value.is_empty()
        && value == pystr::strip(value)
        && pystr::is_alpha_c(value.chars().next().unwrap())
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with(':')
        && !YAML_RESERVED.contains(&pystr::lower(value).as_str())
        && value.chars().all(|ch| ch >= ' ' && ch != '\x7f');
    if ok {
        return value.to_string();
    }
    let mut out = String::new();
    crate::jsonw::dump_str(value, &mut out);
    out
}

/// determine_returnstring(document, options)
pub fn determine_returnstring(document: &mut Document, options: &Extractor) -> Result<String> {
    determine_returnstring_tree(document, options).map(|(s, _)| s)
}

/// determine_returnstring, with the XML/TEI output tree the document's body and comments were
/// moved into (as in trafilatura, where they stay in it after the call)
pub fn determine_returnstring_tree(document: &mut Document, options: &Extractor) -> Result<(String, Option<Node>)> {
    let mut output_tree: Option<Node> = None;
    let returnstring = if options.format.contains("xml") {
        let body = document.body.unwrap();
        let mut it = body.iter(Tags::Elements);
        while let Some(el) = it.next() {
            if el.len() == 0 && !el.has_text() && !el.has_tail() && !keeps_empty(el) {
                delete_element(el, false)?;
            }
        }
        let (s, t) = crate::xmlout::control_xml_output_tree(document, options)?;
        output_tree = Some(t);
        s
    } else if options.format == "csv" {
        xmltocsv(document, options.formatting)?
    } else if options.format == "json" {
        build_json_output(document, options.with_metadata)?
    } else if options.format == "html" {
        build_html_output(document, options.with_metadata)?
    } else {
        let mut header = String::new();
        if options.with_metadata {
            let mut fields = String::new();
            for &attr in META_ATTRIBUTES {
                match attr {
                    "categories" | "tags" => {
                        let v = if attr == "categories" { &document.categories } else { &document.tags };
                        if let Some(l) = v.as_ref().filter(|l| !l.is_empty()) {
                            fields.push_str(&format!("{}: {}\n", attr, crate::pyfmt::list_repr(l)));
                        }
                    }
                    _ => {
                        if let Some(v) = crate::xmlout::meta_value(document, attr) {
                            fields.push_str(&format!("{}: {}\n", attr, yaml_scalar(&v)));
                        }
                    }
                }
            }
            header = format!("---\n{}---\n", fields);
        }
        let mut s = format!("{}{}", header, xmltotxt(document.body, options.formatting)?);
        if document.commentsbody.is_some() {
            s = pystr::strip(&format!("{}\n{}", s, xmltotxt(document.commentsbody, options.formatting)?)).to_string();
        }
        s
    };
    Ok((normalize_unicode(&returnstring), output_tree))
}

lazy_re!(
    DISCUSSION_FORUM_POSTING_RE,
    r#""@type"\s*:\s*"DiscussionForumPosting"|"@type"\s*:\s*\[[^\]]*"DiscussionForumPosting""#
);

pub fn forum_thread_page(tree: Node) -> bool {
    tree.findall(".//script[@type=\"application/ld+json\"]").into_iter().any(|script| {
        script.text().map_or(false, |t| !t.is_empty() && DISCUSSION_FORUM_POSTING_RE.is_match(&t))
    })
}

pub fn prepare_tree(tree: Node, options: &Extractor, url: Option<&str>) -> Result<Node> {
    convert_tags(tree_cleaning(tree.deepcopy(), options)?, options, url)
}

pub fn extract_and_compare(cleaned_tree: Node, tree: Node, options: &Extractor) -> Result<(Node, String)> {
    let (postbody, temp_text) = extract_content(cleaned_tree, options)?;
    if !options.fast {
        return compare_extraction(tree, postbody, temp_text, options);
    }
    Ok((postbody, temp_text))
}

pub fn recall_retry(esc_tree: Node, r_options: &Extractor, url: Option<&str>) -> Result<(Node, String)> {
    extract_and_compare(prepare_tree(esc_tree, r_options, url)?, esc_tree, r_options)
}

fn xps(v: &[XPath]) -> Vec<&XPath> {
    v.iter().collect()
}

/// trafilatura_sequence(tree, options, url)
pub fn trafilatura_sequence(tree: Node, options: &Extractor, url: Option<&str>) -> Result<(Node, String, Node, String)> {
    let is_forum = forum_thread_page(tree);
    let tree = prune_unwanted_nodes(tree, &xps(&xp::RAW_TREE_PRUNE_XPATH), false)?;
    let tree = if !options.comments && (options.focus == Focus::Precision || !is_forum) {
        prune_unwanted_nodes(tree, &xps(&xp::REMOVE_COMMENTS_AND_LISTS_XPATH), false)?
    } else {
        tree
    };
    let mut cleaned_tree = prepare_tree(tree, options, url)?;
    let mut commentsbody = element("body")?;
    let mut temp_comments = String::new();
    let mut forum_posts: Option<Node> = None;
    if options.comments {
        let (cb, tc, ct) = extract_comments(cleaned_tree, options)?;
        commentsbody = cb;
        temp_comments = tc;
        cleaned_tree = ct;
        if !temp_comments.is_empty() && is_forum {
            forum_posts = Some(commentsbody);
            commentsbody = element("body")?;
            temp_comments = String::new();
            cleaned_tree = prepare_tree(tree, options, url)?;
        }
    }
    if options.focus == Focus::Precision && !is_forum {
        cleaned_tree = prune_unwanted_nodes(cleaned_tree, &xps(&xp::REMOVE_COMMENTS_XPATH), false)?;
    }
    let (mut postbody, mut temp_text) = extract_and_compare(cleaned_tree, tree, options)?;

    if (pystr::len(&temp_text) as i64) < options.min_extracted_size && options.focus != Focus::Precision {
        let b_tree = if !temp_comments.is_empty() {
            prune_unwanted_nodes(tree.deepcopy(), &xps(&xp::REMOVE_COMMENTS_AND_LISTS_XPATH), false)?
        } else {
            tree
        };
        let (b_body, b_text, b_len) = baseline(HtmlInput::Tree(b_tree))?;
        if b_len > pystr::len(&temp_text) {
            postbody = b_body;
            temp_text = b_text;
            forum_posts = None;
        }
    }

    let tlen = pystr::len(&temp_text);
    if options.focus != Focus::Precision
        && (options.focus == Focus::Balanced || !options.fast)
        && tlen > 0
        && tlen < ESCALATION_MAX_LENGTH
        && (tlen as f64) < ESCALATION_PAGE_SHARE * page_text_len(tree)? as f64
    {
        let mut r_options = options.clone();
        r_options.focus = Focus::Recall;
        let esc_tree = if is_forum || !options.comments {
            tree
        } else {
            let x = if !temp_comments.is_empty() { &xp::REMOVE_COMMENTS_AND_LISTS_XPATH } else { &xp::REMOVE_COMMENTS_XPATH };
            prune_unwanted_nodes(tree.deepcopy(), &xps(x), false)?
        };
        let mut j_text = String::new();
        let mut j_body: Option<Node> = None;
        if !options.fast {
            let (b, t) = justext_rescue(esc_tree, options)?;
            j_body = Some(b);
            j_text = t;
        }
        let len_text = tlen;
        if pystr::len(&j_text) as f64 > ESCALATION_JUSTEXT_RATIO * len_text as f64 {
            postbody = j_body.unwrap();
            temp_text = j_text;
            forum_posts = None;
        } else if options.focus != Focus::Recall {
            let mut r_text = String::new();
            let mut r_body: Option<Node> = None;
            // any exception of the retry is caught
            if let Ok((b, t)) = recall_retry(esc_tree, &r_options, url) {
                r_body = Some(b);
                r_text = t;
            }
            let rl = pystr::len(&r_text);
            if rl as i64 >= options.min_extracted_size && rl as f64 > ESCALATION_ACCEPT_RATIO * len_text as f64 {
                postbody = r_body.unwrap();
                temp_text = r_text;
                forum_posts = None;
            }
        }
    }

    let deferred = postbody.findall(&format!("list[@{}]", DEFERRED_ATTR));
    if !deferred.is_empty() {
        for elem in deferred {
            elem.del_attr(DEFERRED_ATTR);
        }
        temp_text = pystr::strip(&postbody.itertext_join(" ")).to_string();
    }

    if let Some(fp) = forum_posts {
        let existing: Vec<String> = postbody.children().into_iter().map(elem_text).filter(|t| !t.is_empty()).collect();
        let existing = existing.join("\n");
        let salvaged: Vec<Node> = fp
            .children()
            .into_iter()
            .filter(|el| {
                let t = elem_text(*el);
                !t.is_empty() && !existing.contains(&t)
            })
            .collect();
        if !salvaged.is_empty() {
            postbody.extend(&salvaged)?;
            temp_text = pystr::strip(&postbody.itertext_join(" ")).to_string();
        }
    }
    Ok((postbody, temp_text, commentsbody, temp_comments))
}

/// prune_xpath argument of bare_extraction
#[derive(Clone, Debug, Default)]
pub struct PruneXpath(pub Vec<String>);

/// bare_extraction(filecontent, options=..., url=..., prune_xpath=...)
pub fn bare_extraction(
    input: HtmlInput,
    url: Option<&str>,
    options: &Extractor,
    prune_xpath: Option<&PruneXpath>,
) -> Result<Option<Document>> {
    let mut options = options.clone();
    if let Some(u) = url.filter(|u| !u.is_empty()) {
        if Some(u) != options.url.as_deref() {
            let src_falsy = options.source.as_deref().map_or(true, |s| s.is_empty());
            if src_falsy || options.source == sanitize_source(options.url.as_deref()) {
                options.source = sanitize_source(Some(u));
            }
            options.url = Some(u.to_string());
        }
    }
    let url = options.url.clone();
    if options.dedup.is_on() {
        options.dedup_seen = Some(Rc::new(RefCell::new(HashSet::new())));
    }
    // compile user xpaths outside of the try block: syntax errors propagate
    let compiled: Option<Vec<XPath>> = match prune_xpath {
        None => None,
        Some(p) => {
            let mut v = Vec::new();
            for x in &p.0 {
                let xp = XPath::new(x);
                xp.compile_check()?;
                v.push(xp);
            }
            Some(v)
        }
    };
    let r = (|| -> Result<Option<(Document, Node, String, Node, String)>> {
        let tree = match load_html(input, Some(options.max_file_size as usize))? {
            None => {
                crate::pylog!(ERROR, "core", "empty HTML tree: %s", url.as_deref());
                return Err(Error::value("empty HTML tree"));
            }
            Some(t) => t,
        };
        let mut tree = if let HtmlInput::Tree(_) = input { copy_clean_tree(tree)? } else { tree };
        if let Some(lang) = options.lang.as_deref().filter(|l| !l.is_empty()) {
            if (options.fast || !langid_flag()) && !check_html_lang(tree, lang, false) {
                crate::pylog!(ERROR, "core", "wrong HTML meta language: %s", options.source.as_deref());
                return Err(Error::value("wrong HTML meta language"));
            }
        }
        let mut document = if options.with_metadata {
            let document = crate::metadata::extract_metadata(
                HtmlInput::Tree(tree),
                url.as_deref(),
                Some(&options.date_params),
                options.fast,
                &options.author_blacklist,
            )?;
            let mut blacklisted: Option<String> = None;
            for u in [url.as_deref(), document.url.as_deref()].into_iter().flatten() {
                if blacklisted.is_none() && options.url_blacklist.iter().any(|b| b == u) {
                    blacklisted = Some(u.to_string());
                }
            }
            if let Some(b) = blacklisted {
                crate::pylog!(WARNING, "core", "blacklisted URL: %s", b);
                return Err(Error::value("blacklisted URL"));
            }
            if options.only_with_metadata
                && !(document.date.as_deref().map_or(false, |s| !s.is_empty())
                    && document.title.as_deref().map_or(false, |s| !s.is_empty())
                    && document.url.as_deref().map_or(false, |s| !s.is_empty()))
            {
                crate::pylog!(ERROR, "core", "no metadata: %s", options.source.as_deref());
                return Err(Error::value("no metadata"));
            }
            document
        } else {
            Document::default()
        };
        let lookup = match url.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => Some(u.to_string()),
            None => document.url.clone(),
        };
        let base_url = document_base_url(tree, lookup.as_deref());
        if base_url != options.url {
            options.url = base_url.clone();
        }
        if let Some(c) = &compiled {
            let refs: Vec<&XPath> = c.iter().collect();
            tree = prune_unwanted_nodes(tree, &refs, false)?;
        }
        let (postbody, temp_text, commentsbody, temp_comments) =
            trafilatura_sequence(tree, &options, base_url.as_deref())?;
        let len_text = pystr::len(&temp_text) as i64;
        let len_comments = pystr::len(&temp_comments) as i64;
        if let Some(mts) = options.max_tree_size.filter(|m| *m != 0) {
            if postbody.len() as i64 > mts {
                strip_tags(postbody, Tags::Names(&["hi"]));
            }
            if postbody.len() as i64 > mts {
                return Err(Error::value("output tree too long"));
            }
        }
        if len_text < options.min_output_size && len_comments < options.min_output_comm_size {
            return Err(Error::value("text and comments not long enough"));
        }
        if options.dedup.is_on() && duplicate_test(postbody, &options) {
            return Err(Error::value("duplicate document"));
        }
        if let Some(lang) = options.lang.as_deref().filter(|l| !l.is_empty()) {
            // sanity check on language (the detected language is kept in the metadata)
            if crate::utils::language_filter(&temp_text, &temp_comments, lang, &mut document.language, document.url.as_deref()) {
                return Err(Error::value("wrong language"));
            }
        } else if options.with_metadata && langid_flag() {
            // pass the detected language along with the metadata
            document.language = crate::utils::language_classifier(&temp_text, &temp_comments);
        }
        Ok(Some((document, postbody, temp_text, commentsbody, temp_comments)))
    })();
    let (mut document, postbody, temp_text, commentsbody, _temp_comments) = match r {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(None),
        Err(e) => {
            if e.is_type_or_value_error() {
                crate::pylog!(WARNING, "core", "discarding data: %s", options.source.as_deref());
                return Ok(None);
            }
            return Err(e);
        }
    };
    if options.format == "python" {
        document.text = Some(xmltotxt(Some(postbody), options.formatting)?);
        if options.comments {
            document.comments = Some(xmltotxt(Some(commentsbody), options.formatting)?);
            document.commentsbody = Some(commentsbody);
        } else {
            document.commentsbody = Some(element("body")?);
        }
        document.raw_text = document.text.clone();
    } else {
        document.raw_text = Some(temp_text);
        document.commentsbody = Some(commentsbody);
    }
    document.body = Some(postbody);
    Ok(Some(document))
}

pub const TXT_FORMATS: &[&str] = &["markdown", "txt"];

/// _internal_extraction(...) after option handling
pub fn internal_extraction(
    input: HtmlInput,
    url: Option<&str>,
    record_id: Option<&str>,
    options: &Extractor,
    prune_xpath: Option<&PruneXpath>,
) -> Result<Option<Document>> {
    let mut document = match bare_extraction(input, url, options, prune_xpath)? {
        None => return Ok(None),
        Some(d) => d,
    };
    if !TXT_FORMATS.contains(&options.format.as_str()) || options.with_metadata {
        if options.format == "python" {
            return Err(Error::value("'python' format only usable in bare_extraction() function"));
        }
        document.id = record_id.map(|s| s.to_string());
        if let Some(raw) = &document.raw_text {
            let title = document.title.clone().unwrap_or_else(|| "None".to_string());
            document.fingerprint = Some(content_fingerprint(&format!("{} {}", title, raw)));
        }
    }
    let text = determine_returnstring(&mut document, options)?;
    document.text = Some(text);
    Ok(Some(document))
}

/// extract(...) -> text in the chosen format
pub fn extract(input: HtmlInput, url: Option<&str>, record_id: Option<&str>, options: &Extractor, prune_xpath: Option<&PruneXpath>) -> Result<Option<String>> {
    Ok(internal_extraction(input, url, record_id, options, prune_xpath)?.and_then(|d| d.text))
}

/// len(html2txt(tree)) without copying the tree; RUSTFILATURA_CHECK_HTML2TXT=1 compares with
/// the copying implementation and panics on a mismatch
fn page_text_len(tree: Node) -> Result<usize> {
    let fast = html2txt_len(tree)?;
    static CHECK: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("RUSTFILATURA_CHECK_HTML2TXT").is_some());
    if *CHECK {
        let slow = pystr::len(&html2txt(HtmlInput::Tree(tree), true)?);
        assert_eq!(fast, slow, "html2txt_len mismatch");
    }
    Ok(fast)
}
