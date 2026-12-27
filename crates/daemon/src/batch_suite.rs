// SPDX-License-Identifier: GPL-3.0-or-later

//! Historical suite observations. Only the batch views consume these records.
use crate::{daemon::Daemon, place::Place, placetimes};
use mason_definition::code_tiers::{Tier, Tiers};
use mason_landing::git;
use mason_protocol::{BatchSuiteRun, BatchSuiteSegment};
use mason_store::Store;
use std::path::Path;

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

/// Where a run that showed a batch's red ran (#3876): a rerun goes there first, and a pass
/// somewhere else is recorded as such.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedHost {
    pub kind: RedKind,
    /// The node's name, "GitHub" or "this Mac".
    pub name: String,
    /// "macOS", "Linux", "Windows", or empty when the run did not say.
    pub os: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedKind {
    Node,
    Github,
    Mac,
}

impl RedHost {
    /// Where a run ran, from its `ran on` text and the OS it reported.
    pub fn of(ran_on: Option<&str>, platform: Option<&str>, node_os: Option<&str>) -> RedHost {
        let text = ran_on.unwrap_or("ran on this Mac");
        let name = host_of(text);
        let kind = if text.contains("ran on node ") {
            RedKind::Node
        } else if name == "GitHub" {
            RedKind::Github
        } else {
            RedKind::Mac
        };
        let os = match kind {
            RedKind::Node => node_os.or(platform),
            RedKind::Github => platform.or_else(|| {
                let label = runner_of(text);
                ["windows", "ubuntu", "linux", "macos"]
                    .into_iter()
                    .find(|p| label.starts_with(p))
            }),
            RedKind::Mac => Some("macOS"),
        };
        let os = os.unwrap_or_default().to_ascii_lowercase();
        let os = if os.starts_with("windows") {
            "Windows"
        } else if os.starts_with("ubuntu") || os.starts_with("linux") {
            "Linux"
        } else if os.starts_with("mac") {
            "macOS"
        } else {
            ""
        };
        RedHost {
            kind,
            name,
            os: os.into(),
        }
    }

    fn to_json(&self) -> String {
        let kind = match self.kind {
            RedKind::Node => "node",
            RedKind::Github => "github",
            RedKind::Mac => "mac",
        };
        serde_json::json!({"kind": kind, "name": self.name, "os": self.os}).to_string()
    }

    fn from_json(text: &str) -> Option<RedHost> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        Some(RedHost {
            kind: match v["kind"].as_str()? {
                "node" => RedKind::Node,
                "github" => RedKind::Github,
                "mac" => RedKind::Mac,
                _ => return None,
            },
            name: v["name"].as_str()?.to_string(),
            os: v["os"].as_str()?.to_string(),
        })
    }

    /// "same" when `again` ran on this host and OS, else "other".
    pub fn compare(&self, again: &RedHost) -> &'static str {
        let os = self.os.is_empty() || again.os.is_empty() || self.os == again.os;
        if self.kind == again.kind && self.name == again.name && os {
            "same"
        } else {
            "other"
        }
    }
}

fn red_key(batch: u64, suite: &str) -> String {
    format!("batch_red_host:{batch}:{suite}")
}

/// The host of the latest run of `suite` that showed batch `batch` a red.
pub fn red_host(store: &Store, batch: u64, suite: &str) -> Option<RedHost> {
    store
        .read(|c| {
            c.query_row(
                "SELECT value FROM meta WHERE key=?1",
                [red_key(batch, suite)],
                |r| r.get::<_, String>(0),
            )
        })
        .ok()
        .and_then(|v| RedHost::from_json(&v))
}

pub fn set_red_host(store: &Store, batch: u64, suite: &str, host: &RedHost) {
    let key = red_key(batch, suite);
    let value = host.to_json();
    if let Err(error) = store.write(move |c| {
        c.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES (?1,?2)",
            [key, value],
        )?;
        Ok(())
    }) {
        tracing::warn!(batch,%error,"could not save the host of a batch's red");
    }
}

/// Where a suite's rerun was placed, and why, on its round's row.
pub fn rerun_placed(store: &Store, round: &str, suite: &str, text: String) {
    edit(store, round, suite, move |r| {
        if !r.placed.is_empty() {
            r.placed.push('\n');
        }
        r.placed.push_str(&format!("rerun: {text}"));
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
    // The pick the plan recorded for this suite decides which runs the estimate comes from.
    let picked = crate::sweep::parse_batch_host_id(round)
        .and_then(|b| {
            read(&d.store, b)
                .into_iter()
                .find(|r| r.round == round && r.suite == suite)
        })
        .and_then(|r| placetimes::picked_from_scope(&r.scope))
        .or(Some(0));
    if let Some(estimate) =
        host.and_then(|(id, name)| placetimes::estimate(d, project, suite, id, name, picked))
    {
        text.push_str(&format!("; {estimate}"));
    }
    edit(&d.store, round, suite, move |r| r.placed = text);
}

/// Says of the batch's suite that the run `id`, queued on GitHub, also waits for `node` (#3885).
pub(crate) fn also_waits(store: &Store, id: &str, suite: &str, node: &str) {
    let Some(batch) = crate::sweep::parse_batch_host_id(id) else {
        return;
    };
    // The run's id begins with its round's.
    let Some(round) = read(store, batch)
        .into_iter()
        .filter(|r| r.suite == suite && id.starts_with(&format!("{}-", r.round)))
        .map(|r| r.round)
        .max_by_key(String::len)
    else {
        return;
    };
    let said = format!("also waiting for node {node}");
    edit(store, &round, suite, move |r| {
        let kept = r.placed.split("; also waiting for node ").next();
        r.placed = format!("{}; {said}", kept.unwrap_or_default());
    });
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
            host = ran(r, &text, ms);
        }
        push(r, phase, ms, host);
    });
}

/// A batch's run of a suite, `span_ms` long (#3825). When the runner said both how long its
/// command ran (`run_s`) and how long it built and ran (`total_s`), the build is a `build`
/// segment and the rest a `run` segment: the two add up to `span_ms`. Else, and when the build
/// does not fit in the span, the whole span is `run`: the split is never guessed.
pub fn run_segments(
    store: &Store,
    round: &str,
    suite: &str,
    span_ms: u64,
    run_s: Option<u64>,
    total_s: Option<u64>,
    ran_on: &str,
) {
    let build_ms = run_s
        .zip(total_s)
        .and_then(|(run, total)| total.checked_sub(run))
        .map(|s| s.saturating_mul(1000))
        .filter(|ms| *ms > 0 && *ms <= span_ms);
    let ran_on = ran_on.to_owned();
    edit(store, round, suite, move |r| {
        let host = ran(r, &ran_on, span_ms);
        if let Some(build) = build_ms {
            push(r, "build".into(), build, host.clone());
        }
        push(r, "run".into(), span_ms - build_ms.unwrap_or(0), host);
    });
}

/// A segment on the host a `ran on` text names (a build made apart from the run, a rerun),
/// which leaves what the report says of the suite's own run as it is. `None`: no host ran it.
pub fn hosted_segment(
    store: &Store,
    round: &str,
    suite: &str,
    phase: &str,
    ms: u64,
    ran_on: Option<&str>,
    system: Option<&str>,
) {
    let phase = phase.to_owned();
    let host = ran_on.map(host_of).unwrap_or_default();
    let system = system.unwrap_or_default().to_string();
    edit(store, round, suite, move |r| {
        push(r, phase, ms, host);
        if let Some(s) = r.segments.last_mut() {
            s.system = system;
        }
    });
}

/// Sets what the report says of the suite's run, and returns its host.
fn ran(r: &mut BatchSuiteRun, text: &str, ms: u64) -> String {
    r.runner = runner_of(text);
    r.started_ms = crate::daemon::now_ms().saturating_sub(ms);
    r.actual = format!("{text}; took {}", placetimes::span(ms));
    host_of(text)
}

fn push(r: &mut BatchSuiteRun, phase: String, ms: u64, host: String) {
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
            system: String::new(),
        });
    }
}

/// The host a run's `ran on` text names: a node's name, "GitHub" or "this Mac".
fn host_of(text: &str) -> String {
    text.strip_prefix("ran on node ")
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.trim_end_matches(',').to_string())
        .unwrap_or_else(|| {
            if text.contains("GitHub") {
                "GitHub".into()
            } else {
                "this Mac".into()
            }
        })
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

/// What the run ended as: "green", "red", "vacuous", or "warn" (only `warn` test group tests
/// failed).
pub(crate) fn verdict(store: &Store, round: &str, suite: &str, word: &'static str) {
    edit(store, round, suite, move |r| r.result = word.to_string());
}

pub(crate) fn counted(
    store: &Store,
    round: &str,
    suite: &str,
    cwd: &Path,
    results: &mason_testing::results::Results,
) {
    let count = results.executed();
    let names: Vec<&str> = results
        .cases
        .iter()
        .filter(|c| c.status != mason_testing::results::Status::Skip && !c.credited)
        .map(|c| c.name.as_str())
        .collect();
    let line = tier_line(cwd, &names);
    edit(store, round, suite, move |r| {
        r.scope = r.scope.replacen("(? of ~", &format!("({count} of ~"), 1);
        if let Some(line) = line {
            add_line(r, &line);
        }
    });
}

/// Puts `line` after the scope line (and replaces an earlier one: a rerun counts again).
fn add_line(r: &mut BatchSuiteRun, line: &str) {
    let first = r.scope.lines().next().unwrap_or("").to_string();
    r.scope = if first.is_empty() {
        line.to_string()
    } else {
        format!("{first}\n{line}")
    };
}

/// Reporting only (decision 2695): sets the tier line of a round. No selection, placement or
/// verdict reads it.
pub fn picked_tiers(store: &Store, round: &str, suite: &str, line: String) {
    edit(store, round, suite, move |r| add_line(r, &line));
}

/// "picked tests by tier: C0 12, C1 40, C2 300, C3 5, unknown 3": the tier of the file that
/// defines each test, by `.mason/tiers.toml` in `cwd`. `None` when there is no such file.
/// A test's file is found by its last path segment (`git grep` for `fn name`); when several
/// files define that name the module segments of the test pick among them, and a name that
/// stays ambiguous between tiers, or is not found, counts as unknown.
pub fn tier_line(cwd: &Path, names: &[&str]) -> Option<String> {
    let text = std::fs::read_to_string(cwd.join(".mason/tiers.toml")).ok()?;
    let tiers = Tiers::parse(&text).ok()?;
    let mut leaves: Vec<&str> = names
        .iter()
        .map(|n| n.rsplit("::").next().unwrap_or(n))
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect();
    leaves.sort_unstable();
    leaves.dedup();
    let mut defs: std::collections::HashMap<String, Vec<String>> = Default::default();
    for chunk in leaves.chunks(400) {
        let mut cmd = git::command_in(cwd);
        cmd.args(["grep", "-n", "-F"]);
        for n in chunk {
            cmd.arg("-e").arg(format!("fn {n}"));
        }
        cmd.args(["--", "*.rs"]);
        let Ok(out) = cmd.output() else { continue };
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = l.splitn(3, ':');
            let (Some(file), Some(_), Some(text)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Some((_, after)) = text.split_once("fn ") else {
                continue;
            };
            let name: String = after
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let files = defs.entry(name).or_default();
            if !files.iter().any(|f| f == file) {
                files.push(file.to_string());
            }
        }
    }
    let mut counts = [0usize; 5];
    for name in names {
        let mut segs: Vec<&str> = name.split("::").collect();
        let leaf = segs.pop().unwrap_or("");
        let mut files: Vec<&String> = defs
            .get(leaf)
            .map(|v| v.iter().collect())
            .unwrap_or_default();
        if files.len() > 1 {
            let by_module: Vec<&String> = files
                .iter()
                .copied()
                .filter(|f| {
                    let stem = f.rsplit('/').next().unwrap_or(f).trim_end_matches(".rs");
                    segs.contains(&stem)
                })
                .collect();
            if !by_module.is_empty() {
                files = by_module;
            }
        }
        let mut tier: Option<Tier> = None;
        let mut mixed = false;
        for f in &files {
            let t = tiers.tier_of(f, None).0;
            match tier {
                None => tier = Some(t),
                Some(u) if u != t => mixed = true,
                _ => {}
            }
        }
        match tier {
            Some(t) if !mixed => counts[t as usize] += 1,
            _ => counts[4] += 1,
        }
    }
    Some(format!(
        "picked tests by tier: C0 {}, C1 {}, C2 {}, C3 {}, unknown {}",
        counts[0], counts[1], counts[2], counts[3], counts[4]
    ))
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
