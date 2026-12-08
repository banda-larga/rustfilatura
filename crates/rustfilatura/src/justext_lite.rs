//! Port of trafilatura/justext_lite.py (paragraph classifier derived from jusText).

use crate::dom::{self, Node};
use crate::errors::Result;
use crate::lazy_re;
use crate::pystr;
use crate::utils::INVALID_XML_CHARS;
use crate::xpaths_gen::BASIC_CLEAN_XPATH;
use libxml2_sys as x;
use std::collections::HashSet;

const PARAGRAPH_TAGS: &[&str] = &[
    "body", "blockquote", "caption", "center", "col", "colgroup", "dd", "div", "dl", "dt", "fieldset", "form",
    "legend", "optgroup", "option", "p", "pre", "select", "table", "td", "tfoot", "th", "thead", "tr", "ol", "ul",
    "li", "h1", "h2", "h3", "h4", "h5", "h6", "address", "article", "aside", "details", "dialog", "dir",
    "figcaption", "figure", "footer", "header", "hgroup", "hr", "main", "menu", "nav", "section", "summary",
];
const SKIP: &[&str] = &["head", "marquee", "textarea", "iframe", "noembed", "noframes", "dialog"];
lazy_re!(HIDDEN, r"display\s*:\s*none", crate::pyre::I);
lazy_re!(KEEP_HIDDEN, "faq|accordion|collaps", crate::pyre::I);
pub const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const INLINE: &[&str] = &[
    "a", "b", "strong", "i", "em", "u", "kbd", "samp", "tt", "var", "sub", "sup", "code", "del", "s", "strike", "img",
];
const LENGTH_LOW: usize = 50;
const LENGTH_HIGH: usize = 150;
const MAX_LINK_DENSITY: f64 = 0.25;
lazy_re!(NEWLINES, r"\s*[\n\r]\s*");
lazy_re!(SPACES, r"[^\S\n]+");

pub fn normalize(text: &str) -> String {
    SPACES.sub(" ", &NEWLINES.sub("\n", text, 0), 0)
}

fn classify(text: &str, link_chars: usize, in_select: bool) -> &'static str {
    let length = pystr::len(text);
    if link_chars as f64 / length as f64 > MAX_LINK_DENSITY || in_select || text.contains('\u{a9}') {
        return "bad";
    }
    if length < LENGTH_LOW {
        return if link_chars > 0 { "bad" } else { "short" };
    }
    if length > LENGTH_HIGH {
        "good"
    } else {
        "neargood"
    }
}

fn nearest(classes: &[&'static str], skip: &[&str]) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut left = Vec::with_capacity(classes.len());
    let mut right = Vec::with_capacity(classes.len());
    let mut last = "bad";
    for &cls in classes {
        left.push(last);
        if !skip.contains(&cls) {
            last = cls;
        }
    }
    last = "bad";
    for &cls in classes.iter().rev() {
        right.push(last);
        if !skip.contains(&cls) {
            last = cls;
        }
    }
    right.reverse();
    (left, right)
}

fn revise(classes: &mut Vec<&'static str>) {
    let (prev_gb, next_gb) = nearest(classes, &["short", "neargood"]);
    let (prev_any, next_any) = nearest(classes, &["short"]);
    for i in 0..classes.len() {
        if classes[i] != "short" {
            continue;
        }
        let (prev, nxt) = (prev_gb[i], next_gb[i]);
        if prev == nxt {
            classes[i] = prev;
        } else {
            let near = if prev == "bad" { prev_any[i] } else { next_any[i] };
            classes[i] = if near == "neargood" { "good" } else { "bad" };
        }
    }
    let (prev_gb, next_gb) = nearest(classes, &["neargood"]);
    for i in 0..classes.len() {
        if classes[i] == "neargood" {
            classes[i] = if prev_gb[i] == "bad" && next_gb[i] == "bad" { "bad" } else { "good" };
        }
    }
}

fn local_tag(n: Node) -> String {
    // str(node.tag).rpartition("}")[2]
    n.qtag().rsplit('}').next().unwrap_or("").to_string()
}

fn skip_elem(tag: &str, elem: Node) -> bool {
    if SKIP.contains(&tag) {
        return true;
    }
    if tag == "noscript" {
        return elem.len() == 0 && pystr::lstrip(&elem.text().unwrap_or_default()).starts_with('<');
    }
    if tag == "html" || tag == "body" {
        return false;
    }
    let role = pystr::lower(&elem.get("role").unwrap_or_default());
    if role == "dialog" || role == "alertdialog" {
        return true;
    }
    match elem.get("style") {
        Some(style) if !style.is_empty() => {
            HIDDEN.is_match(&style)
                && !KEEP_HIDDEN.is_match(&format!(
                    "{} {}",
                    elem.get("class").unwrap_or_default(),
                    elem.get("id").unwrap_or_default()
                ))
        }
        _ => false,
    }
}

fn kind(stack: &[String]) -> String {
    if let Some(last) = stack.last() {
        if HEADINGS.contains(&last.as_str()) {
            return last.clone();
        }
    }
    if stack.iter().any(|t| t == "pre") {
        return "code".into();
    }
    if stack.iter().any(|t| t == "li" || t == "dd" || t == "dt") {
        return stack.iter().find(|t| *t == "ol" || *t == "ul").cloned().unwrap_or_else(|| "ul".into());
    }
    if stack.iter().any(|t| t == "blockquote") {
        return "quote".into();
    }
    "p".into()
}

#[derive(Clone)]
enum NodeItem {
    Text(String),
    Open(Node),
    Close,
}

fn build(text: &str, kind: &str, nodes: &[NodeItem]) -> Result<Node> {
    let block = dom::html_element("p")?;
    if kind == "code" {
        block.set_text(Some(&INVALID_XML_CHARS.sub("", text, 0)))?;
        return Ok(block);
    }
    let mut stack = vec![block];
    for node in nodes {
        match node {
            NodeItem::Close => {
                stack.pop();
            }
            NodeItem::Text(s) => {
                let s = INVALID_XML_CHARS.sub("", s, 0);
                let cur = *stack.last().unwrap();
                if cur.len() > 0 {
                    let last = cur.child(-1).unwrap();
                    let v = last.tail().unwrap_or_default() + &s;
                    last.set_tail(Some(&v))?;
                } else {
                    let v = cur.text().unwrap_or_default() + &s;
                    cur.set_text(Some(&v))?;
                }
            }
            NodeItem::Open(n) => {
                let tag = local_tag(*n);
                let keep: &[&str] = match tag.as_str() {
                    "a" => &["href"],
                    "img" => &["src", "alt", "title", "width", "height"],
                    _ => &[],
                };
                let items: Vec<(String, String)> = n
                    .attrib_items()
                    .into_iter()
                    .filter(|(k, v)| !v.is_empty() && (keep.contains(&k.as_str()) || (tag == "img" && k.starts_with("data-src"))))
                    .map(|(k, v)| (k, INVALID_XML_CHARS.sub("", &v, 0)))
                    .collect();
                let refs: Vec<(&str, &str)> = items.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                let sub = dom::sub_element_attrs(*stack.last().unwrap(), &tag, &refs)?;
                stack.push(sub);
            }
        }
    }
    Ok(block)
}

/// iterwalk events
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Start,
    End,
    Comment,
    Pi,
}

/// lxml iterwalk over a subtree, `f` returns true to skip the subtree after a Start event
pub fn iterwalk<F: FnMut(Event, Node) -> Result<bool>>(root: Node, mut f: F) -> Result<()> {
    // stack of nodes whose start has been emitted
    let mut stack: Vec<Node> = vec![root];
    let mut skip = f(Event::Start, root)?;
    loop {
        let node = *stack.last().unwrap();
        let mut c_child = if skip { None } else { process_non_elements(node.first_child(), &mut f)? };
        skip = false;
        while c_child.is_none() {
            let n = stack.pop().unwrap();
            f(Event::End, n)?;
            if stack.is_empty() {
                return Ok(());
            }
            c_child = process_non_elements(n.next(), &mut f)?;
        }
        let c = c_child.unwrap();
        stack.push(c);
        skip = f(Event::Start, c)?;
    }
}

fn process_non_elements<F: FnMut(Event, Node) -> Result<bool>>(mut n: Option<Node>, f: &mut F) -> Result<Option<Node>> {
    while let Some(c) = n {
        let t = c.node_type();
        if t == x::XML_ELEMENT_NODE {
            break;
        }
        if t == x::XML_COMMENT_NODE {
            f(Event::Comment, c)?;
            n = c.next();
        } else if t == x::XML_PI_NODE {
            f(Event::Pi, c)?;
            n = c.next();
        } else {
            break;
        }
    }
    Ok(n)
}

pub struct Paragraph {
    pub text: String,
    pub kind: String,
    pub list_id: usize,
    pub block: Node,
}

/// extract_paragraphs(root)
pub fn extract_paragraphs(root: Node) -> Result<Vec<Paragraph>> {
    struct State {
        blocks: Vec<(String, String, usize, Vec<NodeItem>)>,
        classes: Vec<&'static str>,
        nodes: Vec<NodeItem>,
        inline: Vec<NodeItem>,
        opened: Vec<NodeItem>,
        stack: Vec<String>,
        lists: Vec<usize>,
        link_chars: usize,
        links: bool,
        list_count: usize,
        skipped: Option<Node>,
    }
    let mut st = State {
        blocks: vec![],
        classes: vec![],
        nodes: vec![],
        inline: vec![],
        opened: vec![],
        stack: vec![],
        lists: vec![],
        link_chars: 0,
        links: false,
        list_count: 0,
        skipped: None,
    };
    let dropped: HashSet<Node> = BASIC_CLEAN_XPATH.nodes(root)?.into_iter().collect();

    fn close(st: &mut State) {
        if !st.nodes.is_empty() {
            let mut text = String::new();
            for n in &st.nodes {
                if let NodeItem::Text(t) = n {
                    text.push_str(t);
                }
            }
            let k = kind(&st.stack);
            let text = if k == "code" {
                pystr::rstrip(text.trim_start_matches(['\r', '\n'])).to_string()
            } else {
                normalize(pystr::strip(&text))
            };
            if !text.is_empty() {
                let mut all = st.opened.clone();
                all.extend(st.nodes.iter().cloned());
                let cls = classify(&text, st.link_chars, st.stack.iter().any(|t| t == "select"));
                st.blocks.push((text, k, st.lists.first().copied().unwrap_or(0), all));
                st.classes.push(cls);
            }
            st.nodes.clear();
            st.link_chars = 0;
        }
        st.opened = st.inline.clone();
    }

    iterwalk(root, |event, elem| {
        let text: Option<String>;
        if event == Event::Start {
            let tag = local_tag(elem);
            if elem != root && (dropped.contains(&elem) || skip_elem(&tag, elem)) {
                st.skipped = Some(elem);
                st.nodes.push(NodeItem::Text(" ".into()));
                return Ok(true);
            }
            if PARAGRAPH_TAGS.contains(&tag.as_str()) {
                close(&mut st);
                st.stack.push(tag.clone());
                if tag == "ol" || tag == "ul" || tag == "dl" {
                    st.list_count += 1;
                    st.lists.push(st.list_count);
                }
            } else if tag == "br" {
                st.nodes.push(NodeItem::Text(if st.stack.iter().any(|t| t == "pre") { "\n".into() } else { " ".into() }));
            } else if INLINE.contains(&tag.as_str()) {
                st.nodes.push(NodeItem::Open(elem));
                st.inline.push(NodeItem::Open(elem));
                if tag == "a" {
                    st.links = true;
                }
            }
            text = elem.text();
        } else {
            if event == Event::End && Some(elem) != st.skipped {
                let tag = local_tag(elem);
                if PARAGRAPH_TAGS.contains(&tag.as_str()) {
                    close(&mut st);
                    st.stack.pop();
                    if tag == "ol" || tag == "ul" || tag == "dl" {
                        st.lists.pop();
                    }
                } else if INLINE.contains(&tag.as_str()) {
                    st.nodes.push(NodeItem::Close);
                    st.inline.pop();
                    if tag == "a" {
                        st.links = false;
                    }
                }
            }
            text = elem.tail();
        }
        if let Some(t) = text {
            if !t.is_empty() {
                if pystr::isspace(&t) && !st.stack.iter().any(|x| x == "pre") {
                    st.nodes.push(NodeItem::Text(" ".into()));
                } else {
                    if st.links {
                        st.link_chars += pystr::len(&normalize(&t));
                    }
                    st.nodes.push(NodeItem::Text(t));
                }
            }
        }
        Ok(false)
    })?;
    close(&mut st);
    let mut classes = st.classes.clone();
    revise(&mut classes);
    let mut out = Vec::new();
    for ((text, k, list_id, block_nodes), cls) in st.blocks.into_iter().zip(classes.into_iter()) {
        if cls == "good" {
            let block = build(&text, &k, &block_nodes)?;
            out.push(Paragraph { text, kind: k, list_id, block });
        }
    }
    Ok(out)
}

/// tidy_spacing(block)
pub fn tidy_spacing(block: Node) -> Result<()> {
    let mut events: Vec<(Event, Node)> = Vec::new();
    iterwalk(block, |e, n| {
        if e == Event::Start || e == Event::End {
            events.push((e, n));
        }
        Ok(false)
    })?;
    let mut space = true;
    let mut last: Option<(Node, bool)> = None; // (elem, is_text)
    let get = |n: Node, is_text: bool| if is_text { n.text() } else { n.tail() };
    let set = |n: Node, is_text: bool, v: &str| if is_text { n.set_text(Some(v)) } else { n.set_tail(Some(v)) };
    for (event, elem) in events {
        let is_text = event == Event::Start;
        let value = match get(elem, is_text) {
            Some(v) if !v.is_empty() => v,
            _ => continue,
        };
        let mut value = normalize(&value);
        if space {
            let mut handled = false;
            if value.starts_with('\n') {
                if let Some((ln, lt)) = last {
                    let lv = get(ln, lt).unwrap_or_default();
                    if lv.ends_with(' ') {
                        set(ln, lt, lv.trim_end_matches(' '))?;
                        handled = true;
                    }
                }
            }
            if !handled {
                value = pystr::lstrip(&value).to_string();
            }
        }
        set(elem, is_text, &value)?;
        if !value.is_empty() {
            space = pystr::is_space(value.chars().last().unwrap());
            last = Some((elem, is_text));
        }
    }
    if let Some((ln, lt)) = last {
        let lv = get(ln, lt).unwrap_or_default();
        set(ln, lt, pystr::rstrip(&lv))?;
    }
    Ok(())
}
