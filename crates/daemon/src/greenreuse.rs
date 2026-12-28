// SPDX-License-Identifier: GPL-3.0-or-later
//! What a task's `run_check` carries from its last green (#1283, s1358).
//!
//! For each suite the daemon remembers the tree of the task's last green check of it, across
//! rounds, and the tests that failed since. The next check of that suite runs what the files
//! changed between that tree and now select, what failed since, and the task's own exit scripts;
//! everything else keeps its green. The key is the tree diff, not cargo's dep-info, so it works
//! the same when the coordinator has no target directory (remote mode).
//!
//! A path whose change selects everything (an unmapped one) still runs everything: the impact
//! map and the narrowing see the changed-since-green list where they saw the branch's.

use mason_landing::git;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The last green of one suite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Green {
    /// The tree (a git tree object) the suite was green on.
    pub tree: String,
    /// The run that proved it, for the reply.
    pub from: String,
    /// The tests or scripts that failed since that green, sorted.
    pub failed: Vec<String>,
}

/// What a green's `from` starts with when the submit gate proved it (#1670). Only these are
/// reused by the test step.
pub const GATE_PREFIX: &str = "gate:";

/// The greens of a task, by suite name.
pub type Greens = BTreeMap<String, Green>;

/// The green the submit gate left for `suite` on exactly `tree` (#1670), if there is one: a
/// green of the same suite on the same tree, with nothing red since, that the gate (not an
/// agent's own check) proved. The test step leaves such a suite out of its run.
pub fn gate_green<'a>(greens: &'a Greens, suite: &str, tree: &str) -> Option<&'a Green> {
    greens
        .get(suite)
        .filter(|g| g.tree == tree && g.failed.is_empty() && g.from.starts_with(GATE_PREFIX))
}

/// What the test step's log says of a suite it did not run for the gate's green.
pub fn gate_line(suite: &str, g: &Green) -> String {
    format!(
        "{suite}: green at the submit gate on this tree, not run again ({})",
        g.from.trim_start_matches(GATE_PREFIX)
    )
}

fn file(task_dir: &Path) -> PathBuf {
    task_dir.join("greens.json")
}

/// Read a task's greens; none when there is no file or it cannot be read.
pub fn load(task_dir: &Path) -> Greens {
    let Some(v) = std::fs::read_to_string(file(task_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    else {
        return Greens::new();
    };
    let mut out = Greens::new();
    for (suite, g) in v.as_object().into_iter().flatten() {
        let text = |k: &str| g.get(k).and_then(|x| x.as_str()).map(String::from);
        let (Some(tree), Some(from)) = (text("tree"), text("from")) else {
            continue;
        };
        let failed = g
            .get("failed")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
        out.insert(suite.clone(), Green { tree, from, failed });
    }
    out
}

/// Keep a task's greens.
pub fn save(task_dir: &Path, greens: &Greens) {
    let v: serde_json::Map<String, serde_json::Value> = greens
        .iter()
        .map(|(k, g)| {
            (
                k.clone(),
                serde_json::json!({"tree": g.tree, "from": g.from, "failed": g.failed}),
            )
        })
        .collect();
    let _ = std::fs::write(file(task_dir), serde_json::Value::Object(v).to_string());
}

/// A path in the temp directory no other call shares.
fn scratch(what: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("mason-{what}-{}-{n}", std::process::id()))
}

/// The tree of the worktree as it is now, uncommitted and untracked files included, as a git
/// tree object. `None` if git cannot say.
pub fn worktree_tree(wt: &Path) -> Option<String> {
    // A scratch index, so the agent's own is not touched; read-tree makes the file.
    let path = scratch("green-index");
    let run = |args: &[&str]| -> Option<String> {
        let out = mason_landing::git::command_in(wt)
            .args(args)
            .env("GIT_INDEX_FILE", &path)
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    run(&["read-tree", "HEAD"])?;
    run(&["add", "-A"])?;
    let tree = run(&["write-tree"]);
    let _ = std::fs::remove_file(&path);
    tree.filter(|t| !t.is_empty())
}

/// The commit and tree of the worktree's `HEAD` when its tracked and untracked files (not the
/// ignored ones) are exactly that tree; `None` otherwise.
pub fn committed(wt: &Path) -> Option<(String, String)> {
    let rev = |r: &str| Some(git::run(wt, &["rev-parse", r]).ok()?.trim().to_string());
    let (head, tree) = (rev("HEAD")?, rev("HEAD^{tree}")?);
    (worktree_tree(wt)? == tree).then_some((head, tree))
}

/// The files that differ between the tree `green` and the tree `now`, kept to those the branch
/// itself changes (`branch`, its files against the base). A base commit merged in since the
/// green counts only where it touches the branch's files (N2). `None` if the green tree is gone.
pub fn changed_since(wt: &Path, green: &str, now: &str, branch: &[String]) -> Option<Vec<String>> {
    let out = git::run(wt, &["diff", "--name-only", green, now]).ok()?;
    let mut v: Vec<String> = out
        .lines()
        .filter(|l| !l.is_empty() && branch.iter().any(|b| b == l))
        .map(String::from)
        .collect();
    v.sort();
    v.dedup();
    Some(v)
}

/// The exit scripts of the branch itself: the ones under `scripts/exit/` that its files add or
/// edit and that exist in the worktree (a deleted one has nothing to run).
pub fn own_exit_scripts(wt: &Path, branch: &[String]) -> Vec<String> {
    let mut v: Vec<String> = branch
        .iter()
        .filter(|p| is_runnable_exit(p) && wt.join(p).exists())
        .cloned()
        .collect();
    v.sort();
    v
}

/// Every runnable script under `wt`'s `scripts/exit/`, as sorted paths.
pub fn runnable_exit_scripts(wt: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(wt.join("scripts/exit"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| format!("scripts/exit/{}", e.file_name().to_string_lossy()))
        .filter(|p| is_runnable_exit(p))
        .collect();
    v.sort();
    v
}

fn is_runnable_exit(p: &str) -> bool {
    p.starts_with("scripts/exit/")
        && p.ends_with(".sh")
        && p.matches('/').count() == 2
        && !p.ends_with("-real.sh")
        && !p.ends_with("-manual.sh")
}

/// The scripts under `scripts/exit/` that failed, from the output of the exit-scripts runner:
/// its `FAIL sNNN` lines (a script not run for time is `FAIL sNNN (not run: ...)` and counts).
pub fn failed_exit_names(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("FAIL "))
        .filter_map(|r| r.split_whitespace().next())
        .map(String::from)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The runnable scripts that the names of failed exit scripts point at, as paths. A name may carry
/// the runner's note after the script (`s12 (not run: out of time)`): the first word is the script.
pub fn exit_paths_of(wt: &Path, names: &[String]) -> Vec<String> {
    let mut v: Vec<String> = names
        .iter()
        .filter_map(|n| n.split_whitespace().next())
        .map(|n| {
            if n.contains('/') {
                n.to_string()
            } else {
                format!("scripts/exit/{}.sh", n.trim_end_matches(".sh"))
            }
        })
        .filter(|p| is_runnable_exit(p) && wt.join(p).exists())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Where a task's check keeps the exit scripts that failed in its last `exit-scripts` check.
const CHECK_EXIT_RED: &str = "check-exit-red.json";

/// The exit scripts that were red for the task: those that failed in its last `exit-scripts`
/// check, and, when the test step went red after that check (or no check kept a record), the
/// failing names that step kept (`repeat-red.json`). Names, as the runner prints them.
pub fn check_exit_red(task_dir: &Path) -> Vec<String> {
    let mine = task_dir.join(CHECK_EXIT_RED);
    let mut v: Vec<String> = std::fs::read_to_string(&mine)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default();
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let step = task_dir.join("repeat-red.json");
    let newer = match (modified(&step), modified(&mine)) {
        (Some(s), Some(m)) => s > m,
        (Some(_), None) => true,
        _ => false,
    };
    if newer {
        v.extend(crate::repeatred::last_red(task_dir));
    }
    v.sort();
    v.dedup();
    v
}

/// Keep the exit scripts that failed in a check (none after a pass).
pub fn save_check_exit_red(task_dir: &Path, names: &[String]) {
    let _ = std::fs::write(
        task_dir.join(CHECK_EXIT_RED),
        serde_json::json!(names).to_string(),
    );
}

/// The exit scripts a develop check runs (decision 1709): the branch's own, and the ones that
/// were red for the task, as `(own, red)`. Not the coverage selection: the test step runs that.
pub fn exit_scripts_for_check(
    wt: &Path,
    branch: &[String],
    task_dir: &Path,
) -> (Vec<String>, Vec<String>) {
    let own = own_exit_scripts(wt, branch);
    let red = exit_paths_of(wt, &check_exit_red(task_dir));
    (own, red)
}

/// What a check does with a suite that has a green.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing since the green selects it, nothing failed: it keeps its green.
    Carry,
    /// Run it over these files (changed since the green) and these failed names.
    Run,
}

/// Does a suite with a green run? `selected`: the impact map selects it for the files changed
/// since the green. `failed`: names that failed since. `own`: it has scripts of its own to run.
pub fn plan(selected: bool, failed: &[String], own: bool) -> Plan {
    if selected || !failed.is_empty() || own {
        Plan::Run
    } else {
        Plan::Carry
    }
}

/// A line for the reply: what a suite kept.
pub fn carried_line(suite: &str, g: &Green, why: &str) -> String {
    format!(
        "{suite}: carried, still green from {} (tree {}); {why}",
        g.from,
        g.tree.chars().take(10).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(wt: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=a@b", "-c", "user.name=t"])
            .args(args)
            .current_dir(wt)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        sh(d.path(), &["init", "-q"]);
        std::fs::write(d.path().join("a.rs"), "1").unwrap();
        std::fs::write(d.path().join("b.rs"), "1").unwrap();
        sh(d.path(), &["add", "-A"]);
        sh(d.path(), &["commit", "-q", "-m", "x"]);
        d
    }

    #[test]
    fn greens_are_read_back_and_a_missing_file_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert!(load(d.path()).is_empty());
        let mut g = Greens::new();
        g.insert(
            "cargo".into(),
            Green {
                tree: "abc".into(),
                from: "run 1".into(),
                failed: vec!["t::a".into()],
            },
        );
        save(d.path(), &g);
        assert_eq!(load(d.path()), g);
    }

    fn green(tree: &str, from: &str, failed: &[&str]) -> Greens {
        let mut g = Greens::new();
        g.insert(
            "fmt".into(),
            Green {
                tree: tree.into(),
                from: from.into(),
                failed: failed.iter().map(|s| s.to_string()).collect(),
            },
        );
        g
    }

    #[test]
    fn only_a_gate_green_on_exactly_the_same_tree_is_reused_by_the_test_step() {
        let g = green("t1", "gate:run7", &[]);
        assert!(gate_green(&g, "fmt", "t1").is_some());
        // A new commit after the gate is a different tree: everything runs.
        assert!(gate_green(&g, "fmt", "t2").is_none());
        // Another suite has no gate green.
        assert!(gate_green(&g, "clippy", "t1").is_none());
        // An agent's own check does not stand for the gate, and neither does a green with
        // failures recorded since.
        assert!(gate_green(&green("t1", "run7", &[]), "fmt", "t1").is_none());
        assert!(gate_green(&green("t1", "gate:run7", &["a"]), "fmt", "t1").is_none());
        let line = gate_line("fmt", &g["fmt"]);
        assert!(
            line.contains("green at the submit gate on this tree, not run again"),
            "{line}"
        );
    }

    #[test]
    fn the_tree_follows_edits_and_untracked_files_but_not_the_index() {
        let d = repo();
        let t0 = worktree_tree(d.path()).unwrap();
        assert_eq!(worktree_tree(d.path()).unwrap(), t0);
        std::fs::write(d.path().join("a.rs"), "2").unwrap();
        let t1 = worktree_tree(d.path()).unwrap();
        assert_ne!(t0, t1);
        std::fs::write(d.path().join("new.rs"), "x").unwrap();
        let t2 = worktree_tree(d.path()).unwrap();
        assert_ne!(t1, t2);
        let diff = changed_since(
            d.path(),
            &t0,
            &t2,
            &["a.rs".into(), "new.rs".into(), "b.rs".into()],
        )
        .unwrap();
        assert_eq!(diff, vec!["a.rs".to_string(), "new.rs".to_string()]);
    }

    #[test]
    fn a_file_changed_since_the_green_but_not_by_the_branch_is_left_out() {
        let d = repo();
        let t0 = worktree_tree(d.path()).unwrap();
        std::fs::write(d.path().join("a.rs"), "2").unwrap();
        std::fs::write(d.path().join("b.rs"), "2").unwrap();
        let t1 = worktree_tree(d.path()).unwrap();
        // b.rs came in with a base merge: the branch has not touched it.
        let diff = changed_since(d.path(), &t0, &t1, &["a.rs".into()]).unwrap();
        assert_eq!(diff, vec!["a.rs".to_string()]);
    }

    #[test]
    fn a_green_tree_that_is_gone_is_none() {
        let d = repo();
        let t = worktree_tree(d.path()).unwrap();
        let bad = "0123456789012345678901234567890123456789";
        assert!(changed_since(d.path(), bad, &t, &[]).is_none());
    }

    #[test]
    fn own_exit_scripts_are_the_runnable_ones_the_branch_adds_and_that_exist() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("scripts/exit")).unwrap();
        for n in ["s1.sh", "s2-real.sh"] {
            std::fs::write(d.path().join("scripts/exit").join(n), "").unwrap();
        }
        let branch: Vec<String> = [
            "scripts/exit/s1.sh",
            "scripts/exit/s2-real.sh",
            "scripts/exit/s3.sh",
            "crates/x/src/a.rs",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(own_exit_scripts(d.path(), &branch), ["scripts/exit/s1.sh"]);
    }

    #[test]
    fn failed_exit_scripts_are_read_from_fail_lines_and_found_as_paths() {
        let text = "PASS s1\nFAIL s2\nFAIL s3 (not run: out of time)\nNOT RUN s4 (over 9 s)\n";
        let names = failed_exit_names(text);
        assert_eq!(names, ["s2", "s3"]);
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("scripts/exit")).unwrap();
        std::fs::write(d.path().join("scripts/exit/s2.sh"), "").unwrap();
        assert_eq!(exit_paths_of(d.path(), &names), ["scripts/exit/s2.sh"]);
    }

    #[test]
    fn a_suite_runs_when_selected_or_failed_or_has_own_scripts_and_is_otherwise_carried() {
        assert_eq!(plan(false, &[], false), Plan::Carry);
        assert_eq!(plan(true, &[], false), Plan::Run);
        assert_eq!(plan(false, &["t::a".into()], false), Plan::Run);
        assert_eq!(plan(false, &[], true), Plan::Run);
    }
    fn scripts_dir(names: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("scripts/exit")).unwrap();
        for n in names {
            std::fs::write(d.path().join("scripts/exit").join(format!("{n}.sh")), "").unwrap();
        }
        d
    }

    #[test]
    fn a_check_gets_the_branchs_own_scripts_and_the_ones_that_were_red_not_a_selection() {
        let d = scripts_dir(&["s1", "s2", "s3"]);
        let task = tempfile::tempdir().unwrap();
        let branch: Vec<String> = ["scripts/exit/s1.sh", "crates/x/src/a.rs", "Cargo.lock"]
            .map(String::from)
            .to_vec();
        // Nothing red yet: only its own.
        let (own, red) = exit_scripts_for_check(d.path(), &branch, task.path());
        assert_eq!((own, red), (vec!["scripts/exit/s1.sh".to_string()], vec![]));
        // A check that failed s2 (and a script that is gone) keeps it for the next one.
        save_check_exit_red(
            task.path(),
            &["s2".into(), "s9 (not run: out of time)".into()],
        );
        let (own, red) = exit_scripts_for_check(d.path(), &branch, task.path());
        assert_eq!(own, ["scripts/exit/s1.sh"]);
        assert_eq!(red, ["scripts/exit/s2.sh"]);
        // A pass clears it.
        save_check_exit_red(task.path(), &[]);
        let (_, red) = exit_scripts_for_check(d.path(), &branch, task.path());
        assert!(red.is_empty());
    }

    #[test]
    fn the_test_steps_last_red_scripts_are_read_when_it_is_newer_than_the_checks_record() {
        let d = scripts_dir(&["s1", "s3"]);
        let task = tempfile::tempdir().unwrap();
        // No check record: the test step's red counts, with the runner's note after the name.
        crate::repeatred::keep_last_red(task.path(), &["s3 (not run: out of time)".to_string()]);
        let (_, red) = exit_scripts_for_check(d.path(), &[], task.path());
        assert_eq!(red, ["scripts/exit/s3.sh"]);
        // A check that passed after it clears the record, and the older test red no longer counts.
        save_check_exit_red(task.path(), &[]);
        let at = |f: &str, secs: u64| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(task.path().join(f))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        at("repeat-red.json", 1000);
        at("check-exit-red.json", 2000);
        let (_, red) = exit_scripts_for_check(d.path(), &[], task.path());
        assert!(red.is_empty(), "{red:?}");
    }
}
