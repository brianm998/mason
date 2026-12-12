// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason narrowing replay [--since 7d] [--project P] [--json]` (#2353): what the test selector
//! would pick, today, for every task that landed in the window, and the tests it missed. The
//! daemon replays (`mason_daemon::narrowing`); this file asks, polls and prints.

use crate::client::Daemon;
use serde_json::{json, Value};

pub const USAGE: &str = "mason narrowing replay [--since 7d] [--project P] [--json]";

/// Seconds in a window like `7d`, `36h`, `90m` or a bare number of days.
pub fn parse_since(s: &str) -> Result<u64, String> {
    let (n, unit) = match s.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => s.split_at(i),
        None => (s, "d"),
    };
    let n: u64 = n
        .parse()
        .map_err(|_| format!("bad --since {s:?}: {USAGE}"))?;
    let k = match unit {
        "d" => 86_400,
        "h" => 3_600,
        "m" => 60,
        _ => return Err(format!("bad --since {s:?}: use 7d, 36h or 90m")),
    };
    Ok(n * k)
}

/// Run the subcommand; the exit code.
pub fn run(args: Vec<String>, d: &Daemon, json_out: bool) -> i32 {
    let mut since = "7d".to_string();
    let mut project: Option<String> = None;
    let mut it = args.iter();
    match it.next().map(String::as_str) {
        Some("replay") => {}
        _ => {
            eprintln!("mason: {USAGE}");
            return 2;
        }
    }
    while let Some(a) = it.next() {
        match (a.as_str(), it.clone().next()) {
            ("--since", Some(v)) => {
                since = v.clone();
                it.next();
            }
            ("--project", Some(v)) => {
                project = Some(v.clone());
                it.next();
            }
            _ => {
                eprintln!("mason: unknown argument {a:?}: {USAGE}");
                return 2;
            }
        }
    }
    let secs = match parse_since(&since) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mason: {e}");
            return 2;
        }
    };
    let started = match d.call(
        "POST",
        "/narrowing/replay",
        Some(&json!({"since_s": secs, "project": project})),
    ) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mason: {e}");
            return 1;
        }
    };
    let id = started["id"].as_u64().unwrap_or(0);
    loop {
        let p = match d.call("POST", "/narrowing/poll", Some(&json!({"id": id}))) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mason: {e}");
                return 1;
            }
        };
        if p["done"].as_bool().unwrap_or(false) {
            if let Some(e) = p["error"].as_str() {
                eprintln!("mason: {e}");
                return 1;
            }
            print_report(&p["report"], json_out);
            return 0;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn print_report(report: &Value, json_out: bool) {
    if json_out {
        println!("{report:#}");
    } else {
        for l in mason_daemon::narrowing::report_lines(report) {
            println!("{l}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_read_in_days_hours_and_minutes() {
        assert_eq!(parse_since("7d"), Ok(7 * 86_400));
        assert_eq!(parse_since("36h"), Ok(36 * 3_600));
        assert_eq!(parse_since("90m"), Ok(5_400));
        assert_eq!(parse_since("2"), Ok(2 * 86_400));
        assert!(parse_since("soon").is_err());
        assert!(parse_since("7w").is_err());
    }
}
