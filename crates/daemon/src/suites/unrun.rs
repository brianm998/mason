// SPDX-License-Identifier: GPL-3.0-or-later

//! A rerun of failed tests that cannot run (decision 3689). It is tried once more on the host of
//! the first run. If that does not run either, the round has no result, but it names what
//! failed, and the same names in the next round stand for the rerun that could not be run.

use super::*;

/// The most failing names a note spells out.
const NAMED: usize = 20;

/// `run_one`'s immediate rerun; when it cannot run, once more on `first`, the host that ran the
/// run that failed.
#[allow(clippy::too_many_arguments)]
pub(super) fn rerun_or_back(
    who: &Who,
    first: &crate::batch_suite::RedHost,
    suite: &Suite,
    cwd: &Path,
    failures: &[String],
    attempt: u32,
    dev: Option<&Dev>,
    passed: &mut Vec<String>,
) -> Rerun {
    let why = match rerun_failing(who, suite, cwd, failures, attempt, dev, passed) {
        // It would pass its memory limit there too.
        Rerun::Infra(why) if mason_step_host::memory::is_limit_stop(&why) => {
            return Rerun::Infra(why)
        }
        Rerun::Infra(why) => why,
        other => return other,
    };
    tracing::warn!(suite = %suite.name, %why, host = %first.name, "rerun could not run: trying the first run's host");
    let mut back = who.clone();
    back.cover.pin = Some(first.clone());
    match rerun_failing(&back, suite, cwd, failures, attempt, dev, passed) {
        Rerun::Infra(again) => Rerun::Infra(format!("{why}; again on {}: {again}", first.name)),
        other => other,
    }
}

/// Where the names of a task's unconfirmed failures are kept between its rounds.
fn record(who: &Who, suite: &str) -> Option<PathBuf> {
    who.task?;
    Some(
        who.log_dir
            .parent()?
            .join(format!("rerun-unrun-{}.json", suite.replace('/', "_"))),
    )
}

fn sorted(names: &[String]) -> Vec<String> {
    let mut v = names.to_vec();
    v.sort();
    v.dedup();
    v
}

/// The names the last judged round of this task left unconfirmed, and forget them: only the
/// round right after counts.
pub(super) fn take(who: &Who, suite: &str) -> Vec<String> {
    let (Some(path), Some((_, run))) = (record(who, suite), who.task) else {
        return vec![];
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return vec![];
    };
    let _ = std::fs::remove_file(&path);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    if v["run"].as_u64() == Some(run.0) {
        return vec![];
    }
    v["names"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the last round left exactly `names` unconfirmed.
pub(super) fn confirms(before: &[String], names: &[String]) -> bool {
    !names.is_empty() && sorted(before) == sorted(names)
}

/// The rerun of `names` could not run: keep them for the next round and give the round no
/// result, saying what failed and where the first run's log is. Never green.
pub(super) fn no_result(
    who: &Who,
    suite: &str,
    names: &[String],
    log: &Path,
    output: &str,
    why: &str,
) -> SuiteRun {
    if let (Some(path), Some((_, run))) = (record(who, suite), who.task) {
        let v = serde_json::json!({"run": run.0, "names": sorted(names)});
        let _ = std::fs::write(path, v.to_string());
    }
    // A run on another host may have left no log of its own here.
    if !log.exists() {
        let _ = std::fs::write(log, output);
    }
    let line = format!(
        "{} failed and the rerun of `{suite}` could not run (first run's log: {}): {why}",
        named(names),
        log.display()
    );
    infra_run(
        &line,
        format!("{line}\nLast output of `{suite}`:\n{}", tail(output, 40)),
    )
}

/// `` `a`, `b` `` with the rest counted.
pub(super) fn named(names: &[String]) -> String {
    let mut s = names
        .iter()
        .take(NAMED)
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > NAMED {
        s.push_str(&format!(" and {} more", names.len() - NAMED));
    }
    s
}

/// Where a pinned run goes: the host `pin` names, or why that host cannot take it.
pub(super) fn pinned_exec(
    d: &Arc<Daemon>,
    project: &str,
    place: Option<(Option<TaskId>, &Suite)>,
    pin: &crate::batch_suite::RedHost,
) -> Result<crate::remote::Executor, String> {
    use crate::batch_suite::RedKind as Host;
    use crate::remote::Executor;
    let github = place.is_none_or(|(_, s)| s.github);
    match pin.kind {
        Host::Node => crate::nodes::usable_nids(d)
            .into_iter()
            .find(|nid| crate::nodes::name_of(d, nid) == pin.name)
            .map(|nid| Executor::Node {
                nid,
                name: pin.name.clone(),
            })
            .ok_or_else(|| format!("node {} is not taking work", pin.name)),
        Host::Github => crate::remote::remote_cfg(d, project)
            .filter(|_| github)
            .map(|r| Executor::GitHub {
                runs_on: place
                    .and_then(|(_, s)| s.runs_on.clone())
                    .unwrap_or(r.runs_on),
            })
            .ok_or_else(|| "this suite cannot be sent to GitHub".to_string()),
        Host::Mac => {
            let task = place.and_then(|(t, _)| t.map(|t| t.0));
            if crate::place::coordinator_only(d)
                || crate::hostedcheck::stays_off_for(d, project, task, github)
            {
                Err("this Mac may not run it".to_string())
            } else {
                Ok(Executor::Local)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_names_confirm() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(confirms(&n(&["b", "a"]), &n(&["a", "b"])));
        assert!(!confirms(&n(&["a"]), &n(&["a", "b"])));
        assert!(!confirms(&n(&["a", "b"]), &n(&["a"])));
        assert!(!confirms(&[], &[]));
    }
}
