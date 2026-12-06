// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason release ...`: the release records (docs/releases.md). Each subcommand is one arm
//! of the match in [`run`]; later parts of the series add theirs beside `list` and `show`.

use crate::client::Daemon;
use crate::{die, finish, or_die, Args};
use serde_json::Value;
use std::collections::BTreeMap;

pub const COMMANDS: &str =
    "mason release list [--project P] [--train T] [--json] | show <id | project/train --last> [--json] | version <project> [--train T] [--check X.Y.Z] [--json]";

pub fn run(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die(&format!("which release command?\n       {COMMANDS}")));
    match sub.as_str() {
        "list" => list(a, d, json_out),
        "show" => show(a, d, json_out),
        "version" => version(a, d, json_out),
        other => die(&format!("no release command {other:?}\n       {COMMANDS}")),
    }
}

/// Percent-encode a value for a query string.
fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn list(a: &mut Args, d: &Daemon, json_out: bool) {
    let project = a.opt("--project");
    let train = a.opt("--train");
    finish(a);
    let mut q = vec![];
    if let Some(p) = &project {
        q.push(format!("project={}", enc(p)));
    }
    if let Some(t) = &train {
        q.push(format!("train={}", enc(t)));
    }
    let path = if q.is_empty() {
        "/releases".to_string()
    } else {
        format!("/releases?{}", q.join("&"))
    };
    let r = or_die(d.call("GET", &path, None));
    if json_out {
        return println!("{r:#}");
    }
    let rows = r["releases"].as_array().cloned().unwrap_or_default();
    print!("{}", format_list(&rows));
}

fn show(a: &mut Args, d: &Daemon, json_out: bool) {
    let last = a.flag("--last");
    let what = a
        .pos()
        .unwrap_or_else(|| die("which build? give its id, or project/train with --last"));
    finish(a);
    let path = if last {
        let (project, train) = match what.split_once('/') {
            Some((p, t)) if !p.is_empty() && !t.is_empty() => (p, Some(t)),
            _ if !what.is_empty() && !what.contains('/') => (what.as_str(), None),
            _ => die("--last wants project/train"),
        };
        match train {
            Some(t) => format!("/releases/last?project={}&train={}", enc(project), enc(t)),
            None => format!("/releases/last?project={}", enc(project)),
        }
    } else {
        let id = what.trim_start_matches('#');
        let n: u64 = id.parse().unwrap_or_else(|_| {
            die(&format!(
                "{what:?} is not a release id; use project/train --last"
            ))
        });
        format!("/releases/{n}")
    };
    let r = or_die(d.call("GET", &path, None));
    if json_out {
        return println!("{r:#}");
    }
    print!("{}", format_record(&r));
}

fn version(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let check = a.opt("--check");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release version <project>"));
    finish(a);
    let mut path = format!("/releases/version?project={}", enc(&project));
    if let Some(t) = &train {
        path.push_str(&format!("&train={}", enc(t)));
    }
    if let Some(c) = &check {
        path.push_str(&format!("&check={}", enc(c)));
    }
    let r = or_die(d.call("GET", &path, None));
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_version(&r));
    }
    // A refused typed version is a failed command, so a script can test it.
    if r["check"]["ok"] == Value::Bool(false) {
        std::process::exit(1);
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// Builds grouped by project and train, then by version (newest first), the public build of a
/// version marked. Pure, so a test can read it.
pub fn format_list(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "no releases\n".into();
    }
    let mut trains: BTreeMap<(String, String), Vec<&Value>> = BTreeMap::new();
    for r in rows {
        trains
            .entry((s(&r["project"]).to_string(), s(&r["train"]).to_string()))
            .or_default()
            .push(r);
    }
    let mut out = String::new();
    for ((project, train), builds) in trains {
        out.push_str(&format!("{project}/{train}\n"));
        let mut versions: Vec<(String, Vec<&Value>)> = vec![];
        for b in builds {
            let v = s(&b["version"]).to_string();
            match versions.iter_mut().find(|(x, _)| *x == v) {
                Some((_, list)) => list.push(b),
                None => versions.push((v, vec![b])),
            }
        }
        let newest = |l: &[&Value]| l.iter().filter_map(|b| b["build"].as_u64()).max();
        versions.sort_by_key(|(_, l)| std::cmp::Reverse(newest(l)));
        for (version, mut list) in versions {
            list.sort_by_key(|b| std::cmp::Reverse(b["build"].as_u64()));
            let public = list.iter().find(|b| s(&b["visibility"]) == "public");
            match public {
                Some(p) => out.push_str(&format!("  {version}  public: build {}\n", p["build"])),
                None => out.push_str(&format!("  {version}  not public\n")),
            }
            for b in list {
                let outcome = b["outcome"].as_str().unwrap_or("running");
                let mark = if s(&b["visibility"]) == "public" {
                    "*"
                } else {
                    " "
                };
                out.push_str(&format!(
                    "   {mark} build {:<4} #{:<4} {:<11} {:<20} {}\n",
                    b["build"],
                    b["id"],
                    s(&b["visibility"]),
                    outcome,
                    s(&b["tag"]),
                ));
            }
        }
    }
    out
}

fn entry_line(e: &Value) -> String {
    if e.is_null() {
        return "none".into();
    }
    let build = e["build"]
        .as_u64()
        .map_or(String::new(), |b| format!(" build {b}"));
    format!("{}{} ({})", s(&e["version"]), build, s(&e["tag"]))
}

/// The version answer, in words. Pure, so a test can read it.
pub fn format_version(r: &Value) -> String {
    let mut o = format!(
        "{}/{}\n  last public release: {}\n  newest build:        {}\n  default version:     {}\n  next build number:   {}\n",
        s(&r["project"]),
        s(&r["train"]),
        entry_line(&r["last_public"]),
        entry_line(&r["newest"]),
        r["default_version"].as_str().unwrap_or("(none: the train's hook gave no version)"),
        r["next_build"],
    );
    let c = &r["check"];
    if !c.is_null() {
        if c["ok"] == Value::Bool(true) {
            o.push_str(&format!(
                "  {}: ok, would be build {} tagged {}\n",
                s(&c["version"]),
                c["build"],
                s(&c["tag"])
            ));
        } else {
            o.push_str(&format!(
                "  {}: refused ({}): {}\n",
                s(&c["version"]),
                s(&c["rule"]),
                s(&c["message"])
            ));
        }
    }
    o
}

/// One build, in words.
pub fn format_record(r: &Value) -> String {
    let mut o = format!(
        "{}/{} {} (build {})  #{}\n",
        s(&r["project"]),
        s(&r["train"]),
        s(&r["version"]),
        r["build"],
        r["id"]
    );
    o.push_str(&format!(
        "  tag {}  base {}  trigger {}\n  visibility {}{}  outcome {}\n",
        s(&r["tag"]),
        s(&r["base_sha"]),
        s(&r["trigger"]),
        s(&r["visibility"]),
        match s(&r["observed"]) {
            "" => String::new(),
            x => format!(" ({x})"),
        },
        r["outcome"].as_str().unwrap_or("running"),
    ));
    o.push_str(&format!(
        "  changes: {} landed, {} incoming\n  log {}\n",
        r["landed"],
        r["incoming"],
        s(&r["log_path"])
    ));
    for st in r["steps"].as_array().into_iter().flatten() {
        let took = st["duration_ms"]
            .as_u64()
            .map_or(String::new(), |ms| format!("  {} ms", ms));
        o.push_str(&format!(
            "  step {:<13} {}{}{}\n",
            s(&st["name"]),
            s(&st["state"]),
            took,
            match s(&st["reason"]) {
                "" => String::new(),
                x => format!("  {x}"),
            }
        ));
    }
    for x in r["runs"].as_array().into_iter().flatten() {
        o.push_str(&format!(
            "  run {} {} {}\n",
            s(&x["provider"]),
            s(&x["run_id"]),
            s(&x["url"])
        ));
    }
    for x in r["artifacts"].as_array().into_iter().flatten() {
        o.push_str(&format!(
            "  artifact {} {}\n",
            s(&x["name"]),
            s(&x["location"])
        ));
    }
    for e in r["errors"].as_array().into_iter().flatten() {
        o.push_str(&format!("  error {}\n", s(e)));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: u64, build: u64, version: &str, vis: &str) -> Value {
        json!({"id": id, "project": "p", "train": "app", "build": build, "version": version,
               "tag": format!("v{version}-{build}"), "visibility": vis, "outcome": "ready"})
    }

    #[test]
    fn list_groups_by_version_and_marks_the_public_build() {
        let rows = vec![
            row(1, 1, "1.0.0", "superseded"),
            row(2, 2, "1.0.0", "public"),
            row(3, 3, "1.1.0", "draft"),
            row(4, 4, "1.1.0", "draft"),
        ];
        let out = format_list(&rows);
        let at = |needle: &str| {
            out.find(needle)
                .unwrap_or_else(|| panic!("{needle} in {out}"))
        };
        assert!(out.starts_with("p/app\n"));
        assert!(at("1.1.0  not public") < at("1.0.0  public: build 2"));
        assert!(out.contains("* build 2"), "{out}");
        assert!(!out.contains("* build 1"), "{out}");
        assert!(at("build 4") < at("build 3"));
        assert_eq!(format_list(&[]), "no releases\n");
    }

    #[test]
    fn a_version_answer_reads_in_words() {
        let r = json!({"project": "p", "train": "app", "default_version": "3.0.4", "next_build": 14,
            "last_public": {"version": "3.0.3", "build": 11, "tag": "v3.0.3-11", "public": true},
            "newest": {"version": "3.0.4", "build": 13, "tag": "v3.0.4-13", "public": false},
            "check": {"version": "3.0.3", "ok": false, "rule": "above-last-public", "message": "no"}});
        let out = format_version(&r);
        assert!(
            out.contains("last public release: 3.0.3 build 11 (v3.0.3-11)"),
            "{out}"
        );
        assert!(out.contains("newest build:        3.0.4 build 13"), "{out}");
        assert!(out.contains("default version:     3.0.4"));
        assert!(out.contains("next build number:   14"));
        assert!(out.contains("3.0.3: refused (above-last-public): no"));
        let ok = json!({"project": "p", "train": "app", "default_version": null, "next_build": 1,
            "last_public": null, "newest": null,
            "check": {"version": "0.1.0", "ok": true, "build": 1, "tag": "v0.1.0-1"}});
        let out = format_version(&ok);
        assert!(out.contains("last public release: none"), "{out}");
        assert!(out.contains("0.1.0: ok, would be build 1 tagged v0.1.0-1"));
    }

    #[test]
    fn a_record_reads_in_words() {
        let r = json!({"id": 7, "project": "p", "train": "app", "build": 2, "version": "1.0.0",
            "tag": "v1.0.0-2", "base_sha": "abc", "trigger": "owner", "visibility": "draft",
            "observed": "", "outcome": null, "landed": 1, "incoming": 0, "log_path": "/l",
            "steps": [{"name": "gate", "state": "done", "duration_ms": 40, "reason": ""}],
            "runs": [], "artifacts": [], "errors": ["boom"]});
        let out = format_record(&r);
        assert!(out.contains("p/app 1.0.0 (build 2)  #7"));
        assert!(out.contains("outcome running"));
        assert!(out.contains("step gate"));
        assert!(out.contains("error boom"));
    }
}
