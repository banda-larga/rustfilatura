//! Port of trafilatura/metadata.py

use crate::baseline::block_text;
use crate::courlan::{extract_domain, get_base_url, is_valid_url, normalize_url_parsed, validate_url};
use crate::dom::{Node, Tags};
use crate::errors::{Error, Result};
use crate::htmlentities::unescape;
use crate::htmlprocessing::prune_unwanted_nodes;
use crate::json::{self, JsonValue};
use crate::json_metadata::{extract_json, extract_json_parse_error, normalize_authors, normalize_json, normalize_json_values};
use crate::lazy_re;
use crate::pystr;
use crate::settings::{set_date_params, DateParams, Document};
use crate::utils::{language_code, line_processing, load_html, trim, trim_owned, HtmlInput, HTML_STRIP_TAGS};
use crate::xpath::XPath;
use crate::xpaths_gen as xp;
use std::sync::LazyLock;

/// value of the title slot before clean_and_trim (JSON-LD may provide any JSON value)
#[derive(Clone, Debug, Default)]
pub enum TitleVal {
    #[default]
    None,
    Str(String),
    Json(JsonValue),
}

impl TitleVal {
    pub fn from_json(v: &JsonValue) -> TitleVal {
        match v {
            JsonValue::Str(s) => TitleVal::Str(s.clone()),
            JsonValue::Null => TitleVal::None,
            other => TitleVal::Json(other.clone()),
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            TitleVal::None => false,
            TitleVal::Str(s) => !s.is_empty(),
            TitleVal::Json(j) => j.truthy(),
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            TitleVal::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// metadata Document during extraction
#[derive(Clone, Debug, Default)]
pub struct MetaDoc {
    pub title: TitleVal,
    pub author: Option<String>,
    pub url: Option<String>,
    pub hostname: Option<String>,
    pub description: Option<String>,
    pub sitename: Option<String>,
    pub date: Option<String>,
    pub categories: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub license: Option<String>,
    pub language: Option<String>,
    pub image: Option<String>,
    pub pagetype: Option<String>,
    pub filedate: Option<String>,
}

lazy_re!(META_URL, r"https?://(?:www\.|w[0-9]+\.)?([^/]+)");
lazy_re!(JSON_MINIFY, r#"("(?:\\.|[^"\\])*")|\s"#);
lazy_re!(
    JSON_WRAPPER,
    r"^\s*(?:(?://|/\*)\s*)?(?:<!\[CDATA\[|<!--)(?:\s*\*/)?|(?:(?://|/\*)\s*)?(?:\]\]>|--!?>)(?:\s*\*/)?\s*$"
);
lazy_re!(TITLE_SPLIT, r"(?:\s+[–•·—|⁄*⋆~‹«<›»>:-])+\s+");
lazy_re!(NON_WORD, r"\W+");
pub const GENERIC_HOST_LABELS: &[&str] = &["blog", "blogs", "home", "info", "news", "online", "shop", "store", "web"];
lazy_re!(HOSTNAME_REGEX, r"(?:[\w-]+\.)+(?:[^\W\d_]{2,}|xn--[a-z\d-]+)");
lazy_re!(CLEAN_META_TAGS, r#"["\']"#);
lazy_re!(LICENSE_REGEX, r"/(by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero)/([1-9]\.[0-9])");
lazy_re!(
    TEXT_LICENSE_REGEX,
    r"(cc|creative commons) (by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero) ?([1-9]\.[0-9])?",
    crate::pyre::I
);
lazy_re!(TITLE_AFTER_HEADLINE, r"\s*(?:[|–—•·~»›«‹-]|\s:)(?:\s+|$)");
lazy_re!(TITLE_BEFORE_HEADLINE, r"(?:\s[|–—•·~:»›/-]|:)\s*$");

pub static HEADLINE_CONTENT: LazyLock<&'static XPath> = LazyLock::new(|| &xp::HEADLINE_CONTENT);

/// separators of title segments (TITLE_SPLIT)
pub const TITLE_SEPARATORS: &str = "–•·—|⁄*⋆~‹«<›»>:-";
/// TITLE_TYPOGRAPHY: quotes and dashes read alike, soft hyphens dropped
pub const TITLE_TYPOGRAPHY: &[(char, Option<char>)] = &[
    ('„', Some('"')),
    ('“', Some('"')),
    ('”', Some('"')),
    ('«', Some('"')),
    ('»', Some('"')),
    ('‘', Some('\'')),
    ('’', Some('\'')),
    ('‚', Some('\'')),
    ('–', Some('-')),
    ('—', Some('-')),
    ('\u{ad}', None),
];

pub const METANAME_AUTHOR: &[&str] = &[
    "article:author", "atc-metaauthor", "author", "authors", "byl", "citation_author", "creator", "dc.creator",
    "dc.creator.aut", "dc:creator", "dcsext.author", "dcterms.creator", "dcterms.creator.aut", "parsely-author",
    "rbauthors", "sailthru.author", "shareaholic:article_author_name",
];
pub const METANAME_DESCRIPTION: &[&str] = &[
    "dc.description", "dc:description", "dcterms.abstract", "dcterms.description", "description",
    "sailthru.description", "twitter:description",
];
pub const METANAME_PUBLISHER: &[&str] = &[
    "article:publisher", "citation_journal_title", "copyright", "dc.publisher", "dc:publisher", "dcterms.publisher",
    "publisher", "rbpubname", "sailthru.publisher",
];
pub const METANAME_TAG: &[&str] =
    &["citation_keywords", "dcterms.subject", "keywords", "parsely-tags", "shareaholic:keywords", "tags"];
pub const METANAME_TITLE: &[&str] = &[
    "citation_title", "dc.title", "dcterms.title", "fb_title", "headline", "parsely-title", "rbtitle", "sailthru.title",
    "shareaholic:title", "title", "twitter:title",
];
pub const METANAME_IMAGE: &[&str] =
    &["image", "og:image", "og:image:secure_url", "og:image:url", "twitter:image", "twitter:image:src"];
pub const PROPERTY_AUTHOR: &[&str] = &["article:author", "author"];
pub const OG_PROPERTIES: &[(&str, &str)] = &[
    ("og:title", "title"),
    ("og:description", "description"),
    ("og:site_name", "sitename"),
    ("og:image", "image"),
    ("og:image:url", "image"),
    ("og:image:secure_url", "image"),
];
pub const OG_AUTHOR: &[&str] = &["og:author", "og:article:author"];
pub const EXTRA_META: &[&str] = &["charset", "http-equiv", "property"];
pub const BACKUP_ORDER: &[&str] = &["application-name", "twitter:site"];
pub const URL_SELECTORS: &[&str] = &[
    ".//head//link[@rel=\"canonical\"]",
    ".//head//base",
    ".//head//link[@rel=\"alternate\"][@hreflang=\"x-default\"]",
];

/// META_FIELDS: meta attribute -> {key -> Document field}, built as trafilatura builds it
/// (later entries override earlier ones)
pub static META_FIELDS: LazyLock<Vec<(&'static str, indexmap::IndexMap<&'static str, &'static str>)>> =
    LazyLock::new(|| {
        fn put(m: &mut indexmap::IndexMap<&'static str, &'static str>, keys: &[&'static str], v: &'static str) {
            for k in keys {
                m.insert(k, v);
            }
        }
        let mut property = indexmap::IndexMap::new();
        put(&mut property, &["article:tag"], "tags");
        put(&mut property, &["article:publisher"], "sitename");
        put(&mut property, PROPERTY_AUTHOR, "author");
        let images: Vec<&'static str> = METANAME_IMAGE.iter().copied().filter(|n| !n.starts_with("og:")).collect();
        put(&mut property, &images, "image");
        let mut name = indexmap::IndexMap::new();
        put(&mut name, METANAME_TAG, "tags");
        put(&mut name, &["twitter:url"], "url");
        put(&mut name, &["twitter:site"], "backup");
        put(&mut name, &["application-name"], "backup");
        put(&mut name, METANAME_IMAGE, "image");
        put(&mut name, METANAME_PUBLISHER, "sitename");
        put(&mut name, METANAME_DESCRIPTION, "description");
        put(&mut name, METANAME_TITLE, "title");
        put(&mut name, METANAME_AUTHOR, "author");
        let mut itemprop = indexmap::IndexMap::new();
        put(&mut itemprop, &["author"], "author");
        put(&mut itemprop, &["description"], "description");
        put(&mut itemprop, &["headline"], "title");
        vec![("property", property), ("name", name), ("itemprop", itemprop)]
    });

fn meta_field(attr: &str, key: &str) -> Option<&'static str> {
    META_FIELDS.iter().find(|(a, _)| *a == attr).and_then(|(_, m)| m.get(key).copied())
}

/// normalize_tags(tags)
pub fn normalize_tags(tags: &str) -> String {
    let trimmed = trim(&unescape(tags));
    if trimmed.is_empty() {
        return String::new();
    }
    CLEAN_META_TAGS.sub("", &trimmed, 0)
}

/// invert_citation_name(name)
pub fn invert_citation_name(name: &str) -> String {
    let (last, sep, first) = crate::urlparse::partition(name, ",");
    let (last, first) = (pystr::strip(last), pystr::strip(first));
    if !sep.is_empty()
        && !last.is_empty()
        && !first.is_empty()
        && !first.contains(',')
        && (!last.contains(' ') || !first.contains(' '))
    {
        return format!("{} {}", first, last);
    }
    name.to_string()
}

/// check_authors(authors, author_blacklist)
pub fn check_authors(authors: &str, author_blacklist: &[String]) -> Option<String> {
    let bl: Vec<String> = author_blacklist.iter().map(|a| pystr::lower(a)).collect();
    let new_authors: Vec<&str> = authors
        .split(';')
        .map(pystr::strip)
        .filter(|a| !bl.contains(&pystr::lower(a)))
        .collect();
    if !new_authors.is_empty() {
        return Some(pystr::strip_chars(&new_authors.join("; "), "; ").to_string());
    }
    None
}

/// extract_meta_json(tree, metadata, backup_sitename)
pub fn extract_meta_json(tree: Node, metadata: &mut MetaDoc, backup_sitename: Option<&str>) -> Result<()> {
    let elems = crate::xpath::xpath_nodes(
        tree,
        ".//script[@type=\"application/ld+json\" or @type=\"application/settings+json\"]",
    )?;
    for elem in elems {
        let text = match elem.text().filter(|t| !t.is_empty()) {
            None => continue,
            Some(t) => t,
        };
        let element_text = JSON_MINIFY.sub("\\1", &JSON_WRAPPER.sub("", &text, 0), 0);
        let schema = match json::loads(&element_text, false) {
            Ok(v) => normalize_json_values(v),
            Err(e) if e.kind == crate::errors::ErrorKind::JsonDecode => {
                let element_text = normalize_json(&element_text);
                match json::loads(&element_text, false) {
                    Ok(v) => v,
                    Err(e) if e.kind == crate::errors::ErrorKind::JsonDecode => {
                        extract_json_parse_error(&element_text, metadata);
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };
        extract_json(&schema, metadata, backup_sitename)?;
    }
    Ok(())
}

/// extract_opengraph(tree)
pub fn extract_opengraph(tree: Node) -> Result<MetaDoc> {
    let mut m = MetaDoc::default();
    for elem in crate::xpath::xpath_nodes(tree, ".//head/meta[starts-with(@property, \"og:\")]")? {
        let property_name = elem.get("property");
        let content = elem.get("content");
        if let Some(content) = content.filter(|c| !c.is_empty() && !pystr::isspace(c)) {
            match property_name.as_deref() {
                Some("og:type") => m.pagetype = Some(pystr::lower(&content)),
                Some("og:description") => m.description = Some(HTML_STRIP_TAGS.sub("", &content, 0)),
                Some(p) if OG_PROPERTIES.iter().any(|(k, _)| *k == p) => {
                    match OG_PROPERTIES.iter().find(|(k, _)| *k == p).map(|(_, f)| *f) {
                        Some("title") => m.title = TitleVal::Str(content),
                        Some("description") => m.description = Some(content),
                        Some("sitename") => m.sitename = Some(content),
                        Some("image") => m.image = Some(content),
                        _ => {}
                    }
                }
                Some("og:url") => {
                    if m.url.as_deref().map_or(true, |u| u.is_empty()) && is_valid_url(Some(&content)) {
                        m.url = Some(content);
                    }
                }
                Some(p) if OG_AUTHOR.contains(&p) => m.author = normalize_authors(None, &content),
                _ => {}
            }
        }
    }
    Ok(m)
}

/// split_title(title)
pub fn split_title(title: &str) -> Option<(String, String)> {
    let matches = TITLE_SPLIT.find_iter(title);
    let last = matches.last()?;
    if last.end() == title.len() {
        return None;
    }
    Some((title[..last.start()].to_string(), title[last.end()..].to_string()))
}

/// names_site(name, segment, max_extra)
pub fn names_site(name: &str, segment: &str, max_extra: i64) -> bool {
    let name = NON_WORD.sub("", &pystr::lower(name), 0);
    if name.is_empty() || segment.is_empty() {
        return false;
    }
    let (ln, ls) = (pystr::len(&name) as i64, pystr::len(segment) as i64);
    segment == name
        || (ln > 3 && ((ls > 3 && name.contains(segment)) || (segment.contains(name.as_str()) && ls - ln <= max_extra)))
}

fn typography(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match TITLE_TYPOGRAPHY.iter().find(|(k, _)| *k == c) {
            Some((_, Some(r))) => out.push(*r),
            Some((_, None)) => {}
            None => out.push(c),
        }
    }
    out
}

/// title_from_headline(title, tree, sitename)
pub fn title_from_headline(title: &str, tree: Node, sitename: Option<&str>) -> Result<String> {
    let normalized = pystr::trim(&unescape(title));
    let site = NON_WORD.sub("", &pystr::lower(sitename.unwrap_or("")), 0);
    let mut candidates: Vec<String> = Vec::new();
    for h1 in tree.iter(Tags::Names(&["h1"])) {
        candidates.push(block_text(h1)?);
    }
    candidates.extend(HEADLINE_CONTENT.eval(tree)?.strings());
    // set (insertion order kept for determinism), then sorted by length, longest first
    let mut headlines: Vec<String> = Vec::new();
    for c in candidates {
        let h = pystr::trim(&c);
        if pystr::len(&h) >= 10 && NON_WORD.sub("", &pystr::lower(&h), 0) != site && !headlines.contains(&h) {
            headlines.push(h);
        }
    }
    headlines.sort_by(|a, b| pystr::len(b).cmp(&pystr::len(a)));
    if headlines.is_empty() || headlines.contains(&normalized) {
        return Ok(title.to_string());
    }
    let folded = typography(&normalized);
    for headline in &headlines {
        let rest = normalized.strip_suffix(headline.as_str()).unwrap_or(&normalized);
        let cond1 = normalized.starts_with(headline.as_str())
            && TITLE_AFTER_HEADLINE.match_at(&normalized, headline.len()).is_some();
        let cond2 = rest != normalized
            && TITLE_BEFORE_HEADLINE.is_search_match(rest)
            && pystr::len(pystr::strip(rest)) < pystr::len(headline);
        if cond1 || cond2 || typography(headline) == folded {
            return Ok(headline.clone());
        }
    }
    Ok(title.to_string())
}

/// strip_site_suffix(title, sitename, hostname)
pub fn strip_site_suffix(title: &str, sitename: Option<&str>, hostname: Option<&str>) -> String {
    let parts = match split_title(title) {
        None => return title.to_string(),
        Some(p) => p,
    };
    let last = NON_WORD.sub("", &pystr::lower(&parts.1), 0);
    let host_low = pystr::lower(hostname.unwrap_or(""));
    let host = host_low.strip_prefix("www.").unwrap_or(&host_low).to_string();
    let first = host.split('.').next().unwrap().to_string();
    let l1 = if GENERIC_HOST_LABELS.contains(&first.as_str()) { String::new() } else { first };
    let dom = extract_domain(&format!("http://{}", host), None).unwrap_or_default();
    let l2 = dom.split('.').next().unwrap().to_string();
    if names_site(sitename.unwrap_or(""), &last, 4) || [l1, l2].iter().any(|l| names_site(l, &last, pystr::len(&last) as i64)) {
        return parts.0;
    }
    title.to_string()
}

/// extract_language(tree)
pub fn extract_language(tree: Node) -> Option<String> {
    let mut candidates: Vec<Option<String>> = tree.iter(Tags::Names(&["html"])).map(|e| e.get("lang")).collect();
    let metas: Vec<Node> = tree.iter(Tags::Names(&["meta"])).collect();
    for m in &metas {
        if pystr::lower(&m.get("http-equiv").unwrap_or_default()) == "content-language" {
            candidates.push(m.get("content"));
        }
    }
    for m in &metas {
        if pystr::lower(&m.get("property").unwrap_or_default()) == "og:locale" {
            candidates.push(m.get("content"));
        }
    }
    candidates.into_iter().find_map(|c| language_code(c.as_deref()))
}

/// examine_meta(tree) -> (metadata, backup sitename)
pub fn examine_meta(tree: Node) -> Result<(MetaDoc, Option<String>)> {
    let mut metadata = extract_opengraph(tree)?;
    let mut tags: Vec<String> = Vec::new();
    let mut article_tags: Vec<usize> = Vec::new();
    let mut backups: Vec<(String, String)> = Vec::new();
    for elem in tree.findall(".//head/meta[@content]") {
        let content = pystr::strip(&HTML_STRIP_TAGS.sub("", &elem.get_or_empty("content"), 0)).to_string();
        let attr = META_FIELDS.iter().map(|(a, _)| *a).find(|a| elem.has_attr(a));
        let attr = match attr {
            Some(a) if !content.is_empty() => a,
            _ => continue,
        };
        let key = pystr::lower(&elem.get_or_empty(attr));
        let mut field = meta_field(attr, &key);
        if field.is_none() && attr == "name" && key.contains("twitter:app:name") {
            field = Some("backup");
        }
        let mut content = content;
        match field {
            Some("author") => {
                if key == "citation_author" {
                    content = invert_citation_name(&content);
                }
                metadata.author = normalize_authors(metadata.author.as_deref(), &content);
            }
            Some("tags") => {
                let c = normalize_tags(&content);
                if attr == "name" {
                    tags.extend(c.split(',').map(|s| s.to_string()));
                } else {
                    article_tags.push(tags.len());
                    tags.push(c);
                }
            }
            Some("backup") => {
                if !backups.iter().any(|(k, _)| *k == key) {
                    backups.push((key.clone(), content));
                }
            }
            Some(f) => {
                let empty = match f {
                    "title" => !metadata.title.truthy(),
                    "url" => metadata.url.as_deref().map_or(true, |s| s.is_empty()),
                    "description" => metadata.description.as_deref().map_or(true, |s| s.is_empty()),
                    "sitename" => metadata.sitename.as_deref().map_or(true, |s| s.is_empty()),
                    "image" => metadata.image.as_deref().map_or(true, |s| s.is_empty()),
                    _ => false,
                };
                if empty && (f != "url" || is_valid_url(Some(&content))) {
                    match f {
                        "title" => metadata.title = TitleVal::Str(content),
                        "url" => metadata.url = Some(content),
                        "description" => metadata.description = Some(content),
                        "sitename" => metadata.sitename = Some(content),
                        "image" => metadata.image = Some(content),
                        _ => {}
                    }
                }
            }
            None => {}
        }
    }
    if article_tags.len() == 1 {
        let pos = article_tags[0];
        if tags[pos].matches(',').count() > 1 {
            let parts: Vec<String> = tags[pos].split(',').map(|s| s.to_string()).collect();
            tags.splice(pos..pos + 1, parts);
        }
    }
    metadata.tags = Some(tags.into_iter().filter(|t| !pystr::strip(t).is_empty()).collect());
    let mut order: Vec<String> = BACKUP_ORDER.iter().map(|s| s.to_string()).collect();
    order.extend(backups.iter().map(|(k, _)| k.clone()));
    let backup = order.iter().find_map(|k| backups.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone()));
    Ok((metadata, backup))
}

/// extract_metainfo(tree, expressions, len_limit)
pub fn extract_metainfo_nodes(results: Vec<Node>, len_limit: usize) -> Option<String> {
    for elem in results {
        let content = trim_owned(elem.itertext_join(" "));
        let l = pystr::len(&content);
        if !content.is_empty() && 2 < l && l < len_limit {
            return Some(content);
        }
    }
    None
}

/// examine_title_element(tree) -> (title, first, second)
pub fn examine_title_element(tree: Node) -> (String, Option<String>, Option<String>) {
    if let Some(t) = tree.find(".//head//title") {
        let title = trim_owned(t.text_content());
        if let Some((a, b)) = split_title(&title) {
            return (title, Some(a), Some(b));
        }
        return (title, None, None);
    }
    (String::new(), None, None)
}

/// extract_title(tree)
pub fn extract_title(tree: Node) -> Result<Option<String>> {
    let h1_results = tree.findall(".//h1");
    if h1_results.len() == 1 {
        let t = block_text(h1_results[0])?;
        if !t.is_empty() {
            return Ok(Some(t));
        }
    }
    for expr in xp::TITLE_XPATHS.iter() {
        if let Some(t) = extract_metainfo_nodes(expr.nodes(tree)?, 200) {
            return Ok(Some(t));
        }
    }
    let (title, first, second) = examine_title_element(tree);
    for t in [first, second, Some(title.clone())].into_iter().flatten() {
        if !t.is_empty() && !t.contains('.') {
            return Ok(Some(t));
        }
    }
    for h1 in &h1_results {
        let t = block_text(*h1)?;
        if !t.is_empty() {
            return Ok(Some(t));
        }
    }
    let mut title = title;
    let h2 = crate::xpath::xpath_nodes(tree, ".//h2")?;
    if let Some(h) = h2.first() {
        title = block_text(*h)?;
    }
    Ok(if title.is_empty() { None } else { Some(title) })
}

static AUTHOR_DISCARD_ID: LazyLock<crate::pyre::Regex> =
    LazyLock::new(|| crate::pyre::Regex::new("^comments|comment-?list|ProductReviews").unwrap());
static AUTHOR_DISCARD_CLASS: LazyLock<crate::pyre::Regex> = LazyLock::new(|| {
    crate::pyre::Regex::new(
        "^[Cc]omments|commentlist|comments-list|sidebar|is-hidden|quote|embedly-instagram|article-(?:share|support)|print|category|meta-date|meta-reviewer",
    )
    .unwrap()
});
lazy_re!(AUTHOR_CLASS_SPECIFIC, "author[- ]?name|AuthorName|authorName");
lazy_re!(AUTHOR_ID_GENERIC, "author|zuozhe|bianji|xiaobian");
lazy_re!(AUTHOR_CLASS_GENERIC, "author|channel-name|zuozhe|bianji|xiaobian|submitted-by|posted-by|journalist-name");
lazy_re!(AUTHOR_ID_ANY, "[Aa]uthor");
lazy_re!(AUTHOR_CLASS_ANY, "[Aa]uthor|screenname|writer|[Bb]yline");

pub fn author_specific(tree: Node) -> Vec<Node> {
    tree.iter(Tags::Names(&["a", "address", "div", "link", "p", "span", "strong", "author"]))
        .filter(|e| {
            e.has_tag("author")
                || e.get("rel").as_deref() == Some("author")
                || e.get("id").as_deref() == Some("author")
                || e.get("class").as_deref() == Some("author")
                || e.get("itemprop").as_deref() == Some("author name")
                || matches!(e.get("data-testid").as_deref(), Some("AuthorCard") | Some("AuthorURL"))
                || AUTHOR_CLASS_SPECIFIC.is_match(&e.get_or_empty("class"))
        })
        .collect()
}

pub fn author_generic(tree: Node) -> Vec<Node> {
    tree.iter(Tags::Names(&["a", "div", "h3", "h4", "p", "span"]))
        .filter(|e| {
            matches!(e.get("class").as_deref(), Some("byline") | Some("username") | Some("byl") | Some("BBL"))
                || e.get_or_empty("itemprop").contains("author")
                || AUTHOR_ID_GENERIC.is_match(&e.get_or_empty("id"))
                || AUTHOR_CLASS_GENERIC.is_match(&e.get_or_empty("class"))
        })
        .collect()
}

pub fn author_any(tree: Node) -> Vec<Node> {
    tree.iter(Tags::Elements)
        .filter(|e| {
            e.get_or_empty("data-component").contains("Byline")
                || e.get_or_empty("itemprop").contains("author")
                || AUTHOR_ID_ANY.is_match(&e.get_or_empty("id"))
                || AUTHOR_CLASS_ANY.is_match(&e.get_or_empty("class"))
        })
        .collect()
}

pub fn author_discard(tree: Node) -> Vec<Node> {
    tree.iter(Tags::Names(&["a", "div", "section", "span"]))
        .filter(|e| {
            matches!(e.get("class").as_deref(), Some("title") | Some("date"))
                || AUTHOR_DISCARD_ID.is_match(&e.get_or_empty("id"))
                || AUTHOR_DISCARD_CLASS.is_match(&e.get_or_empty("class"))
                || e.get_or_empty("data-component").contains("Figure")
        })
        .collect()
}

/// extract_author(tree)
pub fn extract_author(tree: Node) -> Result<Option<String>> {
    let subtree = tree.deepcopy();
    // prune_unwanted_nodes with the two AUTHOR_DISCARD_XPATHS (a Python function and an XPath)
    for elem in author_discard(subtree) {
        crate::xmlout::delete_element(elem, true)?;
    }
    prune_unwanted_nodes(subtree, &[&xp::AUTHOR_DISCARD_XPATHS_1], false)?;
    let mut author = None;
    for f in [author_specific as fn(Node) -> Vec<Node>, author_generic, author_any] {
        if let Some(a) = extract_metainfo_nodes(f(subtree), 120) {
            author = Some(a);
            break;
        }
    }
    Ok(match author {
        Some(a) if !a.is_empty() => normalize_authors(None, &a),
        other => other,
    })
}

/// extract_url(tree, default_url)
pub fn extract_url(tree: Node, default_url: Option<&str>) -> Result<Option<String>> {
    let mut url: Option<String> = None;
    for selector in URL_SELECTORS {
        let element = tree.find(selector);
        url = element.and_then(|e| e.get("href"));
        if url.as_deref().map_or(false, |u| !u.is_empty()) {
            break;
        }
    }
    if let Some(u) = url.clone().filter(|u| !u.is_empty()) {
        if u.starts_with("//") {
            url = Some(format!("https:{}", u));
        } else if u.starts_with('/') {
            for element in tree.findall(".//head//meta[@content]") {
                let attrtype = element.get("name").filter(|s| !s.is_empty())
                    .or_else(|| element.get("property").filter(|s| !s.is_empty()))
                    .unwrap_or_default();
                if attrtype.starts_with("og:") || attrtype.starts_with("twitter:") {
                    let base_url = get_base_url(&element.get_or_empty("content"));
                    if !base_url.is_empty() {
                        url = Some(base_url + &u);
                        break;
                    }
                }
            }
        }
    }
    if let Some(u) = url.clone().filter(|u| !u.is_empty()) {
        let (ok, parsed) = validate_url(Some(&u));
        url = match (ok, parsed) {
            (true, Some(p)) => Some(normalize_url_parsed(&p, false, None, true)?),
            _ => None,
        };
    }
    Ok(match url.filter(|u| !u.is_empty()) {
        Some(u) => Some(u),
        None => default_url.map(|s| s.to_string()),
    })
}

/// extract_catstags(metatype, tree)
pub fn extract_catstags(metatype: &str, tree: Node) -> Result<Vec<String>> {
    let mut results: Vec<String> = Vec::new();
    let regexpr = format!("/{}(?:y|ies|s)?/", metatype.trim_end_matches('y'));
    let re = crate::pyre::Regex::cached(&regexpr, 0)?;
    let exprs: &Vec<XPath> = if metatype == "category" { &xp::CATEGORIES_XPATHS } else { &xp::TAGS_XPATHS };
    for catexpr in exprs.iter() {
        for elem in catexpr.nodes(tree)? {
            let href = elem.get("href").ok_or_else(|| Error::key("href"))?;
            if re.is_match(&href) {
                results.push(block_text(elem)?);
            }
        }
        if !results.is_empty() {
            break;
        }
    }
    if metatype == "category" && results.is_empty() {
        for element in crate::xpath::xpath_nodes(
            tree,
            ".//head//meta[@property=\"article:section\" or contains(@name, \"subject\")][@content]",
        )? {
            results.push(element.get("content").ok_or_else(|| Error::key("content"))?);
        }
    }
    if results.is_empty() {
        for elem in tree.findall(".//a[@rel][@href]") {
            let rel_low = pystr::lower(&elem.get_or_empty("rel"));
            let rel = pystr::split_ws(&rel_low);
            if rel.contains(&metatype) && (metatype == "category" || !rel.contains(&"category")) {
                let text = block_text(elem)?;
                if !text.is_empty() {
                    results.push(text);
                }
            }
        }
    }
    Ok(results)
}

pub fn parse_license_element(element: Node, strict: bool) -> Result<Option<String>> {
    if let Some(m) = LICENSE_REGEX.search(&element.get_or_empty("href")) {
        return Ok(Some(format!("CC {} {}", pystr::upper(m.group(1).unwrap()), m.group(2).unwrap())));
    }
    let text = block_text(element)?;
    if !text.is_empty() {
        if strict {
            return Ok(TEXT_LICENSE_REGEX.search(&text).map(|m| m.as_str().to_string()));
        }
        return Ok(Some(text));
    }
    Ok(None)
}

pub fn extract_license(tree: Node) -> Result<Option<String>> {
    for element in tree.findall(".//a[@rel][@href]") {
        let rel_low = pystr::lower(&element.get_or_empty("rel"));
        if !pystr::split_ws(&rel_low).contains(&"license") {
            continue;
        }
        if let Some(r) = parse_license_element(element, false)? {
            return Ok(Some(r));
        }
    }
    for element in crate::xpath::xpath_nodes(
        tree,
        ".//footer//a[@href]|.//div[contains(@class, \"footer\") or contains(@id, \"footer\")]//a[@href]",
    )? {
        if let Some(r) = parse_license_element(element, true)? {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

/// Document.clean_and_trim() -> final string fields
fn trim_value(slot: &str, value: &str) -> Option<String> {
    let mut v = value.to_string();
    if pystr::len(&v) > 10000 {
        v = format!("{}…", pystr::prefix_chars(&v, 9999));
    }
    if !["url", "image", "hostname"].contains(&slot) {
        v = unescape(&v);
    }
    line_processing(&v, false, false)
}

fn clean_str(slot: &str, v: &Option<String>) -> Option<String> {
    v.as_ref().and_then(|s| trim_value(slot, s))
}

fn clean_list(slot: &str, v: &Option<Vec<String>>) -> Option<Vec<String>> {
    let items = v.as_ref()?;
    let mut cleaned: Vec<String> = Vec::new();
    for i in items {
        if let Some(c) = trim_value(slot, i) {
            if !c.is_empty() && !cleaned.contains(&c) {
                cleaned.push(c);
            }
        }
    }
    let mut unique: Vec<(String, String)> = Vec::new();
    for item in cleaned {
        let k = pystr::casefold(&item);
        if !unique.iter().any(|(kk, _)| *kk == k) {
            unique.push((k, item));
        }
    }
    Some(unique.into_iter().map(|(_, v)| v).collect())
}

/// title after clean_and_trim: Err(TypeError) is raised later for truthy non-string scalars
fn clean_title(t: &TitleVal) -> std::result::Result<Option<String>, JsonValue> {
    match t {
        TitleVal::None => Ok(None),
        TitleVal::Str(s) => Ok(trim_value("title", s)),
        TitleVal::Json(JsonValue::List(l)) => {
            let mut cleaned: Vec<String> = Vec::new();
            for i in l {
                if let JsonValue::Str(s) = i {
                    if let Some(c) = trim_value("title", s) {
                        if !c.is_empty() && !cleaned.contains(&c) {
                            cleaned.push(c);
                        }
                    }
                }
            }
            Ok(cleaned.into_iter().next())
        }
        TitleVal::Json(JsonValue::Dict(_)) => Ok(None),
        TitleVal::Json(other) => Err(other.clone()),
    }
}

/// extract_metadata(filecontent, default_url, date_config, extensive, author_blacklist)
pub fn extract_metadata(
    input: HtmlInput,
    default_url: Option<&str>,
    date_config: Option<&DateParams>,
    extensive: bool,
    author_blacklist: &[String],
) -> Result<Document> {
    let mut date_config = match date_config {
        Some(d) => d.clone(),
        None => set_date_params(extensive),
    };
    let tree = match load_html(input, None)? {
        None => {
            let mut d = Document::default();
            d.body = Some(crate::dom::element("body")?);
            d.commentsbody = Some(crate::dom::element("body")?);
            return Ok(d);
        }
        Some(t) => t,
    };
    let (mut metadata, backup_sitename) = examine_meta(tree)?;
    metadata.language = extract_language(tree);
    if metadata.tags.as_ref().map_or(true, |t| t.is_empty()) {
        metadata.tags = Some(extract_catstags("tag", tree)?);
    }
    if let Some(a) = &metadata.author {
        if !a.contains(' ') {
            metadata.author = None;
        }
    }
    // JSON-LD: any exception is caught and logged; partial changes persist
    let _ = extract_meta_json(tree, &mut metadata, backup_sitename.as_deref());
    if metadata.sitename.as_deref().map_or(true, |s| s.is_empty()) {
        metadata.sitename = backup_sitename.clone();
    }
    if !metadata.title.truthy() {
        metadata.title = match extract_title(tree)? {
            Some(t) => TitleVal::Str(t),
            None => TitleVal::None,
        };
    }
    if let Some(a) = metadata.author.clone().filter(|a| !a.is_empty()) {
        if !author_blacklist.is_empty() {
            metadata.author = check_authors(&a, author_blacklist);
        }
    }
    if metadata.author.as_deref().map_or(true, |a| a.is_empty()) {
        metadata.author = extract_author(tree)?;
    }
    if let Some(a) = metadata.author.clone().filter(|a| !a.is_empty()) {
        if !author_blacklist.is_empty() {
            metadata.author = check_authors(&a, author_blacklist);
        }
    }
    if metadata.url.as_deref().map_or(true, |u| u.is_empty()) {
        metadata.url = extract_url(tree, default_url)?;
    }
    if let Some(u) = metadata.url.as_deref().filter(|u| !u.is_empty()) {
        metadata.hostname = extract_domain(u, None);
    }
    date_config.url = metadata.url.clone();
    metadata.date = crate::htmldate::find_date(HtmlInput::Tree(tree), &date_config)?;
    if let Some(s) = metadata.sitename.as_deref() {
        let low = pystr::lower(s);
        if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("www.") {
            metadata.sitename = None;
        }
    }
    if metadata.sitename.as_deref().map_or(true, |s| s.is_empty()) {
        let (_, a, b) = examine_title_element(tree);
        metadata.sitename = [a, b].into_iter().flatten().find(|p| !p.is_empty() && HOSTNAME_REGEX.fullmatch(p).is_some());
    }
    if let Some(s) = metadata.sitename.clone().filter(|s| !s.is_empty()) {
        let mut s = s.trim_start_matches('@').to_string();
        if !s.contains('.') && pystr::islower(&s) {
            s = pystr::title(&s);
        }
        metadata.sitename = Some(s);
    } else if let Some(u) = metadata.url.as_deref().filter(|u| !u.is_empty()) {
        if let Some(m) = META_URL.match_(u) {
            metadata.sitename = Some(m.group(1).unwrap().to_string());
        }
    }
    if metadata.categories.as_ref().map_or(true, |c| c.is_empty()) {
        metadata.categories = Some(extract_catstags("category", tree)?);
    }
    metadata.license = extract_license(tree)?;
    metadata.filedate = date_config.max_date.clone();

    // clean_and_trim
    let title = clean_title(&metadata.title);
    let author = clean_str("author", &metadata.author);
    let mut doc = Document {
        title: None,
        author,
        url: clean_str("url", &metadata.url),
        hostname: clean_str("hostname", &metadata.hostname),
        description: clean_str("description", &metadata.description),
        sitename: clean_str("sitename", &metadata.sitename),
        date: clean_str("date", &metadata.date),
        categories: clean_list("categories", &metadata.categories),
        tags: clean_list("tags", &metadata.tags),
        license: clean_str("license", &metadata.license),
        language: clean_str("language", &metadata.language),
        image: clean_str("image", &metadata.image),
        pagetype: clean_str("pagetype", &metadata.pagetype),
        filedate: clean_str("filedate", &metadata.filedate),
        ..Default::default()
    };
    match title {
        Err(_) => return Err(Error::type_("argument of type is not iterable")),
        Ok(t) => doc.title = t,
    }
    if let Some(title) = doc.title.clone().filter(|t| !t.is_empty()) {
        let headline = title_from_headline(&title, tree, doc.sitename.as_deref())?;
        if headline != title {
            doc.title = Some(headline);
        } else {
            doc.title = Some(strip_site_suffix(&title, doc.sitename.as_deref(), doc.hostname.as_deref()));
        }
    }
    if let (Some(image), Some(url)) = (doc.image.clone(), doc.url.clone()) {
        if !image.is_empty() && !url.is_empty() && !image.starts_with("http://") && !image.starts_with("https://") {
            let first_seg = image.split('/').next().unwrap();
            if !pystr::strip_chars(first_seg, ".").contains('.') {
                doc.image = Some(crate::urlparse::urljoin(&url, &image)?);
            }
        }
    }
    doc.body = Some(crate::dom::element("body")?);
    doc.commentsbody = Some(crate::dom::element("body")?);
    Ok(doc)
}
