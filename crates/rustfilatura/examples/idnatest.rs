use std::io::BufRead;
fn main() {
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let s: String = line.split(' ').filter(|x| !x.is_empty()).map(|h| char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap()).collect();
        let enc = String::from_utf8(rustfilatura::idna::punycode_encode(&s)).unwrap();
        let idna = match rustfilatura::idna::idna_encode(&s) { Ok(v) => String::from_utf8(v).unwrap(), Err(_) => "ERR".into() };
        let dec = match rustfilatura::idna::punycode_decode(&enc) { Ok(v) => v.iter().map(|c| format!("{:x}", c)).collect::<Vec<_>>().join(" "), Err(_) => "ERR".into() };
        println!("{}|{}|{}", enc, idna, dec);
    }
}
