// SPDX-License-Identifier: GPL-3.0-or-later

//! #3326: a restart keeps the suite runs of the same tree, whatever moved the command (the
//! known-red list, the skip list), and still cancels the run of another tree. Decided by the
//! function the recovered test step calls on the runs on record; no clock is read.
//!
//! #4461: the same for a landing batch, on real daemons: a run of the same tree is attached to,
//! and one the restart stopped is followed by a run of only what had not finished.

#[cfg(unix)]
use crate::landing_speculation_restart::{reopened, restart, run_count, stop};
use crate::support::lw;
#[cfg(unix)]
use crate::support::*;
use mason_daemon::suites::{self, restart_decision, RestartRun};

const SEL: &str = "the suite's own command and picked tests";

fn run<'a>(id: &'a str, tree: &'a str, cmd: &'a str, skips: &'a [&'a str]) -> RestartRun<'a> {
    RestartRun {
        id,
        tree,
        cmd,
        sel: SEL,
        skips,
    }
}

#[test]
fn a_finished_run_survives_a_restart_whose_known_red_list_changed() {
    // The run on record left out one known-red test; the ledger now holds two.
    let old = [run("t1-u-cargo", "TREE", "cargo test --skip a", &["a"])];
    let now = run("", "TREE", "cargo test --skip a --skip b", &["a", "b"]);
    let (attach, cancel, tree_changed, command_changed) = restart_decision(&old, &now);
    assert_eq!(attach.as_deref(), Some("t1-u-cargo"), "the run is kept");
    assert!(cancel.is_empty());
    assert!(!tree_changed, "no tree changed");
    assert!(command_changed);
    // A ledger that lost its entries: the old run left out nothing the new one runs either way.
    let now = run("", "TREE", "cargo test", &[]);
    let old = [run("t1-u-cargo", "TREE", "cargo test", &[])];
    assert_eq!(
        restart_decision(&old, &now).0.as_deref(),
        Some("t1-u-cargo")
    );
}

#[test]
fn a_newly_selected_test_runs_alone_after_a_restart() {
    // The run on record left out `a`; the new command runs it. The old run never ran `a`, so it
    // is never taken for a pass of `a`: it is not attached to (the follow-up run of just `a` is
    // not built yet, so the suite starts again for this tree).
    let old = [run("t1-u-cargo", "TREE", "cargo test --skip a", &["a"])];
    let now = run("", "TREE", "cargo test", &[]);
    let (attach, cancel, tree_changed, _) = restart_decision(&old, &now);
    assert_eq!(attach, None);
    assert_eq!(cancel, vec!["t1-u-cargo".to_string()]);
    assert!(
        !tree_changed,
        "the tree is the same, only the command changed"
    );
}

#[test]
fn a_run_for_another_tree_is_still_cancelled() {
    let old = [run("t1-u-cargo", "TREE-1", "cargo test", &[])];
    // Same command, another tree.
    let now = run("", "TREE-2", "cargo test", &[]);
    let (attach, cancel, tree_changed, _) = restart_decision(&old, &now);
    assert_eq!(
        attach, None,
        "a result for another tree is never carried over"
    );
    assert_eq!(cancel, vec!["t1-u-cargo".to_string()]);
    assert!(tree_changed);
    // Another tree and a command that would otherwise be covered: still cancelled.
    let now = run("", "TREE-2", "cargo test --skip a", &["a"]);
    assert_eq!(restart_decision(&old, &now).0, None);
}

#[test]
fn a_local_run_after_a_collected_github_run_starts_with_an_empty_log() {
    let def = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"src/**" = ["cargo"]

[suite.cargo]
command = "true"
rerun = "echo 'TAP version 13'; echo '1..1'; echo 'ok 1 - {tests}'"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let w = lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\n",
        &[(".mason/mason.toml", def), ("src/a.txt", "")],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let project = w.d.project(pid).unwrap().clone();
    let logs = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    // What a collected GitHub run under this id leaves: a long log, its record, no host.
    let id = "b90-r1x-n-cargo";
    let log = logs.path().join(format!("{id}.log"));
    std::fs::write(&log, "a line from the GitHub run\n".repeat(1000)).unwrap();
    std::fs::write(
        logs.path().join(format!("{id}.remote")),
        "sha=abc\ncollected=1\n",
    )
    .unwrap();
    let out = suites::run_alone(
        &w.d,
        &project,
        &w.d.current_def(pid),
        &[("cargo".to_string(), vec!["only".to_string()])].into(),
        tree.path(),
        logs.path(),
        "b90-r1x",
        None,
        false,
        false,
        &suites::BatchCover::default(),
    );
    assert!(out.green, "{:?}", out.notes);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("ok 1 - only") && !text.contains("GitHub"),
        "{text}"
    );
    // Left there, a later GitHub placement of this tree would read the local log as its own.
    assert!(!logs.path().join(format!("{id}.remote")).exists());
}

#[cfg(unix)]
#[test]
fn a_batch_run_of_the_same_tree_and_selection_is_attached_after_a_restart() {
    use crate::support::orphans::blocking_loop;
    let w = lw::world(
        "window = \"0s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let release = w.s.root.path().join("release");
    let runs = w.s.root.path().join("suite-runs");
    let script = format!(
        "#!/bin/sh\necho run >> '{}'\n{wait}\necho 1..1\necho 'ok 1 - integration'\n",
        runs.display(),
        wait = blocking_loop(w.s.root.path(), &release, std::process::id(), "0.1"),
    );
    w.s.push_files(&[("checks.sh", &script)], "blocking suite");
    let task = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to run its suite", 90, || run_count(&runs) == 1);
    let batch = w.d.store.batches(Some("scratch"), 1).unwrap()[0].id;
    let lw::W { s, d } = w;
    stop(d);
    let w = lw::W { d: restart(&s), s };
    let note = || w.d.store.batch(batch).unwrap().unwrap().note;
    wait_for("the batch to be reopened", 90, || reopened(&w.d, batch));
    std::fs::write(&release, "").unwrap();
    wait_for("the task to land", 120, || w.landed(task));
    assert_eq!(run_count(&runs), 1, "{}", note());
    assert!(!note().contains("started again"), "{}", note());
}

/// A stand-in for `cargo test` over the crates: a `Running` block for each library asked for,
/// and the library of `d` blocks the first time.
#[cfg(unix)]
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
for c in $(echo "$*" | tr ' ' '\n' | grep -A1 '^-p$' | grep -v -e '^-p$' -e '^--$'); do
  case "$*" in *--doc*) echo "   Doc-tests $c"; echo "test result: ok. 0 passed; 0 failed"; continue ;; esac
  echo "     Running unittests crates/$c/src/lib.rs (target/debug/deps/$c-0123456789abcdef)"
  echo "running 1 test"
  if [ "$c" = d ] && [ ! -e "$log.hung" ]; then
    touch "$log.hung"; echo "test d::slow has been running for over 60 seconds"; exec sleep 600
  fi
  echo "test $c::fast ... ok"
  echo
  echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured"
done
"##;

#[cfg(unix)]
#[test]
fn a_run_stopped_by_a_restart_reruns_only_what_had_not_finished() {
    use mason_step_host::registry::{status_of, HostState};
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let def = format!(
        r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"crates/**" = ["cargo"]

[suite.cargo]
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} {{tests_for_change}}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
"#,
        log = log.display()
    );
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let crates: Vec<(String, String)> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .flat_map(|n| {
            [
                (format!("crates/{n}/Cargo.toml"), manifest(n)),
                (format!("crates/{n}/src/lib.rs"), String::new()),
            ]
        })
        .collect();
    let mut files: Vec<(&str, &str)> = vec![
        (".mason/mason.toml", &def),
        ("run.sh", RUN),
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        ),
    ];
    files.extend(crates.iter().map(|(p, c)| (p.as_str(), c.as_str())));
    let w = lw::world_with(
        "window = \"0s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n",
        &|_| {
            "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n"
                .to_string()
        },
        &files,
    );
    let changed: Vec<(String, String)> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|c| {
            (
                format!("crates/{c}/src/lib.rs"),
                format!("pub fn {c}() {{}}\n"),
            )
        })
        .collect();
    let changed: Vec<(&str, &str)> = changed
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let task = w.task("one", &changed);
    let ran = || -> Vec<String> {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    };
    wait_for("the run to block in d", 120, || ran().len() == 4);
    // The suite's host, and the output the daemon has of it.
    let hosts = w.s.data_dir.join("h");
    let host = std::fs::read_dir(&hosts)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().contains("-u-cargo"))
        .expect("the suite's host")
        .path();
    let batch = w.d.store.batches(Some("scratch"), 1).unwrap()[0].id;
    let logs = w.d.cfg.task_dir(0).parent().unwrap().join("batches");
    let output = logs.join(batch.to_string()).join(format!(
        "{}.log",
        host.file_name().unwrap().to_string_lossy()
    ));
    wait_for("its output to be collected", 60, || {
        std::fs::read_to_string(&output).is_ok_and(|t| t.contains("d::slow has been"))
    });
    let lw::W { s, d } = w;
    stop(d);
    // The restart stops the run: its host dies with no result.
    let kv = std::fs::read_to_string(host.join("host.kv")).unwrap();
    let pid: i32 = kv
        .lines()
        .find_map(|l| l.strip_prefix("host_pid="))
        .expect("the host's pid")
        .parse()
        .unwrap();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_for("the host to be gone", 60, || {
        status_of(&host).is_ok_and(|h| h.state == HostState::Lost)
    });
    kill_hosts(&s.data_dir);
    let w = lw::W { d: restart(&s), s };
    wait_for("the task to land", 180, || w.landed(task));
    let note = w.d.store.batch(batch).unwrap().unwrap().note;
    let lib = |c: &str| format!("-p {c} --lib");
    assert_eq!(
        ran(),
        ["a", "b", "c", "d", "d", "e"].map(lib).to_vec(),
        "{note}"
    );
    assert!(note.contains("stopped by a restart"), "{note}");
}
