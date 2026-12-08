// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason release ...`: the release records (docs/releases.md). Each subcommand is one arm
//! of the match in [`run`]; later parts of the series add theirs beside `list` and `show`.

use crate::client::Daemon;
use crate::{die, finish, or_die, Args};
use serde_json::Value;
use std::collections::BTreeMap;

pub const COMMANDS: &str =
    "mason release list [--project P] [--train T] [--json] | show <id | project/train --last> [--json] | secrets <project> [--json] | version <project> [--train T] [--check X.Y.Z] [--json] | downloads <project> [--train T] [--by day|week|month] [--release TAG] [--all] [--json] | cleanup <project> [--train T] [--yes] [--json]";

pub fn run(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die(&format!("which release command?\n       {COMMANDS}")));
    match sub.as_str() {
        "list" => list(a, d, json_out),
        "show" => show(a, d, json_out),
        "secrets" => secrets(a, d, json_out),
        "version" => version(a, d, json_out),
        "downloads" => downloads(a, d, json_out),
        "cleanup" => cleanup(a, d, json_out),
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

/// `mason release secrets <project>`: per train, which secret names exist (names only).
fn secrets(a: &mut Args, d: &Daemon, json_out: bool) {
    let project = a.pos().unwrap_or_else(|| die("which project?"));
    finish(a);
    let r = or_die(d.call(
        "GET",
        &format!("/releases/secrets?project={}", enc(&project)),
        None,
    ));
    if json_out {
        return println!("{r:#}");
    }
    print!("{}", format_secrets(&r));
}

/// The survey as text, one block per train. Pure, so a test can read it.
pub fn format_secrets(r: &Value) -> String {
    let mut out = String::new();
    for t in r["trains"].as_array().into_iter().flatten() {
        let open = t["open"].as_u64().unwrap_or(0);
        out.push_str(&format!(
            "{}/{} ({open} open)\n",
            s(&r["project"]),
            s(&t["train"])
        ));
        for x in t["secrets"].as_array().into_iter().flatten() {
            let mark = match s(&x["status"]) {
                "present" => "present".to_string(),
                "missing" => "MISSING".to_string(),
                _ if x["ticked"].as_bool() == Some(true) => {
                    format!("ticked by the owner ({})", s(&x["detail"]))
                }
                _ => s(&x["detail"]).to_string(),
            };
            out.push_str(&format!(
                "  {} [{}]  {mark}\n",
                s(&x["name"]),
                s(&x["scope"])
            ));
        }
    }
    if out.is_empty() {
        out.push_str("no trains\n");
    }
    out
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
        print!("{}", mason_pipeline::format_version(&r));
    }
    // A refused typed version is a failed command, so a script can test it.
    if r["check"]["ok"] == Value::Bool(false) {
        std::process::exit(1);
    }
}

fn downloads(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let by = a.opt("--by");
    let release = a.opt("--release");
    let all = a.flag("--all");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release downloads <project>"));
    finish(a);
    let mut path = format!("/releases/downloads?project={}", enc(&project));
    if let Some(t) = &train {
        path.push_str(&format!("&train={}", enc(t)));
    }
    if let Some(b) = &by {
        path.push_str(&format!("&by={}", enc(b)));
    }
    if let Some(x) = &release {
        path.push_str(&format!("&release={}", enc(x)));
    }
    if all {
        path.push_str("&other=1");
    }
    let r = or_die(d.call("GET", &path, None));
    if json_out {
        return println!("{r:#}");
    }
    print!(
        "{}",
        if release.is_some() {
            format_assets(&r)
        } else if by.is_some() {
            format_buckets(&r)
        } else {
            format_downloads(&r)
        }
    );
}

/// `mason release cleanup <project> [--train T] [--yes]`: list the superseded drafts, ask, and
/// delete them. Only the owner may; nothing runs it on its own.
fn cleanup(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let yes = a.flag("--yes");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release cleanup <project>"));
    finish(a);
    let ask = |confirm: bool| {
        let mut b = serde_json::json!({"project": project, "confirm": confirm});
        if let Some(t) = &train {
            b["train"] = serde_json::json!(t);
        }
        or_die(d.call("POST", "/releases/cleanup", Some(&b)))
    };
    let listed = ask(false);
    let would: Vec<&Value> = listed["would_delete"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    if would.is_empty() {
        if json_out {
            return println!("{listed:#}");
        }
        return println!("no superseded drafts to delete");
    }
    if !json_out {
        println!("these superseded drafts would be deleted from GitHub:");
        for w in &would {
            println!(
                "  {} build {}  {}",
                w["train"].as_str().unwrap_or(""),
                n(&w["build"]),
                w["tag"].as_str().unwrap_or("")
            );
        }
    }
    if !yes {
        eprint!("delete {} draft(s)? [y/N] ", would.len());
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        if !matches!(line.trim(), "y" | "Y" | "yes") {
            return println!("nothing deleted");
        }
    }
    let r = ask(true);
    if json_out {
        return println!("{r:#}");
    }
    for x in r["deleted"].as_array().into_iter().flatten() {
        println!("deleted {}", x["tag"].as_str().unwrap_or(""));
    }
    for x in r["refused"].as_array().into_iter().flatten() {
        println!(
            "kept {}: {}",
            x["tag"].as_str().unwrap_or(""),
            x["why"].as_str().unwrap_or("")
        );
    }
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// The closing line of every downloads view.
fn tracking_line(r: &Value) -> String {
    match r["tracking_since"].as_str() {
        Some(d) => format!(
            "tracking since {d}; {} downloads before tracking\n",
            n(&r["before_tracking"])
        ),
        None => "no downloads recorded yet\n".into(),
    }
}

fn platform_line(r: &Value) -> String {
    let p = &r["platforms"];
    format!(
        "platforms: macos {}  windows {}  linux {}  other {}\n",
        n(&p["macos"]),
        n(&p["windows"]),
        n(&p["linux"]),
        n(&p["other"])
    )
}

/// The per-release table, then the platform totals and the tracking line. Pure.
pub fn format_downloads(r: &Value) -> String {
    let rows = r["releases"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return format!("no releases with downloads\n{}", tracking_line(r));
    }
    let mut o = format!(
        "{:<28} {:<10} {:>8} {:>10} {:>11}\n",
        "release", "published", "total", "last 7 d", "last 30 d"
    );
    for x in &rows {
        o.push_str(&format!(
            "{:<28} {:<10} {:>8} {:>10} {:>11}\n",
            s(&x["tag"]),
            s(&x["published"]),
            n(&x["total"]),
            n(&x["last_7d"]),
            n(&x["last_30d"])
        ));
    }
    o.push_str(&platform_line(r));
    o.push_str(&tracking_line(r));
    for note in r["notes"].as_array().into_iter().flatten() {
        o.push_str(&format!("note: {}\n", s(note)));
    }
    o
}

/// The bucket table (`--by`). Pure.
pub fn format_buckets(r: &Value) -> String {
    let rows = r["buckets"].as_array().cloned().unwrap_or_default();
    let by = s(&r["by"]);
    let mut o = format!(
        "{:<12} {:>7} {:>8} {:>7} {:>6} {:>7}\n",
        by, "macos", "windows", "linux", "other", "total"
    );
    for b in &rows {
        o.push_str(&format!(
            "{:<12} {:>7} {:>8} {:>7} {:>6} {:>7}\n",
            s(&b["start"]),
            n(&b["macos"]),
            n(&b["windows"]),
            n(&b["linux"]),
            n(&b["other"]),
            n(&b["total"])
        ));
    }
    if rows.is_empty() {
        o.push_str("no downloads since tracking began\n");
    }
    o.push_str(&tracking_line(r));
    o
}

/// One release's assets (`--release`). Pure.
pub fn format_assets(r: &Value) -> String {
    let rows = r["releases"].as_array().cloned().unwrap_or_default();
    let Some(x) = rows.first() else {
        return "no such release with downloads\n".into();
    };
    let mut o = format!(
        "{}  published {}  total {}  before tracking {}  since {}\n",
        s(&x["tag"]),
        s(&x["published"]),
        n(&x["total"]),
        n(&x["before_tracking"]),
        n(&x["since_tracking"])
    );
    for a in x["assets"].as_array().into_iter().flatten() {
        o.push_str(&format!(
            "  {:<44} {:<8} {:>7}\n",
            s(&a["name"]),
            s(&a["platform"]),
            n(&a["total"])
        ));
    }
    o.push_str(&tracking_line(r));
    o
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

    fn canned() -> Value {
        json!({"project": "star", "by": "week", "tracking_since": "2026-12-06",
            "before_tracking": 400,
            "platforms": {"macos": 289, "windows": 120, "linux": 33, "other": 0},
            "releases": [{"tag": "release/1.0.0", "published": "2026-11-01", "total": 40,
                "before_tracking": 38, "since_tracking": 2, "last_7d": 2, "last_30d": 2,
                "assets": [{"name": "star.pkg", "platform": "macos", "total": 40}]}],
            "buckets": [{"start": "2026-11-30", "macos": 2, "windows": 0, "linux": 0,
                "other": 0, "total": 2}],
            "notes": []})
    }

    #[test]
    fn downloads_read_as_a_release_table_buckets_and_assets() {
        let r = canned();
        let t = format_downloads(&r);
        assert!(
            t.contains("release/1.0.0") && t.contains("last 30 d"),
            "{t}"
        );
        assert!(
            t.contains("platforms: macos 289  windows 120  linux 33"),
            "{t}"
        );
        assert!(
            t.ends_with("tracking since 2026-12-06; 400 downloads before tracking\n"),
            "{t}"
        );
        let b = format_buckets(&r);
        assert!(b.starts_with("week"), "{b}");
        assert!(b.contains("2026-11-30"), "{b}");
        let a = format_assets(&r);
        assert!(a.contains("star.pkg") && a.contains("macos"), "{a}");
        assert!(
            format_downloads(&json!({"releases": [], "before_tracking": 0}))
                .contains("no releases")
        );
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
