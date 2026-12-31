// SPDX-License-Identifier: GPL-3.0-or-later

//! `run_script` (task 4900): a develop agent runs one script committed on its own branch on a
//! machine the project lists, ends its turn and is resumed with the exit code, the end of the
//! output and the files the script left in `$MASON_SCRIPT_OUT`.
//!
//! The machines, the longest time, the runs per task and the folders are the base branch's
//! `[agent_scripts]`; with no machine listed every call is refused. The agent chooses no
//! argument, ref or environment. A script runs the branch's code, so it gets what a test suite
//! gets and no more: a node's job environment, or this machine's cleaned environment under the
//! project's sandbox. The record, the wait, the resume and the approval rule are
//! [`crate::agentrun`]'s. A run is sent once: one that was lost is reported and never sent
//! again. The result is a diagnostic: nothing here records a green.

use crate::agentrun::{self, ScriptRun, Started};
use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use crate::remote::{Fail, Outcome, StopWhy};
use mason_adapters::sandbox::SandboxKind;
use mason_core::TrustSource;
use mason_definition::AgentScripts;
use mason_landing::git;
use mason_step_host::client::{collect_to_file_until, stop_or_reap, ClientError};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::registry::{reap_dir_by, HostInfo};
use serde_json::Value;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The `machines` entry that means this machine.
pub const COORDINATOR: &str = "coordinator";
/// The name the run has in the monitors, and the resource class it holds while it runs.
pub const SLOT: &str = "agent-script";
/// The folder in the checkout the script leaves files in (`$MASON_SCRIPT_OUT`).
const OUT: &str = ".mason-script-out";
/// Under the task's folder: the step hosts of runs on this machine, and the files brought back.
const HOSTS: &str = "script-hosts";
const FILES: &str = "script-out";
/// How long a run waits for its node to take it.
const ROOM_WAIT: Duration = Duration::from_secs(6 * 3600);
/// How much of the end of the output the agent is given.
const TAIL: usize = 8 * 1024;
/// The most output files named in the answer.
const NAMED: usize = 40;

/// What one step run's session may run.
#[derive(Clone)]
pub struct Request {
    pub d: Arc<Daemon>,
    pub project: ProjectCfg,
    pub scripts: AgentScripts,
    pub task: u64,
    pub run: u64,
    pub trust: TrustSource,
    pub wt: PathBuf,
}

/// A plain relative path that needs no quoting in a shell.
fn plain_path(p: &str) -> bool {
    crate::node_exec::plain_relative(p).is_some()
        && !p.starts_with('-')
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
}

/// The git mode of the regular file `path` in the commit `rev`.
fn file_mode(wt: &Path, rev: &str, path: &str) -> Option<String> {
    let line = git::run(wt, &["ls-tree", rev, "--", path]).ok()?;
    let mode = line.split_whitespace().next()?;
    matches!(mode, "100644" | "100755").then(|| mode.to_string())
}

/// Why the worktree is not the commit `sha`, clean.
fn differs(wt: &Path, sha: &str) -> Result<(), String> {
    if agentrun::head_of(wt)? != sha {
        return Err("the branch head moved since the call".into());
    }
    let dirty = git::run(
        wt,
        &["status", "--porcelain", "--", ".", ":!.mason-script-out"],
    )
    .map_err(|e| format!("cannot read the worktree: {e}"))?;
    if !dirty.trim().is_empty() {
        return Err("the worktree has uncommitted changes; commit them first".into());
    }
    Ok(())
}

fn node_id(d: &Daemon, name: &str) -> Option<String> {
    d.store
        .list_nodes()
        .unwrap_or_default()
        .into_iter()
        .find(|n| n.name == name)
        .map(|n| n.nid)
}

impl Request {
    /// The head the script would run at, or why it may not run. Says nothing of a dirty tree,
    /// which the agent mends by committing.
    fn allowed(&self, script: &str, machine: &str) -> Result<String, String> {
        let s = &self.scripts;
        if s.machines.is_empty() {
            return Err(
                "this project lists no machine its agents may run scripts on (`[agent_scripts]` \
                 in the base branch's .mason/mason.toml)"
                    .into(),
            );
        }
        if !s.machines.iter().any(|m| m == machine) {
            return Err(format!(
                "`{machine}` is not a machine this project lets agents run scripts on; listed: {}",
                s.machines.join(", ")
            ));
        }
        if self.trust == TrustSource::Outside {
            return Err("this task comes from outside, so it may not run a script".into());
        }
        if !plain_path(script) {
            return Err(
                "name the script by its path in the repository, such as scripts/profile.sh \
                 (letters, digits, `.`, `_`, `-` and `/`; no `..`)"
                    .into(),
            );
        }
        let head = agentrun::head_of(&self.wt)?;
        if file_mode(&self.wt, &head, script).is_none() {
            return Err(format!(
                "`{script}` is not a file committed on your branch; commit it first"
            ));
        }
        if !git::run(&self.wt, &["ls-tree", &head, "--", OUT]).map_or(true, |l| l.trim().is_empty())
        {
            return Err(format!(
                "`{OUT}` is MASON's folder for the script's files; do not commit it"
            ));
        }
        let changed = agentrun::protected_content_at(&self.wt, &self.project.base_ref(), &head)
            .map_err(|e| format!("cannot tell what the branch changes: {e}"))?;
        if !changed.is_empty() && !agentrun::approved(&self.d, self.task, &head, &changed) {
            return Err(format!(
                "{} or `.mason/` as it is now (commit it, then run `mason task \
                 approve-protected {}`; again if it was approved before the files changed)",
                crate::place::WAITS_FOR_WORKFLOW_APPROVAL,
                self.task
            ));
        }
        let used = agentrun::load(&self.d, self.task)?
            .iter()
            .filter(|r| r.script.is_some() && r.dispatched)
            .count();
        if used >= s.max_per_task as usize {
            return Err(format!(
                "this task already ran {used} scripts, the most it may"
            ));
        }
        let folders = !s.folders_read.is_empty() || !s.folders_write.is_empty();
        if machine == COORDINATOR {
            if crate::place::coordinator_only(&self.d) {
                return Err(format!(
                    "no script runs on the coordinator: {}",
                    crate::place::COORDINATES
                ));
            }
            if folders && self.project.agent().sandbox == SandboxKind::None {
                return Err(
                    "the project limits scripts to listed folders, and it has no sandbox here to \
                     enforce them"
                        .into(),
                );
            }
        } else {
            if folders {
                return Err(format!(
                    "the project limits scripts to listed folders, which nothing can enforce on \
                     the node `{machine}`"
                ));
            }
            if !self.d.nodes.cfg(&self.d.cfg.config_dir).enabled {
                return Err("nodes are off (`[nodes] enabled`)".into());
            }
            if node_id(&self.d, machine).is_none() {
                return Err(format!("no node called `{machine}` is paired"));
            }
        }
        Ok(head)
    }

    /// Record the run. It is sent once the agent has ended its turn and the run has its slot.
    pub fn start(
        &self,
        script: &str,
        machine: &str,
        minutes: Option<u64>,
    ) -> Result<String, String> {
        let (script, machine) = (script.trim(), machine.trim());
        let script = script.strip_prefix("./").unwrap_or(script);
        let mut all = agentrun::load(&self.d, self.task)?;
        let head = agentrun::head_of(&self.wt)?;
        // The same call again (a restart, a repeat): the run that is already recorded.
        if let Some(s) = all.iter_mut().find(|s| {
            s.pending
                && s.workflow == script
                && s.sha == head
                && s.script.as_ref().is_some_and(|r| r.machine == machine)
        }) {
            s.run = self.run;
            let said = started_text(s);
            agentrun::save(&self.d, self.task, &all)?;
            return Ok(said);
        }
        if all
            .iter()
            .any(|s| s.pending && (s.dispatched || s.script.is_some()))
        {
            return Err("a run you started is not answered yet".into());
        }
        let head = self.allowed(script, machine)?;
        differs(&self.wt, &head)?;
        let max = u64::from(self.scripts.max_minutes);
        let limit_s = minutes.filter(|m| *m > 0).map_or(max, |m| m.min(max)) * 60;
        let mut n = all.len() + 1;
        // A dropped record's number may be on disk still.
        let dir = self.d.cfg.task_dir(self.task);
        let id = loop {
            let id = format!("t{}r{}-script{n}", self.task, self.run);
            if !dir.join(format!("{id}.log")).exists() {
                break id;
            }
            n += 1;
        };
        let s = Started {
            workflow: script.to_string(),
            sha: head,
            git_ref: String::new(),
            run: self.run,
            dispatched: false,
            pending: true,
            script: Some(ScriptRun {
                machine: machine.to_string(),
                limit_s,
                id,
                folders_read: self.scripts.folders_read.clone(),
                folders_write: self.scripts.folders_write.clone(),
            }),
        };
        let said = started_text(&s);
        all.push(s);
        agentrun::save(&self.d, self.task, &all)?;
        Ok(said)
    }

    /// Why a card that asks the owner to run a script is not needed: a step runs, on a listed
    /// machine, a script this branch changes that `run_script` would run now.
    pub fn ask_refusal(&self, card: &Value) -> Option<String> {
        if self.scripts.machines.is_empty() {
            return None;
        }
        let base = self.project.base_ref();
        let range = format!("{base}...HEAD");
        let changed = git::run(&self.wt, &["diff", "--name-only", &range]).ok()?;
        for step in card["options"]
            .as_array()?
            .iter()
            .flat_map(|o| o["owner_steps"].as_array().into_iter().flatten())
        {
            let (Some(run), Some(host)) = (step["run"].as_str(), step["host"].as_str()) else {
                continue;
            };
            let words = run
                .split(|c: char| c.is_whitespace() || ";&|()\"'".contains(c))
                .map(|w| w.strip_prefix("./").unwrap_or(w));
            for word in words {
                if changed.lines().any(|f| f == word)
                    && (word.ends_with(".sh") || word.ends_with(".py"))
                    && self.allowed(word, host).is_ok()
                {
                    return Some(format!(
                        "do not ask the owner to run `{word}` on {host}: commit it and call \
                         run_script with script \"{word}\" and machine \"{host}\"; MASON runs it \
                         and resumes you with the result"
                    ));
                }
            }
        }
        None
    }
}

fn started_text(s: &Started) -> String {
    let (machine, minutes) = s
        .script
        .as_ref()
        .map_or(("", 0), |r| (r.machine.as_str(), r.limit_s / 60));
    format!(
        "`{}` will run on {machine} at commit {}, for at most {minutes} min. Do not wait or \
         poll: end your turn now. You will be resumed with the result.",
        s.workflow,
        agentrun::short(&s.sha)
    )
}

/// What a develop prompt says of `run_script`; `None` with no machine listed.
pub fn prompt_block(scripts: &AgentScripts) -> Option<String> {
    (!scripts.machines.is_empty()).then(|| {
        format!(
            "When only a particular machine can give a result, commit a script and run it with \
             `run_script` (machines: {}; at most {} min; {} runs per task; no arguments; it \
             leaves files in $MASON_SCRIPT_OUT) instead of asking the owner to run it.",
            scripts.machines.join(", "),
            scripts.max_minutes,
            scripts.max_per_task
        )
    })
}

/// Change the pending record of the run `id`.
fn mark(d: &Daemon, task: u64, id: &str, f: impl Fn(&mut Started)) {
    let done = agentrun::load(d, task).and_then(|mut all| {
        all.iter_mut()
            .filter(|s| s.script.as_ref().is_some_and(|r| r.id == id))
            .for_each(&f);
        agentrun::save(d, task, &all)
    });
    if let Err(e) = done {
        tracing::warn!(task, run = id, "cannot record the script run: {e}");
    }
}

/// How a run ended.
enum End {
    Ran {
        code: i32,
        signal: i32,
        timed_out: bool,
        output: String,
    },
    /// No result, and why.
    None(String),
}

/// Run (or, after a restart, attach to) the recorded script and say what became of it. `None`:
/// the step is no longer wanted, or the daemon is stopping (the run is then waited for again).
#[allow(clippy::too_many_arguments)]
pub(crate) fn follow(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    task: u64,
    s: &Started,
    r: &ScriptRun,
    task_dir: &Path,
    wt: &Path,
    open: &dyn Fn() -> bool,
) -> Option<String> {
    let mode = file_mode(wt, &s.sha, &s.workflow);
    let call = if mode.as_deref() == Some("100755") {
        "./"
    } else {
        "bash ./"
    };
    let command = format!(
        "export MASON_SCRIPT_OUT=\"$PWD/{OUT}\"; mkdir -p \"$MASON_SCRIPT_OUT\" && {call}{}",
        s.workflow
    );
    let end = if r.machine == COORDINATOR {
        here(d, project, task, s, r, task_dir, wt, &command, open)?
    } else {
        on_node(d, project, task, s, r, task_dir, wt, &command, open)?
    };
    let files = bring_back(wt, &task_dir.join(FILES).join(&r.id));
    let (how, output) = match end {
        End::None(why) => return Some(format!("It gave no result: {why}")),
        End::Ran {
            timed_out: true,
            output,
            ..
        } => (
            format!(
                "It was stopped at its time limit of {} min.",
                r.limit_s / 60
            ),
            output,
        ),
        End::Ran {
            code,
            signal,
            output,
            ..
        } if signal != 0 => (
            format!("It was ended by signal {signal} (exit code {code})."),
            output,
        ),
        End::Ran { code, output, .. } => (format!("Exit code {code}."), output),
    };
    let mut at = output.len().saturating_sub(TAIL);
    while !output.is_char_boundary(at) {
        at += 1;
    }
    let log = task_dir.join(format!("{}.log", r.id));
    let mut out = format!(
        "{how}\nThe end of its output (all of it: {}):\n{}",
        log.display(),
        &output[at..]
    );
    if files.is_empty() {
        out.push_str("\nIt left no files in $MASON_SCRIPT_OUT.");
    } else {
        out.push_str(&format!(
            "\nThe files it left in $MASON_SCRIPT_OUT ({}):",
            files.len()
        ));
        for f in files.iter().take(NAMED) {
            out.push_str(&format!("\n- {}", f.display()));
        }
    }
    out.push_str("\nAn error in the script is yours to mend: fix it, commit and run it again.");
    Some(out)
}

/// Move the files under the checkout's [`OUT`] to `to`. Links are left behind.
fn bring_back(wt: &Path, to: &Path) -> Vec<PathBuf> {
    fn go(from: &Path, to: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let dest = to.join(e.file_name());
            if kind.is_dir() {
                go(&e.path(), &dest, out);
            } else if kind.is_file()
                && std::fs::create_dir_all(to).is_ok()
                && (std::fs::rename(e.path(), &dest).is_ok()
                    || std::fs::copy(e.path(), &dest).is_ok())
            {
                out.push(dest);
            }
        }
    }
    let from = wt.join(OUT);
    let mut out = vec![];
    if std::fs::symlink_metadata(&from).is_ok_and(|m| m.is_dir()) {
        go(&from, to, &mut out);
        let _ = std::fs::remove_dir_all(&from);
    } else {
        // Files a call before a restart moved already.
        go_listed(to, &mut out);
    }
    out.sort();
    out
}

fn go_listed(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|k| k.is_dir()) {
            go_listed(&e.path(), out);
        } else {
            out.push(e.path());
        }
    }
}

const LOST: &str = "it was sent once and its result is lost; MASON did not run it again. Call \
                    run_script again if it is safe to repeat";

#[allow(clippy::too_many_arguments)]
fn on_node(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    task: u64,
    s: &Started,
    r: &ScriptRun,
    task_dir: &Path,
    wt: &Path,
    command: &str,
    open: &dyn Fn() -> bool,
) -> Option<End> {
    let Some(nid) = node_id(d, &r.machine) else {
        return Some(End::None(format!(
            "no node called `{}` is paired",
            r.machine
        )));
    };
    let mut spec = crate::remote::spec_for(
        &project.id,
        &r.id,
        None,
        command,
        Duration::from_secs(r.limit_s),
        &[],
        "node",
        "",
    );
    spec.suite = SLOT.into();
    spec.results_file = Some(OUT.into());
    if s.dispatched && crate::node_exec::recorded_node(d, task_dir, &r.id).is_none() {
        return Some(End::None(LOST.into()));
    }
    if !s.dispatched {
        if let Err(why) = differs(wt, &s.sha) {
            return Some(End::None(why));
        }
        let _ = std::fs::remove_dir_all(wt.join(OUT));
    }
    let want = crate::place::only_nid(&nid);
    let _bound = crate::node_exec::bound_to_node(&r.id);
    let _waits = crate::nodewait::register(&r.id, &project.id, SLOT, now_ms());
    let began = Instant::now();
    let sent = Cell::new(s.dispatched);
    let stop = || {
        if d.is_shutting_down() {
            Some(StopWhy::Detached)
        } else if !open() || (!sent.get() && began.elapsed() >= ROOM_WAIT) {
            Some(StopWhy::Skipped)
        } else {
            None
        }
    };
    let mut rest = crate::node_exec::poll_interval();
    loop {
        let on_start = || {
            if !sent.replace(true) {
                mark(d, task, &r.id, |s| s.dispatched = true);
            }
        };
        let out = crate::node_exec::attempt_noting(
            d,
            Some(&want),
            &spec,
            wt,
            &project.base_ref(),
            task_dir,
            &stop,
            &mut |_, _| {},
            &on_start,
        );
        let why = match out {
            Ok(Outcome::Done(f)) => {
                return Some(End::Ran {
                    code: f.code,
                    signal: f.signal,
                    timed_out: f.timed_out,
                    output: f.output,
                })
            }
            Ok(Outcome::Stopped(StopWhy::Detached)) => return None,
            Ok(Outcome::Stopped(_)) => String::new(),
            // Nothing was sent: the node has no room or is away. Ask again.
            Err(Fail::Environmental(why)) if !sent.get() => why,
            Err(Fail::Environmental(why) | Fail::Error(why)) => {
                return Some(End::None(if sent.get() {
                    format!("{why}; {LOST}")
                } else {
                    why
                }))
            }
        };
        match stop() {
            Some(StopWhy::Detached) => return None,
            Some(_) if !open() => {
                mark(d, task, &r.id, |s| s.pending = false);
                return None;
            }
            Some(_) => {
                return Some(End::None(format!(
                    "`{}` did not take it within {} h{}{why}",
                    r.machine,
                    ROOM_WAIT.as_secs() / 3600,
                    if why.is_empty() { "" } else { ": " }
                )))
            }
            None => {}
        }
        if d.wait_for_shutdown(rest) {
            return None;
        }
        rest = (rest * 2).min(crate::node_exec::poll_interval() * 16);
    }
}

#[allow(clippy::too_many_arguments)]
fn here(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    task: u64,
    s: &Started,
    r: &ScriptRun,
    task_dir: &Path,
    wt: &Path,
    command: &str,
    open: &dyn Fn() -> bool,
) -> Option<End> {
    let hosts = task_dir.join(HOSTS);
    let dir = hosts.join(&r.id);
    if !dir.join("host.kv").exists() {
        if s.dispatched {
            return Some(End::None(LOST.into()));
        }
        if let Err(why) = differs(wt, &s.sha) {
            return Some(End::None(why));
        }
        let _ = std::fs::remove_dir_all(wt.join(OUT));
        let given = [
            ("MASON_TASK".to_string(), task.to_string()),
            ("MASON_PROJECT".to_string(), project.id.clone()),
            ("MASON_WORKTREE".to_string(), wt.display().to_string()),
        ];
        let mut env = crate::runenv::from_process(&given, &[]);
        let egress = crate::sandboxing::command_egress(d, project, Some(task), &r.id, task_dir);
        let folders = |f: &[String]| f.iter().map(PathBuf::from).collect::<Vec<_>>();
        let argv = crate::sandboxing::confine_folders(
            d,
            project,
            wt,
            vec!["sh".into(), "-c".into(), command.to_string()],
            &mut env,
            &egress,
            &folders(&r.folders_read),
            &folders(&r.folders_write),
        );
        let argv = match argv {
            Ok(a) => a,
            Err(why) => return Some(End::None(why)),
        };
        // Recorded first: a daemon that dies from here on never starts it again.
        mark(d, task, &r.id, |s| s.dispatched = true);
        let spawned = std::fs::create_dir_all(&dir).and_then(|()| {
            spawn_host(&SpawnOptions {
                host_bin: d.cfg.host_bin.clone(),
                root: hosts.clone(),
                id: r.id.clone(),
                cmd: argv,
                cwd: Some(wt.to_path_buf()),
                env,
                clear_env: true,
                stdin: None,
                linger: Duration::from_secs(600),
                heartbeat: d.cfg.heartbeat,
                agent: false,
            })
        });
        if let Err(e) = spawned {
            return Some(End::None(format!("cannot start it: {e}")));
        }
    }
    let started_ms = HostInfo::read(&dir).map_or_else(|_| now_ms(), |i| i.started_ms);
    let deadline = started_ms + r.limit_s * 1000;
    let _running = crate::running::start(
        &d.cfg.hosts_dir(),
        crate::running::Run {
            id: r.id.clone(),
            project: project.id.clone(),
            task: Some(task),
            kind: crate::running::Kind::Suite,
            name: SLOT.into(),
            host: crate::running::Host::Local,
            since_ms: started_ms,
            url: String::new(),
        },
    );
    // Egress for a run found again after a restart: the port its profile names.
    let _egress = crate::sandboxing::command_egress(d, project, Some(task), &r.id, task_dir);
    let log = task_dir.join(format!("{}.log", r.id));
    let exit = task_dir.join(format!("{}.exit", r.id));
    let stop = || d.is_shutting_down() || !open() || now_ms() >= deadline;
    let mut got = collect_to_file_until(&dir, &log, &exit, &mut |_, _| {}, Some(&stop));
    let mut timed_out = false;
    if matches!(got, Err(ClientError::Detached)) {
        if d.is_shutting_down() {
            return None;
        }
        stop_or_reap(&dir, 2000, "agent script");
        if !open() {
            reap_dir_by(&dir, "agent script stopped");
            mark(d, task, &r.id, |s| s.pending = false);
            return None;
        }
        timed_out = true;
        got = collect_to_file_until(&dir, &log, &exit, &mut |_, _| {}, None);
    }
    // Nothing of the script is left running.
    reap_dir_by(&dir, "agent script ended");
    Some(match got {
        Ok(e) => End::Ran {
            code: e.code,
            signal: e.signal,
            timed_out,
            output: crate::jobs::read_lossy(&log).unwrap_or_default(),
        },
        Err(e) => End::None(format!("{e}; {LOST}")),
    })
}

/// The task a script run's id belongs to (`t<task>r<run>-script<n>`).
pub(crate) fn task_of(id: &str) -> Option<u64> {
    let (task, _) = crate::sweep::parse_host_id(id)?;
    id.contains("-script").then_some(task)
}

/// The task of the script run `id` and the step run that waits for it now (0: nobody does).
pub(crate) fn owner(d: &Daemon, id: &str) -> Option<(u64, u64)> {
    let task = task_of(id)?;
    let run = agentrun::load(d, task)
        .ok()?
        .iter()
        .find(|s| s.pending && s.script.as_ref().is_some_and(|r| r.id == id))
        .map_or(0, |s| s.run);
    Some((task, run))
}

/// Stop a run on this machine that nobody waits for, or that passed its time limit while the
/// daemon was away. `dir` is a task's folder.
pub(crate) fn reap_here(d: &Daemon, dir: &Path, over: &dyn Fn(u64, u64) -> bool) {
    for e in std::fs::read_dir(dir.join(HOSTS))
        .into_iter()
        .flatten()
        .flatten()
    {
        let host = e.path();
        if host.join("exit.kv").exists() {
            continue;
        }
        let id = e.file_name().to_string_lossy().into_owned();
        let Some((task, run)) = owner(d, &id) else {
            continue;
        };
        let limit_s = agentrun::load(d, task).ok().and_then(|all| {
            all.iter()
                .filter_map(|s| s.script.as_ref())
                .find(|r| r.id == id)
                .map(|r| r.limit_s)
        });
        let late = HostInfo::read(&host)
            .is_ok_and(|i| now_ms() > i.started_ms + limit_s.unwrap_or(0) * 1000 + 60_000);
        if late || over(task, run) {
            stop_or_reap(&host, 2000, "agent script");
            reap_dir_by(&host, "agent script nobody waits for");
        }
    }
}
