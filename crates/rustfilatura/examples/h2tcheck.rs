//! html2txt_len vs len(html2txt) on corpus documents and on subtrees used as roots
use rustfilatura::dom::{ArenaScope, Tags};
use rustfilatura::utils::{load_html, HtmlInput};
fn main() {
    let list = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let (mut n, mut bad) = (0, 0);
    let (mut tl_n, mut tl_bad) = (0u64, 0u64);
    for f in list.lines() {
        let _s = ArenaScope::new();
        let data = std::fs::read(f).unwrap();
        let tree = match load_html(HtmlInput::Bytes(&data), None) { Ok(Some(t)) => t, _ => continue };
        for e in tree.iter(Tags::Elements) {
            let a = e.trimmed_text_len();
            let b = rustfilatura::pystr::len(&rustfilatura::pystr::trim(&e.text_content()));
            tl_n += 1;
            if a != b { tl_bad += 1; }
        }
        let mut roots = vec![tree];
        roots.extend(tree.iter(Tags::Elements).filter(|e| e.tag_in(&["div", "article", "section", "main", "ul", "table"])).take(30));
        for r in roots {
            let a = rustfilatura::baseline::html2txt_len(r).unwrap();
            let b = rustfilatura::pystr::len(&rustfilatura::baseline::html2txt(HtmlInput::Tree(r), true).unwrap());
            n += 1;
            if a != b { bad += 1; if bad < 10 { eprintln!("{} {:?}: {} vs {}", f, r.tag(), a, b); } }
        }
    }
    println!("{} roots checked, {} mismatches", n, bad);
    println!("trimmed_text_len: {} elements, {} mismatches", tl_n, tl_bad);
}
