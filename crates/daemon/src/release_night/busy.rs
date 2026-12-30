// SPDX-License-Identifier: GPL-3.0-or-later

//! Why the pipeline is too busy for a release (task 4297, decision 4469): task work waits for
//! GitHub runners, or a landing batch of the project is being tested and the build would push
//! its version bump onto the base. The broker and the store are only read.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use mason_releases::config::BranchModel;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the look before this one saw task work waiting. In memory only: after a restart one
/// more look is needed.
#[derive(Default)]
pub(crate) struct Seen(AtomicBool);

/// One look at the runners, on every tick. The reason, when this look and the one before both
/// saw task work waiting for them.
pub(super) fn look(d: &Daemon) -> Option<String> {
    let (.., mac) = d.broker.gha_macos_use();
    let waiting = d.broker.gha_task_waiting().max(mac as usize);
    let before = d
        .release_cmds
        .night_busy
        .0
        .swap(waiting > 0, Ordering::SeqCst);
    (before && waiting > 0).then(|| match waiting {
        1 => "1 task needs a GitHub runner".to_string(),
        n => format!("{n} tasks need a GitHub runner"),
    })
}

/// Would the build's version bump land on the base? A pinned build's does only while its commit
/// is still the base's head (decision 3988).
fn pushes_bump(project: &ProjectCfg, train: &str, pinned: Option<&str>) -> bool {
    let model = crate::releases::version::config_of(project)
        .ok()
        .and_then(|c| c.train(train).map(|t| t.branch_model));
    model == Some(BranchModel::BumpCommit)
        && pinned.is_none_or(|sha| {
            mason_landing::git::rev_parse(&project.path, &project.base_ref())
                .is_ok_and(|head| head == sha)
        })
}

/// The project's landing batch under test, when a build of the train would push onto the base
/// it is being tested against.
pub(super) fn batch(
    d: &Daemon,
    project: &ProjectCfg,
    train: &str,
    pinned: Option<&str>,
) -> Option<String> {
    let id = d
        .store
        .batches(Some(&project.id), 200)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| {
            b.finished_at.is_none()
                && !mason_core::landing_step::ENDINGS.contains(&b.phase.as_str())
        })
        .map(|b| b.id)
        .min()?;
    pushes_bump(project, train, pinned).then(|| format!("batch #{id} is being tested"))
}
