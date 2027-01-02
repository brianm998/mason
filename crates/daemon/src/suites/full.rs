// SPDX-License-Identifier: GPL-3.0-or-later
//! The scheduled full test: every listed suite, whole, on the base tip (#783), and what is owed
//! to it.

use super::*;

/// How one suite of a scheduled full test turned out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeState {
    /// Green, and recorded green at the tip.
    Green,
    /// Green at the tip already (a recorded green), so not run again.
    AlreadyGreen,
    /// Red, then green on the immediate rerun: a flake.
    Flaky,
    /// Failed only on quarantined or known-red tests: set aside, no green recorded.
    Excused,
    /// Failed only tests of `warn` groups: no green recorded, and nothing filed.
    Warned,
    /// Red (after the rerun), or the suite could not be judged.
    Red,
}

/// One suite's part of a [`Whole`] run.
#[derive(Clone, Debug)]
pub struct WholeSuite {
    pub name: String,
    pub state: WholeState,
    /// What the run said, for the status and for a ticket.
    pub note: String,
    /// The tests that failed (red only).
    pub failing: Vec<String>,
}

/// What a scheduled full test did: the tip it ran on and each suite's part.
#[derive(Clone, Debug)]
pub struct Whole {
    pub tip: String,
    pub suites: Vec<WholeSuite>,
}

impl Whole {
    pub fn red(&self) -> bool {
        self.suites.iter().any(|s| s.state == WholeState::Red)
    }
}

/// The suites a `suites` schedule runs when it names none: every suite bound to the Test step
/// and to the landing tiers, or every suite when the definition has no Test step.
pub fn default_full_suites(d: &Daemon, pid: ProjectId, def: &Definition) -> Vec<String> {
    let mut names: Vec<String> = match test_step_name(def) {
        Some(test) => debt_suites(def, &[], &format!("step:{test}"))
            .into_iter()
            .map(|s| s.name)
            .collect(),
        None => def.testing.suites.iter().map(|s| s.name.clone()).collect(),
    };
    for n in landing_tier(d, pid) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// Where a whole run waits in the line for its slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeRank {
    /// Below every task: a task's step never waits behind it.
    Below,
    /// As ordinary task work, so it cannot be starved (a forced whole run, #2388).
    Normal,
    /// As a landing. The nightly of a project with test groups: it is the only run of the slow
    /// tests, and below every task it waited two hours and never started (2026-12-27).
    Landing,
}

/// Hold what the Test step `uses` for a whole run of `suites`, waiting at `rank`. With remote on the units are `gha` pool
/// units (#761).
fn hold_whole(
    d: &Arc<Daemon>,
    def: &Definition,
    project: &str,
    suites: &[Suite],
    rank: WholeRank,
    alive: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    let Some(step) = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
    else {
        return Ok(None);
    };
    let needs = needs_of(&step.uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    // At a landing's rank a run that will be placed here asks for this machine's slots, whatever
    // the line is now: a node's unit would stand unused while the suites run here.
    let here = rank == WholeRank::Landing
        && suites.iter().all(|s| {
            crate::place::landing_here(&crate::place::facts_for(d, project, None, s)).is_some()
        });
    let needs = if here {
        needs
    } else {
        crate::remote::pool_needs(d, project, &needs, None).unwrap_or(needs)
    };
    if needs.amounts.keys().any(|n| n.starts_with("device:")) {
        d.targets.declare_all(d);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
    }
    let rank = match rank {
        WholeRank::Landing => mason_scheduler::Rank::new(false, 0, 2, now_ms(), 0, false).landing(),
        WholeRank::Normal => mason_scheduler::Rank::new(false, 0, 2, now_ms(), 0, false),
        WholeRank::Below => {
            mason_scheduler::Rank::new(false, u32::MAX, u8::MAX, now_ms(), 0, false).maintenance()
        }
    };
    d.broker
        .acquire_beside(
            crate::sched::NO_TASK,
            "scheduled full test",
            rank,
            needs,
            alive,
            &mut |_| {},
        )
        .map(Some)
        .map_err(|_| PAY_CANCELLED.to_string())
}

/// Run `names` (suites of the definition) whole on the base branch's tip, one after another, on
/// a clean checkout. Each goes through [`run_suite`], so the quarantine, the immediate rerun of
/// a red test, the judge and the executor (GitHub shards when remote is on, this Mac when it is
/// off) are the ones a debt payment uses. A suite that was green is recorded green at the tip,
/// which closes every debt it covers ([`settle_debts`]); a red is recorded in `suite_red`.
/// `at` is the commit to run on (the base tip the caller read); `force` runs a suite even when
/// a green at it is on record. Waits behind every task for
/// its slots and behind a running payment; `alive` says whether to go on waiting.
pub fn run_whole(
    d: &Arc<Daemon>,
    pid: ProjectId,
    names: &[String],
    at: &str,
    force: bool,
    alive: &dyn Fn() -> bool,
) -> Result<Whole, String> {
    run_whole_ranked(d, pid, names, at, force, WholeRank::Below, alive)
}

/// [`run_whole`] with the rank it waits at.
pub fn run_whole_ranked(
    d: &Arc<Daemon>,
    pid: ProjectId,
    names: &[String],
    at: &str,
    force: bool,
    rank: WholeRank,
    alive: &dyn Fn() -> bool,
) -> Result<Whole, String> {
    run_whole_told(d, pid, names, at, force, rank, alive, &|| {})
}

/// [`run_whole_ranked`], which calls `started` once it holds its slots and has suites to run.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_whole_told(
    d: &Arc<Daemon>,
    pid: ProjectId,
    names: &[String],
    at: &str,
    force: bool,
    rank: WholeRank,
    alive: &dyn Fn() -> bool,
    started: &dyn Fn(),
) -> Result<Whole, String> {
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    let names: Vec<String> = if names.is_empty() {
        default_full_suites(d, pid, &def)
    } else {
        names.to_vec()
    };
    if names.is_empty() {
        return Err("the definition has no suites to run".into());
    }
    let mut suites = vec![];
    for n in &names {
        match def.testing.suite(n) {
            Some(s) => suites.push(s.clone()),
            None => return Err(format!("the definition has no suite `{n}`")),
        }
    }
    // One payment or full test at a time in this daemon.
    let _one = loop {
        match d.paying.try_lock() {
            Ok(g) => break g,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if d.is_shutting_down() || !alive() {
                    return Err(PAY_CANCELLED.into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    let _lease = hold_whole(d, &def, &p.id, &suites, rank, alive)?;
    // The commit the caller decided on; nothing is fetched here, so the record and the run agree.
    let tip = git::run(&p.path, &["rev-parse", &format!("{at}^{{commit}}")])
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let mut out = Whole {
        tip: tip.clone(),
        suites: vec![],
    };
    let mut todo = vec![];
    for s in suites {
        let known = d
            .store
            .suite_green_bases(&p.id, &s.name)
            .unwrap_or_default();
        if !force && known.iter().any(|(b, _)| *b == tip) {
            out.suites.push(WholeSuite {
                name: s.name.clone(),
                state: WholeState::AlreadyGreen,
                note: format!("{}: already green at {}", s.name, &tip[..tip.len().min(10)]),
                failing: vec![],
            });
        } else {
            todo.push(s);
        }
    }
    if todo.is_empty() {
        return Ok(out);
    }
    started();
    let dir = full_dir(d, &p.id);
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    // A step host outlives its daemon (#4856). One an earlier daemon left running in this
    // checkout keeps it when it is of this commit, and the run below attaches to it; one of
    // another commit is stopped before the tree goes.
    let keep = full_host_running(d, &p.id)
        && git::run(&wt, &["rev-parse", "HEAD"]).is_ok_and(|head| head.trim() == tip);
    if !keep {
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            for prefix in full_host_prefixes(&p.id) {
                d.stop_hosts(&prefix);
            }
            git::remove_worktree(&p.path, &wt);
            git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Err(e) = crate::jobs::setup_own_checkout(&def, &wt) {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
            return Err(e);
        }
    }
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: format!("full-{}", p.id),
        sink: None,
        env: vec![],
        // The tip is the tree under test, so no red is excused as "also red at the base".
        trust_base: false,
        fresh: false,
        candidate: false,
        credit: false,
        members: Members::default(),
        reuse: None,
        stop: None,
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover::default(),
        local_passes: false,
        flake_task: None,
    };
    let tree_hash = git::run(&wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tree = Tree {
        tree: tree_hash,
        base: tip.clone(),
    };
    let mut network: Option<String> = None;
    for s in &todo {
        let r = run_suite(&who, &p.path, &lock, &def, s, &wt, &tree, &mut |_| {});
        let part = |state, note: String, failing: Vec<String>| WholeSuite {
            name: s.name.clone(),
            state,
            note,
            failing,
        };
        let part = match r {
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven | SuiteOutcome::Reused,
                results,
                notes,
            } => {
                if let Some(r) = &results {
                    lift_proven(d, &s.name, r);
                }
                let _ = d.store.clear_suite_red(&p.id, &s.name);
                part(WholeState::Green, notes.join("; "), vec![])
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Flaky,
                notes,
                ..
            } => part(WholeState::Flaky, notes.join("; "), vec![]),
            SuiteRun::Done {
                outcome: SuiteOutcome::Warned,
                notes,
                ..
            } => {
                let _ = d.store.clear_suite_red(&p.id, &s.name);
                part(WholeState::Warned, notes.join("; "), vec![])
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Excused | SuiteOutcome::NotSelected | SuiteOutcome::Skipped,
                notes,
                ..
            } => part(WholeState::Excused, notes.join("; "), vec![]),
            SuiteRun::Done { notes, .. } => part(WholeState::Red, notes.join("; "), vec![]),
            SuiteRun::Product {
                feedback, failing, ..
            } => part(WholeState::Red, feedback, failing),
            SuiteRun::Gone => part(WholeState::Red, format!("{}: went away", s.name), vec![]),
            // Not a red of the tip: the run is given up, to be made again.
            SuiteRun::Network { line, .. } => {
                network = Some(network_reason(&s.name, &line));
                break;
            }
        };
        if part.state == WholeState::Red {
            let _ = d
                .store
                .put_suite_red(&p.id, &s.name, &tip, &part.failing, now_ms());
        }
        out.suites.push(part);
    }
    // A daemon that is stopping leaves its hosts running: the tree stays for the next one.
    if !full_host_running(d, &p.id) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    // Every green recorded at the tip closes the debts it covers.
    settle_debts(d);
    // So does a suite red only on known-red ledger tests (#3348).
    let results: Vec<RunSuite> = out
        .suites
        .iter()
        .map(|w| RunSuite {
            suite: w.name.clone(),
            failing: w.failing.clone(),
            green: matches!(w.state, WholeState::Green | WholeState::AlreadyGreen),
        })
        .collect();
    settle_by_run(d, &p.id, "full test", &tip, &results);
    if let Some(why) = network {
        return Err(why);
    }
    Ok(out)
}

/// Where a project's full test keeps its checkout (`wt`), logs and run records.
fn full_dir(d: &Daemon, project: &str) -> std::path::PathBuf {
    d.cfg.task_dir(0).join(format!("full-{project}"))
}

/// Would a daemon that takes over now find the full test of `commit` again and go on with it:
/// its checkout stands at that commit, with a step host that still has its run (running or
/// ended) or a run still out elsewhere.
pub(crate) fn full_run_survives(d: &Daemon, project: &str, commit: &str) -> bool {
    use mason_step_host::registry::{HostState, Registry};
    let dir = full_dir(d, project);
    if !git::run(&dir.join("wt"), &["rev-parse", "HEAD"]).is_ok_and(|h| h.trim() == commit) {
        return false;
    }
    let prefixes = full_host_prefixes(project);
    Registry::new(d.cfg.hosts_dir())
        .scan_where(|id| prefixes.iter().any(|p| id.starts_with(p.as_str())))
        .unwrap_or_default()
        .iter()
        .any(|h| h.state != HostState::Lost)
        || !crate::remote::live_run_refs(&[dir]).is_empty()
}

/// What the ids of a project's full-test step hosts start with: first attempts and reruns.
fn full_host_prefixes(project: &str) -> [String; 2] {
    ["u", "r"].map(|tag| format!("full-{project}-{tag}"))
}

/// Is a step host of the project's full test still running its command?
fn full_host_running(d: &Daemon, project: &str) -> bool {
    let prefixes = full_host_prefixes(project);
    mason_step_host::registry::Registry::new(d.cfg.hosts_dir())
        .scan_where(|id| prefixes.iter().any(|p| id.starts_with(p.as_str())))
        .unwrap_or_default()
        .iter()
        .any(|h| h.state == mason_step_host::registry::HostState::Running)
}

/// The name a CI debt's scope carries: the workflow when the CI system names one, else `ci`.
pub fn ci_scope(p: &crate::config::ProjectCfg) -> String {
    let name = match p.services.ci.as_ref().map(|c| &c.kind) {
        Some(crate::config::CiKind::GithubActions {
            workflow: Some(w), ..
        }) => w.clone(),
        _ => "ci".to_string(),
    };
    format!("ci:{name}")
}

/// Pay a CI debt (`ci:<name>`, left by Land now): push the base branch's tip under a
/// candidate name, wait for CI on it, and delete the name again. Green pays the debt; red
/// leaves it owed.
pub(super) fn pay_ci(
    d: &Arc<Daemon>,
    row: &mason_store::DebtRow,
    p: &crate::config::ProjectCfg,
) -> Result<String, String> {
    let (ci, cfg) = crate::services::ci(p)?.ok_or("the project has no [ci] section any more")?;
    let remote = p
        .remote
        .clone()
        .ok_or("the project has no remote to run CI on")?;
    let pid = d.project_id_by_name(&p.id).ok_or("its project is gone")?;
    let _ = d.fetch_remote(pid);
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()]).map_err(|e| e.to_string())?;
    let tip = tip.trim().to_string();
    let name = format!("mason/ci/{}-debt{}", p.id, row.id);
    // The runs already on this ref (an earlier attempt's) are no part of this attempt; read
    // before the push, which starts the first of the new ones.
    let floor = match ci.runs_floor(&name) {
        Ok(f) => f,
        Err(e) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            return Err(format!("still owed: {e}"));
        }
    };
    git::run(
        &p.path,
        &[
            "push",
            "--porcelain",
            &remote,
            &format!("{tip}:refs/heads/{name}"),
        ],
    )
    .map_err(|e| format!("could not push {name}: {e}"))?;
    let started = Instant::now();
    // The commit until the trigger names the run.
    let mut run_id = tip.clone();
    let state = (|| -> Result<mason_adapter_api::service::CiState, String> {
        let run = ci.trigger(&name, &tip).map_err(|e| e.to_string())?;
        run_id.clone_from(&run);
        loop {
            // Only the runs of this debt's own ref and attempt count: the commit is the
            // base tip, which other branches and workflows have run (s1619).
            match ci
                .status_own(&run, &name, floor)
                .map_err(|e| e.to_string())?
            {
                mason_adapter_api::service::CiState::Pending => {
                    if started.elapsed().as_secs() > cfg.timeout_s {
                        return Err(format!("CI still not finished after {} s", cfg.timeout_s));
                    }
                    std::thread::sleep(Duration::from_secs(cfg.poll_s.max(1)));
                }
                done => return Ok(done),
            }
        }
    })();
    // No verdict (timeout, an error): cancel the run, best effort, before its ref goes
    // (task 1108). The debt's outcome does not depend on it.
    if state.is_err() {
        crate::landing::cancel_runs(ci.as_ref(), &run_id, &name);
    }
    let _ = git::run(
        &p.path,
        &["push", &remote, "--delete", &format!("refs/heads/{name}")],
    );
    match state {
        Ok(mason_adapter_api::service::CiState::Green) => {
            let how = format!(
                "CI green when run on {} at {}",
                p.base_ref(),
                &tip[..tip.len().min(10)]
            );
            d.store
                .pay_debt(row.id, now_ms(), &how)
                .map_err(|e| e.to_string())?;
            Ok(format!("paid: {how}"))
        }
        Ok(mason_adapter_api::service::CiState::Red { summary, .. }) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            Err(format!("still owed: CI is red on the base: {summary}"))
        }
        Ok(_) => Err("CI did not answer".into()),
        Err(e) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            Err(format!("still owed: {e}"))
        }
    }
}

/// One deferred debt for each of `tasks` and each scope in `scopes` that it does not owe yet:
/// what Land now stopped, to be run on the base after the merge.
pub fn defer_stopped(d: &Daemon, project: &str, tasks: &[u64], scopes: &[String]) {
    owe_scopes(
        d,
        project,
        tasks,
        scopes,
        "Land now: skipped to land past slow testing; runs after the merge",
    );
}

/// What a debt's reason starts with when landing left the suite for the scheduled full test:
/// [`after_landing`] does not pay it at the merge, the nightly run does and closes it.
pub const OWED_TO_FULL_TEST: &str = "Owed to the full test: ";

/// How a moved-base debt's reason starts (after [`OWED_TO_FULL_TEST`] when one is scheduled):
/// the suite went unrun over the folded tree, so the batch's whole run before the fold proves
/// nothing about it and [`batch_whole_proof`] must not settle it.
pub const MOVED_BASE_DEBT: &str = "the base moved while ";

/// Whether a debt's `reason` is that of a suite left unrun because the base moved.
pub fn is_moved_base_debt(reason: &str) -> bool {
    reason
        .strip_prefix(OWED_TO_FULL_TEST)
        .unwrap_or(reason)
        .starts_with(MOVED_BASE_DEBT)
}

/// Landing did not run `scopes` again for `tasks` (the base moved under a verified batch: build
/// and lint ran on the folded tree, the suites did not). Each is owed like a skipped suite. When
/// the project has a full-test schedule (`scheduled`) the scheduled run pays it; without one the
/// debt is paid after the merge as any other.
pub fn owe_to_full_test(
    d: &Daemon,
    project: &str,
    tasks: &[u64],
    scopes: &[String],
    scheduled: bool,
    why: &str,
) {
    let reason = if scheduled {
        format!("{OWED_TO_FULL_TEST}{why}")
    } else {
        why.to_string()
    };
    owe_scopes(d, project, tasks, scopes, &reason);
}

pub(super) fn owe_scopes(
    d: &Daemon,
    project: &str,
    tasks: &[u64],
    scopes: &[String],
    reason: &str,
) {
    let owner = d.cfg.owner_names.first().cloned().unwrap_or_default();
    for t in tasks {
        let open = d.store.debts(Some(*t), true).unwrap_or_default();
        for sc in scopes {
            if open.iter().any(|x| &x.scope == sc) {
                continue;
            }
            let _ = d
                .store
                .add_debt(*t, project, sc, reason, &owner, true, now_ms());
        }
    }
}

pub(super) static LAST_FULL: std::sync::Mutex<Vec<(String, u64)>> =
    std::sync::Mutex::new(Vec::new());

/// Is a full run (every target, reuse off) due for this project? True at the first batch after
/// the daemon starts and again once `hours` have passed since the last one; 0 hours: always.
pub(super) fn full_run_due(project: &str, hours: u64) -> bool {
    let g = LAST_FULL.lock().unwrap_or_else(|e| e.into_inner());
    match g.iter().find(|(p, _)| p == project) {
        None => true,
        Some((_, at)) => now_ms().saturating_sub(*at) >= hours.saturating_mul(3_600_000),
    }
}

pub(super) fn note_full_run(project: &str) {
    let mut g = LAST_FULL.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(p, _)| p != project);
    g.push((project.to_string(), now_ms()));
}
