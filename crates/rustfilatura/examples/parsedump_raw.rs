//! Parse raw files (bytes as given, encoding UTF-8) and dump the tree as XML: compared with
//! lxml's HTMLParser(encoding="UTF-8", remove_comments=..., remove_pis=True) by the fuzz tests.
use rustfilatura::dom::*;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = &args[1];
    let remove_comments = args[2] == "1";
    for path in &args[3..] {
        let _scope = ArenaScope::new();
        let data = std::fs::read(path).unwrap();
        let s = match parse_html_document(&data, Some("UTF-8"), remove_comments, true, false) {
            Ok(Some(r)) => r.tostring(Method::Xml, None, false, true),
            Ok(None) => "NONE".to_string(),
            Err(e) => format!("ERR {}", e),
        };
        let name = std::path::Path::new(path).file_name().unwrap().to_str().unwrap();
        std::fs::write(format!("{}/{}.xml", out_dir, name), s).unwrap();
    }
}
