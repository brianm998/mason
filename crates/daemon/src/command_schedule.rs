// SPDX-License-Identifier: GPL-3.0-or-later

//! `kind = "command"` recurring jobs (#1403, decision 1380): run the project's own command on a
//! timer, in a clean checkout of the base tip, below every task in rank. The outcome is kept on
//! the schedule's row (exit code, duration, the last 50 lines; the whole log is in the data
//! directory). A failing run is an alert, not a task, and one alert however many runs in a row
//! fail; the next success clears it.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::schedule::{row_name, Spec};
use mason_core::ci_schedule as rules;
use mason_store::ScheduleRow;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Lines of output the row keeps.
const TAIL_LINES: usize = 50;

/// Is this schedule due at `now`? At its time of day, or every so often. (A quiet trigger is
/// the tick's business.)
pub fn due(row: &ScheduleRow, spec: &Spec, now: u64) -> bool {
    match spec.cmd.as_ref().and_then(|c| c.at) {
        Some(at) => rules::due_at(
            row.last_run,
            now,
            at,
            crate::ci_schedule::local_offset_min(),
        ),
        None => mason_core::introspect::due(Some(row.last_run), now, row.every_ms),
    }
}

/// The full log of a schedule's last run.
pub fn log_path(d: &Daemon, project: &str, name: &str) -> PathBuf {
    d.cfg
        .data_dir
        .join("schedules")
        .join(format!("{project}-{name}.log"))
}

fn tail_of(text: &str) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(TAIL_LINES)..].join("\n")
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// Run the schedule (the caller decided it is due, or the owner asked). Returns what happened.
pub fn run(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &mut ScheduleRow,
    now: u64,
) -> String {
    let (Some(cmd), Some(command)) = (spec.cmd.as_ref(), spec.command.as_ref()) else {
        return "not a command schedule".into();
    };
    let key = row_name(&project.id, &spec.name);
    let (_, force) = d
        .intro
        .triggers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .unwrap_or_default();
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return "no such project".into();
    };
    if let Err(e) = d.fetch_remote(pid) {
        return format!("could not fetch: {e}");
    }
    let tip = match mason_landing::git::run(&project.path, &["rev-parse", &project.base_ref()]) {
        Ok(t) => t.trim().to_string(),
        Err(e) => return format!("could not read {}: {e}", project.base_ref()),
    };
    if !force && !cmd.if_changed.is_empty() && !row.success_sha.is_empty() {
        if let Ok(files) = mason_landing::git::run(
            &project.path,
            &["diff", "--name-only", &row.success_sha, &tip, "--"],
        ) {
            if !files
                .lines()
                .any(|f| rules::path_matches(f.trim(), &cmd.if_changed))
            {
                return format!(
                    "skipped: nothing matching if_changed changed since {}",
                    short(&row.success_sha)
                );
            }
        }
    }
    let alive = || !d.is_shutting_down();
    // Resources queue below every task, like the other work that runs on the base tip.
    let _lease = if cmd.needs.is_empty() {
        None
    } else {
        let def = d.current_def(pid);
        let needs = mason_scheduler::Needs::of(
            &cmd.needs
                .iter()
                .map(|(n, a)| (n.as_str(), *a))
                .collect::<Vec<_>>(),
        );
        for (name, _) in &cmd.needs {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
        let rank =
            mason_scheduler::Rank::new(false, u32::MAX, u8::MAX, now, 0, false).maintenance();
        match d.broker.acquire_beside(
            mason_core::TaskId(0),
            &format!("schedule {key}"),
            rank,
            needs,
            &alive,
            &mut |_| {},
        ) {
            Ok(l) => Some(l),
            Err(_) => return "cancelled while waiting for its resources".into(),
        }
    };
    let wt = d
        .cfg
        .worktrees_dir()
        .join("schedules")
        .join(format!("{}-{}", project.id, spec.name));
    mason_landing::git::remove_worktree(&project.path, &wt);
    if let Err(e) = mason_landing::git::run(
        &project.path,
        &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
    ) {
        return format!("could not check out {}: {e}", short(&tip));
    }
    if let Err(e) = crate::schedule_place::setup_own_checkout(d, &d.current_def(pid), &wt) {
        mason_landing::git::remove_worktree(&project.path, &wt);
        return format!("could not set up the checkout: {e}");
    }
    let log = log_path(d, &project.id, &spec.name);
    let mut env: Vec<(String, String)> = cmd.env.clone();
    env.push(("MASON_PROJECT".into(), project.id.clone()));
    env.push(("MASON_SCHEDULE".into(), spec.name.clone()));
    env.push(("MASON_BASE_SHA".into(), tip.clone()));
    env.push(("MASON_LAST_SUCCESS_SHA".into(), row.success_sha.clone()));
    let started = Instant::now();
    let ran = match crate::schedule_place::decide(d, &project.id, spec) {
        crate::schedule_place::Where::Node => {
            match run_on_node(d, project, spec, &wt, command, &env, &log, &alive) {
                Some(r) => r,
                None => {
                    mason_landing::git::remove_worktree(&project.path, &wt);
                    // Not a failure: it is tried again at the next due time.
                    return crate::schedule_place::WAITING.into();
                }
            }
        }
        _ => run_command(&wt, command, &env, &log, spec.timeout, &alive),
    };
    let duration = started.elapsed();
    mason_landing::git::remove_worktree(&project.path, &wt);
    let (exit, note) = match ran {
        Ok(code) => (code, None),
        Err(e) => (-1, Some(e)),
    };
    row.exit = exit;
    row.duration_ms = duration.as_millis() as u64;
    row.tail = tail_of(&crate::jobs::read_tail_lossy(&log).unwrap_or_default());
    let secs = duration.as_secs();
    if exit == 0 {
        row.success_sha = tip;
        row.failures = 0;
        format!("ok in {secs}s")
    } else {
        row.failures += 1;
        match note {
            Some(n) => format!("failed: {n}"),
            None => format!("failed: exit {exit} in {secs}s"),
        }
    }
}

/// The command on a node, its output written to `log`. `None`: no node took it in time.
#[allow(clippy::too_many_arguments)]
fn run_on_node(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    wt: &std::path::Path,
    command: &str,
    env: &[(String, String)],
    log: &std::path::Path,
    alive: &dyn Fn() -> bool,
) -> Option<Result<i64, String>> {
    use crate::schedule_place::NodeRun;
    let ran = crate::schedule_place::run_on_node(
        d,
        project,
        &spec.name,
        wt,
        command,
        env,
        spec.timeout,
        None,
        alive,
    );
    let write = |text: &str| {
        if let Some(parent) = log.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(log, text);
    };
    match ran {
        NodeRun::Waiting => None,
        NodeRun::Done { code, output } => {
            write(&output);
            Some(Ok(i64::from(code)))
        }
        NodeRun::TimedOut => {
            let why = format!("timed out after {}s", spec.timeout.as_secs());
            write(&format!("[mason] {why}\n"));
            Some(Err(why))
        }
        NodeRun::Failed(e) => {
            write(&format!("[mason] {e}\n"));
            Some(Err(e))
        }
    }
}

/// Run `sh -c command` in `dir`, its output in `log`, killing its process group after `limit`.
/// `Ok(exit code)` (-1 when a signal ended it); `Err(why)` when it was killed or did not start.
fn run_command(
    dir: &std::path::Path,
    command: &str,
    env: &[(String, String)],
    log: &std::path::Path,
    limit: Duration,
    alive: &dyn Fn() -> bool,
) -> Result<i64, String> {
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::File::create(log).map_err(|e| format!("could not write the log: {e}"))?;
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(std::process::Stdio::null())
        .stdout(file.try_clone().map_err(|e| e.to_string())?)
        .stderr(file);
    let mut child = mason_platform::process::spawn_group(&mut cmd)
        .map_err(|e| format!("could not start: {e}"))?;
    let kill = |child: &mut std::process::Child| {
        let _ = mason_platform::process::signal_group(
            child.id(),
            mason_platform::process::Signal::Kill,
        );
        let _ = child.kill();
        let _ = child.wait();
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.code().map_or(-1, i64::from)),
            Ok(None) if start.elapsed() > limit => {
                kill(&mut child);
                append(
                    log,
                    &format!("\n[mason] timed out after {}s\n", limit.as_secs()),
                );
                return Err(format!("timed out after {}s", limit.as_secs()));
            }
            Ok(None) if !alive() => {
                kill(&mut child);
                append(log, "\n[mason] stopped: the daemon is shutting down\n");
                return Err("stopped: the daemon is shutting down".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn append(log: &std::path::Path, text: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(log) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// The last run as `mason schedule list` and the health page show it.
pub fn view(d: &Daemon, row: &ScheduleRow) -> Value {
    let never = row.duration_ms == 0 && row.success_sha.is_empty() && row.failures == 0;
    if row.kind != "command" || never {
        return Value::Null;
    }
    let (project, name) = row.name.split_once('/').unwrap_or(("", &row.name));
    json!({
        "exit": row.exit,
        "duration_ms": row.duration_ms,
        "tail": row.tail,
        "log": log_path(d, project, name).display().to_string(),
        "failures": row.failures,
        "success_sha": row.success_sha,
    })
}

/// Has its registered project dropped the schedule of this row? Not for a row of no project,
/// when the project is unknown or its registration cannot be read, or for a `release-<train>`
/// row, which the repository may declare without a `[schedule.*]` table.
pub(crate) fn retired(d: &Daemon, row: &ScheduleRow) -> bool {
    let Some((project, name)) = row.name.split_once('/') else {
        return false;
    };
    if row.kind == "release" && name.starts_with("release-") {
        return false;
    }
    d.project_id_by_name(project)
        .and_then(|id| d.project(id))
        .and_then(|p| p.try_schedules())
        .is_some_and(|specs| !specs.iter().any(|s| s.name == name))
}

/// One alert for each command schedule whose last run failed; it ends with the next success,
/// or when the schedule is no longer registered (the row is kept, should it come back).
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    d.store
        .schedules()
        .unwrap_or_default()
        .iter()
        .filter(|r| r.kind == "command" && r.failures > 0)
        .filter_map(|r| {
            let (project, name) = r.name.split_once('/').unwrap_or(("", &r.name));
            if retired(d, r) {
                return None;
            }
            Some((
                format!("schedule-failed:{}", r.name),
                "failed".to_string(),
                format!(
                    "Scheduled command {} is failing; the log is {}",
                    r.name,
                    log_path(d, project, name).display()
                ),
            ))
        })
        .collect()
}
