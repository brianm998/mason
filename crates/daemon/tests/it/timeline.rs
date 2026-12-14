// SPDX-License-Identifier: GPL-3.0-or-later

//! The TIMELINE view: a task's states as consecutive spans (only the last open), the window and
//! the 300-task cap with `hidden`, project scoping, and the goldens in `schemas/golden/timeline/`.

use crate::support::*;
use mason_core::*;
use mason_daemon::timeline_view::{build, timeline, CAP};
use mason_daemon::views::Ctx;
use mason_protocol::TimelineView;
use serde_json::json;
use std::sync::Arc;

const H: u64 = 3_600_000;

fn mark(state: State, at: u64) -> StateMark {
    StateMark {
        state,
        at: Timestamp(at),
    }
}

#[test]
fn a_landed_task_lists_consecutive_spans_and_only_the_last_is_open() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "first".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    d.emit(EventKind::ClosedNoChange {
        task: t,
        reason: "done".into(),
    })
    .unwrap();
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);

    let v = timeline(&ctx, "scratch");
    assert_eq!(v.project, "scratch");
    assert_eq!(v.tasks.len(), 1);
    let task = &v.tasks[0];
    assert_eq!(task.id, t.0);
    assert_eq!(task.key, format!("#{}", t.0));
    assert_eq!(task.project, "scratch");
    assert!(task.spans.len() >= 2);
    assert_eq!(task.spans.first().unwrap().state, "queued");
    assert_eq!(task.spans.last().unwrap().state, "landed");
    for pair in task.spans.windows(2) {
        assert_eq!(pair[0].end_ms, pair[1].start_ms, "consecutive");
        assert_ne!(pair[0].end_ms, 0);
    }
    assert_eq!(task.spans.last().unwrap().end_ms, 0);

    // Project scoping: another project, or a selection without this one, lists nothing.
    assert!(timeline(&ctx, "elsewhere").tasks.is_empty());
    let mut other = Ctx::new(&d, &w);
    other.projects = vec!["elsewhere".into()];
    assert!(timeline(&other, "").tasks.is_empty());
    let mut same = Ctx::new(&d, &w);
    same.projects = vec!["scratch".into()];
    assert_eq!(timeline(&same, "").tasks.len(), 1);
}

fn fixed(id: u64, marks: Vec<StateMark>) -> Task {
    let mut task = template();
    task.id = TaskId(id);
    task.state_log = marks;
    task
}

fn template() -> Task {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "task".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    d.world().unwrap().tasks[&t].clone()
}

#[test]
fn the_window_leaves_out_tasks_that_did_nothing_in_it() {
    let now = 100 * H;
    let from = now - 24 * H;
    let busy = fixed(
        1,
        vec![
            mark(State::Queued, from - 5 * H),
            mark(State::Developing, from + H),
        ],
    );
    let done_long_ago = fixed(
        2,
        vec![
            mark(State::Queued, from - 20 * H),
            mark(State::Landed, from - 10 * H),
        ],
    );
    let ended_inside = fixed(
        3,
        vec![
            mark(State::Queued, from - 20 * H),
            mark(State::Landed, from + 2 * H),
        ],
    );
    let canceled_before = fixed(4, vec![mark(State::Canceled, from - H)]);
    let older = fixed(
        5,
        vec![
            mark(State::Queued, from - 30 * H),
            mark(State::Developing, from - 29 * H),
            mark(State::Testing, from - 28 * H),
        ],
    );
    let all = [busy, done_long_ago, ended_inside, canceled_before, older];
    let (tasks, hidden) = build(all.iter(), from, now);
    let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
    // Task 5 is still in Testing, so it is in the window; 2 and 4 did nothing in it.
    assert_eq!(ids, vec![1, 3, 5]);
    assert_eq!(hidden, 0);
    // Spans keep their real start.
    let t1 = tasks.iter().find(|t| t.id == 1).unwrap();
    assert_eq!(t1.spans[0].start_ms, from - 5 * H);
    assert_eq!(t1.spans[0].end_ms, from + H);
    assert_eq!(t1.spans[1].end_ms, 0);
}

#[test]
fn the_cap_keeps_the_newest_and_counts_the_rest() {
    let now = 100 * H;
    let from = now - 24 * H;
    let template = template();
    let all: Vec<Task> = (0..(CAP as u64 + 5))
        .map(|i| {
            let mut t = template.clone();
            t.id = TaskId(i + 1);
            t.state_log = vec![
                mark(State::Queued, from + i * 1000),
                mark(State::Developing, from + i * 1000 + 500),
            ];
            t
        })
        .collect();
    let (tasks, hidden) = build(all.iter(), from, now);
    assert_eq!(tasks.len(), CAP);
    assert_eq!(hidden, 5);
    // The five with the oldest last mark are the ones left out.
    assert!(tasks.iter().all(|t| t.id > 5));
    // Ordered by first start, then id.
    assert!(tasks.windows(2).all(|p| p[0].id < p[1].id));
}

#[test]
fn every_golden_decodes_as_a_timeline_view() {
    let dir = format!(
        "{}/../../schemas/golden/timeline",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        // `*.expected.json` is the clients' row packing of the golden beside it, not a view.
        if p.to_string_lossy().ends_with(".expected.json") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let v: TimelineView =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        assert!(!v.tasks.is_empty(), "{}", p.display());
        for t in &v.tasks {
            assert_eq!(t.key, format!("#{}", t.id));
            for pair in t.spans.windows(2) {
                assert_eq!(pair[0].end_ms, pair[1].start_ms, "{}", p.display());
            }
            assert_eq!(t.spans.last().unwrap().end_ms, 0, "{}", p.display());
        }
        n += 1;
    }
    assert_eq!(n, 6);
}

fn serve(d: &Arc<mason_daemon::Daemon>) {
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    remember_secret(port, d);
}

#[test]
fn task_show_prints_the_states_block_and_the_json_has_the_marks() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "states".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    d.emit(EventKind::ClosedNoChange {
        task: t,
        reason: "done".into(),
    })
    .unwrap();
    serve(&d);
    let id = t.0.to_string();
    let out = s.mason(&["task", "show", &id]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("  states:"), "{text}");
    let block: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "  states:")
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .collect();
    assert_eq!(block.len(), 2, "{text}");
    assert!(block[0].contains("queued"), "{text}");
    assert!(block[1].contains("landed"), "{text}");
    let j: serde_json::Value =
        serde_json::from_slice(&s.mason(&["task", "show", &id, "--json"]).stdout).unwrap();
    let states = j["states"].as_array().unwrap();
    assert_eq!(states[0]["state"], "queued");
    assert_eq!(states[1]["state"], "landed");
}
