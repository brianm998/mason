// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1641: the provider proxy picks the account of a task by priority and state. The
//! accounts are two fake-claude accounts; no network, nothing timed.

use crate::support::*;
use mason_core::*;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

fn scratch(extra: &str) -> Scratch {
    let s = Scratch::new("test -f hello.txt", unique_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", extra);
    s
}

fn file(d: &std::sync::Arc<mason_daemon::daemon::Daemon>, title: &str) -> TaskId {
    file_task(d, title)
}

#[test]
fn a_full_first_account_sends_a_task_to_the_second() {
    let s = scratch("accounts = [\"a\", \"b\"]");
    let d = s.start();
    d.broker.set_limit("llm:a", 0).unwrap();
    let t = file(&d, "goes to b");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
}

#[test]
fn a_held_first_account_sends_two_tasks_to_the_second_and_a_release_brings_it_back() {
    let s = scratch("");
    let d = s.start();
    mason_daemon::holds::hold(&d, "a", "test", None, "at its limit").unwrap();
    let t1 = file(&d, "first");
    wait_state(&d, t1, State::Landed, 90);
    let t2 = file(&d, "second");
    wait_state(&d, t2, State::Landed, 90);
    assert_eq!(d.chosen_account(t1).as_deref(), Some("b"));
    assert_eq!(d.chosen_account(t2).as_deref(), Some("b"));
    mason_daemon::holds::release(&d, "a", "test").unwrap();
    let t3 = file(&d, "third");
    wait_state(&d, t3, State::Landed, 90);
    assert_eq!(d.chosen_account(t3).as_deref(), Some("a"));
}

#[test]
fn a_project_pinned_to_one_account_waits_for_it_while_another_is_free() {
    let s = scratch("account = \"a\"");
    let d = s.start();
    d.broker.set_limit("llm:a", 0).unwrap();
    let t = file(&d, "pinned");
    d.admit();
    let w = d.world().unwrap();
    assert_eq!(w.tasks[&t].state, State::Queued);
    assert_eq!(d.chosen_account(t), None);
    let rows = d.proxy_waits(&w);
    let (_, c) = rows.iter().find(|(id, _)| *id == t).unwrap();
    assert_eq!(c.account(), None);
    assert!(
        c.skipped()
            .iter()
            .any(|(a, why)| a == "b" && why.contains("pinned to a")),
        "{c:?}"
    );
    d.broker.set_limit("llm:a", 1).unwrap();
    d.admit();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("a"));
}
