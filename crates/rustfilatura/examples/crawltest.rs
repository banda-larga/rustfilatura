//! feeds/sitemaps/spider harness: runs the JSON ops of the scratch test site, one JSON line per op
use rustfilatura::json::{loads, JsonValue};
use rustfilatura::jsonw::dump_str;

fn js(s: &str) -> String {
    let mut o = String::new();
    dump_str(s, &mut o);
    o
}
fn list(v: &[String]) -> String {
    format!("[{}]", v.iter().map(|s| js(s)).collect::<Vec<_>>().join(", "))
}
fn opt_str(v: &JsonValue) -> Option<String> {
    match v {
        JsonValue::Str(s) => Some(s.clone()),
        _ => None,
    }
}
fn opt_list(v: &JsonValue) -> Option<Vec<String>> {
    match v {
        JsonValue::List(l) => Some(l.iter().filter_map(opt_str).collect()),
        _ => None,
    }
}
fn int(v: &JsonValue) -> Option<usize> {
    match v {
        JsonValue::Int(s) => s.parse().ok(),
        _ => None,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cfg = rustfilatura::settings::use_config(Some(&args[1])).unwrap();
    for line in std::fs::read_to_string(&args[2]).unwrap().lines() {
        let op = match loads(line, true).unwrap() {
            JsonValue::List(l) => l,
            _ => panic!(),
        };
        let kind = opt_str(&op[0]).unwrap();
        let url = opt_str(&op[1]).unwrap();
        let res = match kind.as_str() {
            "feeds" => list(&rustfilatura::feeds::find_feed_urls(&url, opt_str(&op[2]).as_deref(), matches!(op[3], JsonValue::Bool(true)), None, &cfg)),
            "sitemaps" => list(&rustfilatura::sitemaps::sitemap_search(&url, opt_str(&op[2]).as_deref(), matches!(op[3], JsonValue::Bool(true)), None, int(&op[4]), &cfg)),
            _ => {
                let todo = opt_list(&op[4]);
                let known = opt_list(&op[5]);
                match rustfilatura::spider::focused_crawler(
                    &url,
                    int(&op[2]).unwrap(),
                    int(&op[3]).unwrap(),
                    todo.as_deref(),
                    known.as_deref(),
                    opt_str(&op[6]).as_deref(),
                    &cfg,
                    None,
                    opt_list(&op[7]),
                ) {
                    Ok((t, k)) => format!("[{}, {}]", list(&t), list(&k)),
                    Err(e) => js(&format!("EXC {:?}", e)),
                }
            }
        };
        println!("[{}, {}, {}]", js(&kind), js(&url), res);
    }
}
