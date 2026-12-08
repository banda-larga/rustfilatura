//! Port of lxml's `_elementpath.py` (used by `find`, `findall`, `iterfind`).
//! Evaluation is stage-wise, which yields the same order as lxml's chained
//! generators as long as the tree is not mutated while iterating.

use crate::dom::{Node, Tags};
use crate::errors::{Error, ErrorKind, Result};
use crate::lazy_re;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

lazy_re!(
    TOKENIZER,
    "('[^']*'|\"[^\"]*\"|::|//?|\\.\\.|\\(\\)|[/.*:\\[\\]\\(\\)@=])|((?:\\{[^}]+\\})?[^/\\[\\]\\(\\)@=\\s]+)|\\s+"
);
lazy_re!(INDEX_RE, r"-?\d+$");

#[derive(Clone, Debug)]
enum Sel {
    Child(String),
    Star,
    SelfSel,
    Parent,
    Descendant(String),
    HasAttr(String),
    AttrEq(String, String),
    HasChild(String),
    ChildTextEq(String, String),
    TextEq(String),
    Index(isize),
}

type Token = (String, String);

fn tokenize(path: &str) -> Vec<Token> {
    let mut out = Vec::new();
    for m in TOKENIZER.find_iter(path) {
        let t0 = m.group(1).unwrap_or("").to_string();
        let t1 = m.group(2).unwrap_or("").to_string();
        // namespaces are not supported (trafilatura never passes them): prefixes error out
        out.push((t0, t1));
    }
    out
}

fn syntax(msg: &str) -> Error {
    Error::new(ErrorKind::Value, format!("SyntaxError: {}", msg))
}

fn build(path: &str) -> Result<Vec<Sel>> {
    let mut path = path.to_string();
    if path.ends_with('/') {
        path.push('*');
    }
    if path.starts_with('/') {
        return Err(syntax("cannot use absolute path on element"));
    }
    let tokens = tokenize(&path);
    let mut it = tokens.into_iter();
    let mut token = match it.next() {
        Some(t) => t,
        None => return Err(syntax("empty path expression")),
    };
    let mut selector = Vec::new();
    loop {
        let op = token.0.as_str();
        match op {
            "" => {
                if token.1.contains(':') {
                    return Err(syntax("prefix not found in prefix map"));
                }
                selector.push(Sel::Child(token.1.clone()))
            }
            "*" => selector.push(Sel::Star),
            "." => selector.push(Sel::SelfSel),
            ".." => selector.push(Sel::Parent),
            "//" => {
                let t = it.next().ok_or_else(|| syntax("invalid path"))?;
                if t.0 == "*" {
                    selector.push(Sel::Descendant("*".into()));
                } else if t.0.is_empty() {
                    selector.push(Sel::Descendant(t.1.clone()));
                } else {
                    return Err(syntax("invalid descendant"));
                }
            }
            "[" => {
                let mut signature = String::new();
                let mut predicate: Vec<String> = Vec::new();
                loop {
                    let mut t = it.next().ok_or_else(|| syntax("invalid path"))?;
                    if t.0 == "]" {
                        break;
                    }
                    if t.0.is_empty() && t.1.is_empty() {
                        continue;
                    }
                    if !t.0.is_empty() && (t.0.starts_with('\'') || t.0.starts_with('"')) {
                        let inner = t.0[1..t.0.len() - 1].to_string();
                        t = ("'".into(), inner);
                    }
                    if t.0.is_empty() {
                        signature.push('-');
                    } else {
                        signature.push_str(&t.0);
                    }
                    predicate.push(t.1);
                }
                let sel = match signature.as_str() {
                    "@-" => Sel::HasAttr(predicate[1].clone()),
                    "@-='" => Sel::AttrEq(predicate[1].clone(), predicate.last().unwrap().clone()),
                    "-" if !INDEX_RE.matches_at_start(&predicate[0]) => Sel::HasChild(predicate[0].clone()),
                    ".='" => Sel::TextEq(predicate.last().unwrap().clone()),
                    "-='" if !INDEX_RE.matches_at_start(&predicate[0]) => {
                        if predicate[0].is_empty() {
                            Sel::TextEq(predicate.last().unwrap().clone())
                        } else {
                            Sel::ChildTextEq(predicate[0].clone(), predicate.last().unwrap().clone())
                        }
                    }
                    "-" | "-()" | "-()-" => {
                        let index: isize = if signature == "-" {
                            let i = predicate[0].parse::<isize>().map_err(|_| syntax("invalid index"))? - 1;
                            if i < 0 {
                                return Err(syntax("indices in path predicates are 1-based, not 0-based"));
                            }
                            i
                        } else {
                            if predicate[0] != "last" {
                                return Err(syntax("unsupported function"));
                            }
                            if signature == "-()-" {
                                predicate[2].parse::<isize>().map_err(|_| syntax("unsupported expression"))? - 1
                            } else {
                                -1
                            }
                        };
                        Sel::Index(index)
                    }
                    _ => return Err(syntax("invalid predicate")),
                };
                selector.push(sel);
            }
            _ => return Err(syntax("invalid path")),
        }
        match it.next() {
            None => break,
            Some(t) => {
                token = t;
                if token.0 == "/" {
                    match it.next() {
                        None => break,
                        Some(t) => token = t,
                    }
                }
            }
        }
    }
    Ok(selector)
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Rc<Vec<Sel>>>> = RefCell::new(HashMap::new());
}

fn compiled(path: &str) -> Result<Rc<Vec<Sel>>> {
    CACHE.with(|c| {
        if let Some(s) = c.borrow().get(path) {
            return Ok(s.clone());
        }
        let s = Rc::new(build(path)?);
        c.borrow_mut().insert(path.to_string(), s.clone());
        Ok(s)
    })
}

fn tags_for(tag: &str) -> Vec<&str> {
    vec![tag]
}

fn apply(sel: &Sel, input: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::new();
    match sel {
        Sel::Child(tag) => {
            let t = tags_for(tag);
            for e in input {
                out.extend(e.iter_children(name_tags(tag, &t), false));
            }
        }
        Sel::Star => {
            for e in input {
                out.extend(e.iter_children(Tags::Elements, false));
            }
        }
        Sel::SelfSel => return input,
        Sel::Parent => {
            for e in input {
                if let Some(p) = e.parent() {
                    out.push(p);
                }
            }
        }
        Sel::Descendant(tag) => {
            let t = tags_for(tag);
            for e in input {
                out.extend(e.iter_descendants(name_tags(tag, &t)));
            }
        }
        Sel::HasAttr(key) => {
            for e in input {
                if e.get(key).is_some() {
                    out.push(e);
                }
            }
        }
        Sel::AttrEq(key, value) => {
            for e in input {
                if e.get(key).as_deref() == Some(value.as_str()) {
                    out.push(e);
                }
            }
        }
        Sel::HasChild(tag) => {
            let t = tags_for(tag);
            for e in input {
                if e.iter_children(name_tags(tag, &t), false).next().is_some() {
                    out.push(e);
                }
            }
        }
        Sel::ChildTextEq(tag, value) => {
            let t = tags_for(tag);
            for e in input {
                for c in e.iter_children(name_tags(tag, &t), false) {
                    if c.itertext_concat() == *value {
                        out.push(e);
                        break;
                    }
                }
            }
        }
        Sel::TextEq(value) => {
            for e in input {
                if e.itertext_concat() == *value {
                    out.push(e);
                }
            }
        }
        Sel::Index(index) => {
            for e in input {
                let parent = match e.parent() {
                    Some(p) => p,
                    None => continue,
                };
                let tag = e.tag().to_string();
                let t = [tag.as_str()];
                let elems: Vec<Node> = parent.iter_children(Tags::Names(&t), false).collect();
                let idx = if *index < 0 { elems.len() as isize + index } else { *index };
                if idx >= 0 && (idx as usize) < elems.len() && elems[idx as usize] == e {
                    out.push(e);
                }
            }
        }
    }
    out
}

fn name_tags<'a>(tag: &str, t: &'a [&'a str]) -> Tags<'a> {
    if tag == "*" {
        Tags::Elements
    } else {
        Tags::Names(t)
    }
}

/// `elem.findall(path)`
pub fn findall(elem: Node, path: &str) -> Result<Vec<Node>> {
    let sels = compiled(path)?;
    let mut result = vec![elem];
    for s in sels.iter() {
        result = apply(s, result);
    }
    Ok(result)
}

/// `elem.find(path)`
pub fn find(elem: Node, path: &str) -> Result<Option<Node>> {
    Ok(findall(elem, path)?.into_iter().next())
}

impl Node {
    /// `elem.findall(path)` (panics on invalid paths: only literal paths are used)
    pub fn findall(self, path: &str) -> Vec<Node> {
        findall(self, path).expect("invalid ElementPath")
    }
    pub fn find(self, path: &str) -> Option<Node> {
        find(self, path).expect("invalid ElementPath")
    }
}
