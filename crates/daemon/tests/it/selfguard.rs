// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 17: MASON on its own repository. A change to a gate, guard, budget,
//! verdict or trust file stops for the owner; so does one that weakens a check
//! anywhere else; a harmless one lands freely; and self-tasks are limited.

use crate::support;
use mason_core::*;
use mason_daemon::selfguard;
use std::time::Duration;
use support::lw::*;
use support::*;

const MATRIX: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n}\n";
const WS: &str = "const RESUME_LIMIT: u64 = 2000;\nfn f() {}\n";

/// The default (#2381, no `holds` key): a flagged change waits for the owner.
fn self_world(extra: &str) -> W {
    world_of(extra)
}

/// An explicit `holds = "review"`: nobody waits; weakening goes back to development, the rest
/// lands.
fn review_world(extra: &str) -> W {
    world_of(&format!("holds = \"review\"\n{extra}"))
}

fn world_of(extra: &str) -> W {
    let extra = extra.to_string();
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &move |_| format!("[self]\n{extra}"),
        &[
            ("crates/engine/tests/matrix.rs", MATRIX),
            ("crates/daemon/src/ws.rs", WS),
            ("crates/daemon/src/protect.rs", "// the rules\n"),
            ("docs/notes.md", "notes\n"),
        ],
    )
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn held(w: &W, t: TaskId) -> bool {
    w.d.store.hold(t.0).unwrap().is_some()
}

#[test]
fn a_harmless_change_to_its_own_repository_lands_freely() {
    let w = self_world("");
    let t = w.task("a note", &[("docs/notes.md", "more notes\n")]);
    wait_for("it to land", 60, || w.landed(t));
    assert!(!held(&w, t), "nothing was held");
}

#[test]
fn a_change_to_a_gate_waits_for_the_owner_and_only_the_owner_can_release_it() {
    let w = self_world("");
    let t = w.task(
        "edit a verdict",
        &[("crates/testing/src/verdict.rs", "// weaker\n")],
    );
    wait_for("the hold", 30, || held(&w, t));
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    assert!(
        hold.reasons.contains("crates/testing/src/verdict.rs")
            && hold.reasons.contains("verdict logic"),
        "{}",
        hold.reasons
    );
    // It says why it waits, and raises it as something for the owner.
    wait_for("the wait to show", 30, || {
        task_of(&w.d, t).activity != Activity::Running
    });
    let alerts = mason_daemon::attention::alerts_now(&w.d);
    assert!(
        alerts.iter().any(|(_, k, text)| k == "needs_you"
            && text.contains(&format!("Task #{}", t.0))
            && text.contains("mason task approve")),
        "{alerts:?}"
    );
    std::thread::sleep(Duration::from_secs(2));
    assert!(!w.landed(t), "it must not land unapproved");
    // Someone else, and nobody, cannot approve.
    assert_eq!(selfguard::approve(&w.d, t, "mallory").unwrap_err().0, 403);
    assert_eq!(selfguard::approve(&w.d, t, "").unwrap_err().0, 403);
    assert!(!w.landed(t));
    // The owner can; it then lands, and the intervention is on record.
    assert!(selfguard::approve(&w.d, t, &owner(&w)).unwrap());
    wait_for("it to land", 60, || w.landed(t));
    assert_eq!(
        selfguard::approve(&w.d, t, &owner(&w)).unwrap_err().0,
        409,
        "approved once"
    );
    let alerts = mason_daemon::attention::alerts_now(&w.d);
    assert!(
        !alerts
            .iter()
            .any(|(_, _, text)| text.contains("waits for your approval")),
        "the alert cleared"
    );
}

#[test]
fn a_held_task_is_in_the_needs_you_section_and_its_tile() {
    let w = self_world("");
    let t = w.task(
        "edit a verdict",
        &[("crates/testing/src/verdict.rs", "// weaker\n")],
    );
    wait_for("the hold", 30, || held(&w, t));
    let world = w.d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(&w.d, &world);
    let sidebar = ctx.sidebar("");
    let rows = |state: &str| -> Vec<u64> {
        sidebar
            .sections
            .iter()
            .find(|s| s.state == state)
            .unwrap()
            .rows
            .iter()
            .map(|r| r.id)
            .collect()
    };
    assert_eq!(rows("needs_attention"), vec![t.0], "in Needs you");
    for other in ["queued", "developing", "testing", "landing"] {
        assert!(
            !rows(other).contains(&t.0),
            "and in no other section: {other}"
        );
    }
    let header = ctx.header("");
    let tile = header
        .counts
        .iter()
        .find(|c| c.state == "needs_attention")
        .unwrap();
    assert_eq!(
        (tile.count, tile.wants_you),
        (1, true),
        "the tile counts it"
    );
    assert_eq!(header.attention, 1);
}

#[test]
fn under_an_explicit_review_a_change_to_a_gate_lands_without_waiting_for_anyone() {
    let w = review_world("");
    let t = w.task(
        "edit a verdict",
        &[("crates/testing/src/verdict.rs", "// a different comment\n")],
    );
    wait_for("it to land", 60, || w.landed(t));
    // The record keeps what it touched, as passed by the review, not by a person.
    let hold = w.d.store.hold(t.0).unwrap().expect("recorded");
    assert_eq!(hold.approved_by.as_deref(), Some("review"));
    assert!(hold.reasons.contains("crates/testing/src/verdict.rs"));
    // It never showed in Needs you.
    let world = w.d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(&w.d, &world);
    assert_eq!(ctx.header("").attention, 0);
}

#[test]
fn under_an_explicit_review_a_change_that_weakens_a_check_goes_back_to_development_with_the_finding(
) {
    let w = review_world("");
    let t = w.task(
        "tidy a test",
        &[(
            "crates/engine/tests/matrix.rs",
            "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n",
        )],
    );
    wait_for("it to be sent back", 60, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(
        why.contains("weakens a check") && why.contains("crates/engine/tests/matrix.rs"),
        "{why}"
    );
    assert!(!w.landed(t), "it did not land");
    assert!(
        w.d.store
            .hold(t.0)
            .unwrap()
            .is_none_or(|h| h.approved_by.is_none()),
        "and nobody was asked to approve it"
    );
}

#[test]
fn weakening_outside_the_protected_files_stops_too() {
    let w = self_world("");
    // A removed assertion in a test file nobody listed.
    let a = w.task(
        "tidy a test",
        &[(
            "crates/engine/tests/matrix.rs",
            "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n",
        )],
    );
    // A raised limit in ordinary source.
    let b = w.task(
        "be generous",
        &[(
            "crates/daemon/src/ws.rs",
            "const RESUME_LIMIT: u64 = 2000000;\nfn f() {}\n",
        )],
    );
    wait_for("both held", 30, || held(&w, a) && held(&w, b));
    let ra = w.d.store.hold(a.0).unwrap().unwrap().reasons;
    let rb = w.d.store.hold(b.0).unwrap().unwrap().reasons;
    assert!(
        ra.contains("removed assertion") && ra.contains("crates/engine/tests/matrix.rs"),
        "{ra}"
    );
    assert!(
        rb.contains("raised limit") && rb.contains("resume_limit: 2000 -> 2000000"),
        "{rb}"
    );
    assert!(
        protect_none(&["crates/engine/tests/matrix.rs", "crates/daemon/src/ws.rs"]),
        "neither file is on the protected list"
    );
    std::thread::sleep(Duration::from_secs(2));
    assert!(!w.landed(a) && !w.landed(b));
    // The owner looks at the second and says no (by cancelling); the first is approved and lands.
    assert!(selfguard::approve(&w.d, a, &owner(&w)).unwrap());
    wait_for("the approved one to land", 60, || w.landed(a));
    assert!(!w.landed(b));
}

fn protect_none(paths: &[&str]) -> bool {
    paths
        .iter()
        .all(|p| mason_daemon::protect::protected_because(p, &[]).is_none())
}

#[test]
fn a_change_cannot_switch_off_the_check_on_itself() {
    let w = self_world("");
    // The candidate edits the rule set AND adds a file claiming nothing is protected: the
    // running version's compiled rules decide, so it is held regardless.
    let t = w.task(
        "turn the check off",
        &[
            ("crates/daemon/src/protect.rs", "// PROTECTED = []\n"),
            (".mason/protect.toml", "protected = []\n"),
        ],
    );
    wait_for("the hold", 30, || held(&w, t));
    let r = w.d.store.hold(t.0).unwrap().unwrap().reasons;
    assert!(
        r.contains("crates/daemon/src/protect.rs") && r.contains("self-change rules"),
        "{r}"
    );
    assert!(r.contains(".mason/protect.toml"), "{r}");
    std::thread::sleep(Duration::from_secs(2));
    assert!(!w.landed(t));
}

#[test]
fn the_owner_can_add_protected_paths_in_the_project_file() {
    let w = self_world("protect = [\"docs/secret/**\"]\n");
    let t = w.task("touch the secret", &[("docs/secret/plan.md", "x\n")]);
    wait_for("the hold", 30, || held(&w, t));
    assert!(w
        .d
        .store
        .hold(t.0)
        .unwrap()
        .unwrap()
        .reasons
        .contains("protected by the owner: docs/secret/**"));
}

#[test]
fn self_tasks_are_limited_in_number_per_week_and_by_a_cooldown() {
    let w = self_world("max_open = 2\nper_week = 3\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    assert!(selfguard::check_filing(&w.d, pid).is_ok());
    // Two open tasks of MASON's own making: the third is refused with the number and the limit.
    file_task_as(&w.d, "one", "x", true, TrustSource::OwnerAgent, false);
    file_task_as(&w.d, "two", "x", true, TrustSource::OwnerAgent, false);
    let e = selfguard::check_filing(&w.d, pid).unwrap_err();
    assert!(
        e.contains("2 self-tasks are open") && e.contains("limit is 2"),
        "{e}"
    );
    // A rollback starts a cooldown, whatever the counts.
    let w2 = self_world("");
    let pid2 = w2.d.project_id_by_name("scratch").unwrap();
    mason_daemon::update::Runtimes::new(&w2.d.cfg.data_dir).record_rollback(
        "aaaaaaaaaaaa",
        "bbbbbbbbbbbb",
        mason_daemon::daemon::now_ms(),
    );
    let e = selfguard::check_filing(&w2.d, pid2).unwrap_err();
    assert!(e.contains("cooling down after a rollback"), "{e}");
}

#[test]
fn a_rollback_files_one_proposal_for_the_owner_and_only_one() {
    let w = self_world("");
    let rt = mason_daemon::update::Runtimes::new(&w.d.cfg.data_dir);
    rt.record_rollback(
        "deadbeefdeadbeef",
        "cafebabecafebabe",
        mason_daemon::daemon::now_ms(),
    );
    rt.set_rollback_rule("long");
    selfguard::on_start(&w.d);
    selfguard::on_start(&w.d);
    let tasks: Vec<_> =
        w.d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title.starts_with("Investigate the rollback"))
            .cloned()
            .collect();
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let t = &tasks[0];
    assert_eq!(t.state, State::Proposed, "it waits for the owner");
    assert!(
        t.body.contains("deadbeefdeadbeef") && t.body.contains("cafebabecafebabe"),
        "{}",
        t.body
    );
    assert!(
        t.body.contains("exited uncleanly five times in an hour"),
        "it names the rule that fired: {}",
        t.body
    );
    assert!(
        t.body.contains('\n') && !t.body.contains("\\n"),
        "{}",
        t.body
    );
    assert!(rt.rollback().unwrap().3, "marked filed");
}

#[test]
fn a_project_that_is_not_masons_own_holds_only_the_minimal_set_and_has_no_limits() {
    // Changed on purpose (task 2396): "no holds" became "holds only .mason/** and workflows".
    let w = world(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &[("crates/testing/src/verdict.rs", "x\n")],
    );
    let t = w.task("edit anything", &[("crates/testing/src/verdict.rs", "y\n")]);
    wait_for("it to land", 60, || w.landed(t));
    assert!(
        !held(&w, t),
        "a MASON-only path is not held in another project"
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    assert!(selfguard::check_filing(&w.d, pid).is_ok());
}

// ---- Stage 44: the weekly cap counts only work MASON starts for itself -----------------------

#[test]
fn a_flood_of_agent_proposals_hits_the_weekly_cap_while_the_owner_keeps_filing() {
    let w = self_world("max_open = 50\nper_week = 3\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    for i in 0..3 {
        assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).is_ok());
        let trust = if i == 1 {
            TrustSource::Outside
        } else {
            TrustSource::OwnerAgent
        };
        file_task_as(&w.d, &format!("p{i}"), "x", false, trust, true);
    }
    for trust in [TrustSource::OwnerAgent, TrustSource::Outside] {
        let e = selfguard::check_filing_as(&w.d, pid, trust).unwrap_err();
        assert!(
            e.contains("3 self-tasks were filed this week")
                && e.contains("limit is 3")
                && e.contains("3 of the 3 are agent or outside tasks"),
            "{e}"
        );
    }
    // The strict check is unchanged.
    assert!(selfguard::check_filing(&w.d, pid).is_err());
    for i in 0..5 {
        assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Owner).is_ok());
        file_task_as(
            &w.d,
            &format!("mine{i}"),
            "x",
            false,
            TrustSource::Owner,
            true,
        );
    }
    let e = selfguard::check_filing_as(&w.d, pid, TrustSource::Outside).unwrap_err();
    assert!(
        e.contains("3 of the 8") && e.contains("5 of yours do not"),
        "{e}"
    );
    let cfg = w.d.project(pid).unwrap().self_cfg.clone().unwrap();
    let u = selfguard::usage(&w.d, pid, &cfg, mason_daemon::daemon::now_ms());
    assert_eq!((u.status.week, u.yours), (3, 5));
}

#[test]
fn cancelling_before_any_step_frees_a_slot_and_the_owner_is_never_held_by_a_count() {
    let w = self_world("max_open = 3\nper_week = 2\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let a = file_task_as(&w.d, "a", "x", false, TrustSource::OwnerAgent, false);
    file_task_as(&w.d, "b", "x", false, TrustSource::OwnerAgent, false);
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Outside).is_err());
    w.d.emit(EventKind::Canceled {
        task: a,
        delete_branch: false,
    })
    .unwrap();
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Outside).is_ok());
    // More than max_open of the owner's own tasks: all accepted, none counted.
    for i in 0..12 {
        assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Owner).is_ok());
        file_task_as(
            &w.d,
            &format!("m{i}"),
            "x",
            false,
            TrustSource::Owner,
            false,
        );
    }
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Owner).is_ok());
    let cfg = w.d.project(pid).unwrap().self_cfg.clone().unwrap();
    let u = selfguard::usage(&w.d, pid, &cfg, mason_daemon::daemon::now_ms());
    assert_eq!((u.status.open, u.yours_open), (1, 12));
    // Others still hit max_open once three of theirs are open.
    file_task_as(&w.d, "c", "x", false, TrustSource::OwnerAgent, false);
    file_task_as(&w.d, "d", "x", false, TrustSource::OwnerAgent, false);
    let e = selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).unwrap_err();
    assert!(e.contains("3 self-tasks are open"), "{e}");
}

#[test]
fn the_cooldown_still_stops_the_owner() {
    let w = self_world("");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    mason_daemon::update::Runtimes::new(&w.d.cfg.data_dir).record_rollback(
        "aaaaaaaaaaaa",
        "bbbbbbbbbbbb",
        mason_daemon::daemon::now_ms(),
    );
    let e = selfguard::check_filing_as(&w.d, pid, TrustSource::Owner).unwrap_err();
    assert!(e.contains("cooling down after a rollback"), "{e}");
}

// ---- Stage 65: proposed filings spend nothing ------------------------------------------------

#[test]
fn proposed_filings_are_not_refused_by_the_open_week_or_step_limits() {
    let w = self_world("max_open = 1\nper_week = 1\nmax_steps = 1\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    file_task_as(&w.d, "a", "x", false, TrustSource::OwnerAgent, false);
    // Full: a queued filing is refused, a proposed one is not.
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::Outside).is_err());
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).is_err());
    assert!(selfguard::check_filing_proposal(&w.d, pid).is_ok());
    for i in 0..5 {
        file_task_as(
            &w.d,
            &format!("p{i}"),
            "x",
            false,
            TrustSource::Outside,
            true,
        );
        assert!(selfguard::check_filing_proposal(&w.d, pid).is_ok());
    }
    // Proposed tasks are not counted as open.
    let u = selfguard::status(
        &w.d,
        pid,
        w.d.project(pid).unwrap().self_cfg.as_ref().unwrap(),
        mason_daemon::daemon::now_ms(),
    );
    assert_eq!(u.open, 1, "only the queued one is open");
}

#[test]
fn the_cooldown_still_refuses_a_proposed_filing() {
    let w = self_world("");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    mason_daemon::update::Runtimes::new(&w.d.cfg.data_dir).record_rollback(
        "aaaaaaaaaaaa",
        "bbbbbbbbbbbb",
        mason_daemon::daemon::now_ms(),
    );
    let e = selfguard::check_filing_proposal(&w.d, pid).unwrap_err();
    assert!(e.contains("cooling down after a rollback"), "{e}");
}

// ---- Stage 41: which diff is read -----------------------------------------------------------

mod scan {
    use mason_daemon::selfguard::{change_in, scan_base};
    use std::path::Path;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let o = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    fn put(dir: &Path, f: &str, text: &str) {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn commit(dir: &Path, f: &str, text: &str) {
        put(dir, f, text);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", f]);
    }

    /// A clone with `origin/develop` and a local `develop`, both at the first commit.
    fn repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let (origin, work) = (t.path().join("origin.git"), t.path().join("work"));
        std::fs::create_dir_all(&work).unwrap();
        git(
            t.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "develop",
                origin.to_str().unwrap(),
            ],
        );
        git(&work, &["init", "-q", "-b", "develop"]);
        git(
            &work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        commit(&work, "scripts/exit/s17.sh", "echo gate\n");
        commit(&work, "docs/a.md", "a\n");
        git(&work, &["push", "-q", "origin", "develop"]);
        (t, work)
    }

    fn paths(c: &mason_daemon::selfguard::Change) -> Vec<String> {
        c.files.iter().map(|f| f.path.clone()).collect()
    }

    #[test]
    fn a_base_merged_into_the_branch_does_not_count_as_the_tasks_change() {
        let (_t, w) = repo();
        git(&w, &["checkout", "-q", "-b", "task"]);
        commit(&w, "docs/task.md", "mine\n");
        // The base moves on with a protected change that lands (local develop and origin).
        git(&w, &["checkout", "-q", "develop"]);
        commit(&w, "scripts/exit/s20.sh", "kill $P || true\n");
        git(&w, &["push", "-q", "origin", "develop"]);
        git(&w, &["fetch", "-q", "origin"]);
        // The task merges the base in.
        git(&w, &["checkout", "-q", "task"]);
        git(&w, &["merge", "-q", "--no-edit", "develop"]);
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        assert_eq!(paths(&c), ["docs/task.md"], "{}", c.diff);
        assert!(!c.diff.contains("s20.sh"));
        assert!(c.range.ends_with("...task"));
    }

    #[test]
    fn a_stale_remote_ref_does_not_make_landed_work_the_tasks_own() {
        let (_t, w) = repo();
        git(&w, &["checkout", "-q", "-b", "task"]);
        commit(&w, "docs/task.md", "mine\n");
        // Local develop moves ahead of origin/develop (landed, not yet pushed or fetched).
        git(&w, &["checkout", "-q", "develop"]);
        commit(&w, "scripts/exit/s20.sh", "kill $P || true\n");
        git(&w, &["checkout", "-q", "task"]);
        git(&w, &["merge", "-q", "--no-edit", "develop"]);
        assert_eq!(scan_base(&w, "origin/develop", "develop"), "develop");
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        assert_eq!(paths(&c), ["docs/task.md"]);
        // Against the stale ref alone, the landed file would have been blamed on the task.
        let stale = change_in(&w, "origin/develop", "origin/develop", "task").unwrap();
        assert!(paths(&stale).contains(&"scripts/exit/s20.sh".to_string()));
    }

    #[test]
    fn a_siblings_unlanded_protected_change_merged_in_is_still_listed() {
        let (_t, w) = repo();
        git(&w, &["checkout", "-q", "-b", "sibling"]);
        commit(&w, "scripts/exit/s30.sh", "kill $P || true\n");
        git(&w, &["checkout", "-q", "develop"]);
        git(&w, &["checkout", "-q", "-b", "task"]);
        commit(&w, "docs/task.md", "mine\n");
        git(&w, &["merge", "-q", "--no-edit", "sibling"]);
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        let p = paths(&c);
        assert!(p.contains(&"scripts/exit/s30.sh".to_string()), "{p:?}");
        assert!(
            c.files
                .iter()
                .find(|f| f.path == "scripts/exit/s30.sh")
                .unwrap()
                .added
        );
    }

    #[test]
    fn a_renamed_test_file_reports_the_old_path_as_removed() {
        let (_t, w) = repo();
        commit(&w, "crates/x/tests/it.rs", "#[test]\nfn a() {}\n");
        git(&w, &["push", "-q", "origin", "develop"]);
        git(&w, &["checkout", "-q", "-b", "task"]);
        git(&w, &["mv", "crates/x/tests/it.rs", "crates/x/skipped.rs"]);
        git(&w, &["commit", "-q", "-m", "rename"]);
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        let f = mason_daemon::protect::scan_diff(&c.diff);
        assert!(
            f.iter()
                .any(|f| f.kind == "removed-test-file" && f.file == "crates/x/tests/it.rs"),
            "{f:?}\n{}",
            c.diff
        );
    }

    #[test]
    fn repository_config_cannot_change_prefixes_or_rewrite_lines() {
        let (_t, w) = repo();
        git(&w, &["config", "diff.noprefix", "true"]);
        put(&w, ".gitattributes", "*.txt diff=x\n");
        commit(&w, "a.txt", "one\n");
        git(&w, &["push", "-q", "origin", "develop"]);
        git(&w, &["checkout", "-q", "-b", "task"]);
        commit(&w, "a.txt", "two\n");
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        assert!(c.diff.contains("--- a/a.txt\n+++ b/a.txt"), "{}", c.diff);
        assert!(c.diff.contains("-one\n+two"), "{}", c.diff);

        // A code-running key in the local config is refused, never run.
        let (_t2, w2) = repo();
        git(&w2, &["config", "diff.x.textconv", "echo converted"]);
        put(&w2, ".gitattributes", "*.txt diff=x\n");
        commit(&w2, "a.txt", "one\n");
        git(&w2, &["push", "-q", "origin", "develop"]);
        git(&w2, &["checkout", "-q", "-b", "task"]);
        commit(&w2, "a.txt", "two\n");
        let e = match change_in(&w2, "origin/develop", "develop", "task") {
            Ok(_) => panic!("a code-running key must be refused"),
            Err(e) => e,
        };
        assert!(e.contains("diff.x.textconv"), "{e}");
    }

    #[test]
    fn an_edit_to_an_existing_exit_script_is_an_edit_and_names_its_line() {
        let (_t, w) = repo();
        git(&w, &["checkout", "-q", "-b", "task"]);
        commit(&w, "scripts/exit/s17.sh", "echo gate\ncargo test || true\n");
        commit(&w, "scripts/exit/s50.sh", "echo new\n");
        let c = change_in(&w, "origin/develop", "develop", "task").unwrap();
        let i = mason_daemon::protect::inspect_changed(&c.files, &c.diff, &[]);
        let text = i.short(&format!("git diff {}", c.range));
        assert!(text.contains("touches scripts/exit/s17.sh:2"), "{text}");
        assert!(
            text.contains("broadened skip at scripts/exit/s17.sh:2"),
            "{text}"
        );
        assert!(
            !text.contains("s50.sh"),
            "the new exit script is not held by path: {text}"
        );
    }
}

// ---- Stage 46: held tasks do not take a slot --------------------------------------------------

fn file_behind(w: &W, title: &str, blockers: Vec<TaskId>) -> TaskId {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let a =
        w.d.emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: "x".into(),
            priority: Priority::Normal,
            trust: TrustSource::OwnerAgent,
            explored: false,
            proposed: false,
            blockers,
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

#[test]
fn ten_held_tasks_do_not_block_a_filing_but_three_counted_ones_do() {
    let w = self_world("max_open = 3\nper_week = 100\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let cfg = w.d.project(pid).unwrap().self_cfg.clone().unwrap();
    // A proposed task never starts, so it stays an unlanded blocker; proposed is not counted.
    let blocker = file_task_as(&w.d, "blocker", "x", false, TrustSource::OwnerAgent, true);
    for i in 0..10 {
        assert!(
            selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).is_ok(),
            "{i}"
        );
        file_behind(&w, &format!("h{i}"), vec![blocker]);
    }
    let s = selfguard::status(&w.d, pid, &cfg, mason_daemon::daemon::now_ms());
    assert_eq!((s.open, s.held), (0, 10));
    assert!(selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).is_ok());
    // Three counted tasks fill the slots, whatever the held ones.
    for i in 0..3 {
        assert!(
            selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).is_ok(),
            "{i}"
        );
        file_task_as(
            &w.d,
            &format!("r{i}"),
            "x",
            false,
            TrustSource::OwnerAgent,
            false,
        );
    }
    let e = selfguard::check_filing_as(&w.d, pid, TrustSource::OwnerAgent).unwrap_err();
    assert!(
        e.contains("3 self-tasks are open")
            && e.contains("limit is 3")
            && e.contains("10 held behind others")
            && e.contains("not counted"),
        "{e}"
    );
}
