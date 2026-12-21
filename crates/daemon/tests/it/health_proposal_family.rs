// SPDX-License-Identifier: GPL-3.0-or-later

//! s3572. Only a proposal's own finding and evidence identify a duplicate.

use crate::health::{later, second_session, world};
use mason_daemon::{health, Daemon};
use serde_json::json;
use std::sync::Arc;

fn propose(d: &Arc<Daemon>, sid: u64, key: &str, title: &str, evidence: &str) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    health::apply(
        d,
        sid,
        pid,
        &json!({"summary": "checked", "proposed": [{
            "finding": key, "title": title, "body": "The watcher missed progress.", "evidence": evidence
        }]}),
        later(),
    );
    d.store
        .owner_messages(sid, 0)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect()
}

fn filed(d: &Daemon) -> Vec<mason_core::TaskId> {
    d.store
        .health_since(&["proposal"], 0)
        .unwrap()
        .into_iter()
        .map(|r| mason_core::TaskId(r.detail.parse().unwrap()))
        .collect()
}

fn seed(d: &Arc<Daemon>) -> mason_core::TaskId {
    let sid = second_session(d, "stuck:host:122");
    d.store
        .add_health("handled", "slow:disk:1", Some(sid), "also seen", 1)
        .unwrap();
    let said = propose(
        d,
        sid,
        "stuck:host:122",
        "Describe a silent step waiting on red base",
        "src/watch.rs:12 reports task #456 as silent.",
    );
    let tasks = filed(d);
    assert_eq!(tasks.len(), 1, "{said}");
    tasks[0]
}

#[test]
fn a_session_with_a_stuck_host_key_files_an_unrelated_proposal_while_another_stuck_host_proposal_is_live(
) {
    let (_s, d, _t, _g) = world(json!([]));
    let live = seed(&d);
    let sid = second_session(&d, "stuck:host:122");
    d.store
        .add_health("handled", "slow:disk:5", Some(sid), "also seen", 1)
        .unwrap();
    let said = propose(
        &d,
        sid,
        "slow:disk:5",
        "Account for disk copies during builds",
        "src/watch.rs:22 shows task #456 copying files.",
    );
    assert_eq!(filed(&d).len(), 2, "{said}");

    let sid = second_session(&d, "stuck:host:987");
    let said = propose(
        &d,
        sid,
        "stuck:host:987",
        "Release idle debt reservations",
        "src/pool.rs:12 holds units for task #4567.",
    );
    let tasks = filed(&d);
    assert_eq!(tasks.len(), 3, "{said}");
    let w = d.world().unwrap();
    let body = &w.tasks[&tasks[2]].body;
    assert!(
        body.lines().any(|l| l == format!("Related: #{}", live.0)),
        "{body}"
    );
}

#[test]
fn a_proposal_for_the_same_family_and_the_same_task_is_refused_naming_the_task() {
    let (_s, d, _t, _g) = world(json!([]));
    let live = seed(&d);
    for (key, task, cited) in [("stuck:host:987", 456, 456), ("stuck:host:122", 122, 789)] {
        let sid = second_session(&d, key);
        let said = propose(
            &d,
            sid,
            key,
            "Recover the missing heartbeat",
            &format!("src/restart.rs:88 shows #{cited} waiting."),
        );
        assert_eq!(filed(&d), [live]);
        assert!(
            said.contains("not filed")
                && said.contains(&format!("#{}", live.0))
                && said.contains("`stuck:host:122`")
                && said.contains(&format!("shared task #{task}")),
            "{said}"
        );
    }
}

#[test]
fn a_proposal_for_the_same_family_citing_the_same_file_is_refused() {
    let (_s, d, _t, _g) = world(json!([]));
    let live = seed(&d);
    let sid = second_session(&d, "stuck:host:987");
    let said = propose(
        &d,
        sid,
        "stuck:host:987",
        "Track progress across restarts",
        "See `src/watch.rs:90` for the poll after restart.",
    );
    assert_eq!(filed(&d), [live]);
    assert!(
        said.contains("not filed")
            && said.contains("`stuck:host:122`")
            && said.contains("src/watch.rs"),
        "{said}"
    );
}
