// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /lan/doctor` (#2306): why a phone cannot find or reach the daemon. Each cause that the
//! daemon's side can check is one entry of a list `{name, ok, skipped, detail, fix}`. The list is
//! built by [`build`] from gathered facts and a [`Probe`] (resolver, TLS connect, mDNS browse), so
//! tests feed it fakes and need no network.

use crate::daemon::{now_ms, Daemon};
use crate::lan::{sha256_hex, Info};
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{ring::default_provider, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme,
};

/// The most any one network step of the doctor waits.
const STEP: Duration = Duration::from_secs(3);

/// One finding. A skipped check is `ok` too: it says why it did not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub skipped: bool,
    pub detail: String,
    pub fix: String,
}

impl Check {
    fn pass(name: &str, detail: impl Into<String>) -> Check {
        Check {
            name: name.into(),
            ok: true,
            skipped: false,
            detail: detail.into(),
            fix: String::new(),
        }
    }
    fn fail(name: &str, detail: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            name: name.into(),
            ok: false,
            skipped: false,
            detail: detail.into(),
            fix: fix.into(),
        }
    }
    fn skip(name: &str, why: impl Into<String>) -> Check {
        Check {
            name: name.into(),
            ok: true,
            skipped: true,
            detail: format!("skipped: {}", why.into()),
            fix: String::new(),
        }
    }
    fn json(&self) -> Value {
        json!({"name": self.name, "ok": self.ok, "skipped": self.skipped,
               "detail": self.detail, "fix": self.fix})
    }
}

/// What a browse for our own service found.
#[derive(Clone, Debug)]
pub enum Browse {
    /// Our instance, with its TXT record.
    Found(BTreeMap<String, String>),
    NotFound,
    Failed(String),
}

/// The network, as the doctor uses it.
pub trait Probe {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String>;
    /// The SHA-256 (hex) of the leaf certificate the server at `addr` presents.
    fn tls_fingerprint(&self, addr: SocketAddr) -> Result<String, String>;
    /// Browse `_mason._tcp` for a short, bounded time and look for `instance`.
    fn browse(&self, instance: &str) -> Browse;
}

/// `[apns]` as the doctor found it.
#[derive(Clone, Debug)]
pub enum Apns {
    Missing,
    /// notify.toml does not parse, or the key file cannot be read.
    Broken(String),
    Ready,
}

/// A paired device: its name and when it was last seen (ms), if ever.
#[derive(Clone, Debug)]
pub struct Dev {
    pub name: String,
    pub last_seen: Option<u64>,
}

/// Everything the checks read from the daemon.
pub struct Facts {
    pub info: Option<Info>,
    pub bind: Vec<IpAddr>,
    pub hosts: Vec<String>,
    pub mdns_off: bool,
    pub apns: Apns,
    pub devices: Vec<Dev>,
    pub push_tokens: usize,
    pub now: u64,
}

fn probe_addr(bind: &[IpAddr], port: u16) -> SocketAddr {
    let ip = match bind.first() {
        Some(ip) if ip.is_unspecified() => {
            if ip.is_ipv4() {
                IpAddr::from([127, 0, 0, 1])
            } else {
                IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])
            }
        }
        Some(ip) => *ip,
        None => IpAddr::from([127, 0, 0, 1]),
    };
    SocketAddr::new(ip, port)
}

fn ago(now: u64, t: Option<u64>) -> String {
    match t {
        None => "never seen".into(),
        Some(t) => {
            let s = now.saturating_sub(t) / 1000;
            match s {
                0..=89 => format!("seen {s} s ago"),
                90..=5399 => format!("seen {} min ago", s / 60),
                5400..=172_799 => format!("seen {} h ago", s / 3600),
                _ => format!("seen {} days ago", s / 86_400),
            }
        }
    }
}

/// The list of checks, in the order the owner should read them.
pub fn build(f: &Facts, p: &dyn Probe) -> Vec<Check> {
    let mut out = Vec::new();
    let Some(info) = &f.info else {
        out.push(Check::fail(
            "listener",
            "the LAN listener is off; a phone cannot connect",
            "set `[lan] enabled = true` in daemon.toml, or start masond with `--lan`, then restart masond",
        ));
        for n in ["bound addresses", "certificate", "mdns"] {
            out.push(Check::skip(n, "the LAN listener is off"));
        }
        for h in &f.hosts {
            out.push(Check::skip(&format!("host {h}"), "the LAN listener is off"));
        }
        out.push(apns_check(f));
        out.push(devices_check(f));
        return out;
    };
    out.push(Check::pass(
        "listener",
        format!("on, port {}, fingerprint {}", info.port, info.fingerprint),
    ));

    // Bound addresses.
    let list = f
        .bind
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if f.bind.iter().any(|a| !a.is_loopback()) {
        out.push(Check::pass(
            "bound addresses",
            format!("listening on {list}"),
        ));
    } else {
        out.push(Check::fail(
            "bound addresses",
            format!("listening on {list}: loopback only, so no phone can reach it"),
            "remove `bind` from `[lan]` in daemon.toml (the default is 0.0.0.0) or add the Mac's LAN address, then restart masond",
        ));
    }

    // The served certificate.
    let own = probe_addr(&f.bind, info.port);
    let served = p.tls_fingerprint(own);
    match &served {
        Ok(fp) if *fp == info.fingerprint => out.push(Check::pass(
            "certificate",
            format!("{own} serves the certificate with fingerprint {fp}"),
        )),
        Ok(fp) => out.push(Check::fail(
            "certificate",
            format!(
                "{own} serves fingerprint {fp}, but the daemon advertises {}",
                info.fingerprint
            ),
            "another process may hold the port: change `[lan] port`, or stop it, then restart masond",
        )),
        Err(e) => out.push(Check::fail(
            "certificate",
            format!("could not connect over TLS to {own}: {e}"),
            "check that masond is listening on that port (`mason lan status`) and that no firewall blocks it",
        )),
    }

    // mDNS.
    if f.mdns_off {
        out.push(Check::skip(
            "mdns",
            "MASON_NO_MDNS is set, so nothing is advertised",
        ));
    } else {
        out.push(match p.browse(&info.instance) {
            Browse::Found(txt) => match (txt.get("fp"), &served) {
                (Some(fp), Ok(s)) if fp == s => Check::pass(
                    "mdns",
                    format!("`{}` is advertised and its fp matches the certificate", info.instance),
                ),
                (Some(fp), Ok(s)) => Check::fail(
                    "mdns",
                    format!("`{}` is advertised with fp {fp}, but the certificate is {s}", info.instance),
                    "a stale registration is still on the network: restart masond, and quit any other masond using this name",
                ),
                (Some(fp), Err(_)) if *fp == info.fingerprint => Check::pass(
                    "mdns",
                    format!("`{}` is advertised with fp {fp} (the certificate could not be read back)", info.instance),
                ),
                (Some(fp), Err(_)) => Check::fail(
                    "mdns",
                    format!("`{}` is advertised with fp {fp}, not {}", info.instance, info.fingerprint),
                    "restart masond so it registers again",
                ),
                (None, _) => Check::fail(
                    "mdns",
                    format!("`{}` is advertised without an `fp` in its TXT record", info.instance),
                    "restart masond so it registers again",
                ),
            },
            Browse::NotFound => Check::fail(
                "mdns",
                format!("`{}` did not show up when browsing {}", info.instance, crate::lan::SERVICE_TYPE),
                "restart masond; check that the Mac's firewall allows mDNS (UDP 5353) and that Wi-Fi \"client isolation\" is off on the router",
            ),
            Browse::Failed(e) => Check::fail(
                "mdns",
                format!("could not browse for the service: {e}"),
                "check the Mac's network connection and that UDP 5353 is not blocked",
            ),
        });
    }

    // Each name the pairing URL carries.
    for h in &f.hosts {
        let name = format!("host {h}");
        let addrs = match p.resolve(h, info.port) {
            Ok(a) if !a.is_empty() => a,
            Ok(_) => {
                out.push(Check::fail(
                    &name,
                    format!("{h} resolves to no address"),
                    host_fix(h),
                ));
                continue;
            }
            Err(e) => {
                out.push(Check::fail(
                    &name,
                    format!("{h} does not resolve: {e}"),
                    host_fix(h),
                ));
                continue;
            }
        };
        let mut last = String::new();
        let mut done = None;
        for a in &addrs {
            match p.tls_fingerprint(*a) {
                Ok(fp) => {
                    done = Some((*a, fp));
                    break;
                }
                Err(e) => last = format!("{a}: {e}"),
            }
        }
        out.push(match done {
            Some((a, fp)) if fp == info.fingerprint => {
                Check::pass(&name, format!("{h} -> {a}, presents the same fingerprint"))
            }
            Some((a, fp)) => Check::fail(
                &name,
                format!("{h} -> {a} presents fingerprint {fp}, not {}", info.fingerprint),
                "that name leads to a different machine or a forwarded port; fix the name in `[lan] hosts`",
            ),
            None => Check::fail(
                &name,
                format!("{h} resolves ({}) but TLS to port {} failed: {last}", addrs.len(), info.port),
                format!("make sure port {} is open to that address (firewall, `[lan] bind`)", info.port),
            ),
        });
    }

    out.push(apns_check(f));
    out.push(devices_check(f));
    out
}

fn host_fix(h: &str) -> String {
    format!("correct `{h}` in `[lan] hosts` in daemon.toml, or fix its DNS record / overlay network, then restart masond")
}

fn apns_check(f: &Facts) -> Check {
    match &f.apns {
        Apns::Missing => Check::fail(
            "apns",
            "no `[apns]` section in notify.toml: the phone gets no push notifications",
            "add `[apns]` (key_file, key_id, team_id, topic) to notify.toml; see docs/install.md",
        ),
        Apns::Broken(e) => Check::fail("apns", e.clone(), "fix notify.toml or the key file named in `[apns]`"),
        Apns::Ready if f.push_tokens == 0 => Check::pass(
            "apns",
            "`[apns]` is set and its key file is readable; no paired device has a push token yet (open the app and allow notifications)",
        ),
        Apns::Ready => Check::pass(
            "apns",
            format!(
                "`[apns]` is set and its key file is readable; {} paired device(s) have a push token",
                f.push_tokens
            ),
        ),
    }
}

fn devices_check(f: &Facts) -> Check {
    if f.devices.is_empty() {
        return Check::pass(
            "devices",
            "no device is paired yet (run `mason pair` and scan the code)",
        );
    }
    let each = f
        .devices
        .iter()
        .map(|d| format!("{} ({})", d.name, ago(f.now, d.last_seen)))
        .collect::<Vec<_>>()
        .join(", ");
    Check::pass("devices", format!("{} paired: {each}", f.devices.len()))
}

// ---- the real network ---------------------------------------------------------------------

/// Accepts any certificate and keeps the leaf it saw: the doctor only reads the fingerprint.
#[derive(Debug)]
struct Capture {
    seen: Mutex<Option<String>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _i: &[CertificateDer<'_>],
        _n: &ServerName<'_>,
        _o: &[u8],
        _t: UnixTime,
    ) -> Result<ServerCertVerified, tokio_rustls::rustls::Error> {
        if let Ok(mut g) = self.seen.lock() {
            *g = Some(sha256_hex(end_entity.as_ref()));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        tokio_rustls::rustls::crypto::verify_tls12_signature(
            m,
            c,
            d,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        tokio_rustls::rustls::crypto::verify_tls13_signature(
            m,
            c,
            d,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The real resolver, TLS client and mDNS browser.
pub struct Live;

impl Probe for Live {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        use std::net::ToSocketAddrs;
        // getaddrinfo has no timeout of its own: resolve on a thread and wait a bounded time.
        let (tx, rx) = std::sync::mpsc::channel();
        let h = host.to_string();
        std::thread::spawn(move || {
            let _ = tx.send(
                (h.as_str(), port)
                    .to_socket_addrs()
                    .map(|a| a.collect::<Vec<_>>())
                    .map_err(|e| e.to_string()),
            );
        });
        rx.recv_timeout(STEP * 2)
            .unwrap_or_else(|_| Err("the lookup timed out".into()))
    }

    fn tls_fingerprint(&self, addr: SocketAddr) -> Result<String, String> {
        let provider = Arc::new(default_provider());
        let cap = Arc::new(Capture {
            seen: Mutex::new(None),
            provider: provider.clone(),
        });
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(cap.clone())
            .with_no_client_auth();
        let name = ServerName::try_from("mason.local".to_string()).map_err(|e| e.to_string())?;
        let mut conn = ClientConnection::new(Arc::new(cfg), name).map_err(|e| e.to_string())?;
        let mut tcp = TcpStream::connect_timeout(&addr, STEP).map_err(|e| e.to_string())?;
        let _ = tcp.set_read_timeout(Some(STEP));
        let _ = tcp.set_write_timeout(Some(STEP));
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp).map_err(|e| e.to_string())?;
        }
        let seen = cap.seen.lock().map_err(|_| "internal error".to_string())?;
        seen.clone()
            .ok_or_else(|| "no certificate was presented".into())
    }

    fn browse(&self, instance: &str) -> Browse {
        use mdns_sd::{ServiceDaemon, ServiceEvent};
        let mdns = match ServiceDaemon::new() {
            Ok(m) => m,
            Err(e) => return Browse::Failed(e.to_string()),
        };
        let rx = match mdns.browse(crate::lan::SERVICE_TYPE) {
            Ok(r) => r,
            Err(e) => return Browse::Failed(e.to_string()),
        };
        let end = std::time::Instant::now() + STEP;
        let mut found = Browse::NotFound;
        while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ServiceEvent::ServiceResolved(i)) if i.get_fullname().starts_with(instance) => {
                    found = Browse::Found(
                        i.get_properties()
                            .iter()
                            .map(|p| (p.key().to_string(), p.val_str().to_string()))
                            .collect(),
                    );
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = mdns.shutdown();
        found
    }
}

/// The apns state: notify.toml's `[apns]` and its key file.
fn apns_state(d: &Daemon) -> Apns {
    match crate::notify::load(d) {
        Err(e) => Apns::Broken(e),
        Ok(s) => match s.apns {
            None => Apns::Missing,
            Some(a) => key_state(&a.key_file),
        },
    }
}

/// The key file by the rule a send applies, so a key the sender would refuse is not called ready.
fn key_state(path: &str) -> Apns {
    match crate::notify::read_key(path) {
        Ok(_) => Apns::Ready,
        Err(e) => Apns::Broken(e),
    }
}

/// `GET /lan/doctor` (the LAN guard keeps viewers out of `/lan*`).
pub async fn doctor(State(d): State<Arc<Daemon>>) -> Json<Value> {
    let d2 = d.clone();
    let (rows, pushes) = d
        .pool
        .run(move || (d2.store.list_devices(), d2.store.push_targets()))
        .await
        .unwrap_or((Ok(vec![]), Ok(vec![])));
    let facts = Facts {
        info: d.lan.info(),
        bind: d.cfg.lan.bind.clone(),
        hosts: crate::lan::reach_hosts(&d.cfg.lan.hosts),
        mdns_off: crate::lan::mdns_off(),
        apns: apns_state(&d),
        devices: rows
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.revoked_at.is_none())
            .map(|r| Dev {
                name: r.name,
                last_seen: r.last_seen,
            })
            .collect(),
        push_tokens: pushes.map(|p| p.len()).unwrap_or(0),
        now: now_ms(),
    };
    let checks = tokio::task::spawn_blocking(move || build(&facts, &Live))
        .await
        .unwrap_or_default();
    Json(json!({
        "ok": checks.iter().all(|c| c.ok),
        "checks": checks.iter().map(Check::json).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        resolve: Result<Vec<SocketAddr>, String>,
        fp: Result<String, String>,
        browse: Browse,
    }
    impl Probe for Fake {
        fn resolve(&self, _: &str, _: u16) -> Result<Vec<SocketAddr>, String> {
            self.resolve.clone()
        }
        fn tls_fingerprint(&self, _: SocketAddr) -> Result<String, String> {
            self.fp.clone()
        }
        fn browse(&self, _: &str) -> Browse {
            self.browse.clone()
        }
    }

    fn info() -> Info {
        Info {
            port: 7424,
            fingerprint: "aaaa".into(),
            instance: "MASON on x (aaaa)".into(),
            txt: BTreeMap::new(),
        }
    }
    fn facts() -> Facts {
        Facts {
            info: Some(info()),
            bind: vec![IpAddr::from([0, 0, 0, 0])],
            hosts: vec!["x.local".into()],
            mdns_off: false,
            apns: Apns::Ready,
            devices: vec![],
            push_tokens: 0,
            now: 0,
        }
    }
    fn good() -> Fake {
        Fake {
            resolve: Ok(vec!["192.168.1.5:7424".parse().unwrap()]),
            fp: Ok("aaaa".into()),
            browse: Browse::Found(BTreeMap::from([("fp".into(), "aaaa".into())])),
        }
    }
    fn get<'a>(v: &'a [Check], n: &str) -> &'a Check {
        v.iter().find(|c| c.name == n).unwrap()
    }

    #[test]
    fn everything_in_order_passes() {
        let v = build(&facts(), &good());
        assert!(v.iter().all(|c| c.ok), "{v:?}");
    }

    #[test]
    fn a_mismatched_txt_fp_fails_the_mdns_check() {
        let mut g = good();
        g.browse = Browse::Found(BTreeMap::from([("fp".into(), "bbbb".into())]));
        let v = build(&facts(), &g);
        assert!(!get(&v, "mdns").ok);
        assert!(get(&v, "mdns").detail.contains("bbbb"));
        assert!(get(&v, "certificate").ok);
    }

    #[test]
    fn a_loopback_only_bind_fails_and_says_why() {
        let mut f = facts();
        f.bind = vec![IpAddr::from([127, 0, 0, 1])];
        let v = build(&f, &good());
        let c = get(&v, "bound addresses");
        assert!(!c.ok && c.detail.contains("127.0.0.1") && !c.fix.is_empty());
    }

    #[test]
    fn an_unresolvable_host_fails_and_a_wrong_fp_fails() {
        let mut g = good();
        g.resolve = Err("no such host".into());
        let v = build(&facts(), &g);
        assert!(!get(&v, "host x.local").ok);
        assert!(get(&v, "host x.local").detail.contains("no such host"));
        // The own-port probe and the host probe share the fake: a different cert fails both.
        let mut g = good();
        g.fp = Ok("cccc".into());
        let v = build(&facts(), &g);
        assert!(!get(&v, "host x.local").ok);
        assert!(!get(&v, "certificate").ok);
    }

    #[test]
    fn missing_apns_fails_and_a_ready_one_counts_tokens() {
        let mut f = facts();
        f.apns = Apns::Missing;
        assert!(!get(&build(&f, &good()), "apns").ok);
        f.apns = Apns::Ready;
        f.push_tokens = 2;
        assert!(get(&build(&f, &good()), "apns").detail.contains("2 paired"));
    }

    /// The sender refuses a key other users can read, so the doctor must not call it ready.
    #[cfg(unix)]
    #[test]
    fn a_key_file_others_can_read_fails_the_apns_check() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("AuthKey.p8");
        std::fs::write(&key, "key").unwrap();
        let path = key.to_str().unwrap();
        let check = |mode| {
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap();
            let mut f = facts();
            f.apns = key_state(path);
            let v = build(&f, &good());
            let c = get(&v, "apns");
            (c.ok, c.detail.clone())
        };
        let (ok, detail) = check(0o644);
        assert!(!ok && detail.contains("chmod 600"), "{detail}");
        assert!(check(0o600).0);
    }

    #[test]
    fn mdns_off_is_skipped_not_failed_and_lan_off_skips_the_rest() {
        let mut f = facts();
        f.mdns_off = true;
        let v = build(&f, &good());
        assert!(get(&v, "mdns").skipped && get(&v, "mdns").ok);
        let mut f = facts();
        f.info = None;
        let v = build(&f, &good());
        assert!(!get(&v, "listener").ok);
        assert!(get(&v, "listener").fix.contains("[lan] enabled = true"));
        assert!(get(&v, "certificate").skipped && get(&v, "host x.local").skipped);
    }

    #[test]
    fn devices_are_listed_with_last_seen() {
        let mut f = facts();
        f.now = 120_000;
        f.devices = vec![
            Dev {
                name: "phone".into(),
                last_seen: Some(0),
            },
            Dev {
                name: "pad".into(),
                last_seen: None,
            },
        ];
        let d = build(&f, &good());
        let c = get(&d, "devices");
        assert!(
            c.detail.contains("phone (seen 2 min ago)") && c.detail.contains("pad (never seen)")
        );
    }
}
