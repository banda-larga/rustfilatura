//! The parts of CPython's http.cookiejar used by trafilatura: MozillaCookieJar loading
//! (ignore_discard/ignore_expires) and CookieJar.add_cookie_header with DefaultCookiePolicy.

use crate::pyre::Regex;
use crate::urlparse;
use indexmap::IndexMap;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: Option<String>,
    pub domain: String,
    pub domain_specified: bool,
    pub path: String,
    pub secure: bool,
    pub expires: Option<i64>,
    pub discard: bool,
}

impl Cookie {
    fn is_expired(&self, now: i64) -> bool {
        self.expires.map_or(false, |e| e <= now)
    }
}

/// domain -> path -> name -> cookie (insertion ordered like the Python dicts)
#[derive(Clone, Debug, Default)]
pub struct CookieJar {
    cookies: IndexMap<String, IndexMap<String, IndexMap<String, Cookie>>>,
}

static NETSCAPE_MAGIC: LazyLock<Regex> = LazyLock::new(|| Regex::new("#( Netscape)? HTTP Cookie File").unwrap());
static CUT_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::with_flags(r":\d+$", 0).unwrap());
static ESCAPED_CHAR: LazyLock<Regex> = LazyLock::new(|| Regex::new("%([0-9a-fA-F][0-9a-fA-F])").unwrap());

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl CookieJar {
    fn set_cookie(&mut self, c: Cookie) {
        self.cookies.entry(c.domain.clone()).or_default().entry(c.path.clone()).or_default().insert(c.name.clone(), c);
    }

    /// MozillaCookieJar.load(filename, ignore_discard=True, ignore_expires=True); errors leave
    /// the cookies read so far (LoadError is logged by the caller)
    pub fn load_mozilla(filename: &str) -> (CookieJar, Option<String>) {
        let mut jar = CookieJar::default();
        let content = match std::fs::read(filename) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => return (jar, Some(e.to_string())),
        };
        let mut lines = content.split_inclusive('\n');
        let first = lines.next().unwrap_or("");
        if !NETSCAPE_MAGIC.matches_at_start(first) {
            return (jar, Some(format!("{:?} does not look like a Netscape format cookies file", filename)));
        }
        for raw in lines {
            let mut line = raw;
            if let Some(rest) = line.strip_prefix("#HttpOnly_") {
                line = rest;
            }
            let line = line.strip_suffix('\n').unwrap_or(line);
            let stripped = crate::pystr::strip(line);
            if stripped.starts_with('#') || stripped.starts_with('$') || stripped.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() != 7 {
                return (jar, Some(format!("invalid Netscape format cookies file {:?}: {:?}", filename, line)));
            }
            let (domain, domain_specified, path, secure, expires, name, value) =
                (parts[0], parts[1] == "TRUE", parts[2], parts[3] == "TRUE", parts[4], parts[5], parts[6]);
            let (name, value) = if name.is_empty() { (value.to_string(), None) } else { (name.to_string(), Some(value.to_string())) };
            if domain_specified != domain.starts_with('.') {
                return (jar, Some(format!("invalid Netscape format cookies file {:?}: {:?}", filename, line)));
            }
            let (expires, discard) = if expires.is_empty() {
                (None, true)
            } else {
                match expires.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() => (Some(v.trunc() as i64), false),
                    Ok(_) => return (jar, Some(format!("invalid Netscape format cookies file {:?}: {:?}", filename, line))),
                    Err(_) => return (jar, Some(format!("invalid Netscape format cookies file {:?}: {:?}", filename, line))),
                }
            };
            jar.set_cookie(Cookie {
                name,
                value,
                domain: domain.to_string(),
                domain_specified,
                path: path.to_string(),
                secure,
                expires,
                discard,
            });
        }
        // trafilatura: an expiry of 0 marks a session cookie
        for d in jar.cookies.values_mut() {
            for p in d.values_mut() {
                for c in p.values_mut() {
                    if c.expires == Some(0) {
                        c.expires = None;
                        c.discard = true;
                    }
                }
            }
        }
        (jar, None)
    }

    /// value of the Cookie header CookieJar.add_cookie_header would set for `url`
    /// (Err for URLs urllib.request.Request rejects)
    pub fn cookie_header(&mut self, url: &str) -> Result<Option<String>, ()> {
        // urllib.request.Request(url): needs a "type:" prefix
        let colon = url.find(':').ok_or(())?;
        if url[..colon].contains('/') || colon == 0 {
            return Err(());
        }
        let scheme = url[..colon].to_lowercase();
        let now = now();
        let parsed = urlparse::urlparse(url).map_err(|_| ())?;
        let host = CUT_PORT.sub("", &parsed.netloc, 1).to_lowercase();
        let req_host = host.clone();
        let erhn = if req_host.contains('.') { req_host.clone() } else { format!("{}.local", req_host) };
        let path = {
            let parts = urlparse::urlsplit(url).map_err(|_| ())?;
            let p = urlparse::quote(&parts.path, "%/;:@&=+$,!~*'()");
            let p = ESCAPED_CHAR.sub_fn(&p, 0, |m| format!("%{}", m.group(1).unwrap_or("").to_uppercase()));
            if p.starts_with('/') {
                p
            } else {
                format!("/{}", p)
            }
        };
        let dot = |s: &str| if s.starts_with('.') { s.to_string() } else { format!(".{}", s) };
        let (dreq, derhn) = (dot(&req_host), dot(&erhn));
        let mut selected: Vec<Cookie> = Vec::new();
        for (domain, by_path) in &self.cookies {
            let dotdomain = if !domain.is_empty() && !domain.starts_with('.') { format!(".{}", domain) } else { domain.clone() };
            if !(dreq.ends_with(&dotdomain) || derhn.ends_with(&dotdomain)) {
                continue;
            }
            for (cpath, by_name) in by_path {
                let plen = cpath.len();
                let path_ok = path == *cpath || (path.starts_with(cpath.as_str()) && (cpath.ends_with('/') || path.get(plen..plen + 1) == Some("/")));
                if !path_ok {
                    continue;
                }
                for c in by_name.values() {
                    if c.secure && scheme != "https" && scheme != "wss" {
                        continue;
                    }
                    if c.is_expired(now) {
                        continue;
                    }
                    let cdot = if !c.domain.is_empty() && !c.domain.starts_with('.') { format!(".{}", c.domain) } else { c.domain.clone() };
                    // return_ok_domain (Netscape cookie): ("." + erhn).endswith(dotdomain)
                    if !format!(".{}", erhn).ends_with(&cdot) {
                        continue;
                    }
                    selected.push(c.clone());
                }
            }
        }
        // _cookie_attrs: longest paths first (stable)
        selected.sort_by(|a, b| b.path.len().cmp(&a.path.len()));
        let attrs: Vec<String> = selected
            .iter()
            .map(|c| match &c.value {
                None => c.name.clone(),
                Some(v) => format!("{}={}", c.name, v),
            })
            .collect();
        // clear_expired_cookies
        for d in self.cookies.values_mut() {
            for p in d.values_mut() {
                p.retain(|_, c| !c.is_expired(now));
            }
        }
        Ok(if attrs.is_empty() { None } else { Some(attrs.join("; ")) })
    }
}

type SharedJar = std::sync::Arc<Mutex<CookieJar>>;
static COOKIE_CACHE: LazyLock<Mutex<Vec<(String, SharedJar)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// _load_cookie_file (lru_cache(maxsize=4))
pub fn load_cookie_file(filename: &str) -> SharedJar {
    let mut cache = COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = cache.iter().position(|(f, _)| f == filename) {
        let e = cache.remove(pos);
        cache.push(e.clone());
        return e.1;
    }
    let (jar, err) = CookieJar::load_mozilla(filename);
    if let Some(e) = err {
        if std::env::var_os("RUSTFILATURA_LOG").is_some() {
            eprintln!("cannot load cookie file: {} {}", filename, e);
        }
    }
    let jar: SharedJar = std::sync::Arc::new(Mutex::new(jar));
    cache.push((filename.to_string(), jar.clone()));
    if cache.len() > 4 {
        cache.remove(0);
    }
    jar
}

/// _load_cookie_file.cache_clear()
pub fn clear_cookie_cache() {
    COOKIE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
