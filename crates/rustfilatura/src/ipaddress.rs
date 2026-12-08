//! Port of the parts of CPython 3.12 `ipaddress` used by courlan / urllib.parse.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpAddr {
    V4(u32),
    V6(u128, Option<String>),
}

fn parse_octet(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.len() > 3 {
        return None;
    }
    if s != "0" && s.starts_with('0') {
        return None;
    }
    let v: u32 = s.parse().ok()?;
    if v > 255 {
        return None;
    }
    Some(v)
}

pub fn parse_v4(s: &str) -> Option<u32> {
    if s.is_empty() || s.contains('/') {
        return None;
    }
    let octets: Vec<&str> = s.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let mut v: u32 = 0;
    for o in octets {
        v = (v << 8) | parse_octet(o)?;
    }
    Some(v)
}

fn parse_hextet(s: &str) -> Option<u128> {
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) || s.len() > 4 || s.is_empty() {
        return None;
    }
    u128::from_str_radix(s, 16).ok()
}

pub fn parse_v6(ip_str: &str) -> Option<(u128, Option<String>)> {
    if ip_str.contains('/') {
        return None;
    }
    let (addr, scope) = match ip_str.find('%') {
        None => (ip_str, None),
        Some(i) => {
            let scope = &ip_str[i + 1..];
            if scope.is_empty() || scope.contains('%') {
                return None;
            }
            (&ip_str[..i], Some(scope.to_string()))
        }
    };
    if addr.is_empty() || addr.chars().count() > 45 {
        return None;
    }
    // split(':', maxsplit=9)
    let mut parts: Vec<String> = addr.splitn(10, ':').map(|s| s.to_string()).collect();
    if parts.len() < 3 {
        return None;
    }
    if parts.last().unwrap().contains('.') {
        let v4 = parse_v4(&parts.pop().unwrap())?;
        parts.push(format!("{:x}", (v4 >> 16) & 0xFFFF));
        parts.push(format!("{:x}", v4 & 0xFFFF));
    }
    if parts.len() > 9 {
        return None;
    }
    let mut skip_index = None;
    for i in 1..parts.len() - 1 {
        if parts[i].is_empty() {
            if skip_index.is_some() {
                return None;
            }
            skip_index = Some(i);
        }
    }
    let (parts_hi, parts_lo, parts_skipped);
    if let Some(si) = skip_index {
        let mut hi = si;
        let mut lo = parts.len() - si - 1;
        if parts[0].is_empty() {
            hi -= 1;
            if hi > 0 {
                return None;
            }
        }
        if parts.last().unwrap().is_empty() {
            lo -= 1;
            if lo > 0 {
                return None;
            }
        }
        let skipped = 8i32 - (hi + lo) as i32;
        if skipped < 1 {
            return None;
        }
        parts_hi = hi;
        parts_lo = lo;
        parts_skipped = skipped as u32;
    } else {
        if parts.len() != 8 || parts[0].is_empty() || parts.last().unwrap().is_empty() {
            return None;
        }
        parts_hi = parts.len();
        parts_lo = 0;
        parts_skipped = 0;
    }
    let mut ip: u128 = 0;
    for p in parts.iter().take(parts_hi) {
        ip = (ip << 16) | parse_hextet(p)?;
    }
    ip = ip.checked_shl(16 * parts_skipped).unwrap_or(0);
    let n = parts.len();
    for p in parts.iter().skip(n - parts_lo) {
        ip = (ip << 16) | parse_hextet(p)?;
    }
    Some((ip, scope))
}

/// ipaddress.ip_address(str)
pub fn ip_address(s: &str) -> Option<IpAddr> {
    if let Some(v) = parse_v4(s) {
        return Some(IpAddr::V4(v));
    }
    parse_v6(s).map(|(v, sc)| IpAddr::V6(v, sc))
}

fn v4_str(v: u32) -> String {
    format!("{}.{}.{}.{}", v >> 24, (v >> 16) & 255, (v >> 8) & 255, v & 255)
}

fn v6_str_from_int(ip: u128) -> String {
    let mut hextets: Vec<String> = (0..8).rev().map(|i| format!("{:x}", (ip >> (i * 16)) & 0xFFFF)).collect();
    // _compress_hextets
    let (mut best_start, mut best_len, mut start, mut len) = (-1i32, 0i32, -1i32, 0i32);
    for (index, h) in hextets.iter().enumerate() {
        if h == "0" {
            len += 1;
            if start == -1 {
                start = index as i32;
            }
            if len > best_len {
                best_len = len;
                best_start = start;
            }
        } else {
            len = 0;
            start = -1;
        }
    }
    if best_len > 1 {
        let end = (best_start + best_len) as usize;
        if end == hextets.len() {
            hextets.push(String::new());
        }
        hextets.splice(best_start as usize..end, [String::new()]);
        if best_start == 0 {
            hextets.insert(0, String::new());
        }
    }
    hextets.join(":")
}

impl std::fmt::Display for IpAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpAddr::V4(v) => write!(f, "{}", v4_str(*v)),
            IpAddr::V6(ip, scope) => {
                let s = if (ip >> 32) == 0xFFFF {
                    format!("{}:{}", v6_str_from_int(ip >> 32), v4_str((*ip & 0xFFFF_FFFF) as u32))
                } else {
                    v6_str_from_int(*ip)
                };
                match scope {
                    Some(sc) if !sc.is_empty() => write!(f, "{}%{}", s, sc),
                    _ => write!(f, "{}", s),
                }
            }
        }
    }
}

/// str(ipaddress.ip_address(candidate)) or None
pub fn canonical_ip(candidate: &str) -> Option<String> {
    ip_address(candidate).map(|ip| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ips() {
        assert_eq!(canonical_ip("1.2.3.4").unwrap(), "1.2.3.4");
        assert!(canonical_ip("01.2.3.4").is_none());
        assert_eq!(canonical_ip("2001:DB8:0:0:0:0:0:1").unwrap(), "2001:db8::1");
        assert_eq!(canonical_ip("::ffff:1.2.3.4").unwrap(), "::ffff:1.2.3.4");
        assert_eq!(canonical_ip("::").unwrap(), "::");
        assert_eq!(canonical_ip("1::").unwrap(), "1::");
    }
}
