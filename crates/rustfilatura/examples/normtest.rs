use std::io::{BufRead, Write};
use rustfilatura::unicode_norm::{UCD_15, UCD_3_2};
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        // input: hex code points separated by spaces
        let s: String = line.split(' ').filter(|x| !x.is_empty()).map(|h| char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap()).collect();
        let mut parts = Vec::new();
        for r in [UCD_15.nfc(&s), UCD_15.nfkc(&s), UCD_15.nfd(&s), UCD_15.nfkd(&s), UCD_3_2.nfkc(&s)] {
            parts.push(r.chars().map(|c| format!("{:x}", c as u32)).collect::<Vec<_>>().join(" "));
        }
        writeln!(out, "{}", parts.join("|")).unwrap();
    }
}
