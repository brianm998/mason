// SPDX-License-Identifier: GPL-3.0-or-later

//! The coordinator's executor for a node (`docs/multi-machine-nodes-plan.md`, §3.8): the third
//! kind of `Executor`, next to `Local` and `GitHub`. It mirrors [`crate::remote::execute`]:
//! write a record, snapshot what a local run would see, get the code to the node (a git bundle
//! of what the node lacks), start the job, follow it, and bring the result back as the same
//! [`Finished`] a local step host or a GitHub run gives, so that everything after it judges the
//! run exactly as before.
//!
//! A node answering "no room" is not a failure: the next node is tried, and when none has room
//! the run is [`Fail::Environmental`], which the caller sends to the next place (GitHub, or here).

use crate::daemon::{now_ms, Daemon};
use crate::node_client::{block_on, ClientError, NodeClient, Response};
use crate::node_run::{base64_decode, valid_sha, NodeJobId, BASE_FAILED, BASE_NOT_SENT};
use crate::remote::{Fail, Finished, Outcome, RunSpec, StopWhy};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// How long past a run's limit the coordinator waits for the node's own enforcement of it.
const MARGIN_MS: u64 = 120_000;

/// What the coordinator keeps of a run it sent, before any network call: a restart finds the run
/// again by it, and asks the node for the job it already started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub nid: String,
    pub name: String,
    pub job: String,
    pub sha: String,
    pub sent_ms: u64,
    /// The base the job was sent with: `<name>@<sha>`, or [`BASE_NOT_SENT`] when the
    /// coordinator had none. Empty in a record from before the field.
    pub base: String,
}

impl Record {
    fn to_json(&self) -> Value {
        json!({"nid": self.nid, "name": self.name, "job": self.job, "sha": self.sha, "sent_ms": self.sent_ms, "base": self.base})
    }
    fn from_json(v: &Value) -> Option<Record> {
        Some(Record {
            nid: v["nid"].as_str()?.to_string(),
            name: v["name"].as_str()?.to_string(),
            job: v["job"].as_str()?.to_string(),
            sha: v["sha"].as_str()?.to_string(),
            sent_ms: v["sent_ms"].as_u64().unwrap_or(0),
            base: v["base"].as_str().unwrap_or_default().to_string(),
        })
    }
}

pub fn record_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.node"))
}

fn load(path: &Path) -> Option<Record> {
    Record::from_json(&serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?)
}

fn save(path: &Path, r: &Record) {
    let tmp = path.with_extension("node.tmp");
    if std::fs::write(&tmp, r.to_json().to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Where the result of a finished node run is kept until its id is used again.
pub fn result_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.noderesult"))
}

/// Only a develop check's result is kept: its `<id>.check` record says which tree and command
/// the id stands for, so a kept result is only ever reused for those. A test step or landing run
/// reuses ids for runs that must happen again.
fn save_result(dir: &Path, id: &str, nid: &str, f: &Finished) {
    // A script run too (task 4900): it is sent once, so its result must outlive the job.
    if crate::hostedcheck::check_owner(id).is_none() && crate::agentscript::task_of(id).is_none() {
        return;
    }
    let v = json!({
        "nid": nid, "code": f.code, "signal": f.signal, "timed_out": f.timed_out,
        "ran_ms": f.ran_ms, "phase": f.phase, "ran_on": f.ran_on,
    });
    let p = result_path(dir, id);
    let tmp = p.with_extension("noderesult.tmp");
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, p);
    }
}

/// The kept result of a finished run (and the node it ran on), with its output read from the log.
fn load_result(dir: &Path, id: &str) -> Option<(String, Finished)> {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(result_path(dir, id)).ok()?).ok()?;
    Some((
        v["nid"].as_str()?.to_string(),
        Finished {
            code: v["code"].as_i64()? as i32,
            signal: v["signal"].as_i64().unwrap_or(0) as i32,
            output: crate::jobs::read_lossy(&dir.join(format!("{id}.log"))).unwrap_or_default(),
            timed_out: v["timed_out"].as_bool().unwrap_or(false),
            stop: None,
            ran_ms: v["ran_ms"].as_u64(),
            phase: v["phase"].as_str().map(str::to_string),
            run_s: None,
            timeout_min: None,
            platform: Some("macOS".into()),
            ran_on: v["ran_on"].as_str().unwrap_or_default().to_string(),
            parts: vec![],
            missing: vec![],
        },
    ))
}

/// Records being followed by [`follow`] in this process.
fn following() -> &'static Mutex<std::collections::HashSet<PathBuf>> {
    static M: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

struct Following(PathBuf);

impl Drop for Following {
    fn drop(&mut self) {
        following()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Has the job `id` been sent to a node, or its result been kept?
pub fn is_sent(dir: &Path, id: &str) -> bool {
    record_path(dir, id).exists() || result_path(dir, id).exists()
}

/// Is `job` the check `id` itself, or one of the jobs it was split into (`<id>-j<n>`, #1252)?
fn job_of(job: &str, id: &str) -> bool {
    job == id
        || job
            .strip_prefix(id)
            .and_then(|r| r.strip_prefix("-j"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The check a job belongs to: the id without a split job's `-j<n>`.
fn check_of(job: &str) -> &str {
    match job.rsplit_once("-j") {
        Some((head, _)) if job_of(job, head) => head,
        _ => job,
    }
}

/// The jobs of check `id` that have a file with extension `ext` in `dir`, in order.
fn jobs_with(dir: &Path, id: &str, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let name = f.file_name().into_string().ok()?;
            let job = name.strip_suffix(ext)?.strip_suffix('.')?;
            job_of(job, id).then(|| job.to_string())
        })
        .collect();
    v.sort();
    v
}

/// The node a replayed call attaches to before any placement is asked: the one a finished job's
/// kept result names, or the one an in-flight record names while that node is still paired.
pub fn recorded_node(d: &Arc<Daemon>, dir: &Path, id: &str) -> Option<String> {
    in_flight_node(d, dir, id).or_else(|| {
        jobs_with(dir, id, "noderesult")
            .iter()
            .find_map(|j| load_result(dir, j).map(|(nid, _)| nid))
    })
}

/// The paired node that has a job of check `id` that is not collected yet.
pub fn in_flight_node(d: &Arc<Daemon>, dir: &Path, id: &str) -> Option<String> {
    jobs_with(dir, id, "node").iter().find_map(|j| {
        let r = load(&record_path(dir, j))?;
        d.nodes.client_for(d, &r.nid).map(|_| r.nid)
    })
}

/// Forget the kept results of check `id`: its number is being used for a new run.
pub fn clear_results(dir: &Path, id: &str) {
    for job in jobs_with(dir, id, "noderesult") {
        let _ = std::fs::remove_file(result_path(dir, &job));
        if job != id {
            let _ = std::fs::remove_file(dir.join(format!("{job}.log")));
        }
    }
}

/// Cancel whatever jobs of check `id` are still recorded and forget their records: the check went
/// elsewhere, or a newer one replaced it, and nobody will collect them.
pub fn drop_jobs(d: &Arc<Daemon>, dir: &Path, id: &str) {
    for job in jobs_with(dir, id, "node") {
        let path = record_path(dir, &job);
        let jid = NodeJobId::for_run(&job);
        if let Some((_, client, _)) = load(&path).and_then(|r| d.nodes.client_for(d, &r.nid)) {
            let _ = block_on(client.request("DELETE", &jid.path(""), None));
            let _ = block_on(client.request("POST", &jid.path("/ack"), None));
        }
        let _ = std::fs::remove_file(path);
    }
}

/// After a restart: ask the node after every develop check's job that no call is following, so
/// its lease is renewed while the replayed call is still on earlier checks. A job nobody can
/// collect (its task's run is over, or its check was superseded or answered) is cancelled on the
/// node and its record removed. Called from the daemon's start on, well inside the lease; one
/// pass at a time, off the caller's thread.
pub fn keep_alive(d: &Arc<Daemon>) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let d = d.clone();
    std::thread::spawn(move || {
        if let Ok(w) = d.world() {
            keep_alive_pass(&d, &|task, run| {
                let task = mason_core::TaskId(task);
                w.tasks.contains_key(&task) && w.open_run(task) != Some(mason_core::StepRunId(run))
            });
        }
        BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// One pass of [`keep_alive`]; `over` says whether a task's run is over.
pub fn keep_alive_pass(d: &Arc<Daemon>, over: &dyn Fn(u64, u64) -> bool) {
    let Ok(tasks) = std::fs::read_dir(d.cfg.data_dir.join("t")) else {
        return;
    };
    for t in tasks.flatten() {
        let dir = t.path();
        crate::agentscript::reap_here(d, &dir, over);
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".node"))
                .map(str::to_string)
            else {
                continue;
            };
            let Some((task, run)) =
                crate::hostedcheck::check_owner(&id).or_else(|| crate::agentscript::owner(d, &id))
            else {
                continue;
            };
            if following()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&path)
            {
                continue;
            }
            let Some(rec) = load(&path) else { continue };
            let Some((_, client, _)) = d.nodes.client_for(d, &rec.nid) else {
                continue;
            };
            let jid = NodeJobId::for_run(&id);
            let check = dir.join(format!("{}.check", check_of(&id)));
            let ended = mason_step_host::registry::read_kv(&check)
                .is_ok_and(|kv| kv.get("delivered").map(String::as_str) == Some("1"));
            if ended || over(task, run) {
                let _ = block_on(client.request("DELETE", &jid.path(""), None));
                let _ = block_on(client.request("POST", &jid.path("/ack"), None));
                let _ = std::fs::remove_file(&path);
                tracing::info!(run = %id, "cancelled a node job nobody can collect");
            } else {
                // The answer is not used: asking is what renews the lease.
                let _ = block_on(client.request("GET", &jid.path(""), None));
            }
        }
    }
}

/// The text a finished run carries: "ran on node studio (arm64), 3 min".
pub fn ran_on(name: &str, arch: &str, secs: u64) -> String {
    let took = if secs < 90 {
        format!("{secs} s")
    } else {
        format!("{} min", secs.div_ceil(60))
    };
    let arch = if arch.is_empty() {
        String::new()
    } else {
        format!(" ({arch})")
    };
    format!("ran on node {name}{arch}, {took}")
}

/// The node's name in the text [`ran_on`] makes; `None` for any other text.
pub fn node_in(ran_on: &str) -> Option<&str> {
    let rest = ran_on.strip_prefix("ran on node ")?;
    let (at, _took) = rest.rsplit_once(", ")?;
    Some(at.split_once(" (").map_or(at, |(name, _)| name))
}

/// What a failure of a job's `origin/<base>` says, wherever it is reported. It is how such a
/// failure is told from other ones ([`is_base_failure`]).
const NOT_SET: &str = " not set on node ";

/// Is `why` a node without the job's base: node git state, which no change to the task's code
/// can fix?
pub fn is_base_failure(why: &str) -> bool {
    why.contains(NOT_SET)
}

/// Is `why` a node refusing the start request itself (`StartReq::parse`: a bad `id`, `project`
/// or `sha`)? Asking again, here or on GitHub, gets the same answer: waiting for a place and
/// dispatching to GitHub again only ping-pongs the run (the `~ledger` loop of 2026-12-16).
pub fn is_start_refusal(why: &str) -> bool {
    why.contains("would not start the job: `")
}

/// What a job's record keeps of the base it is sent with.
fn base_record(base: Option<&(String, String)>) -> String {
    base.map_or_else(
        || BASE_NOT_SENT.to_string(),
        |(name, tip)| format!("{name}@{tip}"),
    )
}

/// The failure a job's base makes, from `sent` (the record's) and `state` (the job's status on
/// the node: `set ...`, `failed: ...`, `not sent`, or empty while unknown and from a node on an
/// older runtime). `None`: nothing is known to be wrong. Pure.
fn base_failure(
    node: &str,
    project: &str,
    base_ref: &str,
    sent: &str,
    state: &str,
) -> Option<String> {
    let why = if sent == BASE_NOT_SENT {
        format!("not sent: the coordinator cannot resolve {base_ref}")
    } else if state == BASE_NOT_SENT || state.starts_with(BASE_FAILED) {
        state.to_string()
    } else {
        return None;
    };
    let name = sent
        .split_once('@')
        .map(|(n, _)| format!("origin/{n}"))
        .unwrap_or_else(|| base_ref.to_string());
    Some(format!(
        "{name}{NOT_SET}{node} (base: {why}). This is a node failure, not the task's: node git \
         state is MASON's job, so do not fetch or ask for a fetch by hand; the owner runs \
         `mason node sync {node} --project {project}`"
    ))
}

/// What a finished run's text says of its base, after [`ran_on`].
fn base_note(state: &str) -> String {
    match state.split_once('@') {
        _ if state.is_empty() => "base: not reported (older node runtime)".into(),
        Some((head, sha)) if state.starts_with("set ") => {
            format!("base: {head}@{}", &sha[..sha.len().min(10)])
        }
        _ => format!("base: {state}"),
    }
}

/// A path from the node that is safe to write under a worktree: plain components only, nothing
/// absolute and no `..`.
pub fn plain_relative(p: &str) -> Option<PathBuf> {
    let path = PathBuf::from(p);
    (!p.is_empty()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))))
    .then_some(path)
}

/// Does the relative path `rel` fall under one of the whitespace-separated globs of a job's
/// declared results file: matching one, or lying under a directory one names?
fn declared_result(results_file: &str, rel: &Path) -> bool {
    let Some(rel) = rel.to_str() else {
        return false;
    };
    let parts: Vec<&str> = rel.split('/').collect();
    results_file.split_whitespace().any(|g| {
        let g = g.trim_start_matches("./").trim_end_matches('/');
        !g.is_empty() && (1..=parts.len()).any(|n| crate::protect::glob(g, &parts[..n].join("/")))
    })
}

/// Check every existing component, including the file itself, before writing.
fn write_result(root: &Path, path: &Path, bytes: &[u8]) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.is_symlink() => return false,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return false,
        }
    }
    path.parent().is_some_and(|parent| {
        std::fs::create_dir_all(parent).is_ok() && std::fs::write(path, bytes).is_ok()
    })
}

/// Declared results go to the checkout. Marker copies go beside the run log and only
/// successful copies are used to rewrite the log.
pub fn write_results(
    cwd: &Path,
    results_file: Option<&str>,
    answer: &Value,
    log: &Path,
    log_text: &str,
    node: &str,
) -> Vec<(String, PathBuf)> {
    use crate::node_marked;
    let seen = node_marked::marker_paths(log_text);
    let marked: Vec<_> = answer["marked"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let from = m["from"].as_str()?;
            seen.contains(&from)
                .then_some((from, plain_relative(m["path"].as_str()?)?))
        })
        .take(node_marked::MAX_FILES)
        .collect();
    let mut moved: Vec<(String, PathBuf)> = Vec::new();
    let mut warned = false;
    for f in answer["results"].as_array().into_iter().flatten() {
        let path = f["path"].as_str().unwrap_or_default();
        let written = plain_relative(path).is_some_and(|rel| {
            let Some(bytes) = f["b64"].as_str().and_then(base64_decode) else {
                return false;
            };
            let mut ok = results_file.is_some_and(|g| declared_result(g, &rel))
                && write_result(cwd, &cwd.join(&rel), &bytes);
            if bytes.len() as u64 <= node_marked::MAX_BYTES {
                for (i, (from, payload)) in marked.iter().enumerate() {
                    if *payload != rel || moved.iter().any(|(src, _)| src == *from) {
                        continue;
                    }
                    let dest = node_marked::destination(log, i);
                    if log
                        .parent()
                        .is_some_and(|root| write_result(root, &dest, &bytes))
                    {
                        moved.push((from.to_string(), dest));
                        ok = true;
                    }
                }
            }
            ok
        });
        if !written && !warned {
            tracing::warn!(node, ?path, "refused node result or could not write it");
            warned = true;
        }
    }
    moved
}

fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = mason_landing::git::command_in(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

fn git_text(cwd: &Path, args: &[&str]) -> Option<String> {
    git(cwd, args)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// A ref the bundle is made from, deleted again when this goes out of scope.
struct TempRef<'a> {
    cwd: &'a Path,
    name: String,
}

/// The `POST /node/jobs` body for `spec`, its job id a [`NodeJobId`].
fn start_body(
    id: &NodeJobId,
    project: &str,
    limit_s: u64,
    sha: &str,
    run: &Value,
    lease_s: u64,
    base: Option<&(String, String)>,
) -> Value {
    let mut body = json!({
        "id": id.as_str(), "project": project, "sha": sha, "run": run,
        "limit_s": limit_s, "lease_s": lease_s,
    });
    // Additive: a node that does not know `base` ignores it.
    if let Some((name, tip)) = base {
        body["base"] = json!({"name": name, "sha": tip});
    }
    body
}

impl<'a> TempRef<'a> {
    fn new(cwd: &'a Path, id: &NodeJobId, sha: &str) -> Result<TempRef<'a>, String> {
        let name = format!("refs/mason/node/{}", id.ref_component());
        git(cwd, &["update-ref", &name, sha])?;
        Ok(TempRef { cwd, name })
    }
}

impl Drop for TempRef<'_> {
    fn drop(&mut self) {
        let _ = git(self.cwd, &["update-ref", "-d", &self.name]);
    }
}

/// The commits the snapshot builds on that a node might already have, nearest first: the
/// snapshot's parent (the worktree's `HEAD`), where it left the base branch, and the base tip.
fn base_candidates(cwd: &Path, sha: &str, base_ref: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    let mut add = |s: Option<String>| {
        if let Some(s) = s.filter(|s| valid_sha(s)) {
            if !v.contains(&s) {
                v.push(s);
            }
        }
    };
    add(git_text(cwd, &["rev-parse", &format!("{sha}^")]));
    add(git_text(cwd, &["merge-base", base_ref, sha]));
    add(git_text(cwd, &["rev-parse", base_ref]));
    v
}

/// The base branch as a job's checkout should see it: `(name, tip)`, `("develop", sha)` for
/// `origin/develop`. A base that is a local branch (the project has no remote) is that name. `None`
/// when the base does not resolve, and the job then runs as it did before this was sent.
fn base_info(cwd: &Path, base_ref: &str) -> Option<(String, String)> {
    let tip = git_text(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{base_ref}^{{commit}}"),
        ],
    )
    .filter(|s| valid_sha(s))?;
    let remote_tracking = git(
        cwd,
        &[
            "show-ref",
            "--verify",
            "-q",
            &format!("refs/remotes/{base_ref}"),
        ],
    )
    .is_ok();
    let name = if remote_tracking {
        base_ref.split_once('/')?.1
    } else {
        base_ref.strip_prefix("refs/heads/").unwrap_or(base_ref)
    };
    (!name.is_empty() && name.len() <= 200).then(|| (name.to_string(), tip))
}

/// How long one request of a sync may take: a bundle of a project's whole history.
pub(crate) const SYNC_TIMEOUT: Duration = Duration::from_secs(600);

/// What [`sync_base`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Synced {
    /// The base's name and the tip that was sent.
    pub name: String,
    pub tip: String,
    /// Where `origin/<name>` is in the node's mirror afterwards.
    pub sha: String,
    /// The mirror's path on the node.
    pub path: String,
}

/// `mason node sync`: send the node a full bundle of the base's tip in `repo`, then have it set
/// `origin/<name>` in the project's mirror, and give back what it says. Blocks.
pub fn sync_base(
    client: &NodeClient,
    node: &str,
    repo: &Path,
    project: &str,
    base_ref: &str,
) -> Result<Synced, String> {
    let (name, tip) = base_info(repo, base_ref)
        .ok_or_else(|| format!("{base_ref} does not resolve in {}", repo.display()))?;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!(
        "sync-{}-{}",
        now_ms(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let tag = TempRef::new(repo, &NodeJobId::for_run(&id), &tip)?;
    // No exclusions: whatever the mirror holds or lost, it has the whole base afterwards.
    let bundle = git(repo, &["bundle", "create", "-", &tag.name])?;
    let said = |r: Response, what: &str| {
        if r.status == 200 {
            Ok(r)
        } else if r.status == 404 {
            Err(format!(
                "node {node} cannot {what}: its runtime is older than this coordinator's (`mason node update {node}`)"
            ))
        } else {
            Err(format!("node {node} did not {what}: {}", r.error_text()))
        }
    };
    let r = answered(block_on(client.send(
        "PUT",
        &format!("/node/mirror/{project}"),
        Some("application/octet-stream"),
        bundle,
    )))?;
    said(r, "take the bundle")?;
    let r = answered(block_on(client.request(
        "POST",
        &format!("/node/mirror/{project}/base"),
        Some(&json!({"name": name, "sha": tip})),
    )))?;
    let v = said(r, &format!("set origin/{name}"))?.json();
    let sha = v["sha"]
        .as_str()
        .filter(|s| valid_sha(s))
        .ok_or_else(|| format!("node {node} did not say where origin/{name} is"))?;
    Ok(Synced {
        sha: sha.to_string(),
        path: v["path"].as_str().unwrap_or_default().to_string(),
        name,
        tip,
    })
}

/// What the node answered to a start: it has the job, no room, or lacks the commit.
pub(crate) enum Started {
    Yes,
    NoRoom(String),
    Lacks,
}

pub(crate) struct Candidate {
    pub(crate) nid: String,
    pub(crate) name: String,
    pub(crate) client: NodeClient,
    pub(crate) lease_s: u64,
}

fn candidates(d: &Arc<Daemon>, want: Option<&str>, spec: &RunSpec) -> Vec<Candidate> {
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let Ok(identity) = crate::lan::load_or_create_identity(&d.cfg.data_dir) else {
        return vec![];
    };
    let needs = crate::nodes::needs_of(d, &spec.project, &spec.suite);
    let mut rows = d
        .nodes
        .usable(&cfg, &spec.project, &spec.suite, &spec.command, &needs);
    // Never a node of another OS than the suite's `runs_on`: its result would be thrown away.
    let runs_on = crate::nodes::runs_on_of(d, &spec.project, &spec.suite);
    rows.retain(|r| crate::nodes::os_matches(&r.3, runs_on.as_deref()));
    // A run bound to one node goes there or nowhere (s1468).
    let want = match want.and_then(crate::place::only_for) {
        Some(nid) => {
            rows.retain(|r| r.0.nid == nid);
            Some(nid)
        }
        None => want,
    };
    // The node the placement chose first, then the rest as they were ranked.
    if let Some(w) = want {
        if let Some(i) = rows.iter().position(|r| r.0.nid == w) {
            let first = rows.remove(i);
            rows.insert(0, first);
        }
    }
    rows.into_iter()
        .filter_map(|(row, host, port, _status)| {
            let client = NodeClient::new(identity.clone(), &host, port, &row.fingerprint).ok()?;
            Some(Candidate {
                lease_s: cfg.settings_for(&row.name).lease_s,
                nid: row.nid,
                name: row.name,
                client: client.with_timeout(Duration::from_secs(60)),
            })
        })
        .collect()
}

fn answered(r: Result<Response, ClientError>) -> Result<Response, String> {
    r.map_err(|e| e.to_string())
}

/// What sending a snapshot and starting a job asks of a node. [`Candidate`] is the real one;
/// tests stand in for it with a fake node.
pub(crate) trait SnapshotNode {
    fn node_name(&self) -> &str;
    /// Which of `cands` the node's mirror of `project` has.
    fn has(&self, project: &str, cands: &[String]) -> Result<Vec<String>, String>;
    /// Put `bundle` into the node's mirror of `project`.
    fn put_bundle(&self, project: &str, bundle: Vec<u8>) -> Result<(), String>;
    /// Ask the node to start the job `body` describes.
    fn start(&self, body: &Value) -> Result<Started, String>;
}

impl SnapshotNode for Candidate {
    fn node_name(&self) -> &str {
        &self.name
    }

    fn has(&self, project: &str, cands: &[String]) -> Result<Vec<String>, String> {
        let q: String = cands.iter().map(|s| format!("c={s}&")).collect();
        let r = answered(block_on(self.client.request(
            "GET",
            &format!("/node/mirror/{project}/has?{}", q.trim_end_matches('&')),
            None,
        )))?;
        if r.status != 200 {
            return Ok(vec![]);
        }
        Ok(r.json()["has"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    fn put_bundle(&self, project: &str, bundle: Vec<u8>) -> Result<(), String> {
        let r = answered(block_on(self.client.send(
            "PUT",
            &format!("/node/mirror/{project}"),
            Some("application/octet-stream"),
            bundle,
        )))?;
        if r.status == 200 {
            return Ok(());
        }
        Err(format!(
            "node {} refused the bundle: {}",
            self.name,
            r.error_text()
        ))
    }

    fn start(&self, body: &Value) -> Result<Started, String> {
        start_job(self, body)
    }
}

/// Send the node what it lacks of the snapshot, as a bundle of the commits it has none of.
#[allow(clippy::too_many_arguments)]
pub(crate) fn send_snapshot(
    c: &Candidate,
    cwd: &Path,
    project: &str,
    id: &NodeJobId,
    sha: &str,
    base_ref: &str,
    base: Option<&(String, String)>,
    full: bool,
) -> Result<(), String> {
    send_snapshot_to(c, cwd, project, id, sha, base_ref, base, full)
}

/// [`send_snapshot`] to any [`SnapshotNode`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn send_snapshot_to(
    c: &dyn SnapshotNode,
    cwd: &Path,
    project: &str,
    id: &NodeJobId,
    sha: &str,
    base_ref: &str,
    base: Option<&(String, String)>,
    full: bool,
) -> Result<(), String> {
    let mut have: Vec<String> = vec![];
    if !full {
        let cands = base_candidates(cwd, sha, base_ref);
        if !cands.is_empty() {
            have = c.has(project, &cands)?;
        }
    }
    // The base tip goes as a ref of its own when the node lacks it: it need not be an ancestor of
    // the snapshot (a branch that is behind, or a base that moved on), so the snapshot's ref does
    // not carry it. One the node has is excluded, and git would drop its ref with a warning.
    let send_base = match base {
        Some((_, tip)) if !have.contains(tip) && tip != sha => Some(tip.as_str()),
        _ => None,
    };
    // A node that has the snapshot itself and needs no base is sent nothing: the bundle would be
    // `<snapshot> ^<snapshot>`, which git refuses as empty (s2230). A node whose mirror has lost it
    // after all answers the job with `Lacks`, and the caller sends a full bundle.
    if send_base.is_none() && have.iter().any(|h| h == sha) {
        return Ok(());
    }
    let tag = TempRef::new(cwd, id, sha)?;
    let base_tag = match send_base {
        Some(tip) => Some(TempRef::new(
            cwd,
            &NodeJobId::for_run(&format!("{id}-base")),
            tip,
        )?),
        None => None,
    };
    let excludes: Vec<String> = have.iter().map(|h| format!("^{h}")).collect();
    let mut args: Vec<&str> = vec!["bundle", "create", "-", &tag.name];
    if let Some(b) = &base_tag {
        args.push(&b.name);
    }
    args.extend(excludes.iter().map(String::as_str));
    let bundle = git(cwd, &args)?;
    c.put_bundle(project, bundle)
}

pub(crate) fn start_job(c: &Candidate, body: &Value) -> Result<Started, String> {
    let r = answered(block_on(c.client.request("POST", "/node/jobs", Some(body))))?;
    match r.status {
        200 | 201 => Ok(Started::Yes),
        409 => Ok(Started::NoRoom(r.error_text())),
        412 => Ok(Started::Lacks),
        _ => Err(format!(
            "node {} would not start the job: {}",
            c.name,
            r.error_text()
        )),
    }
}

/// How [`start`]'s answer begins when nothing took the job and a node was merely full.
/// It starts "no node had room", which a split run (#1252) also reads.
const FULL: &str = "no node had room, a node is full";

/// How [`start`]'s answer begins when no node would be asked: none is accepting by its last poll,
/// and none of those is full. What each node's view says follows.
pub(crate) const NOT_TAKING: &str = "no node is taking work";

/// Did [`start`] give up because a node was full? Such a run waits for a slot: it is not one of
/// the failures [`MAX_ENV_FAILS`] counts. Pure.
fn is_full(why: &str) -> bool {
    why.starts_with(FULL)
}

/// Is a node that `tried` leaves out full by its last poll? A full node does not accept, so
/// [`candidates`] has none of it: beside a broken node, or alone, it is still one to wait for.
fn full_unasked(d: &Arc<Daemon>, want: Option<&str>, spec: &RunSpec, tried: &[Candidate]) -> bool {
    let (enabled, allowed, nodes) =
        crate::nodes::candidates_for(d, &spec.project, &spec.suite, &spec.command);
    let only = want.and_then(crate::place::only_for);
    enabled
        && allowed
        && nodes.iter().any(|n| {
            n.usable
                && n.covers
                && n.free == 0
                && only.is_none_or(|o| o == n.nid)
                && tried.iter().all(|c| c.nid != n.nid)
        })
}

/// Jobs being sent or synced to a node, which the node does not list yet: data dir, node, job.
type InSend = std::collections::BTreeMap<u64, (PathBuf, String, String)>;
static SENDING: Mutex<InSend> = Mutex::new(InSend::new());
static SEND_NO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// While it lives, job `job` counts as on node `nid` ([`sending_to`]).
pub struct Sending(u64);

impl Drop for Sending {
    fn drop(&mut self) {
        SENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Note that `job` is being sent to node `nid`, until the guard drops (#3887).
pub fn sending(d: &Daemon, nid: &str, job: &str) -> Sending {
    let n = SEND_NO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    SENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(
        n,
        (d.cfg.data_dir.clone(), nid.to_string(), job.to_string()),
    );
    Sending(n)
}

/// The jobs of this daemon being sent to node `nid` now.
pub fn sending_to(d: &Daemon, nid: &str) -> Vec<String> {
    SENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|(dir, n, _)| *dir == d.cfg.data_dir && n == nid)
        .map(|(_, _, job)| job.clone())
        .collect()
}

/// Send `spec` to a node and have the job started there, leaving the record that a restart finds
/// it by. `want`: the node the placement chose (tried first). `cwd`: the worktree the command
/// would run in, which a snapshot is taken of. A node with no room is not a failure: the next is
/// tried, and when none takes the job the run is [`Fail::Environmental`]; [`is_full`] says whether
/// a node was merely full.
pub fn start(
    d: &Arc<Daemon>,
    want: Option<&str>,
    spec: &RunSpec,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
) -> Result<Record, Fail> {
    allowed_on_a_node(d, want, spec)?;
    let _ = std::fs::create_dir_all(dir);
    let rec_path = record_path(dir, &spec.id);
    let jid = NodeJobId::for_run(&spec.id);
    let cands = candidates(d, want, spec);
    if cands.is_empty() {
        if full_unasked(d, want, spec, &cands) {
            return Err(Fail::Environmental(format!(
                "{FULL}: every job slot is in use"
            )));
        }
        let states = crate::nodes::view_states(d, want.and_then(crate::place::only_for));
        return Err(Fail::Environmental(match states.as_str() {
            "" => NOT_TAKING.into(),
            s => format!("{NOT_TAKING} ({s})"),
        }));
    }
    let _sending: Vec<Sending> = cands.iter().map(|c| sending(d, &c.nid, &spec.id)).collect();
    let sha = crate::remote::snapshot_gated(
        cwd,
        base_ref,
        None,
        &Default::default(),
        &crate::gates::globs_of(&spec.env),
        &crate::remote::run_json(spec),
        &format!("mason run {} ({})", spec.id, spec.suite),
    )
    .map_err(|e| Fail::Error(format!("cannot snapshot the worktree: {e}")))?;
    let run: Value = serde_json::from_str(&crate::remote::run_json(spec)).unwrap_or(Value::Null);
    let base = base_info(cwd, base_ref);
    if base.is_none() {
        tracing::warn!(run = %spec.id, project = %spec.project, "base not sent: {base_ref} does not resolve here");
    }
    let mut why: Vec<String> = vec![];
    let mut full_seen = false;
    // A new job's output is fetched from the log's length: one an earlier run left under this
    // id goes first, before any record a restart could follow it by.
    match std::fs::remove_file(dir.join(format!("{}.log", spec.id))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(Fail::Error(format!(
                "cannot remove an earlier run's log: {e}"
            )))
        }
        _ => {}
    }
    'nodes: for c in &cands {
        // The record first: a daemon that dies from here on finds the run.
        let rec = Record {
            nid: c.nid.clone(),
            name: c.name.clone(),
            job: spec.id.clone(),
            sha: sha.clone(),
            sent_ms: now_ms(),
            base: base_record(base.as_ref()),
        };
        save(&rec_path, &rec);
        let body = start_body(
            &jid,
            &spec.project,
            spec.limit.as_secs(),
            &sha,
            &run,
            c.lease_s,
            base.as_ref(),
        );
        let mut full = false;
        for attempt in 0..2 {
            if let Err(e) = send_snapshot(
                c,
                cwd,
                &spec.project,
                &jid,
                &sha,
                base_ref,
                base.as_ref(),
                full,
            ) {
                why.push(e);
                continue 'nodes;
            }
            match start_job(c, &body) {
                Ok(Started::Yes) => return Ok(rec),
                Ok(Started::NoRoom(w)) => {
                    why.push(format!("node {}: {w}", c.name));
                    full_seen = true;
                    continue 'nodes;
                }
                // The mirror lacks the commit after all: once more with the whole history.
                Ok(Started::Lacks) if attempt == 0 => full = true,
                Ok(Started::Lacks) => {
                    why.push(format!(
                        "node {} still lacks the commit after a full bundle",
                        c.name
                    ));
                    continue 'nodes;
                }
                Err(e) => {
                    why.push(e);
                    continue 'nodes;
                }
            }
        }
    }
    let _ = std::fs::remove_file(&rec_path);
    let head = if full_seen || full_unasked(d, want, spec, &cands) {
        FULL
    } else {
        "no node had room"
    };
    Err(Fail::Environmental(format!("{head}: {}", why.join("; "))))
}

/// The last guard for a `github_only` suite (#3737): no node is sent it, whatever placed it.
/// The refusal is never a verdict and never a fallback to this machine. A run that waits for the
/// owner's approval of the workflow edit is refused as [`crate::remote::approval_err`], which the
/// suite loop waits on (#4255); any other is an outage.
pub fn allowed_on_a_node(d: &Daemon, want: Option<&str>, spec: &RunSpec) -> Result<(), Fail> {
    let github_only = d.project_id_by_name(&spec.project).is_some_and(|p| {
        d.current_def(p)
            .testing
            .suite(&spec.suite)
            .is_some_and(|s| s.github_only)
    });
    let approval = want.and_then(crate::place::wait_for) == Some(crate::place::AWAITS_APPROVAL);
    if !github_only && !approval {
        return Ok(());
    }
    let waits = crate::place::waits_for_workflow_approval(crate::nodewait::task_of_run(&spec.id));
    let why = if !github_only {
        format!("no node can run `{}`, and it {waits}", spec.suite)
    } else {
        let why = format!(
            "`{}` runs only on GitHub (github_only), so no node is sent it",
            spec.suite
        );
        if approval {
            format!("{why}; it {waits}")
        } else {
            why
        }
    };
    Err(Fail::Error(if approval {
        crate::remote::approval_err(&why)
    } else {
        crate::remote::env_err(&why)
    }))
}

/// Run `spec` on a node and give back its result: [`start`] it (or, after a restart, attach to
/// the job its record names), then [`follow`] it. `live` is told each piece of output as it
/// arrives.
///
/// `want` marked by [`crate::place::wait_nid`] is a run that must not come back to this machine
/// (a nodes-only project in `remote` mode, #1150): no node having room, or the node giving it up,
/// is waited out and tried again, for as long as `stop` does not end it. Such a call never
/// returns [`Fail::Environmental`]. A node that cannot give the job its base is not waited for:
/// that is told at once, as a [`Fail::Error`] made by [`crate::remote::env_err`], so the caller
/// shows it as an outside failure and tries again later.
#[allow(clippy::too_many_arguments)]
pub fn execute(
    d: &Arc<Daemon>,
    want: Option<&str>,
    spec: &RunSpec,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    live: &mut dyn FnMut(u64, &[u8]),
) -> Result<Outcome, Fail> {
    allowed_on_a_node(d, want, spec)?;
    let _run = crate::nodewait::register(&spec.id, &spec.project, &spec.suite, now_ms());
    let Some(chosen) = want.and_then(crate::place::wait_for) else {
        return attempt(d, want, spec, cwd, base_ref, dir, stop, live);
    };
    // Bound to one node (the base check of a red found there): each try names it again.
    let only = crate::place::only_for(chosen).is_some();
    // The run holds the broker's unit of the node `nodewait::pick` names (when any could take
    // it), so that is the node it goes to first.
    let chosen = if chosen.is_empty() {
        crate::nodewait::pick_for(d, &spec.project, &spec.suite, &spec.command).unwrap_or_default()
    } else {
        chosen.to_string()
    };
    let step = poll_interval();
    let chosen_node = chosen.as_str();
    let mut chosen = Some(chosen_node);
    let mut failed = 0u32;
    let mut said = false;
    // A cell: a try ends the wait as soon as a node has the job.
    let waiting = std::cell::RefCell::new(Waiting::new(d, &spec.id, &spec.suite));
    // Refusals of a full node, which only slow the tries down.
    let mut fulls = 0u32;
    // How long to leave the nodes alone after an attempt that gave nothing.
    let mut rest = Duration::ZERO;
    let mut since = std::time::Instant::now();
    // When the first of the failures in a row happened.
    let mut first_failed: Option<std::time::Instant> = None;
    loop {
        if let Some(why) = stop() {
            return Ok(Outcome::Stopped(why));
        }
        if d.is_shutting_down() {
            return Ok(Outcome::Stopped(StopWhy::Gone));
        }
        if !is_sent(dir, &spec.id) {
            if let Some(why) = retries_over(failed, first_failed.map(|t| t.elapsed())) {
                tracing::warn!(run = %spec.id, project = %spec.project, "giving up on the nodes: {why}");
                return Err(Fail::Error(crate::remote::env_err(&format!(
                    "no result (infrastructure): {why}"
                ))));
            }
        }
        // A job already sent is attached to whatever room the nodes say they have: it is the
        // one taking it up.
        let sent = is_sent(dir, &spec.id);
        let room = match crate::place::only_for(chosen_node) {
            _ if sent => None,
            Some(nid) => no_room_on(d, spec, nid),
            None => no_room(d, spec),
        };
        if sent || (since.elapsed() >= rest && room.is_none()) {
            let want = if only {
                Some(chosen_node)
            } else {
                chosen.take()
            };
            let started = || waiting.borrow_mut().end();
            match attempt_noting(d, want, spec, cwd, base_ref, dir, stop, live, &started) {
                Err(Fail::Environmental(why)) if is_base_failure(&why) => {
                    tracing::warn!(run = %spec.id, "{why}");
                    return Err(Fail::Error(crate::remote::env_err(&why)));
                }
                // The poll said a slot was free and another run had it first: a wait.
                Err(Fail::Environmental(why)) if is_full(&why) => {
                    if !said {
                        said = true;
                        tracing::info!(run = %spec.id, project = %spec.project, "waiting for a node: {why}");
                    }
                    waiting.borrow_mut().start(&crate::nodewait::Why::Full);
                    // Doubling, up to 16 polls: a freed slot is not left idle for long.
                    rest = step * (1u32 << fulls.min(4));
                    fulls = fulls.saturating_add(1);
                    since = std::time::Instant::now();
                }
                Err(Fail::Environmental(why)) => {
                    waiting.borrow_mut().end();
                    tracing::warn!(run = %spec.id, "{why}; waiting for a node (this project has no GitHub setup)");
                    // Doubling, up to 64 polls.
                    rest = step * (1u32 << failed.min(6));
                    failed += 1;
                    first_failed.get_or_insert_with(std::time::Instant::now);
                    since = std::time::Instant::now();
                }
                other => return other,
            }
        } else {
            // Nothing is running: say so on the task, with why, as every other wait does.
            // Resting after a node gave the job back reads as a full node: it had no room.
            let why = room.unwrap_or(crate::nodewait::Why::Full);
            if !said {
                said = true;
                tracing::info!(run = %spec.id, project = %spec.project, "waiting for a node: {}", why.text());
            }
            waiting.borrow_mut().start(&why);
        }
        std::thread::sleep(step);
    }
}

/// Environmental failures in a row after which [`execute`] stops trying the nodes.
pub const MAX_ENV_FAILS: u32 = 8;

/// Whether [`execute`] has tried enough: `failed` environmental failures in a row, the first one
/// `since_first` ago. Says why, when it has. Pure.
pub fn retries_over(failed: u32, since_first: Option<Duration>) -> Option<String> {
    if failed >= MAX_ENV_FAILS {
        return Some(format!("{failed} attempts in a row failed on the nodes"));
    }
    let waited = since_first?;
    if crate::hostedcheck::no_runner_wait_over(waited) {
        return Some(format!("no node gave a result in {} s", waited.as_secs()));
    }
    None
}

/// The wait this run has put on its task while it waits in [`execute`] with no unit in the
/// broker's line: the same `WaitStarted` and `WaitEnded` every other wait emits, so the task
/// reads as waiting and not running. Ends with the run, whichever way it ends.
struct Waiting<'a> {
    d: &'a Arc<Daemon>,
    id: String,
    task: Option<mason_core::TaskId>,
    suite: String,
    on: Option<crate::stepwait::Waiting>,
    /// What the check's watchdog is told (#4812).
    seen: Option<crate::checktrace::Guard>,
}

impl<'a> Waiting<'a> {
    fn new(d: &'a Arc<Daemon>, id: &str, suite: &str) -> Self {
        Waiting {
            d,
            id: id.to_string(),
            task: crate::nodewait::task_of_run(id).map(mason_core::TaskId),
            suite: suite.to_string(),
            on: None,
            seen: None,
        }
    }

    fn start(&mut self, why: &crate::nodewait::Why) {
        if self.seen.is_none() {
            self.seen = self.task.map(|t| self.d.check_trace.wait(t.0, "a node"));
        }
        crate::nodewait::set_waiting(&self.id, Some((why.clone(), now_ms())));
        if self.on.is_some() {
            return;
        }
        if let Some(task) = self.task {
            let now = now_ms();
            let text = crate::nodewait::describe(
                why,
                &crate::nodewait::holders(self.d, now),
                None,
                None,
                now,
            );
            let text = if self
                .id
                .split_once('-')
                .is_some_and(|(_, suffix)| suffix.starts_with("base-"))
            {
                format!("base check waits for a node: {text}")
            } else if crate::place::coordinator_only(self.d) {
                format!(
                    "waiting for a node or GitHub: {}; {text}",
                    crate::place::COORDINATES
                )
            } else {
                text
            };
            if let Some(run) = self.d.world().ok().and_then(|w| w.open_run(task)) {
                let mut wait = crate::stepwait::Waiting::new(self.d, task, run, Some(&self.suite));
                wait.say(text, Some("environment".into()));
                self.on = Some(wait);
            }
        }
    }

    fn end(&mut self) {
        self.seen = None;
        crate::nodewait::set_waiting(&self.id, None);
        // Dropping the wait ends it.
        self.on = None;
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.end();
    }
}

/// Why node `nid` cannot take `spec` now, or `None` when it says it has a job free.
fn no_room_on(d: &Arc<Daemon>, spec: &RunSpec, nid: &str) -> Option<crate::nodewait::Why> {
    let (enabled, allowed, mut cands) =
        crate::nodes::candidates_for(d, &spec.project, &spec.suite, &spec.command);
    cands.retain(|c| c.nid == nid);
    crate::nodewait::diagnose(enabled, allowed, &cands)
}

/// Why no node can take `spec` now, or `None` when one says it has a job free: nodes on and open
/// to the project, a node accepting with the toolchains the run needs and a job free. The
/// broker's own count is not asked: the run holds its unit of the node already, or none could
/// ever take it.
fn no_room(d: &Arc<Daemon>, spec: &RunSpec) -> Option<crate::nodewait::Why> {
    let (enabled, allowed, cands) =
        crate::nodes::candidates_for(d, &spec.project, &spec.suite, &spec.command);
    crate::nodewait::diagnose(enabled, allowed, &cands)
}

pub(crate) fn poll_interval() -> Duration {
    Duration::from_millis(
        std::env::var("MASON_NODE_POLL_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1000),
    )
}

/// One try of [`execute`].
#[allow(clippy::too_many_arguments)]
fn attempt(
    d: &Arc<Daemon>,
    want: Option<&str>,
    spec: &RunSpec,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    live: &mut dyn FnMut(u64, &[u8]),
) -> Result<Outcome, Fail> {
    attempt_noting(d, want, spec, cwd, base_ref, dir, stop, live, &|| {})
}

/// [`attempt`], telling `on_start` once a node has the job (or already had it): a run split into
/// jobs (#1252) waits for room only while one of its own jobs is out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attempt_noting(
    d: &Arc<Daemon>,
    want: Option<&str>,
    spec: &RunSpec,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    live: &mut dyn FnMut(u64, &[u8]),
    on_start: &dyn Fn(),
) -> Result<Outcome, Fail> {
    // A finished run whose result nobody has been given yet (#1244): taken, nothing is sent.
    if let Some((_, f)) = load_result(dir, &spec.id) {
        on_start();
        return Ok(Outcome::Done(f));
    }
    let rec = match load(&record_path(dir, &spec.id)) {
        // The node it names is paired still: ask it for the job it has, taking no new snapshot.
        Some(r) if d.nodes.client_for(d, &r.nid).is_some() => r,
        Some(_) => {
            let _ = std::fs::remove_file(record_path(dir, &spec.id));
            start(d, want, spec, cwd, base_ref, dir)?
        }
        None => start(d, want, spec, cwd, base_ref, dir)?,
    };
    on_start();
    follow(d, &rec, spec, cwd, base_ref, dir, stop, live)
}

/// Extra time, beyond the miss budget, a node gets to answer its first poll.
const NEVER_ANSWERED_SLACK_MS: u64 = 30_000;

/// Tells the "Remote runs" list that a run ended, when it goes out of scope.
struct Ended {
    scope: PathBuf,
    id: String,
    outcome: std::cell::Cell<&'static str>,
}

impl Drop for Ended {
    fn drop(&mut self) {
        crate::remote_runs::finished(&self.scope, &self.id, Some(self.outcome.get()));
    }
}

/// Follow a started job to its end: ask after it (which renews its lease), tail its output, and
/// bring the result back. A node that stops answering for `lost_after_polls` polls in a row is
/// given up on ([`Fail::Environmental`]), and so is one that cancelled the job or could not run it,
/// or whose job did not get its base ([`is_base_failure`]).
#[allow(clippy::too_many_arguments)]
pub fn follow(
    d: &Arc<Daemon>,
    rec: &Record,
    spec: &RunSpec,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    live: &mut dyn FnMut(u64, &[u8]),
) -> Result<Outcome, Fail> {
    let rec_path = record_path(dir, &spec.id);
    // What the node carried when the run began, for the run-time fit (#3144).
    let start_load = crate::placetimes::load_now(d, &rec.nid);
    following()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(rec_path.clone());
    let _following = Following(rec_path.clone());
    let log = dir.join(format!("{}.log", spec.id));
    let poll = poll_interval();
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let Some((row, client, arch)) = d.nodes.client_for(d, &rec.nid) else {
        let _ = std::fs::remove_file(&rec_path);
        return Err(Fail::Environmental(format!(
            "node {} is not paired any more",
            rec.name
        )));
    };
    let name = row.name.clone();
    let id = spec.id.clone();
    // The id the node knows the job by.
    let jid = NodeJobId::for_run(&id);
    // Shown in the monitor's "Remote runs" until it ends, however it ends.
    let hosts = d.cfg.hosts_dir();
    crate::remote_runs::node_started(&hosts, &id, &spec.suite, &name, &rec_path);
    // On the node's list of runs until this returns, so a job it gives back leaves it (#1155).
    let (kind, task) = crate::running::classify(&id);
    let _running = crate::running::start(
        &hosts,
        crate::running::Run {
            id: id.clone(),
            project: spec.project.clone(),
            task,
            kind,
            name: if spec.suite.is_empty() {
                id.clone()
            } else {
                spec.suite.clone()
            },
            host: crate::running::Host::Node(name.clone()),
            since_ms: rec.sent_ms,
            url: String::new(),
        },
    );
    let _ended = Ended {
        scope: hosts,
        id: id.clone(),
        outcome: std::cell::Cell::new("cancelled"),
    };
    let mut off = std::fs::metadata(&log).map_or(0, |m| m.len());
    let mut misses = 0u32;
    let give_up = rec.sent_ms + spec.limit.as_millis() as u64 + MARGIN_MS;
    let lost_after = cfg.lost_after_polls.max(1);
    // A node that has not answered one poll with a 200 within this long is given up on, however
    // slowly its requests fail (#1492).
    let never_answered_by = now_ms()
        .saturating_add(poll.as_millis() as u64 * u64::from(lost_after))
        .saturating_add(NEVER_ANSWERED_SLACK_MS);
    let mut answered_once = false;
    let end = loop {
        if let Some(why) = stop() {
            // The daemon is stopping and the run is to outlive it: a later start attaches.
            if why == StopWhy::Detached {
                _ended.outcome.set("cancelled");
                return Ok(Outcome::Stopped(why));
            }
            let _ = block_on(client.request("DELETE", &jid.path(""), None));
            let _ = std::fs::remove_file(&rec_path);
            return Ok(Outcome::Stopped(why));
        }
        let st = block_on(client.request("GET", &jid.path(""), None));
        match st {
            Ok(r) if r.status == 200 => {
                misses = 0;
                answered_once = true;
                // The node answered: the run is alive, for the views.
                crate::remote_runs::polled(&rec_path, None, now_ms());
                let job = r.json()["job"].clone();
                // The slot that builds a landing batch is its home (#3169).
                if let (Some(b), Some(slot)) = (
                    crate::batch_home::batch_of(&id),
                    job["slot"].as_u64().filter(|s| *s > 0),
                ) {
                    crate::batch_home::record_slot(
                        &d.cfg.data_dir,
                        &spec.project,
                        b,
                        &rec.nid,
                        &name,
                        slot as u32,
                        now_ms(),
                    );
                }
                let base = job["base"].as_str().unwrap_or_default();
                if let Some(why) = base_failure(&name, &spec.project, base_ref, &rec.base, base) {
                    // Cancelled while it runs; a job that has ended is collected away.
                    let _ = block_on(client.request("DELETE", &jid.path(""), None));
                    let _ = block_on(client.request("POST", &jid.path("/ack"), None));
                    let _ = std::fs::remove_file(&rec_path);
                    let _ = std::fs::write(dir.join(format!("{id}.where")), format!("{why}\n"));
                    return Err(Fail::Environmental(why));
                }
                // Tail what arrived, until nothing more does.
                loop {
                    if stop().is_some() || now_ms() > give_up {
                        break;
                    }
                    let l = block_on(client.request(
                        "GET",
                        &jid.path(&format!("/log?from={off}")),
                        None,
                    ));
                    match l {
                        Ok(l) if l.status == 200 && !l.body.is_empty() => {
                            use std::io::Write;
                            if let Ok(mut f) = std::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&log)
                            {
                                let _ = f.write_all(&l.body);
                            }
                            live(off, &l.body);
                            off += l.body.len() as u64;
                        }
                        _ => break,
                    }
                }
                match job["state"].as_str().unwrap_or("running") {
                    "running" => {}
                    other => break (other.to_string(), job),
                }
            }
            Ok(r) if r.status == 404 => {
                let _ = std::fs::remove_file(&rec_path);
                return Err(Fail::Environmental(format!(
                    "node {name} no longer has the job"
                )));
            }
            Ok(r) if r.status == 403 => {
                let _ = std::fs::remove_file(&rec_path);
                return Err(Fail::Environmental(format!(
                    "node {name} no longer trusts this coordinator"
                )));
            }
            other => {
                match &other {
                    Ok(r) => {
                        tracing::warn!(run = %id, node = %name, status = r.status, "node poll was not a 200")
                    }
                    Err(e) => tracing::warn!(run = %id, node = %name, "node poll failed: {e:?}"),
                }
                misses += 1;
                if !answered_once && (misses >= lost_after || now_ms() > never_answered_by) {
                    let _ = block_on(client.request("DELETE", &jid.path(""), None));
                    let _ = std::fs::remove_file(&rec_path);
                    return Err(Fail::Environmental(format!(
                        "node {name} never answered for run {id}"
                    )));
                }
                if misses >= lost_after {
                    let _ = block_on(client.request("DELETE", &jid.path(""), None));
                    let _ = std::fs::remove_file(&rec_path);
                    return Err(Fail::Environmental(format!(
                        "node {name} went away ({misses} polls without an answer)"
                    )));
                }
            }
        }
        if now_ms() > give_up {
            let _ = block_on(client.request("DELETE", &jid.path(""), None));
            let _ = std::fs::remove_file(&rec_path);
            return Err(Fail::Environmental(format!(
                "node {name} did not finish within the limit of {} s",
                spec.limit.as_secs()
            )));
        }
        std::thread::sleep(poll);
    };
    let (state, job) = end;
    if matches!(state.as_str(), "cancelled" | "failed") {
        let why = job["why"]
            .as_str()
            .unwrap_or("it did not say why")
            .to_string();
        let _ = block_on(client.request("POST", &jid.path("/ack"), None));
        let _ = std::fs::remove_file(&rec_path);
        return Err(job_not_done(&name, &state, &why));
    }
    // The result, and the results files where a local run would have left them.
    let art = answered(block_on(client.request(
        "GET",
        &jid.path("/artifact"),
        None,
    )))
    .map_err(Fail::Environmental)?;
    if art.status != 200 {
        return Err(Fail::Environmental(format!(
            "node {name} gave no result: {}",
            art.error_text()
        )));
    }
    let a = art.json();
    // Whatever of the output has not arrived yet.
    loop {
        match block_on(client.request("GET", &jid.path(&format!("/log?from={off}")), None)) {
            Ok(l) if l.status == 200 && !l.body.is_empty() => {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log)
                {
                    let _ = f.write_all(&l.body);
                }
                live(off, &l.body);
                off += l.body.len() as u64;
            }
            _ => break,
        }
    }
    // What the node sent back is written only where this side expects it (`write_results`).
    let log_text = crate::jobs::read_lossy(&log).unwrap_or_default();
    let moved = write_results(
        cwd,
        spec.results_file.as_deref(),
        &a,
        &log,
        &log_text,
        &name,
    );
    if !moved.is_empty() {
        let _ = std::fs::write(&log, crate::node_marked::rewrite(&log_text, &moved));
    }
    let r = &a["result"];
    let (build_s, run_s) = (
        r["build_s"].as_u64().unwrap_or(0),
        r["run_s"].as_u64().unwrap_or(0),
    );
    _ended.outcome.set(
        if r["code"].as_i64() == Some(0) && r["signal"].as_i64().unwrap_or(0) == 0 {
            "green"
        } else {
            "red"
        },
    );
    let mut finished = Finished {
        code: r["code"].as_i64().unwrap_or(-1) as i32,
        signal: r["signal"].as_i64().unwrap_or(0) as i32,
        output: crate::jobs::read_lossy(&log).unwrap_or_default(),
        timed_out: r["timed_out"].as_bool().unwrap_or(false),
        stop: None,
        ran_ms: Some((build_s + run_s) * 1000),
        phase: r["phase"]
            .as_str()
            .filter(|p| matches!(*p, "build" | "run"))
            .map(str::to_string),
        run_s: Some(run_s),
        timeout_min: None,
        platform: Some("macOS".into()),
        ran_on: format!(
            "{}, {}",
            ran_on(&name, &arch, build_s + run_s),
            base_note(job["base"].as_str().unwrap_or_default())
        ),
        parts: vec![],
        missing: vec![],
    };
    // A run of the Swift package says which compiler proved it (#2836).
    let swift = if crate::remote::toolchains(&spec.suite).contains(&"swift") {
        crate::nodes::swift_of(d, &rec.nid)
    } else {
        None
    };
    if let Some(sw) = &swift {
        finished.ran_on = format!("{}, Swift {sw}", finished.ran_on);
        if finished.code == 0 && finished.signal == 0 {
            crate::monitor_inplace::record_proof(&d.cfg.data_dir, &name, sw, &spec.id);
        }
    }
    let _ = std::fs::write(
        dir.join(format!("{}.where", spec.id)),
        format!("{}\n", finished.ran_on),
    );
    let phase_s = if finished.phase.as_deref() == Some("build") {
        build_s
    } else {
        run_s
    };
    // A base check bound to this node is judged as it came: it asks what this node says.
    let bound = bound_runs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&spec.id);
    let missing = node_cannot_run(
        finished.code,
        finished.signal,
        finished.timed_out,
        phase_s,
        &finished.output,
    )
    .filter(|_| !bound);
    if let Some(what) = missing {
        let key = crate::nodes::refusal_key(&spec.suite, &spec.command);
        if d.nodes
            .refuse(&rec.nid, &spec.project, key, &spec.id, now_ms())
        {
            _ended.outcome.set("cancelled");
            let why = format!("node {name} cannot run `{key}`: {what}");
            let _ = std::fs::write(dir.join(format!("{}.where", spec.id)), format!("{why}\n"));
            let _ = block_on(client.request("POST", &jid.path("/ack"), None));
            let _ = std::fs::remove_file(&rec_path);
            return Err(Fail::Environmental(why));
        }
    }
    // How long it took on this node, for placement by run time and for the limit streak (#2029).
    // Only a whole run of the suite counts: a narrowed one is not comparable.
    let whole = crate::placetimes::suite_command(d, &spec.project, &spec.suite)
        .is_some_and(|c| crate::placetimes::is_whole(&c, &spec.command, false));
    if !bound && whole {
        let key = crate::nodes::refusal_key(&spec.suite, &spec.command);
        let limit_ms = spec.limit.as_millis() as u64;
        crate::placetimes::record_loaded(
            d,
            &spec.project,
            key,
            &rec.nid,
            &name,
            if finished.timed_out {
                limit_ms
            } else {
                (build_s + run_s) * 1000
            },
            0,
            finished.timed_out,
            start_load,
        );
    }
    // A job cut off at its limit that named no failing test and left none running says nothing
    // of the code (#2028): it is made again once somewhere else, and never charged to the task.
    let node_stop = r["stop"].as_str().filter(|s| !s.is_empty());
    let killed = !bound
        && is_killed_no_result(
            finished.code,
            finished.signal,
            finished.timed_out,
            node_stop,
            &finished.output,
        );
    // A share job that finished a shard before its cut is not thrown away: its shards are kept
    // and the rest given back (#3848).
    let cut_share =
        finished.timed_out && !crate::node_split::finished_shards(&finished.output).is_empty();
    let cut_off =
        !bound && !cut_share && (killed || is_no_result(finished.timed_out, &finished.output));
    // The end of a red run, kept beside the placement note: the node forgets the job once acked.
    if finished.code != 0 || finished.signal != 0 {
        let end = format!(
            "{}; ended with code {}, signal {}, node stop {}",
            finished.ran_on,
            finished.code,
            finished.signal,
            node_stop.unwrap_or("none")
        );
        let tail: Vec<&str> = finished.output.lines().rev().take(20).collect();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        let _ = std::fs::write(
            dir.join(format!("{}.where", spec.id)),
            format!("{end}\n{tail}\n"),
        );
    }
    if cut_off {
        record_no_result(
            &d.cfg.hosts_dir(),
            &name,
            &spec.project,
            &spec.suite,
            &spec.id,
        );
        if first_no_result(&spec.id) {
            let why = if killed {
                format!(
                    "node {name} ended `{}` early (code {}, signal {}, node stop {}) before any test failed",
                    spec.suite,
                    finished.code,
                    finished.signal,
                    node_stop.unwrap_or("none")
                )
            } else {
                format!(
                    "node {name} cut `{}` off at its limit of {} s before any test failed",
                    spec.suite,
                    spec.limit.as_secs()
                )
            };
            let _ = std::fs::write(dir.join(format!("{}.where", spec.id)), format!("{why}\n"));
            _ended.outcome.set("cancelled");
            let _ = block_on(client.request("POST", &jid.path("/ack"), None));
            let _ = std::fs::remove_file(&rec_path);
            return Err(Fail::Environmental(why));
        }
        forget_no_result(&spec.id);
    }
    if !bound && !cut_off && (finished.code != 0 || finished.signal != 0) {
        note_node_red(dir, &spec.id, &spec.suite, &rec.nid);
    }
    // Kept on disk before the node is told it may forget the job: a replay of the call after a
    // takeover (the agent has no answer yet) takes this instead of running the check again.
    save_result(dir, &spec.id, &rec.nid, &finished);
    let _ = block_on(client.request("POST", &jid.path("/ack"), None));
    let _ = std::fs::remove_file(&rec_path);
    Ok(Outcome::Done(finished))
}

/// The failure of a job the node `state` (cancelled or failed), from the reason it gave. A job
/// that passed its memory limit is not sent elsewhere: it would do the same there.
fn job_not_done(name: &str, state: &str, why: &str) -> Fail {
    let text = format!("node {name} {state} the job: {why}");
    if mason_step_host::memory::is_limit_stop(why) {
        Fail::Error(text)
    } else {
        Fail::Environmental(text)
    }
}

/// Is a finished node job no result (#2028)? It reached its limit, no failing test is named
/// and no test is left running. A named failure, or tests that started and never finished, is
/// a result, as on GitHub. Pure.
pub fn is_no_result(timed_out: bool, output: &str) -> bool {
    timed_out
        && crate::rerun::failing_names(output).is_empty()
        && crate::suites::still_running(output).is_empty()
}

/// Was a finished node job killed before its limit, with no failing test named? It ended by
/// SIGKILL or SIGTERM, or by a stop the node reports as its own (a crash signal excepted).
/// Tests still running were cut by the kill, so they do not make it a result. A crash signal
/// or a plain non-zero exit code stays a result. Pure.
pub fn is_killed_no_result(
    code: i32,
    signal: i32,
    timed_out: bool,
    stop: Option<&str>,
    output: &str,
) -> bool {
    if timed_out || (code == 0 && signal == 0) {
        return false;
    }
    let by_kill = signal == 9 || signal == 15;
    let own_stop = signal == 0 && stop.is_some_and(|s| !s.is_empty());
    (by_kill || own_stop) && crate::rerun::failing_names(output).is_empty()
}

/// What the answer says of a second run that was cut off the same way.
pub fn no_result_answer(limit_s: u64) -> String {
    format!(
        "no result: the run was cut off at its limit of {limit_s} s before any test failed; run it again"
    )
}

fn seen_no_result() -> &'static Mutex<std::collections::HashSet<String>> {
    static S: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// True the first time run `id` has no result: it is made again once.
fn first_no_result(id: &str) -> bool {
    seen_no_result()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string())
}

fn forget_no_result(id: &str) {
    seen_no_result()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
}

/// One line per node no-result in `<hosts>/node-no-result.tsv`: time, node, project, suite key,
/// run. Placement by run time counts them.
fn record_no_result(hosts: &Path, node: &str, project: &str, suite: &str, run: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(hosts);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(hosts.join("node-no-result.tsv"))
    {
        let _ = writeln!(f, "{}\t{node}\t{project}\t{suite}\t{run}", now_ms());
    }
}

/// How long into a phase a missing tool still shows: a command that ran longer than this did
/// work before it failed, and its result is judged.
const PREFLIGHT_S: u64 = 30;

/// Does a finished run say its machine lacks a tool, rather than anything of the code? It failed
/// in the first [`PREFLIGHT_S`] seconds of its phase with exit 127 (command not found), or with a
/// line that starts with a preflight marker ending `-MISSING` (`ANDROID-SDK-MISSING`). Gives
/// what it said. Pure.
pub fn node_cannot_run(
    code: i32,
    signal: i32,
    timed_out: bool,
    phase_s: u64,
    output: &str,
) -> Option<String> {
    if timed_out || phase_s > PREFLIGHT_S || (code == 0 && signal == 0) {
        return None;
    }
    let reason = if let Some(l) = missing_marker_line(output) {
        Some(l.chars().take(200).collect::<String>())
    } else {
        (code == 127 && signal == 0).then(|| {
            let said = output
                .lines()
                .rev()
                .find(|l| l.contains("not found"))
                .map_or_else(String::new, |l| {
                    format!(": {}", l.trim().chars().take(200).collect::<String>())
                });
            format!("exit status 127{said}")
        })
    };
    // A variable the node set and withheld from the job is the likely cause: say so.
    reason.map(|r| {
        let withheld: Vec<&str> = output
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with(crate::node_run::WITHHELD_PREFIX))
            .collect();
        if withheld.is_empty() {
            r
        } else {
            format!("{r} ({})", withheld.join("; "))
        }
    })
}

/// The first line of `output` that starts with a preflight marker ending `-MISSING`
/// (`ANDROID-SDK-MISSING`), trimmed. Pure.
pub fn missing_marker_line(output: &str) -> Option<&str> {
    output.lines().map(str::trim).find(|l| {
        let word = l
            .split(|c: char| c.is_whitespace() || c == ':')
            .next()
            .unwrap_or_default();
        word.strip_suffix("-MISSING").is_some_and(|head| {
            head.bytes().any(|c| c.is_ascii_uppercase())
                && head
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || b"-_".contains(&c))
        })
    })
}

/// The runs bound to one node ([`bound_to_node`]).
fn bound_runs() -> &'static Mutex<std::collections::HashSet<String>> {
    static M: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// While the guard lives, run `id` asks what one node says of it: its result is not read as that
/// node lacking a tool.
pub struct Bound(String);

impl Drop for Bound {
    fn drop(&mut self) {
        bound_runs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

pub fn bound_to_node(id: &str) -> Bound {
    bound_runs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string());
    Bound(id.to_string())
}

/// Where the note of a task step's red on a node is kept, in the task's directory: by the step
/// run and the suite (or step) the red is of.
fn node_red_path(task_dir: &Path, run: u64, scope: &str) -> PathBuf {
    let scope: String = scope
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    task_dir.join(format!("node-red-r{run}-{scope}"))
}

/// Run `id` of `scope`, logged in `dir`, was red on node `nid`. Only a task step's run is noted
/// (`t<task>r<run>…`); a suite's logs are in `suites-r<run>` under the task's directory.
fn note_node_red(dir: &Path, id: &str, scope: &str, nid: &str) {
    let Some(run) = id
        .strip_prefix('t')
        .and_then(|r| r.split_once('r'))
        .filter(|(t, _)| t.parse::<u64>().is_ok())
        .map(|(_, r)| {
            r.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|r| r.parse::<u64>().ok())
    else {
        return;
    };
    let suites = dir
        .file_name()
        .is_some_and(|n| n.to_string_lossy() == format!("suites-r{run}"));
    let task_dir = match dir.parent() {
        Some(p) if suites => p,
        _ => dir,
    };
    let _ = std::fs::write(node_red_path(task_dir, run, scope), nid);
}

/// The node a red of `scope` in step run `run` was found on, if any run of it there was red.
pub fn node_of_red(task_dir: &Path, run: u64, scope: &str) -> Option<String> {
    std::fs::read_to_string(node_red_path(task_dir, run, scope))
        .ok()
        .filter(|s| !s.is_empty())
}

/// A node for tests of [`send_snapshot_to`] and its callers: it has the commits it is given,
/// keeps every bundle put to it, and answers job starts from a list.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    pub(crate) struct FakeNode {
        pub(crate) has: Vec<String>,
        pub(crate) bundles: RefCell<Vec<Vec<u8>>>,
        pub(crate) starts: RefCell<VecDeque<Started>>,
        pub(crate) started: RefCell<u32>,
    }

    impl FakeNode {
        pub(crate) fn having(has: &[&str]) -> FakeNode {
            FakeNode {
                has: has.iter().map(|s| s.to_string()).collect(),
                bundles: RefCell::new(vec![]),
                starts: RefCell::new(VecDeque::new()),
                started: RefCell::new(0),
            }
        }
    }

    impl SnapshotNode for FakeNode {
        fn node_name(&self) -> &str {
            "fake"
        }
        fn has(&self, _project: &str, cands: &[String]) -> Result<Vec<String>, String> {
            Ok(cands
                .iter()
                .filter(|c| self.has.contains(c))
                .cloned()
                .collect())
        }
        fn put_bundle(&self, _project: &str, bundle: Vec<u8>) -> Result<(), String> {
            self.bundles.borrow_mut().push(bundle);
            Ok(())
        }
        fn start(&self, _body: &Value) -> Result<Started, String> {
            *self.started.borrow_mut() += 1;
            Ok(self.starts.borrow_mut().pop_front().unwrap_or(Started::Yes))
        }
    }

    /// A repository with `n` commits in a line; their shas, oldest first.
    pub(crate) fn repo(dir: &Path, n: usize) -> Vec<String> {
        git(dir, &["init", "-q"]).unwrap();
        (0..n).map(|i| commit(dir, &format!("c{i}"))).collect()
    }

    pub(crate) fn commit(dir: &Path, msg: &str) -> String {
        git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                msg,
            ],
        )
        .unwrap();
        git_text(dir, &["rev-parse", "HEAD"]).unwrap()
    }

    /// The commits a bundle needs the receiver to have, and the refs it carries.
    pub(crate) fn bundle_header(b: &[u8]) -> (Vec<String>, Vec<String>) {
        let end = b
            .windows(2)
            .position(|w| w == b"\n\n")
            .expect("a bundle header");
        let text = String::from_utf8_lossy(&b[..end]);
        let mut needs = vec![];
        let mut refs = vec![];
        for l in text.lines().skip(1) {
            if let Some(r) = l.strip_prefix('-') {
                needs.push(r.split(' ').next().unwrap_or_default().to_string());
            } else if let Some((_, name)) = l.split_once(' ') {
                refs.push(name.to_string());
            }
        }
        (needs, refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNNING: &str = "test a::b has been running for over 60 seconds\n";

    #[test]
    fn a_node_job_killed_before_its_limit_with_no_failing_test_is_no_result() {
        assert!(is_killed_no_result(-1, 9, false, None, RUNNING));
        assert!(is_killed_no_result(-1, 15, false, None, RUNNING));
        assert!(is_killed_no_result(
            -1,
            0,
            false,
            Some("lease expired"),
            "x\n"
        ));
    }

    #[test]
    fn a_node_job_killed_after_naming_a_failing_test_is_a_result() {
        let out = "test a::b ... FAILED\n";
        assert!(!is_killed_no_result(-1, 9, false, None, out));
        assert!(!is_killed_no_result(-1, 15, false, Some("x"), out));
    }

    #[test]
    fn a_crash_signal_or_a_plain_exit_code_stays_a_result() {
        assert!(!is_killed_no_result(-1, 11, false, None, RUNNING));
        assert!(!is_killed_no_result(-1, 6, false, Some("x"), RUNNING));
        assert!(!is_killed_no_result(101, 0, false, None, RUNNING));
        assert!(!is_killed_no_result(-1, 9, true, None, RUNNING));
    }

    #[test]
    fn a_node_that_fails_every_job_ends_the_run_as_no_result() {
        assert!(retries_over(MAX_ENV_FAILS - 1, Some(Duration::from_secs(60))).is_none());
        assert!(retries_over(0, None).is_none());
        assert!(retries_over(MAX_ENV_FAILS, Some(Duration::from_secs(60))).is_some());
        // The deadline is the one a check waits for a runner.
        let long = Duration::from_secs(2 * 60 * 60);
        assert!(retries_over(1, Some(long - Duration::from_secs(1))).is_none());
        assert!(retries_over(1, Some(long)).is_some());
    }

    #[test]
    fn a_job_that_passed_its_memory_limit_is_not_sent_to_another_machine() {
        let own = "the command was stopped at the memory limit: java (pid 7) used 33.0 GB";
        assert!(matches!(job_not_done("n", "failed", own), Fail::Error(e) if e.contains(own)));
        for why in [
            "the command was stopped because the machine ran out of memory: java (pid 7)",
            "the command was lost (its host died)",
        ] {
            assert!(matches!(
                job_not_done("n", "failed", why),
                Fail::Environmental(_)
            ));
        }
    }

    #[test]
    fn a_cut_off_node_job_that_names_no_test_is_no_result() {
        assert!(is_no_result(true, "Compiling foo\n"));
        assert!(!is_no_result(true, "test a::b ... FAILED\n"));
        assert!(!is_no_result(
            true,
            "test a::slow has been running for over 60 seconds\n"
        ));
        assert!(!is_no_result(false, "Compiling foo\n"));
        assert!(no_result_answer(3600)
            .starts_with("no result: the run was cut off at its limit of 3600 s"));
    }

    #[test]
    fn a_missing_tool_at_the_start_is_the_machines_and_other_reds_are_the_runs() {
        let cant = |code, secs, out: &str| node_cannot_run(code, 0, false, secs, out);
        let why = cant(127, 0, "sh: xcodegen: command not found\n").unwrap();
        assert!(why.contains("127") && why.contains("xcodegen"), "{why}");
        for out in [
            "ANDROID-SDK-MISSING\n",
            "== preflight\n  ANDROID-SDK-MISSING: set ANDROID_HOME\n",
            "UV_MISSING-MISSING no uv\n",
        ] {
            assert!(cant(1, 0, out).is_some(), "{out}");
        }
        // A green run, an ordinary red, a marker said in passing, and a run that did work first.
        assert_eq!(cant(0, 0, "ANDROID-SDK-MISSING\n"), None);
        assert_eq!(cant(1, 0, "test a ... FAILED\n"), None);
        assert_eq!(
            cant(1, 0, "it prints ANDROID-SDK-MISSING when unset\n"),
            None
        );
        assert_eq!(cant(1, 0, "-MISSING\n"), None);
        assert_eq!(cant(127, PREFLIGHT_S + 1, "x: command not found\n"), None);
        assert_eq!(node_cannot_run(127, 0, true, 0, ""), None);
    }

    #[test]
    fn node_cannot_run_reason_carries_the_withheld_variable_line() {
        let out = "ANDROID-SDK-MISSING\nnode: this node sets ANDROID_HOME, but the job did not get it; add \"env:ANDROID_HOME\" to the suite's needs\n";
        let why = node_cannot_run(1, 0, false, 0, out).unwrap();
        assert!(why.starts_with("ANDROID-SDK-MISSING ("), "{why}");
        assert!(why.contains("node: this node sets ANDROID_HOME"), "{why}");
        let plain = node_cannot_run(1, 0, false, 0, "ANDROID-SDK-MISSING\n").unwrap();
        assert_eq!(plain, "ANDROID-SDK-MISSING");
    }

    #[test]
    fn a_red_on_a_node_is_noted_for_its_step_run_and_suite() {
        let t = tempfile::tempdir().unwrap();
        let suites = t.path().join("suites-r7");
        std::fs::create_dir_all(&suites).unwrap();
        note_node_red(&suites, "t3r7-r-kotlin-build", "kotlin-build", "n1");
        assert_eq!(
            node_of_red(t.path(), 7, "kotlin-build").as_deref(),
            Some("n1")
        );
        assert_eq!(node_of_red(t.path(), 7, "unit"), None);
        assert_eq!(node_of_red(t.path(), 8, "kotlin-build"), None);
        note_node_red(t.path(), "t3r8-test", "test", "n2");
        assert_eq!(node_of_red(t.path(), 8, "test").as_deref(), Some("n2"));
        // A run no task step owns leaves no note.
        note_node_red(t.path(), "full-p-unit", "unit", "n3");
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 3);
    }

    #[test]
    fn a_node_run_says_where_and_how_long() {
        assert_eq!(
            ran_on("studio", "arm64", 12),
            "ran on node studio (arm64), 12 s"
        );
        assert_eq!(
            ran_on("studio", "arm64", 180),
            "ran on node studio (arm64), 3 min"
        );
        assert_eq!(ran_on("studio", "", 100), "ran on node studio, 2 min");
        assert_eq!(node_in(&ran_on("studio", "arm64", 12)), Some("studio"));
        assert_eq!(node_in(&ran_on("studio", "", 100)), Some("studio"));
        assert_eq!(node_in("ran on GitHub (ubuntu-latest), run u"), None);
    }

    fn answer(paths: &[&str]) -> Value {
        let results: Vec<Value> = paths
            .iter()
            .map(|p| json!({"path": p, "b64": "eA=="}))
            .collect();
        json!({"results": results})
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mason-wr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_the_declared_results_are_written() {
        let cwd = tmp("declared");
        let a = answer(&["r/a.xml", "src/lib.rs", "scripts/exit/s1.sh"]);
        write_results(&cwd, Some("r/*.xml"), &a, &cwd.join("run.log"), "", "n");
        assert!(cwd.join("r/a.xml").is_file());
        assert!(!cwd.join("src/lib.rs").exists());
        assert!(!cwd.join("scripts/exit/s1.sh").exists());
    }

    #[test]
    fn a_directory_pattern_accepts_files_under_it() {
        let cwd = tmp("dir");
        write_results(
            &cwd,
            Some("out other.kv"),
            &answer(&["out/x/y.kv", "z.kv"]),
            &cwd.join("run.log"),
            "",
            "n",
        );
        assert!(cwd.join("out/x/y.kv").is_file());
        assert!(!cwd.join("z.kv").exists());
    }

    #[test]
    fn nothing_declared_and_no_marker_refuses_everything() {
        let cwd = tmp("none");
        write_results(
            &cwd,
            None,
            &answer(&["a.xml"]),
            &cwd.join("run.log"),
            "",
            "n",
        );
        assert!(!cwd.join("a.xml").exists());
    }

    #[test]
    fn a_marker_the_log_never_had_is_refused() {
        let cwd = tmp("marker");
        let mut a = answer(&["m/x.txt"]);
        a["marked"] = json!([{"from": "/tmp/never-printed", "path": "m/x.txt"}]);
        let moved = write_results(&cwd, None, &a, &cwd.join("run.log"), "plain output\n", "n");
        assert!(moved.is_empty());
        assert!(!cwd.join("m/x.txt").exists());
    }

    #[test]
    fn a_seen_marker_cannot_choose_a_checkout_destination() {
        let cwd = tmp("seen");
        let run = tmp("run");
        let mut a = answer(&["src/lib.rs"]);
        a["marked"] = json!([{"from": "/slot/r.xml", "path": "src/lib.rs"}]);
        let moved = write_results(
            &cwd,
            None,
            &a,
            &run.join("a.log"),
            "X-RESULTS /slot/r.xml\n",
            "n",
        );
        assert_eq!(moved, vec![("/slot/r.xml".into(), run.join("a.results/0"))]);
        assert_eq!(std::fs::read(&moved[0].1).unwrap(), b"x");
        assert!(!cwd.join("src/lib.rs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_parent_is_refused() {
        let cwd = tmp("link");
        let out = tmp("link-out");
        std::os::unix::fs::symlink(&out, cwd.join("r")).unwrap();
        write_results(
            &cwd,
            Some("r/*.xml"),
            &answer(&["r/a.xml"]),
            &cwd.join("run.log"),
            "",
            "n",
        );
        assert!(!out.join("a.xml").exists());
    }

    #[test]
    fn only_plain_relative_paths_come_back_from_a_node() {
        assert!(plain_relative("a/b.xml").is_some());
        assert!(plain_relative("build/res/x.xml").is_some());
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "./a/../b"] {
            assert!(plain_relative(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_base_that_does_not_resolve_is_recorded_as_not_sent_and_fails_the_node() {
        let t = tempfile::tempdir().unwrap();
        git(t.path(), &["init", "-q"]).unwrap();
        let base = base_info(t.path(), "origin/develop");
        assert_eq!(base, None);
        assert_eq!(base_record(base.as_ref()), "not sent");
        // The record keeps it, and it is a node failure whatever the node says.
        let why = base_failure("studio", "p", "origin/develop", "not sent", "").unwrap();
        assert!(is_base_failure(&why), "{why}");
        assert!(
            why.starts_with("origin/develop not set on node studio (base: not sent"),
            "{why}"
        );
    }

    #[test]
    fn only_a_failed_or_missing_base_is_a_node_failure() {
        let sent = format!("develop@{}", "a".repeat(40));
        let set = format!("set develop@{}", "a".repeat(40));
        let of = |state: &str| base_failure("studio", "p", "origin/develop", &sent, state);
        // Unknown yet, an older node, and a base that was set are no failure.
        assert_eq!(of(""), None);
        assert_eq!(of(&set), None);
        let why = of("failed: origin/develop: locked").unwrap();
        assert!(
            why.starts_with("origin/develop not set on node studio (base: failed: "),
            "{why}"
        );
        assert!(why.contains("mason node sync studio --project p"), "{why}");
        assert!(of("not sent").is_some());
        assert!(!is_base_failure("node studio went away"));
        assert_eq!(base_note(&set), "base: set develop@aaaaaaaaaa");
        assert_eq!(base_note(""), "base: not reported (older node runtime)");
    }

    #[test]
    fn the_record_survives_a_round_trip() {
        let r = Record {
            nid: "n".into(),
            name: "studio".into(),
            job: "t1r1".into(),
            sha: "a".repeat(40),
            sent_ms: 9,
            base: base_record(None),
        };
        let t = tempfile::tempdir().unwrap();
        let p = record_path(t.path(), "t1r1");
        save(&p, &r);
        assert_eq!(load(&p), Some(r));
        assert!(load(&t.path().join("nope.node")).is_none());
    }

    #[test]
    fn a_node_that_has_the_snapshot_and_needs_no_base_is_sent_no_bundle() {
        use fake::*;
        let t = tempfile::tempdir().unwrap();
        let c = repo(t.path(), 2);
        let sha = &c[1];
        // As a node build sends it: the snapshot is its own base ref.
        let node = FakeNode::having(&[sha]);
        assert_eq!(
            send_snapshot_to(
                &node,
                t.path(),
                "p",
                &NodeJobId::for_run("s2230-a"),
                sha,
                sha,
                None,
                false
            ),
            Ok(())
        );
        assert!(
            node.bundles.borrow().is_empty(),
            "no bundle for a node that has it"
        );
        // A base tip the node has, or that is the snapshot itself, needs nothing either.
        let node = FakeNode::having(&[&c[0], sha]);
        let base = ("develop".to_string(), c[0].clone());
        assert_eq!(
            send_snapshot_to(
                &node,
                t.path(),
                "p",
                &NodeJobId::for_run("s2230-b"),
                sha,
                sha,
                Some(&base),
                false
            ),
            Ok(())
        );
        assert!(node.bundles.borrow().is_empty());
        let base = ("develop".to_string(), sha.clone());
        let node = FakeNode::having(&[sha]);
        assert_eq!(
            send_snapshot_to(
                &node,
                t.path(),
                "p",
                &NodeJobId::for_run("s2230-c"),
                sha,
                sha,
                Some(&base),
                false
            ),
            Ok(())
        );
        assert!(node.bundles.borrow().is_empty());
        // No temporary ref is left behind.
        assert_eq!(git_text(t.path(), &["for-each-ref", "refs/mason/"]), None);
    }

    /// `git check-ref-format`'s answer for the ref a run's snapshot is kept under.
    fn is_ref(id: &str) -> bool {
        std::process::Command::new("git")
            .args([
                "check-ref-format",
                &format!("refs/mason/node/{}", NodeJobId::for_run(id).ref_component()),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[test]
    fn the_ref_of_a_ledger_run_is_a_valid_ref_name() {
        // The id of a ledger re-run, from the log of 2026-12-16.
        assert!(is_ref("ledger2485-u1797383405327-test-gui~ledger"));
        for id in [
            "a b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a\\b",
            "a..b",
            "a@{b",
            ".hidden",
            "ends.",
            "x.lock",
            "a/b",
            "",
            "t7r2-check-fmt0",
            &"a".repeat(300),
        ] {
            assert!(is_ref(id), "{id:?} -> {}", NodeJobId::for_run(id));
        }
    }

    #[test]
    fn a_refused_start_request_is_a_permanent_refusal() {
        let why = "no node had room: node marmot would not start the job: `id` must be letters, digits, `.`, `_` and `-` (at most 120)";
        assert!(is_start_refusal(why));
        assert!(!is_start_refusal(
            "no node had room: node marmot: all 4 slots busy"
        ));
        assert!(!is_start_refusal(
            "node m would not start the job: internal error"
        ));
    }

    #[test]
    fn the_start_body_of_a_ledger_run_passes_the_nodes_check() {
        let id = NodeJobId::for_run("ledger3157-u1797710531504-cargo-workspace~ledger");
        let run = json!({"command": "true"});
        let base = ("develop".to_string(), "b".repeat(40));
        let body = start_body(&id, "mason", 600, &"a".repeat(40), &run, 300, Some(&base));
        let req = crate::node_run::StartReq::parse(&body).expect("the node takes the id");
        assert_eq!(req.id, id.as_str());
    }

    #[test]
    fn a_node_that_has_only_the_base_gets_a_bundle_that_excludes_it() {
        use fake::*;
        let t = tempfile::tempdir().unwrap();
        let c = repo(t.path(), 2);
        let node = FakeNode::having(&[&c[0]]);
        send_snapshot_to(
            &node,
            t.path(),
            "p",
            &NodeJobId::for_run("s2230-d"),
            &c[1],
            &c[0],
            None,
            false,
        )
        .unwrap();
        let bundles = node.bundles.borrow();
        assert_eq!(bundles.len(), 1);
        let (needs, refs) = bundle_header(&bundles[0]);
        assert_eq!(needs, vec![c[0].clone()]);
        assert_eq!(refs, vec!["refs/mason/node/s2230-d".to_string()]);
    }

    #[test]
    fn a_node_that_has_the_snapshot_but_not_the_base_tip_gets_the_base() {
        use fake::*;
        let t = tempfile::tempdir().unwrap();
        let c = repo(t.path(), 2);
        // The base moved on from the snapshot's parent; the node has the snapshot only.
        git(t.path(), &["checkout", "-q", "-b", "other", &c[0]]).unwrap();
        let tip = commit(t.path(), "base moved");
        let node = FakeNode::having(&[&c[1]]);
        let base = ("develop".to_string(), tip.clone());
        send_snapshot_to(
            &node,
            t.path(),
            "p",
            &NodeJobId::for_run("s2230-e"),
            &c[1],
            &c[1],
            Some(&base),
            false,
        )
        .unwrap();
        let bundles = node.bundles.borrow();
        assert_eq!(bundles.len(), 1);
        let (needs, refs) = bundle_header(&bundles[0]);
        // The snapshot and its history are left out: only what the base tip adds goes.
        assert_eq!(needs, vec![c[0].clone()]);
        assert!(
            refs.contains(&"refs/mason/node/s2230-e-base".to_string()),
            "{refs:?}"
        );
    }
}
