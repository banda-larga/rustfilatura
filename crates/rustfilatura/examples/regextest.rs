//! Regex conformance: for each (flags, pattern) and each test string, serialize finditer spans
//! (+ groups), match() and fullmatch() in code point offsets; print one FNV-1a hash per pattern.
//! tools/regex_conformance.py does the same with Python's re / regex modules.
use rustfilatura::json::{loads, JsonValue};
use rustfilatura::pyre::Regex;

fn fnv(h: &mut u64, s: &str) {
    for b in s.bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let strings: Vec<String> = std::fs::read_to_string(&args[2])
        .unwrap()
        .lines()
        .map(|l| match loads(l, true).unwrap() {
            JsonValue::Str(s) => s,
            _ => panic!(),
        })
        .collect();
    // byte -> code point offset tables
    let tables: Vec<Vec<usize>> = strings
        .iter()
        .map(|s| {
            let mut t = vec![0usize; s.len() + 1];
            let mut ci = 0;
            for (bi, c) in s.char_indices() {
                for k in 0..c.len_utf8() {
                    t[bi + k] = ci;
                }
                ci += 1;
            }
            t[s.len()] = ci;
            t
        })
        .collect();
    let detail: Option<usize> = args.get(3).and_then(|a| a.parse().ok());
    for (pi, line) in std::fs::read_to_string(&args[1]).unwrap().lines().enumerate() {
        if detail.is_some_and(|d| d != pi) {
            continue;
        }
        let (flags, pat) = line.split_once('\t').unwrap();
        let flags: u32 = flags.parse().unwrap();
        let pat = match loads(pat, true).unwrap() {
            JsonValue::Str(s) => s,
            _ => panic!(),
        };
        let re = match Regex::with_flags(&pat, flags) {
            Ok(r) => r,
            Err(_) => {
                println!("{}\tERR", pi);
                continue;
            }
        };
        let mut h: u64 = 0xcbf29ce484222325;
        for (si, s) in strings.iter().enumerate() {
            let t = &tables[si];
            let mut out = String::new();
            for m in re.find_iter(s) {
                out.push_str(&format!("{},{}", t[m.start()], t[m.end()]));
                for g in 1..m.len() {
                    match m.span(g) {
                        Some((a, b)) => out.push_str(&format!(",{}-{}", t[a], t[b])),
                        None => out.push_str(",-"),
                    }
                }
                out.push(';');
            }
            match re.match_(s) {
                Some(m) => out.push_str(&format!("|M{},{}", t[m.start()], t[m.end()])),
                None => out.push_str("|M"),
            }
            out.push_str(if re.fullmatch(s).is_some() { "|F1" } else { "|F0" });
            if detail.is_some() {
                println!("{}\t{}", si, out);
            } else {
                fnv(&mut h, &format!("{}:{}\n", si, out));
            }
        }
        if detail.is_none() {
            println!("{}\t{:016x}", pi, h);
        }
    }
}
