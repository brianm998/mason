// SPDX-License-Identifier: GPL-3.0-or-later

//! #2391: Force is bound to the head the owner saw and ends at a time, and it does not spread to
//! the other members of a batch. Real git, real suites, the real coordinator; the suite signals
//! entry through a file and waits for the test to release it.
//! Nothing here sleeps for a duration: expiry is a mark whose `expires_at` is already past.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const BATCH_TIER: &str =
    "window = \"4s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn force(w: &W, t: TaskId) -> (u16, serde_json::Value) {
    crate::newproject::call(
        &w.d,
        "POST",
        &w.d.cfg.owner_names[0],
        &format!("/tasks/{}/force", t.0),
        serde_json::json!({"reason":"test"}),
    )
}

fn head_of(w: &W, t: TaskId) -> String {
    mason_landing::git::rev_parse(&w.s.repo, &format!("mason/scratch/t{}", t.0)).unwrap()
}

/// Every `landing:force` debt written for the task, open or already paid: the debt payer may
/// settle one before the test looks, so its status is not part of what is checked.
fn landing_force_debts(w: &W, t: TaskId) -> usize {
    w.d.store
        .debts(Some(t.0), false)
        .unwrap()
        .into_iter()
        .filter(|x| x.scope == "landing:force")
        .count()
}

#[test]
fn a_forced_member_lands_alone_and_its_batch_mate_still_needs_its_suites() {
    let w = world_built(BATCH_TIER, &[]);
    let gate = w.s.root.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let blocked = w.task(
        "blocks",
        &[
            ("a/gate.alpha", &gate.to_string_lossy()),
            ("a/red.alpha", "x"),
        ],
    );
    let bystander = w.task("forced", &[("b/ok.txt", "1")]);
    wait_for("the batch's suite to start", 120, || {
        gate.with_extension("entered").exists()
    });
    assert!(w.d.store.batches(None, 10).unwrap().iter().any(|b| {
        let ids: Vec<_> = b.tasks.split(',').collect();
        ids.contains(&blocked.0.to_string().as_str())
            && ids.contains(&bystander.0.to_string().as_str())
    }));
    let head = head_of(&w, bystander);
    let (code, body) = force(&w, bystander);
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["head"], head);
    assert!(body["expires_at"].is_u64());
    wait_for("the forced task to land", 120, || w.landed(bystander));
    assert!(w.on_main("b/ok.txt"));
    assert!(w
        .d
        .store
        .batches(None, 10)
        .unwrap()
        .iter()
        .any(|b| b.tasks == bystander.0.to_string()
            && b.landed == b.tasks
            && b.note.contains("force")));
    assert!(!w.landed(blocked));
    std::fs::remove_file(gate).unwrap();
    wait_for("the red suite to send the other member back", 120, || {
        w.sent_back(blocked).is_some()
    });
    assert!(!w.on_main("a/red.alpha"));
    assert_eq!(landing_force_debts(&w, blocked), 0);
    assert_eq!(landing_force_debts(&w, bystander), 1);
}

#[test]
fn force_requires_a_submission_and_a_send_back_revokes_it_before_resubmission() {
    let w = world_built(BATCH_TIER, &[]);
    let t = file_task_as(&w.d, "resubmit", "x", true, TrustSource::Owner, false);
    let tmp = w.s.root.path().join("develop");
    add_worktree(&w.s.repo, &format!("mason/scratch/t{}", t.0), &tmp);
    let commit = |name: &str| {
        sh(&tmp, &["add", "-A"]);
        sh(
            &tmp,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                name,
            ],
        );
        head_of(&w, t)
    };
    std::fs::write(tmp.join("first"), "x").unwrap();
    let old = commit("first");
    assert_eq!(force(&w, t).0, 409, "the branch alone is not a submission");
    assert_eq!(landing_force_debts(&w, t), 0);
    let dir = w.d.task_dir(t);
    std::fs::create_dir_all(&dir).unwrap();
    let submit = |head: &str| {
        std::fs::write(
            dir.join("change.json"),
            serde_json::json!({"head": head}).to_string(),
        )
        .unwrap()
    };
    submit(&old);
    // Replay the earlier steps without dispatching an agent or a test worker.
    let replay = |kind| {
        w.d.store
            .append(Event {
                at: Timestamp(mason_daemon::daemon::now_ms()),
                kind,
            })
            .unwrap()
    };
    let pid = w.d.project_id_by_name("scratch").unwrap();
    replay(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: w.d.current_def(pid).hash.clone(),
            step: "test".into(),
            state: State::Testing,
            route: Route::Explore,
        }),
    });
    let (code, response) = force(&w, t);
    assert_eq!(code, 200, "{response}");
    let mark = w.d.store.force_mark(t.0).unwrap().unwrap();
    assert_eq!(response["head"], old);
    assert_eq!(response["expires_at"], mark.at + 86_400_000);
    replay(EventKind::SentBack {
        task: t,
        reason: "test red".into(),
        to_step: "develop".into(),
    });
    assert!(w.d.store.force_mark(t.0).unwrap().is_none());
    let gate = w.s.root.path().join("resubmitted");
    std::fs::write(&gate, "").unwrap();
    std::fs::create_dir_all(tmp.join("a")).unwrap();
    std::fs::write(tmp.join("a/gate.alpha"), gate.to_str().unwrap()).unwrap();
    let new = commit("second");
    assert_ne!(old, new);
    submit(&new);
    sh(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    w.d.emit(EventKind::StepSucceeded {
        task: t,
        next: Some(Next {
            step: "land".into(),
            state: State::Landing,
        }),
    })
    .unwrap();
    wait_for("normal verification of the new commit", 120, || {
        gate.with_extension("entered").exists()
    });
    assert!(!w.landed(t));
    std::fs::remove_file(gate).unwrap();
    wait_for("verified resubmission to land", 120, || w.landed(t));
    assert!(w.on_main("a/gate.alpha"));
}

#[test]
fn a_mark_bound_to_another_head_is_dropped_and_does_not_force() {
    let w = world_built("window = \"600s\"\n", &[]);
    let t = w.task("resubmitted", &[("x/one.txt", "1")]);
    let now = mason_daemon::daemon::now_ms();
    // What an earlier submission of the task was forced at.
    w.d.store
        .set_force_flag(
            t.0,
            "owner",
            "0000000000000000000000000000000000000000",
            now,
            now + 3_600_000,
        )
        .unwrap();
    w.d.landing().wake();
    wait_for("the stale mark to be dropped", 60, || {
        w.d.store.force_mark(t.0).unwrap().is_none()
    });
    assert!(!w.landed(t), "the window is ten minutes: nothing forced it");
}

#[test]
fn an_expired_mark_is_ignored() {
    let w = world_built("window = \"600s\"\n", &[]);
    let t = w.task("late", &[("x/two.txt", "1")]);
    let head = head_of(&w, t);
    // Written directly: bound to the right head, and already over.
    w.d.store.set_force_flag(t.0, "owner", &head, 1, 2).unwrap();
    assert!(!w
        .d
        .store
        .force_for(t.0, &head, mason_daemon::daemon::now_ms())
        .unwrap());
    w.d.landing().wake();
    wait_for("the expired mark to be dropped", 60, || {
        w.d.store.force_mark(t.0).unwrap().is_none()
    });
    assert!(!w.landed(t));
}
