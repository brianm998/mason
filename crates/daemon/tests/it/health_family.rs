// SPDX-License-Identifier: GPL-3.0-or-later

//! s2102: the health filing guard dedupes by finding family (the key without its task or
//! host number) when both proposals cite the same file (s3572).

use crate::health::{later, second_session, submit, world};
use mason_daemon::health;
use serde_json::json;

fn entry(finding: &str, title: &str) -> serde_json::Value {
    json!({"finding": finding, "title": title, "body": "Same expression, same fix.",
        "evidence": "README:1 shows the scratch repository the finding was seen in."})
}

#[test]
fn a_session_for_another_instance_of_the_same_family_needs_differs() {
    let key = "stuck:task:122";
    let first = entry(key, "Do not report a landing task as stuck");
    let (_s, d, _t, _g) = world(json!([submit(
        json!({"summary": "q", "proposed": [first]})
    )]));
    let pid = d.project_id_by_name("scratch").unwrap();
    let id = d.project(pid).unwrap().id.clone();
    let sid = health::tick(&d, later()).session.unwrap();
    crate::support::wait_for("the session to end", 60, || {
        d.store
            .owner_session(sid)
            .unwrap()
            .is_some_and(|s| s.state == "ended")
    });
    // The scripted proposal names its own finding, independent of which
    // finding triggered the tick.
    let fam = mason_core::health::family(key);
    let n = d.store.proposals_in(&id).unwrap().len();
    assert!(n > 0);
    let live = d
        .store
        .health_since(&["proposal"], 0)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
        .detail;

    let prompt = health::live_proposals_prompt(&d);
    assert!(prompt.contains(key), "{prompt}");
    assert!(prompt.contains(&format!("(family `{fam}`)")), "{prompt}");

    let twin = entry(&format!("{fam}:126"), "A waiting-to-land task is not stuck");
    let sid2 = second_session(&d, &format!("{fam}:126"));
    health::apply(
        &d,
        sid2,
        pid,
        &json!({"summary": "p", "proposed": [twin.clone()]}),
        later(),
    );
    assert_eq!(d.store.proposals_in(&id).unwrap().len(), n);
    let said: String = d
        .store
        .owner_messages(sid2, 0)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert!(
        said.contains(&format!("#{live}")) && said.contains(&format!("`{fam}`")),
        "{said}"
    );

    // With a reason it is filed, and the body carries the reason.
    let mut why = twin;
    why["differs"] = json!("this one is the host-side judgement, not the landing wait");
    health::apply(
        &d,
        sid2,
        pid,
        &json!({"summary": "p", "proposed": [why]}),
        later(),
    );
    let all = d.store.proposals_in(&id).unwrap();
    assert_eq!(all.len(), n + 1);
    let t = d
        .store
        .health_since(&["proposal"], 0)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
        .detail
        .parse::<u64>()
        .unwrap();
    let w = d.world().unwrap();
    let body = &w.tasks[&mason_core::TaskId(t)].body;
    assert!(
        body.contains(&format!("Differs from #{live}: this one is the host-side")),
        "{body}"
    );

    // Another family (not one the first session saw) is not affected.
    let sid3 = second_session(&d, "slow:disk:5");
    health::apply(
        &d,
        sid3,
        pid,
        &json!({"summary": "p", "proposed": [json!({"finding": "slow:disk:5",
            "title": "A disk that is only busy is not slow",
            "body": "A disk that is busy with one large copy is reported slow by the watcher.",
            "evidence": "README:1 shows the scratch repository the finding was seen in."})]}),
        later(),
    );
    let said3: String = d
        .store
        .owner_messages(sid3, 0)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(d.store.proposals_in(&id).unwrap().len(), n + 2, "{said3}");
}
