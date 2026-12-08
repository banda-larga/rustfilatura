//! Port of trafilatura/readability_lxml.py

use crate::dom::{Method, Node, Tags};
use crate::errors::Result;
use crate::lazy_re;
use crate::pystr;
use crate::utils::trim_owned;
use std::collections::HashMap;

lazy_re!(DOT_SPACE, r"\.( |$)");
lazy_re!(
    UNLIKELY_CANDIDATES_RE,
    r"combx|comment|community|disqus|extra|foot|header|menu|remark|rss|shoutbox|sidebar|sponsor|ad-break|agegate|pagination|pager|popup|tweet|twitter"
);
lazy_re!(OK_MAYBE_RE, r"and|article|body|column|content|main|shadow");
lazy_re!(POSITIVE_RE, r"article|body|content|entry|hentry|main|page|pagination|post|text|blog|story", crate::pyre::I);
lazy_re!(
    NEGATIVE_RE,
    r"button|combx|comment|com-|contact|figure|foot|footer|footnote|form|input|masthead|media|meta|outbrain|promo|related|scroll|shoutbox|sidebar|sponsor|shopping|tags|tool|widget",
    crate::pyre::I
);
lazy_re!(VIDEO_RE, r"https?:\/\/(?:www\.)?(?:youtube|vimeo)\.com", crate::pyre::I);

fn tag_score(tag: &str) -> f64 {
    match tag {
        "div" | "article" => 5.0,
        "pre" | "td" | "blockquote" => 3.0,
        "address" | "ol" | "ul" | "dl" | "dd" | "dt" | "li" | "form" | "aside" => -3.0,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "th" | "header" | "footer" | "nav" => -5.0,
        _ => 0.0,
    }
}

const TEXT_CLEAN_ELEMS: &[&str] = &["p", "img", "li", "a", "embed", "input"];
const DIV_TO_P_PREFIXES: &[&str] =
    &["address", "article", "aside", "audio", "blockquote", "dl", "div", "img", "ol", "p", "table", "ul"];
const FRAME_TAGS: &[&str] = &["body", "html"];
const LIST_TAGS: &[&str] = &["ol", "ul"];

fn text_length(elem: Node) -> usize {
    elem.trimmed_text_len()
}

fn attribute_weight(attribute: &str) -> i64 {
    (if NEGATIVE_RE.is_match(attribute) { -25 } else { 0 }) + (if POSITIVE_RE.is_match(attribute) { 25 } else { 0 })
}

pub struct Readability {
    doc: Node,
    min_text_length: usize,
}

struct Candidates {
    order: Vec<Node>,
    score: HashMap<Node, f64>,
}

impl Candidates {
    fn contains(&self, n: &Node) -> bool {
        self.score.contains_key(n)
    }
}

impl Readability {
    pub fn new(doc: Node, min_text_length: usize) -> Self {
        Readability { doc, min_text_length }
    }

    /// Document.summary()
    pub fn summary(&self) -> Result<String> {
        let elems: Vec<Node> = self.doc.iter(Tags::Names(&["script", "style", "fencedframe"])).collect();
        for e in elems {
            e.drop_tree()?;
        }
        self.remove_unlikely_candidates()?;
        self.transform_misused_divs_into_paragraphs()?;
        let candidates = self.score_paragraphs();
        let best = self.select_best_candidate(&candidates);
        let article = match best {
            Some((elem, score)) => self.get_article(&candidates, elem, score)?,
            None => match self.doc.find("body") {
                Some(b) => b,
                None => self.doc,
            },
        };
        self.sanitize(article, &candidates)
    }

    fn get_article(&self, candidates: &Candidates, best_elem: Node, best_score: f64) -> Result<Node> {
        let sibling_score_threshold = f64::max(10.0, best_score * 0.2);
        let output = crate::lxmlhtml::fragment_fromstring("<div/>")?;
        let parent = best_elem.parent();
        let siblings: Vec<Node> = match parent {
            Some(p) => p.children(),
            None => vec![best_elem],
        };
        for sibling in siblings {
            let mut append = false;
            if sibling == best_elem
                || (candidates.contains(&sibling) && candidates.score[&sibling] >= sibling_score_threshold)
            {
                append = true;
            } else if sibling.has_tag("p") {
                let link_density = self.get_link_density(sibling);
                let node_content = sibling.text().unwrap_or_default();
                let node_length = pystr::len(&node_content);
                if (node_length > 80 && link_density < 0.25)
                    || (node_length <= 80 && link_density == 0.0 && DOT_SPACE.is_match(&node_content))
                {
                    append = true;
                }
            }
            if append {
                output.append(sibling)?;
            }
        }
        Ok(output)
    }

    /// max(candidates.values(), key=score): the first maximal one in insertion order
    fn select_best_candidate(&self, candidates: &Candidates) -> Option<(Node, f64)> {
        let mut best: Option<(Node, f64)> = None;
        for n in &candidates.order {
            let s = candidates.score[n];
            match best {
                None => best = Some((*n, s)),
                Some((_, bs)) => {
                    if s > bs {
                        best = Some((*n, s));
                    }
                }
            }
        }
        best
    }

    fn get_link_density(&self, elem: Node) -> f64 {
        let total = text_length(elem);
        let total_length = if total == 0 { 1 } else { total };
        let link_length: usize = elem.findall(".//a").into_iter().map(text_length).sum();
        link_length as f64 / total_length as f64
    }

    fn score_paragraphs(&self) -> Candidates {
        let mut c = Candidates { order: Vec::new(), score: HashMap::new() };
        for elem in self.doc.iter(Tags::Names(&["p", "pre", "td"])) {
            let parent_node = match elem.parent() {
                None => continue,
                Some(p) => p,
            };
            let grand_parent_node = parent_node.parent();
            let elem_text = trim_owned(elem.text_content());
            let elem_text_len = pystr::len(&elem_text);
            if elem_text_len < self.min_text_length {
                continue;
            }
            for node in [Some(parent_node), grand_parent_node].into_iter().flatten() {
                if !c.contains(&node) {
                    let s = self.score_node(node);
                    c.order.push(node);
                    c.score.insert(node, s);
                }
            }
            let score = 1.0
                + elem_text.split(',').count() as f64
                + f64::min(elem_text_len as f64 / 100.0, 3.0);
            *c.score.get_mut(&parent_node).unwrap() += score;
            if let Some(g) = grand_parent_node {
                *c.score.get_mut(&g).unwrap() += score / 2.0;
            }
        }
        for n in c.order.clone() {
            let ld = self.get_link_density(n);
            let s = c.score.get_mut(&n).unwrap();
            *s *= 1.0 - ld;
        }
        c
    }

    fn class_weight(&self, elem: Node) -> f64 {
        let mut w = 0;
        for a in [elem.get("class"), elem.get("id")].into_iter().flatten() {
            if !a.is_empty() {
                w += attribute_weight(&a);
            }
        }
        w as f64
    }

    fn score_node(&self, elem: Node) -> f64 {
        self.class_weight(elem) + tag_score(&pystr::lower(elem.tag()))
    }

    fn remove_unlikely_candidates(&self) -> Result<()> {
        let mut verdicts: HashMap<String, bool> = HashMap::new();
        for elem in self.doc.findall(".//*") {
            let parts: Vec<String> =
                [elem.get("class"), elem.get("id")].into_iter().flatten().filter(|s| !s.is_empty()).collect();
            let attrs = parts.join(" ");
            if pystr::len(&attrs) < 2 || FRAME_TAGS.contains(&elem.tag()) {
                continue;
            }
            let v = *verdicts.entry(attrs.clone()).or_insert_with(|| {
                let low = pystr::lower(&attrs);
                UNLIKELY_CANDIDATES_RE.is_match(&low) && !OK_MAYBE_RE.is_match(&low)
            });
            if v {
                elem.drop_tree()?;
            }
        }
        Ok(())
    }

    fn transform_misused_divs_into_paragraphs(&self) -> Result<()> {
        for elem in self.doc.findall(".//div") {
            let has_block = elem.iter_descendants(Tags::Elements).any(|e| {
                let t = e.tag();
                DIV_TO_P_PREFIXES.iter().any(|p| t.starts_with(p))
            });
            if !has_block {
                let no_link = elem.find(".//a").is_none();
                let cond = no_link || crate::xpath::xpath_eval(elem, "text()[normalize-space()]")?.truthy();
                if cond {
                    elem.set_tag("p")?;
                }
            }
        }
        for elem in self.doc.findall(".//div") {
            if let Some(t) = elem.text() {
                if !pystr::strip(&t).is_empty() {
                    let p_elem = crate::lxmlhtml::fragment_fromstring("<p/>")?;
                    p_elem.set_text(Some(&t))?;
                    elem.set_text(None)?;
                    elem.insert(0, p_elem)?;
                }
            }
            let children = elem.children();
            for (pos, child) in children.iter().enumerate().rev() {
                if let Some(t) = child.tail() {
                    if !pystr::strip(&t).is_empty() {
                        let p_elem = crate::lxmlhtml::fragment_fromstring("<p/>")?;
                        p_elem.set_text(Some(&t))?;
                        child.set_tail(None)?;
                        elem.insert(pos as isize + 1, p_elem)?;
                    }
                }
                if child.has_tag("br") {
                    child.drop_tree()?;
                }
            }
        }
        Ok(())
    }

    fn sanitize(&self, node: Node, candidates: &Candidates) -> Result<String> {
        let headers: Vec<Node> = node.iter(Tags::Names(&["h1", "h2", "h3", "h4", "h5", "h6"])).collect();
        for header in headers {
            if self.class_weight(header) < 0.0 || self.get_link_density(header) > 0.33 {
                header.drop_tree()?;
            }
        }
        let fts: Vec<Node> = node.iter(Tags::Names(&["form", "textarea"])).collect();
        for e in fts {
            e.drop_tree()?;
        }
        let iframes: Vec<Node> = node.iter(Tags::Names(&["iframe"])).collect();
        for e in iframes {
            if e.has_attr("src") && VIDEO_RE.is_match(&e.get("src").unwrap_or_default()) {
                e.set_text(Some("VIDEO"))?;
            } else {
                e.drop_tree()?;
            }
        }
        let elems: Vec<Node> =
            node.iter(Tags::Names(&["table", "ul", "div", "aside", "header", "footer", "section"])).collect();
        for elem in elems.into_iter().rev() {
            let weight = self.class_weight(elem);
            let score = candidates.score.get(&elem).copied().unwrap_or(0.0);
            if weight + score < 0.0 {
                elem.drop_tree()?;
            } else if elem.text_content().matches(',').count() < 10 {
                let mut to_remove = true;
                let mut counts: HashMap<&str, i64> = HashMap::new();
                for e in elem.iter_descendants(Tags::Names(TEXT_CLEAN_ELEMS)) {
                    let t: &str = TEXT_CLEAN_ELEMS.iter().find(|x| **x == e.tag()).unwrap();
                    *counts.entry(t).or_insert(0) += 1;
                }
                *counts.entry("li").or_insert(0) -= 100;
                let hidden = elem.findall(".//input[@type=\"hidden\"]").len() as i64;
                *counts.entry("input").or_insert(0) -= hidden;
                let cnt = |k: &str| counts.get(k).copied().unwrap_or(0);
                let content_length = text_length(elem);
                let link_density = self.get_link_density(elem);
                let (p, img, li, input, embed) = (cnt("p"), cnt("img"), cnt("li"), cnt("input"), cnt("embed"));
                if p != 0 && (img as f64) > 1.0 + p as f64 * 1.3 {
                } else if li > p && !LIST_TAGS.contains(&elem.tag()) {
                } else if input as f64 > p as f64 / 3.0 {
                } else if content_length < self.min_text_length && img == 0 {
                } else if content_length < self.min_text_length && img > 2 {
                } else if link_density > (if weight >= 25.0 { 0.5 } else { 0.2 }) {
                } else if (embed == 1 && content_length < 75) || embed > 1 {
                } else if content_length == 0 {
                    let next_len = elem.iter_siblings(Tags::Any, false).map(text_length).find(|n| *n > 0).unwrap_or(0);
                    let prev_len = elem.iter_siblings(Tags::Any, true).map(text_length).find(|n| *n > 0).unwrap_or(0);
                    to_remove = next_len + prev_len <= 1000;
                } else {
                    to_remove = false;
                }
                if to_remove {
                    elem.drop_tree()?;
                }
            }
        }
        Ok(node.tostring(Method::Xml, None, false, true))
    }
}
