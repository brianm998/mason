// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 1763: an exit-script coverage map keeps what earlier rebuilds measured. Over a real
//! repository and hand-made maps: a rebuild that reaches only some of the scripts it wanted keeps
//! the entries of the others while their text is unchanged, drops the ones whose text changed or
//! that are gone, puts scripts with no entry first, and does not let carried entries keep the map
//! fresh. No timing: the clock is an argument.

use mason_daemon::exitcov::{fresh, git_in_dir, script_hash, Entry, ExitMap, Skip, MAX_AGE_SECS};
use mason_daemon::exitcov_job::{assess, merge, plan, Why};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const S: &str = "scripts/exit";

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let mut a = vec![
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ];
    a.extend_from_slice(args);
    git_in_dir(root, &a, None).unwrap().trim().to_string()
}

fn script_text(n: u32, extra: &str) -> String {
    format!("#!/usr/bin/env bash\n# s{n}\necho {n}{extra}\n")
}

fn entry(text: &str, fns: &[&str], commit: &str, at: u64) -> Entry {
    Entry {
        hash: script_hash(text),
        fns: fns.iter().map(|f| f.to_string()).collect(),
        files: BTreeSet::from(["crates/x/src/a.rs".to_string()]),
        commit: commit.into(),
        at,
        secs: 10,
        ..Entry::default()
    }
}

fn path(n: u32) -> String {
    format!("{S}/s{n}.sh")
}

/// A repository at `c1`: scripts s1 to s4 and one Rust file with two functions.
fn repo() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    git(r, &["init", "-q", "-b", "main"]);
    put(
        r,
        "crates/x/src/a.rs",
        "fn foo() {\n    1;\n}\n\nfn bar() {\n    2;\n}\n",
    );
    for n in 1..=4 {
        put(r, &path(n), &script_text(n, ""));
    }
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "c1"]);
    let c1 = git(r, &["rev-parse", "HEAD"]);
    (t, c1)
}

fn run_in(root: &Path) -> impl Fn(&[&str], Option<&[u8]>) -> Result<String, String> + '_ {
    move |a, i| git_in_dir(root, a, i)
}

/// What a shard returns when it measured `scripts` at `commit`.
fn shard(commit: &str, now: u64, scripts: &[(u32, &str)]) -> ExitMap {
    let mut m = ExitMap {
        commit: commit.into(),
        made_at: now,
        traced: true,
        ..ExitMap::default()
    };
    for (n, text) in scripts {
        m.scripts.insert(
            path(*n),
            entry(text, &["crates/x/src/a.rs::foo"], commit, now),
        );
    }
    m
}

#[test]
fn a_rebuild_keeps_unmeasured_entries_drops_changed_ones_and_measures_the_unmapped_first() {
    let (t, c1) = repo();
    let r = t.path();
    let run = run_in(r);
    let day = 24 * 3600;
    // The map so far: s1 ran foo, s2 ran bar. s3 and s4 were never measured.
    let mut old = ExitMap {
        commit: c1.clone(),
        made_at: 100,
        traced: true,
        ..ExitMap::default()
    };
    old.scripts.insert(
        path(1),
        entry(&script_text(1, ""), &["crates/x/src/a.rs::foo"], &c1, 100),
    );
    old.scripts.insert(
        path(2),
        entry(&script_text(2, ""), &["crates/x/src/a.rs::bar"], &c1, 100),
    );
    // A change: foo's body, s2's text, and s4 is deleted.
    put(
        r,
        "crates/x/src/a.rs",
        "fn foo() {\n    11;\n}\n\nfn bar() {\n    2;\n}\n",
    );
    put(r, &path(2), &script_text(2, " changed"));
    git(r, &["rm", "-q", &path(4)]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "c2"]);
    let c2 = git(r, &["rev-parse", "HEAD"]);

    let now = 100 + day;
    let a = assess(&run, Some(&old), &c2, now).unwrap();
    // s1 ran foo, which changed; s2's text changed; s3 has no entry; s4 is gone.
    assert_eq!(
        a.todo,
        BTreeMap::from([
            (path(1), Why::Affected),
            (path(2), Why::Edited),
            (path(3), Why::Unmapped)
        ])
    );
    // The runner takes s3 first.
    let (n, lines) = plan(&a.todo, &BTreeMap::new(), &BTreeMap::new());
    assert_eq!(n, 1);
    assert_eq!(lines.first().map(|l| l.1.as_str()), Some(path(3).as_str()));

    // The rebuild reaches s3 only.
    let m = merge(
        &c2,
        now,
        Some(&old),
        &a,
        &[shard(&c2, now, &[(3, &script_text(3, ""))])],
    );
    let got: Vec<(&str, &str)> = m
        .scripts
        .iter()
        .map(|(p, e)| (p.as_str(), e.commit.as_str()))
        .collect();
    // s1 is kept at the commit it was measured at (what changed since may have altered it), s2
    // is dropped (its text changed), s3 is new; s4 is not there.
    assert_eq!(
        got,
        [
            (path(1).as_str(), c1.as_str()),
            (path(3).as_str(), c2.as_str())
        ]
    );
    assert_eq!(
        m.commit, c1,
        "a stale entry holds the map's own commit back"
    );
    assert_eq!(
        m.scripts[&path(1)].at,
        100,
        "carrying does not renew an entry"
    );

    // The next rebuild, with no further change: s1 is still owed, s3 needs nothing.
    let a2 = assess(&run, Some(&m), &c2, now + 3600).unwrap();
    assert_eq!(
        a2.todo,
        BTreeMap::from([(path(1), Why::Affected), (path(2), Why::Unmapped)])
    );
    let m2 = merge(
        &c2,
        now + 3600,
        Some(&m),
        &a2,
        &[shard(
            &c2,
            now + 3600,
            &[(1, &script_text(1, "")), (2, &script_text(2, " changed"))],
        )],
    );
    assert_eq!(m2.scripts.len(), 3);
    assert!(m2.scripts.values().all(|e| e.commit == c2));
    assert_eq!(m2.commit, c2);
    // Nothing left to do.
    let a3 = assess(&run, Some(&m2), &c2, now + 7200).unwrap();
    assert!(a3.todo.is_empty(), "{:?}", a3.todo);
}

#[test]
fn carried_entries_do_not_keep_a_map_fresh() {
    let (t, c1) = repo();
    let run = run_in(t.path());
    let mut old = ExitMap {
        commit: c1.clone(),
        made_at: 100,
        traced: true,
        ..ExitMap::default()
    };
    old.scripts.insert(
        path(1),
        entry(&script_text(1, ""), &["crates/x/src/a.rs::foo"], &c1, 100),
    );
    // Eight days later nothing has changed, and a rebuild finds the entry valid and carries it.
    let later = 100 + 8 * 24 * 3600;
    let a = assess(&run, Some(&old), &c1, later).unwrap();
    assert_eq!(a.todo.get(&path(1)), Some(&Why::Aged));
    // The pass reached nothing. The entry is as old as its measurement, which is more than a
    // week, so it is not carried however recently the pass ran.
    let m = merge(&c1, later, Some(&old), &a, &[]);
    assert!(m.scripts.is_empty());
    // And a map file whose pass was recent but whose entry was not is read without the entry.
    let mut stamped = old.clone();
    stamped.made_at = later;
    assert!(fresh(stamped, later).unwrap().scripts.is_empty());
    // An entry measured within the week survives the same pass.
    let mut old2 = ExitMap::decode(&old.encode()).unwrap();
    old2.scripts.get_mut(&path(1)).unwrap().at = later - MAX_AGE_SECS + 10;
    let m = merge(&c1, later, Some(&old2), &a, &[]);
    assert_eq!(fresh(m, later).unwrap().scripts.len(), 1);
}

#[test]
fn a_script_that_could_not_be_measured_is_listed_and_not_tried_again_at_once() {
    let (t, c1) = repo();
    let run = run_in(t.path());
    let now = 1_000_000;
    // The first rebuild measured s1 to s3 and s4 ran over its limit.
    let mut got = shard(
        &c1,
        now,
        &[
            (1, &script_text(1, "")),
            (2, &script_text(2, "")),
            (3, &script_text(3, "")),
        ],
    );
    got.skipped.insert(
        path(4),
        Skip {
            hash: script_hash(&script_text(4, "")),
            at: now,
            secs: 900,
            why: "over 900 s".into(),
        },
    );
    let a = assess(&run, None, &c1, now).unwrap();
    assert_eq!(a.todo.len(), 4);
    let m = merge(&c1, now, None, &a, &[got]);
    assert_eq!(m.scripts.len(), 3);
    assert_eq!(m.skipped[&path(4)].why, "over 900 s");
    // It survives the file.
    let m = ExitMap::decode(&m.encode()).unwrap();
    // The next rebuild does not spend a runner on it; it says so.
    let a = assess(&run, Some(&m), &c1, now + 3600).unwrap();
    assert!(a.todo.is_empty(), "{:?}", a.todo);
    assert!(a.held.contains_key(&path(4)));
    // Three days on, it is tried once more, after everything else.
    let a = assess(&run, Some(&m), &c1, now + 4 * 24 * 3600).unwrap();
    assert_eq!(a.todo.get(&path(4)), Some(&Why::Retry));
}
