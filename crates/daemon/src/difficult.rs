// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolving ahead (#3052). A waiting task predicted to conflict with the base gets the base
//! merged into its pinned head while it waits, by the same light-tier resolver session as
//! `conflictagent` (known resolvers first, then the session, gated and audited as at assembly).
//! The merge commit is kept under a ref and merged in place of the head when the task's batch is
//! assembled, so assembly needs no session. A refusal sends the task back to development with the
//! conflict before any batch. Runs on its own thread, one pass per project at a time, so neither
//! the prediction nor batch forming waits for a session.
//!
//! Without `agent_resolver` (#3910) the pass runs too, with the known resolvers only: a conflict
//! they leave sends the task back at once.

use crate::daemon::Daemon;
use mason_core::{Priority, ProjectId, TaskId};
use mason_landing::agent::{ConflictAgent, End, Request};
use mason_landing::ahead::{self, Ahead, BuildCheck, Checked};
use mason_landing::config::LandingConfig;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the build check waits for a `compile` slot before it is given up.
const CHECK_SLOT_WAIT: Duration = Duration::from_secs(30 * 60);

/// File in a task directory: the head whose kept resolution was not built, and why.
const UNCHECKED_FILE: &str = "ahead-unchecked.txt";

/// Why the resolution kept for `task`'s `head` was not built, if it was not.
pub(crate) fn unchecked(d: &Daemon, task: u64, head: &str) -> Option<String> {
    let text = std::fs::read_to_string(d.task_dir(TaskId(task)).join(UNCHECKED_FILE)).ok()?;
    let (at, why) = text.split_once('\n')?;
    (at == head).then(|| why.to_string())
}

/// Run the project's `[resolve] check` in the resolve-ahead worktree `wt`, holding one `compile`
/// slot in the ordinary order. Stopped once the task no longer waits to land.
fn build_check(
    d: &Arc<Daemon>,
    pid: ProjectId,
    cmd: &str,
    task: u64,
    head: &str,
    wt: &Path,
) -> Checked {
    let Some(p) = d.project(pid) else {
        return Checked::Unchecked("the project is gone".into());
    };
    if crate::place::coordinator_only(d) {
        return Checked::Unchecked("this Mac only coordinates".into());
    }
    let priority = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).map(|t| t.priority));
    let priority = match priority {
        Some(Priority::Urgent) => 0,
        Some(Priority::High) => 1,
        Some(Priority::Low) => 3,
        _ => 2,
    };
    let rank =
        mason_scheduler::Rank::new(false, 0, priority, crate::daemon::now_ms(), task, false);
    let needs = crate::sched::needs_of(&crate::jobs::build_uses(), None);
    let began = Instant::now();
    let lease = d.broker.acquire_beside(
        TaskId(task),
        &format!("#{task} resolution build"),
        rank,
        needs,
        &|| began.elapsed() < CHECK_SLOT_WAIT && crate::landing::still_waiting(d, pid, task, head),
        &mut |_| {},
    );
    let Ok(_lease) = lease else {
        return Checked::Unchecked("no compile slot in time, or the task left landing".into());
    };
    // The task's own build directory is warm; its step is over while it waits to land.
    crate::taskcache::point_cargo_at_task_cache(d, &p, task, wt);
    let (daemon, head) = (d.clone(), head.to_string());
    let spec = crate::hostedcheck::CheckSpec {
        id_prefix: format!("t{task}-ahead"),
        log_dir: d.task_dir(TaskId(task)),
        cmd: cmd.to_string(),
        build: None,
        cwd: wt.to_path_buf(),
        env: vec![],
        limit: p.test_timeout,
        tree: crate::hostedcheck::tree_key(wt),
        stop: Some(Arc::new(move || {
            (!crate::landing::still_waiting(&daemon, pid, task, &head))
                .then(|| "the task left landing".to_string())
        })),
        holds: Default::default(),
        label: format!("#{task} resolution build"),
        place: None,
        global: false,
        reuse_delivered: false,
    };
    match crate::hostedcheck::run(d, &spec, &crate::remote::Grant::attached()) {
        Ok(o) if o.stopped.is_some() => Checked::Unchecked(o.stopped.unwrap_or_default()),
        Ok(o) if o.timed_out => Checked::Unchecked("the check ran out of time".into()),
        Ok(o) => Checked::of(o.passed, &o.full),
        Err(e) => Checked::Unchecked(e),
    }
}

/// The agent of a project without `agent_resolver`: it starts no session and resolves nothing.
#[derive(Debug)]
struct NoResolver;

impl ConflictAgent for NoResolver {
    fn resolve(&self, _req: &Request<'_>) -> End {
        End::Failed("the project has no conflict resolver".into())
    }
}

/// Whether the pass runs for the project. A `resolver` command without `agent_resolver` merges at
/// assembly only, so its tasks are left for it.
pub(crate) fn applies(cfg: &LandingConfig) -> bool {
    cfg.agent_resolver || cfg.resolver.is_none()
}

/// Start a pass over `todo` (task, pinned head) unless one runs for the project. `tip` is the
/// base tip the prediction used.
pub fn start(
    d: &Arc<Daemon>,
    pid: ProjectId,
    cfg: &LandingConfig,
    tip: &str,
    todo: Vec<(u64, String)>,
) {
    if !applies(cfg) || todo.is_empty() {
        return;
    }
    let first =
        crate::landing::with_predict(d, pid, |st| !std::mem::replace(&mut st.ahead_running, true));
    if !first {
        return;
    }
    let (worker, cfg, tip) = (d.clone(), cfg.clone(), tip.to_string());
    let spawned = std::thread::Builder::new()
        .name("resolve-ahead".into())
        .spawn(move || {
            let done = || crate::landing::with_predict(&worker, pid, |st| st.ahead_running = false);
            crate::bg::guarded(&worker, "resolving ahead", done, || {
                pass(&worker, pid, &cfg, &tip, &todo);
                done();
            });
        });
    if spawned.is_err() {
        crate::landing::with_predict(d, pid, |st| st.ahead_running = false);
    }
}

fn pass(d: &Arc<Daemon>, pid: ProjectId, cfg: &LandingConfig, tip: &str, todo: &[(u64, String)]) {
    let Some(p) = d.project(pid) else { return };
    let session = crate::conflictagent::for_project(d, pid, cfg.agent_resolver);
    let agent: &dyn ConflictAgent = match &session {
        Some(s) => s,
        None => &NoResolver,
    };
    // Resolutions of heads that no longer wait are dropped.
    for r in ahead::stale_refs(&p.path, todo) {
        let _ = mason_landing::git::run(&p.path, &["update-ref", "-d", &r]);
    }
    for (task, head) in todo {
        if ahead::exists(&p.path, *task, head) {
            continue;
        }
        let dir = d
            .cfg
            .data_dir
            .join("ahead")
            .join(format!("{}-t{task}", p.id));
        let build = |wt: &Path| match &cfg.resolve_check {
            Some(cmd) => build_check(d, pid, cmd, *task, head, wt),
            None => Checked::Passed,
        };
        let build: &BuildCheck<'_> = &build;
        let kept = ahead::resolve(
            &p.path,
            &dir,
            *task,
            head,
            tip,
            &cfg.json_union,
            &cfg.resolve,
            agent,
            cfg.resolve_check.is_some().then_some(build),
        );
        let kept = match kept {
            Ok(Ahead::Unchecked { commit, why }) => {
                tracing::warn!(task, "resolution ahead kept without a build: {why}");
                let dir = d.task_dir(TaskId(*task));
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(dir.join(UNCHECKED_FILE), format!("{head}\n{why}"));
                Ok(Ahead::Resolved(commit))
            }
            other => other,
        };
        match kept {
            Ok(Ahead::Resolved(c)) => {
                if !cfg.agent_resolver && !passes_gates(p, cfg, *task, head, tip, &c) {
                    let kept = mason_landing::batch::ahead_ref(*task, head);
                    let _ = mason_landing::git::run(&p.path, &["update-ref", "-d", &kept]);
                    continue;
                }
                tracing::info!(task, commit = %c, "conflict with the base resolved ahead");
                d.landing.wake();
            }
            // Mapped to `Resolved` above.
            Ok(Ahead::Current | Ahead::Unchecked { .. }) => {}
            Ok(Ahead::Broken { files, errors }) => {
                if crate::landing::send_back_broken(d, pid, *task, head, &files, &errors) {
                    tracing::info!(task, "the resolution made ahead does not build");
                }
            }
            Ok(Ahead::Refused(files)) => {
                if crate::landing::send_back_unresolved(d, pid, *task, head, &files) {
                    tracing::info!(task, "conflict with the base could not be resolved ahead");
                }
            }
            Err(e) => tracing::warn!(task, "resolving ahead: {e}"),
        }
    }
}

/// Assembly checks what the known resolvers merge (the dropped-line audit, protected paths and
/// weakening), but merges a kept resolution cleanly and so checks nothing. A project without a
/// resolver gained kept resolutions with #3910, so one is kept only if it passes those checks
/// here; otherwise assembly resolves it again and decides.
fn passes_gates(
    p: &crate::config::ProjectCfg,
    cfg: &LandingConfig,
    task: u64,
    head: &str,
    tip: &str,
    merged: &str,
) -> bool {
    let git = |args: &[&str]| mason_landing::git::run(&p.path, args);
    let Ok(files) = mason_landing::predict::trial_merge(&p.path, head, tip) else {
        return false;
    };
    let range = format!("{tip}..{merged}");
    let mut args = vec!["diff", range.as_str(), "--"];
    args.extend(files.iter().map(String::as_str));
    let (Ok(diff), Ok(mb)) = (git(&args), git(&["merge-base", head, tip])) else {
        return false;
    };
    let extra: Vec<String> = p
        .self_cfg
        .as_ref()
        .map(|c| c.protect.clone())
        .unwrap_or_default();
    let found = crate::protect::inspect(&files, &diff, &extra);
    let kept = mason_landing::audit::audit(&p.path, mb.trim(), tip, head, None, merged, &[])
        .is_ok_and(|lines| lines.iter().all(|l| cfg.resolve.is_generated_file(&l.file)));
    let ok = found.clean() && kept;
    if !ok {
        tracing::info!(task, "resolution ahead left to assembly");
    }
    ok
}
