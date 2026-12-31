// SPDX-License-Identifier: GPL-3.0-or-later

//! The same red in two batches that share no task (#3569, decision 3630).
//!
//! Each reproduced, unexplained red is kept as a [`Sighting`] for a day. When a second batch of
//! the project reproduces the same test with the same first error, its members are all other
//! tasks, and the two bases are in line, the red is neither batch's: it goes into the known-red
//! ledger, gets one fix task and is excused in both.
//!
//! A batch whose base the base branch does not hold is stacked on the batch that base belongs
//! to and holds its changes, so it is no second witness: its reds are neither kept nor compared
//! (#4902).

use crate::basecheck::{self, Seen};
use crate::daemon::{now_ms, Daemon};
use crate::landing_triage::{Errors, Named};
use mason_core::ProjectId;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// How long a sighting counts.
pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

/// One batch's reproduced red of one test.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sighting {
    pub batch: u64,
    pub suite: String,
    pub test: String,
    /// The first error line, normalised; empty when the run gave none.
    pub error: String,
    /// The base commit the batch was built on.
    pub base: String,
    /// The batch's tasks.
    pub members: Vec<u64>,
    pub at_ms: u64,
    /// A later batch showed this red is not this batch's, and it has not acted on that yet.
    pub crossed: bool,
}

/// Where a project's sightings are kept (`meta`).
pub fn key(project: &str) -> String {
    format!("cross_batch_red:{project}")
}

fn decode(value: Option<String>) -> Vec<Sighting> {
    let rows: Vec<Value> = value
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    rows.iter()
        .map(|v| {
            let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            let number = |k: &str| v[k].as_u64().unwrap_or_default();
            Sighting {
                batch: number("batch"),
                suite: text("suite"),
                test: text("test"),
                error: text("error"),
                base: text("base"),
                members: v["members"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .collect(),
                at_ms: number("at_ms"),
                crossed: v["crossed"].as_bool().unwrap_or_default(),
            }
        })
        .collect()
}

fn encode(all: &[Sighting]) -> String {
    let rows: Vec<Value> = all
        .iter()
        .map(|s| {
            json!({
                "batch": s.batch,
                "suite": s.suite,
                "test": s.test,
                "error": s.error,
                "base": s.base,
                "members": s.members,
                "at_ms": s.at_ms,
                "crossed": s.crossed,
            })
        })
        .collect();
    Value::from(rows).to_string()
}

/// `project`'s sightings, for the views.
pub(crate) fn sightings(store: &mason_store::Store, project: &str) -> Vec<Sighting> {
    let key = key(project);
    decode(
        store
            .read(|c| {
                c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
                    r.get::<_, String>(0)
                })
            })
            .ok(),
    )
}

/// Change `project`'s sightings in one step.
pub fn edit(d: &Daemon, project: &str, change: impl FnOnce(&mut Vec<Sighting>) + Send + 'static) {
    let done = d.store.edit_meta(&key(project), move |old| {
        let mut all = decode(old);
        change(&mut all);
        Some(encode(&all))
    });
    if let Err(error) = done {
        tracing::warn!(project, %error, "could not keep the batches' red tests");
    }
}

/// What the other batches say of one of this batch's reds.
#[derive(Debug, PartialEq, Eq)]
enum Match<'a> {
    /// The same red, and the older of the two bases.
    Same(&'a Sighting, String),
    /// The same test with another first error: it does not count.
    OtherError(&'a Sighting),
    None,
}

/// Look for `mine` among `others`: the newest sighting of another batch in the window, with no
/// task in common and a base in line with `mine`'s (`ancestor(a, b)`: `a` is `b` or before it).
fn matching<'a>(
    others: &'a [Sighting],
    mine: &Sighting,
    now: u64,
    ancestor: &dyn Fn(&str, &str) -> bool,
) -> Match<'a> {
    let mut other_error = None;
    for o in others.iter().rev() {
        if o.batch == mine.batch
            || o.suite != mine.suite
            || o.test != mine.test
            || now.saturating_sub(o.at_ms) > WINDOW_MS
            || o.members.iter().any(|t| mine.members.contains(t))
            || o.base.is_empty()
            || mine.base.is_empty()
        {
            continue;
        }
        let older = if ancestor(&o.base, &mine.base) {
            &o.base
        } else if ancestor(&mine.base, &o.base) {
            &mine.base
        } else {
            continue;
        };
        if o.error == mine.error {
            return Match::Same(o, older.clone());
        }
        other_error.get_or_insert(o);
    }
    other_error.map_or(Match::None, Match::OtherError)
}

/// The batch that reproduced its reds.
pub(crate) struct Batch<'a> {
    pub project: ProjectId,
    pub project_name: &'a str,
    pub id: u64,
    pub base: &'a str,
    /// The batch's tasks.
    pub members: &'a [u64],
    /// Where the bases' ancestry is read.
    pub repo: &'a Path,
}

/// What the comparison came to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Found {
    /// Not this batch's: `(test, fix)` by suite.
    pub excused: BTreeMap<String, Vec<(String, Option<String>)>>,
    /// Lines for the batch note.
    pub notes: Vec<String>,
}

/// Keep `b`'s reproduced reds `asked`, and excuse each that another batch with no task in common
/// showed the same way. `seen` is each test's first failure line, `recorded` the error in the
/// form the ledger keeps.
pub(crate) fn settle(
    d: &Arc<Daemon>,
    b: &Batch,
    asked: &Named,
    seen: &Errors,
    recorded: &Errors,
) -> Found {
    let mut found = Found::default();
    let now = now_ms();
    let line_of = |errors: &Errors, suite: &str, test: &str| {
        errors
            .get(suite)
            .and_then(|e| e.iter().find(|(n, _)| n == test))
            .map_or_else(String::new, |(_, e)| e.clone())
    };
    let mine: Vec<Sighting> = asked
        .iter()
        .flat_map(|(suite, tests)| tests.iter().map(move |t| (suite, t)))
        .map(|(suite, test)| Sighting {
            batch: b.id,
            suite: suite.clone(),
            test: test.clone(),
            error: mason_testing::basered::normalise(&line_of(seen, suite, test)),
            base: b.base.to_string(),
            members: b.members.to_vec(),
            at_ms: now,
            crossed: false,
        })
        .collect();
    if mine.is_empty() {
        return found;
    }
    let unlanded =
        |base: &str| crate::landing_base_first::unlanded_base(d, b.project, b.project_name, base);
    if let Some(ahead) = unlanded(b.base) {
        found.notes.push(format!(
            "cross-batch: not compared: the base is the unlanded tree of {ahead}, not the base \
             branch's"
        ));
        return found;
    }
    // Kept and read in one step: of two batches that look at once, one sees the other.
    let others = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (out, new, id) = (others.clone(), mine.clone(), b.id);
    edit(d, b.project_name, move |all| {
        all.retain(|s| now.saturating_sub(s.at_ms) <= WINDOW_MS);
        all.retain(|s| {
            s.batch != id || !new.iter().any(|n| n.suite == s.suite && n.test == s.test)
        });
        *out.lock().unwrap_or_else(|e| e.into_inner()) = all.clone();
        all.extend(new);
    });
    let mut others = std::mem::take(&mut *others.lock().unwrap_or_else(|e| e.into_inner()));
    others.retain(|o| {
        !mine.iter().any(|m| m.suite == o.suite && m.test == o.test)
            || !crate::basecheck::off_base(d, b.project, &o.base)
    });
    let ancestor = |a: &str, c: &str| crate::anc::is_ancestor(b.repo, a, c);
    for m in &mine {
        let (other, older) = match matching(&others, m, now, &ancestor) {
            Match::Same(o, older) => (o, older),
            Match::OtherError(o) => {
                found.notes.push(format!(
                    "cross-batch: batch #{} has {} red with another first error, so it does not count",
                    o.batch, m.test
                ));
                continue;
            }
            Match::None => continue,
        };
        let members: Vec<u64> = b.members.iter().chain(&other.members).copied().collect();
        // What a member of either batch was filed to fix is that batch's (s3748).
        if crate::autoquarantine::fixed_by(&d.store, &m.suite, &members, now).contains(&m.test) {
            continue;
        }
        if let Some(fix) = ledger(d, b, m, other, &older, &members, seen, recorded) {
            found
                .excused
                .entry(m.suite.clone())
                .or_default()
                .push((m.test.clone(), fix.clone()));
            found.notes.push(format!(
                "cross-batch: {} is red in batches #{} and #{}, which share no task: red at the base{}",
                m.test,
                other.batch,
                b.id,
                fix.map_or(" (no fix is tracked)".to_string(), |f| format!(" (fix: {f})"))
            ));
            excuse_other(d, b.project_name, other);
        }
    }
    let excused: Named = found
        .excused
        .iter()
        .map(|(s, t)| (s.clone(), t.iter().map(|(t, _)| t.clone()).collect()))
        .collect();
    crate::batch_red_tests::based(&d.store, b.id, &excused, "red");
    found
}

/// Enter `m` in the known-red ledger and file or join its fix task. `None` when the test is not
/// to be excused: it got no entry, or its fix is a member of one of the batches.
#[allow(clippy::too_many_arguments)]
fn ledger(
    d: &Arc<Daemon>,
    b: &Batch,
    m: &Sighting,
    other: &Sighting,
    older: &str,
    members: &[u64],
    seen: &Errors,
    recorded: &Errors,
) -> Option<Option<String>> {
    let pick = |errors: &Errors| {
        errors
            .get(&m.suite)
            .and_then(|e| e.iter().find(|(n, _)| n == &m.test))
            .map(|(_, e)| e.clone())
    };
    let error = pick(recorded).or_else(|| pick(seen)).unwrap_or_default();
    let tail = format!(
        "{}: FAILED {}",
        m.test,
        pick(seen).unwrap_or_else(|| error.clone())
    );
    let cmd = format!(
        "landing batches #{} and #{}, which share no task: the suite `{}`, rerun on `{}`",
        other.batch, b.id, m.suite, m.test
    );
    let alone = crate::suites::red_alone::sift(
        d,
        &crate::suites::red_alone::Red {
            project: b.project,
            commit: older,
            suite: &m.suite,
            tests: std::slice::from_ref(&m.test),
            printed: &tail,
            held: true,
            command: None,
            build: None,
        },
    );
    // Flaky at the base: not either batch's, and nothing is filed for it (#4448).
    if alone.passed(&m.test) {
        return Some(None);
    }
    let fixes = basecheck::record_red_with_errors(
        d,
        &m.suite,
        &Seen {
            project: b.project,
            project_name: b.project_name,
            task: 0,
            step: &m.suite,
            base: older,
            cmd: &cmd,
            log_tail: &tail,
            run: None,
            follows: None,
        },
        std::slice::from_ref(&m.test),
        &[(m.test.clone(), error)],
    );
    let row = d
        .store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.suite == m.suite && r.test == m.test)?;
    let fix = fixes
        .into_iter()
        .find_map(|(t, f)| f.filter(|_| t == m.test));
    if matches!(&fix, Some(basecheck::Fix::Task(n)) if members.contains(n)) {
        return None;
    }
    if row.note.is_empty() {
        let note = format!(
            "red in batches #{} and #{}, which share no task",
            other.batch, b.id
        );
        let _ = d.store.ledger_reopen(&m.suite, &m.test, &note, now_ms());
    }
    Some(fix.map(|f| f.text()))
}

/// Excuse the red in the batch that saw it first, and leave it word to stop looking.
fn excuse_other(d: &Arc<Daemon>, project: &str, other: &Sighting) {
    let names: Named = [(other.suite.clone(), vec![other.test.clone()])].into();
    crate::batch_red_tests::based(&d.store, other.batch, &names, "red");
    let other = other.clone();
    edit(d, project, move |all| {
        for s in all.iter_mut() {
            if s.batch == other.batch && s.suite == other.suite && s.test == other.test {
                s.crossed = true;
            }
        }
    });
}

/// True, once, when a later batch has shown that every test of `failing` is not batch `id`'s.
pub fn take(d: &Daemon, project: &str, id: u64, failing: &Named) -> bool {
    let asked: BTreeSet<(String, String)> = failing
        .iter()
        .flat_map(|(s, ts)| ts.iter().map(move |t| (s.clone(), t.clone())))
        .collect();
    if asked.is_empty() {
        return false;
    }
    let held = move |all: &[Sighting]| {
        asked.iter().all(|(suite, test)| {
            all.iter()
                .any(|s| s.batch == id && s.crossed && &s.suite == suite && &s.test == test)
        })
    };
    // Looked at and cleared in one step on the writer.
    let taken = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = taken.clone();
    edit(d, project, move |all| {
        if held(all) {
            for s in all.iter_mut().filter(|s| s.batch == id) {
                s.crossed = false;
            }
            out.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
    taken.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(batch: u64, members: &[u64], at_ms: u64) -> Sighting {
        Sighting {
            batch,
            suite: "cargo".into(),
            test: "a::b".into(),
            error: "boom".into(),
            base: "one".into(),
            members: members.to_vec(),
            at_ms,
            crossed: false,
        }
    }

    #[test]
    fn a_sighting_counts_for_a_day() {
        let others = [seen(1, &[1], 1_000)];
        let mine = seen(2, &[2], 1_000);
        let same = |a: &str, b: &str| a == b;
        assert!(matches!(
            matching(&others, &mine, 1_000 + WINDOW_MS, &same),
            Match::Same(..)
        ));
        assert_eq!(
            matching(&others, &mine, 1_001 + WINDOW_MS, &same),
            Match::None
        );
    }
}
