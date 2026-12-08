// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: unix sockets and signals.

//! #2086: a recovered agent step serves its contract socket before it waits for an LLM session,
//! so a takeover does not cut the agent off from its controller. No timing is asserted: the
//! `llm:claude` limit is 0 for the restarted daemon, so no lease can ever be granted, and the
//! socket either answers or it does not.

use crate::support::*;
use serde_json::{json, Value};

fn slow_develop() -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": TASK_SCRIPT_COMMIT},
        {"sleep_ms": 60000},
        {"call": {"tool": "submit_change", "args": {"summary": "done after a wait", "head": "$HEAD"}}}
    ]]}})
}

fn running_hosts(s: &Scratch) -> usize {
    mason_step_host::registry::Registry::new(s.data_dir.join("h"))
        .scan()
        .unwrap()
        .into_iter()
        .filter(|h| h.state == mason_step_host::registry::HostState::Running)
        .count()
}

fn kill9(m: &mut Masond) {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
}

fn socket_answers(s: &Scratch) -> bool {
    std::fs::read_dir(s.data_dir.join("s"))
        .map(|rd| {
            rd.flatten().any(|e| {
                e.path().extension().is_some_and(|x| x == "sock")
                    && std::os::unix::net::UnixStream::connect(e.path()).is_ok()
            })
        })
        .unwrap_or(false)
}

/// Kill the daemon in the middle of an agent session, then bring it back with `restart_setup`
/// applied first and wait for the recovered step's socket to answer.
fn recovered_socket_answers_while_no_session_is_free(pause: bool) {
    let s = Scratch::new("test -f hello.txt", slow_develop());
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Slow develop"]);
    s.wait_task(0, "developing", 60);
    wait_for("the agent's step host", 60, || running_hosts(&s) > 0);
    kill9(&mut m);
    // No LLM session can be granted to the restarted daemon.
    std::fs::write(s.data_dir.join("limits.kv"), "llm:claude\t0\n").unwrap();
    let log = s.root.path().join("masond.log");
    let mut m2 = s.masond(&[], &[("MASON_TEST_STDERR", log.to_str().unwrap())]);
    s.wait_daemon(&mut m2);
    if pause {
        s.mason_ok(&["pause", "--mode", "all", "--for", "2h"]);
    }
    wait_for(
        "the recovered step's contract socket to answer with no session free",
        60,
        || socket_answers(&s),
    );
    // The host is still the one launched before the restart: nothing was started anew.
    assert!(running_hosts(&s) > 0);
    drop(m2);
    kill_hosts(&s.data_dir);
}

#[test]
fn a_recovered_agents_socket_answers_before_it_has_an_llm_session() {
    recovered_socket_answers_while_no_session_is_free(false);
}

#[test]
fn a_pause_does_not_keep_a_live_sessions_socket_down() {
    recovered_socket_answers_while_no_session_is_free(true);
}
