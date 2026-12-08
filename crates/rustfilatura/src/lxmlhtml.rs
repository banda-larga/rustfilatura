//! Ports of lxml.html helpers using lxml.html's default `html_parser`
//! (HTMLParser() with default options: comments and PIs kept, default doctype).

use crate::dom::{self, Node};
use crate::errors::{Error, ErrorKind, Result};
use crate::pystr;
use crate::utils::LOOKS_FULL_HTML;

/// lxml.html.document_fromstring(html) with the default html_parser
pub fn document_fromstring_default(html: &str) -> Result<Node> {
    dom::parse_html_document(crate::utils::lxml_unicode_view(html).as_bytes(), Some("UTF-8"), false, false, true)?
        .ok_or_else(|| Error::parser("Document is empty"))
}

/// Item returned by fragments_fromstring
pub enum Fragment {
    Text(String),
    Elem(Node),
}

/// lxml.html.fragments_fromstring(html, no_leading_text)
pub fn fragments_fromstring(html: &str, no_leading_text: bool) -> Result<Vec<Fragment>> {
    let html = if !LOOKS_FULL_HTML.matches_at_start(html) {
        format!("<html><body>{}</body></html>", html)
    } else {
        html.to_string()
    };
    let doc = document_fromstring_default(&html)?;
    if doc.tag() != "html" {
        return Err(Error::new(ErrorKind::Assertion, "root is not html"));
    }
    let bodies: Vec<Node> = doc.children().into_iter().filter(|e| e.tag() == "body").collect();
    if bodies.len() != 1 {
        return Err(Error::new(ErrorKind::Assertion, "too many bodies"));
    }
    let body = bodies[0];
    let mut elements = Vec::new();
    let text = body.text();
    let has_text = text.as_deref().map_or(false, |t| !pystr::strip(t).is_empty());
    if no_leading_text && has_text {
        return Err(Error::parser("There is leading text"));
    }
    if has_text {
        elements.push(Fragment::Text(text.unwrap()));
    }
    for c in body.children() {
        elements.push(Fragment::Elem(c));
    }
    Ok(elements)
}

/// lxml.html.fragment_fromstring(html, create_parent=tag)
pub fn fragment_fromstring_create_parent(html: &str, create_parent: &str) -> Result<Node> {
    let elements = fragments_fromstring(html, false)?;
    let new_root = dom::html_element(create_parent)?;
    let mut iter = elements.into_iter().peekable();
    if let Some(Fragment::Text(_)) = iter.peek() {
        if let Some(Fragment::Text(t)) = iter.next() {
            new_root.set_text(Some(&t))?;
        }
    }
    let elems: Vec<Node> = iter
        .filter_map(|f| match f {
            Fragment::Elem(e) => Some(e),
            _ => None,
        })
        .collect();
    new_root.extend(&elems)?;
    Ok(new_root)
}

/// lxml.html.fragment_fromstring(html) without create_parent
pub fn fragment_fromstring(html: &str) -> Result<Node> {
    let elements = fragments_fromstring(html, true)?;
    let elems: Vec<Node> = elements
        .into_iter()
        .filter_map(|f| match f {
            Fragment::Elem(e) => Some(e),
            _ => None,
        })
        .collect();
    if elems.is_empty() {
        return Err(Error::parser("No elements found"));
    }
    if elems.len() > 1 {
        return Err(Error::parser("Multiple elements found"));
    }
    let el = elems[0];
    if let Some(t) = el.tail() {
        if !pystr::strip(&t).is_empty() {
            return Err(Error::parser("Element followed by text"));
        }
    }
    el.set_tail(None)?;
    Ok(el)
}
