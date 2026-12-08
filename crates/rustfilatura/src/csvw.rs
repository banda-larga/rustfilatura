//! csv.writer(delimiter=..., quoting=csv.QUOTE_MINIMAL) for one row (lineterminator "\r\n").

pub fn write_row(fields: &[String], delim: char) -> String {
    let mut out = String::new();
    let single_empty = fields.len() == 1 && fields[0].is_empty();
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(delim);
        }
        let needs_quotes = single_empty
            || f.contains(delim)
            || f.contains('"')
            || f.contains('\r')
            || f.contains('\n');
        if needs_quotes {
            out.push('"');
            out.push_str(&f.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(f);
        }
    }
    out.push_str("\r\n");
    out
}
