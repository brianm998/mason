// SPDX-License-Identifier: GPL-3.0-or-later

//! Daemon settings and per-project configuration.
//!
//! A project is one file in the local overlay,
//! `<config dir>/projects/<id>.toml`. (The versioned `.mason/mason.toml`
//! definition arrives in Stage 7; machine facts like these stay local.)

use std::path::{Path, PathBuf};
use std::time::Duration;
use toml_edit::DocumentMut;

/// Default of the `llm:claude` limit: agent sessions at once (ticket 17).
pub const DEFAULT_LLM_SESSIONS: usize = 10;

#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    /// Agent sessions at once: the default of the `llm:claude` limit. It is not a cap
    /// on tasks; `resources.toml` and `mason resources limit` override it.
    pub max_concurrent: usize,
    pub sweep_interval: Duration,
    /// How often open debts are looked at: closed when their suite has been green since, the
    /// rest run when the machine is idle (s393).
    pub debt_interval: Duration,
    /// A debt still open this long after its task landed gets a repay task (default 24 h;
    /// `repay_after_h` in `[debts]` of `daemon.toml`).
    pub repay_after: Duration,
    /// At most this many repay tasks are open at once (default 3; `max_repay_tasks`): the least
    /// of the debt budget's reserved slots, see [`DebtBudget`].
    pub max_repay_tasks: usize,
    /// How debts are paid (`pay` in `[debts]`): by greens only (default) or also by repay tasks.
    pub debt_pay: DebtPay,
    /// The share of capacity held for debt work (`[debts]` in `daemon.toml`, #3301).
    pub debt_budget: DebtBudget,
    /// After a suite was red on the base for a debt, the idle pass does not run it again for
    /// debts until a landing touched a module of the red tests or this long has passed (#774).
    pub debt_red_backoff: Duration,
    /// After this many red runs in a row that failed on the same tests, the idle pass stops
    /// retrying a debt and raises one attention line instead (#2359). 0: never stops.
    pub debt_red_stop: u32,
    /// How long a Force mark counts after the owner pressed it, bound to the head they saw
    /// (default 24 h; `force_ttl_h` in `[daemon]` of `daemon.toml`).
    pub force_ttl: Duration,
    /// How long after a step run closes (and its hosts exited) the sweep leaves its host
    /// directories in `h/` before moving them to `t/<task>/hosts/` (default a day;
    /// the test config key `host_grace_ms` sets it for the exit script).
    pub host_grace: Duration,
    /// How long a step host may sit launching before `launch-frozen` is raised.
    pub launch_frozen: Duration,
    /// How many days moved host directories are kept before they are deleted (default 90;
    /// 0 keeps them for ever). `retention_days` in `[daemon]` of `daemon.toml`.
    pub retention_days: u64,
    /// Where CPU use is read for the compile gate. `None`: the test config's `cpu_file`, else the OS.
    pub cpu: Option<std::sync::Arc<dyn crate::cpu::CpuSource>>,
    /// A sandbox daemon (the self-test's) never asks GitHub for a newer version.
    pub no_update_checker: bool,
    /// Where free disk is read for the disk floor. `None`: the test config's `disk_file`, else the OS.
    pub disk: Option<std::sync::Arc<dyn crate::disk::DiskSource>>,
    /// Fixed memory readings for an in-process test node. Production samples the OS.
    pub node_memory: Option<crate::node_mem::Memory>,
    /// How often the volume is read (the test config key `disk_every_ms` sets it for the exit script).
    pub disk_every: Duration,
    pub heartbeat: Duration,
    /// How often the stall watcher reads a silent tree (`--watch-tick-ms` sets it for tests).
    pub watch_tick: Duration,
    /// Run with a pid in place of the platform's stack dump tools; tests set it.
    pub dump_cmd: Option<PathBuf>,
    pub host_bin: PathBuf,
    pub mcp_bin: PathBuf,
    /// The `mason` CLI the daemon runs for `POST /providers/{name}/test` (task 1647); `None`:
    /// the one beside `mcp_bin`.
    pub cli_bin: Option<PathBuf>,
    /// 0 picks a free loopback port (written to `daemon.json`).
    pub port: u16,
    /// LAN access (Part 16): off unless the owner turns it on.
    pub lan: LanCfg,
    /// `[node]`: this daemon accepts work from other Macs. Read once at start.
    pub node: NodeCfg,
    /// `[telemetry]`: OpenTelemetry export, off unless an endpoint is set. Read once at start.
    pub telemetry: TelemetryCfg,
    /// `[llm] policy` in `daemon.toml`: `fiscal-restraint` (default; the old name `spending` still
    /// reads) or `speed` (task 1642). Read once at start; `mason llm policy` changes it live and the daemon keeps that choice.
    pub llm_policy: crate::proxy::Policy,
    /// `[llm] routing` in `daemon.toml` (task 2192): `preferred-always` (default),
    /// `preferred-normally`, `preferred` or `balanced`. Read once at start;
    /// `mason llm routing` changes it live and the daemon keeps that choice.
    pub llm_routing: crate::proxy::Routing,
    pub stall_threshold: Duration,
    /// How long a provider hold waits before the session is resumed.
    pub hold_retry: Duration,
    /// Enables `POST /debug/stall`.
    pub debug: bool,
    /// How often the definition watcher looks for a changed base branch or
    /// overlay file.
    pub reload_interval: Duration,
    /// How often the watcher fetches each project's remote to see whether the
    /// base branch (and so its definition) changed. Local changes are seen at
    /// `reload_interval`; an explicit reload always fetches.
    pub fetch_interval: Duration,
    /// Git work counts as stuck when the definitions thread has not finished a pass for this long
    /// (beyond its own interval).
    pub stuck_after: Duration,
    /// Whether this daemon raises the "step host launch frozen" alert. The launches it looks
    /// at are the whole process's (`mason_step_host::launcher::launching`), so in a test
    /// process that hosts many daemons one test's slow launch would show up as an alert in
    /// every other test's daemon; the test support turns it off there.
    pub launch_frozen_alert: bool,
    /// A project's fetches must have been failing this long before `fetch:<project>` is raised.
    pub fetch_alert_after: Duration,
    /// An agent quiet this long while a `mason run` of its task is queued or running gives its
    /// LLM session slot back (decision 1485).
    pub agent_run_park_after: Duration,
    /// The system sound player, when the platform has one. Tests can supply a fake.
    pub speech_sound_player: Option<PathBuf>,
    /// A sound or speech command running longer than this is killed.
    pub speech_timeout: Duration,
    /// How often alerts are brought up to date and notifications sent.
    pub attention_interval: Duration,
    /// How long a suite waits before trying again after an environmental
    /// failure (no device, the stack would not come up). Charged to no task.
    pub env_retry: Duration,
    /// How long a suite or a build waits in all for an environmental failure to pass, then
    /// ends as "no result (infrastructure)" (#2927).
    pub env_wait: Duration,
    /// The waits between the tries of a landing's git call that met a network error (#1185).
    pub network_backoff: Vec<Duration>,
    /// How long before a suite that was red only because the network failed runs again.
    pub network_rerun: Duration,
    /// How often a batch held because a push met no network looks whether a fetch works.
    pub network_probe: Duration,
    /// The first wait before a landing pushes again to a remote it could not reach at all; the
    /// later waits keep their proportion to it.
    pub outage_step: Duration,
    /// How long a batch held because a suite could not reach the network waits before it looks:
    /// a fetch of the base may work while the host the suite needs does not.
    pub network_suite_hold: Duration,
    /// How long in all an agent step that cannot reach its API waits, resuming after each wait,
    /// before it fails as outside the code (#1257).
    pub network_agent_hold: Duration,
    /// Wait out the landing window even when no other task is moving toward landing (the
    /// behaviour before #731). Off in production; tests that file several tasks one after the
    /// other and expect one batch turn it on.
    pub landing_window_always: bool,
    /// Do not sync the store's commits to disk. For test worlds: read only by a build with the
    /// `test-config` feature.
    pub relaxed_store_sync: bool,
    /// How often a task waiting because the base is red the same way looks at whether the base
    /// branch has moved (s246).
    pub base_red_poll: Duration,
    /// How long a red test's alone run waits for a test slot before the red stands (#4448).
    pub red_alone_wait: Duration,
    /// How long one alone run of one test may take (#4448).
    pub red_alone_limit: Duration,
    /// Automatic retries of failures outside the code (s247): how long after the failure the
    /// first, second and third retry come (a fourth outside failure in `auto_retry_window` stays
    /// failed), how often the loop looks, and the window the retries are counted in.
    pub auto_retry_delays: Vec<Duration>,
    pub auto_retry_window: Duration,
    pub auto_retry_tick: Duration,
    /// How long an explorer's `submit_close` waits for the owner's veto before it closes the
    /// task: for the owner's own tasks, and for tasks MASON or its agents filed (s254). How
    /// often the waiting closes are looked at.
    pub close_window_owner: Duration,
    pub close_window_agent: Duration,
    pub close_tick: Duration,
    /// This many tasks failing outside the code with the same reason within `burst_window` are
    /// one host-wide event: one alert, and their retries wait for a probe.
    pub burst_min: usize,
    pub burst_window: Duration,
    /// Identities whose answers count (Part 10). Default: the user running the
    /// daemon.
    pub owner_names: Vec<String>,
    /// An owner session with no message for this many hours ends by itself (`[sessions]
    /// idle_end_h` in `daemon.toml`; 0: never).
    pub idle_end_h: u64,
    /// More automatic known-red filings than this from one filer at one base within an hour
    /// become one task (default 5).
    pub filer_storm_limit: usize,
    /// The pipeline health check (`[health]` in `daemon.toml`, s432).
    pub health: HealthCfg,
    /// How loaded the pipeline must be before a test step defers its indirect tests (`[flow]`
    /// in `daemon.toml`, #3139).
    pub flow: FlowCfg,
    /// The per-task LLM budget (`[task_budget]` in `daemon.toml`, task 2171).
    pub task_budget: TaskBudgetCfg,
    /// The nightly release scheduler (`[release_window]` in `daemon.toml`, task 4291).
    pub release_window: ReleaseWindowCfg,
    /// Second-stage recovery sessions, red-base auto-apply and denied-write cards (`[recovery]
    /// second_stage` in `daemon.toml`, task 1713). Off until the owner approves decision 1660.
    pub second_stage: bool,
    /// `[llm] move_after` in `daemon.toml` (task 1645): a session waiting at a held account
    /// for this long is moved to another account that is accepting; when the provider gave no
    /// reset time, after 5 minutes at most. `None` (the default, decision 4334): at once,
    /// unless the known reset is under 5 minutes away, and after 2 minutes on an outage.
    pub move_after_ms: Option<u64>,
    /// Where Add Project looks for repositories (`[onboarding] roots` in `daemon.toml`).
    pub onboarding: OnboardingCfg,
    /// Where `store.db` lives when it is not in the data directory (`[store] dir` in
    /// `daemon.toml`, #2936). `None`: the data directory.
    pub store_dir: Option<PathBuf>,
    /// The New Project session (`[newproject]` in `daemon.toml`, task 2113).
    pub newproject: NewProjectCfg,
    /// The commit of the runtime this process is (set when started from
    /// `runtimes/<sha>/`); `None` when run from a build directory.
    pub runtime_sha: Option<String>,
    /// The arguments to start again with when taking over, port included.
    pub exec_args: Vec<String>,
    /// How long a start must live to be called healthy (and not a crash).
    pub healthy_after: Duration,
    /// Where the stage and exit-script numbers of ad-hoc tasks start (above the planned
    /// stages). Read from the test config key `adhoc_exit_start`; default 40.
    pub adhoc_exit_start: u32,
    /// How often the detector cycle runs (Part 14: daily).
    pub introspect_interval: Duration,
    /// How often the daemon looks at what is due among the recurring jobs.
    pub schedule_tick: Duration,
}

/// `[lan]` in `daemon.toml`. Loopback stays the default: nothing listens beyond it unless
/// `enabled = true` (or `masond --lan`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanCfg {
    pub enabled: bool,
    /// 0 asks the OS for a free port.
    pub port: u16,
    /// Extra names or addresses a phone may reach the daemon at (a Tailscale name, say). They go
    /// in the pairing URL after `<host>.local`; they do not change who may connect.
    pub hosts: Vec<String>,
    /// The addresses to listen on, one listener each. Default `0.0.0.0`, as before.
    pub bind: Vec<std::net::IpAddr>,
}

impl Default for LanCfg {
    fn default() -> Self {
        LanCfg {
            enabled: false,
            port: crate::lan::DEFAULT_LAN_PORT,
            hosts: Vec::new(),
            bind: vec![std::net::IpAddr::from([0, 0, 0, 0])],
        }
    }
}

/// Read the `[lan]` table. Any bad value is an error that names the file and the setting.
pub fn parse_lan(text: &str) -> Result<LanCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut lan = LanCfg::default();
    let Some(item) = doc.get("lan") else {
        return Ok(lan);
    };
    let table = item
        .as_table_like()
        .ok_or("daemon.toml: `lan` must be a table: [lan]")?;
    for (name, v) in table.iter() {
        match name {
            "enabled" => {
                lan.enabled = v
                    .as_bool()
                    .ok_or("daemon.toml: lan.enabled must be true or false")?
            }
            "port" => {
                lan.port = v
                    .as_integer()
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or("daemon.toml: lan.port must be a whole number from 0 to 65535")?
            }
            "hosts" => {
                let bad = "daemon.toml: lan.hosts must be a list of host names or addresses, e.g. [\"mac.tailnet.ts.net\", \"100.64.0.1\"]";
                let arr = v.as_array().ok_or(bad)?;
                lan.hosts.clear();
                for e in arr.iter() {
                    let h = e.as_str().ok_or(bad)?;
                    let ok = !h.is_empty()
                        && h.len() <= 253
                        && h.chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
                    if !ok {
                        return Err(format!(
                            "daemon.toml: lan.hosts entry {h:?} is not a host name or IPv4 address (letters, digits, `.` and `-` only)"
                        ));
                    }
                    if !lan.hosts.iter().any(|x| x == h) {
                        lan.hosts.push(h.to_string());
                    }
                }
            }
            "bind" => {
                let bad = "daemon.toml: lan.bind must be a non-empty list of IP addresses, e.g. [\"0.0.0.0\"]";
                let arr = v.as_array().ok_or(bad)?;
                let mut out: Vec<std::net::IpAddr> = Vec::new();
                for e in arr.iter() {
                    let a: std::net::IpAddr =
                        e.as_str().and_then(|t| t.parse().ok()).ok_or_else(|| {
                            format!("daemon.toml: lan.bind entry {e} is not an IP address")
                        })?;
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
                if out.is_empty() {
                    return Err(bad.into());
                }
                lan.bind = out;
            }
            other => return Err(format!("daemon.toml: unknown setting lan.{other}")),
        }
    }
    Ok(lan)
}

pub fn load_lan(config_dir: &std::path::Path) -> Result<LanCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_lan(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LanCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

// ---- telemetry: OpenTelemetry export (s1417) ----------------------------------------------------

/// `[telemetry]` in `daemon.toml`. Nothing is exported, and no agent session is told to export,
/// unless `otlp_endpoint` is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelemetryCfg {
    pub otlp_endpoint: Option<OtlpEndpoint>,
    /// How often the exporter reads the event log. Not a setting; tests shorten it.
    pub every: Duration,
}

impl Default for TelemetryCfg {
    fn default() -> Self {
        TelemetryCfg {
            otlp_endpoint: None,
            every: Duration::from_secs(1),
        }
    }
}

/// An OTLP/HTTP collector's base URL, taken apart. `/v1/traces` and `/v1/metrics` go after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtlpEndpoint {
    /// The URL as agent sessions are given it, without a trailing `/`.
    pub url: String,
    /// A host name or address; an IPv6 address without its brackets.
    pub host: String,
    pub port: u16,
    /// The path before `/v1/…`: empty, or starting with `/` and not ending with one.
    pub path: String,
}

impl OtlpEndpoint {
    pub fn parse(url: &str) -> Result<OtlpEndpoint, String> {
        let rest = url
            .strip_prefix("http://")
            .ok_or("must start with http:// (https is not supported; use a local collector)")?;
        if rest.contains(['?', '#', '@']) {
            return Err("takes no user, query or fragment".into());
        }
        if !rest.chars().all(|c| c.is_ascii_graphic()) {
            return Err("has a space or a character that is not ASCII".into());
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.strip_prefix('[') {
            Some(v6) => {
                let (host, after) = v6.split_once(']').ok_or("has a `[` without a `]`")?;
                host.parse::<std::net::Ipv6Addr>()
                    .map_err(|_| format!("has a bad IPv6 address {host:?}"))?;
                let port = match after {
                    "" => None,
                    p => Some(p.strip_prefix(':').ok_or("has text after `]`")?),
                };
                (host, port)
            }
            None => {
                let (host, port) = match authority.split_once(':') {
                    Some((h, p)) => (h, Some(p)),
                    None => (authority, None),
                };
                let ok = !host.is_empty()
                    && host.len() <= 253
                    && host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
                if !ok {
                    return Err(format!("has a bad host {host:?}"));
                }
                (host, port)
            }
        };
        let port = match port {
            None => 80,
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("has a bad port {p:?}"))?,
        };
        Ok(OtlpEndpoint {
            url: url.trim_end_matches('/').to_string(),
            host: host.to_string(),
            port,
            path: path.trim_end_matches('/').to_string(),
        })
    }
}

/// Read the `[telemetry]` table. Any bad value is an error that names the file and the setting.
pub fn parse_telemetry(text: &str) -> Result<TelemetryCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut out = TelemetryCfg::default();
    let Some(item) = doc.get("telemetry") else {
        return Ok(out);
    };
    let table = item
        .as_table_like()
        .ok_or("daemon.toml: `telemetry` must be a table: [telemetry]")?;
    for (name, v) in table.iter() {
        match name {
            "otlp_endpoint" => {
                let url = v.as_str().ok_or(
                    "daemon.toml: telemetry.otlp_endpoint must be a URL in quotes, e.g. \"http://127.0.0.1:4318\"",
                )?;
                out.otlp_endpoint =
                    Some(OtlpEndpoint::parse(url).map_err(|e| {
                        format!("daemon.toml: telemetry.otlp_endpoint {url:?} {e}")
                    })?);
            }
            other => return Err(format!("daemon.toml: unknown setting telemetry.{other}")),
        }
    }
    Ok(out)
}

/// `[llm] policy = "fiscal-restraint" | "speed"` of `daemon.toml`; absent: `fiscal-restraint`.
/// The old name `spending` reads as fiscal restraint (task 2187).
pub fn parse_llm_policy(text: &str) -> Result<crate::proxy::Policy, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(item) = doc.get("llm") else {
        return Ok(Default::default());
    };
    let t = item
        .as_table_like()
        .ok_or("daemon.toml: `llm` must be a table: [llm]")?;
    let mut out = Default::default();
    for (k, v) in t.iter() {
        match k {
            "policy" => {
                out = v
                    .as_str()
                    .and_then(crate::proxy::Policy::parse)
                    .ok_or("daemon.toml: llm.policy must be \"fiscal-restraint\" or \"speed\"")?
            }
            // Read by `parse_move_after`.
            "move_after" => {}
            // Read by `parse_llm_routing`.
            "routing" => {}
            other => return Err(format!("daemon.toml: unknown setting llm.{other}")),
        }
    }
    Ok(out)
}

/// `[llm] routing = "preferred-always" | "preferred-normally" | "preferred" | "balanced"` of
/// `daemon.toml`; absent: `preferred-always` (task 2192).
pub fn parse_llm_routing(text: &str) -> Result<crate::proxy::Routing, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(item) = doc.get("llm") else {
        return Ok(Default::default());
    };
    let t = item
        .as_table_like()
        .ok_or("daemon.toml: `llm` must be a table: [llm]")?;
    match t.get("routing") {
        None => Ok(Default::default()),
        Some(v) => v.as_str().and_then(crate::proxy::Routing::parse).ok_or_else(|| {
            "daemon.toml: llm.routing must be \"preferred-always\", \"preferred-normally\", \"preferred\" or \"balanced\"".to_string()
        }),
    }
}

pub fn load_llm_routing(config_dir: &std::path::Path) -> Result<crate::proxy::Routing, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_llm_routing(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

pub fn load_llm_policy(config_dir: &std::path::Path) -> Result<crate::proxy::Policy, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_llm_policy(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

pub fn load_telemetry(config_dir: &std::path::Path) -> Result<TelemetryCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_telemetry(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TelemetryCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

// ---- nodes: running work on other Macs (docs/multi-machine-nodes-plan.md) ---------------------

/// `[node]` in `daemon.toml`: the whole local configuration of a node. Off unless `serve = true`.
/// The owner's on/off switch is not here: it is `node.toml`, changed live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeCfg {
    pub serve: bool,
    /// 0 asks the OS for a free port.
    pub port: u16,
    /// The addresses to listen on, one listener each.
    pub bind: Vec<std::net::IpAddr>,
    /// The node protocol this node speaks. Not a setting: a test says another to see what a
    /// coordinator does with a node it cannot work with.
    pub proto: u32,
}

impl Default for NodeCfg {
    fn default() -> Self {
        NodeCfg {
            serve: false,
            port: crate::node_serve::DEFAULT_NODE_PORT,
            bind: vec![std::net::IpAddr::from([0, 0, 0, 0])],
            proto: crate::node_serve::NODE_PROTO,
        }
    }
}

/// Read the `[node]` table. Any bad value is an error that names the file and the setting.
pub fn parse_node(text: &str) -> Result<NodeCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut node = NodeCfg::default();
    let Some(item) = doc.get("node") else {
        return Ok(node);
    };
    let table = item
        .as_table_like()
        .ok_or("daemon.toml: `node` must be a table: [node]")?;
    for (name, v) in table.iter() {
        match name {
            "serve" => {
                node.serve = v
                    .as_bool()
                    .ok_or("daemon.toml: node.serve must be true or false")?
            }
            "port" => {
                node.port = v
                    .as_integer()
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or("daemon.toml: node.port must be a whole number from 0 to 65535")?
            }
            "bind" => {
                let bad = "daemon.toml: node.bind must be a non-empty list of IP addresses, e.g. [\"0.0.0.0\"]";
                let arr = v.as_array().ok_or(bad)?;
                let mut out: Vec<std::net::IpAddr> = Vec::new();
                for e in arr.iter() {
                    let a: std::net::IpAddr =
                        e.as_str().and_then(|t| t.parse().ok()).ok_or_else(|| {
                            format!("daemon.toml: node.bind entry {e} is not an IP address")
                        })?;
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
                if out.is_empty() {
                    return Err(bad.into());
                }
                node.bind = out;
            }
            other => return Err(format!("daemon.toml: unknown setting node.{other}")),
        }
    }
    Ok(node)
}

pub fn load_node(config_dir: &std::path::Path) -> Result<NodeCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_node(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NodeCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// What a node does with running jobs when the owner turns the switch off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnSwitchOff {
    /// Let them finish (the default); no new job starts.
    Drain,
    /// Kill them; the coordinator places them again.
    Cancel,
}

impl OnSwitchOff {
    pub fn name(self) -> &'static str {
        match self {
            OnSwitchOff::Drain => "drain",
            OnSwitchOff::Cancel => "cancel",
        }
    }
}

/// The tunables of a node, set on the coordinator and sent to the node with every status poll.
/// A node that has heard nothing uses [`NodeSettings::default`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeSettings {
    pub max_jobs: u32,
    /// The node takes no job while other work uses more of its CPU than this.
    pub max_other_cpu_pct: u32,
    /// Free space the volumes of the data folder and the build cache must keep.
    pub min_disk_free_gb: u64,
    /// Free space the other volumes a job writes to (home, cargo home, temporary folder) must
    /// keep. Lower: a node's internal disk holds little that grows.
    pub min_other_disk_free_gb: u64,
    pub on_switch_off: OnSwitchOff,
    /// A job whose coordinator has not asked after it for this long is cancelled.
    pub lease_s: u64,
    /// 0: the node's own thermal defaults.
    pub max_die_c: u32,
    /// The node takes no job while more swap than this (GB) is in use. 0: not checked.
    pub max_swap_used_gb: u64,
}

impl Default for NodeSettings {
    fn default() -> Self {
        NodeSettings {
            max_jobs: 2,
            max_other_cpu_pct: 50,
            min_disk_free_gb: 50,
            min_other_disk_free_gb: 10,
            on_switch_off: OnSwitchOff::Drain,
            lease_s: 300,
            max_die_c: 0,
            max_swap_used_gb: 4,
        }
    }
}

/// Some of a node's settings: `[nodes.default]` or `[nodes.<name>]`, laid over the built-ins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    pub max_jobs: Option<u32>,
    pub max_other_cpu_pct: Option<u32>,
    pub min_disk_free_gb: Option<u64>,
    pub min_other_disk_free_gb: Option<u64>,
    pub on_switch_off: Option<OnSwitchOff>,
    pub lease_s: Option<u64>,
    pub max_die_c: Option<u32>,
    pub max_swap_used_gb: Option<u64>,
}

impl SettingsPatch {
    /// One setting, checked: `what` names it in the error ("nodes.default.max_jobs").
    pub fn set(&mut self, key: &str, v: &toml_edit::Item, what: &str) -> Result<(), String> {
        let int = |lo: i64, hi: i64| -> Result<i64, String> {
            v.as_integer()
                .filter(|n| (lo..=hi).contains(n))
                .ok_or_else(|| {
                    format!("daemon.toml: {what} must be a whole number from {lo} to {hi}")
                })
        };
        match key {
            "max_jobs" => self.max_jobs = Some(int(1, 64)? as u32),
            "max_other_cpu_pct" => self.max_other_cpu_pct = Some(int(1, 100)? as u32),
            "min_disk_free_gb" => self.min_disk_free_gb = Some(int(0, 100_000)? as u64),
            "min_other_disk_free_gb" => self.min_other_disk_free_gb = Some(int(0, 100_000)? as u64),
            "lease_s" => self.lease_s = Some(int(10, 3600)? as u64),
            "max_swap_used_gb" => self.max_swap_used_gb = Some(int(0, 100_000)? as u64),
            "max_die_c" => {
                let n = int(0, 110)?;
                if n != 0 && n < 50 {
                    return Err(format!(
                        "daemon.toml: {what} must be 0 (the node's own default) or from 50 to 110"
                    ));
                }
                self.max_die_c = Some(n as u32)
            }
            "on_switch_off" => {
                self.on_switch_off = Some(match v.as_str() {
                    Some("drain") => OnSwitchOff::Drain,
                    Some("cancel") => OnSwitchOff::Cancel,
                    _ => {
                        return Err(format!(
                            "daemon.toml: {what} must be \"drain\" or \"cancel\""
                        ))
                    }
                })
            }
            other => {
                let (table, _) = what.rsplit_once('.').unwrap_or((what, ""));
                return Err(format!("daemon.toml: unknown setting {table}.{other}"));
            }
        }
        Ok(())
    }

    pub fn apply(&self, s: &mut NodeSettings) {
        if let Some(v) = self.max_jobs {
            s.max_jobs = v;
        }
        if let Some(v) = self.max_other_cpu_pct {
            s.max_other_cpu_pct = v;
        }
        if let Some(v) = self.min_disk_free_gb {
            s.min_disk_free_gb = v;
        }
        if let Some(v) = self.min_other_disk_free_gb {
            s.min_other_disk_free_gb = v;
        }
        if let Some(v) = self.on_switch_off {
            s.on_switch_off = v;
        }
        if let Some(v) = self.lease_s {
            s.lease_s = v;
        }
        if let Some(v) = self.max_die_c {
            s.max_die_c = v;
        }
        if let Some(v) = self.max_swap_used_gb {
            s.max_swap_used_gb = v;
        }
    }
}

impl NodeSettings {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "max_jobs": self.max_jobs,
            "max_other_cpu_pct": self.max_other_cpu_pct,
            "min_disk_free_gb": self.min_disk_free_gb,
            "min_other_disk_free_gb": self.min_other_disk_free_gb,
            "on_switch_off": self.on_switch_off.name(),
            "lease_s": self.lease_s,
            "max_die_c": self.max_die_c,
            "max_swap_used_gb": self.max_swap_used_gb,
        })
    }

    /// Settings as a coordinator sent them. A missing key keeps the built-in value; a key of the
    /// wrong kind or out of range is an error that names it.
    pub fn from_json(v: &serde_json::Value) -> Result<NodeSettings, String> {
        let mut patch = SettingsPatch::default();
        let Some(o) = v.as_object() else {
            return Err("the settings must be a JSON object".into());
        };
        for (k, x) in o {
            let item = match x {
                serde_json::Value::String(t) => toml_edit::value(t.as_str()),
                serde_json::Value::Number(n) if n.is_i64() || n.is_u64() => {
                    toml_edit::value(i64::try_from(n.as_u64().unwrap_or(0)).unwrap_or(i64::MAX))
                }
                _ => return Err(format!("setting {k} has the wrong kind of value")),
            };
            patch
                .set(k, &item, &format!("settings.{k}"))
                .map_err(|e| e.trim_start_matches("daemon.toml: ").to_string())?;
        }
        let mut s = NodeSettings::default();
        patch.apply(&mut s);
        Ok(s)
    }

    /// What applies when several coordinators have sent settings: the strictest of each. Fewer
    /// jobs, less CPU the node's own work may leave to others, more disk kept free, the shorter
    /// lease, the lower die limit (0 means "no opinion"), and `cancel` if any coordinator wants it.
    pub fn strictest(all: &[NodeSettings]) -> NodeSettings {
        let mut it = all.iter();
        let Some(first) = it.next() else {
            return NodeSettings::default();
        };
        it.fold(*first, |a, b| NodeSettings {
            max_jobs: a.max_jobs.min(b.max_jobs),
            max_other_cpu_pct: a.max_other_cpu_pct.min(b.max_other_cpu_pct),
            min_disk_free_gb: a.min_disk_free_gb.max(b.min_disk_free_gb),
            min_other_disk_free_gb: a.min_other_disk_free_gb.max(b.min_other_disk_free_gb),
            on_switch_off: if a.on_switch_off == OnSwitchOff::Cancel
                || b.on_switch_off == OnSwitchOff::Cancel
            {
                OnSwitchOff::Cancel
            } else {
                OnSwitchOff::Drain
            },
            lease_s: a.lease_s.min(b.lease_s),
            max_die_c: match (a.max_die_c, b.max_die_c) {
                (0, x) | (x, 0) => x,
                (x, y) => x.min(y),
            },
            // 0 means "not checked": no opinion.
            max_swap_used_gb: match (a.max_swap_used_gb, b.max_swap_used_gb) {
                (0, x) | (x, 0) => x,
                (x, y) => x.min(y),
            },
        })
    }
}

/// Which off-machine target is tried first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefer {
    Nodes,
    Github,
}

/// `[nodes.<name>.llm]`: a model server hosted on a node (task 1636). The same table is read on
/// the coordinator (to resolve a `node = "<name>"` account and to size the node's build capacity)
/// and on the node (to report the server's state in its status), so write it in both files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmCfg {
    pub server: crate::providers::ServerKind,
    pub port: u16,
    pub model: String,
    /// Memory the loaded model takes, in GB (a display, and what the owner budgets with).
    pub memory_gb: u32,
    /// The node's `max_jobs` while a session runs on the model; `None`: unchanged.
    pub jobs_while_loaded: Option<u32>,
}

impl LlmCfg {
    fn parse(t: &dyn toml_edit::TableLike, node: &str) -> Result<LlmCfg, String> {
        let what = |k: &str| format!("nodes.{node}.llm.{k}");
        let mut server = None;
        let mut port = None;
        let mut model = None;
        let mut memory_gb = 0u32;
        let mut jobs_while_loaded = None;
        for (k, v) in t.iter() {
            let int = |lo: i64, hi: i64| {
                v.as_integer()
                    .filter(|n| (lo..=hi).contains(n))
                    .ok_or_else(|| {
                        format!(
                            "daemon.toml: {} must be a whole number from {lo} to {hi}",
                            what(k)
                        )
                    })
            };
            match k {
                "server" => {
                    server = Some(
                        v.as_str()
                            .and_then(|s| {
                                crate::providers::ServerKind::parse(s)
                                    .filter(|k| *k != crate::providers::ServerKind::OpenAi)
                            })
                            .ok_or_else(|| {
                                format!(
                                    "daemon.toml: {} must be \"ollama\", \"llamacpp\" or \"mlx\"",
                                    what(k)
                                )
                            })?,
                    )
                }
                "port" => port = Some(int(1, 65535)? as u16),
                "model" => {
                    model = Some(
                        v.as_str()
                            .filter(|m| !m.trim().is_empty())
                            .ok_or_else(|| {
                                format!("daemon.toml: {} must be a model name", what(k))
                            })?
                            .to_string(),
                    )
                }
                "memory_gb" => memory_gb = int(0, 100_000)? as u32,
                "jobs_while_loaded" => jobs_while_loaded = Some(int(1, 64)? as u32),
                other => {
                    return Err(format!(
                        "daemon.toml: unknown setting nodes.{node}.llm.{other}"
                    ))
                }
            }
        }
        let need = |k: &str| format!("daemon.toml: {} is required", what(k));
        Ok(LlmCfg {
            server: server.ok_or_else(|| need("server"))?,
            port: port.ok_or_else(|| need("port"))?,
            model: model.ok_or_else(|| need("model"))?,
            memory_gb,
            jobs_while_loaded,
        })
    }

    /// What the node reports of its server: the configuration and what the probe found.
    pub fn status_json(
        &self,
        state: Result<(), String>,
        loaded: Option<Vec<String>>,
    ) -> serde_json::Value {
        serde_json::json!({
            "server": self.server.name(), "port": self.port, "model": self.model,
            "memory_gb": self.memory_gb, "jobs_while_loaded": self.jobs_while_loaded,
            "up": state.is_ok(), "state": match &state { Ok(()) => "up".to_string(), Err(e) => e.clone() },
            "loaded": loaded,
        })
    }
}

/// `[nodes]` in `daemon.toml`: the coordinator's side. Read live (`load_nodes`), so a change
/// needs no restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodesCfg {
    pub enabled: bool,
    pub prefer: Prefer,
    /// `host:port` of nodes mDNS cannot see.
    pub static_hosts: Vec<String>,
    pub status_every_s: u64,
    /// Failed polls in a row after which a node counts as gone.
    pub lost_after_polls: u32,
    /// Only these projects may use nodes; `None`: every project.
    pub projects: Option<Vec<String>>,
    pub exclude: Vec<String>,
    /// Send each paired node the runtime this coordinator runs, cross-built and signed for the
    /// node's architecture, when the node is on another (`push_runtime`, default true; §3.14).
    /// It does nothing without a `sign_identity` in `update.toml`.
    pub push_runtime: bool,
    pub default: SettingsPatch,
    pub per_node: std::collections::BTreeMap<String, SettingsPatch>,
    /// `[nodes.<name>.llm]`: the model server a node hosts.
    pub llm: std::collections::BTreeMap<String, LlmCfg>,
    /// `reconnect = "<command>"` of `[nodes.<name>]`: run by the daemon, as the owner, when that
    /// node is lost. It comes only from the owner's own `daemon.toml`.
    pub reconnect: std::collections::BTreeMap<String, String>,
    /// `coordinator_only = true`: this Mac only coordinates. No check, suite, landing run, debt
    /// or build runs on it: each goes to a node or to GitHub and, when neither can take it, waits
    /// there. It holds whatever the project's `[remote_runs]` mode, fallback or a task's pin say,
    /// and no local `compile`, `test-suite` or `test-small` slot is taken for such a run.
    /// Develop and review agents also get shims that refuse local builds and tests (`agentshim`).
    pub coordinator_only: bool,
    /// `slower_max = 1.5` (stored as a percentage, 150): a run goes to a node only when the
    /// node's median run time is at most this many times what GitHub would take (its median
    /// plus the wait for a runner). 0 turns the comparison off (#2029).
    pub slower_max_pct: u32,
    /// `red_window = 8`: a node is left out for a suite when this many of its latest first runs
    /// of it were all red, and no host is judged on fewer. 0 leaves no node out (#3877).
    pub red_window: usize,
    /// `red_share = 0.5` (stored as a percentage, 50): and another usable host was red on at
    /// most this share of its own latest `red_window` first runs.
    pub red_share_pct: u32,
    /// `red_retry = 21600`: a node left out is tried with one run this many seconds after its
    /// last first run (or after a green of the suite there).
    pub red_retry_s: u64,
    /// `stale_hold_grace = 180`: how long a holder of a node unit has no job on the node before
    /// its unit is released (#2523, #3887).
    pub stale_hold_grace_s: u64,
    /// `queued_move_after = 120`: a run queued on GitHub that no runner has picked up for this
    /// long moves to a node that has room for it (#2523). 0 turns the move off.
    pub queued_move_after_s: u64,
    /// `[order] node_prefer_pct = 25`: an agent's `run_check` goes to a node when the node's
    /// expected finish is within this many percent of GitHub's (#3127).
    pub node_prefer_pct: u32,
    /// `[order] landing_lookahead_s`: a task whose test step should end within this many
    /// seconds reserves the runner units its landing is expected to need (#3142).
    pub landing_lookahead_s: u64,
    /// `[order] release_lookahead_s`: the same for a release.
    pub release_lookahead_s: u64,
    /// `[order] reserve_max_units`: the most units the dynamic reserve holds. 0 (the default)
    /// keeps the static `[remote_runs] landing_units`.
    pub reserve_max_units: u32,
    /// `home_wait = 300`: how long a step's home node may stay full before the step moves its
    /// home (to another node, else GitHub) for the rest of the step (#3155).
    pub home_wait_s: u64,
}

/// The default of [`NodesCfg::node_prefer_pct`].
pub const NODE_PREFER_PCT: u32 = 25;

/// The defaults of [`NodesCfg::stale_hold_grace_s`] and [`NodesCfg::queued_move_after_s`].
pub const STALE_HOLD_GRACE_S: u64 = 180;
pub const QUEUED_MOVE_AFTER_S: u64 = 120;
/// The default of [`NodesCfg::home_wait_s`].
pub const HOME_WAIT_S: u64 = 300;

/// The defaults of [`NodesCfg::red_window`], [`NodesCfg::red_share_pct`] and
/// [`NodesCfg::red_retry_s`].
pub const RED_WINDOW: usize = 8;
pub const RED_SHARE_PCT: u32 = 50;
pub const RED_RETRY_S: u64 = 6 * 3600;

/// The default of [`NodesCfg::slower_max_pct`].
pub const SLOWER_MAX_PCT: u32 = 150;

impl Default for NodesCfg {
    fn default() -> Self {
        NodesCfg {
            enabled: false,
            prefer: Prefer::Nodes,
            static_hosts: Vec::new(),
            status_every_s: 5,
            lost_after_polls: 6,
            projects: None,
            exclude: Vec::new(),
            push_runtime: true,
            default: SettingsPatch::default(),
            per_node: std::collections::BTreeMap::new(),
            llm: std::collections::BTreeMap::new(),
            reconnect: std::collections::BTreeMap::new(),
            coordinator_only: false,
            slower_max_pct: SLOWER_MAX_PCT,
            red_window: RED_WINDOW,
            red_share_pct: RED_SHARE_PCT,
            red_retry_s: RED_RETRY_S,
            stale_hold_grace_s: STALE_HOLD_GRACE_S,
            queued_move_after_s: QUEUED_MOVE_AFTER_S,
            node_prefer_pct: NODE_PREFER_PCT,
            landing_lookahead_s: 600,
            release_lookahead_s: 600,
            reserve_max_units: 0,
            home_wait_s: HOME_WAIT_S,
        }
    }
}

impl NodesCfg {
    /// The settings sent to `name` when a model session does (`in_use`) or does not use the
    /// model that node hosts: while it does, `max_jobs` is at most `jobs_while_loaded`.
    pub fn settings_in_use(&self, name: &str, in_use: bool) -> NodeSettings {
        let mut s = self.settings_for(name);
        if let Some(j) = in_use
            .then(|| self.llm.get(name).and_then(|l| l.jobs_while_loaded))
            .flatten()
        {
            s.max_jobs = s.max_jobs.min(j);
        }
        s
    }

    /// The model section for the node this machine is: its own host name, else the only one.
    pub fn llm_for_self(&self, hostname: &str) -> Option<(&str, &LlmCfg)> {
        let norm = |s: &str| s.trim().trim_end_matches(".local").to_ascii_lowercase();
        self.llm
            .iter()
            .find(|(n, _)| norm(n) == norm(hostname))
            .or_else(|| {
                (self.llm.len() == 1)
                    .then(|| self.llm.iter().next())
                    .flatten()
            })
            .map(|(n, l)| (n.as_str(), l))
    }

    /// The settings sent to the node called `name`: the built-ins, then `[nodes.default]`, then
    /// `[nodes.<name>]`.
    pub fn settings_for(&self, name: &str) -> NodeSettings {
        let mut s = NodeSettings::default();
        self.default.apply(&mut s);
        if let Some(p) = self.per_node.get(name) {
            p.apply(&mut s);
        }
        s
    }

    /// May `project` use nodes?
    pub fn allows(&self, project: &str) -> bool {
        self.projects
            .as_ref()
            .is_none_or(|p| p.iter().any(|x| x == project))
            && !self.exclude.iter().any(|x| x == project)
    }
}

/// A `host:port` that is a host name or address and a port.
pub fn valid_host_port(h: &str) -> bool {
    let Some((host, port)) = h.rsplit_once(':') else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Read the `[nodes]` tables. Any bad value is an error that names the file and the setting.
pub fn parse_nodes(text: &str) -> Result<NodesCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut cfg = NodesCfg::default();
    if let Some(o) = doc.get("order") {
        let t = o
            .as_table_like()
            .ok_or("daemon.toml: `order` must be a table: [order]")?;
        if let Some(v) = t.get("node_prefer_pct") {
            cfg.node_prefer_pct =
                v.as_integer().filter(|n| (0..=1000).contains(n)).ok_or(
                    "daemon.toml: order.node_prefer_pct must be a whole number from 0 to 1000",
                )? as u32;
        }
        for (key, slot) in [
            ("landing_lookahead_s", &mut cfg.landing_lookahead_s),
            ("release_lookahead_s", &mut cfg.release_lookahead_s),
        ] {
            if let Some(v) = t.get(key) {
                *slot = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    format!("daemon.toml: order.{key} must be a whole number of seconds")
                })? as u64;
            }
        }
        if let Some(v) = t.get("reserve_max_units") {
            cfg.reserve_max_units = v.as_integer().filter(|n| (0..=1000).contains(n)).ok_or(
                "daemon.toml: order.reserve_max_units must be a whole number from 0 to 1000",
            )? as u32;
        }
    }
    let Some(item) = doc.get("nodes") else {
        return Ok(cfg);
    };
    let table = item
        .as_table_like()
        .ok_or("daemon.toml: `nodes` must be a table: [nodes]")?;
    let names = |v: &toml_edit::Item, what: &str| -> Result<Vec<String>, String> {
        let bad = format!("daemon.toml: {what} must be a list of project names");
        let arr = v.as_array().ok_or(bad.clone())?;
        arr.iter()
            .map(|e| e.as_str().map(String::from).ok_or(bad.clone()))
            .collect()
    };
    for (name, v) in table.iter() {
        match name {
            "enabled" => {
                cfg.enabled = v
                    .as_bool()
                    .ok_or("daemon.toml: nodes.enabled must be true or false")?
            }
            "prefer" => {
                cfg.prefer = match v.as_str() {
                    Some("nodes") => Prefer::Nodes,
                    Some("github") => Prefer::Github,
                    _ => {
                        return Err(
                            "daemon.toml: nodes.prefer must be \"nodes\" or \"github\"".into()
                        )
                    }
                }
            }
            "static" => {
                let bad = "daemon.toml: nodes.static must be a list of host:port, e.g. [\"studio.local:7425\"]";
                let arr = v.as_array().ok_or(bad)?;
                for e in arr.iter() {
                    let h = e.as_str().filter(|h| valid_host_port(h)).ok_or_else(|| {
                        format!("daemon.toml: nodes.static entry {e} is not a host:port")
                    })?;
                    if !cfg.static_hosts.iter().any(|x| x == h) {
                        cfg.static_hosts.push(h.to_string());
                    }
                }
            }
            "status_every_s" => {
                cfg.status_every_s = v.as_integer().filter(|n| (1..=3600).contains(n)).ok_or(
                    "daemon.toml: nodes.status_every_s must be a whole number from 1 to 3600",
                )? as u64
            }
            "lost_after_polls" => {
                cfg.lost_after_polls = v.as_integer().filter(|n| (1..=1000).contains(n)).ok_or(
                    "daemon.toml: nodes.lost_after_polls must be a whole number from 1 to 1000",
                )? as u32
            }
            "projects" => cfg.projects = Some(names(v, "nodes.projects")?),
            "exclude" => cfg.exclude = names(v, "nodes.exclude")?,
            "push_runtime" => {
                cfg.push_runtime = v
                    .as_bool()
                    .ok_or("daemon.toml: nodes.push_runtime must be true or false")?
            }
            "slower_max" => {
                let bad = "daemon.toml: nodes.slower_max must be a number from 0 to 1000 (0: do not compare run times)";
                let x = v
                    .as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64))
                    .filter(|x| (0.0..=1000.0).contains(x))
                    .ok_or(bad)?;
                cfg.slower_max_pct = (x * 100.0).round() as u32;
            }
            "red_window" => {
                cfg.red_window = v
                    .as_integer()
                    .filter(|n| (0..=mason_store::FIRST_RUNS_KEPT).contains(n))
                    .ok_or("daemon.toml: nodes.red_window must be a whole number from 0 to 50 (0: leave no node out)")?
                    as usize
            }
            "red_share" => {
                let x = v
                    .as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64))
                    .filter(|x| (0.0..=1.0).contains(x))
                    .ok_or("daemon.toml: nodes.red_share must be a number from 0 to 1")?;
                cfg.red_share_pct = (x * 100.0).round() as u32;
            }
            "red_retry" => {
                cfg.red_retry_s = v.as_integer().filter(|n| (0..=2_592_000).contains(n)).ok_or(
                    "daemon.toml: nodes.red_retry must be a whole number of seconds from 0 to 2592000",
                )? as u64
            }
            "stale_hold_grace" => {
                cfg.stale_hold_grace_s = v.as_integer().filter(|n| (0..=86_400).contains(n)).ok_or(
                    "daemon.toml: nodes.stale_hold_grace must be a whole number of seconds from 0 to 86400",
                )? as u64
            }
            "queued_move_after" => {
                cfg.queued_move_after_s = v.as_integer().filter(|n| (0..=86_400).contains(n)).ok_or(
                    "daemon.toml: nodes.queued_move_after must be a whole number of seconds from 0 to 86400 (0: never move a queued run)",
                )? as u64
            }
            "home_wait" => {
                cfg.home_wait_s = v.as_integer().filter(|n| (0..=86_400).contains(n)).ok_or(
                    "daemon.toml: nodes.home_wait must be a whole number of seconds from 0 to 86400",
                )? as u64
            }
            "coordinator_only" => {
                cfg.coordinator_only = v
                    .as_bool()
                    .ok_or("daemon.toml: nodes.coordinator_only must be true or false")?
            }
            sub => {
                let t = v.as_table_like().ok_or_else(|| {
                    format!("daemon.toml: unknown setting nodes.{sub}; a node's settings are a table: [nodes.{sub}]")
                })?;
                let mut patch = SettingsPatch::default();
                for (k, x) in t.iter() {
                    if k == "llm" && sub != "default" {
                        let lt = x.as_table_like().ok_or_else(|| {
                            format!(
                                "daemon.toml: nodes.{sub}.llm must be a table: [nodes.{sub}.llm]"
                            )
                        })?;
                        cfg.llm.insert(sub.to_string(), LlmCfg::parse(lt, sub)?);
                        continue;
                    }
                    if k == "reconnect" && sub != "default" {
                        let cmd = x.as_str().map(str::trim).filter(|c| !c.is_empty()).ok_or_else(|| {
                            format!("daemon.toml: nodes.{sub}.reconnect must be a command, not empty")
                        })?;
                        cfg.reconnect.insert(sub.to_string(), cmd.to_string());
                        continue;
                    }
                    patch.set(k, x, &format!("nodes.{sub}.{k}"))?;
                }
                if sub == "default" {
                    cfg.default = patch;
                } else {
                    cfg.per_node.insert(sub.to_string(), patch);
                }
            }
        }
    }
    Ok(cfg)
}

pub fn load_nodes(config_dir: &std::path::Path) -> Result<NodesCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_nodes(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NodesCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[targets]` in `daemon.toml`: where devices come from.
///
/// ```toml
/// [targets]
/// provider = "system"   # or "fake", which reads fake_file (tests)
/// fake_file = "/path/devices.json"
/// fake_log = "/path/calls.log"   # optional
/// poll_ms = 2000
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetsCfg {
    pub fake: bool,
    pub fake_file: Option<PathBuf>,
    pub fake_log: Option<PathBuf>,
    pub poll_ms: u64,
}

impl Default for TargetsCfg {
    fn default() -> Self {
        TargetsCfg {
            fake: false,
            fake_file: None,
            fake_log: None,
            poll_ms: 2000,
        }
    }
}

pub fn parse_targets(text: &str) -> Result<TargetsCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut t = TargetsCfg::default();
    let Some(item) = doc.get("targets") else {
        return Ok(t);
    };
    let table = item
        .as_table_like()
        .ok_or("daemon.toml: `targets` must be a table: [targets]")?;
    for (name, v) in table.iter() {
        let text = |what: &str| {
            v.as_str()
                .map(String::from)
                .ok_or_else(|| format!("daemon.toml: targets.{what} must be a string"))
        };
        match name {
            "provider" => match text("provider")?.as_str() {
                "system" => t.fake = false,
                "fake" => t.fake = true,
                other => {
                    return Err(format!(
                    "daemon.toml: targets.provider must be \"system\" or \"fake\", not \"{other}\""
                ))
                }
            },
            "fake_file" => t.fake_file = Some(PathBuf::from(text("fake_file")?)),
            "fake_log" => t.fake_log = Some(PathBuf::from(text("fake_log")?)),
            "poll_ms" => {
                t.poll_ms = v
                    .as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| *n >= 50)
                    .ok_or("daemon.toml: targets.poll_ms must be a whole number of at least 50")?
            }
            other => return Err(format!("daemon.toml: unknown setting targets.{other}")),
        }
    }
    if t.fake && t.fake_file.is_none() {
        return Err("daemon.toml: targets.provider = \"fake\" needs targets.fake_file".into());
    }
    Ok(t)
}

pub fn load_targets(config_dir: &std::path::Path) -> Result<TargetsCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_targets(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TargetsCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// The loopback port `masond` listens on when neither `--port` nor `[daemon] port`
/// says otherwise. Fixed, so a running monitor finds the daemon again after a
/// restart. (7421, first proposed, is assigned in /etc/services.)
pub const DEFAULT_PORT: u16 = 7423;

/// Which port to bind: `--port`, then `[daemon] port` in `daemon.toml`, then the
/// default. A demo keeps nothing and runs beside the real daemon, so it takes a
/// free port (0) unless told otherwise.
pub fn resolve_port(cli: Option<u16>, file: Option<u16>, demo: bool) -> u16 {
    cli.or(file).unwrap_or(if demo { 0 } else { DEFAULT_PORT })
}

/// `daemon.toml` in the config directory:
///
/// ```toml
/// [daemon]
/// port = 7423   # 0 asks the OS for a free port each start
/// ```
/// How long moved host directories are kept, in days, unless `daemon.toml` says otherwise.
pub const DEFAULT_RETENTION_DAYS: u64 = 90;

/// `retention_days` from `[daemon]` in `daemon.toml`, if set.
pub fn parse_retention_days(text: &str) -> Result<Option<u64>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("daemon").and_then(|d| d.get("retention_days")) {
        None => Ok(None),
        Some(v) => v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                "daemon.toml: daemon.retention_days must be a whole number of days (0 keeps them for ever)"
                    .to_string()
            }),
    }
}

/// `repay_after_h` and `max_repay_tasks` from `[debts]` in `daemon.toml` (#3141).
pub fn parse_debts(text: &str) -> Result<(Option<u64>, Option<usize>), String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("debts") else {
        return Ok((None, None));
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: debts must be a table")?;
    let (mut after, mut max) = (None, None);
    for (k, v) in t.iter() {
        let n = v.as_integer().and_then(|n| u64::try_from(n).ok());
        match k {
            "repay_after_h" => {
                after = Some(
                    n.ok_or("daemon.toml: debts.repay_after_h must be a whole number of hours")?,
                )
            }
            "max_repay_tasks" => {
                max = Some(
                    n.ok_or("daemon.toml: debts.max_repay_tasks must be a whole number")? as usize,
                )
            }
            "pay" => {
                parse_debt_pay(text)?;
            }
            // The budget's keys are read by `parse_debt_budget`.
            k if DEBT_BUDGET_KEYS.contains(&k) => {}
            other => return Err(format!("daemon.toml: unknown setting debts.{other}")),
        }
    }
    Ok((after, max))
}

/// How open debts are paid (`pay` in `[debts]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebtPay {
    /// Greens settle debts; no repay task is filed on a timer and no share is reserved.
    #[default]
    Settle,
    /// Repay tasks are filed for debts a day old, and a share of capacity is reserved for them.
    Repay,
}

/// `pay` from `[debts]` in `daemon.toml` (default `"settle"`).
pub fn parse_debt_pay(text: &str) -> Result<DebtPay, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("debts").and_then(|t| t.get("pay")) {
        None => Ok(DebtPay::Settle),
        Some(v) => match v.as_str() {
            Some("settle") => Ok(DebtPay::Settle),
            Some("repay") => Ok(DebtPay::Repay),
            _ => Err("daemon.toml: debts.pay must be \"settle\" or \"repay\"".to_string()),
        },
    }
}

pub fn load_debt_pay(config_dir: &std::path::Path) -> Result<DebtPay, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_debt_pay(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DebtPay::Settle),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// The keys of `[debts]` that make up the debt budget.
const DEBT_BUDGET_KEYS: [&str; 7] = [
    "min_share_day",
    "min_share_night",
    "night",
    "scale_at",
    "max_share",
    "busy_floor",
    "retry_backoff_h",
];

/// The share of capacity kept for debt work (#3301): `[debts]` in `daemon.toml`. Task work waits
/// when it would take more than the rest of a shared resource while debt work waits for it; an
/// idle queue lets debt work use every unit.
#[derive(Clone, Debug, PartialEq)]
pub struct DebtBudget {
    /// The base share by day (`min_share_day`, default 0.10).
    pub min_share_day: f64,
    /// The base share at night (`min_share_night`, default 0.40).
    pub min_share_night: f64,
    /// Night begins this many minutes after local midnight (`night = "23:00-06:00"`).
    pub night_start_min: u32,
    /// Night ends this many minutes after local midnight.
    pub night_end_min: u32,
    /// The open debts at which the share is the base share (`scale_at`, default 200): it grows
    /// linearly to twice the base at four times this many.
    pub scale_at: u64,
    /// The share never exceeds this (`max_share`, default 0.60).
    pub max_share: f64,
    /// While task work waits for more than is free, the share keeps this fraction of what it
    /// has grown to, and never less than the base share (`busy_floor`, default 0.5).
    pub busy_floor: f64,
    /// The first wait before a failed repay task is filed again, in hours (`retry_backoff_h`,
    /// default 6); it doubles with each attempt up to eight times this.
    pub retry_backoff_h: u64,
}

impl Default for DebtBudget {
    fn default() -> DebtBudget {
        DebtBudget {
            min_share_day: 0.10,
            min_share_night: 0.40,
            night_start_min: 23 * 60,
            night_end_min: 6 * 60,
            scale_at: 200,
            max_share: 0.60,
            busy_floor: 0.5,
            retry_backoff_h: 6,
        }
    }
}

/// `HH:MM-HH:MM` as minutes after midnight.
pub fn parse_night(text: &str) -> Result<(u32, u32), String> {
    let bad = || format!("daemon.toml: debts.night must look like \"23:00-06:00\", not {text:?}");
    let (a, b) = text.split_once('-').ok_or_else(bad)?;
    let clock = |t: &str| -> Option<u32> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60 && t.trim().len() == 5).then_some(h * 60 + m)
    };
    match (clock(a), clock(b)) {
        (Some(x), Some(y)) if x != y => Ok((x, y)),
        _ => Err(bad()),
    }
}

/// The debt budget from `[debts]` in `daemon.toml`; keys not set keep their defaults.
pub fn parse_debt_budget(text: &str) -> Result<DebtBudget, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut b = DebtBudget::default();
    let Some(t) = doc.get("debts") else {
        return Ok(b);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: debts must be a table")?;
    let share = |k: &str, v: &toml_edit::Item| -> Result<f64, String> {
        v.as_float()
            .or_else(|| v.as_integer().map(|n| n as f64))
            .filter(|x| (0.0..=1.0).contains(x))
            .ok_or_else(|| format!("daemon.toml: debts.{k} must be a number from 0 to 1"))
    };
    for (k, v) in t.iter() {
        match k {
            "min_share_day" => b.min_share_day = share(k, v)?,
            "min_share_night" => b.min_share_night = share(k, v)?,
            "max_share" => b.max_share = share(k, v)?,
            "busy_floor" => b.busy_floor = share(k, v)?,
            "night" => {
                let s = v
                    .as_str()
                    .ok_or("daemon.toml: debts.night must be a string like \"23:00-06:00\"")?;
                (b.night_start_min, b.night_end_min) = parse_night(s)?;
            }
            "scale_at" => {
                b.scale_at = v
                    .as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| *n >= 1)
                    .ok_or("daemon.toml: debts.scale_at must be a whole number of debts, at least 1")?
            }
            "retry_backoff_h" => {
                b.retry_backoff_h = v
                    .as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| *n >= 1)
                    .ok_or("daemon.toml: debts.retry_backoff_h must be a whole number of hours, at least 1")?
            }
            _ => {}
        }
    }
    if b.min_share_day > b.max_share || b.min_share_night > b.max_share {
        return Err("daemon.toml: debts.max_share must be at least both base shares".into());
    }
    Ok(b)
}

pub fn load_debt_budget(config_dir: &std::path::Path) -> Result<DebtBudget, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_debt_budget(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DebtBudget::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

pub fn load_debts(config_dir: &std::path::Path) -> Result<(Option<u64>, Option<usize>), String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_debts(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((None, None)),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `force_ttl_h` from `[daemon]` in `daemon.toml`: hours a Force mark counts (#2391).
pub fn parse_force_ttl_h(text: &str) -> Result<Option<u64>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("daemon").and_then(|d| d.get("force_ttl_h")) {
        None => Ok(None),
        Some(v) => v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                "daemon.toml: daemon.force_ttl_h must be a whole number of hours".to_string()
            }),
    }
}

pub fn load_force_ttl_h(config_dir: &std::path::Path) -> Result<Option<u64>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_force_ttl_h(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

pub fn load_retention_days(config_dir: &std::path::Path) -> Result<Option<u64>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_retention_days(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// Hours without a message after which an owner session ends by itself, unless `daemon.toml`
/// says otherwise.
pub const DEFAULT_IDLE_END_H: u64 = 24;

/// `idle_end_h` from `[sessions]` in `daemon.toml`, if set.
pub fn parse_idle_end_h(text: &str) -> Result<Option<u64>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("sessions").and_then(|d| d.get("idle_end_h")) {
        None => Ok(None),
        Some(v) => v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                "daemon.toml: sessions.idle_end_h must be a whole number of hours (0: never)"
                    .to_string()
            }),
    }
}

/// `[onboarding]` in `daemon.toml`: the directories whose children Add Project offers.
///
/// ```toml
/// [onboarding]
/// roots = ["~/git"]
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingCfg {
    /// Each root with `~` already expanded to the home directory.
    pub roots: Vec<PathBuf>,
}

impl Default for OnboardingCfg {
    fn default() -> Self {
        OnboardingCfg {
            roots: vec![expand_home("~/git", &home_dir())],
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// `~` and `~/x` mean the home directory; anything else is taken as written.
pub fn expand_home(p: &str, home: &Path) -> PathBuf {
    if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// `[onboarding]`: `roots`, a list of directories (`~` expanded against `home`).
pub fn parse_onboarding(text: &str, home: &Path) -> Result<OnboardingCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut c = OnboardingCfg {
        roots: vec![expand_home("~/git", home)],
    };
    let Some(t) = doc.get("onboarding") else {
        return Ok(c);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [onboarding] must be a table")?;
    for (k, v) in t.iter() {
        match k {
            "roots" => {
                let bad =
                    "daemon.toml: onboarding.roots must be a list of directories, e.g. [\"~/git\"]";
                let arr = v.as_array().ok_or(bad)?;
                c.roots.clear();
                for e in arr.iter() {
                    let r = e.as_str().filter(|r| !r.trim().is_empty()).ok_or(bad)?;
                    let r = expand_home(r.trim(), home);
                    if !c.roots.contains(&r) {
                        c.roots.push(r);
                    }
                }
            }
            other => return Err(format!("daemon.toml: unknown setting onboarding.{other}")),
        }
    }
    Ok(c)
}

pub fn load_onboarding(config_dir: &Path) -> Result<OnboardingCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_onboarding(&t, &home_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(OnboardingCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[newproject]` in `daemon.toml`: what the New Project session runs on (task 2113).
///
/// ```toml
/// [newproject]
/// model = "opus"
/// effort = "medium"
/// account = "default"
/// github_api = "https://api.github.com"
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewProjectCfg {
    /// `None`: Opus on a Claude account, the account's own default model on any other.
    pub model: Option<String>,
    /// Used only where the account's adapter offers it.
    pub effort: String,
    /// `None`: the chat default (a Claude account that can run it).
    pub account: Option<String>,
    /// The GitHub API Create calls. Only this file sets it: the session's brief never does, so
    /// the agent cannot send a token anywhere else.
    pub github_api: String,
}

impl Default for NewProjectCfg {
    fn default() -> Self {
        NewProjectCfg {
            model: None,
            effort: "medium".into(),
            account: None,
            github_api: "https://api.github.com".into(),
        }
    }
}

/// `[newproject]`: `model`, `effort`, `account`, `github_api`.
pub fn parse_newproject(text: &str) -> Result<NewProjectCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut c = NewProjectCfg::default();
    let Some(t) = doc.get("newproject") else {
        return Ok(c);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [newproject] must be a table")?;
    for (k, v) in t.iter() {
        let text = |name: &str| {
            v.as_str()
                .map(|s| s.trim().to_string())
                .ok_or(format!("daemon.toml: newproject.{name} must be a string"))
        };
        match k {
            "model" => c.model = Some(text("model")?).filter(|s| !s.is_empty()),
            "effort" => c.effort = text("effort")?,
            "account" => c.account = Some(text("account")?).filter(|s| !s.is_empty()),
            "github_api" => {
                let u = text("github_api")?;
                if !(u.starts_with("https://") || u.starts_with("http://127.0.0.1")) {
                    return Err("daemon.toml: newproject.github_api must be an https:// URL".into());
                }
                c.github_api = u.trim_end_matches('/').to_string();
            }
            other => return Err(format!("daemon.toml: unknown setting newproject.{other}")),
        }
    }
    Ok(c)
}

pub fn load_newproject(config_dir: &Path) -> Result<NewProjectCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_newproject(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NewProjectCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[flow]` in `daemon.toml`: the load at which a task's test step runs only its direct tests and
/// owes the rest as a deferred debt (#3139). A level of 0 turns that signal off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowCfg {
    /// Requests waiting for GitHub runner units, task work only; at or over this the step defers.
    pub runners_waiting: usize,
    /// Requests of any kind waiting for a slot; at or over this the step defers.
    pub tasks_waiting: usize,
}

/// `[flow]`: `runners_waiting` and `tasks_waiting`, whole numbers.
pub fn parse_flow(text: &str) -> Result<Option<FlowCfg>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("flow") else {
        return Ok(None);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [flow] must be a table")?;
    let mut c = FlowCfg::default();
    for (k, v) in t.iter() {
        let n = v
            .as_integer()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("daemon.toml: flow.{k} must be a whole number"))?;
        match k {
            "runners_waiting" => c.runners_waiting = n,
            "tasks_waiting" => c.tasks_waiting = n,
            other => return Err(format!("daemon.toml: flow.{other} is not a known key")),
        }
    }
    Ok(Some(c))
}

pub fn load_flow(config_dir: &std::path::Path) -> Result<Option<FlowCfg>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_flow(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[health]` in `daemon.toml`: how often the pipeline checks itself and its thresholds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthCfg {
    /// Minutes between checks; 0 turns the loop off (`mason health` still works).
    pub interval_m: u64,
    pub limits: mason_core::health::Limits,
    /// Accepted and ignored: a health session no longer waits for the owner (decision 4806).
    pub needs_owner_ttl_m: u64,
    /// Proposals a health session may file per week for MASON's own project; they do not
    /// count against `[self] per_week` (s1175).
    pub health_proposals_per_week: u32,
    /// An unanswered question or cause card on the low-risk list takes its recommended option
    /// after this many hours; any other gets one reminder then and stays (#2098). 0 turns the
    /// expiry and the reminder off.
    pub owner_wait_window_h: u64,
    /// A pending cause card stops holding automatic retries after this many hours (#2098);
    /// 0: it holds until answered.
    pub cause_hold_ttl_h: u64,
    /// A task in landing that no batch holds, no queue holds and no run is working on, for this
    /// many minutes, is queued for landing again (#2098); 0: never.
    pub land_orphan_m: u64,
}

impl Default for HealthCfg {
    fn default() -> HealthCfg {
        HealthCfg {
            interval_m: 30,
            limits: Default::default(),
            needs_owner_ttl_m: 120,
            health_proposals_per_week: 10,
            owner_wait_window_h: 24,
            cause_hold_ttl_h: 6,
            land_orphan_m: 30,
        }
    }
}

/// `[health]`: `interval_m` and the thresholds, each a whole number in the unit its name says.
pub fn parse_health(text: &str) -> Result<Option<HealthCfg>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("health") else {
        return Ok(None);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [health] must be a table")?;
    let mut c = HealthCfg::default();
    let l = &mut c.limits;
    const M: u64 = 60_000;
    const H: u64 = 3_600_000;
    for (k, v) in t.iter() {
        let n = v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| format!("daemon.toml: health.{k} must be a whole number"))?;
        match k {
            "interval_m" => c.interval_m = n,
            "stuck_factor" => l.stuck_factor = n,
            "stuck_min_m" => l.stuck_min_ms = n * M,
            "wait_m" => l.wait_ms = n * M,
            "aged_wait_h" => l.aged_wait_ms = n * H,
            "queue_idle_m" => l.queue_idle_ms = n * M,
            "host_silent_m" => l.host_silent_ms = n * M,
            "suites_silent_m" => l.suites_silent_ms = n * M,
            "slot_wait_m" => l.slot_wait_ms = n * M,
            "load_pct" => l.load_pct = n as u32,
            "stall_ms" => l.stall_ms = n,
            "frozen_launch_s" => l.frozen_launch_ms = n * 1000,
            "mem_free_mb" => l.mem_free_mb = n,
            "cpu_gate_m" => l.cpu_gate_ms = n * M,
            "undiagnosed_m" => l.undiagnosed_ms = n * M,
            "pending_diagnosis_h" => l.pending_diagnosis_ms = n * H,
            "handoff_ttl_h" => l.handoff_ttl_ms = n * H,
            "same_failure" => l.same_failure = n as usize,
            "red_h" => l.red_ms = n * H,
            "update_failures" => l.update_failures = n as u32,
            "restarts" => l.restarts = n as u32,
            "late_loops" => l.late_loops = n as u32,
            "cannot_land" => l.cannot_land = n as u32,
            "cooldown_h" => l.cooldown_ms = n * H,
            "blocked_compiles" => l.blocked_compiles = n as u32,
            "blocked_compile_m" => l.blocked_compile_ms = n * M,
            "long_factor" => l.long_factor = n,
            "long_min_h" => l.long_min_ms = n * H,
            "long_landing_min_m" => l.long_landing_min_ms = n * M,
            "checks_max" => l.checks_max = n as u32,
            "needs_owner_ttl_m" => c.needs_owner_ttl_m = n,
            "health_proposals_per_week" => c.health_proposals_per_week = n as u32,
            "owner_wait_window_h" => c.owner_wait_window_h = n,
            "cause_hold_ttl_h" => c.cause_hold_ttl_h = n,
            "land_orphan_m" => c.land_orphan_m = n,
            other => return Err(format!("daemon.toml: health.{other} is not a known key")),
        }
    }
    Ok(Some(c))
}

pub fn load_health(config_dir: &std::path::Path) -> Result<Option<HealthCfg>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_health(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[task_budget]` in `daemon.toml` (task 2171): what one task's sessions may use, all its
/// steps, accounts and adapters together, before it is held for the owner. 0 turns a limit off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskBudgetCfg {
    pub max_sessions: u64,
    /// Input + cache writes + output.
    pub max_fresh_tokens: u64,
    /// Fresh tokens and cache reads.
    pub max_total_tokens: u64,
}

impl Default for TaskBudgetCfg {
    fn default() -> TaskBudgetCfg {
        TaskBudgetCfg {
            max_sessions: 50,
            max_fresh_tokens: 5_000_000,
            max_total_tokens: 120_000_000,
        }
    }
}

/// `[task_budget]`: `max_sessions`, `max_fresh_tokens`, `max_total_tokens`, whole numbers.
pub fn parse_task_budget(text: &str) -> Result<Option<TaskBudgetCfg>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("task_budget") else {
        return Ok(None);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [task_budget] must be a table")?;
    let mut c = TaskBudgetCfg::default();
    for (k, v) in t.iter() {
        let n = v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| format!("daemon.toml: task_budget.{k} must be a whole number"))?;
        match k {
            "max_sessions" => c.max_sessions = n,
            "max_fresh_tokens" => c.max_fresh_tokens = n,
            "max_total_tokens" => c.max_total_tokens = n,
            other => {
                return Err(format!(
                    "daemon.toml: task_budget.{other} is not a known key"
                ))
            }
        }
    }
    Ok(Some(c))
}

pub fn load_task_budget(config_dir: &std::path::Path) -> Result<Option<TaskBudgetCfg>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_task_budget(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// What the nightly release scheduler does (task 4291).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseWindowMode {
    /// Nothing: each release schedule keeps its own times.
    #[default]
    Off,
    /// Record what would have been started, and start nothing.
    Watch,
    /// Start the night's releases; a schedule's `at` no longer starts a build by itself.
    On,
}

impl ReleaseWindowMode {
    pub fn name(self) -> &'static str {
        match self {
            ReleaseWindowMode::Off => "off",
            ReleaseWindowMode::Watch => "watch",
            ReleaseWindowMode::On => "on",
        }
    }
}

/// `[release_window]` in `daemon.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseWindowCfg {
    /// `off` (default), `watch` (record only) or `on`: the owner runs `watch` before `on`.
    pub mode: ReleaseWindowMode,
    /// Minutes after midnight, local time: releases may start from here.
    pub start_min: u32,
    /// ... until here; an end at or before the start is on the next day.
    pub end_min: u32,
    /// By project: higher goes first, 0 when absent.
    pub priority: std::collections::BTreeMap<String, i32>,
}

impl Default for ReleaseWindowCfg {
    fn default() -> ReleaseWindowCfg {
        let w = mason_core::release_night::Window::default();
        ReleaseWindowCfg {
            mode: ReleaseWindowMode::Off,
            start_min: w.start_min,
            end_min: w.end_min,
            priority: Default::default(),
        }
    }
}

/// `[release_window]`: `mode`, `start`, `end` and the `[release_window.priority]` table.
pub fn parse_release_window(text: &str) -> Result<ReleaseWindowCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut c = ReleaseWindowCfg::default();
    let Some(t) = doc.get("release_window") else {
        return Ok(c);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [release_window] must be a table")?;
    let clock = |k: &str, v: &toml_edit::Item| -> Result<u32, String> {
        v.as_str()
            .and_then(|s| {
                let (h, m) = s.split_once(':')?;
                let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
                (h < 24 && m < 60 && s.len() == 5).then_some(h * 60 + m)
            })
            .ok_or_else(|| format!("daemon.toml: release_window.{k} must be a time like \"23:00\""))
    };
    for (k, v) in t.iter() {
        match k {
            "mode" => {
                c.mode =
                    match v.as_str() {
                        Some("off") => ReleaseWindowMode::Off,
                        Some("watch") => ReleaseWindowMode::Watch,
                        Some("on") => ReleaseWindowMode::On,
                        _ => return Err(
                            "daemon.toml: release_window.mode must be \"off\", \"watch\" or \"on\""
                                .into(),
                        ),
                    }
            }
            "start" => c.start_min = clock(k, v)?,
            "end" => c.end_min = clock(k, v)?,
            "priority" => {
                let p = v
                    .as_table_like()
                    .ok_or("daemon.toml: [release_window.priority] must be a table")?;
                for (project, n) in p.iter() {
                    let n = n
                        .as_integer()
                        .and_then(|n| i32::try_from(n).ok())
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| {
                            format!(
                                "daemon.toml: release_window.priority.{project} must be a whole number"
                            )
                        })?;
                    c.priority.insert(project.to_string(), n);
                }
            }
            other => {
                return Err(format!(
                    "daemon.toml: release_window.{other} is not a known key"
                ))
            }
        }
    }
    if c.start_min == c.end_min {
        return Err(
            "daemon.toml: release_window.start and release_window.end must not be equal".into(),
        );
    }
    Ok(c)
}

pub fn load_release_window(config_dir: &std::path::Path) -> Result<ReleaseWindowCfg, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_release_window(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ReleaseWindowCfg::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `[recovery] second_stage = true` in `daemon.toml` (task 1713); absent means off.
pub fn parse_second_stage(text: &str) -> Result<bool, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("recovery") else {
        return Ok(false);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [recovery] must be a table")?;
    let mut on = false;
    for (k, v) in t.iter() {
        match k {
            "second_stage" => {
                on = v
                    .as_bool()
                    .ok_or("daemon.toml: recovery.second_stage must be true or false")?
            }
            other => return Err(format!("daemon.toml: recovery.{other} is not a known key")),
        }
    }
    Ok(on)
}

pub fn load_second_stage(config_dir: &std::path::Path) -> Result<bool, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_second_stage(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// `move_after` from `[llm]` in `daemon.toml` (`"30m"`, `"2h"`, bare seconds), if set.
pub fn parse_move_after(text: &str) -> Result<Option<u64>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(t) = doc.get("llm") else {
        return Ok(None);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: llm must be a table")?;
    let mut out = None;
    for (k, v) in t.iter() {
        match k {
            "move_after" => {
                out = Some(
                    v.as_str()
                        .and_then(mason_core::notify::parse_span)
                        .filter(|ms| *ms > 0)
                        .ok_or("daemon.toml: llm.move_after must be a span such as \"30m\"")?,
                )
            }
            // Read by `parse_llm_policy`.
            "policy" => {}
            // Read by `parse_llm_routing`.
            "routing" => {}
            other => return Err(format!("daemon.toml: unknown setting llm.{other}")),
        }
    }
    Ok(out)
}

pub fn load_move_after(config_dir: &std::path::Path) -> Result<Option<u64>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_move_after(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

pub fn load_idle_end_h(config_dir: &std::path::Path) -> Result<Option<u64>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_idle_end_h(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// The tables of `daemon.toml` beside `[daemon]`, each read by its own parser. A table that is not
/// here is refused as a mistyped name, and masond does not start.
const DAEMON_TABLES: &[&str] = &[
    "agents",
    "coverage",
    "debts",
    "diagnose",
    "exitcov",
    "flow",
    "health",
    "lan",
    "llm",
    "newproject",
    "node",
    "nodes",
    "onboarding",
    "order",
    "recovery",
    "release_window",
    "sessions",
    "store",
    "targets",
    "task_budget",
    "telemetry",
];

pub fn parse_daemon_port(text: &str) -> Result<Option<u16>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut port = None;
    for (key, item) in doc.iter() {
        if DAEMON_TABLES.contains(&key) {
            continue; // each read by its own `parse_…`
        }
        let table = item
            .as_table_like()
            .filter(|_| key == "daemon")
            .ok_or_else(|| format!("daemon.toml: unknown setting `{key}`"))?;
        for (name, v) in table.iter() {
            match name {
                "port" => {
                    port = Some(
                        v.as_integer()
                            .and_then(|n| u16::try_from(n).ok())
                            .ok_or_else(|| {
                                "daemon.toml: daemon.port must be a whole number from 0 to 65535"
                                    .to_string()
                            })?,
                    )
                }
                "retention_days" => {} // read by `parse_retention_days`
                "force_ttl_h" => {}    // read by `parse_force_ttl_h`
                other => return Err(format!("daemon.toml: unknown setting daemon.{other}")),
            }
        }
    }
    Ok(port)
}

pub fn load_daemon_port(config_dir: &std::path::Path) -> Result<Option<u16>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_daemon_port(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

impl DaemonConfig {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        config_dir: impl Into<PathBuf>,
        host_bin: PathBuf,
        mcp_bin: PathBuf,
    ) -> Self {
        DaemonConfig {
            data_dir: data_dir.into(),
            config_dir: config_dir.into(),
            max_concurrent: DEFAULT_LLM_SESSIONS,
            cpu: None,
            no_update_checker: false,
            disk: None,
            node_memory: None,
            disk_every: crate::disk::DEFAULT_EVERY,
            sweep_interval: Duration::from_secs(120),
            debt_interval: Duration::from_secs(3600),
            debt_red_backoff: Duration::from_secs(24 * 3600),
            repay_after: Duration::from_secs(24 * 3600),
            max_repay_tasks: 3,
            debt_pay: DebtPay::Settle,
            debt_budget: DebtBudget::default(),
            debt_red_stop: 3,
            force_ttl: Duration::from_secs(24 * 3600),
            host_grace: crate::testcfg::num("host_grace_ms")
                .map_or(Duration::from_secs(24 * 3600), Duration::from_millis),
            launch_frozen: crate::testcfg::num("launch_frozen_ms").map_or(
                Duration::from_millis(crate::attention::LAUNCH_FROZEN_MS),
                Duration::from_millis,
            ),
            retention_days: DEFAULT_RETENTION_DAYS,
            heartbeat: Duration::from_secs(1),
            watch_tick: Duration::from_secs(5),
            dump_cmd: None,
            host_bin,
            mcp_bin,
            cli_bin: None,
            port: 0,
            lan: LanCfg::default(),
            node: NodeCfg::default(),
            telemetry: TelemetryCfg::default(),
            llm_policy: crate::proxy::Policy::default(),
            llm_routing: crate::proxy::Routing::default(),
            stall_threshold: Duration::from_millis(500),
            hold_retry: Duration::from_secs(60),
            debug: false,
            reload_interval: Duration::from_secs(5),
            fetch_interval: Duration::from_secs(120),
            stuck_after: Duration::from_secs(300),
            launch_frozen_alert: true,
            fetch_alert_after: Duration::from_secs(15 * 60),
            agent_run_park_after: Duration::from_secs(60),
            speech_sound_player: cfg!(target_os = "macos")
                .then(|| PathBuf::from("/usr/bin/afplay")),
            speech_timeout: Duration::from_secs(30),
            attention_interval: Duration::from_secs(5),
            env_retry: Duration::from_secs(30),
            env_wait: Duration::from_secs(2 * 3600),
            network_backoff: [10, 30, 90].map(Duration::from_secs).to_vec(),
            network_rerun: Duration::from_secs(30),
            network_probe: Duration::from_secs(15),
            outage_step: Duration::from_secs(30),
            network_suite_hold: Duration::from_secs(600),
            network_agent_hold: Duration::from_secs(1800),
            landing_window_always: false,
            relaxed_store_sync: false,
            base_red_poll: Duration::from_secs(60),
            red_alone_wait: Duration::from_secs(1800),
            red_alone_limit: Duration::from_secs(600),
            auto_retry_delays: vec![
                Duration::from_secs(120),
                Duration::from_secs(600),
                Duration::from_secs(3600),
            ],
            auto_retry_window: Duration::from_secs(24 * 3600),
            auto_retry_tick: Duration::from_secs(30),
            close_window_owner: Duration::from_secs(24 * 3600),
            close_window_agent: Duration::from_secs(2 * 3600),
            close_tick: Duration::from_secs(30),
            burst_min: 3,
            burst_window: Duration::from_secs(600),
            runtime_sha: None,
            exec_args: vec![],
            healthy_after: Duration::from_secs(30),
            adhoc_exit_start: crate::testcfg::num("adhoc_exit_start")
                .filter(|n| (1..=crate::numbers::EXIT_CEILING).contains(n))
                .unwrap_or(crate::numbers::DEFAULT_ADHOC_START),
            introspect_interval: Duration::from_secs(24 * 3600),
            schedule_tick: Duration::from_secs(30),
            owner_names: vec![std::env::var("USER")
                .or_else(|_| std::env::var("LOGNAME"))
                .unwrap_or_else(|_| "owner".into())],
            idle_end_h: DEFAULT_IDLE_END_H,
            filer_storm_limit: 5,
            health: HealthCfg::default(),
            flow: FlowCfg::default(),
            task_budget: TaskBudgetCfg::default(),
            release_window: ReleaseWindowCfg::default(),
            second_stage: false,
            move_after_ms: None,
            onboarding: OnboardingCfg::default(),
            store_dir: None,
            newproject: NewProjectCfg::default(),
        }
    }

    pub fn store_path(&self) -> PathBuf {
        self.store_dir
            .as_deref()
            .unwrap_or(&self.data_dir)
            .join("store.db")
    }
    /// Step hosts. Short on purpose: each host's socket lives under it.
    pub fn hosts_dir(&self) -> PathBuf {
        self.data_dir.join("h")
    }
    /// Contract sockets, also short.
    pub fn sockets_dir(&self) -> PathBuf {
        self.data_dir.join("s")
    }
    pub fn worktrees_dir(&self) -> PathBuf {
        self.data_dir.join("w")
    }
    pub fn landing_dir(&self) -> PathBuf {
        self.data_dir.join("l")
    }
    /// The cache directory MASON owns for `task` (`MASON_TASK_CACHE`): removed when the task
    /// lands or is canceled.
    pub fn task_cache_dir(&self, task: u64) -> PathBuf {
        self.data_dir.join("c").join(task.to_string())
    }
    pub fn task_dir(&self, task: u64) -> PathBuf {
        self.data_dir.join("t").join(task.to_string())
    }
    /// Where the host directories of closed step runs of `task` are kept.
    pub fn archived_hosts_dir(&self, task: u64) -> PathBuf {
        self.task_dir(task).join("hosts")
    }
    pub fn agent_state_dir(&self) -> PathBuf {
        self.data_dir.join("a")
    }
    pub fn info_path(&self) -> PathBuf {
        self.data_dir.join("daemon.json")
    }
}

/// The Claude CLI's variable for the context size its auto-compaction works from.
pub const AUTOCOMPACT_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
/// Tokens of context a Claude session may fill before the CLI compacts it
/// (`autocompact_window`; 0 leaves the CLI's own window).
pub const DEFAULT_AUTOCOMPACT_WINDOW: u64 = 400_000;

/// `[test_groups.<name>]` (docs/test-groups.md). No tables: `None`, the feature is off.
pub fn parse_test_groups(
    id: &str,
    doc: &DocumentMut,
) -> Result<Option<mason_core::test_groups::Groups>, String> {
    use mason_core::test_groups::{Group, Groups, OnRed, Step};
    let Some(item) = doc.get("test_groups") else {
        return Ok(None);
    };
    let tables = item
        .as_table_like()
        .ok_or_else(|| format!("{id}: `test_groups` is a table of [test_groups.<name>] tables"))?;
    if tables.is_empty() {
        return Ok(None);
    }
    let mut out = vec![];
    for (name, item) in tables.iter() {
        let at = format!("{id}: test_groups.{name}");
        let t = item
            .as_table_like()
            .ok_or_else(|| format!("{at} must be a table"))?;
        let mut g = Group {
            name: name.to_string(),
            up_to_ms: None,
            steps: vec![],
            on_red: OnRed::Red,
        };
        for (k, v) in t.iter() {
            match k {
                "up_to_s" => {
                    let secs = v
                        .as_float()
                        .or_else(|| v.as_integer().map(|n| n as f64))
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or_else(|| format!("{at}.up_to_s must be a number of seconds"))?;
                    g.up_to_ms = Some((secs * 1000.0).round() as u64);
                }
                "steps" => {
                    let a = v
                        .as_array()
                        .ok_or_else(|| format!("{at}.steps must be a list"))?;
                    for x in a.iter() {
                        g.steps
                            .push(x.as_str().and_then(Step::parse).ok_or_else(|| {
                                format!(
                                    "{at}.steps holds develop, testing, landing and nightly only"
                                )
                            })?);
                    }
                }
                "on_red" => {
                    g.on_red = v
                        .as_str()
                        .and_then(OnRed::parse)
                        .ok_or_else(|| format!("{at}.on_red is red or warn"))?;
                }
                other => {
                    return Err(format!(
                        "{at}: unknown key `{other}` (up_to_s, steps, on_red)"
                    ))
                }
            }
        }
        out.push(g);
    }
    Groups::new(out).map(Some).map_err(|e| format!("{id}: {e}"))
}

#[derive(Clone, Debug)]
pub struct ProjectCfg {
    /// The project's test groups; `None` when it has none.
    pub test_groups: Option<mason_core::test_groups::Groups>,
    pub id: String,
    pub path: PathBuf,
    pub base: String,
    pub remote: Option<String>,
    pub test_cmd: String,
    pub claude_bin: Option<PathBuf>,
    pub model: Option<String>,
    pub agent_env: Vec<(String, String)>,
    pub tool_timeout: Duration,
    pub step_timeout: Duration,
    /// An agent that has been silent this long raises an alert (`agent_idle_alert_s`,
    /// default 2700); zero is off.
    pub agent_idle_alert: Duration,
    /// ... and this long is stopped and continued (`agent_idle_stop_s`, default 5400); zero is off.
    pub agent_idle_stop: Duration,
    /// A suite or command whose process tree has been silent (no output, no CPU) this long
    /// has its stopped processes continued (`cont_after_s`, default 0 = off). Time held by the
    /// heat shed or waiting on a lease is not silence: the clock restarts after a hold.
    pub cont_after: Duration,
    /// ... and one silent this long with nothing waiting on a lease is killed and judged red
    /// (`kill_after_s`, default 0 = off). Held or waiting time is not silence here either.
    pub kill_after: Duration,
    /// A suite or command that has written no output this long, whatever its CPU does, gets a
    /// stack dump saved beside its log, once (`dump_after_s`, default 600, 0 = off).
    pub dump_after: Duration,
    pub test_timeout: Duration,
    /// Run a diagnosis session for a task that fails on its own code (`diagnose`, default true;
    /// s250).
    pub diagnose: bool,
    /// The model of the diagnosis session (`diagnose_model`), if the registration names one.
    pub diagnose_model: Option<String>,
    /// Its effort (`diagnose_effort`), one of the provider's efforts.
    pub diagnose_effort: Option<String>,
    /// The model of the repeated-red diagnosis (`diagnose_repeat_model`, task 1269); the deep
    /// tier's when unset.
    pub diagnose_repeat_model: Option<String>,
    /// Its effort (`diagnose_repeat_effort`).
    pub diagnose_repeat_effort: Option<String>,
    /// `[review] validate` (default true): a review that asks for changes is first checked by a
    /// read-only validation session (task 1134).
    pub review_validate: bool,
    /// The model of the validation session (`validate_model`; default Sonnet on Claude).
    pub validate_model: Option<String>,
    /// Its effort (`validate_effort`; default medium on Claude).
    pub validate_effort: Option<String>,
    /// Retry a failure outside the code by itself (`auto_retry`, default true; s247).
    pub auto_retry: bool,
    /// Test rounds before the task fails, if the overlay sets one (layer 3).
    pub max_test_rounds: Option<u32>,
    /// How many times a red test command is run again before the round counts as
    /// red (`test_reruns`, default 0). Green on a rerun is green, recorded as a
    /// flake; red every time is red. For a suite of many tests that only some
    /// machines' load makes fail, this judges the change instead of the machine.
    pub test_reruns: u32,
    /// How a rerun runs only the tests that failed (`rerun_filter`, optional): `"cargo"`
    /// appends `-- --exact <names>`; a template with `{tests}` has it replaced by the quoted
    /// names. Without it a rerun runs the whole command (the names are still compared).
    pub rerun_filter: Option<String>,
    /// Where a task's build directory is, e.g. `$HOME/.cache/mason-target/{task}` (`task_cache`,
    /// optional). Removed when the task lands (s78). Without it nothing is removed.
    pub task_cache: Option<String>,
    /// Days a canceled or failed task's `task_cache` directory is kept after its last step
    /// (`task_cache_keep_days`; default 7).
    pub task_cache_keep_days: Option<u64>,
    /// Clone the landing area's warm build into a new task's directory when it is of the commit
    /// the task starts from (`task_cache_seed`; default off, decision 0552).
    pub task_cache_seed: bool,
    /// The Xcode compilation cache store all the project's tasks share (`xcode_cache`, optional;
    /// default off). With it every command's environment turns Xcode's cache on (decision 1406).
    pub xcode_cache: Option<String>,
    /// How long the pipeline's worktrees and their build output are kept (s1145).
    pub keep: crate::worktrees::KeepCfg,
    /// A command that reads a task body on stdin and prints `clear` or
    /// `unclear`. Optional, and only consulted when the deterministic check is
    /// unsure. Anything but `clear`, or a failure, means explore.
    pub clarity_classifier: Option<String>,
    /// Formerly: let top-priority tasks jump the "fewest steps remaining" term of the
    /// scheduling rank (Part 7). Progress no longer orders anything (#1273); the setting is
    /// still read and has no effect.
    pub priority_jump: bool,
    /// Seconds a queued task is held back for an in-flight task that changes the same files
    /// (`hold_back_secs`, default 7200; 0 turns the hold off) (s398).
    pub hold_back_secs: u64,
    /// How many tasks beyond the LLM limit may be in agent steps at once while their agents are
    /// parked on checks (`park_extra`; default: half the limit, since #1526; was the limit) (#765, decision 0749).
    pub park_extra: Option<u32>,
    /// Tokens of context parked agents may hold before nothing new is admitted
    /// (`park_context`; default 2,000,000; 0 turns it off) (#1526).
    pub park_context: Option<u64>,
    /// Hold urgent tasks too when the usage window will not last (`pace_urgent`) (#1526).
    pub pace_urgent: bool,
    /// Tasks admitted and not yet landed, failed or canceled, leaving out those waiting to land,
    /// that a project may have at once (`max_in_flight`; 0 or absent: no cap) (#1275, #1715).
    pub max_in_flight: Option<u32>,
    /// Seconds to pause admission of other tasks from the first live red fix's admission
    /// (`red_pause_max_s`, default 10800). Zero disables only the pause. Landing uses `red_lane_max_s`.
    pub red_pause_max_s: u64,
    /// Seconds to give red fixes priority in landing from the first live fix's admission
    /// (`red_lane_max_s`, default 10800). Zero disables only the lane. Admission uses `red_pause_max_s`.
    pub red_lane_max_s: u64,
    /// Seconds a red post-land run holds new work back (`post_land_hold_max_s`, default 10800;
    /// 0: no limit), counted from when the hold began. Past it, every batch is still tested first.
    pub post_land_hold_max_s: u64,
    /// `[flow] max_waiting_downstream`: new explore/develop work is admitted only while fewer
    /// tasks than this wait for a test runner or for landing (absent or 0: off) (#3129).
    pub flow_max_waiting_downstream: Option<u32>,
    /// `[flow] max_demand_factor`: ... and while the waiting runner demand is under this many
    /// times the runner pool (absent or 0: off) (#3129).
    pub flow_max_demand_factor: Option<u32>,
    /// Hours the oldest in-flight task of a priority may go without finishing a step while
    /// younger ones of the same priority do, before an alert (`stuck_after_h`, default 6;
    /// 0 turns it off) (#1275).
    pub stuck_after_h: u64,
    /// A narrowed test-step suite whose selected targets' recorded run times sum to less than
    /// this many seconds takes the `test-small` lane (`small_run_s`, default 180; 0 turns it
    /// off) (s649).
    pub small_run_s: u64,
    /// A landing batch leaves out the cargo test targets that are green on the same inputs
    /// (`reuse_green`, default off) (s707, decision 0700).
    pub reuse_green: bool,
    /// With `reuse_green`, a batch runs every target and checks the recorded keys when none
    /// did in this many hours (`reuse_full_hours`, default 24) (s707).
    pub reuse_full_hours: u64,
    /// Globs of shared files that are expected to change often; they never hold a task back
    /// (`hold_back_ignore`) (s398).
    pub hold_back_ignore: Vec<String>,
    /// The ssh command network git runs for this project (`ssh_command`), for example
    /// `ssh -i ~/.ssh/key -o IdentitiesOnly=yes`. It lives here and not in `.git/config`
    /// because an agent can write there. None: the daemon's own `GIT_SSH_COMMAND`, else `ssh`.
    pub ssh_command: Option<String>,
    /// The git credential helper for an https remote (`credential_helper`, for example
    /// `osxkeychain`), written into the daemon-owned global git config. Registration only.
    pub credential_helper: Option<String>,
    /// A cheap command that rewrites a decision card that does not fit: it reads
    /// `{"card": ..., "problems": [...]}` on stdin and prints a card as JSON.
    /// Optional; without it (or if it fails) a deterministic fallback is used.
    pub card_rewriter: Option<String>,
    /// The overlay file's text, for the configuration layers.
    pub overlay_text: String,
    /// The outside services: git host, build system, issue tracker.
    pub services: ServicesCfg,
    /// Present when this project is MASON's own repository (`[self]`): its changes
    /// to gates and the like stop for the owner, and its self-tasks are limited.
    pub self_cfg: Option<SelfCfg>,
    /// A project without `[self]` holds changes to `.mason/**` and `.github/workflows/**` for
    /// the owner (`protect_minimal`, default true; task 2396).
    pub protect_minimal: bool,
    /// The provider account this project's agent steps use (`account` in the
    /// overlay). Filled for real by `load_projects`, which knows the accounts.
    pub account: String,
    /// The machine's config dir (where approvals are kept), filled by `load_project(s)`;
    /// empty for a project parsed from text. A `plugin:<name>` service needs it.
    pub config_dir: PathBuf,
    /// Adapters of the default set that no account serves, filled by `load_project(s)`; `agent()`
    /// leaves them out so nothing waits on a provider that cannot run here (task 3150).
    pub skipped_adapters: Vec<Provider>,
}

/// Which agent CLI runs a project's agent steps.
///
/// A name looked up in [`crate::adapter_registry::ADAPTERS`]; it can only be made from a
/// registered name. `Claude` and `Codex` stay as constants for the code and tests that
/// mean those two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider(&'static str);

#[allow(non_upper_case_globals)]
impl Provider {
    pub const Claude: Provider = Provider("claude");
    pub const Codex: Provider = Provider("codex");

    /// The registered name.
    pub fn name(self) -> &'static str {
        self.0
    }

    /// For the registry, whose names are its own.
    pub(crate) fn from_registered(name: &'static str) -> Provider {
        Provider(name)
    }
}

impl Default for Provider {
    fn default() -> Self {
        Provider::Claude
    }
}

/// The agent keys of the project file: provider, the retry ladder and the
/// sandbox. Read from the overlay text, so the definition, the layers and the
/// validator need to know nothing of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentCfg {
    /// The project's preferred adapter: the first of `agents` (task 2195), or `provider`.
    /// Everything outside the task flow that needs one adapter reads this.
    pub provider: Provider,
    /// `provider`, but only when the project file itself states it (`provider` or an explicit
    /// `agents`): the provider proxy tries its accounts first, ahead of the owner's account
    /// priority. "Preferred" is not "only"; `agents_deny` is how to say "only" (decision 3639).
    pub preferred: Option<Provider>,
    /// `agents` in the overlay: every adapter the project's steps may run on, preferred first.
    /// Never empty in a parsed config; the single `provider` is a list of one.
    pub agents: Vec<Provider>,
    /// `agents_ack` in the overlay: acknowledgements of protections a listed adapter lacks
    /// (`codex-without-guard-hook`).
    pub agents_ack: Vec<String>,
    /// `agents_deny` in the overlay (else the daemon's `[agents] deny`): providers this project
    /// never uses.
    pub agents_deny: Vec<Provider>,
    /// `true` when `agents` was given; otherwise the list is every registered adapter minus
    /// `agents_deny`, the default first, and an adapter without an account is skipped.
    pub agents_explicit: bool,
    /// `account` in the overlay: a name from providers.toml.
    pub account: Option<String>,
    /// `accounts` in the overlay: the accounts the provider proxy may pick from; empty means
    /// every account (task 1641). `account` pins the project to one instead.
    pub accounts: Vec<String>,
    /// `[min_tier]` in the overlay: step name -> the weakest tier its session may run on.
    pub min_tier: std::collections::BTreeMap<String, String>,
    pub codex_bin: Option<PathBuf>,
    pub agy_bin: Option<PathBuf>,
    pub opencode_bin: Option<PathBuf>,
    pub copilot_bin: Option<PathBuf>,
    /// Models weakest to strongest. A step that ends with no result, or crashes,
    /// is tried again from a fresh session on the next model up. Empty: no change.
    pub ladder: Vec<String>,
    /// Retries up the ladder per step.
    pub max_retries: u32,
    pub sandbox: mason_adapters::sandbox::SandboxKind,
    /// `network = "allowlist"`: the hosts the sandboxed agent may connect to
    /// (`network_hosts`, else [`default_network_hosts`]). `None`: the network is open.
    pub network_allow: Option<Vec<String>>,
    /// The model the last round a task may get runs on (`escalate_model`; default `opus` for
    /// the Claude provider, none for the others; empty turns it off).
    pub escalate_model: Option<String>,
    /// `[agent] user_skills = false`: the owner's user-level skills do not load in this
    /// project's sessions (they do by default; s1153).
    pub user_skills_off: bool,
    /// `[agent] user_memory = true`: this project's sessions load the auto-memory index of the
    /// owner's interactive sessions (they do not by default; decision 4283).
    pub user_memory: bool,
    /// `[agent] commit_credit = "off"`: no commit instruction and no check of the co-author
    /// line in this project (task 4741; `"require"` is the default).
    pub commit_credit_off: bool,
    /// `develop_attempts = true`: after a repeated red, two develop sessions run side by
    /// side and the first green one is kept (task 1392; off by default).
    pub develop_attempts: bool,
    /// `attempt_b_account`: the account the second develop attempt runs on (task 3796); the
    /// first's when left out.
    pub attempt_b_account: Option<String>,
    /// `attempt_b_model`: its model; a named account without one uses its own tier mapping.
    pub attempt_b_model: Option<String>,
    /// `attempt_b_effort`: its effort.
    pub attempt_b_effort: Option<String>,
    /// `llm_policy` in the overlay: this project's spend policy over the daemon's (task 1642).
    pub llm_policy: Option<crate::proxy::Policy>,
    /// `llm_routing` in the overlay: this project's routing mode over the daemon's (task 2192).
    pub llm_routing: Option<crate::proxy::Routing>,
}

impl AgentCfg {
    /// The adapters the project's steps may run on, preferred first; the single provider when
    /// the config was not parsed (a default one has no list).
    pub fn adapters(&self) -> Vec<Provider> {
        if self.agents.is_empty() {
            vec![self.provider]
        } else {
            self.agents.clone()
        }
    }
}

/// The allowlist of a project that names no `network_hosts`: the model API and GitHub.
pub fn default_network_hosts(provider: Provider) -> Vec<String> {
    let api = crate::adapter_registry::desc(provider).default_host;
    vec![api.into(), "github.com".into()]
}

/// The daemon-wide provider defaults: `[agents] default` and `[agents] deny` of `daemon.toml`.
/// A project's own `provider` and `agents_deny` override them. `default` only picks among the
/// adapters; unlike a project's own `provider` it does not move an account ahead of the
/// owner's `priority`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDefaults {
    /// `[agents] default` of `daemon.toml`: the default provider of a project that names none.
    pub default: Option<Provider>,
    /// `[agents] deny` of `daemon.toml`: providers no project uses unless its own `agents_deny` says otherwise.
    pub deny: Vec<Provider>,
}

static AGENT_DEFAULTS: std::sync::RwLock<Option<AgentDefaults>> = std::sync::RwLock::new(None);

/// Set the daemon-wide defaults that [`parse_agent`] reads (the project loaders do it from
/// `daemon.toml` before they parse a project).
pub fn set_agent_defaults(d: AgentDefaults) {
    *AGENT_DEFAULTS.write().unwrap_or_else(|e| e.into_inner()) = Some(d);
}

fn agent_defaults() -> AgentDefaults {
    AGENT_DEFAULTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

fn provider_list(ctx: &str, key: &str, v: &toml_edit::Item) -> Result<Vec<Provider>, String> {
    let list = v.as_array().ok_or_else(|| {
        format!(
            "{ctx}`{key}` is a list of adapters: {}",
            crate::adapter_registry::names_text()
        )
    })?;
    let mut out: Vec<Provider> = vec![];
    for x in list {
        let name = x.as_str().ok_or_else(|| {
            format!(
                "{ctx}`{key}` holds adapter names (strings): {}",
                crate::adapter_registry::names_text()
            )
        })?;
        let p = crate::adapter_registry::lookup(name).ok_or_else(|| {
            format!(
                "{ctx}`{key}` names {name:?}, an adapter that is not registered; the adapters are {}",
                crate::adapter_registry::names_text()
            )
        })?;
        if out.contains(&p) {
            return Err(format!("{ctx}`{key}` lists {name:?} twice"));
        }
        out.push(p);
    }
    Ok(out)
}

/// `[agents] default = "<adapter>"` and `deny = [...]` of `daemon.toml`. Refused: an unknown
/// adapter, a default that is denied, every adapter denied.
pub fn parse_agents_defaults(text: &str) -> Result<AgentDefaults, String> {
    let doc: DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let Some(item) = doc.get("agents") else {
        return Ok(AgentDefaults::default());
    };
    let t = item
        .as_table_like()
        .ok_or("daemon.toml: `agents` must be a table: [agents]")?;
    let mut out = AgentDefaults::default();
    for (k, v) in t.iter() {
        match k {
            "default" => {
                let n = v
                    .as_str()
                    .ok_or("daemon.toml: agents.default is an adapter name")?;
                out.default = Some(crate::adapter_registry::lookup(n).ok_or_else(|| {
                    format!(
                        "daemon.toml: agents.default is {}, not {n:?}",
                        crate::adapter_registry::names_text()
                    )
                })?);
            }
            "deny" => out.deny = provider_list("daemon.toml: agents.", "deny", v)?,
            other => return Err(format!("daemon.toml: unknown setting agents.{other}")),
        }
    }
    if let Some(d) = out.default {
        if out.deny.contains(&d) {
            return Err(format!(
                "daemon.toml: agents.deny lists {}, the default adapter",
                d.name()
            ));
        }
    }
    if out.deny.len() == crate::adapter_registry::ADAPTERS.len() {
        return Err("daemon.toml: agents.deny lists every adapter".into());
    }
    Ok(out)
}

pub fn load_agents_defaults(config_dir: &std::path::Path) -> Result<AgentDefaults, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_agents_defaults(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

/// What the agent keys of the project file say (tasks 2195, 3150): the adapters its steps may
/// run on, preferred first, the acknowledgements, the denied adapters and whether `agents` was
/// given. Without `agents` every registered adapter but the denied ones is allowed, the default
/// first (`provider`, else the daemon's `[agents] default`, else `claude`). "Preferred" means
/// tried first, not "only": deny the others with `agents_deny` for that. With it the list is an
/// explicit narrowing: refused for an empty or repeated list, an unknown adapter, `provider`
/// disagreeing with the first entry, an entry also in `agents_deny`, and any later entry whose
/// adapter lacks the command guard hook (a Claude step runs under MASON's guard, such a step only
/// under its sandbox) without the acknowledgement `<adapter>-without-guard-hook`. An adapter that
/// only the default set includes needs no acknowledgement: it runs under its OS sandbox as an
/// acknowledged one does.
/// The adapters, acknowledgements, denied adapters and whether `agents` was explicit.
type ParsedAgents = (Vec<Provider>, Vec<String>, Vec<Provider>, bool);

fn parse_agents(
    id: &str,
    doc: &DocumentMut,
    provider: Option<Provider>,
    defaults: &AgentDefaults,
) -> Result<ParsedAgents, String> {
    let ctx = format!("{id}: ");
    let ack: Vec<String> = match doc.get("agents_ack") {
        None => vec![],
        Some(v) => v
            .as_array()
            .ok_or_else(|| format!("{id}: `agents_ack` is a list of acknowledgements"))?
            .iter()
            .map(|x| {
                x.as_str()
                    .map(String::from)
                    .ok_or_else(|| format!("{id}: `agents_ack` holds acknowledgements (strings)"))
            })
            .collect::<Result<_, _>>()?,
    };
    let own_deny = match doc.get("agents_deny") {
        Some(v) => Some(provider_list(&ctx, "agents_deny", v)?),
        None => None,
    };
    let deny: Vec<Provider> = own_deny.clone().unwrap_or_else(|| defaults.deny.clone());
    if own_deny.is_some() && deny.len() == crate::adapter_registry::ADAPTERS.len() {
        return Err(format!("{id}: `agents_deny` lists every adapter"));
    }
    let Some(item) = doc.get("agents") else {
        let default = match provider {
            Some(p) => p,
            None => {
                let d = defaults.default.unwrap_or_default();
                if deny.contains(&d) {
                    if own_deny.is_some() && defaults.default.is_none() {
                        return Err(format!(
                            "{id}: `agents_deny` lists {}, the default adapter; name another with `provider`",
                            d.name()
                        ));
                    }
                    // The daemon's default is denied here: the first adapter that is not.
                    crate::adapter_registry::ADAPTERS
                        .iter()
                        .map(|a| Provider::from_registered(a.name))
                        .find(|p| !deny.contains(p))
                        .ok_or_else(|| format!("{id}: `agents_deny` lists every adapter"))?
                } else {
                    d
                }
            }
        };
        if own_deny.is_some() && deny.contains(&default) {
            return Err(format!(
                "{id}: `agents_deny` lists {}, the project's default adapter (`provider`)",
                default.name()
            ));
        }
        let mut all = vec![default];
        for a in crate::adapter_registry::ADAPTERS {
            let p = Provider::from_registered(a.name);
            if p != default && !deny.contains(&p) {
                all.push(p);
            }
        }
        return Ok((all, ack, deny, false));
    };
    let agents = provider_list(&ctx, "agents", item)?;
    if agents.is_empty() {
        return Err(format!(
            "{id}: `agents` is empty; list at least one adapter"
        ));
    }
    if let Some(p) = own_deny
        .as_ref()
        .and_then(|d| agents.iter().find(|a| d.contains(a)))
    {
        return Err(format!(
            "{id}: `agents` and `agents_deny` both list {}",
            p.name()
        ));
    }
    if let Some(p) = provider {
        if p != agents[0] {
            return Err(format!(
                "{id}: `provider` is {} but `agents` starts with {}; the first of `agents` is the preferred adapter, so drop `provider` or make them agree",
                p.name(),
                agents[0].name()
            ));
        }
    }
    for p in &agents[1..] {
        let caps = (crate::adapter_registry::desc(*p).bare)().capabilities();
        let key = format!("{}-without-guard-hook", p.name());
        if !caps.guard_hook && !ack.contains(&key) {
            return Err(format!(
                "{id}: `agents` lists {0}, whose steps run without MASON's command guard hook (only the {0} sandbox guards them); add `agents_ack = [\"{key}\"]` to accept that for this project",
                p.name()
            ));
        }
    }
    Ok((agents, ack, deny, true))
}

/// `network` and `network_hosts` of the project file.
fn parse_network(
    id: &str,
    doc: &DocumentMut,
    agents: &[Provider],
    sandbox: mason_adapters::sandbox::SandboxKind,
) -> Result<Option<Vec<String>>, String> {
    let hosts: Option<Vec<String>> = match doc.get("network_hosts") {
        None => None,
        Some(v) => {
            let list = v
                .as_array()
                .ok_or_else(|| format!("{id}: `network_hosts` must be a list of host names"))?;
            let mut out = vec![];
            for x in list {
                let h = x
                    .as_str()
                    .ok_or_else(|| format!("{id}: `network_hosts` holds host names (strings)"))?;
                mason_adapters::egress::parse_entry(h)
                    .map_err(|e| format!("{id}: `network_hosts`: {e}"))?;
                out.push(h.to_string());
            }
            Some(out)
        }
    };
    match doc.get("network").map(|v| v.as_str()) {
        None | Some(Some("none")) => Ok(None),
        Some(Some("allowlist")) => {
            if sandbox != mason_adapters::sandbox::SandboxKind::SandboxExec {
                return Err(format!(
                    "{id}: `network = \"allowlist\"` needs `sandbox = \"sandbox-exec\"` (nothing else enforces it yet)"
                ));
            }
            Ok(Some(hosts.unwrap_or_else(|| {
                // Every listed adapter's model API, then GitHub once.
                let mut v: Vec<String> = vec![];
                for p in agents {
                    for h in default_network_hosts(*p) {
                        if !v.contains(&h) {
                            v.push(h);
                        }
                    }
                }
                v
            })))
        }
        Some(_) => Err(format!("{id}: `network` is `none` or `allowlist`")),
    }
}

/// `[agent]` of the project file: `(user_skills_off, user_memory, commit_credit_off)`.
fn parse_agent_table(id: &str, doc: &DocumentMut) -> Result<(bool, bool, bool), String> {
    let Some(item) = doc.get("agent") else {
        return Ok((false, false, false));
    };
    let table = item
        .as_table_like()
        .ok_or_else(|| format!("{id}: `[agent]` is a table"))?;
    let (mut off, mut memory, mut no_credit) = (false, false, false);
    for (k, v) in table.iter() {
        if k == "commit_credit" {
            no_credit = match v.as_str() {
                Some("require") => false,
                Some("off") => true,
                _ => {
                    return Err(format!(
                        "{id}: `[agent] commit_credit` is \"require\" or \"off\""
                    ))
                }
            };
            continue;
        }
        match (k, v.as_bool()) {
            ("user_skills", Some(on)) => off = !on,
            ("user_memory", Some(on)) => memory = on,
            ("user_skills" | "user_memory", None) => {
                return Err(format!("{id}: `[agent] {k}` is `true` or `false`"))
            }
            _ => return Err(format!("{id}: unknown key `[agent] {k}`")),
        }
    }
    Ok((off, memory, no_credit))
}

pub fn parse_agent(id: &str, doc: &DocumentMut) -> Result<AgentCfg, String> {
    parse_agent_with(id, doc, &agent_defaults())
}

/// [`parse_agent`] with the daemon-wide defaults given.
pub fn parse_agent_with(
    id: &str,
    doc: &DocumentMut,
    defaults: &AgentDefaults,
) -> Result<AgentCfg, String> {
    let s = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(String::from);
    // `provider = "codex"`, or, when the file also holds `[provider.claude]`
    // mapping tables (TOML cannot hold both a string and a table under one
    // name), `[provider]` with `use = "codex"`. See `providers.rs`.
    let chosen = s("provider").or_else(|| {
        doc.get("provider")
            .and_then(|v| v.as_table_like())
            .and_then(|t| t.get("use"))
            .and_then(|v| v.as_str())
            .map(String::from)
    });
    let provider = match chosen.as_deref() {
        None => Provider::Claude,
        Some(o) => crate::adapter_registry::lookup(o).ok_or_else(|| {
            format!(
                "{id}: `provider` is {}, not {o:?}",
                crate::adapter_registry::names_text()
            )
        })?,
    };
    let (agents, agents_ack, agents_deny, agents_explicit) =
        parse_agents(id, doc, chosen.is_some().then_some(provider), defaults)?;
    let provider = agents[0];
    let preferred = (agents_explicit || chosen.is_some()).then_some(provider);
    let account = match doc.get("account") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .filter(|a| valid_id(a))
                .ok_or_else(|| format!("{id}: `account` is the name of a providers.toml account"))?
                .to_string(),
        ),
    };
    let accounts: Vec<String> =
        match doc.get("accounts") {
            None => vec![],
            Some(v) => {
                v.as_array()
                    .ok_or_else(|| format!("{id}: `accounts` must be a list of account names"))?
                    .iter()
                    .map(|x| {
                        x.as_str().filter(|a| valid_id(a)).map(String::from).ok_or_else(|| {
                    format!("{id}: `accounts` holds names of providers.toml accounts (strings)")
                })
                    })
                    .collect::<Result<_, _>>()?
            }
        };
    let mut min_tier = std::collections::BTreeMap::new();
    if let Some(item) = doc.get("min_tier") {
        let t = item
            .as_table_like()
            .ok_or_else(|| format!("{id}: `[min_tier]` is a table of step = tier"))?;
        for (step, v) in t.iter() {
            let tier = v
                .as_str()
                .filter(|x| crate::providers::Tier::parse(x).is_some())
                .ok_or_else(|| {
                    format!("{id}: `[min_tier] {step}` is frontier, strong, basic or local")
                })?;
            min_tier.insert(step.to_string(), tier.to_string());
        }
    }
    let ladder: Vec<String> = match doc.get("ladder") {
        None => vec![],
        Some(v) => v
            .as_array()
            .ok_or_else(|| format!("{id}: `ladder` must be a list of model names"))?
            .iter()
            .map(|x| {
                x.as_str()
                    .filter(|m| !m.trim().is_empty())
                    .map(String::from)
                    .ok_or_else(|| format!("{id}: `ladder` holds model names (strings)"))
            })
            .collect::<Result<_, _>>()?,
    };
    let escalate_model = match doc.get("escalate_model") {
        None => (provider == Provider::Claude).then(|| "opus".to_string()),
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| format!("{id}: `escalate_model` is a model name, or \"\" for none"))?
                .trim()
                .to_string(),
        )
        .filter(|m| !m.is_empty()),
    };
    let develop_attempts = match doc.get("develop_attempts") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{id}: `develop_attempts` is `true` or `false`"))?,
    };
    let text_of = |k: &str, what: &str| match doc.get(k) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(|x| Some(x.to_string()))
            .ok_or_else(|| format!("{id}: `{k}` is {what}")),
    };
    let attempt_b_account = text_of("attempt_b_account", "the name of a providers.toml account")?;
    if attempt_b_account.as_deref().is_some_and(|a| !valid_id(a)) {
        return Err(format!(
            "{id}: `attempt_b_account` is the name of a providers.toml account"
        ));
    }
    let attempt_b_model = text_of("attempt_b_model", "a model name")?;
    let attempt_b_effort = text_of("attempt_b_effort", "an effort")?;
    let llm_policy = match doc.get("llm_policy") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .and_then(crate::proxy::Policy::parse)
                .ok_or_else(|| {
                    format!("{id}: `llm_policy` is \"fiscal-restraint\" or \"speed\"")
                })?,
        ),
    };
    let llm_routing = match doc.get("llm_routing") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .and_then(crate::proxy::Routing::parse)
                .ok_or_else(|| {
                    format!(
                        "{id}: `llm_routing` is \"preferred-always\", \"preferred-normally\", \"preferred\" or \"balanced\""
                    )
                })?,
        ),
    };
    let sandbox = match s("sandbox") {
        None => Default::default(),
        Some(v) => {
            mason_adapters::sandbox::SandboxKind::parse(&v).map_err(|e| format!("{id}: {e}"))?
        }
    };
    let network_allow = parse_network(id, doc, &agents, sandbox)?;
    let (user_skills_off, user_memory, commit_credit_off) = parse_agent_table(id, doc)?;
    Ok(AgentCfg {
        agents,
        agents_ack,
        agents_deny,
        agents_explicit,
        develop_attempts,
        attempt_b_account,
        attempt_b_model,
        attempt_b_effort,
        llm_policy,
        llm_routing,
        network_allow,
        user_skills_off,
        user_memory,
        commit_credit_off,
        provider,
        preferred,
        escalate_model,
        account,
        accounts,
        min_tier,
        codex_bin: s("codex_bin").map(PathBuf::from),
        agy_bin: s("agy_bin").map(PathBuf::from),
        opencode_bin: s("opencode_bin").map(PathBuf::from),
        copilot_bin: s("copilot_bin").map(PathBuf::from),
        ladder,
        max_retries: doc
            .get("max_retries")
            .and_then(|v| v.as_integer())
            .map_or(1, |n| n.clamp(0, 5) as u32),
        sandbox,
    })
}

/// The switch of the `[diagnose]` table of `daemon.toml`; its two limits are `diagproblem`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnoseSwitch {
    /// Apply a red base's recommended rerun or code fix without asking (true); a switch and not
    /// only a default, because the owner must be able to stop automatic fixes without a new build.
    pub apply_base_fixes: bool,
}

impl DiagnoseSwitch {
    /// On when absent. A file or a value that cannot be read turns it off.
    pub fn parse(text: &str) -> DiagnoseSwitch {
        let apply_base_fixes = text.parse::<toml_edit::DocumentMut>().is_ok_and(|doc| {
            doc.get("diagnose")
                .and_then(|t| t.get("apply_base_fixes"))
                .is_none_or(|v| v.as_bool() == Some(true))
        });
        DiagnoseSwitch { apply_base_fixes }
    }
}

/// `[self]` of the project file (Part 13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfCfg {
    /// More globs to protect, added to the compiled list (never removing from it).
    pub protect: Vec<String>,
    /// Self-tasks that may be open (not landed, failed or cancelled) at once.
    pub max_open: u32,
    /// Self-tasks that may be filed in a week.
    pub per_week: u32,
    /// Agent steps self-tasks may start per period: the cap on spend. (Token cost is
    /// not recorded yet, so steps are the measure.)
    pub max_steps: u32,
    pub period_h: u64,
    /// After a rollback, no self-task is filed for this long.
    pub cooldown_h: u64,
    /// What a change to a protected file, or one that weakens a check, does at landing.
    pub holds: Holds,
    /// Who judges a protected change first under `holds = "owner"` (#2939).
    pub review: ReviewBy,
    /// `[self] review_model`: an explicit model for the trust reviewer, instead of the `strong`
    /// tier's.
    pub review_model: Option<String>,
}

/// `[self] review`: who looks at a protected change before the owner is asked (#2939).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReviewBy {
    /// A strong reviewing model judges it; the owner is asked only when it objects, is unsure
    /// or cannot run. The default of a `[self]` project.
    #[default]
    Agent,
    /// The owner is asked first, as before.
    Owner,
}

/// `[self] holds`: who judges a change to MASON's own rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Holds {
    /// The task waits for the owner's approval of the diff, unless the owner approved its
    /// protected file changes in advance (`mason task approve-protected`). The advance approval
    /// never covers a weakening finding or an unreadable change. The default (#2381).
    #[default]
    Owner,
    /// Nobody waits (an explicit `holds = "review"`). A change that weakens a check goes back
    /// to development with what was found; one that only touches a protected file lands once
    /// its tests and review are green, and the record keeps what it touched. An unreadable
    /// change still waits for the owner.
    Review,
}

fn parse_self(id: &str, doc: &DocumentMut) -> Result<Option<SelfCfg>, String> {
    let Some(t) = doc.get("self").and_then(|v| v.as_table_like()) else {
        return Ok(None);
    };
    let int = |k: &str, d: u64| -> Result<u64, String> {
        match t.get(k) {
            None => Ok(d),
            Some(v) => v
                .as_integer()
                .filter(|n| *n >= 1)
                .map(|n| n as u64)
                .ok_or_else(|| format!("{id}: `[self] {k}` must be a whole number from 1")),
        }
    };
    let protect: Vec<String> = match t.get("protect") {
        None => vec![],
        Some(v) => v
            .as_array()
            .ok_or_else(|| format!("{id}: `[self] protect` must be a list of globs"))?
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
    };
    Ok(Some(SelfCfg {
        protect,
        max_open: int("max_open", 3)? as u32,
        per_week: int("per_week", 10)? as u32,
        max_steps: int("max_steps", 40)? as u32,
        period_h: int("period_h", 24)?,
        cooldown_h: int("cooldown_h", 24)?,
        holds: match t.get("holds").and_then(|v| v.as_str()) {
            None | Some("owner") => Holds::Owner,
            Some("review") => Holds::Review,
            Some(other) => {
                return Err(format!(
                    "{id}: `[self] holds` must be \"review\" or \"owner\", not {other:?}"
                ))
            }
        },
        review: match t.get("review").and_then(|v| v.as_str()) {
            None | Some("agent") => ReviewBy::Agent,
            Some("owner") => ReviewBy::Owner,
            Some(other) => {
                return Err(format!(
                    "{id}: `[self] review` must be \"agent\" or \"owner\", not {other:?}"
                ))
            }
        },
        review_model: t
            .get("review_model")
            .and_then(|v| v.as_str())
            .filter(|m| !m.trim().is_empty())
            .map(String::from),
    }))
}

/// `[host]`, `[ci]` and `[tracker]` of the project file. Credentials are
/// references (`env:NAME`, `file:/path`), never values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServicesCfg {
    pub host: Option<HostCfg>,
    pub ci: Option<CiCfg>,
    pub tracker: Option<TrackerCfg>,
    /// `[release]`: how a release is built (task 1687).
    pub release: Option<ReleaseCfg>,
    /// `[remote_runs]`: where a run may go instead of this machine (#697).
    pub remote: Option<RemoteCfg>,
    /// `[placement] mode`: the placement mode of a project that need not have a
    /// `[remote_runs]` (#1150). `[remote_runs] mode` wins over it.
    pub placement: Option<String>,
    /// `[services.crash]`: the crash service whose new and regressed issues become
    /// proposed tasks (s1418).
    pub crash: Option<CrashCfg>,
    /// `[services.secrets]`: the token that lists secret and variable names, so owner-action
    /// tasks close themselves (#1694).
    pub secrets: Option<SecretsCfg>,
    /// `[announce.<train>]`: chat webhook posts about builds, by train name (#1706).
    pub announce: std::collections::BTreeMap<String, AnnounceCfg>,
}

/// `[announce.<train>]` of the project file. Both posts are off unless switched on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnounceCfg {
    /// `env:NAME` or `file:/path` holding the webhook URL; never the URL itself.
    pub webhook: String,
    /// Post when a build is ready for testers.
    pub ready: bool,
    /// Post when a build is recorded as public.
    pub public: bool,
    pub format: mason_releases::announce::Format,
}

/// `[services.secrets]` of the project file. Names only are ever read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsCfg {
    pub api: String,
    /// `owner/name`.
    pub repo: String,
    /// `env:NAME` or `file:/path`, a token allowed to list secrets (`Secrets: read`).
    pub token: String,
    /// Seconds between two re-checks of the open owner-action tasks.
    pub recheck_s: u64,
}

/// `[release]` of the project file: a plugin, or GitHub Actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseCfg {
    Plugin {
        name: String,
    },
    /// `kind = "script"`: the project's own release script (task 1688). `exit` is
    /// `[release.exit]`: exit code to outcome.
    Script {
        command: String,
        watch: String,
        /// `dry_run_command`: what `mason release start --dry-run` runs, with every store
        /// upload skipped. None: the train has no safe dry run.
        dry_run_command: Option<String>,
        exit: mason_adapter_api::release_script::ExitTable,
    },
    /// Release workflows on GitHub Actions (task 1689).
    GithubActions {
        api: String,
        repo: String,
        token: String,
        train: mason_adapters::github_release::Train,
        /// `[release.local]`: how a job GitHub dropped is built on this Mac (task 4335). Only
        /// the machine's registration file has it: it names commands run with signing keys.
        local: Option<crate::releases::local_job::LocalCfg>,
    },
}

/// `[services.crash]` of the project file. Sentry is the only kind so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashCfg {
    pub api: String,
    /// The organization's and the project's slugs.
    pub org: String,
    pub project: String,
    /// `env:NAME` or `file:/path`.
    pub token: String,
    /// Seconds between two looks.
    pub poll_s: u64,
}

/// `[remote_runs]` of the project file: runs of suites and checks on GitHub Actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCfg {
    pub api: String,
    /// `owner/name`.
    pub repo: String,
    /// `env:NAME` or `file:/path`.
    pub token: String,
    /// The workflow file on the base branch that runs on `mason/run/**`.
    pub workflow: String,
    /// What a job runs on when the decision names nothing else.
    pub runs_on: String,
    /// Seconds a run may wait for a runner before it counts as an outage.
    pub pickup_timeout_s: u64,
    /// `favor-local` (#832): a run whose wait for this machine's slots passes this many seconds
    /// may start on GitHub instead.
    pub spill_after_s: u64,
    /// Debt payments hold at most this many `gha` units in all at once, and a debt of a sharded
    /// suite runs as at most this many shards (`[remote_runs] debt_units`, default 4).
    pub debt_units: u32,
    /// `gha` units kept for landing's runs: other work never holds the last of them
    /// (`[remote_runs] landing_units`, default 1; 0 keeps none).
    pub landing_units: u32,
    /// `favor-remote` (#833): GitHub is overloaded when the account has more than this many
    /// jobs queued.
    pub remote_queue_max: u32,
    /// With `fallback = "local"` a run that cannot go remote runs here instead.
    pub fallback_local: bool,
    /// The project's placement mode (#831): `[remote_runs] mode`, else the old `fallback` (`local`
    /// is `favor-remote`, `none` is `remote`). `None`: the project follows the global mode.
    pub mode: Option<String>,
    /// `test_env = { MASON_X = "v" }`: variables every run's `run.json` carries to the runner
    /// (only `MASON_*` names reach it). The owner's configuration.
    pub test_env: Vec<(String, String)>,
    /// `prefer = "nodes" | "github"`: overrides `[nodes] prefer` for this project (#2029).
    pub prefer: Option<Prefer>,
    /// `overflow = false`: under `favor-local` a busy or held machine never sends a run to
    /// GitHub; it waits here (a node may still take it). `github_only` suites and suites whose
    /// own `runs_on` needs an OS this Mac lacks still go. Default `true`.
    pub overflow: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCfg {
    Github {
        api: String,
        repo: String,
        token: String,
        /// `required_checks`: check or status names a pull request needs green (PR modes).
        required_checks: Vec<String>,
    },
    /// An approved project extension that provides `adapter:host:<name>` (`kind = "plugin:<name>"`).
    Plugin { name: String },
    /// A bare repository and a directory of files standing in for a host (tests).
    Fake {
        dir: PathBuf,
        remote: PathBuf,
        checks: Option<String>,
        require_approval: bool,
        merge_queue: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiCfg {
    pub kind: CiKind,
    /// Seconds between looks at a run.
    pub poll_s: u64,
    /// Give up on a run after this long.
    pub timeout_s: u64,
    /// Tell the owner when a pending run's jobs have not changed for this long (seconds;
    /// `0`: never). A landing run with every job still queued is first dispatched again, once
    /// per batch (s1470); otherwise only an alert. No verdict changes.
    pub stuck_after_s: u64,
    /// Tell infrastructure reds from real ones (`github-actions` only): only infrastructure
    /// is rerun, a real red goes back to the tasks at once. Off by default.
    pub infra_judge: bool,
    /// `required`: the jobs a landing's CI must show passed, `<workflow name or file>/<job name>`
    /// (a bare job name or a commit status context also counts). Empty: only `workflow` and
    /// "something passed" are asked (`github-actions` only).
    pub required: Vec<String>,
    /// Log phrases that also mean infrastructure, added to the built-in list.
    pub infra_patterns: Vec<String>,
    /// The largest file MASON fetches from CI for a task, in MB (`fetch_file_mb`, 50): an
    /// artifact's zip, one file in it, or a job's log.
    pub fetch_file_mb: u64,
    /// The most CI files one task keeps, in MB (`fetch_task_mb`, 200).
    pub fetch_task_mb: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CiKind {
    /// An approved project extension that provides `adapter:ci:<name>` (`kind = "plugin:<name>"`).
    Plugin { name: String },
    GithubActions {
        api: String,
        repo: String,
        token: String,
        workflow: Option<String>,
    },
    Command {
        trigger: String,
        status: String,
        /// Cancels a run MASON stops waiting on; optional.
        cancel: Option<String>,
        /// Reruns the failed jobs of a run; optional.
        rerun: Option<String>,
        cwd: PathBuf,
    },
    /// Jenkins: a parameterised job taking `REF` and `SHA`.
    Jenkins {
        url: String,
        job: String,
        token: String,
        user: Option<String>,
        crumb: bool,
    },
    /// Trigger and status, each a command or a URL.
    Generic {
        trigger: mason_adapters::generic::Half,
        status: mason_adapters::generic::Half,
        cwd: PathBuf,
        token: Option<String>,
    },
}

/// What an imported issue becomes. Set only in the machine-side project config
/// (never by an issue's own text). Decision 0046.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportAs {
    /// Waits for the owner's approval before it starts.
    #[default]
    Proposed,
    /// Starts at once, as before.
    Queued,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackerCfg {
    /// `kind = "plugin:<name>"`: an approved project extension that provides
    /// `adapter:tracker:<name>`; `api`, `repo` and `token` are then empty.
    pub plugin: Option<String>,
    pub api: String,
    pub repo: String,
    pub token: String,
    /// The label the owner puts on an outside issue to have it imported.
    pub label: String,
    pub interval_s: u64,
    /// A reference to the webhook secret (`env:`/`file:`), when a relay delivers.
    pub webhook_secret: Option<String>,
    /// `proposed` (default) or `queued`.
    pub import_as: ImportAs,
    /// When true an issue is imported only if it carries `label`, whoever filed it (a
    /// tracker shared with another pipeline). Default false: the owner's issues also import.
    pub require_label: bool,
    /// Label globs (`*`): an unadmitted issue carrying one is counted as filtered and never
    /// listed as an intake candidate. Default empty.
    pub ignore_labels: Vec<String>,
    /// Authors whose unadmitted issues are filtered the same way. Default empty.
    pub ignore_authors: Vec<String>,
    /// The owner's logins on this tracker. An issue or reply by one of them, or by the
    /// token's own account, is the owner's; anyone else's is an outsider's. Default empty.
    pub owner_logins: Vec<String>,
    /// `auto` (default) or `off`: whether a task that enters `Proposed` from the tracker is
    /// refined by a read-only session (#1749).
    pub refine: RefineMode,
    /// The most automatic refine runs per issue, the first included. Default 3.
    pub refine_max: u32,
    /// Seconds after the last change (issue edit, owner note, reporter reply) before a
    /// re-refine. Default 300.
    pub refine_quiet_s: u64,
    /// Days a task may wait on the reporter's answer before the Intake page flags it (#1751).
    /// Default 14.
    pub reply_wait_days: u64,
}

/// `[tracker] refine`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RefineMode {
    #[default]
    Auto,
    Off,
}

impl Default for TrackerCfg {
    fn default() -> TrackerCfg {
        TrackerCfg {
            plugin: None,
            api: String::new(),
            repo: String::new(),
            token: String::new(),
            label: "mason".into(),
            interval_s: 60,
            webhook_secret: None,
            import_as: ImportAs::default(),
            require_label: false,
            ignore_labels: vec![],
            ignore_authors: vec![],
            owner_logins: vec![],
            refine: RefineMode::Auto,
            refine_max: 3,
            refine_quiet_s: 300,
            reply_wait_days: 14,
        }
    }
}

/// The extension named by `kind = "plugin:<name>"`, if that is what `kind` says.
fn plugin_name(kind: &str) -> Option<&str> {
    kind.strip_prefix("plugin:")
        .filter(|n| crate::config::valid_id(n))
}

/// `[release.exit]`: integer codes 0-255 to `done`, `failed-before-upload`,
/// `failed-after-upload` or `unconfirmed`. Required, and not empty.
fn parse_exit_table(
    id: &str,
    t: &dyn toml_edit::TableLike,
) -> Result<mason_adapter_api::release_script::ExitTable, String> {
    use mason_adapter_api::release_script::{ExitTable, ScriptOutcome};
    let x = t
        .get("exit")
        .and_then(|v| v.as_table_like())
        .filter(|x| x.iter().next().is_some())
        .ok_or_else(|| format!("{id}: `[release.exit]` is required (exit code = outcome)"))?;
    let mut rows = Vec::new();
    for (k, v) in x.iter() {
        let code: i32 = k
            .parse()
            .ok()
            .filter(|c| (0..=255).contains(c))
            .ok_or_else(|| format!("{id}: `[release.exit]` key {k:?} is not an exit code 0-255"))?;
        let o = v.as_str().and_then(ScriptOutcome::parse).ok_or_else(|| {
            format!("{id}: `[release.exit] {k}` is `done`, `failed-before-upload`, `failed-after-upload` or `unconfirmed`")
        })?;
        rows.push((code, o));
    }
    Ok(ExitTable(rows))
}

/// The train of `[release] kind = "github-actions"`: `workflows` (required) and `best_effort`
/// (file names), `trigger` (`dispatch`, the default, or `tag`), `[release.inputs]` (the names
/// of the dispatch inputs `version`, `build`, `ref`, `dry_run`) and `[release.steps]` (a job
/// or step name = a release step).
fn parse_train(
    id: &str,
    t: &dyn toml_edit::TableLike,
) -> Result<mason_adapters::github_release::Train, String> {
    use mason_adapters::github_release::*;
    let list = |k: &str| -> Result<Vec<String>, String> {
        match t.get(k) {
            None => Ok(vec![]),
            Some(v) => v
                .as_array()
                .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect())
                .ok_or_else(|| format!("{id}: `[release] {k}` is a list of workflow file names")),
        }
    };
    let mut workflows: Vec<TrainWorkflow> = list("workflows")?
        .into_iter()
        .map(|file| TrainWorkflow {
            file,
            required: true,
        })
        .collect();
    workflows.extend(list("best_effort")?.into_iter().map(|file| TrainWorkflow {
        file,
        required: false,
    }));
    let dispatch = match t.get("trigger").and_then(|v| v.as_str()) {
        None | Some("dispatch") => true,
        Some("tag") => false,
        Some(o) => {
            return Err(format!(
                "{id}: `[release] trigger` is `dispatch` or `tag`, not {o:?}"
            ))
        }
    };
    let name = |k: &str| {
        t.get("inputs")
            .and_then(|v| v.as_table_like())
            .and_then(|i| i.get(k))
            .and_then(|v| v.as_str())
            .map(String::from)
    };
    let mut steps = vec![];
    if let Some(st) = t.get("steps").and_then(|v| v.as_table_like()) {
        for (k, v) in st.iter() {
            let v = v.as_str().ok_or_else(|| {
                format!("{id}: `[release.steps] {k}` is the name of a release step")
            })?;
            steps.push((k.to_string(), v.to_string()));
        }
    }
    let train = Train {
        workflows,
        dispatch,
        inputs: TrainInputs {
            version: name("version"),
            build: name("build"),
            git_ref: name("ref"),
            dry_run: name("dry_run"),
        },
        steps,
    };
    train
        .check()
        .map_err(|e| format!("{id}: `[release]` {e}"))?;
    Ok(train)
}

/// `[release.local]` (task 4335): `env_file`, and per job of `[release.steps]` a `command`,
/// the `files` it makes, the jobs it `needs`, the `artifact` its files stand in for, a
/// `time_limit` (default 60m), `uploads = true` when its command uploads to a store and
/// `marks_upload = true` when it says when it starts to.
fn parse_local_release(
    id: &str,
    t: &dyn toml_edit::TableLike,
    steps: &[(String, String)],
) -> Result<Option<crate::releases::local_job::LocalCfg>, String> {
    use crate::releases::local_job::{LocalCfg, Recipe};
    let Some(local) = t.get("local") else {
        return Ok(None);
    };
    let bad = |m: String| format!("{id}: `[release.local]` {m}");
    let local = local
        .as_table_like()
        .ok_or_else(|| bad("is a table".into()))?;
    let env_file = local
        .get("env_file")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| bad("needs `env_file`, an absolute path".into()))?;
    let mut jobs = std::collections::BTreeMap::new();
    let table = local.get("jobs").and_then(|v| v.as_table_like());
    for (name, v) in table.map(|t| t.iter()).into_iter().flatten() {
        let at = |m: &str| bad(format!("job {name:?} {m}"));
        if !steps.iter().any(|(k, _)| k == name) {
            return Err(at("is not a name `[release.steps]` maps"));
        }
        let j = v.as_table_like().ok_or_else(|| at("is a table"))?;
        let command = j
            .get("command")
            .and_then(|v| v.as_str())
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| at("needs a `command`"))?
            .to_string();
        let list = |key: &str, what: &str| -> Result<Vec<String>, String> {
            match j.get(key) {
                None => Ok(vec![]),
                Some(v) => v
                    .as_array()
                    .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect())
                    .ok_or_else(|| at(what)),
            }
        };
        let files = list("files", "`files` is a list of paths")?;
        let needs = list("needs", "`needs` is a list of job names")?;
        if needs.iter().any(|n| n == name) {
            return Err(at("`needs` itself"));
        }
        let yes = |key: &str| j.get(key).and_then(|v| v.as_bool()) == Some(true);
        let time_limit = match j.get("time_limit") {
            None => std::time::Duration::from_secs(3600),
            Some(v) => v
                .as_str()
                .and_then(mason_definition::model::parse_duration)
                .filter(|d| !d.is_zero())
                .ok_or_else(|| at("`time_limit` is a duration such as \"45m\""))?,
        };
        jobs.insert(
            name.to_string(),
            Recipe {
                command,
                files,
                time_limit,
                uploads: yes("uploads"),
                marks_upload: yes("marks_upload"),
                needs,
                artifact: j.get("artifact").and_then(|v| v.as_str()).map(String::from),
            },
        );
    }
    if jobs.is_empty() {
        return Err(bad("names no job".into()));
    }
    Ok(Some(LocalCfg { env_file, jobs }))
}

fn parse_services(id: &str, doc: &DocumentMut) -> Result<ServicesCfg, String> {
    let table = |k: &str| doc.get(k).and_then(|v| v.as_table_like());
    let get =
        |t: &dyn toml_edit::TableLike, k: &str| t.get(k).and_then(|v| v.as_str()).map(String::from);
    let need = |t: &dyn toml_edit::TableLike, sec: &str, k: &str| {
        get(t, k)
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("{id}: `[{sec}] {k}` is required"))
    };
    let token = |t: &dyn toml_edit::TableLike, sec: &str| -> Result<String, String> {
        let v = need(t, sec, "token")?;
        if v.starts_with("env:") || v.starts_with("file:") {
            Ok(v)
        } else {
            Err(format!("{id}: `[{sec}] token` is a reference, `env:NAME` or `file:/path`, never the token itself"))
        }
    };
    let int = |t: &dyn toml_edit::TableLike, k: &str, d: u64| {
        t.get(k)
            .and_then(|v| v.as_integer())
            .map_or(d, |n| n.max(1) as u64)
    };
    let strings = |t: &dyn toml_edit::TableLike, k: &str| -> Vec<String> {
        t.get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let api = |t: &dyn toml_edit::TableLike| {
        get(t, "api").unwrap_or_else(|| "https://api.github.com".into())
    };
    let mut out = ServicesCfg::default();
    if let Some(t) = table("release") {
        out.release = Some(match need(t, "release", "kind")?.as_str() {
            "script" => ReleaseCfg::Script {
                command: need(t, "release", "command")?,
                watch: need(t, "release", "watch")?,
                dry_run_command: get(t, "dry_run_command").filter(|v| !v.trim().is_empty()),
                exit: parse_exit_table(id, t)?,
            },
            o if plugin_name(o).is_some() => ReleaseCfg::Plugin {
                name: plugin_name(o).unwrap_or_default().to_string(),
            },
            "github-actions" => {
                let train = parse_train(id, t)?;
                ReleaseCfg::GithubActions {
                    api: api(t),
                    repo: need(t, "release", "repo")?,
                    token: token(t, "release")?,
                    local: parse_local_release(id, t, &train.steps)?,
                    train,
                }
            }
            o => {
                return Err(format!(
                    "{id}: `[release] kind` is `script`, `plugin:<name>` or `github-actions`, not {o:?}"
                ))
            }
        });
    }
    if let Some(t) = table("host") {
        out.host = Some(match need(t, "host", "kind")?.as_str() {
            "github" => HostCfg::Github {
                api: api(t),
                repo: need(t, "host", "repo")?,
                token: token(t, "host")?,
                required_checks: strings(t, "required_checks"),
            },
            "fake" => HostCfg::Fake {
                dir: need(t, "host", "dir")?.into(),
                remote: need(t, "host", "remote")?.into(),
                checks: get(t, "checks"),
                require_approval: t
                    .get("require_approval")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                merge_queue: t
                    .get("merge_queue")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            },
            o if plugin_name(o).is_some() => HostCfg::Plugin {
                name: plugin_name(o).unwrap_or_default().to_string(),
            },
            o => {
                return Err(format!(
                    "{id}: `[host] kind` is `github`, `fake` or `plugin:<name>`, not {o:?}"
                ))
            }
        });
    }
    if let Some(t) = table("ci") {
        let kind = match need(t, "ci", "kind")?.as_str() {
            "github-actions" => CiKind::GithubActions {
                api: api(t),
                repo: need(t, "ci", "repo")?,
                token: token(t, "ci")?,
                workflow: get(t, "workflow"),
            },
            "command" => CiKind::Command {
                trigger: need(t, "ci", "trigger")?,
                status: need(t, "ci", "status")?,
                cancel: get(t, "cancel"),
                rerun: get(t, "rerun"),
                cwd: get(t, "cwd").map_or_else(|| PathBuf::from("."), PathBuf::from),
            },
            "jenkins" => CiKind::Jenkins {
                url: need(t, "ci", "url")?,
                job: need(t, "ci", "job")?,
                token: token(t, "ci")?,
                user: get(t, "user"),
                crumb: t.get("crumb").and_then(|v| v.as_bool()).unwrap_or(false),
            },
            "generic" => {
                use mason_adapters::generic::Half;
                let half = |c: &str, u: &str| -> Result<Half, String> {
                    match (get(t, c), get(t, u)) {
                        (Some(c), None) if !c.trim().is_empty() => Ok(Half::Command(c)),
                        (None, Some(u)) if !u.trim().is_empty() => Ok(Half::Url(u)),
                        _ => Err(format!(
                            "{id}: `[ci]` needs exactly one of `{c}` (a command) or `{u}` (a URL)"
                        )),
                    }
                };
                let (trigger, status) = (half("trigger", "trigger_url")?, half("status", "status_url")?);
                let tok = get(t, "token");
                if tok
                    .as_ref()
                    .is_some_and(|v| !(v.starts_with("env:") || v.starts_with("file:")))
                {
                    return Err(format!(
                        "{id}: `[ci] token` is a reference, `env:NAME` or `file:/path`, never the token itself"
                    ));
                }
                CiKind::Generic {
                    trigger,
                    status,
                    cwd: get(t, "cwd").map_or_else(|| PathBuf::from("."), PathBuf::from),
                    token: tok,
                }
            }
            o if plugin_name(o).is_some() => CiKind::Plugin {
                name: plugin_name(o).unwrap_or_default().to_string(),
            },
            o => {
                return Err(format!(
                    "{id}: `[ci] kind` is `github-actions`, `jenkins`, `generic`, `command` or `plugin:<name>`, not {o:?}"
                ))
            }
        };
        let infra_judge = t
            .get("infra_judge")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if infra_judge && !matches!(kind, CiKind::GithubActions { .. }) {
            return Err(format!(
                "{id}: `[ci] infra_judge` works only with `kind = \"github-actions\"`"
            ));
        }
        let infra_patterns: Vec<String> = t
            .get("infra_patterns")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if !infra_patterns.is_empty() && !infra_judge {
            return Err(format!(
                "{id}: `[ci] infra_patterns` needs `infra_judge = true`"
            ));
        }
        let required = strings(t, "required");
        if !required.is_empty() && !matches!(kind, CiKind::GithubActions { .. }) {
            return Err(format!(
                "{id}: `[ci] required` works only with `kind = \"github-actions\"`"
            ));
        }
        out.ci = Some(CiCfg {
            required,
            infra_judge,
            infra_patterns,
            kind,
            fetch_file_mb: int(t, "fetch_file_mb", crate::cifiles::FILE_MB),
            fetch_task_mb: int(t, "fetch_task_mb", crate::cifiles::TASK_MB),
            poll_s: int(t, "poll_s", 20),
            timeout_s: int(t, "timeout_s", 7200),
            stuck_after_s: match t.get("stuck_after") {
                None => 1800,
                Some(v) => match (v.as_integer(), v.as_str()) {
                    (Some(n), _) if n >= 0 => n as u64,
                    (_, Some(s)) => match s.trim() {
                        "0" => 0,
                        s => mason_landing::config::parse_duration(s)
                            .map(|d| d.as_secs())
                            .ok_or_else(|| {
                                format!("{id}: `[ci] stuck_after` is a duration like \"30m\" or 0")
                            })?,
                    },
                    _ => {
                        return Err(format!(
                            "{id}: `[ci] stuck_after` is a duration like \"30m\" or 0"
                        ))
                    }
                },
            },
        });
    }
    if table("remote").is_some() {
        return Err(format!(
            "{id}: `[remote]` would clash with the git remote key `remote`; put remote-run settings under `[remote_runs]`"
        ));
    }
    if let Some(t) = table("remote_runs") {
        match need(t, "remote_runs", "kind")?.as_str() {
            "github-actions" => {}
            o => {
                return Err(format!(
                    "{id}: `[remote_runs] kind` is `github-actions`, not {o:?}"
                ))
            }
        }
        // The repository, token and API default to `[ci]`'s when that is GitHub Actions.
        let ci_gh = match out.ci.as_ref().map(|c| &c.kind) {
            Some(CiKind::GithubActions {
                api, repo, token, ..
            }) => Some((api.clone(), repo.clone(), token.clone())),
            _ => None,
        };
        let repo = match get(t, "repo") {
            Some(r) if !r.trim().is_empty() => r,
            _ => ci_gh
                .as_ref()
                .map(|c| c.1.clone())
                .ok_or_else(|| format!("{id}: `[remote_runs] repo` is required"))?,
        };
        let token = match get(t, "token") {
            Some(v) if v.starts_with("env:") || v.starts_with("file:") => v,
            Some(_) => {
                return Err(format!(
                    "{id}: `[remote_runs] token` is a reference, `env:NAME` or `file:/path`, never the token itself"
                ))
            }
            None => ci_gh
                .as_ref()
                .map(|c| c.2.clone())
                .ok_or_else(|| format!("{id}: `[remote_runs] token` is required"))?,
        };
        let fallback = match get(t, "fallback").as_deref() {
            None => None,
            Some(o @ ("none" | "local")) => Some(o.to_string()),
            Some(o) => {
                return Err(format!(
                    "{id}: `[remote_runs] fallback` is `local` or `none`, not {o:?}"
                ))
            }
        };
        let mode = match get(t, "mode").as_deref() {
            Some(m @ ("local" | "remote" | "favor-local" | "favor-remote")) => Some(m.to_string()),
            Some(o) => {
                return Err(format!(
                    "{id}: `[remote_runs] mode` is `local`, `remote`, `favor-local` or `favor-remote`, not {o:?}"
                ))
            }
            None => match fallback.as_deref() {
                Some("local") => Some("favor-remote".to_string()),
                Some(_) => Some("remote".to_string()),
                None => None,
            },
        };
        let fallback_local =
            fallback.as_deref() == Some("local") || mode.as_deref() == Some("favor-remote");
        out.remote = Some(RemoteCfg {
            api: get(t, "api")
                .or_else(|| ci_gh.map(|c| c.0))
                .unwrap_or_else(|| "https://api.github.com".into()),
            repo,
            token,
            workflow: get(t, "workflow").unwrap_or_else(|| "mason-run.yml".into()),
            runs_on: get(t, "runs_on").unwrap_or_else(|| "ubuntu-latest".into()),
            pickup_timeout_s: int(t, "pickup_timeout", 1200),
            spill_after_s: int(t, "spill_after", 120),
            debt_units: int(t, "debt_units", 4).max(1) as u32,
            // 0 is allowed (it keeps none), which `int` never returns; a negative value clamps
            // to it, and a value that is not a whole number is the default.
            landing_units: t
                .get("landing_units")
                .and_then(|v| v.as_integer())
                .map_or(1, |n| n.clamp(0, i64::from(u32::MAX)) as u32),
            remote_queue_max: int(t, "remote_queue_max", 4) as u32,
            fallback_local,
            mode,
            overflow: match t.get("overflow") {
                None => true,
                Some(v) => v.as_bool().ok_or_else(|| {
                    format!("{id}: `[remote_runs] overflow` is `true` or `false`")
                })?,
            },
            prefer: match get(t, "prefer").as_deref() {
                None => None,
                Some("nodes") => Some(Prefer::Nodes),
                Some("github") => Some(Prefer::Github),
                Some(o) => {
                    return Err(format!(
                        "{id}: `[remote_runs] prefer` is `nodes` or `github`, not {o:?}"
                    ))
                }
            },
            test_env: match t.get("test_env") {
                None => vec![],
                Some(v) => {
                    let bad = || {
                        format!("{id}: `[remote_runs] test_env` is a table of `MASON_*` names to strings")
                    };
                    let tb = v.as_table_like().ok_or_else(bad)?;
                    let mut out = Vec::new();
                    for (k, v) in tb.iter() {
                        let s = v.as_str().ok_or_else(bad)?;
                        if !k.starts_with("MASON_")
                            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        {
                            return Err(bad());
                        }
                        out.push((k.to_string(), s.to_string()));
                    }
                    out
                }
            },
        });
    }
    if let Some(t) = table("placement") {
        out.placement = match (t.get("mode"), get(t, "mode").as_deref()) {
            (None, _) => None,
            (_, Some(m @ ("local" | "remote" | "favor-local" | "favor-remote"))) => {
                Some(m.to_string())
            }
            (Some(v), _) => {
                return Err(format!(
                    "{id}: `[placement] mode` is `local`, `remote`, `favor-local` or `favor-remote`, not {}",
                    v.to_string().trim()
                ))
            }
        };
    }
    if let Some(t) = table("tracker") {
        let tracker_plugin = match need(t, "tracker", "kind")?.as_str() {
            "github" => None,
            o if plugin_name(o).is_some() => plugin_name(o).map(String::from),
            o => return Err(format!("{id}: `[tracker] kind` is `github` or `plugin:<name>` (the local tracker needs no section), not {o:?}")),
        };
        let secret = get(t, "webhook_secret");
        if secret
            .as_ref()
            .is_some_and(|s| !(s.starts_with("env:") || s.starts_with("file:")))
        {
            return Err(format!(
                "{id}: `[tracker] webhook_secret` is a reference, `env:NAME` or `file:/path`"
            ));
        }
        let import_as = match get(t, "import_as").as_deref() {
            None | Some("proposed") => ImportAs::Proposed,
            Some("queued") => ImportAs::Queued,
            Some(o) => {
                return Err(format!(
                    "{id}: `[tracker] import_as` is `proposed` or `queued`, not {o:?}"
                ))
            }
        };
        if t.get("import_as").is_some_and(|v| v.as_str().is_none()) {
            return Err(format!(
                "{id}: `[tracker] import_as` is `proposed` or `queued`"
            ));
        }
        let require_label = match t.get("require_label") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| format!("{id}: `[tracker] require_label` is `true` or `false`"))?,
        };
        let list = |key: &str| -> Result<Vec<String>, String> {
            let bad = || format!("{id}: `[tracker] {key}` is a list of strings");
            match t.get(key) {
                None => Ok(vec![]),
                Some(v) => v
                    .as_array()
                    .ok_or_else(bad)?
                    .iter()
                    .map(|x| x.as_str().map(String::from).ok_or_else(bad))
                    .collect(),
            }
        };
        let ignore_labels = list("ignore_labels")?;
        let ignore_authors = list("ignore_authors")?;
        let owner_logins = list("owner_logins")?;
        let refine = match get(t, "refine").as_deref() {
            None | Some("auto") => RefineMode::Auto,
            Some("off") => RefineMode::Off,
            Some(o) => {
                return Err(format!(
                    "{id}: `[tracker] refine` is `auto` or `off`, not {o:?}"
                ))
            }
        };
        if t.get("refine").is_some_and(|v| v.as_str().is_none()) {
            return Err(format!("{id}: `[tracker] refine` is `auto` or `off`"));
        }
        let count = |key: &str, default: u64, max: u64| -> Result<u64, String> {
            match t.get(key) {
                None => Ok(default),
                Some(v) => v
                    .as_integer()
                    .filter(|n| (0..=max as i64).contains(n))
                    .map(|n| n as u64)
                    .ok_or_else(|| {
                        format!("{id}: `[tracker] {key}` is a whole number from 0 to {max}")
                    }),
            }
        };
        let refine_max = count("refine_max", 3, 100)? as u32;
        let refine_quiet_s = count("refine_quiet_s", 300, 86_400)?;
        let reply_wait_days = count("reply_wait_days", 14, 3650)?;
        let (api, repo, token) = if tracker_plugin.is_some() {
            (String::new(), String::new(), String::new())
        } else {
            (api(t), need(t, "tracker", "repo")?, token(t, "tracker")?)
        };
        out.tracker = Some(TrackerCfg {
            plugin: tracker_plugin,
            api,
            repo,
            token,
            label: get(t, "label").unwrap_or_else(|| "mason".into()),
            interval_s: int(t, "interval_s", 60),
            webhook_secret: secret,
            import_as,
            require_label,
            ignore_labels,
            ignore_authors,
            owner_logins,
            refine,
            refine_max,
            refine_quiet_s,
            reply_wait_days,
        });
    }
    if let Some(v) = table("services").and_then(|s| s.get("crash")) {
        let sec = "services.crash";
        let t = v
            .as_table_like()
            .ok_or_else(|| format!("{id}: `[{sec}]` must be a table"))?;
        match need(t, sec, "kind")?.as_str() {
            "sentry" => {}
            o => return Err(format!("{id}: `[{sec}] kind` is `sentry`, not {o:?}")),
        }
        out.crash = Some(CrashCfg {
            api: get(t, "api").unwrap_or_else(|| "https://sentry.io".into()),
            org: need(t, sec, "org")?,
            project: need(t, sec, "project")?,
            token: token(t, sec)?,
            poll_s: int(t, "poll_s", 900),
        });
    }
    if let Some(v) = table("services").and_then(|s| s.get("secrets")) {
        let sec = "services.secrets";
        let t = v
            .as_table_like()
            .ok_or_else(|| format!("{id}: `[{sec}]` must be a table"))?;
        out.secrets = Some(SecretsCfg {
            api: get(t, "api").unwrap_or_else(|| "https://api.github.com".into()),
            repo: need(t, sec, "repo")?,
            token: token(t, sec)?,
            recheck_s: int(t, "recheck_s", 900).max(1),
        });
    }
    if let Some(v) = doc.get("announce") {
        let tables = v
            .as_table_like()
            .ok_or_else(|| format!("{id}: `[announce]` must hold one table per train"))?;
        for (train, v) in tables.iter() {
            let sec = format!("announce.{train}");
            let t = v
                .as_table_like()
                .ok_or_else(|| format!("{id}: `[{sec}]` must be a table"))?;
            let flag = |k: &str| -> Result<bool, String> {
                match t.get(k) {
                    None => Ok(false),
                    Some(v) => v
                        .as_bool()
                        .ok_or_else(|| format!("{id}: `[{sec}] {k}` is true or false")),
                }
            };
            let webhook = need(t, &sec, "webhook")?;
            if !(webhook.starts_with("env:") || webhook.starts_with("file:")) {
                return Err(format!(
                    "{id}: `[{sec}] webhook` is a reference, `env:NAME` or `file:/path`, never the URL itself"
                ));
            }
            let format = match get(t, "format") {
                None => Default::default(),
                Some(f) => mason_releases::announce::Format::parse(&f).ok_or_else(|| {
                    format!("{id}: `[{sec}] format` is `text` or `discord`, not {f:?}")
                })?,
            };
            out.announce.insert(
                train.to_string(),
                AnnounceCfg {
                    webhook,
                    ready: flag("ready")?,
                    public: flag("public")?,
                    format,
                },
            );
        }
    }
    Ok(out)
}

impl ProjectCfg {
    /// A warning when the project is locked to one adapter or one account, so a task waiting at
    /// its limit cannot move. Never a refusal (task 3111).
    pub fn lock_warning(&self) -> Option<String> {
        let a = self.agent();
        let what = if let Some(acc) = &a.account {
            format!("account {acc}")
        } else if a.agents_explicit && a.adapters().len() == 1 {
            a.adapters()[0].name().to_string()
        } else {
            return None;
        };
        Some(format!(
            "{} only runs on {what}; a task waiting at its limit cannot move (`agents`/`account` in {}.toml)",
            self.id, self.id
        ))
    }

    /// What the owner is told while the project's agents run with no OS sandbox (s3643), with
    /// the line that turns it on; `None` when it is on. For `mason init`, New Project, Add
    /// Project, `mason doctor` and `mason project show`.
    pub fn sandbox_off_notice(&self) -> Option<String> {
        if self.agent().sandbox != mason_adapters::sandbox::SandboxKind::None {
            return None;
        }
        let native = if cfg!(target_os = "macos") {
            "sandbox-exec"
        } else {
            "bubblewrap"
        };
        Some(format!(
            "sandbox: off. An agent can read and change whatever you can (SSH keys, tokens, \
             other projects) with the network open, while it reads issue text. To turn it on, \
             add the line `sandbox = \"{native}\"` near the top of projects/{id}.toml (before any \
             [table]) and run `mason project reload --project {id}`. It is not yet tried with \
             the agent CLIs, and `swift test` and `uv run` fail under it (docs/stages/s3643.md)",
            id = self.id
        ))
    }

    /// The state of the project's OS sandbox in plain words (s3643), and whether it needs
    /// attention (on, with its binary missing from `path_var`, a `PATH` value). For
    /// `mason doctor` and `mason project show`.
    pub fn sandbox_report(&self, path_var: Option<&std::ffi::OsStr>) -> (bool, String) {
        use mason_adapters::sandbox::{require_in, SandboxKind};
        let a = self.agent();
        let name = match a.sandbox {
            SandboxKind::None => return (false, self.sandbox_off_notice().unwrap_or_default()),
            SandboxKind::SandboxExec => "sandbox-exec",
            SandboxKind::Bubblewrap => "bubblewrap",
        };
        if let Err(why) = require_in(a.sandbox, path_var) {
            return (
                true,
                format!("sandbox: {name}, but {why}. Agent steps are refused"),
            );
        }
        let network = if a.network_allow.is_some() {
            "network limited to the allowlist"
        } else {
            "network open"
        };
        (
            false,
            format!(
                "sandbox: {name}. Agent sessions write only to their worktree, the repository's \
                 .git and agent state, and cannot read credential stores, MASON's data and \
                 configuration or other projects' checkouts; {network}. MASON's own checks and \
                 suites are not sandboxed"
            ),
        )
    }

    /// One line per adapter the project's steps may run on, preferred first, saying which
    /// protections its steps run under (task 2195). For `mason doctor` and `mason project show`.
    pub fn agents_report(&self) -> Vec<String> {
        let a = self.agent();
        let sandbox = match a.sandbox {
            mason_adapters::sandbox::SandboxKind::None => "no OS sandbox".to_string(),
            k => format!("OS sandbox {k:?}"),
        };
        let egress = if a.network_allow.is_some() {
            "egress allowlist on"
        } else {
            "egress open"
        };
        let denied: Vec<String> = a
            .agents_deny
            .iter()
            .map(|p| format!("{}: denied (`agents_deny`)", p.name()))
            .collect();
        a.adapters()
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let caps = (crate::adapter_registry::desc(*p).bare)().capabilities();
                let hook = if caps.guard_hook {
                    "command guard hook".to_string()
                } else {
                    let key = format!("{}-without-guard-hook", p.name());
                    if a.agents_ack.contains(&key) {
                        format!("no command guard hook (accepted by agents_ack {key:?})")
                    } else if !a.agents_explicit {
                        "no command guard hook (allowed by default; runs under its OS sandbox)"
                            .to_string()
                    } else {
                        "no command guard hook".to_string()
                    }
                };
                let read_only = if caps.read_only_mode {
                    "read-only mode"
                } else {
                    "no read-only mode"
                };
                format!(
                    "{}{}: {hook}; {read_only}; {sandbox}; {egress}",
                    p.name(),
                    if i == 0 { " (preferred, default)" } else { "" }
                )
            })
            .chain(denied)
            .collect()
    }

    /// Provider, retry ladder and sandbox, from the overlay.
    pub fn agent(&self) -> AgentCfg {
        self.overlay_text
            .parse::<DocumentMut>()
            .ok()
            .and_then(|d| parse_agent(&self.id, &d).ok())
            .map(|mut a| {
                if !a.agents_explicit {
                    let skip = &self.skipped_adapters;
                    a.agents.retain(|p| !skip.contains(p));
                }
                a
            })
            .unwrap_or_default()
    }
    pub fn branch(&self, task: u64) -> String {
        format!("mason/{}/t{task}", self.id)
    }
    pub fn worktree(&self, cfg: &DaemonConfig, task: u64) -> PathBuf {
        cfg.worktrees_dir().join(&self.id).join(task.to_string())
    }
    pub fn landing_worktree(&self, cfg: &DaemonConfig) -> PathBuf {
        cfg.landing_dir().join(&self.id)
    }
    /// The ref work starts from and lands onto.
    /// The project file's own run settings, as `mason config show` lists them under the
    /// steps: timeouts, the agent idle rules, the stall watcher, retries. These come from
    /// `projects/<id>.toml`, not the definition, and an agent checking for them in the
    /// definition's settings alone finds nothing (#170 asked the owner twice on 2026-11-14).
    /// A zero that turns a rule off is shown as `0 (off)`.
    pub fn file_settings(&self) -> Vec<(&'static str, String)> {
        let secs = |d: Duration| d.as_secs().to_string();
        let off_at_zero = |d: Duration| match d.as_secs() {
            0 => "0 (off)".to_string(),
            n => n.to_string(),
        };
        vec![
            ("step_timeout_s", secs(self.step_timeout)),
            ("test_timeout_s", secs(self.test_timeout)),
            ("tool_timeout_s", secs(self.tool_timeout)),
            ("agent_idle_alert_s", off_at_zero(self.agent_idle_alert)),
            ("agent_idle_stop_s", off_at_zero(self.agent_idle_stop)),
            ("cont_after_s", off_at_zero(self.cont_after)),
            ("kill_after_s", off_at_zero(self.kill_after)),
            ("dump_after_s", off_at_zero(self.dump_after)),
            ("test_reruns", self.test_reruns.to_string()),
            ("auto_retry", self.auto_retry.to_string()),
            ("diagnose", self.diagnose.to_string()),
            (
                "diagnose_model",
                self.diagnose_model.clone().unwrap_or_default(),
            ),
            (
                "diagnose_effort",
                self.diagnose_effort.clone().unwrap_or_default(),
            ),
            (
                "diagnose_repeat_model",
                self.diagnose_repeat_model.clone().unwrap_or_default(),
            ),
            (
                "diagnose_repeat_effort",
                self.diagnose_repeat_effort.clone().unwrap_or_default(),
            ),
            ("priority_jump", self.priority_jump.to_string()),
            ("reuse_green", self.reuse_green.to_string()),
        ]
    }

    pub fn base_ref(&self) -> String {
        match &self.remote {
            Some(r) => format!("{r}/{}", self.base),
            None => self.base.clone(),
        }
    }
}

pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Lines for each model key of a project file that names another provider's model than the
/// project's `provider`: `escalate_model`, `validate_model`, `diagnose_model`,
/// `diagnose_repeat_model`, `model` and each entry of `ladder`. A warning only (task 2961).
pub fn foreign_model_problems(id: &str, doc: &DocumentMut, provider: Provider) -> Vec<String> {
    let mut names: Vec<(String, String)> = vec![];
    for k in [
        "escalate_model",
        "validate_model",
        "diagnose_model",
        "diagnose_repeat_model",
        "model",
    ] {
        if let Some(m) = doc.get(k).and_then(|v| v.as_str()) {
            names.push((k.to_string(), m.to_string()));
        }
    }
    if let Some(a) = doc.get("ladder").and_then(|v| v.as_array()) {
        for m in a.iter().filter_map(|x| x.as_str()) {
            names.push(("ladder".to_string(), m.to_string()));
        }
    }
    names
        .into_iter()
        .filter_map(|(k, m)| {
            let owner = mason_adapter_api::foreign_model(provider.name(), &m)?;
            Some(format!(
                "{id}: `{k}` is {m:?}, a {owner} model, but the project's provider is {}",
                provider.name()
            ))
        })
        .collect()
}

pub fn parse_project(id: &str, text: &str) -> Result<ProjectCfg, String> {
    if !valid_id(id) {
        return Err(format!(
            "project id {id:?} must be lowercase letters, digits, - and _"
        ));
    }
    let doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("{id}: not valid TOML: {e}"))?;
    let s = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(String::from);
    let need = |k: &str| {
        s(k).filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("{id}: `{k}` is required"))
    };
    let secs = |k: &str, d: u64| {
        doc.get(k)
            .and_then(|v| v.as_integer())
            .map_or(d, |n| n.max(1) as u64)
    };
    let mut agent_env = vec![];
    if let Some(t) = doc.get("agent_env").and_then(|v| v.as_table_like()) {
        for (k, v) in t.iter() {
            let v = v
                .as_str()
                .ok_or_else(|| format!("{id}: agent_env.{k} must be a string"))?;
            agent_env.push((k.to_string(), v.to_string()));
        }
    }
    let agent = parse_agent(id, &doc)?;
    for line in foreign_model_problems(id, &doc, agent.provider) {
        tracing::warn!("{line}");
    }
    if agent.provider == Provider::Claude {
        let window = match doc.get("autocompact_window") {
            None => DEFAULT_AUTOCOMPACT_WINDOW,
            Some(v) => v
                .as_integer()
                .ok_or_else(|| format!("{id}: autocompact_window must be an integer"))?
                .max(0) as u64,
        };
        // An explicit agent_env entry wins; zero leaves the CLI's own window.
        if window > 0 && !agent_env.iter().any(|(k, _)| k == AUTOCOMPACT_ENV) {
            agent_env.push((AUTOCOMPACT_ENV.to_string(), window.to_string()));
        }
    }
    let base = need("base")?;
    if !mason_landing::git::valid_branch(&base) {
        return Err(format!(
            "{id}: base branch {base:?} is not a plain branch name"
        ));
    }
    if let Some(r) = doc
        .get("remote")
        .and_then(|v| v.as_str())
        .filter(|r| !r.is_empty())
    {
        if !mason_landing::git::valid_remote(r) {
            return Err(format!("{id}: remote {r:?} is not a plain remote name"));
        }
    }
    let diagnose_model = match doc.get("diagnose_model") {
        None => None,
        Some(v) => match v.as_str().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => Some(m.to_string()),
            None => return Err(format!("{id}: `diagnose_model` must be a non-empty string")),
        },
    };
    let diagnose_effort = match doc.get("diagnose_effort") {
        None => None,
        Some(v) => {
            let efforts = crate::tiermap::effort_levels(agent.provider);
            match v.as_str() {
                Some(e) if efforts.iter().any(|x| x == e) => Some(e.to_string()),
                Some(e) => {
                    return Err(mason_definition::tiers::bad_effort(
                        &format!("{id}: `diagnose_effort`"),
                        e,
                        &efforts,
                    ))
                }
                None => return Err(format!("{id}: `diagnose_effort` must be a string")),
            }
        }
    };
    let diagnose_repeat_model = match doc.get("diagnose_repeat_model") {
        None => None,
        Some(v) => match v.as_str().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => Some(m.to_string()),
            None => {
                return Err(format!(
                    "{id}: `diagnose_repeat_model` must be a non-empty string"
                ))
            }
        },
    };
    let diagnose_repeat_effort = match doc.get("diagnose_repeat_effort") {
        None => None,
        Some(v) => {
            let efforts = crate::tiermap::effort_levels(agent.provider);
            match v.as_str() {
                Some(e) if efforts.iter().any(|x| x == e) => Some(e.to_string()),
                Some(e) => {
                    return Err(mason_definition::tiers::bad_effort(
                        &format!("{id}: `diagnose_repeat_effort`"),
                        e,
                        &efforts,
                    ))
                }
                None => return Err(format!("{id}: `diagnose_repeat_effort` must be a string")),
            }
        }
    };
    let validate_model = match doc.get("validate_model") {
        None => None,
        Some(v) => match v.as_str().map(str::trim).filter(|m| !m.is_empty()) {
            Some(m) => Some(m.to_string()),
            None => return Err(format!("{id}: `validate_model` must be a non-empty string")),
        },
    };
    let validate_effort = match doc.get("validate_effort") {
        None => None,
        Some(v) => {
            let efforts = crate::tiermap::effort_levels(agent.provider);
            match v.as_str() {
                Some(e) if efforts.iter().any(|x| x == e) => Some(e.to_string()),
                Some(e) => {
                    return Err(mason_definition::tiers::bad_effort(
                        &format!("{id}: `validate_effort`"),
                        e,
                        &efforts,
                    ))
                }
                None => return Err(format!("{id}: `validate_effort` must be a string")),
            }
        }
    };
    let review_validate = match doc.get("review") {
        None => true,
        Some(item) => {
            let t = item
                .as_table_like()
                .ok_or_else(|| format!("{id}: `[review]` is a table"))?;
            match t.get("validate") {
                None => true,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| format!("{id}: `[review] validate` is `true` or `false`"))?,
            }
        }
    };
    crate::proposals::parse_cfg(id, &doc)?;
    crate::critic::parse_cfg(id, &doc)?;
    crate::challenge::parse_cfg(id, &doc)?;
    crate::introspect::parse_cfg(id, &doc)?;
    crate::schedule::parse(id, &doc)?;
    Ok(ProjectCfg {
        account: agent
            .account
            .unwrap_or_else(|| crate::providers::adapter_name(agent.provider).to_string()),
        id: id.to_string(),
        path: PathBuf::from(need("path")?),
        base,
        remote: s("remote").filter(|r| !r.is_empty()),
        test_cmd: need("test")?,
        claude_bin: s("claude_bin").map(PathBuf::from),
        model: s("model"),
        agent_env,
        tool_timeout: Duration::from_secs(secs("tool_timeout_s", 600)),
        step_timeout: Duration::from_secs(secs("step_timeout_s", 4 * 3600)),
        agent_idle_alert: Duration::from_secs(
            doc.get("agent_idle_alert_s")
                .and_then(|v| v.as_integer())
                .map_or(2700, |n| n.max(0) as u64),
        ),
        agent_idle_stop: Duration::from_secs(
            doc.get("agent_idle_stop_s")
                .and_then(|v| v.as_integer())
                .map_or(5400, |n| n.max(0) as u64),
        ),
        cont_after: Duration::from_secs(secs("cont_after_s", 0)),
        kill_after: Duration::from_secs(secs("kill_after_s", 0)),
        dump_after: Duration::from_secs(
            doc.get("dump_after_s")
                .and_then(|v| v.as_integer())
                .map_or(600, |n| n.max(0) as u64),
        ),
        test_timeout: Duration::from_secs(secs("test_timeout_s", 1800)),
        diagnose: doc
            .get("diagnose")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        diagnose_model,
        diagnose_effort,
        diagnose_repeat_model,
        diagnose_repeat_effort,
        review_validate,
        validate_model,
        validate_effort,
        auto_retry: doc
            .get("auto_retry")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        max_test_rounds: doc
            .get("max_test_rounds")
            .and_then(|v| v.as_integer())
            .map(|n| n.max(1) as u32),
        test_reruns: doc
            .get("test_reruns")
            .and_then(|v| v.as_integer())
            .map_or(0, |n| n.clamp(0, 3) as u32),
        rerun_filter: match s("rerun_filter").filter(|f| !f.trim().is_empty()) {
            Some(f) => {
                crate::rerun::check_filter(&f).map_err(|e| format!("{id}: {e}"))?;
                Some(f)
            }
            None => None,
        },
        task_cache_keep_days: doc
            .get("task_cache_keep_days")
            .and_then(|v| v.as_integer())
            .map(|n| n.max(0) as u64),
        task_cache_seed: doc
            .get("task_cache_seed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        keep: crate::worktrees::KeepCfg::parse(id, &doc)?,
        xcode_cache: match s("xcode_cache").filter(|t| !t.trim().is_empty()) {
            Some(t) => {
                crate::xcodecache::check_template(&t).map_err(|e| format!("{id}: {e}"))?;
                Some(t)
            }
            None => None,
        },
        task_cache: match s("task_cache").filter(|t| !t.trim().is_empty()) {
            Some(t) => {
                crate::taskcache::check_template(&t).map_err(|e| format!("{id}: {e}"))?;
                Some(t)
            }
            None => None,
        },
        clarity_classifier: s("clarity_classifier").filter(|c| !c.trim().is_empty()),
        card_rewriter: s("card_rewriter").filter(|c| !c.trim().is_empty()),
        reuse_green: doc
            .get("reuse_green")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        reuse_full_hours: doc
            .get("reuse_full_hours")
            .and_then(|v| v.as_integer())
            .map_or(24, |n| n.max(0) as u64),
        small_run_s: doc
            .get("small_run_s")
            .and_then(|v| v.as_integer())
            .map_or(180, |n| n.max(0) as u64),
        hold_back_secs: doc
            .get("hold_back_secs")
            .and_then(|v| v.as_integer())
            .map_or(7200, |n| n.max(0) as u64),
        max_in_flight: doc
            .get("max_in_flight")
            .and_then(|v| v.as_integer())
            .map(|n| n.clamp(0, u32::MAX as i64) as u32),
        red_pause_max_s: doc
            .get("red_pause_max_s")
            .and_then(|v| v.as_integer())
            .map_or(crate::redlane::DEFAULT_MAX_S, |n| n.max(0) as u64),
        red_lane_max_s: doc
            .get("red_lane_max_s")
            .and_then(|v| v.as_integer())
            .map_or(crate::redlane::DEFAULT_MAX_S, |n| n.max(0) as u64),
        post_land_hold_max_s: doc
            .get("post_land_hold_max_s")
            .and_then(|v| v.as_integer())
            .map_or(crate::redlane::DEFAULT_MAX_S, |n| n.max(0) as u64),
        flow_max_waiting_downstream: doc
            .get("flow")
            .and_then(|f| f.get("max_waiting_downstream"))
            .and_then(|v| v.as_integer())
            .map(|n| n.clamp(0, u32::MAX as i64) as u32),
        flow_max_demand_factor: doc
            .get("flow")
            .and_then(|f| f.get("max_demand_factor"))
            .and_then(|v| v.as_integer())
            .map(|n| n.clamp(0, u32::MAX as i64) as u32),
        stuck_after_h: doc
            .get("stuck_after_h")
            .and_then(|v| v.as_integer())
            .map_or(6, |n| n.max(0) as u64),
        park_extra: doc
            .get("park_extra")
            .and_then(|v| v.as_integer())
            .map(|n| n.clamp(0, u32::MAX as i64) as u32),
        park_context: doc
            .get("park_context")
            .and_then(|v| v.as_integer())
            .map(|n| n.max(0) as u64),
        pace_urgent: doc
            .get("pace_urgent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        ssh_command: s("ssh_command").filter(|v| !v.trim().is_empty()),
        credential_helper: s("credential_helper").filter(|v| !v.trim().is_empty()),
        hold_back_ignore: doc
            .get("hold_back_ignore")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        priority_jump: doc
            .get("priority_jumps_progress")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        config_dir: PathBuf::new(),
        skipped_adapters: vec![],
        overlay_text: text.to_string(),
        services: parse_services(id, &doc)?,
        self_cfg: parse_self(id, &doc)?,
        test_groups: parse_test_groups(id, &doc)?,
        protect_minimal: doc
            .get("protect_minimal")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
    })
}

/// Top-level keys of a registration file that are fixed when masond starts: a
/// reload that changes one is refused.
pub const FIXED_KEYS: &[&str] = &["path", "base", "remote", "self"];

/// The top-level keys (tables included) whose text differs between two
/// registration files, sorted. Text that does not parse counts as empty.
pub fn changed_keys(old: &str, new: &str) -> Vec<String> {
    fn flat_value(v: &toml_edit::Value, path: &str, out: &mut String) {
        match v {
            toml_edit::Value::InlineTable(t) => {
                out.push_str(&format!("{path}={{}}\n"));
                for (k, v) in t.iter() {
                    flat_value(v, &format!("{path}.{k}"), out);
                }
            }
            toml_edit::Value::Array(a) => {
                out.push_str(&format!("{path}=[{}]\n", a.len()));
                for (i, v) in a.iter().enumerate() {
                    flat_value(v, &format!("{path}[{i}]"), out);
                }
            }
            other => out.push_str(&format!("{path}={}\n", other.to_string().trim())),
        }
    }
    fn flat(item: &toml_edit::Item, path: &str, out: &mut String) {
        match item {
            toml_edit::Item::Table(t) => {
                out.push_str(&format!("{path}={{}}\n"));
                for (k, v) in t.iter() {
                    flat(v, &format!("{path}.{k}"), out);
                }
            }
            toml_edit::Item::ArrayOfTables(a) => {
                out.push_str(&format!("{path}=[[{}]]\n", a.len()));
                for (i, t) in a.iter().enumerate() {
                    for (k, v) in t.iter() {
                        flat(v, &format!("{path}[{i}].{k}"), out);
                    }
                }
            }
            toml_edit::Item::Value(v) => flat_value(v, path, out),
            toml_edit::Item::None => {}
        }
    }
    let map = |t: &str| -> std::collections::BTreeMap<String, String> {
        t.parse::<DocumentMut>()
            .map(|d| {
                d.iter()
                    .map(|(k, v)| {
                        let mut s = String::new();
                        flat(v, k, &mut s);
                        (k.to_string(), s)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (a, b) = (map(old), map(new));
    let mut keys: Vec<String> = a.keys().chain(b.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    keys.retain(|k| a.get(k) != b.get(k));
    keys
}

/// One project's registration file, parsed and its account resolved.
pub fn load_project(config_dir: &Path, id: &str) -> Result<ProjectCfg, String> {
    let file = config_dir.join("projects").join(format!("{id}.toml"));
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    set_agent_defaults(load_agents_defaults(config_dir)?);
    let mut c = parse_project(id, &text)?;
    c.config_dir = config_dir.to_path_buf();
    let accounts = crate::providers::load(config_dir)?;
    let a = c.agent();
    c.account = crate::providers::resolve_project_account(&accounts, &a)
        .map_err(|e| format!("{}: {e}", c.id))?;
    c.skipped_adapters = crate::providers::skipped_adapters(&accounts, &a);
    Ok(c)
}

/// Every `*.toml` under `<config_dir>/projects`. Errors name the file.
pub fn load_projects(config_dir: &Path) -> Result<Vec<ProjectCfg>, Vec<String>> {
    let dir = config_dir.join("projects");
    let mut out = vec![];
    let mut errs = vec![];
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    let accounts = match crate::providers::load(config_dir) {
        Ok(a) => a,
        Err(e) => return Err(vec![e]),
    };
    match load_agents_defaults(config_dir) {
        Ok(d) => set_agent_defaults(d),
        Err(e) => return Err(vec![e]),
    }
    for p in files {
        let id = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        match std::fs::read_to_string(&p) {
            Ok(t) => match parse_project(&id, &t) {
                Ok(mut c) => {
                    c.config_dir = config_dir.to_path_buf();
                    let a = c.agent();
                    match crate::providers::resolve_project_account(&accounts, &a) {
                        Ok(n) => {
                            c.account = n;
                            c.skipped_adapters = crate::providers::skipped_adapters(&accounts, &a);
                            out.push(c);
                        }
                        Err(e) => errs.push(format!("{}: {e}", c.id)),
                    }
                }
                Err(e) => errs.push(e),
            },
            Err(e) => errs.push(format!("{}: {e}", p.display())),
        }
    }
    if errs.is_empty() {
        Ok(out)
    } else {
        Err(errs)
    }
}

/// `dir` from `[store]` in `daemon.toml`, if set: the directory that holds `store.db` (#2936).
pub fn parse_store_dir(text: &str) -> Result<Option<PathBuf>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("store").and_then(|d| d.get("dir")) {
        None => Ok(None),
        Some(v) => match v.as_str() {
            Some(s) if !s.trim().is_empty() => Ok(Some(PathBuf::from(s))),
            _ => Err("daemon.toml: store.dir must be a non-empty path".to_string()),
        },
    }
}

pub fn load_store_dir(config_dir: &std::path::Path) -> Result<Option<PathBuf>, String> {
    match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_store_dir(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("daemon.toml: {e}")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_release_window_reads_the_keys_and_refuses_bad_ones_by_name() {
        let off = parse_release_window("").unwrap();
        assert_eq!(off, ReleaseWindowCfg::default());
        assert_eq!(
            (off.mode, off.start_min, off.end_min),
            (ReleaseWindowMode::Off, 23 * 60, 5 * 60)
        );
        let c = parse_release_window(
            "[release_window]\nmode = \"watch\"\nstart = \"22:30\"\nend = \"04:00\"\n\
             [release_window.priority]\nmason = 2\n",
        )
        .unwrap();
        assert_eq!(
            (c.mode, c.start_min, c.end_min),
            (ReleaseWindowMode::Watch, 22 * 60 + 30, 4 * 60)
        );
        assert_eq!(c.priority.get("mason"), Some(&2));
        for (text, names) in [
            ("modes = \"on\"", "release_window.modes"),
            ("mode = \"yes\"", "release_window.mode"),
            ("start = \"24:00\"", "release_window.start"),
            ("end = 5", "release_window.end"),
            ("start = \"05:00\"", "release_window.end"),
            ("priority = { a = -1 }", "release_window.priority.a"),
        ] {
            let e = parse_release_window(&format!("[release_window]\n{text}\n")).unwrap_err();
            assert!(e.contains(names), "{text}: {e}");
        }
    }

    #[test]
    fn parse_debts_reads_pay_settle_and_repay() {
        assert_eq!(
            parse_debt_pay("[debts]\npay = \"settle\"\n"),
            Ok(DebtPay::Settle)
        );
        assert_eq!(
            parse_debt_pay("[debts]\npay = \"repay\"\n"),
            Ok(DebtPay::Repay)
        );
        assert!(parse_debts("[debts]\npay = \"repay\"\n").is_ok());
    }

    /// A table with a parser of its own that `parse_daemon_port` refuses can never be used: the
    /// daemon does not start with it.
    #[test]
    fn every_table_a_parser_reads_from_daemon_toml_is_accepted_there() {
        let sources = [
            include_str!("config.rs"),
            include_str!("covmap.rs"),
            include_str!("diagproblem.rs"),
            include_str!("exitcov_job.rs"),
        ];
        let mut read = std::collections::BTreeSet::new();
        for src in sources {
            for f in src.split("\nfn ").flat_map(|s| s.split("\npub fn ")) {
                let f = f.split("\n}\n").next().unwrap_or(f);
                if !f.contains("\"daemon.toml") {
                    continue;
                }
                for g in f.split("doc.get(\"").skip(1) {
                    read.extend(g.split('"').next());
                }
            }
        }
        // The scan sees the parsers in each of the files.
        for t in ["health", "coverage", "diagnose", "exitcov"] {
            assert!(read.contains(t), "{t} is not in {read:?}");
        }
        for t in read {
            assert_eq!(parse_daemon_port(&format!("[{t}]\n")), Ok(None), "[{t}]");
        }
        assert!(parse_daemon_port("[helth]\n").is_err());
    }

    #[test]
    fn parse_debts_refuses_an_unknown_pay() {
        assert!(parse_debt_pay("[debts]\npay = \"both\"\n").is_err());
        assert!(parse_debt_pay("[debts]\npay = 3\n").is_err());
        assert!(parse_debts("[debts]\npay = \"both\"\n").is_err());
    }

    #[test]
    fn parse_debts_defaults_pay_to_settle() {
        assert_eq!(parse_debt_pay(""), Ok(DebtPay::Settle));
        assert_eq!(
            parse_debt_pay("[debts]\nscale_at = 5\n"),
            Ok(DebtPay::Settle)
        );
    }

    #[test]
    fn debts_budget_keys_parse_and_reject_bad_values() {
        assert_eq!(parse_debt_budget(""), Ok(DebtBudget::default()));
        let b = parse_debt_budget(
            "[debts]\nmin_share_day = 0.2\nmin_share_night = 1\nmax_share = 1.0\nnight = \"22:30-05:15\"\nscale_at = 50\nbusy_floor = 0.25\nretry_backoff_h = 2\nrepay_after_h = 1\n",
        )
        .unwrap();
        assert_eq!(
            (b.min_share_day, b.min_share_night, b.max_share),
            (0.2, 1.0, 1.0)
        );
        assert_eq!(
            (b.night_start_min, b.night_end_min),
            (22 * 60 + 30, 5 * 60 + 15)
        );
        assert_eq!((b.scale_at, b.busy_floor, b.retry_backoff_h), (50, 0.25, 2));
        // The older keys still parse beside the new ones.
        assert!(parse_debts("[debts]\nscale_at = 5\nrepay_after_h = 2\n").is_ok());
        for bad in [
            "min_share_day = 1.5",
            "min_share_night = -0.1",
            "max_share = \"half\"",
            "night = \"25:00-06:00\"",
            "night = \"23:00\"",
            "night = \"07:00-07:00\"",
            "night = 7",
            "scale_at = 0",
            "retry_backoff_h = 0",
            "busy_floor = 2",
            "min_share_day = 0.7",
        ] {
            let text = format!("[debts]\n{bad}\n");
            assert!(parse_debt_budget(&text).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn a_model_of_another_provider_is_a_config_problem() {
        let doc = |t: &str| t.parse::<DocumentMut>().unwrap();
        let d = doc(
            "escalate_model = \"opus\"\nvalidate_model = \"gpt-5-codex\"\nladder = [\"sonnet\", \"gpt-5\"]\n",
        );
        let on_codex = foreign_model_problems("p", &d, Provider::Codex);
        assert_eq!(on_codex.len(), 2, "{on_codex:?}");
        assert!(on_codex.iter().any(|l| l.contains("`escalate_model`")));
        assert!(on_codex
            .iter()
            .any(|l| l.contains("`ladder`") && l.contains("sonnet")));
        let on_claude = foreign_model_problems("p", &d, Provider::Claude);
        assert_eq!(on_claude.len(), 2, "{on_claude:?}");
        assert!(
            foreign_model_problems("p", &doc("model = \"qwen\"\n"), Provider::Codex).is_empty()
        );
    }

    #[test]
    fn second_stage_is_off_unless_the_recovery_table_turns_it_on() {
        assert_eq!(parse_second_stage(""), Ok(false));
        assert_eq!(
            parse_second_stage("[recovery]\nsecond_stage = true\n"),
            Ok(true)
        );
        assert_eq!(
            parse_second_stage("[recovery]\nsecond_stage = false\n"),
            Ok(false)
        );
        assert!(parse_second_stage("[recovery]\nsecond_stage = 3\n").is_err());
        assert!(parse_second_stage("[recovery]\nbogus = true\n").is_err());
        assert!(parse_daemon_port("[recovery]\nsecond_stage = true\n").is_ok());
    }

    use super::*;

    const SCHED: &str = "name = \"p\"\n[schedule.a]\nkind = \"command\"\ncommand = \"one\"\n[provider.claude.light]\nmodel = \"m\"\n[self]\nx = 1\n";

    #[test]
    fn changed_keys_sees_edits_inside_sub_tables() {
        assert!(changed_keys(SCHED, SCHED).is_empty());
        let edit = SCHED.replace("\"one\"", "\"two\"");
        assert_eq!(changed_keys(SCHED, &edit), vec!["schedule"]);
        let added = format!("{SCHED}[schedule.b]\ncommand = \"x\"\n");
        assert_eq!(changed_keys(SCHED, &added), vec!["schedule"]);
        assert_eq!(changed_keys(&added, SCHED), vec!["schedule"]);
        let light = SCHED.replace("\"m\"", "\"n\"");
        assert_eq!(changed_keys(SCHED, &light), vec!["provider"]);
        let own = SCHED.replace("x = 1", "x = 2");
        assert_eq!(changed_keys(SCHED, &own), vec!["self"]);
    }

    #[test]
    fn a_self_section_without_holds_waits_for_the_owner() {
        let base = "path = \"/r\"\nbase = \"develop\"\ntest = \"t\"\n[self]\n";
        let holds = |extra: &str| {
            parse_project("m", &format!("{base}{extra}"))
                .unwrap()
                .self_cfg
                .unwrap()
                .holds
        };
        assert_eq!(holds(""), Holds::Owner);
        assert_eq!(holds("holds = \"owner\"\n"), Holds::Owner);
        assert_eq!(holds("holds = \"review\"\n"), Holds::Review);
        assert_eq!(Holds::default(), Holds::Owner);
    }

    #[test]
    fn a_self_section_reviews_by_agent_unless_it_says_owner() {
        let base = "path = \"/r\"\nbase = \"develop\"\ntest = \"t\"\n[self]\n";
        let rev = |extra: &str| {
            parse_project("m", &format!("{base}{extra}")).map(|p| p.self_cfg.unwrap().review)
        };
        assert_eq!(rev(""), Ok(ReviewBy::Agent));
        assert_eq!(rev("review = \"owner\"\n"), Ok(ReviewBy::Owner));
        assert!(rev("review = \"x\"\n").is_err());
    }

    #[test]
    fn a_minimal_project_parses_with_defaults() {
        let p = parse_project(
            "web-api",
            "path = \"/r\"\nbase = \"develop\"\ntest = \"make test\"\n",
        )
        .unwrap();
        assert_eq!(
            (p.base.as_str(), p.test_cmd.as_str(), p.remote.clone()),
            ("develop", "make test", None)
        );
        assert_eq!(p.max_test_rounds, None);
        assert_eq!(p.branch(7), "mason/web-api/t7");
        assert_eq!(p.base_ref(), "develop");
    }

    #[test]
    fn the_project_files_own_settings_are_listed_with_an_off_zero_named() {
        // `mason config show` printed only the definition's settings, so an agent looking for
        // the stall watcher there found nothing and asked the owner twice (#170, 2026-11-14).
        let p = parse_project(
            "star",
            "path = \"/r\"\nbase = \"develop\"\ntest = \"t\"\ncont_after_s = 600\nkill_after_s = 900\n",
        )
        .unwrap();
        let s = p.file_settings();
        let get = |k: &str| s.iter().find(|(key, _)| *key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("cont_after_s"), Some("600"));
        assert_eq!(get("kill_after_s"), Some("900"));
        assert_eq!(get("step_timeout_s"), Some("14400"));
        let plain =
            parse_project("p", "path = \"/r\"\nbase = \"develop\"\ntest = \"t\"\n").unwrap();
        let s = plain.file_settings();
        assert!(
            s.contains(&("kill_after_s", "0 (off)".to_string())),
            "{s:?}"
        );
    }

    #[test]
    fn test_groups_are_read_in_border_order_and_bad_tables_are_refused() {
        use mason_core::test_groups::{OnRed, Step};
        let base = "path = \"/r\"\nbase = \"develop\"\ntest = \"t\"\n";
        let parse = |extra: &str| {
            parse_project("p", &format!("{base}{extra}")).map(|p| p.test_groups.clone())
        };
        assert_eq!(parse(""), Ok(None));
        let slow = "[test_groups.slow]\nsteps = [\"nightly\"]\non_red = \"warn\"\n";
        let fast = "[test_groups.fast]\nup_to_s = 0.5\nsteps = [\"develop\", \"nightly\"]\n";
        let g = parse(&format!("{slow}{fast}")).unwrap().unwrap();
        let f = &g.all()[0];
        assert_eq!((f.name.as_str(), f.up_to_ms), ("fast", Some(500)));
        assert_eq!(f.steps, [Step::Develop, Step::Nightly]);
        assert_eq!(f.on_red, OnRed::Red);
        assert_eq!(g.all()[1].on_red, OnRed::Warn);
        for (tables, why) in [
            (fast.to_string(), "has no up_to_s"),
            (
                format!("{slow}[test_groups.x]\nsteps = [\"merging\"]\n"),
                "steps holds",
            ),
            (format!("{slow}speed = 1\n"), "unknown key `speed`"),
            (format!("{slow}up_to_s = \"1\"\n"), "number of seconds"),
            (slow.replace("\"warn\"", "\"yellow\""), "red or warn"),
        ] {
            let e = parse(&tables).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
    }

    #[test]
    fn import_as_defaults_to_proposed_and_is_validated() {
        let base = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\n[tracker]\nkind=\"github\"\nrepo=\"o/r\"\ntoken=\"env:X\"\n";
        let t = |extra: &str| {
            parse_project("p", &format!("{base}{extra}"))
                .map(|p| p.services.tracker.unwrap().import_as)
        };
        assert_eq!(t("").unwrap(), ImportAs::Proposed);
        assert_eq!(t("import_as=\"queued\"\n").unwrap(), ImportAs::Queued);
        assert_eq!(t("import_as=\"proposed\"\n").unwrap(), ImportAs::Proposed);
        let e = t("import_as=\"now\"\n").unwrap_err();
        assert!(e.contains("import_as"), "{e}");
        assert!(t("import_as=3\n").unwrap_err().contains("import_as"));
    }

    #[test]
    fn require_label_defaults_to_false_and_is_validated() {
        let base = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\n[tracker]\nkind=\"github\"\nrepo=\"o/r\"\ntoken=\"env:X\"\n";
        let t = |extra: &str| {
            parse_project("p", &format!("{base}{extra}"))
                .map(|p| p.services.tracker.unwrap().require_label)
        };
        assert!(!t("").unwrap());
        assert!(t("require_label=true\n").unwrap());
        assert!(!t("require_label=false\n").unwrap());
        for bad in ["require_label=\"yes\"\n", "require_label=3\n"] {
            let e = t(bad).unwrap_err();
            assert!(e.contains("[tracker] require_label"), "{e}");
        }
    }

    #[test]
    fn ignore_lists_default_empty_and_are_validated() {
        let base = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\n[tracker]\nkind=\"github\"\nrepo=\"o/r\"\ntoken=\"env:X\"\n";
        let t = |extra: &str| {
            parse_project("p", &format!("{base}{extra}")).map(|p| {
                let t = p.services.tracker.unwrap();
                (t.ignore_labels, t.ignore_authors)
            })
        };
        assert_eq!(t("").unwrap(), (vec![], vec![]));
        let (l, a) = t("ignore_labels=[\"pipe:*\", \"wip\"]\nignore_authors=[\"bot\"]\n").unwrap();
        assert_eq!(
            (l, a),
            (vec!["pipe:*".into(), "wip".into()], vec!["bot".into()])
        );
        for bad in ["ignore_labels=\"x\"\n", "ignore_authors=[1]\n"] {
            let e = t(bad).unwrap_err();
            assert!(e.contains("is a list of strings"), "{e}");
        }
    }

    #[test]
    fn autocompact_window_reaches_agent_env() {
        let base = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\n";
        let window = |extra: &str| {
            parse_project("p", &format!("{base}{extra}"))
                .unwrap()
                .agent_env
                .into_iter()
                .find(|(k, _)| k == AUTOCOMPACT_ENV)
                .map(|(_, v)| v)
        };
        assert_eq!(window(""), Some("400000".to_string()));
        assert_eq!(window("autocompact_window=250000\n"), Some("250000".into()));
        assert_eq!(window("autocompact_window=0\n"), None);
        assert_eq!(window("provider=\"codex\"\n"), None);
        assert_eq!(
            window("[agent_env]\nCLAUDE_CODE_AUTO_COMPACT_WINDOW=\"300000\"\n"),
            Some("300000".into())
        );
        assert!(parse_project("p", &format!("{base}autocompact_window=\"x\"\n")).is_err());
    }

    #[test]
    fn remote_env_and_limits_are_read() {
        let t = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\nremote=\"origin\"\nmodel=\"haiku\"\nstep_timeout_s=60\n[agent_env]\nFOO=\"bar\"\n";
        let p = parse_project("p", t).unwrap();
        assert_eq!(p.base_ref(), "origin/main");
        assert_eq!(p.agent_env[0], ("FOO".to_string(), "bar".to_string()));
        assert_eq!(p.step_timeout, Duration::from_secs(60));
        assert_eq!(p.model.as_deref(), Some("haiku"));
    }

    #[test]
    fn stall_keys_are_off_unless_set() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let p = parse_project("p", base).unwrap();
        assert_eq!(
            (p.cont_after, p.kill_after),
            (Duration::ZERO, Duration::ZERO)
        );
        assert_eq!(p.dump_after, Duration::from_secs(600));
        let off = parse_project("p", &format!("{base}dump_after_s=0\n")).unwrap();
        assert_eq!(off.dump_after, Duration::ZERO);
        let p =
            parse_project("p", &format!("{base}cont_after_s=600\nkill_after_s=1800\n")).unwrap();
        assert_eq!(
            (p.cont_after, p.kill_after),
            (Duration::from_secs(600), Duration::from_secs(1800))
        );
    }

    fn agents_of(extra: &str) -> Result<AgentCfg, String> {
        parse_agent_with(
            "p",
            &extra.parse::<DocumentMut>().unwrap(),
            &AgentDefaults::default(),
        )
    }

    fn all_adapters() -> Vec<Provider> {
        crate::adapter_registry::names()
            .into_iter()
            .map(|n| crate::adapter_registry::lookup(n).unwrap())
            .collect()
    }

    #[test]
    fn no_agents_key_allows_every_registered_adapter() {
        let a = agents_of("").unwrap();
        assert_eq!(a.provider, Provider::Claude);
        assert!(!a.agents_explicit);
        let mut got = a.adapters();
        assert_eq!(got[0], Provider::Claude);
        got.sort_by_key(|p| p.name());
        let mut want = all_adapters();
        want.sort_by_key(|p| p.name());
        assert_eq!(got, want);
        // A non-Claude default goes first; the guard hook needs no acknowledgement.
        let a = agents_of("provider = \"codex\"").unwrap();
        assert_eq!(a.adapters()[0], Provider::Codex);
        assert_eq!(a.adapters().len(), want.len());
    }

    #[test]
    fn agents_deny_removes_adapters_and_keeps_default_first() {
        let a = agents_of("agents_deny = [\"codex\"]").unwrap();
        assert!(!a.adapters().contains(&Provider::Codex));
        assert_eq!(a.adapters()[0], Provider::Claude);
        assert_eq!(a.adapters().len(), all_adapters().len() - 1);
        assert_eq!(a.agents_deny, vec![Provider::Codex]);
        let a = agents_of("provider = \"codex\"\nagents_deny = [\"claude\"]").unwrap();
        assert_eq!(a.adapters()[0], Provider::Codex);
        assert!(!a.adapters().contains(&Provider::Claude));
        let report = parse_project(
            "p",
            "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nagents_deny = [\"codex\"]\n",
        )
        .unwrap()
        .agents_report();
        assert!(
            report.iter().any(|l| l.starts_with("codex: denied")),
            "{report:?}"
        );
    }

    #[test]
    fn agents_deny_refuses_default_all_unknown_and_overlap() {
        let e = agents_of("agents_deny = [\"claude\"]").unwrap_err();
        assert!(e.contains("default"), "{e}");
        let e = agents_of("provider = \"codex\"\nagents_deny = [\"codex\"]").unwrap_err();
        assert!(e.contains("default"), "{e}");
        let all = all_adapters()
            .iter()
            .map(|p| format!("\"{}\"", p.name()))
            .collect::<Vec<_>>()
            .join(", ");
        let e = agents_of(&format!("agents_deny = [{all}]")).unwrap_err();
        assert!(e.contains("every adapter"), "{e}");
        let e = agents_of("agents_deny = [\"nosuch\"]").unwrap_err();
        assert!(e.contains("not registered"), "{e}");
        let e = agents_of(
            "agents = [\"claude\", \"codex\"]\nagents_ack = [\"codex-without-guard-hook\"]\nagents_deny = [\"codex\"]",
        )
        .unwrap_err();
        assert!(e.contains("both"), "{e}");
        // An explicit list still needs its acknowledgement.
        assert!(agents_of("agents = [\"claude\", \"codex\"]").is_err());
    }

    #[test]
    fn daemon_default_and_deny_apply_and_project_overrides() {
        let d = parse_agents_defaults("[agents]\ndefault = \"codex\"\ndeny = [\"opencode\"]\n")
            .unwrap();
        assert_eq!(d.default, Some(Provider::Codex));
        let with = |t: &str| parse_agent_with("p", &t.parse::<DocumentMut>().unwrap(), &d).unwrap();
        let a = with("");
        assert_eq!(a.provider, Provider::Codex);
        assert!(!a.adapters().iter().any(|p| p.name() == "opencode"));
        // The project's own keys override.
        let a = with("provider = \"claude\"\nagents_deny = [\"codex\"]");
        assert_eq!(a.provider, Provider::Claude);
        assert!(!a.adapters().contains(&Provider::Codex));
        assert!(a.adapters().iter().any(|p| p.name() == "opencode"));
        // A project that denies the daemon's default gets another one.
        let a = with("agents_deny = [\"codex\"]");
        assert_ne!(a.provider, Provider::Codex);
        // Bad daemon files.
        assert!(parse_agents_defaults("[agents]\ndefault = \"nosuch\"\n").is_err());
        assert!(
            parse_agents_defaults("[agents]\ndefault = \"codex\"\ndeny = [\"codex\"]\n").is_err()
        );
        assert!(parse_agents_defaults("[agents]\nfoo = 1\n").is_err());
        assert_eq!(parse_agents_defaults("").unwrap(), AgentDefaults::default());
    }

    #[test]
    fn agents_is_a_list_of_adapters_preferred_first_and_one_provider_is_a_list_of_one() {
        let a = agents_of("agents = [\"claude\"]").unwrap();
        assert_eq!(
            (a.provider, a.adapters()),
            (Provider::Claude, vec![Provider::Claude])
        );
        let a = agents_of("provider = \"codex\"\nagents = [\"codex\"]").unwrap();
        assert_eq!(a.adapters(), vec![Provider::Codex]);
        let a = agents_of(
            "agents = [\"claude\", \"codex\"]\nagents_ack = [\"codex-without-guard-hook\"]",
        )
        .unwrap();
        assert_eq!(a.provider, Provider::Claude);
        assert_eq!(a.adapters(), vec![Provider::Claude, Provider::Codex]);
        // A provider that agrees with the first entry is fine; the preferred one needs no ack.
        let a = agents_of("provider = \"codex\"\nagents = [\"codex\", \"claude\"]").unwrap();
        assert_eq!(a.provider, Provider::Codex);
        // Only a preference the project states counts as one.
        assert_eq!(a.preferred, Some(Provider::Codex));
        assert_eq!(agents_of("").unwrap().preferred, None);
    }

    #[test]
    fn agents_refuses_what_cannot_run() {
        let e = agents_of("agents = [\"claude\", \"nosuch\"]").unwrap_err();
        assert!(e.contains("nosuch") && e.contains("not registered"), "{e}");
        let e = agents_of("agents = []").unwrap_err();
        assert!(e.contains("empty"), "{e}");
        let e = agents_of("agents = \"claude\"").unwrap_err();
        assert!(e.contains("list"), "{e}");
        let e = agents_of("agents = [\"claude\", \"claude\"]").unwrap_err();
        assert!(e.contains("twice"), "{e}");
        let e = agents_of("provider = \"codex\"\nagents = [\"claude\"]").unwrap_err();
        assert!(e.contains("preferred"), "{e}");
        // Codex has no command guard hook: it needs the project's acknowledgement.
        let e = agents_of("agents = [\"claude\", \"codex\"]").unwrap_err();
        assert!(e.contains("codex-without-guard-hook"), "{e}");
    }

    #[test]
    fn the_default_allowlist_names_every_listed_adapters_api_host_once() {
        let a = agents_of(
            "sandbox = \"sandbox-exec\"\nnetwork = \"allowlist\"\nagents = [\"claude\", \"codex\"]\nagents_ack = [\"codex-without-guard-hook\"]",
        )
        .unwrap();
        let hosts = a.network_allow.unwrap();
        for p in [Provider::Claude, Provider::Codex] {
            assert!(hosts.contains(&crate::adapter_registry::desc(p).default_host.to_string()));
        }
        assert_eq!(hosts.iter().filter(|h| *h == "github.com").count(), 1);
    }

    #[test]
    fn agent_keys_default_to_claude_with_no_ladder_and_no_sandbox() {
        let p = parse_project("p", "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n").unwrap();
        let a = p.agent();
        assert_eq!(a.provider, Provider::Claude);
        assert!(a.ladder.is_empty() && a.codex_bin.is_none());
        assert_eq!(a.max_retries, 1);
        assert_eq!(a.sandbox, mason_adapters::sandbox::SandboxKind::None);
        assert_eq!(a.network_allow, None);
    }

    #[test]
    fn the_network_allowlist_is_off_unless_asked_for_and_needs_sandbox_exec() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let of = |extra: &str| parse_project("p", &format!("{base}{extra}\n")).map(|p| p.agent());
        let allow = |extra: &str| of(extra).unwrap().network_allow;
        let list = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let sx = "sandbox=\"sandbox-exec\"\n";
        assert_eq!(allow(sx), None);
        assert_eq!(allow("network=\"none\""), None);
        assert_eq!(allow("network_hosts=[\"crates.io\"]"), None);
        assert_eq!(
            allow(&format!("{sx}network=\"allowlist\"\nagents=[\"claude\"]")),
            list(&["api.anthropic.com", "github.com"])
        );
        assert_eq!(
            allow(&format!(
                "{sx}network=\"allowlist\"\nprovider=\"codex\"\nagents=[\"codex\"]"
            )),
            list(&["api.openai.com", "github.com"])
        );
        // No `agents` key: every allowed adapter's model API is on the list (task 3150).
        let all = allow(&format!("{sx}network=\"allowlist\"")).unwrap();
        assert!(all.contains(&"api.anthropic.com".to_string()));
        assert!(all.contains(&"api.openai.com".to_string()));
        assert_eq!(
            allow(&format!(
                "{sx}network=\"allowlist\"\nnetwork_hosts=[\"api.anthropic.com\",\"crates.io\"]"
            )),
            list(&["api.anthropic.com", "crates.io"])
        );
        for (extra, want) in [
            ("network=\"allowlist\"".to_string(), "needs `sandbox"),
            (
                "network=\"allowlist\"\nsandbox=\"none\"".to_string(),
                "needs `sandbox",
            ),
            (
                "network=\"allowlist\"\nsandbox=\"bubblewrap\"".to_string(),
                "needs `sandbox",
            ),
            (format!("{sx}network=\"off\""), "`none` or `allowlist`"),
            (format!("{sx}network=true"), "`none` or `allowlist`"),
            ("network_hosts=\"crates.io\"".to_string(), "must be a list"),
            ("network_hosts=[1]".to_string(), "holds host names"),
            (
                "network_hosts=[\"https://crates.io\"]".to_string(),
                "is not a host name",
            ),
        ] {
            let e = of(&extra).unwrap_err();
            assert!(e.contains(want), "{extra}: {e}");
        }
    }

    #[test]
    fn user_skills_load_unless_the_agent_table_turns_them_off() {
        let off = |extra: &str| {
            let doc: DocumentMut = extra.parse().unwrap();
            parse_agent("p", &doc).map(|a| a.user_skills_off)
        };
        assert_eq!(off(""), Ok(false));
        assert_eq!(off("[agent]\nuser_skills = true"), Ok(false));
        assert_eq!(off("[agent]\nuser_skills = false"), Ok(true));
        assert!(off("[agent]\nuser_skills = \"no\"").is_err());
        assert!(off("[agent]\nuser_skils = false").is_err());
        assert!(off("agent = 1").is_err());
        assert!(!AgentCfg::default().user_skills_off);
    }

    #[test]
    fn user_memory_stays_off_unless_the_agent_table_turns_it_on() {
        let on = |extra: &str| {
            let doc: DocumentMut = extra.parse().unwrap();
            parse_agent("p", &doc).map(|a| a.user_memory)
        };
        assert_eq!(on(""), Ok(false));
        assert_eq!(on("[agent]\nuser_memory = true"), Ok(true));
        assert_eq!(on("[agent]\nuser_memory = false"), Ok(false));
        assert!(on("[agent]\nuser_memory = \"yes\"").is_err());
        assert!(!AgentCfg::default().user_memory);
    }

    #[test]
    fn each_refused_value_of_the_second_attempts_keys_is_named() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "providers",
            "[provider.cl]\nadapter = \"claude\"\nbilling = \"subscription\"\n\
             [provider.cx]\nadapter = \"codex\"\nbilling = \"subscription\"\n",
        );
        let load = |extra: &str| {
            write(
                d.path(),
                "p",
                &format!("path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n{extra}\n"),
            );
            load_project(d.path(), "p")
        };
        let ack = "agents_ack = [\"codex-without-guard-hook\"]\n";
        let b = "attempt_b_account = \"cx\"\n";
        let ok = load(&format!(
            "{ack}{b}attempt_b_model = \"gpt-6.3-astra\"\nattempt_b_effort = \"high\""
        ))
        .unwrap()
        .agent();
        assert_eq!(ok.attempt_b_account.as_deref(), Some("cx"));
        assert_eq!(ok.attempt_b_model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(ok.attempt_b_effort.as_deref(), Some("high"));
        let none = load("").unwrap().agent();
        assert_eq!((none.attempt_b_account, none.attempt_b_model), (None, None));
        for (extra, want) in [
            (
                "attempt_b_account = \"nope\"".to_string(),
                "not in providers.toml",
            ),
            (
                "attempt_b_account = 3".to_string(),
                "providers.toml account",
            ),
            (b.to_string(), "codex-without-guard-hook"),
            (format!("{b}agents_deny = [\"codex\"]"), "`agents_deny`"),
            (
                format!("{b}agents = [\"claude\"]"),
                "`agents` does not list",
            ),
            (format!("{ack}{b}accounts = [\"cl\"]"), "not in `accounts`"),
            (
                "attempt_b_effort = \"enormous\"".to_string(),
                "`attempt_b_effort`",
            ),
            (
                format!("{ack}{b}attempt_b_model = \"opus\""),
                "a claude model",
            ),
            (
                "attempt_b_model = \"gpt-6.3-astra\"".to_string(),
                "a codex model",
            ),
            ("attempt_b_model = \"\"".to_string(), "`attempt_b_model`"),
        ] {
            let e = load(&extra).unwrap_err();
            assert!(e.contains(want), "{extra}: {e}");
        }
    }

    #[test]
    fn develop_attempts_is_off_unless_set_true() {
        let m = |t: &str| {
            parse_agent("p", &t.parse::<DocumentMut>().unwrap()).map(|a| a.develop_attempts)
        };
        assert_eq!(m(""), Ok(false));
        assert_eq!(m("develop_attempts = false"), Ok(false));
        assert_eq!(m("develop_attempts = true"), Ok(true));
        assert!(m("develop_attempts = 2").is_err());
    }

    #[test]
    fn the_routing_mode_reads_from_daemon_toml_and_the_project_file() {
        use crate::proxy::Routing;
        assert_eq!(parse_llm_routing(""), Ok(Routing::PreferredAlways));
        assert_eq!(
            parse_llm_routing("[llm]\npolicy = \"speed\"\n"),
            Ok(Routing::PreferredAlways)
        );
        for m in Routing::ALL {
            let t = format!("[llm]\nrouting = \"{}\"\n", m.name());
            assert_eq!(parse_llm_routing(&t), Ok(m));
            // The other readers of `[llm]` leave the key alone.
            assert!(parse_llm_policy(&t).is_ok());
            assert!(parse_move_after(&t).is_ok());
        }
        let bad = parse_llm_routing("[llm]\nrouting = \"fast\"\n").unwrap_err();
        assert!(bad.contains("preferred-normally"), "{bad}");
        let m =
            |t: &str| parse_agent("p", &t.parse::<DocumentMut>().unwrap()).map(|a| a.llm_routing);
        assert_eq!(m(""), Ok(None));
        assert_eq!(m("llm_routing = \"balanced\""), Ok(Some(Routing::Balanced)));
        assert!(m("llm_routing = \"fast\"").is_err());
    }

    #[test]
    fn the_old_policy_name_spending_still_reads_as_fiscal_restraint() {
        use crate::proxy::Policy;
        // daemon.toml
        assert_eq!(parse_llm_policy(""), Ok(Policy::FiscalRestraint));
        for name in ["spending", "fiscal-restraint", "fiscal_restraint"] {
            assert_eq!(
                parse_llm_policy(&format!("[llm]\npolicy = \"{name}\"\n")),
                Ok(Policy::FiscalRestraint),
                "{name}"
            );
        }
        assert_eq!(
            parse_llm_policy("[llm]\npolicy = \"speed\"\n"),
            Ok(Policy::Speed)
        );
        // `[llm]` has two readers; each leaves the other's key alone (before task 2187 each
        // refused it, so a real masond with `[llm] policy` did not start).
        let both = "[llm]\npolicy = \"spending\"\nmove_after = \"30m\"\n";
        assert_eq!(parse_llm_policy(both), Ok(Policy::FiscalRestraint));
        assert_eq!(parse_move_after(both), Ok(Some(30 * 60 * 1000)));
        assert!(parse_move_after("[llm]\nbogus = 1\n").is_err());
        let bad = parse_llm_policy("[llm]\npolicy = \"fast\"\n").unwrap_err();
        assert!(bad.contains("fiscal-restraint"), "{bad}");
        // A project file.
        let m =
            |t: &str| parse_agent("p", &t.parse::<DocumentMut>().unwrap()).map(|a| a.llm_policy);
        assert_eq!(m(""), Ok(None));
        assert_eq!(
            m("llm_policy = \"spending\""),
            Ok(Some(Policy::FiscalRestraint))
        );
        assert_eq!(
            m("llm_policy = \"fiscal-restraint\""),
            Ok(Some(Policy::FiscalRestraint))
        );
        assert_eq!(m("llm_policy = \"speed\""), Ok(Some(Policy::Speed)));
        assert!(m("llm_policy = \"fast\"").is_err());
    }

    #[test]
    fn escalate_model_defaults_to_opus_for_claude_and_can_be_changed_or_turned_off() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let m = |extra: &str| {
            parse_project("p", &format!("{base}{extra}\n"))
                .unwrap()
                .agent()
                .escalate_model
        };
        assert_eq!(m(""), Some("opus".to_string()));
        assert_eq!(m("escalate_model = \"fable\""), Some("fable".to_string()));
        assert_eq!(m("escalate_model = \"\""), None);
        assert_eq!(m("provider = \"codex\""), None);
    }

    #[test]
    fn agent_keys_are_read_and_mistakes_named() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let p = parse_project(
            "p",
            &format!("{base}provider=\"codex\"\nladder=[\"a\",\"b\"]\nmax_retries=2\nsandbox=\"bubblewrap\"\ncodex_bin=\"/x/codex\"\n"),
        )
        .unwrap();
        let a = p.agent();
        assert_eq!(
            (a.provider, a.ladder.len(), a.max_retries),
            (Provider::Codex, 2, 2)
        );
        assert_eq!(a.sandbox, mason_adapters::sandbox::SandboxKind::Bubblewrap);
        let names = crate::adapter_registry::names_text();
        for (extra, want) in [
            ("provider=\"gemini\"", names.as_str()),
            ("ladder=\"a\"", "list of model names"),
            (
                "sandbox=\"docker\"",
                "`none`, `sandbox-exec` or `bubblewrap`",
            ),
        ] {
            let e = parse_project("p", &format!("{base}{extra}\n")).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn release_kind_is_a_plugin_and_others_name_the_choice() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let p = parse_project("p", &format!("{base}[release]\nkind=\"plugin:acme\"\n")).unwrap();
        assert_eq!(
            p.services.release,
            Some(ReleaseCfg::Plugin {
                name: "acme".into()
            })
        );
        assert!(parse_project("p", base).unwrap().services.release.is_none());
        for kind in ["gitlab", "plugin:", "plugin:Bad Name"] {
            let e = parse_project("p", &format!("{base}[release]\nkind=\"{kind}\"\n")).unwrap_err();
            assert!(e.contains("`plugin:<name>`"), "{kind}: {e}");
        }
    }

    const GHA_RELEASE: &str = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n[release]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\nworkflows=[\"ios.yml\"]\nbest_effort=[\"store.yml\"]\n[release.inputs]\nversion=\"version\"\n[release.steps]\n\"Draft\"=\"draft\"\n\"Upload\"=\"destinations:testflight\"\n";

    #[test]
    fn release_kind_github_actions_parses_its_train() {
        let p = parse_project("p", GHA_RELEASE).unwrap();
        let Some(ReleaseCfg::GithubActions { repo, train, .. }) = p.services.release else {
            panic!("not github-actions")
        };
        assert_eq!(repo, "o/r");
        assert!(train.dispatch);
        assert_eq!(train.workflows.len(), 2);
        assert!(!train.workflows[1].required);
        assert_eq!(train.inputs.version.as_deref(), Some("version"));
        assert_eq!(train.steps.len(), 2);
    }

    #[test]
    fn release_train_errors_name_the_key() {
        for (from, to, want) in [
            (
                "\"Upload\"=\"destinations:testflight\"",
                "\"Upload\"=\"deploy\"",
                "`steps` maps",
            ),
            ("\"Draft\"=\"draft\"\n", "", "mapped to `draft`"),
            ("workflows=[\"ios.yml\"]", "workflows=[]", "`workflows`"),
            (
                "kind=\"github-actions\"",
                "kind=\"github-actions\"\ntrigger=\"push\"",
                "`[release] trigger`",
            ),
        ] {
            let e = parse_project("p", &GHA_RELEASE.replace(from, to)).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
    }

    #[test]
    fn release_script_kind_parses_and_rejects_bad_fields() {
        use mason_adapter_api::release_script::{ExitTable, ScriptOutcome as S};
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let ok = "[release]\nkind=\"script\"\ncommand=\"./r.sh {version} {build}\"\nwatch=\"./w.sh {tag}\"\n[release.exit]\n0=\"done\"\n1=\"failed-before-upload\"\n5=\"failed-after-upload\"\n6=\"unconfirmed\"\n";
        let p = parse_project("p", &format!("{base}{ok}")).unwrap();
        assert_eq!(
            p.services.release,
            Some(ReleaseCfg::Script {
                command: "./r.sh {version} {build}".into(),
                watch: "./w.sh {tag}".into(),
                dry_run_command: None,
                exit: ExitTable(vec![
                    (0, S::Done),
                    (1, S::FailedBeforeUpload),
                    (5, S::FailedAfterUpload),
                    (6, S::Unconfirmed)
                ]),
            })
        );
        for (from, to, want) in [
            ("command=\"./r.sh {version} {build}\"\n", "", "`[release] command` is required"),
            ("watch=\"./w.sh {tag}\"\n", "", "`[release] watch` is required"),
            ("[release.exit]\n0=\"done\"\n1=\"failed-before-upload\"\n5=\"failed-after-upload\"\n6=\"unconfirmed\"\n", "", "`[release.exit]` is required"),
            ("6=\"unconfirmed\"", "6=\"ready\"", "`[release.exit] 6`"),
            ("5=", "300=", "not an exit code"),
            ("5=", "x=", "not an exit code"),
        ] {
            let e = parse_project("p", &format!("{base}{}", ok.replace(from, to))).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
    }

    #[test]
    fn host_ci_and_tracker_can_be_a_plugin_and_other_kinds_name_the_choices() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let p = parse_project(
            "p",
            &format!(
                "{base}[host]\nkind=\"plugin:acme\"\n[ci]\nkind=\"plugin:acme-ci\"\n[tracker]\nkind=\"plugin:acme\"\n"
            ),
        )
        .unwrap();
        assert_eq!(
            p.services.host,
            Some(HostCfg::Plugin {
                name: "acme".into()
            })
        );
        assert_eq!(
            p.services.ci.unwrap().kind,
            CiKind::Plugin {
                name: "acme-ci".into()
            }
        );
        // A plugin tracker needs no repo or token.
        let t = p.services.tracker.unwrap();
        assert_eq!(t.plugin.as_deref(), Some("acme"));
        assert!(t.repo.is_empty() && t.token.is_empty());
        for (section, want) in [
            ("host", "`github`, `fake` or `plugin:<name>`"),
            ("ci", "`command` or `plugin:<name>`"),
            ("tracker", "`github` or `plugin:<name>`"),
        ] {
            for kind in ["gitlab", "plugin:", "plugin:Bad Name"] {
                let e = parse_project("p", &format!("{base}[{section}]\nkind=\"{kind}\"\n"))
                    .unwrap_err();
                assert!(e.contains(want), "{section} {kind}: {e}");
            }
        }
    }

    #[test]
    fn a_crash_service_is_read_from_services_crash() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        assert_eq!(parse_project("p", base).unwrap().services.crash, None);
        let sec = "[services.crash]\nkind=\"sentry\"\norg=\"o\"\nproject=\"app\"\n";
        let ok = format!("{base}{sec}token=\"env:SENTRY_TOKEN\"\n");
        let c = parse_project("p", &ok).unwrap().services.crash.unwrap();
        assert_eq!(
            (c.api.as_str(), c.org.as_str(), c.poll_s),
            ("https://sentry.io", "o", 900)
        );
        let literal = format!("{base}{sec}token=\"sntrys_abc\"\n");
        let e = parse_project("p", &literal).unwrap_err();
        assert!(e.contains("is a reference"), "{e}");
        let other = ok.replace("\"sentry\"", "\"crashlytics\"");
        let e = parse_project("p", &other).unwrap_err();
        assert!(e.contains("is `sentry`"), "{e}");
    }

    #[test]
    fn announce_tables_are_per_train_refs_and_off_by_default() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        assert!(parse_project("p", base)
            .unwrap()
            .services
            .announce
            .is_empty());
        let ok = format!("{base}[announce.ios]\nwebhook=\"env:HOOK\"\nready=true\n[announce.web]\nwebhook=\"file:/h\"\nformat=\"discord\"\n");
        let a = parse_project("p", &ok).unwrap().services.announce;
        assert_eq!((a["ios"].ready, a["ios"].public), (true, false));
        assert_eq!((a["web"].ready, a["web"].public), (false, false));
        assert_eq!(a["web"].format, mason_releases::announce::Format::Discord);
        let lit = format!("{base}[announce.ios]\nwebhook=\"https://hooks.example/x\"\n");
        let e = parse_project("p", &lit).unwrap_err();
        assert!(
            e.contains("`[announce.ios] webhook`") && e.contains("never the URL"),
            "{e}"
        );
        assert!(!e.contains("hooks.example"), "{e}");
        let none = format!("{base}[announce.ios]\nready=true\n");
        assert!(parse_project("p", &none)
            .unwrap_err()
            .contains("`[announce.ios] webhook` is required"));
        let bad = format!("{base}[announce.ios]\nwebhook=\"env:H\"\nready=\"yes\"\n");
        assert!(parse_project("p", &bad)
            .unwrap_err()
            .contains("`[announce.ios] ready`"));
    }

    #[test]
    fn remote_runs_sit_beside_the_git_remote_key() {
        let f = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nremote=\"origin\"\n[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n[remote_runs]\nkind=\"github-actions\"\n";
        let p = parse_project("p", f).unwrap();
        assert_eq!(p.remote.as_deref(), Some("origin"));
        assert_eq!(p.services.remote.unwrap().repo, "o/r");
    }

    #[test]
    fn the_red_rate_settings_are_read_with_their_defaults() {
        let c = parse_nodes("").unwrap();
        assert_eq!(
            (c.red_window, c.red_share_pct, c.red_retry_s),
            (8, 50, 6 * 3600)
        );
        let c = parse_nodes("[nodes]\nred_window = 4\nred_share = 0.25\nred_retry = 60\n").unwrap();
        assert_eq!((c.red_window, c.red_share_pct, c.red_retry_s), (4, 25, 60));
        for bad in ["red_window = 51", "red_share = 2", "red_retry = -1"] {
            let e = parse_nodes(&format!("[nodes]\n{bad}\n")).unwrap_err();
            assert!(e.contains("nodes.red_"), "{e}");
        }
    }

    #[test]
    fn a_projects_overflow_is_read_and_must_be_a_bool() {
        let f = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nremote=\"origin\"\n[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n[remote_runs]\nkind=\"github-actions\"\n";
        let read = |extra: &str| parse_project("p", &format!("{f}{extra}"));
        assert!(read("").unwrap().services.remote.unwrap().overflow);
        assert!(
            read("overflow=true\n")
                .unwrap()
                .services
                .remote
                .unwrap()
                .overflow
        );
        assert!(
            !read("overflow=false\n")
                .unwrap()
                .services
                .remote
                .unwrap()
                .overflow
        );
        for bad in ["overflow=\"false\"\n", "overflow=0\n"] {
            let e = read(bad).unwrap_err();
            assert!(e.contains("`[remote_runs] overflow`"), "{e}");
        }
    }

    #[test]
    fn a_projects_prefer_is_read_and_slower_max_is_a_factor() {
        let f = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nremote=\"origin\"\n[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n[remote_runs]\nkind=\"github-actions\"\n";
        let p = parse_project("p", f).unwrap();
        assert_eq!(p.services.remote.unwrap().prefer, None);
        let p = parse_project("p", &format!("{f}prefer=\"github\"\n")).unwrap();
        assert_eq!(p.services.remote.unwrap().prefer, Some(Prefer::Github));
        let p = parse_project("p", &format!("{f}prefer=\"nodes\"\n")).unwrap();
        assert_eq!(p.services.remote.unwrap().prefer, Some(Prefer::Nodes));
        assert!(parse_project("p", &format!("{f}prefer=\"x\"\n"))
            .unwrap_err()
            .contains("`[remote_runs] prefer`"));
        assert_eq!(parse_nodes("").unwrap().slower_max_pct, 150);
        assert_eq!(parse_nodes("").unwrap().node_prefer_pct, 25);
        assert_eq!(
            parse_nodes("[order]\nnode_prefer_pct = 40\n")
                .unwrap()
                .node_prefer_pct,
            40
        );
        assert!(parse_nodes("[order]\nnode_prefer_pct = \"x\"\n").is_err());
        assert_eq!(
            parse_nodes("[nodes]\nslower_max = 2.5\n")
                .unwrap()
                .slower_max_pct,
            250
        );
        assert_eq!(
            parse_nodes("[nodes]\nslower_max = 0\n")
                .unwrap()
                .slower_max_pct,
            0
        );
        assert!(parse_nodes("[nodes]\nslower_max = \"x\"\n")
            .unwrap_err()
            .contains("nodes.slower_max"));
    }

    #[test]
    fn a_placement_mode_needs_no_remote_runs_and_is_one_of_the_four() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let p = parse_project("p", &format!("{base}[placement]\nmode=\"favor-remote\"\n")).unwrap();
        assert_eq!(p.services.placement.as_deref(), Some("favor-remote"));
        assert!(p.services.remote.is_none());
        assert_eq!(parse_project("p", base).unwrap().services.placement, None);
        for bad in ["\"sometimes\"", "3"] {
            let e = parse_project("p", &format!("{base}[placement]\nmode={bad}\n")).unwrap_err();
            assert!(e.contains("`[placement] mode`"), "{e}");
        }
    }

    #[test]
    fn landing_units_defaults_to_one_and_a_bad_value_does_not_make_it_negative() {
        let head = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n[remote_runs]\nkind=\"github-actions\"\n";
        let units = |extra: &str| {
            parse_project("p", &format!("{head}{extra}"))
                .unwrap()
                .services
                .remote
                .unwrap()
                .landing_units
        };
        assert_eq!(units(""), 1, "the default keeps one unit");
        assert_eq!(units("landing_units = 2\n"), 2);
        assert_eq!(units("landing_units = 0\n"), 0, "0 turns it off");
        assert_eq!(
            units("landing_units = -3\n"),
            0,
            "a negative one clamps to off"
        );
        assert_eq!(
            units("landing_units = \"two\"\n"),
            1,
            "not a number: the default"
        );
    }

    #[test]
    fn the_remote_section_defaults_to_the_ci_repository_and_token() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let ci = "[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n";
        let rem = "[remote_runs]\nkind=\"github-actions\"\n";
        let p = parse_project("p", &format!("{base}{ci}{rem}")).unwrap();
        let r = p.services.remote.unwrap();
        assert_eq!(
            (
                r.repo.as_str(),
                r.token.as_str(),
                r.workflow.as_str(),
                r.runs_on.as_str(),
                r.pickup_timeout_s,
                r.fallback_local
            ),
            (
                "o/r",
                "env:T",
                "mason-run.yml",
                "ubuntu-latest",
                1200,
                false
            )
        );
        let own = "[remote_runs]\nkind=\"github-actions\"\nrepo=\"a/b\"\ntoken=\"file:/t\"\nworkflow=\"w.yml\"\nruns_on=\"macos-latest\"\npickup_timeout=60\nfallback=\"local\"\ntest_env={ MASON_TEST_MIN_WAIT_S = \"180\" }\n";
        let r = parse_project("p", &format!("{base}{ci}{own}"))
            .unwrap()
            .services
            .remote
            .unwrap();
        assert_eq!(
            (
                r.repo.as_str(),
                r.token.as_str(),
                r.workflow.as_str(),
                r.runs_on.as_str()
            ),
            ("a/b", "file:/t", "w.yml", "macos-latest")
        );
        assert!(r.fallback_local && r.pickup_timeout_s == 60 && r.spill_after_s == 120);
        assert_eq!(
            r.test_env,
            vec![("MASON_TEST_MIN_WAIT_S".to_string(), "180".to_string())]
        );
        // Without `[ci]` there is nothing to default from; a literal token and unknown values
        // are refused.
        for (bad, want) in [
            (
                format!("{base}[remote]\nkind=\"github-actions\"\n"),
                "would clash with the git remote key",
            ),
            (format!("{base}{rem}"), "`[remote_runs] repo` is required"),
            (
                format!(
                    "{base}[remote_runs]\nkind=\"github-actions\"\nrepo=\"a/b\"\ntoken=\"abc\"\n"
                ),
                "a reference",
            ),
            (
                format!("{base}{ci}[remote_runs]\nkind=\"github-actions\"\nfallback=\"x\"\n"),
                "fallback",
            ),
            (
                format!("{base}{ci}[remote_runs]\nkind=\"jenkins\"\n"),
                "`[remote_runs] kind`",
            ),
        ] {
            let e = parse_project("p", &bad).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn ci_kinds_jenkins_and_generic_parse_and_refuse_a_literal_token() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let j = parse_project("p", &format!("{base}[ci]\nkind=\"jenkins\"\nurl=\"https://ci\"\njob=\"a/b\"\ntoken=\"env:J\"\ncrumb=true\n")).unwrap();
        assert!(matches!(
            j.services.ci.unwrap().kind,
            CiKind::Jenkins { crumb: true, .. }
        ));
        let g = parse_project("p", &format!("{base}[ci]\nkind=\"generic\"\ntrigger=\"echo\"\nstatus_url=\"https://x/{{run}}\"\n")).unwrap();
        assert!(matches!(
            g.services.ci.unwrap().kind,
            CiKind::Generic { .. }
        ));
        for (ci, want) in [
            (
                "kind=\"jenkins\"\nurl=\"u\"\njob=\"j\"\ntoken=\"secret\"",
                "never the token itself",
            ),
            (
                "kind=\"generic\"\ntrigger=\"a\"\ntrigger_url=\"b\"\nstatus=\"c\"",
                "exactly one of",
            ),
            (
                "kind=\"generic\"\ntrigger=\"a\"\nstatus=\"c\"\ntoken=\"raw\"",
                "never the token itself",
            ),
        ] {
            let e = parse_project("p", &format!("{base}[ci]\n{ci}\n")).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn the_infrastructure_judge_is_off_by_default_and_github_only() {
        let base = "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n";
        let gh = "[ci]\nkind=\"github-actions\"\nrepo=\"o/r\"\ntoken=\"env:T\"\n";
        let c = parse_project("p", &format!("{base}{gh}"))
            .unwrap()
            .services
            .ci
            .unwrap();
        assert!(!c.infra_judge && c.infra_patterns.is_empty());
        let c = parse_project(
            "p",
            &format!("{base}{gh}infra_judge=true\ninfra_patterns=[\"sim flake\"]\n"),
        )
        .unwrap()
        .services
        .ci
        .unwrap();
        assert!(c.infra_judge);
        assert_eq!(c.infra_patterns, ["sim flake"]);
        let e = parse_project("p", &format!("{base}{gh}infra_patterns=[\"x\"]\n")).unwrap_err();
        assert!(e.contains("needs `infra_judge = true`"), "{e}");
        let e = parse_project(
            "p",
            &format!(
                "{base}[ci]\nkind=\"command\"\ntrigger=\"a\"\nstatus=\"b\"\ninfra_judge=true\n"
            ),
        )
        .unwrap_err();
        assert!(e.contains("github-actions"), "{e}");
    }

    #[test]
    fn a_remote_must_be_a_plain_name() {
        for bad in ["--upload-pack=x", "-o", "a..b", ".hid", "a b"] {
            let e = parse_project(
                "p",
                &format!("path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nremote=\"{bad}\"\n"),
            )
            .unwrap_err();
            assert!(e.contains(bad), "{e:?}");
        }
        for ok in ["origin", "up-stream.2"] {
            parse_project(
                "p",
                &format!("path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nremote=\"{ok}\"\n"),
            )
            .unwrap();
        }
    }

    #[test]
    fn mistakes_are_named() {
        for (id, t, want) in [
            ("p", "base=\"m\"\ntest=\"t\"\n", "`path` is required"),
            ("p", "path=\"/r\"\ntest=\"t\"\n", "`base` is required"),
            ("p", "path=\"/r\"\nbase=\"m\"\n", "`test` is required"),
            (
                "p",
                "path=\"/r\"\nbase=\"-rf\"\ntest=\"t\"\n",
                "not a plain branch name",
            ),
            (
                "P x",
                "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n",
                "must be lowercase",
            ),
            ("p", "path = = =", "not valid TOML"),
        ] {
            let e = parse_project(id, t).unwrap_err();
            assert!(e.contains(want), "{e:?} should contain {want:?}");
        }
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir.join("projects")).unwrap();
        let f = if name == "providers" {
            dir.join("providers.toml")
        } else {
            dir.join("projects").join(format!("{name}.toml"))
        };
        std::fs::write(f, text).unwrap();
    }

    const PROJ: &str = "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\n";

    #[test]
    fn accounts_resolve_at_load_and_a_missing_one_is_refused_by_name() {
        let d = tempfile::tempdir().unwrap();
        // No providers.toml: the one default account.
        write(d.path(), "p", PROJ);
        assert_eq!(load_projects(d.path()).unwrap()[0].account, "claude");
        // A project on codex with no codex account: refused, naming the fix.
        write(d.path(), "q", &format!("{PROJ}provider=\"codex\"\n"));
        let e = load_projects(d.path()).unwrap_err().join("\n");
        assert!(e.contains("q:") && e.contains("adapter = \"codex\""), "{e}");
        write(
            d.path(),
            "providers",
            "[provider.a]\nadapter=\"claude\"\nbilling=\"subscription\"\n[provider.x]\nadapter=\"codex\"\nbilling=\"api\"\n",
        );
        let ps = load_projects(d.path()).unwrap();
        let of = |id: &str| ps.iter().find(|p| p.id == id).unwrap().account.clone();
        assert_eq!((of("p"), of("q")), ("a".into(), "x".into()));
        // Naming a missing account.
        write(d.path(), "r", &format!("{PROJ}account=\"missing\"\n"));
        let e = load_projects(d.path()).unwrap_err().join("\n");
        assert!(e.contains("r:") && e.contains("\"missing\""), "{e}");
        // A bad providers.toml fails the load.
        write(
            d.path(),
            "providers",
            "[provider.a]\nadapter=\"claude\"\nbilling=\"x\"\n",
        );
        assert!(load_projects(d.path()).is_err());
    }

    #[test]
    fn a_node_is_off_by_default_and_bad_values_name_the_setting() {
        use super::{parse_node, NodeCfg};
        assert_eq!(parse_node("").unwrap(), NodeCfg::default());
        assert!(!NodeCfg::default().serve);
        let n = parse_node("[node]\nserve = true\nport = 9000\nbind = [\"10.0.0.2\"]\n").unwrap();
        assert!(n.serve && n.port == 9000 && n.bind == [std::net::IpAddr::from([10, 0, 0, 2])]);
        for (bad, names) in [
            ("[node]\nserve = 1\n", "node.serve"),
            ("[node]\nport = 70000\n", "node.port"),
            ("[node]\nbind = []\n", "node.bind"),
            ("[node]\nbind = [\"x\"]\n", "node.bind"),
            ("[node]\ntoken = \"x\"\n", "node.token"),
            ("node = 3\n", "`node`"),
        ] {
            let e = parse_node(bad).unwrap_err();
            assert!(e.contains(names) && e.contains("daemon.toml"), "{bad}: {e}");
        }
        // The port reader leaves both tables alone.
        assert_eq!(
            super::parse_daemon_port("[node]\nserve = true\n[nodes]\nenabled = true\n").unwrap(),
            None
        );
    }

    #[test]
    fn a_node_hosts_a_model_server_and_drops_its_jobs_while_a_session_uses_it() {
        use super::parse_nodes;
        use crate::providers::ServerKind;
        let c = parse_nodes(
            "[nodes.default]\nmax_jobs = 6\n[nodes.marmot]\nmax_jobs = 4\n\
             [nodes.marmot.llm]\nserver = \"ollama\"\nport = 11434\nmodel = \"qwen3-coder:30b\"\n\
             memory_gb = 19\njobs_while_loaded = 1\n\
             [nodes.studio.llm]\nserver = \"mlx\"\nport = 8080\nmodel = \"big\"\n",
        )
        .unwrap();
        let m = &c.llm["marmot"];
        assert_eq!(
            (
                m.server,
                m.port,
                m.model.as_str(),
                m.memory_gb,
                m.jobs_while_loaded
            ),
            (ServerKind::Ollama, 11434, "qwen3-coder:30b", 19, Some(1))
        );
        assert_eq!(c.llm["studio"].server, ServerKind::Mlx);
        assert_eq!(c.llm["studio"].jobs_while_loaded, None);
        // The llm table is not a node setting: it leaves the settings alone.
        assert_eq!(c.settings_for("marmot").max_jobs, 4);
        // Capacity drops while a session uses the model, and returns after.
        assert_eq!(c.settings_in_use("marmot", false).max_jobs, 4);
        assert_eq!(c.settings_in_use("marmot", true).max_jobs, 1);
        assert_eq!(c.settings_in_use("marmot", false).max_jobs, 4);
        // No `jobs_while_loaded`, or no model on the node: unchanged. Never raised.
        assert_eq!(c.settings_in_use("studio", true).max_jobs, 6);
        assert_eq!(c.settings_in_use("mini", true).max_jobs, 6);
        let low = parse_nodes(
            "[nodes.a]\nmax_jobs = 2\n[nodes.a.llm]\nserver = \"llamacpp\"\nport = 1\nmodel = \"m\"\njobs_while_loaded = 5\n",
        )
        .unwrap();
        assert_eq!(low.settings_in_use("a", true).max_jobs, 2);
        // The node finds its own section by host name, or the only one.
        assert_eq!(c.llm_for_self("Marmot.local").unwrap().0, "marmot");
        assert!(c.llm_for_self("other").is_none());
        assert_eq!(low.llm_for_self("whatever").unwrap().0, "a");
        for bad in [
            "[nodes.m.llm]\nserver = \"vllm\"\nport = 1\nmodel = \"x\"\n",
            "[nodes.m.llm]\nserver = \"mlx\"\nmodel = \"x\"\n",
            "[nodes.m.llm]\nserver = \"mlx\"\nport = 0\nmodel = \"x\"\n",
            "[nodes.m.llm]\nserver = \"mlx\"\nport = 1\n",
            "[nodes.m.llm]\nserver = \"mlx\"\nport = 1\nmodel = \"x\"\njobs_while_loaded = 0\n",
            "[nodes.m.llm]\nserver = \"mlx\"\nport = 1\nmodel = \"x\"\ncolour = 1\n",
            "[nodes.m]\nllm = 3\n",
        ] {
            let e = parse_nodes(bad).unwrap_err();
            assert!(e.contains("nodes.m"), "{bad}: {e}");
        }
        // What the node reports.
        let j = m.status_json(Ok(()), Some(vec!["qwen3-coder:30b".into()]));
        assert_eq!(
            (j["up"].as_bool(), j["state"].as_str()),
            (Some(true), Some("up"))
        );
        assert_eq!(j["loaded"][0], "qwen3-coder:30b");
        let j = m.status_json(Err("down".into()), None);
        assert_eq!(
            (j["up"].as_bool(), j["state"].as_str()),
            (Some(false), Some("down"))
        );
    }

    #[test]
    fn the_coordinators_nodes_tables_layer_default_then_the_node() {
        use super::{parse_nodes, NodeSettings, OnSwitchOff, Prefer};
        let c = parse_nodes("").unwrap();
        assert!(!c.enabled && c.prefer == Prefer::Nodes && c.projects.is_none());
        assert_eq!(c.settings_for("studio"), NodeSettings::default());
        let c = parse_nodes(
            "[nodes]\nenabled = true\nprefer = \"github\"\nstatic = [\"studio.local:7425\", \"127.0.0.1:1\"]\n\
             status_every_s = 2\nlost_after_polls = 3\nprojects = [\"mason\"]\nexclude = [\"star\"]\n\
             [nodes.default]\nmax_jobs = 4\non_switch_off = \"cancel\"\n[nodes.studio]\nmax_jobs = 6\nmax_die_c = 90\n",
        )
        .unwrap();
        assert!(
            c.push_runtime,
            "a runtime is pushed unless the owner says not"
        );
        assert!(
            !parse_nodes("[nodes]\npush_runtime = false\n")
                .unwrap()
                .push_runtime
        );
        assert!(parse_nodes("[nodes]\npush_runtime = 1\n")
            .unwrap_err()
            .contains("nodes.push_runtime"));
        assert!(!c.coordinator_only);
        assert!(
            parse_nodes("[nodes]\ncoordinator_only = true\n")
                .unwrap()
                .coordinator_only
        );
        assert!(parse_nodes("[nodes]\ncoordinator_only = 1\n")
            .unwrap_err()
            .contains("nodes.coordinator_only"));
        assert!(c.enabled && c.prefer == Prefer::Github);
        assert_eq!(c.static_hosts, ["studio.local:7425", "127.0.0.1:1"]);
        assert_eq!((c.status_every_s, c.lost_after_polls), (2, 3));
        let r = parse_nodes("[nodes.marmot]\nreconnect = \" ~/fix.sh \"\nmax_jobs = 2\n").unwrap();
        assert_eq!(
            r.reconnect.get("marmot").map(String::as_str),
            Some("~/fix.sh")
        );
        assert!(r.per_node.contains_key("marmot"));
        assert!(parse_nodes("[nodes.marmot]\nreconnect = \"  \"\n").is_err());
        assert!(parse_nodes("[nodes.marmot]\nreconnect = 3\n").is_err());
        assert!(c.allows("mason") && !c.allows("star") && !c.allows("other"));
        let s = c.settings_for("studio");
        assert_eq!(
            (s.max_jobs, s.max_die_c, s.on_switch_off),
            (6, 90, OnSwitchOff::Cancel)
        );
        let other = c.settings_for("mini");
        assert_eq!((other.max_jobs, other.max_die_c), (4, 0));
        for (bad, names) in [
            ("[nodes]\nenabled = \"yes\"\n", "nodes.enabled"),
            ("[nodes]\nprefer = \"x\"\n", "nodes.prefer"),
            ("[nodes]\nstatic = [\"nohost\"]\n", "nodes.static"),
            ("[nodes]\nstatus_every_s = 0\n", "nodes.status_every_s"),
            ("[nodes]\nbogus = 1\n", "nodes.bogus"),
            ("[nodes.default]\nmax_jobs = 0\n", "nodes.default.max_jobs"),
            (
                "[nodes.default]\nmax_die_c = 20\n",
                "nodes.default.max_die_c",
            ),
            (
                "[nodes.studio]\non_switch_off = \"x\"\n",
                "nodes.studio.on_switch_off",
            ),
            ("[nodes.studio]\nzzz = 1\n", "nodes.studio.zzz"),
        ] {
            let e = parse_nodes(bad).unwrap_err();
            assert!(e.contains(names) && e.contains("daemon.toml"), "{bad}: {e}");
        }
    }

    #[test]
    fn settings_travel_as_json_and_the_strictest_wins() {
        use super::{NodeSettings, OnSwitchOff};
        let s = NodeSettings {
            max_jobs: 3,
            ..NodeSettings::default()
        };
        assert_eq!(NodeSettings::from_json(&s.to_json()).unwrap(), s);
        assert_eq!(
            NodeSettings::from_json(&serde_json::json!({})).unwrap(),
            NodeSettings::default()
        );
        for bad in [
            serde_json::json!({"max_jobs": 0}),
            serde_json::json!({"max_jobs": "x"}),
            serde_json::json!({"on_switch_off": "later"}),
            serde_json::json!({"nope": 1}),
            serde_json::json!([1]),
        ] {
            assert!(NodeSettings::from_json(&bad).is_err(), "{bad}");
        }
        let a = NodeSettings {
            max_jobs: 4,
            max_other_cpu_pct: 60,
            min_disk_free_gb: 10,
            min_other_disk_free_gb: 5,
            lease_s: 300,
            max_die_c: 0,
            max_swap_used_gb: 0,
            on_switch_off: OnSwitchOff::Drain,
        };
        let b = NodeSettings {
            max_jobs: 2,
            max_other_cpu_pct: 80,
            min_disk_free_gb: 40,
            min_other_disk_free_gb: 8,
            lease_s: 120,
            max_die_c: 85,
            max_swap_used_gb: 6,
            on_switch_off: OnSwitchOff::Cancel,
        };
        let m = NodeSettings::strictest(&[a, b]);
        assert_eq!(
            (
                m.max_jobs,
                m.max_other_cpu_pct,
                m.min_disk_free_gb,
                m.min_other_disk_free_gb,
                m.lease_s,
                m.max_die_c,
                m.max_swap_used_gb,
                m.on_switch_off
            ),
            (2, 60, 40, 8, 120, 85, 6, OnSwitchOff::Cancel)
        );
        assert_eq!(NodeSettings::strictest(&[]), NodeSettings::default());
        assert_eq!(NodeSettings::strictest(&[a]), a);
    }

    #[test]
    fn telemetry_is_off_by_default_and_bad_values_name_the_file_and_setting() {
        use super::{parse_telemetry, OtlpEndpoint};
        for off in ["", "[daemon]\nport = 1\n", "[telemetry]\n"] {
            assert_eq!(parse_telemetry(off).unwrap().otlp_endpoint, None, "{off}");
        }
        let on = |url: &str| {
            parse_telemetry(&format!("[telemetry]\notlp_endpoint = \"{url}\"\n"))
                .map(|t| t.otlp_endpoint.unwrap())
        };
        let e = |url: &str, host: &str, port, path: &str| OtlpEndpoint {
            url: url.into(),
            host: host.into(),
            port,
            path: path.into(),
        };
        assert_eq!(
            on("http://127.0.0.1:4318/").unwrap(),
            e("http://127.0.0.1:4318", "127.0.0.1", 4318, "")
        );
        assert_eq!(
            on("http://collector.local/otlp/").unwrap(),
            e(
                "http://collector.local/otlp",
                "collector.local",
                80,
                "/otlp"
            )
        );
        assert_eq!(
            on("http://[::1]:9").unwrap(),
            e("http://[::1]:9", "::1", 9, "")
        );
        for bad in [
            "https://c:4318",
            "grpc://c:4317",
            "127.0.0.1:4318",
            "http://",
            "http://a b",
            "http://u@c",
            "http://c?x=1",
            "http://c:0",
            "http://c:70000",
            "http://[nope]:1",
            "http://c,d",
        ] {
            let e = on(bad).unwrap_err();
            assert!(
                e.starts_with("daemon.toml: telemetry.otlp_endpoint "),
                "{bad}: {e}"
            );
        }
        for bad in [
            "telemetry = 1\n",
            "[telemetry]\notlp_endpoint = 4318\n",
            "[telemetry]\nwat = 1\n",
        ] {
            let e = parse_telemetry(bad).unwrap_err();
            assert!(
                e.starts_with("daemon.toml: ") && e.contains("telemetry"),
                "{e}"
            );
        }
        // The port reader leaves the table to `parse_telemetry`.
        assert_eq!(
            super::parse_daemon_port("[telemetry]\nwat = 1\n").unwrap(),
            None
        );
    }

    #[test]
    fn lan_is_off_by_default_and_bad_values_name_the_file() {
        use super::{parse_lan, LanCfg};
        let h = std::path::Path::new("/h");
        assert_eq!(
            super::parse_onboarding("", h).unwrap().roots,
            [std::path::PathBuf::from("/h/git")]
        );
        assert_eq!(
            super::parse_onboarding("[onboarding]\nroots = [\"~\", \"/a\", \"~/x\"]\n", h)
                .unwrap()
                .roots,
            ["/h", "/a", "/h/x"].map(std::path::PathBuf::from)
        );
        assert!(super::parse_onboarding("[onboarding]\nroots = \"x\"\n", h).is_err());
        assert!(super::parse_onboarding("[onboarding]\nfoo = 1\n", h).is_err());
        assert_eq!(parse_lan("").unwrap(), LanCfg::default());
        assert!(!LanCfg::default().enabled);
        assert_eq!(
            parse_lan("[daemon]\nport = 1\n").unwrap(),
            LanCfg::default()
        );
        let l = parse_lan("[lan]\nenabled = true\nport = 9000\n").unwrap();
        assert!(l.enabled && l.port == 9000);
        for bad in [
            "[lan]\nenabled = \"yes\"\n",
            "[lan]\nport = 70000\n",
            "[lan]\nhost = \"x\"\n",
            "[lan]\nhosts = \"x\"\n",
            "[lan]\nhosts = [1]\n",
            "[lan]\nhosts = [\"a b\"]\n",
            "[lan]\nhosts = [\"a&alt=b\"]\n",
            "[lan]\nhosts = [\"\"]\n",
            "[lan]\nbind = []\n",
            "[lan]\nbind = \"0.0.0.0\"\n",
            "[lan]\nbind = [\"not-an-ip\"]\n",
            "lan = 3\n",
        ] {
            let e = parse_lan(bad).unwrap_err();
            assert!(e.starts_with("daemon.toml: "), "{e}");
        }
        let l = parse_lan(
            "[lan]\nhosts = [\"mac.tail.ts.net\", \"100.64.0.1\", \"100.64.0.1\"]\nbind = [\"127.0.0.1\", \"::1\"]\n",
        )
        .unwrap();
        assert_eq!(l.hosts, ["mac.tail.ts.net", "100.64.0.1"]);
        assert_eq!(l.bind.len(), 2);
        assert_eq!(
            LanCfg::default().bind,
            vec![std::net::IpAddr::from([0, 0, 0, 0])]
        );
        assert!(LanCfg::default().hosts.is_empty());
        // The port parser leaves the table alone.
        assert_eq!(
            super::parse_daemon_port("[lan]\nenabled = true\n").unwrap(),
            None
        );
    }

    #[test]
    fn llm_section_still_sets_sessions_for_an_account() {
        let r = crate::sched::parse_resource_cfg("[llm]\nclaude = 2\n").unwrap();
        let accts = crate::providers::default_accounts();
        assert!(crate::providers::check_llm_conflict(&accts, &r.llm).is_ok());
        let b = crate::sched::Broker::new(
            tempfile::tempdir().unwrap().keep(),
            tempfile::tempdir().unwrap().keep().join("limits.kv"),
            &r,
            4,
            std::sync::Arc::new(crate::cpu::FileCpu("/nonexistent".into())),
            &accts,
        )
        .unwrap();
        assert_eq!(b.limit("llm:claude"), Some(2));
    }

    #[test]
    fn the_example_project_file_has_a_tracker_block_that_parses_once_uncommented() {
        let text = include_str!("../../../docs/examples/mason-self.project.toml");
        let off = parse_project("mason", text).unwrap();
        assert!(
            off.services.tracker.is_none(),
            "off until the owner turns it on"
        );
        let on: String = text
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(r)
                    if r.starts_with("[tracker]")
                        || r.starts_with("kind = \"github\"")
                        || r.starts_with("repo =")
                        || r.starts_with("token =")
                        || r.starts_with("label =")
                        || r.starts_with("interval_s =")
                        || r.starts_with("webhook_secret =") =>
                {
                    r.to_string()
                }
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let t = parse_project("mason", &on)
            .unwrap()
            .services
            .tracker
            .unwrap();
        assert_eq!((t.label.as_str(), t.interval_s), ("mason", 60));
        assert!(t.token.starts_with("env:") && t.webhook_secret.is_some());
        let literal = on.replace("env:MASON_GITHUB_TOKEN", "ghp_literal");
        assert!(
            parse_project("mason", &literal).is_err(),
            "a literal token is refused"
        );
    }

    #[test]
    fn targets_settings_are_read_and_bad_ones_name_the_file() {
        assert_eq!(parse_targets("").unwrap(), TargetsCfg::default());
        let t = parse_targets(
            "[targets]\nprovider = \"fake\"\nfake_file = \"/x/d.json\"\npoll_ms = 500\n",
        )
        .unwrap();
        assert!(t.fake && t.poll_ms == 500);
        assert_eq!(t.fake_file, Some(PathBuf::from("/x/d.json")));
        for bad in [
            "[targets]\nprovider = \"cloud\"\n",
            "[targets]\nprovider = \"fake\"\n",
            "[targets]\npoll_ms = 5\n",
            "[targets]\nwat = 1\n",
        ] {
            let e = parse_targets(bad).unwrap_err();
            assert!(e.starts_with("daemon.toml: "), "{e}");
        }
        // [targets] does not trip the [daemon] port reader.
        assert_eq!(
            parse_daemon_port("[targets]\npoll_ms = 500\n[daemon]\nport = 9\n").unwrap(),
            Some(9)
        );
    }
}
