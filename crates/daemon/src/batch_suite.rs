// SPDX-License-Identifier: GPL-3.0-or-later

//! Historical suite observations. Only the batch views consume these records.
use crate::{daemon::Daemon, place::Place, placetimes};
use mason_protocol::{BatchSuiteRun, BatchSuiteSegment};
use mason_store::Store;

fn key(batch: u64) -> String {
    format!("batch_suite:{batch}")
}

pub fn read(store: &Store, batch: u64) -> Vec<BatchSuiteRun> {
    store
        .read(|c| {
            c.query_row("SELECT value FROM meta WHERE key=?1", [key(batch)], |r| {
                r.get::<_, String>(0)
            })
        })
        .ok()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

// The store's single writer serializes parallel suites' read/modify/write operations.
fn edit(
    store: &Store,
    round: &str,
    suite: &str,
    update: impl FnOnce(&mut BatchSuiteRun) + Send + 'static,
) {
    let Some(batch) = crate::sweep::parse_batch_host_id(round) else {
        return;
    };
    let (round, suite) = (round.to_owned(), suite.to_owned());
    if let Err(error) = store.write(move |c| {
        let k = key(batch);
        let value: String = c.query_row(
            "SELECT coalesce((SELECT value FROM meta WHERE key=?1),'[]')",
            [&k],
            |r| r.get(0),
        )?;
        let Ok(mut rows) = serde_json::from_str::<Vec<BatchSuiteRun>>(&value) else {
            return Ok(());
        };
        let i = rows
            .iter()
            .position(|r| r.round == round && r.suite == suite)
            .unwrap_or_else(|| {
                rows.push(BatchSuiteRun {
                    round,
                    suite,
                    ..Default::default()
                });
                rows.len() - 1
            });
        update(&mut rows[i]);
        if let Ok(value) = serde_json::to_string(&rows) {
            c.execute(
                "INSERT OR REPLACE INTO meta(key,value) VALUES (?1,?2)",
                [k, value],
            )?;
        }
        Ok(())
    }) {
        tracing::warn!(batch,%error,"could not save batch suite report");
    }
}

pub(crate) fn plan(
    store: &Store,
    project: &str,
    round: &str,
    suite: &str,
    narrowed: bool,
    expected: Option<u64>,
    reason: String,
) {
    let total = store
        .suite_size(project, suite, "")
        .ok()
        .flatten()
        .filter(|n| *n > 0);
    edit(store, round, suite, move |r| {
        let scope = match (narrowed, expected, total) {
            (false, _, _) => "whole".into(),
            (true, Some(n), Some(m)) => format!("narrowed ({n} of ~{m} tests)"),
            (true, Some(n), None) => format!("narrowed ({n} tests)"),
            (true, None, Some(m)) => format!("narrowed (? of ~{m} tests)"),
            _ => "narrowed".into(),
        };
        r.scope = format!("{scope}: {reason}");
    });
}

pub fn placed(d: &Daemon, project: &str, round: &str, suite: &str, place: &Place) {
    if crate::sweep::parse_batch_host_id(round).is_none() {
        return;
    }
    let mut text = place.text();
    let (used, limit) = crate::github_links::pool_of(d, matches!(place, Place::Node { .. }));
    if limit > 0 && used >= limit {
        text.push_str(&format!("; GitHub runner pool full ({used}/{limit})"));
    }
    let host = match place {
        Place::Node { nid, name, .. } => {
            let id = crate::place::wait_for(nid).unwrap_or(nid);
            Some((crate::place::only_for(id).unwrap_or(id), name.as_str()))
        }
        Place::GitHub { .. } => Some((placetimes::GITHUB, "GitHub")),
        Place::Local { .. } => None,
    };
    if let Some(estimate) =
        host.and_then(|(id, name)| placetimes::estimate(d, project, suite, id, name))
    {
        text.push_str(&format!("; {estimate}"));
    }
    edit(&d.store, round, suite, move |r| r.placed = text);
}

pub fn segment(
    store: &Store,
    round: &str,
    suite: &str,
    phase: &str,
    ms: u64,
    actual: Option<&str>,
) {
    let phase = phase.to_owned();
    let actual = actual.map(str::to_owned);
    edit(store, round, suite, move |r| {
        let mut host = String::new();
        if let Some(text) = actual {
            r.runner = runner_of(&text);
            r.started_ms = crate::daemon::now_ms().saturating_sub(ms);
            host = text
                .strip_prefix("ran on node ")
                .and_then(|s| s.split_whitespace().next())
                .map(|s| s.trim_end_matches(',').to_string())
                .unwrap_or_else(|| {
                    if text.contains("GitHub") {
                        "GitHub".into()
                    } else {
                        "this Mac".into()
                    }
                });
            r.actual = format!("{text}; took {}", placetimes::span(ms));
        }
        if let Some(prev) = r
            .segments
            .last_mut()
            .filter(|s| phase == "wait" && s.phase == "wait")
        {
            prev.duration_ms = prev.duration_ms.saturating_add(ms);
        } else {
            r.segments.push(BatchSuiteSegment {
                phase,
                duration_ms: ms,
                host,
            });
        }
    });
}

/// The runner label a run's `ran on` text names: GitHub's `runs-on` label, a node's name, or
/// "this Mac" (s2959), so a suite read on the wrong OS shows at a glance.
fn runner_of(text: &str) -> String {
    if let Some(rest) = text.strip_prefix("ran on node ") {
        return rest
            .split_whitespace()
            .next()
            .map_or(String::new(), |s| s.trim_end_matches(',').to_string());
    }
    if text.contains("GitHub") {
        return text
            .split_once('(')
            .and_then(|(_, r)| r.split_once(')'))
            .map_or("GitHub".to_string(), |(label, _)| label.to_string());
    }
    "this Mac".to_string()
}

/// What the run ended as: "green", "red" or "vacuous".
pub(crate) fn verdict(store: &Store, round: &str, suite: &str, word: &'static str) {
    edit(store, round, suite, move |r| r.result = word.to_string());
}

pub(crate) fn counted(store: &Store, round: &str, suite: &str, count: usize) {
    edit(store, round, suite, move |r| {
        r.scope = r.scope.replacen("(? of ~", &format!("({count} of ~"), 1);
    });
}

#[cfg(test)]
mod tests {
    use super::runner_of;

    #[test]
    fn the_runner_label_is_read_from_where_a_run_ran() {
        assert_eq!(
            runner_of("ran on GitHub (ubuntu-latest), run http://x/1"),
            "ubuntu-latest"
        );
        assert_eq!(runner_of("ran on node marmot (arm64)"), "marmot");
        assert_eq!(runner_of("ran on this Mac"), "this Mac");
    }
}
