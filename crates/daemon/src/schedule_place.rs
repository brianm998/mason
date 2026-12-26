// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a schedule's shell command and a checkout's setup steps run (#2011). With
//! `[nodes] coordinator_only` this Mac only coordinates: a `command`, `deps` or check schedule
//! goes to a node like the base check does (`node_exec::execute` with `place::wait_nid("")`), or
//! waits for one; a schedule marked `runs_here = true` is the owner's opt-in for a light command
//! that needs something only this Mac has (a Keychain token) and is logged. A worktree setup step
//! that calls cargo, swift, xcodebuild or gradle is refused. With the switch off none of this
//! applies.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::schedule::Spec;
use mason_definition::Definition;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a schedule's row says when no node took the command.
pub const WAITING: &str =
    "waiting for a node: this Mac only coordinates (`[nodes] coordinator_only`)";

/// Where a schedule's command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    /// This Mac, as before (the switch is off).
    Here,
    /// This Mac although the switch is on, because the schedule says `runs_here = true`.
    HereByOptIn,
    /// A node, or nowhere yet.
    Node,
}

/// The pure rule.
pub fn where_to_run(coordinator_only: bool, runs_here: bool) -> Where {
    match (coordinator_only, runs_here) {
        (false, _) => Where::Here,
        (true, true) => Where::HereByOptIn,
        (true, false) => Where::Node,
    }
}

/// [`where_to_run`] for this daemon and schedule; an opt-in is logged.
pub fn decide(d: &Daemon, project: &str, spec: &Spec) -> Where {
    let w = where_to_run(crate::place::coordinator_only(d), spec.runs_here);
    if w == Where::HereByOptIn {
        tracing::info!(
            project,
            schedule = %spec.name,
            "runs on this Mac although it only coordinates: `runs_here = true`"
        );
    }
    w
}

/// The schedules that run on this Mac because of `runs_here` while the switch is on, as
/// `project/name`. For `mason status`.
pub fn here_by_opt_in(d: &Daemon) -> Vec<String> {
    if !crate::place::coordinator_only(d) {
        return vec![];
    }
    d.projects()
        .values()
        .flat_map(|p| {
            p.schedules()
                .into_iter()
                .filter(|s| s.runs_here && s.kind != "task" && s.kind != "ci" && s.kind != "suites")
                .map(|s| format!("{}/{}", p.id, s.name))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The build tool a shell command calls, if any: cargo, swift, xcodebuild or gradle.
pub fn heavy_tool(cmd: &str) -> Option<&'static str> {
    const TOOLS: [&str; 6] = [
        "cargo",
        "swift",
        "swiftc",
        "xcodebuild",
        "gradle",
        "gradlew",
    ];
    cmd.split(|c: char| c.is_whitespace() || ";&|()`$\"'".contains(c))
        .filter(|w| !w.is_empty())
        .filter_map(|w| w.rsplit('/').next())
        .find_map(|w| TOOLS.iter().find(|t| **t == w).copied())
}

/// The first worktree setup step of `def` that calls a build tool, as the sentence that refuses it.
pub fn setup_refusal(def: &Definition) -> Option<String> {
    def.worktree_setup().into_iter().find_map(|s| {
        let tool = heavy_tool(s.command.as_deref()?)?;
        Some(format!(
            "worktree setup step `{}` calls {tool} and {}: it would be a build on this Mac. \
             Move it into a step a node runs, or into the project's own build (the step is in \
             the project's definition)",
            s.name,
            crate::place::COORDINATES
        ))
    })
}

/// `jobs::setup_checkout`, except that a coordinator refuses a step that calls a build tool and
/// names it and the definition.
pub fn setup_checkout(d: &Daemon, def: &Definition, wt: &Path) -> Result<(), String> {
    refuse_setup(d, def)?;
    crate::jobs::setup_checkout(def, wt)
}

/// [`setup_checkout`] for a checkout MASON made for itself (`jobs::setup_own_checkout`).
pub(crate) fn setup_own_checkout(d: &Daemon, def: &Definition, wt: &Path) -> Result<(), String> {
    refuse_setup(d, def)?;
    crate::jobs::setup_own_checkout(def, wt)
}

fn refuse_setup(d: &Daemon, def: &Definition) -> Result<(), String> {
    if crate::place::coordinator_only(d) {
        if let Some(why) = setup_refusal(def) {
            return Err(why);
        }
    }
    Ok(())
}

/// How a command sent to a node ended.
#[derive(Debug, PartialEq, Eq)]
pub enum NodeRun {
    /// No node took it in time: not a failure.
    Waiting,
    Done {
        code: i32,
        output: String,
    },
    TimedOut,
    Failed(String),
}

/// Run `cmd` in the checkout `wt` on whichever node has room. No node taking it within `limit`
/// is [`NodeRun::Waiting`].
#[allow(clippy::too_many_arguments)]
pub fn run_on_node(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    schedule: &str,
    wt: &Path,
    cmd: &str,
    env: &[(String, String)],
    limit: Duration,
    results_file: Option<&str>,
    alive: &dyn Fn() -> bool,
) -> NodeRun {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!(
        "sched-{}-{schedule}-{}-{}",
        project.id,
        crate::daemon::now_ms(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let mut spec = crate::remote::spec_for(&project.id, &id, None, cmd, limit, env, "node", "");
    // Left in `wt` when the run is back.
    spec.results_file = results_file.map(String::from);
    let dir = d.cfg.data_dir.join("schedules").join("nodes");
    let _ = std::fs::create_dir_all(&dir);
    let began = Instant::now();
    let stop = || {
        if !alive() {
            return Some(crate::remote::StopWhy::Gone);
        }
        let waited = began.elapsed();
        let no_room = waited >= limit && !crate::node_exec::is_sent(&dir, &id);
        (no_room || waited >= limit * 2).then_some(crate::remote::StopWhy::Skipped)
    };
    let _bound = crate::node_exec::bound_to_node(&id);
    let out = crate::node_exec::execute(
        d,
        Some(&crate::place::wait_nid("")),
        &spec,
        wt,
        &project.base_ref(),
        &dir,
        &stop,
        &mut |_, _| {},
    );
    match out {
        Ok(crate::remote::Outcome::Done(f)) if f.timed_out => NodeRun::TimedOut,
        Ok(crate::remote::Outcome::Done(f)) if f.signal == 0 => NodeRun::Done {
            code: f.code,
            output: f.output,
        },
        Ok(crate::remote::Outcome::Done(f)) => NodeRun::Failed(format!("signal {}", f.signal)),
        Ok(crate::remote::Outcome::Stopped(_)) => NodeRun::Waiting,
        Err(e) => NodeRun::Failed(format!("{e:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_sends_a_command_to_a_node_unless_it_opts_in() {
        assert_eq!(where_to_run(false, false), Where::Here);
        assert_eq!(where_to_run(false, true), Where::Here);
        assert_eq!(where_to_run(true, false), Where::Node);
        assert_eq!(where_to_run(true, true), Where::HereByOptIn);
    }

    #[test]
    fn build_tools_are_found_and_plain_setup_is_not() {
        assert_eq!(heavy_tool("cargo build --release"), Some("cargo"));
        assert_eq!(heavy_tool("cd x && ./gradlew assemble"), Some("gradlew"));
        assert_eq!(heavy_tool("(xcodebuild -scheme A)"), Some("xcodebuild"));
        assert_eq!(heavy_tool("/usr/bin/swift build"), Some("swift"));
        assert_eq!(heavy_tool("ln -s ../opencv third_party/opencv"), None);
        assert_eq!(heavy_tool("git submodule update --init"), None);
        assert_eq!(heavy_tool("echo cargo-ish"), None);
    }

    #[test]
    fn a_setup_step_that_calls_cargo_is_refused_and_a_link_is_not() {
        use mason_core::State;
        use mason_definition::{Step, StepType};
        let mut d = Definition::empty();
        d.start = "setup".into();
        let mut link = Step::new("link", StepType::Command, State::Developing);
        link.command = Some("ln -s ../opencv third_party".into());
        link.next = vec!["build".into()];
        let mut build = Step::new("build", StepType::Command, State::Developing);
        build.command = Some("cargo build -p x".into());
        d.start = "link".into();
        d.steps = vec![link.clone(), build];
        let why = setup_refusal(&d).expect("refused");
        assert!(why.contains("`build`") && why.contains("cargo"), "{why}");
        d.steps = vec![link];
        assert_eq!(setup_refusal(&d), None);
    }
}
