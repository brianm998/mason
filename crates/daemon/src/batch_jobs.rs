// SPDX-License-Identifier: GPL-3.0-or-later

//! The CI jobs a landing batch found red for a task (decision 1329). The batch's CI runs jobs
//! the project's suites do not, so a send-back for `red in batch #N: <job>` used to be proved
//! only by the next landing. Now the jobs are kept in the task's directory, the task's next test
//! step runs them on GitHub (the project's CI, for the task's own commit) and is red while any
//! is, and the agent's `run_check` can run them by name.
//!
//! A later landing that is red for something else, or green, replaces or removes the file, and
//! so does a green proof: a job is never carried past the round that proved it.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::service::JobVerdict;
use mason_core::TaskId;
use mason_landing::git;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The file in a task's directory, one job name per line.
pub const FILE: &str = "batch-ci-red.txt";

/// Failed lookups in a row that end a wait.
const ERRORS_IN_A_ROW: u32 = 5;

/// The jobs the task's last send-back was for; none when it was not for a CI job.
pub fn owed(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join(FILE))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Remember `jobs` as owed, or, with none, forget what was.
pub fn record(dir: &Path, jobs: &[String]) {
    if jobs.is_empty() {
        let _ = std::fs::remove_file(dir.join(FILE));
    } else {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join(FILE), format!("{}\n", jobs.join("\n")));
    }
}

/// What running the jobs said.
#[derive(Debug, PartialEq, Eq)]
pub enum Proof {
    Green(String),
    Red(String),
    /// No answer (no remote, the CI unreachable, a timeout): the jobs proved nothing.
    Unknown(String),
}

/// Run the CI's `jobs` for the commit at `wt`'s HEAD: push it under a `mason/ci/` name, start the
/// project's CI on it, wait until the jobs have an answer, cancel what is left and delete the
/// name. `say` is told what is being waited for. The whole CI workflow starts, as it does for a
/// landing; only the named jobs decide.
pub fn prove(
    d: &Arc<Daemon>,
    p: &ProjectCfg,
    wt: &Path,
    task: TaskId,
    jobs: &[String],
    say: &dyn Fn(&str),
) -> Proof {
    let (ci, cfg) = match crate::services::ci(p) {
        Ok(Some(c)) => c,
        Ok(None) => return Proof::Unknown("the project has no [ci] section any more".into()),
        Err(e) => return Proof::Unknown(e),
    };
    let Some(remote) = p.remote.clone() else {
        return Proof::Unknown("the project has no remote to run CI on".into());
    };
    let sha = match git::rev_parse(wt, "HEAD") {
        Ok(s) => s,
        Err(e) => return Proof::Unknown(e.to_string()),
    };
    let name = format!("mason/ci/{}-t{}-{}", p.id, task.0, now_ms());
    let ref_id = d.store.add_ref(0, &p.id, "ci", &name, None, now_ms()).ok();
    let finish = |run: &str| {
        let _ = ci.cancel(run, &name);
        if git::run(wt, &["push", "--porcelain", &remote, "--delete", &name]).is_ok() {
            if let Some(id) = ref_id {
                let _ = d.store.remove_ref(id);
            }
        }
    };
    if let Err(e) = git::run(
        wt,
        &[
            "push",
            "--porcelain",
            &remote,
            &format!("{sha}:refs/heads/{name}"),
        ],
    ) {
        finish("");
        return Proof::Unknown(format!("could not push {name}: {e}"));
    }
    say(&format!("waiting for CI on {name}: {}", jobs.join(", ")));
    let run = match ci.trigger(&name, &sha) {
        Ok(r) => r,
        Err(e) => {
            finish("");
            return Proof::Unknown(format!("CI could not be started on {name}: {}", e.detail));
        }
    };
    let started = Instant::now();
    let poll = Duration::from_secs(cfg.poll_s.max(1));
    let limit = Duration::from_secs(cfg.timeout_s);
    let mut errors = 0;
    let out = loop {
        match ci.job_verdict(&run, &name, jobs) {
            Ok(JobVerdict::Green) => {
                break Proof::Green(format!("CI on {name}: {} green", jobs.join(", ")))
            }
            Ok(JobVerdict::Red(red)) => {
                break Proof::Red(format!(
                    "CI on {name}: {} red (the job you were sent back for)",
                    red.join(", ")
                ))
            }
            Ok(JobVerdict::Pending) => errors = 0,
            Err(e) => {
                errors += 1;
                if errors >= ERRORS_IN_A_ROW {
                    break Proof::Unknown(format!("CI on {name} did not answer: {}", e.detail));
                }
            }
        }
        if started.elapsed() >= limit {
            break Proof::Unknown(format!(
                "CI on {name} gave no answer for the jobs in {} s",
                cfg.timeout_s
            ));
        }
        std::thread::sleep(poll);
    };
    finish(&run);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_are_kept_one_per_line_and_forgotten_when_none() {
        let dir = std::env::temp_dir().join(format!("batch-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(owed(&dir).is_empty());
        record(&dir, &["trd media".into(), "lint".into()]);
        assert_eq!(
            owed(&dir),
            vec!["trd media".to_string(), "lint".to_string()]
        );
        record(&dir, &["other".into()]);
        assert_eq!(owed(&dir), vec!["other".to_string()]);
        record(&dir, &[]);
        assert!(owed(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
