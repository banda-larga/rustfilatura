// Builds the vendored libxml2 2.14.6 (the exact version bundled by lxml 6.2.1).
fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("libxml2");
    let sources = [
        "buf.c", "chvalid.c", "dict.c", "entities.c", "encoding.c", "error.c", "globals.c",
        "hash.c", "list.c", "parser.c", "parserInternals.c", "SAX2.c", "threads.c", "tree.c",
        "uri.c", "valid.c", "xmlIO.c", "xmlmemory.c", "xmlstring.c", "HTMLparser.c",
        "HTMLtree.c", "xmlsave.c", "pattern.c", "xmlregexp.c", "xmlunicode.c", "xpath.c",
        "c14n.c", "trs_shim.c",
    ];
    let mut build = cc::Build::new();
    build
        .include(&dir)
        .include(dir.join("include"))
        .define("LIBXML_STATIC", None)
        .define("_REENTRANT", None)
        .warnings(false)
        .opt_level(2);
    for s in sources.iter() {
        build.file(dir.join(s));
        println!("cargo:rerun-if-changed=libxml2/{}", s);
    }
    build.compile("xml2");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // BCryptGenRandom (dict.c)
        println!("cargo:rustc-link-lib=bcrypt");
    }
    println!("cargo:include={}", dir.join("include").display());
    println!("cargo:rerun-if-changed=build.rs");
}
