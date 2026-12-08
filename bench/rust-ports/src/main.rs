//! Runs the crates `trafilatura` (nchapman) and `rs-trafilatura` over a list of decoded HTML
//! files and prints one JSON line per (system, file): extracted text and extraction time.
use std::io::Write;
use std::time::Instant;

fn main() {
    // lines: "<raw html path>\t<decoded utf-8 path>" (all systems get the same decoded text)
    let list = std::env::args().nth(1).expect("list file");
    let out = std::io::stdout();
    let mut out = out.lock();
    for line in std::fs::read_to_string(list).unwrap().lines() {
        let (path, decoded) = line.split_once('\t').expect("raw\tdecoded");
        let html = std::fs::read_to_string(decoded).unwrap();
        for (system, fallback) in [("crate-trafilatura-fast", false), ("crate-trafilatura", true)] {
            let opts = trafilatura::Options::default().with_fallback(fallback).with_exclude_comments(true).with_exclude_tables(false);
            let t = Instant::now();
            let r = std::panic::catch_unwind(|| trafilatura::extract(&html, &opts));
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let text = match r { Ok(Ok(r)) => Some(r.content_text), _ => None };
            writeln!(out, "{}", serde_json::json!({"system": system, "file": path, "text": text, "ms": ms})).unwrap();
        }
        let opts = rs_trafilatura::Options { include_comments: false, include_tables: true, ..Default::default() };
        let t = Instant::now();
        let r = std::panic::catch_unwind(|| rs_trafilatura::extract_with_options(&html, &opts));
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let text = match r { Ok(Ok(r)) => Some(r.content_text), _ => None };
        writeln!(out, "{}", serde_json::json!({"system": "rs-trafilatura", "file": path, "text": text, "ms": ms})).unwrap();
    }
}
