// SPDX-License-Identifier: GPL-3.0-or-later

//! The agent-task half of `mason provider bench` (task 1636): a fixed small set of explore and
//! develop tasks, each run as a real session of the adapter in a scratch repository, and what
//! came of them: was the contract submission accepted, and did the develop task's check pass.
//! Owner-run; never called by a step or by the automatic suites with a real CLI.

use crate::runner::{RunnerConfig, StepEnd, StepRunner};
use crate::smoke::scratch_repo;
use mason_adapter_api::contract::{CheckHandler, CheckRun, ContractHandle, NoChecks};
use mason_adapter_api::{AgentAdapter, SessionSpec, StepKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One task of the set.
pub struct Task {
    pub name: &'static str,
    pub kind: StepKind,
    pub prompt: &'static str,
    /// Develop: a shell command run in the repository after the session; exit 0 is a pass.
    pub check: Option<&'static str>,
}

/// The fixed set: two explore tasks, then two develop tasks. The repository has one file,
/// `hello.txt`, containing `hello`.
pub const TASKS: &[Task] = &[
    Task {
        name: "explore-goodbye",
        kind: StepKind::Explore,
        prompt: "Bench task. This repository has one file, hello.txt. Read it, then call \
                 submit_plan with a plan of exactly one item: add a file goodbye.txt that contains \
                 the word goodbye. Do not change any file.",
        check: None,
    },
    Task {
        name: "explore-uppercase",
        kind: StepKind::Explore,
        prompt: "Bench task. This repository has one file, hello.txt. Read it, then call \
                 submit_plan with a plan of exactly two items: add upper.txt with the contents of \
                 hello.txt in capital letters, and add a script check.sh that exits 0 when upper.txt \
                 holds exactly that. Do not change any file.",
        check: None,
    },
    Task {
        name: "develop-goodbye",
        kind: StepKind::Develop,
        prompt: "Bench task. In this repository, add a file goodbye.txt that contains exactly the \
                 word goodbye and a newline. Commit it, then call submit_change with the commit \
                 hash as head.",
        check: Some("test \"$(cat goodbye.txt)\" = goodbye"),
    },
    Task {
        name: "develop-upper",
        kind: StepKind::Develop,
        prompt: "Bench task. In this repository, add upper.txt with the contents of hello.txt in \
                 capital letters (HELLO and a newline). Commit it, then call submit_change with the \
                 commit hash as head.",
        check: Some("test \"$(cat upper.txt)\" = HELLO"),
    },
];

/// What one task came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub name: &'static str,
    pub kind: StepKind,
    /// The contract accepted the session's submission.
    pub accepted: bool,
    /// Develop only: the check passed on the repository the session left.
    pub check_passed: Option<bool>,
    pub detail: String,
}

/// Runs the task's check when the agent calls `run_check`.
struct RepoCheck {
    work: PathBuf,
    command: &'static str,
}

impl CheckHandler for RepoCheck {
    fn run(&self, _: &str) -> CheckRun {
        let ok = check_passes(&self.work, self.command);
        CheckRun::Done {
            passed: ok,
            summary: if ok { "check passed" } else { "check failed" }.into(),
        }
    }
}

/// Does `command` exit 0 in `dir`?
pub fn check_passes(dir: &Path, command: &str) -> bool {
    std::process::Command::new("sh")
        .args(["-c", command])
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Run the whole set against `adapter`. `env` is the CLI's extra environment, `model` the model
/// to pass, `deadline` the limit of each task. Each task has its own scratch repository.
pub fn run_all(
    adapter: &dyn AgentAdapter,
    env: &[(String, String)],
    model: Option<&str>,
    deadline: Duration,
    scratch_base: &Path,
    mut progress: impl FnMut(&Outcome),
) -> Result<Vec<Outcome>, String> {
    let mut out = Vec::new();
    for t in TASKS {
        let o = run_task(adapter, t, env, model, deadline, scratch_base)?;
        progress(&o);
        out.push(o);
    }
    Ok(out)
}

pub fn run_task(
    adapter: &dyn AgentAdapter,
    t: &Task,
    env: &[(String, String)],
    model: Option<&str>,
    deadline: Duration,
    scratch_base: &Path,
) -> Result<Outcome, String> {
    let (root, work) =
        scratch_repo(scratch_base).map_err(|e| format!("scratch repository: {e}"))?;
    let checks: Box<dyn CheckHandler> = match t.check {
        Some(c) => Box::new(RepoCheck {
            work: work.clone(),
            command: c,
        }),
        None => Box::new(NoChecks),
    };
    let contract = ContractHandle::new(t.kind, checks);
    contract
        .serve(&root.join("c.sock"))
        .map_err(|e| format!("contract socket: {e}"))?;
    let mut spec = SessionSpec::new(t.kind, t.prompt, &work);
    spec.model = model.map(String::from);
    spec.deadline = Some(deadline);
    spec.env = env.to_vec();
    spec.run_key = Some(format!("provider-bench-{}", t.name));
    let r = StepRunner::new(adapter, RunnerConfig::default()).run(spec, &contract);
    let accepted = matches!(r.end, StepEnd::Accepted { .. });
    let check_passed = t.check.map(|c| accepted && check_passes(&work, c));
    let detail = match &r.end {
        StepEnd::Accepted { tool, .. } => format!("{tool} accepted"),
        other => format!("not accepted: {other:?}")
            .chars()
            .take(200)
            .collect(),
    };
    let _ = std::fs::remove_dir_all(&root);
    Ok(Outcome {
        name: t.name,
        kind: t.kind,
        accepted,
        check_passed,
        detail,
    })
}

/// `(explore accepted, explore run, develop accepted, develop run, checks passed, checks run)`.
pub fn tally(o: &[Outcome]) -> ((u32, u32), (u32, u32), (u32, u32)) {
    let n = |f: &dyn Fn(&Outcome) -> bool| o.iter().filter(|x| f(x)).count() as u32;
    (
        (
            n(&|x| x.kind == StepKind::Explore && x.accepted),
            n(&|x| x.kind == StepKind::Explore),
        ),
        (
            n(&|x| x.kind == StepKind::Develop && x.accepted),
            n(&|x| x.kind == StepKind::Develop),
        ),
        (
            n(&|x| x.check_passed == Some(true)),
            n(&|x| x.check_passed.is_some()),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_is_fixed_and_small() {
        assert_eq!(TASKS.len(), 4);
        assert_eq!(
            TASKS.iter().filter(|t| t.kind == StepKind::Develop).count(),
            2
        );
        assert!(TASKS
            .iter()
            .all(|t| (t.kind == StepKind::Develop) == t.check.is_some()));
    }

    #[test]
    fn checks_run_in_the_repository() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("goodbye.txt"), "goodbye\n").unwrap();
        assert!(check_passes(d.path(), TASKS[2].check.unwrap()));
        assert!(!check_passes(d.path(), TASKS[3].check.unwrap()));
    }

    #[test]
    fn tally_counts_each_kind() {
        let o = |name, kind, accepted, check_passed| Outcome {
            name,
            kind,
            accepted,
            check_passed,
            detail: String::new(),
        };
        let all = vec![
            o("a", StepKind::Explore, true, None),
            o("b", StepKind::Explore, false, None),
            o("c", StepKind::Develop, true, Some(true)),
            o("d", StepKind::Develop, true, Some(false)),
        ];
        assert_eq!(tally(&all), ((1, 2), (2, 2), (1, 2)));
    }
}
