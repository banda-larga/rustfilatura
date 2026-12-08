fn main() {
    let p = std::env::args().nth(1).unwrap();
    let s = std::fs::read_to_string(&p).unwrap();
    println!("{} {}", rustfilatura::charset_normalizer::mess_ratio(&s, 0.2), rustfilatura::charset_normalizer::mess_ratio(&s, 1.0));
}
