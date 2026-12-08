//! UrlStore differential test: ops on stdin (TAB separated), one output line per op.
use std::io::{BufRead, Write};
use rustfilatura::courlan_store::UrlStore;
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let mut store = UrlStore::new(false, None, false, true);
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split('\t').collect();
        let list = |i: usize| -> Vec<String> { f.get(i).map(|s| s.split(' ').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()).unwrap_or_default() };
        let r: String = match f[0] {
            "new" => { store = UrlStore::new(false, if f[1].is_empty() { None } else { Some(f[1]) }, f[2] == "1", f[3] == "1"); "ok".into() }
            "add" => { let urls = list(3); if f[2] == "1" { store.add_urls(None, Some(&urls), f[1] == "1") } else { store.add_urls(Some(&urls), None, f[1] == "1") }; "ok".into() }
            "get_url" => format!("{:?}", store.get_url(f[1], f[2] == "1")),
            "dl" => format!("{:?}", store.get_download_urls(-1.0, f[1].parse().unwrap())),
            "sched" => format!("{:?}", store.establish_download_schedule(f[1].parse().unwrap(), 0).into_iter().map(|x| x.1).collect::<Vec<_>>()),
            "known" => format!("{}", store.is_known(f[1])),
            "visited" => format!("{}", store.has_been_visited(f[1])),
            "unvisited" => format!("{:?}", store.find_unvisited_urls(f[1])),
            "known_urls" => format!("{:?}", store.find_known_urls(f[1])),
            "discard" => { store.discard(&list(1)); "ok".into() }
            "dump" => format!("{:?}", store.dump_urls()),
            "counts" => format!("{:?}", store.get_all_counts()),
            "total" => format!("{}", store.total_url_number()),
            "domains" => format!("{:?}", store.get_known_domains()),
            "udomains" => format!("{:?}", store.get_unvisited_domains()),
            "exhausted" => format!("{}", store.is_exhausted_domain(f[1])),
            "kdomain" => format!("{}", store.is_known_domain(f[1])),
            "funknown" => format!("{:?}", store.filter_unknown_urls(&list(1))),
            "funvisited" => format!("{:?}", store.filter_unvisited_urls(&list(1))),
            "done" => format!("{}", store.done),
            "lines" => format!("{:?}", store.url_lines()),
            _ => "?".into(),
        };
        writeln!(out, "{}", r).unwrap();
    }
}
