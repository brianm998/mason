// SPDX-License-Identifier: GPL-3.0-or-later
//! One sweep over a local bare remote (s2625): a live run's ref stays, a finished run's old ref
//! and an old ref with no record go, and a `stage/*` branch is left alone and reported.

use std::path::Path;
use std::process::Command;

fn git(cwd: &Path, date: Option<&str>, args: &[&str]) -> String {
    let mut c = Command::new("git");
    c.args([
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ])
    .args(args)
    .current_dir(cwd);
    if let Some(d) = date {
        c.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
    }
    let o = c.output().unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn record(dir: &Path, id: &str, name: &str, sha: &str, extra: &str) {
    let text = format!("ref={name}\nsha={sha}\npushed_ms=1000\n{extra}");
    std::fs::write(dir.join(format!("{id}.remote")), text).unwrap();
}

#[test]
fn the_sweep_deletes_only_finished_and_record_less_old_refs() {
    let t = tempfile::tempdir().unwrap();
    let bare = t.path().join("remote.git");
    let work = t.path().join("work");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    git(&bare, None, &["init", "--bare", "-b", "develop"]);
    git(&work, None, &["init", "-b", "develop"]);
    let remote = bare.to_str().unwrap().to_string();
    git(&work, None, &["remote", "add", "origin", &remote]);
    let old = "2020-01-01T00:00:00Z";
    git(&work, Some(old), &["commit", "--allow-empty", "-m", "base"]);
    git(&work, None, &["push", "origin", "develop"]);
    git(&work, None, &["branch", "stage/x"]);
    git(&work, None, &["fetch", "origin"]);
    let sha = git(&work, None, &["rev-parse", "HEAD"]);
    for r in [
        "mason/run/p/live",
        "mason/run/p/finished",
        "mason/run/p/norecord",
        "stage/x",
    ] {
        git(
            &work,
            None,
            &["push", "origin", &format!("HEAD:refs/heads/{r}")],
        );
    }
    let recs = t.path().join("recs");
    std::fs::create_dir_all(&recs).unwrap();
    record(&recs, "a", "mason/run/p/live", &sha, "");
    record(&recs, "b", "mason/run/p/finished", &sha, "collected=1\n");

    let records = mason_daemon::remote::run_ref_records(&[recs]);
    // The commits are from 2020; the clock is fixed.
    let time_of = |s: &str| {
        git(&work, None, &["log", "-1", "--format=%ct", s])
            .parse::<u64>()
            .ok()
    };
    let out = mason_daemon::remote::sweep_remote(
        &work,
        "origin",
        "origin/develop",
        &records,
        1_800_000_000,
        &time_of,
        &|_| {},
    )
    .expect("the remote lists");

    let mut gone = out.deleted.clone();
    gone.sort();
    assert_eq!(gone, vec!["mason/run/p/finished", "mason/run/p/norecord"]);
    let heads = git(&work, None, &["ls-remote", "--heads", "origin"]);
    assert!(heads.contains("refs/heads/mason/run/p/live"));
    assert!(heads.contains("refs/heads/stage/x"));
    assert!(!heads.contains("p/finished"));
    assert_eq!(out.foreign.len(), 1);
    assert_eq!(out.foreign[0].name, "stage/x");
    assert_eq!(out.foreign[0].merged, Some(true));
    assert!(out.foreign[0].delete_command.ends_with("--delete stage/x"));
}
