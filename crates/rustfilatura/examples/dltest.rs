//! Download harness: prints one JSON line per URL (raw data as hex; hashed by tools/dl_norm.py)
use rustfilatura::downloads;
use rustfilatura::jsonw::dump_str;

fn js(s: &str) -> String {
    let mut o = String::new();
    dump_str(s, &mut o);
    o
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (port, cfgname, cases) = (&args[1], &args[2], &args[3]);
    let cfg = rustfilatura::settings::use_config(Some(cfgname)).unwrap();
    let mut urls: Vec<String> = std::fs::read_to_string(cases)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| if l.starts_with("http") { l.trim().to_string() } else { format!("http://127.0.0.1:{}/{}", port, l.trim()) })
        .collect();
    let extras: Vec<String> = if args.len() > 4 { vec![] } else { vec![
        "http://127.0.0.1:1/plain".to_string(),
        "notaurl".into(),
        format!("ftp://127.0.0.1:{}/plain", port),
        format!("http://localhost:{}/echo", port),
        format!("http://127.0.0.1:{}", port),
        format!("http://[::1]:{}/plain", port),
    ] };
    urls.extend(extras);
    for u in &urls {
        let t = std::time::Instant::now();
        let r = downloads::fetch_response(u, true, false, &cfg);
        let resp = match r {
            None => "null".to_string(),
            Some(r) => {
                let hd: Vec<String> = r
                    .headers
                    .as_ref()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| k.as_str() != "date" && k.as_str() != "server")
                    .map(|(k, v)| format!("{}: {}", js(k), js(v)))
                    .collect();
                let hex: String = r.data.as_ref().map(|d| d.iter().map(|b| format!("{:02x}", b)).collect()).unwrap_or_default();
                format!(
                    "[{}, {}, {{{}}}, {}, {}]",
                    r.status,
                    js(&r.url),
                    hd.join(", "),
                    js(&hex),
                    r.html.as_deref().map(js).unwrap_or("null".into())
                )
            }
        };
        let fu = downloads::fetch_url(u, false, Some(&cfg), None);
        let live = downloads::is_live_page(u, &cfg);
        println!(
            "{{\"url\": {}, \"resp\": {}, \"fetch_url\": {}, \"live\": {}, \"t\": {}}}",
            js(u),
            resp,
            fu.as_deref().map(js).unwrap_or("null".into()),
            live,
            t.elapsed().as_secs_f64().round()
        );
    }
}
