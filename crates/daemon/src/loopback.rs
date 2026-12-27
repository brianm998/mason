// SPDX-License-Identifier: GPL-3.0-or-later

//! The loopback credential (#2371). The main port serves the whole API and the client socket,
//! so anything that can reach `127.0.0.1` would be the owner. A web page can (cross-origin
//! WebSockets, DNS rebinding, blind form POSTs). Every request on the loopback listener must
//! therefore carry the owner secret in `x-mason-secret`, name a loopback `Host`, and carry no
//! browser `Origin`. The guard sits on the loopback listener only (see `http::serve_until`),
//! never inside `router()`, which the LAN listener also serves behind its own token.
//!
//! This keeps browsers and other sites out. It does not keep out a process of the owner's own
//! user: a step's agent can read the file (the sandbox read policy is a separate task).

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The secret's file name, in the data directory beside `daemon.json`.
pub const SECRET_FILE: &str = "owner.secret";
/// The request header that carries the secret.
pub const SECRET_HEADER: &str = "x-mason-secret";

pub fn secret_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SECRET_FILE)
}

/// Read the secret, or make it (32 random bytes in hex, mode 0600, by temp file and rename).
/// It stays the same across restarts, so clients that reconnect after a takeover keep working.
pub fn load_or_create(data_dir: &Path) -> std::io::Result<String> {
    // Steps that start together all come here, and share one temp file.
    static MAKING: Mutex<()> = Mutex::new(());
    let _one = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    let path = secret_path(data_dir);
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim();
        if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(t.to_string());
        }
    }
    use std::io::Write;
    let secret: String = crate::lan::random_bytes(32)
        .map_err(|e| ctx(e, "draw random bytes for the owner secret", &path))?
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    std::fs::create_dir_all(data_dir).map_err(|e| ctx(e, "create the data directory", data_dir))?;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    mason_platform::fs::owner_only(&mut opts);
    let mut f = opts
        .open(&tmp)
        .map_err(|e| ctx(e, "create the owner secret file", &tmp))?;
    f.write_all(secret.as_bytes())
        .map_err(|e| ctx(e, "write the owner secret file", &tmp))?;
    f.sync_all()
        .map_err(|e| ctx(e, "sync the owner secret file", &tmp))?;
    drop(f);
    std::fs::rename(&tmp, &path)
        .map_err(|e| ctx(e, "rename the owner secret file into place", &path))?;
    Ok(secret)
}

/// The error with the operation and the path that failed, so a bare OS error never reaches the
/// owner alone (#2552).
pub fn ctx(e: std::io::Error, what: &str, path: &Path) -> std::io::Error {
    std::io::Error::new(e.kind(), format!("cannot {what} {}: {e}", path.display()))
}

/// What the guard knows: the secret, the port the listener is really bound to, and where the
/// secret file is (for the 401 message).
pub struct Guard {
    /// `None` on a `--demo` daemon: it holds invented data, and the conformance tools and exit
    /// scripts that drive it know only its port. Host and Origin are still checked there.
    pub secret: Option<String>,
    pub port: u16,
    pub path: PathBuf,
    /// The daemon, to tell whether a run token's run is live and to name the owner.
    pub daemon: Arc<crate::daemon::Daemon>,
}

/// A refusal: the status and the words.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal(pub StatusCode, pub String);

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |x, (p, q)| x | (p ^ q)) == 0
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// The decision, pure: allow, or the refusal. Checked in this order: Host, browser markers,
/// secret (except the GitHub webhook, whose credential is its HMAC).
pub fn decide(
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    port: u16,
    secret: Option<&str>,
    secret_path: &Path,
) -> Result<(), Refusal> {
    let ok_hosts = [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ];
    match header(headers, "host") {
        Some(h) if ok_hosts.iter().any(|o| o.eq_ignore_ascii_case(h)) => {}
        _ => {
            return Err(Refusal(
                StatusCode::MISDIRECTED_REQUEST,
                "this daemon answers only on its loopback address".into(),
            ))
        }
    }
    let site = headers.get("sec-fetch-site");
    if headers.contains_key("origin") || site.is_some_and(|s| s.as_bytes() != b"none") {
        return Err(Refusal(
            StatusCode::FORBIDDEN,
            "browser requests are refused".into(),
        ));
    }
    if method == Method::POST && path == "/hooks/github" {
        return Ok(());
    }
    let Some(secret) = secret else {
        return Ok(());
    };
    match header(headers, SECRET_HEADER) {
        Some(s) if constant_time_eq(s, secret) => Ok(()),
        _ => Err(Refusal(
            StatusCode::UNAUTHORIZED,
            format!(
                "this daemon needs its owner secret ({}); the mason CLI and monitors read it. A monitor that sends none is too old for this daemon: update the monitor",
                secret_path.display()
            ),
        )),
    }
}

/// The axum middleware: `serve_until` layers it onto the loopback router. Past the credential
/// check it derives the caller's principal (#2378): a valid run token of a live run is `Agent`,
/// the owner secret alone is `OwnerLocal`, and a request with both is `Agent`. The principal goes
/// into the request's extensions, the caller's `x-mason-as` is replaced by the derived identity,
/// and the route access table decides whether this principal may make the request.
pub async fn guard(State(g): State<Arc<Guard>>, mut req: Request, next: Next) -> Response {
    use mason_core::access::{authorize, Access, Principal};
    let token = header(req.headers(), crate::principal::TOKEN_HEADER).map(str::to_string);
    // A request with a run token is checked for the token below, not for the secret.
    let secret_for_decide = if token.is_some() {
        None
    } else {
        g.secret.as_deref()
    };
    if let Err(Refusal(code, msg)) = decide(
        req.method(),
        req.uri().path(),
        req.headers(),
        g.port,
        secret_for_decide,
        &g.path,
    ) {
        return (code, msg).into_response();
    }
    let webhook = req.method() == Method::POST && req.uri().path() == "/hooks/github";
    let principal = if webhook {
        // Its credential is the webhook's HMAC; it acts as nobody.
        Principal::Device {
            id: 0,
            role: mason_core::access::Role::Viewer,
        }
    } else if let Some(token) = token {
        let unauthorized = |why: &str| (StatusCode::UNAUTHORIZED, why.to_string()).into_response();
        let Some(secret) = g.secret.as_deref() else {
            return unauthorized("this daemon issues no run tokens");
        };
        let Some(run) = crate::principal::verify_token(secret, &token) else {
            return unauthorized("that run token is not valid");
        };
        let d2 = g.daemon.clone();
        let live = g
            .daemon
            .pool
            .run(move || {
                d2.world()
                    .ok()
                    .and_then(|w| crate::principal::live_task(&w, run))
            })
            .await
            .ok()
            .flatten();
        match live {
            Some(task) => Principal::Agent { run, task },
            None => return unauthorized("that run is not live; its token no longer works"),
        }
    } else {
        Principal::OwnerLocal
    };
    if let Access::Refuse(code, why) =
        authorize(principal.kind(), req.method().as_str(), req.uri().path())
    {
        let code = StatusCode::from_u16(code).unwrap_or(StatusCode::FORBIDDEN);
        return (code, axum::Json(serde_json::json!({"error": why}))).into_response();
    }
    crate::principal::rewrite_identity(req.headers_mut(), &g.daemon, &principal);
    req.extensions_mut().insert(principal);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn run(method: Method, path: &str, hs: &[(&str, &str)]) -> Result<(), Refusal> {
        let mut h = HeaderMap::new();
        for (k, v) in hs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        decide(
            &method,
            path,
            &h,
            7777,
            Some(S),
            Path::new("/d/owner.secret"),
        )
    }

    fn code(r: Result<(), Refusal>) -> u16 {
        match r {
            Ok(()) => 200,
            Err(Refusal(c, _)) => c.as_u16(),
        }
    }

    #[test]
    fn the_right_secret_and_host_is_allowed() {
        for host in ["127.0.0.1:7777", "localhost:7777", "[::1]:7777"] {
            let r = run(
                Method::GET,
                "/status",
                &[("host", host), ("x-mason-secret", S)],
            );
            assert_eq!(code(r), 200, "{host}");
        }
    }

    #[test]
    fn a_foreign_or_missing_host_is_refused() {
        let with = |h: &[(&str, &str)]| code(run(Method::GET, "/status", h));
        assert_eq!(with(&[("x-mason-secret", S)]), 421);
        assert_eq!(
            with(&[("host", "evil.example:7777"), ("x-mason-secret", S)]),
            421
        );
        assert_eq!(
            with(&[("host", "127.0.0.1:7778"), ("x-mason-secret", S)]),
            421
        );
        assert_eq!(with(&[("host", "127.0.0.1"), ("x-mason-secret", S)]), 421);
    }

    #[test]
    fn any_origin_is_refused_even_with_the_secret() {
        for o in ["https://evil.example", "null"] {
            let r = run(
                Method::GET,
                "/ws",
                &[
                    ("host", "127.0.0.1:7777"),
                    ("x-mason-secret", S),
                    ("origin", o),
                ],
            );
            assert_eq!(code(r), 403, "{o}");
        }
        let r = run(
            Method::GET,
            "/ws",
            &[
                ("host", "127.0.0.1:7777"),
                ("x-mason-secret", S),
                ("sec-fetch-site", "cross-site"),
            ],
        );
        assert_eq!(code(r), 403);
    }

    #[test]
    fn a_missing_or_wrong_secret_is_401_and_does_not_echo_what_was_sent() {
        let h = "127.0.0.1:7777";
        assert_eq!(code(run(Method::GET, "/status", &[("host", h)])), 401);
        let bad = "deadbeef";
        let r = run(
            Method::GET,
            "/status",
            &[("host", h), ("x-mason-secret", bad)],
        );
        let Err(Refusal(c, msg)) = r else { panic!() };
        assert_eq!(c.as_u16(), 401);
        assert!(
            msg.contains("/d/owner.secret")
                && msg.contains("update the monitor")
                && !msg.contains(bad),
            "{msg}"
        );
        let mut near = S.to_string();
        near.pop();
        assert_eq!(
            code(run(
                Method::GET,
                "/status",
                &[("host", h), ("x-mason-secret", &near)]
            )),
            401
        );
        let long = format!("{S}0");
        assert_eq!(
            code(run(
                Method::GET,
                "/status",
                &[("host", h), ("x-mason-secret", &long)]
            )),
            401
        );
    }

    #[test]
    fn the_github_hook_needs_no_secret_but_still_no_origin_or_foreign_host() {
        let h = "127.0.0.1:7777";
        assert_eq!(
            code(run(Method::POST, "/hooks/github", &[("host", h)])),
            200
        );
        assert_eq!(code(run(Method::GET, "/hooks/github", &[("host", h)])), 401);
        let r = run(
            Method::POST,
            "/hooks/github",
            &[("host", h), ("origin", "https://x.example")],
        );
        assert_eq!(code(r), 403);
        assert_eq!(
            code(run(
                Method::POST,
                "/hooks/github",
                &[("host", "evil.example")]
            )),
            421
        );
    }

    #[test]
    fn the_secret_comes_from_the_system_generator_not_a_unix_path() {
        // Runs on Windows CI too: it failed there with os error 3 on `/dev/urandom` (#2552).
        let a = crate::lan::random_bytes(32).unwrap();
        let b = crate::lan::random_bytes(32).unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn an_io_error_names_the_operation_and_the_path() {
        let e = ctx(
            std::io::Error::from(std::io::ErrorKind::NotFound),
            "write the owner secret file",
            Path::new("/some/owner.tmp"),
        );
        let text = e.to_string();
        assert!(text.contains("write the owner secret file"), "{text}");
        assert!(text.contains("owner.tmp"), "{text}");
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn a_daemon_without_a_secret_still_checks_host_and_origin() {
        let mut h = HeaderMap::new();
        h.insert("host", "127.0.0.1:7777".parse().unwrap());
        let d = |h: &HeaderMap| decide(&Method::GET, "/status", h, 7777, None, Path::new("/x"));
        assert!(d(&h).is_ok());
        h.insert("origin", "null".parse().unwrap());
        assert_eq!(d(&h).unwrap_err().0.as_u16(), 403);
    }

    #[test]
    fn the_secret_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create(dir.path()).unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(load_or_create(dir.path()).unwrap(), a);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(secret_path(dir.path())).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn callers_at_the_same_moment_all_get_the_one_secret_on_disk() {
        for _ in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let together = std::sync::Barrier::new(8);
            let got: Vec<String> = std::thread::scope(|s| {
                let callers: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            together.wait();
                            load_or_create(dir.path()).unwrap()
                        })
                    })
                    .collect();
                callers.into_iter().map(|c| c.join().unwrap()).collect()
            });
            let kept = std::fs::read_to_string(secret_path(dir.path())).unwrap();
            assert!(got.iter().all(|g| *g == kept), "{got:?} != {kept}");
        }
    }
}
