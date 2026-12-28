// SPDX-License-Identifier: GPL-3.0-or-later

//! A new project's first milestone has landed (task 2707): one `project_ready:<project>:1` alert
//! carries the How to try it text of STARTUP.md, a restart does not raise it again, the routing
//! sends it to the monitor and speech by default, and acknowledging it removes it.

use crate::newproject::wait_idle;
use crate::newproject_plan::{design_and_create, file_plan, get, plan_args, plan_session, world};
use mason_core::notify::{Channel, Routing};
use mason_core::{EventKind, TaskId};
use mason_daemon::{attention, notify, Daemon};
use serde_json::json;

fn ready(d: &Daemon) -> Vec<mason_store::AlertRow> {
    d.store
        .alerts(false)
        .unwrap()
        .into_iter()
        .filter(|a| a.kind == "project_ready")
        .collect()
}

fn spoken(d: &Daemon) -> usize {
    d.store
        .announcements(100)
        .unwrap()
        .iter()
        .filter(|a| a.kind == "project_ready")
        .count()
}

fn land(d: &std::sync::Arc<Daemon>, id: u64) {
    d.emit(EventKind::ClosedNoChange {
        task: TaskId(id),
        reason: "done".into(),
    })
    .unwrap();
}

#[test]
fn the_first_milestone_raises_one_alert_once_and_a_restart_does_not_raise_it_again() {
    let t = world(vec![json!([file_plan(plan_args()), {"say": "Filed."}])]);
    // Nothing runs by itself: the tasks are landed by hand. Paused before any task is filed, or
    // one can be claimed and failed by the throwaway agent before it is landed.
    attention::pause(&t.d, "", "claims", "test", 3600).unwrap();
    let design = design_and_create(&t);
    wait_idle(&t.d, plan_session(&t, design), 1);
    let v = get(&t, &format!("/newproject/{design}"));
    let ids: Vec<u64> = v["plan"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_u64().unwrap())
        .collect();

    // One of two Milestone 1 tasks landed: nothing yet.
    land(&t.d, ids[0]);
    attention::sync_alerts(&t.d);
    assert!(ready(&t.d).is_empty());

    land(&t.d, ids[1]);
    attention::sync_alerts(&t.d);
    attention::sync_alerts(&t.d);
    let rows = ready(&t.d);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].key, "project_ready:notes:1");
    assert!(rows[0].text.contains("notes add hi"), "{}", rows[0].text);
    assert!(
        rows[0]
            .text
            .contains("Milestone 1 is done and ready for you to test"),
        "{}",
        rows[0].text
    );
    let since = rows[0].since;

    // Spoken once, however often the tick runs.
    notify::tick(&t.d);
    notify::tick(&t.d);
    assert_eq!(spoken(&t.d), 1);

    // The default routing: the monitor and speech.
    let channels: Vec<Channel> = Routing::defaults()
        .rules("project_ready")
        .iter()
        .map(|r| r.channel)
        .collect();
    assert!(channels.contains(&Channel::Monitor) && channels.contains(&Channel::Speech));

    // A restart on the same data directory raises nothing new.
    let crate::newproject::T { s, d, root, .. } = t;
    drop(d);
    let roots = vec![root.path().to_path_buf()];
    let d = s.start_with(|c| c.onboarding.roots = roots);
    attention::sync_alerts(&d);
    notify::tick(&d);
    let rows = ready(&d);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].since, since);
    assert_eq!(spoken(&d), 1);

    // Acknowledged, it is gone and does not come back.
    assert!(notify::ack(&d, "project_ready:notes:1").unwrap());
    attention::sync_alerts(&d);
    assert!(d
        .store
        .alerts(true)
        .unwrap()
        .iter()
        .all(|a| a.kind != "project_ready"));
}
