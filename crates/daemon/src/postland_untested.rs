// SPDX-License-Identifier: GPL-3.0-or-later

//! #3567: a landing that the owner let past its tests has them run on the new tip at once.
//!
//! When a batch lands a task with an open debt of the owner's (skip, Land now, testing pause),
//! one targeted run is queued: the suites those debts skip, narrowed to what the change touches
//! (the tests and exit scripts it added or edited, and what the coverage map picks), each held to
//! [`CAP`]. It runs at the batch's landing rank, so it is ahead of debt repay work. A test that
//! fails there twice and does not fail on the parent tip goes into the known-red ledger
//! (`source = base`) with a fix task; nothing is held. What passed pays its part of the debts.
//!
//! The queue is a file in the landing directory, so a restart runs what was left.

use crate::daemon::Daemon;
use crate::suites::LandingGroups;
use mason_core::{ProjectId, TaskId};
use mason_definition::Definition;
use mason_landing::config::LandingConfig;
use mason_landing::git;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The most a suite of this run may take.
pub const CAP: Duration = Duration::from_secs(20 * 60);

/// How often a run that gave no result (no checkout, no network) is tried before it is dropped.
const TRIES: u64 = 3;

/// The batch note that says the run is queued.
pub const QUEUED: &str = "untested check queued";
/// The batch note that says what the run found.
pub const DONE: &str = "untested check done";

/// The queue files are read and written under this; the set names the projects with a worker.
static QUEUE: Mutex<BTreeSet<(usize, String)>> = Mutex::new(BTreeSet::new());

#[derive(Clone, Debug)]
pub(crate) struct Item {
    batch: u64,
    parent: String,
    tip: String,
    tasks: Vec<u64>,
    tries: u64,
}

impl Item {
    /// The change of one task's entry check (#4454): what `tip` adds to `parent`.
    pub(crate) fn entry(parent: &str, tip: &str, task: u64) -> Item {
        Item {
            batch: 0,
            parent: parent.to_string(),
            tip: tip.to_string(),
            tasks: vec![task],
            tries: 0,
        }
    }

    fn json(&self) -> Value {
        json!({"batch": self.batch, "parent": self.parent, "tip": self.tip,
               "tasks": self.tasks, "tries": self.tries})
    }

    fn parse(v: &Value) -> Option<Item> {
        Some(Item {
            batch: v["batch"].as_u64()?,
            parent: v["parent"].as_str()?.to_string(),
            tip: v["tip"].as_str()?.to_string(),
            tasks: v["tasks"]
                .as_array()?
                .iter()
                .filter_map(Value::as_u64)
                .collect(),
            tries: v["tries"].as_u64().unwrap_or(0),
        })
    }
}

fn queue_file(d: &Daemon, project: &str) -> PathBuf {
    d.cfg.landing_dir().join(format!("{project}-untested.json"))
}

fn load(d: &Daemon, project: &str) -> Vec<Item> {
    std::fs::read_to_string(queue_file(d, project))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .map(|v| v.iter().filter_map(Item::parse).collect())
        .unwrap_or_default()
}

fn save(d: &Daemon, project: &str, items: &[Item]) {
    let file = queue_file(d, project);
    if items.is_empty() {
        let _ = std::fs::remove_file(file);
        return;
    }
    let _ = std::fs::create_dir_all(d.cfg.landing_dir());
    let text = Value::Array(items.iter().map(Item::json).collect()).to_string();
    if let Err(e) = std::fs::write(&file, text) {
        tracing::warn!("saving {}: {e}", file.display());
    }
}

/// The open debts of `task` that the owner asked for (not MASON's own levels and brakes, nor
/// what landing left unrun when the base moved, though those carry the owner's name).
fn owner_debts(d: &Daemon, task: u64) -> Vec<mason_store::DebtRow> {
    d.store
        .debts(Some(task), true)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r.owner.starts_with("mason") && !crate::suites::is_moved_base_debt(&r.reason))
        .collect()
}

/// The landed tasks of `landed` that the owner let past their tests.
pub(crate) fn untested(d: &Daemon, landed: &[u64]) -> Vec<u64> {
    landed
        .iter()
        .copied()
        .filter(|t| !owner_debts(d, *t).is_empty())
        .collect()
}

/// The batch note for a landing of `tasks` that will be checked.
pub(crate) fn queued_note(tasks: &[u64]) -> String {
    format!("{QUEUED} for {}", hashes(tasks))
}

fn hashes(tasks: &[u64]) -> String {
    tasks
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Queue the run of batch `batch`, which moved the base from `parent` to `tip`.
pub(crate) fn enqueue(
    d: &Arc<Daemon>,
    pid: ProjectId,
    batch: u64,
    parent: &str,
    tip: &str,
    tasks: Vec<u64>,
) {
    let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
        return;
    };
    {
        let _g = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = load(d, &project);
        items.push(Item {
            batch,
            parent: parent.to_string(),
            tip: tip.to_string(),
            tasks,
            tries: 0,
        });
        save(d, &project, &items);
    }
    start(d, pid, project);
}

/// At startup: run what a restart left in the queues, once the definitions are read.
pub(crate) fn resume(d: &Arc<Daemon>) {
    let ids: Vec<ProjectId> = d.projects().keys().copied().collect();
    for pid in ids {
        let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
            continue;
        };
        if queue_file(d, &project).exists() {
            start(d, pid, project);
        }
    }
}

fn start(d: &Arc<Daemon>, pid: ProjectId, project: String) {
    let key = (Arc::as_ptr(d) as usize, project.clone());
    if !QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    let (d2, key2) = (d.clone(), key.clone());
    let spawned = std::thread::Builder::new()
        .name("postland-untested".into())
        .spawn(move || {
            let _caller = mason_adapter_api::github_budget::as_caller("landing");
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                work(&d2, pid, &project, &key2)
            }));
            if let Err(p) = r {
                QUEUE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key2);
                crate::bg::report(&d2, "the check of an untested landing", p.as_ref());
            }
        });
    match spawned {
        Ok(t) => d.shutdown.track(t),
        Err(_) => {
            QUEUE.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
    }
}

fn work(d: &Arc<Daemon>, pid: ProjectId, project: &str, key: &(usize, String)) {
    while !d.ready_to_admit() {
        if d.wait_for_shutdown(Duration::from_millis(500)) {
            QUEUE.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
            return;
        }
    }
    loop {
        let item = {
            let mut running = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            match load(d, project).into_iter().next() {
                Some(i) if !d.is_shutting_down() => i,
                _ => {
                    running.remove(key);
                    return;
                }
            }
        };
        let done = check(d, pid, project, &item);
        let mut running = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = load(d, project);
        let at = items
            .iter()
            .position(|i| i.batch == item.batch && i.tip == item.tip);
        let Some(at) = at else { continue };
        // A run the daemon's end cut short is not a try.
        if done.is_none() && d.is_shutting_down() {
            running.remove(key);
            return;
        }
        match done {
            Some(said) => {
                items.remove(at);
                let _ = d
                    .store
                    .append_batch_note(item.batch, &format!("{DONE}: {said}"));
            }
            None if items[at].tries + 1 >= TRIES => {
                items.remove(at);
                let _ = d
                    .store
                    .append_batch_note(item.batch, &format!("{DONE}: no result, given up"));
            }
            None => {
                // Tried again at the next landing or the next start.
                items[at].tries += 1;
                save(d, project, &items);
                running.remove(key);
                return;
            }
        }
        save(d, project, &items);
    }
}

/// Say on the batch what the test groups left out of its check.
fn note(d: &Daemon, item: &Item, said: Option<String>) {
    if let Some(said) = said {
        let _ = d.store.append_batch_note(item.batch, &said);
    }
}

fn capped(mut s: mason_testing::Suite) -> mason_testing::Suite {
    s.timeout = Some(s.timeout.map_or(CAP, |t| t.min(CAP)));
    s
}

fn put(def: &mut Definition, suite: mason_testing::Suite) {
    if let Some(slot) = def.testing.suites.iter_mut().find(|x| x.name == suite.name) {
        *slot = suite;
    }
}

/// The suites to run for `item` over the checkout `wt`, each narrowed to the change.
pub(crate) fn targeted(
    d: &Daemon,
    pid: ProjectId,
    item: &Item,
    wt: &Path,
    cfg: &LandingConfig,
    def: &Definition,
) -> crate::landing::Picked {
    let paths = crate::definition_selection::paths_between(wt, &item.parent, &item.tip)?;
    let tier: Vec<String> = cfg
        .batch_suites()
        .map(<[String]>::to_vec)
        .unwrap_or_default();
    let cur = d.current_def(pid);
    let mut skipped: Vec<String> = vec![];
    // Entry checks select against the entire change, even for a single skipped suite.
    if item.batch == 0 {
        skipped.extend(tier.iter().cloned());
        if paths.iter().any(|path| path.starts_with("clients/")) {
            if let Some(clients) = cfg.tier("clients") {
                skipped.extend(clients.suites.iter().cloned());
            }
        }
        if let Some(step) = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Test)
        {
            skipped.extend(step.suites.iter().cloned());
        }
        skipped.sort();
        skipped.dedup();
    }
    for row in item
        .tasks
        .iter()
        .filter(|_| item.batch != 0)
        .flat_map(|t| owner_debts(d, *t))
    {
        let mut names = crate::suites::debt_suite_names_in(&cur, &tier, &row.scope);
        names.extend(
            row.owed
                .lines()
                .filter_map(|l| l.strip_prefix("suite:"))
                .map(String::from),
        );
        for n in names {
            if def.testing.suite(&n).is_some() && !skipped.contains(&n) {
                skipped.push(n);
            }
        }
    }
    let is_exit = |n: &String| {
        def.testing
            .suite(n)
            .is_some_and(crate::suites::is_exit_runner)
    };
    let (exits, others): (Vec<String>, Vec<String>) = skipped.into_iter().partition(&is_exit);
    let picked = crate::definition_selection::Impact::paths(Some(paths.clone()))
        .names(&def.testing.impact, others);
    let mut out = def.clone();
    let mut run = vec![];
    for name in picked {
        let Some(suite) = def.testing.suite(&name) else {
            continue;
        };
        let mut s = suite.clone();
        // What the landing step's test groups filter: a whole suite's line, or the pick's.
        let mut lines = vec!["--workspace".to_string()];
        if s.dev_command.is_some() {
            match crate::suites::narrow_for_batch_paths(
                def,
                suite,
                wt,
                &item.parent,
                &[],
                None,
                None,
                &mut String::new(),
            ) {
                Ok((narrowed, _, groups)) => {
                    s = narrowed;
                    lines = groups;
                }
                Err(why) if why.starts_with(crate::suites::BATCH_NOT_RUN) => continue,
                // Cannot be narrowed: the suite, as far as the cap lets it get.
                Err(_) => {}
            }
        }
        let tasks: Vec<u64> = item.tasks.clone();
        let at = crate::suites::AtLanding {
            d,
            project: &d.project(pid)?.id,
            wt,
            base: &item.parent,
            tasks: &tasks,
            reds: &Default::default(),
            passed: &Default::default(),
            regression: &Default::default(),
            overlap: None,
            rounds: &Default::default(),
        };
        match crate::suites::landing_groups(&at, suite, &s, &lines, false) {
            LandingGroups::Same(said) => note(d, item, said),
            LandingGroups::Nothing(said) => {
                note(d, item, Some(said));
                continue;
            }
            LandingGroups::Run(left, said) => {
                note(d, item, Some(said));
                s = *left;
            }
        }
        put(&mut out, capped(s));
        run.push(name);
    }
    // One exit runner: the landing tier's, else one the debts skipped.
    let exit = cfg
        .exit_suites()
        .unwrap_or_default()
        .iter()
        .find(|n| is_exit(n))
        .cloned()
        .or_else(|| exits.first().cloned());
    let own = crate::greenreuse::own_exit_scripts(wt, &paths);
    if let Some(name) = exit.filter(|_| !exits.is_empty() || !own.is_empty()) {
        let finished = crate::exitcov::exit_times(&d.cfg.landing_dir(), &d.project(pid)?.id);
        let narrowed = def.testing.suite(&name).map(|s| {
            let list = crate::landing::untested_exit_list(
                wt,
                &item.parent,
                &paths,
                &own,
                s.jobs,
                &finished,
            );
            crate::suites::narrow_exit_for_landing(s, &list)
        });
        if let Some(Ok((s, _))) = narrowed {
            put(&mut out, capped(s));
            run.push(name);
        }
    }
    Some((out, run))
}

/// The suites of `run` that ran a test or script and saw it fail, with those names.
pub(crate) fn failing(run: &crate::suites::OverRun) -> BTreeMap<String, Vec<String>> {
    run.failing
        .iter()
        .filter(|(s, _)| run.failed.contains(*s))
        .map(|(s, t)| {
            let t: Vec<String> = t
                .iter()
                .filter(|t| crate::exhausted::ran(t) && mason_testing::gates::is_test_name(t))
                .cloned()
                .collect();
            (s.clone(), t)
        })
        .filter(|(_, t)| !t.is_empty())
        .collect()
}

/// `def` with each suite of `tests` cut down to running those tests alone.
pub(crate) fn only(
    def: &Definition,
    tests: &BTreeMap<String, Vec<String>>,
) -> (Definition, Vec<String>) {
    let mut out = def.clone();
    let mut run = vec![];
    for (name, t) in tests {
        let Some(suite) = def.testing.suite(name) else {
            continue;
        };
        let mut s = suite.clone();
        s.command = crate::suites::rerun_command(suite, t, false);
        s.dev_command = None;
        s.min_tests = 1;
        s.left_out.clear();
        put(&mut out, capped(s));
        run.push(name.clone());
    }
    (out, run)
}

/// Whether `test`, as `suite` names it, is surely not in the tree of `parent`: an exit script
/// with no file there, or a Rust test path whose `fn` is nowhere in it.
pub(crate) fn absent_at(repo: &Path, parent: &str, exit: bool, test: &str) -> bool {
    if exit {
        let id = test.split_whitespace().next().unwrap_or(test);
        return git::run(
            repo,
            &["cat-file", "-e", &format!("{parent}:scripts/exit/{id}.sh")],
        )
        .is_err();
    }
    let Some((_, leaf)) = test.rsplit_once("::") else {
        return false;
    };
    git::command_in(repo)
        .args(["grep", "-q", "-w", "-F", &format!("fn {leaf}"), parent])
        .output()
        .is_ok_and(|o| o.status.code() == Some(1))
}

/// Run `item`; what it found, or `None` when it gave no result.
fn check(d: &Arc<Daemon>, pid: ProjectId, project: &str, item: &Item) -> Option<String> {
    let p = d.project(pid)?.clone();
    let tasks: Vec<TaskId> = item.tasks.iter().map(|t| TaskId(*t)).collect();
    let log_dir = d
        .cfg
        .task_dir(0)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("batches")
        .join(format!("{}-untested", item.batch));
    let run = |commit: &str, label: &str, pick: &crate::landing::UntestedPick| {
        let label = format!("b{}-untested{label}", item.batch);
        let batch = item.batch;
        crate::landing::run_untested(d, pid, &tasks, batch, commit, &log_dir, &label, pick)
    };
    // What was picked, kept for the reruns.
    let picked: std::cell::RefCell<Option<Definition>> = Default::default();
    let first = run(&item.tip, "", &|wt, cfg, def| {
        let (def, names) = targeted(d, pid, item, wt, cfg, def)?;
        *picked.borrow_mut() = Some(def.clone());
        Some((def, names))
    })?;
    let Some(first) = first else {
        return Some("no suite to run for the change".into());
    };
    if first.network.is_some() {
        return None;
    }
    for (suite, passed) in &first.passed {
        let _ = d.store.ledger_lift(suite, passed);
    }
    pay(d, item, &first.passed);
    if first.green {
        return Some("green".into());
    }
    let red = failing(&first);
    if red.is_empty() {
        return Some("unfinished or red with no failing test named: nothing ledgered".into());
    }
    let def = picked.into_inner()?;
    // A red that does not come back is nobody's.
    let again = run(&item.tip, "-rerun", &|_, _, _| Some(only(&def, &red)))??;
    if again.network.is_some() {
        return None;
    }
    let mut red = red;
    let back = failing(&again);
    for (suite, tests) in &mut red {
        tests.retain(|t| back.get(suite).is_some_and(|b| b.contains(t)));
    }
    red.retain(|_, t| !t.is_empty());
    if red.is_empty() {
        return Some("a red did not come back".into());
    }
    let base = run(&item.parent, "-parent", &|_, _, _| Some(only(&def, &red)))??;
    if base.network.is_some() {
        return None;
    }
    let at_base = failing(&base);
    for (suite, tests) in &mut red {
        let exit = def
            .testing
            .suite(suite)
            .is_some_and(crate::suites::is_exit_runner);
        // Did the parent's run of the suite get far enough to tell?
        let told = !base.failed.contains(suite)
            || (at_base.contains_key(suite) && !base.timed_out.contains(suite));
        tests.retain(|t| {
            if at_base.get(suite).is_some_and(|b| b.contains(t)) {
                return false;
            }
            told || absent_at(&p.path, &item.parent, exit, t)
        });
    }
    red.retain(|_, t| !t.is_empty());
    if red.is_empty() {
        return Some("red on the parent tip too: not this landing's".into());
    }
    // A test that passes alone is nobody's red (#4448).
    let mut alone_notes = vec![];
    for (suite, tests) in &mut red {
        let names: Vec<String> = tests.to_vec();
        let alone = crate::suites::red_alone::sift(
            d,
            &crate::suites::red_alone::Red {
                project: pid,
                commit: &item.tip,
                suite,
                tests: &names,
                printed: &first.notes.join("\n"),
                held: false,
                command: None,
                build: None,
            },
        );
        tests.retain(|t| !alone.passed(t));
        if !alone.note.is_empty() {
            alone_notes.push(alone.note);
        }
    }
    red.retain(|_, t| !t.is_empty());
    if red.is_empty() {
        return Some(alone_notes.join("; "));
    }
    for (suite, tests) in &red {
        let head = format!("{suite}: ");
        let notes: Vec<String> = first
            .notes
            .iter()
            .filter(|n| n.starts_with(&head))
            .cloned()
            .collect();
        for test in tests {
            record(d, pid, project, item, suite, test, &notes);
        }
    }
    let names: Vec<String> = red.values().flatten().cloned().collect();
    d.poke();
    Some(format!("red, ledgered: {}", names.join(", ")))
}

/// Put `test` in the ledger as red on the base at the new tip, with a filed or joined fix task.
fn record(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &str,
    item: &Item,
    suite: &str,
    test: &str,
    notes: &[String],
) {
    let now = crate::daemon::now_ms();
    let mut error = crate::base_fix_once::first_error(notes);
    if error.is_empty() {
        error = format!("{suite} failed");
    }
    let _ = d.store.ledger_seen_red_with(
        suite,
        test,
        "base",
        &item.tip,
        now,
        &error,
        project,
        now.saturating_add(mason_store::KNOWN_RED_TTL_MS),
    );
    let short = item.tip.get(..10).unwrap_or(&item.tip);
    let why = format!("`{test}` of `{suite}` fails after an untested landing");
    let mut red = crate::incident::Red::new(pid, suite, &item.tip);
    red.names = vec![test.to_string()];
    red.error = &error;
    let output = notes.join("\n");
    red.output = &output;
    red.evidence = crate::base_fix_once::evidence(item.batch, &item.tip, &why);
    let known = || match crate::basecheck::existing_fix_in(d, pid, project, test) {
        Some(crate::basecheck::Fix::Task(n)) => Some(n),
        _ => None,
    };
    let fix = crate::incident::report(d, &red, known, || {
        let tasks = hashes(&item.tasks);
        let tail: String = output.chars().take(3000).collect();
        let body = crate::basecheck::with_regression_note(format!(
            "`{test}` of `{suite}` fails on {project}'s base at {}: task {tasks} landed \
             in batch #{} without its tests (skipped by the owner). It fails there twice \
             and not on the parent tip {}. Batches excuse it from the known-red ledger \
             until this is fixed.\n\nOutput:\n```\n{tail}\n```\n\n{}\n",
            item.tip,
            item.batch,
            item.parent,
            crate::redfix::mark_line(&crate::redfix::signature(suite, &item.tip)),
        ));
        Some(crate::incident::Filing::urgent(
            format!("{test} fails on {short}"),
            body,
        ))
    });
    if let Some(n) = fix {
        let _ = d.store.ledger_set_fix(suite, test, n);
    }
}

/// Take what passed off what the tasks' debts owe; a debt whose owed tests and scripts are all
/// green is paid, and the settle pass looks at the rest.
fn pay(d: &Arc<Daemon>, item: &Item, passed: &BTreeMap<String, Vec<String>>) {
    let green: BTreeSet<&str> = passed.values().flatten().map(String::as_str).collect();
    if green.is_empty() {
        return;
    }
    let holds = |line: &str| {
        if let Some(t) = line.strip_prefix("test:") {
            let tail = format!("::{t}");
            green.iter().any(|g| *g == t || g.ends_with(&tail))
        } else if let Some(id) = line.strip_prefix("exit:") {
            green
                .iter()
                .any(|g| g.split_whitespace().next() == Some(id))
        } else {
            false
        }
    };
    for row in item.tasks.iter().flat_map(|t| owner_debts(d, *t)) {
        let left: Vec<&str> = row.owed.lines().filter(|l| !holds(l)).collect();
        if left.len() == row.owed.lines().count() {
            continue;
        }
        let had_test = row.owed.lines().any(|l| l.starts_with("test:"));
        let owes_one = left
            .iter()
            .any(|l| l.starts_with("test:") || l.starts_with("exit:"));
        if had_test && !owes_one {
            let how = format!(
                "the check after batch #{} passed every test it owed on {}",
                item.batch,
                item.tip.get(..10).unwrap_or(&item.tip)
            );
            let _ = d.store.pay_debt(row.id, crate::daemon::now_ms(), &how);
        } else {
            let _ = d.store.set_debt_owed(row.id, &left.join("\n"), &row.head);
        }
    }
    crate::suites::request_settle(d);
}
