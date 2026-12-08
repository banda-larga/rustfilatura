//! Port of trafilatura/json_metadata.py

use crate::errors::Result;
use crate::htmlentities::unescape;
use crate::json::{self, is_surrogate_char, JsonValue};
use crate::lazy_re;
use crate::metadata::{MetaDoc, TitleVal};
use crate::pystr;
use crate::utils::{language_code, trim, HTML_STRIP_TAGS};
use indexmap::IndexMap;

const JSON_ARTICLE_SCHEMA: &[&str] = &[
    "advertisercontentarticle", "analysisnewsarticle", "article", "askpublicnewsarticle", "backgroundnewsarticle",
    "blogposting", "discussionforumposting", "medicalscholarlyarticle", "newsarticle", "opinionnewsarticle", "report",
    "reportagenewsarticle", "reviewnewsarticle", "satiricalarticle", "scholarlyarticle", "socialmediaposting",
    "liveblogposting", "techarticle",
];
const JSON_OGTYPE_SCHEMA: &[&str] = &[
    "aboutpage", "checkoutpage", "collectionpage", "contactpage", "faqpage", "itempage", "medicalwebpage",
    "profilepage", "qapage", "realestatelisting", "searchresultspage", "webpage", "website", "article",
    "advertisercontentarticle", "newsarticle", "analysisnewsarticle", "askpublicnewsarticle",
    "backgroundnewsarticle", "opinionnewsarticle", "reportagenewsarticle", "reviewnewsarticle", "report",
    "satiricalarticle", "scholarlyarticle", "medicalscholarlyarticle", "socialmediaposting", "blogposting",
    "liveblogposting", "discussionforumposting", "techarticle", "blog", "jobposting",
];
const JSON_PUBLISHER_SCHEMA: &[&str] = &[
    "educationalorganization", "governmentorganization", "newsmediaorganization", "ngo", "organization",
    "researchorganization", "webpage", "website",
];

fn in_schema_types(t: &str) -> bool {
    JSON_OGTYPE_SCHEMA.contains(&t) || JSON_PUBLISHER_SCHEMA.contains(&t) || t == "person"
}

lazy_re!(
    JSON_AUTHOR_1,
    r#""author":[^}[]+?"name?\\?": ?\\?"([^"\\]+)|"author"[^}[]+?"names?".+?"([^"]+)"#,
    crate::pyre::S
);
lazy_re!(JSON_AUTHOR_2, r#""[Pp]erson"[^}]+?"names?".+?"([^"]+)"#, crate::pyre::S);
lazy_re!(
    JSON_AUTHOR_REMOVE,
    r#",?(?:"\w+":?[:|,\[])?{?"@type":"(?:[Ii]mageObject|[Oo]rganization|[Ww]eb[Pp]age)",[^}[]+}[\]|}]?"#
);
lazy_re!(JSON_PUBLISHER, r#""publisher":[^}]+?"name?\\?": ?\\?"([^"\\]+)"#, crate::pyre::S);
lazy_re!(JSON_TYPE, r#""@type"\s*:\s*(?:"([^"]*)"|\[([^\]]*)\])"#);
lazy_re!(JSON_CATEGORY, r#""articleSection"\s*:\s*(?:"([^"\\]+)|\[([^\]]*)\])"#);
lazy_re!(JSON_STRING, r#""([^"\\]+)""#);
lazy_re!(JSON_SCHEMA_ORG, r"^https?://(?:www\.)?schema\.org", crate::pyre::I);
lazy_re!(JSON_UNICODE_REPLACE, r"\\u([0-9a-fA-F]{4})");
lazy_re!(JSON_NAME, r#""@type":"[Aa]rticle", ?"name": ?"([^"\\]+)"#, crate::pyre::S);
lazy_re!(JSON_HEADLINE, r#""headline": ?"([^"\\]+)"#, crate::pyre::S);
const AUTHOR_ATTRS: [&str; 3] = ["givenName", "additionalName", "familyName"];
const MAX_KEYWORDS: usize = 50;

lazy_re!(
    AUTHOR_PREFIX,
    r"^(?:(?:[\wäöüß]+\s+){0,4}?by(?:\s+|$)|([a-zäöüß]+(ed|t))? ?(written by|words by|words|by|von|from|por|par|door) )",
    crate::pyre::I
);
lazy_re!(AUTHOR_REMOVE_NUMBERS, r"(?:\b\d.|\d+\s).*$");
lazy_re!(AUTHOR_TWITTER, r"@[\w]+");
lazy_re!(AUTHOR_REPLACE_JOIN, r"[._+]");
lazy_re!(AUTHOR_REMOVE_NICKNAME, r#"["‘({\[’'][^"]+?[‘’"')\]}]"#);
lazy_re!(AUTHOR_REMOVE_SPECIAL, r"[^\w]+$|[:()?*$#!%/<>{}~¿]");
lazy_re!(
    AUTHOR_REMOVE_PREPOSITION,
    r"\b\s+(am|on|for|at|in|to|from|of|via|with|—|-|–)\s+(.*)",
    crate::pyre::I
);
lazy_re!(AUTHOR_EMAIL, r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b");
lazy_re!(AUTHOR_SPLIT, r"/|;|,|\||&|(?:^|\W)[ua]nd(?:$|\W)", crate::pyre::I);
lazy_re!(
    AUTHOR_DATELINE,
    r"\s+(?:in|reporting\s+from)\s+[A-ZÀ-Þ][^,;|/&]*?(?:,\s*[A-ZÀ-Þ][^\s,;|/&]*)?(?=\s+(?:and|with)\s+|\s*[,;|/&]|$)"
);
lazy_re!(
    AUTHOR_EMOJI_REMOVE,
    "[\u{2700}-\u{27be}\u{1f600}-\u{1f64f}\u{2600}-\u{26ff}\u{1f300}-\u{1f5ff}\u{1f900}-\u{1f9ff}\u{1fa70}-\u{1faff}\u{1f680}-\u{1f6ff}]+"
);

/// is_plausible_sitename(metadata, candidate, content_type)
pub fn is_plausible_sitename(metadata: &MetaDoc, candidate: Option<&str>, content_type: Option<&str>) -> bool {
    if let Some(c) = candidate.filter(|c| !c.is_empty()) {
        match metadata.sitename.as_deref().filter(|s| !s.is_empty()) {
            None => return true,
            Some(s) => {
                if pystr::len(s) < pystr::len(c) && content_type != Some("webpage") {
                    return true;
                }
                if s.starts_with("http") && !c.starts_with("http") {
                    return true;
                }
            }
        }
    }
    false
}

fn json_str(v: Option<&JsonValue>) -> Option<&str> {
    v.and_then(|x| x.as_str())
}

fn json_author_name(author: &JsonValue) -> Option<String> {
    if let JsonValue::Str(s) = author {
        return Some(s.clone());
    }
    let d = author.as_dict()?;
    if let Some(t) = d.get("@type") {
        let kinds: Vec<String> = t.as_list_items().into_iter().filter_map(|x| x.as_str()).map(pystr::lower).collect();
        if !kinds.iter().any(|k| k == "person") {
            return None;
        }
    }
    let name = d.get("name");
    match name {
        Some(JsonValue::List(l)) => {
            let parts: Vec<&str> = l.iter().filter_map(|n| n.as_str()).collect();
            Some(pystr::strip_chars(&parts.join("; "), "; ").to_string())
        }
        Some(JsonValue::Dict(nd)) => nd.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()),
        Some(JsonValue::Str(s)) => Some(s.clone()),
        Some(_) => None,
        None => {
            if d.contains_key("givenName") && d.contains_key("familyName") {
                let parts: Vec<&str> = AUTHOR_ATTRS.iter().filter_map(|x| d.get(*x).and_then(|v| v.as_str())).collect();
                Some(parts.join(" "))
            } else {
                None
            }
        }
    }
}

fn json_keywords(value: &JsonValue) -> Vec<String> {
    let items: Vec<String> = match value {
        JsonValue::Str(s) => s.split(',').map(|x| x.to_string()).collect(),
        v => v.as_list_items().into_iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect(),
    };
    let keywords: Vec<String> = items
        .iter()
        .map(|i| pystr::strip(i).to_string())
        .filter(|kw| !kw.is_empty() && !kw.starts_with("http://") && !kw.starts_with("https://"))
        .collect();
    if keywords.len() <= MAX_KEYWORDS {
        keywords
    } else {
        vec![]
    }
}

/// Python `a or b or c` on JSON values
fn json_or<'a>(vals: &[Option<&'a JsonValue>]) -> Option<&'a JsonValue> {
    let mut last = None;
    for v in vals {
        last = *v;
        if let Some(x) = v {
            if x.truthy() {
                return Some(x);
            }
        }
    }
    last
}

/// process_parent(parent, metadata, backup_sitename)
pub fn process_parent(parent: &[JsonValue], metadata: &mut MetaDoc, backup_sitename: Option<&str>) -> Result<()> {
    let mut webpage_name: Option<String> = None;
    for content in parent {
        let c = match content.as_dict() {
            None => continue,
            Some(d) => d,
        };
        if let Some(JsonValue::Dict(publisher)) = c.get("publisher") {
            let name = json_str(publisher.get("name"));
            if is_plausible_sitename(metadata, name, None) {
                metadata.sitename = name.map(|s| s.to_string());
            }
        }
        if metadata.language.as_deref().map_or(true, |s| s.is_empty()) {
            metadata.language = language_code(json_str(c.get("inLanguage")));
        }
        let t = match c.get("@type") {
            None => continue,
            Some(t) if !t.truthy() => continue,
            Some(t) => t,
        };
        let content_types = t.as_list_items();
        let default = content_types[0].py_str();
        let content_type = pystr::lower(
            content_types
                .iter()
                .filter_map(|x| x.as_str())
                .find(|s| in_schema_types(&pystr::lower(s)))
                .unwrap_or(&default),
        );
        if JSON_OGTYPE_SCHEMA.contains(&content_type.as_str()) && metadata.pagetype.as_deref().map_or(true, |s| s.is_empty()) {
            metadata.pagetype = Some(content_type.clone());
        }
        if JSON_PUBLISHER_SCHEMA.contains(&content_type.as_str()) {
            let candidate = json_or(&[c.get("name"), c.get("legalName"), c.get("alternateName")]);
            if content_type == "webpage" {
                if webpage_name.as_deref().map_or(true, |s| s.is_empty()) {
                    if let Some(JsonValue::Str(s)) = candidate {
                        webpage_name = Some(s.clone());
                    }
                }
            } else {
                let cs = candidate.and_then(|x| x.as_str());
                if is_plausible_sitename(metadata, cs, Some(&content_type)) {
                    metadata.sitename = cs.map(|s| s.to_string());
                }
            }
        } else if content_type == "person" {
            if let Some(JsonValue::Str(n)) = c.get("name") {
                if !n.starts_with("http") {
                    metadata.author = normalize_authors(metadata.author.as_deref(), n);
                }
            }
        } else if JSON_ARTICLE_SCHEMA.contains(&content_type.as_str()) {
            let mut authors: Option<JsonValue> = c.get("author").cloned();
            if let Some(JsonValue::Str(s)) = &authors {
                if let Ok(v) = json::loads(s, true) {
                    authors = Some(v);
                }
            }
            let authors = authors.unwrap_or(JsonValue::Null);
            for author in authors.as_list_items() {
                if let Some(name) = json_author_name(author) {
                    metadata.author = normalize_authors(metadata.author.as_deref(), &name);
                }
            }
            if metadata.categories.as_ref().map_or(true, |v| v.is_empty()) && c.contains_key("articleSection") {
                let sections = c["articleSection"].as_list_items();
                metadata.categories = Some(
                    sections.into_iter().filter_map(|s| s.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect(),
                );
            }
            if metadata.tags.as_ref().map_or(true, |v| v.is_empty()) && c.contains_key("keywords") {
                metadata.tags = Some(json_keywords(&c["keywords"]));
            }
            if !metadata.title.truthy() {
                if c.contains_key("name") && content_type == "article" {
                    metadata.title = TitleVal::from_json(&c["name"]);
                } else if c.contains_key("headline") {
                    metadata.title = TitleVal::from_json(&c["headline"]);
                }
            }
        }
    }
    if backup_sitename.map_or(true, |s| s.is_empty()) && is_plausible_sitename(metadata, webpage_name.as_deref(), Some("webpage")) {
        metadata.sitename = webpage_name;
    }
    Ok(())
}

/// is_schema_org_context(context)
pub fn is_schema_org_context(context: Option<&JsonValue>) -> bool {
    match context {
        Some(JsonValue::Str(s)) => JSON_SCHEMA_ORG.matches_at_start(s),
        Some(JsonValue::Dict(d)) => is_schema_org_context(d.get("@vocab")),
        Some(JsonValue::List(l)) => l.iter().any(|x| is_schema_org_context(Some(x))),
        _ => false,
    }
}

fn extract_json_image(value: Option<&JsonValue>, references: &IndexMap<String, JsonValue>) -> Option<String> {
    let value = value.cloned().unwrap_or(JsonValue::Null);
    for item in value.as_list_items() {
        let mut item: JsonValue = item.clone();
        if let JsonValue::Dict(d) = &item {
            let reference = d.get("@id").and_then(|r| r.as_str()).map(|s| s.to_string());
            let has_url = d.get("url").map_or(false, |v| v.truthy());
            let has_curl = d.get("contentUrl").map_or(false, |v| v.truthy());
            if !has_url && !has_curl {
                if let Some(r) = reference {
                    if let Some(node) = references.get(&r) {
                        item = node.clone();
                    }
                }
            }
            let d = item.as_dict().unwrap();
            item = json_or(&[d.get("url"), d.get("contentUrl")]).cloned().unwrap_or(JsonValue::Null);
        }
        if let JsonValue::Str(s) = &item {
            let st = pystr::strip(s);
            if !st.is_empty() {
                return Some(st.to_string());
            }
        }
    }
    None
}

/// extract_json(schema, metadata, backup_sitename)
pub fn extract_json(schema: &JsonValue, metadata: &mut MetaDoc, backup_sitename: Option<&str>) -> Result<()> {
    let mut parents: Vec<JsonValue> = Vec::new();
    for parent in schema.as_list_items() {
        let d = match parent.as_dict() {
            None => continue,
            Some(d) => d,
        };
        if is_schema_org_context(d.get("@context")) {
            if d.contains_key("@graph") {
                parents.extend(d["@graph"].as_list_items().into_iter().cloned());
            } else if d.get("@type").and_then(|t| t.as_str()).map_or(false, |t| pystr::lower(t).contains("liveblogposting"))
                && d.contains_key("liveBlogUpdate")
            {
                parents.extend(d["liveBlogUpdate"].as_list_items().into_iter().cloned());
            } else {
                parents.push(parent.clone());
            }
        }
    }
    if metadata.image.as_deref().map_or(true, |s| s.is_empty()) {
        let mut references: IndexMap<String, JsonValue> = IndexMap::new();
        for node in &parents {
            if let Some(d) = node.as_dict() {
                if let Some(JsonValue::Str(id)) = d.get("@id") {
                    references.insert(id.clone(), node.clone());
                }
            }
        }
        for node in &parents {
            let d = match node.as_dict() {
                None => continue,
                Some(d) => d,
            };
            let kinds: Vec<String> = d
                .get("@type")
                .map(|t| t.as_list_items().into_iter().filter_map(|k| k.as_str()).map(pystr::lower).collect())
                .unwrap_or_default();
            if kinds.iter().any(|k| JSON_ARTICLE_SCHEMA.contains(&k.as_str())) {
                metadata.image = extract_json_image(d.get("image"), &references);
                if metadata.image.as_deref().map_or(false, |s| !s.is_empty()) {
                    break;
                }
            }
        }
    }
    process_parent(&parents, metadata, backup_sitename)
}

fn extract_json_author(elemtext: &str, re: &crate::pyre::Regex) -> Option<String> {
    let mut authors: Option<String> = None;
    let mut text = elemtext.to_string();
    loop {
        let m = match re.search(&text) {
            None => break,
            Some(m) => m,
        };
        let name = m.groups().into_iter().flatten().find(|g| !g.is_empty()).map(|s| s.to_string());
        let name = match name {
            Some(n) if n.contains(' ') => n,
            _ => break,
        };
        authors = normalize_authors(authors.as_deref(), &name);
        text = re.sub("", &text, 1);
    }
    authors.filter(|a| !a.is_empty())
}

/// extract_json_parse_error(elem, metadata)
pub fn extract_json_parse_error(elem: &str, metadata: &mut MetaDoc) {
    let element_text_author = JSON_AUTHOR_REMOVE.sub("", elem, 0);
    let author = extract_json_author(&element_text_author, &JSON_AUTHOR_1)
        .or_else(|| extract_json_author(&element_text_author, &JSON_AUTHOR_2));
    if let Some(a) = author {
        metadata.author = Some(a);
    }
    if let Some(m) = JSON_TYPE.search(elem) {
        let values: Vec<String> = match m.group(1) {
            Some(v) => vec![v.to_string()],
            None => JSON_STRING.findall_str(m.group(2).unwrap_or("")).into_iter().map(|s| s.to_string()).collect(),
        };
        for value in values {
            let candidate = normalize_json(&pystr::lower(&value));
            if JSON_OGTYPE_SCHEMA.contains(&candidate.as_str()) {
                metadata.pagetype = Some(candidate);
                break;
            }
        }
    }
    if elem.contains("\"publisher\"") {
        if let Some(m) = JSON_PUBLISHER.search(elem) {
            let g = m.group(1).unwrap();
            if !g.contains(',') {
                let candidate = normalize_json(g);
                if is_plausible_sitename(metadata, Some(&candidate), None) {
                    metadata.sitename = Some(candidate);
                }
            }
        }
    }
    if let Some(m) = JSON_CATEGORY.search(elem) {
        let categories: Vec<String> = match m.group(1).filter(|s| !s.is_empty()) {
            Some(v) => vec![v.to_string()],
            None => JSON_STRING.findall_str(m.group(2).unwrap_or("")).into_iter().map(|s| s.to_string()).collect(),
        };
        if !categories.is_empty() {
            metadata.categories = Some(categories.iter().map(|c| normalize_json(c)).collect());
        }
    }
    for (key, re) in [("\"name\"", &*JSON_NAME), ("\"headline\"", &*JSON_HEADLINE)] {
        if elem.contains(key) && !metadata.title.truthy() {
            if let Some(m) = re.search(elem) {
                metadata.title = TitleVal::Str(normalize_json(m.group(1).unwrap()));
                break;
            }
        }
    }
}

/// unescape_json_string(string)
pub fn unescape_json_string(s: &str) -> String {
    let filtered: String = s.chars().filter(|c| !is_surrogate_char(*c)).collect();
    unescape(&filtered)
}

/// normalize_json(string)
pub fn normalize_json(s: &str) -> String {
    let mut s = s.to_string();
    if s.contains('\\') {
        s = s.replace("\\n", "").replace("\\r", "").replace("\\t", "");
        s = JSON_UNICODE_REPLACE.sub_fn(&s, 0, |m| {
            let v = u32::from_str_radix(m.group(1).unwrap(), 16).unwrap();
            match char::from_u32(v) {
                Some(c) => c.to_string(),
                None => json::surrogate_char(v).to_string(),
            }
        });
        s = unescape_json_string(&s);
    }
    trim(&HTML_STRIP_TAGS.sub("", &s, 0))
}

/// normalize_json_values(value)
pub fn normalize_json_values(value: JsonValue) -> JsonValue {
    match value {
        JsonValue::Str(s) => JsonValue::Str(trim(&unescape_json_string(&HTML_STRIP_TAGS.sub("", &s, 0)))),
        JsonValue::List(l) => JsonValue::List(l.into_iter().map(normalize_json_values).collect()),
        JsonValue::Dict(d) => JsonValue::Dict(d.into_iter().map(|(k, v)| (k, normalize_json_values(v))).collect()),
        v => v,
    }
}

/// bytes.decode("unicode_escape") applied to str.encode() (UTF-8 bytes read as Latin-1)
fn unicode_escape_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    let hex = |slice: &[u8]| -> Option<u32> {
        let st = std::str::from_utf8(slice).ok()?;
        if !st.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(st, 16).ok()
    };
    while i < b.len() {
        let c = b[i];
        if c != b'\\' {
            out.push(c as char);
            i += 1;
            continue;
        }
        i += 1;
        if i >= b.len() {
            return None; // "\\ at end of string"
        }
        let e = b[i];
        i += 1;
        match e {
            b'\n' => {}
            b'\\' => out.push('\\'),
            b'\'' => out.push('\''),
            b'"' => out.push('"'),
            b'b' => out.push('\x08'),
            b'f' => out.push('\x0c'),
            b't' => out.push('\t'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b'v' => out.push('\x0b'),
            b'a' => out.push('\x07'),
            b'0'..=b'7' => {
                let mut v = (e - b'0') as u32;
                let mut k = 0;
                while k < 2 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + (b[i] - b'0') as u32;
                    i += 1;
                    k += 1;
                }
                out.push(char::from_u32(v).unwrap());
            }
            b'x' | b'u' | b'U' => {
                let n = match e {
                    b'x' => 2,
                    b'u' => 4,
                    _ => 8,
                };
                if i + n > b.len() {
                    return None;
                }
                let v = hex(&b[i..i + n])?;
                i += n;
                if v > 0x10FFFF {
                    return None;
                }
                match char::from_u32(v) {
                    Some(ch) => out.push(ch),
                    None => out.push(json::surrogate_char(v)),
                }
            }
            b'N' => return None, // \N{name}: named escapes not supported (treated as decode error)
            other => {
                out.push('\\');
                out.push(other as char);
            }
        }
    }
    Some(out)
}

/// normalize_authors(current_authors, author_string)
pub fn normalize_authors(current_authors: Option<&str>, author_string: &str) -> Option<String> {
    let low = pystr::lower(author_string);
    if low.starts_with("http") || low.starts_with("www.") {
        return current_authors.map(|s| s.to_string());
    }
    let mut new_authors: Vec<String> = match current_authors {
        Some(c) => c.split("; ").map(|s| s.to_string()).collect(),
        None => vec![],
    };
    let mut author_string = author_string.to_string();
    if author_string.contains("\\u") {
        if let Some(d) = unicode_escape_decode(&author_string) {
            author_string = d;
        }
    }
    if author_string.contains("&#") || author_string.contains("&amp;") {
        author_string = unescape(&author_string);
    }
    author_string = AUTHOR_EMAIL.sub("", &HTML_STRIP_TAGS.sub("", &author_string, 0), 0);
    author_string = AUTHOR_DATELINE.sub("", &author_string, 0);
    for part in AUTHOR_SPLIT.split_str(&author_string) {
        let mut author = trim(part);
        author = AUTHOR_EMOJI_REMOVE.sub("", &author, 0);
        author = AUTHOR_TWITTER.sub("", &author, 0);
        author = trim(&AUTHOR_REPLACE_JOIN.sub(" ", &author, 0));
        author = AUTHOR_REMOVE_NICKNAME.sub("", &author, 0);
        author = AUTHOR_REMOVE_SPECIAL.sub("", &author, 0);
        author = AUTHOR_PREFIX.sub("", &author, 0);
        author = AUTHOR_REMOVE_NUMBERS.sub("", &author, 0);
        author = AUTHOR_REMOVE_PREPOSITION.sub("", &author, 0);
        if author.is_empty() || (pystr::len(&author) >= 50 && !author.contains(' ') && !author.contains('-')) {
            continue;
        }
        let first: String = author.chars().next().unwrap().to_string();
        if !pystr::isupper(&first) {
            author = pystr::title(&author);
        }
        if !new_authors.contains(&author) {
            new_authors.push(author);
        }
    }
    let filtered: Vec<String> = new_authors
        .iter()
        .filter(|n| !new_authors.iter().any(|m| n != &m && m.contains(n.as_str())))
        .cloned()
        .collect();
    if filtered.is_empty() {
        return current_authors.map(|s| s.to_string());
    }
    Some(pystr::strip_chars(&filtered.join("; "), "; ").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authors() {
        assert_eq!(normalize_authors(None, "IWB").as_deref(), Some("IWB"));
        assert_eq!(normalize_authors(None, "DT").as_deref(), Some("DT"));
    }
}
