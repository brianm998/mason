// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2249: an owner-action task carries readable steps and each item's status. Filed through
//! the release setup's `file_task` in a project without `[services.secrets]`: the body names
//! every item and its tick command, the task page says "cant_verify" for each until the owner
//! ticks it, and the last tick closes the task. Nothing waits for a time, only for state.

use crate::support;
use mason_core::*;
use mason_daemon::{owneraction, release_setup as rs, Daemon};
use serde_json::json;
use std::sync::Arc;
use support::*;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": [json!([{"say": "ready"}])]}}),
    );
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn session(d: &Arc<Daemon>) -> u64 {
    let id = rs::start(d, "scratch", "brian").unwrap()["session"]["id"]
        .as_u64()
        .unwrap();
    wait_for("the setup reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
    id
}

fn detail(d: &Arc<Daemon>, t: u64) -> mason_protocol::TaskDetailView {
    let w = d.world().unwrap();
    mason_daemon::views::Ctx::new(d, &w)
        .task_detail(t)
        .expect("task detail")
}

fn statuses(d: &Arc<Daemon>, t: u64) -> Vec<(String, String)> {
    detail(d, t)
        .owner_action
        .iter()
        .map(|i| (i.name.clone(), i.status.clone()))
        .collect()
}

#[test]
fn an_owner_action_task_shows_its_items_until_the_last_tick_closes_it() {
    let (_s, d) = world();
    let sid = session(&d);
    let checklist = json!([
        {"name": "SIGNING_KEY", "scope": "repo", "how": "Export the key from the keychain",
         "encode": "base64"},
        {"name": "Publish the draft", "scope": "manual", "how": "Press Publish on the draft",
         "verify": "the release page is public"}
    ]);

    // Without a summary the filing is refused, with what to send.
    let before = d.world().unwrap().tasks.len();
    let e = rs::file_task(
        &d,
        sid,
        &json!({"kind": "owner_action", "title": "Release secrets", "checklist": checklist}),
    )
    .unwrap_err();
    assert!(e.contains("summary"), "{e}");
    assert_eq!(d.world().unwrap().tasks.len(), before);

    let filed = rs::file_task(
        &d,
        sid,
        &json!({"kind": "owner_action", "title": "Release secrets",
                "summary": "The first release signs with this key; only the owner holds it.",
                "checklist": checklist}),
    )
    .unwrap();
    let t: u64 = filed
        .strip_prefix("filed owner-action task #")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{filed}"));

    // The body: the summary, every item, its tick command and the can't-verify note.
    let v = detail(&d, t);
    assert!(
        v.body.starts_with("The first release signs with this key"),
        "{}",
        v.body
    );
    for want in [
        "SIGNING_KEY".to_string(),
        "Publish the draft".to_string(),
        format!("mason task tick {t} <NAME>"),
        "no `[services.secrets]` token".to_string(),
        "Value encoding: base64".to_string(),
    ] {
        assert!(v.body.contains(&want), "{want}\n{}", v.body);
    }
    assert!(!v.body.contains("- Done:"), "{}", v.body);

    // Every item can't be verified: no token can list names here.
    assert_eq!(
        statuses(&d, t),
        vec![
            ("SIGNING_KEY".to_string(), "cant_verify".to_string()),
            ("Publish the draft".to_string(), "cant_verify".to_string()),
        ]
    );
    let first = &v.owner_action[0];
    assert_eq!(
        (first.scope.as_str(), first.encode.as_str(), first.ticked),
        ("repo", "base64", false)
    );
    assert_eq!(
        first.tick_command,
        format!("mason task tick {t} SIGNING_KEY")
    );
    assert!(!first.status_text.is_empty());
    assert_eq!(v.owner_action[1].verify, "the release page is public");

    // The re-check closes nothing; a tick marks its item, the task stays open.
    assert!(owneraction::recheck_all(&d).is_empty());
    owneraction::tick(&d, TaskId(t), "SIGNING_KEY").unwrap();
    assert_eq!(statuses(&d, t)[0].1, "ticked");
    assert_eq!(statuses(&d, t)[1].1, "cant_verify");
    assert_eq!(d.world().unwrap().tasks[&TaskId(t)].state, State::Queued);
    // The JSON view says the same.
    let w = d.world().unwrap();
    let j = owneraction::view(&d, &w, TaskId(t), &w.owner_actions[&TaskId(t)]);
    assert_eq!(j[0]["status"], "ticked", "{j}");
    assert_eq!(j[1]["status"], "cant_verify", "{j}");

    // Ticking the last item closes the task.
    owneraction::tick(&d, TaskId(t), "Publish the draft").unwrap();
    // ... after the grace (#2328), which the test's clock jumps over.
    d.set_clock_ms(d.clock_ms() + d.owner_close_grace_ms() + 1);
    owneraction::close_graced(&d);
    let task = d.world().unwrap().tasks[&TaskId(t)].clone();
    assert_eq!(task.state, State::Landed);
    assert_eq!(task.landed, Some(LandedOutcome::ClosedNoChange));
}
