// SPDX-License-Identifier: GPL-3.0-or-later

//! Nightly selection (decision 4202). The branch listing is a hint. The release gate
//! always checks the chosen commit again before spending a build number.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::releases::commands;
use crate::releases::githost::{fetch_base, g, work_between};
use crate::releases::version::Repo;
use mason_core::ProjectId;
use mason_landing::git;
use mason_releases::release_run::Ci;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const LOOK_TTL_MS: u64 = 10 * 60_000;

#[derive(Clone)]
struct Look {
    head: String,
    pending: bool,
    green: Option<String>,
}

/// Share one listing, including a failed read, across trains and ticks.
#[derive(Default)]
pub(crate) struct Looks(Mutex<BTreeMap<ProjectId, Cached>>);

struct Cached {
    at: u64,
    result: Result<Look, String>,
}

fn read(d: &Arc<Daemon>, pid: ProjectId, project: &ProjectCfg) -> Result<Look, String> {
    let repo = Repo::from(project);
    let head = fetch_base(&repo)?;
    let out = g(
        &repo.path,
        &["rev-list", "--first-parent", "-n", "30", &head],
    )?;
    let shas: Vec<_> = out.split_whitespace().map(String::from).collect();
    let readings = commands::judge_of(d, pid).branch_ci(&repo.base, &shas)?;
    let pending = readings.first().is_some_and(|r| r.pending);
    let green = shas
        .into_iter()
        .zip(readings)
        .find(|(_, r)| r.ci == Ci::Green)
        .map(|(sha, _)| sha);
    Ok(Look {
        head,
        pending,
        green,
    })
}

fn look(d: &Arc<Daemon>, pid: ProjectId, project: &ProjectCfg, now: u64) -> Result<Look, String> {
    let lock = || {
        d.release_cmds
            .night_ci
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    if let Some(cached) = lock()
        .get(&pid)
        .filter(|c| now.saturating_sub(c.at) < LOOK_TTL_MS)
    {
        return cached.result.clone();
    }
    let result = read(d, pid, project);
    lock().insert(
        pid,
        Cached {
            at: now,
            result: result.clone(),
        },
    );
    result
}

/// None means the normal tip build. An error gives the reason to wait.
pub(super) fn choose(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &ProjectCfg,
    newest: Option<(u64, &str)>,
    last_safe: Option<u64>,
    now: u64,
) -> Result<Option<String>, String> {
    let look =
        look(d, pid, project, now).map_err(|e| format!("waiting: cannot read branch CI: {e}"))?;
    if look.green.as_ref() == Some(&look.head) && !commands::judge_of(d, pid).base_red()? {
        return Ok(None);
    }
    // Don't count on a tick falling exactly on the deadline.
    let next = now.saturating_add(d.cfg.schedule_tick.as_millis() as u64);
    let short = look.head.get(..10).unwrap_or(&look.head);
    if look.pending && last_safe.is_some_and(|at| next <= at) {
        return Err(format!("waiting: CI on {short} is still running"));
    }
    // If the newest green first parent has no new work, neither can its ancestors.
    if let Some(sha) = look.green {
        if newest.is_none_or(|(_, base)| {
            base != sha
                && git::is_ancestor(&project.path, base, &sha)
                && work_between(&project.path, base, &sha).is_ok_and(|n| n > 0)
        }) {
            return Ok(Some(sha));
        }
    }
    let since = newest.map_or_else(String::new, |(n, _)| format!(" newer than build {n}"));
    Err(format!(
        "waiting: no commit of the base{since} has a green CI to build (tip {short})"
    ))
}
