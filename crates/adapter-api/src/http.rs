// SPDX-License-Identifier: GPL-3.0-or-later

//! The seam between the service adapters and the network. Adapters speak to
//! an [`Http`]; production uses [`Curl`] (the system's `curl`, the token never
//! on a command line), tests use [`Recorded`], which replays a script of
//! responses and fails loudly on any request it was not given.

use crate::github_budget;
use crate::netguard;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl Request {
    pub fn get(url: &str) -> Request {
        Request {
            method: "GET".into(),
            url: url.into(),
            headers: vec![],
            body: None,
        }
    }
    pub fn with(mut self, k: &str, v: &str) -> Request {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn post(url: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            url: url.into(),
            headers: vec![],
            body: Some(body.into()),
        }
    }
    pub fn method(mut self, m: &str) -> Request {
        self.method = m.into();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Lower-cased names.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        let n = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, v)| v.as_str())
    }
}

/// The request never got an answer (no route, DNS, a refused connection): an outage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transport(pub String);

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// When each caller's requests of the last minute were made.
type CallLog = std::collections::HashMap<String, Vec<std::time::Instant>>;
static CALLS: Mutex<Option<CallLog>> = Mutex::new(None);
/// The same, of the requests that cost something ([`count_charged`]).
static CHARGED: Mutex<Option<CallLog>> = Mutex::new(None);
static CALL_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const MINUTE: std::time::Duration = std::time::Duration::from_secs(60);

fn log_call(log: &Mutex<Option<CallLog>>, who: String) {
    let now = std::time::Instant::now();
    let mut g = log.lock().unwrap_or_else(|e| e.into_inner());
    let v = g
        .get_or_insert_with(Default::default)
        .entry(who)
        .or_default();
    v.retain(|t| now.duration_since(*t) < MINUTE);
    v.push(now);
}

fn rates(log: &Mutex<Option<CallLog>>) -> Vec<(String, usize)> {
    let now = std::time::Instant::now();
    let g = log.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(String, usize)> = g
        .iter()
        .flatten()
        .map(|(who, v)| {
            let n = v.iter().filter(|t| now.duration_since(**t) < MINUTE);
            (who.clone(), n.count())
        })
        .filter(|(_, n)| *n > 0)
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Who a request is counted for: the thread's caller name (`tracker`, `ci-watch`; see
/// [`github_budget::as_caller`]), or for an unnamed thread its label when the request goes to
/// GitHub, and else the call site. Every GitHub request has the same call site (the adapter's
/// `send`), so that says nothing about it.
#[track_caller]
fn who_asks(github: bool) -> String {
    let at = std::panic::Location::caller();
    match github_budget::named_caller() {
        Some(n) => n.to_string(),
        None if github => github_budget::current_caller(),
        None => format!("{}:{}", at.file(), at.line()),
    }
}

/// Count one HTTP request for `who`.
fn count_call(who: &str) {
    CALL_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    log_call(&CALLS, who.to_string());
}

/// Count a request that was sent and costs something: any but one answered 304, which GitHub
/// does not charge for.
fn count_charged(who: &str, status: Option<u16>) {
    if status != Some(304) {
        log_call(&CHARGED, who.to_string());
    }
}

/// HTTP requests made in the last minute by caller, most first; the same shape as
/// `git::spawns_per_minute`.
pub fn calls_per_minute() -> Vec<(String, usize)> {
    rates(&CALLS)
}

/// [`calls_per_minute`] without the answers "not modified" (304).
pub fn charged_per_minute() -> Vec<(String, usize)> {
    rates(&CHARGED)
}

/// HTTP requests made since the process began.
pub fn call_total() -> u64 {
    CALL_TOTAL.load(std::sync::atomic::Ordering::Relaxed)
}

pub trait Http: Send + Sync {
    #[track_caller]
    fn send(&self, r: &Request) -> Result<Response, Transport>;

    /// [`Http::send`] with the bytes of `file` as the request's body.
    fn upload(&self, r: &Request, _file: &std::path::Path) -> Result<Response, Transport> {
        self.send(r)
    }

    /// Like [`Http::send`], but a 2xx answer's body is written byte for byte to `dest` (the
    /// response then carries an empty body): for a binary download such as an artifact's zip,
    /// which a `String` cannot hold. Any other answer is returned as `send` would.
    fn download(&self, r: &Request, dest: &std::path::Path) -> Result<Response, Transport> {
        let resp = self.send(r)?;
        if !(200..300).contains(&resp.status) {
            return Ok(resp);
        }
        std::fs::write(dest, resp.body.as_bytes())
            .map_err(|e| Transport(format!("cannot write {}: {e}", dest.display())))?;
        Ok(Response {
            body: String::new(),
            ..resp
        })
    }

    /// [`Http::download`] that keeps no more than `max` bytes: `None` when a 2xx answer's body
    /// is larger, and `dest` is then removed.
    fn download_capped(
        &self,
        r: &Request,
        dest: &std::path::Path,
        max: u64,
    ) -> Result<Option<Response>, Transport> {
        let resp = self.download(r, dest)?;
        if (200..300).contains(&resp.status) && std::fs::metadata(dest).is_ok_and(|m| m.len() > max)
        {
            let _ = std::fs::remove_file(dest);
            return Ok(None);
        }
        Ok(Some(resp))
    }
}

// ---- the real thing ------------------------------------------------------------

/// `curl`, with the request's headers (the token among them) passed on stdin as a
/// config file, so nothing secret appears in the process list.
pub struct Curl {
    pub timeout_s: u32,
    /// Ask for HTTP/2 (`http2` in the config; APNs needs it).
    pub http2: bool,
}

impl Default for Curl {
    fn default() -> Self {
        Curl {
            timeout_s: 30,
            http2: false,
        }
    }
}

/// The curl every caller runs: the system's where there is one, else `curl` from PATH (Windows).
/// A `curl` found first on PATH may be an old one (MacPorts shipped 7.46), with no HTTP/2 and a
/// CA list too old to verify GitHub's certificate.
pub fn curl_program() -> &'static str {
    if std::path::Path::new("/usr/bin/curl").exists() {
        "/usr/bin/curl"
    } else {
        "curl"
    }
}

impl Curl {
    fn program(&self) -> &'static str {
        curl_program()
    }

    /// The config sent to curl on stdin: the URL, method, headers (the token among them) and
    /// body. Kept apart so a test can check what is, and is not, in it.
    pub fn config(&self, r: &Request) -> Result<String, Transport> {
        let mut cfg = String::new();
        let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        cfg.push_str(&format!(
            "url = \"{}\"\nrequest = \"{}\"\n",
            q(&r.url),
            q(&r.method)
        ));
        if self.http2 {
            cfg.push_str("http2\n");
        }
        for (k, v) in &r.headers {
            if k.contains(['\n', '\r']) || v.contains(['\n', '\r']) {
                return Err(Transport("a header contains a newline".into()));
            }
            cfg.push_str(&format!("header = \"{}: {}\"\n", q(k), q(v)));
        }
        if let Some(b) = &r.body {
            cfg.push_str(&format!(
                "data-binary = \"{}\"\n",
                q(b).replace('\n', "\\n")
            ));
        }
        Ok(cfg)
    }
}

impl Http for Curl {
    #[track_caller]
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        self.fetch(r, None)
    }

    #[track_caller]
    fn upload(&self, r: &Request, file: &std::path::Path) -> Result<Response, Transport> {
        // A disk image takes longer than an API call.
        let slow = Curl {
            timeout_s: UPLOAD_TIMEOUT_S,
            http2: self.http2,
        };
        slow.run(r, Output::Upload(file))?
            .ok_or_else(|| Transport("the answer is over the size limit".into()))
    }

    #[track_caller]
    fn download(&self, r: &Request, dest: &std::path::Path) -> Result<Response, Transport> {
        // A non-2xx answer (a redirect, an error) is written to `dest` too: the caller reads
        // the headers and ignores the file then.
        self.fetch(r, Some(dest))
    }

    #[track_caller]
    fn download_capped(
        &self,
        r: &Request,
        dest: &std::path::Path,
        max: u64,
    ) -> Result<Option<Response>, Transport> {
        // curl writes to a pipe and is stopped at the limit, so an answer of unknown length
        // cannot fill the disk.
        self.run(r, Output::Capped(dest, max))
    }
}

/// Where curl's answer body goes.
enum Output<'a> {
    Text,
    File(&'a std::path::Path),
    /// A file of at most this many bytes.
    Capped(&'a std::path::Path, u64),
    /// The answer is text; this file is the request's body.
    Upload(&'a std::path::Path),
}

/// Seconds an upload may take.
const UPLOAD_TIMEOUT_S: u32 = 1800;

impl Curl {
    /// One request. With `out`, curl writes the body there (binary-safe) and the response's
    /// own body is empty.
    #[track_caller]
    fn fetch(
        &self,
        r: &Request,
        out_file: Option<&std::path::Path>,
    ) -> Result<Response, Transport> {
        let output = out_file.map_or(Output::Text, Output::File);
        self.run(r, output)?
            .ok_or_else(|| Transport("the answer is over the size limit".into()))
    }

    /// `None`: only with [`Output::Capped`], the body is over its limit.
    #[track_caller]
    fn run(&self, r: &Request, output: Output) -> Result<Option<Response>, Transport> {
        netguard::check(&r.url).map_err(|e| Transport(e.to_string()))?;
        let github = is_github_api(&r.url);
        let who = who_asks(github);
        count_call(&who);
        // `GET /rate_limit` is free (not charged to any quota) and says what the quota is, so it
        // is neither refused nor counted as a call.
        let rate_limit = github && github_budget::path_of(&r.url) == "/rate_limit";
        if github && !rate_limit {
            self.refresh_quota(r);
            // The core quota is used up: GitHub would refuse, so nothing is sent. The answer is
            // its own refusal, with the time left to the reset.
            if let Some(wait) = github_budget::wait_s() {
                let reset = github_budget::exhausted_until().unwrap_or_default();
                return Ok(Some(Response {
                    status: 403,
                    headers: github_budget::refusal_headers(wait, reset),
                    body: format!(
                        "{{\"message\":\"API rate limit exceeded (not sent: MASON waits {wait} s for the reset)\"}}"
                    ),
                }));
            }
        }
        let cfg = self.config(r)?;
        let hdr =
            std::env::temp_dir().join(format!("mason-curl-{}-{}", std::process::id(), nonce()));
        let mut cmd = Command::new(self.program());
        cmd.args(["-sS", "--max-time", &self.timeout_s.to_string(), "-D"])
            .arg(&hdr)
            .args(["-K", "-"]);
        if let Output::File(f) = output {
            cmd.arg("-o").arg(f);
        }
        if let Output::Upload(f) = output {
            let mut body = std::ffi::OsString::from("@");
            body.push(f);
            cmd.arg("--data-binary").arg(body);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| Transport(format!("cannot run curl: {e}")))?;
        // `GET /rate_limit` is free.
        let charge = |status: Option<u16>| {
            if !rate_limit {
                count_charged(&who, status);
            }
        };
        child
            .stdin
            .take()
            .ok_or_else(|| Transport("no stdin".into()))?
            .write_all(cfg.as_bytes())
            .map_err(|e| Transport(e.to_string()))?;
        let mut over = false;
        if let Output::Capped(dest, max) = output {
            let stdout = child.stdout.take();
            let copied = stdout
                .ok_or_else(|| std::io::Error::other("no stdout"))
                .and_then(|o| {
                    let mut f = std::fs::File::create(dest)?;
                    std::io::copy(&mut o.take(max.saturating_add(1)), &mut f)
                });
            over = matches!(copied, Ok(n) if n > max);
            if over || copied.is_err() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(dest);
            }
            if let Err(e) = copied {
                let _ = std::fs::remove_file(&hdr);
                return Err(Transport(format!("cannot write {}: {e}", dest.display())));
            }
        }
        if over {
            // The request was made and answered: it counts, whatever became of the body.
            charge(None);
            let head = std::fs::read_to_string(&hdr).unwrap_or_default();
            let _ = std::fs::remove_file(&hdr);
            if github && !rate_limit {
                if let Ok((status, headers)) = parse_head(&head) {
                    github_budget::note_request(&r.method, &r.url, status, &headers);
                }
            }
            return Ok(None);
        }
        let out = child
            .wait_with_output()
            .map_err(|e| Transport(e.to_string()))?;
        let head = std::fs::read_to_string(&hdr).unwrap_or_default();
        let _ = std::fs::remove_file(&hdr);
        if !out.status.success() {
            charge(None);
            return Err(Transport(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        let (status, headers) = parse_head(&head)?;
        charge(Some(status));
        let body = String::from_utf8_lossy(&out.stdout).to_string();
        if rate_limit {
            if status == 200 {
                github_budget::note_rate_limit(&body);
            }
        } else if github {
            github_budget::note_request(&r.method, &r.url, status, &headers);
        }
        Ok(Some(Response {
            status,
            headers,
            body,
        }))
    }

    /// Read `GET /rate_limit` with the request's own credentials when the record is due for it
    /// ([`github_budget::claim_refresh`]: at most every few minutes, and on the first request
    /// after a start or a reset). Some endpoints answer with a quota window of their own, so
    /// the headers of answers alone cannot be trusted to name the window that counts; this read
    /// can. A failed read changes nothing and is not retried for a minute.
    fn refresh_quota(&self, r: &Request) {
        let Some(auth) = r
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        else {
            return;
        };
        if !github_budget::claim_refresh() {
            return;
        }
        let req = Request::get(&format!("{}/rate_limit", GITHUB_API))
            .with("Authorization", &auth.1)
            .with("Accept", "application/vnd.github+json")
            .with("User-Agent", "mason");
        let _ = self.fetch(&req, None);
    }
}

/// The status and lower-cased headers of the last block of the header file curl wrote with `-D`
/// (earlier blocks are `100 Continue` or redirects; blocks end at a blank line, which is
/// `\r\n\r\n` for HTTP/1.1 and HTTP/2 alike).
fn parse_head(head: &str) -> Result<(u16, Vec<(String, String)>), Transport> {
    let block = head
        .split("\r\n\r\n")
        .flat_map(|b| b.split("\n\n"))
        .filter(|b| b.trim_start().starts_with("HTTP/"))
        .last()
        .unwrap_or("");
    let mut lines = block.trim_start().lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Transport("no status line".into()))?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Ok((status, headers))
}

/// Is this a request to GitHub's REST API (the host whose quota is shared)?
fn is_github_api(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|r| r.split('/').next() == Some("api.github.com"))
}

const GITHUB_API: &str = "https://api.github.com";

fn nonce() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::SeqCst)
}

// ---- recorded responses ----------------------------------------------------------

/// Replays a script: `[{"method": "GET", "url": "contains this", "response":
/// {"status": 200, "headers": {"ETag": "x"}, "body": {...} | "text"},
/// "repeat": true}]`. Each entry answers the first request that matches it
/// (method and a substring of the URL) and is then used up, unless it repeats.
/// A request nothing matches is a `Transport` error naming it.
pub struct Recorded {
    script: Mutex<Vec<Entry>>,
    seen: Mutex<Vec<Request>>,
}

struct Entry {
    method: String,
    url: String,
    status: Option<u16>,
    transport: Option<String>,
    headers: BTreeMap<String, String>,
    body: String,
    repeat: bool,
    used: bool,
}

impl Recorded {
    pub fn from_json(text: &str) -> Result<Recorded, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let mut script = vec![];
        for e in v.as_array().ok_or("a script is an array")? {
            let r = &e["response"];
            script.push(Entry {
                method: e["method"].as_str().unwrap_or("GET").to_string(),
                url: e["url"]
                    .as_str()
                    .ok_or("an entry needs a `url`")?
                    .to_string(),
                status: r["status"].as_u64().map(|s| s as u16),
                transport: e["transport_error"].as_str().map(String::from),
                headers: r["headers"]
                    .as_object()
                    .map(|o| {
                        o.iter()
                            .map(|(k, v)| {
                                (k.to_ascii_lowercase(), v.as_str().unwrap_or("").to_string())
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                body: match &r["body"] {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => String::new(),
                    other => other.to_string(),
                },
                repeat: e["repeat"].as_bool().unwrap_or(false),
                used: false,
            });
        }
        Ok(Recorded {
            script: Mutex::new(script),
            seen: Mutex::new(vec![]),
        })
    }

    /// Every request made, in order.
    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Entries never used (and not repeating): a script that expected more than happened.
    pub fn unused(&self) -> Vec<String> {
        self.script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| !e.used && !e.repeat)
            .map(|e| format!("{} {}", e.method, e.url))
            .collect()
    }
}

impl Http for Recorded {
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(r.clone());
        let mut s = self.script.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = s
            .iter_mut()
            .find(|e| (!e.used || e.repeat) && e.method == r.method && r.url.contains(&e.url))
        else {
            return Err(Transport(format!(
                "no recorded response for {} {}",
                r.method, r.url
            )));
        };
        e.used = true;
        if let Some(t) = &e.transport {
            return Err(Transport(t.clone()));
        }
        Ok(Response {
            status: e.status.unwrap_or(200),
            headers: e
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            body: e.body.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_header_block_is_the_answer() {
        // A 100-continue, a redirect and the answer, HTTP/1.1 then HTTP/2, as curl -D writes them.
        let head = "HTTP/1.1 100 Continue\r\n\r\n\
            HTTP/1.1 302 Found\r\nLocation: https://x.test/a\r\nX-RateLimit-Remaining: 9\r\n\r\n\
            HTTP/2 200 \r\nAccess-Control-Expose-Headers: ETag, X-RateLimit-Limit\r\n\
            X-RateLimit-Limit: 5000\r\nx-ratelimit-remaining: 3443\r\nX-RateLimit-Reset: 1795455576\r\n\
            X-RateLimit-Resource: core\r\n\r\n";
        let (status, h) = parse_head(head).unwrap();
        assert_eq!(status, 200);
        let q = github_budget::quota_of(&h).unwrap();
        assert_eq!((q.limit, q.remaining, q.reset), (5000, 3443, 1_795_455_576));
        // A 304 carries the headers in another order and no `used`.
        let (status, h) = parse_head(
            "HTTP/1.1 304 Not Modified\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Reset: 1795455576\r\n\
             X-RateLimit-Resource: core\r\nX-RateLimit-Remaining: 3382\r\n\r\n",
        )
        .unwrap();
        assert_eq!(status, 304);
        assert_eq!(github_budget::quota_of(&h).unwrap().remaining, 3382);
        assert!(parse_head("").is_err());
    }

    #[test]
    fn the_systems_curl_is_run_before_one_on_the_path() {
        let want = if std::path::Path::new("/usr/bin/curl").exists() {
            "/usr/bin/curl"
        } else {
            "curl"
        };
        for http2 in [false, true] {
            let c = Curl {
                http2,
                ..Curl::default()
            };
            assert_eq!(c.program(), want, "http2 = {http2}");
        }
    }

    #[test]
    fn only_the_github_api_host_is_budgeted() {
        assert!(is_github_api(
            "https://api.github.com/repos/a/b/actions/runs"
        ));
        assert!(is_github_api("https://api.github.com"));
        assert!(!is_github_api("http://127.0.0.1:8080/repos/a/b"));
        assert!(!is_github_api("https://api.github.com.evil.test/x"));
        assert!(!is_github_api("https://uploads.github.com/x"));
    }

    #[test]
    fn calls_are_counted_for_the_named_caller_else_the_site_and_304s_are_not_charged() {
        let of = |rates: Vec<(String, usize)>, who: &str| {
            rates.iter().find(|(w, _)| w == who).map_or(0, |(_, n)| *n)
        };
        let before = call_total();
        {
            let _c = github_budget::as_caller("test-counts");
            for status in [Some(200), Some(304), Some(304), None] {
                let who = who_asks(true);
                count_call(&who);
                count_charged(&who, status);
            }
        }
        assert!(call_total() - before >= 4);
        assert_eq!(of(calls_per_minute(), "test-counts"), 4);
        assert_eq!(of(charged_per_minute(), "test-counts"), 2);
        // Without a name: the site, or the thread's label for GitHub.
        assert!(who_asks(false).contains("http.rs:"));
        assert!(who_asks(true).starts_with("other:"));
    }
}
