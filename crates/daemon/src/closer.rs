// SPDX-License-Identifier: GPL-3.0-or-later

//! An explorer closes a task with no change (s254, decision 0249).
//!
//! `submit_close` ends the explore step. The task does not close at once: it asks the owner a
//! decision card, "Close #N: <kind>: <evidence>", with the options "Close now" and "Reopen and
//! explore", and waits in a veto window: 24 hours for the owner's own tasks, 2 hours for tasks
//! MASON or its agents filed. When the window ends with no answer the task is closed
//! (`ClosedNoChange`); "Close now" closes it at once; any other answer reopens it, back in
//! exploring with what the owner said. The pending close is a row in the store, so it survives a
//! restart, and a loop looks at the rows.
//!
//! A fix task MASON filed for a red (its body says so, whatever its trust) always gets the short
//! window. It is closed with no card when MASON can prove the close itself (decision 4072): the
//! agent's `fixed_by` commit is on the base tip and was not in any commit the red was seen at, or
//! the task it duplicates has landed. Green test records after the red prove it too (decision
//! 4569).
//!
//! A task an agent filed is also closed with no card when `fixed_by` landed on the base after the
//! task was filed and touches a file its body names. The card of any other close raises no
//! `needs_you` alert ([`quiet`]), unless the owner filed the task (decision 4779).

use crate::daemon::{now_ms, Daemon};
use crate::jobs::Ctx;
use crate::redfix;
use mason_adapter_api::card::{Card, CardOption, Origin};
use mason_core::*;
use mason_landing::git;
use mason_store::ExploreClose;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// The label of the option that closes the task at once.
pub const CLOSE_NOW: &str = "Close now";
/// The label of the option that sends it back to exploring.
pub const REOPEN: &str = "Reopen and explore";

/// The line the scheduled-CI and coverage filers write in the body of a task for a red.
pub(crate) const FILED_FOR_RED: &str = "MASON filed this task for a red.";

/// What those filers wrote before [`FILED_FOR_RED`], for the tasks already open. Whole lines
/// only: a ticket that merely quotes them is not one of these tasks.
fn filed_before_the_line(line: &str) -> bool {
    (line.starts_with("Filed by the scheduled CI run `") && line.ends_with("`."))
        || line == "Filed from the exit-script coverage job (task 3745)."
}

/// Did MASON file this task for a red? Read from the body: MASON's red filers file with the
/// owner's trust, so the trust value does not say.
fn filed_for_a_red(body: &str) -> bool {
    redfix::signature_of(body).is_some()
        || body.contains(crate::ci_watch::FOUND_BY)
        || body.lines().map(str::trim).any(|l| {
            l == FILED_FOR_RED || l.starts_with(crate::ci_watch::CI_RED) || filed_before_the_line(l)
        })
}

fn short_window(trust: TrustSource, body: &str) -> bool {
    trust == TrustSource::OwnerAgent || filed_for_a_red(body)
}

/// Is the task's open question an explorer's close that may wait out its window unannounced
/// (decision 4779)? Its card recommends closing, and closing drops no work the owner asked for:
/// the owner did not file the task, or it was filed for a red.
pub(crate) fn quiet(d: &Daemon, t: &Task) -> bool {
    (t.trust != TrustSource::Owner || filed_for_a_red(&t.body))
        && matches!(d.store.explore_close(t.id.0), Ok(Some(_)))
        && crate::attention::card_of(d, t).is_some_and(|(c, _)| {
            c.key == "explore-close"
                && c.options
                    .iter()
                    .any(|o| o.recommended && o.label == CLOSE_NOW)
        })
}

/// How long the owner has to veto: tasks MASON or its agents filed get the short window.
pub fn window(d: &Daemon, trust: TrustSource, body: &str) -> Duration {
    if short_window(trust, body) {
        d.cfg.close_window_agent
    } else {
        d.cfg.close_window_owner
    }
}

/// Every commit the body says the red was seen at: the mark or CI-watch key, the watch's
/// `Commit:` line, the coverage job's opening line and later sightings, and the later batches
/// that met it.
fn seen_at(body: &str) -> Vec<&str> {
    body.lines()
        .map(str::trim)
        .filter_map(|l| {
            if let Some(sig) = l
                .strip_prefix(redfix::MARK)
                .or_else(|| l.strip_prefix(crate::ci_watch::CI_RED))
            {
                let (check, sha) = sig.trim().rsplit_once('@')?;
                (!check.starts_with("release:")).then_some(sha)
            } else if let Some(sha) = l.strip_prefix("Commit: ") {
                Some(sha)
            } else if let Some(rest) = l.strip_prefix("These exit scripts of ") {
                rest.split_once(" fail on `")?.1.split('`').next()
            } else if let Some(rest) = l.strip_prefix("Also failing in the coverage run at ") {
                rest.split(':').next()
            } else {
                let met = l.strip_prefix("Also met by batch #")?;
                met.split_once(" at ")?.1.split(':').next()
            }
        })
        .map(str::trim)
        .filter(|s| is_hash(s))
        .collect()
}

fn is_hash(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Is `fixed_by` on the base tip and in none of the commits the red was seen at? A git read that
/// fails, or a red with no known commit, answers no.
fn fixes_the_red(c: &Ctx, body: &str, fixed_by: &str) -> bool {
    let repo = &c.project.path;
    let commit = |rev: &str| git::rev_parse(repo, rev).ok().map(|s| s.trim().to_string());
    let seen = seen_at(body);
    let (Some(fix), Some(tip)) = (commit(fixed_by), commit(&c.project.base_ref())) else {
        return false;
    };
    !seen.is_empty()
        && git::is_ancestor(repo, &fix, &tip)
        && seen
            .iter()
            .all(|s| commit(s).is_some_and(|s| !git::is_ancestor(repo, &fix, &s)))
}

/// The words of `body` that can name a file: a path as it stands in the repository, or its
/// end from some directory on. A bare word or file name does not count, unless it is the whole
/// path of a file at the root.
fn paths_named(body: &str) -> impl Iterator<Item = &str> {
    body.split(|c: char| !(c.is_ascii_alphanumeric() || "_./-".contains(c)))
        .map(|w| w.trim_start_matches("./").trim_end_matches('.'))
        .filter(|w| !w.is_empty())
}

/// Did `fixed_by` land on the base after the task was filed, changing a file its body names, and
/// in none of the commits a red was seen at? A git read that fails answers no.
fn landed_since_filing(c: &Ctx, body: &str, fixed_by: &str) -> bool {
    let Some(filed) =
        c.d.world()
            .ok()
            .and_then(|w| w.tasks.get(&c.task).map(|t| t.enqueued_at.0 / 1000))
    else {
        return false;
    };
    let repo = &c.project.path;
    let commit = |rev: &str| git::rev_parse(repo, rev).ok().map(|s| s.trim().to_string());
    let (Some(fix), Some(tip)) = (commit(fixed_by), commit(&c.project.base_ref())) else {
        return false;
    };
    if !git::is_ancestor(repo, &fix, &tip) {
        return false;
    }
    // The base as it was when the task was filed: a commit made earlier on a branch, and merged
    // since, landed after it.
    let before = format!("--min-age={filed}");
    let Ok(then) = git::run(repo, &["rev-list", "-1", "--first-parent", &before, &tip]) else {
        return false;
    };
    let then = then.trim();
    if !then.is_empty() && git::is_ancestor(repo, &fix, then) {
        return false;
    }
    if seen_at(body)
        .iter()
        .any(|s| commit(s).is_none_or(|s| git::is_ancestor(repo, &fix, &s)))
    {
        return false;
    }
    // Against the first parent, so a merge counts everything it brought in.
    let parent = format!("{fix}^1");
    let Ok(changed) = git::run(
        repo,
        &["diff", "--name-only", "--no-renames", &parent, &fix],
    ) else {
        return false;
    };
    changed.lines().any(|file| {
        paths_named(body).any(|named| {
            file == named
                || named.contains('/')
                    && file
                        .strip_suffix(named)
                        .is_some_and(|dir| dir.ends_with('/'))
        })
    })
}

/// Every test the body names: its "- `name`" lines and its "Failing:" lines, outside quoted
/// logs and job lists. `None` when some of the red has no test name, so that green tests cannot
/// speak for all of it: a job whose log names none, or a CI-watch red with no "Failing:" line.
fn tests_named(body: &str) -> Option<Vec<&str>> {
    let (mut names, mut fenced, mut jobs, mut failing) = (vec![], false, false, false);
    for l in body.lines().map(str::trim_end) {
        if l.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if l.starts_with("Log tail of ") || l.contains("its log names no test") {
            return None;
        }
        let item = l.strip_prefix("- `").and_then(|n| n.strip_suffix('`'));
        jobs = l == "Jobs:" || (jobs && item.is_some());
        if let Some(list) = l.strip_prefix("Failing: ") {
            failing = true;
            names.extend(
                list.trim_end_matches('.')
                    .split(", ")
                    .map(|n| n.trim_matches('`')),
            );
        } else if let Some(name) = item.filter(|_| !jobs) {
            names.push(name);
        }
    }
    if body.contains(crate::ci_watch::FOUND_BY) && !failing {
        return None;
    }
    (!names.is_empty()).then_some(names)
}

/// The commit that shows every test the body names green after the red, with no red since.
fn green_since(c: &Ctx, body: &str) -> Option<String> {
    // A green run says nothing about a flake.
    let w = c.d.world().ok()?;
    if w.tasks.get(&c.task)?.title.contains(" flaky ") {
        return None;
    }
    let commit = |rev: &str| git::rev_parse(&c.project.path, rev).ok();
    let seen = seen_at(body)
        .into_iter()
        .map(|s| commit(s).map(|s| s.trim().to_string()))
        .collect::<Option<Vec<_>>>()?;
    if seen.is_empty() {
        return None;
    }
    let mut shown = None;
    for test in tests_named(body)? {
        shown = Some(crate::fix_moot::green_since(
            &c.d,
            c.project_id,
            &seen,
            test,
        )?);
    }
    shown
}

/// Why this close needs no card, when MASON can check that for itself, and the commit that
/// proves the work done, if it is a commit that does.
fn proven(
    c: &Ctx,
    body: &str,
    close: &ExploreClose,
    fixed_by: Option<&str>,
) -> Option<(String, Option<String>)> {
    let by_agent = c.trust == TrustSource::OwnerAgent;
    if let Some(sha) = fixed_by.filter(|s| by_agent && is_hash(s)) {
        if landed_since_filing(c, body, sha) {
            let why = format!(
                "{sha} landed on the base after the task was filed and changes a file it names"
            );
            return Some((why, Some(sha.to_string())));
        }
    }
    if !filed_for_a_red(body) {
        return None;
    }
    if let Some(sha) = fixed_by.filter(|s| is_hash(s)) {
        if fixes_the_red(c, body, sha) {
            let why = format!("the fix {sha} is on the base and is newer than the red");
            return Some((why, Some(sha.to_string())));
        }
    }
    if let Some(sha) = green_since(c, body) {
        let why = format!("every test it names is green after the red (at {sha}), with none since");
        return Some((why, Some(sha)));
    }
    let other = close.duplicate_of.filter(|_| close.kind == "duplicate")?;
    let w = c.d.world().ok()?;
    let t = w.tasks.get(&TaskId(other))?;
    (other != close.task && t.project == c.project_id && t.landed == Some(LandedOutcome::Merged))
        .then(|| (format!("#{other} has landed"), None))
}

/// What is written on the closed task: why it was closed without a change.
pub fn reason(c: &ExploreClose) -> String {
    format!(
        "closed by exploring, {}{}: {}",
        c.kind,
        c.duplicate_of
            .map_or(String::new(), |n| format!(" of #{n}")),
        c.evidence
    )
}

/// The decision card for a pending close.
pub fn card(task: u64, c: &ExploreClose, hours: u64) -> Card {
    let kind = match c.duplicate_of {
        Some(n) => format!("{} of #{n}", c.kind),
        None => c.kind.clone(),
    };
    let evidence: String = c.evidence.split_whitespace().collect::<Vec<_>>().join(" ");
    let head = format!("Close #{task}: {kind}: ");
    let room = 200usize.saturating_sub(head.chars().count());
    let short: String = evidence.chars().take(room).collect();
    Card {
        ask: format!("{head}{short}"),
        why: format!(
            "Exploring found nothing to build. It closes with no change by itself after {hours} hour(s) unless you reopen it."
        ),
        options: vec![
            CardOption {
                label: CLOSE_NOW.into(),
                recommended: true,
                ..Default::default()
            },
            CardOption {
                label: REOPEN.into(),
                recommended: false,
                ..Default::default()
            },
        ],
        evidence: vec![evidence.chars().take(300).collect()],
        links: vec![],
        key: "explore-close".into(),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    }
}

/// The step ended with an accepted `submit_close`: record it and ask the owner.
pub fn ask(c: &Ctx, a: &Value) {
    let d = &c.d;
    let now = now_ms();
    // Read again: a batch may have added a later sighting since the step began.
    let body = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&c.task).map(|t| t.body.clone()))
        .unwrap_or_else(|| c.body.clone());
    let window = window(d, c.trust, &body);
    let hours = window.as_secs().div_ceil(3600);
    let close = ExploreClose {
        task: c.task.0,
        kind: a["kind"].as_str().unwrap_or("already_done").to_string(),
        duplicate_of: a["duplicate_of"].as_u64(),
        evidence: a["evidence"].as_str().unwrap_or_default().to_string(),
        deadline_ms: now + window.as_millis() as u64,
        at_ms: now,
    };
    if let Some((why, sha)) = proven(c, &body, &close, a["fixed_by"].as_str()) {
        let reason = format!("{}; closed without a card: {why}", reason(&close));
        let closed = d.emit(EventKind::ClosedNoChange {
            task: c.task,
            reason: reason.clone(),
        });
        // Not closed: ask, as for any other close.
        if closed.is_ok() {
            // Its incident closes with it when a commit proves the fix (task 4320).
            if let Some(sha) = sha {
                crate::incident::closed_by(d, c.project_id, c.task.0, &sha);
            }
            let _ = d.store.record_intervention(
                "fix_moot",
                Some(c.task.0),
                &c.project.id,
                "mason",
                &reason,
                &reason,
                now,
            );
            return;
        }
    }
    let text = card(c.task.0, &close, hours).to_text();
    // Written first: a restart between the two still closes it when the window ends, and a
    // question that did not get asked is asked again by the step's own recovery.
    if d.store.put_explore_close(&close).is_err() {
        return c.fail("could not record the close");
    }
    c.emit(EventKind::QuestionAsked {
        task: c.task,
        question: text,
    });
}

/// Close what has waited out its window; forget a close whose task is gone or no longer waiting.
pub fn expire(d: &Arc<Daemon>) {
    let Ok(w) = d.world() else { return };
    let now = now_ms();
    for c in d.store.explore_closes().unwrap_or_default() {
        let Some(t) = w.tasks.get(&TaskId(c.task)) else {
            let _ = d.store.clear_explore_close(c.task);
            continue;
        };
        if t.state.is_terminal() {
            let _ = d.store.clear_explore_close(c.task);
            continue;
        }
        if now < c.deadline_ms || t.state != State::NeedsAttention {
            continue;
        }
        let _ = d.store.clear_explore_close(c.task);
        let _ = d.emit(EventKind::ClosedNoChange {
            task: TaskId(c.task),
            reason: reason(&c),
        });
        tracing::info!(
            task = c.task,
            "closed with no change: its veto window passed"
        );
    }
}

pub fn spawn(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "explore-close", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let tick = d.cfg.close_tick;
        expire(&d);
        crate::owner_wait::tick(&d);
        drop(d);
        crate::bg::sleep(tick);
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(kind: &str, dup: Option<u64>, evidence: &str) -> ExploreClose {
        ExploreClose {
            task: 7,
            kind: kind.into(),
            duplicate_of: dup,
            evidence: evidence.into(),
            deadline_ms: 0,
            at_ms: 0,
        }
    }

    #[test]
    fn the_card_says_what_closes_and_offers_close_now_and_reopen() {
        let c = card(7, &close("duplicate", Some(4), "same change as #4"), 24);
        assert_eq!(c.ask, "Close #7: duplicate of #4: same change as #4");
        assert_eq!(
            c.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            [CLOSE_NOW, REOPEN]
        );
        assert_eq!(c.options.iter().filter(|o| o.recommended).count(), 1);
        assert!(c.why.contains("24 hour"), "{}", c.why);
        // A long piece of evidence is cut to fit the 200 characters of an ask.
        let long = card(7, &close("already_done", None, &"x".repeat(900)), 2);
        assert!(
            long.ask.chars().count() <= 200,
            "{}",
            long.ask.chars().count()
        );
        assert!(long.ask.starts_with("Close #7: already_done: "));
    }

    #[test]
    fn a_red_fix_task_gets_the_short_window() {
        let marked = format!("x\n{}\n", redfix::mark_line("unit@0123456789"));
        for body in [
            marked.as_str(),
            "y\nci-red: CI/docs@0123456789\n",
            "z\n\nFound by the base-branch CI watch.",
        ] {
            assert!(short_window(TrustSource::Owner, body), "{body}");
        }
        // The scheduled-CI and coverage filers, with their shared line and as they wrote
        // before it.
        for body in [
            format!("`CI/x` red.\n\n{FILED_FOR_RED}\n"),
            "Jobs:\n\nFiled by the scheduled CI run `nightly`.".to_string(),
            "Jobs:\n\nFiled by the scheduled CI run `full`.\n<!-- m -->".to_string(),
            "x\n\nFiled from the exit-script coverage job (task 3745).".to_string(),
        ] {
            assert!(short_window(TrustSource::Owner, &body), "{body}");
        }
        let quoting = "Bodies say \"Filed by the scheduled CI run `x`.\" and more.";
        assert!(!short_window(TrustSource::Owner, quoting));
        assert!(!short_window(TrustSource::Owner, "Please add a button"));
        assert!(short_window(TrustSource::OwnerAgent, "Please add a button"));
    }

    #[test]
    fn every_sighting_of_a_red_is_read() {
        let body = "mason-red-fix: unit@0123456789\nCommit: abcdef0123\n\
                    Also met by batch #7 at 9999999999: red\nCommit: c\n\
                    mason-red-fix: release:mason@1234567\n";
        assert_eq!(seen_at(body), ["0123456789", "abcdef0123", "9999999999"]);
    }

    #[test]
    fn the_coverage_jobs_commits_are_read() {
        let body = "These exit scripts of mason fail on `0123456789`, in the coverage run.\n\
                    Also failing in the coverage run at abcdef0123: s1.\n";
        assert_eq!(seen_at(body), ["0123456789", "abcdef0123"]);
    }

    #[test]
    fn a_green_proof_needs_every_test_of_the_red_named() {
        let listed = "Jobs:\n- `CI/x`\n\n- `a`\n```\n- `log`\n```\n\nFailing: b, `c`.";
        assert_eq!(tests_named(listed), Some(vec!["a", "b", "c"]));
        for body in [
            "Jobs:\n- `CI/x`\n\nRun: u",
            "- `a`\n### Job group `g`: its log names no test",
            "- `a`\nLog tail of the rerun:",
            "- `a`\n\nFound by the base-branch CI watch.",
        ] {
            assert_eq!(tests_named(body), None, "{body}");
        }
    }

    #[test]
    fn the_closed_task_says_why() {
        assert_eq!(
            reason(&close("duplicate", Some(4), "same change")),
            "closed by exploring, duplicate of #4: same change"
        );
        assert_eq!(
            reason(&close("not_a_problem", None, "it works")),
            "closed by exploring, not_a_problem: it works"
        );
    }
}
