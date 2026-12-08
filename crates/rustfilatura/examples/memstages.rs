//! Peak-RSS growth per extraction stage for one document (diagnostics)
use rustfilatura::dom::ArenaScope;
use rustfilatura::utils::{load_html, HtmlInput};

fn maxrss() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    u.ru_maxrss as f64 / 1e6
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    // warm-up on a tiny document so that tables and regexes are loaded
    {
        let _s = ArenaScope::new();
        let opts = rustfilatura::settings::Extractor::new(Default::default()).unwrap();
        let _ = rustfilatura::core::extract(HtmlInput::Str("<html><body><p>warm up text</p></body></html>"), None, None, &opts, None);
    }
    let data = std::fs::read(&path).unwrap();
    let base = maxrss();
    let mut last = base;
    let mut step = |name: &str| {
        let m = maxrss();
        println!("{:28} peak +{:5.1} MB (stage +{:4.1})", name, m - base, m - last);
        last = m;
    };
    step("read file");
    let _s = ArenaScope::new();
    let text = rustfilatura::utils::decode_file_bytes(&data, None);
    step("decode");
    let tree = load_html(HtmlInput::Str(&text), None).unwrap().unwrap();
    step("load_html");
    let c1 = tree.deepcopy();
    step("one deepcopy");
    drop(c1);
    let fast = std::env::var_os("FAST").is_some();
    let opts = rustfilatura::settings::Extractor::new(rustfilatura::settings::ExtractorArgs { fast, ..Default::default() }).unwrap();
    let _ = rustfilatura::core::extract(HtmlInput::Tree(tree), None, None, &opts, None);
    step("full extract on tree");
}
