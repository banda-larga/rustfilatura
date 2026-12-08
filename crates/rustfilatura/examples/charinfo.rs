use std::io::Write;
fn main() {
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for cp in 0u32..0x110000 {
        if let Some(c) = char::from_u32(cp) {
            writeln!(out, "{:x} {}", cp, rustfilatura::charset_normalizer::char_info_line(c)).unwrap();
        }
    }
}
