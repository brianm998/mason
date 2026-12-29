// SPDX-License-Identifier: GPL-3.0-or-later

//! What a node does with a job (`docs/multi-machine-nodes-plan.md`, §3.5-§3.7): keep a bare git
//! mirror per coordinator and project, check a snapshot out in a reused slot, run the pinned
//! build and command under step hosts, and keep the result until the coordinator has collected it.
//!
//! It is a Rust port of the `run` step of `.github/workflows/mason-run.yml`. It reads only what
//! the coordinator sent with the job (the run description, never anything of the snapshot's
//! tree), clears the environment and builds it again, and judges nothing: the coordinator reads
//! the output with the suite's own parser. A job survives a restart of this daemon, since its
//! commands run under step hosts and its state is a file.

use crate::config::NodeSettings;
use crate::daemon::{now_ms, Daemon};
use mason_landing::git;
use mason_step_host::client::{collect_to_file, ClientError};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Directories a clean between two jobs keeps, so builds stay incremental: the warm build
/// output is the main reason to use a node at all.
const KEEP: [&str; 8] = [
    "target",
    ".build",
    "build",
    "DerivedData",
    "node_modules",
    ".gradle",
    "Pods",
    ".swiftpm",
];

/// The most a log response carries.
pub const LOG_CHUNK: usize = 4 * 1024 * 1024;

/// The most result files a job's artifact carries, in bytes.
const ARTIFACT_MAX: u64 = 64 * 1024 * 1024;

/// `[A-Za-z0-9._-]`, 1 to 120 characters, not starting with a dot: a name that is safe as one
/// path component.
pub fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 120
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The id a node knows a job by: a [`safe_name`]. It is made only by [`NodeJobId::for_run`] (the
/// coordinator, from any run id) or [`NodeJobId::parse`] (the node, from a request), so every
/// `/node/jobs/{id}` call the coordinator makes takes one and a raw run id does not compile.
/// Being a safe name it is also a valid git ref component.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeJobId(String);

impl NodeJobId {
    /// The node's check: `Some` when `s` is a [`safe_name`].
    pub fn parse(s: &str) -> Option<NodeJobId> {
        safe_name(s).then(|| NodeJobId(s.to_string()))
    }

    /// The id a node knows the job of run `id` by. A run id may hold more than a node takes (the
    /// `~` of a `<suite>~ledger` re-run was refused every time, so the re-run never ran anywhere).
    /// Each other character becomes `-`. An id that is already safe is unchanged; one that had to
    /// change or is too long ends in a short hash of the original, so two ids never share one.
    /// Pure and deterministic: every call of a run finds the same job.
    pub fn for_run(id: &str) -> NodeJobId {
        if safe_name(id) {
            return NodeJobId(id.to_string());
        }
        let mut s: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        if s.starts_with('.') {
            s.replace_range(..1, "_");
        }
        // FNV-1a over the original id.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in id.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        let tail = format!("-{:08x}", h & 0xffff_ffff);
        while s.len() > 120 - tail.len() {
            s.pop();
        }
        s.push_str(&tail);
        NodeJobId(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id as one component of a git ref name. A safe name may still hold what a ref name may
    /// not (`..`, a trailing `.` or `.lock`): those are changed, so the result is always valid.
    pub fn ref_component(&self) -> String {
        let mut s = self.0.clone();
        while s.contains("..") {
            s = s.replace("..", ".-");
        }
        if s.ends_with('.') || s.ends_with(".lock") {
            s.push('_');
        }
        s
    }

    /// `/node/jobs/<id><suffix>`: the path of a call about this job (`suffix` such as `/ack`).
    pub fn path(&self, suffix: &str) -> String {
        format!("/node/jobs/{}{suffix}", self.0)
    }
}

impl std::fmt::Display for NodeJobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A full git object name: 40 or 64 hex digits.
pub fn valid_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The first 16 characters of a coordinator's fingerprint: the directory its work is kept in, so
/// two coordinators can never meet.
pub fn fp16(fingerprint: &str) -> String {
    fingerprint.chars().take(16).collect()
}

/// Where a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    /// Being prepared or running.
    Running,
    /// Ended on its own: `result.json` says how.
    Done,
    /// Cancelled (by the coordinator, the owner, or an expired lease).
    Cancelled,
    /// Could not be run at all (the checkout failed, a host was lost).
    Failed,
}

impl JobState {
    pub fn name(self) -> &'static str {
        match self {
            JobState::Running => "running",
            JobState::Done => "done",
            JobState::Cancelled => "cancelled",
            JobState::Failed => "failed",
        }
    }
    fn parse(s: &str) -> JobState {
        match s {
            "done" => JobState::Done,
            "cancelled" => JobState::Cancelled,
            "failed" => JobState::Failed,
            _ => JobState::Running,
        }
    }
}

/// One job, as kept in `job.json`.
#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub project: String,
    pub sha: String,
    /// The coordinator's directory name (`fp16`).
    pub coord: String,
    pub build: Option<String>,
    pub command: String,
    pub results_file: Option<String>,
    /// Only `MASON_*` variables, as the coordinator sent them.
    pub env: Vec<(String, String)>,
    pub limit_s: u64,
    pub lease_s: u64,
    /// The base branch the coordinator measures from, as `(name, tip)`: the checkout gets
    /// `origin/<name>` at `tip`. Absent from an older coordinator.
    pub base: Option<(String, String)>,
    /// What came of `base` once the checkout was made ([`apply_base`]); empty before that.
    pub base_state: String,
    pub state: JobState,
    /// `build` or `run`: where the job is, or where it ended.
    pub phase: String,
    /// The slot's number, 1-based.
    pub slot: u32,
    pub prepared: bool,
    pub started_ms: u64,
    pub ended_ms: u64,
    pub last_poll_ms: u64,
    pub code: i32,
    pub signal: i32,
    pub timed_out: bool,
    pub build_s: u64,
    pub run_s: u64,
    /// Why it was cancelled or failed.
    pub why: String,
    /// The key the job's slot was chosen by (a task's cache path, or the kind of a landing,
    /// base or debt check); empty when it had none.
    pub slot_key: String,
    /// Did the job get the slot its key used last?
    pub slot_hit: bool,
}

impl Job {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id, "project": self.project, "sha": self.sha, "coord": self.coord,
            "build": self.build, "command": self.command, "results_file": self.results_file,
            "env": self.env.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "limit_s": self.limit_s, "lease_s": self.lease_s,
            "base": self.base.as_ref().map(|(n, s)| json!({"name": n, "sha": s})),
            "base_state": self.base_state,
            "state": self.state.name(), "phase": self.phase, "slot": self.slot,
            "prepared": self.prepared, "started_ms": self.started_ms, "ended_ms": self.ended_ms,
            "last_poll_ms": self.last_poll_ms, "code": self.code, "signal": self.signal,
            "timed_out": self.timed_out, "build_s": self.build_s, "run_s": self.run_s,
            "why": self.why, "slot_key": self.slot_key, "slot_hit": self.slot_hit,
        })
    }

    fn from_json(v: &Value) -> Option<Job> {
        let s = |k: &str| v[k].as_str().map(String::from);
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        Some(Job {
            id: s("id")?,
            project: s("project")?,
            sha: s("sha")?,
            coord: s("coord")?,
            build: s("build"),
            command: s("command")?,
            results_file: s("results_file"),
            env: v["env"]
                .as_array()?
                .iter()
                .filter_map(|e| Some((e[0].as_str()?.to_string(), e[1].as_str()?.to_string())))
                .collect(),
            limit_s: n("limit_s"),
            lease_s: n("lease_s"),
            base: parse_base(&v["base"]),
            base_state: s("base_state").unwrap_or_default(),
            state: JobState::parse(v["state"].as_str().unwrap_or("")),
            phase: s("phase").unwrap_or_default(),
            slot: n("slot") as u32,
            prepared: v["prepared"].as_bool().unwrap_or(false),
            started_ms: n("started_ms"),
            ended_ms: n("ended_ms"),
            last_poll_ms: n("last_poll_ms"),
            code: v["code"].as_i64().unwrap_or(0) as i32,
            signal: v["signal"].as_i64().unwrap_or(0) as i32,
            timed_out: v["timed_out"].as_bool().unwrap_or(false),
            build_s: n("build_s"),
            run_s: n("run_s"),
            why: s("why").unwrap_or_default(),
            slot_key: s("slot_key").unwrap_or_default(),
            slot_hit: v["slot_hit"].as_bool().unwrap_or(false),
        })
    }

    /// What `GET /node/jobs/{id}` says.
    pub fn view(&self) -> Value {
        json!({
            "id": self.id, "state": self.state.name(), "phase": self.phase,
            "started_ms": self.started_ms, "ended_ms": self.ended_ms,
            "code": self.code, "signal": self.signal, "timed_out": self.timed_out,
            "why": self.why, "slot": self.slot,
            "slot_key": self.slot_key, "slot_hit": self.slot_hit,
            // `set <name>@<sha>`, `failed: <why>` or `not sent`; empty until it is known.
            "base": self.base_state,
        })
    }
}

/// `{"name": "develop", "sha": <40 hex>}` as the base of a job; anything else is no base. A name
/// that could not be a branch is no base either (checked again with git where it is used).
fn parse_base(v: &Value) -> Option<(String, String)> {
    let name = v["name"].as_str()?;
    let sha = v["sha"].as_str()?;
    let plain = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    (plain && valid_sha(sha)).then(|| (name.to_string(), sha.to_string()))
}

/// A job in memory: its record, and the flag that cancels it.
pub struct Handle {
    pub job: Mutex<Job>,
    pub cancel: AtomicBool,
    /// Set when the job's thread has given its slot back (or there is no thread).
    pub released: AtomicBool,
}

/// Why a job could not be started.
#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// No room, or not accepting: the reason, in words.
    Busy(String),
    /// The commit is not in the mirror.
    Missing(String),
    /// The request is not a job.
    Bad(String),
    Io(String),
}

/// What a request to start a job carries.
pub struct StartReq {
    pub id: String,
    pub project: String,
    pub sha: String,
    pub build: Option<String>,
    pub command: String,
    pub results_file: Option<String>,
    pub env: Vec<(String, String)>,
    pub limit_s: u64,
    pub lease_s: u64,
    /// See [`Job::base`].
    pub base: Option<(String, String)>,
}

impl StartReq {
    /// Read and check a `POST /node/jobs` body. The environment keeps only `MASON_*` names made
    /// of letters, digits and `_`, whatever was sent.
    pub fn parse(b: &Value) -> Result<StartReq, String> {
        let project = b["project"].as_str().unwrap_or_default().to_string();
        let sha = b["sha"].as_str().unwrap_or_default().to_string();
        let Some(id) = NodeJobId::parse(b["id"].as_str().unwrap_or_default()) else {
            return Err("`id` must be letters, digits, `.`, `_` and `-` (at most 120)".into());
        };
        let id = id.0;
        if !safe_name(&project) {
            return Err("`project` must be letters, digits, `.`, `_` and `-`".into());
        }
        if !valid_sha(&sha) {
            return Err("`sha` must be a full commit id".into());
        }
        let run = &b["run"];
        let command = run["command"].as_str().unwrap_or_default().to_string();
        if command.trim().is_empty() {
            return Err("the run has no `command`".into());
        }
        let env = run["env"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(k, _)| {
                        k.starts_with("MASON_")
                            && k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    })
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        Ok(StartReq {
            id,
            project,
            sha,
            build: run["build"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from),
            command,
            results_file: run["results_file"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from),
            env,
            limit_s: b["limit_s"].as_u64().unwrap_or(1800).clamp(10, 24 * 3600),
            lease_s: b["lease_s"].as_u64().unwrap_or(300),
            base: parse_base(&b["base"]),
        })
    }
}

/// The node's jobs.
pub struct Jobs {
    root: PathBuf,
    live: Mutex<BTreeMap<String, Arc<Handle>>>,
    busy: Mutex<BTreeSet<(String, String, u32)>>,
    /// The slot each task's last job used, by (coordinator, project, the task's cache path).
    task_slots: Mutex<BTreeMap<(String, String, String), u32>>,
    /// The `needs` each coordinator (its directory name) last asked about (s1468). Memory only:
    /// every poll says them again.
    needs: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// Processes stopped because a finished job left them running (since this node started).
    leftovers: std::sync::atomic::AtomicU64,
}

fn key(coord: &str, id: &str) -> String {
    format!("{coord}/{id}")
}

/// The length of a [`host_key`].
pub const HOST_KEY_LEN: usize = 16;

/// The file in a node host's directory that says which job and phase it is for.
const HOST_NAME_FILE: &str = "name";

/// What a node host is called for people: which coordinator's job, and which phase of it.
fn host_name(coord: &str, id: &str, phase: &str) -> String {
    format!("{coord}-{id}-{phase}")
}

/// The name of the directory of a node's step host: the first [`HOST_KEY_LEN`] hex digits of
/// SHA-256 over the coordinator, the job id and the phase, each ended by a zero byte but the
/// last. Bounded, whatever the ids are.
pub fn host_key(coord: &str, id: &str, phase: &str) -> String {
    let mut k = crate::lan::sha256_hex(format!("{coord}\0{id}\0{phase}").as_bytes());
    k.truncate(HOST_KEY_LEN);
    k
}

/// Where the step hosts of a node's jobs are, under the daemon's `data_dir`.
pub(crate) fn hosts_root(data_dir: &Path) -> PathBuf {
    Jobs::new(data_dir).hosts_dir()
}

/// The socket of a step host of the node whose data directory is `data_dir`. Every one has the
/// same length, so this also stands for the longest.
pub fn host_socket(data_dir: &Path, key: &str) -> PathBuf {
    Jobs::new(data_dir).hosts_dir().join(key).join("sock")
}

impl Jobs {
    /// Remember the needs coordinator `coord` asks about.
    pub fn set_needs(&self, coord: &str, needs: BTreeSet<String>) {
        self.needs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(coord.to_string(), needs);
    }

    /// What `coord` asked about last.
    pub fn needs(&self, coord: &str) -> Vec<String> {
        self.needs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(coord)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// What any coordinator asks about.
    pub fn all_needs(&self) -> Vec<String> {
        let all: BTreeSet<String> = self
            .needs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
            .cloned()
            .collect();
        all.into_iter().collect()
    }

    pub fn new(data_dir: &Path) -> Jobs {
        Jobs {
            root: data_dir.join("node"),
            live: Mutex::new(BTreeMap::new()),
            busy: Mutex::new(BTreeSet::new()),
            task_slots: Mutex::new(load_slot_map(&data_dir.join("node"))),
            needs: Default::default(),
            leftovers: Default::default(),
        }
    }

    /// The process groups of the running step hosts and their commands: pids and groups of
    /// every host in the hosts directory whose host process is alive.
    pub fn host_groups(&self) -> Vec<u32> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.hosts_dir()) else {
            return out;
        };
        for e in rd.flatten() {
            let Ok(i) = mason_step_host::registry::HostInfo::read(&e.path()) else {
                continue;
            };
            if !mason_step_host::registry::pid_alive(i.host_pid) {
                continue;
            }
            for pid in [i.host_pid, i.child_pid] {
                out.push(pid);
                if let Some(g) = mason_step_host::registry::proc_pgid(pid) {
                    out.push(g);
                }
            }
        }
        out
    }

    pub fn leftovers_stopped(&self) -> u64 {
        self.leftovers.load(Ordering::SeqCst)
    }

    pub fn jobs_dir(&self, coord: &str) -> PathBuf {
        self.root.join("jobs").join(coord)
    }

    fn job_dir(&self, coord: &str, id: &str) -> PathBuf {
        self.jobs_dir(coord).join(id)
    }

    pub fn mirror_path(&self, coord: &str, project: &str) -> PathBuf {
        self.root
            .join("mirrors")
            .join(coord)
            .join(format!("{project}.git"))
    }

    fn slot_dir(&self, coord: &str, project: &str, k: u32) -> PathBuf {
        self.root
            .join("work")
            .join(coord)
            .join(project)
            .join(format!("{project}-slot-{k}"))
    }

    pub(crate) fn hosts_dir(&self) -> PathBuf {
        self.root.join("hosts")
    }

    /// The directory of the step host of one phase of a job. Its name is [`host_key`], so that
    /// the socket path under it does not grow with the job's id. A directory with the readable
    /// name an older node gave it is still used, so that a restart onto this build finds it.
    fn host_dir(&self, coord: &str, id: &str, phase: &str) -> PathBuf {
        let hosts = self.hosts_dir();
        let old = hosts.join(host_name(coord, id, phase));
        if old.join("host.kv").exists() {
            return old;
        }
        hosts.join(host_key(coord, id, phase))
    }

    fn lock_live(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<Handle>>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Jobs that are running now, from every coordinator.
    pub fn running(&self) -> u32 {
        self.lock_live()
            .values()
            .filter(|h| h.job.lock().is_ok_and(|j| j.state == JobState::Running))
            .count() as u32
    }

    /// Whether `slot` of `coord`'s `project` is taken by a job. A finished job gives its slot
    /// back only after its leftover processes are stopped, a little after it reports done.
    pub fn slot_held(&self, coord: &str, project: &str, slot: u32) -> bool {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(coord.to_string(), project.to_string(), slot))
    }

    /// Running jobs that are not yet in their step host's hands: still being checked out, or
    /// between one phase's host and the next. A restart now would have to start them over, so a
    /// takeover waits for these (a few seconds) and for nothing else: a job whose command runs
    /// under a step host is found again by [`Jobs::resume`] and does not notice the new daemon.
    pub fn settling(&self) -> u32 {
        let live: Vec<Arc<Handle>> = self.lock_live().values().cloned().collect();
        live.iter()
            .filter(|h| {
                h.job.lock().is_ok_and(|j| {
                    j.state == JobState::Running
                        && (!j.prepared
                            || !self
                                .host_dir(&j.coord, &j.id, &j.phase)
                                .join("host.kv")
                                .exists())
                })
            })
            .count() as u32
    }

    /// The jobs the node knows, for `mason node jobs`.
    pub fn list(&self) -> Vec<Value> {
        self.lock_live()
            .values()
            .filter_map(|h| h.job.lock().ok().map(|j| j.view()))
            .collect()
    }

    /// The running jobs, one by one, for the coordinator's status poll (#2771): id, project,
    /// phase, when it started, whether it is the asking coordinator's (`mine`), and for how many
    /// seconds its phase has written no output (`quiet_s`; from when the job started when the
    /// phase has no log yet).
    pub fn brief(&self, now: u64, mine: Option<&str>) -> Vec<Value> {
        let live: Vec<Arc<Handle>> = self.lock_live().values().cloned().collect();
        let mut out: Vec<Value> = live
            .iter()
            .filter_map(|h| h.job.lock().ok().map(|j| j.clone()))
            .filter(|j| j.state == JobState::Running)
            .map(|j| {
                let log = self
                    .job_dir(&j.coord, &j.id)
                    .join(format!("{}.log", j.phase));
                let last = std::fs::metadata(log)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(j.started_ms, |d| d.as_millis() as u64);
                json!({
                    "id": j.id, "project": j.project, "phase": j.phase,
                    "started_ms": j.started_ms,
                    "mine": mine.is_none_or(|m| m == j.coord),
                    "quiet_s": now.saturating_sub(last.max(j.started_ms)) / 1000,
                })
            })
            .collect();
        out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        out
    }

    pub fn handle(&self, coord: &str, id: &str) -> Option<Arc<Handle>> {
        if let Some(h) = self.lock_live().get(&key(coord, id)) {
            return Some(h.clone());
        }
        // A job kept on disk after a restart, finished and not yet collected.
        let text = std::fs::read_to_string(self.job_dir(coord, id).join("job.json")).ok()?;
        let job = Job::from_json(&serde_json::from_str(&text).ok()?)?;
        let h = Arc::new(Handle {
            job: Mutex::new(job),
            cancel: AtomicBool::new(false),
            released: AtomicBool::new(true),
        });
        self.lock_live().insert(key(coord, id), h.clone());
        Some(h)
    }

    fn persist(&self, job: &Job) {
        let dir = self.job_dir(&job.coord, &job.id);
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join("job.json.tmp");
        if std::fs::write(&tmp, job.to_json().to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join("job.json"));
        }
    }

    /// Which commits of `shas` the mirror of `project` holds.
    pub fn has(&self, coord: &str, project: &str, shas: &[String]) -> Vec<String> {
        let m = self.mirror_path(coord, project);
        if !m.join("HEAD").exists() {
            return vec![];
        }
        shas.iter()
            .filter(|s| {
                valid_sha(s) && git::ok(&m, &["cat-file", "-e", &format!("{s}^{{commit}}")])
            })
            .cloned()
            .collect()
    }

    /// Add what a bundle carries to the mirror of `project`. The bundle is checked first: one
    /// whose prerequisites the mirror lacks is refused with the commits it wants.
    pub fn add_bundle(&self, coord: &str, project: &str, file: &Path) -> Result<(), String> {
        let m = self.mirror_path(coord, project);
        // One bundle at a time: two suites of a batch send their first bundles together, and two
        // `git init`s or fetches into one new mirror race (a lost lock refused one bundle, and
        // that suite ran on the coordinator, s2590).
        static ADDING: Mutex<()> = Mutex::new(());
        let _one = ADDING.lock().unwrap_or_else(|e| e.into_inner());
        if !m.join("HEAD").exists() {
            std::fs::create_dir_all(&m).map_err(|e| e.to_string())?;
            git::run(&m, &["init", "-q", "--bare"]).map_err(|e| e.to_string())?;
        }
        let f = file.to_string_lossy().into_owned();
        git::run(&m, &["bundle", "verify", &f]).map_err(|e| e.to_string())?;
        git::run(
            &m,
            &[
                "fetch",
                "-q",
                "--no-tags",
                // A bundle carries only its own refs: `fetch.prune` in a git config would
                // delete the ones earlier bundles added.
                "--no-prune",
                &f,
                "+refs/mason/node/*:refs/mason/node/*",
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// `POST /node/mirror/{project}/base`: set `origin/<name>` of the project's mirror to `tip`
    /// (`mason node sync`), as a job would, and say where it is afterwards. While a job of the
    /// project holds a slot the ref only moves forward ([`set_origin_base`]).
    pub fn sync_base(
        &self,
        coord: &str,
        project: &str,
        name: &str,
        tip: &str,
    ) -> Result<String, String> {
        let m = self.mirror_path(coord, project);
        if !m.join("HEAD").exists() {
            return Err(format!("this node has no mirror of {project}"));
        }
        let idle = !self
            .busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(c, p, _)| c == coord && p == project);
        set_origin_base(&m, name, tip, idle)?;
        origin_base(&m, name).ok_or_else(|| format!("origin/{name} does not resolve"))
    }

    /// The mirrors this node keeps for `coord`: each one's project, path and `origin/*` refs.
    pub fn mirrors(&self, coord: &str) -> Vec<Value> {
        let Ok(rd) = std::fs::read_dir(self.root.join("mirrors").join(coord)) else {
            return vec![];
        };
        let mut out: Vec<(String, Value)> = rd
            .flatten()
            .filter_map(|e| {
                let file = e.file_name().to_string_lossy().into_owned();
                let project = file.strip_suffix(".git")?.to_string();
                let refs = git::run(
                    &e.path(),
                    &[
                        "for-each-ref",
                        "--format=%(refname) %(objectname)",
                        "refs/remotes/origin",
                    ],
                );
                let mut v = json!({"project": project, "path": e.path().to_string_lossy()});
                match refs {
                    Ok(text) => {
                        v["origin"] = text
                            .lines()
                            .filter_map(|l| {
                                let (r, sha) = l.split_once(' ')?;
                                let name = r.strip_prefix("refs/remotes/origin/")?;
                                Some((name.to_string(), json!(sha)))
                            })
                            .collect::<serde_json::Map<_, _>>()
                            .into();
                    }
                    Err(e) => v["error"] = json!(e.to_string()),
                }
                Some((project, v))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.into_iter().map(|(_, v)| v).collect()
    }

    /// The share of the whole machine's CPU, in percent, that the running jobs' process trees
    /// use, from `ps`.
    pub fn cpu_pct(&self, cores: u32) -> u32 {
        let roots: Vec<u32> = self
            .lock_live()
            .values()
            .filter_map(|h| {
                let j = h.job.lock().ok()?;
                (j.state == JobState::Running).then(|| self.host_dir(&j.coord, &j.id, &j.phase))
            })
            .filter_map(|dir| {
                mason_step_host::registry::HostInfo::read(&dir)
                    .ok()
                    .map(|i| i.child_pid)
            })
            .filter(|p| *p > 0)
            .collect();
        if roots.is_empty() {
            return 0;
        }
        let Ok(o) = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pcpu="])
            .output()
        else {
            return 0;
        };
        let used = tree_cpu(&String::from_utf8_lossy(&o.stdout), &roots);
        ((used / cores.max(1) as f32).round() as u32).min(100)
    }

    /// The projects of `coord` whose mirror this node holds, with how many slots it has made:
    /// what makes a node "warm" for a project.
    pub fn warm(&self, coord: &str) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        let Ok(rd) = std::fs::read_dir(self.root.join("mirrors").join(coord)) else {
            return out;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(project) = name.strip_suffix(".git") else {
                continue;
            };
            let slots = std::fs::read_dir(self.root.join("work").join(coord).join(project))
                .map(|r| r.flatten().count())
                .unwrap_or(0);
            out.insert(project.to_string(), json!({"slots": slots}));
        }
        out
    }

    /// Start a job, or return the one with this id already (a coordinator asking again after a
    /// restart). `readings` says whether the node can take it.
    pub fn start(
        self: &Arc<Self>,
        d: &Arc<Daemon>,
        coord: &str,
        req: StartReq,
        settings: &NodeSettings,
        no_room: &dyn Fn(u32) -> Option<String>,
    ) -> Result<Arc<Handle>, StartError> {
        if let Some(h) = self.handle(coord, &req.id) {
            return Ok(h);
        }
        if let Some(why) = no_room(self.running()) {
            return Err(StartError::Busy(why));
        }
        let mirror = self.mirror_path(coord, &req.project);
        if !git::ok(
            &mirror,
            &["cat-file", "-e", &format!("{}^{{commit}}", req.sha)],
        ) {
            return Err(StartError::Missing(req.sha));
        }
        // The coordinator's per-task directory names the task: the same task's next job goes back
        // to the slot its last one built in. A landing, base or debt check has no task: its kind
        // (from its id) is the key.
        let slot_key = req
            .env
            .iter()
            .find(|(k, _)| k == "MASON_SLOT_KEY")
            .or_else(|| req.env.iter().find(|(k, _)| k == "MASON_TASK_CACHE"))
            .map(|(_, v)| v.clone())
            .or_else(|| kind_key(&req.id));
        let (slot, slot_hit) = self
            .take_slot(coord, &req.project, settings.max_jobs, slot_key.as_deref())
            .ok_or_else(|| {
                StartError::Busy(format!("all {} job slots are in use", settings.max_jobs))
            })?;
        let now = now_ms();
        let mut env = req.env;
        if !env.iter().any(|(k, _)| k == "MASON_EXIT_JOBS") {
            let own = std::env::var("MASON_EXIT_JOBS").ok();
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            if let Some(n) = node_exit_jobs(own.as_deref(), cores, settings.max_jobs) {
                env.push(("MASON_EXIT_JOBS".into(), n.to_string()));
            }
        }
        let job = Job {
            id: req.id,
            project: req.project,
            sha: req.sha,
            coord: coord.to_string(),
            build: req.build,
            command: req.command,
            results_file: req.results_file,
            env,
            limit_s: req.limit_s,
            lease_s: req.lease_s.min(settings.lease_s).max(10),
            base: req.base,
            base_state: String::new(),
            state: JobState::Running,
            phase: "setup".into(),
            slot,
            slot_key: slot_key.unwrap_or_default(),
            slot_hit,
            prepared: false,
            started_ms: now,
            ended_ms: 0,
            last_poll_ms: now,
            code: 0,
            signal: 0,
            timed_out: false,
            build_s: 0,
            run_s: 0,
            why: String::new(),
        };
        self.persist(&job);
        let h = Arc::new(Handle {
            job: Mutex::new(job),
            cancel: AtomicBool::new(false),
            released: AtomicBool::new(false),
        });
        self.lock_live().insert(
            key(
                coord,
                &h.job.lock().map_err(|_| StartError::Io("lock".into()))?.id,
            ),
            h.clone(),
        );
        self.spawn(d, &h);
        Ok(h)
    }

    /// The slot for a job: the one `prefer` (its key) used last when that is free, else the
    /// least recently used free slot of `project`, up to `max` slots. The flag says the key's
    /// own slot was given.
    fn take_slot(
        &self,
        coord: &str,
        project: &str,
        max: u32,
        prefer: Option<&str>,
    ) -> Option<(u32, bool)> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let taken: BTreeSet<u32> = busy
            .iter()
            .filter(|(c, p, _)| c == coord && p == project)
            .map(|(_, _, k)| *k)
            .collect();
        let used_at = |k: u32| {
            std::fs::metadata(self.slot_dir(coord, project, k))
                .and_then(|m| m.modified())
                .ok()
        };
        // The slot that built this key's last job, when it is free: its `target` is warm.
        let last = prefer.and_then(|key| {
            self.task_slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(coord.to_string(), project.to_string(), key.to_string()))
                .copied()
        });
        let (k, hit) = match last.filter(|k| (1..=max).contains(k) && !taken.contains(k)) {
            Some(k) => (k, true),
            None => (pick_slot(&taken, max, used_at)?, false),
        };
        busy.insert((coord.to_string(), project.to_string(), k));
        if let Some(key) = prefer {
            let mut m = self.task_slots.lock().unwrap_or_else(|e| e.into_inner());
            let at = (coord.to_string(), project.to_string(), key.to_string());
            if m.insert(at, k) != Some(k) {
                save_slot_map(&self.root, &m);
            }
        }
        Some((k, hit))
    }

    /// Is `job` the only job of its project (of its coordinator) holding a slot just now?
    fn alone(&self, job: &Job) -> bool {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(c, p, _)| *c == job.coord && *p == job.project)
            .count()
            <= 1
    }

    /// How many jobs hold a slot directory called `name` (any coordinator or project): the
    /// cache directory `~/.cache/mason-target/<name>` is shared by them.
    fn slot_name_held(&self, name: &str) -> usize {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, p, k)| format!("{p}-slot-{k}") == name)
            .count()
    }

    /// The build directories of every slot with the size of each `deps` (one `stat` each).
    pub fn build_dirs(&self) -> Value {
        match std::env::var_os("HOME") {
            Some(h) => crate::node_builddirs::status(&self.root.join("work"), Path::new(&h)),
            None => Value::Array(vec![]),
        }
    }

    /// Queue the removal of what a restart left renamed aside.
    pub fn resume_removals(&self) {
        if let Some(h) = std::env::var_os("HOME") {
            crate::node_builddirs::resume_all(&self.root.join("work"), Path::new(&h));
        }
    }

    fn free_slot(&self, job: &Job) {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(job.coord.clone(), job.project.clone(), job.slot));
    }

    /// Run the job on a thread of its own.
    fn spawn(self: &Arc<Self>, d: &Arc<Daemon>, h: &Arc<Handle>) {
        let (jobs, d, h) = (self.clone(), d.clone(), h.clone());
        let _ = std::thread::Builder::new()
            .name("node-job".into())
            .spawn(move || {
                drive(&jobs, &d, &h);
                let j = h.job.lock().map(|j| j.clone());
                if let Ok(j) = j {
                    // Before the slot is given back, so that no other job is in it meanwhile.
                    // The slot's `target` is inside it; a build directory the job's cargo was
                    // pointed at is `~/.cache/mason-target/<slot name>`.
                    let slot = jobs.slot_dir(&j.coord, &j.project, j.slot);
                    let mut roots = vec![slot.clone()];
                    if let (Some(home), Some(name)) = (std::env::var_os("HOME"), slot.file_name()) {
                        roots.push(crate::node_builddirs::cache_root(Path::new(&home)).join(name));
                    }
                    let n = crate::node_mem::stop_leftovers(&roots);
                    jobs.leftovers.fetch_add(n as u64, Ordering::SeqCst);
                    // No sweep of "orphans" (any process of this user whose parent is pid 1):
                    // that is every launchd agent and app on a Mac and the runner's own service
                    // on a GitHub runner, which the in-process node tests then killed. Only what
                    // ran under the job's own directories is stopped, above.
                    jobs.free_slot(&j);
                }
                h.released.store(true, Ordering::SeqCst);
            });
    }

    /// A job's output so far, from `from`, at most [`LOG_CHUNK`] bytes: the build's, then the
    /// command's.
    pub fn log(&self, coord: &str, id: &str, from: u64) -> Vec<u8> {
        let dir = self.job_dir(coord, id);
        let mut out = Vec::new();
        let mut at = 0u64;
        for part in ["prepare.log", "build.log", "run.log"] {
            let Ok(mut f) = std::fs::File::open(dir.join(part)) else {
                continue;
            };
            let len = f.metadata().map_or(0, |m| m.len());
            let (start, end) = (at, at + len);
            at = end;
            if from >= end || out.len() >= LOG_CHUNK {
                continue;
            }
            use std::io::{Read, Seek, SeekFrom};
            let skip = from.saturating_sub(start);
            if f.seek(SeekFrom::Start(skip)).is_err() {
                continue;
            }
            let want = (len - skip).min((LOG_CHUNK - out.len()) as u64);
            let mut buf = vec![0u8; want as usize];
            if f.read_exact(&mut buf).is_ok() {
                out.extend(buf);
            }
        }
        out
    }

    /// What a finished job leaves: `result.json` and the results files, for the coordinator.
    pub fn artifact(&self, coord: &str, id: &str) -> Result<Value, String> {
        let h = self.handle(coord, id).ok_or("no such job")?;
        let j = h.job.lock().map_err(|_| "lock")?.clone();
        if j.state == JobState::Running {
            return Err("the job is still running".into());
        }
        let dir = self.job_dir(coord, id);
        let mut files = vec![];
        let mut total = 0u64;
        let root = dir.join("results");
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
                continue;
            };
            for e in rd.flatten() {
                let r = rel.join(e.file_name());
                let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                    continue;
                };
                if m.is_dir() {
                    stack.push(r);
                } else if m.is_file() {
                    total += m.len();
                    if total > ARTIFACT_MAX {
                        return Err("the results files are too large".into());
                    }
                    if let Ok(b) = std::fs::read(e.path()) {
                        files.push(json!({
                            "path": r.to_string_lossy(),
                            "b64": base64_encode(&b),
                        }));
                    }
                }
            }
        }
        Ok(json!({
            "result": {
                "code": j.code, "signal": j.signal, "build_s": j.build_s, "run_s": j.run_s,
                "phase": j.phase, "timed_out": j.timed_out, "state": j.state.name(), "why": j.why,
                "started_ms": j.started_ms, "ended_ms": j.ended_ms,
            },
            "results": files,
            "marked": std::fs::read(dir.join("marked.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .unwrap_or_else(|| json!([])),
        }))
    }

    /// Cancel a job: its commands are stopped, and it ends as cancelled.
    pub fn cancel(&self, coord: &str, id: &str, why: &str) -> bool {
        let Some(h) = self.handle(coord, id) else {
            return false;
        };
        if let Ok(mut j) = h.job.lock() {
            if j.state == JobState::Running && j.why.is_empty() {
                j.why = why.to_string();
            }
        }
        h.cancel.store(true, Ordering::SeqCst);
        true
    }

    /// Cancel every running job (the owner needs the machine back now).
    pub fn cancel_all(&self, why: &str) -> u32 {
        let live: Vec<Arc<Handle>> = self.lock_live().values().cloned().collect();
        let mut n = 0;
        for h in live {
            let running = h.job.lock().is_ok_and(|j| j.state == JobState::Running);
            if running {
                if let Ok(mut j) = h.job.lock() {
                    if j.why.is_empty() {
                        j.why = why.to_string();
                    }
                }
                h.cancel.store(true, Ordering::SeqCst);
                n += 1;
            }
        }
        n
    }

    /// The coordinator has the result: the job's directory goes.
    pub fn ack(&self, coord: &str, id: &str) -> bool {
        let Some(h) = self.handle(coord, id) else {
            return false;
        };
        if h.job.lock().is_ok_and(|j| j.state == JobState::Running) {
            return false;
        }
        // The coordinator may place its next job on this slot at once: wait (bounded) for the
        // job's thread to give the slot back first.
        for _ in 0..6000 {
            if h.released.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.lock_live().remove(&key(coord, id));
        let _ = std::fs::remove_dir_all(self.job_dir(coord, id));
        true
    }

    /// Note that the coordinator asked after a job: its lease starts again.
    pub fn renew(&self, h: &Handle) {
        if let Ok(mut j) = h.job.lock() {
            j.last_poll_ms = now_ms();
        }
    }

    /// One pass of upkeep: a job whose coordinator has not asked for `lease_s` is cancelled, and
    /// a job that ended a day ago and was never collected is deleted.
    pub fn tick(&self, now: u64) {
        let live: Vec<Arc<Handle>> = self.lock_live().values().cloned().collect();
        for h in live {
            let Ok(j) = h.job.lock().map(|j| j.clone()) else {
                continue;
            };
            match j.state {
                JobState::Running => {
                    if lease_expired(j.last_poll_ms, j.lease_s, now) {
                        self.cancel(
                            &j.coord,
                            &j.id,
                            "its coordinator stopped asking after it (lease expired)",
                        );
                    }
                }
                _ => {
                    if now.saturating_sub(j.ended_ms) > 24 * 3600 * 1000 {
                        self.ack(&j.coord, &j.id);
                    }
                }
            }
        }
    }

    /// Take up the jobs a restart found running: each one's commands are still under their step
    /// hosts, so the thread of each only collects what they say.
    pub fn resume(self: &Arc<Self>, d: &Arc<Daemon>) {
        let Ok(coords) = std::fs::read_dir(self.root.join("jobs")) else {
            return;
        };
        for c in coords.flatten() {
            let Ok(jobs) = std::fs::read_dir(c.path()) else {
                continue;
            };
            for e in jobs.flatten() {
                let Ok(text) = std::fs::read_to_string(e.path().join("job.json")) else {
                    continue;
                };
                let Some(mut job) = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| Job::from_json(&v))
                else {
                    continue;
                };
                if job.state != JobState::Running
                    || self.lock_live().contains_key(&key(&job.coord, &job.id))
                {
                    continue;
                }
                // Its coordinator has the full lease from now.
                job.last_poll_ms = now_ms();
                self.busy.lock().unwrap_or_else(|e| e.into_inner()).insert((
                    job.coord.clone(),
                    job.project.clone(),
                    job.slot,
                ));
                let h = Arc::new(Handle {
                    job: Mutex::new(job.clone()),
                    cancel: AtomicBool::new(false),
                    released: AtomicBool::new(false),
                });
                self.lock_live().insert(key(&job.coord, &job.id), h.clone());
                self.spawn(d, &h);
            }
        }
    }
}

/// The CPU, in percent of one core, of the processes in `roots` and everything under them, from
/// `ps -axo pid=,ppid=,pcpu=`. Pure.
pub fn tree_cpu(ps: &str, roots: &[u32]) -> f32 {
    let rows: Vec<(u32, u32, f32)> = ps
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            Some((
                w.next()?.parse().ok()?,
                w.next()?.parse().ok()?,
                w.next()?.parse().ok()?,
            ))
        })
        .collect();
    let mut in_tree: BTreeSet<u32> = roots.iter().copied().collect();
    loop {
        let before = in_tree.len();
        for (pid, ppid, _) in &rows {
            if in_tree.contains(ppid) {
                in_tree.insert(*pid);
            }
        }
        if in_tree.len() == before {
            break;
        }
    }
    rows.iter()
        .filter(|(pid, _, _)| in_tree.contains(pid))
        .map(|(_, _, c)| *c)
        .sum()
}

/// Has a job's lease run out: nobody has asked after it for `lease_s` seconds?
pub fn lease_expired(last_poll_ms: u64, lease_s: u64, now: u64) -> bool {
    now.saturating_sub(last_poll_ms) > lease_s.saturating_mul(1000)
}

/// The key of a job that has no task: its kind, read from its id (`b12-r3-lint-x` is
/// `landing-lint-x`; the batch and round numbers change from one batch to the next, the tier does
/// not). A base check (`t5r2-base`) is `base`. Other ids have no key. Pure.
pub fn kind_key(id: &str) -> Option<String> {
    let is_num = |t: &str, c: char| {
        t.strip_prefix(c)
            .is_some_and(|r| !r.is_empty() && r.chars().all(|x| x.is_ascii_digit()))
    };
    let mut parts = id.split('-');
    let first = parts.next()?;
    if is_num(first, 'b') {
        // Round markers (`r3`, `r3x`, `r3xn`) and bisect counters (`bis2`) are dropped.
        let rest: Vec<&str> = parts
            .filter(|t| {
                let round = t.strip_prefix('r').is_some_and(|r| {
                    r.starts_with(|c: char| c.is_ascii_digit())
                        && r.trim_end_matches(|c: char| c.is_ascii_alphabetic())
                            .chars()
                            .all(|c| c.is_ascii_digit())
                });
                let bis = t
                    .strip_prefix("bis")
                    .is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()));
                !round && !bis && !t.is_empty()
            })
            .collect();
        return Some(if rest.is_empty() {
            "landing".to_string()
        } else {
            format!("landing-{}", rest.join("-"))
        });
    }
    let task_run = first.strip_prefix('t').is_some_and(|r| {
        r.split_once('r').is_some_and(|(a, b)| {
            !a.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit())
        })
    });
    if task_run && parts.next() == Some("base") {
        return Some("base".to_string());
    }
    None
}

/// The file of the slot map, in the node's data folder.
fn slot_map_file(root: &Path) -> PathBuf {
    root.join("task_slots.json")
}

/// The slot map as text. Pure.
pub fn slot_map_text(m: &BTreeMap<(String, String, String), u32>) -> String {
    let rows: Vec<Value> = m.iter().map(|((c, p, k), s)| json!([c, p, k, s])).collect();
    Value::Array(rows).to_string()
}

/// The slot map from its text, keeping only entries whose slot `exists`. A damaged text is an
/// empty map. Pure.
pub fn slot_map_parse(
    text: &str,
    exists: &dyn Fn(&str, &str, u32) -> bool,
) -> BTreeMap<(String, String, String), u32> {
    let Ok(Value::Array(rows)) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    rows.iter()
        .filter_map(|r| {
            let (c, p, k) = (r[0].as_str()?, r[1].as_str()?, r[2].as_str()?);
            let s = u32::try_from(r[3].as_u64()?).ok()?;
            exists(c, p, s).then(|| ((c.to_string(), p.to_string(), k.to_string()), s))
        })
        .collect()
}

fn load_slot_map(root: &Path) -> BTreeMap<(String, String, String), u32> {
    let text = std::fs::read_to_string(slot_map_file(root)).unwrap_or_default();
    slot_map_parse(&text, &|c, p, s| {
        root.join("work")
            .join(c)
            .join(p)
            .join(format!("{p}-slot-{s}"))
            .is_dir()
    })
}

fn save_slot_map(root: &Path, m: &BTreeMap<(String, String, String), u32>) {
    let f = slot_map_file(root);
    let tmp = f.with_extension("json.tmp");
    if std::fs::create_dir_all(root).is_ok() && std::fs::write(&tmp, slot_map_text(m)).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
}

/// The slot to use: of slots `1..=max` the ones not in `taken`, the one used longest ago (a slot
/// never made counts as oldest), then the lowest number. Pure.
pub fn pick_slot(
    taken: &BTreeSet<u32>,
    max: u32,
    used_at: impl Fn(u32) -> Option<std::time::SystemTime>,
) -> Option<u32> {
    (1..=max)
        .filter(|k| !taken.contains(k))
        .min_by_key(|k| (used_at(*k), *k))
}

// ---- the checkout ---------------------------------------------------------------------------

/// Make the slot hold exactly `sha`: a worktree of the mirror, reused between jobs, cleaned of
/// everything but the build output directories.
pub fn prepare_slot(mirror: &Path, slot: &Path, sha: &str) -> Result<(), String> {
    if let Some(parent) = slot.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let s = slot.to_string_lossy().into_owned();
    if slot.join(".git").exists() {
        git::run(slot, &["checkout", "-q", "--detach", "-f", sha]).map_err(|e| e.to_string())?;
        let mut args = vec!["clean", "-ffdxq"];
        let mut keep: Vec<String> = KEEP.iter().map(|k| format!("/{k}")).collect();
        // A directory renamed aside is being removed in the background: not the clean's to do.
        keep.push("/.removing-*".into());
        for k in &keep {
            args.push("-e");
            args.push(k);
        }
        git::run(slot, &args).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(slot);
    let _ = git::run(mirror, &["worktree", "prune"]);
    git::run(
        mirror,
        &["worktree", "add", "-q", "--detach", "--force", &s, sha],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Make `origin/<name>` resolve in the slots of this mirror: `refs/remotes/origin/<name>` is set to
/// `tip`, when the mirror has that commit (a coordinator that sends a base always sends it too).
///
/// The slots are worktrees of one mirror, and `refs/remotes` is shared by all of them, so a ref
/// cannot be set per slot. What keeps concurrent jobs of a project safe: with `exclusive` (no
/// other job of the project holds a slot) the ref is set to `tip` exactly, so the job sees its own
/// coordinator's base, whatever the ref was (a force-pushed base included); otherwise it only
/// moves forward, to a `tip` that descends from the ref's commit, so a running job never has its
/// base taken back to an older or unrelated commit, and may see a newer one a concurrent job sent.
/// The ref also keeps the base's commits from being collected.
pub fn set_origin_base(
    mirror: &Path,
    name: &str,
    tip: &str,
    exclusive: bool,
) -> Result<(), String> {
    let r = format!("refs/remotes/origin/{name}");
    git::run(mirror, &["check-ref-format", &r]).map_err(|e| e.to_string())?;
    if !valid_sha(tip) || !git::ok(mirror, &["cat-file", "-e", &format!("{tip}^{{commit}}")]) {
        return Err(format!("the mirror lacks the base commit {tip}"));
    }
    let current = origin_base(mirror, name);
    let advance = match &current {
        None => true,
        Some(c) if c == tip => false,
        Some(_) if exclusive => true,
        Some(c) => git::ok(mirror, &["merge-base", "--is-ancestor", c, tip]),
    };
    if advance {
        git::run(mirror, &["update-ref", &r, tip]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// How a [`apply_base`] outcome that failed starts.
pub const BASE_FAILED: &str = "failed: ";

/// The [`apply_base`] outcome of a job that named no base.
pub const BASE_NOT_SENT: &str = "not sent";

/// [`set_origin_base`] for a job, and what came of it, as the job's status reports it:
/// `set <name>@<sha>` (where `origin/<name>` is now), `failed: <why>` or `not sent`.
pub fn apply_base(mirror: &Path, base: Option<&(String, String)>, exclusive: bool) -> String {
    let Some((name, tip)) = base else {
        return BASE_NOT_SENT.into();
    };
    match set_origin_base(mirror, name, tip, exclusive) {
        Ok(()) => match origin_base(mirror, name) {
            Some(at) => format!("set {name}@{at}"),
            None => format!("{BASE_FAILED}origin/{name} does not resolve after it was set"),
        },
        Err(e) => format!("{BASE_FAILED}origin/{name}: {e}"),
    }
}

/// The commit `origin/<name>` resolves to in `mirror`.
pub fn origin_base(mirror: &Path, name: &str) -> Option<String> {
    git::run(
        mirror,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/origin/{name}^{{commit}}"),
        ],
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

// ---- the environment --------------------------------------------------------------------------

/// The `PATH` a job runs with: the shims first (when there are any), `$HOME/.cargo/bin`, the
/// node's own entries, then the system's, each once. The doctor finds tools with it too, so that
/// what it reports is what a job gets (neither `sudo -H` nor a LaunchDaemon puts `~/.cargo/bin`
/// on `PATH`).
pub fn job_path(shims: Option<&Path>, home: &str, base_path: &str) -> String {
    let mut path: Vec<String> = shims
        .map(|s| s.to_string_lossy().into_owned())
        .into_iter()
        .collect();
    if !home.is_empty() {
        path.push(format!("{home}/.cargo/bin"));
    }
    for p in base_path.split(':').chain([
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ]) {
        if !p.is_empty() && !path.iter().any(|have| have == p) {
            path.push(p.to_string());
        }
    }
    path.join(":")
}

/// Does a job here have `need` (`mason_testing::valid_need`): its command on the `PATH` a job
/// gets ([`job_path`]), or, for `env:NAME`, the variable set and not empty in the node's
/// environment (which [`pass_needed_env`] then gives the job).
pub fn has_need(need: &str, base: &dyn Fn(&str) -> Option<String>) -> bool {
    if !mason_testing::valid_need(need) {
        return false;
    }
    if let Some(name) = need.strip_prefix(mason_testing::NEED_ENV) {
        return base(name).is_some_and(|v| !v.is_empty());
    }
    let path = job_path(
        None,
        &base("HOME").unwrap_or_default(),
        &base("PATH").unwrap_or_default(),
    );
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .any(|d| {
            d.join(need).metadata().is_ok_and(|m| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    m.is_file() && m.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    m.is_file()
                }
            })
        })
}

/// Give a job the node's value of every variable an `env:` need names. A variable the job
/// already has keeps its value, and no `MASON_*` one is taken from the node.
pub fn pass_needed_env(
    env: &mut Vec<(String, String)>,
    needs: &[String],
    base: &dyn Fn(&str) -> Option<String>,
) {
    for name in needs
        .iter()
        .filter(|n| mason_testing::valid_need(n))
        .filter_map(|n| n.strip_prefix(mason_testing::NEED_ENV))
    {
        if name.starts_with("MASON_") || env.iter().any(|(k, _)| k == name) {
            continue;
        }
        if let Some(v) = base(name) {
            env.push((name.to_string(), v));
        }
    }
}

/// What a line of the job's output starts with when it names a variable the node withheld.
pub const WITHHELD_PREFIX: &str = "node: this node sets ";

/// Lines to append to a failed job's output, one per node variable the job did not get and whose
/// name the output mentions: the job failed for a missing tool (a `*-MISSING` marker line, exit 127
/// or "SDK location not found"), and the node has the variable. `node_vars` are the names of the
/// variables the node daemon has set (not empty), `job_vars` those the job got. Names only, never
/// values. Pure.
pub fn withheld_env_lines(
    code: i32,
    signal: i32,
    output: &str,
    node_vars: &[String],
    job_vars: &[String],
) -> Vec<String> {
    if code == 0 && signal == 0 {
        return vec![];
    }
    let sdk = output.contains("SDK location not found");
    if !(sdk || code == 127 || crate::node_exec::missing_marker_line(output).is_some()) {
        return vec![];
    }
    let mentioned = |name: &str| {
        output.match_indices(name).any(|(i, _)| {
            let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            !word(output[..i].chars().next_back()) && !word(output[i + name.len()..].chars().next())
        })
    };
    let mut names: Vec<&String> = node_vars
        .iter()
        .filter(|n| n.len() >= 4 && !n.starts_with("MASON_") && !job_vars.contains(n))
        .filter(|n| mentioned(n) || (sdk && n.starts_with("ANDROID_")))
        .collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|n| {
            format!(
                "{WITHHELD_PREFIX}{n}, but the job did not get it; add \"env:{n}\" to the suite's needs"
            )
        })
        .collect()
}

/// The shims a node puts first on `PATH`: nothing a job does may appear on the screen. `caffeinate`
/// loses its `-u` (which wakes the display) and `xcodebuild` refuses a test run that selects a UI
/// test bundle (the "Automation Running" overlay).
pub fn write_shims(dir: &Path, path: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir)?;
        let find = |name: &str| {
            std::env::split_paths(path)
                .filter(|d| d.is_absolute() && d != dir)
                .map(|d| d.join(name))
                .find(|p| {
                    p.metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                })
        };
        for (tool, body) in [("caffeinate", CAFFEINATE), ("xcodebuild", XCODEBUILD)] {
            let Some(real) = find(tool) else {
                let _ = std::fs::remove_file(dir.join(tool));
                continue;
            };
            let text = format!(
                "#!/bin/sh\n# SPDX-License-Identifier: GPL-3.0-or-later\n# Written by masond for a node's jobs.\nreal='{}'\n{body}",
                real.to_string_lossy().replace('\'', r"'\''")
            );
            let file = dir.join(tool);
            if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
                let tmp = dir.join(format!(".{tool}.{}.tmp", std::process::id()));
                std::fs::write(&tmp, text)?;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
                std::fs::rename(&tmp, &file)?;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, path);
    }
    Ok(())
}

/// The `mason` command line a node's jobs get: the one in the directory of the running daemon (the
/// runtime that has `masond` and `step-host`), or the file `MASON_NODE_CLI` names (for tests).
pub fn node_cli() -> Option<PathBuf> {
    let p = std::env::var_os("MASON_NODE_CLI")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|e| e.with_file_name("mason"))
        })?;
    p.is_file().then_some(p)
}

/// Put `mason` in the shims directory, as a script that runs `target` (or remove it when there is
/// none): so a suite can run `mason definition check` on a node. It is a script rather than a
/// link so that it can never be mistaken for a file of the job's checkout, and is rewritten each
/// job so that it follows a runtime update.
pub fn write_cli_shim(dir: &Path, target: Option<&Path>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.join("mason");
        let Some(target) = target else {
            let _ = std::fs::remove_file(&file);
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        let text = format!(
            "#!/bin/sh\n# SPDX-License-Identifier: GPL-3.0-or-later\n# Written by masond for a node's jobs.\nexec '{}' \"$@\"\n",
            target.to_string_lossy().replace('\'', r"'\''")
        );
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            let tmp = dir.join(format!(".mason.{}.tmp", std::process::id()));
            std::fs::write(&tmp, text)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            std::fs::rename(&tmp, &file)?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, target);
    }
    Ok(())
}

#[cfg(unix)]
const CAFFEINATE: &str = r#"# `-u` declares the user active and turns a sleeping display on: never on a node. Options are read
# up to the first word that is not one (the command to run), skipping the value of -t and -w.
n=$#; rest=0; skip=0
while [ "$n" -gt 0 ]; do
  a=$1; shift; n=$((n-1))
  if [ "$rest" = 1 ] || [ "$skip" = 1 ]; then skip=0; set -- "$@" "$a"; continue; fi
  case "$a" in
    --) rest=1; set -- "$@" "$a" ;;
    -*) c=$(printf '%s' "${a#-}" | tr -d u)
        if [ -n "$c" ]; then set -- "$@" "-$c"; fi
        case "$c" in *t|*w) skip=1 ;; esac ;;
    *) rest=1; set -- "$@" "$a" ;;
  esac
done
exec "$real" "$@"
"#;

#[cfg(unix)]
const XCODEBUILD: &str = r#"# A UI test bundle drives the screen ("Automation Running"): refuse a run that selects one.
for a in "$@"; do
  case "$a" in
    -skip-testing:*) ;;
    -only-testing:*UITests*|-only-testing:*UITest*) echo "a node does not run UI tests: they would appear on the screen" >&2; exit 69 ;;
  esac
done
exec "$real" "$@"
"#;

/// Scratch worlds a node allows its daemon tests at once: two thirds of its cores, at least 2 and
/// at most 16. A world is a real daemon with step hosts and git, mostly idle between a test's
/// steps, so a node's cores can carry more worlds than a quarter of them; the iMac Pro that sets
/// 12 of 18 cores by hand has run that for days. The cap keeps a very large node from running
/// more daemons than the disk and the pipeline's other work want.
/// The daemon tests' own default (`tests/support`) is this too, so the coordinator's limit follows
/// its cores as a node's does.
pub fn node_test_worlds(cores: usize) -> usize {
    (cores * 2 / 3).clamp(2, 16)
}

/// How many exit scripts a job runs side by side on this node (`MASON_EXIT_JOBS`, #3879), from the
/// node daemon's own setting: a number is taken as written; `auto` is this node's cores shared by
/// its job limit, from 1 to 4. `None` leaves the runner at one at a time.
pub fn node_exit_jobs(setting: Option<&str>, cores: usize, max_jobs: u32) -> Option<usize> {
    match setting?.trim() {
        "auto" => Some((cores / max_jobs.max(1) as usize).clamp(1, 4)),
        n => n.parse().ok().filter(|n| *n > 0),
    }
}

/// The environment a job's commands run in: built here, from nothing. The node's own base (its
/// `PATH` with the shims first, `HOME`, `TMPDIR` and the toolchain homes), then the coordinator's
/// `MASON_*` facts, then what a node always sets. Path-valued variables of the coordinator's
/// (`MASON_TASK_CACHE`, `MASON_WORKTREE`, `MASON_RESULT_FILE`, `MASON_PROGRESS_FILE`) name disks
/// this machine does not have: they are dropped, and `MASON_WORKTREE` is this slot.
pub fn job_env(
    job: &Job,
    slot: &Path,
    shims: &Path,
    base: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    const DROP: [&str; 4] = [
        "MASON_TASK_CACHE",
        "MASON_WORKTREE",
        "MASON_RESULT_FILE",
        "MASON_PROGRESS_FILE",
    ];
    let mut env: Vec<(String, String)> = vec![];
    let mut put = |k: &str, v: String| {
        env.retain(|(n, _)| n != k);
        env.push((k.to_string(), v));
    };
    let home = base("HOME").unwrap_or_default();
    let base_path = base("PATH").unwrap_or_default();
    put("PATH", job_path(Some(shims), &home, &base_path));
    for k in crate::runenv::BASE_NAMES {
        if let Some(v) = base(k).filter(|v| !v.is_empty()) {
            put(k, v);
        }
    }
    for (k, v) in &job.env {
        if k.starts_with("MASON_") && !DROP.contains(&k.as_str()) {
            // The base's gate scripts are in the snapshot (#2380): a relative path is the slot's.
            if k == crate::gates::ENV && !v.starts_with('/') {
                put(k, slot.join(v).to_string_lossy().into_owned());
            } else {
                put(k, v.clone());
            }
        }
    }
    put("MASON_WORKTREE", slot.to_string_lossy().into_owned());
    put("MASON_NODE", "1".into());
    if let Some((k, v)) = mason_platform::process::coverage_profile(base) {
        put(&k, v);
    }
    // How many scratch worlds the daemon tests may run at once on this node. The test slots are
    // counted across every process on the machine, so this is a limit for the whole node, not
    // for one job; a quarter of the cores (the first default) was 4 on an 18-core node that ran up to
    // 12 jobs, and the tests of those jobs queued for a slot until their patience ran out. The
    // coordinator's value, if it sent one, was kept above; otherwise the node daemon's own
    // environment, so the owner can set it per node; otherwise a share of this node's cores.
    if !job.env.iter().any(|(k, _)| k == "MASON_TEST_WORLDS") {
        let own = base("MASON_TEST_WORLDS")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0);
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        put(
            "MASON_TEST_WORLDS",
            own.unwrap_or_else(|| node_test_worlds(cores)).to_string(),
        );
    }
    // The `mason` on a job's PATH finds no daemon and no configuration of this node: the commands
    // that need one say masond is not running, while `mason definition check` (which reads files)
    // works. The directories are named and never made.
    put(
        "MASON_DATA_DIR",
        shims
            .with_file_name("no-daemon")
            .to_string_lossy()
            .into_owned(),
    );
    put(
        "MASON_CONFIG_DIR",
        shims
            .with_file_name("no-config")
            .to_string_lossy()
            .into_owned(),
    );
    put("MASON_PROJECT", job.project.clone());
    // A daemon that a job's tests start stays off the owner's network: no Bonjour advertisement
    // and no browsing (`lan::mdns_off`).
    put("MASON_NO_MDNS", "1".into());
    // Set so that everything that treats a pipeline run differently (the shims above, the test
    // mode of a project's scripts) does here; the coordinator's own number is kept when sent.
    if !job.env.iter().any(|(k, _)| k == "MASON_TASK") {
        put("MASON_TASK", "node".into());
    }
    put("CARGO_TERM_COLOR", "never".into());
    put("NO_COLOR", "1".into());
    put("GIT_TERMINAL_PROMPT", "0".into());
    env
}

// ---- running ----------------------------------------------------------------------------------

fn finish(jobs: &Jobs, h: &Handle, f: impl FnOnce(&mut Job)) {
    if let Ok(mut j) = h.job.lock() {
        f(&mut j);
        j.ended_ms = now_ms();
        jobs.persist(&j);
    }
}

/// What a phase did.
struct Phase {
    code: i32,
    signal: i32,
    secs: u64,
    timed_out: bool,
    cancelled: bool,
}

/// One command under a step host, stopped at the deadline, on cancel, or when its lease runs out.
#[allow(clippy::too_many_arguments)]
fn run_phase(
    jobs: &Jobs,
    d: &Arc<Daemon>,
    h: &Arc<Handle>,
    name: &str,
    cmd: &str,
    slot: &Path,
    env: Vec<(String, String)>,
    deadline: Instant,
) -> Result<Phase, String> {
    let (coord, id) = {
        let j = h.job.lock().map_err(|_| "lock")?;
        (j.coord.clone(), j.id.clone())
    };
    let hosts = jobs.hosts_dir();
    let dir = jobs.host_dir(&coord, &id, name);
    if !dir.join("host.kv").exists() {
        let host_id = host_key(&coord, &id, name);
        std::fs::create_dir_all(&dir)
            .and_then(|()| {
                std::fs::write(
                    dir.join(HOST_NAME_FILE),
                    format!("{}\n", host_name(&coord, &id, name)),
                )
            })
            .map_err(|e| format!("cannot start the {name}: {}: {e}", dir.display()))?;
        let o = SpawnOptions {
            host_bin: d.cfg.host_bin.clone(),
            root: hosts.clone(),
            id: host_id,
            cmd: vec!["sh".into(), "-c".into(), cmd.to_string()],
            cwd: Some(slot.to_path_buf()),
            env,
            clear_env: true,
            stdin: None,
            linger: Duration::from_secs(600),
            heartbeat: d.cfg.heartbeat,
            agent: false,
        };
        spawn_host(&o).map_err(|e| format!("cannot start the {name}: {e}"))?;
    }
    let done = Arc::new(AtomicBool::new(false));
    let why = Arc::new(std::sync::atomic::AtomicU8::new(0)); // 1 timed out, 2 cancelled
    {
        let (done, why, h, hdir) = (done.clone(), why.clone(), h.clone(), dir.clone());
        std::thread::spawn(move || loop {
            if done.load(Ordering::SeqCst) {
                return;
            }
            let code = if Instant::now() >= deadline {
                1
            } else if h.cancel.load(Ordering::SeqCst) {
                2
            } else {
                0
            };
            if code != 0 {
                why.store(code, Ordering::SeqCst);
                // Retried, and the command killed outright if the host cannot be reached: a
                // cancelled or timed-out job must not leave its test binaries running.
                mason_step_host::client::stop_or_reap(&hdir, 1000, "node");
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        });
    }
    let jdir = jobs.job_dir(&coord, &id);
    let log = jdir.join(format!("{name}.log"));
    let exit = jdir.join(format!("{name}.exit"));
    let rec = collect_to_file(&dir, &log, &exit);
    done.store(true, Ordering::SeqCst);
    // A phase that ends early (cancelled, timed out, its host lost or its output uncollectable)
    // must leave nothing of its command running. The stop above is a request the host carries
    // out; this is the backstop for a host that never got it or died with the command alive.
    // It signals only the processes the host's record verifiably names, so after an orderly
    // end it finds nothing.
    if rec.is_err() || why.load(Ordering::SeqCst) != 0 {
        mason_step_host::registry::reap_dir_by(&dir, "node job ended early");
    }
    let rec = match rec {
        Ok(r) => r,
        Err(ClientError::HostLost { .. }) => {
            return Err(format!("the {name} was lost (its host died)"));
        }
        Err(e) => return Err(format!("cannot collect the {name}: {e}")),
    };
    // Not a result: the coordinator is told why instead (`node_exec`).
    if let Some(stop) = mason_step_host::memory::Stop::of_step(&dir) {
        return Err(format!("the {name} was {}", stop.text()));
    }
    let secs = match (
        mason_step_host::registry::HostInfo::read(&dir),
        mason_step_host::registry::ExitRecord::read(&dir),
    ) {
        (Ok(i), Ok(e)) => e.ended_ms.saturating_sub(i.started_ms) / 1000,
        _ => 0,
    };
    Ok(Phase {
        code: rec.code,
        signal: rec.signal,
        secs,
        timed_out: why.load(Ordering::SeqCst) == 1,
        cancelled: why.load(Ordering::SeqCst) == 2,
    })
}

/// Prepare the build directories the job will use, as the coordinator does its own (decision
/// 1785), and say what was done in the job's output (`prepare.log`) and the node's log. Only the
/// job that holds the slot gets here, so the slot's `target` is its own.
fn prepare_build_dirs(jobs: &Jobs, job: &Job, slot: &Path) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let shims = jobs.root.join("shims");
    let base = |k: &str| std::env::var(k).ok();
    let env = job_env(job, slot, &shims, &base);
    let name = slot.file_name().map(|n| n.to_owned()).unwrap_or_default();
    let cache_in_use = jobs.slot_name_held(&name.to_string_lossy()) > 1;
    let commands: Vec<&str> = job
        .build
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(job.command.as_str()))
        .collect();
    let notes = crate::node_builddirs::prepare_job_now(&crate::node_builddirs::Plan {
        slot,
        home: &home,
        commands: &commands,
        env: &env,
        cache_in_use,
        now_ms: now_ms(),
    });
    if notes.is_empty() {
        return;
    }
    for n in &notes {
        eprintln!("node job {} of coordinator {}: {n}", job.id, job.coord);
    }
    let dir = jobs.job_dir(&job.coord, &job.id);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("prepare.log"), notes.join("\n") + "\n");
}

/// Run a job to its end. Safe to call again for a job a restart found: a step host that exists is
/// only collected, and a phase that ended is not run again.
fn drive(jobs: &Arc<Jobs>, d: &Arc<Daemon>, h: &Arc<Handle>) {
    let Ok(mut job) = h.job.lock().map(|j| j.clone()) else {
        return;
    };
    let slot = jobs.slot_dir(&job.coord, &job.project, job.slot);
    let mirror = jobs.mirror_path(&job.coord, &job.project);
    if !job.prepared {
        match prepare_slot(&mirror, &slot, &job.sha) {
            Ok(()) => {
                // The job still runs when this fails: the coordinator reads the outcome in
                // the job's status and judges the run by it.
                job.base_state = apply_base(&mirror, job.base.as_ref(), jobs.alone(&job));
                if job.base_state.starts_with(BASE_FAILED) {
                    eprintln!(
                        "node job {} of coordinator {}: base {}",
                        job.id, job.coord, job.base_state
                    );
                }
                prepare_build_dirs(jobs, &job, &slot);
                job.prepared = true;
                job.phase = if job.build.is_some() { "build" } else { "run" }.into();
                if let Ok(mut j) = h.job.lock() {
                    // Only what prepare set: a cancel or lease renewal that landed meanwhile
                    // keeps its reason and time.
                    j.base_state = job.base_state.clone();
                    j.prepared = true;
                    j.phase = job.phase.clone();
                    jobs.persist(&j);
                }
                if h.cancel.load(Ordering::SeqCst) {
                    finish(jobs, h, |j| {
                        j.state = JobState::Cancelled;
                        if j.why.is_empty() {
                            j.why = "cancelled".into();
                        }
                    });
                    return;
                }
            }
            Err(e) => {
                finish(jobs, h, |j| {
                    j.state = JobState::Failed;
                    j.phase = "setup".into();
                    j.why = format!("could not check the commit out: {e}");
                });
                return;
            }
        }
    }
    let shims = jobs.root.join("shims");
    let base = |k: &str| std::env::var(k).ok();
    let path = base("PATH").unwrap_or_default();
    let _ = write_shims(&shims, &path);
    let _ = write_cli_shim(&shims, node_cli().as_deref());
    let mut env = job_env(&job, &slot, &shims, &base);
    pass_needed_env(&mut env, &jobs.needs(&job.coord), &base);
    let deadline = Instant::now()
        + Duration::from_millis((job.started_ms + job.limit_s * 1000).saturating_sub(now_ms()));
    let mut result: Option<(i32, i32, bool, bool)> = None; // code, signal, timed_out, cancelled
    let mut ended_in = job.phase.clone();
    let phases: Vec<(&str, String)> = job
        .build
        .iter()
        .map(|b| ("build", b.clone()))
        .chain(std::iter::once(("run", job.command.clone())))
        .collect();
    for (name, cmd) in phases {
        // A phase a restart finds already over is not run again.
        let exit = jobs
            .job_dir(&job.coord, &job.id)
            .join(format!("{name}.exit"));
        let finished = exit.exists() && std::fs::read_to_string(&exit).is_ok_and(|t| !t.is_empty());
        if finished && name == "build" && job.phase == "run" {
            continue;
        }
        ended_in = name.to_string();
        if let Ok(mut j) = h.job.lock() {
            j.phase = name.to_string();
            jobs.persist(&j);
        }
        match run_phase(jobs, d, h, name, &cmd, &slot, env.clone(), deadline) {
            Ok(p) => {
                finish_phase(jobs, h, name, p.secs);
                let bad = p.code != 0 || p.signal != 0 || p.timed_out || p.cancelled;
                result = Some((p.code, p.signal, p.timed_out, p.cancelled));
                if bad {
                    break;
                }
            }
            Err(e) => {
                eprintln!(
                    "node job {} of coordinator {} failed: {e}",
                    job.id, job.coord
                );
                finish(jobs, h, |j| {
                    j.state = JobState::Failed;
                    j.why = e;
                });
                return;
            }
        }
    }
    let (code, signal, timed_out, cancelled) = result.unwrap_or((0, 0, false, false));
    // The results file(s) the suite reads, with their paths, as the workflow's `tar` does.
    if let Some(r) = &job.results_file {
        if !cancelled {
            let out = jobs.job_dir(&job.coord, &job.id).join("results");
            let _ = std::fs::create_dir_all(&out);
            let script = format!(
                "tar cf - {r} 2>/dev/null | tar xf - -C '{}'",
                out.to_string_lossy().replace('\'', r"'\''")
            );
            let _ = std::process::Command::new("sh")
                .args(["-c", &script])
                .current_dir(&slot)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .status();
        }
    }
    // Files the output names with a `<NAME>-RESULTS <path>` line, for a parser plugin that
    // reads them on the coordinator.
    let jdir = jobs.job_dir(&job.coord, &job.id);
    if !cancelled {
        let mut text = String::new();
        for f in ["build.log", "run.log"] {
            text.push_str(&String::from_utf8_lossy(
                &std::fs::read(jdir.join(f)).unwrap_or_default(),
            ));
        }
        let got = crate::node_marked::collect(&text, &slot, &jdir.join("results"));
        if !got.is_empty() {
            let v: Vec<Value> = got
                .iter()
                .map(|(from, path)| json!({"from": from, "path": path}))
                .collect();
            let _ = std::fs::write(jdir.join("marked.json"), Value::Array(v).to_string());
        }
    }
    // The whole output in one file, the build's then the command's.
    let mut all = std::fs::read(jdir.join("prepare.log")).unwrap_or_default();
    all.extend(std::fs::read(jdir.join("build.log")).unwrap_or_default());
    all.extend(std::fs::read(jdir.join("run.log")).unwrap_or_default());
    if !cancelled && (code != 0 || signal != 0) {
        let node_vars: Vec<String> = std::env::vars()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, _)| k)
            .collect();
        let job_vars: Vec<String> = env.iter().map(|(k, _)| k.clone()).collect();
        let text = String::from_utf8_lossy(&all).into_owned();
        let lines = withheld_env_lines(code, signal, &text, &node_vars, &job_vars);
        if !lines.is_empty() {
            if !all.ends_with(b"\n") && !all.is_empty() {
                all.push(b'\n');
            }
            for l in lines {
                all.extend(l.into_bytes());
                all.push(b'\n');
            }
        }
    }
    let _ = std::fs::write(jdir.join("output.log"), all);
    finish(jobs, h, |j| {
        j.code = code;
        j.signal = signal;
        j.timed_out = timed_out;
        j.phase = ended_in;
        if cancelled {
            j.state = JobState::Cancelled;
            if j.why.is_empty() {
                j.why = "cancelled".into();
            }
        } else {
            j.state = JobState::Done;
        }
    });
}

fn finish_phase(jobs: &Jobs, h: &Handle, name: &str, secs: u64) {
    if let Ok(mut j) = h.job.lock() {
        if name == "build" {
            j.build_s = secs;
        } else {
            j.run_s = secs;
        }
        jobs.persist(&j);
    }
}

// ---- base64 -----------------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = B64.iter().position(|x| *x == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    /// The pre-change `node_exec::node_job_id`, kept to show the mapping did not move.
    fn old_node_job_id(id: &str) -> String {
        if safe_name(id) {
            return id.to_string();
        }
        let mut s: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        if s.starts_with('.') {
            s.replace_range(..1, "_");
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in id.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        let tail = format!("-{:08x}", h & 0xffff_ffff);
        while s.len() > 120 - tail.len() {
            s.pop();
        }
        s.push_str(&tail);
        s
    }

    fn id_table() -> Vec<String> {
        vec![
            "x~ledger".into(),
            "ledger3157-u1797710531504-cargo-workspace~ledger".into(),
            "a/b".into(),
            "caf\u{e9}-\u{4e2d}".into(),
            "a b".into(),
            ".hidden".into(),
            String::new(),
            "a".repeat(300),
            format!("{}~x", "b".repeat(119)),
            "s2230-d".into(),
            "update-build-ab-1-2".into(),
        ]
    }

    #[test]
    fn a_node_job_id_for_any_run_id_passes_the_nodes_check() {
        for id in id_table() {
            let j = NodeJobId::for_run(&id);
            assert!(NodeJobId::parse(j.as_str()).is_some(), "{id:?} -> {j}");
            assert!(j.as_str().len() <= 120);
        }
        // Another id that maps to the same characters does not share the job.
        assert_ne!(NodeJobId::for_run("a~b"), NodeJobId::for_run("a+b"));
        // The node refuses what is not safe.
        for bad in ["a/b", "", ".x", "a b"] {
            assert!(NodeJobId::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_safe_run_id_is_its_own_node_job_id() {
        for id in ["s2230-d", "t7r2-check-fmt0", "update-build-ab-1-2", "x-j3"] {
            assert_eq!(NodeJobId::for_run(id).as_str(), id);
        }
        // Jobs already on a node are still found after an update.
        for id in id_table() {
            assert_eq!(
                NodeJobId::for_run(&id).as_str(),
                old_node_job_id(&id),
                "{id:?}"
            );
        }
    }
    use super::*;

    /// The data directory `docs/nodes.md` sets a node up with.
    const DOCUMENTED: &str = "/Users/masonnode/Library/Application Support/mason";

    #[test]
    fn a_need_is_a_command_on_the_jobs_path_or_a_variable_that_is_set() {
        let base = |k: &str| match k {
            "PATH" => Some("/usr/bin:/bin".to_string()),
            "ANDROID_HOME" => Some("/sdk".to_string()),
            "EMPTY" => Some(String::new()),
            "MASON_X" => Some("x".to_string()),
            _ => None,
        };
        assert!(has_need("sh", &base));
        assert!(!has_need("mason-no-such-tool-s1468", &base));
        assert!(has_need("env:ANDROID_HOME", &base));
        assert!(!has_need("env:EMPTY", &base));
        assert!(!has_need("env:UNSET", &base));
        assert!(!has_need("/bin/sh", &base));
        let mut env = vec![("PATH".to_string(), "/shims".to_string())];
        let needs = [
            "env:ANDROID_HOME",
            "env:PATH",
            "env:UNSET",
            "env:MASON_X",
            "sh",
        ]
        .map(String::from);
        pass_needed_env(&mut env, &needs, &base);
        assert_eq!(
            env,
            [("PATH", "/shims"), ("ANDROID_HOME", "/sdk")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
        );
    }

    #[test]
    fn the_base_of_a_job_is_optional_and_a_bad_one_is_no_base() {
        let sha = "a".repeat(40);
        let body = |base: Value| json!({"id": "j", "project": "p", "sha": sha, "run": {"command": "true"}, "base": base});
        let r = StartReq::parse(&body(json!({"name": "release/1.0", "sha": sha}))).unwrap();
        assert_eq!(r.base, Some(("release/1.0".into(), sha.clone())));
        // No field (an older coordinator), or one that cannot be used: the job starts without.
        let old = json!({"id": "j", "project": "p", "sha": sha, "run": {"command": "true"}});
        assert_eq!(StartReq::parse(&old).unwrap().base, None);
        for bad in [
            json!({"name": "a..b", "sha": sha}),
            json!({"name": "-x", "sha": sha}),
            json!({"name": "", "sha": sha}),
            json!({"name": "ok", "sha": "zz"}),
            json!("develop"),
        ] {
            assert_eq!(
                StartReq::parse(&body(bad.clone())).unwrap().base,
                None,
                "{bad}"
            );
        }
        // A job record from before the field reads back with none.
        assert_eq!(parse_base(&Value::Null), None);
    }

    #[test]
    fn a_base_the_mirror_cannot_set_is_reported_in_the_jobs_status() {
        let t = tempfile::tempdir().unwrap();
        let m = t.path().join("m.git");
        std::fs::create_dir_all(&m).unwrap();
        git::run(&m, &["init", "-q", "--bare"]).unwrap();
        let tip = "1".repeat(40);
        assert_eq!(apply_base(&m, None, true), "not sent");
        let state = apply_base(&m, Some(&("develop".into(), tip.clone())), true);
        assert!(
            state.starts_with("failed: origin/develop: ") && state.contains(&tip),
            "{state}"
        );
        // A job record carries it into the job's status, and keeps it over a restart.
        let record = json!({
            "id": "j", "project": "p", "sha": tip, "coord": "c", "command": "true", "env": [],
            "base_state": state,
        });
        let job = Job::from_json(&record).unwrap();
        assert_eq!(job.view()["base"], state);
        assert_eq!(Job::from_json(&job.to_json()).unwrap().base_state, state);
    }

    #[test]
    fn the_cli_shim_runs_its_target_and_goes_when_there_is_none() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("it's mason");
        std::fs::write(&target, "#!/bin/sh\necho \"cli $*\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
            let dir = t.path().join("shims");
            write_cli_shim(&dir, Some(&target)).unwrap();
            let o = std::process::Command::new(dir.join("mason"))
                .args(["a", "b"])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout), "cli a b\n");
            write_cli_shim(&dir, None).unwrap();
            assert!(!dir.join("mason").exists());
        }
    }

    #[test]
    fn a_host_key_is_stable_and_differs_when_any_part_does() {
        let k = host_key("ad7507fdc188cdd0", "t1113r6691-check", "run");
        assert_eq!(k.len(), HOST_KEY_LEN);
        assert!(k.bytes().all(|c| c.is_ascii_hexdigit()), "{k}");
        assert_eq!(k, host_key("ad7507fdc188cdd0", "t1113r6691-check", "run"));
        for other in [
            host_key("ad7507fdc188cdd1", "t1113r6691-check", "run"),
            host_key("ad7507fdc188cdd0", "t1113r6692-check", "run"),
            host_key("ad7507fdc188cdd0", "t1113r6691-check", "build"),
            // The parts are kept apart: moving a character between two is another key.
            host_key("ad7507fdc188cdd0t", "1113r6691-check", "run"),
        ] {
            assert_ne!(k, other);
        }
    }

    #[test]
    fn a_long_job_id_fits_a_socket_path_under_the_documented_data_dir() {
        let id = "x".repeat(60);
        let key = host_key("ad7507fdc188cdd0", &id, "build");
        let sock = host_socket(Path::new(DOCUMENTED), &key);
        assert!(
            sock.as_os_str().len() <= mason_step_host::host::MAX_SOCK_PATH,
            "{}",
            sock.display()
        );
        assert!(mason_step_host::host::check_sock_path(&sock).is_ok());
    }

    /// Two bundles sent at once into a mirror that does not exist yet are both added (s2590): the
    /// suites of one batch send their first bundles together.
    #[test]
    fn two_first_bundles_into_one_new_mirror_are_both_added() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let g = |args: &[&str]| git::run(&repo, args).unwrap();
        g(&["init", "-q"]);
        std::fs::write(repo.join("f"), "1").unwrap();
        g(&["add", "f"]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "one",
        ]);
        let bundles: Vec<PathBuf> = ["a", "b"]
            .iter()
            .map(|n| {
                let r = format!("refs/mason/node/{n}");
                g(&["update-ref", &r, "HEAD"]);
                let file = t.path().join(format!("{n}.bundle"));
                g(&["bundle", "create", &file.to_string_lossy(), &r]);
                file
            })
            .collect();
        for round in 0..8 {
            let jobs = Jobs::new(&t.path().join(format!("node{round}")));
            let results: Vec<Result<(), String>> = std::thread::scope(|s| {
                let hs: Vec<_> = bundles
                    .iter()
                    .map(|b| s.spawn(|| jobs.add_bundle("c", "p", b)))
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert!(results.iter().all(Result::is_ok), "{results:?}");
            let m = jobs.mirror_path("c", "p");
            for n in ["a", "b"] {
                let r = format!("refs/mason/node/{n}");
                assert!(git::ok(&m, &["rev-parse", "--verify", "-q", &r]), "{r}");
            }
        }
        // A git config that prunes on fetch does not drop the other bundle's ref.
        let jobs = Jobs::new(&t.path().join("pruning"));
        jobs.add_bundle("c", "p", &bundles[0]).unwrap();
        let m = jobs.mirror_path("c", "p");
        git::run(&m, &["config", "fetch.prune", "true"]).unwrap();
        jobs.add_bundle("c", "p", &bundles[1]).unwrap();
        for r in ["refs/mason/node/a", "refs/mason/node/b"] {
            assert!(git::ok(&m, &["rev-parse", "--verify", "-q", r]), "{r}");
        }
    }

    #[test]
    fn a_host_an_older_node_named_is_found_again() {
        let t = tempfile::tempdir().unwrap();
        let jobs = Jobs::new(t.path());
        let hosts = t.path().join("node/hosts");
        let new = hosts.join(host_key("c", "j", "run"));
        assert_eq!(jobs.host_dir("c", "j", "run"), new);
        let old = hosts.join("c-j-run");
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(jobs.host_dir("c", "j", "run"), new, "no host came up there");
        std::fs::write(old.join("host.kv"), "id=c-j-run\n").unwrap();
        assert_eq!(jobs.host_dir("c", "j", "run"), old);
    }

    #[test]
    fn names_and_commits_are_checked() {
        for ok in ["a", "t12r3-check0", "b480-r1-lint", "x.y_z"] {
            assert!(safe_name(ok), "{ok}");
        }
        for bad in ["", ".hidden", "a/b", "../x", "a b", "a\n", &"x".repeat(121)] {
            assert!(!safe_name(bad), "{bad:?}");
        }
        assert!(valid_sha(&"a".repeat(40)) && valid_sha(&"0".repeat(64)));
        assert!(!valid_sha("abc") && !valid_sha(&"g".repeat(40)));
        assert_eq!(fp16(&"ab".repeat(32)), "abababababababab");
    }

    #[test]
    fn a_start_request_keeps_only_masons_own_variables() {
        let sha = "a".repeat(40);
        let b = json!({
            "id": "t1r1", "project": "mason", "sha": sha, "limit_s": 5, "lease_s": 99999,
            "run": {
                "command": "sh checks.sh a", "build": "sh build.sh a", "results_file": "r/*.xml",
                "env": {"MASON_X": "1", "PATH": "/evil", "HOME": "/x", "MASON_BAD-NAME": "1",
                         "CARGO_TARGET_DIR": "/coordinators/disk", "MASON_N": 3}
            }
        });
        let r = StartReq::parse(&b).unwrap();
        assert_eq!(r.env, vec![("MASON_X".to_string(), "1".to_string())]);
        assert_eq!(r.limit_s, 10, "a limit is at least 10 s");
        assert_eq!(r.build.as_deref(), Some("sh build.sh a"));
        assert_eq!(r.results_file.as_deref(), Some("r/*.xml"));
        for (bad, why) in [
            (
                json!({"id": "../x", "project": "p", "sha": sha, "run": {"command": "x"}}),
                "`id`",
            ),
            (
                json!({"id": "a", "project": "a/b", "sha": sha, "run": {"command": "x"}}),
                "`project`",
            ),
            (
                json!({"id": "a", "project": "p", "sha": "xyz", "run": {"command": "x"}}),
                "`sha`",
            ),
            (
                json!({"id": "a", "project": "p", "sha": sha, "run": {"command": " "}}),
                "`command`",
            ),
        ] {
            let e = StartReq::parse(&bad).err().expect("refused");
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn a_job_round_trips_through_its_file() {
        let j = Job {
            id: "a".into(),
            project: "p".into(),
            sha: "b".repeat(40),
            coord: "c".into(),
            build: Some("make".into()),
            command: "sh t".into(),
            results_file: None,
            env: vec![("MASON_X".into(), "1".into())],
            limit_s: 60,
            lease_s: 30,
            base: None,
            base_state: String::new(),
            state: JobState::Done,
            phase: "run".into(),
            slot: 2,
            prepared: true,
            started_ms: 5,
            ended_ms: 9,
            last_poll_ms: 7,
            code: 1,
            signal: 0,
            timed_out: false,
            build_s: 3,
            run_s: 4,
            why: String::new(),
            slot_key: String::new(),
            slot_hit: false,
        };
        let back = Job::from_json(&j.to_json()).unwrap();
        assert_eq!(back.to_json(), j.to_json());
        assert_eq!(back.state, JobState::Done);
    }

    #[test]
    fn the_least_recently_used_free_slot_is_taken() {
        use std::time::{Duration, UNIX_EPOCH};
        let at = |secs: u64| Some(UNIX_EPOCH + Duration::from_secs(secs));
        let times = |k: u32| match k {
            1 => at(300),
            2 => at(100),
            3 => None, // never made
            _ => at(200),
        };
        let none = BTreeSet::new();
        assert_eq!(
            pick_slot(&none, 4, times),
            Some(3),
            "a slot not made yet is oldest"
        );
        assert_eq!(pick_slot(&BTreeSet::from([3]), 4, times), Some(2));
        assert_eq!(pick_slot(&BTreeSet::from([2, 3]), 4, times), Some(4));
        assert_eq!(pick_slot(&BTreeSet::from([1, 2, 3, 4]), 4, times), None);
        assert_eq!(
            pick_slot(&none, 2, |_| None),
            Some(1),
            "ties go to the lowest number"
        );
        assert_eq!(pick_slot(&none, 0, times), None);
    }

    #[test]
    fn a_job_with_a_key_gets_the_slot_that_key_used_last_else_the_oldest_free_one() {
        let t = tempfile::tempdir().unwrap();
        let jobs = Jobs::new(t.path());
        // Slots 1 and 2 are made, 1 older than 2 (3 not made yet, so oldest of all).
        for k in [1, 2] {
            std::fs::create_dir_all(jobs.slot_dir("c", "p", k)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let free = |k: u32| {
            jobs.busy
                .lock()
                .unwrap()
                .remove(&("c".to_string(), "p".to_string(), k))
        };
        let (a, hit) = jobs.take_slot("c", "p", 3, Some("landing-lint")).unwrap();
        assert!(!hit, "no earlier slot of this key");
        free(a);
        // A job of another key takes the oldest free slot, which may be the same one.
        let (b, hit) = jobs.take_slot("c", "p", 3, Some("landing-batch")).unwrap();
        assert!(!hit);
        // The lint key returns to its slot while that is free...
        free(b);
        let (c, hit) = jobs.take_slot("c", "p", 3, Some("landing-lint")).unwrap();
        assert_eq!((c, hit), (a, true));
        // ...and takes another when it is busy.
        let (d, hit) = jobs.take_slot("c", "p", 3, Some("landing-lint")).unwrap();
        assert_ne!(d, a);
        assert!(!hit);
        // A job with no key gets the plain rule and is not a hit.
        free(c);
        free(d);
        let (_, hit) = jobs.take_slot("c", "p", 3, None).unwrap();
        assert!(!hit);
    }

    #[test]
    fn the_slot_map_round_trips_through_its_file_and_drops_slots_that_are_gone() {
        let t = tempfile::tempdir().unwrap();
        let jobs = Jobs::new(t.path());
        for k in [1, 2] {
            std::fs::create_dir_all(jobs.slot_dir("c", "p", k)).unwrap();
        }
        let mut m = BTreeMap::new();
        m.insert(("c".to_string(), "p".to_string(), "k1".to_string()), 1);
        m.insert(("c".to_string(), "p".to_string(), "k2".to_string()), 2);
        save_slot_map(&jobs.root, &m);
        assert_eq!(load_slot_map(&jobs.root), m);
        // Slot 2's folder is gone: its entry is dropped.
        std::fs::remove_dir_all(jobs.slot_dir("c", "p", 2)).unwrap();
        let back = load_slot_map(&jobs.root);
        assert_eq!(back.len(), 1);
        assert_eq!(back.values().copied().collect::<Vec<_>>(), vec![1]);
        // A damaged or missing file is an empty map.
        std::fs::write(slot_map_file(&jobs.root), "{not json").unwrap();
        assert!(load_slot_map(&jobs.root).is_empty());
        std::fs::remove_file(slot_map_file(&jobs.root)).unwrap();
        assert!(load_slot_map(&jobs.root).is_empty());
        assert!(slot_map_parse("[[1,2]]", &|_, _, _| true).is_empty());
    }

    #[test]
    fn a_jobs_kind_key_leaves_out_the_batch_and_the_round() {
        assert_eq!(
            kind_key("b12-r3-lint-clippy").as_deref(),
            Some("landing-lint-clippy")
        );
        assert_eq!(
            kind_key("b99-r1-lint-clippy"),
            kind_key("b12-r3-lint-clippy")
        );
        assert_eq!(
            kind_key("b12-r2-bis4-fold").as_deref(),
            Some("landing-fold")
        );
        assert_eq!(kind_key("t5r2-base").as_deref(), Some("base"));
        assert_eq!(kind_key("t5r2-check-unit"), None);
        assert_eq!(kind_key("run-kept"), None);
    }

    #[test]
    fn a_process_trees_cpu_is_the_roots_and_all_below_them() {
        let ps = "  10     1  5.0\n  11    10 20.0\n  12    11 30.5\n  20     1 99.0\n  21    20  1.0\n bad line\n";
        assert_eq!(tree_cpu(ps, &[10]), 55.5);
        assert_eq!(tree_cpu(ps, &[20, 10]), 155.5);
        assert_eq!(tree_cpu(ps, &[999]), 0.0);
        assert_eq!(tree_cpu("", &[10]), 0.0);
    }

    #[test]
    fn a_lease_runs_out_after_its_seconds_without_a_look() {
        assert!(!lease_expired(1_000, 300, 1_000 + 300_000));
        assert!(lease_expired(1_000, 300, 1_000 + 300_001));
        assert!(
            !lease_expired(5_000, 10, 1_000),
            "a clock that went back is not expiry"
        );
    }

    #[test]
    fn the_environment_is_built_again_and_drops_the_coordinators_paths() {
        let job = Job {
            id: "a".into(),
            project: "mason".into(),
            sha: "b".repeat(40),
            coord: "c".into(),
            build: None,
            command: "x".into(),
            results_file: None,
            env: vec![
                ("MASON_TASK".into(), "42".into()),
                ("MASON_TASK_CACHE".into(), "/coordinator/cache".into()),
                ("MASON_WORKTREE".into(), "/coordinator/wt".into()),
                ("MASON_RESULT_FILE".into(), "/coordinator/r.json".into()),
                ("MASON_PROGRESS_FILE".into(), "/coordinator/p".into()),
                ("MASON_SKIP_SWIFT".into(), "1".into()),
                ("PATH".into(), "/evil".into()),
            ],
            limit_s: 60,
            lease_s: 30,
            base: None,
            base_state: String::new(),
            state: JobState::Running,
            phase: String::new(),
            slot: 1,
            prepared: false,
            started_ms: 0,
            ended_ms: 0,
            last_poll_ms: 0,
            code: 0,
            signal: 0,
            timed_out: false,
            build_s: 0,
            run_s: 0,
            why: String::new(),
            slot_key: String::new(),
            slot_hit: false,
        };
        let base = |k: &str| match k {
            "HOME" => Some("/Users/masonnode".to_string()),
            "PATH" => Some("/usr/bin:/bin".to_string()),
            "SECRET_TOKEN" => Some("nope".to_string()),
            _ => None,
        };
        let env = job_env(&job, Path::new("/n/slot-1"), Path::new("/n/shims"), &base);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert!(get("PATH")
            .unwrap()
            .starts_with("/n/shims:/Users/masonnode/.cargo/bin:"));
        assert!(!get("PATH").unwrap().contains("evil"));
        assert_eq!(get("MASON_WORKTREE"), Some("/n/slot-1"));
        assert_eq!(
            get("MASON_TASK"),
            Some("42"),
            "the coordinator's task number is kept"
        );
        assert_eq!(get("MASON_TASK_CACHE"), None);
        assert_eq!(get("MASON_RESULT_FILE"), None);
        assert_eq!(get("MASON_PROGRESS_FILE"), None);
        assert_eq!(get("MASON_SKIP_SWIFT"), Some("1"));
        assert_eq!(get("MASON_NODE"), Some("1"));
        assert_eq!(get("MASON_NO_MDNS"), Some("1"));
        assert_eq!(get("NO_COLOR"), Some("1"));
        assert_eq!(get("HOME"), Some("/Users/masonnode"));
        // Daemon tests on the node get a world limit fitting it (a number, whatever the cores).
        assert!(get("MASON_TEST_WORLDS").is_some_and(|v| v.parse::<usize>().is_ok_and(|n| n >= 2)));
        assert_eq!(
            get("SECRET_TOKEN"),
            None,
            "nothing else of the node's own is passed on"
        );
        // The node daemon's own setting wins over the share of cores, and the coordinator's over
        // both.
        let own = |k: &str| match k {
            "MASON_TEST_WORLDS" => Some("7".to_string()),
            _ => base(k),
        };
        let env = job_env(&job, Path::new("/n/s"), Path::new("/n/shims"), &own);
        let worlds = |env: &[(String, String)]| {
            env.iter()
                .find(|(n, _)| n == "MASON_TEST_WORLDS")
                .map(|(_, v)| v.clone())
        };
        assert_eq!(worlds(&env).as_deref(), Some("7"));
        let mut j3 = job.clone();
        j3.env.push(("MASON_TEST_WORLDS".into(), "3".into()));
        let env = job_env(&j3, Path::new("/n/s"), Path::new("/n/shims"), &own);
        assert_eq!(worlds(&env).as_deref(), Some("3"));
        // Without a task number a job is still marked as a run of the pipeline.
        let mut j2 = job.clone();
        j2.env.retain(|(k, _)| k != "MASON_TASK");
        let env = job_env(&j2, Path::new("/n/s"), Path::new("/n/shims"), &base);
        assert_eq!(
            env.iter()
                .find(|(n, _)| n == "MASON_TASK")
                .map(|(_, v)| v.as_str()),
            Some("node")
        );
        // The Android SDK variables are passed like JAVA_HOME; empty or unset ones are not.
        let android = |k: &str| match k {
            "ANDROID_HOME" => Some("/sdk".to_string()),
            "ANDROID_SDK_ROOT" => Some("/sdk2".to_string()),
            "MASON_TASK_X" => Some("no".to_string()),
            _ => base(k),
        };
        let env = job_env(&job, Path::new("/n/s"), Path::new("/n/shims"), &android);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ANDROID_HOME"), Some("/sdk"));
        assert_eq!(get("ANDROID_SDK_ROOT"), Some("/sdk2"));
        assert_eq!(get("MASON_TASK_X"), None);
        let empty = |k: &str| match k {
            "ANDROID_HOME" | "ANDROID_SDK_ROOT" => Some(String::new()),
            _ => base(k),
        };
        let env = job_env(&job, Path::new("/n/s"), Path::new("/n/shims"), &empty);
        assert!(env.iter().all(|(n, _)| !n.starts_with("ANDROID_")));
        let env = job_env(&job, Path::new("/n/s"), Path::new("/n/shims"), &base);
        assert!(env.iter().all(|(n, _)| !n.starts_with("ANDROID_")));
    }

    #[test]
    fn a_node_shares_its_cores_among_its_jobs_for_exit_scripts_when_told_to() {
        assert_eq!(node_exit_jobs(None, 18, 2), None);
        assert_eq!(node_exit_jobs(Some(""), 18, 2), None);
        assert_eq!(node_exit_jobs(Some("0"), 18, 2), None);
        assert_eq!(node_exit_jobs(Some("6"), 18, 2), Some(6));
        assert_eq!(node_exit_jobs(Some("auto"), 18, 2), Some(4));
        assert_eq!(node_exit_jobs(Some("auto"), 10, 4), Some(2));
        assert_eq!(node_exit_jobs(Some("auto"), 4, 12), Some(1));
    }

    #[test]
    fn withheld_env_lines_name_the_variable() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let node = s(&["HOME", "ANDROID_HOME", "ANDROID_SDK_ROOT", "SECRET_TOKEN"]);
        let job = s(&["HOME"]);
        let l = withheld_env_lines(1, 0, "ANDROID-SDK-MISSING: set ANDROID_HOME\n", &node, &job);
        assert_eq!(
            l,
            vec![
                "node: this node sets ANDROID_HOME, but the job did not get it; add \"env:ANDROID_HOME\" to the suite's needs"
            ]
        );
        let l = withheld_env_lines(1, 0, "SDK location not found.\n", &node, &job);
        assert_eq!(l.len(), 2);
        assert!(l[0].contains("ANDROID_HOME") && l[1].contains("ANDROID_SDK_ROOT"));
        // A variable the job got is not named; nor is one the output does not mention.
        let got = s(&["HOME", "ANDROID_HOME"]);
        let l = withheld_env_lines(1, 0, "ANDROID-SDK-MISSING: set ANDROID_HOME\n", &node, &got);
        assert!(l.is_empty());
        assert!(withheld_env_lines(127, 0, "x: command not found\n", &node, &job).is_empty());
        // A green job gives nothing, nor does an ordinary red.
        assert!(withheld_env_lines(0, 0, "SDK location not found.\n", &node, &job).is_empty());
        assert!(withheld_env_lines(1, 0, "FAILED ANDROID_HOME\n", &node, &job).is_empty());
        // Values never appear.
        let l = withheld_env_lines(1, 0, "SDK location not found.\n", &node, &job);
        assert!(l.iter().all(|x| !x.contains("/sdk")));
    }

    #[test]
    fn the_job_path_puts_cargo_right_after_the_shims_and_keeps_the_base_entries() {
        let p = job_path(
            Some(Path::new("/n/shims")),
            "/Users/n",
            "/opt/mine:/usr/bin::/bin",
        );
        assert_eq!(
            p,
            "/n/shims:/Users/n/.cargo/bin:/opt/mine:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin:/usr/sbin:/sbin"
        );
        // Without shims (the doctor) cargo's folder leads; without a home there is none.
        assert!(job_path(None, "/Users/n", "/usr/bin").starts_with("/Users/n/.cargo/bin:/usr/bin:"));
        assert!(!job_path(None, "", "/usr/bin").contains(".cargo"));
    }

    #[test]
    fn the_nodes_world_limit_is_a_share_of_its_cores_and_can_be_set() {
        assert_eq!(node_test_worlds(1), 2, "never below the floor of 2");
        assert_eq!(node_test_worlds(4), 2);
        assert_eq!(
            node_test_worlds(18),
            12,
            "marmot: the owner's 12 of 18 cores"
        );
        assert_eq!(node_test_worlds(36), 16, "the coordinator's 36 cores");
        assert_eq!(node_test_worlds(128), 16, "capped");
    }

    #[test]
    fn base64_round_trips() {
        for s in ["", "a", "ab", "abc", "abcd", "hello, world\n\u{0}\u{ff}"] {
            let e = base64_encode(s.as_bytes());
            assert_eq!(base64_decode(&e).unwrap(), s.as_bytes(), "{s:?}");
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert!(base64_decode("!!!!").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn the_shims_drop_caffeinate_u_and_refuse_ui_tests_and_pass_the_rest_through() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Fake real tools that print what they were called with.
        for tool in ["caffeinate", "xcodebuild"] {
            let p = bin.join(tool);
            std::fs::write(&p, "#!/bin/sh\necho \"$tool $*\"\n".replace("$tool", tool)).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let shims = t.path().join("shims");
        write_shims(&shims, &bin.to_string_lossy()).unwrap();
        let run = |tool: &str, args: &[&str]| {
            let o = std::process::Command::new(shims.join(tool))
                .args(args)
                .output()
                .unwrap();
            (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).trim().to_string(),
                String::from_utf8_lossy(&o.stderr).trim().to_string(),
            )
        };
        assert_eq!(run("caffeinate", &["-u", "-t", "5"]).1, "caffeinate -t 5");
        assert_eq!(
            run("caffeinate", &["-dui", "-w", "9"]).1,
            "caffeinate -di -w 9"
        );
        assert_eq!(run("caffeinate", &["-u"]).1, "caffeinate");
        assert_eq!(run("caffeinate", &["--", "ls"]).1, "caffeinate -- ls");
        assert_eq!(
            run("caffeinate", &["-i", "sleep", "1"]).1,
            "caffeinate -i sleep 1"
        );
        let (code, _, err) = run(
            "xcodebuild",
            &["test", "-only-testing:AppUITests/LoginTests"],
        );
        assert_eq!(code, 69);
        assert!(err.contains("UI tests"), "{err}");
        assert_eq!(
            run(
                "xcodebuild",
                &["test", "-skip-testing:AppUITests", "-scheme", "App"]
            )
            .1,
            "xcodebuild test -skip-testing:AppUITests -scheme App"
        );
        assert_eq!(run("xcodebuild", &["-version"]).1, "xcodebuild -version");
    }
}
