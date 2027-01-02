// SPDX-License-Identifier: GPL-3.0-or-later

//! #5055: which landed change each fix task repairs, and the rate per project and testing level.

use crate::support;
use mason_core::*;
use mason_daemon::incident;
use mason_store::FixCauseRow;
use serde_json::json;
use std::sync::Arc;
use support::lw::*;
use support::*;

fn held() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn pid(d: &Arc<mason_daemon::Daemon>) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

/// `(kind, id, how)` of every cause recorded for `fix`.
fn causes(d: &Arc<mason_daemon::Daemon>, fix: u64) -> Vec<(String, String, String)> {
    d.store
        .causes_of_fix(fix)
        .unwrap()
        .into_iter()
        .map(|r| (r.cause_kind, r.cause_id, r.how))
        .collect()
}

fn cause(kind: &str, id: u64, how: &str) -> (String, String, String) {
    (kind.into(), id.to_string(), how.into())
}

fn file(d: &Arc<mason_daemon::Daemon>) -> u64 {
    let applied = d
        .emit(EventKind::TaskFiled {
            project: pid(d),
            title: "t".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    applied
        .effects
        .iter()
        .find_map(|e| match e {
            mason_engine::Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
        .unwrap()
}

/// Move task `n` to landed, as a merge.
fn land(d: &Arc<mason_daemon::Daemon>, n: u64) {
    let task = TaskId(n);
    let def = d.current_def(pid(d));
    d.emit(EventKind::Admitted {
        task,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "land".into(),
            state: State::Landing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepSucceeded {
        task,
        next: Some(Next {
            step: String::new(),
            state: State::Landed,
        }),
    })
    .unwrap();
}

#[test]
fn a_fix_filed_after_a_batch_landed_alone_names_that_batch() {
    let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
                [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";
    let w = world_built(toml, &[]);
    let project = w.d.project_id_by_name("scratch").unwrap();
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the hold to name its fix", 300, || {
        w.d.landing()
            .post_land_hold(project)
            .is_some_and(|h| h.fix.is_some())
    });
    let fix = w.d.landing().post_land_hold(project).unwrap().fix.unwrap();
    wait_for("the causes", 60, || !causes(&w.d, fix).is_empty());
    let batch =
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.note.contains(mason_daemon::landing::LANDED_ALONE))
            .unwrap();
    assert_eq!(
        causes(&w.d, fix),
        vec![
            cause("batch", batch.id, "first_bad"),
            cause("task", bad.0, "first_bad")
        ]
    );
}

#[test]
fn an_incident_whose_first_bad_is_a_landing_names_its_tasks() {
    let (s, d) = held();
    let rev = || {
        sh(&s.repo, &["rev-parse", "origin/main"])
            .trim()
            .to_string()
    };
    s.push_files(&[("landed.txt", "x\n")], "a landing");
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let head = rev();
    let now = mason_daemon::daemon::now_ms();
    let batch = d.store.add_batch("scratch", "101,102", now).unwrap();
    d.store
        .set_batch(batch, "landed", "101,102", "", "", &head, true, now)
        .unwrap();
    let report = |at: &str, error: &str| {
        let mut red = incident::Red::new(pid(&d), "lint", at);
        red.error = error;
        incident::report(
            &d,
            &red,
            || None,
            || {
                Some(incident::Filing::urgent(
                    format!("{error} is red"),
                    "body".into(),
                ))
            },
        )
        .unwrap()
    };
    let fix = report(&head, "no row for MASON_X in census.tsv");
    let named = vec![
        cause("batch", batch, "first_bad"),
        cause("task", 101, "first_bad"),
        cause("task", 102, "first_bad"),
    ];
    assert_eq!(causes(&d, fix), named);
    // A first bad commit that no landing brought names nothing.
    s.push_files(&[("pushed.txt", "x\n")], "pushed by hand");
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let other = report(&rev(), "assertion failed in the parser");
    assert_ne!(other, fix);
    assert!(causes(&d, other).is_empty());
}

#[test]
fn the_per_project_numbers_count_landed_tasks_later_fixed_by_testing_level() {
    let (_s, d) = held();
    let landed: Vec<u64> = (0..4).map(|_| file(&d)).collect();
    for (task, level) in landed.iter().zip(["smoke", "smoke", "full", "full"]) {
        d.store
            .set_task_override(*task, "testing.level", level, "test", 1)
            .unwrap();
        land(&d, *task);
    }
    let blame = |fix: u64, task: u64, how: &str| {
        d.store
            .add_fix_cause(&FixCauseRow {
                fix_task: fix,
                project: "scratch".into(),
                cause_kind: "task".into(),
                cause_id: task.to_string(),
                how: how.into(),
                at_ms: 1,
            })
            .unwrap();
    };
    // Two fixes name one task: it counts once. A canceled fix does not count.
    let (one, two, dropped) = (file(&d), file(&d), file(&d));
    blame(one, landed[0], "first_bad");
    blame(two, landed[0], "diagnosis");
    blame(dropped, landed[2], "first_bad");
    d.emit(EventKind::Canceled {
        task: TaskId(dropped),
        delete_branch: false,
    })
    .unwrap();
    let to = mason_daemon::daemon::now_ms() + 3_600_000;
    let v = mason_daemon::introspect::digest(&d, Some("scratch"), 0, to);
    let escaped = &v["per_project"]["scratch"]["escaped_bugs"];
    assert_eq!(escaped["landed"], 4);
    assert_eq!(escaped["later_fixed"], 1);
    assert_eq!(escaped["share"], 0.25);
    let level = |l: &str| escaped["by_testing_level"][l].clone();
    assert_eq!(
        level("smoke"),
        json!({"landed": 2, "later_fixed": 1, "share": 0.5})
    );
    assert_eq!(
        level("full"),
        json!({"landed": 2, "later_fixed": 0, "share": 0.0})
    );
    assert_eq!(level("medium")["landed"], 0);
}
