//! charset_normalizer differential test: for each path (one per stdin line) print the
//! sorted guesses of from_bytes() with chaos/coherence, and trafilatura's detect_encoding.
use std::io::{BufRead, Write};
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let path = line.unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let res = rustfilatura::charset_normalizer::from_bytes(&bytes);
        let sorted = res.into_sorted();
        if std::env::var("CN_DEBUG").is_ok() {
            for m in &sorted {
                let (ch, co, l, langs) = m.debug_info();
                eprintln!("{} {} {} {} {:?} {:?}", m.encoding, ch, co, l, m.could_be_from_charset(), &langs[..langs.len().min(3)]);
            }
        }
        let v: Vec<String> = sorted.iter().map(|m| m.encoding.clone()).collect();
        let det = rustfilatura::utils::detect_encoding(&bytes);
        writeln!(out, "{}\t{}", v.join(","), det.join(",")).unwrap();
    }
}
