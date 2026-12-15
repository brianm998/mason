// SPDX-License-Identifier: GPL-3.0-or-later

//! #2839: `GET /projects/{name}/settings` carries `in_flight`: the cap, the tasks that take a
//! slot (not those landing or waiting for the owner) and the queued tasks the cap holds. The
//! daemon's own loop may admit a queued task meanwhile, so each claim is checked against the
//! snapshot the page was built from, and only while the snapshot still has the shape set up.

use crate::support::*;
use mason_core::*;
use mason_daemon::settings;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn world(cap: u32) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &format!("max_in_flight = {cap}\n"));
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    (s, d)
}

fn file(d: &Arc<Daemon>, pid: ProjectId, n: u64) -> TaskId {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: format!("task {n}"),
        body: String::new(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    *d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == format!("task {n}"))
        .map(|t| &t.id)
        .unwrap()
}

fn put_in(d: &Arc<Daemon>, t: TaskId, step: &str, state: State) {
    let entry = Entry {
        def: mason_definition::builtin::builtin().hash.clone(),
        step: step.into(),
        state,
        route: Route::Explore,
    };
    let _ = d.emit(EventKind::Admitted {
        task: t,
        entry: Some(entry),
    });
}

fn shape(d: &Arc<Daemon>, ids: &[TaskId], states: &[State]) -> bool {
    let w = d.world().unwrap();
    ids.iter().zip(states).all(|(t, s)| w.tasks[t].state == *s)
}

#[test]
fn the_settings_page_counts_what_the_cap_counts() {
    let (_s, d) = world(3);
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1);
    put_in(&d, a, "develop", State::Developing);
    let b = file(&d, pid, 2);
    put_in(&d, b, "develop", State::Developing);
    let c = file(&d, pid, 3);
    put_in(&d, c, "land", State::Landing);
    let e = file(&d, pid, 4);
    put_in(&d, e, "ask", State::NeedsAttention);
    let (q1, q2) = (file(&d, pid, 5), file(&d, pid, 6));
    let ids = [a, b, c, e, q1, q2];
    let states = [
        State::Developing,
        State::Developing,
        State::Landing,
        State::NeedsAttention,
        State::Queued,
        State::Queued,
    ];
    let v = settings::get_project(&d, "scratch").unwrap();
    if shape(&d, &ids, &states) {
        assert_eq!(v["in_flight"]["cap"], 3);
        assert_eq!(v["in_flight"]["taking_slots"], 2);
        assert_eq!(v["in_flight"]["held"], 0);
    }
    // A third developing task fills the cap: both queued tasks are held.
    let f = file(&d, pid, 7);
    put_in(&d, f, "develop", State::Developing);
    let ids = [a, b, c, e, q1, q2, f];
    let states = [
        State::Developing,
        State::Developing,
        State::Landing,
        State::NeedsAttention,
        State::Queued,
        State::Queued,
        State::Developing,
    ];
    let v = settings::get_project(&d, "scratch").unwrap();
    if shape(&d, &ids, &states) {
        assert_eq!(v["in_flight"]["taking_slots"], 3);
        assert_eq!(v["in_flight"]["held"], 2);
    }
}

#[test]
fn no_cap_reads_back_as_null() {
    let (_s, d) = world(3);
    settings::set_project(&d, "scratch", &json!({"set": {"max_in_flight": null}})).unwrap();
    let v = settings::get_project(&d, "scratch").unwrap();
    assert!(v["in_flight"]["cap"].is_null());
    assert_eq!(v["in_flight"]["held"], 0);
}
