// SPDX-License-Identifier: GPL-3.0-or-later

//! The `deps` schedule (s1419). The project's `command` lists the outdated dependencies on a
//! clean checkout of the base (`mason_core::deps` says in what form); the daemon asks no
//! registry itself. Releases old enough are grouped, one task per ecosystem and level, proposed
//! unless the schedule's `queue` names the level. An open group task whose branch no longer
//! merges with the base is canceled and filed again: it is never merge-resolved here.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use crate::schedule::{open_task_titled, DepsSpec, Spec};
use mason_core::deps::{group_body, group_title, old_enough, parse_lines, propose, Group};
use mason_core::*;
use mason_store::ScheduleRow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The most a command's list may be. A longer one fails: it is never cut.
const LIST_MAX_BYTES: u64 = 1 << 20;

/// Run the schedule once. Returns what happened, in a sentence.
pub fn run(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, row: &mut ScheduleRow) -> String {
    match run_inner(d, project, spec, row) {
        Ok(say) => say,
        Err(e) if e == crate::schedule_place::WAITING => e,
        Err(e) => format!("failed: {e}"),
    }
}

fn run_inner(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &mut ScheduleRow,
) -> Result<String, String> {
    let (Some(deps), Some(cmd)) = (&spec.deps, &spec.command) else {
        return Err("the schedule has no command".into());
    };
    let pid = d.project_id_by_name(&project.id).ok_or("no such project")?;
    // Both the list and the conflict check are about the base as it is now.
    d.fetch_remote(pid)
        .map_err(|e| format!("could not fetch: {e}"))?;
    let list = list_on_base(d, project, spec, cmd)?;
    let candidates = parse_lines(&list).map_err(|e| format!("the command's output, {e}"))?;
    let now = now_ms() / 1000;
    let young = candidates
        .iter()
        .filter(|c| !old_enough(c, now, deps.min_age_s))
        .count();
    let groups = propose(&candidates, now, deps.min_age_s);
    let mut said = vec![];
    let mut failed = vec![];
    for g in &groups {
        match file_group(d, project, deps, g, now) {
            Ok(Some((task, what))) => {
                row.last_task = Some(task.0);
                said.push(what);
            }
            Ok(None) => {}
            Err(e) => failed.push(format!("{}: {e}", group_title(&g.ecosystem, g.level))),
        }
    }
    let mut say = format!(
        "{} group(s) from {} release(s), {young} too young; {}",
        groups.len(),
        candidates.len(),
        if said.is_empty() {
            "filed nothing".to_string()
        } else {
            said.join(", ")
        }
    );
    if !failed.is_empty() {
        say = format!("{say}; failed: {}", failed.join("; "));
    }
    Ok(say)
}

/// The command's standard output, run in a clean checkout of the base.
fn list_on_base(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    cmd: &str,
) -> Result<String, String> {
    let wt = crate::schedule::checkout_base(d, project, spec)?;
    if crate::schedule_place::decide(d, &project.id, spec) == crate::schedule_place::Where::Node {
        return list_on_node(d, project, spec, cmd, &wt);
    }
    // Beside the checkout, not in it: the command must see the base and nothing else.
    let beside = |end: &str| PathBuf::from(format!("{}.{end}", wt.display()));
    let (out, err) = (beside("stdout"), beside("stderr"));
    let ran = run_split(&wt, cmd, &out, &err, spec.timeout);
    mason_landing::git::remove_worktree(&project.path, &wt);
    let read = ran.and_then(|ok| {
        if !ok {
            let text = crate::jobs::read_tail_lossy(&err).unwrap_or_default();
            return Err(format!(
                "the command failed: {}",
                crate::schedule::tail(&text, 10)
            ));
        }
        let len = std::fs::metadata(&out).map_err(|e| e.to_string())?.len();
        if len > LIST_MAX_BYTES {
            return Err(format!(
                "the command printed {len} bytes, more than {LIST_MAX_BYTES}"
            ));
        }
        std::fs::read_to_string(&out).map_err(|e| format!("could not read the output: {e}"))
    });
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&err);
    read
}

/// [`list_on_base`] on a node: the command's standard output comes back as a file in the
/// checkout, its standard error as the run's output. The checkout is removed here.
fn list_on_node(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    cmd: &str,
    wt: &Path,
) -> Result<String, String> {
    const OUT: &str = ".mason-deps-out";
    let wrapped = format!(
        "(\n{cmd}\n) > {OUT} 2> .mason-deps-err; rc=$?; tail -n 10 .mason-deps-err >&2; exit $rc"
    );
    let alive = || !d.is_shutting_down();
    let ran = crate::schedule_place::run_on_node(
        d,
        project,
        &spec.name,
        wt,
        &wrapped,
        &[],
        spec.timeout,
        Some(OUT),
        &alive,
    );
    let read = std::fs::read_to_string(wt.join(OUT));
    mason_landing::git::remove_worktree(&project.path, wt);
    use crate::schedule_place::NodeRun;
    match ran {
        NodeRun::Waiting => Err(crate::schedule_place::WAITING.into()),
        NodeRun::TimedOut => Err(format!("timed out after {}s", spec.timeout.as_secs())),
        NodeRun::Failed(e) => Err(format!("could not run the command: {e}")),
        NodeRun::Done { code, output } if code != 0 => Err(format!(
            "the command failed: {}",
            crate::schedule::tail(&output, 10)
        )),
        NodeRun::Done { .. } => {
            let text = read.map_err(|e| format!("could not read the output: {e}"))?;
            if text.len() as u64 > LIST_MAX_BYTES {
                return Err(format!(
                    "the command printed {} bytes, more than {LIST_MAX_BYTES}",
                    text.len()
                ));
            }
            Ok(text)
        }
    }
}

/// Run `sh -c cmd` in `dir` with its two outputs apart, killing it after `limit`. Whether it
/// exited 0.
fn run_split(
    dir: &Path,
    cmd: &str,
    out: &Path,
    err: &Path,
    limit: Duration,
) -> Result<bool, String> {
    let file = |p: &Path| std::fs::File::create(p).map_err(|e| e.to_string());
    let mut command = std::process::Command::new("sh");
    command
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(file(out)?)
        .stderr(file(err)?);
    let child = mason_platform::process::spawn_group(&mut command)
        .map_err(|e| format!("could not run the command: {e}"))?;
    crate::schedule::wait_limited(child, limit).map(|s| s.success())
}

/// File the group's task. `None` when an open one stands. The sentence says what was done.
fn file_group(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    deps: &DepsSpec,
    group: &Group,
    now: u64,
) -> Result<Option<(TaskId, String)>, String> {
    let title = group_title(&group.ecosystem, group.level);
    let mut regenerated = None;
    if let Some(open) = open_task_titled(d, project, &title) {
        if !conflicts_with_base(project, open)? {
            return Ok(None);
        }
        d.emit(EventKind::Canceled {
            task: open,
            delete_branch: true,
        })
        .map_err(|e| format!("could not cancel the conflicted task #{open}: {e}"))?;
        regenerated = Some(open);
    }
    let proposed = !deps.queue.contains(&group.level);
    let task = file(d, project, &title, &group_body(group, now), proposed)?;
    let how = if proposed { "proposed" } else { "queued" };
    let instead = regenerated
        .map(|old| format!(" in place of the conflicted #{old}"))
        .unwrap_or_default();
    Ok(Some((task, format!("{how} #{task}{instead}"))))
}

/// Does the task's branch conflict with the base? A task with no branch yet does not. A git
/// failure is an error, never a conflict: a conflict deletes the branch.
fn conflicts_with_base(project: &ProjectCfg, task: TaskId) -> Result<bool, String> {
    let branch = project.branch(task.0);
    if !mason_landing::git::branch_exists(&project.path, &branch) {
        return Ok(false);
    }
    let out = mason_landing::git::command_in(&project.path)
        .arg("-C")
        .arg(&project.path)
        .args(["merge-tree", "--write-tree", &project.base_ref(), &branch])
        .output()
        .map_err(|e| format!("git merge-tree could not start: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(format!(
            "git merge-tree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// File a Normal-priority task that starts by exploring.
fn file(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    title: &str,
    body: &str,
    proposed: bool,
) -> Result<TaskId, String> {
    let pid = d.project_id_by_name(&project.id).ok_or("no such project")?;
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.chars().take(120).collect(),
            body: body.to_string(),
            priority: Priority::Normal,
            trust: TrustSource::OwnerAgent,
            explored: false,
            proposed,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or_else(|| "the task was not created".into())
}
