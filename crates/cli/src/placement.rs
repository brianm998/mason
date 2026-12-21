// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason placement audit [--project P] [--json]` (#3460): where each suite of a project goes when
//! a node has room, and why the others stay on GitHub. The daemon decides
//! (`mason_daemon::placement_audit`); this file asks and prints. Read only.

use crate::client::Daemon;

pub const USAGE: &str = "mason placement audit [--project P] [--json]";

/// Run the subcommand; the exit code.
pub fn run(args: Vec<String>, d: &Daemon, json_out: bool) -> i32 {
    let mut project = "mason".to_string();
    let mut it = args.iter();
    if it.next().map(String::as_str) != Some("audit") {
        eprintln!("mason: {USAGE}");
        return 2;
    }
    while let Some(a) = it.next() {
        match (a.as_str(), it.next()) {
            ("--project", Some(v)) => project = v.clone(),
            _ => {
                eprintln!("mason: unknown argument {a:?}: {USAGE}");
                return 2;
            }
        }
    }
    match d.call("GET", &format!("/projects/{project}/placement-audit"), None) {
        Ok(v) => {
            if json_out {
                println!("{v:#}");
            } else {
                for l in mason_daemon::placement_audit::report_lines(&v) {
                    println!("{l}");
                }
            }
            0
        }
        Err(e) => {
            eprintln!("mason: {e}");
            1
        }
    }
}
