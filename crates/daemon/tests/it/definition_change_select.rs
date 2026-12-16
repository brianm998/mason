// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::{file_task_as, sh, wait_for, wait_state, Scratch};
use mason_core::{State, TaskId, TrustSource};
use mason_daemon::{checkcmd, landing, selfguard, Daemon};
use mason_definition::definition_change::PATH;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

const STEPS: &str = r#"schema = 1
start = "develop"
explored_entry = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["alpha", "beta"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[impact]
"src/**" = ["beta"]
"#;

fn suite(name: &str, label: &str, trace: &Path) -> String {
    format!(
        "\n[suite.{name}]\ncommand = \"\"\"echo {label} >> '{trace}'; printf '1..1\\\\nok 1 - {name}\\\\n'\"\"\"\nparser = 'tap'\nlevel = 'unit'\nmin_tests = 1\n",
        trace = trace.display(),
    )
}

struct Case {
    scratch: Scratch,
    daemon: Arc<Daemon>,
    task: TaskId,
}

impl Case {
    fn new(owner_approval: bool, edit: impl FnOnce(&str, &Path) -> String, extra: &str) -> Self {
        let scratch = Scratch::new("true", json!({}));
        let trace = scratch.repo.parent().unwrap().join("suite-runs");
        let base = format!(
            "{STEPS}{}{}",
            suite("alpha", "old", &trace),
            suite("beta", "beta", &trace)
        );
        let head = edit(&base, &trace);
        let command = format!(
            "cat >{PATH} <<'DEFINITION'\n{head}\nDEFINITION\n{extra}\ngit add -A && git -c user.name=t -c user.email=t@t commit -sqm definition"
        );
        std::fs::write(
            &scratch.script,
            json!({"steps": {"develop": [[
                {"sh": command},
                {"call": {"tool": "submit_change", "args": {"summary": "edit definition", "head": "$HEAD"}}}
            ]]}}).to_string(),
        ).unwrap();
        let project = if owner_approval {
            "[self]\nholds = 'owner'\nreview = 'owner'\n"
        } else {
            "protect_minimal = false\n"
        };
        scratch.write_project("scratch", "true", project);
        scratch.push_files(
            &[
                (PATH, &base),
                (".mason/landing.toml", "mode = 'direct'\nwindow = '0s'\n[[tier]]\nname = 'batch'\nsuites = ['alpha', 'beta']\n"),
            ],
            "definitions",
        );
        let daemon = scratch.start();
        let task = file_task_as(
            &daemon,
            "edit definition",
            "test it",
            true,
            TrustSource::Owner,
            false,
        );
        Self {
            scratch,
            daemon,
            task,
        }
    }

    fn hold(&self) -> String {
        wait_for("the definition approval", 45, || {
            self.daemon.store.hold(self.task.0).unwrap().is_some()
        });
        self.daemon.store.hold(self.task.0).unwrap().unwrap().head
    }

    fn approve(&self) {
        assert!(
            selfguard::approve(&self.daemon, self.task, &self.daemon.cfg.owner_names[0]).unwrap()
        );
    }

    fn trace(&self) -> Vec<String> {
        let path = self.scratch.repo.parent().unwrap().join("suite-runs");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn landed(&self) {
        wait_state(&self.daemon, self.task, State::Landed, 90);
    }

    fn batch_notes(&self) -> String {
        let mut note = None;
        wait_for("the batch to record its verdict", 60, || {
            note = self
                .daemon
                .store
                .batches(Some("scratch"), 10)
                .unwrap()
                .into_iter()
                .find(|batch| batch.phase == "landed" && batch.landed == self.task.0.to_string())
                .map(|batch| batch.note);
            note.is_some()
        });
        note.unwrap()
    }
}

#[test]
fn added_suite_is_tested_and_in_footprint() {
    let case = Case::new(
        true,
        |base, trace| format!("{base}{}", suite("gamma", "gamma", trace)),
        "",
    );
    let head = case.hold();
    let pid = case.daemon.project_id_by_name("scratch").unwrap();
    let mut project = case.daemon.project(pid).unwrap().clone();
    // Inspect the admitted diff against the original base even after landing moves its ref.
    project.base = sh(&project.path, &["rev-parse", &project.base_ref()]);
    project.remote = None;
    case.approve();
    case.landed();

    let fp = landing::task_footprint(&case.daemon, &project, case.task, &head);
    assert_eq!(fp.files.into_iter().collect::<Vec<_>>(), [PATH]);
    assert_eq!(fp.suites.into_iter().collect::<Vec<_>>(), ["gamma"]);
    assert_eq!(case.trace(), ["gamma", "gamma"]);
    let notes =
        std::fs::read_to_string(case.daemon.task_dir(case.task).join("test-notes.txt")).unwrap();
    assert!(notes.contains("definition: suite gamma added"), "{notes}");
    assert!(notes.contains("gamma: green, 1 tests ran"), "{notes}");
    assert!(case.batch_notes().contains("definition: suite gamma added"));
}

#[test]
fn mixed_paths_and_whole_proof() {
    let case = Case::new(
        true,
        |base, _| base.replace("echo old", "echo new"),
        "mkdir src && touch src/changed",
    );
    let head = case.hold();
    let tree = sh(
        &case.scratch.repo,
        &["rev-parse", &format!("{head}^{{tree}}")],
    );
    case.daemon
        .store
        .put_evidence(tree.trim(), "alpha", 1, 1, case.task.0, 0)
        .unwrap();
    case.approve();
    case.landed();
    // Both the test step and landing run the changed command. The old green answers neither.
    let trace = case.trace();
    assert_eq!(
        trace.iter().filter(|run| run.as_str() == "new").count(),
        2,
        "{trace:?}"
    );
    assert!(trace.iter().any(|run| run == "beta"), "{trace:?}");
    assert!(!trace.iter().any(|run| run == "old"), "{trace:?}");
    assert!(case.batch_notes().contains("suite alpha command changed"));
}

#[test]
fn check_and_batch_agree() {
    let case = Case::new(true, |base, _| base.replace("echo old", "echo new"), "");
    let head = case.hold();
    let wt = case.scratch.repo.parent().unwrap().join("check-preview");
    sh(
        &case.scratch.repo,
        &["worktree", "add", "--detach", wt.to_str().unwrap(), &head],
    );
    let resolved = checkcmd::resolve(
        &case.daemon,
        &checkcmd::Request {
            dir: wt,
            ..Default::default()
        },
    )
    .unwrap();
    let picks: Vec<_> = resolved.picks.iter().filter(|pick| pick.selected).collect();
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].suite, "alpha");
    assert_eq!(picks[0].why, "definition: suite alpha command changed");

    case.approve();
    case.landed();
    assert_eq!(case.trace(), ["new", "new"]);
    assert!(case.batch_notes().contains(&picks[0].why));
}

#[test]
fn unapproved_definition_keeps_trusted_proof() {
    let case = Case::new(
        false,
        |base, _| base.replace("echo old", "echo unapproved"),
        "",
    );
    case.landed();
    let trace = case.trace();
    assert!(trace.iter().any(|run| run == "old"), "{trace:?}");
    assert!(trace.iter().any(|run| run == "beta"), "{trace:?}");
    assert!(!trace.iter().any(|run| run == "unapproved"), "{trace:?}");
}
