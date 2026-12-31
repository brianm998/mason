// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason ci setup [start|open] <project>`: the CI setup chat (task 4596). `start` (the default)
//! gives the open session or a new one; `open` also reopens an ended one. `--connect` applies
//! the `[ci]` the chat proposed (task 4597).

use crate::client::Daemon;
use crate::{die, finish, or_die, Args};

const COMMANDS: &str = "mason ci setup [start|open] <project> [--json]\n       \
                        mason ci setup <project> --connect";

pub fn run(a: &mut Args, d: &Daemon, json_out: bool) {
    let usage = || -> ! { die(&format!("which ci command?\n       {COMMANDS}")) };
    let connect = a.flag("--connect");
    if a.pos().as_deref() != Some("setup") {
        usage();
    }
    let first = a.pos().unwrap_or_else(|| usage());
    let (action, project) = match first.as_str() {
        "start" | "open" => {
            let project = a.pos().unwrap_or_else(|| usage());
            (first, project)
        }
        _ => ("start".to_string(), first),
    };
    if connect {
        if action != "start" {
            usage();
        }
        finish(a);
        let path = format!("/projects/{project}/ci/setup/connect");
        let r = or_die(d.call("POST", &path, None));
        if json_out {
            return println!("{r:#}");
        }
        return println!("{}", r["text"].as_str().unwrap_or("CI connected"));
    }
    finish(a);
    let r = or_die(d.call(
        "POST",
        &format!("/projects/{project}/ci/setup/{action}"),
        None,
    ));
    if json_out {
        return println!("{r:#}");
    }
    let sess = &r["session"];
    let id = sess["id"].as_u64().unwrap_or(0);
    println!(
        "CI setup session #{id} for {project} ({}){}",
        sess["state"].as_str().unwrap_or(""),
        if sess["created"].as_bool() == Some(true) {
            ": started"
        } else {
            ""
        }
    );
    println!("chat with it: mason session show {id}");
}
