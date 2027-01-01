// SPDX-License-Identifier: GPL-3.0-or-later

//! A suite's `build` before a run on this Mac that is no task's test step (#4153, decision 3973):
//! a landing batch's run and its run at the merge base. A suite whose `command` needs what `build`
//! made was red in both places without it, and so was excused as red at the base.

use super::*;
use crate::remote::BatchOwner;
use std::collections::BTreeMap;

/// Why a suite's build before its run did not leave a tree to run.
#[derive(Clone, Debug)]
pub(super) enum Unbuilt {
    /// The build failed: the end of its output.
    Red(String),
    /// It could not run for want of the network or the host: what the log said.
    Network(String),
    /// The wait for a `compile` slot was ended.
    Stopped,
}

/// A suite's reuse plan, and the suite narrowed by it; `None` when it has none.
type Plan = Option<(Suite, crate::reuse::Plan)>;

/// What the builds made before a batch's runs came to; `run_over` reads it from its cover.
#[derive(Clone, Default)]
pub struct Prebuilt {
    /// The suites that are not to run.
    unbuilt: Arc<BTreeMap<String, Unbuilt>>,
    /// The reuse plans made here, because making one builds too.
    plans: Arc<Mutex<BTreeMap<String, Plan>>>,
}

impl Prebuilt {
    pub(super) fn unbuilt(&self, suite: &str) -> Option<&Unbuilt> {
        self.unbuilt.get(suite)
    }

    pub(super) fn take_plan(&self, suite: &str) -> Option<Plan> {
        self.plans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(suite)
    }

    /// The suites whose build failed, each with the end of the build's output.
    pub(crate) fn failures(&self) -> BTreeMap<String, String> {
        self.unbuilt
            .iter()
            .filter_map(|(name, u)| match u {
                Unbuilt::Red(out) => Some((name.clone(), out.clone())),
                _ => None,
            })
            .collect()
    }
}

/// The record of what was last built in a worktree: in the worktree's own git directory, so it
/// goes when the worktree (and the build's output with it) is removed.
fn marker(wt: &Path) -> Option<(PathBuf, String)> {
    let dir = git::run(wt, &["rev-parse", "--absolute-git-dir"]).ok()?;
    let tree = git::run(wt, &["rev-parse", "HEAD^{tree}"]).ok()?;
    Some((
        Path::new(dir.trim()).join("mason-built"),
        tree.trim().to_string(),
    ))
}

fn command_line(build: &str) -> String {
    crate::cmdreuse::build_key(build)
}

/// Was `build` last run green in `wt`, on the tree `wt` now holds?
pub(super) fn built_here(wt: &Path, build: &str) -> bool {
    marker(wt).is_some_and(|(file, tree)| {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let mut lines = text.lines();
        lines.next() == Some(tree.as_str()) && lines.any(|l| l == command_line(build))
    })
}

/// Has any build passed in `wt` on the tree it now holds? Its programs may be about to run.
pub(crate) fn built_tree(wt: &Path) -> bool {
    marker(wt).is_some_and(|(file, tree)| {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        text.lines().next() == Some(tree.as_str())
    })
}

/// A build is about to run in `wt`: what was built of another tree is being written over.
pub(crate) fn forget_other_builds(wt: &Path) {
    if let Some((file, tree)) = marker(wt) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if text.lines().next() != Some(tree.as_str()) {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// `build` passed in `wt`, on this Mac.
pub(crate) fn note_built(wt: &Path, build: &str) {
    if let Some((file, tree)) = marker(wt) {
        let old = std::fs::read_to_string(&file).unwrap_or_default();
        let mut text = if old.lines().next() == Some(tree.as_str()) {
            old
        } else {
            format!("{tree}\n")
        };
        text.push_str(&command_line(build));
        text.push('\n');
        let _ = std::fs::write(file, text);
    }
}

/// A `compile` slot for one build, asked beside what the caller holds. `Ok(None)`: the caller
/// holds one already. `Err`: the wait was ended.
pub(super) fn compile_slot(
    who: &Who,
    owner: Option<&BatchOwner>,
    label: &str,
) -> Result<Option<crate::sched::Lease>, String> {
    let held = who.env.iter().any(|(k, v)| {
        k == "MASON_HELD"
            && v.split(',')
                .any(|c| c == mason_scheduler::COMPILE || c == "exclusive")
    });
    if held || who.cover.compile_held {
        return Ok(None);
    }
    let uses = crate::jobs::build_uses();
    let batch = who.cover.batch.as_ref().map(|(o, _)| &**o);
    match owner.or(batch) {
        Some(o) => {
            crate::remote::batch_lease(&who.d, &who.project, o, needs_of(&uses, None), label)
        }
        None => crate::remote::fallback_lease(
            &who.d,
            &who.project,
            who.task.map(|(t, _)| t),
            &uses,
            label,
        ),
    }
}

/// Is a run of `suite` under `id_prefix` sent off this Mac, where the build is part of the run?
pub(crate) fn runs_off(d: &Daemon, project: &str, id_prefix: &str, suite: &Suite) -> bool {
    crate::place::coordinator_only(d)
        || crate::batch_home::batch_of(id_prefix)
            .is_some_and(|b| crate::place::batch_suite_on_node(d, project, b, suite, None))
        || crate::remote::suite_goes_remote(d, project, None, suite)
}

/// Build what `run_over` with the same arguments is about to run on this Mac: each build command
/// once, each under a `compile` slot given back before this returns. Called before the caller
/// takes the suites' slots, so none of them is held while a build waits.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_first(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    suites: &[String],
    wt: &Path,
    base: &str,
    log_dir: &Path,
    id_prefix: &str,
    members: &Members,
    owner: Option<Arc<BatchOwner>>,
    reuse: bool,
    impact: Option<&Impact>,
) -> Prebuilt {
    let mut who = batch_who(d, &p.id, log_dir, id_prefix, None, members, true);
    // Its `compile` slot is taken here: the build's own run asks for nothing more.
    who.cover.covered = true;
    let project_test = d
        .project_id_by_name(&p.id)
        .and_then(|pid| crate::jobs::test_commands(d, def, pid, None))
        .map(|t| t.test);
    let tree = git::run(wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tree = Tree {
        tree,
        base: base.to_string(),
    };
    let mut unbuilt: BTreeMap<String, Unbuilt> = BTreeMap::new();
    let mut plans = BTreeMap::new();
    let mut failed: BTreeMap<String, Unbuilt> = BTreeMap::new();
    for name in suites {
        let Some(orig) = def.testing.suite(name) else {
            continue;
        };
        let Ok(suite) = with_project_test(orig, project_test.as_deref()) else {
            continue;
        };
        let Some(build) = suite.build.as_deref() else {
            continue;
        };
        if runs_off(d, &p.id, id_prefix, &suite) || members.stop_running(d, name).is_some() {
            continue;
        }
        who.fresh = impact.is_some_and(|i| i.whole(name));
        if !who.fresh && (proven(d, &tree, name) || credited_whole(&who, def, &suite, &tree)) {
            continue;
        }
        if let Some(red) = failed.get(build) {
            unbuilt.insert(name.clone(), red.clone());
            continue;
        }
        if built_here(wt, build) {
            continue;
        }
        let from = now_ms();
        let slot = compile_slot(
            &who,
            owner.as_deref(),
            &format!("{id_prefix} build of {name}"),
        );
        let Ok(slot) = slot else {
            unbuilt.insert(name.clone(), Unbuilt::Stopped);
            continue;
        };
        if now_ms() > from {
            note_phase(&who, name, "wait", from, now_ms(), None);
        }
        let from = now_ms();
        if reuse && !who.fresh && p.reuse_green {
            let full = full_run_due(&p.id, p.reuse_full_hours);
            let plan = batch_reuse(&who, p, def, orig, wt, full);
            let all_reused = plan.as_ref().is_some_and(|(_, plan)| plan.all_reused());
            plans.insert(name.clone(), plan);
            if all_reused {
                continue;
            }
        }
        let built = if built_here(wt, build) {
            Built::Ok
        } else {
            run_build(&who, &suite, build, now_ms() as usize, wt)
        };
        note_phase(&who, name, "build", from, now_ms(), None);
        drop(slot);
        let red = match built {
            // Gone: the suite's own run notices.
            Built::Ok | Built::Gone => continue,
            Built::Red(out) => Unbuilt::Red(out),
            Built::Network { line, .. } => Unbuilt::Network(line),
        };
        failed.insert(build.to_string(), red.clone());
        unbuilt.insert(name.clone(), red);
    }
    Prebuilt {
        unbuilt: Arc::new(unbuilt),
        plans: Arc::new(Mutex::new(plans)),
    }
}
