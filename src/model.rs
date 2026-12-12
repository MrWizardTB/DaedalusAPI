//! Requests, collections and environments (TOML), `{{var}}` substitution,
//! the curl configuration a request becomes, response parsing, JSON
//! pretty-printing, and import from / export to a curl command line.
//! No UI and no I/O here except [`crate::store`] and [`crate::send`].

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl Method {
    pub const ALL: [Self; 7] = [
        Self::Get,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Head,
        Self::Options,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(s))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

impl Default for KeyValue {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
            enabled: true,
        }
    }
}

impl KeyValue {
    pub fn new(key: &str, value: &str) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            enabled: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKind {
    #[default]
    None,
    Json,
    /// `application/x-www-form-urlencoded` from [`Request::form`].
    Form,
    Raw,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Auth {
    #[default]
    None,
    Bearer {
        token: String,
    },
    Basic {
        user: String,
        password: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub name: String,
    pub method: Method,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body_kind: BodyKind,
    /// JSON or raw text.
    pub body: String,
    pub form: Vec<KeyValue>,
    pub auth: Auth,
    pub follow_redirects: bool,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            name: "New request".into(),
            method: Method::Get,
            url: String::new(),
            params: Vec::new(),
            headers: Vec::new(),
            body_kind: BodyKind::None,
            body: String::new(),
            form: Vec::new(),
            auth: Auth::None,
            follow_redirects: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collection {
    pub name: String,
    pub requests: Vec<Request>,
}

/// Variables for `{{name}}`. A value `$env:NAME` is read from the
/// environment when sending, so secrets need not be stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub name: String,
    pub vars: Vec<KeyValue>,
}

impl Environment {
    /// Enabled variables with `$env:` values resolved by `env`.
    pub fn resolved(&self, env: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
        self.vars
            .iter()
            .filter(|v| v.enabled && !v.key.trim().is_empty())
            .map(|v| {
                let value = match v.value.strip_prefix("$env:") {
                    Some(name) => env(name.trim()).unwrap_or_default(),
                    None => v.value.clone(),
                };
                (v.key.trim().to_owned(), value)
            })
            .collect()
    }
}

/// Replace `{{name}}` with its value; unknown names stay and are listed.
pub fn substitute(text: &str, vars: &[(String, String)]) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut missing = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                let name = after[..j].trim();
                match vars.iter().rev().find(|(k, _)| k == name) {
                    Some((_, v)) => out.push_str(v),
                    None => {
                        if !missing.iter().any(|m| m == name) {
                            missing.push(name.to_owned());
                        }
                        out.push_str(&rest[i..i + 2 + j + 2]);
                    }
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    (out, missing)
}

/// Percent-encode for a query string or form body (RFC 3986 unreserved
/// characters stay).
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
                {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form_body(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Standard base64 (for Basic auth).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A request with variables filled in, ready for curl.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub follow_redirects: bool,
}

impl Request {
    /// Fill in variables, add the query parameters, the auth and content
    /// type headers. Refuses URLs that are not http(s) and names that are
    /// still unknown.
    pub fn prepare(&self, vars: &[(String, String)]) -> Result<Prepared, String> {
        let mut missing = Vec::new();
        let mut sub = |s: &str| {
            let (v, m) = substitute(s, vars);
            for x in m {
                if !missing.contains(&x) {
                    missing.push(x);
                }
            }
            v
        };
        let mut url = sub(self.url.trim());
        let pairs =
            |list: &[KeyValue], sub: &mut dyn FnMut(&str) -> String| -> Vec<(String, String)> {
                list.iter()
                    .filter(|kv| kv.enabled && !kv.key.trim().is_empty())
                    .map(|kv| (sub(kv.key.trim()), sub(&kv.value)))
                    .collect()
            };
        let params = pairs(&self.params, &mut sub);
        let mut headers = pairs(&self.headers, &mut sub);
        match &self.auth {
            Auth::None => {}
            Auth::Bearer { token } => {
                headers.push(("Authorization".into(), format!("Bearer {}", sub(token))));
            }
            Auth::Basic { user, password } => {
                let creds = format!("{}:{}", sub(user), sub(password));
                headers.push((
                    "Authorization".into(),
                    format!("Basic {}", base64(creds.as_bytes())),
                ));
            }
        }
        let has =
            |h: &[(String, String)], k: &str| h.iter().any(|(n, _)| n.eq_ignore_ascii_case(k));
        let body = match self.body_kind {
            BodyKind::None => None,
            BodyKind::Json => {
                if !has(&headers, "content-type") {
                    headers.push(("Content-Type".into(), "application/json".into()));
                }
                Some(sub(&self.body))
            }
            BodyKind::Raw => Some(sub(&self.body)),
            BodyKind::Form => {
                if !has(&headers, "content-type") {
                    headers.push((
                        "Content-Type".into(),
                        "application/x-www-form-urlencoded".into(),
                    ));
                }
                Some(form_body(&pairs(&self.form, &mut sub)))
            }
        };
        if !missing.is_empty() {
            return Err(format!("Unknown variables: {}", missing.join(", ")));
        }
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            if lower.contains("://") {
                return Err("Only http:// and https:// URLs are sent".into());
            }
            if url.is_empty() {
                return Err("Enter a URL".into());
            }
            url = format!("http://{url}");
        }
        if !params.is_empty() {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&form_body(&params));
        }
        for (k, v) in &headers {
            if k.contains([':', '\n', '\r']) || v.contains(['\n', '\r']) {
                return Err(format!(
                    "Header {k:?} has a line break or colon in its name"
                ));
            }
        }
        Ok(Prepared {
            method: self.method,
            url,
            headers,
            body,
            follow_redirects: self.follow_redirects,
        })
    }
}

/// A value for a curl config file: double-quoted with escapes.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Marker between the body and curl's `--write-out` numbers.
pub const WRITE_OUT: &str =
    "\n__daedalus_api__ %{http_code} %{time_total} %{size_download} %{num_redirects}";

/// The curl config (read from stdin with `--config -`, so nothing secret
/// is on the command line) for a prepared request; headers go to
/// `header_file`, the body to stdout.
pub fn curl_config(p: &Prepared, header_file: &str, timeout_s: u32) -> String {
    let mut c = String::new();
    let mut line = |k: &str, v: &str| c.push_str(&format!("{k} = {}\n", quote(v)));
    line("url", &p.url);
    line("proto", "=http,https");
    line("max-time", &timeout_s.to_string());
    line("dump-header", header_file);
    line("write-out", WRITE_OUT);
    line("user-agent", "Daedalus API");
    match p.method {
        Method::Head => line("head", ""),
        Method::Get if p.body.is_none() => {}
        m => line("request", m.as_str()),
    }
    if p.follow_redirects {
        line("location", "");
        line("proto-redir", "=http,https");
    }
    for (k, v) in &p.headers {
        line("header", &format!("{k}: {v}"));
    }
    if let Some(b) = &p.body {
        line("data-binary", b);
    }
    // `head` and `location` are switches: write them bare.
    c.replace("head = \"\"\n", "head\n")
        .replace("location = \"\"\n", "location\n")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub time_ms: u64,
    pub size: u64,
    pub redirects: u32,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    pub fn content_type(&self) -> &str {
        self.headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map_or("", |(_, v)| v.as_str())
    }

    pub fn is_json(&self) -> bool {
        self.content_type().contains("json")
            || matches!(self.body.trim_start().chars().next(), Some('{' | '['))
    }
}

/// Split curl's stdout and the header dump into a response. With
/// redirects, the header file holds one block per hop: the last one wins.
pub fn parse_response(stdout: &str, header_dump: &str) -> Result<Response, String> {
    let at = stdout
        .rfind("\n__daedalus_api__ ")
        .ok_or("curl gave no response")?;
    let body = stdout[..at].to_owned();
    let nums: Vec<&str> = stdout[at..]
        .trim()
        .trim_start_matches("__daedalus_api__")
        .split_whitespace()
        .collect();
    let status: u16 = nums.first().and_then(|s| s.parse().ok()).unwrap_or(0);
    let time_ms = nums
        .get(1)
        .and_then(|s| s.parse::<f64>().ok())
        .map_or(0, |t| (t * 1000.0).round() as u64);
    let size = nums.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let redirects = nums.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let block = header_dump
        .replace("\r\n", "\n")
        .split("\n\n")
        .filter(|b| b.trim_start().starts_with("HTTP/"))
        .last()
        .unwrap_or("")
        .to_owned();
    let mut lines = block.lines();
    let reason = lines
        .next()
        .and_then(|l| l.splitn(3, ' ').nth(2))
        .unwrap_or("")
        .trim()
        .to_owned();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Ok(Response {
        status,
        reason,
        time_ms,
        size,
        redirects,
        headers,
        body,
    })
}

/// Re-indent JSON text (keys keep their order); `None` when it is not JSON.
pub fn pretty_json(text: &str) -> Option<String> {
    let t = text.trim();
    if !matches!(t.chars().next(), Some('{' | '[')) {
        return None;
    }
    let mut out = String::with_capacity(t.len() * 2);
    let mut depth: usize = 0;
    let mut in_str = false;
    let mut esc = false;
    let mut chars = t.chars().peekable();
    let nl = |out: &mut String, d: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(d));
    };
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                // Empty object or array stays on one line.
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('}' | ']')) {
                    out.push(chars.next()?);
                } else {
                    depth += 1;
                    nl(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.checked_sub(1)?;
                nl(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                nl(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    (depth == 0 && !in_str).then_some(out)
}

/// Split a shell-like command line (quotes, backslashes, `\` newlines).
fn words(cmd: &str) -> Result<Vec<String>, String> {
    let cmd = cmd.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut it = cmd.chars();
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                has = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => return Err("unclosed '".into()),
                    }
                }
            }
            '"' => {
                has = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(x @ ('"' | '\\' | '$' | '`')) => cur.push(x),
                            Some(x) => {
                                cur.push('\\');
                                cur.push(x);
                            }
                            None => return Err("unclosed \"".into()),
                        },
                        Some(x) => cur.push(x),
                        None => return Err("unclosed \"".into()),
                    }
                }
            }
            '\\' => {
                if let Some(x) = it.next() {
                    cur.push(x);
                    has = true;
                }
            }
            c if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// A request from a `curl …` command line (as browsers' "Copy as cURL"
/// write it).
pub fn import_curl(cmd: &str) -> Result<Request, String> {
    let w = words(cmd.trim())?;
    let mut it = w.into_iter().peekable();
    if it.peek().map(String::as_str) == Some("curl") {
        it.next();
    }
    let mut r = Request {
        name: "Imported".into(),
        follow_redirects: false,
        ..Default::default()
    };
    let mut data: Vec<String> = Vec::new();
    let mut get = false;
    let mut url = None;
    let mut explicit_method = None;
    let mut json = false;
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "-X" | "--request" => explicit_method = Some(val(&a)?),
            "-H" | "--header" => {
                let h = val(&a)?;
                if let Some((k, v)) = h.split_once(':') {
                    r.headers.push(KeyValue::new(k.trim(), v.trim()));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii" => {
                data.push(val(&a)?)
            }
            "--data-urlencode" => {
                let d = val(&a)?;
                data.push(match d.split_once('=') {
                    Some((k, v)) => format!("{k}={}", encode(v)),
                    None => encode(&d),
                });
            }
            "--json" => {
                json = true;
                data.push(val(&a)?);
            }
            "-u" | "--user" => {
                let u = val(&a)?;
                let (user, pass) = u.split_once(':').unwrap_or((&u, ""));
                r.auth = Auth::Basic {
                    user: user.into(),
                    password: pass.into(),
                };
            }
            "-A" | "--user-agent" => r.headers.push(KeyValue::new("User-Agent", &val(&a)?)),
            "-b" | "--cookie" => r.headers.push(KeyValue::new("Cookie", &val(&a)?)),
            "-e" | "--referer" => r.headers.push(KeyValue::new("Referer", &val(&a)?)),
            "--url" => url = Some(val(&a)?),
            "-G" | "--get" => get = true,
            "-I" | "--head" => explicit_method = Some("HEAD".into()),
            "-L" | "--location" => r.follow_redirects = true,
            // Switches without a value that change nothing here.
            "--compressed" | "-s" | "--silent" | "-S" | "--show-error" | "-k" | "--insecure"
            | "-i" | "--include" | "-v" | "--verbose" | "-f" | "--fail" => {}
            s if s.starts_with('-') => {
                // Unknown option: skip its value when it looks like one.
                if it
                    .peek()
                    .is_some_and(|n| !n.starts_with('-') && !n.contains("://"))
                    && s.starts_with("--")
                {
                    it.next();
                }
            }
            _ => url = Some(a),
        }
    }
    let url = url.ok_or("No URL in the command")?;
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b.to_owned(), Some(q.to_owned())),
        None => (url.clone(), None),
    };
    r.url = base;
    let add_params = |q: &str, r: &mut Request| {
        for part in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            r.params.push(KeyValue::new(&decode(k), &decode(v)));
        }
    };
    if let Some(q) = query {
        add_params(&q, &mut r);
    }
    if get {
        for d in &data {
            add_params(d, &mut r);
        }
        data.clear();
    }
    if !data.is_empty() {
        let body = data.join("&");
        let ct = r
            .headers
            .iter()
            .find(|h| h.key.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.to_ascii_lowercase())
            .unwrap_or_default();
        if json
            || ct.contains("json")
            || matches!(body.trim_start().chars().next(), Some('{' | '['))
        {
            r.body_kind = BodyKind::Json;
            r.body = pretty_json(&body).unwrap_or(body);
            if json && ct.is_empty() {
                r.headers
                    .push(KeyValue::new("Content-Type", "application/json"));
            }
        } else if ct.is_empty() || ct.contains("x-www-form-urlencoded") {
            r.body_kind = BodyKind::Form;
            for part in body.split('&').filter(|p| !p.is_empty()) {
                let (k, v) = part.split_once('=').unwrap_or((part, ""));
                r.form.push(KeyValue::new(&decode(k), &decode(v)));
            }
            r.headers
                .retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
        } else {
            r.body_kind = BodyKind::Raw;
            r.body = body;
        }
    }
    r.method = match explicit_method {
        Some(m) => Method::parse(&m).ok_or(format!("Unknown method {m}"))?,
        None if r.body_kind != BodyKind::None => Method::Post,
        None => Method::Get,
    };
    r.name = format!("{} {}", r.method.as_str(), short_name(&r.url));
    Ok(r)
}

/// `https://api.x.com/v1/users` → `/v1/users`.
pub fn short_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    match rest.find('/') {
        Some(i) => rest[i..].to_owned(),
        None => rest.to_owned(),
    }
}

/// The request as a `curl` command line (variables filled in).
pub fn export_curl(p: &Prepared) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut out = format!("curl -X {} {}", p.method.as_str(), q(&p.url));
    if p.follow_redirects {
        out.push_str(" -L");
    }
    for (k, v) in &p.headers {
        out.push_str(&format!(" \\\n  -H {}", q(&format!("{k}: {v}"))));
    }
    if let Some(b) = &p.body {
        out.push_str(&format!(" \\\n  --data-binary {}", q(b)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn variables_and_environment() {
        let (s, m) = substitute(
            "{{base}}/users/{{ id }}?x={{nope}}",
            &vars(&[("base", "https://a.io"), ("id", "7")]),
        );
        assert_eq!(s, "https://a.io/users/7?x={{nope}}");
        assert_eq!(m, ["nope"]);
        let env = Environment {
            name: "dev".into(),
            vars: vec![
                KeyValue::new("token", "$env:API_TOKEN"),
                KeyValue {
                    enabled: false,
                    ..KeyValue::new("off", "x")
                },
            ],
        };
        let r = env.resolved(&|n| (n == "API_TOKEN").then(|| "s3cret".to_string()));
        assert_eq!(r, vars(&[("token", "s3cret")]));
    }

    #[test]
    fn prepare_adds_params_auth_and_body() {
        let r = Request {
            method: Method::Post,
            url: "{{base}}/search".into(),
            params: vec![
                KeyValue::new("q", "a b&c"),
                KeyValue {
                    enabled: false,
                    ..KeyValue::new("x", "1")
                },
            ],
            headers: vec![KeyValue::new("Accept", "application/json")],
            body_kind: BodyKind::Json,
            body: "{\"id\": {{id}}}".into(),
            auth: Auth::Basic {
                user: "Aladdin".into(),
                password: "open sesame".into(),
            },
            ..Default::default()
        };
        let p = r
            .prepare(&vars(&[("base", "https://api.test"), ("id", "3")]))
            .unwrap();
        assert_eq!(p.url, "https://api.test/search?q=a%20b%26c");
        assert!(p.headers.contains(&(
            "Authorization".into(),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==".into()
        )));
        assert!(
            p.headers
                .contains(&("Content-Type".into(), "application/json".into()))
        );
        assert_eq!(p.body.as_deref(), Some("{\"id\": 3}"));
        // Unknown variables, other schemes and header injection are refused.
        assert!(r.prepare(&[]).unwrap_err().contains("base"));
        let file = Request {
            url: "file:///etc/passwd".into(),
            ..Default::default()
        };
        assert!(file.prepare(&[]).is_err());
        let bad = Request {
            url: "https://x".into(),
            headers: vec![KeyValue::new("X", "a\r\nInjected: 1")],
            ..Default::default()
        };
        assert!(bad.prepare(&[]).is_err());
        let bare = Request {
            url: "localhost:8080/x".into(),
            ..Default::default()
        };
        assert_eq!(bare.prepare(&[]).unwrap().url, "http://localhost:8080/x");
        let form = Request {
            method: Method::Post,
            url: "https://x".into(),
            body_kind: BodyKind::Form,
            form: vec![KeyValue::new("a", "1 2"), KeyValue::new("b", "é")],
            auth: Auth::Bearer {
                token: "{{t}}".into(),
            },
            ..Default::default()
        };
        let p = form.prepare(&vars(&[("t", "abc")])).unwrap();
        assert_eq!(p.body.as_deref(), Some("a=1%202&b=%C3%A9"));
        assert!(
            p.headers
                .contains(&("Authorization".into(), "Bearer abc".into()))
        );
    }

    #[test]
    fn curl_config_and_response() {
        let p = Prepared {
            method: Method::Post,
            url: "https://x.test/a".into(),
            headers: vec![("A".into(), "say \"hi\"".into())],
            body: Some("line1\nline2".into()),
            follow_redirects: true,
        };
        let c = curl_config(&p, "/tmp/h", 30);
        assert!(c.contains("url = \"https://x.test/a\"\n"));
        assert!(c.contains("request = \"POST\"\n"));
        assert!(c.contains("header = \"A: say \\\"hi\\\"\"\n"));
        assert!(c.contains("data-binary = \"line1\\nline2\"\n"));
        assert!(c.contains("\nlocation\n") && c.contains("proto = \"=http,https\""));
        let head = curl_config(
            &Prepared {
                method: Method::Head,
                body: None,
                follow_redirects: false,
                ..p
            },
            "/tmp/h",
            5,
        );
        assert!(head.contains("\nhead\n") && !head.contains("request ="));

        let dump = "HTTP/1.1 301 Moved\r\nLocation: /b\r\n\r\nHTTP/2 200 OK\r\ncontent-type: application/json\r\nx-a: 1\r\n\r\n";
        let r = parse_response("{\"a\":1}\n__daedalus_api__ 200 0.123456 7 1", dump).unwrap();
        assert_eq!((r.status, r.time_ms, r.size, r.redirects), (200, 123, 7, 1));
        assert_eq!(r.reason, "OK");
        assert_eq!(r.headers.len(), 2);
        assert!(r.is_json());
        assert_eq!(r.body, "{\"a\":1}");
        assert!(parse_response("garbage", "").is_err());
    }

    #[test]
    fn json_pretty_printing() {
        assert_eq!(
            pretty_json(r#"{"b":1,"a":[1,2,{}],"s":"x,{\"y\":[]}","e":[]}"#).unwrap(),
            "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2,\n    {}\n  ],\n  \"s\": \"x,{\\\"y\\\":[]}\",\n  \"e\": []\n}"
        );
        assert_eq!(pretty_json("plain"), None);
        assert_eq!(pretty_json("{]]"), None);
    }

    #[test]
    fn curl_import_and_export() {
        let r = import_curl(
            "curl 'https://api.test/v1/items?limit=10&q=a%20b' \\\n  -H 'Authorization: Bearer xyz' \\\n  -H \"Content-Type: application/json\" \\\n  --data-raw '{\"name\":\"box\"}' --compressed",
        )
        .unwrap();
        assert_eq!(r.method, Method::Post);
        assert_eq!(r.url, "https://api.test/v1/items");
        assert_eq!(
            r.params,
            [KeyValue::new("limit", "10"), KeyValue::new("q", "a b")]
        );
        assert_eq!(r.body_kind, BodyKind::Json);
        assert_eq!(r.body, "{\n  \"name\": \"box\"\n}");
        assert_eq!(r.headers.len(), 2);
        assert_eq!(r.name, "POST /v1/items");

        let f = import_curl("curl -X PUT -u bob:pw -d a=1 -d b=x%20y https://h/x").unwrap();
        assert_eq!(f.method, Method::Put);
        assert_eq!(f.body_kind, BodyKind::Form);
        assert_eq!(f.form, [KeyValue::new("a", "1"), KeyValue::new("b", "x y")]);
        assert_eq!(
            f.auth,
            Auth::Basic {
                user: "bob".into(),
                password: "pw".into()
            }
        );
        let g = import_curl("curl -G https://h/s -d q=1").unwrap();
        assert_eq!((g.method, g.params.len()), (Method::Get, 1));
        assert!(import_curl("curl -H 'X: 1'").is_err());

        let p = f.prepare(&[]).unwrap();
        let out = export_curl(&p);
        assert!(out.starts_with("curl -X PUT 'https://h/x'"));
        assert!(out.contains("--data-binary 'a=1&b=x%20y'"));
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(decode("a%2Fb+c"), "a/b c");
    }

    #[test]
    fn collections_round_trip_as_toml() {
        let c = Collection {
            name: "Shop".into(),
            requests: vec![Request {
                auth: Auth::Bearer {
                    token: "{{token}}".into(),
                },
                body_kind: BodyKind::Json,
                ..Default::default()
            }],
        };
        let t = toml::to_string(&c).unwrap();
        let back: Collection = toml::from_str(&t).unwrap();
        assert_eq!(back, c);
    }
}
