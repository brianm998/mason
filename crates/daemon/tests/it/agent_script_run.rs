// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! `run_script` (task 4900): a develop agent runs a script committed on its branch on a machine
//! the base branch lists. The node is a real `masond` on a loopback port.

use crate::basecheck_coordinator::{coordinator, start_node};
use crate::support::*;
use mason_core::*;
use mason_daemon::agentscript::Request;
use mason_daemon::{agentrun, Daemon};
use mason_definition::builtin::BUILTIN;
use mason_definition::AgentScripts;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const RUNS: &str = "agent_runs.started";

fn listing(machine: &str) -> String {
    format!("{BUILTIN}\n[agent_scripts]\nmachines = [\"{machine}\"]\n")
}

/// A world whose base branch lists `machine`.
fn world(test_cmd: &str, machine: &str, script: Value) -> Scratch {
    let s = Scratch::new(test_cmd, script);
    s.push_files(
        &[(".mason/mason.toml", &listing(machine))],
        "list a machine",
    );
    s
}

/// Develop: commit `body` as scripts/probe.sh, run it, end the turn; resumed, keep the note
/// and submit.
fn probe(note: &Path, machine: &str, body: &str) -> Value {
    let write = format!(
        "mkdir -p scripts && cat > scripts/probe.sh <<'PROBE'\n{body}\nPROBE\n\
         {TASK_SCRIPT_COMMIT}"
    );
    json!({"steps": {"explore": [explore_turn()], "develop": [
        [
            {"sh": write},
            {"call": {"tool": "run_script", "args": {"script": "scripts/probe.sh", "machine": machine}}}
        ],
        [
            {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > '{}'", note.display())},
            {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
        ]
    ]}})
}

fn lines(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |t| t.lines().count())
}

/// A scratch checkout on a branch with `scripts/probe.sh` committed.
struct Branch {
    s: Scratch,
    d: Arc<Daemon>,
}

impl Branch {
    fn new(body: &str) -> Branch {
        let s = Scratch::new("true", json!({"steps": {}}));
        let d = s.start();
        sh(&s.repo, &["checkout", "-q", "-b", "work"]);
        let b = Branch { s, d };
        b.commit("scripts/probe.sh", body);
        b
    }

    fn commit(&self, path: &str, text: &str) {
        let wt = &self.s.repo;
        std::fs::create_dir_all(wt.join(path).parent().unwrap()).unwrap();
        std::fs::write(wt.join(path), text).unwrap();
        sh(wt, &["add", "-A"]);
        sh(wt, &["commit", "-q", "-m", path]);
    }

    fn request(&self, task: u64, scripts: AgentScripts, trust: TrustSource) -> Request {
        let pid = self.d.project_id_by_name("scratch").unwrap();
        Request {
            d: self.d.clone(),
            project: self.d.project(pid).unwrap().clone(),
            scripts,
            task,
            run: 1,
            trust,
            wt: self.s.repo.clone(),
        }
    }

    fn wait(&self, task: u64) -> String {
        let pid = self.d.project_id_by_name("scratch").unwrap();
        agentrun::await_result(
            &self.d,
            &self.d.project(pid).unwrap().clone(),
            task,
            &self.d.task_dir(TaskId(task)),
            &self.s.repo,
            &|| true,
        )
        .expect("an answer")
    }

    fn recorded(&self, task: u64) -> String {
        self.d
            .store
            .task_override_row(task, RUNS)
            .unwrap()
            .map_or_else(String::new, |r| r.0)
    }
}

fn scripts(machines: &[&str]) -> AgentScripts {
    AgentScripts {
        machines: machines.iter().map(|m| m.to_string()).collect(),
        ..AgentScripts::default()
    }
}

#[test]
fn an_unlisted_machine_an_empty_list_an_uncommitted_script_and_an_outside_task_are_refused() {
    let b = Branch::new("true\n");
    let ask = |list: AgentScripts, trust, script: &str, machine: &str| {
        b.request(999, list, trust)
            .start(script, machine, None)
            .unwrap_err()
    };
    let here = || scripts(&["coordinator"]);
    let owner = TrustSource::Owner;
    let e = ask(scripts(&[]), owner, "scripts/probe.sh", "coordinator");
    assert!(e.contains("lists no machine"), "{e}");
    let e = ask(here(), owner, "scripts/probe.sh", "marmot");
    assert!(
        e.contains("not a machine") && e.contains("coordinator"),
        "{e}"
    );
    let e = ask(
        here(),
        TrustSource::Outside,
        "scripts/probe.sh",
        "coordinator",
    );
    assert!(e.contains("outside"), "{e}");
    for path in ["../x.sh", "/bin/ls", "scripts/a b.sh"] {
        let e = ask(here(), owner, path, "coordinator");
        assert!(e.contains("no `..`"), "{e}");
    }
    std::fs::write(b.s.repo.join("new.sh"), "true\n").unwrap();
    let e = ask(here(), owner, "new.sh", "coordinator");
    assert!(e.contains("not a file committed"), "{e}");
    let e = ask(here(), owner, "scripts/probe.sh", "coordinator");
    assert!(e.contains("uncommitted"), "{e}");
    std::fs::remove_file(b.s.repo.join("new.sh")).unwrap();
    let e = ask(scripts(&["marmot"]), owner, "scripts/probe.sh", "marmot");
    assert!(e.contains("nodes are off") || e.contains("paired"), "{e}");
    let folders = AgentScripts {
        folders_write: vec!["/Volumes/qp".into()],
        ..scripts(&["marmot"])
    };
    let e = ask(folders, owner, "scripts/probe.sh", "marmot");
    assert!(e.contains("folders"), "{e}");
    assert_eq!(b.recorded(999), "");

    // A card that asks the owner to run it is refused while MASON would run it.
    let card = |host: &str| json!({"options": [{"owner_steps": [{"host": host, "run": "cd x && bash scripts/probe.sh"}]}]});
    let r = b.request(999, here(), owner);
    let why = r.ask_refusal(&card("coordinator")).expect("refused");
    assert!(why.contains("run_script"), "{why}");
    assert_eq!(r.ask_refusal(&card("marmot")), None);
}

#[test]
fn a_branch_that_changes_mason_is_refused_until_approved() {
    let b = Branch::new("true\n");
    let r = b.request(999, scripts(&["coordinator"]), TrustSource::Owner);
    for path in [".mason/extra.toml", ".github/workflows/x.yml"] {
        b.commit(path, "one");
        let e = r
            .start("scripts/probe.sh", "coordinator", None)
            .unwrap_err();
        assert!(e.contains("approve-protected 999"), "{e}");
    }
    assert_eq!(b.recorded(999), "");
    mason_daemon::submit::record_workflow_approval(
        &b.d,
        999,
        &b.s.repo,
        "origin/main",
        Some("HEAD"),
        "owner",
    )
    .unwrap();
    r.start("scripts/probe.sh", "coordinator", None).unwrap();
}

#[test]
fn the_time_limit_and_the_run_count_are_the_projects() {
    let out = tempfile::tempdir().unwrap();
    let count = out.path().join("count");
    let b = Branch::new(&format!(
        "echo run >> '{}'\necho probing\necho data > \"$MASON_SCRIPT_OUT/result.txt\"\nexit 3\n",
        count.display()
    ));
    let list = AgentScripts {
        max_minutes: 2,
        max_per_task: 2,
        ..scripts(&["coordinator"])
    };
    let r = b.request(999, list.clone(), TrustSource::Owner);
    let said = r
        .start("scripts/probe.sh", "coordinator", Some(500))
        .unwrap();
    assert!(said.contains("at most 2 min"), "{said}");
    let said = b.wait(999);
    assert!(
        said.contains("Exit code 3.") && said.contains("probing"),
        "{said}"
    );
    assert!(said.contains("not a green"), "{said}");
    let file =
        b.d.task_dir(TaskId(999))
            .join("script-out/t999r1-script1/result.txt");
    assert!(said.contains(&file.display().to_string()), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "data\n");
    assert!(!b.s.repo.join(".mason-script-out").exists());
    // Waited for again before the answer is delivered: collected, not run again.
    let again = b.wait(999);
    assert!(again.contains("Exit code 3."), "{again}");
    assert_eq!(lines(&count), 1);
    agentrun::delivered(&b.d, 999);

    // The second run is stopped at its limit (shortened in the record).
    b.commit("scripts/probe.sh", "echo waiting\nsleep 600\n");
    r.start("scripts/probe.sh", "coordinator", Some(1)).unwrap();
    let text = b.recorded(999).replace("\"limit_s\":60,", "\"limit_s\":1,");
    assert!(text.contains("\"limit_s\":1,"), "{text}");
    b.d.store
        .set_task_override(999, RUNS, &text, "mason", 0)
        .unwrap();
    let said = b.wait(999);
    assert!(said.contains("stopped at its time limit"), "{said}");
    agentrun::delivered(&b.d, 999);

    let e = r
        .start("scripts/probe.sh", "coordinator", None)
        .unwrap_err();
    assert!(e.contains("the most it may"), "{e}");
}

/// The daemon as its own process, with a loopback node and a task to do.
fn with_node(s: &Scratch) -> (Masond, GroupChild) {
    coordinator(s, false);
    let mut daemon = s.masond(&[], &[("MASON_NODE", ""), ("MASON_NODE_POLL_MS", "50")]);
    s.wait_daemon(&mut daemon);
    let node = start_node(s);
    s.mason_ok(&["task", "add", "Add hello", "--project", "scratch"]);
    (daemon, node)
}

fn landed_on_origin(s: &Scratch) -> bool {
    s.origin_log().iter().any(|m| m == "add hello")
}

#[test]
fn a_listed_machine_runs_the_committed_script_and_resumes_the_agent_with_its_output() {
    let out = tempfile::tempdir().unwrap();
    let note: PathBuf = out.path().join("note");
    let body = "echo on-node=$MASON_NODE\necho data > \"$MASON_SCRIPT_OUT/result.txt\"";
    let s = world("true", "loopback", probe(&note, "loopback", body));
    let (_daemon, _node) = with_node(&s);
    wait_for("the task to land", 240, || landed_on_origin(&s));
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains("Exit code 0."), "{said}");
    assert!(said.contains("on-node=1"), "{said}");
    assert!(said.contains("result.txt"), "{said}");
    assert!(said.contains("not a green"), "{said}");
}

#[test]
fn a_restart_neither_loses_the_wait_nor_starts_the_run_twice() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let count = out.path().join("count");
    let release = out.path().join("release");
    let body = format!(
        "echo run >> '{}'\nwhile [ ! -e '{}' ]; do sleep 0.2; done",
        count.display(),
        release.display()
    );
    let s = world("true", "loopback", probe(&note, "loopback", &body));
    let (first, _node) = with_node(&s);
    wait_for("the script to be running", 240, || lines(&count) == 1);
    drop(first);
    let _second = s.masond(&[], &[("MASON_NODE", ""), ("MASON_NODE_POLL_MS", "50")]);
    std::fs::write(&release, "go").unwrap();
    wait_for("the task to land", 240, || landed_on_origin(&s));
    assert_eq!(lines(&count), 1);
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains("Exit code 0."), "{said}");
}

fn steps_of(d: &Arc<Daemon>, t: TaskId, name: &str) -> usize {
    steps_run(d, t).iter().filter(|n| *n == name).count()
}

#[test]
fn a_green_script_run_does_not_satisfy_the_test_step() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let s = world(
        "test -f never.txt",
        "coordinator",
        probe(&note, "coordinator", "echo fine"),
    );
    let d = s.start();
    let t = file_task(&d, "Add hello");
    wait_for("the test step to have run and been red", 180, || {
        steps_of(&d, t, "develop") >= 2
    });
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains("Exit code 0."), "{said}");
    assert!(steps_of(&d, t, "test") >= 1);
    assert_ne!(task_of(&d, t).landed, Some(LandedOutcome::Merged));
}

#[test]
fn a_script_error_goes_to_the_agent_and_not_the_owner() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let s = world(
        "true",
        "coordinator",
        probe(&note, "coordinator", "echo no such disk >&2\nexit 7"),
    );
    let d = s.start();
    let t = file_task(&d, "Add hello");
    wait_for("the task to land", 180, || {
        task_of(&d, t).landed == Some(LandedOutcome::Merged)
    });
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(
        said.contains("Exit code 7.") && said.contains("no such disk"),
        "{said}"
    );
    let asked = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .into_iter()
        .any(|e| matches!(e.event.kind, EventKind::QuestionAsked { .. }));
    assert!(!asked);
}

#[test]
fn the_limits_are_read_from_the_base_branch_not_the_branch() {
    let out = tempfile::tempdir().unwrap();
    let marker = out.path().join("called");
    let widened = listing("coordinator");
    let commit = format!(
        "mkdir -p .mason scripts && cat > .mason/mason.toml <<'DEF'\n{widened}\nDEF\n\
         echo 'echo ran' > scripts/probe.sh && {TASK_SCRIPT_COMMIT}"
    );
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": commit},
        {"call": {"tool": "run_script", "args": {"script": "scripts/probe.sh", "machine": "coordinator"}}},
        {"sh": format!("touch '{}'", marker.display())}
    ]]}});
    let s = Scratch::new("true", script);
    let d = s.start();
    let t = file_task(&d, "Add hello");
    wait_for("the call to have been made", 180, || marker.exists());
    assert!(d.store.task_override_row(t.0, RUNS).unwrap().is_none());
}
