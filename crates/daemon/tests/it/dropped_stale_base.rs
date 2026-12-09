// SPDX-License-Identifier: GPL-3.0-or-later

//! #2132: the dropped-line check does not blame a branch for lines the base removed and then
//! restored after the branch's last merge, and still reports what the branch's own conflict
//! resolution dropped.

use mason_daemon::landing::dropped_in_branch;
use std::path::Path;
use std::process::Command;

fn git(cwd: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn commit(cwd: &Path, file: &str, body: &str) {
    std::fs::write(cwd.join(file), body).unwrap();
    git(cwd, &["add", "-A"]);
    git(cwd, &["commit", "-q", "-m", "edit"]);
}

const START: &str = "one\ntwo\nthree\n";
const WITH: &str = "one\ntwo\nlanded_a\nlanded_b\nthree\nlanded_c\n";
const REMOVED: &str = "one\ntwo\nthree\nlanded_c\n";

/// Base adds three lines, the branch merges; base removes two of them, the branch merges; base
/// restores those. `resolution` is what the branch's merge of the first commit leaves of
/// `f.txt` (None: it keeps the base's file).
fn scenario(resolution: Option<&str>) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let p = std::fs::canonicalize(d.path()).unwrap();
    git(&p, &["init", "-q", "-b", "main"]);
    commit(&p, "f.txt", START);
    git(&p, &["checkout", "-q", "-b", "task"]);
    commit(&p, "own.txt", "mine\n");
    git(&p, &["checkout", "-q", "main"]);
    commit(&p, "f.txt", WITH);
    git(&p, &["checkout", "-q", "task"]);
    git(&p, &["merge", "-q", "--no-ff", "--no-commit", "main"]);
    if let Some(r) = resolution {
        std::fs::write(p.join("f.txt"), r).unwrap();
        git(&p, &["add", "-A"]);
    }
    git(&p, &["commit", "-q", "-m", "merge the base"]);
    git(&p, &["checkout", "-q", "main"]);
    commit(&p, "f.txt", REMOVED);
    git(&p, &["checkout", "-q", "task"]);
    git(
        &p,
        &["merge", "-q", "--no-ff", "-m", "merge the removal", "main"],
    );
    git(&p, &["checkout", "-q", "main"]);
    commit(&p, "f.txt", WITH);
    dropped_in_branch(&p, "main", "task", &[])
        .unwrap()
        .into_iter()
        .map(|x| x.line)
        .collect()
}

#[test]
fn lines_the_base_removed_and_restored_after_the_last_merge_are_not_dropped() {
    assert!(scenario(None).is_empty());
}

#[test]
fn a_line_the_branchs_own_resolution_dropped_is_still_reported() {
    // The resolution drops landed_c, which the base still has at the last merge.
    let got = scenario(Some("one\ntwo\nlanded_a\nlanded_b\nthree\n"));
    assert_eq!(got, vec!["landed_c".to_string()], "{got:?}");
}
