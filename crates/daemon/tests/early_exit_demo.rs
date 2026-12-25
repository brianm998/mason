// SPDX-License-Identifier: GPL-3.0-or-later

//! A wait for a state the task can no longer reach fails at once with the early-exit message,
//! not "timed out after 900s" (was scripts/exit/s545.sh).

mod support;
use mason_core::{EventKind, State};
use serde_json::json;
use support::*;

#[test]
fn a_wait_for_an_unreachable_state_fails_at_once() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    let t = file_task(&d, "demo");
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_state(&d, t, State::Landed, 1)
    }))
    .expect_err("a canceled task never lands");
    let said = panic.downcast_ref::<String>().expect("a formatted panic");
    assert!(
        said.contains("reached Canceled while waiting for Landed"),
        "{said}"
    );
    assert!(!said.contains("timed out after"), "{said}");
}
