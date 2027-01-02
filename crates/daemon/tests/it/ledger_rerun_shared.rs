// SPDX-License-Identifier: GPL-3.0-or-later

//! Known-red ledger re-runs that wait on one project share one run (#3120): one lease, at most
//! two shards, every entry's test named in it, and each entry credited from the shared result.
//! Pure seams only: no clock and no runner is involved.

use mason_daemon::suites::{
    credit_entries, group_by_project, shared_units, RerunGroups, LEDGER_MAX_UNITS,
};

fn e(fix: u64, t: &str) -> (u64, String) {
    (fix, t.to_string())
}

#[test]
fn ledger_reruns_on_one_tip_share_one_run() {
    // Twenty-five waiting re-runs of one project are one group, each task once.
    let owed: Vec<(u64, String)> = (1..=25)
        .chain([3, 4])
        .map(|n| (n, "mason".to_string()))
        .collect();
    let groups = group_by_project(&owed);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].1.len(), 25);
    // Another project's re-run is not on this tip.
    let mixed = group_by_project(&[(1, "a".into()), (2, "b".into()), (3, "a".into())]);
    assert_eq!(mixed, vec![("a".into(), vec![1, 3]), ("b".into(), vec![2])]);

    // Re-runs that wait for the lease join the first one's group, which leads.
    let g = RerunGroups::new();
    assert!(g.join_or_lead(1, "mason", 10));
    assert!(!g.join_or_lead(1, "mason", 11));
    assert!(!g.join_or_lead(1, "mason", 12));
    assert!(
        g.join_or_lead(1, "star", 20),
        "another project leads its own"
    );
    assert!(
        g.join_or_lead(2, "mason", 30),
        "another daemon leads its own"
    );
    assert_eq!(g.close(1, "mason", 10), vec![10, 11, 12]);
    // Once its lease is held the group is closed: the next arrival starts another.
    assert!(g.join_or_lead(1, "mason", 13));
    assert_eq!(g.close(1, "mason", 13), vec![13]);
    assert!(g.close(1, "mason", 13).is_empty());
}

/// #5076's re-run was started twice, and the second start deleted the checkout of the first: the
/// re-run before it had closed its group on ending, so the daemon forgot that it was running.
#[test]
fn a_rerun_that_ends_leaves_the_group_of_the_next_one_open() {
    let g = RerunGroups::new();
    assert!(g.join_or_lead(1, "mason", 5075));
    assert_eq!(g.close(1, "mason", 5075), vec![5075]);
    // While 5075 runs, 5076 waits for the lease with a group of its own.
    assert!(g.join_or_lead(1, "mason", 5076));
    assert!(
        g.close(1, "mason", 5075).is_empty(),
        "the ended re-run has no late joiner"
    );
    assert!(
        !g.join_or_lead(1, "mason", 5077),
        "5076 still leads the open group"
    );
    assert_eq!(g.close(1, "mason", 5076), vec![5076, 5077]);
}

#[test]
fn each_ledger_entry_is_credited_from_the_shared_run() {
    let entries = [e(1, "t_green"), e(2, "t_red"), e(3, "t_unrun")];
    let c = credit_entries(&entries, &["t_green".to_string()], &["t_red".to_string()]);
    assert_eq!(c.lifted, vec![e(1, "t_green")]);
    assert_eq!(
        c.reopened,
        vec![e(2, "t_red")],
        "reopened under its own fix task"
    );
    assert_eq!(c.open, vec![e(3, "t_unrun")]);
}

#[test]
fn a_shared_ledger_run_asks_for_at_most_two_units() {
    assert_eq!(LEDGER_MAX_UNITS, 2);
    assert_eq!(
        shared_units(4, 4),
        2,
        "the suite's four shards are cut to two"
    );
    assert_eq!(shared_units(8, 3), 2);
    assert_eq!(shared_units(1, 4), 1);
    assert_eq!(
        shared_units(4, 1),
        1,
        "the project's debt cap still applies"
    );
    assert_eq!(shared_units(0, 0), 1, "never none");
}
