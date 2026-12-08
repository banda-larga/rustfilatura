//! Differential codec test: stdin lines "encoding<TAB>errors<TAB>hexbytes"; prints the
//! result as JSON string, or ERR start end, or LOOKUP.
use std::io::{BufRead, Write};
use rustfilatura::codecs::{decode, CodecError, Errors};

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let mut parts = line.split('\t');
        let (enc, errs, hex) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap_or(""));
        let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        let errors = match errs { "strict" => Errors::Strict, "ignore" => Errors::Ignore, _ => Errors::Replace };
        let r = match decode(&bytes, enc, errors) {
            Ok(s) => {
                let mut esc = String::new();
                for c in s.chars() {
                    let cp = c as u32;
                    if rustfilatura::json::is_surrogate_char(c) { esc.push_str("<SUR>"); } else if cp < 0x20 || cp == 0x7f || c == '\\' || c == '"' { esc.push_str(&format!("\\x{:02x}", cp)); } else { esc.push(c); }
                }
                esc
            }
            Err(CodecError::Decode { start, end, .. }) => format!("ERR {} {}", start, end),
            Err(CodecError::Lookup(_)) => "LOOKUP".into(),
        };
        writeln!(out, "{}", r).unwrap();
    }
}
