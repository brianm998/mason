// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1392: after a repeated red, `develop_attempts` runs two develop sessions in separate
//! worktrees, keeps the first green one and removes the other. Off by default.

use crate::support;
use mason_core::*;
use mason_step_host::registry::{HostState, Registry};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

/// A develop turn with a new commit each time. Only the session told it is attempt B makes the
/// test pass.
fn turn() -> Value {
    json!([
        {"sh": "uuidgen > round.txt; case \"$FAKE_PROMPT\" in *'You are attempt B'*) echo ok > fixed.txt;; esac; git add -A && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}}
    ])
}

fn script() -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [turn(), turn(), turn(), turn()]}})
}

fn develop_launches(d: &std::sync::Arc<mason_daemon::Daemon>, t: TaskId) -> Vec<u64> {
    d.store
        .launches_for_task(t.0)
        .unwrap()
        .into_iter()
        .filter(|l| l.step == "develop" && l.kind == "launch")
        .map(|l| l.run)
        .collect()
}

#[test]
fn a_twice_red_task_gets_two_attempts_and_lands_the_green_one() {
    let s = Scratch::new("test -f fixed.txt", script());
    s.write_project(
        "scratch",
        "test -f fixed.txt",
        "max_test_rounds = 4\ndevelop_attempts = true",
    );
    let d = s.start();
    let t = file_task(&d, "Two attempts");
    wait_state(&d, t, State::Landed, 600);

    // Two rounds of one session, then one round of two.
    let runs = develop_launches(&d, t);
    assert_eq!(runs.len(), 4, "{runs:?}");
    assert_ne!(runs[0], runs[1], "{runs:?}");
    assert_eq!(runs[2], runs[3], "{runs:?}");

    // The passing attempt is what landed.
    let files = sh(&s.origin, &["ls-tree", "--name-only", "main"]);
    assert!(files.lines().any(|f| f == "fixed.txt"), "{files}");

    // The record.
    let lines = mason_daemon::attempts::lines(&d.task_dir(t));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("2 attempts, winner B, saved 1 round(s)"),
        "{lines:?}"
    );

    // The other worktree and branch are gone.
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let wt = p.worktree(&d.cfg, t.0);
    let alt = wt.with_file_name(format!("{}-alt", t.0));
    assert!(!alt.exists(), "{}", alt.display());
    let branches = sh(&s.repo, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|b| b.ends_with("-alt")), "{branches}");
    let trees = sh(&s.repo, &["worktree", "list"]);
    assert!(!trees.contains("-alt"), "{trees}");
}

#[test]
fn without_the_option_each_round_is_one_session_and_there_is_no_second_worktree() {
    let s = Scratch::new("test -f fixed.txt", script());
    s.write_project("scratch", "test -f fixed.txt", "max_test_rounds = 3");
    let d = s.start();
    let t = file_task(&d, "One attempt");
    wait_state(&d, t, State::Failed, 600);

    let runs = develop_launches(&d, t);
    let mut distinct = runs.clone();
    distinct.dedup();
    assert!(runs.len() >= 3, "{runs:?}");
    assert_eq!(runs, distinct, "one session per round");
    assert!(mason_daemon::attempts::lines(&d.task_dir(t)).is_empty());
    let branches = sh(&s.repo, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|b| b.ends_with("-alt")), "{branches}");
}

/// Files the gated turns and the gated test command meet the test in.
struct Gates(tempfile::TempDir);

impl Gates {
    fn new() -> Gates {
        Gates(tempfile::tempdir().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn open(&self, name: &str) {
        std::fs::write(self.path(name), "").unwrap();
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.path(name))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    /// The sessions of a two-attempt round that have started, sorted.
    fn starts(&self) -> Vec<String> {
        let mut s = self.lines("starts");
        s.sort();
        s
    }

    /// A develop turn. In a two-attempt round a session says it started and waits for its
    /// gate, `go-A` or `go-B`; `pass` (a shell test of `$w`) says whose change is green.
    fn script(&self, pass: &str) -> Value {
        let dir = self.0.path().display().to_string();
        let turn = json!([
            {"sh": format!(
                "uuidgen > round.txt; case \"$FAKE_PROMPT\" in *'two attempts side by side'*) \
                 case \"$FAKE_PROMPT\" in *'You are attempt B'*) w=B;; *) w=A;; esac; \
                 echo $w >> '{dir}/starts'; \
                 if [ $w = A ]; then {}; else {}; fi; \
                 if {pass}; then echo ok > fixed.txt; fi;; esac; \
                 git add -A && git -c user.name=t -c user.email=t@t commit -qm round",
                gate_loop(&self.path("go-A"), "0.1"),
                gate_loop(&self.path("go-B"), "0.1"),
            )},
            {"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}}
        ]);
        json!({"steps": {"explore": [explore_turn()], "develop": [turn, turn, turn, turn]}})
    }

    /// A test command that is red without `fixed.txt`, and with it says it ran and waits for
    /// `go-test`.
    #[cfg(unix)]
    fn test_cmd(&self) -> String {
        let script = self.path("test.sh");
        std::fs::write(
            &script,
            format!(
                "if [ -f fixed.txt ]; then echo judged >> '{}'; {}; exit 0; fi\nexit 1\n",
                self.path("judged").display(),
                gate_loop(&self.path("go-test"), "0.1"),
            ),
        )
        .unwrap();
        format!("sh {}", script.display())
    }
}

fn two_attempts(test_cmd: &str, script: Value, extra: &str) -> Scratch {
    let s = Scratch::new(test_cmd, script);
    s.write_project(
        "scratch",
        test_cmd,
        &format!("max_test_rounds = 4\ndevelop_attempts = true\n{extra}"),
    );
    s
}

/// The second worktree and branch of task `t`.
fn second_of(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> (PathBuf, String) {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let wt = p.worktree(&d.cfg, t.0);
    (
        wt.with_file_name(format!("{}-alt", t.0)),
        format!("{}-alt", p.branch(t.0)),
    )
}

fn has_branch(repo: &Path, branch: &str) -> bool {
    sh(repo, &["branch", "--format=%(refname:short)"])
        .lines()
        .any(|b| b == branch)
}

fn running_hosts(hosts: PathBuf, prefix: &str) -> Vec<String> {
    Registry::new(hosts)
        .scan()
        .unwrap()
        .into_iter()
        .filter(|h| h.state == HostState::Running && h.info.id.starts_with(prefix))
        .map(|h| h.info.id)
        .collect()
}

/// A session can say it started before its host is listed: the host runs its child before it
/// writes its record.
fn wait_for_both_hosts(hosts: PathBuf, prefix: &str) {
    wait_for("both session hosts to be listed", 120, || {
        running_hosts(hosts.clone(), prefix).len() == 2
    });
}

/// No `-alt` branch is left and one worktree of the repository fewer than with it.
fn assert_no_second(s: &Scratch) {
    let branches = sh(&s.repo, &["branch", "--format=%(refname:short)"]);
    assert!(!branches.lines().any(|b| b.ends_with("-alt")), "{branches}");
    let trees = sh(&s.repo, &["worktree", "list"]);
    assert!(!trees.contains("-alt"), "{trees}");
}

/// The develop sessions launched and the lines of the record, once every daemon is gone.
#[cfg(unix)]
fn launched_and_recorded(s: &Scratch) -> (usize, Vec<String>) {
    let store = mason_store::Store::open(s.data_dir.join("store.db")).unwrap();
    let launches = store
        .launches_for_task(0)
        .unwrap()
        .into_iter()
        .filter(|l| l.step == "develop" && l.kind == "launch")
        .count();
    let lines = mason_daemon::attempts::lines(&s.config().task_dir(0));
    (launches, lines)
}

#[cfg(unix)]
fn file_on(s: &Scratch) {
    s.mason_ok(&["task", "add", "Two", "--body", "Do it.", "--explored"]);
}

/// Kill the last daemon as a crash would (its step hosts live on) and start another.
#[cfg(unix)]
fn restart(s: &Scratch, daemons: &mut Vec<Masond>) {
    if let Some(m) = daemons.last_mut() {
        let _ = m.child.kill();
        let _ = m.child.wait();
    }
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    daemons.push(m);
}

#[cfg(unix)]
fn second_state(s: &Scratch) -> String {
    s.task_json(0)["second_attempt"]["state"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[cfg(unix)]
#[test]
fn a_restart_during_two_attempts_keeps_both_and_lands_the_green_one() {
    let g = Gates::new();
    let s = two_attempts(&g.test_cmd(), g.script("[ $w = B ]"), "");
    let mut daemons = vec![];
    restart(&s, &mut daemons);
    file_on(&s);
    wait_for("both sessions to start", 600, || g.starts() == ["A", "B"]);

    // While both sessions run.
    wait_for("both session hosts to be listed", 120, || {
        running_hosts(s.config().hosts_dir(), "t0r").len() == 2
    });
    restart(&s, &mut daemons);
    wait_for("the second attempt to work again", 120, || {
        second_state(&s) == "working"
    });
    g.open("go-B");
    wait_for("B's change to be under test", 300, || {
        !g.lines("judged").is_empty()
    });

    // After one attempt has submitted and is being tested.
    restart(&s, &mut daemons);
    g.open("go-test");
    wait_for("B to be green", 300, || second_state(&s) == "green");
    let judged = g.lines("judged").len();

    // With B judged and A still working: B is not judged again.
    restart(&s, &mut daemons);
    wait_for("B to be shown green again", 120, || {
        second_state(&s) == "green"
    });
    assert_eq!(g.lines("judged").len(), judged);

    g.open("go-A");
    s.wait_task(0, "landed", 600);
    assert_eq!(g.starts(), ["A", "B"], "no session started twice");
    drop(daemons);
    let (launches, lines) = launched_and_recorded(&s);
    assert_eq!(launches, 4, "two single rounds and one of two");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("2 attempts, winner B"), "{lines:?}");
    assert_no_second(&s);
}

#[cfg(unix)]
#[test]
fn a_restart_after_the_choice_finishes_the_same_choice() {
    let g = Gates::new();
    g.open("go-A");
    g.open("go-B");
    let s = two_attempts("test -f fixed.txt", g.script("[ $w = B ]"), "");
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "attempt_promoted")]);
    s.wait_daemon(&mut first);
    file_on(&s);
    let mut status = None;
    wait_poll_exit(&mut first, &mut status);
    let mut daemons = vec![first];
    restart(&s, &mut daemons);
    s.wait_task(0, "landed", 600);
    let files = sh(&s.origin, &["ls-tree", "--name-only", "main"]);
    assert!(files.lines().any(|f| f == "fixed.txt"), "{files}");
    assert_eq!(g.starts(), ["A", "B"], "no session started twice");
    drop(daemons);
    let (launches, lines) = launched_and_recorded(&s);
    assert_eq!(launches, 4);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("2 attempts, winner B"), "{lines:?}");
    assert_no_second(&s);
}

/// Wait for the injected crash to have killed the daemon (and reap it).
#[cfg(unix)]
fn wait_poll_exit(m: &mut Masond, status: &mut Option<std::process::ExitStatus>) {
    use std::os::unix::process::ExitStatusExt;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
    while status.is_none() {
        *status = m.child.try_wait().unwrap();
        assert!(
            std::time::Instant::now() < end,
            "the injected crash never happened"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(status.unwrap().signal(), Some(9), "{status:?}");
}

#[test]
fn a_cancel_during_two_attempts_leaves_no_second_worktree_or_branch() {
    let g = Gates::new();
    let s = two_attempts("test -f fixed.txt", g.script("true"), "");
    let d = s.start();
    let t = file_task(&d, "Canceled in the middle");
    wait_for("both sessions to start", 600, || g.starts() == ["A", "B"]);
    let (wt, branch) = second_of(&d, t);
    assert!(wt.exists() && has_branch(&s.repo, &branch));
    // A sweep leaves what a develop run is using, however late its clock.
    mason_daemon::worktrees::pass(&d, u64::MAX / 2);
    assert!(wt.exists() && has_branch(&s.repo, &branch));

    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    wait_for("the second worktree to go", 120, || {
        !wt.exists() && !has_branch(&s.repo, &branch)
    });
    wait_for("both sessions to stop", 120, || {
        running_hosts(d.cfg.hosts_dir(), &format!("t{}r", t.0)).is_empty() && d.jobs_running() == 0
    });
    assert_no_second(&s);
}

#[test]
fn a_step_failure_during_two_attempts_stops_both() {
    let g = Gates::new();
    let s = two_attempts("test -f fixed.txt", g.script("true"), "");
    let d = s.start();
    let t = file_task(&d, "Failed in the middle");
    wait_for("both sessions to start", 600, || g.starts() == ["A", "B"]);
    let run = d.world().unwrap().open_run(t).unwrap();
    let prefix = format!("t{}r{}", t.0, run.0);
    wait_for_both_hosts(d.cfg.hosts_dir(), &prefix);
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "stopped by the test".into(),
        class: Some(FailClass::Outside),
        cause: None,
    })
    .unwrap();
    wait_for("both sessions to stop", 120, || {
        running_hosts(d.cfg.hosts_dir(), &prefix).is_empty()
    });
}

#[test]
fn the_sweep_removes_a_second_worktree_nobody_uses() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    let t = file_task(&d, "Leftover");
    wait_state(&d, t, State::Landed, 600);
    wait_for("the step jobs to end", 120, || d.jobs_running() == 0);
    let (wt, branch) = second_of(&d, t);
    let add = |wt: &Path| {
        let wt = wt.display().to_string();
        sh(
            &s.repo,
            &["worktree", "add", "-q", "-b", &branch, &wt, "main"],
        );
    };
    let now = 1_000 * 3_600_000u64;

    // Left behind by a job that never returned, uncommitted work and all.
    add(&wt);
    std::fs::write(wt.join("half.txt"), "half\n").unwrap();
    mason_daemon::worktrees::pass(&d, now);
    assert!(!wt.exists() && !has_branch(&s.repo, &branch));

    // A branch without its worktree goes too.
    sh(&s.repo, &["branch", &branch, "main"]);
    mason_daemon::worktrees::pass(&d, now);
    assert!(!has_branch(&s.repo, &branch));

    // One kept for the owner stays for the keep period of a failed task (72 h).
    add(&wt);
    std::fs::create_dir_all(d.task_dir(t)).unwrap();
    std::fs::write(d.task_dir(t).join("alt-kept"), now.to_string()).unwrap();
    mason_daemon::worktrees::pass(&d, now + 71 * 3_600_000);
    assert!(wt.exists() && has_branch(&s.repo, &branch));
    mason_daemon::worktrees::pass(&d, now + 73 * 3_600_000);
    assert!(!wt.exists() && !has_branch(&s.repo, &branch));
}

#[test]
fn a_held_account_runs_one_attempt() {
    let g = Gates::new();
    let s = two_attempts("test -f fixed.txt", g.script("true"), "");
    let d = s.start();
    // One session at a time on the account: none is free beside the first.
    d.broker.set_limit("llm:claude", 1).unwrap();
    let t = file_task(&d, "One account slot");
    wait_for("the first attempt to start", 600, || g.starts() == ["A"]);
    wait_for("the second to wait for a session", 120, || {
        mason_daemon::attempts::view(&d, t.0, 0)["state"] == "waiting for a session"
    });
    g.open("go-A");
    wait_state(&d, t, State::Landed, 600);
    assert_eq!(g.starts(), ["A"]);
    assert_eq!(develop_launches(&d, t).len(), 3);
    assert!(mason_daemon::attempts::lines(&d.task_dir(t)).is_empty());
    assert!(mason_daemon::attempts::view(&d, t.0, 0).is_null());
    assert_no_second(&s);
}

#[cfg(unix)]
#[test]
fn the_task_shows_its_second_attempt_while_it_runs() {
    let g = Gates::new();
    let s = two_attempts(
        &g.test_cmd(),
        g.script("[ $w = B ]"),
        "agent_idle_alert_s = 1\nagent_idle_stop_s = 0",
    );
    let mut daemons = vec![];
    restart(&s, &mut daemons);
    file_on(&s);
    wait_for("both sessions to start", 600, || g.starts() == ["A", "B"]);
    wait_for("the silence note", 300, || {
        s.task_json(0)["second_attempt"]["silent_ms"].is_u64()
    });
    let shown = s.task_json(0)["second_attempt"].clone();
    assert_eq!(shown["state"], "working", "{shown}");
    assert!(shown["elapsed_ms"].is_u64(), "{shown}");
    let text = s.mason_ok(&["task", "show", "0"]);
    assert!(text.contains("second attempt (run "), "{text}");
    assert!(
        text.contains("working") && text.contains("silent for"),
        "{text}"
    );

    g.open("go-B");
    wait_for("B to be testing", 300, || second_state(&s) == "testing");
    let testing = s.task_json(0)["second_attempt"].clone();
    assert!(testing["tokens"].as_u64().unwrap() > 0, "{testing}");
    g.open("go-test");
    wait_for("B to be green", 300, || second_state(&s) == "green");
    g.open("go-A");
    s.wait_task(0, "landed", 600);
    assert!(s.task_json(0)["second_attempt"].is_null());
}

/// A claude account (`cl`, the project's) and a codex account (`cx`) the second attempt runs on.
#[cfg(unix)]
fn two_providers(test_cmd: &str, script: Value) -> Scratch {
    let s = Scratch::new(test_cmd, script);
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.cl]\nadapter = \"claude\"\nbilling = \"subscription\"\n\
         [provider.cx]\nadapter = \"codex\"\nbilling = \"subscription\"\n",
    )
    .unwrap();
    s.write_project(
        "scratch",
        test_cmd,
        &format!(
            "max_test_rounds = 4\ndevelop_attempts = true\naccount = \"cl\"\n\
             attempt_b_account = \"cx\"\nattempt_b_model = \"gpt-6.3-astra\"\n\
             attempt_b_effort = \"high\"\nagents_ack = [\"codex-without-guard-hook\"]\n\
             codex_bin = \"{}\"",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    let file = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        format!("{text}FAKE_CODEX_SCRIPT = \"{}\"\n", s.script.display()),
    )
    .unwrap();
    s
}

/// The develop launch rows of the task, as (run, kind, provider, model, effort).
#[cfg(unix)]
fn develop_rows(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> Vec<mason_store::LaunchRow> {
    d.store
        .launches_for_task(t.0)
        .unwrap()
        .into_iter()
        .filter(|l| l.step == "develop")
        .collect()
}

#[cfg(unix)]
#[test]
fn the_second_attempt_runs_on_its_own_account_and_model() {
    let s = two_providers("test -f fixed.txt", script());
    let d = s.start();
    let t = file_task(&d, "Two providers");
    wait_state(&d, t, State::Landed, 600);

    let rows = develop_rows(&d, t);
    let run = rows.last().unwrap().run;
    let mut round: Vec<(&str, &str, &str)> = rows
        .iter()
        .filter(|l| l.run == run)
        .map(|l| (l.provider.as_str(), l.model.as_str(), l.effort.as_str()))
        .collect();
    round.sort();
    assert_eq!(round.len(), 2, "{rows:?}");
    assert_eq!(round[0].0, "claude", "{round:?}");
    assert_ne!(round[0].1, "gpt-6.3-astra", "{round:?}");
    assert_eq!(round[1], ("codex", "gpt-6.3-astra", "high"), "{round:?}");

    let usage: Vec<(String, String, String)> = d
        .store
        .usage_runs_since(0)
        .unwrap()
        .into_iter()
        .filter(|r| r.step == "develop" && r.attempt.contains(&format!("r{run}")))
        .map(|r| (r.attempt, r.account, r.adapter))
        .collect();
    assert_eq!(usage.len(), 2, "{usage:?}");
    for (attempt, account, adapter) in &usage {
        let want = if attempt.contains("-alt") {
            ("cx", "codex")
        } else {
            ("cl", "claude")
        };
        assert_eq!((account.as_str(), adapter.as_str()), want, "{usage:?}");
    }

    let lines = mason_daemon::attempts::lines(&d.task_dir(t));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("winner B"), "{lines:?}");
    assert!(lines[0].contains("A cl "), "{lines:?}");
    assert!(lines[0].contains("B cx gpt-6.3-astra high "), "{lines:?}");
    // The kept attempt is the one the statistics count.
    let by = mason_daemon::provider_stats::view(&d, mason_daemon::daemon::now_ms() / 1000, 1)
        .unwrap()
        .providers;
    let tasks = |name: &str| by.iter().find(|p| p.account == name).unwrap().tasks;
    assert_eq!((tasks("cl"), tasks("cx")), (0, 1), "{by:?}");
    assert_no_second(&s);
}

#[cfg(unix)]
#[test]
fn a_paused_second_account_runs_one_attempt() {
    let turn = json!([
        {"sh": "uuidgen > round.txt; case \"$FAKE_PROMPT\" in *'You are attempt A'*) echo ok > fixed.txt;; esac; git add -A && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}}
    ]);
    let script =
        json!({"steps": {"explore": [explore_turn()], "develop": [turn, turn, turn, turn]}});
    let s = two_providers("test -f fixed.txt", script);
    let d = s.start();
    mason_daemon::holds::pause(&d, "cx", "owner", None, "paused by the test").unwrap();
    let t = file_task(&d, "Second account paused");
    wait_state(&d, t, State::Landed, 600);

    let rows = develop_rows(&d, t);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().all(|l| l.provider == "claude"), "{rows:?}");
    assert!(mason_daemon::attempts::lines(&d.task_dir(t)).is_empty());
    assert_no_second(&s);
}

#[cfg(unix)]
#[test]
fn the_round_after_a_kept_second_attempt_starts_a_fresh_session_on_another_provider() {
    let commit = "git add -A && git -c user.name=t -c user.email=t@t commit -qm round";
    let submit =
        json!({"call": {"tool": "submit_change", "args": {"summary": "a round", "head": "$HEAD"}}});
    let red = json!([{"sh": format!("uuidgen > round.txt; {commit}")}, submit]);
    let green = json!([{"sh": format!("echo ok > fixed.txt; {commit}")}, submit]);
    // Claude: two red rounds, then attempt A stops on a question, then the fix.
    let asks = json!([{"call": {"tool": "ask", "args": {
        "ask": "Which way?",
        "why": "Only the owner can say.",
        "options": [{"label": "This way", "recommended": true}, {"label": "That way"}]
    }}}]);
    let claude =
        json!({"steps": {"explore": [explore_turn()], "develop": [red, red, asks, green]}});
    let s = two_providers("test -f fixed.txt", claude);
    // Codex, attempt B, changes something without fixing it: the only attempt to submit.
    let codex = s.script.with_file_name("codex.json");
    let turns = json!({"steps": {"develop": [red, red]}});
    std::fs::write(&codex, turns.to_string()).unwrap();
    let file = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file).unwrap().replace(
        &format!("FAKE_CODEX_SCRIPT = \"{}\"", s.script.display()),
        &format!("FAKE_CODEX_SCRIPT = \"{}\"", codex.display()),
    );
    std::fs::write(&file, text).unwrap();
    let d = s.start();
    let t = file_task(&d, "Another round after B");
    wait_state(&d, t, State::Landed, 600);

    let lines = mason_daemon::attempts::lines(&d.task_dir(t));
    assert!(lines[0].contains("winner B"), "{lines:?}");
    let kept_run: u64 = lines[0]
        .split([' ', ':'])
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap();
    let rows: Vec<(u64, String, String)> = develop_rows(&d, t)
        .into_iter()
        .map(|l| (l.run, l.kind, l.provider))
        .collect();
    // Every session is a new one, and attempt A's after the kept B is on its own provider.
    assert!(rows.iter().all(|r| r.1 == "launch"), "{rows:?}");
    assert!(
        rows.iter().any(|r| r.0 > kept_run && r.2 == "claude"),
        "{rows:?}"
    );
}
