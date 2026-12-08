//! parse_url / is_global harness: reads lines "u<TAB>url" or "i<TAB>ip" from stdin
use std::io::BufRead;
fn main() {
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let (kind, val) = line.split_once('\t').unwrap();
        let val = val.replace("\\n", "\n").replace("\\t", "\t");
        match kind {
            "u" => match rustfilatura::http::parse_url(&val) {
                Ok(u) => println!("{:?} {:?} {:?} {:?} {:?} {:?} {:?} | {} | {}", u.scheme, u.auth, u.host, u.port, u.path, u.query, u.fragment, u.url(), u.request_uri()),
                Err(_) => println!("ERR"),
            },
            _ => match val.parse::<std::net::IpAddr>() {
                Ok(ip) => println!("{}", rustfilatura::http::is_global(ip)),
                Err(_) => println!("ERR"),
            },
        }
    }
}
