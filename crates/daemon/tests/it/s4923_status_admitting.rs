// SPDX-License-Identifier: GPL-3.0-or-later

//! `/status` says whether the daemon admits tasks yet (s4923), so a script can wait for that
//! before it starts a deadline on an admission.

use crate::support::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::net::TcpListener;
use std::sync::Arc;

fn admitting(d: &Arc<Daemon>) -> Value {
    let (code, v) = crate::onboarding::call(d, "GET", "brian", "/status", json!(null));
    assert_eq!(code, 200, "{v}");
    v["admitting"].clone()
}

#[test]
fn status_says_when_the_daemon_admits() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.prefetch();
    // A remote that never answers: the first definitions pass stays in its fetch.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://127.0.0.1:{}/repo.git",
        silent.local_addr().unwrap().port()
    );
    mason_landing::git::run(&s.repo, &["remote", "set-url", "origin", &url]).unwrap();
    // Not `s.start()`, which returns only once admission is open.
    let d = Daemon::start(s.config()).expect("daemon starts");
    assert_eq!(admitting(&d), json!(false));

    // The fetch now fails, and the pass ends.
    drop(silent);
    wait_for("the daemon to admit", 90, || admitting(&d) == json!(true));
    d.shut_down();
}
