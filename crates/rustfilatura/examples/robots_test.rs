//! RobotFileParser differential test: JSON lines {"robots": str, "queries": [[ua, url], ...]}
use std::io::{BufRead, Write};
use rustfilatura::courlan_store::RobotFileParser;
use rustfilatura::json::{loads, JsonValue};
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let v = loads(&line.unwrap(), true).unwrap();
        let robots = v.get("robots").unwrap().as_str().unwrap().to_string();
        let mut rp = RobotFileParser::new("");
        let lines: Vec<&str> = rustfilatura::pystr::splitlines(&robots);
        let res = rp.parse(&lines);
        let mut parts = vec![format!("{}", res.is_ok())];
        if let Some(JsonValue::List(qs)) = v.get("queries") {
            for q in qs {
                let q = q.as_list().unwrap();
                let (ua, url) = (q[0].as_str().unwrap(), q[1].as_str().unwrap());
                parts.push(format!("{}/{:?}/{:?}", rp.can_fetch(ua, url), rp.crawl_delay(ua), rp.request_rate(ua)));
            }
        }
        parts.push(format!("{:?}", rp.site_maps()));
        writeln!(out, "{}", parts.join("|")).unwrap();
    }
}
