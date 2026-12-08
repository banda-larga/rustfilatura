//! Port of trafilatura/baseline.py

use crate::dom::{element, sub_element, Node, Tags};
use crate::errors::Result;
use crate::json::{self, JsonValue};
use crate::lazy_re;
use crate::pystr;
use crate::settings::{DEDUPE_SCAN_CAP, MIN_DUPLICATE_LENGTH};
use crate::utils::{copy_clean_tree, load_html, remove_control_characters, trim, HtmlInput};
use crate::xmlout::delete_element;
use crate::xpaths_gen::BASIC_CLEAN_XPATH;

pub const HTML_TAG_NAMES: &str = "a|abbr|address|article|aside|b|blockquote|body|br|caption|cite|code|dd|del|div|dl|dt|em|figcaption|figure|footer|h[1-6]|head|header|hr|html|i|img|ins|kbd|li|main|mark|nav|ol|p|pre|q|quote|s|section|small|span|strong|sub|summary|sup|table|tbody|td|tfoot|th|thead|time|title|tr|u|ul";

pub static HTML_MARKUP: std::sync::LazyLock<crate::pyre::Regex> = std::sync::LazyLock::new(|| {
    crate::pyre::Regex::with_flags(
        &format!(r"</({n})>|<({n})(?:/?>|\s[^<>=]*=[^<>]*>)", n = HTML_TAG_NAMES),
        crate::pyre::I,
    )
    .unwrap()
});

/// basic_cleaning(tree)
pub fn basic_cleaning(tree: Node) -> Result<Node> {
    for elem in BASIC_CLEAN_XPATH.nodes(tree)? {
        delete_element(elem, true)?;
    }
    Ok(tree)
}

pub const JSON_TEXT_KEYS: [&str; 2] = ["articleBody", "reviewBody"];
pub const DESCRIPTION_TYPES: [&str; 2] = ["Product", "VideoObject"];
/// _JSON_HOOKS: the text keys, instruction/answer keys and the quoted @type values
pub const JSON_HOOKS: [&str; 7] =
    ["articleBody", "reviewBody", "recipeInstructions", "acceptedAnswer", "\"Product\"", "\"VideoObject\"", "\"HowTo\""];
/// "|".join(re.escape(hook) for hook in JSON_HOOKS) (the hooks hold no characters re.escape changes)
pub static JSON_HOOKS_RE: std::sync::LazyLock<crate::pyre::Regex> =
    std::sync::LazyLock::new(|| crate::pyre::Regex::new(&JSON_HOOKS.join("|")).unwrap());
pub const MIN_CONTENT_LENGTH: usize = 100;

pub fn walk_json(node: Option<&JsonValue>, bodies: &mut Vec<String>, teasers: &mut Vec<String>) {
    let node = match node {
        None => return,
        Some(n) => n,
    };
    for item in node.as_list_items() {
        let d = match item.as_dict() {
            None => continue,
            Some(d) => d,
        };
        for key in JSON_TEXT_KEYS {
            if let Some(JsonValue::Str(s)) = d.get(key) {
                if !s.is_empty() {
                    bodies.push(s.clone());
                }
            }
        }
        for key in ["recipeInstructions", "step"] {
            let v = d.get(key).cloned().unwrap_or(JsonValue::Null);
            for step in v.as_list_items() {
                match step {
                    JsonValue::Str(s) => bodies.push(s.clone()),
                    JsonValue::Dict(_) => {
                        let mut subs: Vec<&JsonValue> = vec![step];
                        let ile = step.get("itemListElement").cloned().unwrap_or(JsonValue::Null);
                        let items: Vec<JsonValue> = ile.as_list_items().into_iter().cloned().collect();
                        for it in items.iter() {
                            subs.push(it);
                        }
                        for sub in subs {
                            if let Some(JsonValue::Str(t)) = sub.get("text") {
                                if sub.is_dict() {
                                    bodies.push(t.clone());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(answer) = d.get("acceptedAnswer") {
            if let Some(JsonValue::Str(t)) = answer.get("text") {
                bodies.push(t.clone());
            }
        }
        // str(item.get("@type", ""))
        let type_str = match d.get("@type") {
            None => String::new(),
            Some(v) => v.py_str(),
        };
        if DESCRIPTION_TYPES.iter().any(|t| type_str.contains(t)) {
            if let Some(JsonValue::Str(desc)) = d.get("description") {
                teasers.push(desc.clone());
            }
        }
        for container in ["@graph", "mainEntity"] {
            walk_json(d.get(container), bodies, teasers);
        }
    }
}

pub fn discourse_texts(tree: Node) -> Vec<String> {
    let node = match tree.find(".//div[@id=\"data-preloaded\"]") {
        None => return vec![],
        Some(n) => n,
    };
    let raw = node.get("data-preloaded").unwrap_or_default();
    let preloaded = match json::loads(&raw, true) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let d = match preloaded.as_dict() {
        None => return vec![],
        Some(d) => d,
    };
    let mut texts = Vec::new();
    for (key, value) in d.iter() {
        if !key.starts_with("topic_") {
            continue;
        }
        // json.loads(value)["post_stream"]["posts"]
        let s = match value.as_str() {
            Some(s) => s,
            None => continue, // TypeError -> continue
        };
        let parsed = match json::loads(s, true) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let posts = match parsed.get("post_stream").and_then(|p| p.get("posts")) {
            Some(p) => p,
            None => continue,
        };
        // subscript on a non-dict raises TypeError -> caught
        if parsed.get("post_stream").map_or(true, |p| !p.is_dict()) {
            continue;
        }
        let posts = match posts.as_list() {
            None => continue,
            Some(p) => p,
        };
        for post in posts {
            if let Some(JsonValue::Str(c)) = post.get("cooked") {
                texts.push(c.clone());
            }
        }
    }
    texts
}

/// _render_text(raw)
pub fn render_text(raw: &str) -> String {
    let raw = remove_control_characters(&crate::htmlentities::unescape(raw));
    if HTML_MARKUP.is_match(&raw) {
        if let Ok(frag) = crate::lxmlhtml::fragment_fromstring_create_parent(&raw, "div") {
            if let Ok(t) = block_text(frag) {
                return t;
            }
        }
    }
    trim(&raw)
}

pub fn build_body(texts: &[String], dedupe: bool) -> Result<(Node, String)> {
    let postbody = element("body")?;
    let mut temp_text = String::new();
    let mut temp_len = 0usize;
    for text in texts {
        let text = remove_control_characters(text);
        if !text.is_empty()
            && (!dedupe
                || pystr::len(&text) <= MIN_DUPLICATE_LENGTH
                || temp_len > DEDUPE_SCAN_CAP
                || !temp_text.contains(&text))
        {
            let p = sub_element(postbody, "p")?;
            p.set_text(Some(&text))?;
            if temp_text.is_empty() {
                temp_text = text.clone();
                temp_len = pystr::len(&text);
            } else {
                temp_text.push('\n');
                temp_text.push_str(&text);
                temp_len += 1 + pystr::len(&text);
            }
        }
    }
    Ok((postbody, temp_text))
}

pub fn attempt(texts: &[String], dedupe: bool) -> Result<Option<(Node, String, usize)>> {
    let (postbody, temp_text) = build_body(texts, dedupe)?;
    let l = pystr::len(&temp_text);
    Ok(if l > MIN_CONTENT_LENGTH { Some((postbody, temp_text, l)) } else { None })
}

pub fn collect_json_content(tree: Node) -> (Vec<String>, Vec<String>) {
    let mut bodies = Vec::new();
    let mut teasers = Vec::new();
    for elem in tree.findall(".//script[@type=\"application/ld+json\"]") {
        if let Some(t) = elem.text().filter(|t| !t.is_empty()) {
            if JSON_HOOKS_RE.is_match(&t) {
                if let Ok(v) = json::loads(&t, false) {
                    // exceptions raised inside _walk_json are caught too (none expected)
                    walk_json(Some(&v), &mut bodies, &mut teasers);
                }
            }
        }
    }
    bodies.extend(discourse_texts(tree));
    (bodies, teasers)
}

/// baseline(filecontent) -> (body, text, length)
pub fn baseline(input: HtmlInput) -> Result<(Node, String, usize)> {
    let tree = match load_html(input, None)? {
        None => return Ok((element("body")?, String::new(), 0)),
        Some(t) => t,
    };
    let tree = if let HtmlInput::Tree(_) = input { copy_clean_tree(tree)? } else { tree };

    let (json_bodies, json_teasers) = collect_json_content(tree);
    let rendered: Vec<String> = json_bodies.iter().map(|b| render_text(b)).collect();
    if let Some(r) = attempt(&rendered, true)? {
        return Ok(r);
    }

    let tree = basic_cleaning(tree)?;

    let mut article_texts: Vec<String> = Vec::new();
    for elem in crate::xpath::xpath_nodes(tree, ".//article[not(ancestor::article)]")? {
        let text = block_text(elem)?;
        if pystr::len(&text) > MIN_CONTENT_LENGTH {
            article_texts.push(text);
        }
    }
    if !article_texts.is_empty() {
        let maxlen = article_texts.iter().map(|t| pystr::len(t)).max().unwrap();
        let cutoff = maxlen as f64 / 5.0;
        let sel: Vec<String> = article_texts.into_iter().filter(|t| pystr::len(t) as f64 >= cutoff).collect();
        if let Some(r) = attempt(&sel, false)? {
            return Ok(r);
        }
    }

    let scraped: &[&str] = &["blockquote", "code", "p", "pre", "q", "quote"];
    let mut paragraphs: Vec<String> = Vec::new();
    for element_ in tree.iter(Tags::Names(scraped)) {
        if !element_.iter_ancestors(Tags::Any).any(|a| scraped.contains(&a.tag())) {
            paragraphs.push(block_text(element_)?);
        }
    }
    if let Some(r) = attempt(&paragraphs, true)? {
        return Ok(r);
    }

    let teaser_texts: Vec<String> = json_teasers.iter().map(|t| render_text(t)).collect();
    let teaser = attempt(&teaser_texts, true)?;

    let postbody = element("body")?;
    if let Some(body_elem) = tree.find(".//body") {
        let p_elem = sub_element(postbody, "p")?;
        let mut parts: Vec<String> = Vec::new();
        body_elem.for_each_text(|e| {
            let t = trim(e);
            if !t.is_empty() {
                parts.push(t);
            }
        });
        let text = remove_control_characters(&parts.join("\n"));
        p_elem.set_text(Some(&text))?;
        let ptext = p_elem.text().unwrap_or_default();
        let plen = pystr::len(&ptext);
        match &teaser {
            Some(t) if plen < t.2 => {}
            _ => return Ok((postbody, ptext, plen)),
        }
    }
    match teaser {
        Some(t) => Ok(t),
        None => Ok((postbody, String::new(), 0)),
    }
}

pub const BLOCK_ELEMS: &[&str] = &[
    "address", "article", "aside", "blockquote", "br", "dd", "div", "dl", "dt", "figcaption", "figure", "footer",
    "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li", "main", "nav", "ol", "p", "pre", "section",
    "summary", "table", "td", "th", "tr", "ul",
];

/// html2txt(content, clean)
pub fn html2txt(input: HtmlInput, clean: bool) -> Result<String> {
    let tree = match load_html(input, None)? {
        None => return Ok(String::new()),
        Some(t) => t,
    };
    let is_tree = matches!(input, HtmlInput::Tree(_));
    let tree = if is_tree { copy_clean_tree(tree)? } else { tree };
    let body = match tree.find(".//body") {
        Some(b) => b,
        None => {
            if !is_tree {
                return Ok(String::new());
            }
            tree
        }
    };
    let b = if clean { basic_cleaning(body)? } else { body };
    spaced_text(b)
}

/// block_text(element)
pub fn block_text(element: Node) -> Result<String> {
    spaced_text(element.deepcopy())
}

pub fn spaced_text(element: Node) -> Result<String> {
    let mut it = element.iter(Tags::Names(BLOCK_ELEMS));
    while let Some(elem) = it.next() {
        let t = elem.text().filter(|t| !t.is_empty());
        elem.set_text(Some(&match t {
            Some(t) => format!(" {}", remove_control_characters(&t)),
            None => " ".to_string(),
        }))?;
        let tl = elem.tail().filter(|t| !t.is_empty());
        elem.set_tail(Some(&match tl {
            Some(t) => format!(" {}", remove_control_characters(&t)),
            None => " ".to_string(),
        }))?;
    }
    Ok(pystr::trim_owned(element.text_content()))
}

/// Length of `" ".join(text.split())` computed incrementally.
struct SpacedLen {
    chars: usize,
    tokens: usize,
    in_token: bool,
}

impl SpacedLen {
    fn push(&mut self, s: &str) {
        for c in s.chars() {
            if pystr::is_space(c) {
                self.in_token = false;
            } else {
                if !self.in_token {
                    self.tokens += 1;
                    self.in_token = true;
                }
                self.chars += 1;
            }
        }
    }
    fn len(&self) -> usize {
        self.chars + self.tokens.saturating_sub(1)
    }
}

/// `len(html2txt(tree))` for a parsed tree, without copying it: comments/PIs (copy_clean_tree)
/// and BASIC_CLEAN_XPATH matches (basic_cleaning) hand their tails to the nearest kept
/// preceding sibling or the parent text, block elements get the " " prefix and
/// remove_control_characters on their (merged) text and tail, as _spaced_text does.
/// Trees carrying invalid XML characters use the copying implementation.
pub fn html2txt_len(tree: Node) -> Result<usize> {
    let mut invalid = false;
    for n in tree.iter(Tags::Any) {
        if n.is_element() {
            if n.text().is_some_and(|t| crate::utils::INVALID_XML_CHARS.is_match(&t)) {
                invalid = true;
            }
        }
        if n.tail().is_some_and(|t| crate::utils::INVALID_XML_CHARS.is_match(&t)) {
            invalid = true;
        }
        if invalid {
            break;
        }
    }
    if invalid {
        return Ok(pystr::len(&html2txt(HtmlInput::Tree(tree), true)?));
    }
    let body = tree.find(".//body").unwrap_or(tree);
    let mut acc = SpacedLen { chars: 0, tokens: 0, in_token: false };
    fn flush(acc: &mut SpacedLen, owner: Node, content: &str) {
        if owner.tag_in(BLOCK_ELEMS) {
            acc.push(" ");
            acc.push(&remove_control_characters(content));
        } else {
            acc.push(content);
        }
    }
    fn walk(e: Node, acc: &mut SpacedLen) {
        let mut owner = e;
        let mut slot = e.text().unwrap_or_default();
        for k in e.children() {
            let removed = !k.is_element() || basic_clean_match(k);
            if removed {
                if let Some(t) = k.tail() {
                    slot.push_str(&t);
                }
                continue;
            }
            flush(acc, owner, &slot);
            walk(k, acc);
            owner = k;
            slot = k.tail().unwrap_or_default();
        }
        flush(acc, owner, &slot);
    }
    walk(body, &mut acc);
    Ok(acc.len())
}

static COOKIE_CONSENT_RE: std::sync::LazyLock<crate::pyre::Regex> = std::sync::LazyLock::new(|| {
    crate::pyre::Regex::with_flags(
        "cookie[-_]?(?:banner|bar|consent|law|notice|policy|description)|notice[-_]{0,2}cookie|consent[-_]?(?:banner|manager|sdk)|borlabs|cookiebot|cmplz|onetrust|moove[-_]?gdpr",
        crate::pyre::I,
    )
    .unwrap()
});

/// one element against BASIC_CLEAN_XPATH (descendant test done by the caller's walk)
fn basic_clean_match(e: Node) -> bool {
    if e.tag_in(&["aside", "fencedframe", "footer", "script", "style", "svg", "template"]) {
        return true;
    }
    if e.has_tag("div") {
        // contains(@class|@id, 'footer'): string value of the first of them in attribute order
        if let Some((_, v)) = e.attrib_items().into_iter().find(|(k, _)| k == "class" || k == "id") {
            if v.contains("footer") {
                return true;
            }
        }
    }
    e.get("class").is_some_and(|c| COOKIE_CONSENT_RE.is_match(&c)) || e.get("id").is_some_and(|i| COOKIE_CONSENT_RE.is_match(&i))
}
