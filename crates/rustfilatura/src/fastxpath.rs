//! Native XPath 1.0 evaluator over libxml2 trees.
//!
//! Implements the XPath 1.0 data model and functions with libxml2's behaviour for the
//! constructs used by trafilatura/htmldate (and most user expressions). Expressions it
//! cannot handle are reported as unsupported and evaluated by libxml2 instead.
//! In check mode (env RUSTFILATURA_XPATH_CHECK=1) both engines run and results are compared.

use crate::dom::Node;
use crate::errors::{Error, Result};
use libxml2_sys as x;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::CStr;

type P = *mut x::xmlNode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Parent,
    Preceding,
    PrecedingSibling,
    SelfAxis,
}

impl Axis {
    fn is_reverse(self) -> bool {
        matches!(self, Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum NodeTest {
    Name(String),
    Any,
    NodeType,
    Text,
    Comment,
    Pi(Option<String>),
}

#[derive(Clone, Debug)]
struct Step {
    axis: Axis,
    test: NodeTest,
    preds: Vec<Expr>,
    /// number of leading predicates independent of the context position and size: they are
    /// applied while walking the axis instead of on materialized node lists
    fused: usize,
}

impl Step {
    fn new(axis: Axis, test: NodeTest, preds: Vec<Expr>) -> Step {
        let fused = preds.iter().take_while(|p| !is_positional_compiled(p) && !mentions_position(p)).count();
        Step { axis, test, preds, fused }
    }
}

/// does the expression read position() or last() anywhere (conservatively, also inside
/// nested predicates)?
fn mentions_position(e: &Expr) -> bool {
    match e {
        Expr::Func(n, args) => n == "position" || n == "last" || args.iter().any(mentions_position),
        Expr::Bin(_, a, b) => mentions_position(a) || mentions_position(b),
        Expr::Neg(a) => mentions_position(a),
        Expr::Union(v) => v.iter().any(mentions_position),
        Expr::Path(_, steps) => steps.iter().any(|st| st.preds.iter().any(mentions_position)),
        Expr::Filter(p, preds, steps) => {
            mentions_position(p) || preds.iter().any(mentions_position) || steps.iter().any(|st| st.preds.iter().any(mentions_position))
        }
        Expr::ReTest(a, _) | Expr::Contains(a, _) => mentions_position(a),
        Expr::Literal(_) | Expr::Number(_) | Expr::Attr(_) | Expr::AttrUnion(_) | Expr::SelfName(_) => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Debug)]
enum Expr {
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Union(Vec<Expr>),
    /// absolute? + steps
    Path(bool, Vec<Step>),
    /// primary expression, predicates, then a relative location path
    Filter(Box<Expr>, Vec<Expr>, Vec<Step>),
    Literal(String),
    Number(f64),
    /// function name (with "re:" prefix resolved), args
    Func(String, Vec<Expr>),
    /// `@name` (simple attribute path)
    Attr(Vec<u8>),
    /// `@a|@b|...` (union of simple attribute paths)
    AttrUnion(Vec<Vec<u8>>),
    /// `self::name`
    SelfName(Vec<u8>),
    /// re:test(arg, 'literal' [, 'literal']) with a precompiled regex
    ReTest(Box<Expr>, std::sync::Arc<crate::pyre::Regex>),
    /// contains(arg, 'literal') with a prebuilt substring searcher
    Contains(Box<Expr>, std::sync::Arc<memchr::memmem::Finder<'static>>),
}

#[derive(Clone, Debug)]
pub struct Compiled {
    expr: Expr,
}

// ---------------------------------------------------------------------------
// parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Slash,
    DSlash,
    LBr,
    RBr,
    LPar,
    RPar,
    At,
    Comma,
    Dot,
    DDot,
    DColon,
    Pipe,
    Plus,
    Minus,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Star,
    Lit(String),
    Num(f64),
    Name(String),
    Dollar,
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || (c as u32) >= 0x80
}

fn is_name_char(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-' || c == '.' || (c as u32) >= 0x80
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                i += 1;
            }
            '/' => {
                if i + 1 < cs.len() && cs[i + 1] == '/' {
                    out.push(Tok::DSlash);
                    i += 2;
                } else {
                    out.push(Tok::Slash);
                    i += 1;
                }
            }
            '[' => {
                out.push(Tok::LBr);
                i += 1
            }
            ']' => {
                out.push(Tok::RBr);
                i += 1
            }
            '(' => {
                out.push(Tok::LPar);
                i += 1
            }
            ')' => {
                out.push(Tok::RPar);
                i += 1
            }
            '@' => {
                out.push(Tok::At);
                i += 1
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1
            }
            '|' => {
                out.push(Tok::Pipe);
                i += 1
            }
            '+' => {
                out.push(Tok::Plus);
                i += 1
            }
            '-' => {
                out.push(Tok::Minus);
                i += 1
            }
            '=' => {
                out.push(Tok::Eq);
                i += 1
            }
            '$' => {
                out.push(Tok::Dollar);
                i += 1
            }
            '*' => {
                out.push(Tok::Star);
                i += 1
            }
            '!' => {
                if i + 1 < cs.len() && cs[i + 1] == '=' {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    return None;
                }
            }
            '<' => {
                if i + 1 < cs.len() && cs[i + 1] == '=' {
                    out.push(Tok::Le);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            '>' => {
                if i + 1 < cs.len() && cs[i + 1] == '=' {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            '"' | '\'' => {
                let q = c;
                let mut j = i + 1;
                while j < cs.len() && cs[j] != q {
                    j += 1;
                }
                if j >= cs.len() {
                    return None;
                }
                out.push(Tok::Lit(cs[i + 1..j].iter().collect()));
                i = j + 1;
            }
            '.' => {
                if i + 1 < cs.len() && cs[i + 1] == '.' {
                    out.push(Tok::DDot);
                    i += 2;
                } else if i + 1 < cs.len() && cs[i + 1].is_ascii_digit() {
                    let mut j = i + 1;
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                    let t: String = cs[i..j].iter().collect();
                    out.push(Tok::Num(format!("0{}", t).parse().ok()?));
                    i = j;
                } else {
                    out.push(Tok::Dot);
                    i += 1;
                }
            }
            ':' => {
                if i + 1 < cs.len() && cs[i + 1] == ':' {
                    out.push(Tok::DColon);
                    i += 2;
                } else {
                    return None;
                }
            }
            c if c.is_ascii_digit() => {
                let mut j = i;
                while j < cs.len() && cs[j].is_ascii_digit() {
                    j += 1;
                }
                if j < cs.len() && cs[j] == '.' {
                    j += 1;
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                }
                let t: String = cs[i..j].iter().collect();
                out.push(Tok::Num(t.parse().ok()?));
                i = j;
            }
            c if is_name_start(c) => {
                let mut j = i;
                while j < cs.len() && is_name_char(cs[j]) {
                    j += 1;
                }
                // QName prefix:local (single colon, not ::)
                if j + 1 < cs.len() && cs[j] == ':' && cs[j + 1] != ':' && (is_name_start(cs[j + 1]) || cs[j + 1] == '*') {
                    let mut k = j + 1;
                    if cs[k] == '*' {
                        k += 1;
                    } else {
                        while k < cs.len() && is_name_char(cs[k]) {
                            k += 1;
                        }
                    }
                    j = k;
                }
                out.push(Tok::Name(cs[i..j].iter().collect()));
                i = j;
            }
            _ => return None,
        }
    }
    Some(out)
}

struct Parser<'a> {
    t: Vec<Tok>,
    i: usize,
    ns: &'a [(&'static str, &'static str)],
}

const RE_NS: &str = "http://exslt.org/regular-expressions";

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn peek_at(&self, k: usize) -> Option<&Tok> {
        self.t.get(self.i + k)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn expect(&mut self, t: Tok) -> Option<()> {
        if self.peek() == Some(&t) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }
    /// operator names are only operators where an operator is expected
    fn is_op_name(&self, name: &str) -> bool {
        matches!(self.peek(), Some(Tok::Name(n)) if n == name)
    }

    fn expr(&mut self) -> Option<Expr> {
        self.or_expr()
    }
    fn or_expr(&mut self) -> Option<Expr> {
        let mut l = self.and_expr()?;
        while self.is_op_name("or") {
            self.i += 1;
            let r = self.and_expr()?;
            l = Expr::Bin(BinOp::Or, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn and_expr(&mut self) -> Option<Expr> {
        let mut l = self.eq_expr()?;
        while self.is_op_name("and") {
            self.i += 1;
            let r = self.eq_expr()?;
            l = Expr::Bin(BinOp::And, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn eq_expr(&mut self) -> Option<Expr> {
        let mut l = self.rel_expr()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Eq) => BinOp::Eq,
                Some(Tok::Ne) => BinOp::Ne,
                _ => break,
            };
            self.i += 1;
            let r = self.rel_expr()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn rel_expr(&mut self) -> Option<Expr> {
        let mut l = self.add_expr()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Lt) => BinOp::Lt,
                Some(Tok::Le) => BinOp::Le,
                Some(Tok::Gt) => BinOp::Gt,
                Some(Tok::Ge) => BinOp::Ge,
                _ => break,
            };
            self.i += 1;
            let r = self.add_expr()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn add_expr(&mut self) -> Option<Expr> {
        let mut l = self.mul_expr()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Plus) => BinOp::Add,
                Some(Tok::Minus) => BinOp::Sub,
                _ => break,
            };
            self.i += 1;
            let r = self.mul_expr()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn mul_expr(&mut self) -> Option<Expr> {
        let mut l = self.unary_expr()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Star) => BinOp::Mul,
                Some(Tok::Name(n)) if n == "div" => BinOp::Div,
                Some(Tok::Name(n)) if n == "mod" => BinOp::Mod,
                _ => break,
            };
            self.i += 1;
            let r = self.unary_expr()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Some(l)
    }
    fn unary_expr(&mut self) -> Option<Expr> {
        if self.peek() == Some(&Tok::Minus) {
            self.i += 1;
            return Some(Expr::Neg(Box::new(self.unary_expr()?)));
        }
        self.union_expr()
    }
    fn union_expr(&mut self) -> Option<Expr> {
        let first = self.path_expr()?;
        if self.peek() != Some(&Tok::Pipe) {
            return Some(first);
        }
        let mut v = vec![first];
        while self.peek() == Some(&Tok::Pipe) {
            self.i += 1;
            v.push(self.path_expr()?);
        }
        Some(Expr::Union(v))
    }
    fn is_primary_start(&self) -> bool {
        match self.peek() {
            Some(Tok::Lit(_)) | Some(Tok::Num(_)) | Some(Tok::LPar) | Some(Tok::Dollar) => true,
            Some(Tok::Name(n)) => {
                self.peek_at(1) == Some(&Tok::LPar)
                    && !matches!(n.as_str(), "node" | "text" | "comment" | "processing-instruction")
            }
            _ => false,
        }
    }
    fn path_expr(&mut self) -> Option<Expr> {
        if self.is_primary_start() {
            let prim = self.primary()?;
            let mut preds = Vec::new();
            while self.peek() == Some(&Tok::LBr) {
                preds.push(self.predicate()?);
            }
            let mut steps = Vec::new();
            loop {
                match self.peek() {
                    Some(Tok::Slash) => {
                        self.i += 1;
                        steps.push(self.step()?);
                    }
                    Some(Tok::DSlash) => {
                        self.i += 1;
                        steps.push(dos_step());
                        steps.push(self.step()?);
                    }
                    _ => break,
                }
            }
            if preds.is_empty() && steps.is_empty() {
                return Some(prim);
            }
            return Some(Expr::Filter(Box::new(prim), preds, steps));
        }
        self.location_path()
    }
    fn primary(&mut self) -> Option<Expr> {
        match self.next()? {
            Tok::Lit(s) => Some(Expr::Literal(s)),
            Tok::Num(n) => Some(Expr::Number(n)),
            Tok::LPar => {
                let e = self.expr()?;
                self.expect(Tok::RPar)?;
                Some(e)
            }
            Tok::Name(n) => {
                self.expect(Tok::LPar)?;
                let mut args = Vec::new();
                if self.peek() != Some(&Tok::RPar) {
                    loop {
                        args.push(self.expr()?);
                        if self.peek() == Some(&Tok::Comma) {
                            self.i += 1;
                            continue;
                        }
                        break;
                    }
                }
                self.expect(Tok::RPar)?;
                let name = if let Some((prefix, local)) = n.split_once(':') {
                    let uri = self.ns.iter().find(|(p, _)| *p == prefix).map(|(_, u)| *u)?;
                    if uri != RE_NS {
                        return None;
                    }
                    format!("re:{}", local)
                } else {
                    n
                };
                Some(Expr::Func(name, args))
            }
            _ => None,
        }
    }
    fn location_path(&mut self) -> Option<Expr> {
        let mut steps = Vec::new();
        let absolute;
        match self.peek() {
            Some(Tok::Slash) => {
                absolute = true;
                self.i += 1;
                if self.step_start() {
                    steps.push(self.step()?);
                }
            }
            Some(Tok::DSlash) => {
                absolute = true;
                self.i += 1;
                steps.push(dos_step());
                steps.push(self.step()?);
            }
            _ => {
                absolute = false;
                steps.push(self.step()?);
            }
        }
        loop {
            match self.peek() {
                Some(Tok::Slash) => {
                    self.i += 1;
                    steps.push(self.step()?);
                }
                Some(Tok::DSlash) => {
                    self.i += 1;
                    steps.push(dos_step());
                    steps.push(self.step()?);
                }
                _ => break,
            }
        }
        Some(Expr::Path(absolute, steps))
    }
    fn step_start(&self) -> bool {
        matches!(self.peek(), Some(Tok::Dot) | Some(Tok::DDot) | Some(Tok::At) | Some(Tok::Star) | Some(Tok::Name(_)))
    }
    fn step(&mut self) -> Option<Step> {
        match self.peek()? {
            Tok::Dot => {
                self.i += 1;
                return Some(Step::new(Axis::SelfAxis, NodeTest::NodeType, vec![]));
            }
            Tok::DDot => {
                self.i += 1;
                return Some(Step::new(Axis::Parent, NodeTest::NodeType, vec![]));
            }
            _ => {}
        }
        let mut axis = Axis::Child;
        if self.peek() == Some(&Tok::At) {
            self.i += 1;
            axis = Axis::Attribute;
        } else if let (Some(Tok::Name(n)), Some(Tok::DColon)) = (self.peek().cloned(), self.peek_at(1)) {
            axis = match n.as_str() {
                "ancestor" => Axis::Ancestor,
                "ancestor-or-self" => Axis::AncestorOrSelf,
                "attribute" => Axis::Attribute,
                "child" => Axis::Child,
                "descendant" => Axis::Descendant,
                "descendant-or-self" => Axis::DescendantOrSelf,
                "following" => Axis::Following,
                "following-sibling" => Axis::FollowingSibling,
                "parent" => Axis::Parent,
                "preceding" => Axis::Preceding,
                "preceding-sibling" => Axis::PrecedingSibling,
                "self" => Axis::SelfAxis,
                _ => return None,
            };
            self.i += 2;
        }
        let test = match self.next()? {
            Tok::Star => NodeTest::Any,
            Tok::Name(n) => {
                if self.peek() == Some(&Tok::LPar) {
                    self.i += 1;
                    let t = match n.as_str() {
                        "node" => NodeTest::NodeType,
                        "text" => NodeTest::Text,
                        "comment" => NodeTest::Comment,
                        "processing-instruction" => {
                            if let Some(Tok::Lit(l)) = self.peek().cloned() {
                                self.i += 1;
                                NodeTest::Pi(Some(l))
                            } else {
                                NodeTest::Pi(None)
                            }
                        }
                        _ => return None,
                    };
                    self.expect(Tok::RPar)?;
                    t
                } else {
                    if n.contains(':') {
                        // namespaced name tests are delegated to libxml2
                        return None;
                    }
                    NodeTest::Name(n)
                }
            }
            _ => return None,
        };
        let mut preds = Vec::new();
        while self.peek() == Some(&Tok::LBr) {
            preds.push(self.predicate()?);
        }
        Some(Step::new(axis, test, preds))
    }
    fn predicate(&mut self) -> Option<Expr> {
        self.expect(Tok::LBr)?;
        let e = self.expr()?;
        self.expect(Tok::RBr)?;
        Some(e)
    }
}

fn dos_step() -> Step {
    Step::new(Axis::DescendantOrSelf, NodeTest::NodeType, vec![])
}

const SUPPORTED_FUNCS: &[(&str, usize, usize)] = &[
    ("true", 0, 0),
    ("false", 0, 0),
    ("not", 1, 1),
    ("boolean", 1, 1),
    ("string", 0, 1),
    ("number", 0, 1),
    ("concat", 2, usize::MAX),
    ("contains", 2, 2),
    ("starts-with", 2, 2),
    ("substring", 2, 3),
    ("substring-before", 2, 2),
    ("substring-after", 2, 2),
    ("string-length", 0, 1),
    ("normalize-space", 0, 1),
    ("translate", 3, 3),
    ("local-name", 0, 1),
    ("name", 0, 1),
    ("count", 1, 1),
    ("position", 0, 0),
    ("last", 0, 0),
    ("re:test", 2, 3),
];

fn validate(e: &Expr) -> bool {
    match e {
        Expr::Bin(_, a, b) => validate(a) && validate(b),
        Expr::Neg(a) => validate(a),
        Expr::Union(v) => v.iter().all(validate),
        Expr::Path(_, steps) => steps.iter().all(|s| s.preds.iter().all(validate)),
        Expr::Filter(p, preds, steps) => {
            validate(p) && preds.iter().all(validate) && steps.iter().all(|s| s.preds.iter().all(validate))
        }
        Expr::Literal(_) | Expr::Number(_) => true,
        Expr::Attr(_) | Expr::AttrUnion(_) | Expr::SelfName(_) => true,
        Expr::ReTest(a, _) | Expr::Contains(a, _) => validate(a),
        Expr::Func(name, args) => {
            match SUPPORTED_FUNCS.iter().find(|(n, _, _)| n == name) {
                None => false,
                Some((_, lo, hi)) => args.len() >= *lo && args.len() <= *hi && args.iter().all(validate),
            }
        }
    }
}

/// does the predicate depend on position()/last() or evaluate to a number?
fn is_positional(e: &Expr) -> bool {
    match e {
        Expr::Number(_) => true,
        Expr::Bin(op, a, b) => {
            matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod)
                || uses_position(a)
                || uses_position(b)
        }
        Expr::Neg(_) => true,
        Expr::Func(n, args) => {
            matches!(n.as_str(), "position" | "last" | "count" | "number" | "string-length" | "sum")
                || args.iter().any(uses_position)
        }
        _ => false,
    }
}

fn uses_position(e: &Expr) -> bool {
    match e {
        Expr::Func(n, args) => n == "position" || n == "last" || args.iter().any(uses_position),
        Expr::Bin(_, a, b) => uses_position(a) || uses_position(b),
        Expr::Neg(a) => uses_position(a),
        Expr::Union(v) => v.iter().any(uses_position),
        Expr::Filter(p, _, _) => uses_position(p),
        _ => false,
    }
}

/// rewrite descendant-or-self::node()/child::X[non-positional preds] into descendant::X[...]
fn optimize_steps(steps: Vec<Step>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::with_capacity(steps.len());
    let mut it = steps.into_iter().peekable();
    while let Some(s) = it.next() {
        if s.axis == Axis::DescendantOrSelf && s.test == NodeTest::NodeType && s.preds.is_empty() {
            if let Some(nx) = it.peek() {
                if nx.axis == Axis::Child && !nx.preds.iter().any(is_positional) {
                    let mut nx = it.next().unwrap();
                    nx.axis = Axis::Descendant;
                    nx.preds = nx.preds.into_iter().map(optimize_expr).collect();
                    out.push(nx);
                    continue;
                }
            }
        }
        let mut s = s;
        s.preds = s.preds.into_iter().map(optimize_expr).collect();
        out.push(s);
    }
    out
}

fn simple_attr(e: &Expr) -> Option<Vec<u8>> {
    if let Expr::Path(false, steps) = e {
        if steps.len() == 1 && steps[0].axis == Axis::Attribute && steps[0].preds.is_empty() {
            if let NodeTest::Name(n) = &steps[0].test {
                return Some(n.as_bytes().to_vec());
            }
        }
    }
    None
}

fn specialize(e: Expr) -> Expr {
    if let Some(a) = simple_attr(&e) {
        return Expr::Attr(a);
    }
    match e {
        Expr::Path(false, ref steps)
            if steps.len() == 1 && steps[0].axis == Axis::SelfAxis && steps[0].preds.is_empty() =>
        {
            if let NodeTest::Name(n) = &steps[0].test {
                return Expr::SelfName(n.as_bytes().to_vec());
            }
            e
        }
        Expr::Union(ref v) if v.iter().all(|x| simple_attr(x).is_some()) => {
            Expr::AttrUnion(v.iter().map(|x| simple_attr(x).unwrap()).collect())
        }
        Expr::Func(ref name, ref args) if name == "contains" && args.len() == 2 && matches!(args[1], Expr::Literal(_)) => {
            let Expr::Literal(lit) = &args[1] else { unreachable!() };
            let finder = memchr::memmem::Finder::new(lit.as_bytes()).into_owned();
            Expr::Contains(Box::new(args[0].clone()), std::sync::Arc::new(finder))
        }
        Expr::Func(ref name, ref args) if name == "re:test" => {
            let pat = match args.get(1) {
                Some(Expr::Literal(p)) => Some(p.clone()),
                _ => None,
            };
            let flags = match args.get(2) {
                None => Some(String::new()),
                Some(Expr::Literal(f)) => Some(f.clone()),
                _ => None,
            };
            if let (Some(pat), Some(flags)) = (pat, flags) {
                let fl = if flags.contains('i') { crate::pyre::I } else { 0 };
                if let Ok(re) = crate::pyre::Regex::with_flags(&pat, fl) {
                    let mut args = args.clone();
                    let first = args.remove(0);
                    return Expr::ReTest(Box::new(first), std::sync::Arc::new(re));
                }
            }
            e
        }
        e => e,
    }
}

fn optimize_expr(e: Expr) -> Expr {
    let e = optimize_expr_inner(e);
    specialize(e)
}

fn optimize_expr_inner(e: Expr) -> Expr {
    match e {
        Expr::Bin(op, a, b) => Expr::Bin(op, Box::new(optimize_expr(*a)), Box::new(optimize_expr(*b))),
        Expr::Neg(a) => Expr::Neg(Box::new(optimize_expr(*a))),
        Expr::Union(v) => Expr::Union(v.into_iter().map(optimize_expr).collect()),
        Expr::Path(abs, steps) => Expr::Path(abs, optimize_steps(steps)),
        Expr::Filter(p, preds, steps) => Expr::Filter(
            Box::new(optimize_expr(*p)),
            preds.into_iter().map(optimize_expr).collect(),
            optimize_steps(steps),
        ),
        Expr::Func(n, args) => Expr::Func(n, args.into_iter().map(optimize_expr).collect()),
        e => e,
    }
}

/// Compile an expression; None if unsupported (use libxml2).
pub fn compile(expr: &str, ns: &[(&'static str, &'static str)]) -> Option<Compiled> {
    let toks = tokenize(expr)?;
    let mut p = Parser { t: toks, i: 0, ns };
    let e = p.expr()?;
    if p.i != p.t.len() {
        return None;
    }
    if !validate(&e) {
        return None;
    }
    Some(Compiled { expr: optimize_expr(e) })
}

// ---------------------------------------------------------------------------
// values and node helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Val<'a> {
    Nodes(Vec<P>),
    Bool(bool),
    Num(f64),
    Str(Cow<'a, str>),
}

#[inline]
unsafe fn ntype(n: P) -> i32 {
    (*n).type_
}

#[inline]
unsafe fn name_bytes<'a>(n: P) -> &'a [u8] {
    if (*n).name.is_null() {
        b""
    } else {
        CStr::from_ptr((*n).name as *const libc::c_char).to_bytes()
    }
}

/// compare a NUL-terminated C name with bytes, without strlen
#[inline]
unsafe fn name_eq(p: *const u8, name: &[u8]) -> bool {
    if p.is_null() {
        return false;
    }
    for (i, &b) in name.iter().enumerate() {
        if *p.add(i) != b {
            return false;
        }
    }
    *p.add(name.len()) == 0
}

#[inline]
unsafe fn content_str<'a>(n: P) -> &'a str {
    let c = (*n).content;
    if c.is_null() {
        ""
    } else {
        std::str::from_utf8_unchecked(CStr::from_ptr(c as *const libc::c_char).to_bytes())
    }
}

unsafe fn collect_text(n: P) -> String {
    let p = x::xmlNodeGetContent(n);
    if p.is_null() {
        return String::new();
    }
    let s = String::from_utf8_lossy(CStr::from_ptr(p as *const libc::c_char).to_bytes()).into_owned();
    x::trs_free(p as *mut libc::c_void);
    s
}

/// attribute value, borrowed when stored as a single text node
unsafe fn attr_value<'a>(a: P) -> Cow<'a, str> {
    let c = (*a).children;
    if c.is_null() {
        return Cow::Borrowed("");
    }
    if (*c).next.is_null() && ntype(c) == x::XML_TEXT_NODE {
        return Cow::Borrowed(content_str(c));
    }
    Cow::Owned(collect_text(a))
}

/// XPath string-value of a node (libxml2 xmlNodeGetContent semantics)
unsafe fn string_value<'a>(n: P) -> Cow<'a, str> {
    match ntype(n) {
        x::XML_ATTRIBUTE_NODE => attr_value(n),
        x::XML_TEXT_NODE | x::XML_CDATA_SECTION_NODE | x::XML_COMMENT_NODE | x::XML_PI_NODE => {
            Cow::Borrowed(content_str(n))
        }
        x::XML_ELEMENT_NODE => {
            // fast path: a single text child
            let c = (*n).children;
            if c.is_null() {
                return Cow::Borrowed("");
            }
            if (*c).next.is_null() && ntype(c) == x::XML_TEXT_NODE {
                return Cow::Borrowed(content_str(c));
            }
            Cow::Owned(collect_text(n))
        }
        _ => Cow::Owned(collect_text(n)),
    }
}

/// first attribute (in document order) of element n named one of `names` (attribute name test)
#[inline]
unsafe fn find_attr(n: P, names: &[Vec<u8>]) -> Option<P> {
    if ntype(n) != x::XML_ELEMENT_NODE {
        return None;
    }
    let mut a = (*n).properties;
    while !a.is_null() {
        let ns = (*a).ns;
        if (ns.is_null() || (*ns).prefix.is_null()) && names.iter().any(|nm| name_eq((*a).name, nm)) {
            return Some(a as P);
        }
        a = (*a).next;
    }
    None
}

#[inline]
unsafe fn find_attr1(n: P, name: &[u8]) -> Option<P> {
    if ntype(n) != x::XML_ELEMENT_NODE {
        return None;
    }
    let mut a = (*n).properties;
    while !a.is_null() {
        let ns = (*a).ns;
        if (ns.is_null() || (*ns).prefix.is_null()) && name_eq((*a).name, name) {
            return Some(a as P);
        }
        a = (*a).next;
    }
    None
}

/// libxml2 xmlXPathStringEvalNumber
fn str_to_num(s: &str) -> f64 {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    let start = i;
    if i < b.len() && b[i] == b'-' {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut ok = i > ds;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        ok = ok || i > fs;
    }
    if !ok {
        return f64::NAN;
    }
    let numstr = &s[start..i];
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    if i != b.len() {
        return f64::NAN;
    }
    numstr.parse::<f64>().unwrap_or(f64::NAN)
}

/// libxml2 xmlXPathCastNumberToString
fn num_to_str(f: f64) -> String {
    unsafe {
        let p = x::xmlXPathCastNumberToString(f);
        let s = CStr::from_ptr(p as *const libc::c_char).to_string_lossy().into_owned();
        x::trs_free(p as *mut libc::c_void);
        s
    }
}

unsafe fn to_string_val<'a>(v: Val<'a>) -> Cow<'a, str> {
    match v {
        Val::Nodes(ns) => match ns.first() {
            None => Cow::Borrowed(""),
            Some(&n) => string_value(n),
        },
        Val::Bool(b) => Cow::Borrowed(if b { "true" } else { "false" }),
        Val::Num(f) => Cow::Owned(num_to_str(f)),
        Val::Str(s) => s,
    }
}

unsafe fn to_num(v: &Val) -> f64 {
    match v {
        Val::Nodes(ns) => match ns.first() {
            None => f64::NAN,
            Some(&n) => str_to_num(&string_value(n)),
        },
        Val::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Val::Num(f) => *f,
        Val::Str(s) => str_to_num(s),
    }
}

fn to_bool(v: &Val) -> bool {
    match v {
        Val::Nodes(ns) => !ns.is_empty(),
        Val::Bool(b) => *b,
        Val::Num(f) => *f != 0.0 && !f.is_nan(),
        Val::Str(s) => !s.is_empty(),
    }
}

// ---------------------------------------------------------------------------
// document order
// ---------------------------------------------------------------------------

unsafe fn ancestry(n: P) -> Vec<P> {
    let mut v = Vec::new();
    let mut c = n;
    while !c.is_null() {
        v.push(c);
        c = (*c).parent;
    }
    v.reverse();
    v
}

unsafe fn sibling_cmp(a: P, b: P) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let a_attr = ntype(a) == x::XML_ATTRIBUTE_NODE;
    let b_attr = ntype(b) == x::XML_ATTRIBUTE_NODE;
    if a_attr && !b_attr {
        return Ordering::Less;
    }
    if b_attr && !a_attr {
        return Ordering::Greater;
    }
    let mut c = (*a).next;
    while !c.is_null() {
        if c == b {
            return Ordering::Less;
        }
        c = (*c).next;
    }
    Ordering::Greater
}

unsafe fn doc_cmp(a: P, b: P) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let pa = ancestry(a);
    let pb = ancestry(b);
    let mut i = 0;
    while i < pa.len() && i < pb.len() && pa[i] == pb[i] {
        i += 1;
    }
    if i == pa.len() {
        return Ordering::Less;
    }
    if i == pb.len() {
        return Ordering::Greater;
    }
    if i == 0 {
        return (a as usize).cmp(&(b as usize));
    }
    sibling_cmp(pa[i], pb[i])
}

unsafe fn sort_dedup(v: &mut Vec<P>) {
    if v.len() <= 1 {
        return;
    }
    // already sorted & unique? (common case)
    let mut sorted = true;
    for w in v.windows(2) {
        if doc_cmp(w[0], w[1]) != Ordering::Less {
            sorted = false;
            break;
        }
    }
    if sorted {
        return;
    }
    v.sort_by(|a, b| doc_cmp(*a, *b));
    v.dedup();
}

// ---------------------------------------------------------------------------
// evaluation
// ---------------------------------------------------------------------------

struct Ctx {
    node: P,
    pos: usize,
    size: usize,
    doc: *mut x::xmlDoc,
}

#[inline]
unsafe fn is_xpath_child(n: P) -> bool {
    !matches!(ntype(n), x::XML_DTD_NODE | 17 /* XML_ENTITY_DECL */ | x::XML_NAMESPACE_DECL)
}

#[inline]
unsafe fn test_node(test: &NodeTest, n: P, axis: Axis) -> bool {
    let t = ntype(n);
    match test {
        NodeTest::NodeType => matches!(
            t,
            x::XML_DOCUMENT_NODE
                | x::XML_HTML_DOCUMENT_NODE
                | x::XML_ELEMENT_NODE
                | x::XML_ATTRIBUTE_NODE
                | x::XML_PI_NODE
                | x::XML_COMMENT_NODE
                | x::XML_CDATA_SECTION_NODE
                | x::XML_TEXT_NODE
        ),
        NodeTest::Text => t == x::XML_TEXT_NODE || t == x::XML_CDATA_SECTION_NODE,
        NodeTest::Comment => t == x::XML_COMMENT_NODE,
        NodeTest::Pi(target) => {
            t == x::XML_PI_NODE && target.as_ref().map_or(true, |tg| name_bytes(n) == tg.as_bytes())
        }
        NodeTest::Any => {
            if axis == Axis::Attribute {
                t == x::XML_ATTRIBUTE_NODE
            } else {
                t == x::XML_ELEMENT_NODE
            }
        }
        NodeTest::Name(name) => {
            if axis == Axis::Attribute {
                t == x::XML_ATTRIBUTE_NODE && {
                    let ns = (*(n as *mut x::xmlAttr)).ns;
                    ns.is_null() || (*ns).prefix.is_null()
                } && name_eq((*n).name, name.as_bytes())
            } else {
                t == x::XML_ELEMENT_NODE && (*n).ns.is_null() && name_eq((*n).name, name.as_bytes())
            }
        }
    }
}

#[inline]
unsafe fn orphan_parent(n: P, doc: P) -> P {
    let p = (*n).parent;
    if p.is_null() && n != doc && !doc.is_null() && !matches!(ntype(n), x::XML_DOCUMENT_NODE | x::XML_HTML_DOCUMENT_NODE) {
        return doc;
    }
    p
}

/// collect axis nodes (in axis order) passing the node test; `limit` stops early
unsafe fn axis_nodes(axis: Axis, test: &NodeTest, n: P, out: &mut Vec<P>, doc: P) {
    axis_walk(axis, test, n, doc, &mut |c| {
        out.push(c);
        true
    });
}

/// walk axis nodes passing the test; the callback returns false to stop
unsafe fn axis_walk(axis: Axis, test: &NodeTest, n: P, doc: P, f: &mut dyn FnMut(P) -> bool) {
    let t = ntype(n);
    let is_attr = t == x::XML_ATTRIBUTE_NODE;
    match axis {
        Axis::SelfAxis => {
            if test_node(test, n, axis) {
                f(n);
            }
        }
        Axis::Child => {
            if is_attr || t == x::XML_TEXT_NODE || t == x::XML_COMMENT_NODE || t == x::XML_PI_NODE {
                return;
            }
            let mut c = (*n).children;
            while !c.is_null() {
                if is_xpath_child(c) && test_node(test, c, axis) && !f(c) {
                    return;
                }
                c = (*c).next;
            }
        }
        Axis::Descendant | Axis::DescendantOrSelf => {
            if axis == Axis::DescendantOrSelf && test_node(test, n, axis) && !f(n) {
                return;
            }
            if is_attr || t == x::XML_TEXT_NODE || t == x::XML_COMMENT_NODE || t == x::XML_PI_NODE {
                return;
            }
            let mut c = (*n).children;
            while !c.is_null() {
                let ct = ntype(c);
                if is_xpath_child(c) {
                    if test_node(test, c, axis) && !f(c) {
                        return;
                    }
                    if ct != x::XML_ENTITY_REF_NODE && !(*c).children.is_null() && ct != x::XML_ATTRIBUTE_NODE {
                        c = (*c).children;
                        continue;
                    }
                }
                loop {
                    if !(*c).next.is_null() {
                        c = (*c).next;
                        break;
                    }
                    c = (*c).parent;
                    if c.is_null() || c == n {
                        c = std::ptr::null_mut();
                        break;
                    }
                }
            }
        }
        Axis::Parent => {
            let p = orphan_parent(n, doc);
            if !p.is_null() && test_node(test, p, axis) {
                f(p);
            }
        }
        Axis::Ancestor | Axis::AncestorOrSelf => {
            if axis == Axis::AncestorOrSelf && test_node(test, n, axis) && !f(n) {
                return;
            }
            let mut p = orphan_parent(n, doc);
            while !p.is_null() {
                if test_node(test, p, axis) && !f(p) {
                    return;
                }
                p = orphan_parent(p, doc);
            }
        }
        Axis::FollowingSibling | Axis::PrecedingSibling => {
            if is_attr {
                return;
            }
            let mut c = if axis == Axis::FollowingSibling { (*n).next } else { (*n).prev };
            while !c.is_null() {
                if is_xpath_child(c) && test_node(test, c, axis) && !f(c) {
                    return;
                }
                c = if axis == Axis::FollowingSibling { (*c).next } else { (*c).prev };
            }
        }
        Axis::Attribute => {
            if t != x::XML_ELEMENT_NODE {
                return;
            }
            let mut a = (*n).properties as P;
            while !a.is_null() {
                if test_node(test, a, axis) && !f(a) {
                    return;
                }
                a = (*a).next;
            }
        }
        Axis::Following => {
            let mut c = if is_attr { (*n).parent } else { n };
            if c.is_null() {
                return;
            }
            if is_attr {
                let mut stop = false;
                axis_walk(Axis::Descendant, test, c, doc, &mut |x| {
                    if !f(x) {
                        stop = true;
                        return false;
                    }
                    true
                });
                if stop {
                    return;
                }
            }
            loop {
                while (*c).next.is_null() {
                    c = (*c).parent;
                    if c.is_null() {
                        return;
                    }
                }
                c = (*c).next;
                if is_xpath_child(c) {
                    let mut stop = false;
                    axis_walk(Axis::DescendantOrSelf, test, c, doc, &mut |x| {
                        if !f(x) {
                            stop = true;
                            return false;
                        }
                        true
                    });
                    if stop {
                        return;
                    }
                }
            }
        }
        Axis::Preceding => {
            let start = if is_attr { (*n).parent } else { n };
            if start.is_null() {
                return;
            }
            let mut c = start;
            loop {
                if !(*c).prev.is_null() {
                    c = (*c).prev;
                    if is_xpath_child(c) {
                        let mut sub = Vec::new();
                        axis_nodes(Axis::DescendantOrSelf, test, c, &mut sub, doc);
                        for &x in sub.iter().rev() {
                            if !f(x) {
                                return;
                            }
                        }
                    }
                } else {
                    c = (*c).parent;
                    if c.is_null() {
                        return;
                    }
                    // parents are ancestors of the start node: never part of preceding
                }
            }
        }
    }
}

struct Eval {
    error: Option<Error>,
}

impl Eval {
    unsafe fn eval<'a>(&mut self, e: &'a Expr, c: &Ctx) -> Val<'a> {
        match e {
            Expr::Literal(s) => Val::Str(Cow::Borrowed(s.as_str())),
            Expr::Number(n) => Val::Num(*n),
            Expr::Neg(a) => Val::Num(-to_num(&self.eval(a, c))),
            Expr::Bin(op, a, b) => self.binop(*op, a, b, c),
            Expr::Attr(name) => Val::Nodes(find_attr1(c.node, name).into_iter().collect()),
            Expr::AttrUnion(names) => {
                let mut v = Vec::new();
                if ntype(c.node) == x::XML_ELEMENT_NODE {
                    let mut a = (*c.node).properties;
                    while !a.is_null() {
                        let ns = (*a).ns;
                        if (ns.is_null() || (*ns).prefix.is_null()) && names.iter().any(|nm| name_eq((*a).name, nm)) {
                            v.push(a as P);
                        }
                        a = (*a).next;
                    }
                }
                Val::Nodes(v)
            }
            Expr::SelfName(name) => {
                let n = c.node;
                if ntype(n) == x::XML_ELEMENT_NODE && (*n).ns.is_null() && name_eq((*n).name, name) {
                    Val::Nodes(vec![n])
                } else {
                    Val::Nodes(vec![])
                }
            }
            Expr::ReTest(arg, re) => {
                let s = self.re_arg(arg, c);
                Val::Bool(re.is_match(&s))
            }
            Expr::Contains(..) => Val::Bool(self.eval_bool(e, c)),
            Expr::Union(v) => {
                let mut nodes = Vec::new();
                for e in v {
                    match self.eval(e, c) {
                        Val::Nodes(ns) => nodes.extend(ns),
                        _ => self.error = Some(Error::xpath("Invalid type in union")),
                    }
                }
                sort_dedup(&mut nodes);
                Val::Nodes(nodes)
            }
            Expr::Path(abs, steps) => {
                let start = if *abs { c.doc as P } else { c.node };
                Val::Nodes(self.eval_steps(vec![start], steps, c))
            }
            Expr::Filter(prim, preds, steps) => {
                let v = self.eval(prim, c);
                let mut nodes = match v {
                    Val::Nodes(n) => n,
                    other => {
                        if preds.is_empty() && steps.is_empty() {
                            return other;
                        }
                        self.error = Some(Error::xpath("Invalid type for filter"));
                        return Val::Nodes(vec![]);
                    }
                };
                sort_dedup(&mut nodes);
                for p in preds {
                    nodes = self.apply_pred(&nodes, p, c.doc);
                }
                Val::Nodes(self.eval_steps(nodes, steps, c))
            }
            Expr::Func(name, args) => self.func(name, args, c),
        }
    }

    /// boolean value of an expression, with early exit for paths
    unsafe fn eval_bool(&mut self, e: &Expr, c: &Ctx) -> bool {
        match e {
            Expr::Attr(name) => find_attr1(c.node, name).is_some(),
            Expr::AttrUnion(names) => find_attr(c.node, names).is_some(),
            Expr::SelfName(name) => {
                let n = c.node;
                ntype(n) == x::XML_ELEMENT_NODE && (*n).ns.is_null() && name_eq((*n).name, name)
            }
            Expr::Contains(arg, finder) => {
                let a = self.arg_str(std::slice::from_ref(&**arg), 0, c);
                finder.find(a.as_bytes()).is_some()
            }
            Expr::Bin(BinOp::Or, a, b) => self.eval_bool(a, c) || self.eval_bool(b, c),
            Expr::Bin(BinOp::And, a, b) => self.eval_bool(a, c) && self.eval_bool(b, c),
            Expr::Func(name, args) if name == "not" => !self.eval_bool(&args[0], c),
            Expr::Func(name, args) if name == "boolean" => self.eval_bool(&args[0], c),
            Expr::Path(abs, steps) if !steps.is_empty() => {
                // existence: evaluate all but the last step, then stop at the first hit
                let start = if *abs { c.doc as P } else { c.node };
                let (last, init) = steps.split_last().unwrap();
                if !last.preds.iter().all(|p| !is_positional_compiled(p)) {
                    return !self.eval_steps(vec![start], steps, c).is_empty();
                }
                let ctxs = self.eval_steps(vec![start], init, c);
                for n in ctxs {
                    let mut found = false;
                    if last.preds.is_empty() {
                        axis_walk(last.axis, &last.test, n, c.doc as P, &mut |_| {
                            found = true;
                            false
                        });
                    } else {
                        let mut cand = Vec::new();
                        axis_nodes(last.axis, &last.test, n, &mut cand, c.doc as P);
                        for p in &last.preds {
                            cand = self.apply_pred(&cand, p, c.doc);
                            if cand.is_empty() {
                                break;
                            }
                        }
                        found = !cand.is_empty();
                    }
                    if found {
                        return true;
                    }
                }
                false
            }
            _ => {
                let v = self.eval(e, c);
                to_bool(&v)
            }
        }
    }

    unsafe fn eval_steps(&mut self, mut nodes: Vec<P>, steps: &[Step], c: &Ctx) -> Vec<P> {
        for step in steps {
            let mut out = Vec::new();
            let multi = nodes.len() > 1;
            for &n in &nodes {
                if step.preds.is_empty() {
                    axis_nodes(step.axis, &step.test, n, &mut out, c.doc as P);
                } else {
                    let mut cand = Vec::new();
                    let (fused, rest) = step.preds.split_at(step.fused);
                    if fused.is_empty() {
                        axis_nodes(step.axis, &step.test, n, &mut cand, c.doc as P);
                    } else {
                        // position-independent predicates filter during the walk (same nodes,
                        // same order as applying them one after the other on lists)
                        let doc = c.doc;
                        axis_walk(step.axis, &step.test, n, c.doc as P, &mut |m| {
                            let ctx = Ctx { node: m, pos: 0, size: 0, doc };
                            if fused.iter().all(|p| self.eval_bool(p, &ctx)) {
                                cand.push(m);
                            }
                            true
                        });
                    }
                    for p in rest {
                        cand = self.apply_pred(&cand, p, c.doc);
                    }
                    out.extend(cand);
                }
            }
            if multi || step.axis.is_reverse() {
                sort_dedup(&mut out);
            }
            nodes = out;
        }
        nodes
    }

    unsafe fn apply_pred(&mut self, nodes: &[P], pred: &Expr, doc: *mut x::xmlDoc) -> Vec<P> {
        let size = nodes.len();
        let mut out = Vec::new();
        let positional = is_positional_compiled(pred);
        for (i, &n) in nodes.iter().enumerate() {
            let ctx = Ctx { node: n, pos: i + 1, size, doc };
            let keep = if positional {
                match self.eval(pred, &ctx) {
                    Val::Num(f) => f == (i + 1) as f64,
                    other => to_bool(&other),
                }
            } else {
                self.eval_bool(pred, &ctx)
            };
            if keep {
                out.push(n);
            }
        }
        out
    }

    unsafe fn binop<'a>(&mut self, op: BinOp, a: &'a Expr, b: &'a Expr, c: &Ctx) -> Val<'a> {
        match op {
            BinOp::Or => Val::Bool(self.eval_bool(a, c) || self.eval_bool(b, c)),
            BinOp::And => Val::Bool(self.eval_bool(a, c) && self.eval_bool(b, c)),
            BinOp::Eq | BinOp::Ne => {
                // fast path: @attr = 'literal'
                if let (Expr::Attr(name), Expr::Literal(lit)) | (Expr::Literal(lit), Expr::Attr(name)) = (a, b) {
                    return Val::Bool(match find_attr1(c.node, name) {
                        None => false,
                        Some(at) => (attr_value(at).as_ref() == lit.as_str()) == (op == BinOp::Eq),
                    });
                }
                let l = self.eval(a, c);
                let r = self.eval(b, c);
                Val::Bool(compare_eq(&l, &r, op == BinOp::Eq))
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let l = self.eval(a, c);
                let r = self.eval(b, c);
                Val::Bool(compare_rel(&l, &r, op))
            }
            _ => {
                let l = to_num(&self.eval(a, c));
                let r = to_num(&self.eval(b, c));
                Val::Num(match op {
                    BinOp::Add => l + r,
                    BinOp::Sub => l - r,
                    BinOp::Mul => l * r,
                    BinOp::Div => l / r,
                    BinOp::Mod => l % r,
                    _ => unreachable!(),
                })
            }
        }
    }

    /// string value of an argument (or of the context node)
    unsafe fn arg_str<'a>(&mut self, args: &'a [Expr], i: usize, c: &Ctx) -> Cow<'a, str> {
        match args.get(i) {
            None => string_value(c.node),
            Some(Expr::Attr(name)) => match find_attr1(c.node, name) {
                None => Cow::Borrowed(""),
                Some(a) => attr_value(a),
            },
            Some(Expr::AttrUnion(names)) => match find_attr(c.node, names) {
                None => Cow::Borrowed(""),
                Some(a) => attr_value(a),
            },
            Some(e) => {
                let v = self.eval(e, c);
                to_string_val(v)
            }
        }
    }

    unsafe fn func<'a>(&mut self, name: &str, args: &'a [Expr], c: &Ctx) -> Val<'a> {
        match name {
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            "not" => Val::Bool(!self.eval_bool(&args[0], c)),
            "boolean" => Val::Bool(self.eval_bool(&args[0], c)),
            "position" => Val::Num(c.pos as f64),
            "last" => Val::Num(c.size as f64),
            "count" => match self.eval(&args[0], c) {
                Val::Nodes(n) => Val::Num(n.len() as f64),
                _ => {
                    self.error = Some(Error::xpath("Invalid type"));
                    Val::Num(f64::NAN)
                }
            },
            "string" => {
                let s = self.arg_str(args, 0, c).into_owned();
                Val::Str(Cow::Owned(s))
            }
            "number" => match args.first() {
                None => Val::Num(str_to_num(&string_value(c.node))),
                Some(e) => {
                    let v = self.eval(e, c);
                    Val::Num(to_num(&v))
                }
            },
            "concat" => {
                let mut s = String::new();
                for i in 0..args.len() {
                    s.push_str(&self.arg_str(args, i, c));
                }
                Val::Str(Cow::Owned(s))
            }
            "contains" => {
                let a = self.arg_str(args, 0, c);
                let b = self.arg_str(args, 1, c);
                Val::Bool(a.contains(b.as_ref()))
            }
            "starts-with" => {
                let a = self.arg_str(args, 0, c);
                let b = self.arg_str(args, 1, c);
                Val::Bool(a.starts_with(b.as_ref()))
            }
            "substring-before" => {
                let a = self.arg_str(args, 0, c);
                let b = self.arg_str(args, 1, c);
                Val::Str(Cow::Owned(a.find(b.as_ref()).map(|i| a[..i].to_string()).unwrap_or_default()))
            }
            "substring-after" => {
                let a = self.arg_str(args, 0, c);
                let b = self.arg_str(args, 1, c);
                Val::Str(Cow::Owned(a.find(b.as_ref()).map(|i| a[i + b.len()..].to_string()).unwrap_or_default()))
            }
            "string-length" => {
                let s = self.arg_str(args, 0, c);
                Val::Num(s.chars().count() as f64)
            }
            "normalize-space" => {
                let s = self.arg_str(args, 0, c);
                Val::Str(Cow::Owned(normalize_space(&s)))
            }
            "translate" => {
                let s = self.arg_str(args, 0, c).into_owned();
                let from: Vec<char> = self.arg_str(args, 1, c).chars().collect();
                let to: Vec<char> = self.arg_str(args, 2, c).chars().collect();
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    match from.iter().position(|f| *f == ch) {
                        Some(i) => {
                            if let Some(t) = to.get(i) {
                                out.push(*t);
                            }
                        }
                        None => out.push(ch),
                    }
                }
                Val::Str(Cow::Owned(out))
            }
            "substring" => {
                let s = self.arg_str(args, 0, c).into_owned();
                let start = to_num(&self.eval(&args[1], c));
                let len = if args.len() == 3 { Some(to_num(&self.eval(&args[2], c))) } else { None };
                Val::Str(Cow::Owned(xpath_substring(&s, start, len)))
            }
            "local-name" | "name" => {
                let n = match args.first() {
                    None => Some(c.node),
                    Some(e) => match self.eval(e, c) {
                        Val::Nodes(ns) => ns.first().copied(),
                        _ => {
                            self.error = Some(Error::xpath("Invalid type"));
                            None
                        }
                    },
                };
                Val::Str(Cow::Owned(match n {
                    None => String::new(),
                    Some(n) => match ntype(n) {
                        x::XML_ELEMENT_NODE | x::XML_ATTRIBUTE_NODE | x::XML_PI_NODE => {
                            String::from_utf8_lossy(name_bytes(n)).into_owned()
                        }
                        _ => String::new(),
                    },
                }))
            }
            "re:test" => {
                // dynamic pattern (literal patterns are precompiled into Expr::ReTest)
                let s = self.re_arg(&args[0], c).into_owned();
                let rexp = self.re_arg(&args[1], c).into_owned();
                let flags = if args.len() == 3 { self.re_arg(&args[2], c).into_owned() } else { String::new() };
                match crate::pyre::Regex::cached(&rexp, if flags.contains('i') { crate::pyre::I } else { 0 }) {
                    Ok(re) => Val::Bool(re.is_match(&s)),
                    Err(e) => {
                        self.error = Some(e);
                        Val::Bool(false)
                    }
                }
            }
            _ => {
                self.error = Some(Error::xpath("unsupported function"));
                Val::Bool(false)
            }
        }
    }

    /// lxml _ExsltRegExp._make_string
    unsafe fn re_arg<'a>(&mut self, e: &'a Expr, c: &Ctx) -> Cow<'a, str> {
        match e {
            Expr::Attr(name) => {
                return match find_attr1(c.node, name) {
                    None => Cow::Borrowed(""),
                    Some(a) => attr_value(a),
                }
            }
            Expr::AttrUnion(names) => {
                return match find_attr(c.node, names) {
                    None => Cow::Borrowed(""),
                    Some(a) => attr_value(a),
                }
            }
            _ => {}
        }
        match self.eval(e, c) {
            Val::Nodes(ns) => match ns.first() {
                None => Cow::Borrowed(""),
                Some(&n) => string_value(n),
            },
            Val::Str(s) => s,
            Val::Bool(b) => Cow::Borrowed(if b { "True" } else { "False" }),
            Val::Num(f) => Cow::Owned(crate::pyfmt::float_repr(f)),
        }
    }
}

/// predicates whose value can be a number (position semantics) after compilation
fn is_positional_compiled(e: &Expr) -> bool {
    match e {
        Expr::Attr(_) | Expr::AttrUnion(_) | Expr::SelfName(_) | Expr::ReTest(_, _) | Expr::Contains(_, _) | Expr::Literal(_) => false,
        Expr::Path(_, _) | Expr::Union(_) => false,
        Expr::Bin(op, _, _) => matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod),
        Expr::Neg(_) | Expr::Number(_) => true,
        Expr::Func(n, _) => !matches!(
            n.as_str(),
            "true" | "false" | "not" | "boolean" | "contains" | "starts-with" | "string" | "concat"
                | "substring" | "substring-before" | "substring-after" | "normalize-space" | "translate"
                | "local-name" | "name" | "re:test"
        ),
        Expr::Filter(_, _, _) => true,
    }
}

fn normalize_space(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split([' ', '\t', '\n', '\r']).filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// libxml2 xmlXPathSubstringFunction
fn xpath_substring(s: &str, start: f64, len: Option<f64>) -> String {
    let n = s.chars().count() as f64;
    let round = |v: f64| {
        let r = v.floor();
        if v - r >= 0.5 {
            r + 1.0
        } else {
            r
        }
    };
    let rin = round(start);
    let (i, j);
    if let Some(le) = len {
        let end = rin + round(le);
        i = if rin < 1.0 { 1.0 } else { rin };
        j = if end > n + 1.0 { n + 1.0 } else { end };
        if start.is_nan() || le.is_nan() || !(i < j) {
            return String::new();
        }
    } else {
        if rin.is_nan() {
            return String::new();
        }
        i = if rin < 1.0 { 1.0 } else { rin };
        j = n + 1.0;
        if !(i < j) {
            return String::new();
        }
    }
    let a = (i - 1.0) as usize;
    let b = (j - 1.0) as usize;
    s.chars().skip(a).take(b.saturating_sub(a)).collect()
}

unsafe fn compare_eq(l: &Val, r: &Val, eq: bool) -> bool {
    match (l, r) {
        (Val::Nodes(a), Val::Nodes(b)) => {
            if a.is_empty() || b.is_empty() {
                return false;
            }
            let bs: Vec<Cow<str>> = b.iter().map(|n| string_value(*n)).collect();
            for &na in a {
                let sa = string_value(na);
                for sb in &bs {
                    if (sa.as_ref() == sb.as_ref()) == eq {
                        return true;
                    }
                }
            }
            false
        }
        (Val::Nodes(ns), other) | (other, Val::Nodes(ns)) => match other {
            Val::Bool(b) => (!ns.is_empty() == *b) == eq,
            Val::Num(f) => ns.iter().any(|n| (str_to_num(&string_value(*n)) == *f) == eq),
            Val::Str(s) => ns.iter().any(|n| (string_value(*n).as_ref() == s.as_ref()) == eq),
            Val::Nodes(_) => unreachable!(),
        },
        _ => {
            let res = if matches!(l, Val::Bool(_)) || matches!(r, Val::Bool(_)) {
                to_bool(l) == to_bool(r)
            } else if matches!(l, Val::Num(_)) || matches!(r, Val::Num(_)) {
                to_num(l) == to_num(r)
            } else {
                to_string_val(l.clone()) == to_string_val(r.clone())
            };
            res == eq
        }
    }
}

unsafe fn compare_rel(l: &Val, r: &Val, op: BinOp) -> bool {
    let cmp = |a: f64, b: f64| match op {
        BinOp::Lt => a < b,
        BinOp::Le => a <= b,
        BinOp::Gt => a > b,
        BinOp::Ge => a >= b,
        _ => false,
    };
    let nums = |v: &Val| -> Vec<f64> {
        match v {
            Val::Nodes(ns) => ns.iter().map(|n| str_to_num(&string_value(*n))).collect(),
            other => vec![to_num(other)],
        }
    };
    let a = nums(l);
    let b = nums(r);
    a.iter().any(|x| b.iter().any(|y| cmp(*x, *y)))
}

/// Evaluate a compiled expression with `node` as context (XPath ctxt->doc = node.doc).
pub fn evaluate(c: &Compiled, node: Node) -> Result<crate::xpath::XValue> {
    use crate::xpath::{XItem, XValue};
    unsafe {
        let mut ev = Eval { error: None };
        let ctx = Ctx { node: node.ptr(), pos: 1, size: 1, doc: node.doc_ptr() };
        let v = ev.eval(&c.expr, &ctx);
        if let Some(e) = ev.error {
            return Err(e);
        }
        Ok(match v {
            Val::Bool(b) => XValue::Bool(b),
            Val::Num(f) => XValue::Number(f),
            Val::Str(s) => XValue::Str(s.into_owned()),
            Val::Nodes(mut ns) => {
                sort_dedup(&mut ns);
                let mut out = Vec::with_capacity(ns.len());
                for n in ns {
                    let t = ntype(n);
                    if t == x::XML_ELEMENT_NODE || t == x::XML_COMMENT_NODE || t == x::XML_PI_NODE || t == x::XML_ENTITY_REF_NODE
                    {
                        out.push(XItem::Node(Node::from_ptr(n).unwrap()));
                    } else if t == x::XML_TEXT_NODE || t == x::XML_CDATA_SECTION_NODE || t == x::XML_ATTRIBUTE_NODE {
                        out.push(XItem::Str(string_value(n).into_owned()));
                    } else if t == x::XML_DOCUMENT_NODE || t == x::XML_HTML_DOCUMENT_NODE {
                        if let Some(r) = Node::from_ptr(x::xmlDocGetRootElement(n as *mut x::xmlDoc)) {
                            out.push(XItem::Node(r));
                        }
                    }
                }
                XValue::NodeSet(out)
            }
        })
    }
}

/// Fast boolean evaluation (`bool(xpath(node))`)
pub fn evaluate_bool(c: &Compiled, node: Node) -> Result<bool> {
    unsafe {
        let mut ev = Eval { error: None };
        let ctx = Ctx { node: node.ptr(), pos: 1, size: 1, doc: node.doc_ptr() };
        let b = ev.eval_bool(&c.expr, &ctx);
        if let Some(e) = ev.error {
            return Err(e);
        }
        Ok(b)
    }
}
