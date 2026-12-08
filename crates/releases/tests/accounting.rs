// SPDX-License-Identifier: GPL-3.0-or-later

//! Classification of a scripted history: what lands, what is in flight, what waits.

use mason_releases::accounting::*;
use mason_releases::*;

const TRAINS: &str = include_str!("fixtures/valid-reelvault-trains.toml");

fn trains() -> (Train, Train) {
    let c = parse(TRAINS).expect("fixture parses");
    (
        c.train("desktop").unwrap().clone(),
        c.train("ios").unwrap().clone(),
    )
}

fn commit(task: Option<u64>, files: &[&str]) -> Commit {
    Commit {
        sha: format!("{:040x}", task.unwrap_or(0)),
        subject: match task {
            Some(t) => format!("Merge branch 'mason/p/t{t}'"),
            None => "direct".into(),
        },
        files: files.iter().map(ToString::to_string).collect(),
        task,
    }
}

fn pred(task: u64, files: &[&str], branch: &[&str]) -> Pred {
    Pred {
        task,
        placement: Placement {
            files: files.iter().map(ToString::to_string).collect(),
            branch_files: branch.iter().map(ToString::to_string).collect(),
        },
    }
}

#[test]
fn a_docs_only_commit_is_not_landed() {
    let (desktop, _) = trains();
    let l = landed(
        &desktop,
        &[
            commit(Some(1), &["desktop/src/a.ts"]),
            commit(Some(2), &["desktop/README.md", "desktop/docs/x.md"]),
        ],
    );
    assert_eq!(l.tasks, vec![1]);
}

#[test]
fn a_task_outside_the_scope_is_not_counted() {
    let (desktop, _) = trains();
    let l = landed(
        &desktop,
        &[
            commit(Some(3), &["ios/App.swift"]),
            commit(Some(4), &["shared/x.ts", "ios/y.swift"]),
        ],
    );
    assert_eq!(l.tasks, vec![4]);
    assert!(l.untasked.is_empty());
}

#[test]
fn a_bump_commit_is_dropped() {
    let (desktop, _) = trains();
    let l = landed(
        &desktop,
        &[
            commit(None, &["desktop/package.json"]),
            commit(None, &["desktop/package.json", "desktop/src/b.ts"]),
        ],
    );
    assert_eq!(l.tasks, Vec::<u64>::new());
    assert_eq!(l.untasked.len(), 1);
}

#[test]
fn an_unplaced_task_counts_for_every_train() {
    let (desktop, ios) = trains();
    let preds = [
        pred(10, &[], &[]),
        pred(11, &["ios/a.swift"], &[]),
        pred(12, &[], &["desktop/a.ts"]),
        pred(13, &["desktop/a.md"], &["ios/a.swift"]),
    ];
    assert_eq!(in_flight(&desktop, &preds), vec![10, 12]);
    assert_eq!(in_flight(&ios, &preds), vec![10, 11]);
}

#[test]
fn waiting_tasks_follow_the_same_placement() {
    let (desktop, ios) = trains();
    let w = |task, files: &[&str]| Waiter {
        task,
        group: Group::Decision,
        chain: vec![],
        placement: pred(task, files, &[]).placement,
    };
    let ws = [w(20, &[]), w(21, &["ios/a.swift"])];
    assert_eq!(waiting(&desktop, &ws).len(), 1);
    assert_eq!(waiting(&ios, &ws).len(), 2);
}

#[test]
fn since_public_holds_what_since_build_does_not() {
    let (desktop, _) = trains();
    let old = commit(Some(1), &["desktop/a.ts"]);
    let new = commit(Some(2), &["desktop/b.ts"]);
    let a = account(&desktop, &[new.clone(), old], &[new], &[], &[]);
    assert_eq!(a.since_public.tasks, vec![1, 2]);
    assert_eq!(a.since_build.tasks, vec![2]);
}
