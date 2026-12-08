use rustfilatura::dom::*;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = &args[1];
    for path in &args[2..] {
        let _scope = ArenaScope::new();
        let data = std::fs::read(path).unwrap();
        let text = String::from_utf8_lossy(&data).into_owned();
        let root = parse_html_document(text.as_bytes(), Some("UTF-8"), true, true, false);
        let s = match root {
            Ok(Some(r)) => r.tostring(Method::Xml, None, false, true),
            Ok(None) => "NONE".to_string(),
            Err(e) => format!("ERR {}", e),
        };
        let name = std::path::Path::new(path).file_name().unwrap().to_str().unwrap();
        std::fs::write(format!("{}/{}.xml", out_dir, name), s).unwrap();
    }
}
