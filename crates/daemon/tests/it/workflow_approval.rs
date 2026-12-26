// SPDX-License-Identifier: GPL-3.0-or-later

//! A person's approval of the workflow edit of an ordinary (not submitted) task (decision 2019,
//! amended 2026-12-25): GitHub runs the branch's workflow files only while they are the ones
//! approved, and a suite that names an OS never goes to a node of another one.

use crate::gha_hop::{status, NID, ON};
use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::place::{self, Place};
use mason_daemon::submit::BranchWorkflows;
use mason_daemon::{nodes, nodewait, remote, selfguard};
use mason_testing::{ParserKind, Suite};
use std::path::PathBuf;

const CI: &str = ".github/workflows/ci.yml";
const RUN: &str = ".github/workflows/mason-run.yml";

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.linux]
command = "sh linux.sh"
parser = "tap"
min_tests = 1
level = "unit"
runs_on = "ubuntu-latest"

[suite.mac]
command = "sh mac.sh"
parser = "tap"
min_tests = 1
level = "unit"
runs_on = "macos-latest"
"#;

/// A `remote` mode world with a Mac node, and a task with a worktree on its own branch.
struct T {
    w: W,
    t: TaskId,
    wt: PathBuf,
}

fn task_world() -> T {
    // The fake GitHub token `[remote_runs] token` names: a token is only ever read from outside.
    std::env::set_var("MASON_WORKFLOW_TOKEN", "x");
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| {
            "[remote_runs]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:9\"\n\
             repo = \"o/r\"\ntoken = \"env:MASON_WORKFLOW_TOKEN\"\n\
             runs_on = \"ubuntu-latest\"\n"
                .to_string()
        },
        &[
            (".mason/mason.toml", DEFINITION),
            (RUN, "on: workflow_dispatch\n"),
            (CI, "name: base\n"),
        ],
    );
    std::fs::write(w.s.config_dir.join("remote.toml"), "mode = \"remote\"\n").unwrap();
    std::fs::write(w.s.config_dir.join("daemon.toml"), ON).unwrap();
    w.d.nodes.seed(NID, "marmot", status(0, false));
    w.d.broker.set_pool_units(&nodes::resource(NID), 2);
    let t = file_task(&w.d, "edit a workflow");
    let p =
        w.d.project(w.d.project_id_by_name("scratch").unwrap())
            .unwrap();
    let wt = p.worktree(&w.d.cfg, t.0);
    sh(
        &w.s.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &p.branch(t.0),
            wt.to_str().unwrap(),
            &p.base_ref(),
        ],
    );
    T { w, t, wt }
}

impl T {
    fn write(&self, path: &str, body: &str) {
        let f = self.wt.join(path);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }

    fn commit(&self, path: &str, body: &str) {
        self.write(path, body);
        sh(&self.wt, &["add", "-A"]);
        sh(
            &self.wt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "change",
            ],
        );
    }

    fn owner(&self) -> String {
        self.w.d.cfg.owner_names[0].clone()
    }

    fn approve_in_advance(&self, on: bool) {
        selfguard::set_protected_approval(&self.w.d, self.t, on, &self.owner()).unwrap();
    }

    fn site(&self) -> remote::Site {
        remote::site_for_task(&self.w.d, "scratch", &self.wt, Some(self.t.0)).unwrap()
    }

    /// What a remote run made with `site` would hold at `path`.
    fn kept(&self, site: &remote::Site, path: &str) -> Result<String, String> {
        let sha = remote::snapshot_gated(
            &site.cwd,
            &site.base_ref,
            Some(&site.workflow),
            &site.branch_workflows,
            &[],
            "{}",
            "m",
        )?;
        Ok(sh(&self.wt, &["show", &format!("{sha}:{path}")]))
    }

    fn place(&self, suite: &str, runs_on: &str) -> Place {
        let mut s = Suite::new(suite, &format!("sh {suite}.sh"), ParserKind::Tap);
        s.runs_on = Some(runs_on.into());
        place::decide(&place::facts_for(
            &self.w.d,
            "scratch",
            Some(self.t.0),
            &s,
        ))
    }

    /// Placement and snapshot agree that the branch's workflows are approved, or not.
    fn assert_approved(&self, approved: bool, ci: &str, when: &str) {
        let linux = self.place("linux", "ubuntu-latest");
        assert_eq!(linux.is_github(), approved, "{when}: {linux:?}");
        let site = self.site();
        assert_eq!(
            site.branch_workflows != BranchWorkflows::Base,
            approved,
            "{when}"
        );
        assert_eq!(self.kept(&site, CI).unwrap(), ci, "{when}");
    }
}

#[test]
fn an_owners_approval_covers_the_workflows_approved_until_they_change() {
    let x = task_world();
    x.commit(CI, "name: fixed\n");
    x.assert_approved(false, "name: base", "before the approval");
    let why = x.place("linux", "ubuntu-latest").text();
    let cmd = format!("mason task approve-protected {}", x.t.0);
    assert!(why.contains(&cmd), "{why}");

    x.approve_in_advance(true);
    x.assert_approved(true, "name: fixed", "approved");

    x.commit("src.txt", "unrelated\n");
    x.assert_approved(true, "name: fixed", "after an unrelated commit");
    x.w.s
        .push_files(&[("other.txt", "moved\n")], "the base moves");
    sh(&x.w.s.repo, &["fetch", "-q", "origin"]);
    sh(
        &x.wt,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "merge",
            "-q",
            "--no-edit",
            "origin/main",
        ],
    );
    x.assert_approved(true, "name: fixed", "after a merge of the base");

    // A site made while approved does not carry a later edit: the snapshot refuses it.
    let before = x.site();
    x.write(CI, "name: edited\n");
    let refused = x.kept(&before, CI).unwrap_err();
    assert!(refused.contains("changed since"), "{refused}");
    x.assert_approved(false, "name: base", "after an uncommitted edit");
    // An approval is of what is committed, so approving again does not cover the edit yet.
    x.approve_in_advance(true);
    x.assert_approved(false, "name: base", "approved before the edit's commit");
    x.commit(CI, "name: edited\n");
    x.approve_in_advance(true);
    x.assert_approved(true, "name: edited", "approved again");

    x.write(".github/workflows/new.yml", "name: new\n");
    x.assert_approved(false, "name: base", "after another workflow appeared");
    std::fs::remove_file(x.wt.join(".github/workflows/new.yml")).unwrap();
    x.approve_in_advance(false);
    x.assert_approved(false, "name: base", "turned off");
}

#[test]
fn an_approval_given_before_any_workflow_change_covers_none() {
    let x = task_world();
    x.approve_in_advance(true);
    x.commit(CI, "name: later\n");
    x.assert_approved(false, "name: base", "approved before the change");
}

#[test]
fn a_held_diffs_approval_counts_from_a_person_and_not_from_a_reviewer() {
    let x = task_world();
    x.commit(CI, "name: fixed\n");
    let head = sh(&x.wt, &["rev-parse", "HEAD"]);
    let hold = || {
        x.w.d.store.clear_hold(x.t.0).unwrap();
        x.w.d
            .store
            .put_hold(x.t.0, &head, "h", "changes a workflow", 1)
            .unwrap();
    };
    // What the trust reviewer and `holds = "review"` record.
    for by in ["reviewer:some-model", "review"] {
        hold();
        x.w.d.store.approve_hold(x.t.0, by, 2).unwrap();
        x.assert_approved(false, "name: base", by);
    }
    hold();
    assert!(selfguard::approve(&x.w.d, x.t, &x.owner()).unwrap());
    x.assert_approved(true, "name: fixed", "the owner approved the hold");
}

#[test]
fn a_suite_that_names_an_os_never_goes_to_a_node_of_another() {
    let x = task_world();
    x.commit(CI, "name: fixed\n");
    let d = &x.w.d;
    // The node is a Mac: the Linux suite waits for the approval, the macOS one runs there.
    let linux = x.place("linux", "ubuntu-latest");
    assert!(linux.waits_for_approval(), "{linux:?}");
    match x.place("mac", "macos-latest") {
        Place::Node { name, .. } => assert_eq!(name, "marmot"),
        other => panic!("{other:?}"),
    }
    // The node executor, which chooses a node itself for a run that waits, holds to it too.
    assert_eq!(
        nodewait::pick_for(d, "scratch", "linux", "sh linux.sh"),
        None
    );
    assert_eq!(
        nodewait::pick_for(d, "scratch", "mac", "sh mac.sh").as_deref(),
        Some(NID)
    );
    let spec = remote::spec_for(
        "scratch",
        &format!("t{}r1-u-linux", x.t.0),
        d.current_def(d.project_id_by_name("scratch").unwrap())
            .testing
            .suite("linux"),
        "sh linux.sh",
        std::time::Duration::from_secs(60),
        &[],
        "node",
        "",
    );
    let approval = place::wait_nid(place::AWAITS_APPROVAL);
    let refused = mason_daemon::node_exec::allowed_on_a_node(d, Some(&approval), &spec);
    let Err(remote::Fail::Error(e)) = refused else {
        panic!("not refused: {refused:?}");
    };
    assert!(e.contains(place::WAITS_FOR_WORKFLOW_APPROVAL), "{e}");
}
