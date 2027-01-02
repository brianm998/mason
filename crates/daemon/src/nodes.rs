// SPDX-License-Identifier: GPL-3.0-or-later

//! The coordinator's side of running work on other Macs (`docs/multi-machine-nodes-plan.md`,
//! §3.2-§3.4): finding nodes (mDNS, plus `[nodes] static`), pairing with one, and asking each
//! paired node every few seconds whether it can take work. What the poll learns is kept in a
//! cache that placement reads (phase 2); this module never runs a job itself.
//!
//! A node found over mDNS is only *listed*. It is used once the owner has paired with it, and
//! after that every request is mutual TLS with the coordinator's certificate and the node's
//! pinned fingerprint (`node_client`).

use crate::config::{load_nodes, NodesCfg};
use crate::daemon::{now_ms, Daemon};
use crate::node_client::{ClientError, NodeClient};
use crate::node_serve::NODE_PROTO;
use crate::sched::ResourceHolder;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A node seen over mDNS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovered {
    pub nid: String,
    /// The host's name from its mDNS record ("studio.local." becomes "studio").
    pub name: String,
    /// IPv4 addresses first.
    pub addrs: Vec<String>,
    pub port: u16,
    pub fingerprint: String,
    pub node_proto: u32,
    pub version: String,
    pub arch: String,
    /// The mDNS instance, so a removal can find it.
    pub fullname: String,
}

/// A node's record, from the TXT keys of §3.2. `None` for a service that is not a node, or one
/// that lacks what we need to reach it.
pub fn parse_txt(
    txt: &BTreeMap<String, String>,
    hostname: &str,
    fullname: &str,
    addrs: &[std::net::IpAddr],
) -> Option<Discovered> {
    if txt.get("node").map(String::as_str) != Some("1") {
        return None;
    }
    let port: u16 = txt.get("nport")?.parse().ok().filter(|p| *p > 0)?;
    let fingerprint = txt.get("fp").filter(|f| !f.is_empty())?.clone();
    let nid = txt.get("nid").filter(|n| !n.is_empty())?.clone();
    let mut a: Vec<std::net::IpAddr> = addrs.to_vec();
    a.sort_by_key(|x| (x.is_ipv6(), *x));
    Some(Discovered {
        nid,
        name: hostname
            .trim_end_matches('.')
            .trim_end_matches(".local")
            .to_string(),
        addrs: a.iter().map(|x| x.to_string()).collect(),
        port,
        fingerprint,
        node_proto: txt
            .get("node_proto")
            .and_then(|p| p.parse().ok())
            .unwrap_or(0),
        version: txt.get("version").cloned().unwrap_or_default(),
        arch: txt.get("arch").cloned().unwrap_or_default(),
        fullname: fullname.to_string(),
    })
}

/// Where a paired node stands, from the last polls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeState {
    /// Paired, and not asked yet.
    NotPolled,
    Accepting,
    /// Reachable, and not taking work; the node's own words.
    NotAccepting(String),
    /// Did not answer the last `n` polls, fewer than the limit.
    Silent(u32),
    /// Did not answer `lost_after_polls` in a row.
    Lost(u32),
    /// The node no longer knows this coordinator (403).
    NotPaired,
    /// The node presented another certificate than the one paired.
    WrongCertificate,
    /// A different node protocol.
    Incompatible(String),
    /// macOS will not let MASON on this Mac reach the local network (§3.14).
    LocalNetworkDenied,
    /// macOS has a Local Network rule for `masond` that it cannot apply (s1118).
    LocalNetworkUnapplied,
}

impl NodeState {
    pub fn usable(&self) -> bool {
        matches!(self, NodeState::Accepting)
    }

    /// The words `mason node list` shows.
    pub fn text(&self) -> String {
        match self {
            NodeState::NotPolled => "not asked yet".into(),
            NodeState::Accepting => "accepting".into(),
            NodeState::NotAccepting(why) => format!("not accepting ({why})"),
            NodeState::Silent(n) => format!("no answer ({n} in a row)"),
            NodeState::Lost(n) => format!("lost ({n} polls without an answer)"),
            NodeState::NotPaired => "not paired (403): the node forgot this coordinator".into(),
            NodeState::WrongCertificate => {
                "its certificate is not the one paired; pair it again".into()
            }
            NodeState::Incompatible(m) => format!("incompatible ({m})"),
            NodeState::LocalNetworkDenied => "local network access denied by macOS (or no route to it): turn on Local Network for MASON in System Settings → Privacy & Security → Local Network; if it is already on, see docs/nodes.md".into(),
            NodeState::LocalNetworkUnapplied => crate::node_client::LOCAL_NETWORK_UNAPPLIED.into(),
        }
    }
}

/// What the last poll of one node left.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The node's own status JSON, from the last answer.
    pub status: Option<Value>,
    /// Failed polls in a row.
    pub failures: u32,
    pub fault: Option<Fault>,
    pub polled_ms: u64,
    /// The interval (s) of the poller that keeps this view, 0 when none runs: what
    /// [`state_of`] judges a stale poll by.
    pub every_s: u64,
    pub last_error: Option<String>,
    /// `host:port` the last poll went to.
    pub addr: Option<String>,
    /// When the current run of failed polls began (ms).
    pub failing_since_ms: Option<u64>,
    /// When the owner's `reconnect` command was last started for this lost spell (ms).
    pub reconnect_at_ms: Option<u64>,
    /// How the last `reconnect` went: "exit 0", "exit 3", "timed out after 60 s", ...
    pub reconnect_result: Option<String>,
}

/// How often a lost node's `reconnect` command is run again.
pub const RECONNECT_EVERY_MS: u64 = 15 * 60 * 1000;
/// How long one `reconnect` run may take.
pub const RECONNECT_LIMIT_S: u64 = 60;

/// Is it time to run the `reconnect` command: the node is lost, and it has not been run yet in
/// this spell or the last run was at least [`RECONNECT_EVERY_MS`] ago. Pure.
pub fn reconnect_due(lost: bool, last_at_ms: Option<u64>, now_ms: u64) -> bool {
    lost && last_at_ms.is_none_or(|t| now_ms.saturating_sub(t) >= RECONNECT_EVERY_MS)
}

/// Whether an address is on this Mac: a relay or tunnel, not the node itself.
pub(crate) fn is_loopback(addr: &str) -> bool {
    let host = addr.rsplit_once(':').map_or(addr, |(h, _)| h);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// Why a lost node is lost, for the alert and `mason node list`. Pure.
pub fn lost_cause(v: &View) -> String {
    let mut t = String::new();
    if let Some(a) = &v.addr {
        t.push_str(a);
        t.push(' ');
    }
    match &v.last_error {
        Some(e) => t.push_str(&format!("({e})")),
        None => t.push_str("did not answer"),
    }
    if v.addr.as_deref().is_some_and(is_loopback) {
        t.push_str(" (a local relay; it is down on this Mac)");
    }
    if let Some(ms) = v.failing_since_ms {
        t.push_str(&format!(" since {}", clock_hm(ms)));
    }
    if let Some(r) = &v.reconnect_result {
        t.push_str(&format!("; reconnect command: {r}"));
    }
    t
}

/// `HH:MM` local time of a time in ms since the epoch (`HH:MM UTC` on a UTC machine).
fn clock_hm(ms: u64) -> String {
    clock_hm_tz(ms, crate::localtime::offset_min_at(ms))
}

fn clock_hm_tz(ms: u64, tz_min: i32) -> String {
    mason_core::local_time::hm(ms, tz_min)
}

/// Run `cmd` through `sh -c` with the limit; how it ended, as text. Blocking.
pub fn run_reconnect(cmd: &str, limit: Duration) -> String {
    let mut child = match std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return format!("could not start: {e}"),
    };
    let end = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                return match st.code() {
                    Some(c) => format!("exit {c}"),
                    None => "killed by a signal".into(),
                }
            }
            Ok(None) if std::time::Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return format!("timed out after {} s", limit.as_secs());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return format!("wait failed: {e}"),
        }
    }
}

/// After a poll: start the owner's `reconnect` command for a lost node when it is due.
fn maybe_reconnect(d: &Arc<Daemon>, cfg: &NodesCfg, row: &mason_store::NodeRow, now: u64) {
    let Some(cmd) = cfg.reconnect.get(&row.name).cloned() else {
        return;
    };
    let Some(v) = d.nodes.view(&row.nid) else {
        return;
    };
    let lost = matches!(state_of(&v, cfg.lost_after_polls), NodeState::Lost(_));
    if !reconnect_due(lost, v.reconnect_at_ms, now) {
        return;
    }
    if let Some(v) = d.nodes.lock().views.get_mut(&row.nid) {
        v.reconnect_at_ms = Some(now);
        v.reconnect_result = Some("running".into());
    }
    tracing::warn!("node {} is lost: running its reconnect command", row.name);
    let (d, nid, name) = (d.clone(), row.nid.clone(), row.name.clone());
    std::thread::spawn(move || {
        let r = run_reconnect(&cmd, Duration::from_secs(RECONNECT_LIMIT_S));
        tracing::warn!("node {name}: reconnect command ended: {r}");
        if let Some(v) = d.nodes.lock().views.get_mut(&nid) {
            v.reconnect_result = Some(r);
        }
        d.poke();
    });
}

/// A poll that got an answer, but not a good one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    NotPaired,
    WrongCertificate,
    Incompatible(String),
    LocalNetworkDenied,
    LocalNetworkUnapplied,
}

/// A view whose last poll is older than this many poll intervals is as good as lost: the poller
/// that would have refreshed it is gone or stuck.
pub const STALE_POLLS: u64 = 3;

/// The state a view amounts to, by the clock and the interval of the poller that keeps it.
pub fn state_of(v: &View, lost_after: u32) -> NodeState {
    state_at(v, lost_after, now_ms(), v.every_s)
}

/// [`state_of`] at the time `now` with polls expected every `every_s` seconds (0: not known, so
/// no view is stale). A view polled more than [`STALE_POLLS`] intervals ago is
/// [`NodeState::Lost`], whatever its last status said. Pure.
pub fn state_at(v: &View, lost_after: u32, now: u64, every_s: u64) -> NodeState {
    let s = state_now(v, lost_after);
    let stale = every_s > 0
        && v.polled_ms > 0
        && now.saturating_sub(v.polled_ms) > STALE_POLLS * every_s * 1000;
    match s {
        NodeState::Accepting | NodeState::NotAccepting(_) | NodeState::Silent(_) if stale => {
            NodeState::Lost(v.failures.max(lost_after.max(1)))
        }
        s => s,
    }
}

fn state_now(v: &View, lost_after: u32) -> NodeState {
    match &v.fault {
        Some(Fault::NotPaired) => return NodeState::NotPaired,
        Some(Fault::WrongCertificate) => return NodeState::WrongCertificate,
        Some(Fault::Incompatible(m)) => return NodeState::Incompatible(m.clone()),
        Some(Fault::LocalNetworkDenied) => return NodeState::LocalNetworkDenied,
        Some(Fault::LocalNetworkUnapplied) => return NodeState::LocalNetworkUnapplied,
        None => {}
    }
    if v.failures >= lost_after.max(1) {
        return NodeState::Lost(v.failures);
    }
    if v.failures > 0 {
        return NodeState::Silent(v.failures);
    }
    let Some(s) = &v.status else {
        return NodeState::NotPolled;
    };
    if s["accepting"].as_bool() == Some(true) {
        NodeState::Accepting
    } else {
        NodeState::NotAccepting(
            s["why_not"]
                .as_str()
                .unwrap_or("it did not say why")
                .to_string(),
        )
    }
}

/// What the registry knows.
pub struct Nodes {
    inner: Mutex<Inner>,
    /// What building and sending a runtime to a node go through; tests stand in for it.
    io: Mutex<Option<Arc<dyn crate::node_fleet::FleetIo>>>,
    /// The first poll of the paired nodes since the start has finished (#2520).
    polled: std::sync::atomic::AtomicBool,
    /// Each node's open load bucket (task 3826).
    load: Mutex<crate::node_load::LoadHistory>,
    /// `[nodes] status_every_s` as this daemon's poller last read it, 0 while none runs. It is
    /// this daemon's own: a process may hold several (the tests do), and one's poller says
    /// nothing of when another's views are refreshed.
    every_s: std::sync::atomic::AtomicU64,
}

/// How long after a start a suite waits for the first node poll before it is placed without
/// one.
const FIRST_POLL_BOUND_MS: u64 = 30_000;

/// Whether a suite placed now should wait for the first node poll: nodes are paired, none has
/// been polled since the start, and `since_start_ms` is under the bound. Pure.
pub fn must_wait_for_first_poll(paired: usize, polled: bool, since_start_ms: u64) -> bool {
    paired > 0 && !polled && since_start_ms < FIRST_POLL_BOUND_MS
}

/// Hold a suite about to be placed until the first poll of the nodes after a start has answered
/// (or the bound passed), so it is offered to a node that is merely not polled yet instead of
/// going to GitHub (#2520).
pub fn await_first_poll(d: &Daemon) {
    loop {
        let polled = d.nodes.polled.load(std::sync::atomic::Ordering::SeqCst);
        // Before the first poll the cached list is empty: ask the store.
        let paired = if polled { 0 } else { self::paired(d).len() };
        if !must_wait_for_first_poll(paired, polled, now_ms().saturating_sub(d.started_ms)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How long a node is not sent a suite after a run of it found a tool missing there.
const REFUSED_MS: u64 = 30 * 60_000;

/// What a node said it cannot run, and which runs found that out.
#[derive(Default)]
struct Refusal {
    until_ms: u64,
    runs: Vec<String>,
    /// Why, when it is not a missing tool: the suite reached its limit on this node (#2029).
    why: Option<String>,
}

/// What a refusal is kept under: the suite's name, or the command of a run with no suite.
pub fn refusal_key<'a>(suite_name: &'a str, command: &'a str) -> &'a str {
    if suite_name.is_empty() {
        command
    } else {
        suite_name
    }
}

impl Inner {
    /// The record for this node at the fingerprint it was paired with.
    fn seen(&self, nid: &str, fp: &str) -> Option<&Discovered> {
        self.discovered.get(&(nid.to_string(), fp.to_string()))
    }
}

#[derive(Default)]
struct Inner {
    /// By `(nid, fingerprint)`: a later record that claims a known id with another certificate
    /// sits beside the real one and never replaces it (task 2377).
    discovered: BTreeMap<(String, String), Discovered>,
    views: BTreeMap<String, View>,
    identity: Option<(Vec<u8>, Vec<u8>)>,
    /// The paired nodes as of the last poll (or add or remove), so a placement decision reads no
    /// store.
    paired: Vec<mason_store::NodeRow>,
    /// The runs a node could not run for want of a tool (s1468), by `(nid, project, key)`.
    refused: BTreeMap<(String, String, String), Refusal>,
    /// Since when a node has run fewer jobs than the broker holds units for it, by node id
    /// (#2523); gone when the two agree.
    surplus_since: BTreeMap<(String, u64), u64>,
    /// For how many polls in a row a node has run more jobs than the broker holds units for, by
    /// node id (#2771); gone when the two agree.
    gap_polls: BTreeMap<String, u32>,
    /// The latest units released for having no job on the node (#2523), newest last.
    released: Vec<ReleasedHold>,
    /// `[nodes]` as last read, by configuration directory, with the file's stamp.
    cfg: BTreeMap<std::path::PathBuf, (Option<(std::time::SystemTime, u64)>, NodesCfg)>,
}

impl Default for Nodes {
    fn default() -> Self {
        Nodes::new()
    }
}

impl Nodes {
    pub fn new() -> Self {
        Nodes {
            inner: Mutex::new(Inner::default()),
            io: Mutex::new(None),
            polled: std::sync::atomic::AtomicBool::new(false),
            load: Mutex::default(),
            every_s: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Fold one poll into the node's load history; the samples of a bucket it ends.
    pub(crate) fn load_add(
        &self,
        nid: &str,
        at: u64,
        v: &View,
        here: crate::node_load::Here<'_>,
    ) -> Vec<(String, mason_core::introspect::TimingSample)> {
        let mut g = self.load.lock().unwrap_or_else(|e| e.into_inner());
        g.add(nid, at, v, here)
    }

    /// Run `run` found that node `nid` cannot run `key` of `project`: the node is not sent it
    /// for [`REFUSED_MS`]. `false`: this run found the same on this node before, so it is not
    /// the node's fault alone and its result stands.
    pub fn refuse(&self, nid: &str, project: &str, key: &str, run: &str, now_ms: u64) -> bool {
        let mut g = self.lock();
        let r = g
            .refused
            .entry((nid.to_string(), project.to_string(), key.to_string()))
            .or_default();
        if r.runs.iter().any(|x| x == run) {
            return false;
        }
        r.runs.push(run.to_string());
        if r.runs.len() > 50 {
            r.runs.remove(0);
        }
        r.until_ms = now_ms + REFUSED_MS;
        r.why = None;
        true
    }

    /// Runs of `key` of `project` kept reaching their limit on node `nid`: keep the suite off
    /// the node until `until_ms`, for `why`. After it one run tries again.
    pub fn refuse_limit(&self, nid: &str, project: &str, key: &str, why: &str, until_ms: u64) {
        let mut g = self.lock();
        let r = g
            .refused
            .entry((nid.to_string(), project.to_string(), key.to_string()))
            .or_default();
        r.until_ms = until_ms;
        r.why = Some(why.to_string());
    }

    /// Why node `nid` is kept off `key` of `project` for limit hits, while it is.
    pub fn limit_refusal(
        &self,
        nid: &str,
        project: &str,
        key: &str,
        now_ms: u64,
    ) -> Option<String> {
        self.lock()
            .refused
            .get(&(nid.to_string(), project.to_string(), key.to_string()))
            .filter(|r| now_ms < r.until_ms)
            .and_then(|r| r.why.clone())
    }

    /// Is node `nid` held back from runs of `key` of `project` now?
    pub fn refused(&self, nid: &str, project: &str, key: &str, now_ms: u64) -> bool {
        self.lock()
            .refused
            .get(&(nid.to_string(), project.to_string(), key.to_string()))
            .is_some_and(|r| now_ms < r.until_ms)
    }

    /// The paired nodes and what the last poll of each left.
    pub fn snapshot(&self) -> (Vec<mason_store::NodeRow>, BTreeMap<String, View>) {
        let g = self.lock();
        (g.paired.clone(), g.views.clone())
    }

    /// How a runtime is built and sent: the real way unless a test set another.
    pub fn io(&self) -> Arc<dyn crate::node_fleet::FleetIo> {
        self.io
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| Arc::new(crate::node_fleet::RealIo))
    }

    /// Stand in for building and sending (tests).
    pub fn set_io(&self, io: Arc<dyn crate::node_fleet::FleetIo>) {
        *self.io.lock().unwrap_or_else(|e| e.into_inner()) = Some(io);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn see(&self, n: Discovered) {
        self.lock()
            .discovered
            .insert((n.nid.clone(), n.fingerprint.clone()), n);
    }

    pub fn forget_instance(&self, fullname: &str) {
        self.lock().discovered.retain(|_, n| n.fullname != fullname);
    }

    pub fn discovered(&self) -> Vec<Discovered> {
        self.lock().discovered.values().cloned().collect()
    }

    /// The paired nodes that are taking work and have what a run needs, as `(row, host, port,
    /// status)` with the address to reach each at, the coolest die first.
    pub fn usable(
        &self,
        cfg: &NodesCfg,
        project: &str,
        suite_name: &str,
        command: &str,
        needs: &[String],
    ) -> Vec<(mason_store::NodeRow, String, u16, Value)> {
        let key = refusal_key(suite_name, command);
        let now = now_ms();
        let g = self.lock();
        let mut out: Vec<(mason_store::NodeRow, String, u16, Value)> = g
            .paired
            .iter()
            .filter_map(|r| {
                let v = g.views.get(&r.nid)?;
                if !state_of(v, cfg.lost_after_polls).usable() {
                    return None;
                }
                let s = v.status.clone()?;
                if !covers_run(&s, suite_name, command, needs) {
                    return None;
                }
                if g.refused
                    .get(&(r.nid.clone(), project.to_string(), key.to_string()))
                    .is_some_and(|x| now < x.until_ms)
                {
                    return None;
                }
                let (host, port) = endpoint(r, g.seen(&r.nid, &r.fingerprint));
                Some((r.clone(), host, port, s))
            })
            .collect();
        out.sort_by(|a, b| {
            let die = |s: &Value| s["thermal"]["die_c"].as_f64().unwrap_or(f64::MAX);
            die(&a.3)
                .partial_cmp(&die(&b.3))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.name.cmp(&b.0.name))
        });
        out
    }

    /// A client for the paired node `nid` whatever state it is in (a job it already has is
    /// followed to its end even when the node has since stopped taking new ones), with the
    /// node's architecture from its last status.
    pub fn client_for(
        &self,
        d: &Daemon,
        nid: &str,
    ) -> Option<(mason_store::NodeRow, NodeClient, String)> {
        let (row, host, port, arch) = {
            let g = self.lock();
            let row = g.paired.iter().find(|r| r.nid == nid)?.clone();
            let (host, port) = endpoint(&row, g.seen(&row.nid, &row.fingerprint));
            let arch = g
                .views
                .get(nid)
                .and_then(|v| v.status.as_ref())
                .and_then(|s| s["arch"].as_str())
                .unwrap_or_default()
                .to_string();
            (row, host, port, arch)
        };
        let identity = self.identity(d).ok()?;
        let client = NodeClient::new(identity, &host, port, &row.fingerprint).ok()?;
        Some((row, client.with_timeout(Duration::from_secs(60)), arch))
    }

    pub fn view(&self, nid: &str) -> Option<View> {
        self.lock().views.get(nid).cloned()
    }

    fn set_view(&self, nid: &str, mut v: View) {
        v.every_s = self.every_s.load(std::sync::atomic::Ordering::Relaxed);
        self.lock().views.insert(nid.to_string(), v);
    }

    /// A test seam: a paired node `nid` named `name` that last said `status`, as a poll leaves
    /// it. Tests stand in for the poll with it (and for what it does to the broker's pool of the
    /// node: [`crate::sched::Broker::set_pool_units`]).
    pub fn seed(&self, nid: &str, name: &str, status: Value) {
        self.seed_at(nid, name, 1, "fp", status);
    }

    /// [`Nodes::seed`] for a node a test serves itself on `127.0.0.1:port`, with the
    /// certificate fingerprint it answers with.
    pub fn seed_at(&self, nid: &str, name: &str, port: u16, fingerprint: &str, status: Value) {
        let mut g = self.lock();
        g.paired.retain(|r| r.nid != nid);
        g.paired.push(mason_store::NodeRow {
            nid: nid.to_string(),
            name: name.to_string(),
            host: "127.0.0.1".into(),
            port,
            fingerprint: fingerprint.into(),
            paired_at: 0,
        });
        g.views.insert(
            nid.to_string(),
            View {
                status: Some(status),
                ..View::default()
            },
        );
    }

    fn forget_view(&self, nid: &str) {
        self.lock().views.remove(nid);
    }

    fn set_paired(&self, rows: Vec<mason_store::NodeRow>) {
        self.lock().paired = rows;
    }

    /// `[nodes]` from `daemon.toml`, read again only when the file changed. A file that does not
    /// parse reads as no nodes.
    pub fn cfg(&self, config_dir: &std::path::Path) -> NodesCfg {
        let path = config_dir.join("daemon.toml");
        let stamp = std::fs::metadata(&path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut g = self.lock();
        if let Some((s, c)) = g.cfg.get(config_dir) {
            if *s == stamp {
                return c.clone();
            }
        }
        let c = load_nodes(config_dir).unwrap_or_default();
        g.cfg.insert(config_dir.to_path_buf(), (stamp, c.clone()));
        c
    }

    fn identity(&self, d: &Daemon) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
        let mut g = self.lock();
        if let Some(i) = &g.identity {
            return Ok(i.clone());
        }
        let i = crate::lan::load_or_create_identity(&d.cfg.data_dir)?;
        g.identity = Some(i.clone());
        Ok(i)
    }
}

fn paired(d: &Daemon) -> Vec<mason_store::NodeRow> {
    d.store.list_nodes().unwrap_or_default()
}

/// The address to reach a paired node at: where mDNS sees it now (when its id and fingerprint
/// are the paired ones, so a new address after DHCP is followed), else where it was paired.
fn endpoint(row: &mason_store::NodeRow, seen: Option<&Discovered>) -> (String, u16) {
    match seen {
        Some(s) if s.fingerprint == row.fingerprint && !s.addrs.is_empty() => {
            (s.addrs[0].clone(), s.port)
        }
        _ => (row.host.clone(), row.port),
    }
}

/// What every paired node has for building software, by node name (task 2114). A node that did
/// not answer, answered with an error, or has no inventory route (an old one) says why instead.
/// The nodes are asked at the same time.
pub async fn node_inventories(
    d: &Arc<Daemon>,
) -> Vec<(String, Result<crate::inventory::Inventory, String>)> {
    let rows = paired(d);
    let mut tasks = vec![];
    for row in rows {
        let d = d.clone();
        let (labelled_d, name) = (d.clone(), row.name.clone());
        tasks.push((
            name,
            tokio::spawn(crate::loop_label::labelled(
                labelled_d,
                "node-inventory",
                async move {
                    let Some((_, client, _)) = d.nodes.client_for(&d, &row.nid) else {
                        return Err("this Mac cannot reach the node".to_string());
                    };
                    let client = client.with_timeout(Duration::from_secs(60));
                    match client.request("GET", "/node/inventory", None).await {
                        Ok(r) => crate::inventory::from_reply(r.status, &r.json()),
                        Err(e) => Err(format!("did not answer: {e}")),
                    }
                },
            )),
        ));
    }
    let mut out = vec![];
    for (name, t) in tasks {
        out.push((
            name,
            t.await
                .unwrap_or_else(|_| Err("the request failed inside MASON".to_string())),
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Ask one paired node for its status, sending it the settings this coordinator has for it.
async fn poll_one(
    d: &Arc<Daemon>,
    cfg: &NodesCfg,
    row: &mason_store::NodeRow,
    identity: (Vec<u8>, Vec<u8>),
    needs: &[String],
) -> View {
    let before = d.nodes.view(&row.nid).unwrap_or_default();
    let seen = d.nodes.lock().seen(&row.nid, &row.fingerprint).cloned();
    let (host, port) = endpoint(row, seen.as_ref());
    let mut v = View {
        polled_ms: now_ms(),
        ..before.clone()
    };
    let client = match NodeClient::new(identity, &host, port, &row.fingerprint) {
        Ok(c) => c.with_timeout(Duration::from_secs(10)),
        Err(e) => {
            v.failures += 1;
            v.last_error = Some(e.to_string());
            return v;
        }
    };
    // While a session runs on the model this node hosts, its build capacity is lower.
    let settings = cfg
        .settings_in_use(&row.name, model_in_use(d, cfg, &row.name))
        .to_json();
    // The needs go in the query: an older node ignores it, where a new key in the settings
    // would be refused.
    let query: Vec<String> = needs.iter().map(|n| format!("need={n}")).collect();
    let path = if query.is_empty() {
        "/node/status".to_string()
    } else {
        format!("/node/status?{}", query.join("&"))
    };
    match client.request("POST", &path, Some(&settings)).await {
        Ok(r) if r.status == 200 => {
            let s = r.json();
            v.failures = 0;
            v.last_error = None;
            let proto = s["node_proto"].as_u64().unwrap_or(0);
            v.fault = (proto != u64::from(NODE_PROTO)).then(|| {
                Fault::Incompatible(format!(
                    "node protocol {proto} here, {NODE_PROTO} on this coordinator"
                ))
            });
            // Each job's quiet time goes to the run registry, for the restart refusal and
            // stuck:long evidence. Display only: nothing here stops a run.
            if let Some(list) = s["jobs"]["list"].as_array() {
                for j in list {
                    if let (Some(id), Some(q)) = (j["id"].as_str(), j["quiet_s"].as_u64()) {
                        crate::remote_runs::set_quiet(id, q);
                    }
                }
            }
            v.status = Some(s);
        }
        Ok(r) if r.status == 403 => {
            v.failures = 0;
            v.fault = Some(Fault::NotPaired);
            v.last_error = Some(r.error_text());
        }
        Ok(r) => {
            v.failures += 1;
            v.last_error = Some(r.error_text());
        }
        Err(ClientError::WrongFingerprint { .. }) => {
            v.failures = 0;
            v.fault = Some(Fault::WrongCertificate);
            v.last_error = Some("the node presented another certificate".into());
        }
        Err(ClientError::LocalNetworkDenied(a)) => {
            v.failures += 1;
            v.fault = Some(Fault::LocalNetworkDenied);
            v.last_error = Some(ClientError::LocalNetworkDenied(a).to_string());
        }
        Err(ClientError::LocalNetworkUnapplied(a)) => {
            v.failures += 1;
            v.fault = Some(Fault::LocalNetworkUnapplied);
            v.last_error = Some(ClientError::LocalNetworkUnapplied(a).to_string());
        }
        Err(e) => {
            v.failures += 1;
            v.fault = None;
            v.last_error = Some(e.to_string());
        }
    }
    v.addr = Some(format!("{host}:{port}"));
    if v.failures == 0 {
        v.failing_since_ms = None;
        v.reconnect_at_ms = None;
        v.reconnect_result = None;
    } else if v.failing_since_ms.is_none() {
        v.failing_since_ms = Some(v.polled_ms);
    }
    v
}

/// The address a paired node called `name` is reached at now (where mDNS sees it, else where
/// it was paired). This is the existing node address; the model server's port goes with it.
pub fn node_host(d: &Daemon, name: &str) -> Option<String> {
    let row = paired(d).into_iter().find(|r| r.name == name)?;
    let seen = d.nodes.lock().seen(&row.nid, &row.fingerprint).cloned();
    Some(endpoint(&row, seen.as_ref()).0)
}

/// Does a session run on the model node `name` hosts? True when an account that names the node
/// holds a session now.
pub fn model_in_use(d: &Daemon, cfg: &NodesCfg, name: &str) -> bool {
    cfg.llm.contains_key(name)
        && d.accounts
            .iter()
            .filter(|a| a.node.as_deref() == Some(name))
            .any(|a| d.broker.used(&crate::sched::llm_resource(&a.name)) > 0)
}

/// Poll every paired node once, all at the same time. Public so a test can drive it.
pub async fn poll_once(d: &Arc<Daemon>) {
    let cfg = load_nodes(&d.cfg.config_dir).unwrap_or_default();
    let rows = paired(d);
    d.nodes.set_paired(rows.clone());
    let Ok(identity) = d.nodes.identity(d) else {
        return;
    };
    let needs = wanted_needs(d, &cfg);
    let rows_again = rows.clone();
    let mut set = tokio::task::JoinSet::new();
    for row in rows {
        let (d, cfg, id) = (d.clone(), cfg.clone(), identity.clone());
        let needs = needs.clone();
        set.spawn(async move {
            let v = poll_one(&d, &cfg, &row, id, &needs).await;
            (row.nid, v)
        });
    }
    while let Some(joined) = set.join_next().await {
        // A poll that panicked is lost; the others still count.
        let Ok((nid, v)) = joined else {
            crate::bg::report(d, "nodes-poller poll_one", &"a node poll task panicked");
            continue;
        };
        set_capacity(d, &nid, &v, cfg.lost_after_polls);
        crate::node_load::record(d, &nid, &v);
        d.nodes.set_view(&nid, v);
        if let Some(r) = rows_again.iter().find(|r| r.nid == nid) {
            maybe_reconnect(d, &cfg, r, now_ms());
        }
    }
    d.nodes
        .polled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // A unit a node freed may take a step that waits for a GitHub runner (#1956).
    crate::gha_hop::sweep(d);
    push_runtimes(d, &cfg);
}

/// Ask the paired node `nid` for its status now, between the poller's passes, for a run that
/// finds its view unusable (#4105). Only an answer replaces the view: a request that fails
/// counts nothing towards losing the node, which stays the poller's to judge.
pub(crate) fn poll_now(d: &Arc<Daemon>, nid: &str) {
    let cfg = load_nodes(&d.cfg.config_dir).unwrap_or_default();
    let Some(row) = paired(d).into_iter().find(|r| r.nid == nid) else {
        return;
    };
    let Ok(identity) = d.nodes.identity(d) else {
        return;
    };
    let needs = wanted_needs(d, &cfg);
    let v = crate::node_client::block_on(poll_one(d, &cfg, &row, identity, &needs));
    if v.failures == 0 {
        set_capacity(d, nid, &v, cfg.lost_after_polls);
        d.nodes.set_view(nid, v);
    }
}

/// Does a node need the runtime `mine`? It is not running it,does not hold it (installed, and
/// waiting to take over) and is of an architecture there is a build for. Its protocol does not
/// matter: `PUT /node/runtime` is how a node on another protocol is brought up to date, so a
/// protocol bump must not strand it (s1122). Pure.
pub fn needs_runtime(status: &Value, mine: &str) -> bool {
    status["runtime_sha"].as_str() != Some(mine)
        && !status["runtimes"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(mine)))
        && crate::node_runtime::triple_for(status["arch"].as_str().unwrap_or("")).is_some()
}

/// After each poll, send every paired node that lacks the runtime this daemon runs the runtime
/// cross-built and signed for its architecture (`PUT /node/runtime`): the nodes an update could
/// not reach, and any that came back since. The node verifies it against the team it pinned at
/// pairing and takes over once its jobs have ended. One push at a time per node, and a failed one
/// is tried again after ten minutes (`mason node update` does not wait). Nothing happens without
/// a `sign_identity` in `update.toml`, nor while an update is under way (it sends its own).
fn push_runtimes(d: &Arc<Daemon>, cfg: &NodesCfg) {
    if !cfg.push_runtime || crate::node_fleet::update_under_way(d) {
        return;
    }
    let Some(mine) = d.cfg.runtime_sha.clone() else {
        return;
    };
    let Ok(ucfg) = crate::update::UpdateCfg::load(&d.cfg.config_dir) else {
        return;
    };
    if ucfg.sign_identity.is_none() {
        return;
    }
    for c in crate::node_fleet::candidates(d, &mine) {
        let _ = crate::node_fleet::start_push(d, &ucfg, &c, &mine, false);
    }
}

/// `POST /nodes/update {name?, all?}`: send the runtime this coordinator runs to a node, or to
/// every node, now, whatever the retry wait says (`mason node update`). It answers when the
/// sends have started; `GET /nodes` shows how each goes.
pub async fn update(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let name = b["name"].as_str().map(String::from);
    let all = b["all"].as_bool().unwrap_or(false);
    if name.is_none() && !all {
        return Err(fail(400, "which node? `mason node update NAME` or `--all`"));
    }
    let Some(mine) = d.cfg.runtime_sha.clone() else {
        return Err(fail(
            409,
            "this daemon is not running from a runtime (`mason update` first): there is nothing to send",
        ));
    };
    if crate::node_fleet::update_under_way(&d) {
        return Err(fail(
            409,
            "an update is under way; it sends the nodes their runtime itself (`mason update status`)",
        ));
    }
    let ucfg = crate::update::UpdateCfg::load(&d.cfg.config_dir).map_err(|e| fail(409, e))?;
    if ucfg.sign_identity.is_none() {
        return Err(fail(
            409,
            "update.toml has no `sign_identity`: a node takes only a runtime signed by a team",
        ));
    }
    let (rows, views) = d.nodes.snapshot();
    let chosen: Vec<&mason_store::NodeRow> = rows
        .iter()
        .filter(|r| all || name.as_deref() == Some(r.name.as_str()))
        .collect();
    if chosen.is_empty() {
        return Err(match name {
            Some(n) => fail(404, format!("no paired node is called {n}")),
            None => fail(404, "no node is paired"),
        });
    }
    let out: Vec<Value> = chosen
        .iter()
        .map(|r| {
            let status = views.get(&r.nid).and_then(|v| v.status.clone());
            let result = |started: bool, state: String, note: String| {
                json!({"name": r.name, "started": started, "state": state, "note": note})
            };
            let Some(status) = status else {
                return result(
                    false,
                    crate::node_fleet::Fleet::WillUpdateWhenBack.text(),
                    "it has not answered yet; it is sent the runtime when it does".into(),
                );
            };
            if !needs_runtime(&status, &mine) {
                let f = crate::node_fleet::fleet_state(Some(&status), true, &mine, None);
                return result(false, f.text(), "it has the runtime already".into());
            }
            let c = crate::node_fleet::Candidate {
                nid: r.nid.clone(),
                name: r.name.clone(),
                arch: status["arch"].as_str().unwrap_or_default().to_string(),
            };
            match crate::node_fleet::start_push(&d, &ucfg, &c, &mine, true) {
                Ok(()) => result(
                    true,
                    crate::node_fleet::Fleet::Building(c.arch.clone()).text(),
                    "sending; `mason node list` shows how it goes".into(),
                ),
                Err(why) => result(false, "not started".into(), why),
            }
        })
        .collect();
    Ok(axum::Json(json!({"runtime": mine, "nodes": out})))
}

/// The paired node called `name`, and a client for it.
fn named(
    d: &Daemon,
    name: &str,
) -> Result<(mason_store::NodeRow, NodeClient), (axum::http::StatusCode, axum::Json<Value>)> {
    let row = paired(d)
        .into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| fail(404, format!("no paired node is called {name:?}")))?;
    let (row, client, _) = d
        .nodes
        .client_for(d, &row.nid)
        .ok_or_else(|| fail(500, format!("cannot make a client for node {name}")))?;
    Ok((row, client))
}

/// `POST /nodes/sync {name, project, base?}`: `mason node sync`. Sends the node a full bundle of
/// the project's base tip and re-sets `origin/<base>` in its mirror.
pub async fn sync(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let (row, client) = named(&d, &name)?;
    let cfg = d
        .project_id_by_name(&project)
        .and_then(|i| d.project(i))
        .cloned()
        .ok_or_else(|| fail(404, format!("no project is called {project:?}")))?;
    let base_ref = match b["base"].as_str().filter(|s| !s.is_empty()) {
        // The remote's branch when there is one, as for the project's own base.
        Some(base) => {
            let remote = cfg.remote.clone().unwrap_or_else(|| "origin".into());
            crate::remote::remote_base_ref(&cfg.path, &remote, base)
        }
        None => crate::remote::base_ref_of(&d, &project)
            .ok_or_else(|| fail(409, format!("{project} has no base")))?,
    };
    let node = row.name.clone();
    let p = project.clone();
    // A thread of its own: a large bundle must not hold one of the pool's.
    let synced = tokio::task::spawn_blocking(move || {
        let client = client.with_timeout(crate::node_exec::SYNC_TIMEOUT);
        crate::node_exec::sync_base(&client, &node, &cfg.path, &p, &base_ref)
    })
    .await
    .map_err(|_| fail(500, "the sync did not finish"))?
    .map_err(|e| fail(502, e))?;
    tracing::info!(node = %row.name, %project, "synced origin/{} to {}", synced.name, synced.sha);
    Ok(axum::Json(json!({
        "node": row.name, "project": project, "base": synced.name,
        "tip": synced.tip, "sha": synced.sha, "path": synced.path,
    })))
}

/// `POST /nodes/show {name}`: one node's row of `GET /nodes`, with the mirrors it keeps for this
/// coordinator and their `origin/*` refs, asked of it now.
pub async fn show(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let (row, client) = named(&d, &name)?;
    let cfg = load_nodes(&d.cfg.config_dir).unwrap_or_default();
    let goal = crate::node_fleet::goal(&d);
    let mut out = row_json(
        &row,
        &d.nodes.view(&row.nid).unwrap_or_default(),
        &cfg,
        goal.as_deref(),
    );
    match client.request("GET", "/node/mirrors", None).await {
        Ok(r) if r.status == 200 => {
            let mut mirrors = r.json()["mirrors"].as_array().cloned().unwrap_or_default();
            for m in &mut mirrors {
                // The branch the coordinator measures this project from, to say when it is not set.
                let base = m["project"]
                    .as_str()
                    .and_then(|p| d.project_id_by_name(p))
                    .and_then(|i| d.project(i))
                    .map(|p| p.base.clone());
                if let Some(base) = base {
                    m["base"] = json!(base);
                }
            }
            out["mirrors"] = Value::Array(mirrors);
        }
        Ok(r) if r.status == 404 => {
            out["mirrors_error"] = json!(format!(
                "its runtime is older than this coordinator's (`mason node update {name}`)"
            ));
        }
        Ok(r) => out["mirrors_error"] = json!(r.error_text()),
        Err(e) => out["mirrors_error"] = json!(e.to_string()),
    }
    Ok(axum::Json(out))
}

/// The broker resource a node's units are leased from.
/// The name of node `nid` (the id when it is not paired).
pub fn name_of(d: &Daemon, nid: &str) -> String {
    d.nodes
        .snapshot()
        .0
        .into_iter()
        .find(|r| r.nid == nid)
        .map_or_else(|| nid.to_string(), |r| r.name)
}

pub fn resource(nid: &str) -> String {
    format!("node:{nid}")
}

/// The node whose units `resource` names (the inverse of [`resource`]); `None` for any other
/// resource.
pub fn nid_of_resource(resource: &str) -> Option<&str> {
    resource.strip_prefix("node:").filter(|n| !n.is_empty())
}

/// The units this coordinator may hold on a node: what the node has free plus what this
/// coordinator holds there already, so the limit means the node's real capacity. A node that is
/// not taking work keeps what is held and grants one more at most, so a step that queued for it
/// is let through to find that out (and fall back) instead of waiting for a node that is gone.
fn set_capacity(d: &Arc<Daemon>, nid: &str, v: &View, lost_after: u32) {
    let name = resource(nid);
    let held = d.broker.used(&name);
    let (free, max) = v
        .status
        .as_ref()
        .map(|s| {
            let max = s["jobs"]["max"].as_u64().unwrap_or(0);
            let running = s["jobs"]["running"].as_u64().unwrap_or(0);
            (max.saturating_sub(running) as u32, max as u32)
        })
        .unwrap_or((0, 0));
    let units = capacity_units(free, held, max, state_of(v, lost_after).usable());
    d.broker.set_pool_units(&name, units.max(1));
}

/// The units the broker may lease of a node: what the node has free plus what this coordinator
/// holds, and never more than the node's own `max` jobs. A unit leased but not yet running at the
/// node is in `held` and not yet in the node's `running`, so `free + held` counted it twice and
/// the pool read `7/7` on a node with six job slots (2026-11-27). Held units stay whatever the
/// node says (they are given back by their runs), and a node that does not say its `max` is not
/// capped.
pub fn capacity_units(free: u32, held: u32, max: u32, usable: bool) -> u32 {
    if !usable {
        return held;
    }
    let sum = free + held;
    if max == 0 {
        sum
    } else {
        sum.min(max).max(held)
    }
}

/// The `needs` of the suite `suite_name` in `project`'s definition as it is now.
pub fn needs_of(d: &Daemon, project: &str, suite_name: &str) -> Vec<String> {
    d.project_id_by_name(project)
        .map(|p| d.current_def(p))
        .and_then(|def| {
            def.testing
                .suites
                .iter()
                .find(|s| s.name == suite_name)
                .map(|s| s.needs.clone())
        })
        .unwrap_or_default()
}

/// The `runs_on` the project's definition gives the suite `suite_name`, if any.
pub fn runs_on_of(d: &Daemon, project: &str, suite_name: &str) -> Option<String> {
    let def = d.current_def(d.project_id_by_name(project)?);
    def.testing.suite(suite_name)?.runs_on.clone()
}

/// Every need that a suite of a project that may use nodes names, in order: what each node is
/// asked whether it has.
pub fn wanted_needs(d: &Daemon, cfg: &NodesCfg) -> Vec<String> {
    let all: std::collections::BTreeSet<String> = d
        .projects()
        .iter()
        .filter(|(_, p)| cfg.allows(&p.id))
        .flat_map(|(pid, _)| {
            d.current_def(*pid)
                .testing
                .suites
                .iter()
                .flat_map(|s| s.needs.clone())
                .collect::<Vec<_>>()
        })
        .filter(|n| mason_testing::valid_need(n))
        .collect();
    all.into_iter().collect()
}

/// The operating system a runner kind (`runs_on = "windows-2022"`) stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    #[default]
    Macos,
}

/// The OS a `runs_on` names: windows, ubuntu/linux, macos. `None` for a label that says none
/// (a self-hosted runner, say): it is not matched against anything.
pub fn os_of(runs_on: &str) -> Option<Os> {
    let r = runs_on.to_ascii_lowercase();
    if r.contains("windows") {
        Some(Os::Windows)
    } else if r.contains("ubuntu") || r.contains("linux") {
        Some(Os::Linux)
    } else if r.contains("macos") {
        Some(Os::Macos)
    } else {
        None
    }
}

/// The OS this host runs.
pub fn host_os() -> Os {
    match std::env::consts::OS {
        "windows" => Os::Windows,
        "linux" => Os::Linux,
        _ => Os::Macos,
    }
}

/// Does a node with this status run the OS `runs_on` names? A node that reports no `os` is an
/// older one, a Mac (`macOS 15.1`); a suite naming no OS goes anywhere.
pub fn os_matches(status: &Value, runs_on: Option<&str>) -> bool {
    let Some(want) = runs_on.and_then(os_of) else {
        return true;
    };
    os_of_status(status) == want
}

/// The OS a node's status reports; a node that reports none is a Mac.
pub fn os_of_status(status: &Value) -> Os {
    let has = status["os"]
        .as_str()
        .unwrap_or("macOS")
        .to_ascii_lowercase();
    if has.contains("windows") {
        Os::Windows
    } else if has.contains("linux") || has.contains("ubuntu") {
        Os::Linux
    } else {
        Os::Macos
    }
}

/// Does a node with this status have what a run of `suite` needs? The toolchain names the suite
/// is known by (`remote::toolchains`) must be installed, and so must the Xcode version its
/// command names and each of its `needs`.
pub fn covers(status: &Value, suite: Option<&mason_testing::Suite>) -> bool {
    match suite {
        Some(s) => {
            os_matches(status, s.runs_on.as_deref())
                && covers_run(status, &s.name, &s.command, &s.needs)
        }
        None => true,
    }
}

/// [`covers`] for a run known by its suite's name, its command and what it needs.
pub fn covers_run(status: &Value, suite_name: &str, command: &str, needs: &[String]) -> bool {
    // A node that does not say it has a need (an older one says nothing) is not taken to.
    if needs
        .iter()
        .any(|n| status["needs"][n] != Value::Bool(true))
    {
        return false;
    }
    let tc = &status["toolchains"];
    let has = |k: &str| tc[k].as_array().is_some_and(|a| !a.is_empty());
    for t in crate::remote::toolchains(suite_name) {
        let key = if t == "swift" { "xcode" } else { t };
        if !has(key) {
            return false;
        }
    }
    // A run that tests with `xcodebuild` needs testmanagerd, which a node with no login session
    // does not have; a node that does not report `xctest` (an older one) is taken at its word.
    if runs_xcode_tests(command) && tc["xctest"].as_array().is_some_and(|a| a.is_empty()) {
        return false;
    }
    // A run that signs needs a keychain that is unlocked and has an identity; a node that does not
    // report `signing` (an older one) is taken at its word.
    if signs(command) {
        if let Some(sg) = crate::node_doctor::Signing::from_json(&status["signing"]) {
            if sg.keychains.iter().any(|k| k.locked) || sg.identities == 0 {
                return false;
            }
        }
    }
    match crate::remote::xcode_requested(command) {
        Some(v) => tc["xcode"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(v.as_str()))),
        None => true,
    }
}

/// The Swift version node `nid` reports, if it does.
pub fn swift_of(d: &Daemon, nid: &str) -> Option<String> {
    let (_, views) = d.nodes.snapshot();
    views
        .get(nid)?
        .status
        .as_ref()?
        .get("toolchains")?
        .get("swift")?
        .as_array()?
        .first()?
        .as_str()
        .map(str::to_string)
}

/// Does node `nid` report an Xcode? A macOS suite moves only to such a node.
pub fn has_xcode(d: &Daemon, nid: &str) -> bool {
    let (_, views) = d.nodes.snapshot();
    views
        .get(nid)
        .and_then(|v| v.status.as_ref())
        .is_some_and(|s| {
            s["toolchains"]["xcode"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        })
}

/// Does `command` sign: `xcodebuild` without `CODE_SIGNING_ALLOWED=NO`, or `codesign`?
pub fn signs(command: &str) -> bool {
    let words: Vec<&str> = command
        .split_whitespace()
        .map(|w| w.trim_matches(|c| c == '"' || c == '\''))
        .collect();
    let is = |w: &&str, name: &str| w.rsplit('/').next() == Some(name);
    words.iter().any(|w| is(w, "codesign"))
        || (words.iter().any(|w| is(w, "xcodebuild"))
            && !words.contains(&"CODE_SIGNING_ALLOWED=NO"))
}

/// Does `command` run `xcodebuild test` (or `test-without-building`)? A build alone does not
/// need the test manager.
pub fn runs_xcode_tests(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words.iter().enumerate().any(|(n, w)| {
        w.rsplit('/').next() == Some("xcodebuild")
            && words[n + 1..]
                .iter()
                .any(|a| matches!(*a, "test" | "test-without-building"))
    })
}

/// Has `project` a `[remote_runs]`, so that a run could wait for GitHub?
pub fn github_possible(d: &Daemon, project: &str) -> bool {
    d.project_id_by_name(project)
        .and_then(|p| d.project(p))
        .is_some_and(|p| p.services.remote.is_some())
}

/// The node's own `(running, max)` jobs from its status; `None` when it does not say its max.
pub fn node_jobs(status: &Value) -> Option<(u32, u32)> {
    let max = status["jobs"]["max"].as_u64().filter(|m| *m > 0)? as u32;
    let running = status["jobs"]["running"].as_u64().unwrap_or(0) as u32;
    Some((running, max))
}

/// Free units of a node: the broker's limit less what it holds, and never more than the node's
/// own `max` less the jobs it reports running (a node's free units are the broker's limit less
/// the larger of the broker's held units and the node's running jobs). Pure.
pub fn reconciled_free(limit: u32, held: u32, node: Option<(u32, u32)>) -> u32 {
    let broker = limit.saturating_sub(held);
    match node {
        Some((running, max)) => broker.min(max.saturating_sub(running)),
        None => broker,
    }
}

/// Units the broker holds for a node beyond the jobs the node runs: held by no job. Pure.
pub fn surplus_units(held: u32, running: u32) -> u32 {
    held.saturating_sub(running)
}

/// A unit released because its holder had no job on the node (#2523).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedHold {
    pub nid: String,
    pub holder: String,
    pub task: Option<u64>,
    pub units: u32,
    pub why: String,
    pub at_ms: u64,
}

/// The units to release now. `since` is when the surplus began (kept across calls: set when it
/// first shows, cleared when it is gone); the surplus counts once it has lasted `grace_ms`. Pure.
pub fn surplus_due(since: &mut Option<u64>, surplus: u32, now: u64, grace_ms: u64) -> u32 {
    if surplus == 0 {
        *since = None;
        return 0;
    }
    let first = *since.get_or_insert(now);
    if now.saturating_sub(first) >= grace_ms {
        surplus
    } else {
        0
    }
}

/// Release the broker units of each usable node that no job of the node accounts for. Each holder
/// is judged by itself (#3887): one with no job on the node, matched as
/// [`crate::node_jobs::classify_jobs`] matches them (a job being sent counts), is released once it
/// has had none for the grace bound (`[nodes] stale_hold_grace`, #2523), whatever other jobs run
/// there. Jobs a node counts but does not list cover holders, those whose task has a run on
/// GitHub and the longest-held last. Each release is logged with its holder and why, and kept for
/// `mason resources`. Returns what was released.
pub fn release_stale_holds(d: &Daemon, now: u64) -> Vec<ReleasedHold> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let (rows, views) = {
        let g = d.nodes.lock();
        (g.paired.clone(), g.views.clone())
    };
    let mut github: Option<std::collections::HashSet<u64>> = None;
    let mut out = vec![];
    for r in rows {
        let Some(v) = views.get(&r.nid) else { continue };
        let Some(status) = v
            .status
            .as_ref()
            .filter(|_| state_of(v, cfg.lost_after_polls).usable())
        else {
            continue;
        };
        let Some((running, _)) = node_jobs(status) else {
            continue;
        };
        let name = resource(&r.nid);
        let holders = d.broker.resource_holders(&name);
        let held: u32 = holders.iter().map(|h| h.units).sum();
        note_gap(d, &r.nid, &r.name, running, held);
        let mut reported = status["jobs"]["list"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // Jobs the node counts and does not name (all of them, on one that lists none).
        let mut unnamed = surplus_units(running, reported.len() as u32);
        for job in crate::node_exec::sending_to(d, &r.nid) {
            if !reported.iter().any(|j| j["id"] == job.as_str()) {
                reported.push(serde_json::json!({"id": job, "mine": true}));
            }
        }
        let mut loose = crate::node_jobs::uncovered(&reported, &holders);
        let gh = github.get_or_insert_with(|| crate::remote::github_run_tasks(d));
        let on_github = |h: &ResourceHolder| h.task.is_some_and(|t| gh.contains(&t.0));
        // The order they are given up in; unnamed jobs cover from the other end.
        let mut order: Vec<usize> = (0..holders.len()).collect();
        order.sort_by_key(|&i| (!on_github(&holders[i]), holders[i].since_ms, holders[i].id));
        for &i in order.iter().rev() {
            let n = loose[i].min(unnamed);
            loose[i] -= n;
            unnamed -= n;
        }
        // The clocks of holders that are gone go with them.
        d.nodes
            .lock()
            .surplus_since
            .retain(|(nid, id), _| *nid != r.nid || holders.iter().any(|h| h.id == *id));
        for i in order {
            let h = &holders[i];
            let key = (r.nid.clone(), h.id);
            let mut since = d.nodes.lock().surplus_since.get(&key).copied();
            let due = surplus_due(&mut since, loose[i], now, cfg.stale_hold_grace_s * 1000);
            {
                let mut g = d.nodes.lock();
                match since {
                    Some(s) => g.surplus_since.insert(key.clone(), s),
                    None => g.surplus_since.remove(&key),
                };
            }
            if due == 0 {
                continue;
            }
            let why = format!(
                "the broker held {held} unit(s) of {} and the node runs {running} job(s); {}; \
                 no job on the node for it for over {} s",
                r.name,
                if on_github(h) {
                    "this holder's task has its run on GitHub"
                } else {
                    "this holder has no job there"
                },
                cfg.stale_hold_grace_s
            );
            let give = BTreeMap::from([(name.clone(), due)]);
            if d.broker.shrink(h.id, &give) {
                tracing::warn!(holder = %h.label, node = %r.name, units = due, "released a node unit: {why}");
                out.push(ReleasedHold {
                    nid: r.nid.clone(),
                    holder: h.label.clone(),
                    task: h.task.map(|t| t.0),
                    units: due,
                    why,
                    at_ms: now,
                });
                // What it still holds starts its own grace.
                d.nodes.lock().surplus_since.remove(&key);
            }
        }
    }
    if !out.is_empty() {
        let mut g = d.nodes.lock();
        g.released.extend(out.iter().cloned());
        let n = g.released.len();
        if n > 20 {
            g.released.drain(..n - 20);
        }
    }
    out
}

/// How many polls in a row a gap must last before it is a notice: more than one poll cycle.
pub const GAP_NOTICE_POLLS: u32 = 2;

/// Count the polls a node has run more jobs than the broker holds (#2771), and log the gap once
/// it has lasted past one poll cycle.
fn note_gap(d: &Daemon, nid: &str, name: &str, running: u32, held: u32) {
    let n = {
        let mut g = d.nodes.lock();
        if running <= held {
            g.gap_polls.remove(nid);
            return;
        }
        let n = g.gap_polls.entry(nid.to_string()).or_insert(0);
        *n += 1;
        *n
    };
    if n == GAP_NOTICE_POLLS {
        let jobs = node_job_list(d, nid);
        let text = crate::node_jobs::gap_text(name, running, held, &jobs).unwrap_or_default();
        tracing::warn!(
            node = name,
            "node runs more jobs than the broker holds: {text}"
        );
    }
}

/// The jobs a node reports, matched to the broker's units for it.
pub fn node_job_list(d: &Daemon, nid: &str) -> Vec<crate::node_jobs::NodeJob> {
    let reported = d
        .nodes
        .lock()
        .views
        .get(nid)
        .and_then(|v| v.status.as_ref())
        .and_then(|s| s["jobs"]["list"].as_array().cloned())
        .unwrap_or_default();
    crate::node_jobs::classify_jobs(&reported, &d.broker.resource_holders(&resource(nid)))
}

/// Per node, the broker's count and the node's own, and the units released for having no job
/// (`mason resources`, #2523).
pub fn count_views(d: &Daemon) -> Vec<Value> {
    let (rows, views, released, gaps) = {
        let g = d.nodes.lock();
        (
            g.paired.clone(),
            g.views.clone(),
            g.released.clone(),
            g.gap_polls.clone(),
        )
    };
    rows.iter()
        .map(|r| {
            let name = resource(&r.nid);
            let list = node_job_list(d, &r.nid);
            let held = d.broker.used(&name);
            let running = views
                .get(&r.nid)
                .and_then(|v| v.status.as_ref())
                .and_then(node_jobs)
                .map_or(0, |j| j.0);
            let gap = crate::node_jobs::gap_text(&r.name, running, held, &list);
            let jobs = views
                .get(&r.nid)
                .and_then(|v| v.status.as_ref())
                .and_then(node_jobs);
            serde_json::json!({
                "nid": r.nid,
                "name": r.name,
                "resource": name,
                "broker_used": d.broker.used(&name),
                "broker_limit": d.broker.limit(&name),
                "node_running": jobs.map(|j| j.0),
                "node_max": jobs.map(|j| j.1),
                "jobs": list.iter().map(crate::node_jobs::job_json).collect::<Vec<_>>(),
                "gap": gap,
                // A notice, not an alert: once the gap has outlasted a poll cycle.
                "gap_notice": gaps.get(&r.nid).is_some_and(|n| *n >= GAP_NOTICE_POLLS),
                "released": released.iter().filter(|x| x.nid == r.nid).map(|x| serde_json::json!({
                    "holder": x.holder, "task": x.task, "units": x.units, "why": x.why, "at_ms": x.at_ms,
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// Takes one unit of the node with room for `suite` without waiting (#3739), so two runs are
/// never told of the same free unit. `None`: no node has room, or its unit was taken first.
fn reserve_node(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
) -> Option<crate::remote::Reserved> {
    let room = crate::place::node_room_for(d, project, task, suite)?;
    let lease = crate::remote::take_node_unit(
        d,
        project,
        task.map(mason_core::TaskId),
        &crate::remote::node_units_of(&room.nid),
        &format!("{} (moving from the GitHub line)", suite.name),
    )
    .ok()?;
    Some(crate::remote::Reserved {
        nid: room.nid,
        name: room.name,
        lease,
        on_move: None,
    })
}

/// Where the moves of the step `key` are counted.
fn move_record(d: &Daemon, key: &str) -> std::path::PathBuf {
    let name: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    d.cfg.data_dir.join("node-moves").join(name)
}

/// A queued GitHub run's move to a node (#2523): after `[nodes] queued_move_after` s unpicked, a
/// node with room for `suite` takes it. `None` when moving is off, nodes are off for the project
/// or there is no suite to place.
pub fn queued_move(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<u64>,
    suite: Option<&mason_testing::Suite>,
) -> Option<crate::remote::NodeMove> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let suite = suite?.clone();
    if !cfg.enabled || !cfg.allows(project) || cfg.queued_move_after_s == 0 {
        return None;
    }
    let key = format!("{project} task {task:?} suite {}", suite.name);
    let record = move_record(d, &key);
    let (d, project) = (d.clone(), project.to_string());
    let (why, ask) = (
        why_no_unit(&d, &project, task, &suite),
        landing_ask(&d, &project, &suite),
    );
    let mut m = crate::remote::NodeMove::new(
        key,
        Duration::from_secs(cfg.queued_move_after_s),
        record,
        Arc::new(move || reserve_node(&d, &project, task, &suite)),
    );
    m.why = Some(why);
    // A task's run keeps the rank of its task.
    m.landing = task.is_none().then_some(ask);
    Some(m)
}

/// Why [`reserve_node`] gives no unit now.
fn why_no_unit(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<u64>,
    suite: &mason_testing::Suite,
) -> Arc<dyn Fn() -> String + Send + Sync> {
    let (d, project, suite) = (d.clone(), project.to_string(), suite.clone());
    Arc::new(
        move || match crate::place::node_room_or_why(&d, &project, task, &suite) {
            Ok(n) => format!("the unit of node {} was taken first", n.name),
            Err(why) => why,
        },
    )
}

/// The task and rank a landing batch's run `id` asks as: its first task's, in the landing band
/// (#3885). `None`: not a batch's run, or its post-land run, which keeps the rank it has.
fn landing_rank(d: &Daemon, id: &str) -> Option<(mason_core::TaskId, mason_scheduler::Rank)> {
    let batch = crate::sweep::parse_batch_host_id(id)?;
    if id.split_once('-')?.1.starts_with("post") {
        return None;
    }
    let first = d.store.batch(batch).ok().flatten().and_then(|b| {
        let t = b.tasks.split(',').next()?.trim().parse().ok()?;
        Some(mason_core::TaskId(t))
    });
    let ranked = first.and_then(|first| {
        let t = d.world().ok()?.tasks.get(&first).cloned()?;
        let def = d.current_def(t.project);
        let step = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Landing)
            .map_or_else(String::new, |s| s.name.clone());
        Some((first, d.rank_for(&t, &def, &step).landing()))
    });
    Some(ranked.unwrap_or_else(|| {
        let now = crate::daemon::now_ms();
        (
            crate::sched::NO_TASK,
            mason_scheduler::Rank::new(false, 0, 0, now, 0, false).landing(),
        )
    }))
}

fn landing_ask(
    d: &Arc<Daemon>,
    project: &str,
    suite: &mason_testing::Suite,
) -> crate::remote::LandingFn {
    let (d, project, suite) = (d.clone(), project.to_string(), suite.clone());
    Arc::new(move |run: &str| {
        let (task, rank) = landing_rank(&d, run)?;
        let run = run.to_string();
        let free = {
            let (d, project, suite) = (d.clone(), project.clone(), suite.clone());
            Box::new(move || crate::place::node_room_for(&d, &project, None, &suite).map(|n| n.nid))
        };
        let queue = {
            let (d, project, suite) = (d.clone(), project.clone(), suite.clone());
            Box::new(move || {
                let room = crate::place::node_line_room(&d, &project, &suite)?;
                crate::batch_suite::also_waits(&d.store, &run, &suite.name, &room.name);
                tracing::info!(%run, node = %room.name, "queued on GitHub: also waiting for a unit of the node");
                Ok(NodeLine::join(&d, &run, &suite.name, task, rank, room))
            })
        };
        Some(crate::remote::LandingAsk { free, queue })
    })
}

/// One request waiting for a node's unit on its own thread, so that the wait for GitHub goes on
/// beside it (#3885). Dropping it takes the request out of the line, or gives the unit back.
pub struct NodeLine {
    pub nid: String,
    name: String,
    gone: Arc<std::sync::atomic::AtomicBool>,
    got: Arc<std::sync::Mutex<Option<crate::sched::Lease>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NodeLine {
    fn join(
        d: &Arc<Daemon>,
        run: &str,
        suite: &str,
        task: mason_core::TaskId,
        rank: mason_scheduler::Rank,
        room: crate::place::NodeRoom,
    ) -> NodeLine {
        let gone: Arc<std::sync::atomic::AtomicBool> = Default::default();
        let got: Arc<std::sync::Mutex<Option<crate::sched::Lease>>> = Default::default();
        let needs = crate::sched::needs_of(&crate::remote::node_units_of(&room.nid), None);
        // "batch": the broker counts the unit as a landing's work.
        let batch = run.split('-').next().unwrap_or(run);
        let label = format!("batch {batch}: {suite} (queued on GitHub, waiting for a node)");
        let thread = {
            let (d, gone, got) = (d.clone(), gone.clone(), got.clone());
            std::thread::spawn(move || {
                if let Err(p) = guarded(|| {
                    let alive =
                        || !gone.load(std::sync::atomic::Ordering::SeqCst) && !d.is_shutting_down();
                    if let Ok(lease) =
                        d.broker
                            .acquire_beside(task, &label, rank, needs, &alive, &mut |_| {})
                    {
                        *got.lock().unwrap_or_else(|e| e.into_inner()) = Some(lease);
                    }
                }) {
                    crate::bg::report(&d, "nodes-line", p.as_ref());
                }
            })
        };
        NodeLine {
            nid: room.nid,
            name: room.name,
            gone,
            got,
            thread: Some(thread),
        }
    }

    /// The unit, once granted.
    pub fn take(&self) -> Option<crate::remote::Reserved> {
        let lease = self.got.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(crate::remote::Reserved {
            nid: self.nid.clone(),
            name: self.name.clone(),
            lease,
            on_move: None,
        })
    }

    /// The wait is over and there is no unit to take.
    pub fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
            && self.got.lock().unwrap_or_else(|e| e.into_inner()).is_none()
    }
}

impl Drop for NodeLine {
    fn drop(&mut self) {
        self.gone.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The nodes that are up (paired, polled, not lost or incompatible), whatever a suite needs.
pub fn usable_nids(d: &Daemon) -> Vec<String> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    if !cfg.enabled {
        return vec![];
    }
    let g = d.nodes.lock();
    g.paired
        .iter()
        .filter(|r| {
            g.views
                .get(&r.nid)
                .is_some_and(|v| state_of(v, cfg.lost_after_polls).usable())
        })
        .map(|r| r.nid.clone())
        .collect()
}

/// A check queued on GitHub that no runner has picked up moves to a node with room for its suite
/// once the step's home allows it (#3155): the home is a node and it is that node, or there is no
/// home node to prefer. The step's home then moves with it, once, with the reason.
pub fn queued_check_move(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<u64>,
    suite: Option<&mason_testing::Suite>,
) -> Option<crate::remote::NodeMove> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let suite = suite?.clone();
    if !cfg.enabled || !cfg.allows(project) || cfg.queued_move_after_s == 0 {
        return None;
    }
    let key = format!("{project} task {task:?} suite {}", suite.name);
    let record = move_record(d, &key);
    let (d, project) = (d.clone(), project.to_string());
    let after = Duration::from_secs(cfg.queued_move_after_s);
    Some(crate::remote::NodeMove::new(
        key,
        after,
        record,
        Arc::new(move || {
            let data = d.cfg.data_dir.to_string_lossy().to_string();
            let mut unit = reserve_node(&d, &project, task, &suite)?;
            if let Some(t) = task {
                if let Some(h) = crate::step_home::get(&data, &project, t) {
                    if let crate::step_home::Host::Node { nid, .. } = &h.host {
                        // The step's home node has no room: the unit goes back.
                        if *nid != unit.nid {
                            return None;
                        }
                    }
                }
                let (project, nid, name) = (project.clone(), unit.nid.clone(), unit.name.clone());
                unit.on_move = Some(Box::new(move || {
                    crate::step_home::move_to_node(
                        &data,
                        &project,
                        t,
                        &nid,
                        &name,
                        &format!(
                            "a check queued on GitHub for {} s and node {name} had room",
                            after.as_secs()
                        ),
                    );
                }));
            }
            Some(unit)
        }),
    ))
}

/// The node with the most room for a run of `project`, if any: where a run that waited too long
/// for GitHub goes instead.
pub fn best_room(
    d: &Daemon,
    project: &str,
    suite: Option<&mason_testing::Suite>,
) -> Option<crate::place::NodeRoom> {
    let r = rooms_with_notes(d, project, suite);
    // `prefer = "github"`: a run waiting for GitHub does not move to a node, where it has a
    // GitHub to wait for (a project without `[remote_runs]` has none).
    if crate::placetimes::holds_for_github(
        if r.prefer_github {
            crate::config::Prefer::Github
        } else {
            crate::config::Prefer::Nodes
        },
        github_possible(d, project),
    ) {
        return None;
    }
    crate::place::best_node(&r.rooms).cloned()
}

/// What needs saying about the nodes, as `(key, kind, text)` the way the alert table takes it
/// (`attention::alerts_now`): a node that went away, one that cannot work with this coordinator.
/// An alert is true exactly as long as its condition.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    if !cfg.enabled {
        return vec![];
    }
    let mut out = {
        let g = d.nodes.lock();
        alerts_for(&g.paired, &g.views, cfg.lost_after_polls)
    };
    out.extend(crate::node_fleet::alerts(d));
    out.extend(red_alerts(d, &cfg));
    out
}

/// [`alerts`] from what the poller knows. Pure.
pub fn alerts_for(
    rows: &[mason_store::NodeRow],
    views: &BTreeMap<String, View>,
    lost_after: u32,
) -> Vec<(String, String, String)> {
    rows.iter()
        .filter_map(|r| {
            let v = views.get(&r.nid)?;
            let (what, text) = match state_of(v, lost_after) {
                NodeState::Lost(_) => (
                    "lost",
                    if v.last_error.is_none() && v.addr.is_none() {
                        format!("node {} went away", r.name)
                    } else {
                        format!("node {} went away: {}", r.name, lost_cause(v))
                    },
                ),
                NodeState::Incompatible(why) => (
                    "incompatible",
                    format!(
                        "node {} is incompatible with this coordinator ({why})",
                        r.name
                    ),
                ),
                NodeState::LocalNetworkDenied => (
                    "local-network",
                    "macOS denies MASON the local network, so node ".to_string() + &r.name + " cannot be reached (System Settings → Privacy & Security → Local Network)",
                ),
                NodeState::LocalNetworkUnapplied => (
                    "local-network",
                    format!(
                        "node {} cannot be reached: {}",
                        r.name,
                        crate::node_client::LOCAL_NETWORK_UNAPPLIED
                    ),
                ),
                NodeState::WrongCertificate => (
                    "certificate",
                    format!(
                        "node {} presents another certificate than the one paired",
                        r.name
                    ),
                ),
                _ => return None,
            };
            Some((format!("node:{}:{what}", r.nid), "node".to_string(), text))
        })
        .chain(keychain_alerts(rows, views, lost_after).into_iter().map(|(k, t, _)| {
            (k, "keychain-locked".to_string(), t)
        }))
        .collect()
}

/// Whether the node `nid` has started since the coordinator last looked: its boot time (Unix s)
/// differs from the one seen before. The first look has nothing to compare with and says no.
fn note_boot(nid: &str, boot: u64) -> bool {
    static SEEN: std::sync::Mutex<BTreeMap<String, (u64, bool)>> =
        std::sync::Mutex::new(BTreeMap::new());
    if boot == 0 {
        return false;
    }
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let e = g.entry(nid.to_string()).or_insert((boot, false));
    if e.0 != boot {
        *e = (boot, true);
    }
    e.1
}

/// The `keychain-locked` alerts as `(key, text, command)`: one for each reachable node whose
/// status reports a locked signing keychain. True exactly while it does. Pure.
pub fn keychain_alerts(
    rows: &[mason_store::NodeRow],
    views: &BTreeMap<String, View>,
    lost_after: u32,
) -> Vec<(String, String, String)> {
    rows.iter()
        .filter_map(|r| {
            let v = views.get(&r.nid)?;
            if matches!(
                state_of(v, lost_after),
                NodeState::Lost(_)
                    | NodeState::Incompatible(_)
                    | NodeState::LocalNetworkDenied
                    | NodeState::LocalNetworkUnapplied
                    | NodeState::WrongCertificate
                    | NodeState::NotPaired
            ) {
                return None;
            }
            let sg = crate::node_doctor::Signing::from_json(&v.status.as_ref()?["signing"])?;
            let command = sg.unlock()?;
            let restarted = note_boot(&r.nid, sg.boot_secs);
            let since = if sg.locked_since > 0 {
                format!(" since {}", crate::node_doctor::hhmm(sg.locked_since))
            } else {
                String::new()
            };
            Some((
                format!("node:{}:keychain-locked", r.nid),
                format!(
                    "node {}{} signing keychain is locked{since}: runs that sign are kept off it until it is unlocked",
                    r.name,
                    if restarted { " restarted and its" } else { "'s" }
                ),
                command,
            ))
        })
        .collect()
}

/// The command to copy for each node alert that has one, by alert key.
pub fn alert_commands(d: &Daemon) -> Vec<(String, String)> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    if !cfg.enabled {
        return vec![];
    }
    let g = d.nodes.lock();
    keychain_alerts(&g.paired, &g.views, cfg.lost_after_polls)
        .into_iter()
        .map(|(k, _, c)| (k, c))
        .collect()
}

/// The nodes that could take a run of `project` (of `suite`, when it is known) now, and whether
/// `prefer = "github"` (of the project's `[remote_runs]`, else `[nodes]`). Empty unless `[nodes]
/// enabled` and the project may use nodes.
pub fn rooms_for(
    d: &Daemon,
    project: &str,
    suite: Option<&mason_testing::Suite>,
) -> (Vec<crate::place::NodeRoom>, bool) {
    let r = rooms_with_notes(d, project, suite);
    (r.rooms, r.prefer_github)
}

/// What [`rooms_with_notes`] found.
pub struct Rooms {
    pub rooms: Vec<crate::place::NodeRoom>,
    /// `prefer = "github"`, from the project's `[remote_runs]` or else `[nodes]`.
    pub prefer_github: bool,
    /// Why a node that is up and has room was left out for its run times or for limit hits
    /// (#2029), to say where placement is shown.
    pub notes: Vec<String>,
}

/// [`rooms_for`] with the reasons nodes were left out. A node is left out when it is not usable,
/// does not cover the suite, is refused it, reached the suite's limit twice in a row, or its run
/// times for the suite are clearly worse than GitHub's (`[nodes] slower_max`). The run-time rule
/// applies only to a suite that may also run on GitHub, and only with history for both hosts.
pub fn rooms_with_notes(d: &Daemon, project: &str, suite: Option<&mason_testing::Suite>) -> Rooms {
    rooms_inner(d, project, suite, false)
}

/// The nodes that cover `suite` and are usable but have every unit held (`free` is 0): where a
/// landing batch's request may queue at its own rank, ahead of the work that holds them.
pub fn rooms_with_full(
    d: &Daemon,
    project: &str,
    suite: Option<&mason_testing::Suite>,
) -> Vec<crate::place::NodeRoom> {
    rooms_inner(d, project, suite, true).rooms
}

fn rooms_inner(
    d: &Daemon,
    project: &str,
    suite: Option<&mason_testing::Suite>,
    only_full: bool,
) -> Rooms {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let remote = d
        .project_id_by_name(project)
        .and_then(|p| d.project(p))
        .and_then(|p| p.services.remote.clone());
    let prefer_github =
        crate::placetimes::effective_prefer(remote.as_ref().and_then(|r| r.prefer), cfg.prefer)
            == crate::config::Prefer::Github;
    let mut notes = Vec::new();
    // A `github_only` suite has no node, so no fallback or queued move can take it there: its
    // command refuses a machine without CI (#3716).
    if !cfg.enabled || !cfg.allows(project) || suite.is_some_and(|s| s.github_only) {
        return Rooms {
            rooms: vec![],
            prefer_github,
            notes,
        };
    }
    let (rows, views) = {
        let g = d.nodes.lock();
        (g.paired.clone(), g.views.clone())
    };
    let key = suite.map(|x| refusal_key(&x.name, &x.command).to_string());
    // GitHub's history is read once, and only when a node is in play and GitHub could take it.
    let compare = cfg.slower_max_pct > 0 && remote.is_some() && suite.is_some_and(|x| x.github);
    let github_runs = match key.as_deref() {
        Some(k) if compare => Some(crate::placetimes::samples(
            d,
            project,
            k,
            crate::placetimes::GITHUB,
        )),
        _ => None,
    };
    let rooms: Vec<crate::place::NodeRoom> = rows
        .iter()
        .filter_map(|r| {
            let v = views.get(&r.nid)?;
            let state = state_of(v, cfg.lost_after_polls);
            if !state.usable() {
                return None;
            }
            let s = v.status.as_ref()?;
            if !covers(s, suite) {
                return None;
            }
            if let Some(k) = key.as_deref() {
                if d.nodes.refused(&r.nid, project, k, now_ms()) {
                    if let Some(why) = d.nodes.limit_refusal(&r.nid, project, k, now_ms()) {
                        notes.push(why);
                    }
                    return None;
                }
            }
            let name = resource(&r.nid);
            // The node's own count bounds the broker's (#2523): a node running jobs the broker
            // does not hold a unit for (checks, which give their unit back while they run) has
            // no room for them, and the broker's count may not claim it.
            let free = match d.broker.limit(&name) {
                Some(l) => reconciled_free(l, d.broker.used(&name), node_jobs(s)),
                None => 0,
            };
            if (free == 0) != only_full || (only_full && d.broker.limit(&name).is_none()) {
                return None;
            }
            Some(crate::place::NodeRoom {
                nid: r.nid.clone(),
                name: r.name.clone(),
                free,
                warm: s["mirrors"][project].is_object(),
                die_c: s["thermal"]["die_c"].as_f64().map(|c| c as f32),
                os: os_of_status(s),
            })
        })
        .collect();
    let rooms = match key.as_deref() {
        Some(k) if cfg.red_window > 0 => {
            let github = remote.is_some() && suite.is_some_and(|x| x.github);
            // Every usable node that covers the suite counts as another host, room or not.
            let usable: Vec<(String, String)> = rows
                .iter()
                .filter(|r| {
                    views.get(&r.nid).is_some_and(|v| {
                        state_of(v, cfg.lost_after_polls).usable()
                            && v.status.as_ref().is_some_and(|s| covers(s, suite))
                    }) && !d.nodes.refused(&r.nid, project, k, now_ms())
                })
                .map(|r| (r.nid.clone(), r.name.clone()))
                .collect();
            rooms
                .into_iter()
                .filter(
                    |r| match red_out(d, &cfg, project, k, &r.nid, &usable, github) {
                        Some(out) if !red_tried(d, &cfg, project, k, &r.nid, &r.name) => {
                            notes.push(crate::placetimes::red_text(k, &r.name, &out));
                            false
                        }
                        _ => true,
                    },
                )
                .collect()
        }
        _ => rooms,
    };
    let rooms = match (key.as_deref(), github_runs.as_ref()) {
        (Some(k), Some(gh)) => {
            // A busy GitHub pool queues a request for its units: that wait is GitHub's too.
            let busy = d.broker.gha_waiting() > 0
                || d.broker
                    .limit(mason_scheduler::GHA)
                    .is_some_and(|l| l > 0 && d.broker.used(mason_scheduler::GHA) >= l);
            // The ended waits are old news when requests have waited for hours: count the
            // oldest wait still open too.
            let pool_wait = crate::placetimes::pool_wait_live_ms(
                busy,
                &d.store
                    .wait_history(project, mason_scheduler::GHA)
                    .unwrap_or_default(),
                d.broker.oldest_gha_wait_ms(now_ms()),
            );
            let (kept, said) = crate::placetimes::without_later_finish(
                rooms,
                k,
                gh,
                &|nid| crate::placetimes::samples_at_load(d, project, k, nid),
                &|r| u64::from(r.free == 0),
                pool_wait,
                cfg.slower_max_pct > 0,
            );
            notes.extend(said);
            kept
        }
        _ => rooms,
    };
    Rooms {
        rooms,
        prefer_github,
        notes,
    }
}

/// [`crate::placetimes::red_verdict`] for `nid` from the store: `usable` are the usable nodes
/// covering the suite as `(nid, name)`, `github` whether it may run there.
fn red_out(
    d: &Daemon,
    cfg: &crate::config::NodesCfg,
    project: &str,
    key: &str,
    nid: &str,
    usable: &[(String, String)],
    github: bool,
) -> Option<crate::placetimes::RedOut> {
    let others: Vec<(String, Vec<crate::placetimes::FirstRun>)> = usable
        .iter()
        .filter(|(n, _)| n != nid)
        .map(|(n, name)| (n.as_str(), name.as_str()))
        .chain(github.then_some((crate::placetimes::GITHUB, "GitHub")))
        .map(|(host, name)| {
            (
                name.to_string(),
                crate::placetimes::first_runs(d, project, key, host),
            )
        })
        .collect();
    crate::placetimes::red_verdict(
        &crate::placetimes::first_runs(d, project, key, nid),
        &others,
        red_rule(cfg),
    )
}

pub(crate) fn red_rule(cfg: &crate::config::NodesCfg) -> crate::placetimes::RedRule {
    crate::placetimes::RedRule {
        window: cfg.red_window,
        share_pct: cfg.red_share_pct,
        retry_ms: cfg.red_retry_s.saturating_mul(1000),
    }
}

/// May a node left out for red first runs take its one run now: the retry is due and no run of
/// the suite is already on it.
fn red_tried(
    d: &Daemon,
    cfg: &crate::config::NodesCfg,
    project: &str,
    key: &str,
    nid: &str,
    name: &str,
) -> bool {
    let runs = crate::placetimes::first_runs(d, project, key, nid);
    crate::placetimes::red_retry_due(&runs, now_ms(), red_rule(cfg))
        && !crate::running::registered(&d.cfg.hosts_dir())
            .iter()
            .any(|r| {
                r.project == project
                    && r.name == key
                    && matches!(&r.host, crate::running::Host::Node(n) if n == name)
            })
}

/// One alert per node and suite whose red first runs keep it off the suite, as
/// `(key, kind, text)`.
fn red_alerts(d: &Daemon, cfg: &crate::config::NodesCfg) -> Vec<(String, String, String)> {
    let (rows, views) = {
        let g = d.nodes.lock();
        (g.paired.clone(), g.views.clone())
    };
    let mut out = Vec::new();
    for (project, key, host) in d.store.first_run_keys().unwrap_or_default() {
        let Some(row) = rows.iter().find(|r| r.nid == host) else {
            continue;
        };
        let Some(pid) = d.project_id_by_name(&project) else {
            continue;
        };
        let def = d.current_def(pid);
        let suite = def
            .testing
            .suites
            .iter()
            .find(|s| refusal_key(&s.name, &s.command) == key);
        let Some(suite) = suite.filter(|_| cfg.allows(&project)) else {
            continue;
        };
        let github = suite.github && d.project(pid).is_some_and(|p| p.services.remote.is_some());
        let usable: Vec<(String, String)> = rows
            .iter()
            .filter(|r| {
                views.get(&r.nid).is_some_and(|v| {
                    state_of(v, cfg.lost_after_polls).usable()
                        && v.status.as_ref().is_some_and(|s| covers(s, Some(suite)))
                })
            })
            .map(|r| (r.nid.clone(), r.name.clone()))
            .collect();
        if let Some(o) = red_out(d, cfg, &project, &key, &host, &usable, github) {
            out.push((
                format!("node:{host}:red:{project}:{key}"),
                "node".to_string(),
                format!(
                    "{project}: {}",
                    crate::placetimes::red_text(&key, &row.name, &o)
                ),
            ));
        }
    }
    out
}

/// The stable id of the paired node the owner calls `name`.
pub fn nid_of_name(d: &Daemon, name: &str) -> Option<String> {
    let g = d.nodes.lock();
    g.paired
        .iter()
        .find(|r| r.name == name)
        .map(|r| r.nid.clone())
}

/// The OS the node the owner calls `name` reports ("Macos", "Linux" or "Windows").
pub fn os_of_name(d: &Daemon, name: &str) -> Option<String> {
    let nid = nid_of_name(d, name)?;
    let g = d.nodes.lock();
    let status = g.views.get(&nid)?.status.as_ref()?;
    Some(format!("{:?}", os_of_status(status)))
}

/// Every paired node as a [`crate::nodewait::Cand`] for a run of `suite_name` / `command`, with
/// whether `[nodes]` is on and the project may use nodes: what [`crate::nodewait::diagnose`] and
/// [`crate::nodewait::pick`] decide from. A node's `free` is what it says it has free (its `max`
/// jobs less those running), not the broker's count.
pub fn candidates_for(
    d: &Daemon,
    project: &str,
    suite_name: &str,
    command: &str,
) -> (bool, bool, Vec<crate::nodewait::Cand>) {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let (rows, views) = {
        let g = d.nodes.lock();
        (g.paired.clone(), g.views.clone())
    };
    let needs = needs_of(d, project, suite_name);
    let runs_on = runs_on_of(d, project, suite_name);
    let key = refusal_key(suite_name, command);
    let cands = rows
        .iter()
        .map(|r| {
            let v = views.get(&r.nid);
            // A full node says it is not accepting; it still takes work when a slot frees.
            let usable =
                v.is_some_and(|v| crate::nodewait::takes_work(&state_of(v, cfg.lost_after_polls)));
            let status = v.and_then(|v| v.status.as_ref());
            let covers = status.is_some_and(|s| {
                os_matches(s, runs_on.as_deref()) && covers_run(s, suite_name, command, &needs)
            }) && !d.nodes.refused(&r.nid, project, key, now_ms());
            let free = status.map_or(0, |s| {
                let max = s["jobs"]["max"].as_u64().unwrap_or(0);
                let running = s["jobs"]["running"].as_u64().unwrap_or(0);
                max.saturating_sub(running) as u32
            });
            crate::nodewait::Cand {
                nid: r.nid.clone(),
                name: r.name.clone(),
                usable,
                covers,
                free,
            }
        })
        .collect();
    (cfg.enabled, cfg.allows(project), cands)
}

/// What the view of each paired node (of `only`, when the run is bound to one) says at this
/// moment, for the answer and the log of a run no node is asked to take. Empty with none paired.
pub fn view_states(d: &Daemon, only: Option<&str>) -> String {
    let lost_after = d.nodes.cfg(&d.cfg.config_dir).lost_after_polls;
    let now = now_ms();
    let g = d.nodes.lock();
    g.paired
        .iter()
        .filter(|r| only.is_none_or(|o| o == r.nid))
        .map(|r| {
            let v = g.views.get(&r.nid).cloned().unwrap_or_default();
            let age = match v.polled_ms {
                0 => String::new(),
                at => format!(", polled {} s ago", now.saturating_sub(at) / 1000),
            };
            format!("{}: {}{age}", r.name, state_of(&v, lost_after).text())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// May a node take a run of `project` once it is back (or has room)? `[nodes] enabled`, the
/// project allowed, and a node paired. A node that is away or full still counts: it is waited for.
pub fn may_take(d: &Daemon, project: &str) -> bool {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    cfg.enabled && cfg.allows(project) && !d.nodes.lock().paired.is_empty()
}

/// One pass of the poller under `catch_unwind`: a panic in it (the polls, the GitHub hop's
/// sweep, the stale-hold release, the runtime push) is filed as a `thread_panic` and the next
/// pass still runs.
fn poll_pass(d: &Arc<Daemon>, rt: &tokio::runtime::Runtime) {
    if let Err(p) = guarded(|| rt.block_on(poll_once(d))) {
        crate::bg::report(d, "nodes-poller", p.as_ref());
    }
}

/// Run one pass, giving back what it panicked with. Pure of the daemon, so a test can drive it.
pub fn guarded(pass: impl FnOnce()) -> Result<(), Box<dyn std::any::Any + Send>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(pass))
}

/// Start the browse thread and the poller. The poller wakes every `[nodes] status_every_s`
/// (read afresh each time) and does nothing while no node is paired.
pub fn start(d: &Arc<Daemon>) {
    let weak = Arc::downgrade(d);
    let _ = std::thread::Builder::new()
        .name("nodes-poller".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            loop {
                let Some(d) = weak.upgrade() else {
                    return;
                };
                let every = load_nodes(&d.cfg.config_dir)
                    .map_or(5, |c| c.status_every_s)
                    .max(1);
                d.nodes
                    .every_s
                    .store(every, std::sync::atomic::Ordering::Relaxed);
                poll_pass(&d, &rt);
                drop(d);
                std::thread::sleep(Duration::from_secs(every));
            }
        });
    if crate::lan::mdns_off() {
        return;
    }
    let weak = Arc::downgrade(d);
    let _ = std::thread::Builder::new()
        .name("nodes-browse".into())
        .spawn(move || browse(weak));
}

fn browse(weak: std::sync::Weak<Daemon>) {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let Ok(mdns) = ServiceDaemon::new() else {
        tracing::warn!("mDNS is not browsing for nodes");
        return;
    };
    let Ok(rx) = mdns.browse(crate::lan::SERVICE_TYPE) else {
        return;
    };
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(5));
        let Some(d) = weak.upgrade() else {
            return;
        };
        match ev {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let txt: BTreeMap<String, String> = info
                    .get_properties()
                    .iter()
                    .map(|p| (p.key().to_string(), p.val_str().to_string()))
                    .collect();
                let addrs: Vec<std::net::IpAddr> = info.get_addresses().iter().copied().collect();
                if let Some(n) = parse_txt(&txt, info.get_hostname(), info.get_fullname(), &addrs) {
                    d.nodes.see(n);
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, fullname)) => d.nodes.forget_instance(&fullname),
            Ok(_) => {}
            Err(_) if rx.is_disconnected() => return,
            Err(_) => {}
        }
    }
}

// ---- the owner's side, on loopback ----------------------------------------------------------

type Res = Result<axum::Json<Value>, (axum::http::StatusCode, axum::Json<Value>)>;

fn fail(code: u16, msg: impl Into<String>) -> (axum::http::StatusCode, axum::Json<Value>) {
    (
        axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::BAD_REQUEST),
        axum::Json(json!({"error": msg.into()})),
    )
}

/// One row of `mason node list`.
fn row_json(row: &mason_store::NodeRow, v: &View, cfg: &NodesCfg, goal: Option<&str>) -> Value {
    let state = state_of(v, cfg.lost_after_polls);
    let s = v.status.clone().unwrap_or(Value::Null);
    // Where its update stands against the commit the fleet is moving to (`node_fleet`).
    let update = goal.map(|g| {
        crate::node_fleet::fleet_state(
            v.status.as_ref(),
            v.failures == 0,
            g,
            crate::node_fleet::record_of(&row.nid).as_ref(),
        )
    });
    json!({
        "update": update.as_ref().map(|f| f.text()),
        "update_state": update.as_ref().map(|f| f.key()),
        "runtime_sha": s["runtime_sha"], "node_proto": s["node_proto"],
        "name": row.name, "nid": row.nid, "host": row.host, "port": row.port,
        "paired": true, "paired_at": row.paired_at,
        "state": match &state {
            NodeState::Lost(_) => format!("{}: {}", state.text(), lost_cause(v)),
            _ => state.text(),
        },
        "usable": state.usable(),
        "accepting": s["accepting"], "why_not": s["why_not"],
        "arch": s["arch"], "os": s["os"], "cores": s["cores"], "version": s["version"],
        "cpu_pct": s["cpu_pct"], "other_cpu_pct": s["other_cpu_pct"],
        "thermal": s["thermal"], "slots": s["slots"], "jobs": s["jobs"],
        "disk_free_gb": s["disk_free_gb"], "disks": s["disks"],
        "memory": s["memory"], "leftovers_stopped": s["leftovers_stopped"],
        "disks_unreadable": s["disks_unreadable"], "toolchains": s["toolchains"],
        "needs": s["needs"],
        "settings": cfg.settings_for(&row.name).to_json(),
        "llm": s["llm"],
        "polled_ms": v.polled_ms, "last_error": v.last_error,
    })
}

/// `GET /nodes`: the paired nodes with their state, then the nodes seen but not paired.
pub async fn list(axum::extract::State(d): axum::extract::State<Arc<Daemon>>) -> Res {
    let cfg = load_nodes(&d.cfg.config_dir).unwrap_or_default();
    let rows = paired(&d);
    let goal = crate::node_fleet::goal(&d);
    let mut out: Vec<Value> = rows
        .iter()
        .map(|r| {
            row_json(
                r,
                &d.nodes.view(&r.nid).unwrap_or_default(),
                &cfg,
                goal.as_deref(),
            )
        })
        .collect();
    for n in d.nodes.discovered() {
        if rows.iter().any(|r| r.nid == n.nid) {
            continue;
        }
        let compat = n.node_proto == NODE_PROTO;
        out.push(json!({
            "name": n.name, "nid": n.nid, "host": n.addrs.first(), "port": n.port,
            "paired": false, "fingerprint": n.fingerprint, "arch": n.arch, "version": n.version,
            "state": if compat { "found over mDNS, not paired".to_string() }
                     else { format!("found over mDNS, incompatible (node protocol {} there, {NODE_PROTO} here)", n.node_proto) },
            "usable": false,
        }));
    }
    for h in &cfg.static_hosts {
        let (host, port) = h.rsplit_once(':').unwrap_or((h, "0"));
        if rows
            .iter()
            .any(|r| r.host == host && r.port.to_string() == port)
        {
            continue;
        }
        out.push(json!({
            "name": h, "host": host, "port": port.parse::<u16>().unwrap_or(0), "paired": false,
            "state": "listed in [nodes] static, not paired", "usable": false,
        }));
    }
    Ok(axum::Json(json!({
        "enabled": cfg.enabled, "prefer": match cfg.prefer {
            crate::config::Prefer::Nodes => "nodes", crate::config::Prefer::Github => "github" },
        "nodes": out,
    })))
}

/// The team this daemon's own executable is signed by, which a node pins at pairing: a runtime
/// this coordinator sends it must be signed by the same team. `None` when it is not signed by one
/// (a development build); such a coordinator can send no runtime.
fn own_team() -> Option<String> {
    static TEAM: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TEAM.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| crate::node_doctor::team_of(&e))
    })
    .clone()
}

/// A pairing answer that is not a success, as the error to return.
fn pair_status(r: &crate::node_client::Response) -> (axum::http::StatusCode, axum::Json<Value>) {
    fail(
        if matches!(r.status, 400 | 409 | 410 | 429) {
            r.status
        } else {
            502
        },
        r.error_text(),
    )
}

/// The advice when a record disagrees with a paired node's certificate.
fn spoof_advice(name: &str) -> String {
    format!(
        "a machine on the network claims to be {name} with another certificate; if the node's certificate really changed, pair with `--host H:PORT --fp <fingerprint from mason node pair-code>`"
    )
}

/// The discovered record `target` (a host name or node id) names, or why none may be used. A
/// record is refused when it names a paired node with another certificate than the one stored,
/// and when records for the same name or id carry different certificates: either way something
/// else on the network is claiming the node, and the owner decides with `--host/--fp`.
pub fn pick_target(
    t: &str,
    found: &[Discovered],
    paired: &[mason_store::NodeRow],
) -> Result<Discovered, (u16, String)> {
    let hits: Vec<&Discovered> = found.iter().filter(|n| n.name == t || n.nid == t).collect();
    for n in &hits {
        if paired
            .iter()
            .any(|r| r.nid == n.nid && r.fingerprint != n.fingerprint)
        {
            return Err((409, spoof_advice(&n.name)));
        }
    }
    let mut fps: Vec<&str> = hits.iter().map(|n| n.fingerprint.as_str()).collect();
    fps.sort_unstable();
    fps.dedup();
    if fps.len() > 1 {
        return Err((409, spoof_advice(t)));
    }
    match hits.as_slice() {
        [n] => Ok((*n).clone()),
        [] => Err((
            404,
            format!(
                "no node called {t:?} was found over mDNS; use `--host H:PORT --fp FINGERPRINT`"
            ),
        )),
        _ => Err((
            409,
            format!("more than one node is called {t:?}; use its id"),
        )),
    }
}

/// `POST /nodes/add {target?, host?, port?, fp?, code, name?}`: pair with a node. `target` names
/// a node mDNS has found (its host name or id); `host` and `fp` name one that is not found.
pub async fn add(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let code = b["code"].as_str().unwrap_or_default().to_string();
    if code.is_empty() {
        return Err(fail(
            400,
            "the pairing code is needed (`mason node pair-code` on the node)",
        ));
    }
    let explicit = b["target"].as_str().is_none();
    let (host, port, fp, want_nid) = if let Some(t) = b["target"].as_str() {
        let n = pick_target(t, &d.nodes.discovered(), &paired(&d)).map_err(|(c, m)| fail(c, m))?;
        match n.addrs.first() {
            Some(a) => (
                a.clone(),
                n.port,
                n.fingerprint.clone(),
                Some(n.nid.clone()),
            ),
            None => {
                return Err(fail(
                    409,
                    format!("mDNS found {t} but gave no address for it"),
                ))
            }
        }
    } else {
        let h = b["host"].as_str().unwrap_or_default();
        let (host, port) = h
            .rsplit_once(':')
            .and_then(|(h, p)| Some((h.to_string(), p.parse::<u16>().ok()?)))
            .filter(|_| crate::config::valid_host_port(h))
            .ok_or_else(|| fail(400, "`host` must be host:port"))?;
        let fp = b["fp"].as_str().unwrap_or_default().to_ascii_lowercase();
        if fp.len() != 64 || !fp.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(fail(
                400,
                "`fp` must be the node's fingerprint (64 hex digits, printed by `mason node pair-code`)",
            ));
        }
        (host, port, fp, None)
    };
    let identity = d
        .nodes
        .identity(&d)
        .map_err(|e| fail(500, format!("no certificate: {e}")))?;
    // Both certificates are the identities of the key exchange: ours, and the node's as the
    // TLS connection verifies it (the pinned fingerprint).
    let my_fp = crate::lan::sha256_hex(&identity.0);
    let client =
        NodeClient::new(identity, &host, port, &fp).map_err(|e| fail(500, e.to_string()))?;
    let me = crate::lan::hostname();
    let (exchange, msg) = crate::node_pake::start_a(&code, &my_fp, &fp);
    let r = client
        .request(
            "POST",
            "/node-pair/start",
            Some(&json!({
                "name": me, "team_id": own_team(), "msg": crate::node_pake::to_hex(&msg),
            })),
        )
        .await
        .map_err(|e| fail(502, e.to_string()))?;
    if r.status == 404 || r.status == 405 {
        return Err(fail(
            409,
            "that node is too old to pair (it has no `/node-pair/start`); update the node first",
        ));
    }
    if r.status != 200 {
        return Err(pair_status(&r));
    }
    let started = r.json();
    let session = started["session"].as_str().unwrap_or_default().to_string();
    let their = started["msg"]
        .as_str()
        .and_then(crate::node_pake::from_hex)
        .filter(|_| !session.is_empty())
        .ok_or_else(|| fail(502, "the node's pairing answer is malformed"))?;
    let keyed = exchange.finish(&their).map_err(|e| fail(502, e))?;
    let r = client
        .request(
            "POST",
            "/node-pair/finish",
            Some(&json!({
                "session": session, "confirm": crate::node_pake::to_hex(&keyed.confirm_a()),
            })),
        )
        .await
        .map_err(|e| fail(502, e.to_string()))?;
    if r.status != 200 {
        return Err(pair_status(&r));
    }
    let reply = r.json();
    // The node must prove the key too, before anything is recorded.
    let proved = reply["confirm"]
        .as_str()
        .and_then(crate::node_pake::from_hex)
        .is_some_and(|c| keyed.check_b(&c));
    if !proved {
        return Err(fail(
            502,
            "the node did not prove it holds the pairing code; nothing was recorded",
        ));
    }
    let nid = reply["nid"].as_str().unwrap_or_default().to_string();
    if nid.is_empty() {
        return Err(fail(502, "the node did not say who it is"));
    }
    if want_nid.as_ref().is_some_and(|w| *w != nid) {
        return Err(fail(
            409,
            "the node that answered is not the one mDNS announced; nothing was recorded",
        ));
    }
    let name = b["name"]
        .as_str()
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.trim().to_string())
        .or_else(|| reply["name"].as_str().map(String::from))
        .unwrap_or_else(|| nid.clone());
    let row = mason_store::NodeRow {
        nid: nid.clone(),
        name: name.clone(),
        host,
        port,
        fingerprint: fp,
        paired_at: now_ms(),
    };
    d.store
        .put_node(&row, explicit)
        .map_err(|e| fail(500, e.to_string()))?;
    d.nodes.forget_view(&nid);
    d.nodes.set_paired(paired(&d));
    // Ask it at once, so `mason node list` right after has an answer.
    let d2 = d.clone();
    poll_once(&d2).await;
    tracing::info!(node = %name, "paired with a node");
    Ok(axum::Json(
        json!({"paired": name, "nid": nid, "host": row.host, "port": row.port}),
    ))
}

/// `POST /nodes/remove {name}`.
pub async fn remove(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let nid = paired(&d)
        .into_iter()
        .find(|r| r.name == name)
        .map(|r| r.nid);
    match d.store.remove_node(&name) {
        Ok(true) => {
            if let Some(n) = nid {
                d.nodes.forget_view(&n);
            }
            d.nodes.set_paired(paired(&d));
            Ok(axum::Json(json!({"removed": name})))
        }
        Ok(false) => Err(fail(404, format!("no paired node called {name:?}"))),
        Err(e) => Err(fail(500, e.to_string())),
    }
}

/// `[nodes] enabled`, written into `daemon.toml` with its comments kept, and noted in
/// `nodes-changes.log`.
pub fn set_enabled(d: &Daemon, on: bool, who: &str) -> Result<bool, (u16, String)> {
    static EDITING: Mutex<()> = Mutex::new(());
    let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = d.cfg.config_dir.join("daemon.toml");
    let old = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err((500, format!("daemon.toml: {e}"))),
    };
    let mut doc: toml_edit::DocumentMut = old
        .parse()
        .map_err(|e| (400, format!("daemon.toml: {e}")))?;
    let was = crate::config::parse_nodes(&old)
        .map_err(|e| (400, e))?
        .enabled;
    if doc.get("nodes").is_none() {
        doc["nodes"] = toml_edit::table();
    }
    doc["nodes"]["enabled"] = toml_edit::value(on);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| (500, format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        (500, format!("{}: {e}", path.display()))
    })?;
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.cfg.config_dir.join("nodes-changes.log"))
    {
        let _ = writeln!(f, "{} {who} enabled {was} -> {on}", now_ms());
    }
    Ok(was)
}

/// `POST /nodes/use {on}`: `mason node use on|off`.
pub async fn use_nodes(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let on = b["on"]
        .as_bool()
        .ok_or_else(|| fail(400, "`on` must be true or false"))?;
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .filter(|w| !w.is_empty())
        .unwrap_or("owner")
        .to_string();
    let was = set_enabled(&d, on, &who).map_err(|(c, m)| fail(c, m))?;
    Ok(axum::Json(
        json!({"enabled": on, "was": was, "changed_by": who}),
    ))
}

/// What a change of a node's `max_jobs` comes to, for the reply: `in_force` is what the node
/// reported using at its last poll, `old` what this coordinator sent before, `new` what it
/// sends now. Another coordinator holds the node lower when the node uses less than this one's
/// old value did (it uses the strictest), and that still bounds it after the change.
pub fn held_lower_by_another(new: u32, old: u32, in_force: Option<u32>) -> Option<u32> {
    in_force.filter(|f| *f < old && *f < new)
}

/// `[nodes.<name>] max_jobs`, written into `daemon.toml` with its comments and other keys kept
/// and a timestamped backup beside it, and noted in `nodes-changes.log`. The value is checked by
/// the rule of the file (`SettingsPatch::set`). Owner only. The daemon reads the file on every
/// status poll, so the node has it from the next one. What the node finally uses stays the
/// strictest across coordinators: the reply says so when another holds it lower.
pub fn set_max_jobs(
    d: &Daemon,
    name: &str,
    value: &Value,
    who: &str,
) -> Result<Value, (u16, String)> {
    set_node_setting(d, name, "max_jobs", value, who)
}

/// The node settings the owner can change from a client: the jobs limit and the two ceilings.
pub const SETTABLE: [&str; 3] = ["max_jobs", "max_other_cpu_pct", "max_swap_used_gb"];

/// One of [`SETTABLE`] for `[nodes.<name>]`, written like [`set_max_jobs`] (which is this for
/// `max_jobs`): the same check, backup, log line and "was"/"now" reply.
pub fn set_node_setting(
    d: &Daemon,
    name: &str,
    key: &str,
    value: &Value,
    who: &str,
) -> Result<Value, (u16, String)> {
    if !SETTABLE.contains(&key) {
        return Err((
            400,
            format!("only {} can be set here, not {key:?}", SETTABLE.join(", ")),
        ));
    }
    static EDITING: Mutex<()> = Mutex::new(());
    if !crate::attention::is_owner(d, who) {
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner can change how many jobs a node takes"),
        ));
    }
    let row = paired(d)
        .into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| (404, format!("no paired node called {name:?}")))?;
    let what = format!("nodes.{name}.{key}");
    let item = match value.as_i64() {
        Some(n) => toml_edit::value(n),
        None => toml_edit::value(value.to_string()),
    };
    let mut patch = crate::config::SettingsPatch::default();
    patch.set(key, &item, &what).map_err(|e| (400, e))?;
    let new = patch_value(&patch, key);

    let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = d.cfg.config_dir.join("daemon.toml");
    let old_text = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err((500, format!("daemon.toml: {e}"))),
    };
    let text = old_text.clone().unwrap_or_default();
    let cfg = crate::config::parse_nodes(&text).map_err(|e| (400, e))?;
    let old = patch_value(&settings_patch_of(&cfg.settings_for(name)), key);
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| (400, format!("daemon.toml: {e}")))?;
    if doc.get("nodes").is_none() {
        doc["nodes"] = toml_edit::table();
    }
    let nodes = doc["nodes"].as_table_like_mut().ok_or((
        400,
        "daemon.toml: `nodes` must be a table: [nodes]".to_string(),
    ))?;
    if nodes.get(name).is_none() {
        nodes.insert(name, toml_edit::table());
    }
    let sect = nodes
        .get_mut(name)
        .and_then(|i| i.as_table_like_mut())
        .ok_or((
            400,
            format!("daemon.toml: nodes.{name} must be a table: [nodes.{name}]"),
        ))?;
    sect.insert(key, toml_edit::value(new as i64));
    if let Some(t) = &old_text {
        use std::io::Write as _;
        let ms = now_ms();
        let mut n = 1u32;
        loop {
            let name = if n == 1 {
                format!("daemon.toml.{ms}.bak")
            } else {
                format!("daemon.toml.{ms}-{n}.bak")
            };
            let bak = d.cfg.config_dir.join(name);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&bak)
            {
                Ok(mut f) => {
                    f.write_all(t.as_bytes())
                        .map_err(|e| (500, format!("{}: {e}", bak.display())))?;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err((500, format!("{}: {e}", bak.display()))),
            }
        }
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| (500, format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        (500, format!("{}: {e}", path.display()))
    })?;
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.cfg.config_dir.join("nodes-changes.log"))
    {
        let _ = writeln!(f, "{} {who} {name} {key} {old} -> {new}", now_ms());
    }
    if key != "max_jobs" {
        return Ok(json!({
            "name": name, "key": key, key: new, "was": old, "now": new, "changed_by": who,
            "note": format!("saved; {name} uses {key} {new} from its next poll"),
        }));
    }
    let new = new as u32;
    let old = old as u32;
    let in_force = d
        .nodes
        .view(&row.nid)
        .and_then(|v| v.status)
        .and_then(|s| s["settings"]["max_jobs"].as_u64())
        .map(|n| n as u32);
    let lower = held_lower_by_another(new, old, in_force);
    let note = match lower {
        Some(l) => format!(
            "saved; another coordinator holds {name} at {l} jobs, and a node takes the strictest, so it keeps taking up to {l}"
        ),
        None => format!("saved; {name} takes up to {new} from its next poll"),
    };
    Ok(json!({
        "name": name, "key": key, "max_jobs": new, "was": old, "now": new, "held_lower_by_another": lower,
        "effective": lower.unwrap_or(new), "changed_by": who, "note": note,
    }))
}

fn patch_value(p: &crate::config::SettingsPatch, key: &str) -> u64 {
    match key {
        "max_other_cpu_pct" => p.max_other_cpu_pct.map_or(0, u64::from),
        "max_swap_used_gb" => p.max_swap_used_gb.unwrap_or(0),
        _ => p.max_jobs.map_or(0, u64::from),
    }
}

fn settings_patch_of(s: &crate::config::NodeSettings) -> crate::config::SettingsPatch {
    crate::config::SettingsPatch {
        max_jobs: Some(s.max_jobs),
        max_other_cpu_pct: Some(s.max_other_cpu_pct),
        max_swap_used_gb: Some(s.max_swap_used_gb),
        ..Default::default()
    }
}

/// `POST /nodes/settings {name, max_jobs | max_other_cpu_pct | max_swap_used_gb}`:
/// `mason node set NAME KEY N`.
pub async fn settings(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    axum::Json(b): axum::Json<Value>,
) -> Res {
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let name = b["name"].as_str().unwrap_or_default().to_string();
    if name.is_empty() {
        return Err(fail(400, "`name` is the node to change"));
    }
    let key = SETTABLE
        .iter()
        .find(|k| b.get(**k).is_some())
        .copied()
        .unwrap_or("max_jobs");
    let r = set_node_setting(&d, &name, key, &b[key], &who).map_err(|(c, m)| fail(c, m))?;
    Ok(axum::Json(r))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_since_clock_follows_the_offset() {
        assert_eq!(super::clock_hm_tz(15 * 3_600_000, 0), "15:00 UTC");
        assert_eq!(super::clock_hm_tz(15 * 3_600_000, 330), "20:30");
        assert_eq!(super::clock_hm_tz(15 * 3_600_000, -480), "07:00");
    }

    #[test]
    fn a_suite_waits_for_the_first_poll_only_with_nodes_paired_and_inside_the_bound() {
        assert!(must_wait_for_first_poll(1, false, 0));
        assert!(!must_wait_for_first_poll(0, false, 0), "no nodes");
        assert!(!must_wait_for_first_poll(1, true, 0), "polled");
        assert!(!must_wait_for_first_poll(1, false, FIRST_POLL_BOUND_MS));
    }

    use super::*;

    #[test]
    fn a_panicking_poll_pass_is_caught_and_the_next_pass_runs() {
        let mut runs = 0;
        let first = guarded(|| {
            runs += 1;
            panic!("poll blew up");
        });
        let msg = crate::bg::message(first.unwrap_err().as_ref());
        assert_eq!(msg, "poll blew up");
        assert!(guarded(|| runs += 1).is_ok());
        assert_eq!(runs, 2);
    }

    #[test]
    fn a_view_not_polled_for_three_intervals_is_lost() {
        let v = View {
            status: Some(serde_json::json!({"accepting": true})),
            polled_ms: 100_000,
            ..Default::default()
        };
        assert_eq!(state_at(&v, 6, 100_000 + 15_000, 5), NodeState::Accepting);
        assert_eq!(state_at(&v, 6, 100_000 + 15_001, 5), NodeState::Lost(6));
        // An interval that is not known judges nothing; a view never polled stays unpolled.
        assert_eq!(state_at(&v, 6, 9_000_000, 0), NodeState::Accepting);
        assert_eq!(
            state_at(&View::default(), 6, 9_000_000, 5),
            NodeState::NotPolled
        );
    }

    #[test]
    fn a_view_goes_stale_by_its_own_daemons_poller_only() {
        let polled = Nodes::new();
        let unpolled = Nodes::new();
        polled
            .every_s
            .store(5, std::sync::atomic::Ordering::Relaxed);
        let v = View {
            status: Some(serde_json::json!({"accepting": true})),
            polled_ms: 1,
            ..View::default()
        };
        polled.set_view("n1", v.clone());
        unpolled.set_view("n1", v);
        let state = |n: &Nodes| state_of(&n.view("n1").unwrap(), 6);
        assert_eq!(state(&polled), NodeState::Lost(6));
        assert_eq!(state(&unpolled), NodeState::Accepting);
    }

    fn rec(nid: &str, name: &str, fp: &str) -> Discovered {
        Discovered {
            nid: nid.into(),
            name: name.into(),
            addrs: vec!["10.0.0.2".into()],
            port: 7000,
            fingerprint: fp.into(),
            node_proto: NODE_PROTO,
            version: String::new(),
            arch: String::new(),
            fullname: format!("{fp}.{name}"),
        }
    }

    fn row_of(nid: &str, name: &str, fp: &str) -> mason_store::NodeRow {
        mason_store::NodeRow {
            nid: nid.into(),
            name: name.into(),
            host: "h".into(),
            port: 1,
            fingerprint: fp.into(),
            paired_at: 1,
        }
    }

    #[test]
    fn a_later_record_for_a_known_id_sits_beside_the_first_and_replaces_nothing() {
        let n = Nodes::default();
        n.see(rec("n1", "studio", "aa"));
        n.see(rec("n1", "studio", "bb"));
        assert_eq!(n.discovered().len(), 2);
        // The same record again is the same record.
        n.see(rec("n1", "studio", "aa"));
        assert_eq!(n.discovered().len(), 2);
    }

    #[test]
    fn two_records_for_one_name_or_id_with_different_certificates_are_refused() {
        let found = [rec("n1", "studio", "aa"), rec("n1", "studio", "bb")];
        for t in ["studio", "n1"] {
            let e = pick_target(t, &found, &[]).unwrap_err();
            assert_eq!(e.0, 409);
            assert!(e.1.contains("another certificate"), "{}", e.1);
            assert!(e.1.contains("--host H:PORT --fp"), "{}", e.1);
        }
        // Another id under the same name with another certificate is just as ambiguous.
        let found = [rec("n1", "studio", "aa"), rec("n2", "studio", "bb")];
        assert!(pick_target("studio", &found, &[]).is_err());
    }

    #[test]
    fn a_record_that_disagrees_with_a_paired_node_is_refused() {
        let paired = [row_of("n1", "studio", "aa")];
        let e = pick_target("n1", &[rec("n1", "studio", "bb")], &paired).unwrap_err();
        assert_eq!(e.0, 409);
        assert!(e.1.contains("claims to be studio"), "{}", e.1);
        // Even with the real record beside it.
        let both = [rec("n1", "studio", "aa"), rec("n1", "studio", "bb")];
        assert!(pick_target("studio", &both, &paired).is_err());
        // The real one alone is fine, as is an unknown node.
        assert_eq!(
            pick_target("studio", &[rec("n1", "studio", "aa")], &paired)
                .unwrap()
                .fingerprint,
            "aa"
        );
        assert!(pick_target("mini", &[rec("n2", "mini", "cc")], &paired).is_ok());
        assert_eq!(pick_target("none", &[], &paired).unwrap_err().0, 404);
    }

    fn txt(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn good() -> BTreeMap<String, String> {
        txt(&[
            ("proto", "1"),
            ("fp", "ab"),
            ("version", "0.1.0"),
            ("node", "1"),
            ("nport", "7425"),
            ("node_proto", "1"),
            ("nid", "n1"),
            ("arch", "arm64"),
        ])
    }

    #[test]
    fn a_windows_suite_is_never_covered_by_a_mac_node_and_a_macos_one_is() {
        let mac = json!({"os": "macOS 15.1", "toolchains": {"rust": ["1.96.0"]}});
        let old = json!({"toolchains": {"rust": ["1.96.0"]}});
        let mut win = mason_testing::Suite::new(
            "windows-check",
            "cargo check",
            mason_testing::ParserKind::Tap,
        );
        win.runs_on = Some("windows-2022".into());
        assert!(!covers(&mac, Some(&win)) && !covers(&old, Some(&win)));
        win.runs_on = Some("ubuntu-24.04".into());
        assert!(!covers(&mac, Some(&win)));
        win.runs_on = Some("macos-15".into());
        assert!(covers(&mac, Some(&win)) && covers(&old, Some(&win)));
        assert_eq!(os_of("windows-2022"), Some(Os::Windows));
        assert_eq!(os_of("self-hosted"), None);
    }

    #[test]
    fn a_node_is_sent_only_a_suite_whose_needs_it_reports() {
        let needs = vec!["xcodegen".to_string()];
        let with = json!({"toolchains": {"rust": ["1.96.0"]}, "needs": {"xcodegen": true}});
        let without = json!({"toolchains": {"rust": ["1.96.0"]}, "needs": {"xcodegen": false}});
        // An older node says nothing of needs: it is not taken to have one.
        let old = json!({"toolchains": {"rust": ["1.96.0"]}});
        assert!(covers_run(&with, "gen-build", "make", &needs));
        assert!(!covers_run(&without, "gen-build", "make", &needs));
        assert!(!covers_run(&old, "gen-build", "make", &needs));
        assert!(covers_run(&without, "gen-build", "make", &[]));
        let mut suite =
            mason_testing::Suite::new("gen-build", "make", mason_testing::ParserKind::Tap);
        suite.needs = needs;
        assert!(covers(&with, Some(&suite)));
        assert!(!covers(&without, Some(&suite)));
    }

    #[test]
    fn a_refused_node_is_held_back_for_a_while_and_a_run_is_refused_once() {
        let n = Nodes::new();
        assert!(n.refuse("n1", "p", "kotlin-build", "t1r1-a", 1_000));
        assert!(n.refused("n1", "p", "kotlin-build", 1_000));
        // Only that node, project and suite.
        assert!(!n.refused("n2", "p", "kotlin-build", 1_000));
        assert!(!n.refused("n1", "q", "kotlin-build", 1_000));
        assert!(!n.refused("n1", "p", "unit", 1_000));
        // It ends, and the same run finding the same again is judged.
        assert!(!n.refused("n1", "p", "kotlin-build", 1_000 + REFUSED_MS));
        assert!(!n.refuse("n1", "p", "kotlin-build", "t1r1-a", 2_000 + REFUSED_MS));
        assert!(n.refuse("n1", "p", "kotlin-build", "t1r2-a", 2_000 + REFUSED_MS));
        assert_eq!(refusal_key("", "make"), "make");
    }

    #[test]
    fn a_node_record_is_read_from_its_txt_keys() {
        let addrs: Vec<std::net::IpAddr> =
            vec!["fe80::1".parse().unwrap(), "10.0.0.7".parse().unwrap()];
        let n = parse_txt(
            &good(),
            "studio.local.",
            "MASON node on studio._mason._tcp.local.",
            &addrs,
        )
        .unwrap();
        assert_eq!(n.name, "studio");
        assert_eq!(
            (n.nid.as_str(), n.port, n.fingerprint.as_str()),
            ("n1", 7425, "ab")
        );
        assert_eq!(n.addrs, ["10.0.0.7", "fe80::1"], "IPv4 first");
        assert_eq!(
            (n.node_proto, n.arch.as_str(), n.version.as_str()),
            (1, "arm64", "0.1.0")
        );
    }

    #[test]
    fn a_service_that_is_not_a_node_or_lacks_a_key_is_not_listed() {
        let mut phone = good();
        phone.remove("node");
        assert!(parse_txt(&phone, "x.local.", "f", &[]).is_none());
        for key in ["nport", "fp", "nid"] {
            let mut t = good();
            t.remove(key);
            assert!(parse_txt(&t, "x.local.", "f", &[]).is_none(), "{key}");
        }
        let mut t = good();
        t.insert("nport".into(), "0".into());
        assert!(parse_txt(&t, "x.local.", "f", &[]).is_none());
        t.insert("nport".into(), "abc".into());
        assert!(parse_txt(&t, "x.local.", "f", &[]).is_none());
        // A missing protocol is 0, which no coordinator speaks.
        let mut t = good();
        t.remove("node_proto");
        assert_eq!(parse_txt(&t, "x.local.", "f", &[]).unwrap().node_proto, 0);
    }

    #[test]
    fn what_a_poll_left_becomes_a_state() {
        let ok = |accepting: bool, why: Option<&str>| View {
            status: Some(json!({"accepting": accepting, "why_not": why})),
            ..View::default()
        };
        assert_eq!(state_of(&View::default(), 6), NodeState::NotPolled);
        assert_eq!(state_of(&ok(true, None), 6), NodeState::Accepting);
        assert_eq!(
            state_of(&ok(false, Some("the owner turned remote work off")), 6),
            NodeState::NotAccepting("the owner turned remote work off".into())
        );
        let silent = |n| View {
            failures: n,
            ..ok(true, None)
        };
        assert_eq!(state_of(&silent(2), 6), NodeState::Silent(2));
        assert_eq!(state_of(&silent(5), 6), NodeState::Silent(5));
        assert_eq!(state_of(&silent(6), 6), NodeState::Lost(6));
        assert_eq!(state_of(&silent(9), 6), NodeState::Lost(9));
        let fault = |f| View {
            fault: Some(f),
            ..ok(true, None)
        };
        assert_eq!(state_of(&fault(Fault::NotPaired), 6), NodeState::NotPaired);
        assert_eq!(
            state_of(&fault(Fault::WrongCertificate), 6),
            NodeState::WrongCertificate
        );
        assert!(matches!(
            state_of(&fault(Fault::Incompatible("1 vs 2".into())), 6),
            NodeState::Incompatible(_)
        ));
        assert_eq!(
            state_of(&fault(Fault::LocalNetworkDenied), 6),
            NodeState::LocalNetworkDenied
        );
        assert!(NodeState::LocalNetworkDenied
            .text()
            .starts_with("local network access denied by macOS"));
        assert!(NodeState::LocalNetworkDenied
            .text()
            .contains("Local Network"));
        let unapplied = state_of(&fault(Fault::LocalNetworkUnapplied), 6);
        assert_eq!(unapplied, NodeState::LocalNetworkUnapplied);
        assert!(!unapplied.usable());
        assert_eq!(
            unapplied.text(),
            crate::node_client::LOCAL_NETWORK_UNAPPLIED
        );
        assert!(NodeState::Accepting.usable() && !NodeState::Lost(7).usable());
        assert!(NodeState::NotPaired.text().contains("403"));
    }

    #[test]
    fn a_node_needs_the_runtime_this_coordinator_runs_when_it_has_neither_running_nor_installed() {
        let sha = "a".repeat(40);
        let st = |proto: u64, running: Option<&str>, installed: &[&str], arch: &str| json!({"node_proto": proto, "runtime_sha": running, "runtimes": installed, "arch": arch});
        assert!(needs_runtime(&st(1, None, &[], "arm64"), &sha));
        assert!(needs_runtime(&st(1, Some("b"), &["c"], "x86_64"), &sha));
        assert!(
            !needs_runtime(&st(1, Some(&sha), &[], "arm64"), &sha),
            "running it"
        );
        assert!(
            !needs_runtime(&st(1, None, &[&sha], "arm64"), &sha),
            "installed, waiting to take over"
        );
        assert!(
            !needs_runtime(&st(1, None, &[], "riscv"), &sha),
            "no build for that"
        );
    }

    /// s1122: a protocol bump must not strand a node. Whatever protocol it reports, a node that
    /// lacks the runtime is sent it, and one that runs or holds it is not.
    #[test]
    fn a_node_on_an_older_protocol_that_lacks_the_runtime_is_sent_it() {
        let sha = "a".repeat(40);
        let st = |proto: u64, running: Option<&str>, installed: &[&str]| json!({"node_proto": proto, "runtime_sha": running, "runtimes": installed, "arch": "arm64"});
        let bumped = u64::from(NODE_PROTO) + 1;
        for proto in [0, u64::from(NODE_PROTO), bumped] {
            assert!(
                needs_runtime(&st(proto, Some("old"), &["old"]), &sha),
                "protocol {proto} lacking it"
            );
            assert!(
                !needs_runtime(&st(proto, Some(&sha), &[&sha]), &sha),
                "protocol {proto} running it"
            );
            assert!(
                !needs_runtime(&st(proto, Some("old"), &["old", &sha]), &sha),
                "protocol {proto} holding it"
            );
        }
    }

    #[test]
    fn a_lost_alert_names_the_address_and_a_local_relay() {
        let row = mason_store::NodeRow {
            nid: "n1".into(),
            name: "marmot".into(),
            host: "127.0.0.1".into(),
            port: 17425,
            fingerprint: "f".into(),
            paired_at: 0,
        };
        let v = View {
            failures: 2128,
            last_error: Some("connection refused".into()),
            addr: Some("127.0.0.1:17425".into()),
            failing_since_ms: Some(18 * 3_600_000 + 58 * 60_000),
            ..View::default()
        };
        let a = alerts_for(&[row], &BTreeMap::from([("n1".to_string(), v)]), 6);
        assert!(
            a[0].2.starts_with("node marmot went away: 127.0.0.1:17425"),
            "{a:?}"
        );
        assert!(a[0].2.contains("connection refused") && a[0].2.contains("local relay"));
        // The clock is the owner's local time (whatever zone the test runs in).
        let since = format!("since {}", super::clock_hm(18 * 3_600_000 + 58 * 60_000));
        assert!(a[0].2.contains(&since), "{a:?}");
        let far = View {
            addr: Some("10.0.0.5:7425".into()),
            ..View::default()
        };
        assert!(!lost_cause(&far).contains("local relay"));
    }

    #[test]
    fn reconnect_runs_once_per_lost_spell_then_every_fifteen_minutes() {
        assert!(!reconnect_due(false, None, 0));
        assert!(reconnect_due(true, None, 1_000));
        assert!(!reconnect_due(
            true,
            Some(1_000),
            1_000 + RECONNECT_EVERY_MS - 1
        ));
        assert!(reconnect_due(true, Some(1_000), 1_000 + RECONNECT_EVERY_MS));
    }

    #[test]
    fn the_reconnect_command_runs_and_its_exit_is_reported() {
        let dir = std::env::temp_dir().join(format!("mason-reconnect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("ran");
        let r = run_reconnect(
            &format!("touch '{}'; exit 3", marker.display()),
            Duration::from_secs(30),
        );
        assert_eq!(r, "exit 3");
        assert!(marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_node_that_went_away_or_cannot_be_worked_with_is_an_alert_only_while_it_is_so() {
        let row = |nid: &str, name: &str| mason_store::NodeRow {
            nid: nid.into(),
            name: name.into(),
            host: "h".into(),
            port: 1,
            fingerprint: "f".into(),
            paired_at: 0,
        };
        let ok = View {
            status: Some(json!({"accepting": true})),
            ..View::default()
        };
        let lost = View {
            failures: 6,
            ..ok.clone()
        };
        let old = View {
            fault: Some(Fault::Incompatible("protocol 1 vs 2".into())),
            ..ok.clone()
        };
        let rows = [row("n1", "studio"), row("n2", "mini"), row("n3", "old")];
        let views = BTreeMap::from([
            ("n1".to_string(), lost),
            ("n2".to_string(), ok),
            ("n3".to_string(), old),
        ]);
        let a = alerts_for(&rows, &views, 6);
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(a[0].0, "node:n1:lost");
        assert_eq!(a[0].2, "node studio went away");
        assert!(a[1].2.contains("node old is incompatible") && a[1].2.contains("protocol 1 vs 2"));
        // Fewer misses than the limit is not news; nothing known is not either.
        let silent = View {
            failures: 5,
            ..View::default()
        };
        assert!(
            alerts_for(&rows[..1], &BTreeMap::from([("n1".to_string(), silent)]), 6).is_empty()
        );
        assert!(alerts_for(&rows, &BTreeMap::new(), 6).is_empty());
    }

    #[test]
    fn a_paired_node_is_followed_to_its_new_address_only_when_it_is_the_same_node() {
        let row = mason_store::NodeRow {
            nid: "n1".into(),
            name: "studio".into(),
            host: "10.0.0.7".into(),
            port: 7425,
            fingerprint: "ab".into(),
            paired_at: 0,
        };
        let seen = |fp: &str, addrs: &[&str]| Discovered {
            nid: "n1".into(),
            name: "studio".into(),
            addrs: addrs.iter().map(|a| a.to_string()).collect(),
            port: 9000,
            fingerprint: fp.into(),
            node_proto: 1,
            version: String::new(),
            arch: String::new(),
            fullname: String::new(),
        };
        assert_eq!(endpoint(&row, None), ("10.0.0.7".into(), 7425));
        assert_eq!(
            endpoint(&row, Some(&seen("ab", &["10.0.0.9"]))),
            ("10.0.0.9".into(), 9000)
        );
        // Another certificate at that id, or no address: stay where it was paired.
        assert_eq!(
            endpoint(&row, Some(&seen("zz", &["10.0.0.9"]))),
            ("10.0.0.7".into(), 7425)
        );
        assert_eq!(
            endpoint(&row, Some(&seen("ab", &[]))),
            ("10.0.0.7".into(), 7425)
        );
    }

    #[test]
    fn a_swift_suite_is_covered_by_a_node_reporting_a_plain_xcode() {
        let node = json!({"toolchains": {"xcode": ["27.0"]}});
        assert!(covers_run(&node, "swift", "swift test", &[]));
        assert!(!covers_run(
            &node,
            "swift",
            "DEVELOPER_DIR=/Applications/Xcode_16.4.app/Contents/Developer swift test",
            &[]
        ));
        assert!(!covers_run(
            &json!({"toolchains": {"xcode": []}}),
            "swift",
            "swift test",
            &[]
        ));
    }

    #[test]
    fn an_xcodebuild_test_run_needs_a_node_whose_testmanagerd_is_reachable() {
        let cmd = "cd DiskFree && xcodebuild test -project DiskFree.xcodeproj -scheme DiskFree";
        let no = json!({"toolchains": {"xcode": ["27.0"], "xctest": []}});
        let yes = json!({"toolchains": {"xcode": ["27.0"], "xctest": ["testmanagerd"]}});
        let old = json!({"toolchains": {"xcode": ["27.0"]}});
        assert!(!covers_run(&no, "swift", cmd, &[]));
        assert!(covers_run(&yes, "swift", cmd, &[]));
        assert!(covers_run(&old, "swift", cmd, &[]));
        // A build, or a swift package's test, does not use it.
        assert!(covers_run(&no, "swift", "xcodebuild build -scheme X", &[]));
        assert!(covers_run(&no, "swift", "swift test", &[]));
        assert!(runs_xcode_tests(
            "/usr/bin/xcodebuild -scheme X test-without-building"
        ));
        assert!(!runs_xcode_tests("echo xcodebuild; ls test"));
    }

    const KEYCHAIN: &str = "/Users/masonnode/Library/Keychains/mason-signing.keychain-db";

    fn signing_status(locked: bool, identities: u32) -> Value {
        json!({"accepting": true, "toolchains": {"xcode": ["27.0"]}, "signing": {
            "user": "masonnode", "host": "marmot", "boot": "09:12",
            "keychains": [{"path": KEYCHAIN, "locked": locked}], "identities": identities}})
    }

    #[test]
    fn a_run_that_signs_is_kept_off_a_node_whose_keychain_is_locked() {
        let cmd = "cd Star && xcodebuild test -project Star.xcodeproj -scheme Star";
        let unsigned = "xcodebuild test -scheme Star CODE_SIGNING_ALLOWED=NO";
        let locked = signing_status(true, 1);
        let open = signing_status(false, 1);
        let none = signing_status(false, 0);
        let old = json!({"toolchains": {"xcode": ["27.0"]}});
        assert!(!covers_run(&locked, "swift", cmd, &[]));
        assert!(!covers_run(&none, "swift", cmd, &[]));
        assert!(covers_run(&open, "swift", cmd, &[]));
        assert!(covers_run(&old, "swift", cmd, &[]));
        assert!(covers_run(&locked, "swift", unsigned, &[]));
        assert!(covers_run(&none, "swift", unsigned, &[]));
        assert!(!covers_run(&locked, "swift", "codesign -s X app", &[]));
        assert!(covers_run(&locked, "swift", "swift test", &[]));
    }

    #[test]
    fn the_keychain_alert_is_true_exactly_while_the_node_reports_it_locked() {
        let row = mason_store::NodeRow {
            nid: "n1".into(),
            name: "marmot".into(),
            host: "h".into(),
            port: 1,
            fingerprint: "f".into(),
            paired_at: 0,
        };
        let view = |locked| {
            BTreeMap::from([(
                "n1".to_string(),
                View {
                    status: Some(signing_status(locked, 1)),
                    ..View::default()
                },
            )])
        };
        let rows = [row];
        let a = alerts_for(&rows, &view(true), 6);
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].0, "node:n1:keychain-locked");
        assert_eq!(a[0].1, "keychain-locked");
        assert_eq!(
            a[0].2,
            "node marmot's signing keychain is locked: runs that sign are kept off it until it is unlocked"
        );
        let c = keychain_alerts(&rows, &view(true), 6);
        assert_eq!(
            c[0].2,
            format!("sudo -u masonnode -H security unlock-keychain {KEYCHAIN}")
        );
        assert!(alerts_for(&rows, &view(false), 6).is_empty());
        assert!(keychain_alerts(&rows, &view(false), 6).is_empty());
    }

    #[test]
    fn the_alert_says_restarted_only_after_the_boot_time_changed() {
        assert!(!note_boot("boot-test", 100));
        assert!(!note_boot("boot-test", 100));
        assert!(note_boot("boot-test", 200));
        assert!(!note_boot("boot-test-unknown", 0));
    }
}
