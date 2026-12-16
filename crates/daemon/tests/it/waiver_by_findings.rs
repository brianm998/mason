// SPDX-License-Identifier: GPL-3.0-or-later

//! #2794: an owner's weakening waiver covers the findings it listed, not the head. After a
//! waiver, findings that only moved (a base merge shifts lines) stay covered and the change is
//! accepted; a further removal is refused and is the only finding left uncovered.

use crate::support::lw::*;
use crate::support::*;
use mason_daemon::selfguard;

#[test]
fn a_waiver_survives_moved_lines_and_refuses_a_further_removal() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[("scripts/run.sh", "echo hi\n")],
    );
    let weak = concat!("echo hi\ncargo test |", "| true\n");
    let t = w.task("weaken a script", &[("scripts/run.sh", weak)]);
    wait_for("the hold", 30, || w.d.store.hold(t.0).unwrap().is_some());
    let who = w.d.cfg.owner_names[0].clone();
    selfguard::waive_weakening(&w.d, t, &who).unwrap();

    let p = w.d.project(task_of(&w.d, t).project).unwrap();
    let head = mason_landing::git::rev_parse(&p.path, &p.branch(t.0)).unwrap();
    let (found, _) = selfguard::submission_scan(&p.path, &p.base_ref(), &p.base, &head).unwrap();
    assert!(!found.is_empty());
    assert!(selfguard::waiver_covers_findings(&w.d, t, &found));
    assert!(selfguard::uncovered_findings(&w.d, t, &found).is_empty());

    // A base merge moves the lines: still covered.
    let moved: Vec<_> = found
        .iter()
        .cloned()
        .map(|mut f| {
            f.line = f.line.map(|l| l + 40);
            f
        })
        .collect();
    assert!(selfguard::waiver_covers_findings(&w.d, t, &moved));

    // One more removal: refused, and only the new finding is named.
    let mut more = found.clone();
    let mut extra = found[0].clone();
    extra.file = "scripts/other.sh".into();
    more.push(extra.clone());
    assert!(!selfguard::waiver_covers_findings(&w.d, t, &more));
    assert_eq!(selfguard::uncovered_findings(&w.d, t, &more), vec![extra]);
}
