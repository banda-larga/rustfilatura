//! json.dumps(..., ensure_ascii=False) for flat string dictionaries.

pub fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub struct JsonWriter {
    fields: Vec<(String, Option<String>)>,
}

impl Default for JsonWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl JsonWriter {
    pub fn new() -> Self {
        JsonWriter { fields: Vec::new() }
    }
    pub fn field_opt(&mut self, k: &str, v: Option<&str>) {
        self.fields.push((k.to_string(), v.map(|s| s.to_string())));
    }
    pub fn field_str(&mut self, k: &str, v: &str) {
        self.fields.push((k.to_string(), Some(v.to_string())));
    }
    /// assign to an existing key (keeps its position) or append
    pub fn replace_str(&mut self, k: &str, v: &str) {
        if let Some(f) = self.fields.iter_mut().find(|(kk, _)| kk == k) {
            f.1 = Some(v.to_string());
        } else {
            self.field_str(k, v);
        }
    }
    pub fn finish(self) -> String {
        let mut out = String::from("{");
        for (i, (k, v)) in self.fields.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            dump_str(k, &mut out);
            out.push_str(": ");
            match v {
                None => out.push_str("null"),
                Some(s) => dump_str(s, &mut out),
            }
        }
        out.push('}');
        out
    }
}
