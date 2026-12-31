// SPDX-License-Identifier: GPL-3.0-or-later

//! #3750: the rolling full test keeps, per test, the last develop commit it passed on and runs
//! the changed and oldest ones in slices. Times are parameters; nothing here waits for time.

use crate::support::*;
use mason_core::rolling::{self as rules, Id, Load, Record};
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::rolling::{self, Coverage};
use mason_daemon::schedule::CiSpec;
use mason_daemon::Daemon;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const HOUR: u64 = 3_600_000;

/// A TAP suite, red while `legacy.broken` exists.
const CHECKS: &str = "#!/bin/sh\necho 1..2\necho 'ok 1 - alpha'\nif [ -f legacy.broken ]; then echo 'not ok 2 - legacy'; exit 1; fi\necho 'ok 2 - legacy'\n";

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 2
level = "unit"
"#;

/// Every change reaches every test.
struct All;

impl Coverage for All {
    fn changed(&self, _: &Id, _: &[String]) -> bool {
        true
    }
}

fn id(group: &str, name: &str) -> Id {
    Id {
        group: group.into(),
        name: name.into(),
        system: "linux".into(),
    }
}

fn passed(sha: &str, at: u64) -> Record {
    Record {
        pass_sha: sha.into(),
        pass_ms: at,
        ..Default::default()
    }
}

fn world() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        "[schedule.roll]\nkind = \"rolling\"\nevery = \"10m\"\nsuites = [\"checks\"]\n",
    );
    s.push_files(
        &[(".mason/mason.toml", DEF), ("checks.sh", CHECKS)],
        "setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.debt_interval = Duration::ZERO;
        c.introspect_interval = Duration::from_secs(36_000);
    });
    let pid = *d.projects().keys().next().unwrap();
    d.fetch_remote(pid).unwrap();
    d.reload_definition(pid);
    assert!(
        d.current_def(pid).testing.suite("checks").is_some(),
        "{:?}",
        d.definition_error(pid)
    );
    (s, d, pid)
}

fn tip(d: &Arc<Daemon>, pid: ProjectId) -> String {
    d.fetch_remote(pid).unwrap();
    let p = d.project(pid).unwrap().clone();
    mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string()
}

/// The run a post-land check or a debt payment makes: every listed suite on the tip.
fn run_on_tip(d: &Arc<Daemon>, pid: ProjectId) -> String {
    let at = tip(d, pid);
    mason_daemon::suites::run_whole(d, pid, &["checks".into()], &at, true, &|| true).unwrap();
    at
}

/// A full-test host an earlier daemon left running in the full test's checkout at `at`. It
/// waits for `go`, then writes to `said` whether its tree is still there.
fn left_running(s: &Scratch, d: &Arc<Daemon>, pid: ProjectId, at: &str) -> String {
    use mason_step_host::launcher::{spawn_host, SpawnOptions};
    let p = d.project(pid).unwrap().clone();
    let wt = d.cfg.task_dir(0).join(format!("full-{}", p.id)).join("wt");
    let add = ["worktree", "add", "--detach", &wt.to_string_lossy(), at];
    mason_landing::git::run(&p.path, &add).unwrap();
    let id = format!("full-{}-u-earlier", p.id);
    let script = format!(
        "while [ ! -f '{dir}/go' ]; do sleep 0.05; done; \
         if [ -f checks.sh ]; then echo kept; else echo gone; fi > '{dir}/said'",
        dir = s.root.path().display()
    );
    spawn_host(&SpawnOptions {
        host_bin: d.cfg.host_bin.clone(),
        root: d.cfg.hosts_dir(),
        id: id.clone(),
        cmd: vec!["sh".into(), "-c".into(), script],
        cwd: Some(wt),
        env: vec![],
        clear_env: false,
        stdin: None,
        linger: Duration::from_secs(5),
        heartbeat: d.cfg.heartbeat,
        agent: false,
    })
    .unwrap();
    wait_for("the earlier host to run", 60, || host_running(d, &id));
    id
}

fn host_running(d: &Daemon, id: &str) -> bool {
    matches!(
        mason_step_host::registry::status_of(&d.cfg.hosts_dir().join(id)),
        Ok(s) if s.state == mason_step_host::registry::HostState::Running
    )
}

#[test]
fn a_full_test_keeps_the_tree_a_surviving_host_runs_in() {
    let (s, d, pid) = world();
    let id = left_running(&s, &d, pid, &tip(&d, pid));
    run_on_tip(&d, pid);
    std::fs::write(s.root.path().join("go"), "").unwrap();
    wait_for("the earlier host to end", 60, || !host_running(&d, &id));
    let said = std::fs::read_to_string(s.root.path().join("said")).unwrap();
    assert_eq!(said.trim(), "kept");
}

#[test]
fn a_full_test_stops_a_surviving_host_of_another_commit() {
    let (s, d, pid) = world();
    let id = left_running(&s, &d, pid, &tip(&d, pid));
    s.push_files(&[("more.txt", "more\n")], "move the tip");
    run_on_tip(&d, pid);
    assert!(!host_running(&d, &id));
}

fn spec() -> CiSpec {
    CiSpec {
        suites: vec!["checks".into()],
        ..Default::default()
    }
}

#[test]
fn the_oldest_and_changed_tests_run_first() {
    let now = 1000 * HOUR;
    let universe: Vec<Id> = ["changed", "fresh", "never", "old", "older", "on_tip"]
        .iter()
        .map(|n| id("cargo", n))
        .collect();
    let records: BTreeMap<Id, Record> = [
        ("changed", passed("moved", now - HOUR)),
        ("fresh", passed("same", now - HOUR)),
        ("old", passed("same", now - 30 * HOUR)),
        ("older", passed("same", now - 40 * HOUR)),
        ("on_tip", passed("tip", now - 100 * HOUR)),
    ]
    .into_iter()
    .map(|(n, r)| (id("cargo", n), r))
    .collect();
    let due = rules::order(&universe, &records, "tip", now, &mut |_, from| {
        from == "moved"
    });
    let names: Vec<&str> = due.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["never", "changed", "older", "old"]);
    // A slice holds at most its budget of measured time (60 s each here), and at least one.
    let slices = rules::slices(&due, &records, 2 * rules::DEFAULT_TEST_MS, 1);
    assert_eq!(slices, [due[..2].to_vec()]);
    assert_eq!(rules::slices(&due, &records, 1, 2).len(), 2);
}

#[test]
fn a_slice_yields_to_task_and_landing_work() {
    let load = |waiting, used| Load {
        waiting,
        used,
        limit: 20,
    };
    assert!(rules::may_start(load(1, 0), 25).is_err());
    assert!(rules::may_start(load(0, 20), 25).is_err());
    // Its share of the pool, or what is spare if that is less.
    assert_eq!(rules::may_start(load(0, 0), 25), Ok(5));
    assert_eq!(rules::may_start(load(0, 18), 25), Ok(2));
}

#[test]
fn a_pass_from_a_post_land_run_counts_for_the_rolling_test() {
    let (_s, d, pid) = world();
    let at = run_on_tip(&d, pid);
    let records = d.store.test_history("scratch").unwrap();
    let kept: Vec<(&str, &str, bool)> = records
        .iter()
        .map(|(i, r)| (i.name.as_str(), r.pass_sha.as_str(), r.passing()))
        .collect();
    assert_eq!(
        kept,
        [("alpha", at.as_str(), true), ("legacy", at.as_str(), true)]
    );
    let said = rolling::pass(&d, pid, "roll", &spec(), &All, now_ms());
    assert_eq!(said, "nothing due among 2 test(s)");
}

#[test]
fn a_red_slice_names_the_commits_since_the_last_pass() {
    let (s, d, pid) = world();
    let good = run_on_tip(&d, pid);
    s.push_files(&[("legacy.broken", "x\n")], "break the legacy check");
    let said = rolling::pass(&d, pid, "roll", &spec(), &All, now_ms());
    assert!(said.contains("ran 2 test(s) in 1 slice(s)"), "{said}");
    assert!(said.contains("1 red; filed #"), "{said}");
    let task = d
        .world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title.starts_with("legacy fails on"))
        .cloned()
        .expect("a fix task");
    assert!(
        task.body.contains("break the legacy check"),
        "{}",
        task.body
    );
    assert!(task.body.contains(&good), "{}", task.body);
    // The same red again files nothing more.
    let again = rolling::pass(&d, pid, "roll", &spec(), &All, now_ms());
    assert!(!again.contains("filed"), "{again}");
    // The status says how old the oldest result is.
    let p = d.project(pid).unwrap().clone();
    let shown = p
        .schedules()
        .into_iter()
        .find(|x| x.name == "roll")
        .unwrap();
    let view = rolling::view(&d, &p, &shown);
    assert!(
        view["line"]
            .as_str()
            .unwrap()
            .contains("oldest result 0 h old"),
        "{view}"
    );
}

#[test]
fn a_commit_is_fully_tested_when_every_test_has_a_standing_pass() {
    let universe = [id("cargo", "a"), id("cargo", "b")];
    let mut records: BTreeMap<Id, Record> = [
        (universe[0].clone(), passed("c2", 2)),
        (universe[1].clone(), passed("c1", 1)),
    ]
    .into();
    // `b` passed on an earlier commit: it stands while what it covers is unchanged.
    assert!(rules::fully_tested(
        &universe,
        &records,
        "c2",
        &mut |_, _| false
    ));
    assert!(!rules::fully_tested(
        &universe,
        &records,
        "c2",
        &mut |_, _| true
    ));
    records.get_mut(&universe[1]).unwrap().red_ms = 3;
    assert!(!rules::fully_tested(
        &universe,
        &records,
        "c2",
        &mut |_, _| false
    ));

    let (s, d, pid) = world();
    let at = run_on_tip(&d, pid);
    rolling::pass(&d, pid, "roll", &spec(), &All, now_ms());
    assert!(d.store.rolling_tested("scratch", &at).unwrap());
    // A commit that changes only what no suite reads keeps every pass standing.
    s.push_files(&[("docs/note.md", "note\n")], "a note");
    let next = tip(&d, pid);
    assert!(!d.store.rolling_tested("scratch", &next).unwrap());
    rolling::pass(&d, pid, "roll", &spec(), &All, now_ms());
    assert!(d.store.rolling_tested("scratch", &next).unwrap());
}

#[test]
fn shards_are_sized_by_measured_times() {
    let (_s, d, _pid) = world();
    rolling::record_log(
        &d,
        "scratch",
        "abc",
        "exit-scripts (ubuntu-latest, 1)",
        "MASON-EXIT-TIME s01 600\nMASON-EXIT-TIME s02 50\nMASON-EXIT-TIME s05 9\nFAILED: scripts/exit/s05.sh\n",
    );
    let input = rolling::weights_input(&d, "scratch");
    // The red script has no measured pass.
    assert_eq!(input, "s01:600,s02:50");

    let dir = tempfile::tempdir().unwrap();
    for n in ["s01", "s02", "s03", "s04"] {
        std::fs::write(dir.path().join(format!("{n}.sh")), "true\n").unwrap();
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let run = |cmd: &str, envs: &[(&str, &str)]| {
        let out = std::process::Command::new("bash")
            .args(["-c", cmd])
            .current_dir(&root)
            .env("MASON_EXIT_DIR", dir.path())
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // A deleted script left in the macOS list would fail the shard it falls in.
    let listed = std::fs::read_to_string(root.join(rolling::MACOS_ONLY)).unwrap();
    for name in listed.lines().filter(|l| l.starts_with('s')) {
        let name = name.split(' ').next().unwrap();
        assert!(
            root.join(format!("scripts/exit/{name}.sh")).exists(),
            "{name} is in the macOS list but has no script"
        );
    }
    // As the workflow writes its input down.
    run(
        r#"printf '%s\n' "$W" | tr ',' '\n' | tr ':' ' ' > "$MASON_EXIT_DIR/weights.measured.txt""#,
        &[("W", &input)],
    );
    let shard = |i: &str| {
        run(
            "bash scripts/run-exit-scripts.sh",
            &[("MASON_EXIT_PLAN", "1"), ("MASON_EXIT_SHARD", i)],
        )
        .lines()
        .map(|l| l.rsplit('/').next().unwrap().to_string())
        .collect::<Vec<_>>()
    };
    // The slow script has a shard to itself.
    assert_eq!(shard("1/2"), ["s01.sh"]);
    assert_eq!(shard("2/2"), ["s02.sh", "s03.sh", "s04.sh"]);
    let count = run(
        "bash scripts/run-exit-scripts.sh",
        &[
            ("MASON_EXIT_SHARDS_FOR", "600"),
            ("MASON_EXIT_SHARDS_MIN", "1"),
        ],
    );
    assert_eq!(count.trim(), "2");
}
