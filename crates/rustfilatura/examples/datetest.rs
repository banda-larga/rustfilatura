//! Differential test driver: reads strings (one JSON string per line) from stdin and prints
//! one result per line.  Modes: dp (dateparser), du (dateutil), tde (htmldate try_date_expr),
//! tdef (try_date_expr fast), iso (fromisoformat), rp (regex_parse)
use std::io::{BufRead, Write};
use rustfilatura::pydatetime::DateTime;

fn show(r: rustfilatura::errors::Result<Option<DateTime>>) -> String {
    match r {
        Ok(Some(d)) => d.isoformat(),
        Ok(None) => "None".into(),
        Err(e) => format!("ERR {:?}", e.kind),
    }
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "dp".into());
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let min = DateTime::ymd(1995, 1, 1).unwrap();
    let now = DateTime::now_local();
    let max = DateTime::new(now.year as i64, now.month as i64, now.day as i64, 23, 59, 59, 999999, None).unwrap();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let s = match rustfilatura::json::loads(&line, true) {
            Ok(rustfilatura::json::JsonValue::Str(s)) => s,
            _ => continue,
        };
        let res = match mode.as_str() {
            "dp" => show(rustfilatura::dateparser::get_date_obj(&s)),
            "du" => show(rustfilatura::dateutil_parser::parse(&s).map(Some)),
            "iso" => show(DateTime::fromisoformat(&s).map(Some)),
            "rp" => show(rustfilatura::htmldate::regex_parse(&s)),
            "tde" | "tdef" => match rustfilatura::htmldate::try_date_expr(Some(&s), "%Y-%m-%d", mode == "tde", &min, &max) {
                Ok(Some(x)) => x,
                Ok(None) => "None".into(),
                Err(e) => format!("ERR {:?}", e.kind),
            },
            _ => panic!("mode"),
        };
        writeln!(out, "{}", res).unwrap();
    }
}
