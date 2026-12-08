//! Port of trafilatura/htmlprocessing.py

use crate::dedup::duplicate_test;
use crate::dom::{self, element, strip_elements, strip_tags, Method, Node, Tags};
use crate::errors::Result;
use crate::pystr;
use crate::settings::{Document, Extractor, Focus, CUT_EMPTY_ELEMS, MANUALLY_CLEANED, MANUALLY_STRIPPED};
use crate::utils::{image_src, safe_relative_url, textfilter, trim, trim_owned, LINK_FARM_RATIO};
use crate::xmlout::{delete_element, meta_items, remove_empty_elements, separates_inline};
use crate::xpath::XPath;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn rend_tag_mapping(tag: &str) -> Option<&'static str> {
    match tag {
        "em" | "i" => Some("#i"),
        "b" | "strong" => Some("#b"),
        "u" => Some("#u"),
        "kbd" | "samp" | "tt" | "var" => Some("#t"),
        "sub" => Some("#sub"),
        "sup" => Some("#sup"),
        _ => None,
    }
}
const REND_TAGS: &[&str] = &["em", "i", "b", "strong", "u", "kbd", "samp", "tt", "var", "sub", "sup"];

fn html_tag_mapping(rend: &str) -> Option<&'static str> {
    // {v: k for k, v in REND_TAG_MAPPING.items()}: the last key wins
    match rend {
        "#i" => Some("i"),
        "#b" => Some("strong"),
        "#u" => Some("u"),
        "#t" => Some("var"),
        "#sub" => Some("sub"),
        "#sup" => Some("sup"),
        _ => None,
    }
}

const PRESERVE_IMG_CLEANING: &[&str] = &["figure", "picture", "source"];
const CODE_INDICATORS: &[&str] = &["{", "(\"", "('", "\n    "];

static TEX_ANNOTATION_XPATH: LazyLock<XPath> =
    LazyLock::new(|| XPath::new(".//*[local-name()=\"annotation\"][@encoding=\"application/x-tex\"]"));

/// recover_math(tree)
pub fn recover_math(tree: Node) -> Result<Node> {
    let mut it = tree.iter(Tags::Names(&["math"]));
    while let Some(el) = it.next() {
        let annotation = TEX_ANNOTATION_XPATH.nodes(el)?;
        let latex = if let Some(a) = annotation.first() {
            trim_owned(a.text().unwrap_or_default())
        } else {
            trim(&el.get("alttext").unwrap_or_default())
        };
        if latex.is_empty() {
            continue;
        }
        let (opening, closing) =
            if el.get("display").as_deref() == Some("block") { ("\\[", "\\]") } else { ("\\(", "\\)") };
        let v = format!("{}{}{}{}", opening, latex, closing, el.tail().unwrap_or_default());
        el.set_tail(Some(&v))?;
    }
    Ok(tree)
}

fn handle_forms(tree: Node) -> Result<()> {
    let forms: Vec<Node> = tree.iter(Tags::Names(&["form"])).collect();
    if forms.is_empty() {
        return Ok(());
    }
    let total = pystr::len(&tree.text_content());
    for form in forms {
        if total > 0 && (pystr::len(&form.text_content()) as f64) > total as f64 / 2.0 {
            form.set_tag("div")?;
        } else {
            delete_element(form, true)?;
        }
    }
    Ok(())
}

const ALTERNATE_CONTENT: &[&str] = &["noscript", "fencedframe"];
const UNDO_MAX_WORDS: usize = 50;

/// tree_cleaning(tree, options)
pub fn tree_cleaning(tree: Node, options: &Extractor) -> Result<Node> {
    recover_math(tree)?;
    // set(MANUALLY_CLEANED), set(MANUALLY_STRIPPED): the user's versions when modified
    fn unique<'a>(v: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut out: Vec<&str> = Vec::new();
        for t in v {
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }
    let (mut cleaning_list, mut stripping_list): (Vec<&str>, Vec<&str>) = match options.tag_lists.as_deref() {
        Some(l) => (unique(l.cleaned.iter().map(|s| s.as_str())), unique(l.stripped.iter().map(|s| s.as_str()))),
        None => (MANUALLY_CLEANED.to_vec(), MANUALLY_STRIPPED.to_vec()),
    };
    let clean_forms = cleaning_list.contains(&"form");
    cleaning_list.retain(|t| *t != "form");
    if !options.tables {
        for t in ["table", "td", "th", "tr"] {
            if !cleaning_list.contains(&t) {
                cleaning_list.push(t);
            }
        }
    } else {
        let mut it = tree.iter(Tags::Names(&["figure", "table"]));
        while let Some(elem) = it.next() {
            let cond = if elem.has_tag("figure") {
                elem.find(".//table").is_some()
            } else {
                matches!(elem.get("role").as_deref(), Some("presentation") | Some("none"))
            };
            if cond {
                elem.set_tag("div")?;
            }
        }
        let tfoots: Vec<Node> = tree.iter(Tags::Names(&["tfoot"])).collect();
        for tfoot in tfoots {
            if let Some(parent) = tfoot.parent() {
                if parent.has_tag("table") {
                    parent.append(tfoot)?;
                }
            }
        }
        for cell in tree.findall(".//thead/tr/td") {
            cell.set_tag("th")?;
        }
    }
    if options.images {
        cleaning_list.retain(|t| !PRESERVE_IMG_CLEANING.contains(t));
        stripping_list.retain(|t| *t != "img");
        if cleaning_list.contains(&"noscript") {
            let mut seen: HashMap<Option<Node>, HashSet<Option<String>>> = HashMap::new();
            let noscripts: Vec<Node> = tree.iter(Tags::Names(&["noscript"])).collect();
            for noscript in noscripts {
                let parent = noscript.parent();
                if !seen.contains_key(&parent) {
                    let mut set = HashSet::new();
                    if let Some(p) = parent {
                        for i in p.iter(Tags::Names(&["img"])) {
                            if i.iter_ancestors(Tags::Names(&["noscript"])).next().is_none() {
                                set.insert(image_src(i));
                            }
                        }
                    }
                    seen.insert(parent, set);
                }
                let imgs: Vec<Node> = noscript.iter(Tags::Names(&["img"])).collect();
                for img in imgs {
                    let src = image_src(img);
                    let present = seen.get_mut(&parent).unwrap();
                    if let Some(s) = &src {
                        if !s.is_empty() && !present.contains(&src) && img.get("width").as_deref() != Some("1") {
                            img.set_tail(None)?;
                            noscript.addprevious(img)?;
                            present.insert(src.clone());
                        }
                    }
                }
            }
        }
    }
    // templates that are not declarative shadow roots
    let templates: Vec<Node> = tree
        .iter(Tags::Names(&["template"]))
        .filter(|t| {
            let v = match t.get("shadowrootmode") {
                Some(v) => Some(v),
                None => t.get("shadowroot"),
            };
            v.is_none()
        })
        .collect();
    for t in templates {
        delete_element(t, true)?;
    }

    strip_tags(tree, Tags::Names(&stripping_list));

    // undo the deletions if they remove every paragraph and leave almost no text
    let mut tcopy: Option<Node> = None;
    {
        let p_in_cleaning = cleaning_list.contains(&"p");
        let mut survives = tree
            .iter(Tags::Names(&["p"]))
            .filter(|p| p.iter_ancestors(Tags::Names(ALTERNATE_CONTENT)).next().is_none())
            .map(|p| !p_in_cleaning && p.iter_ancestors(Tags::Names(&cleaning_list)).next().is_none());
        // next(survives, True) is False and not any(survives)
        let first = survives.next().unwrap_or(true);
        if !first && !survives.any(|b| b) {
            tcopy = Some(tree.deepcopy());
        }
    }
    strip_elements(tree, Tags::Names(&cleaning_list), false);
    let mut tree = tree;
    if let Some(tc) = tcopy {
        let words = tree.itertext_join(" ");
        if options.focus == Focus::Recall || pystr::split_ws(&words).len() < UNDO_MAX_WORDS {
            tree = tc;
            if !options.tables && options.focus != Focus::Recall {
                strip_tags(tree, Tags::Names(&["table", "tr", "td", "th"]));
            }
        }
    }

    // prefixed tags (o:p, fb:like)
    let mut prefixed: Vec<String> = Vec::new();
    for elem in tree.iter(Tags::Elements) {
        let t = elem.tag();
        if t.contains(':') && !prefixed.iter().any(|p| p == t) {
            prefixed.push(t.to_string());
        }
    }
    if !prefixed.is_empty() {
        let refs: Vec<&str> = prefixed.iter().map(|s| s.as_str()).collect();
        strip_tags(tree, Tags::Names(&refs));
    }

    if clean_forms {
        handle_forms(tree)?;
    }
    match options.tag_lists.as_deref() {
        Some(l) => {
            let cut: Vec<&str> = l.cut_empty.iter().map(|s| s.as_str()).collect();
            prune_html_with(tree, options.focus, &cut)
        }
        None => prune_html(tree, options.focus),
    }
}

/// prune_html(tree, focus)
pub fn prune_html(tree: Node, focus: Focus) -> Result<Node> {
    prune_html_with(tree, focus, CUT_EMPTY_ELEMS)
}

/// prune_html with a given CUT_EMPTY_ELEMS
pub fn prune_html_with(tree: Node, focus: Focus, cut_empty_elems: &[&str]) -> Result<Node> {
    let tails = focus != Focus::Precision;
    let elems: Vec<Node> =
        tree.iter_descendants(Tags::Names(cut_empty_elems)).filter(|e| e.text().is_none() && e.len() == 0).collect();
    for e in elems {
        delete_element(e, tails)?;
    }
    Ok(tree)
}

/// prune_unwanted_nodes(tree, nodelist, with_backup)
pub fn prune_unwanted_nodes(tree: Node, nodelist: &[&XPath], with_backup: bool) -> Result<Node> {
    if !with_backup {
        for expression in nodelist {
            for subtree in expression.nodes(tree)? {
                delete_element(subtree, true)?;
            }
        }
        return Ok(tree);
    }
    let mut matches: Vec<Node> = Vec::new();
    let mut matched: HashSet<Node> = HashSet::new();
    for expression in nodelist {
        for elem in expression.nodes(tree)? {
            if matched.insert(elem) {
                matches.push(elem);
            }
        }
    }
    let outer: Vec<Node> =
        matches.iter().copied().filter(|e| !e.iter_ancestors(Tags::Any).any(|a| matched.contains(&a))).collect();
    let old_len = pystr::len(&tree.text_content()) as f64;
    let removed: usize = outer.iter().map(|e| pystr::len(&e.text_content())).sum();
    if old_len - removed as f64 > old_len / 7.0 {
        for elem in outer {
            delete_element(elem, true)?;
        }
    }
    Ok(tree)
}

/// collect_link_info(links_xpath) -> (sum of lengths, count, short elems)
pub fn collect_link_info(links: &[Node]) -> (usize, usize, usize) {
    let mut total = 0;
    let mut count = 0;
    let mut short = 0;
    for elem in links {
        let l = elem.trimmed_text_len();
        if l > 0 {
            total += l;
            count += 1;
            if l < 10 {
                short += 1;
            }
        }
    }
    (total, count, short)
}

fn is_paragraph_listing(links: &[Node]) -> bool {
    for link in links {
        match link.parent() {
            None => return false,
            Some(p) => {
                if !p.has_tag("p") || p.iter_descendants(Tags::Names(&["ref"])).count() > 1 {
                    return false;
                }
            }
        }
    }
    true
}

/// link_density_test(element, favor_precision)
pub fn link_density_test(element: Node, favor_precision: bool) -> (bool, bool) {
    let links: Vec<Node> = element.iter_descendants(Tags::Names(&["ref"])).collect();
    if links.is_empty() {
        return (false, false);
    }
    if element.iter_descendants(Tags::Names(&["graphic"])).next().is_some() {
        return (false, false);
    }
    let text_len = element.trimmed_text_len();
    if links.len() == 1 {
        let len_threshold = if favor_precision { 10 } else { 100 };
        let lt = links[0].trimmed_text_len();
        if lt > len_threshold && lt as f64 > text_len as f64 * 0.9 {
            return (true, false);
        }
    }
    let limitlen = if element.has_tag("p") {
        if element.next().is_none() {
            60
        } else {
            30
        }
    } else if element.next().is_none() {
        300
    } else {
        100
    };
    let elemlen = text_len;
    if elemlen < limitlen {
        let (linklen, elemnum, shortelems) = collect_link_info(&links);
        if elemnum == 0 {
            return (true, false);
        }
        let res = linklen as f64 > elemlen as f64 * 0.8
            || (elemnum > 1 && shortelems as f64 / elemnum as f64 > 0.8 && linklen as f64 > elemlen as f64 * 0.02);
        return (res, true);
    }
    if links.len() > 4 {
        let (linklen, elemnum, _) = collect_link_info(&links);
        if linklen as f64 > text_len as f64 * LINK_FARM_RATIO && linklen < 100 * elemnum && !is_paragraph_listing(&links)
        {
            return (true, false);
        }
    }
    (false, false)
}

/// link_density_test_tables(element)
pub fn link_density_test_tables(element: Node) -> bool {
    let links: Vec<Node> = element.iter_descendants(Tags::Names(&["ref"])).collect();
    if links.is_empty() {
        return false;
    }
    let elemlen = element.trimmed_text_len();
    if elemlen < 200 {
        return false;
    }
    let (linklen, _, _) = collect_link_info(&links);
    if elemlen < 1000 {
        linklen as f64 > 0.8 * elemlen as f64
    } else {
        linklen as f64 > 0.5 * elemlen as f64
    }
}

/// delete_by_link_density(subtree, tagname, backtracking, favor_precision)
pub fn delete_by_link_density(subtree: Node, tagname: &str, backtracking: bool, favor_precision: bool) -> Result<Node> {
    let mut deletions: Vec<Node> = Vec::new();
    let len_threshold = if favor_precision { 200 } else { 100 };
    let depth_threshold = if favor_precision { 1 } else { 3 };
    let t = [tagname];
    let mut it = subtree.iter(Tags::Names(&t));
    while let Some(elem) = it.next() {
        let (result, short_with_links) = link_density_test(elem, favor_precision);
        if result
            || (backtracking
                && short_with_links
                && elem.len() >= depth_threshold
                && elem.trimmed_text_len() < len_threshold)
        {
            if tagname == "p" {
                if let Some(parent) = elem.parent() {
                    if ["item", "td", "th"].contains(&parent.tag()) {
                        continue;
                    }
                }
            }
            deletions.push(elem);
        }
    }
    let mut seen = HashSet::new();
    for elem in deletions {
        if seen.insert(elem) {
            delete_element(elem, true)?;
        }
    }
    Ok(subtree)
}

/// handle_textnode(elem, options, comments_fix, preserve_spaces)
pub fn handle_textnode(elem: Node, options: &Extractor, comments_fix: bool, preserve_spaces: bool) -> Result<Option<Node>> {
    if elem.has_tag("graphic") && image_src(elem).is_some() {
        return Ok(Some(elem));
    }
    if elem.has_tag("done")
        || (elem.len() == 0 && !elem.has_text() && !elem.has_tail() && (comments_fix || !separates_inline(elem)))
    {
        return Ok(None);
    }
    if !comments_fix && elem.has_tag("lb") {
        if !preserve_spaces {
            let t = trim_owned(elem.tail().unwrap_or_default());
            elem.set_tail(if t.is_empty() { None } else { Some(&t) })?;
        }
        return Ok(Some(elem));
    }
    if !elem.has_text() && elem.len() == 0 {
        let tail = elem.tail();
        elem.set_text(tail.as_deref())?;
        elem.set_tail(Some(""))?;
        if comments_fix && elem.has_tag("lb") {
            elem.set_tag("p")?;
        }
    }
    if !preserve_spaces {
        let t = trim_owned(elem.text().unwrap_or_default());
        elem.set_text(if t.is_empty() { None } else { Some(&t) })?;
        if let Some(tail) = elem.tail().filter(|t| !t.is_empty()) {
            let t = trim(&tail);
            elem.set_tail(if t.is_empty() { None } else { Some(&t) })?;
        }
    }
    if (!elem.has_text() && textfilter(elem)) || (options.dedup.is_on() && duplicate_test(elem, options)) {
        return Ok(None);
    }
    Ok(Some(elem))
}

/// process_node(elem, options)
pub fn process_node(elem: Node, options: &Extractor) -> Result<Option<Node>> {
    if elem.has_tag("done") || (elem.len() == 0 && !elem.has_text() && !elem.has_tail()) {
        return Ok(None);
    }
    let t = trim_owned(elem.text().unwrap_or_default());
    let tl = trim_owned(elem.tail().unwrap_or_default());
    elem.set_text(if t.is_empty() { None } else { Some(&t) })?;
    elem.set_tail(if tl.is_empty() { None } else { Some(&tl) })?;
    if !elem.has_tag("lb") && !elem.has_text() && elem.has_tail() && elem.len() == 0 {
        let tail = elem.tail();
        elem.set_text(tail.as_deref())?;
        elem.set_tail(None)?;
    }
    if elem.has_text() || elem.has_tail() {
        if textfilter(elem) || (options.dedup.is_on() && duplicate_test(elem, options)) {
            return Ok(None);
        }
    }
    Ok(Some(elem))
}

fn convert_lists(elem: Node) -> Result<()> {
    let tag = elem.tag().to_string();
    elem.set("rend", &tag)?;
    elem.set_tag("list")?;
    let mut i = 1;
    let mut it = elem.iter(Tags::Names(&["dd", "dt", "li"]));
    while let Some(subelem) = it.next() {
        if subelem.has_tag("dd") || subelem.has_tag("dt") {
            let st = subelem.tag().to_string();
            subelem.set("rend", &format!("{}-{}", st, i))?;
            if st == "dd" {
                i += 1;
            }
        }
        subelem.set_tag("item")?;
    }
    Ok(())
}

fn convert_quotes(elem: Node) -> Result<()> {
    if elem.has_tag("blockquote") {
        elem.del_attr("lang");
    }
    let hljs = if elem.has_tag("pre") {
        crate::xpath::xpath_nodes(elem, ".//span[starts-with(@class,'hljs')]")?
    } else {
        Vec::new()
    };
    for subelem in &hljs {
        subelem.attrib_clear();
    }
    let is_code = elem.has_tag("pre")
        && ((elem.len() == 1 && elem.child(0).unwrap().has_tag("span"))
            || !hljs.is_empty()
            || {
                let t = elem.text().unwrap_or_default();
                CODE_INDICATORS.iter().any(|i| t.contains(i))
            });
    if elem.has_tag("pre") && !is_code {
        elem.set("rend", "pre")?;
    }
    elem.set_tag(if is_code { "code" } else { "quote" })
}

const PERMALINK_CLASSES: &[&str] = &["headerlink", "doc-anchor"];

fn is_permalink_anchor(element: Node) -> bool {
    let target = element.get("href").unwrap_or_default();
    let class = element.get("class").unwrap_or_default();
    target.starts_with('#')
        && pystr::len(&target) > 1
        && pystr::split_ws(&class).iter().any(|c| PERMALINK_CLASSES.contains(c))
}

fn convert_headings(elem: Node) -> Result<()> {
    elem.attrib_clear();
    let tag = elem.tag().to_string();
    elem.set("rend", &tag)?;
    elem.set_tag("head")
}

fn convert_line_breaks(elem: Node) -> Result<()> {
    elem.set_tag("lb")
}

fn convert_deletions(elem: Node) -> Result<()> {
    elem.set_tag("del")?;
    elem.set("rend", "overstrike")
}

fn convert_details(elem: Node) -> Result<()> {
    elem.set_tag("div")?;
    let mut it = elem.iter(Tags::Names(&["summary"]));
    while let Some(sub) = it.next() {
        sub.set_tag("head")?;
    }
    Ok(())
}

const CONVERSION_TAGS: &[&str] = &[
    "dl", "ol", "ul", "h1", "h2", "h3", "h4", "h5", "h6", "br", "hr", "blockquote", "pre", "del", "s", "strike",
    "details",
];

fn convert(elem: Node) -> Result<()> {
    match elem.tag() {
        "dl" | "ol" | "ul" => convert_lists(elem),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => convert_headings(elem),
        "br" | "hr" => convert_line_breaks(elem),
        "blockquote" | "pre" => convert_quotes(elem),
        "del" | "s" | "strike" => convert_deletions(elem),
        "details" => convert_details(elem),
        _ => Ok(()),
    }
}

fn convert_link(elem: Node, base_url: Option<&str>) -> Result<()> {
    elem.set_tag("ref")?;
    let target = elem.get("href");
    elem.attrib_clear();
    if let Some(mut target) = target.filter(|t| !t.is_empty()) {
        if let Some(b) = base_url.filter(|b| !b.is_empty()) {
            let r = safe_relative_url(b, &target);
            if !r.is_empty() {
                target = r;
            }
        }
        elem.set("target", &target)?;
    }
    Ok(())
}

/// convert_tags(tree, options, url)
pub fn convert_tags(tree: Node, options: &Extractor, url: Option<&str>) -> Result<Node> {
    {
        let mut it = tree.iter(Tags::Names(&["h1", "h2", "h3", "h4", "h5", "h6"]));
        while let Some(elem) = it.next() {
            let anchors: Vec<Node> = elem.iter(Tags::Names(&["a"])).collect();
            for sub in anchors {
                if is_permalink_anchor(sub) {
                    let mut parent = sub.parent();
                    delete_element(sub, true)?;
                    while let Some(p) = parent {
                        if p == elem || p.has_text() || p.len() != 0 {
                            break;
                        }
                        let wrapper = p;
                        parent = wrapper.parent();
                        delete_element(wrapper, true)?;
                    }
                }
            }
        }
    }
    if !options.links {
        let containers: &[&str] = if options.tables { &["div", "li", "p", "table"] } else { &["div", "li", "p"] };
        let mut it = tree.iter(Tags::Names(&["a"]));
        while let Some(elem) = it.next() {
            // next(elem.iterancestors(containers), tree) is not tree
            match elem.iter_ancestors(Tags::Names(containers)).next() {
                Some(a) if a != tree => elem.set_tag("ref")?,
                _ => {}
            }
        }
        strip_tags(tree, Tags::Names(&["a"]));
    } else {
        let mut it = tree.iter(Tags::Names(&["a", "ref"]));
        while let Some(elem) = it.next() {
            convert_link(elem, url)?;
        }
    }
    {
        let mut it = tree.iter(Tags::Names(&["strong"]));
        while let Some(elem) = it.next() {
            if elem.get("class").unwrap_or_default().contains("schema-faq-question") {
                elem.attrib_clear();
                elem.set("rend", "h3")?;
                elem.set_tag("head")?;
            }
        }
    }
    {
        let mut it = tree.iter(Tags::Names(&["sub", "sup"]));
        while let Some(elem) = it.next() {
            if !elem.has_text() && elem.len() == 0 {
                delete_element(elem, true)?;
            }
        }
    }
    if options.formatting {
        let mut it = tree.iter(Tags::Names(REND_TAGS));
        while let Some(elem) = it.next() {
            elem.attrib_clear();
            let rend = rend_tag_mapping(elem.tag()).unwrap();
            elem.set("rend", rend)?;
            elem.set_tag("hi")?;
        }
    } else {
        strip_tags(tree, Tags::Names(REND_TAGS));
    }
    strip_tags(tree, Tags::Names(&["q"]));
    {
        let mut it = tree.iter(Tags::Names(CONVERSION_TAGS));
        while let Some(elem) = it.next() {
            convert(elem)?;
        }
    }
    if options.images {
        let mut it = tree.iter(Tags::Names(&["img"]));
        while let Some(elem) = it.next() {
            if image_src(elem).is_none() {
                let source = elem
                    .iter_ancestors(Tags::Names(&["source"]))
                    .next()
                    .or_else(|| elem.iter_siblings(Tags::Names(&["source"]), true).next());
                if let Some(source) = source {
                    for attr in ["srcset", "data-srcset"] {
                        if let Some(v) = source.get(attr).filter(|v| !v.is_empty()) {
                            elem.set(attr, &v)?;
                        }
                    }
                }
            }
            elem.set_tag("graphic")?;
        }
        if options.links {
            let refs: Vec<Node> = tree.iter(Tags::Names(&["ref"])).collect();
            for r in refs {
                let graphics: Vec<Node> = r.iter(Tags::Names(&["graphic"])).collect();
                for graphic in &graphics {
                    if let Some(tail) = graphic.tail().filter(|t| !t.is_empty()) {
                        let prev = graphic.prev();
                        let parent = graphic.parent();
                        if let Some(p) = prev {
                            let v = p.tail().unwrap_or_default() + &tail;
                            p.set_tail(Some(&v))?;
                        } else if let Some(par) = parent {
                            let v = par.text().unwrap_or_default() + &tail;
                            par.set_text(Some(&v))?;
                        }
                        graphic.set_tail(None)?;
                    }
                    r.addprevious(*graphic)?;
                }
                if !graphics.is_empty() && pystr::strip(&r.text_content()).is_empty() {
                    delete_element(r, true)?;
                }
            }
        }
    }
    Ok(tree)
}

/// convert_to_html(tree)
pub fn convert_to_html(tree: Node) -> Result<Node> {
    let mut it = tree.iter(Tags::Names(&["list", "item", "code", "quote", "head", "lb", "graphic", "ref", "hi", "row", "cell"]));
    while let Some(elem) = it.next() {
        let new_tag: String = match elem.tag() {
            "list" => {
                if elem.get("rend").as_deref() == Some("ol") {
                    "ol".into()
                } else {
                    "ul".into()
                }
            }
            "item" => "li".into(),
            "code" => "pre".into(),
            "quote" => "blockquote".into(),
            "head" => {
                let rend = elem.get("rend").unwrap_or_else(|| "h3".into());
                let num = pystr::suffix_from_chars(&rend, 1);
                // int() of the remainder (raises ValueError on garbage)
                let n = pystr::py_int(num).ok_or_else(|| crate::errors::Error::value("invalid literal for int()"))?;
                format!("h{}", n)
            }
            "lb" => "br".into(),
            "graphic" => "img".into(),
            "ref" => "a".into(),
            "hi" => {
                let rend = elem.get("rend").unwrap_or_else(|| "#i".into());
                html_tag_mapping(&rend)
                    .ok_or_else(|| crate::errors::Error::key(rend.clone()))?
                    .to_string()
            }
            "row" => "tr".into(),
            "cell" => {
                if elem.get("role").as_deref() == Some("head") {
                    "th".into()
                } else {
                    "td".into()
                }
            }
            _ => unreachable!(),
        };
        elem.set_tag(&new_tag)?;
        if new_tag == "a" {
            let target = elem.attrib_pop("target").unwrap_or_default();
            elem.set("href", &target)?;
        } else if new_tag != "img" {
            elem.attrib_clear();
        }
    }
    tree.set_tag("body")?;
    let root = element("html")?;
    root.append(tree)?;
    Ok(root)
}

/// build_html_output(document, with_metadata)
pub fn build_html_output(document: &Document, with_metadata: bool) -> Result<String> {
    let body = remove_empty_elements(document.body.unwrap().deepcopy())?;
    let comments = remove_empty_elements(document.commentsbody.unwrap().deepcopy())?;
    if comments.len() > 0 || !pystr::strip(&comments.text().unwrap_or_default()).is_empty() {
        comments.set_tag("section")?;
        comments.set("class", "comments")?;
        body.append(comments)?;
    }
    let html_tree = convert_to_html(body)?;
    if with_metadata {
        let head = element("head")?;
        for (item, value) in meta_items(document) {
            dom::sub_element_attrs(head, "meta", &[("name", item), ("content", &value)])?;
        }
        html_tree.insert(0, head)?;
    }
    Ok(pystr::strip(&html_tree.tostring(Method::Xml, None, true, true)).to_string())
}
