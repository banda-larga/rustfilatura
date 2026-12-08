//! Port of trafilatura/main_extractor.py

use crate::dom::{element, strip_elements, strip_tags, sub_element, Node, Tags};
use crate::errors::Result;
use crate::htmlprocessing::{delete_by_link_density, handle_textnode, link_density_test_tables, process_node, prune_unwanted_nodes};
use crate::lazy_re;
use crate::pystr;
use crate::settings::{
    Extractor, Focus, DEDUPE_SCAN_CAP, INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE, MIN_DUPLICATE_LENGTH,
    TAG_CATALOG,
};
use crate::utils::{image_src, sanitize_tree, text_chars_test, trim, trim_owned, FORMATTING_PROTECTED, SPACING_PROTECTED};
use crate::xmlout::{delete_element, separates_inline, strip_block_whitespace};
use crate::xpaths_gen as xp;
use std::collections::HashSet;

const TABLE_ELEMS: &[&str] = &["td", "th"];
const KEEP_ATTRS: &[&str] = &["rend", "role", "target", "src", "alt", "title"];
const CODES_QUOTES: &[&str] = &["code", "quote"];
lazy_re!(CODE_LANGUAGE, r"[\w+#.-]+");
const REBUILT_BLOCKS: &[&str] = &["code", "quote", "list", "table"];
const NOT_AT_THE_END: &[&str] = &["head", "ref"];
pub const DEFERRED_ATTR: &str = "deferred";

fn quote_tags() -> TagSet {
    let mut s: TagSet = TAG_CATALOG.iter().map(|s| s.to_string()).collect();
    s.insert("ref".into());
    s.insert("graphic".into());
    s
}

pub type TagSet = std::collections::BTreeSet<String>;

/// _elem_text(element)
pub fn elem_text(element: Node) -> String {
    trim_owned(element.itertext_concat())
}

fn wraps_inline(element: Node) -> bool {
    element.len() > 0 && (element.has_tag("ref") || element.children().iter().any(|c| INLINE_CARRIED.contains(&c.tag())))
}

/// handle_titles(element, options)
fn handle_titles(element: Node, options: &Extractor) -> Result<Option<Node>> {
    let title = if element.len() == 0 {
        process_node(element, options)?
    } else {
        let title = element.deepcopy();
        strip_elements(title, Tags::Names(&["done"]), true);
        let mut it = element.iter_descendants(Tags::Elements);
        while let Some(child) = it.next() {
            child.set_tag("done")?;
        }
        let mut it = title.iter(Tags::Names(&["graphic"]));
        while let Some(graphic) = it.next() {
            if let Some(image) = handle_image(graphic, Some(options))? {
                graphic.attrib_clear();
                graphic.attrib_update(&image.attrib_items())?;
            }
        }
        Some(title)
    };
    Ok(if is_text_element(title) { title } else { None })
}

/// handle_formatting(element, options)
fn handle_formatting(element: Node, options: &Extractor) -> Result<Option<Node>> {
    let formatting = match process_node(element, options)? {
        None => return Ok(None),
        Some(f) => f,
    };
    if let Some(parent) = element.parent() {
        if FORMATTING_PROTECTED.contains(&parent.tag()) {
            return Ok(Some(formatting));
        }
    }
    let wrapper = element_p()?;
    wrapper.append(formatting)?;
    Ok(Some(wrapper))
}

fn element_p() -> Result<Node> {
    element("p")
}

/// process_nested_elements(child, new_child_elem, options)
fn process_nested_elements(child: Node, new_child_elem: Node, options: &Extractor) -> Result<()> {
    new_child_elem.set_text(child.text().as_deref())?;
    let qt = quote_tags();
    let mut it = child.iter_descendants(Tags::Elements);
    while let Some(subelem) = it.next() {
        if subelem.has_tag("list") {
            let r = handle_lists(subelem, options)?;
            append_block(new_child_elem, r, subelem)?;
        } else if subelem.has_tag("p") && subelem.len() > 0 {
            let r = handle_paragraphs(subelem, &qt, options)?;
            append_block(new_child_elem, r, subelem)?;
        } else if subelem.has_tag("graphic") {
            let r = handle_image(subelem, Some(options))?;
            append_block(new_child_elem, r, subelem)?;
        } else if INLINE_CARRIED.contains(&subelem.tag()) {
            define_newelem(Some(subelem), new_child_elem, true)?;
        } else {
            if subelem.len() > 0 && text_chars_test(subelem.tail().as_deref()) {
                let last = subelem.child(-1).unwrap();
                let v = format!("{}{}", last.tail().unwrap_or_default(), subelem.tail().unwrap_or_default());
                last.set_tail(Some(&v))?;
                subelem.set_tail(None)?;
            }
            let processed = handle_textnode(subelem, options, false, false)?;
            define_newelem(processed, new_child_elem, false)?;
        }
        subelem.set_tag("done")?;
    }
    Ok(())
}

/// _append_block(parent, processed, source)
fn append_block(parent: Node, processed: Option<Node>, source: Node) -> Result<()> {
    if let Some(p) = processed {
        p.set_tail(source.tail().as_deref())?;
        parent.append(p)?;
        return Ok(());
    }
    if let Some(stail) = source.tail() {
        if !stail.is_empty() && text_chars_test(Some(&stail)) {
            let last = if parent.len() > 0 { parent.child(-1) } else { None };
            let before = match last {
                None => parent.text(),
                Some(l) => l.tail(),
            }
            .unwrap_or_default();
            let mut tail = stail.clone();
            let before_last_space = before.chars().last().map_or(false, pystr::is_space);
            if !source.has_tag("graphic")
                && (!before.is_empty() || last.is_some())
                && !before_last_space
                && !pystr::is_space(tail.chars().next().unwrap())
            {
                tail = format!(" {}", tail);
            }
            match last {
                None => parent.set_text(Some(&(before + &tail)))?,
                Some(l) => l.set_tail(Some(&(before + &tail)))?,
            }
        }
    }
    Ok(())
}

fn update_elem_rendition(elem: Node, new_elem: Node) -> Result<()> {
    if let Some(r) = elem.get("rend").filter(|r| !r.is_empty()) {
        new_elem.set("rend", &r)?;
    }
    Ok(())
}

/// is_text_element(elem)
fn is_text_element(elem: Option<Node>) -> bool {
    match elem {
        None => false,
        Some(e) => text_chars_test(Some(&e.itertext_concat())),
    }
}

fn copy_attrs(source: Node, target: Node) -> Result<()> {
    for (k, v) in source.attrib_items() {
        if KEEP_ATTRS.contains(&k.as_str()) {
            target.set(&k, &v)?;
        }
    }
    Ok(())
}

/// define_newelem(processed_elem, orig_elem, keep_children)
fn define_newelem(processed_elem: Option<Node>, orig_elem: Node, keep_children: bool) -> Result<()> {
    if let Some(pe) = processed_elem {
        let tag = pe.tag().to_string();
        let childelem = sub_element(orig_elem, &tag)?;
        let (t, tl) = (pe.text(), pe.tail());
        childelem.set_text(t.as_deref())?;
        childelem.set_tail(tl.as_deref())?;
        copy_attrs(pe, childelem)?;
        if keep_children {
            let mut it = pe.iter_children(Tags::Any, false);
            while let Some(sub) = it.next() {
                if INLINE_CARRIED.contains(&sub.tag()) || sub.has_tag("lb") {
                    define_newelem(Some(sub), childelem, true)?;
                    let mut it2 = sub.iter(Tags::Elements);
                    while let Some(carried) = it2.next() {
                        carried.set_tag("done")?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// handle_lists(element, options)
fn handle_lists(element: Node, options: &Extractor) -> Result<Option<Node>> {
    let etag = element.tag().to_string();
    let processed_element = crate::dom::element(&etag)?;
    if text_chars_test(element.text().as_deref()) {
        let new_child_elem = sub_element(processed_element, "item")?;
        new_child_elem.set_text(element.text().as_deref())?;
    }
    let mut it = element.iter_descendants(Tags::Names(&["item"]));
    while let Some(child) = it.next() {
        if child.has_tag("done") {
            continue;
        }
        let new_child_elem = crate::dom::element("item")?;
        if child.len() == 0 {
            if let Some(pc) = process_node(child, options)? {
                let parts: Vec<String> = [pc.text(), pc.tail()].into_iter().flatten().filter(|s| !s.is_empty()).collect();
                new_child_elem.set_text(Some(&parts.join(" ")))?;
            }
        } else {
            process_nested_elements(child, new_child_elem, options)?;
            let ctail = child.tail();
            if text_chars_test(ctail.as_deref()) && new_child_elem.len() > 0 {
                let last = new_child_elem.child(-1).unwrap();
                let lt = last.tail();
                let v = if text_chars_test(lt.as_deref()) {
                    format!("{} {}", lt.unwrap(), ctail.unwrap())
                } else {
                    ctail.unwrap()
                };
                last.set_tail(Some(&v))?;
            }
        }
        if is_text_element(Some(new_child_elem)) || new_child_elem.iter(Tags::Names(&["graphic"])).next().is_some() {
            update_elem_rendition(child, new_child_elem)?;
            processed_element.append(new_child_elem)?;
        }
        child.set_tag("done")?;
    }
    element.set_tag("done")?;
    if is_text_element(Some(processed_element)) {
        update_elem_rendition(element, processed_element)?;
        return Ok(Some(processed_element));
    }
    Ok(None)
}

/// is_code_block_element(element)
fn is_code_block_element(element: Node) -> bool {
    if element.get("lang").map_or(false, |l| !l.is_empty()) || element.has_tag("code") {
        return true;
    }
    if let Some(parent) = element.parent() {
        let class = parent.get("class").unwrap_or_default();
        if class.contains("highlight") || class.contains("codehilite") {
            return true;
        }
    }
    match element.find("code") {
        Some(code) => {
            element.len() == 1
                && pystr::strip(&element.text().unwrap_or_default()).is_empty()
                && pystr::strip(&code.tail().unwrap_or_default()).is_empty()
        }
        None => false,
    }
}

/// code_block_language(element)
fn code_block_language(element: Node) -> Option<String> {
    let candidates: Vec<Node> = [Some(element), element.find(".//code")].into_iter().flatten().collect();
    let mut hints: Vec<String> = Vec::new();
    for c in &candidates {
        let class = c.get("class").unwrap_or_default();
        for token in pystr::split_ws(&class) {
            if let Some(rest) = token.strip_prefix("language-") {
                hints.push(rest.to_string());
            }
        }
    }
    for c in &candidates {
        hints.push(c.get("lang").unwrap_or_default());
    }
    hints.into_iter().find(|h| CODE_LANGUAGE.fullmatch(h).is_some())
}

/// handle_code_blocks(element)
fn handle_code_blocks(element: Node) -> Result<Node> {
    let language = code_block_language(element);
    let processed_element = element.deepcopy();
    let mut it = element.iter(Tags::Elements);
    while let Some(child) = it.next() {
        child.set_tag("done")?;
    }
    processed_element.set_tag("code")?;
    let mut it = processed_element.iter(Tags::Names(&["code"]));
    while let Some(code) = it.next() {
        code.attrib_clear();
        if let Some(l) = language.as_deref().filter(|l| !l.is_empty()) {
            code.set("rend", l)?;
        }
    }
    Ok(processed_element)
}

/// handle_quotes(element, options)
fn handle_quotes(element: Node, options: &Extractor) -> Result<Option<Node>> {
    if is_code_block_element(element) {
        return Ok(Some(handle_code_blocks(element)?));
    }
    let tag = element.tag().to_string();
    let processed_element = crate::dom::element(&tag)?;
    update_elem_rendition(element, processed_element)?;
    process_nested_elements(element, processed_element, options)?;
    if is_text_element(Some(processed_element)) {
        strip_tags(processed_element, Tags::Names(&["quote"]));
        return Ok(Some(processed_element));
    }
    Ok(None)
}

/// handle_other_elements(element, potential_tags, options)
fn handle_other_elements(element: Node, potential_tags: &TagSet, options: &Extractor) -> Result<Option<Node>> {
    if element.has_tag("div") && element.get("class").unwrap_or_default().contains("w3-code") {
        return Ok(Some(handle_code_blocks(element)?));
    }
    if !element.has_tag("div") || !potential_tags.contains("div") {
        return Ok(None);
    }
    if element.len() > 0 && !text_chars_test(element.text().as_deref()) {
        return Ok(None);
    }
    let processed = handle_textnode(element, options, false, true)?;
    match processed {
        Some(p) if text_chars_test(p.text().as_deref()) => {
            p.attrib_clear();
            p.set_tag("p")?;
            Ok(Some(p))
        }
        _ => Ok(None),
    }
}

/// handle_paragraphs(element, potential_tags, options)
pub fn handle_paragraphs(element: Node, potential_tags: &TagSet, options: &Extractor) -> Result<Option<Node>> {
    if element.len() == 0 {
        return process_node(element, options);
    }
    let tag = element.tag().to_string();
    let processed_element = crate::dom::element(&tag)?;
    // unexpected children: keep their text in place
    let mut to_strip: Vec<String> = Vec::new();
    for c in element.iter_descendants(Tags::Elements) {
        let t = c.tag();
        if !potential_tags.contains(t) && t != "done" && !to_strip.iter().any(|x| x == t) {
            to_strip.push(t.to_string());
        }
    }
    if !to_strip.is_empty() {
        let refs: Vec<&str> = to_strip.iter().map(|s| s.as_str()).collect();
        strip_tags(element, Tags::Names(&refs));
    }
    let mut it = element.iter(Tags::Elements);
    while let Some(child) = it.next() {
        let processed_child = handle_textnode(child, options, false, true)?;
        if let Some(pc) = processed_child {
            if pc.has_tag("p") {
                let parts: Vec<String> = [processed_element.text(), pc.text()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect();
                processed_element.set_text(Some(&parts.join(" ")))?;
                child.set_tag("done")?;
                continue;
            }
            let ctag = child.tag().to_string();
            let mut newsub = crate::dom::element(&ctag)?;
            if INLINE_CONSUMING.contains(&pc.tag()) {
                if wraps_inline(pc) {
                    define_newelem(Some(pc), processed_element, true)?;
                    child.set_tag("done")?;
                    continue;
                }
                let mut it2 = pc.iter_children(Tags::Any, false);
                while let Some(item) = it2.next() {
                    if item.has_tag("lb") && item.has_tail() {
                        let t = item.tail().unwrap();
                        item.set_tail(Some(&format!(" {}", pystr::lstrip(&t))))?;
                    } else if text_chars_test(item.text().as_deref()) {
                        let t = item.text().unwrap();
                        item.set_text(Some(&format!(" {}", t)))?;
                    }
                }
                let mut tags: Vec<String> = Vec::new();
                for item in pc.children() {
                    let t = item.tag().to_string();
                    if !tags.contains(&t) {
                        tags.push(t);
                    }
                }
                if !tags.is_empty() {
                    let refs: Vec<&str> = tags.iter().map(|s| s.as_str()).collect();
                    strip_tags(pc, Tags::Names(&refs));
                }
                copy_attrs(child, newsub)?;
            }
            newsub.set_text(pc.text().as_deref())?;
            newsub.set_tail(pc.tail().as_deref())?;
            if pc.has_tag("graphic") {
                if let Some(image_elem) = handle_image(pc, Some(options))? {
                    newsub = image_elem;
                }
            }
            processed_element.append(newsub)?;
        }
        child.set_tag("done")?;
    }
    if processed_element.len() > 0 {
        let last_elem = processed_element.child(-1).unwrap();
        if last_elem.has_tag("lb") && last_elem.tail().is_none() {
            delete_element(last_elem, true)?;
        }
        return Ok(Some(processed_element));
    }
    if text_chars_test(processed_element.text().as_deref()) {
        return Ok(Some(processed_element));
    }
    Ok(None)
}

fn define_cell_type(is_header: bool) -> Result<Node> {
    let cell_element = element("cell")?;
    if is_header {
        cell_element.set("role", "head")?;
    }
    Ok(cell_element)
}

const MAX_SPAN: usize = 100;

fn span(cell: Node, attr: &str) -> usize {
    let value = cell.get(attr).unwrap_or_else(|| "1".to_string());
    if pystr::isdecimal(&value) {
        match pystr::py_int(&value) {
            Some(v) if v >= 0 => (v as usize).min(MAX_SPAN),
            // very long digit strings: int() works in Python, min() caps it
            _ => MAX_SPAN,
        }
    } else {
        1
    }
}

fn flush_rowspan_phantoms(rowspan_map: &mut std::collections::HashMap<usize, usize>, newrow: Node) -> Result<()> {
    loop {
        let col = newrow.len();
        if !rowspan_map.contains_key(&col) {
            break;
        }
        newrow.append(define_cell_type(false)?)?;
        let v = rowspan_map.get_mut(&col).unwrap();
        *v -= 1;
        if *v == 0 {
            rowspan_map.remove(&col);
        }
    }
    Ok(())
}

fn finalize_row(
    newtable: Node,
    newrow: Node,
    rowspan_map: &mut std::collections::HashMap<usize, usize>,
    max_cols: usize,
) -> Result<()> {
    flush_rowspan_phantoms(rowspan_map, newrow)?;
    while newrow.len() < max_cols {
        newrow.append(define_cell_type(false)?)?;
    }
    if newrow.children().iter().any(|c| c.has_text() || c.len() > 0) {
        newtable.append(newrow)?;
    }
    Ok(())
}

fn fill_cell(
    new_child_elem: Node,
    cell: Node,
    nested_elems: &HashSet<Node>,
    ptags_with_div: &TagSet,
    options: &Extractor,
) -> Result<()> {
    if cell.len() == 0 {
        if let Some(pc) = process_node(cell, options)? {
            new_child_elem.set_text(pc.text().as_deref())?;
            new_child_elem.set_tail(pc.tail().as_deref())?;
        }
        return Ok(());
    }
    new_child_elem.set_text(cell.text().as_deref())?;
    new_child_elem.set_tail(cell.tail().as_deref())?;
    cell.set_tag("done")?;
    let mut it = cell.iter_descendants(Tags::Any);
    while let Some(child) = it.next() {
        if !child.is_element() || child.has_tag("done") {
            continue;
        }
        if nested_elems.contains(&child) {
            if child.has_tag("table") {
                let first_anc = child.iter_ancestors(Tags::Names(&["table"])).next();
                // next(child.iterancestors("table")) raises StopIteration if none: cannot happen here
                if let Some(a) = first_anc {
                    if !nested_elems.contains(&a) {
                        append_block(new_child_elem, None, child)?;
                        child.set_tail(None)?;
                    }
                }
            }
            continue;
        }
        if separates_inline(child) && !text_chars_test(child.tail().as_deref()) {
            new_child_elem.append(element("lb")?)?;
            child.set_tag("done")?;
            continue;
        }
        let processed_subchild: Option<Node>;
        if TABLE_ELEMS.contains(&child.tag()) {
            child.set_tag("cell")?;
            processed_subchild = handle_textnode(child, options, true, true)?;
        } else if INLINE_CONSUMING.contains(&child.tag()) {
            let mut p = handle_textnode(child, options, true, true)?;
            if p.is_none() && child.len() > 0 {
                p = Some(child);
            }
            processed_subchild = p;
        } else if child.has_tag("list") {
            let processed_list = handle_lists(child, options)?;
            append_block(new_child_elem, if options.focus == Focus::Recall { processed_list } else { None }, child)?;
            continue;
        } else {
            processed_subchild = handle_textelem(child, ptags_with_div, options)?;
        }
        define_newelem(processed_subchild, new_child_elem, true)?;
        child.set_tag("done")?;
    }
    Ok(())
}

/// handle_table(table_elem, potential_tags, options)
fn handle_table(table_elem: Node, potential_tags: &TagSet, options: &Extractor) -> Result<Option<Node>> {
    let newtable = element("table")?;
    let mut ptags_with_div = potential_tags.clone();
    ptags_with_div.insert("div".into());
    strip_tags(table_elem, Tags::Names(&["thead", "tbody", "tfoot"]));
    let mut nested_elems: HashSet<Node> = HashSet::new();
    for nested_table in table_elem.iter_descendants(Tags::Names(&["table"])) {
        for n in nested_table.iter(Tags::Any) {
            nested_elems.insert(n);
        }
    }
    let mut rows: Vec<Vec<Node>> = vec![vec![]];
    let mut captions: Vec<String> = Vec::new();
    let mut max_cols = 0usize;
    let mut it = table_elem.iter_children(Tags::Any, false);
    while let Some(elem) = it.next() {
        if elem.has_tag("tr") {
            let cells: Vec<Node> = elem.children().into_iter().filter(|c| TABLE_ELEMS.contains(&c.tag())).collect();
            let width: usize = cells.iter().map(|c| span(*c, "colspan")).sum();
            rows.push(cells);
            max_cols = max_cols.max(width);
        } else if TABLE_ELEMS.contains(&elem.tag()) {
            rows.last_mut().unwrap().push(elem);
            continue;
        } else if elem.has_tag("caption") {
            captions.push(pystr::strip(&elem.itertext_join(" ")).to_string());
            let mut it2 = elem.iter_descendants(Tags::Elements);
            while let Some(sub) = it2.next() {
                if sub.has_tag("graphic") {
                    sub.set_tail(None)?;
                } else {
                    sub.set_tag("done")?;
                }
            }
        } else if !elem.is_element() || elem.has_tag("table") {
            continue;
        }
        elem.set_tag("done")?;
    }
    max_cols = max_cols.min(MAX_SPAN);
    for caption_text in captions.iter().filter(|c| !c.is_empty()) {
        let caption_cell = define_cell_type(true)?;
        caption_cell.set_text(Some(caption_text))?;
        let caption_row = element("row")?;
        caption_row.append(caption_cell)?;
        finalize_row(newtable, caption_row, &mut std::collections::HashMap::new(), max_cols)?;
    }
    let mut header_row_emitted = false;
    let mut rowspan_map: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for cells in rows {
        let newrow = element("row")?;
        let mut row_has_th = false;
        for cell in cells {
            let is_header = cell.has_tag("th") && !header_row_emitted;
            row_has_th = row_has_th || is_header;
            flush_rowspan_phantoms(&mut rowspan_map, newrow)?;
            let new_child_elem = define_cell_type(is_header)?;
            let colspan = span(cell, "colspan");
            let rowspan = span(cell, "rowspan");
            if rowspan > 1 {
                let start = newrow.len();
                for c in start..start + colspan {
                    rowspan_map.insert(c, rowspan - 1);
                }
            }
            fill_cell(new_child_elem, cell, &nested_elems, &ptags_with_div, options)?;
            newrow.append(new_child_elem)?;
            for _ in 0..colspan.saturating_sub(1) {
                newrow.append(define_cell_type(is_header)?)?;
            }
            cell.set_tag("done")?;
        }
        finalize_row(newtable, newrow, &mut rowspan_map, max_cols)?;
        header_row_emitted = header_row_emitted || row_has_th;
    }
    Ok(if newtable.len() > 0 { Some(newtable) } else { None })
}

/// handle_image(element, options)
pub fn handle_image(element: Node, options: Option<&Extractor>) -> Result<Option<Node>> {
    let mut link = match image_src(element) {
        None => return Ok(None),
        Some(l) => l,
    };
    if !link.starts_with("http") {
        match options.and_then(|o| o.url.clone()) {
            Some(u) => {
                link = crate::urlparse::urljoin(&u, &link)?;
            }
            None => {
                if let Some(rest) = link.strip_prefix("//") {
                    link = format!("http://{}", rest);
                }
            }
        }
    }
    let tag = element.tag().to_string();
    let processed_element = crate::dom::element(&tag)?;
    processed_element.set("src", &link)?;
    if let Some(alt) = element.get("alt").filter(|a| !a.is_empty()) {
        processed_element.set("alt", &alt)?;
    }
    if let Some(title) = element.get("title").filter(|a| !a.is_empty()) {
        processed_element.set("title", &title)?;
    }
    processed_element.set_tail(element.tail().as_deref())?;
    Ok(Some(processed_element))
}

/// handle_textelem(element, potential_tags, options)
fn handle_textelem(element: Node, potential_tags: &TagSet, options: &Extractor) -> Result<Option<Node>> {
    let tag = element.tag().to_string();
    if tag == "list" {
        handle_lists(element, options)
    } else if CODES_QUOTES.contains(&tag.as_str()) {
        handle_quotes(element, options)
    } else if tag == "head" {
        handle_titles(element, options)
    } else if tag == "p" {
        handle_paragraphs(element, potential_tags, options)
    } else if tag == "lb" {
        if text_chars_test(element.tail().as_deref()) {
            if let Some(this_element) = process_node(element, options)? {
                let new_element = element_p()?;
                new_element.set_text(this_element.tail().as_deref())?;
                return Ok(Some(new_element));
            }
        }
        Ok(None)
    } else if INLINE_CONSUMING.contains(&tag.as_str()) {
        handle_formatting(element, options)
    } else if tag == "table" && potential_tags.contains("table") {
        handle_table(element, potential_tags, options)
    } else if tag == "graphic" && potential_tags.contains("graphic") {
        handle_image(element, Some(options))
    } else {
        handle_other_elements(element, potential_tags, options)
    }
}

/// recover_wild_text(tree, result_body, options, potential_tags, consumed)
fn recover_wild_text(
    tree: Node,
    result_body: Node,
    options: &Extractor,
    potential_tags: Option<&TagSet>,
    consumed: Option<&HashSet<Node>>,
) -> Result<Node> {
    let mut potential_tags: TagSet = match potential_tags {
        None => TAG_CATALOG.iter().map(|s| s.to_string()).collect(),
        Some(p) => p.clone(),
    };
    let mut search_expr = String::from(".//code|.//p|.//quote|.//table|.//div[contains(@class, 'w3-code')]");
    if options.focus == Focus::Recall {
        potential_tags.insert("div".into());
        potential_tags.insert("lb".into());
        search_expr.push_str("|.//div|.//lb|.//list");
    } else if options.focus == Focus::Balanced {
        search_expr.push_str(
            "|.//list[preceding-sibling::*[1][self::p][substring(normalize-space(), string-length(normalize-space()))=':']]",
        );
    }
    let search_tree = prune_unwanted_sections(tree, &potential_tags, options, options.fast)?;
    let subelems = crate::xpath::xpath_nodes(search_tree, &search_expr)?;
    let elem_texts: Vec<String> = result_body.children().into_iter().map(elem_text).collect();
    let mut existing = elem_texts.iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let mut existing_len = pystr::len(&existing);
    let mut existing_elems: HashSet<String> = elem_texts.into_iter().collect();
    let mut handled: HashSet<Node> = HashSet::new();
    for subelem in subelems {
        if consumed.map_or(false, |c| !c.is_empty() && c.contains(&subelem))
            || subelem.iter_ancestors(Tags::Any).any(|a| handled.contains(&a))
        {
            continue;
        }
        let processed = match handle_textelem(subelem, &potential_tags, options)? {
            None => continue,
            Some(p) => p,
        };
        if processed == subelem {
            handled.insert(subelem);
        }
        let text = elem_text(processed);
        let images: HashSet<Option<String>> =
            processed.iter(Tags::Names(&["graphic"])).map(|i| i.get("src")).collect();
        if text.is_empty() && !images.is_empty() {
            let body_srcs: HashSet<Option<String>> =
                result_body.iter(Tags::Names(&["graphic"])).map(|g| g.get("src")).collect();
            if images.is_subset(&body_srcs) {
                continue;
            }
        }
        let under_cap = existing_len <= DEDUPE_SCAN_CAP;
        let ptail = processed.tail();
        let fragment = if text_chars_test(ptail.as_deref()) {
            trim(&format!("{}{}", text, ptail.unwrap_or_default()))
        } else {
            String::new()
        };
        if !text.is_empty()
            && (existing_elems.contains(&text)
                || (under_cap
                    && ((pystr::len(&text) > MIN_DUPLICATE_LENGTH && existing.contains(&text))
                        || (!fragment.is_empty() && existing.contains(&fragment)))))
        {
            continue;
        }
        if options.focus == Focus::Balanced && processed.has_tag("list") {
            processed.set(DEFERRED_ATTR, "1")?;
        }
        result_body.append(processed)?;
        if under_cap {
            let add = if !fragment.is_empty() { &fragment } else { &text };
            existing.push('\n');
            existing.push_str(add);
            existing_len += 1 + pystr::len(add);
        }
        existing_elems.insert(text);
    }
    Ok(result_body)
}

/// prune_unwanted_sections(tree, potential_tags, options, keep_teasers)
fn prune_unwanted_sections(tree: Node, potential_tags: &TagSet, options: &Extractor, keep_teasers: bool) -> Result<Node> {
    let favor_precision = options.focus == Focus::Precision;
    let overall: Vec<&crate::xpath::XPath> = xp::OVERALL_DISCARD_XPATH.iter().collect();
    let mut tree = prune_unwanted_nodes(tree, &overall, true)?;
    if !potential_tags.contains("graphic") {
        let v: Vec<&crate::xpath::XPath> = xp::DISCARD_IMAGE_ELEMENTS.iter().collect();
        tree = prune_unwanted_nodes(tree, &v, false)?;
    }
    if options.focus != Focus::Recall {
        if !keep_teasers {
            let v: Vec<&crate::xpath::XPath> = xp::TEASER_DISCARD_XPATH.iter().collect();
            tree = prune_unwanted_nodes(tree, &v, false)?;
        }
        if favor_precision {
            let v: Vec<&crate::xpath::XPath> = xp::PRECISION_DISCARD_XPATH.iter().collect();
            tree = prune_unwanted_nodes(tree, &v, false)?;
        }
    }
    for _ in 0..2 {
        tree = delete_by_link_density(tree, "div", true, favor_precision)?;
        tree = delete_by_link_density(tree, "list", false, favor_precision)?;
        tree = delete_by_link_density(tree, "p", false, favor_precision)?;
    }
    if potential_tags.contains("table") || favor_precision {
        let boilerplate: Vec<Node> =
            tree.iter(Tags::Names(&["table"])).filter(|e| link_density_test_tables(*e)).collect();
        for elem in boilerplate {
            delete_element(elem, false)?;
        }
    }
    if favor_precision {
        while tree.len() > 0 && tree.child(-1).unwrap().has_tag("head") {
            delete_element(tree.child(-1).unwrap(), false)?;
        }
        tree = delete_by_link_density(tree, "head", false, true)?;
        tree = delete_by_link_density(tree, "quote", false, true)?;
    }
    if potential_tags.contains("ref") {
        strip_tags(tree, Tags::Names(&["span"]));
    } else {
        strip_tags(tree, Tags::Names(&["span", "ref"]));
    }
    Ok(tree)
}

fn has_enough_paragraph_text(tree: Node, minimum: usize) -> bool {
    let root = match tree.root() {
        Some(r) => r,
        None => return false,
    };
    let mut length = 0usize;
    for paragraph in root.iter(Tags::Names(&["p"])) {
        if paragraph.iter_ancestors(Tags::Names(&["p"])).next().is_none() {
            let mut done = false;
            paragraph.for_each_text(|t| {
                if done {
                    return;
                }
                length += pystr::len(t);
                if length >= minimum {
                    done = true;
                }
            });
            if done {
                return true;
            }
        }
    }
    false
}

fn extract(tree: Node, options: &Extractor) -> Result<(Node, String, TagSet)> {
    let mut potential_tags: TagSet = TAG_CATALOG.iter().map(|s| s.to_string()).collect();
    if options.tables {
        for t in ["table", "td", "th", "tr"] {
            potential_tags.insert(t.into());
        }
    }
    if options.images {
        potential_tags.insert("graphic".into());
    }
    if options.links {
        potential_tags.insert("ref".into());
    }
    let result_body = element("body")?;
    for expr in xp::BODY_XPATH.iter() {
        let subtree = match expr.nodes(tree)?.into_iter().next() {
            None => continue,
            Some(s) => s,
        };
        let subtree = prune_unwanted_sections(subtree, &potential_tags, options, false)?;
        if subtree.len() == 0 {
            continue;
        }
        let factor = if options.focus == Focus::Precision { 1 } else { 3 };
        if !has_enough_paragraph_text(subtree, (options.min_extracted_size * factor) as usize) {
            potential_tags.insert("div".into());
        }
        let mut subelems = crate::xpath::xpath_nodes(subtree, ".//*")?;
        let tags: HashSet<String> = subelems.iter().map(|e| e.tag().to_string()).collect();
        let only_lb = tags.len() == 1 && tags.contains("lb");
        let inline_ok = tags.iter().all(|t| INLINE_FORMATTABLE.contains(&t.as_str()) || t == "lb");
        if only_lb || (subtree.has_tag("div") && potential_tags.contains("div") && inline_ok) {
            subelems = vec![subtree];
        }
        let mut lead: Option<Node> = None;
        let start = result_body.len();
        if !(subelems.len() == 1 && subelems[0] == subtree) && text_chars_test(subtree.text().as_deref()) {
            let l = element("p")?;
            l.set_text(subtree.text().as_deref())?;
            lead = process_node(l, options)?;
        }
        for elem in subelems {
            if elem.root() == Some(result_body) {
                continue;
            }
            let tag = elem.tag().to_string();
            let tail = elem.tail();
            let processed_elem = handle_textelem(elem, &potential_tags, options)?;
            if let Some(pe) = processed_elem {
                result_body.append(pe)?;
                if elem.root() != Some(result_body) {
                    elem.set_tag("done")?;
                }
            }
            if REBUILT_BLOCKS.contains(&tag.as_str())
                && text_chars_test(tail.as_deref())
                && (processed_elem.is_none() || processed_elem.unwrap().tail().is_none())
            {
                let tail_elem = element("p")?;
                tail_elem.set_text(tail.as_deref())?;
                if process_node(tail_elem, options)?.is_some() {
                    result_body.append(tail_elem)?;
                }
            }
        }
        while result_body.len() > 0 && NOT_AT_THE_END.contains(&result_body.child(-1).unwrap().tag()) {
            delete_element(result_body.child(-1).unwrap(), false)?;
        }
        if result_body.children().iter().filter(|e| !e.has_tag("graphic")).count() > 1 {
            if let Some(l) = lead {
                result_body.insert(start as isize, l)?;
            }
            break;
        }
    }
    let temp_text = pystr::strip(&result_body.itertext_join(" ")).to_string();
    Ok((result_body, temp_text, potential_tags))
}

/// extract_content(cleaned_tree, options)
pub fn extract_content(cleaned_tree: Node, options: &Extractor) -> Result<(Node, String)> {
    // the backup copy (and the documents made from it) die with this function, as in Python
    let mark = crate::dom::arena_mark();
    let (result_body, temp_text) = extract_content_inner(cleaned_tree, options)?;
    crate::dom::release_since(mark, &[result_body]);
    Ok((result_body, temp_text))
}

fn extract_content_inner(cleaned_tree: Node, options: &Extractor) -> Result<(Node, String)> {
    let backup_tree = cleaned_tree.deepcopy();
    let order: Vec<Node> = cleaned_tree.iter(Tags::Any).collect();
    let (mut result_body, mut temp_text, potential_tags) = extract(cleaned_tree, options)?;
    if result_body.len() == 0 || (pystr::len(&temp_text) as i64) < options.min_extracted_size {
        let twins: Vec<Node> = backup_tree.iter(Tags::Any).collect();
        if twins.len() != order.len() {
            return Err(crate::errors::Error::value("zip() argument 2 is shorter/longer than argument 1"));
        }
        let consumed: HashSet<Node> =
            order.iter().zip(twins.iter()).filter(|(e, _)| e.has_tag("done")).map(|(_, t)| *t).collect();
        result_body = recover_wild_text(backup_tree, result_body, options, Some(&potential_tags), Some(&consumed))?;
        temp_text = pystr::strip(&result_body.itertext_join(" ")).to_string();
        let deferred = result_body.findall(&format!("list[@{}]", DEFERRED_ATTR));
        if !deferred.is_empty() {
            let gated = result_body.deepcopy();
            for elem in gated.findall(&format!("list[@{}]", DEFERRED_ATTR)) {
                delete_element(elem, false)?;
            }
            let gated_text = pystr::strip(&gated.itertext_join(" ")).to_string();
            if pystr::len(&gated_text) as i64 >= options.min_extracted_size {
                temp_text = gated_text;
            } else {
                for elem in deferred {
                    elem.del_attr(DEFERRED_ATTR);
                }
            }
        }
    }
    let mut previous: Option<String> = None;
    for el in result_body.children() {
        let current = elem_text(el);
        if !current.is_empty() && Some(&current) == previous.as_ref() && pystr::len(&current) > MIN_DUPLICATE_LENGTH {
            delete_element(el, false)?;
        } else {
            previous = Some(current);
        }
    }
    strip_elements(result_body, Tags::Names(&["done"]), true);
    strip_tags(result_body, Tags::Names(&["div"]));
    let mut it = result_body.iter(Tags::Names(&["lb"]));
    while let Some(linebreak) = it.next() {
        let tail = linebreak.tail();
        if tail.as_deref().map_or(false, |t| !t.is_empty())
            && !text_chars_test(tail.as_deref())
            && !linebreak.iter_ancestors(Tags::Any).any(|a| SPACING_PROTECTED.contains(&a.tag()))
        {
            linebreak.set_tail(None)?;
        }
    }
    Ok((result_body, temp_text))
}

/// extract_comments(tree, options)
pub fn extract_comments(tree: Node, options: &Extractor) -> Result<(Node, String, Node)> {
    let comments_body = element("body")?;
    let potential_tags: TagSet = TAG_CATALOG.iter().map(|s| s.to_string()).collect();
    for expr in xp::COMMENTS_XPATH.iter() {
        let subtree = match expr.nodes(tree)?.into_iter().next() {
            None => continue,
            Some(s) => s,
        };
        let discard: Vec<&crate::xpath::XPath> = xp::COMMENTS_DISCARD_XPATH.iter().collect();
        let subtree = prune_unwanted_nodes(subtree, &discard, false)?;
        strip_tags(subtree, Tags::Names(&["ref", "span"]));
        for elem in xp::COMMENTS_DIV_TEXT_XPATH.nodes(subtree)? {
            elem.set_tag("p")?;
        }
        for elem in crate::xpath::xpath_nodes(subtree, ".//*")? {
            if !potential_tags.contains(elem.tag()) || elem.iter_ancestors(Tags::Any).any(|a| a == comments_body) {
                continue;
            }
            let processed = if elem.has_tag("p") && elem.len() > 0 {
                let p = handle_paragraphs(elem, &potential_tags, options)?;
                if let Some(pp) = p {
                    pp.set_tail(elem.tail().as_deref())?;
                }
                p
            } else {
                handle_textnode(elem, options, true, false)?
            };
            if let Some(p) = processed {
                p.attrib_clear();
                comments_body.append(p)?;
            }
        }
        if comments_body.len() > 0 {
            delete_element(subtree, false)?;
            break;
        }
    }
    let comments_body = sanitize_tree(comments_body)?;
    strip_block_whitespace(comments_body)?;
    let text = pystr::strip(&comments_body.itertext_join(" ")).to_string();
    Ok((comments_body, text, tree))
}
