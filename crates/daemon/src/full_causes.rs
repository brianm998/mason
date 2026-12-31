// SPDX-License-Identifier: GPL-3.0-or-later

//! The fix tasks of a red full test (task 3746): one per cause, largest first, at most
//! `max_tickets`, the causes over the limit listed in one last task. Every script and test that
//! failed on both attempts enters the known-red ledger with its fix task, by the rule of the
//! coverage job ([`crate::exitcov_reds`]).

use crate::daemon::{now_ms, Daemon};
use crate::exitcov_reds::LEDGER_OWNER;
use mason_core::ci_watch::{key, mentions};
use mason_core::full_causes::{Unit, HARNESS_PATHS, HARNESS_SCRIPTS};
use mason_core::full_test as full;
use mason_core::{ProjectId, Task};
use mason_testing::Suite;
use std::collections::BTreeMap;

/// What every cause task's body carries, so that a later run finds it.
pub const MARKER: &str = "<!-- ci-cause:";

/// How much of one script's output a task quotes.
const QUOTE_LINES: usize = 40;

pub fn marker(u: &Unit) -> String {
    format!("{MARKER}{:016x} -->", crate::exitcov::script_hash(&u.key))
}

/// Who already has a unit.
pub enum Owner {
    /// Named whole by an open task or tracker issue; its names that a task has.
    Covered(Vec<(String, u64)>),
    /// These of its names have no owner yet; the others have the task beside them.
    Open(Unit, Vec<(String, u64)>),
}

pub(crate) fn open_tasks(d: &Daemon, pid: ProjectId) -> Vec<Task> {
    d.world().map_or_else(
        |_| vec![],
        |w| {
            w.tasks
                .values()
                .filter(|t| t.project == pid && !t.state.is_terminal())
                .cloned()
                .collect()
        },
    )
}

/// The open task that names the failing script or test `name`, if any.
pub(crate) fn task_of_name(d: &Daemon, project: &str, open: &[Task], name: &str) -> Option<u64> {
    let ledger = d.store.ledger().unwrap_or_default();
    let fix = ledger
        .iter()
        .filter(|r| r.test == name && (r.project.is_empty() || r.project == project))
        .filter_map(|r| r.fix_task)
        .find(|n| open.iter().any(|t| t.id.0 == *n));
    let listed = format!("\n- `{name}`\n");
    fix.or_else(|| {
        open.iter()
            .find(|t| {
                let watched = t.body.contains("Found by the base-branch CI watch.");
                let lists = (t.title.contains(" fail on ")
                    || t.title.contains(" fails on ")
                    || t.body.contains(MARKER))
                    && t.body.contains(&listed);
                mentions(&t.title, name) || lists || (watched && mentions(&t.body, name))
            })
            .map(|t| t.id.0)
    })
}

/// Who has `u`. A job that names no test is matched by its job names, as the CI watch does.
pub fn owner(d: &Daemon, pid: ProjectId, project: &str, workflow: &str, u: Unit) -> Owner {
    let open = open_tasks(d, pid);
    let mark = marker(&u);
    if let Some(t) = open.iter().find(|t| t.body.contains(&mark)) {
        let owned = u.names.iter().map(|n| (n.clone(), t.id.0)).collect();
        return Owner::Covered(owned);
    }
    if let Some(group) = &u.group {
        let mut keys: Vec<String> = u.jobs.iter().map(|j| key(workflow, j)).collect();
        keys.push(key(workflow, group));
        let named = crate::ci_watch::named_keys(d, pid, &keys);
        return match named.values().next() {
            Some(_) => Owner::Covered(vec![]),
            None => Owner::Open(u, vec![]),
        };
    }
    let owned: Vec<(String, u64)> = u
        .names
        .iter()
        .filter_map(|n| Some((n.clone(), task_of_name(d, project, &open, n)?)))
        .collect();
    let mut rest = u;
    rest.names.retain(|n| !owned.iter().any(|(o, _)| o == n));
    if rest.names.is_empty() {
        Owner::Covered(owned)
    } else {
        Owner::Open(rest, owned)
    }
}

/// The ledger suite of a failing name: the exit-script suite for a script, else the suite whose
/// `ci_jobs` names the job it failed in, else the cargo suite. A name that is no script never
/// gets an exit-script runner, which cannot select it: a script's job runs cargo tests too.
pub(crate) fn suite_of(
    d: &Daemon,
    pid: ProjectId,
    script: bool,
    jobs: &[String],
) -> Option<String> {
    let def = d.current_def(pid);
    let exit = crate::suites::exit_suite(&def).map(|s| s.name.as_str());
    pick_suite(&def.testing.suites, exit, script, jobs)
}

/// [`suite_of`] on the suites of a definition, `exit` being its exit-script suite.
fn pick_suite(
    suites: &[Suite],
    exit: Option<&str>,
    script: bool,
    jobs: &[String],
) -> Option<String> {
    if let (true, Some(exit)) = (script, exit) {
        return Some(exit.to_string());
    }
    let can_run = |s: &&Suite| script || !crate::suites::is_exit_runner(s);
    suites
        .iter()
        .filter(can_run)
        .find(|s| {
            s.ci_jobs
                .iter()
                .any(|g| jobs.iter().any(|j| crate::protect::glob(g, j)))
        })
        .or_else(|| {
            suites
                .iter()
                .filter(can_run)
                .find(|s| s.name == "cargo-workspace")
        })
        .or_else(|| suites.iter().find(can_run))
        .map(|s| s.name.clone())
}

/// Enter `name` into the known-red ledger with `task` as its fix.
pub fn enter(
    d: &Daemon,
    pid: ProjectId,
    project: &str,
    u: &Unit,
    name: &str,
    task: u64,
    commit: &str,
) {
    let Some(suite) = suite_of(d, pid, u.scripts.contains(name), &u.jobs) else {
        tracing::warn!(test = name, "no suite: no known-red entry for it");
        return;
    };
    let now = now_ms();
    let added = d.store.ledger_seen_red_with(
        &suite,
        name,
        "base",
        commit,
        now,
        "",
        project,
        now.saturating_add(mason_store::KNOWN_RED_TTL_MS),
    );
    match added {
        Ok(true) => {
            let _ = d.store.ledger_set_owner(&suite, name, LEDGER_OWNER);
        }
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(test = name, "known-red entry not written: {e}");
            return;
        }
    }
    let _ = d.store.ledger_set_fix(&suite, name, task);
}

/// "`s1`" lines, as the coverage job's tasks list theirs.
fn list(names: &[String]) -> String {
    names.iter().map(|n| format!("- `{n}`\n")).collect()
}

fn job_list(workflow: &str, units: &[Unit]) -> String {
    let mut jobs: BTreeMap<String, ()> = BTreeMap::new();
    for u in units {
        jobs.extend(u.jobs.iter().map(|j| (key(workflow, j), ())));
    }
    jobs.keys().map(|j| format!("- `{j}`\n")).collect()
}

fn quote(log: &str) -> String {
    let lines: Vec<&str> = log.lines().collect();
    let from = lines.len().saturating_sub(QUOTE_LINES);
    lines[from..].join("\n").replace("```", "'''")
}

/// The first line of a task whose cause covers so many scripts that the harness is suspected.
/// `green`: the commit of the last green full test.
pub fn harness_line(d: &Daemon, pid: ProjectId, units: &[Unit], sha: &str, green: &str) -> String {
    let Some(n) = units
        .iter()
        .map(|u| u.scripts.len())
        .find(|n| *n >= HARNESS_SCRIPTS)
    else {
        return String::new();
    };
    let changed = d.project(pid).filter(|_| !green.is_empty()).and_then(|p| {
        let range = format!("{green}..{sha}");
        let mut args = vec!["diff", "--name-only", &range, "--"];
        args.extend(HARNESS_PATHS);
        mason_landing::git::run(&p.path, &args).ok()
    });
    let since = match changed {
        _ if green.is_empty() => {
            "no green full test is on record, so which of them changed is not known".to_string()
        }
        None => format!(
            "what changed since {} could not be read",
            full::short(green)
        ),
        Some(files) => {
            let files: Vec<String> = files.lines().map(|f| format!("`{f}`")).collect();
            let what = if files.is_empty() {
                "none of them".to_string()
            } else {
                files.join(", ")
            };
            format!(
                "changed since the last green full test ({}): {what}",
                full::short(green)
            )
        }
    };
    format!(
        "The shared harness is the likely cause ({n} scripts fail the same way): \
         `scripts/cargo-only.sh`, `scripts/run-exit-scripts.sh`, `scripts/exit/fixtures/**`; {since}.\n\n"
    )
}

/// What is the same in every cause task of one run.
pub struct Run<'a> {
    pub workflow: &'a str,
    pub url: &'a str,
    pub sha: &'a str,
    pub base: &'a str,
    pub schedule: &'a str,
    /// The failed jobs were rerun and failed again.
    pub rerun: bool,
}

impl Run<'_> {
    pub fn what(&self) -> &'static str {
        if self.rerun {
            "red twice"
        } else {
            "red"
        }
    }

    fn how(&self) -> &'static str {
        if self.rerun {
            "failed on the first attempt and again when the failed jobs were rerun once"
        } else {
            "failed on the first attempt; develop had moved past the run's commit, so they were not \
             rerun. Check that each still fails on the current head before fixing it"
        }
    }

    fn facts(&self, units: &[Unit]) -> String {
        format!(
            "Jobs:\n{}\nRun: {}\nCommit: {}\nBranch: `{}`",
            job_list(self.workflow, units),
            self.url,
            self.sha,
            self.base
        )
    }

    fn footer(&self, range: &str, units: &[Unit]) -> String {
        let marks: String = units.iter().map(|u| format!("{}\n", marker(u))).collect();
        format!(
            "{range}\n\n{marks}\n{}\nFiled by the scheduled CI run `{}`.",
            crate::closer::FILED_FOR_RED,
            self.schedule
        )
    }

    /// Title and body of the task of one cause.
    pub fn cause(&self, u: &Unit, range: &str) -> (String, String) {
        let short = full::short(self.sha);
        let title = match &u.names[..] {
            [one] => format!("{one} fails on {short}, {} on {}", self.what(), self.base),
            many => format!(
                "{}: {} tests fail on {short}, {} on {}",
                many[0],
                many.len(),
                self.what(),
                self.base
            ),
        };
        let one = std::slice::from_ref(u);
        let body = format!(
            "These {} tests and exit scripts {}. Their first failing line is the same once paths, \
             numbers and hashes are masked, so they are taken as one cause:\n\n`{}`\n\n{}\n{}\n\n\
             Output of `{}`:\n```\n{}\n```\n\n{}",
            u.names.len(),
            self.how(),
            u.line,
            list(&u.names),
            self.facts(one),
            u.names[0],
            quote(&u.log),
            self.footer(range, one)
        );
        (title, body)
    }

    /// Title and body of the last task: the causes over the limit.
    pub fn rest(&self, units: &[Unit], range: &str) -> (String, String) {
        let title = format!(
            "{} more causes fail on {}, {} on {}",
            units.len(),
            full::short(self.sha),
            self.what(),
            self.base
        );
        let causes: String = units
            .iter()
            .map(|u| match &u.group {
                Some(g) => format!(
                    "### Job group `{g}`: its log names no test\n\n{}\n",
                    job_list(self.workflow, std::slice::from_ref(u))
                ),
                None => format!("### `{}`\n\n{}\n", u.line, list(&u.names)),
            })
            .collect();
        let body = format!(
            "These causes are over the limit on tasks for one run, so they share this one. Their \
             tests {}.\n\n{causes}{}\n\n{}",
            self.how(),
            self.facts(units),
            self.footer(range, units)
        );
        (title, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite(name: &str, command: &str, ci_jobs: &[&str]) -> Suite {
        let mut s = Suite::new(name, command, mason_testing::ParserKind::Regex);
        s.ci_jobs = ci_jobs.iter().map(|j| j.to_string()).collect();
        s
    }

    #[test]
    fn a_name_that_is_no_script_never_gets_an_exit_runner() {
        let exit = suite(
            "exit-scripts",
            "bash scripts/run-changed-exit-scripts.sh",
            &["exit-scripts (*)"],
        );
        let landing = suite(
            "exit-scripts-landing",
            "bash scripts/run-changed-exit-scripts.sh",
            &["exit-scripts (*)"],
        );
        let lint = suite("lint", "sh lint.sh", &["lint"]);
        let cargo = suite("cargo-workspace", "cargo test", &["test (*)"]);
        let jobs = |j: &str| vec![j.to_string()];
        let pick = |suites: &[Suite], script: bool, job: &str| {
            pick_suite(suites, Some("exit-scripts"), script, &jobs(job))
        };

        let all = [exit.clone(), landing.clone(), lint.clone(), cargo.clone()];
        let in_exit_job = "exit-scripts (ubuntu-latest, 4)";
        assert_eq!(
            pick(&all, true, in_exit_job).as_deref(),
            Some("exit-scripts")
        );
        assert_eq!(
            pick(&all, false, in_exit_job).as_deref(),
            Some("cargo-workspace")
        );
        assert_eq!(pick(&all, false, "lint").as_deref(), Some("lint"));
        // A job no suite names.
        assert_eq!(
            pick(&all, false, "docs").as_deref(),
            Some("cargo-workspace")
        );
        // With no cargo suite, the first suite that can run a test.
        let no_cargo = [exit.clone(), landing, lint];
        assert_eq!(pick(&no_cargo, false, in_exit_job).as_deref(), Some("lint"));
        assert_eq!(pick(&[exit], false, in_exit_job), None);
    }
}
