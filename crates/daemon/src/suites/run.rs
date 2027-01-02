// SPDX-License-Identifier: GPL-3.0-or-later
//! Running commands: hosted, remote and node runs, env up and down, builds, `run`, `run_once`
//! and the reruns.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    No,
    /// A skip was requested.
    Skipped,
    /// The task or its step run is gone.
    Gone,
}

pub(super) struct Ran {
    pub(super) code: i32,
    pub(super) signal: i32,
    pub(super) output: String,
    pub(super) stop: Stop,
    pub(super) timed_out: bool,
    /// The stall watcher killed the tree: why.
    pub(super) stalled: Option<String>,
    /// What feedback says of the stack dump taken when the run wrote no output (s4860).
    pub(super) stacks: Option<String>,
    /// How long the command ran, from its host's own records (so a run collected late, after
    /// a daemon restart, is not counted as instant). `None` when they cannot be read.
    pub(super) ran_ms: Option<u64>,
    /// It ran only some of the suite's tests (s386): its time is not the suite's.
    pub(super) narrowed: bool,
    /// After a lost host, the finished executables of the lost run were kept and only the rest
    /// ran again (#621): what was reused, for the step's note. Its time is not the suite's either.
    pub(super) resumed: Option<String>,
    /// It ran on GitHub Actions, not here (#697): where, for the step's note.
    pub(super) ran_on: Option<String>,
    /// Where it ran, as the run-time history names hosts: `github`, a node's id or `local`.
    pub(super) host: String,
    /// What the runner said about how the command ended (GitHub runs), for the note of a red
    /// whose results file is missing.
    pub(super) step: Option<StepFacts>,
}

/// Whether the command ended by itself with exit code 0: a run that executed no test then
/// selected none, it did not fail to finish.
pub(super) fn ran_clean(ran: &Ran) -> bool {
    ran.code == 0 && ran.signal == 0 && ran.stop == Stop::No && run_finished(ran)
}

/// A failed case the result parser adds itself (a world held, a world slot leaked): it is no
/// test of the suite, so no `rerun` filter or base run can select it. It is judged from the run
/// that produced it, except that a hang follows its test ([`hangs_cleared`]).
pub(super) fn is_synthetic_case(name: &str) -> bool {
    name.starts_with("world_slot_hung::") || name.starts_with("world_slot_leak::")
}

/// The test a `world_slot_hung::<test>` case names.
pub(super) fn hang_of(case: &str) -> Option<&str> {
    case.strip_prefix("world_slot_hung::")
}

/// The hang cases of `failures` whose test takes them off the red (#4144): the test was one of
/// the `rerun_names`, it is among the `passed` of that rerun (it really ran to a pass, so a
/// rerun cut short clears nothing), and neither it nor its hang is in `again`, what the rerun
/// still found failing. A leak is never cleared.
pub(super) fn hangs_cleared(
    failures: &[String],
    rerun_names: &[String],
    passed: &[String],
    again: &[String],
) -> Vec<String> {
    failures
        .iter()
        .filter(|f| {
            hang_of(f).is_some_and(|t| {
                let is = |n: &String| n == t;
                rerun_names.iter().any(is)
                    && passed.iter().any(is)
                    && !again.iter().any(is)
                    && !again.contains(f)
            })
        })
        .cloned()
        .collect()
}

/// `again` without the `cleared` hangs. A hang whose test is in `own_selected` (the change's
/// own test, which then failed a further rerun) stays.
pub(super) fn without_cleared_hangs(
    mut again: Vec<String>,
    cleared: &[String],
    own_selected: &[String],
) -> Vec<String> {
    again.retain(|n| {
        !cleared.contains(n) || hang_of(n).is_some_and(|t| own_selected.iter().any(|o| o == t))
    });
    again
}

/// The flaky names as the flake log and auto-quarantine count them, each once: a hang counts
/// against the test that hung. With them, the tests that had hung.
pub(super) fn flake_names(flaky: Vec<String>) -> (Vec<String>, Vec<String>) {
    let (mut names, mut hung) = (Vec::<String>::new(), Vec::<String>::new());
    for f in flaky {
        let name = match hang_of(&f) {
            Some(t) => {
                if !hung.iter().any(|h| h == t) {
                    hung.push(t.to_string());
                }
                t.to_string()
            }
            None => f,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    (names, hung)
}

/// The note for a red whose failing names no rerun can select, with the first lines of the
/// output that produced them.
pub(super) fn not_selectable_note(suite: &str, names: &[String], output: &str) -> String {
    let mut lines: Vec<&str> = output
        .lines()
        .filter(|l| {
            l.contains("mason-world-hung")
                || l.contains("mason-world-leak")
                || names.iter().any(|n| {
                    let leaf = n.rsplit("::").next().unwrap_or(n);
                    !leaf.is_empty() && l.contains(leaf)
                })
        })
        .take(5)
        .collect();
    if lines.is_empty() {
        lines = output.lines().take(5).collect();
    }
    format!(
        "`{suite}` is red: `{}` not selectable by the rerun (no test of that name ran in the rerun or on develop); the suite is not run again.\nFirst lines of the output that named them:\n{}\n",
        names.join("`, `"),
        lines.join("\n")
    )
}

/// Whether the command ended by itself. A run cut off at the runner's limit, stopped at our time
/// limit or killed by the stall watcher did not reach most of its tests, so its named failures
/// never make it pass (decision 2437).
pub(super) fn run_finished(ran: &Ran) -> bool {
    !ran.timed_out && ran.stalled.is_none() && !ran.step.as_ref().is_some_and(|s| s.cut)
}

/// How a runner's command ended, as `result.json` and the run's limits say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct StepFacts {
    /// `result.json` was read (false for a run cut off before it could be written).
    pub(super) has_result: bool,
    pub(super) phase: Option<String>,
    pub(super) run_s: Option<u64>,
    /// Build plus run time in s.
    pub(super) total_s: Option<u64>,
    /// The run step's `timeout-minutes`.
    pub(super) timeout_min: Option<u64>,
    pub(super) cut: bool,
    /// The OS (and architecture) the runner said it ran on: `Linux/X64`, `macOS` for a node.
    pub(super) platform: Option<String>,
    /// Of a cut split run: the output of the shards that passed by themselves.
    pub(super) finished_output: String,
}

/// What runs after a cut-off run with no failure of the task's own, and what to say of it: the
/// executables that did not finish (the plan landing uses), else the same pick again.
fn cut_rerun_suite(
    who: &Who,
    c: &Ctx,
    whole: &Suite,
    ran: &Suite,
    groups: Option<&[String]>,
    cut: &CutRun,
) -> (Suite, String) {
    let id = &c.project.id;
    // What a filtered run did not finish is not planned from the whole suite, which would run
    // what the test groups left out.
    if !ran.left_out.is_empty() {
        return (
            ran.clone(),
            "ran out of time; ran the same tests again once".into(),
        );
    }
    let rest = crate::resume::units_at(&c.wt)
        .and_then(|u| crate::cutrerun::task_rest(&u, &cut.log, groups, &cut.set_aside));
    if let Some(rest) = rest {
        let medians = who
            .d
            .store
            .test_medians(id, &ran.name, None)
            .unwrap_or_default();
        let hang = crate::cutrerun::hang_tests(&cut.log, &medians);
        let targets = who.d.store.target_medians(id, &ran.name).ok();
        if let Ok(s) = narrow_for_cut_rest(whole, ran, &rest.rest, &hang, targets.as_ref()) {
            let said = format!("ran out of time; {}", rest.note());
            return (s, said);
        }
    }
    (
        ran.clone(),
        "ran out of time and its log does not say what is left; ran it again once".into(),
    )
}

/// Why a step ends when its rerun was stopped at the time limit too.
fn cut_twice_reason(suite: &str, first: &CutRun, second: &CutRun) -> String {
    let on = |c: &CutRun| c.ran_on.clone().unwrap_or_else(|| "ran on this Mac".into());
    let (a, b) = (still_running(&first.log), still_running(&second.log));
    let both: Vec<String> = a.iter().filter(|t| b.contains(t)).cloned().collect();
    let list = |v: &[String]| match v.is_empty() {
        true => "none named".to_string(),
        false => v.join(", "),
    };
    let running = if both.is_empty() {
        format!(
            "running at the first stop: {}; at the second: {}",
            list(&a),
            list(&b)
        )
    } else {
        format!("running at both stops: {}", both.join(", "))
    };
    format!(
        "suite `{suite}` was cut off at its time limit twice on this tree (first: {}; then: {}); {running}; no result, not a red round",
        on(first),
        on(second)
    )
}

/// Runner counts of a sharded suite's run, `(granted, wanted)`: `None` for a suite of one shard.
pub(super) fn runner_counts(who: &Who, suite: &Suite) -> Option<(u32, u32)> {
    counts_of(suite.shards, who.cover.runners)
}

/// [`runner_counts`] from the suite's shard count and what its lease was granted (`None`: all).
pub(super) fn counts_of(shards: u32, granted: Option<u32>) -> Option<(u32, u32)> {
    (shards > 1).then(|| (crate::remote::shards_granted(shards, granted), shards))
}

/// "same" or "other": the latest rerun of `suite` since `since` against the run that showed
/// its red (#3876).
pub(super) fn rerun_system(who: &Who, suite: &str, since: u64) -> Option<&'static str> {
    who.rerun_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(suite)
        .filter(|(at, ..)| *at >= since)
        .and_then(|(_, _, system)| *system)
}

/// Record one phase of a suite in this test step's run (#1587): what the owner reads in
/// `task show` to see where a long step went. Batches keep waits, builds made apart from the
/// run and reruns (with the host they ran on) alongside their host-specific run segments.
pub(super) fn note_phase(
    who: &Who,
    suite: &str,
    phase: &str,
    start_ms: u64,
    end_ms: u64,
    runners: Option<(u32, u32)>,
) {
    let Some((task, run)) = who.task else {
        if matches!(phase, "wait" | "build" | "rerun") && end_ms >= start_ms {
            let system = (phase == "rerun")
                .then(|| rerun_system(who, suite, start_ms))
                .flatten();
            let ran_on = match phase {
                // A build made apart from the run is made here (`run_build`).
                "build" => Some("ran on this Mac".to_string()),
                // A rerun that started no command (it passed in place) has no host.
                "rerun" => who
                    .rerun_on
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(suite)
                    .filter(|(at, ..)| *at >= start_ms)
                    .map(|(_, on, _)| on.clone()),
                _ => None,
            };
            crate::batch_suite::hosted_segment(
                &who.d.store,
                &who.id_prefix,
                suite,
                phase,
                end_ms - start_ms,
                ran_on.as_deref(),
                system,
            );
        }
        return;
    };
    if end_ms < start_ms || (phase == "wait" && end_ms == start_ms) {
        return;
    }
    let _ = who.d.store.put_step_phase(&mason_store::StepPhase {
        task: task.0,
        run: run.0,
        suite: suite.to_string(),
        phase: phase.to_string(),
        start_ms,
        end_ms,
        granted: runners.map(|r| r.0),
        wanted: runners.map(|r| r.1),
    });
}

/// The estimate in ms when a narrowed run of `groups` is small enough for the `test-small`
/// lane: the definition declares it and every selected target has a recorded median whose sum
/// is under the project's `small_run_s` (s649).
pub(super) fn small_run(who: &Who, c: &Ctx, suite: &Suite, groups: &[String]) -> Option<u64> {
    if !c.def.resources.contains_key(crate::jobs::TEST_SMALL) {
        return None;
    }
    let medians = who.d.store.target_medians(&who.project, &suite.name).ok()?;
    crate::targettimes::small_estimate_ms(groups, &medians, c.project.small_run_s)
}

/// What a build or run of `suite` is expected to take at most, from its recorded times (s385).
pub(super) fn estimate(who: &Who, suite: &str, phase: &str) -> Option<u64> {
    who.d
        .store
        .suite_estimate(&who.project, suite, phase)
        .ok()
        .flatten()
}

pub(super) type Check = Arc<dyn Fn() -> Stop + Send + Sync>;

/// The key a run is reused under: the tree it runs on and its command (the shape
/// `hostedcheck` files its evidence under). Empty where git cannot be asked at all (a directory
/// that is no worktree), which compares equal to itself and so changes nothing there; in a
/// worktree whose state git cannot read, the key is one no other run shares.
pub(super) fn run_key_for(cwd: &Path, cmd: &str) -> String {
    if git::run(cwd, &["rev-parse", "--git-dir"]).is_err() {
        return String::new();
    }
    crate::hostedcheck::key_of(&crate::hostedcheck::tree_key(cwd), cmd)
}

/// The file in a host's directory that says which key it was started for.
pub(super) fn host_key_file(dir: &Path) -> PathBuf {
    dir.join("run.key")
}

/// Is there a host in `dir` that was not started for `key`? One with no key file was started
/// before the key was written, and counts as another.
pub(super) fn host_is_stale(dir: &Path, key: &str) -> bool {
    !key.is_empty()
        && dir.join("host.kv").exists()
        && std::fs::read_to_string(host_key_file(dir)).ok().as_deref() != Some(key)
}

/// Stop the host `id` (and its second try) and take its directory away, with the log it wrote
/// under `log_dir`: a run for another tree is not attached to.
pub(super) fn discard_host(hosts: &Path, id: &str, log_dir: &Path) {
    for on in [id.to_string(), mason_hostloss_id(id)] {
        let dir = hosts.join(&on);
        if !dir.exists() {
            continue;
        }
        if let Ok(mut h) = HostClient::connect(
            &mason_step_host::host::sock_path(&dir),
            PREVIOUS,
            CURRENT,
            "daemon",
        ) {
            let _ = h.stop(1000);
        }
        let _ = mason_step_host::registry::reap_dir_by(&dir, "daemon");
        let _ = std::fs::remove_dir_all(&dir);
        for ext in ["log", "exit"] {
            let _ = std::fs::remove_file(log_dir.join(format!("{on}.{ext}")));
        }
    }
}

pub(super) fn mason_hostloss_id(id: &str) -> String {
    crate::hostloss::rerun_id(id)
}

/// Every attempt a step run started for one suite and rung: `<id>\t<key>` per line, written
/// before the run starts, so a recovered step finds each run it started (#1074).
pub(super) fn attempts_file(who: &Who, tag: &str, suite: &str) -> PathBuf {
    who.log_dir
        .join(format!("{}-{tag}-{suite}.attempts", who.id_prefix))
}

/// One attempt on record: its id, the key it was started under (tree and command together),
/// the tree alone and a hash of the command. A line written before the tree and command were
/// kept apart has only the id and key; its tree is unknown (empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Attempt {
    pub(super) id: String,
    pub(super) key: String,
    pub(super) tree: String,
    pub(super) cmd: String,
}

impl Attempt {
    #[cfg(test)]
    pub(super) fn old(id: &str, key: &str) -> Attempt {
        Attempt {
            id: id.into(),
            key: key.into(),
            tree: String::new(),
            cmd: String::new(),
        }
    }
}

pub(super) fn read_attempts(path: &Path) -> Vec<Attempt> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let id = f.next().unwrap_or("");
            let field = |o: Option<&str>| o.unwrap_or("").to_string();
            let a = Attempt {
                id: id.to_string(),
                key: field(f.next()),
                tree: field(f.next()),
                cmd: field(f.next()),
            };
            (!id.is_empty()).then_some(a)
        })
        .collect()
}

pub(super) fn write_attempts(path: &Path, list: &[Attempt]) {
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let text: String = list
        .iter()
        .map(|a| {
            if a.tree.is_empty() && a.cmd.is_empty() {
                format!("{}\t{}\n", a.id, a.key)
            } else {
                format!("{}\t{}\t{}\t{}\n", a.id, a.key, a.tree, a.cmd)
            }
        })
        .collect();
    let _ = std::fs::write(path, text);
}

/// What a run was asked to run, kept beside its attempt so a later process can tell which part
/// of the command changed: the command itself, a hash of the selection (the suite's command,
/// the picked tests, the device, the pty wrap) and the tests the skip list left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RunInfo {
    pub(super) cmd: String,
    pub(super) sel: String,
    pub(super) skips: Vec<String>,
}

impl RunInfo {
    fn to_json(&self) -> String {
        serde_json::json!({"cmd": self.cmd, "sel": self.sel, "skips": self.skips}).to_string()
    }

    fn from_json(text: &str) -> Option<RunInfo> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        Some(RunInfo {
            cmd: v["cmd"].as_str()?.to_string(),
            sel: v["sel"].as_str()?.to_string(),
            skips: v["skips"]
                .as_array()?
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect(),
        })
    }

    /// Can a finished or running attempt that ran with `self` stand for one wanting `now`? Only
    /// when it was asked for the same selection and left out no test `now` would run: it ran
    /// everything `now` wants, and a test `now` excuses is judged under the current skip list.
    pub(super) fn covers(&self, now: &RunInfo) -> bool {
        self.sel == now.sel && self.skips.iter().all(|t| now.skips.contains(t))
    }

    /// Which part of the command differs from `now`'s, in words.
    pub(super) fn what_changed(old: Option<&RunInfo>, now: &RunInfo) -> &'static str {
        let Some(old) = old else { return UNREADABLE };
        let skip = old.skips != now.skips;
        let sel = old.sel != now.sel;
        match (skip, sel) {
            (true, true) => "skip list and selection",
            (true, false) => "skip list",
            (false, true) => "selection",
            (false, false) if !old.sel.is_empty() && old.cmd != now.cmd => {
                "the command around the selection"
            }
            (false, false) => "other",
        }
    }
}

/// What [`RunInfo::what_changed`] says of a run whose record is missing or unreadable.
const UNREADABLE: &str = "its record could not be read";

fn info_path(who: &Who, id: &str) -> PathBuf {
    who.log_dir.join(format!("{id}.runinfo"))
}

fn read_info_at(log_dir: &Path, id: &str) -> Option<RunInfo> {
    RunInfo::from_json(&std::fs::read_to_string(log_dir.join(format!("{id}.runinfo"))).ok()?)
}

fn read_info(who: &Who, id: &str) -> Option<RunInfo> {
    read_info_at(&who.log_dir, id)
}

/// The hash of what a suite's own run selects: its command, the picked tests, the device and the
/// pty wrap.
pub(super) fn suite_sel(suite: &Suite, device: Option<&str>) -> String {
    sel_hash(&[
        &suite.command,
        &suite.selected_tests.join("\n"),
        device.unwrap_or(""),
        if suite.pty { "pty" } else { "" },
    ])
}

/// A hash of what a command's selection is made of.
pub(super) fn sel_hash(parts: &[&str]) -> String {
    let mut h = <sha2::Sha256 as sha2::Digest>::new();
    for p in parts {
        sha2::Digest::update(&mut h, p.as_bytes());
        sha2::Digest::update(&mut h, [0]);
    }
    sha2::Digest::finalize(h)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The hash of a command as the attempts file keeps it.
pub(super) fn cmd_hash(cmd: &str) -> String {
    sel_hash(&[cmd])
}

/// What a recovered step finds of the runs its earlier job started.
pub(super) struct Recovered {
    /// The latest attempt for the current key, to attach to.
    pub(super) attach: Option<String>,
    /// There were attempts on record, so the plain first id may be a stale one.
    pub(super) had_any: bool,
    /// The command the attached attempt ran, where it is not the current one (same tree, only
    /// the command changed): the attempt is attached to under it, since its host and its
    /// collected result are filed under that command.
    pub(super) old_cmd: Option<String>,
}

/// What recovery decided about the attempts on record for `key`: the one to attach to (the
/// latest for this key, or else the latest for this tree whose command `compat` accepts), the
/// ones to cancel (another tree or command, or replaced by a newer attempt), and whether any of
/// those was for another tree.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) attach: Option<String>,
    /// The attach is to an attempt of another command on the same tree.
    pub(super) command_changed: bool,
    pub(super) cancel: Vec<String>,
    pub(super) tree_changed: bool,
}

pub(super) fn plan_recovery(
    all: &[Attempt],
    key: &str,
    tree: &str,
    compat: &dyn Fn(&Attempt) -> bool,
) -> Plan {
    let same_tree = |a: &Attempt| !tree.is_empty() && a.tree == tree;
    let exact = all.iter().rposition(|a| a.key == key);
    let reuse = if exact.is_none() {
        all.iter().rposition(|a| same_tree(a) && compat(a))
    } else {
        None
    };
    let latest = exact.or(reuse);
    let mut plan = Plan {
        attach: latest.map(|i| all[i].id.clone()),
        command_changed: reuse.is_some(),
        cancel: vec![],
        tree_changed: false,
    };
    for (i, a) in all.iter().enumerate() {
        if Some(i) == latest {
            continue;
        }
        plan.tree_changed |= a.key != key && !same_tree(a);
        plan.cancel.push(a.id.clone());
    }
    plan
}

/// The scripts or tests (space separated) that differ between two reruns' selections.
fn selection_change(old: &str, now: &str) -> String {
    let only = |a: &str, b: &str| -> Vec<String> {
        let b: Vec<&str> = b.split(' ').collect();
        a.split(' ')
            .filter(|x| !x.is_empty() && !b.contains(x))
            .map(str::to_string)
            .collect()
    };
    let mut out = vec![];
    for (word, list) in [("added", only(now, old)), ("left out", only(old, now))] {
        if !list.is_empty() {
            out.push(format!("{word} {}", list.join(" ")));
        }
    }
    out.join("; ")
}

/// The progress line for what recovery did; none when there was nothing to say.
pub(super) fn progress_text(plan: &Plan, suite: &str, changed: &str) -> Option<String> {
    if plan.attach.is_some() {
        Some(if plan.command_changed {
            format!("reattached to {suite} (same tree; command changed: {changed})")
        } else {
            format!("reattached to {suite} (same tree)")
        })
    } else if plan.tree_changed {
        Some(format!("{suite} started again: the tree changed"))
    } else if !plan.cancel.is_empty() {
        Some(if changed == UNREADABLE {
            format!("{suite} started again: same tree, {changed}")
        } else {
            format!("{suite} started again: same tree, the command changed ({changed})")
        })
    } else {
        None
    }
}

/// What this process wants to run: the key, its two parts and what the command is made of.
pub(super) struct Wanted {
    pub(super) key: String,
    pub(super) tree: String,
    pub(super) info: RunInfo,
    /// May an attempt for another command on this tree be taken over (a suite's own run: yes;
    /// a rerun of named failures: no).
    pub(super) reuse: bool,
}

impl Wanted {
    pub(super) fn new(cwd: &Path, info: RunInfo, reuse: bool) -> Wanted {
        let key = run_key_for(cwd, &info.cmd);
        // Where git cannot be asked the key is empty and there is no tree to compare.
        let tree = if key.is_empty() {
            String::new()
        } else {
            crate::hostedcheck::tree_key(cwd)
        };
        Wanted {
            key,
            tree,
            info,
            reuse,
        }
    }
}

/// A step that starts its job again after a restart: read the attempts on record, cancel every
/// run that is for another tree, another command that cannot stand for this one, or was replaced
/// by a newer attempt (giving its runner unit back), and name the one to attach to. A run of
/// the same tree whose command differs only in what the current one covers is kept: it is
/// attached to, or its collected result is taken, and judged under the current command. The
/// record keeps only that one.
pub(super) fn recover_attempts(
    who: &Who,
    tag: &str,
    suite: &str,
    want: &Wanted,
    // Told each run of this tree before it is cancelled and its log removed.
    salvage: &dyn Fn(&Attempt),
) -> Recovered {
    let path = attempts_file(who, tag, suite);
    let all = read_attempts(&path);
    if all.is_empty() {
        return Recovered {
            attach: None,
            had_any: false,
            old_cmd: None,
        };
    }
    let compat = |a: &Attempt| {
        want.reuse
            && read_info(who, &a.id)
                .map(|old| old.covers(&want.info))
                .unwrap_or(false)
    };
    let plan = plan_recovery(&all, &want.key, &want.tree, &compat);
    // Why each run is thrown away, for the takeover record; and what differs in a run of this
    // tree, read before its record is removed.
    let mut discarded = vec![];
    let mut differs = None;
    for id in &plan.cancel {
        let same_tree = all
            .iter()
            .find(|a| &a.id == id)
            .is_some_and(|a| !want.tree.is_empty() && a.tree == want.tree);
        if same_tree {
            if let Some(a) = all.iter().find(|a| &a.id == id) {
                salvage(a);
            }
        }
        let why = if all
            .iter()
            .find(|a| &a.id == id)
            .is_some_and(|a| a.key == want.key)
        {
            "a newer attempt replaced it".to_string()
        } else if same_tree {
            format!(
                "same tree, command differs: {}",
                RunInfo::what_changed(read_info(who, id).as_ref(), &want.info)
            )
        } else {
            "another tree".to_string()
        };
        let newer = all.iter().any(|a| &a.id == id && a.key == want.key);
        discarded.push(format!(
            "{id}: {}",
            if newer {
                why.clone()
            } else if same_tree {
                let changed = RunInfo::what_changed(read_info(who, id).as_ref(), &want.info);
                differs = Some(changed);
                format!("the command ({changed})")
            } else {
                why.clone()
            }
        ));
        let selected = match read_info(who, id) {
            Some(old) if tag == "r" => selection_change(&old.sel, &want.info.sel),
            _ => String::new(),
        };
        tracing::info!(%id, new = %want.key, %why, %selected, "not reusing an earlier run");
        crate::remote::cancel_record(
            &who.d,
            &who.log_dir.join(format!("{id}.remote")),
            "superseded",
        );
        // Its journal goes with it: what passed there is kept first.
        super::keeppass::settle(&who.d, id, true);
        discard_host(&who.d.cfg.hosts_dir(), id, &who.log_dir);
        let _ = std::fs::remove_file(info_path(who, id));
    }
    let keep: Vec<Attempt> = all
        .iter()
        .filter(|a| plan.attach.as_ref() == Some(&a.id))
        .cloned()
        .collect();
    write_attempts(&path, &keep);
    let old_info = plan
        .attach
        .as_ref()
        .filter(|_| plan.command_changed)
        .and_then(|id| read_info(who, id));
    let changed = match differs.filter(|_| plan.attach.is_none()) {
        Some(c) => c,
        None => RunInfo::what_changed(old_info.as_ref(), &want.info),
    };
    let said = progress_text(&plan, suite, changed);
    if let (Some(run), Some(t)) = (who.run(), &said) {
        who.d.progress_report(run, |p, now| p.set_message(t, now));
    }
    // A batch has no step to report on: its note says why a run of it started again.
    if let (None, None, Some(batch), Some(t)) = (
        who.task,
        &plan.attach,
        crate::batch_home::batch_of(&who.id_prefix),
        &said,
    ) {
        who.d.landing.note_restart(&who.d.store, batch, t);
    }
    crate::takeover_cost::suite_runs(&who.d, discarded, u64::from(plan.attach.is_some()));
    Recovered {
        attach: plan.attach,
        had_any: true,
        old_cmd: old_info.map(|i| i.cmd),
    }
}

/// The part of a batch's pick that a run stopped by a restart had not finished, kept beside its
/// attempts so that a later restart finds the run of that part again.
#[derive(Clone)]
struct StoppedRest {
    tree: String,
    /// The selection of the whole pick ([`suite_sel`]).
    pick: String,
    /// The tests the runs whose groups were kept had left out.
    skips: Vec<String>,
    groups: Vec<String>,
}

impl StoppedRest {
    fn read(path: &Path) -> Option<StoppedRest> {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let list = |k: &str| -> Option<Vec<String>> {
            Some(
                v[k].as_array()?
                    .iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect(),
            )
        };
        Some(StoppedRest {
            tree: v["tree"].as_str()?.to_string(),
            pick: v["pick"].as_str()?.to_string(),
            skips: list("skips")?,
            groups: list("groups")?,
        })
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        let v = serde_json::json!({
            "tree": self.tree, "pick": self.pick, "skips": self.skips, "groups": self.groups,
        });
        std::fs::write(path, v.to_string())
    }
}

/// A suite of a batch's pick, narrowed to what a stopped run of it had not finished.
pub(crate) struct Unfinished {
    pub(crate) suite: Suite,
    /// For the batch note.
    pub(crate) note: String,
}

/// Has the run `id` stopped without a result: its host is gone and left no exit record?
fn run_stopped(hosts: &Path, log_dir: &Path, id: &str) -> bool {
    use mason_step_host::registry::{find_dir, status_of, HostState};
    match status_of(&find_dir(hosts, id)) {
        Ok(s) => s.state == HostState::Lost,
        Err(_) => !log_dir.join(format!("{id}.exit")).exists(),
    }
}

/// When a restart stopped the run of a batch's `picked` suite (`groups`) over the tree at `wt`,
/// the suite without the test groups that finished green in it, by the rule of a run cut off at
/// its limit (`cutrerun::rest_of_pick`): a group that was running runs whole. `quarantined`: what
/// a run may leave out now; a run that left out more is not used. `None`: run the pick as it is.
#[allow(clippy::too_many_arguments)]
pub(crate) fn unfinished_of_stopped(
    d: &Daemon,
    project: &str,
    log_dir: &Path,
    id_prefix: &str,
    wt: &Path,
    whole: &Suite,
    picked: &Suite,
    groups: &[String],
    quarantined: &[String],
) -> Option<Unfinished> {
    let tree = crate::hostedcheck::tree_key(wt);
    if tree.is_empty() {
        return None;
    }
    let name = &picked.name;
    let rest_path = log_dir.join(format!("{id_prefix}-u-{name}.rest"));
    let pick = suite_sel(picked, None);
    let covered = |skips: &[String]| skips.iter().all(|t| quarantined.contains(t));
    let saved = StoppedRest::read(&rest_path)
        .filter(|r| r.tree == tree && r.pick == pick && covered(&r.skips));
    let medians = d.store.target_medians(project, name).ok();
    let narrowed =
        |g: &[String]| super::narrow_for_cut_rest(whole, picked, g, &[], medians.as_ref()).ok();
    let (now, current) = match &saved {
        Some(r) => (r.groups.clone(), narrowed(&r.groups)?),
        None => (groups.to_vec(), picked.clone()),
    };
    let again = || {
        saved.as_ref().map(|_| Unfinished {
            suite: current.clone(),
            note: format!(
                "{name}: stopped by a restart earlier; running only what had not finished"
            ),
        })
    };
    let attempts_path = log_dir.join(format!("{id_prefix}-u-{name}.attempts"));
    let mut attempts = read_attempts(&attempts_path);
    let Some(at) = attempts.iter().rposition(|a| a.tree == tree) else {
        return again();
    };
    let id = attempts[at].id.clone();
    let hosts = d.cfg.hosts_dir();
    let second = mason_hostloss_id(&id);
    let last = if hosts.join(&second).exists() {
        &second
    } else {
        &id
    };
    let Some(info) = read_info_at(log_dir, &id)
        .filter(|i| i.sel == suite_sel(&current, None) && covered(&i.skips))
    else {
        return again();
    };
    if !run_stopped(&hosts, log_dir, last) {
        return again();
    }
    let log: String = [&id, &second]
        .iter()
        .filter_map(|i| crate::jobs::read_lossy(&log_dir.join(format!("{i}.log"))).ok())
        .collect::<Vec<_>>()
        .join("\n");
    let Some(rest) =
        crate::resume::units_at(wt).and_then(|u| crate::cutrerun::rest_of_pick(&u, &log, &now))
    else {
        return again();
    };
    let suite = narrowed(&rest.rest)?;
    let mut skips = saved.as_ref().map(|r| r.skips.clone()).unwrap_or_default();
    skips.extend(info.skips);
    skips.sort();
    skips.dedup();
    StoppedRest {
        tree,
        pick,
        skips,
        groups: rest.rest.clone(),
    }
    .write(&rest_path)
    .ok()?;
    // Its groups are kept, so it is not a run thrown away: it goes here, not in recovery.
    discard_host(&hosts, &id, log_dir);
    let _ = std::fs::remove_file(log_dir.join(format!("{id}.runinfo")));
    attempts.remove(at);
    write_attempts(&attempts_path, &attempts);
    Some(Unfinished {
        suite,
        note: format!("{name}: stopped by a restart; {}", rest.note()),
    })
}

/// The runs on record under `log_dir` for ids starting with `prefix` are given up because their
/// batch is assembled again: the takeover record says so for each.
pub(crate) fn discard_reassembled(d: &Daemon, log_dir: &Path, prefix: &str) {
    let mut discarded = vec![];
    for e in std::fs::read_dir(log_dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && name.ends_with(".attempts") {
            discarded.extend(
                read_attempts(&e.path())
                    .into_iter()
                    .map(|a| format!("{}: a batch assembled again", a.id)),
            );
        }
    }
    discarded.sort();
    if !discarded.is_empty() {
        crate::takeover_cost::suite_runs(d, discarded, 0);
    }
}

/// Forget the runs on record for `suite`, under both its first attempt's ids and any later
/// ones: their answer is used up, and the next run is made anew instead of reattaching.
pub(super) fn forget_attempts(who: &Who, suite: &str) {
    for tag in ["u", "r"] {
        let path = attempts_file(who, tag, suite);
        let mut ids: Vec<String> = read_attempts(&path).into_iter().map(|a| a.id).collect();
        ids.push(format!("{}-{tag}-{suite}", who.id_prefix));
        for id in ids {
            crate::remote::cancel_record(
                &who.d,
                &who.log_dir.join(format!("{id}.remote")),
                "superseded",
            );
            discard_host(&who.d.cfg.hosts_dir(), &id, &who.log_dir);
            let _ = std::fs::remove_file(info_path(who, &id));
        }
        let _ = std::fs::remove_file(path);
    }
    super::kept::forget(who, suite);
}

/// One run as the restart decision sees it (see [`restart_decision`]).
pub struct RestartRun<'a> {
    pub id: &'a str,
    pub tree: &'a str,
    pub cmd: &'a str,
    /// A hash of what the command selects, apart from the skip list.
    pub sel: &'a str,
    pub skips: &'a [&'a str],
}

/// What a restart does with the runs on record, given the run now wanted: the id to attach to
/// (or whose collected result is taken), the ids to cancel, whether a cancelled one was for
/// another tree, and whether the attached one ran another command. Only a run of the same tree
/// that was asked for the same selection and left out no test the current command runs is kept;
/// a failure on another tree is never carried over.
pub fn restart_decision(
    old: &[RestartRun<'_>],
    now: &RestartRun<'_>,
) -> (Option<String>, Vec<String>, bool, bool) {
    let info = |r: &RestartRun<'_>| RunInfo {
        cmd: r.cmd.to_string(),
        sel: r.sel.to_string(),
        skips: r.skips.iter().map(|s| s.to_string()).collect(),
    };
    let key = |r: &RestartRun<'_>| crate::hostedcheck::key_of(r.tree, r.cmd);
    let want = info(now);
    let all: Vec<(Attempt, RunInfo)> = old
        .iter()
        .map(|r| {
            (
                Attempt {
                    id: r.id.into(),
                    key: key(r),
                    tree: r.tree.into(),
                    cmd: cmd_hash(r.cmd),
                },
                info(r),
            )
        })
        .collect();
    let attempts: Vec<Attempt> = all.iter().map(|(a, _)| a.clone()).collect();
    let compat = |a: &Attempt| {
        all.iter()
            .find(|(x, _)| x.id == a.id)
            .is_some_and(|(_, i)| i.covers(&want))
    };
    let plan = plan_recovery(&attempts, &key(now), now.tree, &compat);
    (
        plan.attach,
        plan.cancel,
        plan.tree_changed,
        plan.command_changed,
    )
}

/// Record attempt `id` for the wanted run before it starts.
pub(super) fn note_attempt(who: &Who, tag: &str, suite: &str, id: &str, want: &Wanted) {
    let path = attempts_file(who, tag, suite);
    let mut all = read_attempts(&path);
    if all.iter().any(|a| a.id == id) {
        return;
    }
    all.push(Attempt {
        id: id.to_string(),
        key: want.key.clone(),
        tree: want.tree.clone(),
        cmd: cmd_hash(&want.info.cmd),
    });
    write_attempts(&path, &all);
    let _ = std::fs::write(info_path(who, id), want.info.to_json());
}

/// Run a suite command under a step host. If the host is lost before the command
/// finished, run it once more on a fresh host (`<id>-host1`) and judge that run; a
/// second loss in a row is an error naming both. A lost host is never a result.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_hosted(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
) -> Result<Ran, String> {
    run_hosted_resuming(
        d, project, id, cmd, cwd, limit, log_dir, check, run, watch, th, env, None, place, cover,
        None,
    )
}

/// [`run_hosted`]; with a `resume` template (`resume::template`), a lost host's finished cargo
/// test executables are kept and only the others run on the fresh host, the verdict reading
/// both (#621). A second loss in a row still fails the step.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_hosted_resuming(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    resume: Option<&str>,
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
    batch_round: Option<&str>,
) -> Result<Ran, String> {
    let env = with_memory_limit(env, place.map(|(_, s)| s).or(watch));
    let env = crate::testrun::named(env, id);
    let ran = run_hosted_resuming_unchecked(
        d,
        project,
        id,
        cmd,
        cwd,
        limit,
        log_dir,
        check,
        run,
        watch,
        th,
        env,
        resume,
        place,
        cover,
        batch_round,
    )?;
    // A result from another OS than the suite's own is no result about the suite: an error (so
    // a task's step is infra, a base run is "not run at the base"), never a green.
    if let Some(suite) = place.map(|(_, s)| s).or(watch) {
        if let Some(why) = platform_mismatch(suite, &ran) {
            tracing::warn!(run = %id, "{why}");
            return Err(why);
        }
    }
    Ok(ran)
}

/// `env` with the memory limit of `suite`, if it sets one, for the host that runs it, here or on
/// a node.
pub(crate) fn with_memory_limit(
    mut env: Vec<(String, String)>,
    suite: Option<&Suite>,
) -> Vec<(String, String)> {
    use mason_step_host::memory::LIMIT_ENV;
    if let Some(mb) = suite.and_then(|s| s.memory_limit_mb) {
        env.retain(|(k, _)| k != LIMIT_ENV);
        env.push((LIMIT_ENV.to_string(), mb.to_string()));
    }
    env
}

/// The OS family a runner label names: `windows-*`, `ubuntu-*` (and `linux`), `macos-*`.
pub(super) fn label_os(label: &str) -> Option<&'static str> {
    let l = label.trim().to_ascii_lowercase();
    if l.starts_with("windows") {
        Some("Windows")
    } else if l.starts_with("ubuntu") || l.starts_with("linux") {
        Some("Linux")
    } else if l.starts_with("macos") {
        Some("macOS")
    } else {
        None
    }
}

/// Does a run that reported `reported` (`OS` or `OS/ARCH`, as `RUNNER_OS`/`RUNNER_ARCH`) fit a
/// suite with `suite_runs_on`? A suite with no `runs_on`, a label of no known family, and a run
/// that reported nothing (an older artifact) match anything. A matrix list matches any of its
/// labels' OSes.
pub(super) fn platform_matches(suite_runs_on: Option<&str>, reported: Option<&str>) -> bool {
    let (Some(want), Some(got)) = (suite_runs_on, reported) else {
        return true;
    };
    let got = got.split('/').next().unwrap_or_default();
    let families: Vec<&str> = want
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')))
        .filter_map(label_os)
        .collect();
    families.is_empty() || families.iter().any(|f| f.eq_ignore_ascii_case(got))
}

/// Why `ran` is not a result about `suite`: it ran on another OS than the suite's `runs_on`.
pub(super) fn platform_mismatch(suite: &Suite, ran: &Ran) -> Option<String> {
    let reported = ran.step.as_ref().and_then(|s| s.platform.as_deref());
    let want = suite.runs_on.as_deref();
    if platform_matches(want, reported) {
        return None;
    }
    let want_os = want
        .map(|w| {
            w.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')))
                .filter_map(label_os)
                .collect::<Vec<_>>()
                .join(" or ")
        })
        .unwrap_or_default();
    Some(format!(
        "run of {} ran on {}, not {}: not used",
        suite.name,
        reported
            .unwrap_or_default()
            .split('/')
            .next()
            .unwrap_or_default(),
        want_os
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_hosted_resuming_unchecked(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    resume: Option<&str>,
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
    batch_round: Option<&str>,
) -> Result<Ran, String> {
    use crate::hostloss as hl;
    let covered = cover.covered;
    // A landing batch's GitHub run of this very tree that finished and was collected before a
    // restart is the result of the step, wherever placement would send it now (#2992).
    if batch_round.is_some() && !id.starts_with("debt") && !id.starts_with("ledger") {
        if let Some(f) = crate::remote::collected(log_dir, id, &run_key_for(cwd, cmd)) {
            if f.stop.is_none() && f.signal == 0 && !f.timed_out {
                let mut ran = remote_ran(f, watch);
                ran.ran_on = Some(format!(
                    "result kept from before the restart ({})",
                    ran.ran_on.as_deref().unwrap_or("ran on GitHub")
                ));
                tracing::info!(run = %id, "result kept from before the restart");
                return Ok(ran);
            }
        }
    }
    // Where the run goes (#697, #698). A task's test step asks (`place`), and so does its
    // base probe (#1608); a landing batch and a debt follow the global switch (#702). A remote run is returned as the same
    // `Ran`, so it is judged by the code below this call, not by it. A suite whose build runs
    // as its own step here has none when it goes remote: the build comes first in the command.
    // Held until this function returns, so for the whole local run.
    let mut fallback: Option<crate::sched::Lease> = None;
    // A run that was to go elsewhere and ends up here has had no build: a landing batch's
    // (#4153), or a task's, whose test step left the build to the remote command (#4873). One
    // already built in this checkout is not built again.
    let unbuilt: Option<String> = place
        .filter(|(task, _)| {
            !cover.base && (task.is_some() || crate::batch_home::batch_of(id).is_some())
        })
        .and_then(|(_, s)| s.build.clone())
        .filter(|b| b != cmd);
    // A node returns the same `Ran` GitHub does (`run_on_node`, the multi-machine plan).
    let batch = batch_of_run(id, place, cover);
    let observe = |decision: &crate::place::Place| {
        if let Some((round, suite)) = batch_round.zip(watch) {
            crate::batch_suite::placed(d, project, round, &suite.name, decision);
        }
        if let (Some(round), Some((_, suite))) = (&cover.rerun, place) {
            if batch.is_some() {
                crate::batch_suite::rerun_placed(&d.store, round, &suite.name, decision.text());
            }
        }
    };
    // A task's run keeps to the slot of this machine its lease holds for it.
    let kept = place
        .filter(|(t, _)| t.is_some() && cover.giver.as_ref().is_some_and(|g| g.holds_local_slot()))
        .and_then(|(t, suite)| {
            let task = t.map(|t| t.0);
            let p = crate::place::in_held_slot(&crate::place::facts_for(d, project, task, suite))?;
            crate::place::note(project, task, &suite.name, "suite", &p);
            Some(crate::remote::Executor::of_place(p))
        });
    let pinned = match &cover.pin {
        Some(pin) => Some(super::unrun::pinned_exec(d, project, place, pin)?),
        None => None,
    };
    let exec = match (pinned.or(kept), batch, place) {
        // A rerun sent back to the first run's host (#3849) goes there or nowhere; a task's run
        // that keeps its slot here stays.
        (Some(exec), ..) => exec,
        // A landing batch's suite goes to the host that binds it (#3876).
        (None, Some(b), Some((_, suite))) => {
            let red = cover
                .rerun
                .as_ref()
                .and_then(|_| crate::batch_suite::red_host(&d.store, b, &suite.name));
            crate::remote::executor_batch_suite(
                d,
                project,
                b,
                suite,
                red.as_ref(),
                &|| !matches!(check(), Stop::No),
                observe,
            )
        }
        _ => {
            crate::remote::executor_observed(d, project, crate::remote::Kind::Suite, place, observe)
        }
    };
    // Why a node cannot be sent the run at all (not a loss that a wait mends).
    let mut refused: Option<String> = None;
    // The node's unit of a queued GitHub run that moved there (#3739).
    let mut moved: Option<crate::remote::Reserved> = None;
    if exec.is_off_machine() {
        // The base's gate scripts travel in the snapshot (#2380).
        let env = crate::gates::remote_env(d, project, &env);
        let node_env = with_slot_key(&env, batch);
        let build = place.and_then(|(_, s)| s.build.as_deref());
        let ran = match &exec {
            crate::remote::Executor::GitHub { runs_on } => {
                // The suite runs on GitHub: a node unit its step holds is for no job there
                // (#2523), so it goes back before the run starts or attaches.
                if let Some(g) = &cover.giver {
                    let back = g.give_back_node_units();
                    if !back.is_empty() {
                        tracing::info!(run = %id, units = ?back, "the suite runs on GitHub: gave back the node unit its step held");
                    }
                }
                run_remote(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    runs_on,
                    covered,
                    cover.giver.clone(),
                    cover.runners,
                    cover.units_held(),
                    &mut moved,
                    place.map(|(_, s)| s),
                )?
            }
            crate::remote::Executor::Node { nid, .. } => {
                // A batch's runner units are not what a node run uses.
                cover.release_units();
                run_on_node(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &node_env,
                    nid,
                    &mut refused,
                    place,
                    cover.giver.clone().map(lent_grant),
                )?
            }
            crate::remote::Executor::Local => None,
        };
        if let Some(ran) = ran {
            return Ok(ran);
        }
        if let Some(pin) = &cover.pin {
            return Err(format!("{} did not take the run", pin.name));
        }
        // Not on GitHub after all: a batch's runner units go back before a node or this machine
        // takes the run.
        cover.release_units();
        // GitHub gave a run back that waited too long for a runner (a placement that may come back): a node with
        // room takes it before this machine does.
        if matches!(exec, crate::remote::Executor::GitHub { .. }) {
            if let Some((nid, unit)) =
                node_after_github(d, project, moved.take(), place.map(|(_, s)| s))
            {
                let build = place.and_then(|(_, s)| s.build.as_deref());
                if let Some(ran) = run_on_node(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &node_env,
                    &nid,
                    &mut refused,
                    place,
                    unit,
                )? {
                    return Ok(ran);
                }
            }
        }
        // A project that may not run this here (`remote` mode, fallback none) does not: GitHub,
        // then a node with room, then a wait. Nothing takes a local slot or starts a step host.
        // Under `[nodes] coordinator_only` that holds for every run, a suite or not.
        if place.is_some() || crate::place::coordinator_only(d) {
            let task = place.and_then(|(t, _)| t);
            let github = place.is_none_or(|(_, s)| s.github);
            if crate::hostedcheck::stays_off_for(d, project, task.map(|t| t.0), github) {
                let ran = off_machine_until_placed(
                    d,
                    project,
                    id,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    place,
                    cover,
                    &mut refused,
                    place.map(|(_, s)| s),
                )?;
                return Ok(ran);
            }
        }
        // `fallback = "local"` (or no node with room) sent it here. Its step holds runner pool units, not this
        // machine's slots (#761), so it takes what the definition's test step `uses` before it
        // starts, under the same limits and CPU and thermal holds as a local test step.
        if !mason_step_host::registry::find_dir(&d.cfg.hosts_dir(), id)
            .join("host.kv")
            .exists()
        {
            let mut uses = test_step_uses(d, project);
            if unbuilt.as_deref().is_some_and(|b| !built_here(cwd, b)) {
                uses.entry(mason_scheduler::COMPILE.to_string())
                    .or_insert(1);
            }
            let task = place.and_then(|(t, _)| t);
            let label = format!(
                "{} {id} (no GitHub runner, run here)",
                task.map_or_else(|| "suite".to_string(), |t| format!("#{}", t.0))
            );
            fallback = match (&cover.batch, covered) {
                // A landing batch's suite whose slots its lease does not hold takes them now,
                // ranked as the batch's own work (s943).
                (Some((owner, _)), false) => {
                    crate::remote::fallback_lease_for_batch(d, project, owner, &uses, &label)?
                }
                // `covered`: a landing batch holds this machine's slots for this very run, so
                // it does not ask again (s911, decision 0904).
                (_, true) => crate::remote::fallback_lease_unless_covered(
                    d, project, task, &uses, &label, true,
                )?,
                // The wait ends with the run: a step restarted or skipped while it queued here
                // asks for nothing any more.
                _ => match crate::remote::fallback_lease_until(
                    d,
                    project,
                    task,
                    &uses,
                    &label,
                    &|| check() != Stop::No,
                ) {
                    Ok(lease) => lease,
                    Err(e) => match check() {
                        Stop::No => return Err(e),
                        stop => return Ok(stopped_here(stop)),
                    },
                },
            };
        }
    } else if let (Some((owner, needs)), false) = (&cover.batch, covered) {
        cover.release_units();
        // Placed here, though the batch's lease holds nothing for this suite (it was bound for
        // GitHub when the batch took its slots, or the run is a baseline or a build that never
        // goes there): it takes its slots as the batch before it starts (s943).
        if !mason_step_host::registry::find_dir(&d.cfg.hosts_dir(), id)
            .join("host.kv")
            .exists()
        {
            fallback = crate::remote::batch_lease(
                d,
                project,
                owner,
                needs.clone(),
                &format!("{id} (batch, run here)"),
            )?;
        }
    }
    let _fallback = fallback;
    let hosts = d.cfg.hosts_dir();
    if let Some(build) =
        unbuilt.filter(|b| !hosts.join(id).join("host.kv").exists() && !built_here(cwd, b))
    {
        forget_other_builds(cwd);
        let from = now_ms();
        let held = Cover {
            covered: true,
            holds: cover.holds.clone(),
            ..Default::default()
        };
        let built = run_hosted(
            d,
            project,
            &format!("{id}-build{from}"),
            &build,
            cwd,
            limit,
            log_dir,
            check.clone(),
            run,
            None,
            th,
            with_memory_limit(env.clone(), place.map(|(_, s)| s)),
            None,
            &held,
        )?;
        if let (Some((Some(task), suite)), Some(run)) = (place, run) {
            let _ = d.store.put_step_phase(&mason_store::StepPhase {
                task: task.0,
                run: run.0,
                suite: suite.name.clone(),
                phase: "build".to_string(),
                start_ms: from,
                end_ms: now_ms(),
                granted: None,
                wanted: None,
            });
        }
        if let Some((round, suite)) = batch_round.zip(watch) {
            crate::batch_suite::hosted_segment(
                &d.store,
                round,
                &suite.name,
                "build",
                now_ms().saturating_sub(from),
                Some("ran on this Mac"),
                None,
            );
        }
        // The build's own result is the suite's: red with its output.
        if built.code != 0 || built.signal != 0 || built.timed_out || built.stop != Stop::No {
            return Ok(built);
        }
        note_built(cwd, &build);
    }
    let key = run_key_for(cwd, cmd);
    let again_id = hl::rerun_id(id);
    let mut first = None;
    let mut on = id.to_string();
    let mut cmd = cmd.to_string();
    let mut plan: Option<crate::resume::Plan> = None;
    // The finished part of the lost run, read from its log.
    let planned = |cmd: &mut String, plan: &mut Option<crate::resume::Plan>| {
        if let Some(t) = resume {
            *plan = crate::resume::plan_for(cwd, &log_dir.join(format!("{id}.log")));
            if let Some(p) = plan {
                *cmd = crate::resume::command(t, p);
            }
        }
    };
    // A progress file left by an earlier attempt says nothing about this one.
    if !hosts.join(id).join("host.kv").exists() && !hosts.join(&again_id).join("host.kv").exists() {
        if let Some(f) = watch.and_then(|w| w.progress.as_ref()) {
            remove_results(cwd, f);
        }
    }
    if hosts.join(&again_id).join("host.kv").exists() {
        first = mason_step_host::registry::lost_report(&hosts.join(id)).ok();
        on = again_id.clone();
        planned(&mut cmd, &mut plan);
    }
    loop {
        match run_hosted_once(
            d,
            &on,
            &cmd,
            cwd,
            limit,
            log_dir,
            check.clone(),
            run,
            watch,
            th,
            env.clone(),
            &key,
            &cover.holds,
        ) {
            Ok(mut r) => {
                if let Some(p) = plan.take() {
                    let (code, output) = crate::resume::combine(&p.reused, r.code, &r.output);
                    (r.code, r.output) = (code, output);
                    r.resumed = Some(p.note());
                }
                return Ok(r);
            }
            Err(HostedErr::Other(e)) => return Err(e),
            Err(HostedErr::Lost(rep)) if on == id => {
                hl::record(d, run, id, &rep, true);
                first = Some(*rep);
                on = again_id.clone();
                planned(&mut cmd, &mut plan);
            }
            Err(HostedErr::Lost(rep)) => {
                hl::record(d, run, id, &rep, false);
                return Err(match first {
                    Some(f) => hl::both(&f, &rep),
                    None => hl::lost_text(&rep),
                });
            }
        }
    }
}

/// A suite that came back from where it was sent, in a project that may not run it on this
/// machine: it is placed again until something takes it. Each round asks GitHub (when placement
/// says so), then a node with room; it waits with backoff when a paired node may yet take it, and
/// is an outage (`env_err`, charged to no task) when no place ever can or the node lacks the base.
/// It honours a skip and a daemon shutdown. It takes no local slot and starts no step host.
#[allow(clippy::too_many_arguments)]
pub(super) fn off_machine_until_placed(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
    refused: &mut Option<String>,
    suite: Option<&Suite>,
) -> Result<Ran, String> {
    use crate::remote as rm;
    let build = suite.and_then(|s| s.build.as_deref());
    let step = crate::node_exec::poll_interval();
    let batch = batch_of_run(id, place, cover);
    let node_env = with_slot_key(env, batch);
    let mut failed = 0u32;
    loop {
        if let Some(why) = refused.take() {
            return Err(rm::env_err(&why));
        }
        let exec = match (batch, place) {
            (Some(b), Some((_, suite))) => {
                let red = cover
                    .rerun
                    .as_ref()
                    .and_then(|_| crate::batch_suite::red_host(&d.store, b, &suite.name));
                rm::executor_batch_suite(
                    d,
                    project,
                    b,
                    suite,
                    red.as_ref(),
                    &|| !matches!(check(), Stop::No),
                    |_| {},
                )
            }
            _ => rm::executor_for(d, project, rm::Kind::Suite, place),
        };
        let mut moved = None;
        let mut ran = match &exec {
            rm::Executor::GitHub { runs_on } => run_remote(
                d,
                project,
                id,
                build,
                cmd,
                cwd,
                limit,
                log_dir,
                check,
                run,
                watch,
                env,
                runs_on,
                cover.covered,
                cover.giver.clone(),
                cover.runners,
                cover.units_held(),
                &mut moved,
                place.map(|(_, s)| s),
            )?,
            rm::Executor::Node { nid, .. } => run_on_node(
                d,
                project,
                id,
                build,
                cmd,
                cwd,
                limit,
                log_dir,
                check,
                run,
                watch,
                &node_env,
                nid,
                refused,
                place,
                cover.giver.clone().map(lent_grant),
            )?,
            rm::Executor::Local => None,
        };
        cover.release_units();
        if let (Some(r), rm::Executor::GitHub { .. }) = (&ran, &exec) {
            if let Some(sw) = suite.or(watch) {
                crate::placetimes::record_github(
                    d,
                    project,
                    crate::nodes::refusal_key(&sw.name, &sw.command),
                    crate::placetimes::is_whole(&sw.command, cmd, false),
                    r.ran_ms,
                    r.timed_out,
                    r.ran_on.as_deref().unwrap_or(""),
                    limit.as_millis() as u64,
                );
            }
        }
        if ran.is_none() && refused.is_none() {
            if let Some((nid, unit)) = node_after_github(d, project, moved.take(), suite) {
                ran = run_on_node(
                    d, project, id, build, cmd, cwd, limit, log_dir, check, run, watch, &node_env,
                    &nid, refused, place, unit,
                )?;
            }
        }
        if let Some(ran) = ran {
            return Ok(ran);
        }
        if let Some(why) = refused.take() {
            return Err(rm::env_err(&why));
        }
        let coordinator = crate::place::coordinator_only(d);
        // The step is waiting, and the restart guard must see it (#3189): a wait keyed by the
        // task, held for as long as this round lasts.
        let _given_back = (coordinator.then(|| place.and_then(|(t, _)| t)).flatten())
            .map(|t| give_back_wait(d, t.0, suite.or(watch).map_or("", |s| s.name.as_str())));
        if coordinator {
            // Nothing here is run on this Mac: it waits for a node or GitHub, and says so.
            if let Some(r) = run {
                let t = format!(
                    "waiting for a node or GitHub: {}",
                    crate::place::COORDINATES
                );
                d.progress_report(r, |p, now| p.set_message(&t, now));
            }
        } else if !matches!(exec, rm::Executor::Node { .. }) && !crate::nodes::may_take(d, project)
        {
            return Err(rm::env_err(
                "no GitHub runner or node could take the suite, and this project's mode does not \
                 run it on this Mac",
            ));
        }
        tracing::warn!(run = %id, "the suite was given back; waiting for a place (this project does not run suites here)");
        let rest = step * (1u32 << failed.min(6));
        failed += 1;
        let began = std::time::Instant::now();
        while began.elapsed() < rest {
            match check() {
                Stop::No => {}
                stop => return Ok(stopped_here(stop)),
            }
            if d.is_shutting_down() {
                return Err(rm::env_err("the daemon is stopping; run the suite again"));
            }
            std::thread::sleep(Duration::from_millis(200).min(rest));
        }
    }
}

/// A run ended by `stop` before anything of it ran.
fn stopped_here(stop: Stop) -> Ran {
    Ran {
        code: -1,
        signal: 9,
        output: String::new(),
        stop,
        timed_out: false,
        stalled: None,
        stacks: None,
        ran_ms: None,
        narrowed: false,
        resumed: None,
        step: None,
        ran_on: None,
        host: "local".into(),
    }
}

/// The wait a suite given back on a coordinator-only daemon records for its task, so the restart
/// guard counts the step as waiting "for a place: node or GitHub for <suite>" (#3189).
pub(crate) fn give_back_wait(d: &Daemon, task: u64, suite: &str) -> crate::remote_runs::WaitGuard {
    crate::remote_runs::waiting(d, task, "test_step", &format!("place:{suite}"))
}

/// What the definition's test step `uses`: the slots a run that falls back to this machine takes.
pub(super) fn test_step_uses(
    d: &Arc<Daemon>,
    project: &str,
) -> std::collections::BTreeMap<String, u32> {
    d.project_id_by_name(project)
        .map(|p| d.current_def(p))
        .and_then(|def| {
            def.steps
                .iter()
                .find(|s| s.kind == mason_definition::StepType::Test)
                .map(|s| s.uses.clone())
        })
        .unwrap_or_default()
}

/// Is a run with this `id` (and whether a task owns it) a landing batch's? A task's own run, a
/// debt payment and a ledger run are not.
pub(super) fn landing_batch(has_task: bool, id: &str) -> bool {
    !has_task && !id.starts_with("debt") && !id.starts_with("ledger")
}

/// The landing batch of a suite run `id` that its batch binds to a host (#3876): one no task
/// owns, placed by its suite, and not a run of the base.
fn batch_of_run(id: &str, place: Option<(Option<TaskId>, &Suite)>, cover: &Cover) -> Option<u64> {
    let (task, suite) = place?;
    (task.is_none() && !suite.base_run && !cover.base)
        .then(|| crate::batch_home::batch_of(id))
        .flatten()
}

/// `env` with the batch's slot key, so a node gives its suite the slot that built the batch.
fn with_slot_key(env: &[(String, String)], batch: Option<u64>) -> Vec<(String, String)> {
    let mut env = env.to_vec();
    if let Some(b) = batch {
        env.push(("MASON_SLOT_KEY".into(), crate::batch_home::slot_key(b)));
    }
    env
}

/// Where `ran` ran, to remember for the batch's reruns (#3876).
pub(super) fn host_of_run(d: &Daemon, ran: &Ran) -> crate::batch_suite::RedHost {
    use crate::batch_suite::RedHost;
    let platform = ran.step.as_ref().and_then(|s| s.platform.as_deref());
    let first = RedHost::of(ran.ran_on.as_deref(), platform, None);
    match crate::nodes::os_of_name(d, &first.name) {
        Some(os) if first.kind == crate::batch_suite::RedKind::Node => {
            RedHost::of(ran.ran_on.as_deref(), platform, Some(&os))
        }
        _ => first,
    }
}

/// A suite command run on GitHub Actions. `covered`: the caller holds this machine's slots for
/// the run, so a fallback's room check does not count them against it. `Ok(None)`: it could not
/// go remote and the project's `fallback` is `local`, so the caller runs it here. An outage or a missing runner is an `Err`
/// that [`crate::remote::environmental`] recognizes.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_remote(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    build: Option<&str>,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    runs_on: &str,
    covered: bool,
    giver: Option<crate::sched::Giver>,
    runners: Option<u32>,
    units_held: bool,
    moved: &mut Option<crate::remote::Reserved>,
    placed: Option<&Suite>,
) -> Result<Option<Ran>, String> {
    use crate::remote as rm;
    let task = run.and_then(|r| d.world().ok().and_then(|w| w.task_of_open_run(r)));
    // The slots a fallback takes when it is placed here: the same ones `run_one` asks for.
    let uses = test_step_uses(d, project);
    let Some(mut site) = rm::site_for_run(d, project, cwd, task.map(|t| t.0), &uses, covered)
    else {
        return Err(rm::env_err("the project has no [remote_runs] section"));
    };
    // A build or a rerun watches no suite: the one it was placed for still says what it needs.
    site = site.for_suite(placed.or(watch));
    // A task's step does not wait long for this suite's runner (decision 4756).
    if let (Some(_), Some(w)) = (
        task,
        placed
            .or(watch)
            .and_then(|s| s.no_runner_wait(site.pickup_timeout)),
    ) {
        site.pickup_timeout = w;
    }
    // A run no runner picks up moves to a node that has room for it (#2523).
    site.node_move = crate::nodes::queued_move(d, project, task.map(|t| t.0), watch);
    // A suite whose build runs as its own step here goes in `RunSpec.build`, which the runner
    // runs as a separate `sh -c` before the command: joined with `&&`, two leading `cd`s break.
    let mut spec = rm::with_site_env(
        rm::with_build(
            rm::named_for(
                rm::spec_for(project, id, watch, cmd, limit, env, runs_on, ""),
                placed,
            ),
            build,
        ),
        &site,
    );
    spec.tree_key = run_key_for(cwd, cmd);
    // The task's own reds go in `run.json`, not in the runner's environment.
    if let Some(at) = spec.env.iter().position(|(k, _)| k == rm::FIRST_TESTS_ENV) {
        let (_, v) = spec.env.remove(at);
        spec.first = v.lines().map(str::to_string).collect();
    }
    // The whole command of a suite that has shards is split across runners (#701); a narrowed
    // run, a run without the known-red tests and the like are not the whole suite and run on one.
    let sharded = watch.and_then(|s| Some((s, rm::shard_command(s, cmd)?)));
    if let Some((s, sc)) = sharded {
        // The broker may have granted fewer runner units than the suite has shards (a flexible
        // request, first in line for what was free): the run then splits that many ways, and a
        // single unit runs the whole command on one runner.
        spec = rm::split_for_grant(spec, s.shards, sc, runners, lists_partial(s), |n| {
            shard_lists(d, project, s, n)
        });
        // A landing batch's narrowed split is bounded: it starts as many shards at once as the
        // runner units its request was granted (the most it asked for was
        // `shard_width::width_now`), and the others follow as those finish (decision 2423).
        if s.narrowed && landing_batch(task.is_some(), id) && spec.shards > 1 {
            let held = match (units_held, &giver) {
                (true, Some(g)) => g
                    .held()
                    .get(mason_scheduler::GHA)
                    .copied()
                    .filter(|n| *n > 0),
                _ => None,
            };
            spec.width = held
                .unwrap_or_else(|| crate::shard_width::width_now(d, runs_on, spec.shards))
                .min(spec.shards);
        }
        // A run that waits for a bigger grant (this machine cannot run it) is split again as
        // this one was.
        let (d, project, suite, sc) = (d.clone(), project.to_string(), s.clone(), sc.to_string());
        site.resplit = Some(Arc::new(move |rs, n| {
            rm::split_for_grant(rs, suite.shards, &sc, Some(n), lists_partial(&suite), |n| {
                shard_lists(&d, &project, &suite, n)
            })
        }));
    }
    // The tests already green on this tree go to `run.json` as `skip` (decision 2864).
    rm::take_skip(&mut spec, "github");
    rm::take_leave(&mut spec);
    let stop = || match check() {
        Stop::No => None,
        Stop::Skipped => Some(rm::StopWhy::Skipped),
        Stop::Gone => Some(rm::StopWhy::Gone),
    };
    // The units the run holds, on record until it ends, for a daemon that restarts (#700).
    let (key, label) = match task {
        Some(t) => (format!("task {}", t.0), format!("#{}", t.0)),
        None => (id.to_string(), id.to_string()),
    };
    // A landing batch that gave its units back asks for them before it pushes anything.
    let units = rm::units_for(&spec.runs_on, spec.concurrent());
    let grant = if units_held {
        rm::Grant::borrowed(giver, units)
    } else if giver.is_none() {
        // No lease behind the run (a ledger re-run whose suite holds nothing at the start, say):
        // it asks the broker for its units before anything is pushed (#3116).
        let owner = task.or_else(|| {
            id.strip_prefix("ledger")
                .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|n| n.parse().ok())
                .map(mason_core::TaskId)
        });
        let ended = || !matches!(check(), Stop::No);
        rm::grant_for_push(
            d,
            project,
            owner,
            &units,
            &format!("{label} (GitHub run)"),
            rm::Grant::unplumbed("suite-run-no-lease"),
            &ended,
        )
        .map_err(|e| rm::env_err(&e))?
    } else {
        rm::Grant::borrowed_given_up(giver)
    };
    grant.note_hold(&rm::holds_dir(&d.cfg.hosts_dir()), &spec.id);
    // A task's own run: its step's row shows each poll and wait, and its suite count follows the
    // result (#2108).
    if let (Some(step), Some(w)) = (run, watch) {
        let (dd, name) = (d.clone(), w.name.clone());
        // Shards done of shards, and the tests of each shard whose job has finished, for the
        // step's count while the run is out. Display only: the verdict is the full parse below.
        let tracker = crate::shard_count::Tracker::new(w.plugin_parser.is_none().then_some(w));
        let gh = site.gh.clone();
        site.on_poll = Some(Arc::new(move |_id, _suite, jobs, every_ms| {
            let counts = tracker.poll(jobs, crate::shard_count::quota_allows(), |id| {
                gh.job_log_text(id, crate::shard_count::LOG_MAX)
            });
            crate::batch_progress::task_beat(
                &dd,
                step,
                &name,
                &rm::job_view(jobs),
                every_ms,
                Some(&counts),
            );
        }));
        let (dd, name) = (d.clone(), w.name.clone());
        site.on_phase = Some(Arc::new(move |t: &str| {
            crate::batch_progress::task_phase(&dd, step, &name, t);
        }));
    }
    // A wait to be granted runner units again is a capacity wait of the task, as a first
    // request's is: its activity, a wait event, and health's `capacity_wait_ms` (#3015).
    if let (Some(step), Some(t)) = (run, task) {
        let suite = watch.map(|w| w.name.as_str());
        let wait = std::sync::Mutex::new(crate::stepwait::Waiting::new(d, t, step, suite));
        site.on_wait = Some(Arc::new(move |text: Option<&str>| {
            let mut wait = wait.lock().unwrap_or_else(|e| e.into_inner());
            match text {
                Some(text) => wait.say(
                    format!("waiting for gha: {text}"),
                    Some(mason_scheduler::GHA.to_string()),
                ),
                None => wait.end(),
            }
        }));
    }
    let _hold = rm::HoldGuard::new(
        &d.cfg.hosts_dir(),
        &spec,
        &key,
        &label,
        spec.concurrent(),
        log_dir,
        match task {
            Some(_) => "test_step",
            None if id.starts_with("debt") || id.starts_with("ledger") => "debt",
            None => "batch",
        },
        task.map_or(0, |t| t.0),
    );
    Ok(
        match rm::run_or_fallback(&site, &spec, log_dir, &stop, &grant)? {
            None => {
                *moved = site.node_move.as_ref().and_then(rm::NodeMove::take);
                None
            }
            Some(rm::Outcome::Stopped(why)) => Some(Ran {
                code: -1,
                signal: 9,
                output: String::new(),
                stop: match why {
                    rm::StopWhy::Skipped => Stop::Skipped,
                    rm::StopWhy::Gone | rm::StopWhy::Detached => Stop::Gone,
                },
                timed_out: false,
                stalled: None,
                stacks: None,
                ran_ms: None,
                narrowed: false,
                resumed: None,
                step: None,
                ran_on: None,
                host: "local".into(),
            }),
            Some(rm::Outcome::Done(f)) => {
                let ran = remote_ran(f, watch);
                if let (Some(step), Some(s)) = (run, watch) {
                    if s.plugin_parser.is_none() {
                        if let Ok(r) = parse(s.parser, &ran.output, s) {
                            let n = r.executed() as u64;
                            d.progress_sub(step, &s.name, None, |x| {
                                x.unit.clone_from(&s.unit);
                                x.done = Figure::counted(n);
                                x.total = Figure::counted(n);
                            });
                        }
                    }
                }
                Some(ran)
            }
        },
    )
}

/// The grant of a lease the step keeps, for a run that may split on a node.
fn lent_grant(g: crate::sched::Giver) -> crate::remote::Grant {
    let held = g.held();
    crate::remote::Grant::borrowed(Some(g), held)
}

/// Where a run GitHub gave back goes: the node whose unit its move holds (#3739), which keeps
/// the unit for as long as the run is there, else the node with the most room.
fn node_after_github(
    d: &Arc<Daemon>,
    project: &str,
    moved: Option<crate::remote::Reserved>,
    suite: Option<&Suite>,
) -> Option<(String, Option<crate::remote::Grant>)> {
    match moved {
        Some(r) => Some((r.nid, Some(crate::remote::Grant::of(r.lease)))),
        None => crate::nodes::best_room(d, project, suite).map(|r| (r.nid, None)),
    }
}

/// A suite command run on a node: the same `Ran` a step host or a GitHub run gives, so the code
/// that judges a run never knows where it was. `Ok(None)`: no node had room (or the one chosen
/// went away), and the caller places it again: here, with the slots a local run holds, or, where
/// the project may not run it here, somewhere else. `refused` gets the reason when waiting for
/// a node would not help. The suite's build
/// comes first in the job, as its own process.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_on_node(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    build: Option<&str>,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    nid: &str,
    refused: &mut Option<String>,
    place: Option<(Option<TaskId>, &Suite)>,
    lent: Option<crate::remote::Grant>,
) -> Result<Option<Ran>, String> {
    use crate::remote as rm;
    let Some(base_ref) = rm::base_ref_of(d, project) else {
        *refused = Some("the project's base ref is unknown, so no node can be sent the run".into());
        return Ok(None);
    };
    let mut spec = rm::with_build(
        rm::named_for(
            rm::spec_for(project, id, watch, cmd, limit, env, "node", ""),
            place.map(|(_, s)| s),
        ),
        build,
    );
    // A node's run is not split by this daemon: the skip list is not for it (decision 2864).
    rm::take_skip(&mut spec, "node");
    rm::take_leave(&mut spec);
    let stop = || match check() {
        Stop::No => None,
        Stop::Skipped => Some(rm::StopWhy::Skipped),
        Stop::Gone => Some(rm::StopWhy::Gone),
    };
    // Live counts, for progress only: the verdict is the full parse at the end.
    let unit = watch.map_or("tests", |w| w.unit.as_str());
    let name = watch.map(|w| w.name.clone()).unwrap_or_default();
    let mut live = watch.and_then(|w| LiveCount::new(w.parser, w));
    // Which group of a multi-group batch command runs (display only, #2258).
    let mut groups = crate::batch_progress::GroupFeed::new(id, cmd);
    let mut lint = crate::batch_progress::LintFeed::new(id, cmd);
    // The build comes first in the job: its output counts the build (display only).
    let mut building = build
        .and(run)
        .zip(watch)
        .map(|(r, w)| crate::buildfeed::BuildFeed::of_suite(d, r, &w.name));
    let mut on_output = |off: u64, b: &[u8]| {
        // Output the node streams back is output: it restarts the quiet clock like a local
        // run's (a lint run's quiet build showed "no output for 5 min" with a fresh log).
        if let Some(run) = run {
            d.progress_observe(run, id, off, b);
        }
        if let Some(bf) = building.as_mut() {
            bf.feed(b);
        }
        if let Some(g) = groups.as_mut() {
            g.feed(b);
        }
        if let Some(l) = lint.as_mut() {
            l.feed(b);
        }
        if let (Some(run), Some(l)) = (run, live.as_mut()) {
            l.feed(b);
            suite_counts(d, run, &name, unit, l);
        }
    };
    // A task's test step of a suite with shards is split as its checks are: the shards the node
    // has no room for go to GitHub (#2429). The suite decides it, not the node.
    let outcome = match place.filter(|(t, _)| t.is_some()) {
        Some((task, suite)) => {
            let guard = check.clone();
            let cs = crate::hostedcheck::CheckSpec {
                id_prefix: id.to_string(),
                log_dir: log_dir.to_path_buf(),
                cmd: cmd.to_string(),
                build: build.map(str::to_string),
                cwd: cwd.to_path_buf(),
                env: env.to_vec(),
                limit,
                tree: crate::hostedcheck::tree_key(cwd),
                stop: Some(Arc::new(move || match guard() {
                    Stop::No => None,
                    _ => Some("the step's run ended".to_string()),
                })),
                holds: Default::default(),
                label: format!(
                    "{} {id}",
                    task.map_or_else(String::new, |t| format!("#{}", t.0))
                ),
                place: Some((task, Box::new(suite.clone()))),
                global: false,
                reuse_delivered: false,
            };
            // The step's own lease holds the node's unit: a split run gives it back while only
            // GitHub shards are out (#2596).
            let grant = lent;
            crate::hostedcheck::execute_on_node(
                d,
                &cs,
                project,
                &spec,
                nid,
                &base_ref,
                &stop,
                &mut on_output,
                grant.as_ref(),
            )
            .0
        }
        None => crate::node_exec::execute(
            d,
            Some(nid),
            &spec,
            cwd,
            &base_ref,
            log_dir,
            &stop,
            &mut on_output,
        ),
    };
    match outcome {
        Ok(rm::Outcome::Done(f)) => {
            let mut ran = remote_ran(f, watch);
            ran.host = nid.to_string();
            if let (Some(r), Some(w), true) = (run, watch, build.is_some() && ran.code == 0) {
                d.progress_build_done(r, &w.name);
            }
            Ok(Some(ran))
        }
        Ok(rm::Outcome::Stopped(why)) => Ok(Some(Ran {
            code: -1,
            signal: 9,
            output: String::new(),
            stop: match why {
                rm::StopWhy::Skipped => Stop::Skipped,
                rm::StopWhy::Gone | rm::StopWhy::Detached => Stop::Gone,
            },
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        })),
        Err(rm::Fail::Environmental(why)) => {
            tracing::warn!(run = %id, "{why}; not on this node");
            // A node without the run's base is no passing fault: a wait would not mend it (#1197).
            // A refused start request is as permanent: the same request would be refused again,
            // and GitHub would be dispatched to and cancelled in a loop.
            if crate::node_exec::is_base_failure(&why) || crate::node_exec::is_start_refusal(&why) {
                *refused = Some(why);
            }
            Ok(None)
        }
        Err(rm::Fail::Error(e)) => Err(e),
    }
}

/// A finished remote run as the `Ran` a step host would have given.
pub(super) fn remote_ran(mut f: crate::remote::Finished, suite: Option<&Suite>) -> Ran {
    // The shards' outputs are one output, judged by the suite's own parser; a shard that ran none
    // of its tests is red even when the merged count passes `min_tests`.
    if !f.parts.is_empty() {
        let count = |t: &str| match suite {
            Some(s) if s.plugin_parser.is_none() => {
                parse(s.parser, t, s).map_or(0, |r| r.executed())
            }
            // A parser this cannot call cannot say how many ran.
            _ => 1,
        };
        (f.code, f.signal, f.output) = crate::shards::merge_judged(&f.parts, &count);
        // The parts' outputs do not name the shards that never started: say them again.
        let missing = f.missing.clone();
        if f.timed_out {
            crate::node_split::mark_not_run(&mut f, &missing);
        }
    }
    // The outputs of the shards of a cut run that passed by themselves (#3848).
    let finished_output = if f.timed_out {
        f.parts
            .iter()
            .filter(|p| p.code == 0 && p.signal == 0)
            .map(|p| format!("{}\n", p.output))
            .collect()
    } else {
        String::new()
    };
    let step = StepFacts {
        has_result: !f.timed_out && f.parts.is_empty() && f.ran_ms.is_some(),
        phase: f.phase.clone(),
        run_s: f.run_s,
        total_s: f.ran_ms.map(|m| m / 1000),
        timeout_min: f.timeout_min,
        cut: f.timed_out,
        platform: f.platform.clone(),
        finished_output,
    };
    Ran {
        code: f.code,
        signal: f.signal,
        output: f.output,
        stop: Stop::No,
        timed_out: f.timed_out,
        stalled: None,
        stacks: None,
        ran_ms: f.ran_ms,
        narrowed: false,
        resumed: None,
        step: Some(step),
        ran_on: Some(f.ran_on),
        host: crate::placetimes::GITHUB.into(),
    }
}

pub(super) enum HostedErr {
    /// Boxed: the report is large.
    Lost(Box<mason_step_host::registry::LostReport>),
    Other(String),
}

/// Before a fresh host starts for `id` (its directory `dir` holds none), take away what an
/// earlier run under this id left in `log_dir`, such as one on GitHub: the new host is collected
/// from the log's length, which its shorter journal refuses. A host that exists keeps all of it.
fn clear_for_fresh_host(dir: &Path, id: &str, log_dir: &Path) -> Result<(), String> {
    if dir.join("host.kv").exists() {
        return Ok(());
    }
    for ext in ["log", "exit"] {
        crate::remote::remove_old(&log_dir.join(format!("{id}.{ext}")))?;
    }
    crate::remote::discard_collected(log_dir, id)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_hosted_once(
    d: &Arc<Daemon>,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    key: &str,
    holds: &std::collections::BTreeMap<String, u32>,
) -> Result<Ran, HostedErr> {
    let hosts = d.cfg.hosts_dir();
    let dir = hosts.join(id);
    // A host started for another tree or command is stopped, not attached to (#1074). One with
    // no key file was started before the key was written: it counts as another.
    if host_is_stale(&dir, key) {
        tracing::info!(%id, "not attaching to the host: it was started for another tree or command");
        discard_host(&hosts, id, log_dir);
    }
    // The project's sandbox (s3934); its proxy is held until the command ends.
    let project = crate::sandboxing::project_at(d, cwd);
    let egress = project.as_ref().map(|p| {
        let task = env
            .iter()
            .find(|(k, _)| k == "MASON_TASK")
            .and_then(|(_, v)| v.parse().ok());
        crate::sandboxing::command_egress(d, p, task, id, log_dir)
    });
    if !dir.join("host.kv").exists() {
        // The changed-exit-scripts runner is given the scripts the coverage map selects.
        let mut env = env;
        // The gate scripts the command names come from the base commit, not this tree (#2380).
        if !env.iter().any(|(k, _)| k == crate::gates::ENV) {
            if let Some(g) =
                crate::remote::project_of(d, cwd).and_then(|p| crate::gates::env_for(d, &p, cwd))
            {
                env.push(g);
            }
        }
        crate::exitcov::provide(cmd, cwd, id, &mut env);
        // The run budget is this suite's own limit, the one the watcher below kills at, not
        // the step's shortest (`step_env_pairs`): it replaces any value already in `env`.
        // Only the allow-list and the suite's declared `env:` needs reach the command (s2923).
        let mut env = crate::jobs::with_run_budget(
            crate::runenv::from_process(&env, &crate::runenv::needs_of_suites(watch)),
            limit,
        );
        let argv = crate::sandboxing::confine(
            d,
            project.as_ref(),
            cwd,
            vec!["sh".into(), "-c".into(), cmd.to_string()],
            &mut env,
            egress.as_ref(),
        )
        .map_err(HostedErr::Other)?;
        clear_for_fresh_host(&dir, id, log_dir).map_err(HostedErr::Other)?;
        let o = SpawnOptions {
            host_bin: d.cfg.host_bin.clone(),
            root: hosts.clone(),
            id: id.to_string(),
            cmd: argv,
            cwd: Some(cwd.to_path_buf()),
            env,
            clear_env: true,
            stdin: None,
            linger: Duration::from_secs(600),
            heartbeat: d.cfg.heartbeat,
            agent: false,
        };
        crate::taskcache::spawn_in_build_dir(d, project.as_ref(), cwd, &dir, || spawn_host(&o))
            .map_err(|e| HostedErr::Other(format!("cannot start `{cmd}`: {e}")))?;
        if !key.is_empty() {
            let _ = std::fs::write(host_key_file(&dir), key);
        }
        // The device the command is on stays locked for it across a restart (#2399). A batch's
        // run in a verification round records its slots too, so that a daemon which starts
        // while it runs counts them and the reopened batch takes them over. Other attempts'
        // units are their lease's, which this function is not given: they are not recorded.
        let batch = crate::hostholds::round_batch(id).filter(|_| !holds.is_empty());
        crate::hostholds::write(&crate::hostholds::HostHold {
            dir: dir.clone(),
            label: batch.map_or_else(|| id.to_string(), |b| format!("batch #{b}")),
            uses: batch.map_or_else(Default::default, |_| holds.clone()),
            devices: crate::hostholds::device_in_command(cmd)
                .into_iter()
                .collect(),
            run: run.map(|r| r.0),
            step: watch.map(|w| w.name.clone()),
            ..Default::default()
        });
    }
    let done = Arc::new(AtomicBool::new(false));
    let why = Arc::new(AtomicU8::new(0)); // 0 none, 1 timed out, 2 skipped, 3 gone
    {
        let (done, why, hdir) = (done.clone(), why.clone(), dir.clone());
        std::thread::spawn(move || {
            let mut end = Instant::now() + mason_step_host::registry::remaining_limit(limit, &hdir);
            let mut credited = mason_step_host::registry::paused_ms(&hdir);
            loop {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                // Minutes the shed held the suite stopped for heat are not charged to its limit.
                if Instant::now() >= end {
                    end += mason_step_host::registry::new_pause_credit(&hdir, &mut credited);
                }
                let stop = if Instant::now() >= end {
                    why.store(1, Ordering::SeqCst);
                    true
                } else {
                    match check() {
                        Stop::No => false,
                        Stop::Skipped => {
                            why.store(2, Ordering::SeqCst);
                            true
                        }
                        Stop::Gone => {
                            why.store(3, Ordering::SeqCst);
                            true
                        }
                    }
                };
                if stop {
                    mason_step_host::client::stop_or_reap(&hdir, 1000, "daemon");
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    let _ = std::fs::create_dir_all(log_dir);
    let log = log_dir.join(format!("{id}.log"));
    // The step's generic progress: lines and bytes of this suite's output as it arrives.
    let exit = log_dir.join(format!("{id}.exit"));
    // Before anything reads the log: one an earlier run left under this id is not this host's.
    crate::jobs::drop_foreign_log(&dir, &log, &exit);
    // Silence, judged on the whole tree: continue what is stopped, kill what is stuck.
    let stall = crate::watch::Watch::start(d, id, log.clone(), th, {
        let d = d.clone();
        let (name, id) = (
            watch.map(|w| w.name.clone()).unwrap_or_default(),
            id.to_string(),
        );
        move |text| {
            if let Some(run) = run {
                let text = format!("{}: {text}", if name.is_empty() { &id } else { &name });
                d.progress_report(run, |p, now| p.set_message(&text, now));
            }
        }
    });
    let rec = match run {
        Some(run) => {
            if watch.is_some_and(|w| w.pty) {
                d.progress_terminal(run, id);
            }
            d.progress_catch_up(run, id, &log);
            // Live test counts, for progress only: the verdict is the full parse at the end.
            // After a restart the log is read again from its start, so the counts are exact.
            let mut live = watch.and_then(|w| LiveCount::new(w.parser, w));
            // Which group of a multi-group batch command runs (display only, #2258).
            let mut groups = crate::batch_progress::GroupFeed::new(id, cmd);
            let mut lint = crate::batch_progress::LintFeed::new(id, cmd);
            let unit = watch.map_or("tests", |w| w.unit.as_str());
            let name = watch.map(|w| w.name.clone()).unwrap_or_default();
            // A suite's build run: its output counts units compiled (display only).
            let mut building = crate::buildfeed::building_now()
                .map(|suite| crate::buildfeed::BuildFeed::of_suite(d, run, &suite));
            if let Ok(old) = std::fs::read(&log) {
                if let Some(bf) = building.as_mut() {
                    bf.feed(&old);
                }
                if let Some(g) = groups.as_mut() {
                    g.feed(&old);
                }
                if let Some(l) = lint.as_mut() {
                    l.feed(&old);
                }
                if let Some(l) = live.as_mut() {
                    l.feed(&old);
                    suite_counts(d, run, &name, unit, l);
                }
            }
            let _tail = watch.and_then(|w| w.progress.as_ref()).map(|f| {
                let (d, name, unit) = (d.clone(), name.clone(), unit.to_owned());
                FileTail::start(cwd.join(f), move |r| {
                    suite_report(&d, run, &name, &unit, &r)
                })
            });
            let observe = &mut |off, b: &[u8]| {
                d.progress_observe(run, id, off, b);
                if let Some(bf) = building.as_mut() {
                    bf.feed(b);
                }
                if let Some(g) = groups.as_mut() {
                    g.feed(b);
                }
                if let Some(x) = lint.as_mut() {
                    x.feed(b);
                }
                if let Some(l) = live.as_mut() {
                    l.feed(b);
                    suite_counts(d, run, &name, unit, l);
                }
            };
            collect_to_file_until(&dir, &log, &exit, observe, Some(&|| d.is_shutting_down()))
        }
        None => collect_to_file_until(
            &dir,
            &log,
            &exit,
            &mut |_, _| {},
            Some(&|| d.is_shutting_down()),
        ),
    };
    if d.is_shutting_down() {
        d.crash.detach_point(id);
    }
    done.store(true, Ordering::SeqCst);
    let rec = match rec {
        Ok(r) => r,
        Err(ClientError::HostLost { .. }) => {
            // The report first: it says whether the child outlived its host.
            let rep = mason_step_host::registry::lost_report(&dir);
            crate::jobs::reap_lost(&dir);
            return Err(match rep {
                Ok(rep) => HostedErr::Lost(Box::new(rep)),
                Err(_) => HostedErr::Other("the command was lost (its host died)".into()),
            });
        }
        Err(e) => {
            return Err(HostedErr::Other(format!(
                "cannot collect the command's result: {e}"
            )))
        }
    };
    // Its own exit status says nothing: it was stopped for its memory. A stop by the owner or
    // for another reason, noted at the same time, stands.
    if why.load(Ordering::SeqCst) < 2 {
        if let Some(stop) = mason_step_host::memory::Stop::of_step(&dir) {
            return Err(HostedErr::Other(stop.text()));
        }
    }
    Ok(Ran {
        code: rec.code,
        signal: rec.signal,
        output: match crate::jobs::read_lossy(&log) {
            Ok(o) => o,
            // A run that wrote nothing has no log; one that cannot be read says nothing about
            // the change and is not judged as empty output (#2927).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(HostedErr::Other(format!(
                    "cannot read the command's log {}: {e}",
                    log.display()
                )))
            }
        },
        stop: match why.load(Ordering::SeqCst) {
            2 => Stop::Skipped,
            3 => Stop::Gone,
            _ => Stop::No,
        },
        // The timer may fire for a run that ended on its own before its limit: a restarted
        // daemon re-attaching to a finished host counts the limit from the host's start (s355).
        timed_out: why.load(Ordering::SeqCst) == 1
            && mason_step_host::registry::ran_past(limit, &dir),
        stalled: stall.as_ref().and_then(|w| w.stalled()),
        stacks: stall.as_ref().and_then(|w| w.stacks()),
        ran_ms: match (
            mason_step_host::registry::HostInfo::read(&dir),
            mason_step_host::registry::ExitRecord::read(&dir),
        ) {
            (Ok(h), Ok(e)) => Some(e.ended_ms.saturating_sub(h.started_ms)),
            _ => None,
        },
        narrowed: false,
        resumed: None,
        step: None,
        ran_on: None,
        host: "local".into(),
    })
}

/// An expected or minimum total the live count has passed is raised to the count, so the step
/// never reads "N of M" with N > M. A reported total stays as reported.
pub(super) fn raise_total(s: &mut SubProgress) {
    if matches!(s.total.source, Source::Expected | Source::Minimum) && s.done.value > s.total.value
    {
        s.total.value = s.done.value;
    }
}

/// A suite's live count, as its sub-count: passed out of what is expected, with the
/// failed and skipped in the message. A count the suite itself reports is kept.
pub(super) fn suite_counts(d: &Arc<Daemon>, run: StepRunId, name: &str, unit: &str, l: &LiveCount) {
    let c = l.counts();
    d.progress_sub(run, name, None, |s| {
        if s.done.source != Source::Reported {
            s.unit = unit.into();
            s.done = Figure::counted(c.passed);
        }
        raise_total(s);
    });
    let note = format!("{name}: {} failed, {} skipped", c.failed, c.skipped);
    d.progress_report(run, |p, now| {
        if c.failed + c.skipped == 0 {
            return Change::None;
        }
        p.set_message(&note, now)
    });
}

/// A line of a suite's own progress file.
pub(super) fn suite_report(d: &Arc<Daemon>, run: StepRunId, name: &str, unit: &str, r: &Report) {
    let msg = r.message.as_ref().map(|m| format!("{name}: {m}"));
    d.progress_sub(run, name, msg, |s| {
        if let Some(u) = &r.unit {
            s.unit = u.clone();
        } else if s.unit.is_empty() {
            s.unit = unit.into();
        }
        if let Some(n) = r.done {
            s.done = Figure::reported(n);
        }
        if let Some(n) = r.total {
            s.total = Figure::reported(n);
        }
    });
}

/// What `run_suite` tells of `suite`'s environment wait: a wait of that suite alone, ended when
/// the suite runs again or is left.
fn environment_wait(c: &Ctx, suite: &str) -> impl FnMut(Option<String>) {
    let mut wait = crate::stepwait::Waiting::new(&c.d, c.task, c.run, Some(suite));
    move |why| match why {
        Some(w) => {
            if !wait.is_open() {
                wait.say(w, Some("environment".into()));
            }
        }
        None => wait.end(),
    }
}

/// The expected total of a suite: the last base-level run's count (never a task's own), else the
/// declared minimum, else none.
pub(super) fn expected_total(d: &Arc<Daemon>, project: &str, suite: &Suite, base: &str) -> Figure {
    match d.store.suite_size(project, &suite.name, base) {
        Ok(Some(n)) if n > 0 => Figure::expected(n as u64),
        _ if suite.min_tests > 0 => Figure::minimum(suite.min_tests as u64),
        _ => Figure::default(),
    }
}

/// A narrowed (or not-run) suite does not run the whole suite, so the whole suite's expected
/// size is no denominator for it: the line reads "N tests" until a run reports its own total.
pub(super) fn forget_whole_total(s: &mut SubProgress) {
    if s.total.source != Source::Reported {
        s.total = Figure::default();
    }
}

/// Set on the cargo suite's run when an exit-scripts suite runs beside it (#1281): the run then
/// also runs the cargo-test lines of the selected `# mason: cargo-only` scripts
/// (scripts/cargo-only.sh) and prints `test cargo-only/sNNN ... ok` for each that passed.
pub(crate) const CARGO_ONLY_EXTRAS_ENV: &str = "MASON_CARGO_ONLY_EXTRAS";

/// Read by scripts/run-changed-exit-scripts.sh: the scripts (`s477 s12`) whose cargo-test lines
/// passed in the cargo suite's run. A marked script in the list reports PASS without running.
pub(crate) const CARGO_ONLY_PASSED_ENV: &str = "MASON_CARGO_ONLY_PASSED";

/// `cmd`, the cargo suite's run, followed by the cargo-only scripts' cargo tests (#1281). The status
/// is the first red of the two. Done to the final command, after any narrowing: a narrowed run's
/// filters go to the end of the template, so the addition cannot live in the template. The helper
/// is optional: a project without scripts/cargo-only.sh gets nothing added to its status.
///
/// For a run whose exit scripts are named (`only`, space-separated paths) the helper reads them as
/// the runner reads `MASON_EXIT_ONLY`, so the cargo tests it adds are those of the scripts that run
/// (a develop check's own, decision 1709, and a test step's, decision 1762). Set for the helper
/// alone, not for the cargo run, whose tests drive the runner themselves.
pub(crate) fn with_cargo_only_for(cmd: &str, only: Option<&str>) -> String {
    let only = only.map_or(String::new(), |o| {
        format!("MASON_EXIT_ONLY='{}' ", o.replace('\'', "'\\''"))
    });
    // The run's stdout is copied to a file for cargo-only.sh, which answers a line from the tests
    // that passed in this run (#1584); the status is kept through a file, as a pipe loses it. A
    // run that ends without writing it counts as red.
    let args = CARGO_ONLY_CARGO_ARGS.replace('"', "\\\"");
    format!(
        "mason_wrap_log=$(mktemp); mason_wrap_rc=$(mktemp); echo 1 > \"$mason_wrap_rc\"; \
         {{ {{ {cmd}\n}}; echo $? > \"$mason_wrap_rc\"; }} | tee \"$mason_wrap_log\"; \
         mason_wrap_co=$(cat \"$mason_wrap_rc\"); \
         if [ -f \"${{MASON_GATES:-.}}/scripts/cargo-only.sh\" ]; then \
         {only}MASON_CARGO_ONLY_RUN_LOG=\"$mason_wrap_log\" MASON_CARGO_ONLY_CARGO_ARGS=\"{args}\" \
         bash \"${{MASON_GATES:-.}}/scripts/cargo-only.sh\" run || mason_wrap_co=$?; fi; \
         rm -f \"$mason_wrap_log\" \"$mason_wrap_rc\"; exit $mason_wrap_co"
    )
}

/// The runner `--config` the cargo suite's command carries (.mason/mason.toml), given to the
/// cargo-only lines so their cargo calls share its build (#1584).
pub(super) const CARGO_ONLY_CARGO_ARGS: &str =
    r#"--config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]'"#;

/// The name a cargo-only script's result has in the cargo suite's output.
pub(super) const CARGO_ONLY_PREFIX: &str = "cargo-only/";

/// What the exit runner adds to a script's PASS when the cargo run answered for it.
pub(crate) const FROM_CARGO_SUFFIX: &str = "(from cargo-workspace)";

/// Read by scripts/run-changed-exit-scripts.sh: the cargo suite runs at the same time (#1582), so
/// the passed list does not exist yet. Each marked script prints a deferred PASS and does not run;
/// [`settle_deferred`] rewrites that line when the cargo run ends.
pub(crate) const CARGO_ONLY_DEFER_ENV: &str = "MASON_CARGO_ONLY_DEFER";

/// What the exit runner prints after a deferred script's id.
pub(crate) const DEFERRED_SUFFIX: &str = "(deferred to cargo-workspace)";

/// Run `main` on this thread and `other` on a second one, both started before either is waited
/// for (#1582). When `main`'s result ends the round (`ends`), `stop` is raised so that `other`
/// stops waiting or running. Both results are returned.
pub(super) fn run_beside<A, B: Send>(
    stop: &std::sync::atomic::AtomicBool,
    main: impl FnOnce() -> A,
    ends: impl Fn(&A) -> bool,
    other: impl FnOnce() -> B + Send,
) -> (A, B) {
    std::thread::scope(|sc| {
        let h = sc.spawn(other);
        let a = main();
        if ends(&a) {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let b = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        (a, b)
    })
}

/// Give the step's lease back while the step goes on. Unlike `release_lease` the suites stay on
/// the live list, so the runs beside still count as this step's work.
fn give_back_slot(c: &Ctx) {
    let lease = c.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
    if lease.is_some() {
        drop(lease);
        c.d.admit();
    }
}

/// A device for a gate that runs a suite outside its own attempt loop.
/// `Err` when the suite needs a device and none is free: the gate is skipped,
/// not failed.
pub(super) fn lease_dev(who: &Who, def: &Definition, suite: &Suite) -> Result<Option<Dev>, ()> {
    let Some((kind, filter)) = def.testing.environment(&suite.env).and_then(|e| {
        crate::targets::kind_of_env(e).map(|k| (k, crate::targets::filter_of_env(e)))
    }) else {
        return Ok(None);
    };
    let label = format!("#{} {}", who.task.map_or(0, |t| t.0 .0), suite.name);
    match who.d.targets.lease(kind, &filter, &label) {
        Some(l) => Ok(Some(Dev {
            id: l.id.clone(),
            _lease: l,
        })),
        None => Err(()),
    }
}

pub(super) fn dev_id(dev: Option<&Dev>) -> Option<&str> {
    dev.map(|x| x.id.as_str())
}

pub(super) fn env_down(who: &Who, def: &Definition, suite: &Suite, cwd: &Path, dev: Option<&Dev>) {
    if let Some(e) = def.testing.environment(&suite.env) {
        if let Some(name) = &e.plugin {
            if let Some(p) = who.project_cfg() {
                let _ = crate::plugins::environment_call(&p, name, "teardown", &env_config(e, cwd));
            }
        }
        for p in lifecycle::down(e) {
            let _ = run_shell(
                &lifecycle::with_device(&p.command, dev_id(dev)),
                cwd,
                Duration::from_secs(300),
            );
        }
        // The provider lets the device go last, and only what it started.
        if let Some(dev) = dev {
            let _ = who.d.targets.provider().teardown(&dev.id);
        }
    }
}

/// What an environment plugin is told about the environment.
pub(super) fn env_config(e: &mason_testing::Environment, cwd: &Path) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "cwd": cwd.to_string_lossy(),
        "setup": e.setup,
        "health": e.health,
        "teardown": e.teardown,
        "uses": e.uses,
    })
}

/// `environment:<name>` plugin: setup, then health until it says ok or `health_timeout` is spent.
pub(super) fn env_up_plugin(
    who: &Who,
    e: &mason_testing::Environment,
    name: &str,
    cwd: &Path,
) -> Result<(), String> {
    let p = who
        .project_cfg()
        .ok_or_else(|| format!("environment `{}`: no project to find `{name}` in", e.name))?;
    let cfg = env_config(e, cwd);
    crate::plugins::environment_call(&p, name, "setup", &cfg)
        .map_err(|x| format!("environment `{}` failed at setup: {x}", e.name))?;
    let end = Instant::now() + e.health_timeout;
    loop {
        match crate::plugins::environment_call(&p, name, "health", &cfg) {
            Ok(()) => return Ok(()),
            Err(x) if Instant::now() >= end => {
                return Err(format!(
                    "environment `{}` was not healthy after {}s: {x}",
                    e.name,
                    e.health_timeout.as_secs()
                ))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// Bring the environment up and wait for it to be healthy. `Err` names what
/// failed: the environment's fault.
pub(super) fn env_up(
    who: &Who,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    dev: Option<&Dev>,
) -> Result<(), String> {
    let Some(e) = def.testing.environment(&suite.env) else {
        return Ok(());
    };
    let provider = who.d.targets.provider();
    if let Some(name) = &e.plugin {
        return env_up_plugin(who, e, name, cwd);
    }
    if let Some(dev) = dev {
        provider.prepare(&dev.id).map_err(|x| {
            format!(
                "environment `{}`: device {} could not be readied: {x}",
                e.name, dev.id
            )
        })?;
    }
    for p in lifecycle::up(e) {
        let (ok, out) = run_shell(
            &lifecycle::with_device(&p.command, dev_id(dev)),
            cwd,
            Duration::from_secs(600),
        );
        if !ok {
            return Err(format!(
                "environment `{}` failed at {}: {}",
                e.name,
                p.name,
                tail(&out, 6).trim()
            ));
        }
    }
    let end = Instant::now() + e.health_timeout;
    if let Some(dev) = dev {
        loop {
            match provider.health(&dev.id) {
                Ok(()) => break,
                Err(x) if Instant::now() >= end => {
                    return Err(format!(
                        "environment `{}`: device {} was not healthy after {}s: {x}",
                        e.name,
                        dev.id,
                        e.health_timeout.as_secs()
                    ))
                }
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }
    if let Some(h) = lifecycle::health(e) {
        loop {
            let (ok, out) = run_shell(
                &lifecycle::with_device(&h.command, dev_id(dev)),
                cwd,
                Duration::from_secs(30),
            );
            if ok {
                break;
            }
            if Instant::now() >= end {
                return Err(format!(
                    "environment `{}` was not healthy after {}s: {}",
                    e.name,
                    e.health_timeout.as_secs(),
                    tail(&out, 4).trim()
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    Ok(())
}

/// The one failure a run at the base reports when the base does not build.
pub(super) const BUILD_CASE: &str = "<build>";

/// What a run at the base found: each failure with its error, every name seen, tests run.
/// Then whether the run ended by itself with exit code 0 (not cut off, not signalled), where it
/// ran, when not on this Mac (`ran on ...`), and last its output.
pub(super) type BaseRun = (
    Vec<(String, String)>,
    Vec<String>,
    usize,
    bool,
    Option<String>,
    String,
);

/// Run `cmd` in a checkout of `base`: what failed, every name seen, how many tests ran, whether
/// it ended with exit code 0, and its output.
/// `None` if the checkout, the run or its time limit did not give a result (a signal, a
/// timeout). `tag` names the run's job id: `b` for the whole suite, `t` for a targeted one.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_on_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    cmd: &str,
    tag: &str,
) -> Option<BaseRun> {
    let wt = who.log_dir.join(format!(
        "base-{}{}",
        suite.name,
        if tag == "b" { "" } else { "-t" }
    ));
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
        git::run(
            c_repo,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
        )
        .ok()?;
    }
    if let Err(e) = crate::jobs::setup_own_checkout(def, &wt) {
        tracing::warn!("baseline of {} at {base}: {e}", suite.name);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
        return None;
    }
    // Off this Mac the build is the first part of the run itself.
    // A pinned run goes to its host, wherever placement would send it (#4311).
    let build = suite.build.as_deref().filter(|_| match &who.cover.pin {
        Some(pin) => pin.kind == crate::batch_suite::RedKind::Mac,
        None => !crate::remote::executor_for(
            &who.d,
            &who.project,
            crate::remote::Kind::Suite,
            base_run_place(who, suite),
        )
        .is_off_machine(),
    });
    let outcome = (|| {
        if let Some(build) = build {
            let label = format!("{} base build of {}", who.id_prefix, suite.name);
            let slot = compile_slot(who, None, &label).ok()?;
            let mut builder = who.clone();
            builder.cover = Cover {
                covered: true,
                ..Default::default()
            };
            let from = now_ms();
            let built = run_build(&builder, suite, build, from as usize, &wt);
            note_phase(who, &suite.name, "build", from, now_ms(), None);
            drop(slot);
            match built {
                Built::Ok => {}
                // Stopped, or no network: nothing is said of the base.
                Built::Gone | Built::Network { .. } => return None,
                Built::Red(output) => {
                    let text = base_red::output_of(&output);
                    let error = basered::first_error(text);
                    let text = text.to_string();
                    return Some((
                        vec![(BUILD_CASE.to_string(), error)],
                        vec![BUILD_CASE.to_string()],
                        1,
                        false,
                        None,
                        text,
                    ));
                }
            }
        }
        env_up(who, def, suite, &wt, dev).ok()?;
        if let Some(f) = &suite.results_file {
            remove_results(&wt, f);
        }
        let id = format!("{}-{tag}-{}", who.id_prefix, suite.name);
        let ran = run_hosted(
            &who.d,
            &who.project,
            &id,
            &crate::jobs::pty_wrap(suite.pty, &lifecycle::with_device(cmd, dev_id(dev))),
            &wt,
            suite.timeout.unwrap_or(Duration::from_secs(1800)),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            base_run_place(who, suite),
            &Cover {
                base: true,
                ..who.cover.clone()
            },
        )
        .ok()?;
        if ran.stop != Stop::No {
            return None;
        }
        // A run that was cut off (stalled, timed out, runner limit) or has no results file
        // reached an unknown part of the suite: no answer, never cached as develop's truth.
        if !base_run_usable(suite, &ran, &wt) {
            return None;
        }
        let j = judge_ran_with(suite, &ran, &wt, who.plugin_parser(suite).as_deref());
        // A base run that could not reach the network says nothing about the base.
        if network_failed_run(&ran, &j.output).is_some() {
            who.d.net.note(now_ms(), who.task.map_or(0, |t| t.0 .0));
            return None;
        }
        // Tests that starved for a test world say nothing about the base either.
        if !j.results.starved.is_empty() {
            return None;
        }
        // A named run whose crash boundary was skipped by the sample proved nothing (#3283).
        if tag != "b" && skipped_crash_boundary(&j.output) {
            return None;
        }
        let failed = j.results.failed_names();
        Some((
            failure_errors(&j.results, &j.output, &failed),
            j.results.names(),
            j.results.executed(),
            ran_clean(&ran),
            ran.ran_on.clone(),
            j.output,
        ))
    })();
    env_down(who, def, suite, &wt, dev);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
    }
    outcome
}

pub(super) fn rerun_failing(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    failures: &[String],
    attempt: u32,
    dev: Option<&Dev>,
    passed: &mut Vec<String>,
) -> Rerun {
    let by_script = is_exit_runner(suite) && exit_rerun_command(suite, failures).is_some();
    // A task step's script verdicts outlive a restart (#4146).
    let keeps = by_script && who.task.is_some();
    // Which of this step's reruns of the suite this is, and whether an earlier one of this
    // process already looked for what an earlier process started: a later one (after a retry)
    // is a new run.
    let name = format!("{}-{}", who.id_prefix, suite.name);
    let (pass, looked) = {
        let mut m = who.d.reruns.lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(name.clone()).or_default();
        let now = *e;
        e.0 += 1;
        now
    };
    // A rerun's command is made of the named failures: a run of another command is not taken over.
    let want_for = |names: &[String]| {
        let cmd = crate::jobs::pty_wrap(
            suite.pty,
            &lifecycle::with_device(&rerun_command(suite, names, false), dev_id(dev)),
        );
        let mut ids: Vec<&str> = names
            .iter()
            .map(|n| if by_script { exit_id(n) } else { n.as_str() })
            .collect();
        ids.sort_unstable();
        let mut want = Wanted::new(
            cwd,
            RunInfo {
                cmd,
                sel: ids.join(" "),
                ..Default::default()
            },
            false,
        );
        // The same command in a later pass is a run of its own.
        if keeps && pass > 0 && !want.key.is_empty() {
            want.key = format!("{}#{pass}", want.key);
        }
        want
    };
    let mut want = want_for(failures);
    let tree = want.tree.clone();
    let left_now = || {
        if keeps {
            let kept = super::kept::read(who, &suite.name);
            rerun_left(&kept, pass, &tree, cwd, failures)
        } else {
            (vec![], failures.to_vec())
        }
    };
    let answer = |still: Vec<String>| {
        if !by_script {
            return Rerun::Ran(still);
        }
        // The rerun's lines may be worded differently (`over 900 s` against `over 412 s`): a
        // script is still red when its id is.
        let still_ids: Vec<&str> = still.iter().map(|t| exit_id(t)).collect();
        Rerun::Ran(
            failures
                .iter()
                .filter(|f| still_ids.contains(&exit_id(f)))
                .map(|f| match first_result_counts(suite) {
                    true => real_name(f, &still),
                    false => f.clone(),
                })
                .collect(),
        )
    };
    let (mut red, mut left) = left_now();
    if left.is_empty() && !failures.is_empty() {
        tracing::info!(run = %name, pass, "every script of this rerun already has a verdict");
        return answer(red);
    }
    if left.len() < failures.len() {
        want = want_for(&left);
    }
    let rec = if looked {
        Recovered {
            attach: None,
            had_any: false,
            old_cmd: None,
        }
    } else {
        if let Some(e) = who
            .d
            .reruns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&name)
        {
            e.1 = true;
        }
        recover_attempts(who, "r", &suite.name, &want, &|a| {
            if keeps {
                super::kept::keep_from_log(who, suite, cwd, a);
            }
        })
    };
    // A run cancelled just now may have answered some of what was left.
    if rec.attach.is_none() && rec.had_any {
        (red, left) = left_now();
        if left.is_empty() && !failures.is_empty() {
            return answer(red);
        }
        want = want_for(&left);
    }
    if left.len() < failures.len() {
        tracing::info!(
            run = %name,
            pass,
            kept = failures.len() - left.len(),
            to_run = left.len(),
            "scripts with a verdict are not run again"
        );
    }
    let id = match rec.attach {
        Some(id) => id,
        // Its own id: the host of the rerun that could not run is not attached to.
        None if who.cover.pin.is_some() => {
            format!("{}-rb{}-{}", who.id_prefix, now_ms(), suite.name)
        }
        None if attempt == 0 && !rec.had_any => format!("{}-r-{}", who.id_prefix, suite.name),
        None => format!("{}-r{}-{}", who.id_prefix, now_ms(), suite.name),
    };
    note_attempt(who, "r", &suite.name, &id, &want);
    let mut report = crate::batch_red_tests::Report::default();
    let ran = run_tests_alone_in(who, suite, cwd, &left, &id, false, dev, Some(&mut report));
    passed.extend(report.passes.remove(&suite.name).unwrap_or_default());
    let mut still = match ran {
        Rerun::Ran(v) => v,
        other => return other,
    };
    still.extend(red);
    answer(still)
}

/// Whether a script that first ran in the rerun is judged by that run's line ([`real_name`]). Not
/// in a `~ledger` re-run: its caller goes on with the scripts that never started by themselves,
/// after keeping the ones that passed, so there they stay named as not run (#2655).
pub(super) fn first_result_counts(suite: &Suite) -> bool {
    is_exit_runner(suite) && !suite.name.ends_with("~ledger")
}

/// `name`, or, for a script that had never run and ran and failed in `later`, its line there:
/// that run is its first result (s901866).
pub(super) fn real_name(name: &str, later: &[String]) -> String {
    let found = (!crate::exhausted::ran(name))
        .then(|| {
            later
                .iter()
                .find(|l| crate::exhausted::ran(l) && exit_id(l) == exit_id(name))
        })
        .flatten();
    found.map_or_else(|| name.to_string(), Clone::clone)
}

/// The scripts of `asked` that had never run and have no result of their own in `results`: no
/// pass, and no line that failed (a `NOT RUN` line parses as no case at all). They are still
/// unanswered, never passed (s901866).
pub(super) fn unanswered_scripts(asked: &[String], results: &Results) -> Vec<String> {
    asked
        .iter()
        .filter(|t| !crate::exhausted::ran(t))
        .filter(|t| {
            !results.cases.iter().any(|c| {
                exit_id(&c.name) == exit_id(t)
                    && !c.name.contains(DEFERRED_SUFFIX)
                    && matches!(
                        c.status,
                        mason_testing::Status::Pass | mason_testing::Status::Fail(_)
                    )
            })
        })
        .cloned()
        .collect()
}

/// The line a sharded cargo run prints for a failed test it ran again where it was built.
const IN_PLACE_MARK: &str = "test-shard: rerun in place: ";

/// The tests a run's output marks as retried in place (decision 2754): `(passed, failed)`. A name
/// marked both ways (the same name failed in two executables) is failed.
pub(super) fn in_place_marks(output: &str) -> (Vec<String>, Vec<String>) {
    let (mut passed, mut failed) = (Vec::<String>::new(), Vec::<String>::new());
    for line in output.lines() {
        let Some(rest) = line.trim_end().strip_prefix(IN_PLACE_MARK) else {
            continue;
        };
        let (name, bad) = if let Some(n) = rest.strip_suffix(": ok") {
            (n, false)
        } else if let Some(n) = rest.strip_suffix(": FAILED") {
            (n, true)
        } else {
            continue;
        };
        let list = if bad { &mut failed } else { &mut passed };
        if !list.iter().any(|t| t == name) {
            list.push(name.to_string());
        }
    }
    passed.retain(|t| !failed.contains(t));
    (passed, failed)
}

/// The immediate rerun of `selectable` failures, reading the in-place marks of the run's `output`
/// first: a name that passed in place is not failing again, one that failed in place still fails,
/// and only the unmarked names are given to `dispatch` (a new job). Returns the rerun and the
/// names that passed in place.
pub(super) fn rerun_with_marks(
    output: &str,
    selectable: &[String],
    dispatch: impl FnOnce(&[String]) -> Rerun,
) -> (Rerun, Vec<String>) {
    let (passed, failed) = in_place_marks(output);
    let pick = |set: &[String]| -> Vec<String> {
        selectable
            .iter()
            .filter(|t| set.contains(t))
            .cloned()
            .collect()
    };
    let (passed, failed) = (pick(&passed), pick(&failed));
    let unmarked: Vec<String> = selectable
        .iter()
        .filter(|t| !passed.contains(t) && !failed.contains(t))
        .cloned()
        .collect();
    if unmarked.is_empty() {
        return (Rerun::Ran(failed), passed);
    }
    match dispatch(&unmarked) {
        Rerun::Ran(mut v) => {
            v.extend(failed);
            (Rerun::Ran(v), passed)
        }
        other => (other, passed),
    }
}

/// What an immediate rerun of failing tests came to (#2927).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rerun {
    /// It ran: the tests that still fail.
    Ran(Vec<String>),
    /// It ran, or was stopped, and could not tell.
    Unclear,
    /// It finished (exit code 0) and its filter selected no test: the names are not tests.
    NoneSelected,
    /// The daemon is stopping or the task went away.
    Gone,
    /// It could not be run (infrastructure): nothing is known of the tests.
    Infra(String),
}

/// The suite's `rerun` template with `{tests}` filled in; one test at a time (`serial`) adds
/// libtest's `--test-threads=1` after a `--`, so a red that came from load shows as green.
pub(crate) fn rerun_command(suite: &Suite, tests: &[String], serial: bool) -> String {
    let Some(t) = &suite.rerun else {
        // The exit scripts rerun the named scripts, not the whole selection (#1962).
        if is_exit_runner(suite) {
            if let Some(c) = exit_rerun_command(suite, tests) {
                return c;
            }
        }
        return suite.command.clone();
    };
    let mut cmd = t.replace(
        "{tests}",
        &tests.iter().map(|f| quote(f)).collect::<Vec<_>>().join(" "),
    );
    if serial && cmd.contains(" -- ") {
        cmd.push_str(" --test-threads=1");
    }
    cmd
}

/// The line a sampled crash-boundary test prints when the run's sample skips it (and passes).
const CRASH_SKIP_MARK: &str = "is not in this run's sample";

/// `cmd` with every crash boundary visited (`MASON_CRASH_ALL=1`). A run that names failing tests
/// must really run them: the sample rotates with the run id and would skip them (#3283).
pub(super) fn with_crash_all(cmd: &str) -> String {
    format!("export MASON_CRASH_ALL=1 && {cmd}")
}

/// Whether `output` shows a sampled crash boundary that was skipped, so its green says nothing.
pub(super) fn skipped_crash_boundary(output: &str) -> bool {
    output
        .lines()
        .any(|l| l.contains("crash boundary ") && l.contains(CRASH_SKIP_MARK))
}

/// Run `tests` of a suite alone with its `rerun` template (the whole suite when it has none)
/// under log `id`. What still fails, or `None` when the run could not tell.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_tests_alone(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    tests: &[String],
    id: &str,
    serial: bool,
    dev: Option<&Dev>,
    report: Option<&mut crate::batch_red_tests::Report>,
) -> Option<Vec<String>> {
    match run_tests_alone_in(who, suite, cwd, tests, id, serial, dev, report) {
        Rerun::Ran(v) => Some(v),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_tests_alone_in(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    tests: &[String],
    id: &str,
    serial: bool,
    dev: Option<&Dev>,
    report: Option<&mut crate::batch_red_tests::Report>,
) -> Rerun {
    // The step's card says what is being run again and for how long, until it is over.
    let run = who.run();
    if let Some(r) = run {
        who.d.progress_rerun(r, Some(tests.len() as u64));
    }
    let out = rerun_tests_inner(who, suite, cwd, tests, id, serial, dev, report);
    if let Some(r) = run {
        who.d.progress_rerun(r, None);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn rerun_tests_inner(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    tests: &[String],
    id: &str,
    serial: bool,
    dev: Option<&Dev>,
    report: Option<&mut crate::batch_red_tests::Report>,
) -> Rerun {
    let cmd = rerun_command(suite, tests, serial);
    let cmd = if suite.rerun.is_some() {
        with_crash_all(&cmd)
    } else {
        cmd
    };
    let cmd = crate::jobs::pty_wrap(suite.pty, &lifecycle::with_device(&cmd, dev_id(dev)));
    // A host that is there already may have finished while the daemon was down: it keeps its
    // results file (#2927).
    if let Some(f) = suite
        .results_file
        .as_ref()
        .filter(|_| !results_kept(&who.d.cfg.hosts_dir(), id))
    {
        remove_results(cwd, f);
    }
    let ran = match run_hosted(
        &who.d,
        &who.project,
        id,
        &cmd,
        cwd,
        suite.timeout.unwrap_or(Duration::from_secs(1800)),
        &who.log_dir,
        who.check(&suite.name),
        who.run(),
        None,
        who.thresholds(),
        who.env.clone(),
        who.place(suite),
        &Cover {
            rerun: Some(who.id_prefix.clone()),
            ..who.cover.clone()
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            return match host_error(who.d.is_shutting_down(), &e) {
                HostErr::Gone => Rerun::Gone,
                HostErr::Env(w) | HostErr::Infra(w) => Rerun::Infra(w),
            }
        }
    };
    if ran.stop != Stop::No {
        return Rerun::Unclear;
    }
    if who.task.is_none() {
        let on = ran.ran_on.clone();
        // Did it run where the red came from (#3876)?
        let system = crate::batch_home::batch_of(&who.id_prefix)
            .and_then(|b| crate::batch_suite::red_host(&who.d.store, b, &suite.name))
            .map(|first| first.compare(&host_of_run(&who.d, &ran)));
        who.rerun_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                suite.name.clone(),
                (
                    now_ms(),
                    on.unwrap_or_else(|| "ran on this Mac".into()),
                    system,
                ),
            );
    }
    // A test that hangs is still not green (s702): it stays on the list.
    if ran.timed_out {
        return Rerun::Ran(tests.to_vec());
    }
    let j = judge_ran_with(suite, &ran, cwd, who.plugin_parser(suite).as_deref());
    if j.results.executed() == 0 {
        // It ran nothing, so it proved nothing: not flaky. When it finished cleanly, the filter
        // selected nothing: the names cannot be rerun, which is an answer of its own.
        return if ran_clean(&ran) && suite.rerun.is_some() {
            if let Some(report) = report {
                report
                    .absent
                    .entry(suite.name.clone())
                    .or_default()
                    .extend(tests.iter().cloned());
            }
            Rerun::NoneSelected
        } else {
            Rerun::Unclear
        };
    }
    if who.task.is_some() && is_exit_runner(suite) {
        let on_record = read_attempts(&attempts_file(who, "r", &suite.name));
        if let Some(a) = on_record.iter().find(|a| a.id == id) {
            super::kept::keep(who, suite, cwd, a, &j.results);
        }
    }
    if let Some(report) = report {
        if let Some(system) = rerun_system(who, &suite.name, 0) {
            report
                .rerun_system
                .insert(suite.name.clone(), system.into());
        }
        report_passes(report, suite, &j.results);
        let failed = j.results.failed_names();
        for (name, error) in failure_errors(&j.results, &j.output, &failed) {
            if crate::exhausted::ran(&name) {
                report
                    .errors
                    .entry(suite.name.clone())
                    .or_default()
                    .push((reported_name(suite, &name), error.clone()));
                report
                    .reds
                    .push(reported_red(suite, &name, id, &ran, &j.output, &error));
            }
        }
    }
    let mut failed = j.results.failed_names();
    if is_exit_runner(suite) {
        failed.extend(unanswered_scripts(tests, &j.results));
    }
    // A requested name with no result is not a pass: it stays on the list (#3979).
    for t in unanswered(suite, tests, &j.results, ran_clean(&ran)) {
        if !failed.contains(&t) {
            failed.push(t);
        }
    }
    Rerun::Ran(failed)
}

/// Whether a host of run `id` is already there: one a daemon that went down left behind, which
/// may have finished and written the results file.
pub(super) fn results_kept(hosts: &Path, id: &str) -> bool {
    hosts.join(id).join("host.kv").exists()
}

/// Whether every red suite in `failing` can be run on its failing tests alone: it names some
/// and the suite defines a `rerun` template.
pub fn can_run_alone(
    def: &Definition,
    failed: &std::collections::BTreeSet<String>,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
) -> bool {
    !failed.is_empty()
        && failed.iter().all(|n| {
            failing.get(n).is_some_and(|t| !t.is_empty())
                && def
                    .testing
                    .suite(n)
                    .is_some_and(|s| s.rerun.is_some() || is_exit_runner(s))
        })
}

/// Run only the failing tests of each suite in `wt` (#682), one at a time when `serial`;
/// with `build`, after the suite's own `build` (a bisect subset is a fresh tree). A suite that
/// goes to GitHub or a node is not built here: its build is sent with the run. Green when
/// none of them still fails. Where the batch's logs name each test's cargo target, only those
/// are built (`cargo_targets`). A build that fails, or a run that cannot tell, is red for the
/// suite, with no names. This proves less than a whole run: nothing lands on it alone.
#[allow(clippy::too_many_arguments)]
pub fn run_alone(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
    wt: &Path,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    build: bool,
    serial: bool,
    cover: &BatchCover,
) -> OverRun {
    run_alone_until(
        d, p, def, failing, wt, log_dir, id_prefix, sink, build, serial, cover, None,
    )
}

/// [`run_alone`], whose runs end once `stop` is raised: the fix session's check, at the end of
/// its time.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_alone_until(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
    wt: &Path,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    build: bool,
    serial: bool,
    cover: &BatchCover,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> OverRun {
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: log_dir.to_path_buf(),
        id_prefix: id_prefix.to_string(),
        sink,
        env: crate::testrun::batch_env(cover.landing, &p.id, id_prefix),
        trust_base: true,
        fresh: false,
        candidate: false,
        credit: false,
        members: Members::default(),
        reuse: None,
        stop,
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover::default(),
        local_passes: false,
        flake_task: cover.flake_task,
    };
    let _ = std::fs::create_dir_all(log_dir);
    let project_test = d
        .project_id_by_name(&p.id)
        .and_then(|pid| crate::jobs::test_commands(d, def, pid, None))
        .map(|t| t.test);
    let mut out = OverRun {
        green: true,
        failed: Default::default(),
        notes: vec![],
        failing: Default::default(),
        unfinished: Default::default(),
        network: None,
        timed_out: Default::default(),
        ci_failing: Default::default(),
        cut_logs: Default::default(),
        passed: Default::default(),
        test_report: Default::default(),
    };
    let mut ran_before = false;
    for (name, tests) in failing {
        let mut who = who.clone();
        who.cover = cover.of(def, name);
        // The batch's runner units are for a run on GitHub only: a suite that goes elsewhere does
        // not hold them, and what an earlier suite left goes back before the next one asks again.
        let after_one = std::mem::replace(&mut ran_before, true);
        if after_one
            || def.testing.suite(name).is_none_or(|su| {
                !bound_for_github(d, &p.id, crate::batch_home::batch_of(id_prefix), su)
            })
        {
            who.cover.release_units();
        }
        let who = &who;
        let red = |out: &mut OverRun, note: String| {
            out.green = false;
            out.failed.insert(name.clone());
            out.notes.push(note);
        };
        let Some(suite) = def.testing.suite(name) else {
            red(&mut out, format!("{name}: not a suite of the definition"));
            continue;
        };
        let suite = match with_project_test(suite, project_test.as_deref()) {
            Ok(s) => s,
            Err(why) => {
                red(&mut out, format!("{name}: {why}"));
                continue;
            }
        };
        // Only the targets the failing tests are in, where the batch's earlier runs name them.
        let suite = match crate::cargo_targets::narrowed(&suite, log_dir, tests) {
            Some((narrow, flags)) => {
                tracing::info!(suite = %name, %flags, "rerunning the failing tests in their own targets");
                narrow
            }
            None => suite,
        };
        // A suite placed on GitHub queues for its own runner units, as the batch (see
        // `run_over`), and may move to a node while it waits.
        let mut own = who.clone();
        let _runners = match cover.runner_lease(
            d,
            &p.id,
            def,
            &suite,
            &who.members,
            &format!("batch {id_prefix}"),
            true,
        ) {
            Some(Ok((lease, pool))) => {
                own.cover = own.cover.clone().with_runner_pool(pool);
                Some(lease)
            }
            Some(Err(())) => {
                red(&mut out, format!("{name}: stopped"));
                continue;
            }
            None => None,
        };
        let who = &own;
        if build {
            // On GitHub or a node the build is the first part of the suite's own run, as in a
            // test step: one made here would be thrown away.
            let on_node = crate::batch_home::batch_of(id_prefix).is_some_and(|b| {
                let red = crate::batch_suite::red_host(&d.store, b, name);
                crate::place::batch_suite_on_node(d, &p.id, b, &suite, red.as_ref())
            });
            let off = on_node
                || crate::remote::executor_for(
                    d,
                    &p.id,
                    crate::remote::Kind::Suite,
                    who.place(&suite),
                )
                .is_off_machine();
            if let Some(b) = suite.build.as_deref().filter(|_| !off) {
                let build_start = now_ms();
                let built = run_build(who, &suite, b, 0, wt);
                note_phase(who, name, "build", build_start, now_ms(), None);
                match built {
                    Built::Ok => {}
                    Built::Gone => {
                        red(&mut out, format!("{name}: stopped"));
                        continue;
                    }
                    Built::Red(why) => {
                        red(&mut out, format!("{name}: {}", tail(&why, 12)));
                        continue;
                    }
                    Built::Network { line, .. } => {
                        out.network = Some(network_reason(name, &line));
                        red(&mut out, format!("{name}: {line}"));
                        continue;
                    }
                }
            }
        }
        let id = format!("{id_prefix}-n-{name}");
        let rerun_start = now_ms();
        let result = run_tests_alone(
            who,
            &suite,
            wt,
            tests,
            &id,
            serial,
            None,
            Some(&mut out.test_report),
        );
        note_phase(who, name, "rerun", rerun_start, now_ms(), None);
        match result {
            Some(still) if still.is_empty() => out.notes.push(format!(
                "{name}: {} failing test(s) green on their own",
                tests.len()
            )),
            Some(still) => {
                red(
                    &mut out,
                    format!("{name}: still red on its own: {}", still.join(", ")),
                );
                out.failing.insert(name.clone(), still);
            }
            None => red(&mut out, format!("{name}: the rerun could not tell")),
        }
    }
    cover.release();
    out
}

pub(super) enum Built {
    Ok,
    Red(String),
    /// Red only for want of the network, after its reruns.
    Network {
        line: String,
        feedback: String,
    },
    Gone,
}

/// What waiting for a suite's slot came to.
pub(super) enum Leased {
    Got,
    /// The suite (or its step) was skipped by force before or while it waited: it holds
    /// nothing, and its own run reports the skip at once.
    Skipped,
    Gone,
    /// No runner unit within the suite's `no_runner_wait`: it holds nothing and is left to
    /// landing (decision 4756).
    NoRunner,
}

/// Wait for `needs` for one suite and hold them as the step's lease, unless the suite
/// is skipped first: a skip ends the wait, so a skipped suite never takes a slot. On
/// 2026-11-13 #288's test step was skipped while it waited for a compile slot, and it
/// waited on until a slot came, built, and only then noticed.
pub(super) fn lease_suite(
    c: &Ctx,
    needs: Needs,
    check: &Check,
    expected_ms: Option<u64>,
    label: Option<&str>,
    suite: &Suite,
    batch: Option<ProjectId>,
) -> Leased {
    match check() {
        Stop::Skipped => return Leased::Skipped,
        Stop::Gone => return Leased::Gone,
        Stop::No => {}
    }
    // The door of a takeover (#1329): a suite that has not begun waits while one drains,
    // unless it is expected to end inside the drain's own wait.
    let d = &c.d;
    let expected = expected_ms.map(Duration::from_millis);
    // A landing batch admitted during the drain (#1601) is not held at the door.
    let held = || match batch {
        Some(p) => d.landing.holds_batch_work(p),
        None => d.landing.holds_work(expected),
    };
    let door = crate::takeover_cost::door_enter(&format!("suite {}", suite.name), c.task.0);
    let (open, waited) = crate::livework::Live::hold_new_timed(
        &held,
        &|| check() == Stop::No,
        &crate::daemon::now_ms,
        &|| std::thread::sleep(Duration::from_millis(200)),
    );
    crate::takeover_cost::door_leave(door, waited);
    if !open {
        return match check() {
            Stop::Skipped => Leased::Skipped,
            _ => Leased::Gone,
        };
    }
    let place = if crate::place::place_of(d, &c.project.id, Some(c.task.0), suite, "suite")
        .is_off_machine()
    {
        "remote"
    } else {
        "here"
    };
    d.live.begin_suite(
        c.task.0,
        c.run.0,
        &suite.name,
        place,
        crate::daemon::now_ms(),
    );
    // A suite with a bounded wait asks for its runner unit here even with nothing else to hold:
    // asked for as the run starts, the wait would have no bound.
    let until = runner_deadline(d, c.task.0, &c.project.id, suite);
    if until.is_none() && !needs.exclusive && needs.amounts.is_empty() {
        return Leased::Got;
    }
    let wanted = || check() == Stop::No && !past(until);
    match crate::jobs::acquire_needs_labeled(
        c,
        needs,
        &wanted,
        false,
        expected_ms,
        label,
        Some(suite),
    ) {
        Ok(l) => {
            *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            Leased::Got
        }
        Err(_) if check() == Stop::Skipped => Leased::Skipped,
        Err(_) if check() == Stop::No && past(until) => Leased::NoRunner,
        Err(_) => Leased::Gone,
    }
}

/// When a suite that may be left to landing, placed on GitHub, stops waiting for a runner unit.
/// `None`: it waits as any suite does.
fn runner_deadline(d: &Daemon, task: u64, project: &str, suite: &Suite) -> Option<Instant> {
    let pickup = crate::remote::remote_cfg(d, project)?.pickup_timeout_s;
    let wait = suite.no_runner_wait(Duration::from_secs(pickup))?;
    matches!(
        crate::place::place_of(d, project, Some(task), suite, "suite"),
        crate::place::Place::GitHub { .. }
    )
    .then(|| Instant::now() + wait)
}

fn past(until: Option<Instant>) -> bool {
    until.is_some_and(|t| Instant::now() >= t)
}

/// A suite left to landing: nothing was run or proven, nothing is owed and nothing is red.
pub(super) fn left_to_landing(name: &str, why: &str) -> SuiteRun {
    SuiteRun::Done {
        outcome: SuiteOutcome::LeftToLanding,
        results: None,
        notes: vec![format!("{name}: left to landing: {why}")],
    }
}

/// Wait for `needs` and hold them as the step's lease. `false`: the task went away.
pub(super) fn lease(c: &Ctx, needs: Needs) -> bool {
    if !needs.exclusive && needs.amounts.is_empty() {
        return true;
    }
    match crate::jobs::acquire_needs(c, needs) {
        Ok(l) => {
            *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            true
        }
        Err(_) => false,
    }
}

/// Whether the suite names nothing to hold, of its own or of its environment (`fmt`).
fn needs_nothing(def: &Definition, suite: &Suite) -> bool {
    suite_uses(def, suite).is_empty()
}

/// What a suite run side by side asks for. One that needs nothing asks for no slot, not the
/// step's `uses` as in [`run_needs`]: a file scan would take a test slot from a task that needs
/// one (#4271). Placed on a node or on GitHub it still asks for that place's units.
fn side_needs(def: &Definition, step: &Step, suite: &Suite) -> Needs {
    if needs_nothing(def, suite) {
        Needs::default()
    } else {
        run_needs(def, step, suite)
    }
}

/// The suites that go beside the cargo suite as it starts (#2893): selected, not whole-only, no
/// `build`, no `rerun`, not proven for this tree, and either holding nothing (`fmt`) or only
/// `compile` (`clippy`). None of them needs a result of the cargo suite. Empty when the cargo
/// suite is not selected or is already proven. Suites already taken (`done`, `side`) and the
/// exit scripts (which have their own beside) are left out.
pub(super) fn light_beside(
    def: &Definition,
    step: &Step,
    sels: &[Sel],
    project_test: Option<&str>,
    done: &[(String, SuiteOutcome)],
    side: &std::collections::HashMap<String, SuiteRun>,
    is_proven: &dyn Fn(&str) -> bool,
) -> Vec<Suite> {
    if !sels
        .iter()
        .any(|s| s.selected && s.suite.name == CARGO_SUITE && !is_proven(CARGO_SUITE))
    {
        return vec![];
    }
    sels.iter()
        .filter(|s| {
            s.selected
                && !s.whole
                && s.suite.name != CARGO_SUITE
                && !runs_changed_exit_scripts(&s.suite)
                && !done.iter().any(|(n, _)| *n == s.suite.name)
                && !side.contains_key(&s.suite.name)
        })
        .filter_map(|s| with_project_test(&s.suite, project_test).ok())
        .filter(|s| {
            s.build.is_none()
                && s.rerun.is_none()
                && !is_proven(&s.name)
                && (needs_nothing(def, s) || compile_only(def, step, s))
        })
        .collect()
}

/// The suites a step that queues suite by suite starts side by side before its loop, when it has
/// no cargo suite run to start them beside: those that only build (s345) and those that need
/// nothing (no `uses`, no `build`, no `rerun`, not whole-only, not a candidate, not the exit
/// scripts, not proven for this tree). `as_in_turn` gives a suite of the second kind as its turn
/// would run it, or `None` to leave it to that turn. Empty when there are fewer than two.
pub(super) fn side_first(
    def: &Definition,
    step: &Step,
    sels: &[Sel],
    project_test: Option<&str>,
    is_proven: &dyn Fn(&str) -> bool,
    as_in_turn: &dyn Fn(&Sel, Suite) -> Option<Suite>,
) -> Vec<Suite> {
    // With the cargo suite to run in the loop, they start beside it instead (#2893).
    let beside_cargo = sels
        .iter()
        .any(|s| s.selected && !s.whole && s.suite.name == CARGO_SUITE)
        && !is_proven(CARGO_SUITE);
    if beside_cargo {
        return vec![];
    }
    let first: Vec<Suite> = sels
        .iter()
        .filter(|s| s.selected && !s.whole)
        .filter_map(|sel| {
            let suite = with_project_test(&sel.suite, project_test).ok()?;
            if compile_only(def, step, &suite) {
                return Some(suite);
            }
            let needs_nothing = suite.build.is_none()
                && suite.rerun.is_none()
                && needs_nothing(def, &suite)
                && !sel.candidate
                && !runs_changed_exit_scripts(&suite)
                && !is_proven(&suite.name);
            needs_nothing.then(|| as_in_turn(sel, suite)).flatten()
        })
        .collect();
    if first.len() > 1 {
        first
    } else {
        vec![]
    }
}

/// The exit-scripts suite to start beside the cargo suite, as it will run in this step (#1582), or
/// `None` when it is left to its turn in the loop: not selected, already settled, carried from the
/// last green step, not run in a step, narrowed to groups, built first, or already proven.
#[allow(clippy::too_many_arguments)]
pub(super) fn exit_beside(
    c: &Ctx,
    tree: &Tree,
    sels: &[Sel],
    project_test: Option<&str>,
    since: Option<&Since>,
    reds: &std::collections::BTreeMap<String, Vec<String>>,
    done: &[(String, SuiteOutcome)],
    side: &std::collections::HashMap<String, SuiteRun>,
) -> Option<Suite> {
    let sel = sels.iter().find(|s| {
        s.selected
            && !s.whole
            && runs_changed_exit_scripts(&s.suite)
            && !done.iter().any(|(n, _)| *n == s.suite.name)
            && !side.contains_key(&s.suite.name)
    })?;
    let name = &sel.suite.name;
    let suite = with_project_test(&sel.suite, project_test).ok()?;
    if suite.build.is_some() || suite.rerun.is_some() || proven(&c.d, tree, name) {
        return None;
    }
    if let Some(s) = since {
        if (!s.paths.is_empty() || s.base_only > 0)
            && since_keeps_green(&c.def, &sel.suite, &s.paths, reds.contains_key(name))
        {
            return None;
        }
    }
    let suite = match narrow_step(c, &suite, since, reds.get(name), None) {
        StepNarrow::Whole => suite,
        StepNarrow::Run(narrowed, _, None) => *narrowed,
        StepNarrow::Run(_, _, Some(_)) | StepNarrow::NotRun(_) => return None,
    };
    Some(suite)
}

/// The exit-scripts run that goes beside the cargo suite: its own lease, `MASON_TESTS_ALREADY_RAN`
/// from the start (the step is green only if the cargo suite is too), and the cargo-only scripts
/// deferred to the cargo run (#1582).
pub(super) fn run_exit_beside(
    cargo_whole: bool,
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suite: &Suite,
    tree: &Tree,
) -> SuiteRun {
    let needs = run_needs(&c.def, &c.step, suite);
    let covered_needs = needs.amounts.clone();
    let mut who = who.clone();
    who.env = held_env(c, &needs);
    // Only a whole cargo run beside answers for the scripts' own cargo lines (#2374).
    if cargo_whole {
        who.env.push((TESTS_ALREADY_RAN_ENV.into(), "1".into()));
    }
    who.env.push((CARGO_ONLY_DEFER_ENV.into(), "1".into()));
    let check = who.check(&suite.name);
    let lease = match check() {
        Stop::Gone => return SuiteRun::Gone,
        Stop::Skipped => None,
        Stop::No => {
            let wanted = || check() == Stop::No;
            let expected = estimate(&who, &suite.name, "run");
            let wait_from = now_ms();
            let got = crate::jobs::acquire_needs_expecting(
                c,
                needs,
                &wanted,
                true,
                expected,
                Some(suite),
            );
            note_phase(&who, &suite.name, "wait", wait_from, now_ms(), None);
            match got {
                Ok(l) => Some(l),
                Err(_) if check() == Stop::Skipped => None,
                Err(_) => return SuiteRun::Gone,
            }
        }
    };
    who.cover.giver = lease.as_ref().map(|l| l.giver());
    who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
    who.cover.covered = lease
        .as_ref()
        .is_some_and(|l| l.shortfall(&covered_needs).is_empty());
    let ran = run_suite(
        &who,
        &c.project.path,
        lock,
        &c.def,
        suite,
        &c.wt,
        tree,
        &mut environment_wait(c, &suite.name),
    );
    if lease.is_some() {
        drop(lease);
        c.d.admit();
    }
    ran
}

/// Run `suites` side by side, each in its own thread on its own lease, as [`lease_suite`]
/// and the step's loop would one at a time. The broker decides how many run at once.
pub(super) fn run_side_by_side(
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suites: &[Suite],
    tree: &Tree,
    stop: Option<&Arc<std::sync::atomic::AtomicBool>>,
) -> std::collections::HashMap<String, SuiteRun> {
    std::thread::scope(|sc| {
        let runs: Vec<_> = suites
            .iter()
            .map(|suite| {
                sc.spawn(move || {
                    let needs = side_needs(&c.def, &c.step, suite);
                    let mut who = who.clone();
                    who.env = held_env(c, &needs);
                    if let Some(stop) = stop {
                        who.stop = Some(stop.clone());
                    }
                    let check = who.check(&suite.name);
                    // A skipped suite holds nothing: `run_suite` sees the skip before it runs.
                    // Nor does one already green for this tree: `run_suite` reuses it (s380).
                    let lease = match check() {
                        Stop::Gone => return (suite.name.clone(), SuiteRun::Gone),
                        Stop::Skipped => None,
                        Stop::No if proven(&c.d, tree, &suite.name) => None,
                        // Nothing to hold on this machine and no units of another: the
                        // broker is not asked, so no gate of its own holds the run either.
                        Stop::No
                            if needs.is_empty()
                                && crate::remote::suite_pool_needs(
                                    &c.d,
                                    &c.project.id,
                                    Some(c.task),
                                    &needs,
                                    suite,
                                    true,
                                )
                                .is_none() =>
                        {
                            None
                        }
                        Stop::No => {
                            let until = runner_deadline(&c.d, c.task.0, &c.project.id, suite);
                            let wanted = || check() == Stop::No && !past(until);
                            let expected = estimate(&who, &suite.name, "run");
                            let wait_from = now_ms();
                            let got = crate::jobs::acquire_needs_expecting(
                                c,
                                needs,
                                &wanted,
                                true,
                                expected,
                                Some(suite),
                            );
                            note_phase(&who, &suite.name, "wait", wait_from, now_ms(), None);
                            match got {
                                Ok(l) => Some(l),
                                Err(_) if check() == Stop::Skipped => None,
                                Err(_) if check() == Stop::No && past(until) => {
                                    let ran =
                                        left_to_landing(&suite.name, "no GitHub runner in time");
                                    return (suite.name.clone(), ran);
                                }
                                Err(_) => return (suite.name.clone(), SuiteRun::Gone),
                            }
                        }
                    };
                    who.cover.giver = lease.as_ref().map(|l| l.giver());
                    who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
                    let ran = run_suite(
                        &who,
                        &c.project.path,
                        lock,
                        &c.def,
                        suite,
                        &c.wt,
                        tree,
                        &mut environment_wait(c, &suite.name),
                    );
                    if lease.is_some() {
                        drop(lease);
                        c.d.admit();
                    }
                    (suite.name.clone(), ran)
                })
            })
            .collect();
        runs.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

pub(super) fn held_env(c: &Ctx, held: &Needs) -> Vec<(String, String)> {
    let mut env = crate::jobs::step_env_pairs(c);
    for (k, v) in env.iter_mut() {
        if k == "MASON_HELD" {
            *v = crate::jobs::held_needs_text(held);
        }
    }
    crate::testrun::named(env, &format!("t{}r{}", c.task.0, c.run.0))
}

/// A suite's build, in a worktree, under a step host. Green is exit status 0. A build that
/// fails for want of the network is run again, as a suite is (#1185).
pub(super) fn run_build(who: &Who, suite: &Suite, build: &str, n: usize, cwd: &Path) -> Built {
    let mut seen = 0;
    let mut tries = 0u32;
    let mut waiting_since: Option<u64> = None;
    loop {
        let id = match (seen, tries) {
            (0, 0) => format!("{}-b{n}-{}", who.id_prefix, suite.name),
            (k, 0) => format!("{}-b{n}n{k}-{}", who.id_prefix, suite.name),
            (k, t) => format!("{}-b{n}n{k}e{t}-{}", who.id_prefix, suite.name),
        };
        match run_build_once(who, suite, build, id, cwd) {
            // An environmental failure waits as the suite loop does, up to `env_wait`.
            Built::Network { line, feedback } if line.starts_with(ENV_BUILD_MARK) => {
                let since = *waiting_since.get_or_insert_with(now_ms);
                if env_wait_over(Some(since), now_ms(), who.d.cfg.env_wait) {
                    return Built::Network {
                        line: line.replacen(ENV_BUILD_MARK, INFRA_MARK, 1),
                        feedback,
                    };
                }
                tracing::warn!(suite = %suite.name, %line, "environmental failure in the build: waiting");
                tries += 1;
                std::thread::sleep(who.d.cfg.env_retry);
            }
            Built::Network { line, feedback } if line.starts_with(INFRA_MARK) => {
                return Built::Network { line, feedback };
            }
            Built::Network { line, feedback } => {
                if !network_again(who, &suite.name, &mut seen, &line) {
                    return Built::Network { line, feedback };
                }
            }
            done => return done,
        }
    }
}

pub(super) fn run_build_once(
    who: &Who,
    suite: &Suite,
    build: &str,
    id: String,
    cwd: &Path,
) -> Built {
    let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
    // Object sets of older crate hashes pile up in a build directory (#476). The directory
    // `cwd` builds in is prepared as the host starts ([`crate::taskcache::spawn_in_build_dir`]);
    // a task's own, which may be another, here.
    if let (Some(p), Some((task, _))) = (who.project_cfg(), who.task) {
        crate::taskcache::prune_task_objects(&who.d, &p, task.0, now_ms());
    }
    forget_other_builds(cwd);
    let counting = crate::buildfeed::Building::of(&suite.name);
    let ran = match run_hosted(
        &who.d,
        &who.project,
        &id,
        build,
        cwd,
        limit,
        &who.log_dir,
        who.check(&suite.name),
        who.run(),
        None,
        who.thresholds(),
        with_memory_limit(who.env.clone(), Some(suite)),
        None,
        &who.cover,
    ) {
        Ok(r) => r,
        Err(e) => {
            return match host_error(who.d.is_shutting_down(), &e) {
                HostErr::Gone => Built::Gone,
                HostErr::Env(w) => Built::Network {
                    line: format!("{ENV_BUILD_MARK}{w}"),
                    feedback: w,
                },
                HostErr::Infra(w) => Built::Network {
                    line: format!("{INFRA_MARK}{w}"),
                    feedback: format!("Building `{}` could not run: {w}", suite.name),
                },
            }
        }
    };
    drop(counting);
    record_time(who, &suite.name, "build", &ran);
    match ran.stop {
        Stop::Gone => return Built::Gone,
        // A skip is the suite's own run to notice; nothing was built, nothing is blamed.
        Stop::Skipped => return Built::Ok,
        Stop::No => {}
    }
    if ran.timed_out {
        return Built::Red(format!(
            "Building `{}` did not finish within {} s and was stopped. Last output:\n{}",
            suite.name,
            limit.as_secs(),
            tail(&ran.output, 40)
        ));
    }
    if ran.code != 0 || ran.signal != 0 {
        let feedback = format!(
            "Building `{}` failed (`{build}`). Last output:\n{}",
            suite.name,
            tail(&ran.output, 40)
        );
        return match crate::net::log_failure(&ran.output) {
            Some(line) => Built::Network { line, feedback },
            None => Built::Red(feedback),
        };
    }
    if ran.host == "local" && ran.ran_on.is_none() {
        note_built(cwd, build);
    }
    // Display only: keep how many units this build compiled, for the usual figure.
    if let Some(run) = who.run() {
        who.d.progress_build_done(run, &suite.name);
    }
    Built::Ok
}

/// The test step. A suite that is red in a way the base has too (s246) makes the task wait; once
/// the base is green and folded in, the step runs again from the start.
pub fn run(c: &Ctx) {
    crate::testing_pause::on_test(&c.d, c.project_id, c.task);
    // A takeover now would cut this step mid-suite (#1082).
    let _mid_suite = crate::update_plan::test_step_started();
    let again = std::cell::Cell::new(false);
    let mut pass = 0u32;
    loop {
        run_once(c, &again, pass);
        if !again.replace(false) {
            return;
        }
        pass += 1;
    }
}

/// `pass` counts the runs of the step in this job: each one names its commands apart, so a host
/// that finished the first pass's command is not mistaken for this pass's.
pub(super) fn run_once(c: &Ctx, again: &std::cell::Cell<bool>, pass: u32) {
    // As for a test command: test what would land, with the base folded in.
    match crate::jobs::prepare_for(c, pass == 0) {
        Ok(None) => {}
        Ok(Some(files)) => {
            let base = c.project.base_ref();
            return c.conflict(
                format!(
                    "the branch conflicts with {base} in: {}",
                    files.replace('\n', ", ")
                ),
                crate::jobs::conflict_note(&base, &files),
            );
        }
        Err(why) => return c.fail(why),
    }
    let d = &c.d;
    let log_dir = c.task_dir().join(format!("suites-r{}", c.run.0));
    let mut who = Who {
        d: d.clone(),
        task: Some((c.task, c.run)),
        step: c.step.name.clone(),
        project: c.project.id.clone(),
        log_dir: log_dir.clone(),
        id_prefix: if pass == 0 {
            format!("t{}r{}", c.task.0, c.run.0)
        } else {
            format!("t{}r{}p{pass}", c.task.0, c.run.0)
        },
        sink: None,
        env: vec![],
        trust_base: true,
        fresh: false,
        candidate: false,
        credit: false,
        members: Members::default(),
        reuse: None,
        stop: None,
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover::default(),
        local_passes: true,
        flake_task: None,
    };
    let head = |rev: &str| git::run(&c.wt, &["rev-parse", rev]).map(|s| s.trim().to_string());
    let (Ok(tree_hash), Ok(head_sha)) = (head("HEAD^{tree}"), head("HEAD")) else {
        return c.fail("cannot read the change's tree");
    };
    let base_ref = c.project.base_ref();
    let base = git::run(&c.wt, &["merge-base", &base_ref, &head_sha])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| base_ref.clone());
    let tree = Tree {
        tree: tree_hash,
        base: base.clone(),
    };
    who.own_files = git::run(&c.wt, &["diff", "--name-only", &format!("{base}..HEAD")])
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let lock = d.repo_lock(c.project_id);

    let impact = task_impact(c, &head_sha);
    let mut sels = task_plan(c, &impact);
    // A suite red for this task in its last landing runs again, even where narrowing would
    // leave it out.
    crate::batch_jobs::force_red_suites(
        &mut sels,
        &d.store.task_step_reds(c.task.0).unwrap_or_default(),
    );
    // One sub-count per selected suite, each with the total it is expected to reach.
    let subs: Vec<SubProgress> = sels
        .iter()
        .filter(|s| s.selected)
        .map(|s| SubProgress {
            name: s.suite.name.clone(),
            unit: s.suite.unit.clone(),
            done: Figure::counted(0),
            total: expected_total(d, &c.project.id, &s.suite, &base),
            ..SubProgress::default()
        })
        .collect();
    d.progress_report(c.run, |p, now| {
        // After a restart the stored record already has the finished suites' counts.
        for s in subs {
            if !p.subs.iter().any(|o| o.name == s.name) {
                p.subs.push(s);
            }
        }
        crate::progress::rollup(p);
        p.updated_at_ms = now;
        Change::Urgent
    });
    let mut outcomes: Vec<(String, SuiteOutcome)> = vec![];
    // Set once the cargo suite ended `Proven` from a run that was not narrowed (#2374).
    let mut cargo_whole = false;
    let mut notes: Vec<String> = impact.note().into_iter().collect();
    if let Some(note) = notes.first() {
        let _ = std::fs::write(c.task_dir().join("test-notes.txt"), note);
    }
    // Why, for every suite that did not simply pass: the closing note says it.
    let mut details = notes.clone();
    let mut head_results: Vec<(Suite, Results)> = vec![];
    // The reuse plans of the suites that ran: a flaky new test marks its targets red (s707).
    let mut reuse_plans: ReusePlans = Default::default();
    // A suite that builds first queues phase by phase: its build holds one `compile` slot and
    // gives it back, then its run holds the rest. The step then holds nothing between suites.
    // So does a step with a suite that needs the whole machine (s340): only that suite's run
    // holds `exclusive`; and one with two or more suites that only build (s345), which run
    // side by side below.
    let chosen: Vec<Suite> = sels
        .iter()
        .filter(|s| s.selected)
        .map(|s| s.suite.clone())
        .collect();
    // So does a step with a suite that waits for the owner's approval: it holds nothing (#4255).
    let per_suite = impact.changed_definition()
        || queues_per_suite(&c.def, &c.step, &chosen)
        || chosen.iter().any(|s| {
            crate::place::place_of(d, &c.project.id, Some(c.task.0), s, "suite")
                .waits_for_approval()
        });
    if per_suite {
        c.release_lease();
    }
    // What the step holds when one lease covers all its suites: taken again after a base check,
    // which holds nothing while it waits.
    let mut step_needs = None;
    if !per_suite {
        // The step holds one lease for all its suites (see `jobs::acquire`).
        let mut needs = needs_of(&c.step.uses, None);
        let more = needs_for_plan(c, &chosen);
        needs.exclusive |= more.exclusive;
        for (k, v) in more.amounts {
            let have = needs.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
        who.env = held_env(c, &needs);
        // A later pass follows a base-red wait, which gave the lease back.
        let held = c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if pass > 0 && !held && !lease(c, needs.clone()) {
            return;
        }
        step_needs = Some(needs);
    }
    // What a suite's run at the base holds: as much as its run for the task did.
    let base_needs = |suite: &Suite| {
        if per_suite {
            run_needs(&c.def, &c.step, suite)
        } else {
            needs_for_plan(c, std::slice::from_ref(suite))
        }
    };
    let project_test =
        crate::jobs::test_commands(d, &c.def, c.project_id, Some(c.task)).map(|t| t.test);
    let mut built: Vec<String> = vec![];
    // A restarted daemon finds the wait it was in: no second run of the suite to learn the same.
    // The suite a resumed wait excused: it is not run again.
    let mut excused = None;
    if let Ok(Some(w)) = d.store.base_red(c.task.0) {
        let suite = sels
            .iter()
            .find(|s| s.suite.name == w.suite && !s.candidate)
            .and_then(|s| with_project_test(&s.suite, project_test.as_deref()).ok());
        match (suite, RedKind::parse(&w.kind)) {
            (Some(suite), Some(kind)) => {
                let fe = w.first_error.clone();
                let needs = base_needs(&suite);
                let gate = base_red::gate(
                    c,
                    &who,
                    &lock,
                    &suite,
                    &needs,
                    &tree.base,
                    kind,
                    &fe,
                    "",
                    Some(w),
                );
                match gate {
                    base_red::Gate::Cleared => {
                        again.set(true);
                        return;
                    }
                    base_red::Gate::Gone => return,
                    base_red::Gate::Dropped(cur) => return c.rerun_under(&cur),
                    base_red::Gate::Excused(line) => excused = Some((suite.name.clone(), line)),
                    base_red::Gate::NotBase | base_red::Gate::Skipped => {}
                }
                if let Some(needs) = &step_needs {
                    if !lease(c, needs.clone()) {
                        return;
                    }
                }
            }
            _ => {
                let _ = d.store.clear_base_red(c.task.0);
            }
        }
    }
    // From the second test step on: what changed since the last green one, and the suites that
    // were red since (#1289). The first test step has neither and runs as before.
    let since = since_last_green(c, &tree.tree);
    let since_impact = since.as_ref().map(|s| {
        Impact::between(
            &c.wt,
            Some(s.paths.clone()),
            &s.tree,
            &tree.tree,
            &d.caps_for(&c.project),
        )
    });
    let reds: std::collections::BTreeMap<String, Vec<String>> = d
        .store
        .task_step_reds(c.task.0)
        .unwrap_or_default()
        .into_iter()
        .collect();
    // What the submit gate proved on this very tree (#1670): the same suites with the same
    // commands, so the step has nothing new to prove for them.
    let gate_greens = crate::greenreuse::load(&c.task_dir());
    // The effective testing level and why, on the step (#3303).
    if let Some(line) = level_line(c, &chosen) {
        let _ = std::fs::write(c.task_dir().join(LEVEL_FILE), &line);
        details.push(line.clone());
        notes.push(line);
    }
    // Whether the loop below carries `sel` from the last green step instead of running it.
    let carried = |sel: &Sel| {
        since.as_ref().filter(|_| !sel.whole).is_some_and(|s| {
            // An identical tree is left to the exact-tree reuse below (#677).
            (!s.paths.is_empty() || s.base_only > 0)
                && !reds.contains_key(&sel.suite.name)
                // A suite that may be left to landing is carried only where a run proved it.
                && (!sel.suite.may_be_left_to_landing()
                    || proven(d, &tree, &sel.suite.name)
                    || reusable_task_green(
                        &d.store, &c.wt, &c.def, &sel.suite, c.task.0, &tree.tree,
                    )
                    .is_some())
                && since_impact
                    .as_ref()
                    .is_some_and(|impact| impact_leaves_alone(&c.def, &sel.suite, impact))
        })
    };
    // A suite whose extension parser is not approved waits for the approval before anything of
    // the step runs, and the step then starts over.
    for sel in sels.iter().filter(|s| s.selected) {
        let name = &sel.suite.name;
        if carried(sel)
            || (!sel.whole && proven(d, &tree, name))
            || skip_for(d, c.task, name, &c.step.name).is_some()
        {
            continue;
        }
        match base_red::wait_for_parser(c, &sel.suite) {
            None => {}
            Some(base_red::ParserWait::Gone) => return,
            Some(base_red::ParserWait::Restart) => {
                again.set(true);
                return;
            }
            Some(base_red::ParserWait::Dropped(cur)) => return c.rerun_under(&cur),
        }
    }
    // A suite with a machine problem holds the step before anything of it runs (decision 4648).
    for sel in sels.iter().filter(|s| s.selected && !s.candidate) {
        // A suite that never makes the step wait is not held either (decision 4756).
        if carried(sel) || sel.suite.may_be_left_to_landing() {
            continue;
        }
        let Ok(suite) = with_project_test(&sel.suite, project_test.as_deref()) else {
            continue;
        };
        let held = suite_hold::before(&suite_hold::Look {
            c,
            who: &who,
            lock: &lock,
            suite: &suite,
            needs: &base_needs(&suite),
            base: &tree.base,
        });
        match held {
            suite_hold::Held::No => {}
            suite_hold::Held::Released => {
                again.set(true);
                return;
            }
            suite_hold::Held::Gone => return,
            suite_hold::Held::Changed(cur) => return c.rerun_under(&cur),
            suite_hold::Held::Failed(cause, reason) => return c.fail_cause(cause, reason),
            // The suite's turn below reports the skip.
            suite_hold::Held::Skipped => {
                if let Some(needs) = &step_needs {
                    if !lease(c, needs.clone()) {
                        return;
                    }
                }
            }
        }
    }
    // Suites whose run needs nothing but `compile` (star's `build-*`) run side by side first,
    // each on its own lease (s345): as many at once as the broker grants `compile` slots. The
    // suites that need nothing go with them (s4259). The loop below then takes their results in
    // order, so reds, debts and notes are as before.
    let mut side: std::collections::HashMap<String, SuiteRun> = Default::default();
    if per_suite {
        // A suite that needs nothing starts early only when its turn would run it as it is: one
        // carried, reused or narrowed there waits for its turn.
        let as_in_turn = |sel: &Sel, suite: Suite| {
            let name = &sel.suite.name;
            let gate = crate::greenreuse::gate_green(&gate_greens, name, &tree.tree);
            if gate.is_some() || carried(sel) {
                return None;
            }
            let paths = since_impact.as_ref().unwrap_or(&impact);
            let ordinary = paths
                .change()
                .filter(|_| !paths.whole(name))
                .and(paths.paths.as_deref());
            let red = reds.get(name);
            match narrow_step(c, &suite, since.as_ref(), red, ordinary) {
                StepNarrow::Whole
                    if crate::blamed_whole::batch_of(&c.task_dir(), name).is_some() =>
                {
                    Some(suite)
                }
                StepNarrow::Whole => {
                    matches!(grouped_whole(c, &suite, red), StepNarrow::Whole).then_some(suite)
                }
                _ => None,
            }
        };
        let first = side_first(
            &c.def,
            &c.step,
            &sels,
            project_test.as_deref(),
            &|n| proven(d, &tree, n),
            &as_in_turn,
        );
        if !first.is_empty() {
            side = run_side_by_side(c, &who, &lock, &first, &tree, None);
        }
    }
    for sel in &sels {
        who.fresh = sel.whole;
        who.candidate = sel.candidate;
        who.trust_base = !sel.candidate;
        let name = sel.suite.name.clone();
        if !sel.selected {
            notes.push(format!("{name}: not run, {}", sel.why));
            outcomes.push((name, SuiteOutcome::NotSelected));
            continue;
        }
        if let Some((_, line)) = excused.as_ref().filter(|(n, _)| *n == name) {
            details.push(line.clone());
            notes.push(line.clone());
            outcomes.push((name, SuiteOutcome::Excused));
            continue;
        }
        let suite = match with_project_test(&sel.suite, project_test.as_deref()) {
            Ok(s) => s,
            Err(why) => return c.fail(why),
        };
        let mut on_wait = environment_wait(c, &name);
        if let Some(g) = (!sel.whole)
            .then(|| crate::greenreuse::gate_green(&gate_greens, &name, &tree.tree))
            .flatten()
        {
            let note = crate::greenreuse::gate_line(&name, g);
            details.push(note.clone());
            notes.push(note);
            d.progress_sub(c.run, &name, None, forget_whole_total);
            outcomes.push((name, SuiteOutcome::Reused));
            continue;
        }
        if let Some(s) = since.as_ref().filter(|_| carried(sel)) {
            let note = format!(
                "{name}: green, carried from the last green test step (step run #{}); nothing changed since touches it ({} paths changed by the task, {} base-only left to landing)",
                s.run,
                s.paths.len(),
                s.base_only
            );
            details.push(note.clone());
            notes.push(note);
            d.progress_sub(c.run, &name, None, forget_whole_total);
            outcomes.push((name, SuiteOutcome::Reused));
            continue;
        }
        if let Some(s) = since.as_ref().filter(|s| s.base_only > 0) {
            let note = format!(
                "{name}: {} paths changed by the task since step run #{}; {} base-only paths left to landing",
                s.paths.len(),
                s.run,
                s.base_only
            );
            details.push(note.clone());
            notes.push(note);
        }
        // The last round before the task fails runs in one go, as every round did before
        // (s1462).
        let fail_first = !sel.whole && !crate::exhausted::is_last_round(c);
        let own_reds: &[String] = reds.get(&name).map_or(&[], Vec::as_slice);
        // Reds run by name first: they are not left to a reused target or the small lane.
        let reds_first = fail_first && reds_fit_first_phase(own_reds);
        // Only the tests this change needs, when the suite says how (s386). The landing batch
        // runs it whole.
        let red_names = reds.get(&name);
        let whole_suite = suite.clone();
        let pick = if sel.whole {
            StepNarrow::Whole
        } else {
            let paths = since_impact.as_ref().unwrap_or(&impact);
            let ordinary = paths
                .change()
                .filter(|_| !paths.whole(&name))
                .and(paths.paths.as_deref());
            narrow_step(c, &suite, since.as_ref(), red_names, ordinary)
        };
        // Run whole or not, the project's test groups say what the testing step runs of it. Not
        // for a suite a landing split blamed: it runs whole to find the red.
        let pick = match pick {
            StepNarrow::Whole if crate::blamed_whole::batch_of(&c.task_dir(), &name).is_none() => {
                grouped_whole(c, &suite, red_names)
            }
            p => p,
        };
        let (suite, groups) = match pick {
            StepNarrow::Run(narrowed, note, groups) => {
                // Said in the closing note too: a narrowed green is not the whole suite's.
                details.push(note.clone());
                notes.push(note);
                // The stored total is the whole suite's size: wrong for a narrowed pick.
                d.progress_sub(c.run, &name, None, forget_whole_total);
                (*narrowed, groups)
            }
            StepNarrow::NotRun(note) => {
                // It runs whole at landing: the step has nothing to prove, and says so.
                details.push(note.clone());
                notes.push(note.clone());
                d.progress_sub(c.run, &name, None, forget_whole_total);
                let outcome = if note.contains(ALL_CREDITED) {
                    SuiteOutcome::Reused
                } else {
                    SuiteOutcome::NotSelected
                };
                outcomes.push((name, outcome));
                continue;
            }
            StepNarrow::Whole => {
                if let Some(b) = crate::blamed_whole::batch_of(&c.task_dir(), &name) {
                    let note = crate::blamed_whole::note(&name, b);
                    details.push(note.clone());
                    notes.push(note);
                }
                (suite, None)
            }
        };
        // A narrowed run of short targets takes the small lane; a whole run never does (s649).
        let small = groups
            .as_deref()
            .filter(|_| !reds_first)
            .and_then(|g| small_run(&who, c, &suite, g));
        let cargo_passes = || {
            cargo_only_passed(
                head_results
                    .iter()
                    .filter(|(s, _)| s.name == CARGO_SUITE)
                    .flat_map(|(_, r)| r.cases.iter())
                    .filter(|c| c.status == mason_testing::Status::Pass)
                    .map(|c| c.name.as_str()),
            )
        };
        // An exit-scripts run that went beside the cargo suite is settled against its result.
        let mut follow_up: Option<FollowUp> = None;
        let ran_beside = match side.remove(&name) {
            Some(r) if runs_changed_exit_scripts(&suite) => {
                match settle_beside_keep(r, &cargo_passes()) {
                    Ok(r) => {
                        record_settled(&who, &c.def, &suite, &tree, &r);
                        Some(r)
                    }
                    // Run after the cargo suite instead: it answers what it passed, and only
                    // what is left runs here (#1962); the first run's passes are kept.
                    Err(left_over) => {
                        let (first, unpassed) = *left_over;
                        let note = format!(
                            "{name}: run again after {CARGO_SUITE}, which did not answer: {}",
                            unpassed.join(", ")
                        );
                        details.push(note.clone());
                        notes.push(note);
                        if let SuiteRun::Done {
                            results: Some(res), ..
                        } = first
                        {
                            let left = exit_left(&res, &unpassed);
                            let note = follow_up_note(&name, &left);
                            details.push(note.clone());
                            notes.push(note);
                            follow_up = Some(FollowUp { first: res, left });
                        }
                        None
                    }
                }
            }
            r => r,
        };
        let mut suite = suite;
        if let Some(f) = &follow_up {
            suite.command = exit_only_command(&suite.command, &f.left.ids);
            suite.shard_command = suite
                .shard_command
                .as_deref()
                .map(|sc| exit_only_command(sc, &f.left.ids));
            suite.narrowed = true;
        }
        let mut reused_whole: Option<usize> = None;
        // No runner unit in time (decision 4756): the suite does not run in this step.
        let mut no_runner = false;
        // The tests an earlier daemon-run run of this tree passed, for this suite and host kind
        // (decision 2864): a whole suite of them is not run, a sharded run leaves them out.
        let mut credit_env: Option<String> = None;
        if per_suite && ran_beside.is_none() {
            c.release_lease();
            if !sel.candidate {
                let kind =
                    match crate::place::place_of(d, &c.project.id, Some(c.task.0), &suite, "suite")
                    {
                        crate::place::Place::GitHub { .. } => Some("github"),
                        crate::place::Place::Node { .. } => Some("node"),
                        crate::place::Place::Local { .. } => None,
                    };
                let credit = kind.and_then(|k| {
                    credit_for(d, &c.project.id, &c.def, &suite, &tree.tree, k, Some(&c.wt))
                        .map(|cr| (k, cr))
                });
                if let Some((kind, cr)) = credit {
                    let planned: Vec<String> = if suite.selected_tests.is_empty() {
                        shard_lists(d, &c.project.id, &suite, 1)
                            .into_iter()
                            .flatten()
                            .collect()
                    } else {
                        suite.selected_tests.clone()
                    };
                    if let Some(run) = all_credited(&cr, &planned) {
                        reused_whole = Some(planned.len());
                        let note = format!(
                            "{name}: every test already green on this tree (run {run}), not run again, build included"
                        );
                        details.push(note.clone());
                        notes.push(note);
                    } else if kind == "github"
                        && crate::remote::shard_command(&suite, &suite.command).is_some()
                    {
                        let names: Vec<String> = cr.names.iter().cloned().collect();
                        let from = cr
                            .listing
                            .as_ref()
                            .map(|(_, r)| format!(" (run {r})"))
                            .unwrap_or_default();
                        let note = format!(
                            "{name}: {} test(s) already green on this tree, not run again{from}",
                            names.len()
                        );
                        details.push(note.clone());
                        notes.push(note);
                        credit_env = Some(crate::remote::skip_env_value(kind, &names));
                    }
                }
            }
            let reused = (!sel.whole && proven(d, &tree, &suite.name)) || reused_whole.is_some();
            if let Some(b) = suite
                .build
                .as_ref()
                .filter(|b| !reused && !built.contains(b))
                // On GitHub or a node the build is the first part of the suite's own command.
                .filter(|_| {
                    !crate::place::place_of(d, &c.project.id, Some(c.task.0), &suite, "suite")
                        .is_off_machine()
                })
            {
                let needs = needs_of(&crate::jobs::build_uses(), None);
                who.env = held_env(c, &needs);
                let wait_from = now_ms();
                let leased = lease_suite(
                    c,
                    needs,
                    &who.check(&name),
                    estimate(&who, &name, "build"),
                    None,
                    &suite,
                    batch_project(&who),
                );
                let build_from = now_ms();
                note_phase(&who, &name, "wait", wait_from, build_from, None);
                match leased {
                    Leased::Gone => return,
                    // Nothing is built; the suite's run below reports the skip.
                    Leased::Skipped | Leased::NoRunner => {}
                    Leased::Got => {
                        let ran = run_build(&who, &suite, b, built.len(), &c.wt);
                        note_phase(&who, &name, "build", build_from, now_ms(), None);
                        c.release_lease();
                        match ran {
                            Built::Gone => return,
                            Built::Red(feedback) => {
                                let err = basered::first_error(base_red::output_of(&feedback));
                                match if sel.candidate {
                                    base_red::Gate::NotBase
                                } else {
                                    base_red::gate(
                                        c,
                                        &who,
                                        &lock,
                                        &whole_suite,
                                        &base_needs(&whole_suite),
                                        &tree.base,
                                        RedKind::Build,
                                        &err,
                                        base_red::output_of(&feedback),
                                        None,
                                    )
                                } {
                                    base_red::Gate::Cleared => {
                                        again.set(true);
                                        return;
                                    }
                                    base_red::Gate::Gone => return,
                                    base_red::Gate::Dropped(cur) => return c.rerun_under(&cur),
                                    base_red::Gate::Excused(line) => {
                                        details.push(line.clone());
                                        notes.push(line);
                                        outcomes.push((name, SuiteOutcome::Excused));
                                        continue;
                                    }
                                    base_red::Gate::Skipped => {
                                        let _ = record_skip_debt(d, c, &name);
                                        notes.push(format!("{name}: skipped by force"));
                                        outcomes.push((name, SuiteOutcome::Skipped));
                                        continue;
                                    }
                                    base_red::Gate::NotBase => {}
                                }
                                let _ = d.store.put_task_step_red(c.task.0, &name, &[]);
                                outcomes.push((name.clone(), SuiteOutcome::Failed));
                                let (v, note) = closing(&outcomes);
                                let _ = d.store.set_closing(c.task.0, v.name(), &note, now_ms());
                                let reason = format!("the build of suite `{name}` is red");
                                return c.conclude(Outcome::Red, reason, Some(feedback));
                            }
                            Built::Network { line, feedback } => {
                                let _ = std::fs::write(
                                    c.task_dir().join("network-failure.txt"),
                                    feedback,
                                );
                                let reason = network_reason(&name, &line);
                                let limit = mason_step_host::memory::is_limit_stop(&line);
                                let held = if limit && !sel.candidate {
                                    suite_hold::stopped(
                                        &suite_hold::Look {
                                            c,
                                            who: &who,
                                            lock: &lock,
                                            suite: &whole_suite,
                                            needs: &base_needs(&whole_suite),
                                            base: &tree.base,
                                        },
                                        suiteproblem::Kind::Limit,
                                        &line,
                                        &reason,
                                    )
                                } else {
                                    suite_hold::Held::No
                                };
                                match held {
                                    suite_hold::Held::No => return c.fail(reason),
                                    suite_hold::Held::Released => {
                                        again.set(true);
                                        return;
                                    }
                                    suite_hold::Held::Gone => return,
                                    suite_hold::Held::Changed(cur) => return c.rerun_under(&cur),
                                    suite_hold::Held::Failed(cause, reason) => {
                                        return c.fail_cause(cause, reason)
                                    }
                                    suite_hold::Held::Skipped => {
                                        let _ = record_skip_debt(d, c, &name);
                                        notes.push(format!("{name}: skipped by force"));
                                        outcomes.push((name, SuiteOutcome::Skipped));
                                        continue;
                                    }
                                }
                            }
                            Built::Ok => built.push(b.clone()),
                        }
                    }
                }
            }
            // A target green on exactly these inputs is left out of the run (s707).
            who.reuse = None;
            let reusable = reused_whole.is_none() && !reds_first;
            if let (Some(g), true) = (groups.as_deref(), reusable) {
                if let Some(plan) = reuse_plan(&who, c, &suite, g) {
                    if let Some(note) = plan.note() {
                        details.push(note.clone());
                        notes.push(note);
                    }
                    if plan.all_reused() {
                        reused_whole = Some(plan.reused.len());
                    } else if !plan.reused.is_empty() {
                        // Targets left out of the run are green already: which of the picked
                        // tests still run is not known, so the selection check does not apply.
                        suite.selected_tests.clear();
                        if let Some(dc) = suite.dev_command.as_deref() {
                            let mut left = crate::scope::Narrow::Targets(plan.groups.clone());
                            // A part of a pick that fits also fits; the command stays as it is
                            // should it not.
                            if let Ok(widened) =
                                fit_narrow(&mut left, |n| crate::scope::expand(dc, n, false).len())
                            {
                                if let Some(note) = widened_note(&name, &widened) {
                                    details.push(note.clone());
                                    notes.push(note);
                                }
                                suite.command = crate::scope::expand(dc, &left, false);
                            }
                        }
                    }
                    who.reuse = Some(Arc::new(plan));
                }
            }
            let mut needs = run_needs(&c.def, &c.step, &suite);
            let mut label = None;
            if let Some(ms) = small {
                let before = needs.amounts.clone();
                needs.amounts = crate::jobs::small_lane(&c.def, needs.amounts);
                if needs.amounts != before {
                    let l = crate::targettimes::label(ms);
                    notes.push(format!(
                        "{name}: {l}: queued for {}",
                        crate::jobs::TEST_SMALL
                    ));
                    label = Some(l);
                }
            }
            who.env = held_env(c, &needs);
            // A skipped suite holds nothing: `run_suite` sees the skip before it runs. Nor does
            // one already green for this exact tree, which `run_suite` reuses without running
            // (s380): it must not wait in the queue to learn that.
            if (sel.whole || !proven(d, &tree, &name)) && reused_whole.is_none() {
                let wait_from = now_ms();
                let leased = lease_suite(
                    c,
                    needs,
                    &who.check(&name),
                    estimate(&who, &name, "run"),
                    label.as_deref(),
                    &suite,
                    batch_project(&who),
                );
                note_phase(&who, &name, "wait", wait_from, now_ms(), None);
                match leased {
                    Leased::Gone => return,
                    Leased::NoRunner => {
                        no_runner = true;
                    }
                    Leased::Got | Leased::Skipped => {}
                }
            }
        }
        cover_from_lease(c, &mut who, &suite);
        // The exit scripts leave out the cargo parts that this step's cargo suite ran (#1291).
        // The cargo suite itself also runs the cargo-only scripts' lines when exit scripts run
        // beside it, and the exit scripts are told which of them passed (#1281).
        let covered;
        let after_cargo = !sel.whole
            && runs_changed_exit_scripts(&suite)
            && cargo_suite_ran(&outcomes, cargo_whole);
        // The cargo-only extras follow the exit suite's own list (decision 1762): those of the
        // scripts that run, and none when none run. `None`: the exit suite keeps its selection.
        let exit_list: Option<Vec<String>> = (suite.name == CARGO_SUITE)
            .then(|| {
                sels.iter()
                    .find(|s| s.selected && !s.whole && runs_changed_exit_scripts(&s.suite))
                    .map(|s| &s.suite)
            })
            .flatten()
            .and_then(|ex| {
                let named = ex.command.starts_with("MASON_EXIT_ONLY=");
                (!named)
                    .then(|| test_step_exit_scripts(c, reds.get(&ex.name)))
                    .flatten()
            });
        let feeds_scripts = !sel.whole
            && suite.name == CARGO_SUITE
            && sels
                .iter()
                .any(|s| s.selected && !s.whole && runs_changed_exit_scripts(&s.suite))
            && exit_list.as_ref().is_none_or(|l| !l.is_empty());
        let runner = if after_cargo || feeds_scripts {
            let mut w = who.clone();
            if after_cargo {
                w.env.push((TESTS_ALREADY_RAN_ENV.into(), "1".into()));
                let passed = cargo_only_passed(
                    head_results
                        .iter()
                        .filter(|(s, _)| s.name == CARGO_SUITE)
                        .flat_map(|(_, r)| r.cases.iter())
                        .filter(|c| c.status == mason_testing::Status::Pass)
                        .map(|c| c.name.as_str()),
                );
                if !passed.is_empty() {
                    w.env.push((CARGO_ONLY_PASSED_ENV.into(), passed.join(" ")));
                }
            }
            if feeds_scripts {
                w.env.push((CARGO_ONLY_EXTRAS_ENV.into(), "1".into()));
            }
            covered = w;
            &covered
        } else {
            &who
        };
        let with_scripts;
        let run_suite_def = if feeds_scripts {
            let mut s2 = suite.clone();
            let only = exit_list.as_ref().map(|l| l.join(" "));
            s2.command = with_cargo_only_for(&suite.command, only.as_deref());
            with_scripts = s2;
            &with_scripts
        } else {
            &suite
        };
        let runs_here = ran_beside.is_none() && reused_whole.is_none();
        // The task's own reds run first in each shard of the main run (decision 2752). The last
        // round runs in one go, so the base check sees a complete run.
        let first_names: Vec<String> = if fail_first && runs_here {
            let known: Vec<String> = crate::knownred::known_for(&d.store, &name)
                .into_iter()
                .map(|k| k.test)
                .collect();
            first_list(own_reds, &known)
        } else {
            vec![]
        };
        let first_runner;
        // A run with no shard command has no first mechanism: it runs the pick in one go and
        // its runner is not given the list (decision 2752).
        let main_runner = if first_names.is_empty()
            || crate::remote::shard_command(&suite, &suite.command).is_none()
        {
            runner
        } else {
            let mut w = runner.clone();
            w.env.push((
                crate::remote::FIRST_TESTS_ENV.into(),
                first_names.join("\n"),
            ));
            let note = format!(
                "{name}: fail-first: {} own red(s) run first in each shard",
                first_names.len()
            );
            details.push(note.clone());
            notes.push(note);
            first_runner = w;
            &first_runner
        };
        let skip_runner;
        let main_runner = match credit_env.as_ref().filter(|_| runs_here) {
            Some(v) => {
                let mut w = main_runner.clone();
                w.env
                    .push((crate::remote::SKIP_TESTS_ENV.into(), v.clone()));
                skip_runner = w;
                &skip_runner
            }
            None => main_runner,
        };
        let round_started = std::time::Instant::now();
        let mut whole_again = false;
        let ran = match ran_beside {
            Some(r) => r,
            None if no_runner => left_to_landing(&name, "no GitHub runner in time"),
            None if reused_whole.is_some() => SuiteRun::Done {
                outcome: SuiteOutcome::Reused,
                results: None,
                notes: vec![],
            },
            None => {
                // Exit scripts start now, on their own lease, while the cargo suite runs (#1582).
                let beside = (!sel.whole
                    && suite.name == CARGO_SUITE
                    && per_suite
                    && !proven(d, &tree, &name))
                .then(|| {
                    exit_beside(
                        c,
                        &tree,
                        &sels,
                        project_test.as_deref(),
                        since.as_ref(),
                        &reds,
                        &outcomes,
                        &side,
                    )
                })
                .flatten();
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let mut run_cargo = || {
                    run_suite(
                        main_runner,
                        &c.project.path,
                        &lock,
                        &c.def,
                        run_suite_def,
                        &c.wt,
                        &tree,
                        &mut on_wait,
                    )
                };
                let lights: Vec<Suite> = if !sel.whole && suite.name == CARGO_SUITE && per_suite {
                    light_beside(
                        &c.def,
                        &c.step,
                        &sels,
                        project_test.as_deref(),
                        &outcomes,
                        &side,
                        &|n| proven(d, &tree, n),
                    )
                    .into_iter()
                    .filter(|l| {
                        let name = &l.name;
                        let keeps = since.as_ref().is_some_and(|s| {
                            (!s.paths.is_empty() || s.base_only > 0)
                                && since_keeps_green(&c.def, l, &s.paths, reds.contains_key(name))
                        });
                        !keeps
                    })
                    .filter_map(|l| {
                        match narrow_step(c, &l, since.as_ref(), reds.get(&l.name), None) {
                            StepNarrow::Whole => Some(l),
                            StepNarrow::Run(narrowed, _, None) => Some(*narrowed),
                            StepNarrow::Run(_, _, Some(_)) | StepNarrow::NotRun(_) => None,
                        }
                    })
                    .collect()
                } else {
                    vec![]
                };
                let mut ran = if beside.is_none() && lights.is_empty() {
                    run_cargo()
                } else {
                    let (phased, others) = run_beside(
                        &stop,
                        run_cargo,
                        |p| {
                            let done = matches!(p, SuiteRun::Done { .. });
                            // Nothing more runs in the cargo suite's slot: give it back before
                            // the wait for the runs beside, which may be waiting for it (#4145).
                            if done {
                                give_back_slot(c);
                            }
                            !done
                        },
                        || {
                            std::thread::scope(|sc| {
                                let exit = beside.as_ref().map(|es| {
                                    sc.spawn(|| {
                                        let mut w = who.clone();
                                        w.stop = Some(stop.clone());
                                        let r = run_exit_beside(
                                            !suite.narrowed,
                                            c,
                                            &w,
                                            &lock,
                                            es,
                                            &tree,
                                        );
                                        (es.name.clone(), r)
                                    })
                                });
                                let mut got = if lights.is_empty() {
                                    std::collections::HashMap::new()
                                } else {
                                    run_side_by_side(c, &who, &lock, &lights, &tree, Some(&stop))
                                };
                                if let Some(h) = exit {
                                    if let Ok((n, r)) = h.join() {
                                        got.insert(n, r);
                                    }
                                }
                                got
                            })
                        },
                    );
                    side.extend(others);
                    phased
                };
                // A narrowed run that executed no tests (the pick was a base class, say) says
                // nothing about the change: run the suite whole once instead of going red.
                // A filtered run that ran nothing says only that: it never widens to what the
                // groups left out.
                if !suite.left_out.is_empty() && narrow_vacuous(&ran) {
                    let note = format!("{name}: nothing in this step's groups ran");
                    details.push(note.clone());
                    notes.push(note);
                    ran = SuiteRun::Done {
                        outcome: SuiteOutcome::NotSelected,
                        results: None,
                        notes: vec![],
                    };
                }
                if suite.narrowed
                    && suite.left_out.is_empty()
                    && follow_up.is_none()
                    && !whole_suite.narrowed
                    && narrow_vacuous(&ran)
                    && ((groups.is_none() && whole_suite.narrow.is_some())
                        || (whole_suite.narrow_packages && !suite.selected_tests.is_empty()))
                {
                    let note = format!(
                        "{name}: the narrowed filters matched no tests (`{}`); ran {name} whole",
                        suite.command
                    );
                    details.push(note.clone());
                    notes.push(note);
                    whole_again = true;
                    let mut again = who.clone();
                    again.id_prefix.push('w');
                    ran = run_suite(
                        &again,
                        &c.project.path,
                        &lock,
                        &c.def,
                        &whole_suite,
                        &c.wt,
                        &tree,
                        &mut on_wait,
                    );
                }
                // Scripts that never started (`not run: out of time`) are unfinished, not red:
                // run the suite again, which runs only those not yet run for this tree, while
                // each pass reaches more of them (as landing does, #2492).
                let mut left: Option<usize> = None;
                let mut passes = 0;
                while let SuiteRun::Product { failing, .. } = &ran {
                    let before = unrun_only(failing);
                    if before == 0
                        || passes >= MAX_CONTINUE_PASSES
                        || left.is_some_and(|l| before >= l)
                    {
                        break;
                    }
                    passes += 1;
                    left = Some(before);
                    let mut again = runner.clone();
                    again.id_prefix.push_str(&format!("c{passes}"));
                    ran = run_suite(
                        &again,
                        &c.project.path,
                        &lock,
                        &c.def,
                        run_suite_def,
                        &c.wt,
                        &tree,
                        &mut on_wait,
                    );
                }
                // Stopped at its time limit with no failure of the task's own, or only of tests
                // still running at the kill: what did not finish runs once, and a second stop
                // is no result (decision 3834, 4802).
                let cut = runner
                    .cut
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&name);
                if let (Some(cut), SuiteRun::Product { failing, .. }) = (cut, &ran) {
                    if only_running_at_kill(failing, &cut.log) {
                        let (rerun, said) = cut_rerun_suite(
                            &who,
                            c,
                            &whole_suite,
                            run_suite_def,
                            groups.as_deref(),
                            &cut,
                        );
                        let said = format!("{name}: {said}");
                        details.push(said.clone());
                        notes.push(said);
                        let mut again = runner.clone();
                        again.id_prefix.push_str("cut");
                        again.reuse = None;
                        ran = run_suite(
                            &again,
                            &c.project.path,
                            &lock,
                            &c.def,
                            &rerun,
                            &c.wt,
                            &tree,
                            &mut on_wait,
                        );
                        let second = again
                            .cut
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&name);
                        match (&mut ran, second) {
                            (SuiteRun::Product { failing, .. }, Some(second))
                                if only_running_at_kill(failing, &second.log) =>
                            {
                                return c.fail_cause(
                                    FailCause::CheckNoResult,
                                    cut_twice_reason(&name, &cut, &second),
                                );
                            }
                            (SuiteRun::Done { outcome, notes, .. }, _) => {
                                if !cut.set_aside.is_empty() {
                                    if matches!(outcome, SuiteOutcome::Proven | SuiteOutcome::Flaky)
                                    {
                                        *outcome = SuiteOutcome::Excused;
                                    }
                                    notes.push(format!(
                                        "{name}: excused, set aside in the cut-off run: {}",
                                        cut.set_aside.join(", ")
                                    ));
                                }
                                // Runs stopped beside the cut run have no answer: they run in
                                // their turn.
                                side.retain(|_, r| !matches!(r, SuiteRun::Gone));
                            }
                            _ => {}
                        }
                    }
                }
                ran
            }
        };
        // Still unrun after the continue passes: no result (infrastructure), never a red round.
        if let SuiteRun::Product { failing, .. } = &ran {
            if unrun_only(failing) > 0 {
                return c.fail_cause(FailCause::CheckNoResult, unrun_reason(&name, failing));
            }
        }
        let red = matches!(ran, SuiteRun::Product { .. });
        if runs_here && red {
            // The separate fail-first phase is gone (decision 2752): `phase1_ms` stays null so
            // the report reads old and new rows alike.
            let _ = d.store.put_round_phase(&mason_store::RoundPhase {
                project: c.project.id.clone(),
                task: c.task.0,
                suite: name.clone(),
                round: c.run.0,
                phase1_ms: None,
                red_first: false,
                saved_ms: None,
                first_red_ms: Some(round_started.elapsed().as_millis() as u64),
                at_ms: now_ms(),
            });
        }
        if let Some(plan) = who.reuse.take() {
            reuse_plans.insert(name.clone(), plan);
        }
        if per_suite {
            c.release_lease();
        }
        match ran {
            SuiteRun::Gone => return,
            // Not a red round: the step fails outside the code, and is retried (#1185).
            SuiteRun::Network { line, feedback } => {
                let _ = std::fs::write(c.task_dir().join("network-failure.txt"), feedback);
                // A stop that is the machine's and not this change's, when unrelated tasks meet
                // it too: the task waits for it (decision 4648).
                let limit = mason_step_host::memory::is_limit_stop(&line);
                let machine = line.strip_prefix(INFRA_MARK);
                if !sel.candidate && (limit || machine.is_some()) {
                    let kind = if limit {
                        suiteproblem::Kind::Limit
                    } else {
                        suiteproblem::Kind::NoResult
                    };
                    let held = suite_hold::stopped(
                        &suite_hold::Look {
                            c,
                            who: &who,
                            lock: &lock,
                            suite: &whole_suite,
                            needs: &base_needs(&whole_suite),
                            base: &tree.base,
                        },
                        kind,
                        machine.unwrap_or(&line),
                        &network_reason(&name, &line),
                    );
                    match held {
                        suite_hold::Held::No => {}
                        suite_hold::Held::Released => {
                            again.set(true);
                            return;
                        }
                        suite_hold::Held::Gone => return,
                        suite_hold::Held::Changed(cur) => return c.rerun_under(&cur),
                        suite_hold::Held::Failed(cause, reason) => {
                            return c.fail_cause(cause, reason)
                        }
                        suite_hold::Held::Skipped => {
                            if let Some(needs) = &step_needs {
                                if !lease(c, needs.clone()) {
                                    return;
                                }
                                cover_from_lease(c, &mut who, &suite);
                            }
                            let _ = record_skip_debt(d, c, &name);
                            notes.push(format!("{name}: skipped by force"));
                            outcomes.push((name, SuiteOutcome::Skipped));
                            continue;
                        }
                    }
                }
                // It would pass its memory limit again: not retried, and the reason says where.
                if mason_step_host::memory::is_limit_stop(&line) {
                    return c.fail_cause(FailCause::MemoryLimit, network_reason(&name, &line));
                }
                // develop's answer never came: a check without a result, outside the code.
                if line.starts_with(BASE_UNKNOWN_MARK) || line.starts_with(INFRA_MARK) {
                    return c.fail_cause(FailCause::CheckNoResult, network_reason(&name, &line));
                }
                return c.fail(network_reason(&name, &line));
            }
            SuiteRun::Done {
                outcome,
                results,
                notes: n,
            } => {
                if outcome == SuiteOutcome::Skipped {
                    let _ = record_skip_debt(d, c, &name);
                }
                if !matches!(outcome, SuiteOutcome::Proven | SuiteOutcome::Reused) {
                    details.extend(n.clone());
                } else {
                    // What a lost host's run left reusable is said in the closing note (#621).
                    details.extend(
                        n.iter()
                            .filter(|x| x.contains(": lost host after "))
                            .cloned(),
                    );
                }
                notes.extend(n);
                let results = match (results, follow_up.take()) {
                    (Some(second), Some(f)) => {
                        let flaky = flaky_after_follow_up(&f.first, &second);
                        if !flaky.is_empty() {
                            for t in &flaky {
                                let _ = d.store.record_flaky_in(
                                    &name,
                                    t,
                                    who.task.map_or(0, |t| t.0 .0),
                                    Some(&who.project),
                                    now_ms(),
                                    !who.own_files.is_empty()
                                        && !gates::own_failing(
                                            std::slice::from_ref(t),
                                            &who.own_files,
                                            None,
                                        )
                                        .is_empty(),
                                );
                            }
                            notes.push(format!(
                                "{name}: flaky, passed on the follow-up run: {}",
                                flaky.join(", ")
                            ));
                        }
                        Some(merge_follow_up(&f.first, &second, &f.left.ids))
                    }
                    (r, _) => r,
                };
                if let Some(r) = results {
                    if runs_changed_exit_scripts(&suite) {
                        let n = from_cargo_count(r.cases.iter().map(|c| c.name.as_str()));
                        notes.extend(from_cargo_note(&name, n));
                    }
                    head_results.push((sel.suite.clone(), r));
                }
                if name == CARGO_SUITE {
                    cargo_whole = whole_again || !suite.narrowed;
                }
                outcomes.push((name, outcome));
            }
            SuiteRun::Product {
                feedback,
                failing,
                red,
            } => {
                // The parser changed on the base while the suite ran: this red says only that
                // it is not approved. The step starts over and waits for that.
                if base_red::unapproved_parser(c, &sel.suite).is_some() {
                    again.set(true);
                    return;
                }
                // A suite the current definition has changed is rerun under it first (s211): a
                // red of the old one is not compared with the base.
                let compare = !sel.candidate && c.rerun_due(&name).is_none();
                if let (true, Some((kind, err))) = (compare, red) {
                    // The base runs the suite whole: a narrowed command says nothing about it.
                    let gate = base_red::gate(
                        c,
                        &who,
                        &lock,
                        &whole_suite,
                        &base_needs(&whole_suite),
                        &tree.base,
                        kind,
                        &err,
                        base_red::output_of(&feedback),
                        None,
                    );
                    match gate {
                        base_red::Gate::Cleared => {
                            again.set(true);
                            return;
                        }
                        base_red::Gate::Gone => return,
                        base_red::Gate::Dropped(cur) => return c.rerun_under(&cur),
                        _ => {}
                    }
                    // The check gave the step's lease back; the step goes on with it.
                    if let Some(needs) = &step_needs {
                        if !lease(c, needs.clone()) {
                            return;
                        }
                        cover_from_lease(c, &mut who, &suite);
                    }
                    match gate {
                        base_red::Gate::Skipped => {
                            let _ = record_skip_debt(d, c, &name);
                            notes.push(format!("{name}: skipped by force"));
                            outcomes.push((name, SuiteOutcome::Skipped));
                            continue;
                        }
                        base_red::Gate::Excused(line) => {
                            details.push(line.clone());
                            notes.push(line);
                            outcomes.push((name, SuiteOutcome::Excused));
                            continue;
                        }
                        _ => {}
                    }
                }
                let mut reason = format!("suite `{name}` is red");
                let mut feedback = feedback;
                // What failed is kept for the last round, counted across tasks, and on the
                // last round run at the merge base (s282).
                if !sel.candidate && !failing.is_empty() {
                    crate::exhausted::record_round(c, &failing);
                    let repeated = crate::exhausted::record_persistent(c, &name, &failing);
                    let cmd_for = |t: &[String]| match &suite.rerun {
                        Some(tpl) => tpl.replace(
                            "{tests}",
                            &t.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" "),
                        ),
                        None => suite.command.clone(),
                    };
                    // The suite's own lease and device are gone by now: a suite with an
                    // environment runs at the base on one too, brought up before the base
                    // runs and torn down after, as its own attempts are.
                    let at_base = |tests: &[String], check: crate::exhausted::BaseCheck| {
                        let dev = lease_dev(&who, &c.def, &suite);
                        let up = match &dev {
                            Ok(dv) => env_up(&who, &c.def, &suite, &c.wt, dv.as_ref()),
                            Err(()) => Err("no device is free for it".to_string()),
                        };
                        let ex = match up {
                            Ok(()) => {
                                let id = dev
                                    .as_ref()
                                    .ok()
                                    .and_then(|x| dev_id(x.as_ref()))
                                    .map(str::to_string);
                                let on_dev = |t: &[String]| {
                                    lifecycle::with_device(&cmd_for(t), id.as_deref())
                                };
                                check(&on_dev)
                            }
                            Err(why) => crate::exhausted::Exhausted {
                                why: Some(format!(
                                    "could not check at the base: `{}` ({why})",
                                    tests.join("`, `")
                                )),
                                ..Default::default()
                            },
                        };
                        if let Ok(dv) = &dev {
                            env_down(&who, &c.def, &suite, &c.wt, dv.as_ref());
                        }
                        ex
                    };
                    if !crate::exhausted::is_last_round(c) && !repeated.is_empty() {
                        // Failing in many tasks is not proof: known red only if red at the
                        // base too (s416).
                        at_base(&repeated, &|on_dev| {
                            crate::exhausted::repeated_at_base(
                                c,
                                &name,
                                suite.build.as_deref(),
                                on_dev,
                                &repeated,
                            )
                        });
                    }
                    if crate::exhausted::is_last_round(c) {
                        let ex = at_base(&failing, &|on_dev| {
                            crate::exhausted::on_last_round(
                                c,
                                &name,
                                suite.build.as_deref(),
                                on_dev,
                                &failing,
                            )
                        });
                        let left = failing.iter().any(|t| !ex.excused.contains(t));
                        if !ex.excused.is_empty() && !left && ex.why.is_none() {
                            // Red at the base too: in the ledger now, and the step goes on.
                            let mut n = vec![format!(
                                "{name}: excused on the last round, red at the merge base too"
                            )];
                            n.extend(ex.lines);
                            details.extend(n.clone());
                            notes.extend(n);
                            outcomes.push((name, SuiteOutcome::Excused));
                            continue;
                        }
                        if let Some(w) = ex.why {
                            reason = format!("{reason}; {w}");
                            feedback = format!("{feedback}\nChecked at the base: {w}\n");
                        }
                    }
                }
                let _ = d.store.put_task_step_red(c.task.0, &name, &failing);
                outcomes.push((name.clone(), SuiteOutcome::Failed));
                let (v, note) = closing(&outcomes);
                let _ = d.store.set_closing(c.task.0, v.name(), &note, now_ms());
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
        }
    }

    who.fresh = false;
    who.candidate = false;
    who.trust_base = true;
    // The optional gates run suites of their own: hold what the whole step needs for them.
    // `repeat_new` takes its own leases, and only when it has something to run.
    if per_suite && c.step.gates.iter().any(|g| g != REPEAT_NEW) {
        let all = needs_for_plan(c, &chosen);
        who.env = held_env(c, &all);
        if !lease(c, all) {
            return;
        }
    }
    // The optional gates, over what the suites found.
    if let Some(feedback) = gates_failed(c, &who, &base, &head_results, &mut notes) {
        let (v, note) = closing(&outcomes);
        let _ = d.store.set_closing(
            c.task.0,
            v.name(),
            &format!("{note}; {}", feedback.lines().next().unwrap_or("")),
            now_ms(),
        );
        return c.conclude(Outcome::Red, "a gate failed".into(), Some(feedback));
    }
    if c.step.gates.iter().any(|g| g == REPEAT_NEW) {
        let step = RepeatStep {
            c,
            who: &who,
            lock: &lock,
            tree: &tree,
            per_suite,
            project_test: project_test.as_deref(),
            reuse_plans: &reuse_plans,
        };
        match repeat_new(&step, &head_results, &mut notes, &mut details) {
            Repeat::Pass => {}
            Repeat::Gone => return,
            Repeat::Red { reason, feedback } => {
                let (v, note) = closing(&outcomes);
                let _ =
                    d.store
                        .set_closing(c.task.0, v.name(), &format!("{note}; {reason}"), now_ms());
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
        }
    }

    // The CI jobs the landing batch sent this task back for (decision 1329): the suites above
    // do not include them, so run them on GitHub now.
    if !crate::batch_jobs::gate(c, &mut notes) {
        return;
    }

    let (verdict, note) = closing(&outcomes);
    let note = if details.is_empty() {
        note
    } else {
        format!("{note} [{}]", details.join("; "))
    };
    let _ = d
        .store
        .set_closing(c.task.0, verdict.name(), &note, now_ms());
    let _ = std::fs::write(c.task_dir().join("test-notes.txt"), notes.join("\n"));
    let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
    crate::blamed_whole::clear(&c.task_dir());
    let _ = Closing::Verified; // (the verdict is recorded; it never blocks a green step)
                               // The next test step of this task starts from this tree (#1289).
    let _ = d
        .store
        .put_task_step_green(c.task.0, &tree.tree, &tree.base, c.run.0, now_ms());
    c.green();
}

/// What the step's lease covers for a run of `suite` that falls back to this machine.
fn cover_from_lease(c: &Ctx, who: &mut Who, suite: &Suite) {
    let held = c.lease.lock().unwrap_or_else(|e| e.into_inner());
    who.cover.giver = held.as_ref().map(|l| l.giver());
    who.cover.runners = held.as_ref().and_then(|l| l.granted_runners());
    // A step lease that holds the suite's needs covers a fallback run here: it must not
    // queue for the same slots again (#2163).
    let wanted = run_needs(&c.def, &c.step, suite);
    who.cover.covered = held
        .as_ref()
        .is_some_and(|l| l.shortfall(&wanted.amounts).is_empty());
}

/// Run the suite at the base with the change's test files laid over it.
pub(super) fn run_new_tests_at_base(
    c: &Ctx,
    who: &Who,
    suite: &Suite,
    base: &str,
    dev: Option<&Dev>,
) -> Option<Results> {
    let wt = who.log_dir.join(format!("negctl-{}", suite.name));
    let lock = c.d.repo_lock(c.project_id);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
        git::run(
            &c.project.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
        )
        .ok()?;
    }
    if let Err(e) = crate::jobs::setup_own_checkout(&c.def, &wt) {
        tracing::warn!("negative control of {} at {base}: {e}", suite.name);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
        return None;
    }
    let result = (|| {
        let changed = git::run(&c.wt, &["diff", "--name-only", &format!("{base}..HEAD")]).ok()?;
        for p in changed
            .lines()
            .filter(|p| gates::is_test_path(p, &suite.test_paths))
        {
            let from = c.wt.join(p);
            let to = wt.join(p);
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if from.exists() {
                let _ = std::fs::copy(&from, &to);
            }
        }
        env_up(who, &c.def, suite, &wt, dev).ok()?;
        if let Some(f) = &suite.results_file {
            remove_results(&wt, f);
        }
        let ran = run_hosted(
            &c.d,
            &who.project,
            &format!("{}-n-{}", who.id_prefix, suite.name),
            &crate::jobs::pty_wrap(
                suite.pty,
                &lifecycle::with_device(&suite.command, dev_id(dev)),
            ),
            &wt,
            suite.timeout.unwrap_or(Duration::from_secs(1800)),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            base_run_place(who, suite),
            &who.cover,
        )
        .ok()?;
        Some(judge_ran_with(suite, &ran, &wt, who.plugin_parser(suite).as_deref()).results)
    })();
    env_down(who, &c.def, suite, &wt, dev);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
    }
    result
}

/// The gate that runs a change's new tests again.
pub(super) const REPEAT_NEW: &str = "repeat_new";

pub(super) type ReusePlans = std::collections::HashMap<String, Arc<crate::reuse::Plan>>;

/// What the `repeat_new` gate needs of the test step it runs in.
pub(super) struct RepeatStep<'a> {
    pub(super) c: &'a Ctx,
    pub(super) who: &'a Who,
    pub(super) lock: &'a crate::daemon::RepoLock,
    pub(super) tree: &'a Tree,
    pub(super) per_suite: bool,
    pub(super) project_test: Option<&'a str>,
    pub(super) reuse_plans: &'a ReusePlans,
}

pub(super) enum Repeat {
    Pass,
    /// The task or its step run is gone.
    Gone,
    Red {
        reason: String,
        feedback: String,
    },
}

impl RepeatStep<'_> {
    /// Hold what `suite`'s own run holds, when the step queues suite by suite (otherwise it
    /// holds its lease already). Returns the identity the runs under that lease use.
    fn hold(&self, suite: &Suite) -> Result<Who, Leased> {
        let mut who = self.who.clone();
        who.reuse = None;
        if self.per_suite {
            self.c.release_lease();
            let needs = run_needs(&self.c.def, &self.c.step, suite);
            who.env = held_env(self.c, &needs);
            match lease_suite(
                self.c,
                needs,
                &who.check(&suite.name),
                None,
                None,
                suite,
                batch_project(&who),
            ) {
                Leased::Got => {}
                other => return Err(other),
            }
        }
        let held = self.c.lease.lock().unwrap_or_else(|e| e.into_inner());
        who.cover.giver = held.as_ref().map(|l| l.giver());
        who.cover.runners = held.as_ref().and_then(|l| l.granted_runners());
        drop(held);
        Ok(who)
    }

    fn release(&self) {
        if self.per_suite {
            self.c.release_lease();
        }
    }

    /// The tests of `head` that the base does not have. The base's names come from a stored
    /// baseline when there is one. Without one, a suite the step narrows is not run whole at the
    /// base for this: its new tests are the `#[test]` fns the diff adds. Any other suite is run
    /// at the base, as `negative_control` does.
    fn new_in(
        &self,
        suite: &Suite,
        head: &Results,
        notes: &mut Vec<String>,
    ) -> Result<Vec<String>, Leased> {
        let d = &self.c.d;
        let base = &self.tree.base;
        let hash = suite_def_hash(&self.c.def, suite);
        let stored = d
            .store
            .baseline(base, &suite.name)
            .ok()
            .flatten()
            .map(|(_, names)| names)
            .or_else(|| {
                reusable_baseline(
                    &d.store,
                    &self.c.project.path,
                    &self.c.def,
                    suite,
                    &hash,
                    base,
                )
                .map(|b| b.2)
            })
            .filter(|n| !n.is_empty());
        let names = match stored {
            Some(n) => n,
            None if suite.narrow_packages || suite.narrow.is_some() => {
                let added = match crate::newtests::in_range(&self.c.wt, base, "HEAD") {
                    Ok(a) => a.names(),
                    Err(e) => {
                        notes.push(format!(
                            "{REPEAT_NEW}: `{}` skipped, the change's diff cannot be read: {e}",
                            suite.name
                        ));
                        return Ok(vec![]);
                    }
                };
                return Ok(head
                    .names()
                    .into_iter()
                    .filter(|n| {
                        n.rsplit("::")
                            .next()
                            .is_some_and(|last| added.iter().any(|a| a == last))
                    })
                    .collect());
            }
            None => {
                let who = self.hold(suite)?;
                let found = lease_dev(&who, &self.c.def, suite).ok().and_then(|dev| {
                    baseline(
                        &who,
                        &self.c.project.path,
                        &self.c.def,
                        suite,
                        base,
                        self.lock,
                        dev.as_ref(),
                    )
                });
                self.release();
                match found {
                    Some((_, n)) if !n.is_empty() => n,
                    _ => {
                        notes.push(format!(
                            "{REPEAT_NEW}: `{}` skipped, the base's test names could not be read",
                            suite.name
                        ));
                        return Ok(vec![]);
                    }
                }
            }
        };
        Ok(gates::new_tests(head, &names))
    }
}

/// After a green run, run the tests the change added again through each suite's `rerun`
/// template, as many times as [`gates::repeat_count`] gives their duration. A test that fails a
/// repetition is flaky: recorded as a flake, then noted (report) or red (enforce). What did not
/// finish is logged and never red.
pub(super) fn repeat_new(
    step: &RepeatStep,
    results: &[(Suite, Results)],
    notes: &mut Vec<String>,
    details: &mut Vec<String>,
) -> Repeat {
    let c = step.c;
    let mode = c.step.repeat_new.unwrap_or_default();
    // The new tests that passed, per suite, with what each took.
    let mut suites: Vec<Suite> = vec![];
    let mut new: Vec<((usize, String), Option<u64>)> = vec![];
    for (suite, head) in results {
        let suite = match with_project_test(suite, step.project_test) {
            Ok(s) => s,
            Err(why) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped, {why}", suite.name));
                continue;
            }
        };
        if suite.rerun.is_none() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` skipped, it has no `rerun` template",
                suite.name
            ));
            continue;
        }
        let found = match step.new_in(&suite, head, notes) {
            Ok(f) => f,
            Err(Leased::Gone) => return Repeat::Gone,
            Err(_) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped by force", suite.name));
                continue;
            }
        };
        // A quarantined test is already known to flake and decides nothing.
        let quarantined: Vec<String> = crate::knownred::known_for(&c.d.store, &suite.name)
            .into_iter()
            .map(|k| k.test)
            .collect();
        let at = suites.len();
        let mut seen = std::collections::BTreeSet::new();
        for name in found {
            if quarantined.contains(&name) {
                continue;
            }
            let cases: Vec<_> = head.cases.iter().filter(|x| x.name == name).collect();
            // Only a test the suite's run passed can pass and then fail.
            let passed = cases
                .iter()
                .any(|x| x.status == mason_testing::Status::Pass)
                && !cases
                    .iter()
                    .any(|x| matches!(x.status, mason_testing::Status::Fail(_)));
            if passed && seen.insert(name.clone()) {
                new.push(((at, name), cases.iter().filter_map(|x| x.ms).max()));
            }
        }
        suites.push(suite);
    }
    if new.is_empty() {
        return Repeat::Pass;
    }
    let plan = gates::plan_repeats(&new);
    if plan.bulk {
        let note = format!(
            "{REPEAT_NEW}: skipped, a bulk change adds {} new tests (more than {})",
            new.len(),
            gates::REPEAT_MAX_TESTS
        );
        details.push(note.clone());
        notes.push(note);
        return Repeat::Pass;
    }
    if !plan.excluded.is_empty() {
        let list: Vec<&str> = plan.excluded.iter().map(|(_, n)| n.as_str()).collect();
        notes.push(format!(
            "{REPEAT_NEW}: not repeated, slower than 5 minutes or with no recorded duration: {}",
            list.join(", ")
        ));
    }
    // The ceiling counts the time repetitions run, not the time spent queueing for a slot.
    let mut left = gates::REPEAT_CEILING;
    let mut reds: Vec<String> = vec![];
    let mut logs = String::new();
    for (at, suite) in suites.iter().enumerate() {
        let runs: Vec<(String, u32)> = plan
            .runs
            .iter()
            .filter(|((s, _), _)| *s == at)
            .map(|((_, n), times)| (n.clone(), *times))
            .collect();
        if runs.is_empty() {
            continue;
        }
        if left.is_zero() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` not repeated, the {} s ceiling was reached; inconclusive",
                suite.name,
                gates::REPEAT_CEILING.as_secs()
            ));
            continue;
        }
        let who = match step.hold(suite) {
            Ok(w) => w,
            Err(Leased::Gone) => return Repeat::Gone,
            Err(_) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped by force", suite.name));
                continue;
            }
        };
        let ran = run_repetitions(step, &who, suite, &runs, &mut left);
        step.release();
        let Some(ran) = ran else {
            return Repeat::Gone;
        };
        let verdict = gates::repeated(&runs, &ran.results);
        if !verdict.unfinished.is_empty() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` inconclusive, {}: not every repetition ran of {}",
                suite.name,
                ran.stopped
                    .as_deref()
                    .unwrap_or("a repetition did not report them"),
                verdict.unfinished.join(", ")
            ));
        }
        let finished = runs.len() - verdict.unfinished.len() - verdict.flaky.len();
        if finished > 0 {
            notes.push(format!(
                "{REPEAT_NEW}: `{}`: {finished} new test(s) passed every repetition",
                suite.name
            ));
        }
        if verdict.flaky.is_empty() {
            continue;
        }
        let names: Vec<String> = verdict.flaky.iter().map(|(t, _)| t.clone()).collect();
        for t in &names {
            let _ = c.d.store.record_flaky_in(
                &suite.name,
                t,
                c.task.0,
                c.d.task_project_name(c.task).as_deref(),
                now_ms(),
                true,
            );
        }
        crate::autoquarantine::consider(&c.d, c.project_id, &suite.name, &names);
        let project = c.d.task_project_name(c.task).unwrap_or_default();
        // New tests of a `warn` group alone are a warning, whatever the mode.
        let warned = crate::test_groups::all_warn(&c.d, &project, &suite.name, &names);
        if warned {
            let note = format!("{REPEAT_NEW}: {}", crate::warnred::note(&names));
            details.push(note.clone());
            notes.push(note);
            continue;
        }
        match mode {
            RepeatMode::Report => {
                for t in &names {
                    let note = format!("{REPEAT_NEW}: flaky new test: {t} (report only)");
                    details.push(note.clone());
                    notes.push(note);
                }
            }
            RepeatMode::Enforce => {
                // The suite's green proves nothing now: no later round may stand on it.
                let _ =
                    c.d.store
                        .forget_suite_green(c.task.0, &step.tree.tree, &suite.name);
                let _ = c.d.store.put_task_step_red(c.task.0, &suite.name, &names);
                let mut quoted = std::collections::BTreeSet::new();
                for (test, rep) in &verdict.flaky {
                    reds.push(format!("flaky new test: {test}"));
                    logs.push_str(&format!(
                        "`{test}` of suite `{}` passed in the suite's run and failed repetition {rep}.\n",
                        suite.name
                    ));
                    let i = *rep as usize - 1;
                    if let (true, Some((path, output))) = (quoted.insert(i), ran.logs.get(i)) {
                        if let Some(p) = step.reuse_plans.get(&suite.name) {
                            p.record_red(&c.d.store, output, &step.tree.tree, c.task.0, now_ms());
                        }
                        logs.push_str(&format!(
                            "Log of repetition {rep} ({}):\n{}\n",
                            path.display(),
                            tail(output, 40)
                        ));
                    }
                }
            }
        }
    }
    if reds.is_empty() {
        return Repeat::Pass;
    }
    Repeat::Red {
        reason: reds.join("; "),
        feedback: format!(
            "{}\nThese tests are new in this change and do not pass every time. Make them deterministic.\n{logs}",
            reds.join("\n")
        ),
    }
}

/// The repetitions that ran of one suite's new tests.
pub(super) struct Repetitions {
    pub(super) results: Vec<Results>,
    /// Each repetition's log file and output, as `results`.
    pub(super) logs: Vec<(PathBuf, String)>,
    /// Why they stopped before every one had run.
    pub(super) stopped: Option<String>,
}

/// Run the repetitions of `runs`, one `rerun` command each holding the tests still owed one,
/// until all have run or `left` is spent. `None` when the task went away.
pub(super) fn run_repetitions(
    step: &RepeatStep,
    who: &Who,
    suite: &Suite,
    runs: &[(String, u32)],
    left: &mut Duration,
) -> Option<Repetitions> {
    let c = step.c;
    let mut out = Repetitions {
        results: vec![],
        logs: vec![],
        stopped: None,
    };
    let Ok(dev) = lease_dev(who, &c.def, suite) else {
        out.stopped = Some("no device was free".into());
        return Some(out);
    };
    if let Err(why) = env_up(who, &c.def, suite, &c.wt, dev.as_ref()) {
        env_down(who, &c.def, suite, &c.wt, dev.as_ref());
        out.stopped = Some(why);
        return Some(out);
    }
    let most = runs.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let mut gone = false;
    for rep in 0..most {
        let tests = gates::owed(runs, &out.results, rep);
        if tests.is_empty() {
            continue;
        }
        if left.is_zero() {
            out.stopped = Some(format!(
                "the {} s ceiling was reached",
                gates::REPEAT_CEILING.as_secs()
            ));
            break;
        }
        let cmd = crate::jobs::pty_wrap(
            suite.pty,
            &lifecycle::with_device(&rerun_command(suite, &tests, false), dev_id(dev.as_ref())),
        );
        if let Some(f) = &suite.results_file {
            remove_results(&c.wt, f);
        }
        let id = format!("{}-rep{}-{}", who.id_prefix, rep + 1, suite.name);
        let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
        let started = Instant::now();
        let ran = run_hosted(
            &who.d,
            &who.project,
            &id,
            &cmd,
            &c.wt,
            limit.min(*left),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            who.place(suite),
            &who.cover,
        );
        *left = left.saturating_sub(started.elapsed());
        let ran = match ran {
            Ok(r) => r,
            Err(e) => {
                out.stopped = Some(format!("a repetition could not run: {e}"));
                break;
            }
        };
        match ran.stop {
            Stop::No => {}
            Stop::Skipped => {
                out.stopped = Some("skipped by force".into());
                break;
            }
            Stop::Gone => {
                gone = true;
                break;
            }
        }
        let timed_out = ran.timed_out;
        let j = judge_ran_with(suite, &ran, &c.wt, who.plugin_parser(suite).as_deref());
        // A command that ran none of them will do no better the next time.
        let none = !j
            .results
            .cases
            .iter()
            .any(|x| tests.contains(&x.name) && x.status != mason_testing::Status::Skip);
        out.logs
            .push((who.log_dir.join(format!("{id}.log")), j.output));
        out.results.push(j.results);
        if timed_out {
            out.stopped = Some("a repetition ran out of time".into());
            break;
        }
        if none {
            out.stopped = Some("a repetition ran none of them".into());
            break;
        }
    }
    env_down(who, &c.def, suite, &c.wt, dev.as_ref());
    (!gone).then_some(out)
}

/// What one suite of [`run_over`] came to before its result is judged.
pub(super) struct Prepared {
    /// Notes made before the run (the reuse note), kept in front of its result's.
    pub(super) notes: Vec<String>,
    pub(super) end: End,
}

pub(super) enum End {
    /// The landing tier names a suite the definition lacks.
    Missing,
    /// Every target was reused: nothing ran.
    Reused,
    /// The wait for its runner units was ended.
    Stopped,
    /// Its build before the run left nothing to run.
    Unbuilt(Unbuilt),
    Ran {
        res: SuiteRun,
        full: bool,
        /// Boxed to keep the enum's variants near one size.
        report: Box<crate::batch_red_tests::Report>,
    },
}

/// What the exit scripts read as `MASON_CARGO_RUN_LOG` (decision 2751): the libtest lines of a
/// cargo-workspace run on this tree. Only a run that passed gives one, from its parsed cases: `ok`
/// for each pass, `ignored` for each case that did not run, so a filter matching one is never
/// credited. A red, reused, unparsed or empty run gives none: the scripts then run whole.
///
/// `tree` is the full name of every test the tree holds, once per test. One the run has no case
/// for (the run was narrowed, a test group or a member's pass left it out) is `ignored` too:
/// a filter such as `module::` must not be answered by the part of the module that ran.
pub(super) fn cargo_run_log<'a>(
    res: &SuiteRun,
    tree: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let SuiteRun::Done {
        outcome: SuiteOutcome::Proven,
        results: Some(r),
        ..
    } = res
    else {
        return None;
    };
    let mut out = String::new();
    let mut passed = false;
    // How often each name has a line: two packages may each hold a test of one name.
    let mut listed: std::collections::HashMap<&str, usize> = Default::default();
    // A case answered from another run did not run here: it is no proof for this tree's log.
    for c in r.cases.iter().filter(|c| !c.credited) {
        let word = match c.status {
            mason_testing::Status::Pass => {
                passed = true;
                "ok"
            }
            mason_testing::Status::Skip => "ignored",
            mason_testing::Status::Fail(_) => return None,
        };
        if c.name.contains('\n') {
            continue;
        }
        out.push_str(&format!("test {} ... {word}\n", c.name));
        *listed.entry(c.name.as_str()).or_default() += 1;
    }
    for name in tree {
        match listed.get_mut(name) {
            Some(n) if *n > 0 => *n -= 1,
            _ => out.push_str(&format!("test {name} ... ignored\n")),
        }
    }
    passed.then_some(out)
}

/// Read by the exit-script runners: the file of libtest lines of a cargo-workspace run on this tree.
pub(crate) const CARGO_RUN_LOG_ENV: &str = "MASON_CARGO_RUN_LOG";

/// Run the named suites in `wt` (a batch's integration worktree, at the tree
/// to be landed) once, as the landing engine does over a batch's union diff.
/// They belong to no task, so a skip is read from `members`: the run stops when every member
/// has skipped the suite (or the Test step), and is green with a note naming the debt; a
/// forced member stops it too. Evidence is by tree, so a
/// tree that was green is not run twice, whoever asks. `base` is where the
/// batch started (baselines are taken there). A suite whose only reds are excused (also red
/// at `base`, or known red) is green for the batch, with a note naming them; `base_excuses`
/// false (post-land, where `base` is the tree itself) lets only known-red tests excuse.
/// `cover`: what the batch's lease holds of this machine. A suite whose slots it holds, and that
/// falls back from GitHub, runs under that hold (s911); one it does not hold takes its slots as
/// the batch when it runs here (s943).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_over(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    suites: &[String],
    wt: &Path,
    base: &str,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    base_excuses: bool,
    members: &Members,
    reuse: bool,
    cover: &BatchCover,
    impact: Option<&Impact>,
) -> OverRun {
    let lock = d.repo_lock(d.project_id_by_name(&p.id).unwrap_or(ProjectId(0)));
    let tree_hash = git::run(wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tree = Tree {
        tree: tree_hash,
        base: base.to_string(),
    };
    let mut who = batch_who(d, &p.id, log_dir, id_prefix, sink, members, base_excuses);
    who.env = crate::testrun::batch_env(cover.landing, &p.id, id_prefix);
    who.flake_task = cover.flake_task;
    let _ = std::fs::create_dir_all(log_dir);
    let mut out = OverRun {
        green: true,
        failed: Default::default(),
        notes: vec![],
        failing: Default::default(),
        unfinished: Default::default(),
        network: None,
        timed_out: Default::default(),
        ci_failing: Default::default(),
        cut_logs: Default::default(),
        passed: Default::default(),
        test_report: Default::default(),
    };
    // The suites of one round that run off this Mac (GitHub or a node) and take nothing of the
    // batch's lease run side by side, each asking for its own runner units at the batch's landing
    // rank, beside the suites that run here, which stay one after another in the given order.
    // Results are judged below in the order the suites were given, so the verdict, the notes and
    // the stop at a network failure are those of running them in order.
    let concurrent: Vec<bool> = suites
        .iter()
        .map(|name| {
            def.testing.suite(name).is_some_and(|suite| {
                // One that runs under slots of this machine the batch's lease holds stays in
                // line with the local suites (a suite that needs nothing of it holds nothing).
                let needs = crate::landing::suites_needs(def, std::slice::from_ref(name));
                let under_lease =
                    cover.holds(&needs) && (needs.exclusive || !needs.amounts.is_empty());
                !under_lease && crate::remote::suite_goes_remote(d, &p.id, None, suite)
            })
        })
        .collect();
    // The file of libtest lines the cargo-workspace suite of this round wrote, once it passed.
    let cargo_log: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    // `sent`: where this run must go, when the round chose it ([`exit_node`]).
    let one = |name: &String, sent: exit_node::Sent| -> Prepared {
        let mut notes: Vec<String> = vec![];
        let Some(suite) = def.testing.suite(name) else {
            return Prepared {
                notes,
                end: End::Missing,
            };
        };
        // Targets green on the same inputs are left out, except on the periodic full run that
        // checks the keys (s707).
        let mut who = who.clone();
        who.fresh = impact.is_some_and(|impact| impact.whole(name));
        who.candidate = impact
            .and_then(Impact::change)
            .is_some_and(|change| change.replacements.contains_key(name));
        who.trust_base &= !who.candidate;
        let pinned = !matches!(sent, exit_node::Sent::AsPlaced);
        // Sent to a node beside the cargo suite: it has no batch lease and no cargo names.
        let on_node = matches!(sent, exit_node::Sent::Node(_));
        who.cover = match sent {
            exit_node::Sent::AsPlaced => cover.of(def, name),
            exit_node::Sent::Node(c) => *c,
            exit_node::Sent::Here => exit_node::here(cover.of(def, name)),
        };
        // A suite that does not go to GitHub is not run under the batch's runner units.
        if pinned || !bound_for_github(d, &p.id, crate::batch_home::batch_of(id_prefix), suite) {
            who.cover.release_units();
        }
        if let Some(u) = cover.builds.unbuilt(name) {
            if members.stop_running(d, name).is_none() {
                return Prepared {
                    notes,
                    end: End::Unbuilt(u.clone()),
                };
            }
        }
        let mut left_out: Option<Suite> = None;
        let reuse = reuse && !who.fresh;
        let full = reuse && p.reuse_green && full_run_due(&p.id, p.reuse_full_hours);
        if reuse && p.reuse_green {
            let made = cover
                .builds
                .take_plan(name)
                .unwrap_or_else(|| batch_reuse(&who, p, def, suite, wt, full));
            if let Some((s, plan)) = made {
                if let Some(note) = plan.note() {
                    notes.push(note);
                }
                if plan.all_reused() {
                    who.cover.release_units();
                    return Prepared {
                        notes,
                        end: End::Reused,
                    };
                }
                if !plan.reused.is_empty() {
                    left_out = Some(s);
                }
                who.reuse = Some(Arc::new(plan));
            }
        }
        let suite = left_out.as_ref().unwrap_or(suite);
        // A suite placed on GitHub queues for its own runner units, as the batch, and may move
        // to a node while it waits. One already green for this tree, or skipped, waits for none.
        let wait_from = now_ms();
        let runners = if pinned
            || (!who.fresh && proven(d, &tree, name))
            || members.stop_running(d, name).is_some()
        {
            None
        } else {
            let label = format!("batch {id_prefix}");
            cover.runner_lease(d, &p.id, def, suite, members, &label, false)
        };
        if runners.is_some() {
            note_phase(&who, name, "wait", wait_from, now_ms(), None);
        }
        let runners = match runners {
            Some(Ok((lease, pool))) => {
                who.cover = who.cover.clone().with_runner_pool(pool);
                Some(lease)
            }
            // Skipped while it waited: `run_suite` sees the skip and runs nothing.
            Some(Err(())) if members.stop_running(d, name).is_some() => None,
            Some(Err(())) => {
                return Prepared {
                    notes,
                    end: End::Stopped,
                };
            }
            None => None,
        };
        let mut report = crate::batch_red_tests::Report::default();
        // The exit tier's runner reads the names this round's cargo-workspace run passed on this
        // very tree (decision 2751); a suite that runs off this Mac cannot read the file.
        let here = suites
            .iter()
            .position(|s| s == name)
            .is_some_and(|i| !concurrent[i])
            && !on_node;
        if here && is_exit_runner(suite) {
            if let Some(log) = cargo_log.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                who.env
                    .push((CARGO_RUN_LOG_ENV.into(), log.display().to_string()));
            }
        }
        let mut res = run_suite_observed(
            &who,
            &p.path,
            &lock,
            def,
            suite,
            wt,
            &tree,
            &mut |_| {},
            Some(&mut report),
        );
        if here && name == CARGO_SUITE {
            let file = log_dir.join(format!("{id_prefix}-cargo-run-names.log"));
            let tree = crate::filtercheck::universe(wt).tests;
            let text = cargo_run_log(&res, tree.iter().map(|k| k.full.as_str()));
            let written = text
                .as_deref()
                .is_some_and(|t| std::fs::write(&file, t).is_ok());
            *cargo_log.lock().unwrap_or_else(|e| e.into_inner()) = written.then_some(file);
        }
        // Whatever the run did not give back as its jobs ended goes now: the next suite takes
        // its own units when it goes to GitHub.
        who.cover.release_units();
        // A run whose only red entries are scripts that never started (`not run: out of time`)
        // is unfinished, not red (#2492): the suite is run again, and the scripts that passed
        // for this tree are kept, so only the rest runs. It goes on while each pass runs more.
        let mut left_to_continue: Option<usize> = None;
        let mut passes = 0;
        while let SuiteRun::Product { failing, .. } = &res {
            let (_, not_run) = split_unrun_names(failing);
            if not_run.is_empty() || not_run.len() != failing.len() {
                break;
            }
            let before = not_run.len();
            if passes >= MAX_CONTINUE_PASSES || left_to_continue.is_some_and(|l| before >= l) {
                break;
            }
            passes += 1;
            left_to_continue = Some(before);
            res = run_suite_observed(
                &who,
                &p.path,
                &lock,
                def,
                suite,
                wt,
                &tree,
                &mut |_| {},
                Some(&mut report),
            );
            who.cover.release_units();
        }
        drop(runners);
        Prepared {
            notes,
            end: End::Ran {
                res,
                full,
                report: Box::new(report),
            },
        }
    };
    // Two suites side by side would both read the batch's runner units as held and run on the
    // same ones, and the first to end would free them under the other: give them back now, so
    // each suite that goes to GitHub asks for its own at the batch's landing rank.
    if concurrent.iter().filter(|c| **c).count() > 1 {
        who.cover.release_units();
    }
    let mut prepared: Vec<Option<Prepared>> = suites.iter().map(|_| None).collect();
    // A batch's exit suite goes to a node free now, to run beside the cargo suite.
    let beside = base_excuses
        .then(|| {
            exit_node::pick(
                d,
                &p.id,
                def,
                suites,
                &concurrent,
                &tree,
                members,
                cover,
                id_prefix,
            )
        })
        .flatten();
    let one = &one;
    std::thread::scope(|sc| {
        let handles: Vec<_> = suites
            .iter()
            .enumerate()
            .filter(|(i, _)| concurrent[*i])
            .map(|(i, name)| (i, sc.spawn(move || one(name, exit_node::Sent::AsPlaced))))
            .collect();
        let beside = beside.map(|b| {
            let exit_node::Beside { index, node, lease } = b;
            let sent = exit_node::Sent::node(&node, lease.giver());
            let name = &suites[index];
            let h = sc.spawn(move || {
                let ran = one(name, sent);
                drop(lease);
                d.admit();
                ran
            });
            (index, node, h)
        });
        let on_node = beside.as_ref().map(|b| b.0);
        for (i, name) in suites.iter().enumerate() {
            if !concurrent[i] && on_node != Some(i) {
                prepared[i] = Some(one(name, exit_node::Sent::AsPlaced));
            }
        }
        if let Some((i, node, h)) = beside {
            let name = &suites[i];
            let mut ran = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
            let note = match &ran.end {
                // No result from the node: once more here, in its old place, and that run is
                // the suite's one verdict.
                End::Ran {
                    res: SuiteRun::Network { line, .. },
                    ..
                } => {
                    let note = format!(
                        "{name}: node {node} gave no result ({line}); run on this Mac instead"
                    );
                    forget_attempts(&who, name);
                    ran = one(name, exit_node::Sent::Here);
                    Some(note)
                }
                End::Ran { .. } => Some(format!(
                    "{name}: sent to node {node} to run beside cargo-workspace; no script was \
                     answered by the cargo run"
                )),
                _ => None,
            };
            if let (Some(note), Some(batch)) = (note, crate::batch_home::batch_of(id_prefix)) {
                d.landing.note_restart(&d.store, batch, &note);
            }
            prepared[i] = Some(ran);
        }
        for (i, h) in handles {
            prepared[i] = Some(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
    });
    for (name, pre) in suites.iter().zip(prepared) {
        let Prepared {
            notes: pre_notes,
            end,
        } = pre.expect("every suite ran");
        out.notes.extend(pre_notes);
        let (res, full) = match end {
            End::Missing => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!(
                    "{name}: the landing tier names a suite the definition does not have"
                ));
                continue;
            }
            End::Reused => continue,
            End::Unbuilt(Unbuilt::Red(output)) => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!("{name}: {}", tail(&output, 12)));
                continue;
            }
            End::Unbuilt(Unbuilt::Network(line)) => {
                out.green = false;
                out.failed.insert(name.clone());
                let why = network_reason(name, &line);
                out.notes.push(why.clone());
                out.network = Some(why);
                break;
            }
            End::Stopped | End::Unbuilt(Unbuilt::Stopped) => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!("{name}: stopped"));
                continue;
            }
            End::Ran { res, full, report } => {
                let report = *report;
                out.test_report.reds.extend(report.reds);
                out.test_report.passes.extend(report.passes);
                out.test_report.rerun_system.extend(report.rerun_system);
                for (suite, errors) in report.errors {
                    out.test_report
                        .errors
                        .entry(suite)
                        .or_default()
                        .extend(errors);
                }
                (res, full)
            }
        };
        if full && !matches!(res, SuiteRun::Gone | SuiteRun::Network { .. }) {
            note_full_run(&p.id);
        }
        // A red on the full run where reuse had said green points at the key computation: every
        // recorded key of the suite is dropped and the note says so.
        if full
            && matches!(
                res,
                SuiteRun::Product { .. }
                    | SuiteRun::Done {
                        outcome: SuiteOutcome::Failed,
                        ..
                    }
            )
        {
            if let Ok(n) = d.store.clear_target_runs(&p.id, name) {
                if n > 0 {
                    out.notes.push(format!(
                        "{name}: red on the full run with reuse off: if a reuse recorded one of its targets green, the input key missed an input (file a bug against crates/daemon/src/reuse.rs); {n} recorded keys dropped"
                    ));
                }
            }
        }
        match res {
            SuiteRun::Done {
                outcome:
                    outcome @ (SuiteOutcome::Proven
                    | SuiteOutcome::Reused
                    | SuiteOutcome::Flaky
                    | SuiteOutcome::Excused
                    | SuiteOutcome::Warned
                    | SuiteOutcome::NotSelected),
                notes,
                results,
            } => {
                // What ran and passed here may prove a post-land hold's red names (#3977),
                // also in a suite that excused something else.
                if !matches!(outcome, SuiteOutcome::NotSelected) {
                    let names = results.as_ref().map_or_else(Vec::new, passed_names);
                    d.landing.note_ran(&p.id, &tree.tree, name, &names);
                    if matches!(outcome, SuiteOutcome::Proven | SuiteOutcome::Reused) {
                        out.passed.insert(name.clone(), names);
                    }
                }
                out.notes.push(notes.join("; "))
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Skipped,
                notes,
                ..
            } => out.notes.push(match members.stop_running(d, name) {
                Some(why) => {
                    if members.land_now(d).is_some() {
                        members.note_stopped(&format!("suite:{name}"));
                    }
                    format!("{name}: {why}")
                }
                None => notes.join("; "),
            }),
            SuiteRun::Done { notes, .. } => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(notes.join("; "));
            }
            SuiteRun::Product {
                feedback, failing, ..
            } => {
                out.green = false;
                out.failed.insert(name.clone());
                if ran_out_of_time(&feedback) {
                    out.timed_out.insert(name.clone());
                    let log = cut_log_path(&who.log_dir, &who.id_prefix, name);
                    if log.exists() {
                        out.cut_logs.insert(name.clone(), log);
                    }
                }
                // Scripts that never started are no failure: red only for those that ran.
                let (mut ran, not_run) = split_unrun_names(&failing);
                if ran.is_empty() {
                    if !not_run.is_empty() {
                        out.notes.push(format!(
                            "{name}: unfinished, {} script(s) left to continue: they did not run (out of time), no script that ran failed",
                            not_run.len()
                        ));
                        out.unfinished.insert(name.clone(), not_run);
                    } else if let Some(names) = timeout_names(&feedback) {
                        out.unfinished.insert(name.clone(), names);
                    }
                } else {
                    if !not_run.is_empty() {
                        out.notes.push(format!(
                            "{name}: {} script(s) left to continue besides the failures",
                            not_run.len()
                        ));
                    }
                    // Part of the run never finished (#3979): no list of names says what is
                    // left, so the suite is not rerun or excused by its names alone.
                    if part_unfinished(&feedback) {
                        ran.clear();
                    }
                    if !ran.is_empty() {
                        out.failing.insert(name.clone(), ran);
                    }
                }
                out.notes.push(format!("{name}: {}", tail(&feedback, 12)));
            }
            SuiteRun::Network { line, .. } => {
                out.green = false;
                out.failed.insert(name.clone());
                let why = network_reason(name, &line);
                out.notes.push(why.clone());
                out.network = Some(why);
                break;
            }
            SuiteRun::Gone => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!("{name}: stopped"));
            }
        }
    }
    cover.release();
    out
}

#[cfg(test)]
mod lossy_tests {
    use super::*;
    use mason_testing::ParserKind;

    fn ran_from(bytes: &[u8], code: i32) -> (Ran, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        std::fs::write(&log, bytes).unwrap();
        let ran = Ran {
            code,
            signal: 0,
            output: crate::jobs::read_lossy(&log).unwrap_or_default(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        };
        (ran, dir)
    }

    #[test]
    fn a_stray_byte_does_not_hide_the_test_lines() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (ran, dir) = ran_from(b"junk \xff here\nok 1 - a\nok 2 - b\n", 0);
        assert!(ran.output.contains("ok 1 - a"));
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(matches!(j.verdict, Verdict::Green), "{:?}", j.verdict);
    }

    #[test]
    fn a_stray_byte_does_not_turn_a_failure_green() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (ran, dir) = ran_from(b"\xff\nok 1 - a\nnot ok 2 - b\n", 1);
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }));
        // Test lines hidden behind the byte do not make a pass either.
        let (ran, dir) = ran_from(b"\xff\nnothing here\n", 0);
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(!matches!(j.verdict, Verdict::Green));
    }

    #[test]
    fn a_stalled_run_is_red_with_its_reason_even_if_the_output_looks_green() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (mut ran, dir) = ran_from(b"ok 1 - a\nok 2 - b\n", 0);
        ran.stalled = Some("stalled: no output or CPU for 30 min".into());
        let j = judge_ran(&suite, &ran, dir.path());
        match j.verdict {
            Verdict::Red { why, .. } => assert_eq!(why, "stalled: no output or CPU for 30 min"),
            v => panic!("{v:?}"),
        }
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use mason_testing::ParserKind;

    /// What a local step host gives for a command that printed `output` and exited `code`.
    fn local(output: &str, code: i32) -> Ran {
        Ran {
            code,
            signal: 0,
            output: output.to_string(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: Some(12_000),
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        }
    }

    fn finished(output: &str, code: i32) -> crate::remote::Finished {
        crate::remote::Finished {
            code,
            signal: 0,
            output: output.to_string(),
            timed_out: false,
            stop: None,
            ran_ms: Some(12_000),
            phase: None,
            run_s: None,
            timeout_min: None,
            platform: None,
            ran_on: "ran on GitHub (ubuntu-latest), run u, picked up after 6 s".into(),
            parts: vec![],
            missing: vec![],
        }
    }

    fn remote(output: &str, code: i32) -> Ran {
        remote_ran(finished(output, code), None)
    }

    fn missing_why(ran: &Ran) -> String {
        let mut suite = Suite::new("t", "x", ParserKind::Tap);
        suite.results_file = Some("out.xml".into());
        let dir = tempfile::tempdir().unwrap();
        match judge_ran(&suite, ran, dir.path()).verdict {
            Verdict::Red { why, .. } => why,
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_missing_results_file_quotes_what_the_runner_recorded() {
        let mut f = finished("", 137);
        f.signal = 9;
        f.run_s = Some(900);
        f.phase = Some("run".into());
        let why = missing_why(&remote_ran(f, None));
        assert!(
            why.starts_with("the results file `out.xml` was not written"),
            "{why}"
        );
        for want in ["code 137", "signal 9", "run 900 s", "phase run"] {
            assert!(why.contains(want), "{want}: {why}");
        }
    }

    #[test]
    fn a_run_cut_off_by_the_runner_or_stalled_is_not_a_finished_run() {
        // The shape a bounded split's cut wave returns: timed out, with the shards it had.
        let mut f = finished("", -1);
        f.timed_out = true;
        f.parts = vec![part(1, 1, 101, "test a::b ... FAILED\n")];
        assert!(!run_finished(&remote_ran(f, None)));
        // A cut run with no shard parts, as one runner's job cut at its limit.
        let mut f = finished("test a::b ... FAILED\n", -1);
        f.timed_out = true;
        assert!(!run_finished(&remote_ran(f, None)));
        let mut stalled = local("", 0);
        stalled.stalled = Some("stalled: no output or CPU for 30 min".into());
        assert!(!run_finished(&stalled));
        assert!(run_finished(&remote("test a ... ok\n", 0)));
        assert!(run_finished(&local("", 1)));
    }

    #[test]
    fn a_cut_run_names_its_timeout_and_no_placeholder_code() {
        let mut f = finished("", -1);
        f.signal = 9;
        f.timed_out = true;
        f.timeout_min = Some(15);
        let why = missing_why(&remote_ran(f, None));
        assert!(why.contains("timeout-minutes (15 min)"), "{why}");
        assert!(!why.contains("code -1"), "{why}");
    }

    #[test]
    fn a_run_that_used_its_whole_limit_says_so() {
        let mut f = finished("", 1);
        f.ran_ms = Some(900_000);
        f.run_s = Some(850);
        f.timeout_min = Some(15);
        let why = missing_why(&remote_ran(f, None));
        assert!(why.contains("timeout-minutes (15 min)"), "{why}");
    }

    #[test]
    fn a_local_run_keeps_the_old_missing_results_note() {
        let why = missing_why(&local("", 1));
        assert!(
            why.starts_with("the results file `out.xml` was not written ("),
            "{why}"
        );
        assert!(why.ends_with(')'), "{why}");
        assert!(!why.contains("command ended"), "{why}");
    }

    fn part(shard: u32, listed: u32, code: i32, output: &str) -> crate::shards::Part {
        crate::shards::Part {
            shard,
            listed,
            code,
            signal: 0,
            output: output.to_string(),
            run_s: 1,
            build_s: 1,
        }
    }

    /// A suite with cargo's lines and a minimum, as `cargo-workspace` has.
    fn cargo_suite(min_tests: u32) -> Suite {
        let mut s = Suite::new("cargo", "x", ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        s.min_tests = min_tests;
        s
    }

    fn sharded(parts: Vec<crate::shards::Part>, suite: &Suite) -> Ran {
        let mut f = finished("", 0);
        f.parts = parts;
        remote_ran(f, Some(suite))
    }

    #[test]
    fn three_shards_are_judged_as_the_one_combined_output() {
        let suite = cargo_suite(4);
        let dir = tempfile::tempdir().unwrap();
        let outs = [
            "test a ... ok\ntest b ... ok\n",
            "test c ... ok\n",
            "test d ... ok\n",
        ];
        let merged = sharded(
            outs.iter()
                .enumerate()
                .map(|(i, o)| part(i as u32 + 1, if i == 0 { 2 } else { 1 }, 0, o))
                .collect(),
            &suite,
        );
        let whole = remote(&outs.concat(), 0);
        assert!(same(&merged, &whole));
        let (jm, jw) = (
            judge_ran(&suite, &merged, dir.path()),
            judge_ran(&suite, &whole, dir.path()),
        );
        assert_eq!(jm.verdict, jw.verdict);
        assert_eq!(jm.verdict, Verdict::Green);
        assert_eq!(jm.results.executed(), 4);
        // `min_tests` applies to the merge: three tests of four are too few.
        let few = judge_ran(&cargo_suite(5), &merged, dir.path());
        assert!(matches!(
            few.verdict,
            Verdict::Vacuous { .. } | Verdict::Red { .. }
        ));
    }

    #[test]
    fn a_red_shard_names_its_failing_tests_and_an_empty_shard_is_red_whatever_the_count() {
        let suite = cargo_suite(2);
        let dir = tempfile::tempdir().unwrap();
        let red = sharded(
            vec![
                part(1, 1, 0, "test a ... ok\n"),
                part(2, 2, 101, "test b ... FAILED\ntest c ... ok\n"),
            ],
            &suite,
        );
        let j = judge_ran(&suite, &red, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }));
        assert_eq!(j.results.failed_names(), vec!["b".to_string()]);
        // Shard 3 ran none of its 140 tests, yet the other two pass `min_tests`.
        let empty = sharded(
            vec![
                part(1, 1, 0, "test a ... ok\ntest b ... ok\n"),
                part(2, 1, 0, "test c ... ok\n"),
                part(3, 140, 0, "error: no runner\n"),
            ],
            &suite,
        );
        let j = judge_ran(&suite, &empty, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }), "{:?}", j.verdict);
        assert!(j.output.contains("shard 3 ran 0 of 140 tests"));
    }

    fn same(a: &Ran, b: &Ran) -> bool {
        (
            a.code,
            a.signal,
            &a.output,
            a.stop,
            a.timed_out,
            &a.stalled,
            a.ran_ms,
            a.narrowed,
        ) == (
            b.code,
            b.signal,
            &b.output,
            b.stop,
            b.timed_out,
            &b.stalled,
            b.ran_ms,
            b.narrowed,
        )
    }

    #[test]
    fn a_remote_run_is_the_same_ran_and_is_judged_the_same_as_a_local_one() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("ok 1 - a\nok 2 - b\n", 0),
            ("ok 1 - a\nnot ok 2 - b\n", 1),
            ("nothing ran here\n", 0),
        ];
        let mut kinds = vec![];
        for (out, code) in cases {
            let (l, r) = (local(out, code), remote(out, code));
            assert!(same(&l, &r));
            assert!(r.ran_on.as_deref().is_some_and(|w| w.contains("GitHub")));
            let (jl, jr) = (
                judge_ran(&suite, &l, dir.path()),
                judge_ran(&suite, &r, dir.path()),
            );
            assert_eq!(jl.verdict, jr.verdict);
            assert_eq!(jl.results.failed_names(), jr.results.failed_names());
            assert_eq!(jl.results.executed(), jr.results.executed());
            kinds.push(match jr.verdict {
                Verdict::Green => "green",
                Verdict::Red { .. } => "red",
                Verdict::Vacuous { .. } => "vacuous",
            });
            if code == 1 {
                assert_eq!(jr.results.failed_names().len(), 1);
            }
        }
        assert_eq!(kinds, ["green", "red", "vacuous"]);
    }
}

#[cfg(test)]
mod alone_tests {
    use super::*;
    use mason_testing::ParserKind;
    use std::collections::{BTreeMap, BTreeSet};

    fn def(rerun: Option<&str>) -> Definition {
        let mut def = Definition::empty();
        let mut s = Suite::new("cw", "cargo test", ParserKind::Tap);
        s.rerun = rerun.map(String::from);
        def.testing.suites.push(s);
        def
    }

    fn red(names: &[&str]) -> (BTreeSet<String>, BTreeMap<String, Vec<String>>) {
        let failed: BTreeSet<String> = ["cw".to_string()].into();
        let mut m = BTreeMap::new();
        if !names.is_empty() {
            m.insert(
                "cw".to_string(),
                names.iter().map(|n| n.to_string()).collect(),
            );
        }
        (failed, m)
    }

    #[test]
    fn a_red_runs_alone_only_when_every_red_suite_has_names_and_a_rerun_template() {
        let (f, n) = red(&["a::b"]);
        assert!(can_run_alone(&def(Some("t -- {tests}")), &f, &n));
        // No readable names: the whole suite, as before.
        let (f, none) = red(&[]);
        assert!(!can_run_alone(&def(Some("t -- {tests}")), &f, &none));
        // No rerun template: the whole suite.
        let (f, n) = red(&["a::b"]);
        assert!(!can_run_alone(&def(None), &f, &n));
        // A red the names do not cover (a lint, a floor) is not searched on tests alone.
        let mut f2 = f.clone();
        f2.insert("lint".into());
        assert!(!can_run_alone(&def(Some("t -- {tests}")), &f2, &n));
    }

    #[test]
    fn the_rerun_command_names_the_tests_and_runs_them_one_at_a_time_when_asked() {
        let d = def(Some("cargo test -- --exact {tests}"));
        let s = d.testing.suite("cw").unwrap();
        let t = vec!["a::b".to_string(), "c::d".to_string()];
        assert_eq!(
            rerun_command(s, &t, false),
            "cargo test -- --exact 'a::b' 'c::d'"
        );
        assert_eq!(
            rerun_command(s, &t, true),
            "cargo test -- --exact 'a::b' 'c::d' --test-threads=1"
        );
        // Without a `--` there is nowhere to put a libtest flag.
        let d = def(Some("run {tests}"));
        assert_eq!(
            rerun_command(d.testing.suite("cw").unwrap(), &t, true),
            "run 'a::b' 'c::d'"
        );
    }
}

#[cfg(test)]
mod raise_total_tests {
    use super::*;

    fn sub(done: u64, total: Figure) -> SubProgress {
        SubProgress {
            name: "core".into(),
            unit: "tests".into(),
            done: Figure::counted(done),
            total,
            jobs: None,
        }
    }

    /// #959: a count past an expected or minimum total raises it; a reported total stays.
    #[test]
    fn a_count_past_an_expected_total_raises_it() {
        let mut s = sub(184, Figure::expected(181));
        raise_total(&mut s);
        assert_eq!((s.total.value, s.total.source), (184, Source::Expected));
        let mut s = sub(10, Figure::minimum(5));
        raise_total(&mut s);
        assert_eq!(s.total.value, 10);
        let mut s = sub(184, Figure::reported(181));
        raise_total(&mut s);
        assert_eq!(s.total.value, 181);
        let mut s = sub(100, Figure::expected(181));
        raise_total(&mut s);
        assert_eq!(s.total.value, 181);
    }
}

#[cfg(test)]
mod attempts_tests {
    use super::{
        clear_for_fresh_host, discard_host, host_is_stale, host_key_file, plan_recovery,
        progress_text, read_attempts, restart_decision, run_key_for, selection_change,
        write_attempts, Attempt, Plan, RestartRun, RunInfo,
    };

    fn at(list: &[(&str, &str)]) -> Vec<Attempt> {
        list.iter().map(|(i, k)| Attempt::old(i, k)).collect()
    }

    /// An attempt with its tree and command parts on record.
    fn full(id: &str, tree: &str, cmd: &str) -> Attempt {
        Attempt {
            id: id.into(),
            key: format!("{tree}+{cmd}"),
            tree: tree.into(),
            cmd: cmd.into(),
        }
    }

    fn yes(_: &Attempt) -> bool {
        true
    }

    fn no(_: &Attempt) -> bool {
        false
    }

    #[test]
    fn a_retry_in_flight_for_this_tree_is_attached_and_the_replaced_attempt_is_cancelled() {
        // Attempt 1 (the plain id) was replaced by an environmental retry, which was out when
        // the daemon went: the retry is the one to attach to, the first is cancelled.
        let all = at(&[("t1r1-u-unit", "A"), ("t1r1-u99-unit", "A")]);
        assert_eq!(
            plan_recovery(&all, "A", "", &no),
            Plan {
                attach: Some("t1r1-u99-unit".into()),
                cancel: vec!["t1r1-u-unit".into()],
                command_changed: false,
                tree_changed: false,
            }
        );
    }

    #[test]
    fn a_local_host_for_another_tree_or_command_is_not_attached_to() {
        let t = tempfile::tempdir().unwrap();
        let (hosts, logs) = (t.path().join("hosts"), t.path().join("logs"));
        std::fs::create_dir_all(&logs).unwrap();
        let dir = hosts.join("t1r1-u-unit");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("host.kv"), "x=1\n").unwrap();
        std::fs::write(logs.join("t1r1-u-unit.log"), "old").unwrap();
        // No key file: started before keys were kept, so it counts as another tree.
        assert!(host_is_stale(&dir, "A"));
        std::fs::write(host_key_file(&dir), "A").unwrap();
        assert!(
            !host_is_stale(&dir, "A"),
            "the same tree and command attach"
        );
        assert!(host_is_stale(&dir, "B"), "another tree does not");
        // Where git cannot be asked at all the key is empty and nothing is compared.
        assert!(!host_is_stale(&dir, ""));
        discard_host(&hosts, "t1r1-u-unit", &logs);
        assert!(
            !dir.exists(),
            "its directory is gone, so a fresh host starts"
        );
        assert!(!logs.join("t1r1-u-unit.log").exists());
    }

    #[test]
    fn a_fresh_host_clears_the_old_log_and_a_live_one_keeps_it() {
        let t = tempfile::tempdir().unwrap();
        let (dir, logs) = (t.path().join("host"), t.path().join("logs"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        let id = "t1r1-u-unit";
        let file = |ext: &str| logs.join(format!("{id}.{ext}"));
        let left = ["log", "exit", "where", "shard-1.log", "remote"];
        let seed = |collected: u8| {
            for ext in left {
                std::fs::write(file(ext), "old").unwrap();
            }
            let record = format!("sha=abc\ncollected={collected}\nparts=1:1:0:0:1:1\n");
            std::fs::write(file("remote"), record).unwrap();
        };
        let there = || left.map(|ext| file(ext).exists());

        seed(1);
        std::fs::write(dir.join("host.kv"), "x=1\n").unwrap();
        clear_for_fresh_host(&dir, id, &logs).unwrap();
        assert_eq!(there(), [true; 5], "a host that exists keeps everything");

        std::fs::remove_file(dir.join("host.kv")).unwrap();
        clear_for_fresh_host(&dir, id, &logs).unwrap();
        assert_eq!(there(), [false; 5]);

        seed(0);
        clear_for_fresh_host(&dir, id, &logs).unwrap();
        assert_eq!(
            there(),
            [false, false, true, true, true],
            "a run that was not collected may be live: its record stays"
        );

        // A log that cannot be removed (here a directory) is named.
        std::fs::create_dir(file("log")).unwrap();
        let why = clear_for_fresh_host(&dir, id, &logs).unwrap_err();
        assert!(why.contains(&file("log").display().to_string()), "{why}");
    }

    #[test]
    fn a_run_for_another_tree_is_cancelled_and_nothing_is_attached() {
        let all = at(&[("t1r1-u-unit", "A")]);
        assert_eq!(
            plan_recovery(&all, "B", "", &no),
            Plan {
                attach: None,
                cancel: vec!["t1r1-u-unit".into()],
                command_changed: false,
                tree_changed: true,
            }
        );
        // Same tree, nothing replaced: attached, nothing cancelled.
        assert_eq!(
            plan_recovery(&all, "A", "", &no),
            Plan {
                attach: Some("t1r1-u-unit".into()),
                cancel: vec![],
                command_changed: false,
                tree_changed: false,
            }
        );
        // A run that has no key on record (an empty one) never matches a real key.
        assert_eq!(plan_recovery(&at(&[("x", "")]), "A", "", &no).attach, None);
        // An older attempt for the tree and a later one for another: the older one is still
        // the one for this tree, and the later is cancelled.
        let mixed = at(&[("a1", "A"), ("b1", "B")]);
        let p = plan_recovery(&mixed, "A", "", &no);
        assert_eq!(
            (p.attach.as_deref(), p.cancel),
            (Some("a1"), vec!["b1".to_string()])
        );
    }

    #[test]
    fn attempts_on_record_come_back_in_order_with_their_keys() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("t1r1-u-unit.attempts");
        assert!(read_attempts(&f).is_empty());
        let list = vec![
            Attempt::old("t1r1-u-unit", "k1"),
            full("t1r1-u99-unit", "T", "c2"),
        ];
        write_attempts(&f, &list);
        assert_eq!(read_attempts(&f), list);
    }

    #[test]
    fn a_directory_that_is_no_worktree_has_no_key_and_a_changed_command_changes_one() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(run_key_for(d.path(), "cargo test"), "");
        let g = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .current_dir(d.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(o.status.success(), "{o:?}");
        };
        g(&["init", "-q"]);
        std::fs::write(d.path().join("a"), "1").unwrap();
        g(&["add", "a"]);
        g(&["commit", "-q", "-m", "x"]);
        let a = run_key_for(d.path(), "cargo test");
        assert_eq!(a, run_key_for(d.path(), "cargo test"));
        assert_ne!(a, run_key_for(d.path(), "cargo test -p x"));
        std::fs::write(d.path().join("a"), "2").unwrap();
        assert_ne!(a, run_key_for(d.path(), "cargo test"));
    }
    #[test]
    fn old_two_field_attempt_lines_still_read() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.attempts");
        std::fs::write(&f, "a1\tK1\na2\tK2\tTREE\tCMD\nbare\n").unwrap();
        let got = read_attempts(&f);
        assert_eq!(got[0], Attempt::old("a1", "K1"));
        assert_eq!(got[0].tree, "", "an old line has no tree on record");
        assert_eq!(got[1], full_with_key("a2", "K2", "TREE", "CMD"));
        assert_eq!(got[2], Attempt::old("bare", ""));
        // An old line for another key is another tree: nothing is attached to it.
        let p = plan_recovery(&got[..1], "K9", "TREE", &yes);
        assert_eq!(p.attach, None);
        assert!(p.tree_changed);
    }

    fn full_with_key(id: &str, key: &str, tree: &str, cmd: &str) -> Attempt {
        Attempt {
            id: id.into(),
            key: key.into(),
            tree: tree.into(),
            cmd: cmd.into(),
        }
    }

    #[test]
    fn plan_recovery_attaches_across_a_changed_skip_list_on_the_same_tree() {
        let all = vec![full("old", "T", "cmd-1")];
        let p = plan_recovery(&all, "T+cmd-2", "T", &yes);
        assert_eq!(
            p,
            Plan {
                attach: Some("old".into()),
                command_changed: true,
                cancel: vec![],
                tree_changed: false,
            }
        );
        // The command the current skip list does not cover is not attached to.
        let p = plan_recovery(&all, "T+cmd-2", "T", &no);
        assert_eq!(p.attach, None);
        assert_eq!(p.cancel, vec!["old".to_string()]);
        assert!(
            !p.tree_changed,
            "the tree is the same: only the command differs"
        );
        // The exact key still wins over a compatible one.
        let two = vec![full("old", "T", "cmd-1"), full("same", "T", "cmd-2")];
        let p = plan_recovery(&two, "T+cmd-2", "T", &yes);
        assert_eq!(p.attach.as_deref(), Some("same"));
        assert!(!p.command_changed);
    }

    #[test]
    fn plan_recovery_attaches_when_the_selection_and_skip_list_are_the_same() {
        let info = |cmd: &str| RunInfo {
            cmd: cmd.into(),
            sel: "s".into(),
            skips: vec!["a".into()],
        };
        let all = vec![full("old", "T", "cmd-1")];
        // Only the command around the selection moved: the run is attached to, not cancelled.
        let covers = |_: &Attempt| info("cmd-1").covers(&info("cmd-2"));
        let p = plan_recovery(&all, "T+cmd-2", "T", &covers);
        assert_eq!(p.attach.as_deref(), Some("old"));
        assert!(p.cancel.is_empty());
    }

    #[test]
    fn plan_recovery_cancels_when_the_tree_changed() {
        let all = vec![full("old", "T1", "cmd-1")];
        // Compatible by command, but another tree: never attached, never carried over.
        let p = plan_recovery(&all, "T2+cmd-1", "T2", &yes);
        assert_eq!(p.attach, None);
        assert_eq!(p.cancel, vec!["old".to_string()]);
        assert!(p.tree_changed);
        // Where git cannot be asked there is no tree to compare.
        let p = plan_recovery(&all, "", "", &yes);
        assert_eq!(p.attach, None);
    }

    #[test]
    fn run_info_covers_only_a_run_that_left_out_nothing_the_new_one_runs() {
        let info = |sel: &str, skips: &[&str]| RunInfo {
            cmd: String::new(),
            sel: sel.into(),
            skips: skips.iter().map(|s| s.to_string()).collect(),
        };
        // The new skip list excuses more: the old run ran everything the new one wants.
        assert!(info("s", &["a"]).covers(&info("s", &["a", "b"])));
        assert!(info("s", &[]).covers(&info("s", &["b"])));
        // The old run left out a test the new one wants: it did not run it.
        assert!(!info("s", &["a"]).covers(&info("s", &[])));
        assert!(!info("s", &["a"]).covers(&info("s", &["b"])));
        // Another selection is another run.
        assert!(!info("s", &[]).covers(&info("t", &[])));
        assert_eq!(
            RunInfo::what_changed(Some(&info("s", &[])), &info("s", &["b"])),
            "skip list"
        );
        assert_eq!(
            RunInfo::what_changed(Some(&info("s", &[])), &info("t", &[])),
            "selection"
        );
        assert_eq!(
            RunInfo::what_changed(None, &info("t", &[])),
            "its record could not be read"
        );
        // A rerun names its selection: the scripts that came and went.
        assert_eq!(selection_change("s1 s2", "s2 s3"), "added s3; left out s1");
        assert_eq!(selection_change("s1", "s1"), "");
        let ran = |cmd: &str| RunInfo {
            cmd: cmd.into(),
            ..info("s1", &[])
        };
        assert_eq!(
            RunInfo::what_changed(Some(&ran("a")), &ran("b")),
            "the command around the selection"
        );
    }

    #[test]
    fn the_progress_line_says_tree_changed_only_when_it_did() {
        let mut p = Plan {
            attach: Some("a".into()),
            command_changed: true,
            cancel: vec![],
            tree_changed: false,
        };
        let t = progress_text(&p, "cargo", "skip list").unwrap();
        assert_eq!(
            t,
            "reattached to cargo (same tree; command changed: skip list)"
        );
        assert!(!t.contains("tree changed"));
        p.command_changed = false;
        assert_eq!(
            progress_text(&p, "cargo", "").unwrap(),
            "reattached to cargo (same tree)"
        );
        p.attach = None;
        p.cancel = vec!["a".into()];
        let t = progress_text(&p, "cargo", "selection").unwrap();
        assert!(!t.contains("the tree changed"), "{t}");
        assert!(t.contains("selection"), "{t}");
        // A run with no record says so, not "other".
        let now = RunInfo::default();
        assert_eq!(
            progress_text(&p, "cargo", RunInfo::what_changed(None, &now)).unwrap(),
            "cargo started again: same tree, its record could not be read"
        );
        p.tree_changed = true;
        assert_eq!(
            progress_text(&p, "cargo", "").unwrap(),
            "cargo started again: the tree changed"
        );
        p.cancel.clear();
        p.tree_changed = false;
        assert_eq!(progress_text(&p, "cargo", ""), None);
    }

    #[test]
    fn the_restart_decision_keeps_a_same_tree_run_and_drops_another_trees() {
        let old = [RestartRun {
            id: "r1",
            tree: "T",
            cmd: "cargo test",
            sel: "s",
            skips: &[],
        }];
        let now = RestartRun {
            id: "",
            tree: "T",
            cmd: "cargo test --skip x",
            sel: "s",
            skips: &["x"],
        };
        assert_eq!(
            restart_decision(&old, &now),
            (Some("r1".into()), vec![], false, true)
        );
        let other = RestartRun { tree: "U", ..now };
        assert_eq!(
            restart_decision(&old, &other),
            (None, vec!["r1".to_string()], true, false)
        );
    }
}

#[cfg(test)]
mod light_beside_tests {
    use super::*;
    use mason_testing::ParserKind;

    fn suite(name: &str, uses: &[(&str, u32)]) -> Suite {
        let mut s = Suite::new(name, "true", ParserKind::Tap);
        s.uses = uses.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        s
    }

    fn sel(s: Suite, selected: bool) -> Sel {
        Sel {
            suite: s,
            selected,
            why: String::new(),
            whole: false,
            candidate: false,
        }
    }

    fn step() -> Step {
        Step::new("test", mason_definition::StepType::Test, State::Testing)
    }

    fn names(v: &[Suite]) -> Vec<&str> {
        v.iter().map(|s| s.name.as_str()).collect()
    }

    fn sels() -> Vec<Sel> {
        let mut built = suite("built", &[("compile", 1)]);
        built.build = Some("make".into());
        let mut rerun = suite("rerun", &[("compile", 1)]);
        rerun.rerun = Some("t {tests}".into());
        vec![
            sel(suite(CARGO_SUITE, &[("compile", 1)]), true),
            sel(suite("fmt", &[]), true),
            sel(suite("clippy", &[("compile", 1)]), true),
            sel(suite("client-conformance", &[("compile", 1)]), true),
            sel(suite("heavy", &[("compile", 1), ("test-suite", 1)]), true),
            sel(built, true),
            sel(rerun, true),
            sel(suite("proven", &[]), true),
            sel(suite("off", &[]), false),
        ]
    }

    fn pick(sels: &[Sel], proven: &[&str]) -> Vec<String> {
        let def = Definition::empty();
        let p = |n: &str| proven.contains(&n);
        names(&light_beside(
            &def,
            &step(),
            sels,
            None,
            &[],
            &Default::default(),
            &p,
        ))
        .into_iter()
        .map(String::from)
        .collect()
    }

    #[test]
    fn light_beside_picks_the_suites_that_need_nothing_of_the_cargo_run() {
        assert_eq!(
            pick(&sels(), &["proven"]),
            ["fmt", "clippy", "client-conformance"]
        );
    }

    #[test]
    fn a_suite_that_needs_nothing_asks_for_no_slot_beside_the_cargo_run() {
        let def = Definition::empty();
        let mut step = step();
        step.uses = [("compile".to_string(), 1), ("test-suite".to_string(), 1)].into();
        let fmt = side_needs(&def, &step, &suite("fmt", &[]));
        assert!(fmt.is_empty(), "{fmt:?}");
        let clippy = suite("clippy", &[("compile", 1)]);
        let got = side_needs(&def, &step, &clippy);
        assert_eq!(got, run_needs(&def, &step, &clippy));
        assert_eq!(got, Needs::of(&[("compile", 1), ("test-suite", 1)]));
    }

    #[test]
    fn light_beside_picks_nothing_without_a_cargo_suite_to_run() {
        let mut s = sels();
        s[0].selected = false;
        assert!(pick(&s, &[]).is_empty());
        // A cargo suite already proven for the tree is not run, so nothing goes beside it.
        assert!(pick(&sels(), &[CARGO_SUITE]).is_empty());
    }

    fn first(sels: &[Sel], proven: &[&str]) -> Vec<String> {
        let def = Definition::empty();
        let p = |n: &str| proven.contains(&n);
        let got = side_first(&def, &step(), sels, None, &p, &|_, s| Some(s));
        names(&got).into_iter().map(String::from).collect()
    }

    #[test]
    fn suites_that_need_nothing_go_side_by_side_without_a_cargo_suite() {
        let mut s = sels();
        s[0].selected = false;
        s.push(sel(suite("t0", &[]), true));
        let mut again = suite("again", &[]);
        again.rerun = Some("t {tests}".into());
        s.push(sel(again, true));
        // The quick suites and the ones that only build are handed over together. `rerun` only
        // builds, so it goes as before; `again` needs nothing but has a rerun.
        assert_eq!(
            first(&s, &["proven"]),
            ["fmt", "clippy", "client-conformance", "rerun", "t0"]
        );
        // With the cargo suite to run, they start beside it instead.
        s[0].selected = true;
        assert!(first(&s, &["proven"]).is_empty());
    }

    #[test]
    fn a_whole_only_or_proven_suite_is_not_started_early() {
        let mut whole = sel(suite("whole", &[]), true);
        whole.whole = true;
        let mut s = vec![
            sel(suite("a", &[]), true),
            sel(suite("b", &[]), true),
            whole,
            sel(suite("proven", &[]), true),
        ];
        assert_eq!(first(&s, &["proven"]), ["a", "b"]);
        // One suite alone has nothing to go beside.
        s.remove(1);
        assert!(first(&s, &["proven"]).is_empty());
    }
}

#[cfg(test)]
mod cargo_run_log_tests {
    use super::*;
    use mason_testing::{Case, Results, Status};

    fn done(outcome: SuiteOutcome, cases: Vec<(&str, Status)>) -> SuiteRun {
        SuiteRun::Done {
            outcome,
            results: Some(Results {
                cases: cases
                    .into_iter()
                    .map(|(n, s)| Case {
                        name: n.into(),
                        status: s,
                        ms: None,
                        credited: false,
                    })
                    .collect(),
                starved: vec![],
                broken: vec![],
            }),
            notes: vec![],
        }
    }

    #[test]
    fn a_passed_run_gives_ok_and_ignored_lines() {
        let r = done(
            SuiteOutcome::Proven,
            vec![("x::a", Status::Pass), ("x::b", Status::Skip)],
        );
        assert_eq!(
            cargo_run_log(&r, ["x::a", "x::b"]).as_deref(),
            Some("test x::a ... ok\ntest x::b ... ignored\n")
        );
    }

    #[test]
    fn a_test_the_run_left_out_is_listed_as_not_run() {
        let r = done(
            SuiteOutcome::Proven,
            vec![("x::a", Status::Pass), ("y::a", Status::Pass)],
        );
        // `x::b` was left out, and so was the second package's `y::a`.
        assert_eq!(
            cargo_run_log(&r, ["x::a", "x::b", "y::a", "y::a"]).as_deref(),
            Some(
                "test x::a ... ok\ntest y::a ... ok\ntest x::b ... ignored\n\
                 test y::a ... ignored\n"
            )
        );
    }

    #[test]
    fn a_red_reused_or_empty_run_gives_no_log() {
        let red = done(
            SuiteOutcome::Proven,
            vec![("x::a", Status::Fail("no".into()))],
        );
        assert!(cargo_run_log(&red, []).is_none());
        let reused = SuiteRun::Done {
            outcome: SuiteOutcome::Reused,
            results: None,
            notes: vec![],
        };
        assert!(cargo_run_log(&reused, []).is_none());
        let failed = done(SuiteOutcome::Failed, vec![("x::a", Status::Pass)]);
        assert!(cargo_run_log(&failed, []).is_none());
        let none = done(SuiteOutcome::Proven, vec![("x::a", Status::Skip)]);
        assert!(cargo_run_log(&none, []).is_none());
        let empty = done(SuiteOutcome::Proven, vec![]);
        assert!(cargo_run_log(&empty, []).is_none());
    }
}
