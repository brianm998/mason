// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1642: the spend policy. A free subscription account `a` (held) and an `api` account `b`
//! (free): under `spending` the task waits, under `speed` it lands on `b`. No network, nothing
//! timed.

use crate::support::*;
use mason_core::*;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"api\"\nsessions = 1\npriority = 2\n";

fn scratch(extra: &str) -> Scratch {
    let s = Scratch::new("test -f hello.txt", unique_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", extra);
    s
}

fn waiting_text(d: &std::sync::Arc<mason_daemon::daemon::Daemon>, t: TaskId) -> String {
    let w = d.world().unwrap();
    let rows = d.proxy_waits(&w);
    let (_, c) = rows.iter().find(|(id, _)| *id == t).expect("task waits");
    assert_eq!(c.account(), None, "{c:?}");
    mason_daemon::proxy::wait_sentence(c.skipped())
}

#[test]
fn spending_waits_and_a_runtime_switch_to_speed_lands_on_the_api_account() {
    let s = scratch("");
    let d = s.start();
    assert_eq!(d.llm_policy(), mason_daemon::proxy::Policy::Spending);
    mason_daemon::holds::hold(&d, "a", "test", None, "at its limit").unwrap();
    let t = file_task(&d, "waits for a");
    d.admit();
    assert_eq!(d.world().unwrap().tasks[&t].state, State::Queued);
    assert_eq!(d.chosen_account(t), None);
    let text = waiting_text(&d, t);
    assert!(
        text.starts_with("waiting: spending policy, next free account a"),
        "{text}"
    );
    mason_daemon::llmpolicy::set(&d, "owner", mason_daemon::proxy::Policy::Speed).unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
    let rows = d.store.interventions(0).unwrap();
    let r = rows
        .iter()
        .find(|r| r.kind == "llm_policy")
        .expect("recorded");
    assert_eq!((r.detail.as_str(), r.who.as_str()), ("speed", "owner"));
}

#[test]
fn a_project_override_beats_the_daemon_policy() {
    let s = scratch("llm_policy = \"speed\"");
    let d = s.start();
    assert_eq!(d.llm_policy(), mason_daemon::proxy::Policy::Spending);
    mason_daemon::holds::hold(&d, "a", "test", None, "at its limit").unwrap();
    let t = file_task(&d, "speed project");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
}
