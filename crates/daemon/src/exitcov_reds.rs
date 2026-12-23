// SPDX-License-Identifier: GPL-3.0-or-later

//! What becomes of an exit script that fails in a coverage run (task 3745). A failure under
//! coverage is only a suspicion: the script is run once more without instrumentation. One that
//! fails there too is red at the base: it enters the known-red ledger with a fix task per cause,
//! and does not count toward `known_red_max` (no landing caused it). One that passes is recorded
//! as failing only under coverage and is not run again until its text, or the code it runs,
//! changes. What is waiting and what was decided is kept in `confirm.kv` beside the map.

use crate::daemon::{now_ms, Daemon};
use crate::exitcov::{decide, now_secs, script_hashes, script_id, ExitMap, MAX_AGE_SECS};
use crate::exitcov_job::Why;
use crate::suites::Confirmed;
use mason_core::failure_cause::{group, Cause, Failure};
use mason_core::{Effect, EventKind, Priority, ProjectId, TaskId, TrustSource};
use mason_landing::git;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The ledger owner of an entry from this source: shown like any base red, but left out of the
/// known-red ceiling.
pub const LEDGER_OWNER: &str = "mason:exitcov";

/// How long after a confirmation that could not be made the next is tried (seconds).
const RETRY_SECS: u64 = 3600;

/// What a confirmation found of a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It passes without instrumentation.
    CoverageOnly,
    Red,
    /// Over its time limit without instrumentation.
    Slow,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Verdict::CoverageOnly => "fails only under coverage",
            Verdict::Red => "red",
            Verdict::Slow => "over its time limit",
        }
    }

    fn parse(s: &str) -> Option<Verdict> {
        [Verdict::CoverageOnly, Verdict::Red, Verdict::Slow]
            .into_iter()
            .find(|v| v.word() == s)
    }
}

/// One script: the text and commit it was suspected or judged at. `verdict` is `None` while it
/// waits to be confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub hash: u64,
    pub commit: String,
    /// Unix seconds of the verdict.
    pub at: u64,
    pub verdict: Option<Verdict>,
}

/// `(project, script path)` -> its record.
pub type Records = BTreeMap<(String, String), Record>;

static FILE: Mutex<()> = Mutex::new(());
/// Data directories with a confirmation going, and those whose last one failed (retry time).
static BUSY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static NOT_BEFORE: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn dir_of(d: &Daemon) -> PathBuf {
    d.cfg.data_dir.join("exitcov")
}

fn read(dir: &Path) -> Records {
    let text = std::fs::read_to_string(dir.join("confirm.kv")).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [project, script, hash, commit, at, verdict] = f[..] else {
                return None;
            };
            Some((
                (project.to_string(), script.to_string()),
                Record {
                    hash: hash.parse().ok()?,
                    commit: commit.to_string(),
                    at: at.parse().ok()?,
                    verdict: Verdict::parse(verdict),
                },
            ))
        })
        .collect()
}

fn write(dir: &Path, r: &Records) {
    let text: String = r
        .iter()
        .map(|((p, s), r)| {
            format!(
                "{p}\t{s}\t{}\t{}\t{}\t{}\n",
                r.hash,
                r.commit,
                r.at,
                r.verdict.map_or("pending", Verdict::word)
            )
        })
        .collect();
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("confirm.kv.tmp");
    if std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, dir.join("confirm.kv")))
        .is_err()
    {
        tracing::warn!("exit-script confirmations: cannot write them");
    }
}

/// What is recorded for every suspected script of this daemon.
pub fn records(d: &Daemon) -> Records {
    let _g = lock(&FILE);
    read(&dir_of(d))
}

fn change(dir: &Path, f: impl FnOnce(&mut Records)) {
    let _g = lock(&FILE);
    let mut r = read(dir);
    f(&mut r);
    write(dir, &r);
}

/// The ledger suite of the project: the exit-script suite its confirmations run.
fn ledger_suite(d: &Daemon, pid: ProjectId) -> Option<String> {
    crate::suites::exit_suite(&d.current_def(pid)).map(|s| s.name.clone())
}

/// Does a ledger entry, or an open fix task, already name the script `id`?
fn covered(d: &Daemon, pid: ProjectId, project: &str, suite: &str, id: &str) -> bool {
    let entry = d.store.ledger().unwrap_or_default().iter().any(|r| {
        // The landing tier's and a `~ledger` re-run's entries name the script too.
        r.suite.starts_with(suite)
            && r.test == id
            && (r.project.is_empty() || r.project == project)
    });
    let title = format!("{id} fails on ");
    let listed = format!("\n- `{id}`\n");
    entry
        || d.world().is_ok_and(|w| {
            w.tasks.values().any(|t| {
                t.project == pid
                    && !t.state.is_terminal()
                    && (t.title.starts_with(&title)
                        || (t.title.contains(" fail on ") && t.body.contains(&listed)))
            })
        })
}

/// Has the code a script runs changed since it was found to fail only under coverage? With a map
/// entry for it, the rules a selection uses answer. Without one nothing says what it runs: it is
/// taken to have changed when the Rust code has, once the verdict is as old as a map entry gets.
fn code_changed(
    repo: &Path,
    old: Option<&ExitMap>,
    script: &str,
    was: &Record,
    tip: &str,
    now: u64,
) -> bool {
    if was.commit == tip {
        return false;
    }
    let run = |a: &[&str], i: Option<&[u8]>| crate::exitcov::git_in_dir(repo, a, i);
    if let Some((m, e)) = old.and_then(|m| Some((m, m.scripts.get(script)?))) {
        let sub = ExitMap {
            commit: was.commit.clone(),
            made_at: m.made_at,
            traced: m.traced,
            scripts: BTreeMap::from([(script.to_string(), e.clone())]),
            skipped: BTreeMap::new(),
        };
        let every = BTreeSet::from([script.to_string()]);
        return decide(&run, Some(&sub), &was.commit, tip, None)
            .map_or(true, |(sel, _)| sel.scripts(&every).contains(&script.to_string()));
    }
    now.saturating_sub(was.at) >= MAX_AGE_SECS
        && run(
            &[
                "diff",
                "--name-only",
                &was.commit,
                tip,
                "--",
                "crates",
                "Cargo.toml",
                "Cargo.lock",
                ".cargo",
            ],
            None,
        )
        .map_or(true, |o| !o.trim().is_empty())
}

const NEVER_RUN: &str = "never-run.kv";

/// `(project, script id)` of the scripts a full test never ran and no coverage pass has since.
fn read_never(dir: &Path) -> BTreeSet<(String, String)> {
    std::fs::read_to_string(dir.join(NEVER_RUN))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(p, s)| (p.to_string(), s.to_string()))
        .collect()
}

fn change_never(dir: &Path, f: impl FnOnce(&mut BTreeSet<(String, String)>)) {
    let _g = lock(&FILE);
    let mut set = read_never(dir);
    let before = set.clone();
    f(&mut set);
    if set == before {
        return;
    }
    let text: String = set.iter().map(|(p, s)| format!("{p}\t{s}\n")).collect();
    let _ = std::fs::create_dir_all(dir);
    if std::fs::write(dir.join(NEVER_RUN), text).is_err() {
        tracing::warn!("exit scripts that never ran: cannot keep them");
    }
}

/// A full test never ran these scripts (`s12`): neither red nor passed, the next coverage pass
/// runs them first.
pub fn note_never_run(d: &Daemon, project: &str, ids: &[String]) {
    change_never(&dir_of(d), |set| {
        set.extend(ids.iter().map(|i| (project.to_string(), i.clone())));
    });
}

/// Put the scripts a full test never ran at the head of what a coverage pass measures.
/// `hashes`: the runnable scripts of its commit.
pub fn never_run_first(
    d: &Daemon,
    project: &str,
    hashes: &BTreeMap<String, u64>,
    todo: &mut BTreeMap<String, Why>,
) {
    let never = {
        let _g = lock(&FILE);
        read_never(&dir_of(d))
    };
    for script in hashes.keys() {
        if never.contains(&(project.to_string(), script_id(script).to_string())) {
            todo.insert(script.clone(), Why::CutOff);
        }
    }
}

/// Take in what the shards of a stored wave measured at `tip`: queue the scripts that newly
/// exited nonzero for a confirmation (one over the time limit is slow, not red), and lift the
/// entries of this source whose script now passes. `old`: the map the pass began with.
pub fn note_wave(
    d: &Arc<Daemon>,
    project: &str,
    tip: &str,
    old: Option<&ExitMap>,
    wave: &[ExitMap],
) {
    let Some(pid) = d.project_id_by_name(project) else {
        return;
    };
    let Some(p) = d.project(pid) else {
        return;
    };
    let Some(suite) = ledger_suite(d, pid) else {
        return;
    };
    let dir = dir_of(d);
    change_never(&dir, |set| {
        for m in wave {
            for s in m.scripts.keys().chain(m.skipped.keys()) {
                set.remove(&(project.to_string(), script_id(s).to_string()));
            }
        }
    });
    let ours: BTreeSet<String> = d
        .store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.owner == LEDGER_OWNER && r.suite == suite && r.project == project)
        .map(|r| r.test)
        .collect();
    let now = now_secs();
    let mut passed = vec![];
    let mut suspects = vec![];
    for m in wave {
        for s in m.scripts.keys() {
            if ours.contains(script_id(s)) {
                passed.push(script_id(s).to_string());
            }
        }
        for (s, k) in &m.skipped {
            if !k.over_limit() && k.why.starts_with("exited ") {
                suspects.push((s.clone(), k.hash));
            }
        }
    }
    if !passed.is_empty() {
        let lifted = d.store.ledger_lift(&suite, &passed).unwrap_or_default();
        tracing::info!(?lifted, "known-red exit scripts pass again");
    }
    suspects.retain(|(s, _)| !covered(d, pid, project, &suite, script_id(s)));
    change(&dir, |records| {
        for (s, hash) in suspects {
            let key = (project.to_string(), s.clone());
            let wanted = match records.get(&key) {
                Some(r) if r.hash == hash => match r.verdict {
                    None | Some(Verdict::Slow) => false,
                    Some(Verdict::CoverageOnly) => code_changed(&p.path, old, &s, r, tip, now),
                    // Its entry and task are gone, and it fails again.
                    Some(Verdict::Red) => r.commit != tip,
                },
                _ => true,
            };
            if wanted {
                records.insert(
                    key,
                    Record {
                        hash,
                        commit: tip.to_string(),
                        at: now,
                        verdict: None,
                    },
                );
            }
        }
    });
}

fn pending(records: &Records) -> BTreeMap<String, Vec<(String, u64)>> {
    let mut out: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
    for ((p, s), r) in records {
        if r.verdict.is_none() {
            out.entry(p.clone()).or_default().push((s.clone(), r.hash));
        }
    }
    out
}

/// Start the waiting confirmations on a thread of their own, unless one is going.
pub fn kick(d: &Arc<Daemon>) {
    let dir = dir_of(d);
    if d.is_shutting_down()
        || lock(&BUSY).contains(&dir)
        || lock(&NOT_BEFORE).get(&dir).is_some_and(|t| now_secs() < *t)
        || pending(&records(d)).is_empty()
    {
        return;
    }
    let d = d.clone();
    std::thread::spawn(move || {
        let free = || {
            lock(&NOT_BEFORE).insert(dir.clone(), now_secs() + RETRY_SECS);
            lock(&BUSY).remove(&dir);
        };
        crate::bg::guarded(&d, "exit-script confirmation", free, || {
            confirm_pending(&d);
        });
    });
}

/// Confirm every waiting script, all of a project's in one run at its base branch's tip, and act
/// on what that says. One call at a time per daemon; returns how many scripts were answered.
pub fn confirm_pending(d: &Arc<Daemon>) -> usize {
    let dir = dir_of(d);
    if !lock(&BUSY).insert(dir.clone()) {
        return 0;
    }
    let mut answered = 0;
    for (project, scripts) in pending(&records(d)) {
        match confirm_project(d, &project, scripts) {
            Ok(n) => answered += n,
            Err(e) => {
                tracing::warn!(project, "exit-script confirmation not made: {e}");
                lock(&NOT_BEFORE).insert(dir.clone(), now_secs() + RETRY_SECS);
            }
        }
    }
    lock(&BUSY).remove(&dir);
    answered
}

fn confirm_project(
    d: &Arc<Daemon>,
    project: &str,
    scripts: Vec<(String, u64)>,
) -> Result<usize, String> {
    let dir = dir_of(d);
    let pid = d.project_id_by_name(project).ok_or("no such project")?;
    let p = d.project(pid).ok_or("no such project")?.clone();
    let suite = ledger_suite(d, pid).ok_or("the definition has no exit-script suite")?;
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let run = |a: &[&str], i: Option<&[u8]>| crate::exitcov::git_in_dir(&p.path, a, i);
    let hashes = script_hashes(&run, &tip)?;
    // A script whose text changed since, or that something now covers, is no longer asked about:
    // the next coverage run finds it again if it still fails.
    let (ask, moot): (Vec<_>, Vec<_>) = scripts.into_iter().partition(|(s, hash)| {
        hashes.get(s) == Some(hash) && !covered(d, pid, project, &suite, script_id(s))
    });
    change(&dir, |r| {
        for (s, _) in &moot {
            r.remove(&(project.to_string(), s.clone()));
        }
    });
    if ask.is_empty() {
        return Ok(0);
    }
    let ids: Vec<String> = ask.iter().map(|(s, _)| script_id(s).to_string()).collect();
    let Confirmed { passed, red, slow } =
        crate::suites::confirm_scripts(d, pid, &tip, &ids, &dir.join("confirm"))?;
    if !red.is_empty() {
        enter_reds(d, pid, project, &suite, &tip, &red);
    }
    let now = now_secs();
    let verdict_of = |id: &str| {
        if passed.iter().any(|x| x == id) {
            Some(Verdict::CoverageOnly)
        } else if red.iter().any(|x| x.0 == id) {
            Some(Verdict::Red)
        } else if slow.iter().any(|x| x == id) {
            Some(Verdict::Slow)
        } else {
            None
        }
    };
    let mut answered = 0;
    change(&dir, |r| {
        for (s, _) in &ask {
            let Some(v) = verdict_of(script_id(s)) else {
                continue;
            };
            if let Some(rec) = r.get_mut(&(project.to_string(), s.clone())) {
                tracing::info!(script = %s, commit = %tip, "{}", v.word());
                rec.verdict = Some(v);
                rec.commit = tip.clone();
                rec.at = now;
                answered += 1;
            }
        }
    });
    if answered < ask.len() {
        return Err(format!(
            "{} of {} scripts were not answered",
            ask.len() - answered,
            ask.len()
        ));
    }
    Ok(answered)
}

/// Enter the confirmed reds into the ledger and give each cause one fix task.
fn enter_reds(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &str,
    suite: &str,
    tip: &str,
    red: &[(String, String)],
) {
    let failures: Vec<Failure> = red
        .iter()
        .map(|(n, log)| Failure {
            name: n.clone(),
            log: log.clone(),
        })
        .collect();
    let now = now_ms();
    for cause in group(&failures) {
        let Some(task) = cause_task(d, pid, project, suite, tip, &cause) else {
            continue;
        };
        for id in &cause.names {
            // No error is recorded: the entry excuses the script by name, as a red of the whole
            // script has no one message to compare.
            let added = d.store.ledger_seen_red_with(
                suite,
                id,
                "base",
                tip,
                now,
                "",
                project,
                now.saturating_add(mason_store::KNOWN_RED_TTL_MS),
            );
            match added {
                Ok(true) => {
                    let _ = d.store.ledger_set_owner(suite, id, LEDGER_OWNER);
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(script = %id, "known-red entry not written: {e}");
                    continue;
                }
            }
            let _ = d.store.ledger_set_fix(suite, id, task);
        }
    }
}

/// The open fix task of a cause, or a new one naming every script of it.
fn cause_task(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &str,
    suite: &str,
    tip: &str,
    cause: &Cause,
) -> Option<u64> {
    let marker = format!(
        "<!-- exitcov-cause:{:016x} -->",
        crate::exitcov::script_hash(&cause.key)
    );
    let open = d.world().ok()?.tasks.values().find_map(|t| {
        (t.project == pid && !t.state.is_terminal() && t.body.contains(&marker)).then_some(t.id)
    });
    if let Some(TaskId(n)) = open {
        return Some(n);
    }
    let short = &tip[..tip.len().min(10)];
    let title = match &cause.names[..] {
        [one] => format!("{one} fails on {short}"),
        many => format!("{}: {} exit scripts fail on {short}", many[0], many.len()),
    };
    let list: String = cause.names.iter().map(|n| format!("- `{n}`\n")).collect();
    let from = &cause.names[0];
    let body = format!(
        "These exit scripts of {project} fail on `{tip}`, in the coverage run and again in an \
         ordinary run of `{suite}` without instrumentation. Their first failing line is the same \
         once paths, numbers and hashes are masked, so they are taken as one cause:\n\n\
         `{}`\n\n{list}\nThey are in the known-red ledger, so no task or batch is blamed for \
         them, and they do not count toward `known_red_max`. Make each of them pass.\n\n\
         Output tail of `{from}`:\n```\n{}\n```\n\n{marker}\n\nFiled from the exit-script \
         coverage job (task 3745).",
        cause.line, cause.log
    );
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title,
            body,
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| tracing::warn!("fix task of failing exit scripts not filed: {e}"))
        .ok()?;
    a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(task.0),
        _ => None,
    })
}
