//! Bundled data files.
use std::sync::OnceLock;

pub const TEI_DTD: &str = include_str!("data/tei_corpus.dtd");

/// Path of the TEI DTD on disk (written once to the temp directory)
pub fn tei_dtd_path() -> String {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(|| {
        let p = std::env::temp_dir().join(format!("rustfilatura_tei_corpus_{}.dtd", std::process::id()));
        let _ = std::fs::write(&p, TEI_DTD);
        p.to_string_lossy().into_owned()
    })
    .clone()
}
