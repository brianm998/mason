// SPDX-License-Identifier: GPL-3.0-or-later

//! The causes of a red full test (task 3746). A CI job is a shard, not a cause: each red job's
//! log is split into its failing exit scripts and tests, and those are grouped by
//! [`crate::failure_cause::group`] across all jobs. A job whose log names none of them stays a
//! unit of its own, by the job group it belongs to.

use crate::ci_watch::{clean_line, in_captured_block, other_test_failure};
use crate::failure_cause::{group, Failure};
use std::collections::{BTreeMap, BTreeSet};

/// A cause with this many scripts is taken to be the shared harness's.
pub const HARNESS_SCRIPTS: usize = 20;

/// The files every exit script runs through.
pub const HARNESS_PATHS: [&str; 3] = [
    "scripts/cargo-only.sh",
    "scripts/run-exit-scripts.sh",
    "scripts/exit/fixtures",
];

/// One red job: its name, its job group and the whole log that could be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobLog {
    pub job: String,
    pub group: String,
    pub log: String,
}

/// One failing exit script (`s12`) or test of a log, with what it printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub script: bool,
    pub log: String,
}

/// What gets one fix task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    /// What makes it one: the masked first failing line, or `job:<group>`.
    pub key: String,
    /// The first failing line as printed (empty for a job that names no test).
    pub line: String,
    /// The failing scripts and tests, sorted. Empty for a job that names none.
    pub names: Vec<String>,
    /// Which of `names` are exit scripts.
    pub scripts: BTreeSet<String>,
    /// The output of the first of them.
    pub log: String,
    /// The jobs it was seen in, in the order they were listed.
    pub jobs: Vec<String>,
    /// The job group, for a job that names no test.
    pub group: Option<String>,
}

fn script_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix("scripts/exit/")?.strip_suffix(".sh")?;
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then_some(id)
}

/// The failing exit scripts of a log, each with the line the runner gave as its cause, else its
/// own output.
fn script_items(lines: &[String]) -> Vec<Item> {
    let mut listed: BTreeSet<&str> = BTreeSet::new();
    // The runner's last line names every failed script, whatever the scripts printed.
    if let Some(l) = lines.iter().rev().find(|l| l.contains("FAILED scripts:")) {
        listed.extend(l.split_whitespace().filter_map(script_id));
    }
    if listed.is_empty() {
        listed.extend(lines.iter().filter_map(|l| {
            let rest = l.split("FAILED: ").nth(1)?;
            script_id(rest.split_whitespace().next()?)
        }));
    }
    let mut cause: BTreeMap<&str, &str> = BTreeMap::new();
    let mut output: BTreeMap<&str, String> = BTreeMap::new();
    let mut open: Option<&str> = None;
    for l in lines {
        let t = l.trim();
        if let Some(path) = t.strip_prefix("== ") {
            open = script_id(path.trim());
        } else if t.starts_with("FAILED: ") || t.starts_with("FAILED scripts:") {
            open = None;
        } else if let Some((id, text)) = t.strip_prefix("cause ").and_then(|r| r.split_once(": ")) {
            cause.insert(id, text);
        } else if let Some(id) = open {
            let o = output.entry(id).or_default();
            o.push_str(l);
            o.push('\n');
        }
    }
    listed
        .into_iter()
        .map(|id| Item {
            name: id.to_string(),
            script: true,
            log: match cause.get(id) {
                Some(&"no output") => String::new(),
                Some(c) => c.to_string(),
                None => output.remove(id).unwrap_or_default(),
            },
        })
        .collect()
}

/// What a libtest block says failed, without the thread name, which differs for every test:
/// `panicked at <file>: <message>`, then the block.
fn panic_text(block: &[&str]) -> String {
    let all = block.join("\n");
    let Some(i) = block.iter().position(|l| l.contains("panicked at ")) else {
        return all;
    };
    let at = block[i].split("panicked at ").nth(1).unwrap_or("");
    let file = at.rsplit('/').next().unwrap_or(at);
    let message = block[i + 1..]
        .iter()
        .find(|l| !l.trim().is_empty())
        .map_or("", |l| l.trim());
    format!("panicked at {file} {message}\n{all}")
}

/// The failing tests of a log, each with its `---- name stdout ----` block.
fn test_items(lines: &[String]) -> Vec<Item> {
    let mut blocks: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut open: Option<&str> = None;
    let mut captured = false;
    for l in lines {
        let t = l.trim();
        let head = t
            .strip_prefix("---- ")
            .and_then(|r| r.strip_suffix(" stdout ----"));
        if in_captured_block(&mut captured, l) {
            match head {
                Some(name) => open = Some(name),
                None => {
                    if let Some(name) = open {
                        blocks.entry(name).or_default().push(l);
                    }
                }
            }
            continue;
        }
        open = None;
        if let Some(i) = l.find(" ... FAILED") {
            if let Some(j) = l[..i].rfind("test ") {
                let name = l[j + 5..i].trim();
                if !name.is_empty() && !name.contains(char::is_whitespace) {
                    failed.insert(name.to_string());
                }
            }
        } else if let Some(name) = other_test_failure(l) {
            failed.insert(name);
        }
    }
    failed
        .into_iter()
        .map(|name| Item {
            log: blocks
                .get(name.as_str())
                .map(|b| panic_text(b))
                .unwrap_or_default(),
            script: false,
            name,
        })
        .collect()
}

/// The failing exit scripts of a job's log or, when it names none, its failing tests (a test a
/// failed script ran is part of that script's failure).
pub fn failing_items(log: &str) -> Vec<Item> {
    let lines: Vec<String> = log.lines().map(clean_line).collect();
    let scripts = script_items(&lines);
    if scripts.is_empty() {
        test_items(&lines)
    } else {
        scripts
    }
}

/// The units of the red jobs, largest first.
pub fn units(jobs: &[JobLog]) -> Vec<Unit> {
    let mut items: BTreeMap<String, (Item, Vec<String>)> = BTreeMap::new();
    let mut silent: Vec<Unit> = vec![];
    for j in jobs {
        let found = failing_items(&j.log);
        if found.is_empty() {
            match silent
                .iter_mut()
                .find(|u| u.group.as_deref() == Some(j.group.as_str()))
            {
                Some(u) => u.jobs.push(j.job.clone()),
                None => silent.push(Unit {
                    key: format!("job:{}", j.group),
                    line: String::new(),
                    names: vec![],
                    scripts: BTreeSet::new(),
                    log: String::new(),
                    jobs: vec![j.job.clone()],
                    group: Some(j.group.clone()),
                }),
            }
            continue;
        }
        for item in found {
            let e = items
                .entry(item.name.clone())
                .or_insert_with(|| (item.clone(), vec![]));
            if e.0.log.is_empty() {
                e.0.log = item.log;
            }
            e.1.push(j.job.clone());
        }
    }
    let failures: Vec<Failure> = items
        .values()
        .map(|(i, _)| Failure {
            name: i.name.clone(),
            log: i.log.clone(),
        })
        .collect();
    let mut out: Vec<Unit> = group(&failures)
        .into_iter()
        .map(|c| {
            let mut in_jobs = vec![];
            for j in jobs {
                if c.names.iter().any(|n| items[n].1.contains(&j.job)) {
                    in_jobs.push(j.job.clone());
                }
            }
            Unit {
                scripts: c
                    .names
                    .iter()
                    .filter(|n| items[*n].0.script)
                    .cloned()
                    .collect(),
                key: c.key,
                line: c.line,
                names: c.names,
                log: c.log,
                jobs: in_jobs,
                group: None,
            }
        })
        .collect();
    out.append(&mut silent);
    out.sort_by_key(|u| std::cmp::Reverse(u.names.len().max(1)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scripts_cause_line_is_used_and_fixture_output_is_not_a_script() {
        let log = "2026-12-22T01:00:00.0000000Z == scripts/exit/s1.sh\n\
                   FAILED: scripts/exit/s99.sh\n\
                   FAILED: scripts/exit/s1.sh\n\
                   test a::b ... FAILED\n\
                   \u{20}\u{20}cause s1: error: port 5 taken\n\
                   FAILED scripts: scripts/exit/s1.sh\n";
        let got = failing_items(log);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].name.as_str(), got[0].log.as_str()),
            ("s1", "error: port 5 taken")
        );
    }

    #[test]
    fn tests_with_one_panic_message_are_one_unit() {
        let block = |n: &str| {
            format!(
                "test {n} ... FAILED\n\nfailures:\n\n---- {n} stdout ----\n\
                 thread '{n}' panicked at crates/a/src/x.rs:3:4:\nno socket\n\ntest result: FAILED.\n"
            )
        };
        let jobs = [
            JobLog {
                job: "test (1)".into(),
                group: "test".into(),
                log: block("m::one"),
            },
            JobLog {
                job: "test (2)".into(),
                group: "test".into(),
                log: block("m::two"),
            },
            JobLog {
                job: "lint".into(),
                group: "lint".into(),
                log: "boom".into(),
            },
        ];
        let u = units(&jobs);
        assert_eq!(u.len(), 2, "{u:?}");
        assert_eq!(u[0].names, ["m::one", "m::two"]);
        assert_eq!(u[0].jobs, ["test (1)", "test (2)"]);
        assert_eq!(u[1].group.as_deref(), Some("lint"));
    }
}
