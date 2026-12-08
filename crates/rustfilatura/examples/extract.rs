use rustfilatura::core::extract;
use rustfilatura::dom::ArenaScope;
use rustfilatura::settings::{Extractor, ExtractorArgs};
use rustfilatura::utils::HtmlInput;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut a = ExtractorArgs::default();
    let mut out_dir = String::new();
    let mut files = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => { i += 1; a.output_format = Some(args[i].clone()); }
            "--fast" => a.fast = true,
            "--precision" => a.precision = true,
            "--recall" => a.recall = true,
            "--no-comments" => a.comments = Some(false),
            "--no-tables" => a.tables = Some(false),
            "--images" => a.images = true,
            "--links" => a.links = true,
            "--formatting" => a.formatting = Some(true),
            "--metadata" => a.with_metadata = true,
            "--out" => { i += 1; out_dir = args[i].clone(); }
            "--list" => { i += 1; files.extend(std::fs::read_to_string(&args[i]).unwrap().lines().map(|s| s.to_string())); }
            f => files.push(f.to_string()),
        }
        i += 1;
    }
    let options = Extractor::new(a).unwrap();
    for path in files {
        let _scope = ArenaScope::new();
        let data = std::fs::read(&path).unwrap();
        let r = extract(HtmlInput::Bytes(&data), None, None, &options, None);
        let s = match r {
            Ok(Some(t)) => t,
            Ok(None) => "<<NONE>>".to_string(),
            Err(e) => format!("<<ERROR {:?}>>", e.kind),
        };
        let name = std::path::Path::new(&path).file_name().unwrap().to_str().unwrap().to_string();
        std::fs::write(format!("{}/{}.out", out_dir, name), s).unwrap();
    }
    rustfilatura::xpath::profile_report();
}
