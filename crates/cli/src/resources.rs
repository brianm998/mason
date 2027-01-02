// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason run --needs`, `mason resources`, and the optional agent hook.
//!
//! An interactive caller queues for the same resources as the pipeline, ahead
//! of pipeline work. The daemon decides when it is its turn; the caller then
//! takes the kernel locks itself, so they vanish if it is killed and the next
//! waiter starts at once.

use crate::client::{CallError, Daemon};
use mason_resources::{Locks, Take, TakeError};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// `compile`, `compile=2,test-suite` -> counts.
pub fn parse_needs(spec: &str) -> Result<BTreeMap<String, u32>, String> {
    let mut out = BTreeMap::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, n) = match part.split_once('=') {
            Some((n, c)) => (
                n.trim(),
                c.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("`{part}`: the count must be a whole number"))?,
            ),
            None => (part, 1),
        };
        if name.is_empty() || n == 0 {
            return Err(format!("`{part}` is not a resource and a count"));
        }
        *out.entry(name.to_string()).or_insert(0) += n;
    }
    if out.is_empty() {
        return Err("--needs wants at least one resource, like `compile`".into());
    }
    Ok(out)
}

fn say(e: CallError) -> String {
    e.to_string()
}

/// `mason run`'s exit code when the daemon refuses the request outright: this Mac only
/// coordinates (`[nodes] coordinator_only`) and a class it needs has limit 0, so it could
/// never start here (#2198). The command is not run. 78 is sysexits' EX_CONFIG.
pub const REFUSED_EXIT: i32 = 78;

/// `mason run`'s exit code when the daemon went away while the request waited and did not come
/// back: the command was not run, and did not fail. 75 is sysexits' EX_TEMPFAIL.
pub const AWAY_EXIT: i32 = 75;

/// How much longer than a takeover's serve deadline a waiting request gives the daemon.
const AWAY_MARGIN: Duration = Duration::from_secs(60);

/// Why a request did not get its resources.
#[derive(Debug)]
pub enum Acquire {
    /// Refused for good (see [`REFUSED_EXIT`]), with the daemon's words.
    Refused(String),
    /// The daemon stayed away (see [`AWAY_EXIT`]).
    Away(String),
    Failed(String),
}

impl From<String> for Acquire {
    fn from(e: String) -> Self {
        Acquire::Failed(e)
    }
}

impl From<&str> for Acquire {
    fn from(e: &str) -> Self {
        Acquire::Failed(e.to_string())
    }
}

impl Acquire {
    /// An answer to `POST /leases`: the refusal status is [`Acquire::Refused`].
    fn from_call(e: CallError) -> Self {
        match e {
            CallError::Api(409, why) => Acquire::Refused(why),
            e => Acquire::Failed(say(e)),
        }
    }

    fn text(self) -> String {
        match self {
            Acquire::Refused(s) | Acquire::Away(s) | Acquire::Failed(s) => s,
        }
    }
}

/// What `mason run` does with its request's answer: a refusal is said and exits
/// [`REFUSED_EXIT`] without calling `go`, which runs the command.
fn after_open<T>(
    opened: Result<T, Acquire>,
    go: impl FnOnce(T) -> Result<i32, String>,
) -> Result<i32, String> {
    match opened {
        Ok(t) => go(t),
        Err(Acquire::Refused(why)) => {
            eprintln!("mason: {why}");
            Ok(REFUSED_EXIT)
        }
        Err(Acquire::Away(why)) => {
            eprintln!("mason: {why}");
            Ok(AWAY_EXIT)
        }
        Err(Acquire::Failed(e)) => Err(e),
    }
}

/// Another pipeline's request: ranked as pipeline work, never a person's.
#[derive(Clone, Debug, Default)]
pub struct OutsideArgs {
    pub pipeline: String,
    pub priority: Option<String>,
    pub progress: Option<u32>,
}

/// What a waiting request needs from the world: the daemon, its parent, a clock.
trait Link {
    fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError>;
    fn parent_gone(&mut self) -> bool;
    /// Time on a clock that only goes forward.
    fn now(&mut self) -> Duration;
    fn sleep(&mut self, d: Duration);
    fn say(&mut self, line: &str);
}

/// The real one. [`Daemon::call`] reads `daemon.json` again when it cannot connect, so a
/// restarted daemon is found on its new port.
struct Live<'a> {
    d: &'a Daemon,
    began: Instant,
    parent: u32,
}

impl Link for Live<'_> {
    fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError> {
        self.d.call(method, path, body)
    }
    fn parent_gone(&mut self) -> bool {
        mason_platform::process::parent_pid() != self.parent
    }
    fn now(&mut self) -> Duration {
        self.began.elapsed()
    }
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
    fn say(&mut self, line: &str) {
        eprintln!("mason: {line}");
    }
}

/// A granted request: its id, the answer that opened it and the poll that granted it.
#[derive(Debug)]
struct Grant {
    id: u64,
    opened: Value,
    state: Value,
}

/// Whether the call failed because the daemon is not there to answer (or is too busy to).
fn daemon_away(e: &CallError) -> bool {
    matches!(
        e,
        CallError::NotRunning(_) | CallError::Io(_) | CallError::Api(503, _)
    )
}

/// Queue the request `body` and wait until it is granted. A daemon that restarts meanwhile is
/// waited for, and asked again with the time of the first request, so it can keep its place
/// (#3989). Only the first request fails at once when no daemon answers.
fn wait_for_grant(link: &mut dyn Link, body: Value) -> Result<Grant, Acquire> {
    let mut since_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64);
    let mut limit =
        Duration::from_secs(mason_daemon::update::DEFAULT_SERVE_DEADLINE_S) + AWAY_MARGIN;
    // The open request, and the one an earlier daemon had.
    let mut open: Option<(u64, Value)> = None;
    let mut before: Option<u64> = None;
    let mut away_since: Option<Duration> = None;
    let mut last = String::new();
    loop {
        if link.parent_gone() {
            if let Some((id, _)) = &open {
                let _ = link.call("POST", &format!("/leases/{id}/release"), Some(&json!({})));
            }
            return Err("the command that asked for this has gone; request dropped".into());
        }
        let answer = match &open {
            Some((id, _)) => link.call("GET", &format!("/leases/{id}"), None),
            None => {
                let mut asked = body.clone();
                if let Some(old) = before {
                    asked["resume"] = json!({"lease": old, "since_ms": since_ms});
                }
                link.call("POST", "/leases", Some(&asked))
            }
        };
        let answer = match answer {
            Ok(v) => v,
            Err(e) if daemon_away(&e) && (open.is_some() || before.is_some()) => {
                let now = link.now();
                let from = *away_since.get_or_insert_with(|| {
                    link.say("the daemon is restarting; still waiting");
                    now
                });
                if now.saturating_sub(from) > limit {
                    return Err(Acquire::Away(format!(
                        "the daemon has been away for over {} s ({e}); the command was not run",
                        limit.as_secs()
                    )));
                }
                link.sleep(Duration::from_millis(500));
                continue;
            }
            Err(e) if open.is_none() => return Err(Acquire::from_call(e)),
            Err(e) => return Err(say(e).into()),
        };
        away_since = None;
        let Some((id, opened)) = &open else {
            let id = answer["id"].as_u64().ok_or("the daemon sent no lease id")?;
            if let Some(c) = conversion_line(&answer) {
                link.say(c.trim_start_matches("mason: "));
            }
            if let Some(s) = answer["serve_deadline_s"].as_u64().filter(|s| *s > 0) {
                limit = Duration::from_secs(s) + AWAY_MARGIN;
            }
            let kept = before.is_none() || answer["resumed"] == true;
            if !kept {
                link.say("the daemon could not keep the request's place; queued at the end");
            }
            // The daemon's own time for it, which is what a later restart is told.
            if before.is_none() || !kept {
                since_ms = answer["since_ms"].as_u64().unwrap_or(since_ms);
            }
            open = Some((id, answer));
            continue;
        };
        match answer["state"].as_str() {
            Some("waiting") => {
                let why = answer["explain"].as_str().unwrap_or("waiting").to_string();
                if why != last {
                    link.say(&why);
                    last = why;
                }
                link.sleep(Duration::from_millis(150));
            }
            Some("granted") => {
                return Ok(Grant {
                    id: *id,
                    opened: opened.clone(),
                    state: answer,
                })
            }
            // Switched to `[nodes] coordinator_only` (or a limit set to 0 under it) while
            // this waited: it can never start here (#2198).
            Some("refused") => {
                return Err(Acquire::Refused(
                    answer["error"].as_str().unwrap_or("refused").to_string(),
                ))
            }
            // An id from before the daemon restarted: nothing was started, so ask again.
            _ if answer["stale_epoch"] == true => {
                before = Some(*id);
                open = None;
                last.clear();
            }
            _ => return Err("the daemon dropped the request".into()),
        }
    }
}

/// Queue for `uses`, wait for the grant, and take the kernel locks ourselves
/// (they die with us). Returns the lease id and the held locks.
#[allow(clippy::too_many_arguments)]
fn acquire(
    d: &Daemon,
    uses: &BTreeMap<String, u32>,
    label: &str,
    task: Option<u64>,
    outside: Option<&OutsideArgs>,
    cmd: &[String],
    origin: &str,
    quiet: bool,
) -> Result<(u64, mason_resources::Held, mason_daemon::watch::Thresholds), Acquire> {
    let mut body = json!({"uses": uses, "label": label, "task": task, "pid": std::process::id()});
    body["origin"] = json!(origin);
    body["quiet"] = json!(quiet);
    // The command and where it runs, so the daemon can estimate it from earlier runs (s400).
    body["cmd"] = json!(cmd);
    body["cwd"] = json!(cwd());
    if let Some(o) = outside {
        body["pipeline"] = json!(o.pipeline);
        body["priority"] = json!(o.priority);
        body["progress"] = json!(o.progress);
    }
    let mut link = Live {
        d,
        began: Instant::now(),
        // Whoever started us: if it goes (we are reparented), nobody will read what we run
        // (s688).
        parent: mason_platform::process::parent_pid(),
    };
    let Grant {
        id,
        opened,
        state: granted,
    } = wait_for_grant(&mut link, body)?;
    let release = |d: &Daemon| {
        let _ = d.call("POST", &format!("/leases/{id}/release"), Some(&json!({})));
    };
    // A task's `mason run` is watched for silence like its other commands; a person's
    // (no task) never is, and neither is one whose project turns both rules off.
    let th = mason_daemon::watch::Thresholds {
        cont_after_ms: opened["cont_after_s"].as_u64().unwrap_or(0) * 1000,
        kill_after_ms: opened["kill_after_s"].as_u64().unwrap_or(0) * 1000,
        // Its output goes straight to the terminal: there is no silence in it to see.
        dump_after_ms: 0,
    };
    let locks = Locks::new(PathBuf::from(
        granted["locks_dir"].as_str().unwrap_or_default(),
    ))
    .map_err(|e| e.to_string())?;
    let take = Take {
        classes: granted["classes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0) as u32))
            .collect(),
        exclusive: granted["exclusive"].as_bool().unwrap_or(false),
    };
    let caps: BTreeMap<String, u32> = granted["capacity"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0) as u32))
        .collect();
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64);
    let started = Instant::now();
    loop {
        match locks.take(id, &held_label(label, outside), since, &take, &caps) {
            Ok(h) => return Ok((id, h, th)),
            Err(TakeError::Busy) if started.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                release(d);
                return Err(format!("could not take the granted resources: {e}").into());
            }
        }
    }
}

/// What `mason run` prints when the daemon changed the request (an exclusive turned into
/// units): the daemon's reply names it in `converted`.
pub fn conversion_line(opened: &Value) -> Option<String> {
    opened["converted"].as_str().map(|c| format!("mason: {c}"))
}

/// Release the lease. Returns why the daemon stopped the command, if it did (#1955).
fn release_lease(d: &Daemon, id: u64, body: &Value) -> Option<String> {
    let said = d
        .call("POST", &format!("/leases/{id}/release"), Some(body))
        .ok();
    if said.as_ref().is_some_and(|v| v["stale_epoch"] == true) {
        // The daemon restarted while this command ran: its lease went with the old daemon.
        eprintln!("mason: the daemon restarted while this ran; its lease was already released");
    }
    for note in said
        .iter()
        .flat_map(|v| v["shared"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
    {
        eprintln!("mason: {note}");
    }
    let stopped = said
        .as_ref()
        .and_then(|v| v["stopped"].as_str())
        .map(str::to_string);
    if let Some(task) = said.and_then(|v| v["resume_task"].as_u64()) {
        wait_for_session(d, task);
    }
    stopped
}

/// The task's agent gave its LLM session back while this command ran (decision 1485): do not
/// return to it until it holds one again. A daemon that cannot answer, or a caller that has
/// gone, ends the wait; the agent then queues for its session when it speaks.
fn wait_for_session(d: &Daemon, task: u64) {
    let parent = mason_platform::process::parent_pid();
    let mut said = false;
    while mason_platform::process::parent_pid() == parent {
        match d.call("GET", &format!("/agent-resume/{task}"), None) {
            Ok(v) if v["ready"] == false => {}
            _ => return,
        }
        if !std::mem::replace(&mut said, true) {
            eprintln!("mason: the command has ended; waiting for task {task}'s agent session");
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn cwd() -> String {
    std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

/// The label an outside request shows in the kernel's slot files.
fn held_label(label: &str, outside: Option<&OutsideArgs>) -> String {
    match outside {
        Some(o) => mason_daemon::outside::display_label(&o.pipeline, label),
        None => label.to_string(),
    }
}

/// Who is waiting, when `--origin` does not say (s552): only a person at a terminal is a
/// `person`. Another pipeline (`--pipeline`), a task's step (`MASON_TASK`), a Claude Code
/// session (`CLAUDECODE`) or a command with no terminal is not, and is ranked as pipeline work.
pub fn default_origin(pipeline: bool) -> String {
    use std::io::IsTerminal;
    let set = |k: &str| std::env::var(k).is_ok_and(|v| !v.trim().is_empty());
    origin_of(
        pipeline,
        set("MASON_TASK"),
        set("CLAUDECODE"),
        std::io::stdin().is_terminal(),
    )
    .to_string()
}

/// The decision in [`default_origin`], from what it reads.
pub fn origin_of(
    pipeline: bool,
    mason_task: bool,
    claude_code: bool,
    terminal: bool,
) -> &'static str {
    if pipeline {
        "pipeline"
    } else if mason_task {
        "task"
    } else if claude_code {
        "agent"
    } else if !terminal {
        "no-terminal"
    } else {
        "person"
    }
}

/// Whether an enclosing `mason run` (or the step) already holds every class in `uses`, or
/// holds the machine (`exclusive`), which leaves nothing for anyone else to hold:
/// `held` is its `MASON_HELD`. A command that then queued for the same class would wait for
/// the slots its own parent holds, for ever when the parent holds them all (2026-12-06: a
/// task's command ran under `--exclusive`, which takes every compile slot, and asked for one
/// compile slot inside itself).
pub fn already_held(held: Option<&str>, uses: &BTreeMap<String, u32>) -> bool {
    let held: Vec<&str> = held
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .collect();
    !uses.is_empty()
        && (held.contains(&"exclusive") || uses.keys().all(|k| held.contains(&k.as_str())))
}

/// `MASON_HELD` for the command a lease on `uses` runs: what was held already, and its classes.
pub fn held_with(held: Option<&str>, uses: &BTreeMap<String, u32>) -> String {
    let mut all: Vec<&str> = held
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .collect();
    for k in uses
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(k, _)| k.as_str())
    {
        if !all.contains(&k) {
            all.push(k);
        }
    }
    all.join(",")
}

/// Run `cmd` once the resources are ours. Returns the command's exit code.
pub fn run(
    d: &Daemon,
    uses: BTreeMap<String, u32>,
    label: Option<String>,
    cmd: &[String],
    outside: Option<&OutsideArgs>,
    origin: Option<String>,
    quiet: bool,
) -> Result<i32, String> {
    // A run made by a task's agent (MASON_TASK is in the step environment) is
    // that task's pipeline work; without it, it is a person's. Another
    // pipeline's run is ranked by its own fields instead.
    let task: Option<u64> = std::env::var("MASON_TASK")
        .ok()
        .and_then(|v| v.trim().parse().ok());
    let label = label.unwrap_or_else(|| match task {
        Some(t) => format!("task {t} `{}`", cmd.join(" ")),
        None => format!("interactive `{}`", cmd.join(" ")),
    });
    let origin = origin.unwrap_or_else(|| default_origin(outside.is_some()));
    // Inside a command that holds these classes already there is nothing to wait for.
    let outer = std::env::var("MASON_HELD").ok();
    if outside.is_none() && already_held(outer.as_deref(), &uses) {
        eprintln!(
            "mason: {} already held by the command this runs in; running directly",
            uses.keys().cloned().collect::<Vec<_>>().join(", ")
        );
        return match Command::new(&cmd[0]).args(&cmd[1..]).status() {
            Ok(s) => Ok(s.code().unwrap_or(128 + signal_of(&s))),
            Err(e) => Err(format!("cannot run `{}`: {e}", cmd[0])),
        };
    }
    let opened = acquire(d, &uses, &label, task, outside, cmd, &origin, quiet);
    after_open(opened, |(id, held, th)| {
        run_granted(d, id, held, th, cmd, task, outer.as_deref(), &uses)
    })
}

/// The rest of [`run`] once the resources are ours: run `cmd` and give them back.
#[allow(clippy::too_many_arguments)]
fn run_granted(
    d: &Daemon,
    id: u64,
    held: mason_resources::Held,
    th: mason_daemon::watch::Thresholds,
    cmd: &[String],
    task: Option<u64>,
    outer: Option<&str>,
    uses: &BTreeMap<String, u32>,
) -> Result<i32, String> {
    let began = Instant::now();
    let now_held = held_with(outer, uses);
    let status = run_watched(d, &cmd[0], &cmd[1..], th, task.is_some(), &now_held);
    drop(held);
    // A command that finished and succeeded tells the daemon how long it took (s400).
    let body = if status.as_ref().is_ok_and(|s| s.success()) {
        json!({
            "cmd": cmd, "cwd": cwd(), "task": task,
            "ran_ms": began.elapsed().as_millis() as u64,
        })
    } else {
        json!({})
    };
    let stopped = release_lease(d, id, &body);
    if let Some(why) = stopped {
        eprintln!("mason: {why}");
        return Ok(match status {
            Ok(s) => s.code().filter(|c| *c != 0).unwrap_or(128 + signal_of(&s)),
            Err(_) => 1,
        });
    }
    match status {
        Ok(s) => Ok(s.code().unwrap_or(128 + signal_of(&s))),
        Err(e) => Err(format!("cannot run `{}`: {e}", cmd[0])),
    }
}

/// Run the child; with thresholds set, watch its process tree for silence (stopped
/// descendants continued, a silent tree killed unless something in it waits on a
/// lease). The child's output goes straight to the terminal, so only CPU movement
/// counts as progress here.
fn run_watched(
    d: &Daemon,
    prog: &str,
    args: &[String],
    th: mason_daemon::watch::Thresholds,
    is_task: bool,
    held: &str,
) -> std::io::Result<std::process::ExitStatus> {
    use mason_daemon::watch::{tick, Action, State};
    if !is_task {
        return Command::new(prog)
            .args(args)
            .env("MASON_HELD", held)
            .status();
    }
    let mut cmd = Command::new(prog);
    cmd.args(args).env("MASON_HELD", held);
    let mut child = mason_platform::process::spawn_group(&mut cmd)?;
    let root = child.id();
    let tick_every = std::env::var("MASON_WATCH_TICK_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(Duration::from_secs(5), Duration::from_millis);
    let mut st = State::new(mason_daemon::daemon::now_ms());
    let mut last = Instant::now();
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(50));
        // With no thresholds the group is only there so the daemon can stop it (s688).
        if th.off() || last.elapsed() < tick_every {
            continue;
        }
        last = Instant::now();
        let now = mason_daemon::daemon::now_ms();
        // Only the daemon knows who waits for a turn: a tree with one of them in it is not stuck.
        // Processes the daemon holds stopped for heat are among them, and listed as `held`:
        // never continued here.
        let reply = d.call("GET", "/stall/waiting", None).ok();
        let pids_of = |k: &str| -> std::collections::HashSet<u32> {
            reply
                .as_ref()
                .map(|v| {
                    v[k].as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|p| p.as_u64().map(|p| p as u32))
                        .collect()
                })
                .unwrap_or_default()
        };
        let (waiting, held) = (pids_of("pids"), pids_of("held"));
        let procs = mason_daemon::hung::read_ps();
        match tick(&mut st, &th, now, &procs, root, 0, &waiting) {
            Some(Action::Cont(pids)) => {
                let n = mason_daemon::watch::unheld(pids, &held)
                    .iter()
                    .filter(|p| mason_daemon::watch::cont(**p))
                    .count();
                if n > 0 {
                    eprintln!("mason: no CPU for a while; sent SIGCONT to {n} stopped process(es)");
                    let _ = d.call("POST", "/stall/event", Some(&json!({"event": "cont"})));
                }
            }
            Some(Action::Kill(silent)) => {
                eprintln!("mason: {}", mason_daemon::watch::stalled_text(silent));
                let _ = d.call("POST", "/stall/event", Some(&json!({"event": "kill"})));
                mason_daemon::watch::kill_group(root);
                return child.wait();
            }
            Some(Action::Spared | Action::Dump(_)) | None => {}
        }
    }
}

/// Hold `uses` for a process's life: print `granted` once the resources are
/// ours, then keep them until stdin closes or `pid` exits. A signal ends the
/// process and the kernel frees the locks at once; the daemon then drops the
/// lease, so no handler is needed.
pub fn hold(
    d: &Daemon,
    uses: BTreeMap<String, u32>,
    label: &str,
    pid: Option<u32>,
    outside: &OutsideArgs,
) -> Result<(), String> {
    use std::io::{Read, Write};
    let pipeline = &outside.pipeline;
    let (id, held, _) = acquire(d, &uses, label, None, Some(outside), &[], pipeline, false)
        .map_err(Acquire::text)?;
    println!("granted");
    let _ = std::io::stdout().flush();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut sink = [0u8; 256];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        let _ = tx.send(());
    });
    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
        rx.recv_timeout(Duration::from_millis(150))
    {
        if pid.is_some_and(|p| !process_alive(p)) {
            break;
        }
    }
    drop(held);
    let _ = release_lease(d, id, &json!({}));
    Ok(())
}

fn process_alive(pid: u32) -> bool {
    // A process we may not signal (EPERM) still exists.
    mason_platform::process::exists(pid)
}

fn signal_of(s: &std::process::ExitStatus) -> i32 {
    mason_platform::process::exit_signal(s).unwrap_or(1)
}

fn ago(now: u64, since: u64) -> String {
    let s = now.saturating_sub(since) / 1000;
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// The CPU line of `mason resources`: the reading, where it came from, and
/// how many reads have failed.
pub fn cpu_line(cpu: &Value, max: u64) -> String {
    let source = cpu["source"].as_str();
    let failed = cpu["failed_reads"].as_u64().unwrap_or(0);
    let tail = match source {
        Some(s) if failed > 0 => format!(" [source {s}, {failed} failed reads]"),
        Some(s) => format!(" [source {s}]"),
        None => String::new(),
    };
    match (cpu["busy_pct"].as_u64(), source) {
        (Some(b), Some("loadavg")) => format!(
            "cpu {b}% busy (load average; the CPU reading is missing), a compile starts below {max}%{tail}"
        ),
        (Some(b), Some("assumed-busy")) => format!(
            "cpu assumed {b}% busy (nothing is readable, so new compiles wait), a compile starts below {max}%{tail}"
        ),
        (Some(b), _) => format!("cpu {b}% busy, a compile starts below {max}%{tail}"),
        (None, _) => format!(
            "cpu unknown (this daemon reports no reading), a compile starts below {max}% (no gate now)"
        ),
    }
}

/// The thermal reading: speed limit, die temperature and power-limit state, and why work is
/// held. `None` without a thermal gate or any reading.
pub fn thermal_line(cpu: &Value) -> Option<String> {
    let speed = cpu["thermal_speed_pct"].as_u64();
    let die = cpu["thermal_die_c"].as_f64();
    let limited = cpu["thermal_power_limited_ms"].as_u64();
    if speed.is_none() && die.is_none() {
        return None;
    }
    let mut parts = vec![];
    if let Some(s) = speed {
        parts.push(format!("speed limit {s}%"));
    }
    if let Some(c) = die {
        let max = cpu["thermal_max_c"].as_u64().filter(|m| *m > 0);
        parts.push(match max {
            Some(m) => format!("die {c:.0} °C (holds at {m})"),
            None => format!("die {c:.0} °C"),
        });
    }
    match limited {
        Some(0) => parts.push("not power limited".into()),
        Some(ms) => parts.push(format!("power limited for {} s", ms / 1000)),
        None => {}
    }
    let why = match cpu["thermal_why"].as_str() {
        Some(w) => format!("; holding new compiles and tests: {w}"),
        None => String::new(),
    };
    Some(format!("thermal {}{why}", parts.join(", ")))
}

/// One line of `mason cpu`: `#287  23.4%  Scheduler: ...`.
pub fn share_line(s: &Value) -> String {
    let pm = s["permille"].as_u64().unwrap_or(0);
    let label = s["label"].as_str().unwrap_or("?");
    let title = s["title"].as_str().unwrap_or("");
    let line = format!("{label:<8} {:>4}.{}%  {title}", pm / 10, pm % 10);
    line.trim_end().to_string()
}

pub fn cpu(d: &Daemon, json_out: bool) -> Result<(), String> {
    let v = d.call("GET", "/cpu", None).map_err(say)?;
    if json_out {
        println!("{v:#}");
        return Ok(());
    }
    // proto3 JSON leaves out a zero: no `busyPermille` in a reading means idle.
    let busy = v["busyPermille"]
        .as_i64()
        .unwrap_or(if v["sampledMs"].is_null() { -1 } else { 0 });
    if busy < 0 {
        println!("CPU use is not being read");
        return Ok(());
    }
    println!(
        "CPU {}.{}% busy, {} cores",
        busy / 10,
        busy % 10,
        v["cores"].as_u64().unwrap_or(0)
    );
    for s in v["shares"].as_array().into_iter().flatten() {
        println!("{}", share_line(s));
    }
    Ok(())
}

pub fn show(d: &Daemon, json_out: bool) -> Result<(), String> {
    let v = d.call("GET", "/resources", None).map_err(say)?;
    if json_out {
        println!("{v:#}");
        return Ok(());
    }
    let now = v["now_ms"].as_u64().unwrap_or(0);
    println!("Resources");
    for f in v["flow"].as_array().into_iter().flatten() {
        println!(
            "  flow gate {}: {} waiting downstream, {} runner request(s) for {} slot(s): {}",
            f["project"].as_str().unwrap_or("?"),
            f["waiting"],
            f["demand"],
            f["pool"],
            f["held"].as_str().unwrap_or("admitting")
        );
    }
    for r in v["resources"].as_array().into_iter().flatten() {
        println!(
            "  {:<18} {:<8} {}/{} in use",
            r["name"].as_str().unwrap_or("?"),
            r["kind"].as_str().unwrap_or("?"),
            r["used"],
            r["limit"]
        );
        if r["name"].as_str() == Some("gha") {
            if let Some(l) = gha_line(&v["gha"], now) {
                println!("      {l}");
            }
            for l in gha_run_lines(&v["gha"]) {
                println!("      {l}");
            }
            for l in gha_waiter_lines(&v["gha"], now) {
                println!("      {l}");
            }
        } else if r["name"].as_str() == Some("gha-macos") {
            for l in gha_waiter_lines(&v["gha"], now)
                .into_iter()
                .filter(|l| l.contains("gha-macos"))
            {
                println!("      {l}");
            }
        }
        for l in node_pool_lines(&r["node"], now) {
            println!("      {l}");
        }
        if let Some(name) = r["name"].as_str().filter(|n| n.starts_with("node:")) {
            for l in node_count_lines(&v["nodes"], name) {
                println!("      {l}");
            }
        }
        for (i, s) in r["slots"].as_array().into_iter().flatten().enumerate() {
            if let Some(by) = s["held_by"].as_str() {
                println!(
                    "      slot {i}: held by {by} for {}",
                    ago(now, s["since_ms"].as_u64().unwrap_or(0))
                );
            }
        }
    }
    let by_class = holder_class_lines(&v, now);
    if !by_class.is_empty() {
        println!("Holders by work class");
        for l in by_class {
            println!("  {l}");
        }
    }
    if let Some(l) = github_api_line(&v["github_api"], now) {
        println!("  {l}");
    }
    if let Some(max) = v["cpu"]["compile_max_pct"].as_u64() {
        println!("  {}", cpu_line(&v["cpu"], max));
    }
    if let Some(l) = thermal_line(&v["cpu"]) {
        println!("  {l}");
    }
    if let Some(f) = v["memory"]["floor_mb"].as_u64() {
        println!("  memory floor {f} MB ({} MB free)", v["memory"]["free_mb"]);
    }
    println!("Gates (mason resources gate <name> <value>)");
    for l in gate_lines(&v["gates"]) {
        println!("  {l}");
    }
    let outside = outside_lines(&v, now);
    if !outside.is_empty() {
        println!("Another pipeline's work");
        for l in outside {
            println!("  {l}");
        }
    }
    let proxy = proxy_lines(&v["proxy"]);
    if !proxy.is_empty() {
        println!("Provider proxy (queued tasks waiting for a session)");
        for l in proxy {
            println!("  {l}");
        }
    }
    let waiting = v["waiting"].as_array().cloned().unwrap_or_default();
    if waiting.is_empty() {
        println!("Nothing is waiting.");
    } else {
        println!("Waiting, in line order");
        for w in waiting {
            println!("  {}", waiter_line(&w));
        }
    }
    Ok(())
}

/// A node pool's holders and waiters (`node` of a `node:` resource), in line order: who holds each
/// unit and what kind of work it is, then what waits and in which rank, a landing batch first.
/// `, class test`: the work class of a holder or waiter, when the daemon says it.
fn class_suffix(h: &Value) -> String {
    h["class"]
        .as_str()
        .map_or(String::new(), |c| format!(", class {c}"))
}

/// One line per holder with its work class (#3121): `holders` of `GET /resources`.
pub fn holder_class_lines(v: &Value, now: u64) -> Vec<String> {
    v["holders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| h["pipeline"].is_null())
        .filter_map(|h| {
            let class = h["class"].as_str()?;
            let uses: Vec<String> = h["uses"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, n)| format!("{k} x{n}"))
                .collect();
            let waits: Vec<&str> = h["waiting_for"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let waits = match waits.is_empty() {
                true => String::new(),
                false => format!("; its task is also waiting for {}", waits.join(", ")),
            };
            Some(format!(
                "{} [{class}]: {} for {}{waits}",
                h["label"].as_str().unwrap_or("?"),
                uses.join(", "),
                ago(now, h["since_ms"].as_u64().unwrap_or(0))
            ))
        })
        .collect()
}

pub fn node_pool_lines(n: &Value, now: u64) -> Vec<String> {
    let mut out = vec![];
    for h in n["holders"].as_array().into_iter().flatten() {
        out.push(format!(
            "held by {} ({}{}) for {}",
            h["label"].as_str().unwrap_or("?"),
            h["kind"].as_str().unwrap_or("?"),
            class_suffix(h),
            ago(now, now.saturating_sub(h["held_ms"].as_u64().unwrap_or(0)))
        ));
    }
    for w in n["waiting"].as_array().into_iter().flatten() {
        out.push(format!(
            "waiting #{}: {} ({}{}) for {}",
            w["position"],
            w["label"].as_str().unwrap_or("?"),
            w["kind"].as_str().unwrap_or("?"),
            class_suffix(w),
            ago(
                now,
                now.saturating_sub(w["waited_ms"].as_u64().unwrap_or(0))
            )
        ));
    }
    out
}

/// One line for each queued task the provider proxy has looked at: `#12 -> work (skipped
/// first: held: ...)`, or `#12 waits (first: full: no free session; second: ...)`.
/// What the broker holds of a node's units and what the node itself runs, and any unit released
/// for having no job on the node (#2523).
pub fn node_count_lines(nodes: &Value, resource: &str) -> Vec<String> {
    let Some(n) = nodes
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["resource"].as_str() == Some(resource))
    else {
        return vec![];
    };
    let own = match (n["node_running"].as_u64(), n["node_max"].as_u64()) {
        (Some(r), Some(m)) => format!("node runs {r} of {m} jobs"),
        _ => "node does not say".to_string(),
    };
    let mut out = vec![format!(
        "{}: broker holds {}, {own}",
        n["name"].as_str().unwrap_or("?"),
        n["broker_used"]
    )];
    if let Some(g) = n["gap"].as_str() {
        out.push(format!(
            "{}{g}",
            if n["gap_notice"] == true {
                "notice: "
            } else {
                ""
            }
        ));
    }
    for j in n["jobs"].as_array().into_iter().flatten() {
        let task = j["task"]
            .as_u64()
            .map_or(String::new(), |t| format!(" #{t}"));
        out.push(format!(
            "  {}{task} {} {} ({}){}{}",
            j["kind"].as_str().unwrap_or("?"),
            j["phase"].as_str().unwrap_or(""),
            j["project"].as_str().unwrap_or(""),
            j["id"].as_str().unwrap_or("?"),
            if j["held"] == true { "" } else { " not held" },
            if j["quiet"] == true {
                format!(" quiet {} s", j["quiet_s"])
            } else {
                String::new()
            },
        ));
    }
    for r in n["released"].as_array().into_iter().flatten() {
        out.push(format!(
            "released {} unit(s) held by {}: {}",
            r["units"],
            r["holder"].as_str().unwrap_or("?"),
            r["why"].as_str().unwrap_or("")
        ));
    }
    out
}

pub fn proxy_lines(p: &Value) -> Vec<String> {
    p.as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let skipped: Vec<String> = r["skipped"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| {
                    format!(
                        "{}: {}",
                        s["account"].as_str().unwrap_or("?"),
                        s["why"].as_str().unwrap_or("?")
                    )
                })
                .collect();
            let skipped = skipped.join("; ");
            match r["account"].as_str() {
                Some(a) if skipped.is_empty() => format!("#{} -> {a}", r["task"]),
                Some(a) => format!("#{} -> {a} (skipped {skipped})", r["task"]),
                None => format!("#{} waits ({skipped})", r["task"]),
            }
        })
        .collect()
}

/// One line for each run holding runner units: its task, and whether anything will still
/// collect it (#823).
pub fn gha_run_lines(g: &Value) -> Vec<String> {
    g["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let task = r["task"]
                .as_u64()
                .map_or("no task".to_string(), |t| format!("#{t}"));
            format!(
                "run {} ({task}, {}): {}",
                r["label"].as_str().unwrap_or("?"),
                r["kind"]
                    .as_str()
                    .filter(|k| !k.is_empty())
                    .unwrap_or("run"),
                match (r["wanted"].as_bool().unwrap_or(true), r["state"].as_str()) {
                    (false, _) => "not wanted, being cancelled".to_string(),
                    (true, Some("queued")) => "wanted, queued at GitHub".to_string(),
                    (true, Some("waiting")) =>
                        "wanted, queued at GitHub and not counted: the pool is full".to_string(),
                    _ => "wanted".to_string(),
                }
            )
        })
        .collect()
}

/// The GitHub REST quota (`github_api`): `GitHub API  1234/5000 left, resets 07:39 (charged last
/// 10 min: remote-run 410, ...)`, or `GitHub API  exhausted until 07:39: polling paused`. `None`
/// before any request has been answered.
pub fn github_api_line(g: &Value, _now: u64) -> Option<String> {
    let reset = g["reset_ms"].as_u64()?;
    let at = crate::local_clock(reset);
    if g["exhausted"].as_bool() == Some(true) {
        return Some(format!("GitHub API  exhausted until {at}: polling paused"));
    }
    let who: Vec<String> = g["recent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(format!(
                "{} {}",
                r["name"].as_str()?,
                r["charged"].as_u64()?
            ))
        })
        .collect();
    let mins = g["window_s"].as_u64().unwrap_or(600) / 60;
    let spent = if who.is_empty() {
        String::new()
    } else {
        format!(" (charged last {mins} min: {})", who.join(", "))
    };
    Some(format!(
        "GitHub API  {}/{} left, resets {at}{spent}",
        g["remaining"].as_u64()?,
        g["limit"].as_u64()?
    ))
}

/// The `gha` pool's split (#766, #819): `MASON 11, other 5 running, 2 queued (mason CI 5 running,
/// star pr-gate 2 queued), ceiling 20; macOS: other 2 running, 0 queued, ceiling 5`, then what is not counted or how old the count is.
/// "GitHub: 19 jobs running, 2 queued (MASON's runs); held 19; run 5 (#9 check): held 8, jobs 3"
/// from the `github` object the daemon reads off GitHub's job list; `None` before its first
/// look.
pub fn github_jobs_text(gh: &Value) -> Option<String> {
    if !gh.is_object() {
        return None;
    }
    let mut line = format!(
        "GitHub: {} jobs running, {} queued (MASON's runs); held {}",
        gh["running"].as_u64().unwrap_or(0),
        gh["queued"].as_u64().unwrap_or(0),
        gh["held"].as_u64().unwrap_or(0)
    );
    for m in gh["mismatches"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(gh["unowned"].as_array().into_iter().flatten())
    {
        line.push_str(&format!("; {}", m.as_str().unwrap_or("?")));
    }
    Some(line)
}

pub fn gha_line(g: &Value, now: u64) -> Option<String> {
    let mason = g["mason"].as_u64()?;
    let other = g["other"].as_u64().unwrap_or(0);
    let label = g["other_label"].as_str().unwrap_or("");
    let any = other + g["other_queued"].as_u64().unwrap_or(0);
    let label = if label.is_empty() || any == 0 {
        String::new()
    } else {
        format!(" ({label})")
    };
    let queued = g["other_queued"].as_u64().unwrap_or(0);
    let queued = if queued > 0 {
        format!(", {queued} queued")
    } else {
        String::new()
    };
    let mut line = format!(
        "MASON {mason}, other {other} running{queued}{label}, ceiling {}",
        g["ceiling"].as_u64().unwrap_or(0)
    );
    if let Some(n) = g["landing_units"].as_u64().filter(|n| *n > 0) {
        line.push_str(&format!("; {n} kept for landing"));
    }
    if let Some(share) = g["full_share_pct"].as_u64() {
        line.push_str(&format!("; full CI share {share}%"));
        match g["full_deferred"].as_str() {
            Some(why) => line.push_str(&format!(" (a full run is deferred: {why})")),
            None => line.push_str(" (a full run may start)"),
        }
    }
    let mq = g["mason_queued"].as_u64().unwrap_or(0);
    let mw = g["adopt_waiting"].as_u64().unwrap_or(0);
    if mq > 0 || mw > 0 {
        line.push_str(&format!(
            "; of MASON's runs {mq} queued at GitHub (counted), {mw} queued and waiting (not counted)"
        ));
    }
    if let Some(t) = github_jobs_text(&g["github"]) {
        line.push_str(&format!("; {t}"));
    }
    for r in g["full_runs"].as_array().into_iter().flatten() {
        line.push_str(&format!(
            "; full run {} holds up to {} units, for {} min",
            r["schedule"].as_str().unwrap_or("?"),
            r["units_at_most"].as_u64().unwrap_or(0),
            r["running_ms"].as_u64().unwrap_or(0) / 60_000
        ));
    }
    if g["macos"].is_object() {
        line.push_str(&format!(
            "; macOS: other {} running, {} queued, ceiling {}",
            g["macos"]["other"].as_u64().unwrap_or(0),
            g["macos"]["other_queued"].as_u64().unwrap_or(0),
            g["macos"]["ceiling"].as_u64().unwrap_or(0)
        ));
    }
    let not: Vec<&str> = g["not_counted"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !not.is_empty() {
        line.push_str(&format!("; not counted: {}", not.join(", ")));
    }
    if g["stale"].as_bool() == Some(true) {
        let age = match g["read_at_ms"].as_u64().filter(|t| *t > 0) {
            Some(t) => format!("{} s old", now.saturating_sub(t) / 1000),
            None => "unread".to_string(),
        };
        line.push_str(&format!("; GitHub could not be read, count is {age}"));
    }
    Some(line)
}

/// The requests waiting for runner units, in line order (#818): `1. landing batch #7: 3 gha,
/// waited 4m`. The same list backs `gha-macos`, where only those that ask for it are shown.
pub fn gha_waiter_lines(g: &Value, now: u64) -> Vec<String> {
    g["waiters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| {
            let uses: Vec<String> = w["uses"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, n)| format!("{n} {k}"))
                .collect();
            format!(
                "{}. {} {}: {}, waited {}",
                w["position"],
                w["kind"].as_str().unwrap_or("?"),
                w["label"].as_str().unwrap_or("?"),
                uses.join(" + "),
                ago(
                    now,
                    now.saturating_sub(w["waited_ms"].as_u64().unwrap_or(0))
                )
            )
        })
        .collect()
}

/// One waiter of `mason resources`: an outside pipeline's reads
/// `starpipe #483 develop: waiting for llm:claude (2 ahead)`.
pub fn waiter_line(w: &Value) -> String {
    let label = w["label"].as_str().unwrap_or("?");
    let why = w["explain"].as_str().unwrap_or("");
    let gone = w["abandoned"]
        .as_str()
        .map(|a| format!(" [abandoned: {a}]"))
        .unwrap_or_default();
    let why = format!("{why}{gone}");
    let why = why.as_str();
    if w["pipeline"].is_string() {
        format!("{label}: {why}")
    } else {
        format!("{label} {why}")
    }
}

/// The holders and waiters that belong to another pipeline, for
/// `mason resources` and `mason status`.
pub fn outside_lines(v: &Value, now: u64) -> Vec<String> {
    let mut out = vec![];
    for h in v["holders"].as_array().into_iter().flatten() {
        if h["pipeline"].is_string() {
            let uses: Vec<&str> = h["uses"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys().map(String::as_str))
                .collect();
            out.push(format!(
                "{}: holding {} for {}",
                h["label"].as_str().unwrap_or("?"),
                uses.join(", "),
                ago(now, h["since_ms"].as_u64().unwrap_or(0))
            ));
        }
    }
    for w in v["waiting"].as_array().into_iter().flatten() {
        if w["pipeline"].is_string() {
            out.push(waiter_line(w));
        }
    }
    out
}

pub fn limit(d: &Daemon, name: &str, units: u32) -> Result<(), String> {
    d.call(
        "POST",
        "/resources/limit",
        Some(&json!({"resource": name, "units": units})),
    )
    .map_err(say)?;
    println!("{name} limit is now {units}. Anything running keeps running; new work waits until the count falls.");
    Ok(())
}

/// Change a compile gate while masond runs, or (`None`) go back to resources.toml.
pub fn gate(d: &Daemon, name: &str, value: Option<i64>) -> Result<(), String> {
    d.call(
        "POST",
        "/resources/gate",
        Some(&json!({"name": name, "value": value})),
    )
    .map_err(say)?;
    match value {
        Some(v) => println!("{name} is now {v}, kept across restarts. `mason resources gate {name} --reset` goes back."),
        None => println!("{name} is back to resources.toml, or the default."),
    }
    Ok(())
}

/// Where each gate's value came from, for `mason resources`.
pub fn gate_lines(gates: &Value) -> Vec<String> {
    gates
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| {
            let name = g["name"].as_str().unwrap_or("?");
            let value = g["value"]
                .as_i64()
                .map_or("none".to_string(), |v| v.to_string());
            match g["source"].as_str().unwrap_or("default") {
                "runtime" => format!(
                    "{name:<20} {value:<6} set at runtime; `mason resources gate {name} --reset` goes back"
                ),
                s => format!("{name:<20} {value:<6} {s}"),
            }
        })
        .collect()
}

/// Commands the optional agent hook routes through the queue.
pub(crate) const WRAPPED: &[&str] = &[
    "cargo",
    "xcodebuild",
    "swift",
    "gradle",
    "./gradlew",
    "make",
    "cmake",
    "ninja",
    "pytest",
];

/// The optional Claude Code `PreToolUse` hook for Bash: reads the hook input on
/// stdin and, for a build or test command, answers with the same command run
/// under `mason run --needs compile`. It allows the rewritten command rather than
/// asking: a prompt for every build stalled long agent sessions until the owner came
/// back to click it (owner's decision, 2026-11-23). The rewrite is what matters: the
/// build still waits for a `compile` slot. Anything else is left alone (no output).
#[cfg(test)]
pub fn hook_bash(input: &str, needs: &str, mason: &str) -> Option<Value> {
    crate::hookbash::run(input, needs, mason, &crate::hookbash::Ctx::default())
}

/// `cargo` subcommands that compile nothing, so need no slot.
pub(crate) const CARGO_NO_COMPILE: &[&str] = &[
    "fmt",
    "metadata",
    "tree",
    "clean",
    "version",
    "--version",
    "-V",
    "locate-project",
    "pkgid",
    "search",
    "help",
];

/// `/usr/bin/timeout` is `timeout`.
pub(crate) fn base_name(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

/// Where the tool a command part runs starts, past variable assignments and the commands that
/// run another command (`timeout 590 cargo check`, `nice -n 10 cargo build`, `env A=1 cargo
/// test`, `time cargo test`). On 2026-11-28 an agent's `timeout 590 cargo check` went past the
/// compile queue while sixteen agents shared a heat-throttled coordinator.
pub(crate) fn tool_start(words: &[&str]) -> usize {
    let assignment = |w: &str| w.contains('=') && !w.starts_with('=') && !w.starts_with('-');
    let mut i = 0;
    loop {
        while words.get(i).is_some_and(|w| assignment(w)) {
            i += 1;
        }
        let Some(w) = words.get(i).map(|w| base_name(w)) else {
            return i;
        };
        if !matches!(
            w,
            "timeout"
                | "gtimeout"
                | "nice"
                | "env"
                | "xargs"
                | "time"
                | "command"
                | "exec"
                | "nohup"
                | "stdbuf"
                | "caffeinate"
        ) {
            return i;
        }
        i += 1;
        while let Some(o) = words.get(i).filter(|o| o.starts_with('-')) {
            i += 1 + usize::from(option_takes_next(w, o));
        }
        // `timeout`'s duration comes before the command.
        if matches!(w, "timeout" | "gtimeout")
            && words
                .get(i)
                .is_some_and(|d| d.starts_with(|c: char| c.is_ascii_digit()))
        {
            i += 1;
        }
        i = i.min(words.len());
    }
}

/// Whether `option` of the command runner `wrapper` takes the next word as its value. `env -S`
/// is left out: what follows it is the command.
pub(crate) fn option_takes_next(wrapper: &str, option: &str) -> bool {
    let with_value: &[&str] = match base_name(wrapper) {
        "timeout" | "gtimeout" => &["-k", "-s", "--kill-after", "--signal"],
        "nice" => &["-n", "--adjustment"],
        "env" => &["-u", "-C", "-P", "--unset", "--chdir"],
        "xargs" => &["-n", "-I", "-L", "-P", "-s", "-d", "-E", "-a"],
        "sudo" => &[
            "-u", "-g", "-h", "-p", "-r", "-t", "-C", "-D", "-R", "-T", "-U", "--user", "--group",
            "--host", "--prompt", "--role", "--type", "--chdir",
        ],
        "time" => &["-o", "-f", "--output", "--format"],
        "exec" => &["-a"],
        "stdbuf" => &["-i", "-o", "-e", "--input", "--output", "--error"],
        "caffeinate" => &["-t", "-w"],
        _ => &[],
    };
    if option.starts_with("--") {
        return with_value.contains(&option);
    }
    // In a bundle (`-vs KILL`) the first letter that takes a value takes the rest of the word.
    let mut letters = option.chars().skip(1);
    let takes = |c: char| with_value.iter().any(|v| v.len() == 2 && v.ends_with(c));
    letters.by_ref().any(takes) && letters.next().is_none()
}

/// The parts of a command line between `& | ; ( ) { }` and newlines, leaving
/// whatever is inside quotes (or escaped) in the word it belongs to.
pub(crate) fn split_unquoted(command: &str) -> Vec<String> {
    let (mut parts, mut cur) = (vec![], String::new());
    let (mut single, mut double, mut escaped) = (false, false, false);
    for c in command.chars() {
        if escaped {
            escaped = false;
            cur.push(c);
            continue;
        }
        match c {
            '\\' if !single => {
                escaped = true;
                cur.push(c);
            }
            '\'' if !double => {
                single = !single;
                cur.push(c);
            }
            '"' if !single => {
                double = !double;
                cur.push(c);
            }
            '&' | '|' | ';' | '\n' | '(' | ')' | '{' | '}' if !single && !double => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_gha_line_says_how_many_units_are_kept_for_landing() {
        let g = serde_json::json!({"mason": 3, "ceiling": 20, "landing_units": 2});
        let line = super::gha_line(&g, 0).unwrap();
        assert!(line.contains("; 2 kept for landing"), "{line}");
        let none = serde_json::json!({"mason": 3, "ceiling": 20, "landing_units": 0});
        assert!(!super::gha_line(&none, 0)
            .unwrap()
            .contains("kept for landing"));
    }

    #[test]
    fn a_node_that_runs_more_than_the_broker_holds_lists_its_jobs_and_the_gap() {
        let nodes = serde_json::json!([{
            "name": "marmot", "resource": "node:n1", "broker_used": 1,
            "node_running": 3, "node_max": 10,
            "gap": "marmot runs 3 jobs, broker holds 1: 2 not held (suite #2651 cargo-workspace)",
            "gap_notice": true,
            "jobs": [
                {"id": "t2650r1", "kind": "suite", "task": 2650, "phase": "cargo-workspace",
                 "project": "mason", "held": true, "quiet": false},
                {"id": "t2651r1", "kind": "suite", "task": 2651, "phase": "cargo-workspace",
                 "project": "mason", "held": false, "quiet": true, "quiet_s": 700},
            ],
        }]);
        let l = node_count_lines(&nodes, "node:n1");
        assert!(
            l[1].starts_with("notice: marmot runs 3 jobs, broker holds 1: 2 not held"),
            "{l:?}"
        );
        assert!(l[2].ends_with("(t2650r1)"), "{l:?}");
        assert!(l[3].contains("not held quiet 700 s"), "{l:?}");
    }

    use super::*;

    #[test]
    fn a_holder_line_says_what_its_task_is_also_waiting_for() {
        let row = |waiting_for: Value| {
            serde_json::json!({"holders": [{"label": "#1 test", "pipeline": null, "class": "test",
                "since_ms": 0, "uses": {"test-suite": 1}, "waiting_for": waiting_for}]})
        };
        let line = holder_class_lines(&row(serde_json::json!(["test-suite"])), 0).remove(0);
        assert!(
            line.ends_with("; its task is also waiting for test-suite"),
            "{line}"
        );
        let line = holder_class_lines(&row(serde_json::json!([])), 0).remove(0);
        assert!(!line.contains("waiting"), "{line}");
    }

    /// A daemon that answers from a list, and a clock that only moves when the waiter sleeps.
    /// When the list runs out, every further call finds no daemon.
    #[derive(Default)]
    struct Scripted {
        answers: std::collections::VecDeque<Result<Value, CallError>>,
        asked: Vec<(String, Option<Value>)>,
        said: Vec<String>,
        clock: Duration,
    }

    impl Scripted {
        fn new(answers: Vec<Result<Value, CallError>>) -> Self {
            Scripted {
                answers: answers.into(),
                ..Default::default()
            }
        }
    }

    impl Link for Scripted {
        fn call(
            &mut self,
            method: &str,
            path: &str,
            body: Option<&Value>,
        ) -> Result<Value, CallError> {
            self.asked.push((format!("{method} {path}"), body.cloned()));
            self.answers
                .pop_front()
                .unwrap_or_else(|| Err(CallError::NotRunning("masond is not running".into())))
        }
        fn parent_gone(&mut self) -> bool {
            false
        }
        fn now(&mut self) -> Duration {
            self.clock
        }
        fn sleep(&mut self, d: Duration) {
            self.clock += d;
        }
        fn say(&mut self, line: &str) {
            self.said.push(line.to_string());
        }
    }

    #[test]
    fn a_waiting_run_asks_again_after_the_daemon_restarts() {
        let down = || Err(CallError::NotRunning("refused".into()));
        for resumed in [true, false] {
            let mut d = Scripted::new(vec![
                Ok(json!({"id": 11, "since_ms": 5000})),
                Ok(json!({"state": "waiting", "explain": "1st in line"})),
                down(),
                Err(CallError::Io("closed".into())),
                Ok(json!({"state": "gone", "stale_epoch": true})),
                down(),
                // An old daemon says nothing of `resumed`.
                Ok(if resumed {
                    json!({"id": 22, "since_ms": 5000, "resumed": true})
                } else {
                    json!({"id": 22})
                }),
                Ok(json!({"state": "granted"})),
            ]);
            let g = wait_for_grant(&mut d, json!({"label": "x"})).unwrap();
            assert_eq!(g.id, 22);
            let posts: Vec<&Value> = d
                .asked
                .iter()
                .filter(|(c, _)| c == "POST /leases")
                .map(|(_, b)| b.as_ref().unwrap())
                .collect();
            assert_eq!(posts.len(), 3);
            assert!(posts[0].get("resume").is_none());
            for p in &posts[1..] {
                assert_eq!(p["resume"], json!({"lease": 11, "since_ms": 5000}));
                assert_eq!(p["label"], "x");
            }
            let restarting = |l: &&String| l.contains("restarting");
            assert_eq!(d.said.iter().filter(restarting).count(), 2, "{:?}", d.said);
            assert_eq!(
                d.said.iter().any(|l| l.contains("queued at the end")),
                !resumed,
                "{:?}",
                d.said
            );
        }
    }

    #[test]
    fn a_daemon_that_stays_away_is_not_reported_as_a_failed_command() {
        let mut d = Scripted::new(vec![Ok(json!({"id": 11, "serve_deadline_s": 30}))]);
        let got = wait_for_grant(&mut d, json!({}));
        assert!(d.clock > Duration::from_secs(30) + AWAY_MARGIN);
        assert!(d.clock < Duration::from_secs(30) + AWAY_MARGIN + Duration::from_secs(2));
        match &got {
            Err(Acquire::Away(why)) => assert!(why.contains("was not run"), "{why}"),
            _ => panic!("{got:?}"),
        }
        let code = after_open(got.map(|_| ()), |()| panic!("the command must not run"));
        assert_eq!(code, Ok(AWAY_EXIT));
        // With no daemon to begin with it fails at once, as before.
        let mut d = Scripted::new(vec![]);
        assert!(matches!(
            wait_for_grant(&mut d, json!({})),
            Err(Acquire::Failed(_))
        ));
        assert_eq!(d.asked.len(), 1);
    }

    #[test]
    fn a_refused_open_exits_with_the_refusal_code_and_never_runs_the_command() {
        let why = "refused: this needs `test-suite`, whose limit is 0 here, and this Mac only \
                   coordinates ([nodes] coordinator_only)";
        let mut ran = false;
        let opened: Result<(), Acquire> =
            Err(Acquire::from_call(CallError::Api(409, why.to_string())));
        let code = after_open(opened, |()| {
            ran = true;
            Ok(0)
        });
        assert_eq!(code, Ok(REFUSED_EXIT));
        assert!(!ran, "the command must not run");
        // The refusal is not any other failure, and other failures stay errors.
        let other = after_open(
            Err::<(), _>(Acquire::from_call(CallError::Api(400, "bad".into()))),
            |()| Ok(0),
        );
        assert_eq!(other, Err("bad (HTTP 400)".to_string()));
        // A granted request runs its command and returns its code.
        assert_eq!(after_open(Ok(()), |()| Ok(3)), Ok(3));
    }

    #[test]
    fn a_class_the_enclosing_run_holds_is_not_queued_for_again() {
        let uses = |spec: &str| parse_needs(spec).unwrap();
        assert!(already_held(Some("compile"), &uses("compile")));
        assert!(already_held(
            Some("llm:claude, compile"),
            &uses("compile=2")
        ));
        assert!(!already_held(Some("llm:claude"), &uses("compile")));
        // Every class asked for must be held, or the request goes to the queue whole.
        assert!(!already_held(Some("compile"), &uses("compile,gradle")));
        assert!(!already_held(None, &uses("compile")));
        assert!(!already_held(Some(""), &uses("compile")));
        // A command that holds the machine holds every class there is.
        assert!(already_held(Some("exclusive"), &uses("compile")));
        assert!(already_held(Some("exclusive"), &uses("compile,gradle")));
        assert!(already_held(Some("exclusive"), &uses("exclusive")));
        assert_eq!(held_with(None, &uses("compile")), "compile");
        assert_eq!(held_with(Some("compile"), &uses("compile")), "compile");
        assert_eq!(
            held_with(Some("llm:claude"), &uses("compile,gradle")),
            "llm:claude,compile,gradle"
        );
    }

    #[test]
    fn the_github_api_line_shows_what_is_left_or_that_polling_is_paused() {
        assert_eq!(github_api_line(&json!({}), 0), None);
        let left = json!({"limit": 5000, "remaining": 1234, "reset_ms": 1_700_000_000_000u64,
            "exhausted": false, "window_s": 600,
            "recent": [{"name": "remote-run", "charged": 410}, {"name": "ci-watch", "charged": 30}]});
        let l = github_api_line(&left, 0).unwrap();
        assert!(l.starts_with("GitHub API  1234/5000 left, resets "), "{l}");
        assert!(
            l.ends_with("(charged last 10 min: remote-run 410, ci-watch 30)"),
            "{l}"
        );
        let out = json!({"limit": 5000, "remaining": 0, "reset_ms": 1_700_000_000_000u64,
            "exhausted": true, "window_s": 600, "recent": []});
        let l = github_api_line(&out, 0).unwrap();
        assert!(l.starts_with("GitHub API  exhausted until "), "{l}");
        assert!(l.ends_with(": polling paused"), "{l}");
    }

    #[test]
    fn a_share_reads_label_percent_and_title() {
        let s = json!({"task": 287, "kind": "task", "label": "#287", "title": "Scheduler: x", "permille": 234});
        assert_eq!(share_line(&s), "#287       23.4%  Scheduler: x");
        let o = json!({"kind": "other", "label": "other", "permille": 5});
        assert_eq!(share_line(&o), "other       0.5%");
    }

    #[test]
    fn the_cpu_line_names_the_source_and_never_says_no_gate_for_a_fallback() {
        let l = |v: Value| cpu_line(&v, 50);
        let mach = l(json!({"busy_pct": 20, "source": "mach", "failed_reads": 0}));
        assert_eq!(
            mach,
            "cpu 20% busy, a compile starts below 50% [source mach]"
        );
        let la = l(json!({"busy_pct": 100, "source": "loadavg", "failed_reads": 3}));
        assert!(la.contains("load average") && la.contains("source loadavg, 3 failed reads"));
        assert!(!la.contains("no gate"));
        let ab = l(json!({"busy_pct": 100, "source": "assumed-busy", "failed_reads": 3}));
        assert!(ab.contains("assumed 100% busy") && ab.contains("new compiles wait"));
        assert!(!ab.contains("no gate"));
    }

    #[test]
    fn an_outside_holder_and_waiter_are_listed_with_their_pipeline() {
        let v = json!({
            "holders": [
                {"label": "agent 4", "pipeline": null, "since_ms": 0, "uses": {"llm:claude": 1}},
                {"label": "starpipe #1 main", "pipeline": "starpipe", "since_ms": 0, "uses": {"llm:claude": 1}}
            ],
            "waiting": [
                {"label": "starpipe #483 develop", "pipeline": "starpipe",
                 "explain": "waiting for llm:claude (2 ahead)"},
                {"label": "task 9", "pipeline": null, "explain": "1st in line"}
            ]
        });
        let l = outside_lines(&v, 5000);
        assert_eq!(
            l,
            vec![
                "starpipe #1 main: holding llm:claude for 5 s",
                "starpipe #483 develop: waiting for llm:claude (2 ahead)"
            ]
        );
        assert_eq!(waiter_line(&v["waiting"][1]), "task 9 1st in line");
    }

    #[test]
    fn needs_parse() {
        let n = parse_needs("compile, test-suite=2,compile").unwrap();
        assert_eq!(n["compile"], 2);
        assert_eq!(n["test-suite"], 2);
        for bad in ["", ",", "compile=0", "compile=x", "=2"] {
            assert!(parse_needs(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_hook_wraps_builds_and_leaves_everything_else() {
        let input =
            |c: &str| json!({"tool_name": "Bash", "tool_input": {"command": c}}).to_string();
        let out = hook_bash(&input("cargo test -p x"), "compile", "mason").unwrap();
        let cmd = out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap();
        assert_eq!(
            cmd,
            "mason run --needs test-suite --origin hook -- bash -c 'cargo test -p x'"
        );
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "allow");
        let quoted = hook_bash(&input("make it's"), "compile", "mason").unwrap();
        assert!(quoted["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .ends_with("'make it'\\''s'"));
        assert!(hook_bash(&input("ls"), "compile", "mason").is_none());
        // Anywhere in a compound command, and by the CLI's own path.
        for c in [
            "cd crates && cargo test --workspace",
            "FOO=1 cargo test",
            "ls; cargo build",
            "(cd x && cargo test)",
            "true | make",
            "timeout 590 cargo check -p mason-daemon",
            "timeout -k 5 10m cargo test",
            "/usr/bin/timeout 60 cargo build",
            "nice -n 10 cargo clippy --workspace",
            "env RUST_LOG=debug cargo test",
            "time cargo test -p x",
            "cd x && nohup cargo build &",
            "find . -name '*.rs' | xargs -n 1 cargo check",
            "FOO=1 timeout 30 make",
        ] {
            assert!(hook_bash(&input(c), "compile", "mason").is_some(), "{c}");
        }
        let abs = hook_bash(&input("cargo test"), "compile", "/a b/mason").unwrap();
        assert!(abs["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .starts_with("'/a b/mason' run --needs test-suite --origin hook -- bash -c"));
        assert!(hook_bash(&input("echo cargo"), "compile", "mason").is_none());
        // Quoted text is not a command, and some cargo commands compile nothing.
        for c in [
            r#"ps ax | grep -E "step-host|cargo |make""#,
            "grep 'a;cargo test' notes.txt",
            "cargo fmt --all --check",
            "cargo +nightly fmt",
            "cd x && cargo metadata --format-version 1",
            "cargo --version",
            "timeout 30 cargo fmt --all --check",
            "timeout 5 ls",
            "env",
            "time",
            "nice -n 5 grep cargo notes.txt",
        ] {
            assert!(hook_bash(&input(c), "compile", "mason").is_none(), "{c}");
        }
        for c in [
            "cargo fmt --check && cargo clippy",
            "cargo",
            r#"echo "done" ; cargo build"#,
        ] {
            assert!(hook_bash(&input(c), "compile", "mason").is_some(), "{c}");
        }
        assert!(hook_bash(
            &input("mason run --needs compile -- cargo build"),
            "compile",
            "mason"
        )
        .is_none());
        assert!(hook_bash(
            &json!({"tool_name": "Read", "tool_input": {}}).to_string(),
            "compile",
            "mason"
        )
        .is_none());
        assert!(hook_bash("not json", "compile", "mason").is_none());
    }

    #[test]
    fn task_exclusive_line_is_the_daemon_s_conversion() {
        let said = json!({"converted":
            "exclusive is not available to a task's step; running with compile=1"});
        assert_eq!(
            conversion_line(&said).unwrap(),
            "mason: exclusive is not available to a task's step; running with compile=1"
        );
        assert_eq!(conversion_line(&json!({"converted": null})), None);
    }

    #[test]
    fn only_a_person_at_a_terminal_is_a_person() {
        assert_eq!(origin_of(false, false, false, true), "person");
        assert_eq!(origin_of(false, false, false, false), "no-terminal");
        assert_eq!(origin_of(false, false, true, true), "agent");
        assert_eq!(origin_of(false, true, true, true), "task");
        assert_eq!(origin_of(true, false, false, true), "pipeline");
    }
}
