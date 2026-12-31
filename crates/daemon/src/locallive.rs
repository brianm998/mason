// SPDX-License-Identifier: GPL-3.0-or-later

//! What the local model accounts' servers do now (task 4743): is the server up, how busy are the
//! CPU and the GPU because of it, how fast is it and how close to a limit. One thread reads all
//! local accounts in turn; the figures and 10 minutes of GPU and CPU points stay in memory and
//! `GET /providers/live` answers from them. `docs/local-models.md` says which figure comes from
//! where.
//!
//! A figure nobody gave is absent (`None`, `has_*` false), never 0.

use crate::daemon::{now_ms, Daemon};
use crate::localmodel::{self, Place};
use crate::providers::{Account, ServerKind};
use mason_platform::gpu;
use mason_protocol::{ProviderLive, ProviderLivePoint, ProviderLiveView};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Between two passes while an account has a session or a client is watching.
pub const BUSY: Duration = Duration::from_secs(5);
/// Between two passes otherwise.
pub const IDLE: Duration = Duration::from_secs(60);
/// A client that asked this recently is watching.
pub const WATCHED: Duration = Duration::from_secs(30);
/// How long a point is kept.
pub const KEEP_MS: u64 = 10 * 60 * 1000;
/// The time limit of each request and program run.
const LIMIT: Duration = Duration::from_secs(1);

/// How long between two passes.
pub fn pace(has_session: bool, asked_ago: Option<Duration>) -> Duration {
    if has_session || asked_ago.is_some_and(|a| a < WATCHED) {
        BUSY
    } else {
        IDLE
    }
}

/// The server's running totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub prompt: u64,
    pub completion: u64,
    pub cached: Option<u64>,
}

/// What a server says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerFigures {
    pub model_loaded: Option<bool>,
    pub loaded_models: Vec<String>,
    pub uptime_s: Option<u64>,
    pub running: Option<u32>,
    pub waiting: Option<u32>,
    pub memory_used: Option<u64>,
    pub memory_max: Option<u64>,
    pub generation_tps: Option<f64>,
    pub prompt_tps: Option<f64>,
    pub totals: Option<Totals>,
    pub pid: Option<u32>,
}

impl ServerFigures {
    /// The share of the prompt tokens so far that came from the cache.
    pub fn cache_share(&self) -> Option<f64> {
        let t = self.totals?;
        let cached = t.cached?;
        (t.prompt > 0 && cached <= t.prompt).then(|| cached as f64 / t.prompt as f64)
    }
}

/// The body of a 200 answer to a GET of this path, or `None`.
pub type Ask<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// How one kind of server says what it does.
pub trait ServerStats: Sync {
    fn read(&self, ask: &Ask<'_>, model: &str) -> ServerFigures;
}

fn json(ask: &Ask<'_>, path: &str) -> Option<Value> {
    serde_json::from_str(&ask(path)?).ok()
}

fn count(v: &Value, key: &str) -> Option<u64> {
    v.get(key)?.as_u64()
}

fn small(v: &Value, key: &str) -> Option<u32> {
    count(v, key).and_then(|n| u32::try_from(n).ok())
}

/// A speed; 0 is what a server says before it has measured any.
fn speed(n: Option<f64>) -> Option<f64> {
    n.filter(|n| n.is_finite() && *n > 0.0)
}

/// oMLX: `/api/status`, `/v1/models/status` and `/health`, none of which needs a login.
struct Omlx;

impl ServerStats for Omlx {
    fn read(&self, ask: &Ask<'_>, model: &str) -> ServerFigures {
        let Some(s) = json(ask, "/api/status").filter(|s| s.get("active_requests").is_some())
        else {
            return ServerFigures::default();
        };
        let loaded_models: Vec<String> = s["loaded_models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str().or_else(|| m["id"].as_str()))
            .map(String::from)
            .collect();
        let listed = json(ask, "/v1/models/status").and_then(|v| {
            v.get("models")
                .or_else(|| v.get("data"))?
                .as_array()?
                .iter()
                .find(|m| m["id"].as_str() == Some(model))?["loaded"]
                .as_bool()
        });
        let model_loaded = listed.or_else(|| {
            s["loaded_models"]
                .is_array()
                .then(|| localmodel::has_model(&loaded_models, model))
        });
        let totals = count(&s, "total_prompt_tokens")
            .zip(count(&s, "total_completion_tokens"))
            .map(|(prompt, completion)| Totals {
                prompt,
                completion,
                cached: count(&s, "total_cached_tokens"),
            });
        ServerFigures {
            model_loaded,
            loaded_models,
            uptime_s: s["uptime_seconds"].as_f64().map(|u| u as u64),
            running: small(&s, "active_requests"),
            waiting: small(&s, "waiting_requests"),
            memory_used: count(&s, "model_memory_used"),
            memory_max: count(&s, "model_memory_max").filter(|m| *m > 0),
            generation_tps: speed(s["avg_generation_tps"].as_f64()),
            prompt_tps: speed(s["avg_prefill_tps"].as_f64()),
            totals,
            pid: json(ask, "/health").and_then(|h| small(&h, "pid")),
        }
    }
}

/// Ollama: `/api/ps`, the models in memory.
struct Ollama;

impl ServerStats for Ollama {
    fn read(&self, ask: &Ask<'_>, model: &str) -> ServerFigures {
        let Some(v) = json(ask, "/api/ps") else {
            return ServerFigures::default();
        };
        let Some(models) = v["models"].as_array() else {
            return ServerFigures::default();
        };
        let loaded_models: Vec<String> = models
            .iter()
            .filter_map(|m| m["name"].as_str().map(String::from))
            .collect();
        ServerFigures {
            model_loaded: Some(localmodel::has_model(&loaded_models, model)),
            memory_used: models
                .iter()
                .map(|m| count(m, "size_vram"))
                .sum::<Option<u64>>(),
            loaded_models,
            ..Default::default()
        }
    }
}

/// llama.cpp: `/slots` and `/metrics`, each only when the server has it on.
struct LlamaCpp;

impl ServerStats for LlamaCpp {
    fn read(&self, ask: &Ask<'_>, _model: &str) -> ServerFigures {
        let mut f = ServerFigures::default();
        if let Some(slots) = json(ask, "/slots").and_then(|v| v.as_array().cloned()) {
            if slots.iter().all(|s| s["is_processing"].is_boolean()) {
                let busy = slots.iter().filter(|s| s["is_processing"] == true).count();
                f.running = u32::try_from(busy).ok();
            }
        }
        let Some(text) = ask("/metrics") else {
            return f;
        };
        let metric = |name: &str| -> Option<f64> {
            text.lines().find_map(|l| {
                let (key, value) = l.split_once(' ')?;
                (key.strip_prefix("llamacpp:")? == name)
                    .then(|| value.trim().parse::<f64>().ok())?
            })
        };
        let whole = |name: &str| metric(name).filter(|n| *n >= 0.0).map(|n| n as u64);
        f.running = whole("requests_processing")
            .and_then(|n| u32::try_from(n).ok())
            .or(f.running);
        f.waiting = whole("requests_deferred").and_then(|n| u32::try_from(n).ok());
        f.generation_tps = speed(metric("predicted_tokens_seconds"));
        f.prompt_tps = speed(metric("prompt_tokens_seconds"));
        f.totals = whole("prompt_tokens_total")
            .zip(whole("tokens_predicted_total"))
            .map(|(prompt, completion)| Totals {
                prompt,
                completion,
                cached: None,
            });
        f
    }
}

/// A server that says nothing of itself (`mlx_lm.server`).
struct Silent;

impl ServerStats for Silent {
    fn read(&self, _ask: &Ask<'_>, _model: &str) -> ServerFigures {
        ServerFigures::default()
    }
}

pub fn stats_for(kind: ServerKind) -> &'static dyn ServerStats {
    match kind {
        ServerKind::OpenAi => &Omlx,
        ServerKind::Ollama => &Ollama,
        ServerKind::LlamaCpp => &LlamaCpp,
        ServerKind::Mlx => &Silent,
    }
}

/// The last finished stretch of work, from the server's totals (which move only when a request
/// ends). The stretch runs from the last reading that found the server idle, so it includes
/// reading the prompt and up to one interval of waiting: the speeds read low, not high.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stretch {
    base: Option<(u64, Totals)>,
    pub generation_tps: Option<f64>,
    pub prompt_tps: Option<f64>,
}

impl Stretch {
    pub fn observe(&mut self, at_ms: u64, totals: Totals, running: Option<u32>) {
        let Some((from, base)) = self.base else {
            self.base = Some((at_ms, totals));
            return;
        };
        if totals.completion < base.completion || totals.prompt < base.prompt {
            // The server started again.
            *self = Stretch {
                base: Some((at_ms, totals)),
                ..Default::default()
            };
            return;
        }
        if totals.completion > base.completion || totals.prompt > base.prompt {
            let secs = at_ms.saturating_sub(from) as f64 / 1000.0;
            if secs > 0.0 {
                let rate = |n: u64| (n > 0).then(|| n as f64 / secs);
                self.generation_tps = rate(totals.completion - base.completion);
                let cached = totals
                    .cached
                    .zip(base.cached)
                    .map_or(0, |(now, then)| now.saturating_sub(then));
                self.prompt_tps = rate((totals.prompt - base.prompt).saturating_sub(cached));
            }
            self.base = Some((at_ms, totals));
        } else if running.unwrap_or(0) == 0 {
            self.base = Some((at_ms, totals));
        }
    }
}

/// The counters of a server process and its children at one time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    /// Processor time in nanoseconds per process.
    pub cpu: BTreeMap<u32, u64>,
    /// GPU time in nanoseconds per process; `None` when the GPU could not be read.
    pub gpu: Option<BTreeMap<u32, u64>>,
}

/// What the tree used between two readings `wall_ns` apart: cores busy, and its share (0 to 1)
/// of the GPU. A GPU counter that went down makes the share absent.
pub fn used_between(before: &Tree, after: &Tree, wall_ns: u64) -> (Option<f64>, Option<f64>) {
    if wall_ns == 0 {
        return (None, None);
    }
    // Only processes seen both times: a new one's counters hold time from before.
    let both = || after.cpu.keys().filter(|p| before.cpu.contains_key(p));
    if both().next().is_none() {
        return (None, None);
    }
    let cpu: u64 = both()
        .map(|p| after.cpu[p].saturating_sub(before.cpu[p]))
        .sum();
    let share = before.gpu.as_ref().zip(after.gpu.as_ref()).and_then(|g| {
        let mut sum = (0u64, 0u64);
        for p in both() {
            let then = g.0.get(p).copied().unwrap_or(0);
            let now = g.1.get(p).copied().unwrap_or(0);
            gpu::share(then, now, wall_ns)?;
            sum = (sum.0.saturating_add(then), sum.1.saturating_add(now));
        }
        gpu::share(sum.0, sum.1, wall_ns)
    });
    (Some(cpu as f64 / wall_ns as f64), share)
}

/// `root` and every process that descends from it, given `(pid, ppid)` pairs.
pub fn descendants(root: u32, all: &[(u32, u32)]) -> Vec<u32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let parent = out[i];
        for (pid, ppid) in all {
            if *ppid == parent && !out.contains(pid) {
                out.push(*pid);
            }
        }
        i += 1;
    }
    out
}

/// For each account, the others whose server is the same process (or, with no process known, the
/// same endpoint). `keys` holds `(account, what it is served by)`.
pub fn shared_with(keys: &[(String, String)]) -> BTreeMap<String, Vec<String>> {
    keys.iter()
        .map(|(name, key)| {
            let others = keys
                .iter()
                .filter(|(n, k)| n != name && k == key)
                .map(|(n, _)| n.clone())
                .collect();
            (name.clone(), others)
        })
        .collect()
}

/// The figures of a server process.
#[derive(Clone, Copy, Debug, Default)]
struct Process {
    cores_used: Option<f64>,
    memory: Option<u64>,
    gpu: Option<f64>,
}

/// One account's latest reading.
#[derive(Clone, Debug, Default)]
struct Sample {
    at_ms: u64,
    down: Option<String>,
    server: ServerFigures,
    stretch: (Option<f64>, Option<f64>),
    process: Process,
    not_measured: String,
    machine_gpu: Option<f64>,
    shared_with: Vec<String>,
}

#[derive(Default)]
struct Kept {
    sample: Sample,
    points: VecDeque<ProviderLivePoint>,
    stretch: Stretch,
}

#[derive(Default)]
struct State {
    accounts: BTreeMap<String, Kept>,
    /// Per server process: when it was read and what its counters were.
    trees: BTreeMap<u32, (Instant, Tree)>,
    /// The process listening on each port, as last found.
    listeners: BTreeMap<u16, u32>,
    /// Task to the account and input tokens of its session's latest message.
    context: BTreeMap<u64, (String, u64)>,
    asked: Option<Instant>,
    last_pass: Option<Instant>,
}

/// The daemon's live figures.
#[derive(Default)]
pub struct Live {
    started: AtomicBool,
    state: Mutex<State>,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A session of `task` on `account` said how many tokens its context holds.
    pub fn note_context(&self, task: u64, account: &str, used: u64) {
        self.lock()
            .context
            .insert(task, (account.to_string(), used));
    }

    pub fn forget_context(&self, task: u64) {
        self.lock().context.remove(&task);
    }
}

fn is_local(a: &Account) -> bool {
    a.local_model().is_some() || a.is_node_model()
}

/// Start the sampler's thread, once, when there is a local model account.
pub fn ensure(d: &Arc<Daemon>) {
    if d.demo
        || !d.accounts.iter().any(is_local)
        || d.local_live.started.swap(true, Ordering::SeqCst)
    {
        return;
    }
    crate::bg::spawn_loop(d, "local-live", |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        crate::localservice::background(&d);
        if due(&d) {
            sample(&d);
        }
        drop(d);
        crate::bg::sleep(Duration::from_millis(250));
        true
    });
}

fn due(d: &Daemon) -> bool {
    let local: Vec<&Account> = d.accounts.iter().filter(|a| is_local(a)).collect();
    if local.is_empty() {
        return false;
    }
    let busy = local
        .iter()
        .any(|a| d.broker.used(&crate::sched::llm_resource(&a.name)) > 0);
    let s = d.local_live.lock();
    let Some(last) = s.last_pass else {
        return true;
    };
    local.iter().any(|a| !s.accounts.contains_key(&a.name))
        || last.elapsed() >= pace(busy, s.asked.map(|a| a.elapsed()))
}

/// The host of an `http://` endpoint, without brackets.
pub(crate) fn host_of(endpoint: &str) -> String {
    let hp = localmodel::host_port(endpoint).unwrap_or_default();
    let host = hp.rsplit_once(':').map_or(hp.as_str(), |h| h.0);
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_string()
}

pub(crate) fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// What one pass learns of one account before the process and GPU are read.
struct Read {
    name: String,
    endpoint: String,
    down: Option<String>,
    server: ServerFigures,
    /// Why the process is not measured, for a server elsewhere.
    elsewhere: String,
    /// The server's process on this machine.
    pid: Option<u32>,
}

fn read_server(place: &Place) -> (Option<String>, ServerFigures) {
    if let Err(why) = localmodel::probe_within(&place.endpoint, place.server, &place.model, LIMIT) {
        return (Some(why), ServerFigures::default());
    }
    let ask = |path: &str| {
        localmodel::get(&place.endpoint, path, LIMIT)
            .ok()
            .filter(|r| r.0 == 200)
            .map(|r| r.1)
    };
    let mut f = stats_for(place.server).read(&ask, &place.model);
    // llama.cpp answers /health with 200 only once its model is loaded.
    if place.server == ServerKind::LlamaCpp {
        f.model_loaded = Some(true);
    }
    (None, f)
}

fn listener(d: &Daemon, endpoint: &str) -> Option<u32> {
    let port: u16 = localmodel::host_port(endpoint)?
        .rsplit_once(':')?
        .1
        .parse()
        .ok()?;
    let known = d.local_live.lock().listeners.get(&port).copied();
    if let Some(pid) = known.filter(|p| mason_platform::memory::cpu_time_ns(*p).is_some()) {
        return Some(pid);
    }
    let pid = mason_platform::net::listener_pid(port, LIMIT)?;
    d.local_live.lock().listeners.insert(port, pid);
    Some(pid)
}

/// One pass over every local account.
pub fn sample(d: &Daemon) {
    let asked_ms = now_ms();
    let mut reads = vec![];
    for a in d.accounts.iter().filter(|a| is_local(a)) {
        let place = localmodel::place(d, a);
        let mut r = Read {
            name: a.name.clone(),
            endpoint: String::new(),
            down: None,
            server: ServerFigures::default(),
            elsewhere: String::new(),
            pid: None,
        };
        match place {
            Some(Ok(p)) => {
                r.endpoint.clone_from(&p.endpoint);
                (r.down, r.server) = read_server(&p);
                let host = host_of(&p.endpoint);
                if let Some(node) = &a.node {
                    r.elsewhere = format!("on {node}, not measured from here");
                } else if !is_loopback(&host) {
                    r.elsewhere = format!("on {host}, not measured from here");
                } else if r.down.is_none() {
                    r.pid = r.server.pid.or_else(|| listener(d, &p.endpoint));
                }
            }
            Some(Err(why)) => r.down = Some(why),
            None => continue,
        }
        reads.push(r);
    }

    // One reading of the GPU for all accounts, when one of them is on this machine.
    let gpu = reads
        .iter()
        .any(|r| r.elsewhere.is_empty())
        .then(|| gpu::read(LIMIT))
        .flatten();
    let pairs: Vec<(u32, u32)> = if reads.iter().any(|r| r.pid.is_some()) {
        mason_platform::memory::processes()
            .iter()
            .map(|p| (p.pid, p.ppid))
            .collect()
    } else {
        vec![]
    };
    let now = Instant::now();
    let mut processes: BTreeMap<u32, Process> = BTreeMap::new();
    let mut trees = BTreeMap::new();
    for pid in reads.iter().filter_map(|r| r.pid) {
        if trees.contains_key(&pid) {
            continue;
        }
        let mut tree = Tree {
            cpu: BTreeMap::new(),
            gpu: gpu.as_ref().map(|g| g.per_pid.clone()),
        };
        let mut memory = None;
        for p in descendants(pid, &pairs) {
            if let Some(ns) = mason_platform::memory::cpu_time_ns(p) {
                tree.cpu.insert(p, ns);
            }
            if let Some(b) = mason_platform::memory::footprint(p) {
                *memory.get_or_insert(0) += b;
            }
        }
        let (cores_used, share) =
            d.local_live
                .lock()
                .trees
                .get(&pid)
                .map_or((None, None), |(at, before)| {
                    let wall = now.duration_since(*at).as_nanos();
                    used_between(before, &tree, u64::try_from(wall).unwrap_or(u64::MAX))
                });
        processes.insert(
            pid,
            Process {
                cores_used,
                memory,
                gpu: share,
            },
        );
        trees.insert(pid, (now, tree));
    }

    let keys: Vec<(String, String)> = reads
        .iter()
        .map(|r| {
            let key = r.pid.map_or_else(
                || localmodel::base_url(&r.endpoint).replace("//localhost:", "//127.0.0.1:"),
                |p| format!("pid {p}"),
            );
            // An account with no place shares with none.
            let key = if r.endpoint.is_empty() {
                format!("none {}", r.name)
            } else {
                key
            };
            (r.name.clone(), key)
        })
        .collect();
    let mut shared = shared_with(&keys);

    for r in &reads {
        crate::localservice::sampled(d, &r.name, r.down.is_none(), asked_ms);
    }

    let at_ms = now_ms();
    let cores = cores();
    let mut s = d.local_live.lock();
    s.trees = trees;
    s.last_pass = Some(now);
    s.accounts.retain(|n, _| reads.iter().any(|r| &r.name == n));
    for r in reads {
        let process = r
            .pid
            .and_then(|p| processes.get(&p).copied())
            .unwrap_or_default();
        let kept = s.accounts.entry(r.name.clone()).or_default();
        if let Some(t) = r.server.totals {
            kept.stretch.observe(at_ms, t, r.server.running);
        }
        let not_measured = if !r.elsewhere.is_empty() {
            r.elsewhere.clone()
        } else if r.down.is_none() && process.memory.is_none() {
            "the server's process was not found".into()
        } else {
            String::new()
        };
        let cpu = process.cores_used.map(|c| percent_of(c, cores));
        if process.gpu.is_some() || cpu.is_some() {
            kept.points.push_back(ProviderLivePoint {
                at_ms,
                has_gpu: process.gpu.is_some(),
                gpu_percent: process.gpu.map_or(0.0, |g| g * 100.0),
                has_cpu: cpu.is_some(),
                cpu_percent: cpu.unwrap_or(0.0),
            });
        }
        while kept
            .points
            .front()
            .is_some_and(|p| at_ms.saturating_sub(p.at_ms) > KEEP_MS)
        {
            kept.points.pop_front();
        }
        kept.sample = Sample {
            at_ms,
            stretch: (kept.stretch.generation_tps, kept.stretch.prompt_tps),
            machine_gpu: gpu
                .as_ref()
                .filter(|_| r.elsewhere.is_empty())
                .and_then(|g| g.utilization),
            shared_with: shared.remove(&r.name).unwrap_or_default(),
            down: r.down,
            server: r.server,
            process,
            not_measured,
        };
    }
}

fn cores() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(1))
}

fn percent_of(cores_used: f64, cores: u32) -> f64 {
    (cores_used / f64::from(cores.max(1)) * 100.0).min(100.0)
}

/// `GET /providers/live`: the latest reading of each local account. Asking makes the sampler
/// read every few seconds for a while. An account not read yet is not listed.
pub fn view(d: &Daemon, now: u64) -> ProviderLiveView {
    let sessions = d.broker.llm_sessions();
    let cores = cores();
    let mut guard = d.local_live.lock();
    guard.asked = Some(Instant::now());
    let s = &*guard;
    let mut providers: Vec<ProviderLive> = d
        .accounts
        .iter()
        .filter(|a| is_local(a))
        .filter_map(|a| {
            let kept = s.accounts.get(&a.name)?;
            // The session that started last, of those that have said.
            let context = sessions
                .get(&crate::sched::llm_resource(&a.name))
                .into_iter()
                .flatten()
                .filter(|(_, _, waiting)| !waiting)
                .filter_map(|(task, since, _)| {
                    let (account, used) = s.context.get(&task.0)?;
                    (account == &a.name).then_some((*since, *used))
                })
                .max()
                .map(|c| c.1);
            Some(row(a, kept, context, cores, now))
        })
        .collect();
    drop(guard);
    for p in &mut providers {
        if let Some(a) = d.accounts.iter().find(|a| a.name == p.name) {
            (
                p.can_control,
                p.server_state,
                p.server_note,
                p.sessions_running,
            ) = crate::localservice::live_fields(d, a, p.up);
        }
    }
    ProviderLiveView { providers }
}

fn row(a: &Account, kept: &Kept, context: Option<u64>, cores: u32, now: u64) -> ProviderLive {
    let s = &kept.sample;
    let f = &s.server;
    let p = &s.process;
    let cpu = p.cores_used.map(|c| percent_of(c, cores));
    ProviderLive {
        name: a.name.clone(),
        up: s.down.is_none(),
        down_reason: s.down.clone().unwrap_or_default(),
        at_ms: s.at_ms,
        age: mason_core::usage_text::age(now / 1000, s.at_ms / 1000),
        has_model_loaded: f.model_loaded.is_some(),
        model_loaded: f.model_loaded.unwrap_or(false),
        loaded_models: f.loaded_models.clone(),
        has_uptime: f.uptime_s.is_some(),
        uptime_seconds: f.uptime_s.unwrap_or(0),
        has_requests_running: f.running.is_some(),
        requests_running: f.running.unwrap_or(0),
        has_requests_waiting: f.waiting.is_some(),
        requests_waiting: f.waiting.unwrap_or(0),
        has_memory_used: f.memory_used.is_some(),
        memory_used_bytes: f.memory_used.unwrap_or(0),
        has_memory_max: f.memory_max.is_some(),
        memory_max_bytes: f.memory_max.unwrap_or(0),
        has_generation_tps: f.generation_tps.is_some(),
        generation_tps: f.generation_tps.unwrap_or(0.0),
        has_prompt_tps: f.prompt_tps.is_some(),
        prompt_tps: f.prompt_tps.unwrap_or(0.0),
        has_last_generation_tps: s.stretch.0.is_some(),
        last_generation_tps: s.stretch.0.unwrap_or(0.0),
        has_last_prompt_tps: s.stretch.1.is_some(),
        last_prompt_tps: s.stretch.1.unwrap_or(0.0),
        has_cache_share: f.cache_share().is_some(),
        cache_share: f.cache_share().unwrap_or(0.0),
        has_cpu: cpu.is_some(),
        cpu_percent: cpu.unwrap_or(0.0),
        cpu_cores_used: p.cores_used.unwrap_or(0.0),
        cores,
        has_process_memory: p.memory.is_some(),
        process_memory_bytes: p.memory.unwrap_or(0),
        has_gpu: p.gpu.is_some(),
        gpu_percent: p.gpu.map_or(0.0, |g| g * 100.0),
        not_measured_reason: s.not_measured.clone(),
        has_machine_gpu: s.machine_gpu.is_some(),
        machine_gpu_percent: s.machine_gpu.unwrap_or(0.0),
        has_context: context.is_some(),
        context_used: context.unwrap_or(0),
        context_limit: context.and(a.context).unwrap_or(0),
        shared_with: s.shared_with.clone(),
        points: kept.points.iter().cloned().collect(),
        // Filled in by `view`, without the sampler's lock.
        can_control: false,
        server_state: String::new(),
        server_note: String::new(),
        sessions_running: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(kind: ServerKind, model: &str, pages: &[(&str, &str)]) -> ServerFigures {
        let ask = |path: &str| {
            pages
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, body)| body.to_string())
        };
        stats_for(kind).read(&ask, model)
    }

    #[test]
    fn omlx_status_is_read() {
        let status = r#"{"active_requests":1,"waiting_requests":0,"total_prompt_tokens":1000,
            "total_completion_tokens":200,"total_cached_tokens":750,"cache_efficiency":75.0,
            "avg_prefill_tps":900.5,"avg_generation_tps":58.2,"model_memory_used":59,
            "model_memory_max":100,"uptime_seconds":61.5,"loaded_models":["m"]}"#;
        let f = answers(
            ServerKind::OpenAi,
            "m",
            &[
                ("/api/status", status),
                (
                    "/v1/models/status",
                    r#"{"models":[{"id":"m","loaded":true,"actual_size":59}]}"#,
                ),
                ("/health", r#"{"status":"healthy","pid":4242}"#),
            ],
        );
        assert_eq!(f.model_loaded, Some(true));
        assert_eq!((f.running, f.waiting), (Some(1), Some(0)));
        assert_eq!((f.memory_used, f.memory_max), (Some(59), Some(100)));
        assert_eq!(f.generation_tps, Some(58.2));
        assert_eq!(f.prompt_tps, Some(900.5));
        assert_eq!(f.uptime_s, Some(61));
        assert_eq!(f.cache_share(), Some(0.75));
        assert_eq!(f.pid, Some(4242));
    }

    #[test]
    fn ollama_ps_is_read_and_gives_only_what_it_says() {
        let ps = r#"{"models":[{"name":"qwen:latest","size":10,"size_vram":8}]}"#;
        let f = answers(ServerKind::Ollama, "qwen", &[("/api/ps", ps)]);
        assert_eq!(f.model_loaded, Some(true));
        assert_eq!(f.memory_used, Some(8));
        assert_eq!(f.loaded_models, ["qwen:latest"]);
        assert_eq!(
            (f.running, f.memory_max, f.generation_tps),
            (None, None, None)
        );
        assert_eq!(f.cache_share(), None);
    }

    #[test]
    fn llamacpp_slots_and_metrics_when_they_are_on() {
        let f = answers(
            ServerKind::LlamaCpp,
            "x",
            &[
                (
                    "/slots",
                    r#"[{"is_processing":true},{"is_processing":false}]"#,
                ),
                (
                    "/metrics",
                    "# TYPE llamacpp:prompt_tokens_total counter\n\
                     llamacpp:prompt_tokens_total 30\n\
                     llamacpp:tokens_predicted_total 12\n\
                     llamacpp:predicted_tokens_seconds 41.5\n\
                     llamacpp:requests_deferred 2\n",
                ),
            ],
        );
        assert_eq!((f.running, f.waiting), (Some(1), Some(2)));
        assert_eq!(f.generation_tps, Some(41.5));
        assert_eq!(f.prompt_tps, None);
        assert_eq!(f.totals.map(|t| (t.prompt, t.completion)), Some((30, 12)));
    }

    #[test]
    fn a_server_with_neither_gives_nothing() {
        for kind in [
            ServerKind::OpenAi,
            ServerKind::Ollama,
            ServerKind::LlamaCpp,
            ServerKind::Mlx,
        ] {
            assert_eq!(answers(kind, "m", &[]), ServerFigures::default());
        }
        // A missing figure is absent, and a speed of 0 is one not measured.
        let f = answers(
            ServerKind::OpenAi,
            "m",
            &[(
                "/api/status",
                r#"{"active_requests":0,"avg_generation_tps":0.0}"#,
            )],
        );
        assert_eq!(f.running, Some(0));
        assert_eq!(
            (f.waiting, f.generation_tps, f.memory_used),
            (None, None, None)
        );
        assert_eq!(f.model_loaded, None);
    }

    #[test]
    fn the_last_stretch_comes_from_the_totals() {
        let t = |prompt, completion, cached| Totals {
            prompt,
            completion,
            cached: Some(cached),
        };
        let mut s = Stretch::default();
        s.observe(0, t(0, 0, 0), Some(0));
        s.observe(5_000, t(0, 0, 0), Some(0));
        s.observe(10_000, t(0, 0, 0), Some(1));
        assert_eq!(s.generation_tps, None);
        s.observe(15_000, t(3_000, 500, 1_000), Some(0));
        assert_eq!((s.generation_tps, s.prompt_tps), (Some(50.0), Some(200.0)));
        // Idle readings keep the last figure; a restarted server clears it.
        s.observe(20_000, t(3_000, 500, 1_000), Some(0));
        assert_eq!(s.generation_tps, Some(50.0));
        s.observe(25_000, t(0, 0, 0), Some(0));
        assert_eq!(s.generation_tps, None);
    }

    #[test]
    fn what_a_process_tree_used_between_two_readings() {
        let tree = |cpu: &[(u32, u64)], gpu: &[(u32, u64)]| Tree {
            cpu: cpu.iter().copied().collect(),
            gpu: Some(gpu.iter().copied().collect()),
        };
        let before = tree(&[(1, 100), (2, 100)], &[(1, 1_000)]);
        let after = tree(&[(1, 1_100), (2, 600), (3, 9_999)], &[(1, 1_700), (3, 5)]);
        assert_eq!(used_between(&before, &after, 1_000), (Some(1.5), Some(0.7)));
        // A client went away: the counter went down.
        let gone = tree(&[(1, 1_100)], &[]);
        assert_eq!(used_between(&before, &gone, 1_000), (Some(1.0), None));
        let none = tree(&[(9, 1)], &[]);
        assert_eq!(used_between(&before, &none, 1_000), (None, None));
        assert_eq!(
            descendants(1, &[(2, 1), (3, 2), (4, 9), (1, 0)]),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn accounts_on_one_server_name_each_other() {
        let k = |a: &str, b: &str| (a.to_string(), b.to_string());
        let got = shared_with(&[
            k("a", "http://127.0.0.1:1"),
            k("b", "http://127.0.0.1:1"),
            k("c", "http://127.0.0.1:2"),
        ]);
        assert_eq!(got["a"], ["b"]);
        assert_eq!(got["b"], ["a"]);
        assert!(got["c"].is_empty());
    }

    #[test]
    fn the_pace_for_busy_watched_and_idle() {
        let s = Duration::from_secs;
        assert_eq!(pace(true, None), BUSY);
        assert_eq!(pace(false, Some(s(29))), BUSY);
        assert_eq!(pace(false, Some(s(30))), IDLE);
        assert_eq!(pace(false, None), IDLE);
    }
}
