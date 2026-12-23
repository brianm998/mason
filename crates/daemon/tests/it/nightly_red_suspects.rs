// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3561: a red nightly's fix task names, on top, the open debts of tasks landed since the
//! last green whose changes the failing tests cover. The coverage maps are set in place of the
//! files on disk.

use crate::ci_schedule::{finished, following, repo_at, row, spec, start, tasks, Fake};
use mason_daemon::ci_schedule::follow;
use mason_daemon::covmap::CoverageMap;
use mason_daemon::exitcov::ExitMap;
use std::process::Command;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Merge a branch of task `t`, started at `from`, that adds `file`; the branch takes `home` in
/// first, as a task branch does.
fn land(dir: &std::path::Path, home: &str, from: &str, t: u64, file: &str) {
    let branch = format!("mason/scratch/t{t}");
    git(dir, &["checkout", "-q", "-b", &branch, from]);
    std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
    std::fs::write(dir.join(file), format!("// {t}\n")).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", &format!("task {t}")]);
    let subject = format!("Merge remote-tracking branch 'origin/develop' into {branch}");
    git(dir, &["merge", "-q", "--no-ff", "-m", &subject, home]);
    git(dir, &["checkout", "-q", home]);
    git(
        dir,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("Merge branch '{branch}'"),
            &branch,
        ],
    );
}

#[test]
fn a_red_nightly_files_its_fix_task_with_the_covering_debts_on_top() {
    let (s, d, pid) = start();
    let dir = s.repo.clone();
    let home = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let green_sha = git(&dir, &["rev-parse", "HEAD"]);
    // 78 starts before 77 lands, so the merge of develop into it brings 77's file along.
    land(&dir, &home, &green_sha, 77, "src/a.rs");
    land(&dir, &home, &green_sha, 78, "src/b.rs");
    let tip = git(&dir, &["rev-parse", "HEAD"]);

    let g = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: green_sha,
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    d.store.finish_full_test(g, 2, "green", "").unwrap();
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: tip.clone(),
            trigger: "quiet".into(),
            started_ms: 3,
            ..Default::default()
        })
        .unwrap();
    let d77 = d
        .store
        .add_debt(77, "scratch", "suite:cargo", "skipped", "o", false, 5)
        .unwrap();
    d.store
        .add_debt(78, "scratch", "suite:cargo", "skipped", "o", false, 5)
        .unwrap();

    let mut cov = CoverageMap::new("c", 1);
    cov.bins.insert("p/lib".into(), "src/lib.rs".into());
    cov.insert_test(
        "p/lib",
        "a::red",
        &["src/a.rs::f".to_string()].into_iter().collect(),
        &Default::default(),
    );
    cov.insert_test(
        "p/lib",
        "b::fine",
        &["src/b.rs::g".to_string()].into_iter().collect(),
        &Default::default(),
    );
    mason_daemon::nightly_suspects::set_maps_for_test(Some((cov, ExitMap::default())));

    let f = Fake::default();
    finished(
        &f,
        9,
        &[("alpha/linux", "failure")],
        &[("alpha/linux", "failure")],
    );
    f.run(9, "completed", "failure", &tip, "workflow_dispatch");
    for id in [900, 950] {
        f.logs
            .lock()
            .unwrap()
            .insert(id, "test a::red ... FAILED\n".into());
    }
    let mut r = row();
    r.follow = following(9, 500);
    for i in 0..6 {
        follow(
            &d,
            pid,
            &spec(6),
            "nightly",
            &f,
            &repo_at(&tip, None),
            &mut r,
            1_000 + i,
        );
        if r.follow.is_empty() {
            break;
        }
    }
    mason_daemon::nightly_suspects::set_maps_for_test(None);
    let t = tasks(&d);
    assert_eq!(t.len(), 1);
    let body = &t[0].body;
    let want = format!("- #77 (debt #{d77}, suite:cargo): covers a::red");
    let at = body.find(&want).unwrap_or_else(|| panic!("{body}"));
    assert!(
        at < body.find("Since the last green full test").unwrap(),
        "{body}"
    );
    assert!(body.starts_with("Suspects:"), "{body}");
    assert!(
        body.contains("1 other open debts in the range don't reach these tests."),
        "{body}"
    );
}
