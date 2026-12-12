// SPDX-License-Identifier: GPL-3.0-or-later

//! s2425, decision 2200: the landing `exit` tier runs the batch's own exit scripts (and those red
//! for a member), names them in `MASON_EXIT_ONLY`, and runs nothing for a batch with none. The
//! selection is pure over the batch's diff and the members' task directories. No timing assertions.

use mason_daemon::greenreuse::{
    check_exit_red, exit_paths_of, own_exit_scripts, save_check_exit_red,
};
use mason_daemon::suites::{landing_exit_scripts, narrow_exit_for_landing};
use mason_testing::{ParserKind, Suite};

fn suite() -> Suite {
    Suite::new(
        "exit-scripts-landing",
        "bash scripts/run-changed-exit-scripts.sh",
        ParserKind::Regex,
    )
}

fn tree(files: &[&str]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for f in files {
        let p = d.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
    }
    d
}

fn v(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

/// What the landing tier selects for a batch: the diff's own scripts plus the members' red ones.
fn selected(wt: &std::path::Path, diff: &[&str], reds: &[Vec<String>]) -> Vec<String> {
    let own = own_exit_scripts(wt, &v(diff));
    let names: Vec<String> = reds.iter().flatten().cloned().collect();
    landing_exit_scripts(&own, &exit_paths_of(wt, &names))
}

#[test]
fn a_batch_with_one_added_script_runs_only_that_script() {
    let wt = tree(&["scripts/exit/sX.sh", "scripts/exit/s1.sh", "crates/a.rs"]);
    let list = selected(wt.path(), &["scripts/exit/sX.sh", "crates/a.rs"], &[]);
    assert_eq!(list, v(&["scripts/exit/sX.sh"]));
    let (s, _) = narrow_exit_for_landing(&suite(), &list).unwrap();
    assert!(
        s.command
            .starts_with("MASON_EXIT_ONLY='scripts/exit/sX.sh' bash scripts/run-changed"),
        "{}",
        s.command
    );
}

#[test]
fn a_batch_without_exit_scripts_does_not_run_the_suite() {
    let wt = tree(&["scripts/exit/s1.sh", "crates/a.rs"]);
    let list = selected(wt.path(), &["crates/a.rs", "docs/x.md"], &[]);
    assert!(list.is_empty());
    let note = narrow_exit_for_landing(&suite(), &list).unwrap_err();
    assert!(
        note.contains("not run: no exit scripts in the batch"),
        "{note}"
    );
}

#[test]
fn an_exit_script_red_for_a_member_is_included() {
    let wt = tree(&[
        "scripts/exit/s7.sh",
        "scripts/exit/sX.sh",
        "scripts/exit/s1.sh",
    ]);
    let task = tempfile::tempdir().unwrap();
    save_check_exit_red(task.path(), &v(&["s7"]));
    let red = check_exit_red(task.path());
    let list = selected(wt.path(), &["scripts/exit/sX.sh"], &[red]);
    assert_eq!(list, v(&["scripts/exit/s7.sh", "scripts/exit/sX.sh"]));
}
