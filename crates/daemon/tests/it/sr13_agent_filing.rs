// SPDX-License-Identifier: GPL-3.0-or-later

//! SR-13: what `POST /tasks` does with a step agent's filing. No timing assertions.

use crate::principals::{call, live_run_of, served, token, Served, SELF};
use crate::support::*;
use mason_core::*;
use serde_json::{json, Value};

/// A `POST /tasks` with the run token of a live step of a task of `trust`.
fn agent_of(s: &Served, trust: TrustSource) -> (TaskId, impl Fn(Value) -> (u16, Value) + '_) {
    let from = file_task_as(&s.d, "The agent's own", "body", false, trust, false);
    let (_, run) = live_run_of(&s.d, from);
    let tok = token(s, run);
    let file = move |mut body: Value| {
        body["project"] = json!("scratch");
        let hdr = [("x-mason-run-token", tok.as_str()), ("x-mason-as", "brian")];
        call(s.port, "POST", "/tasks", &hdr, &body)
    };
    (from, file)
}

#[test]
fn a_step_agents_filing_waits_for_approval() {
    let s = served("");
    for (from, expected) in [
        (TrustSource::Owner, TrustSource::OwnerAgent),
        (TrustSource::Outside, TrustSource::Outside),
    ] {
        let (_, file) = agent_of(&s, from);
        for proposed in [json!(null), json!(false)] {
            let (code, out) =
                file(json!({"title": "Filed", "body": "do it", "proposed": proposed}));
            assert_eq!(code, 200, "{out}");
            let t = task_of(&s.d, TaskId(out["task"].as_u64().unwrap()));
            assert_eq!(t.state, State::Proposed);
            assert_eq!(t.trust, expected);
        }
    }
}

#[test]
fn a_step_agent_cannot_set_run_on_or_lower_testing() {
    let s = served(SELF);
    let (from, file) = agent_of(&s, TrustSource::Owner);
    let tasks = || s.d.world().unwrap().tasks.len();
    let before = tasks();
    for body in [
        json!({"title": "Placed", "body": "do it", "run_on": "local"}),
        json!({"title": "Placed", "body": "---\nrun_on: local\n---\ndo it"}),
    ] {
        let (code, out) = file(body);
        assert_eq!(code, 400, "{out}");
    }
    assert_eq!(tasks(), before, "a refused filing files nothing");

    let (code, out) = file(json!({"title": "Low", "body": "do it", "testing": "smoke"}));
    assert_eq!(code, 200, "{out}");
    let id = out["task"].as_u64().unwrap();
    let ov = s.d.store.task_overrides(id).unwrap();
    let testing = mason_core::testing_level::Testing::from_overrides(&ov);
    assert_eq!(testing.level.word(), "medium");
    assert!(!testing.exact);
    let filer = format!("agent of task #{}", from.0);
    assert!(
        ov.contains(&(mason_daemon::selfguard::FILED_BY.to_string(), filer)),
        "{ov:?}"
    );
    // The filing waits for the owner and still fills `[self] max_open = 1`.
    let (code, out) = file(json!({"title": "A second one", "body": "do it"}));
    assert_eq!(code, 429, "{out}");
}
