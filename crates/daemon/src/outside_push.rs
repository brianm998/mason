// SPDX-License-Identifier: GPL-3.0-or-later

//! A push to develop that landing did not make is tested at once (#3172).
//!
//! On 2026-12-17 hand merges turned about 36 daemon tests red and nothing noticed for hours:
//! post-land runs cover only ranges landing itself pushed, and the red-develop watch needs the same
//! test failing in three tasks. Here a background pass watches each project's base tip. When the
//! tip has moved by commits no landing batch made, it runs the post-land suites for that range
//! (the range pick of #3132) at landing rank. Reds go into the known-red ledger with one fix task
//! per error signature, an alert on the landing page names the tip, and a green run pays the
//! debts the range owed, as a post-land run does.
//!
//! A commit is a landing's when it lies on the first-parent path of a recorded batch
//! (`base_tip..head`). A new tip is acted on only after it has stood for [`GRACE_MS`], so a batch
//! has recorded its head by then.

use crate::daemon::{now_ms, Daemon};
use mason_landing::git;
use mason_testing::basered;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// How long a new tip stands before it is judged an outside push.
pub const GRACE_MS: u64 = 120_000;

/// How long a direct push has from its confirmed red before it is reverted (#4321).
pub const REVERT_GRACE_MS: u64 = 30 * 60_000;

/// The alert of a direct push MASON took off the base.
pub const REVERTED_KEY: &str = "outside-push-reverted";

/// How often a run that gave no result (no network, no checkout) is tried for one tip.
const MAX_TRIES: u32 = 3;

/// The landing-page alert of a red outside push.
pub const ALERT_KEY: &str = "outside-push-red";

/// The landing-page alert of an outside push that no run could test.
pub const UNTESTED_KEY: &str = "outside-push-untested";

/// What the watch remembers of a project's base tip.
#[derive(Clone, Default, Debug)]
pub struct Watch {
    /// The tip everything up to which has been judged.
    pub last: String,
    /// A newer tip and when it was first seen.
    pub noticed: Option<(String, u64)>,
    /// Runs of the tip that gave no result.
    pub tries: u32,
    /// The tip an outside-push alert stands for.
    pub alert: Option<String>,
}

/// One post-land run for an outside range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub project: String,
    pub tip: String,
    pub suites: Vec<String>,
    pub green: bool,
    /// Only time ran out. The watch still owes this range a verdict.
    pub unfinished: bool,
    /// The fix tasks of a red run, one per error signature, each once.
    pub fixes: Vec<u64>,
    /// What a red run saw red: `(suite, test)`, the test empty for a suite that named none.
    pub red: Vec<(String, String)>,
}

/// A red direct push that is reverted unless a fix lands first (#4321), kept in the store so a
/// restart does not forget it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRevert {
    pub tip: String,
    /// The commits no landing made, oldest first.
    pub commits: Vec<String>,
    pub suites: Vec<String>,
    pub red: Vec<(String, String)>,
    pub fixes: Vec<u64>,
    /// When the red was confirmed.
    pub at: u64,
}

impl PendingRevert {
    fn json(&self) -> Value {
        json!({
            "tip": self.tip, "commits": self.commits, "suites": self.suites,
            "red": self.red, "fixes": self.fixes, "at": self.at,
        })
    }

    fn of(v: &Value) -> PendingRevert {
        let texts = |v: &Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        };
        PendingRevert {
            tip: v["tip"].as_str().unwrap_or("").to_string(),
            commits: texts(&v["commits"]),
            suites: texts(&v["suites"]),
            red: v["red"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| Some((n[0].as_str()?.to_string(), n[1].as_str()?.to_string())))
                .collect(),
            fixes: v["fixes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect(),
            at: v["at"].as_u64().unwrap_or(0),
        }
    }
}

fn pending_key(project: &str) -> String {
    format!("outside-revert:{project}")
}

fn pending(d: &Daemon, project: &str) -> Vec<PendingRevert> {
    d.store
        .meta(&pending_key(project))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().map(PendingRevert::of).collect())
        })
        .unwrap_or_default()
}

fn keep_pending(d: &Daemon, project: &str, list: &[PendingRevert]) {
    let text = Value::Array(list.iter().map(PendingRevert::json).collect()).to_string();
    if let Err(e) = d
        .store
        .edit_meta(&pending_key(project), move |_| Some(text.clone()))
    {
        tracing::warn!(project, "cannot keep the pending reverts: {e}");
    }
}

/// Is a fix for one of these tasks on the base, or on its way there?
fn fix_coming(d: &Daemon, fixes: &[u64]) -> bool {
    let Ok(w) = d.world() else { return false };
    fixes.iter().any(|f| {
        w.tasks.get(&mason_core::TaskId(*f)).is_some_and(|t| {
            t.state == mason_core::State::Landing
                || t.state == mason_core::State::Landed
                    && t.landed == Some(mason_core::LandedOutcome::Merged)
        })
    })
}

/// Revert the direct pushes whose grace is over and that no fix is coming for.
fn revert_due(
    d: &Arc<Daemon>,
    pid: mason_core::ProjectId,
    p: &crate::config::ProjectCfg,
    now: u64,
) {
    let all = pending(d, &p.id);
    let (due, wait): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|r| now >= r.at.saturating_add(REVERT_GRACE_MS));
    if due.is_empty() {
        return;
    }
    keep_pending(d, &p.id, &wait);
    for push in due {
        if fix_coming(d, &push.fixes) {
            tracing::info!(project = %p.id, tip = %push.tip, "direct push not reverted: a fix is coming");
            continue;
        }
        let names: Vec<String> = push.red.iter().map(|(_, t)| t.clone()).collect();
        match crate::landing::revert_outside(d, pid, &push) {
            Ok(Some((revert, reverted))) => {
                let text = format!(
                    "{} was red after a direct push: reverted {} in {}; bring the change back \
                     with the fix (a plain merge leaves it out)",
                    p.base,
                    reverted.join(", "),
                    short(&revert)
                );
                d.landing.clear(pid, ALERT_KEY);
                d.landing.raise(pid, REVERTED_KEY, "landing", &text);
                // Its fix tasks would else find the base green and not know why.
                for (fix, suite) in push.fixes.iter().zip(push.suites.iter().cycle()) {
                    let mut red = crate::incident::Red::new(pid, suite, &revert);
                    red.names = names.clone();
                    red.evidence = text.clone();
                    crate::incident::attach(d, *fix, &red);
                }
            }
            Ok(None) => {
                tracing::info!(project = %p.id, tip = %push.tip, "direct push not reverted: green now");
            }
            Err(why) => {
                tracing::warn!(project = %p.id, tip = %push.tip, "direct push not reverted: {why}");
                crate::incident::refused(d, pid, push.fixes.first().copied(), &names, &why);
            }
        }
        d.landing.wake();
        d.poke();
    }
}

fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

/// The error of one test's block in `lines`: the message under a `panicked at` line, else
/// the first line that reads as an error. Empty when the output has no block for the test.
fn error_of(test: &str, lines: &[&str]) -> String {
    let head = format!("---- {test} stdout ----");
    let Some(at) = lines.iter().position(|l| l.trim().ends_with(&head)) else {
        return String::new();
    };
    let block: Vec<&str> = lines[at + 1..]
        .iter()
        .take(60)
        .take_while(|l| !l.trim_start().starts_with("---- "))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(i) = block.iter().position(|l| l.contains("panicked at")) {
        // The message alone: the panic line names the test and the line, which tell reds apart
        // that have one cause.
        let msg = block.get(i + 1).copied().unwrap_or(block[i]);
        return msg.chars().take(300).collect();
    }
    if block.is_empty() {
        return String::new();
    }
    basered::first_error(&block.join("\n"))
}

/// `tests` grouped by how they failed: `(error, tests)` in order of first appearance. A test whose
/// output has no block of its own takes `fallback` (the suite's first error). Errors count as the
/// same when [`basered::normalise`] reads them alike (numbers and paths do not tell them apart).
pub fn signatures(tests: &[String], output: &str, fallback: &str) -> Vec<(String, Vec<String>)> {
    let lines: Vec<&str> = output.lines().collect();
    let mut groups: Vec<(String, String, Vec<String>)> = vec![];
    for t in tests {
        let own = error_of(t, &lines);
        let error = if own.is_empty() {
            fallback.to_string()
        } else {
            own
        };
        let key = basered::normalise(&error);
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.2.push(t.clone()),
            None => groups.push((key, error, vec![t.clone()])),
        }
    }
    groups.into_iter().map(|(_, e, t)| (e, t)).collect()
}

/// The commits of `listed` (first-parent, newest first) no landing made, oldest first.
pub fn outside_commits(listed: &[String], landing: &HashSet<String>) -> Vec<String> {
    listed
        .iter()
        .rev()
        .filter(|c| !landing.contains(*c))
        .cloned()
        .collect()
}

/// The commits of `listed` that recorded batches made: each batch's `base_tip..head` first-parent
/// path, or just its head when it recorded no base tip.
fn landing_commits(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    listed: &HashSet<String>,
) -> HashSet<String> {
    let mut made = HashSet::new();
    for b in d.store.batches(Some(&p.id), 500).unwrap_or_default() {
        if b.head.is_empty() || !listed.contains(&b.head) {
            continue;
        }
        made.insert(b.head.clone());
        if b.base_tip.is_empty() || !git::is_ancestor(&p.path, &b.base_tip, &b.head) {
            continue;
        }
        if let Ok(out) = git::run(
            &p.path,
            &[
                "rev-list",
                "--first-parent",
                &format!("{}..{}", b.base_tip, b.head),
            ],
        ) {
            made.extend(out.lines().map(|l| l.trim().to_string()));
        }
    }
    made
}

/// The notes `suite` wrote: those that start with its name and a colon.
fn suite_notes(notes: &[String], suite: &str) -> Vec<String> {
    let lead = format!("{suite}:");
    notes
        .iter()
        .filter(|n| n.starts_with(&lead))
        .cloned()
        .collect()
}

/// The suites of `r` that are really red: one that only ran out of time (stopped at its limit,
/// or scripts that never started and no script that ran failed) is not run, not red. Nothing is
/// recorded and no task filed for it; its scripts continue on a later run (#3388).
pub fn real_red(r: &crate::suites::OverRun) -> std::collections::BTreeSet<String> {
    r.failed
        .iter()
        .filter(|s| !r.unfinished_without_failure(s))
        .cloned()
        .collect()
}

/// The reds of a post-land run at `tip` go into the ledger, with one fix task per (suite, error
/// signature). Returns the tasks, each once.
pub fn record_red(
    d: &Arc<Daemon>,
    pid: mason_core::ProjectId,
    project: &str,
    tip: &str,
    r: &crate::suites::OverRun,
) -> Vec<u64> {
    let how = ("outside push", "a push that no landing batch made");
    record_red_as(d, pid, project, tip, r, how)
}

/// [`record_red`] for a red found another way: `how` is its short name and what it was.
pub(crate) fn record_red_as(
    d: &Arc<Daemon>,
    pid: mason_core::ProjectId,
    project: &str,
    tip: &str,
    r: &crate::suites::OverRun,
    (found, what): (&str, &str),
) -> Vec<u64> {
    let now = now_ms();
    let mut fixes: Vec<u64> = vec![];
    for suite in &real_red(r) {
        if r.timed_out.contains(suite) {
            continue;
        }
        let tests: Vec<String> = r
            .failing
            .get(suite)
            .map(|v| {
                v.iter()
                    .filter(|t| mason_testing::gates::is_test_name(t))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        // The run's notes are one entry per suite, led by its name: a suite takes its own first
        // error, never another suite's.
        let notes = suite_notes(&r.notes, suite);
        let output = notes.join("\n");
        let fallback = crate::base_fix_once::first_error(&notes);
        let tests = if tests.is_empty() {
            vec!["build".to_string()]
        } else {
            tests
        };
        for (error, group) in signatures(&tests, &output, &fallback) {
            let error = if error.is_empty() {
                format!("{suite} failed")
            } else {
                error
            };
            for t in &group {
                let _ = d.store.ledger_seen_red_with(
                    suite,
                    t,
                    "base",
                    tip,
                    now,
                    &error,
                    project,
                    now.saturating_add(mason_store::KNOWN_RED_TTL_MS),
                );
            }
            if crate::fix_moot::known_fixed(d, pid, project, tip, &group).is_some() {
                continue;
            }
            let names = group
                .iter()
                .take(30)
                .map(|t| format!("- `{t}`"))
                .collect::<Vec<_>>()
                .join("\n");
            let more = group.len().saturating_sub(30);
            let tail: String = output.chars().take(3000).collect();
            let body = crate::basecheck::with_regression_note(format!(
                "`{suite}` went red on {project}'s base at {tip} ({found}): {what}. {} test(s) fail with the same error: {error}\n\n{names}{}\n\n\
                 Output:\n```\n{tail}\n```\n\nFiled by the {found} watch.",
                group.len(),
                if more > 0 {
                    format!("\n- and {more} more")
                } else {
                    String::new()
                },
            ));
            let why = format!("`{suite}` red at {} ({found})", short(tip));
            let fix =
                crate::base_fix_once::join_existing_fix(d, pid, project, &group, tip, 0, &why)
                    .or_else(|| {
                        crate::base_fix_once::file_or_join_named(
                            d, pid, suite, &group, &error, tip, 0, &why, &body,
                        )
                    });
            if let Some(n) = fix {
                for t in &group {
                    let _ = d.store.ledger_set_fix(suite, t, n);
                }
                if !fixes.contains(&n) {
                    fixes.push(n);
                }
            }
        }
    }
    fixes
}

/// The alert text of a red outside push.
pub fn alert_text(base: &str, tip: &str, ran: &Ran) -> String {
    let fixes = ran
        .fixes
        .iter()
        .map(|f| format!("#{f}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{base} turned red at {} (outside push): {} {}",
        short(tip),
        ran.suites.join(", "),
        if fixes.is_empty() {
            String::new()
        } else {
            format!("(fix: {fixes})")
        }
    )
}

/// One pass over every project.
pub fn pass(d: &Arc<Daemon>) {
    pass_at(d, now_ms());
}

/// Test `tip`, pushed onto `before` by `mason push --override`, at once rather than after the
/// grace a landing's own record needs.
pub fn test_now(d: &Arc<Daemon>, pid: mason_core::ProjectId, before: &str, tip: &str) {
    let Some(p) = d.project(pid) else { return };
    let _one = d.pushes.watching.lock().unwrap_or_else(|e| e.into_inner());
    let mut w = d.landing.outside_watch(pid);
    // What the watch has not judged yet stays in the range.
    if w.last.is_empty() {
        w.last = before.to_string();
    }
    w.noticed = Some((tip.to_string(), 0));
    w.tries = 0;
    d.landing.set_outside_watch(pid, w);
    watch(d, pid, p, now_ms());
}

/// [`pass`] on a given clock; the runs it made.
pub fn pass_at(d: &Arc<Daemon>, now: u64) -> Vec<Ran> {
    // One pass at a time: two runs of one range would share their step hosts.
    let _one = d.pushes.watching.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = vec![];
    for (pid, p) in d.projects() {
        if d.is_shutting_down() {
            break;
        }
        if let Some(r) = watch(d, pid, p, now) {
            out.push(r);
        }
    }
    out
}

/// Whether a fetch that started at `last` is recent enough, at `now`, that another is not
/// wanted: the poll shares it.
pub fn fetched_within(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
    age: std::time::Duration,
) -> bool {
    last.is_some_and(|started| now.saturating_duration_since(started) < age)
}

fn watch(
    d: &Arc<Daemon>,
    pid: mason_core::ProjectId,
    p: &crate::config::ProjectCfg,
    now: u64,
) -> Option<Ran> {
    revert_due(d, pid, p, now);
    // The definition watcher fetches every `fetch_interval`; this pass shares that fetch.
    let _ = d.fetch_remote_if_older_than(pid, d.cfg.fetch_interval);
    // The ref files say the tip without a process; git is asked only when they cannot.
    let tip = crate::file_hold::read_ref(&p.path, &p.base_ref())
        .or_else(|| git::rev_parse(&p.path, &p.base_ref()).ok())?;
    let mut w = d.landing.outside_watch(pid);
    let save = |w: &Watch| d.landing.set_outside_watch(pid, w.clone());
    // An alert stands while the ledger still holds a red seen at its tip.
    if let Some(at) = w.alert.clone() {
        let held = d
            .store
            .ledger()
            .unwrap_or_default()
            .iter()
            .any(|r| r.source == "base" && r.first_base == at && r.project == p.id);
        if !held {
            d.landing.clear(pid, ALERT_KEY);
            w.alert = None;
        }
    }
    // The first look, or a rewritten history: nothing to judge, only a place to start from.
    if w.last.is_empty() || (w.last != tip && !git::is_ancestor(&p.path, &w.last, &tip)) {
        w.last = tip;
        w.noticed = None;
        w.tries = 0;
        save(&w);
        return None;
    }
    if tip == w.last {
        save(&w);
        return None;
    }
    let at = match &w.noticed {
        Some((t, at)) if *t == tip => *at,
        _ => {
            w.noticed = Some((tip.clone(), now));
            w.tries = 0;
            now
        }
    };
    if now < at.saturating_add(GRACE_MS) {
        save(&w);
        return None;
    }
    let listed: Vec<String> = git::run(
        &p.path,
        &["rev-list", "--first-parent", &format!("{}..{tip}", w.last)],
    )
    .ok()?
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| !l.is_empty())
    .collect();
    let set: HashSet<String> = listed.iter().cloned().collect();
    let made = landing_commits(d, p, &set);
    let outside = outside_commits(&listed, &made);
    let Some(first) = outside.first().cloned() else {
        // Every commit is a landing's: its own post-land run (if any) covers it.
        w.last = tip;
        w.noticed = None;
        save(&w);
        return None;
    };
    save(&w);
    let range = vec![(0u64, first), (0u64, tip.clone())];
    let ran = crate::landing::run_outside_post_land(d, pid, &range);
    let mut w = d.landing.outside_watch(pid);
    let ran = match ran {
        Ok(ran) => ran,
        Err(why) => {
            w.tries += 1;
            if w.tries >= MAX_TRIES {
                tracing::warn!(project = %p.id, tip = %tip, "outside push not tested: {why}");
                let short = tip.get(..10).unwrap_or(&tip);
                let text = format!("the outside push at {short} was not tested: {why}");
                d.landing.raise(pid, UNTESTED_KEY, "landing", &text);
                w.last = tip;
                w.noticed = None;
                w.tries = 0;
            }
            save(&w);
            return None;
        }
    };
    w.tries = 0;
    if ran.unfinished {
        // Keep the old tip and the elapsed grace so the next pass continues this range.
        save(&w);
        return Some(ran);
    }
    w.last = tip.clone();
    w.noticed = None;
    d.landing.clear(pid, UNTESTED_KEY);
    if ran.green {
        d.landing.clear(pid, ALERT_KEY);
        w.alert = None;
    } else {
        d.landing
            .raise(pid, ALERT_KEY, "landing", &alert_text(&p.base, &tip, &ran));
        let reverts = crate::landing::read_config(d, pid).is_ok_and(|c| c.post_land_revert);
        if reverts && !ran.red.is_empty() {
            let mut list = pending(d, &p.id);
            // A later push red in the same names is the same break.
            if !list
                .iter()
                .any(|r| r.red.iter().any(|n| ran.red.contains(n)))
            {
                list.push(PendingRevert {
                    tip: tip.clone(),
                    commits: outside,
                    suites: ran.suites.clone(),
                    red: ran.red.clone(),
                    fixes: ran.fixes.clone(),
                    at: now,
                });
                keep_pending(d, &p.id, &list);
            }
        }
        w.alert = Some(tip);
    }
    save(&w);
    d.landing.wake();
    d.poke();
    Some(ran)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(failed: &[&str]) -> crate::suites::OverRun {
        crate::suites::OverRun {
            failed: failed.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_run_that_only_ran_out_of_time_is_not_red() {
        // exit-scripts-landing at eb6d9cc16c: 10 passed, 0 failed, 309 not run (time budget 1200 s).
        let mut r = over(&["exit-scripts-landing"]);
        r.unfinished.insert(
            "exit-scripts-landing".into(),
            vec!["s100 (not run: out of time; cut at the run's time budget (1200 s))".into()],
        );
        r.notes.push(
            "exit-scripts-landing: unfinished, 303 script(s) left to continue: they did not run (out of time), no script that ran failed"
                .into(),
        );
        assert!(real_red(&r).is_empty());
        let mut t = over(&["exit-scripts-landing"]);
        t.timed_out.insert("exit-scripts-landing".into());
        assert!(real_red(&t).is_empty());
    }

    #[test]
    fn a_script_that_ran_and_failed_is_still_red() {
        let mut r = over(&["exit-scripts-landing", "other"]);
        r.unfinished.insert(
            "exit-scripts-landing".into(),
            vec!["s100 (not run: out of time)".into()],
        );
        r.failing
            .insert("exit-scripts-landing".into(), vec!["s7".into()]);
        let red = real_red(&r);
        assert!(red.contains("exit-scripts-landing"));
        assert!(
            red.contains("other"),
            "a red that named nothing and is not unfinished stays red"
        );
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tests_with_one_error_share_a_signature() {
        let out = "---- a::one stdout ----\nthread 'a::one' panicked at x.rs:10:5:\nno such table 7\n\
                   ---- a::two stdout ----\nthread 'a::two' panicked at x.rs:99:5:\nno such table 9\n\
                   ---- a::three stdout ----\nthread 'a::three' panicked at y.rs:1:1:\nother\n";
        let g = signatures(&names(&["a::one", "a::two", "a::three"]), out, "");
        assert_eq!(g.len(), 2, "{g:?}");
        assert_eq!(g[0].1, names(&["a::one", "a::two"]));
        assert_eq!(g[1].1, names(&["a::three"]));
    }

    #[test]
    fn a_test_without_a_block_takes_the_runs_first_error() {
        let g = signatures(&names(&["x", "y"]), "", "error: boom");
        assert_eq!(g, vec![("error: boom".to_string(), names(&["x", "y"]))]);
    }

    #[test]
    fn a_suite_with_no_test_names_takes_its_own_first_error_not_another_suites() {
        let notes = vec![
            "cargo-workspace: test result: ok. 4 passed; 0 failed".to_string(),
            "exit-scripts-landing: s12 exited 1\nerror: no such file".to_string(),
        ];
        let own = suite_notes(&notes, "exit-scripts-landing");
        assert_eq!(own.len(), 1);
        assert_eq!(
            crate::base_fix_once::first_error(&own),
            "error: no such file"
        );
        assert!(suite_notes(&notes, "lint").is_empty());
    }

    #[test]
    fn one_fetch_per_project_per_pass() {
        use std::time::{Duration, Instant};
        // Nine projects, many passes inside one fetch interval: each project is fetched once, by
        // whoever comes first; the later passes (and the other callers) share that fetch.
        let every = Duration::from_secs(120);
        let t0 = Instant::now();
        let mut last: Vec<Option<Instant>> = vec![None; 9];
        let mut fetches = 0;
        for pass in 0..10u64 {
            let now = t0 + Duration::from_secs(10 * pass);
            for l in last.iter_mut() {
                if !fetched_within(*l, now, every) {
                    fetches += 1;
                    *l = Some(now);
                }
            }
        }
        assert_eq!(fetches, 9);
        // Past the interval the next pass fetches again, once per project.
        let later = t0 + Duration::from_secs(10 * 9 + 120);
        assert!(last.iter().all(|l| !fetched_within(*l, later, every)));
    }

    #[test]
    fn landing_commits_are_left_out_oldest_first() {
        let listed = names(&["c", "b", "a"]);
        let made: HashSet<String> = ["b".to_string()].into();
        assert_eq!(outside_commits(&listed, &made), names(&["a", "c"]));
    }
}
