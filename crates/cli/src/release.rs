// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason release ...`: the release records (docs/releases.md). Each subcommand is one arm
//! of the match in [`run`]; later parts of the series add theirs beside `list` and `show`.

use crate::client::Daemon;
use crate::{die, finish, or_die, Args};
use serde_json::Value;
use std::collections::BTreeMap;

pub const COMMANDS: &str =
    "mason release list [--project P] [--train T] [--json] | show <id | project/train --last> [--json] | secrets <project> [--json] | version <project> [--train T] [--check X.Y.Z] [--json] | downloads <project> [--train T] [--by day|week|month] [--release TAG] [--all] [--json] | start <project> [--train T] [--version X.Y.Z] [--allow-empty] [--ci-override REASON] [--dry-run] [--json] | tonight [<project>... (--first | --skip | --clear)] [--json] | cancel <id|tag> | retry <id|tag> [--ci-override REASON] | watch <id|tag> [--json] | clear-failed <project> [--train T] | last-attempt <project> [--train T] [--json] | plan create <project> <task>... [--train T] [--version X.Y.Z] [--start | --ask] [--ci-override REASON] | plan add <plan> <task>... | plan drop <plan> <task>... | plan show [<plan> | <project> [--train T]] [--json] | plan cancel <plan> | plan answer <plan> drop|wait|build | cleanup <project> [--train T] [--yes] [--json] | notes show <id|tag> [--ids] [--json] | notes edit <id|tag> (--text TEXT | --file PATH) | notes regenerate <id|tag> [--force] | setup start <project> | setup open <project>";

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
        "start" => start(a, d, json_out),
        "tonight" => tonight(a, d, json_out),
        "cancel" | "retry" | "watch" => act(&sub, a, d, json_out),
        "clear-failed" => clear_failed(a, d, json_out),
        "last-attempt" => last_attempt(a, d, json_out),
        "plan" => plan(a, d, json_out),
        "notes" => notes(a, d, json_out),
        "setup" => setup(a, d, json_out),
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

/// The body of `POST /releases/start`. Pure.
pub fn start_request(
    project: &str,
    train: Option<&str>,
    version: Option<&str>,
    allow_empty: bool,
    dry_run: bool,
    ci_override: Option<&str>,
) -> Value {
    serde_json::json!({
        "project": project, "train": train, "version": version,
        "allow_empty": allow_empty, "dry_run": dry_run, "ci_override": ci_override,
    })
}

/// The body of `POST /releases/night/request`, from the flags given. Pure.
pub fn tonight_request(
    projects: &[String],
    first: bool,
    skip: bool,
    clear: bool,
) -> Result<Value, String> {
    let request = match (first, skip, clear) {
        (true, false, false) => "first",
        (false, true, false) => "skip",
        (false, false, true) => "clear",
        _ => return Err("give one of --first, --skip or --clear".into()),
    };
    if projects.is_empty() {
        return Err("which project? mason release tonight <project>... --first".into());
    }
    Ok(serde_json::json!({"request": request, "projects": projects}))
}

fn tonight(a: &mut Args, d: &Daemon, json_out: bool) {
    let first = a.flag("--first");
    let skip = a.flag("--skip");
    let clear = a.flag("--clear");
    let projects: Vec<String> = std::iter::from_fn(|| a.pos()).collect();
    finish(a);
    if projects.is_empty() && !first && !skip && !clear {
        let r = or_die(d.call("GET", "/releases/night", None));
        if json_out {
            return println!("{r:#}");
        }
        return print!("{}", format_night(&r));
    }
    let body = tonight_request(&projects, first, skip, clear).unwrap_or_else(|e| die(&e));
    let r = or_die(d.call("POST", "/releases/night/request", Some(&body)));
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_tonight(&r));
    }
}

/// What now stands for the night, and what to know about it. Pure.
pub fn format_tonight(r: &Value) -> String {
    let names = |v: &Value| {
        let v: Vec<&str> = v.as_array().into_iter().flatten().map(s).collect();
        if v.is_empty() {
            "none".to_string()
        } else {
            v.join(", ")
        }
    };
    let mut o = format!(
        "the night of the window that opens at {}\n  first: {}\n  skip:  {}\n",
        s(&r["opens"]),
        names(&r["first"]),
        names(&r["skip"])
    );
    for note in r["notes"].as_array().into_iter().flatten() {
        o.push_str(&format!("{}\n", s(note)));
    }
    o
}

/// Tonight's order as a table, then last night's outcomes (`GET /releases/night`). Pure.
pub fn format_night(r: &Value) -> String {
    if s(&r["mode"]) == "off" {
        return "the nightly release scheduler is off (`[release_window] mode` in daemon.toml)\n"
            .into();
    }
    let mut o = format!("{}\n", s(&r["heading"]));
    if !s(&r["note"]).is_empty() {
        o.push_str(&format!("{}\n", s(&r["note"])));
    }
    let mut rows = vec![[
        "#", "NAME", "TICKETS", "READY", "STATE", "START", "REQUEST", "REASON",
    ]
    .map(String::from)];
    for row in r["rows"].as_array().into_iter().flatten() {
        // The proto3 JSON mapping writes 64-bit numbers as strings and leaves zeros out.
        let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
        rows.push([
            number(&row["position"]).unwrap_or(0).to_string(),
            s(&row["name"]).into(),
            number(&row["tickets"]).unwrap_or(0).to_string(),
            number(&row["daysSinceReady"]).map_or_else(|| "never".into(), |n| format!("{n}d ago")),
            s(&row["state"]).into(),
            s(&row["start"]).into(),
            s(&row["request"]).into(),
            s(&row["reason"]).into(),
        ]);
    }
    if rows.len() == 1 {
        o.push_str("nothing to build\n");
    } else {
        let mut widths = [0; 8];
        for row in &rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                *w = (*w).max(cell.chars().count());
            }
        }
        for row in &rows {
            let line: Vec<String> = row
                .iter()
                .zip(widths)
                .map(|(cell, w)| format!("{cell:<w$}"))
                .collect();
            o.push_str(&format!("{}\n", line.join("  ").trim_end()));
        }
    }
    let last: Vec<&str> = r["lastNight"]
        .as_array()
        .into_iter()
        .flatten()
        .map(s)
        .collect();
    if !last.is_empty() {
        o.push_str("\nlast night:\n");
        for line in last {
            o.push_str(&format!("  {line}\n"));
        }
    }
    o
}

fn start(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let version = a.opt("--version");
    let ci = a.opt("--ci-override");
    let allow_empty = a.flag("--allow-empty");
    let dry_run = a.flag("--dry-run");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release start <project>"));
    finish(a);
    let body = start_request(
        &project,
        train.as_deref(),
        version.as_deref(),
        allow_empty,
        dry_run,
        ci.as_deref(),
    );
    let r = or_die(d.call("POST", "/releases/start", Some(&body)));
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_start(&r));
    }
    if r["ok"] == Value::Bool(false) {
        std::process::exit(1);
    }
}

/// The answer to a start, or to a dry run. Pure.
pub fn format_start(r: &Value) -> String {
    if r["dry_run"] == Value::Bool(true) {
        let mut o = format!(
            "dry run: {} {} (build {})  tag {}\n",
            s(&r["train"]),
            s(&r["version"]),
            n(&r["build"]),
            s(&r["tag"])
        );
        for g in r["gates"].as_array().into_iter().flatten() {
            if g["ok"] == Value::Bool(true) {
                o.push_str(&format!("  ok       {}\n", s(&g["gate"])));
            } else {
                o.push_str(&format!(
                    "  REFUSED  {}: {}\n",
                    s(&g["gate"]),
                    s(&g["reason"])
                ));
            }
        }
        for c in r["ci_runs"].as_array().into_iter().flatten() {
            o.push_str(&format!("  CI run judged: {}\n", s(c)));
        }
        for w in r["would_run"].as_array().into_iter().flatten() {
            o.push_str(&format!("  would run: {}\n", s(w)));
        }
        for m in r["missing"].as_array().into_iter().flatten() {
            o.push_str(&format!("  missing: {}\n", s(m)));
        }
        if let Some(run) = r["run"].as_str() {
            o.push_str(&format!("  dry-run build: {run}\n"));
        }
        o.push_str(&format!("{}\n", s(&r["note"])));
        return o;
    }
    format!(
        "started {} {} (build {})  tag {}\n{}\n",
        s(&r["train"]),
        s(&r["version"]),
        n(&r["build"]),
        s(&r["tag"]),
        s(&r["note"])
    )
}

fn act(what: &str, a: &mut Args, d: &Daemon, json_out: bool) {
    let id = a
        .pos()
        .unwrap_or_else(|| die(&format!("which build? mason release {what} <id | tag>")));
    let ci = if what == "retry" {
        a.opt("--ci-override")
    } else {
        None
    };
    finish(a);
    let body = ci.map(|c| serde_json::json!({ "ci_override": c }));
    let r = or_die(d.call(
        "POST",
        &format!("/releases/{}/{what}", enc(&id)),
        body.as_ref(),
    ));
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_act(what, &r));
    }
}

/// The answer to a cancel, a retry or a watch. Pure.
pub fn format_act(what: &str, r: &Value) -> String {
    match what {
        "cancel" => format!("build {}: {}\n", n(&r["build"]), s(&r["state"])),
        "retry" => format!(
            "retry ({}): {} (build {})  tag {}\n{}\n",
            s(&r["mode"]),
            s(&r["version"]),
            n(&r["build"]),
            s(&r["tag"]),
            s(&r["note"])
        ),
        _ => {
            let rec = format_record(&r["record"]);
            if r["driving"] == Value::Bool(true) {
                format!("{rec}now following the build\n")
            } else {
                rec
            }
        }
    }
}

/// `mason release notes show | edit | regenerate` (task 1697). Edit and regenerate are owner-only
/// on the daemon; a regenerate never overwrites an edited body unless `--force`.
fn notes(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die("mason release notes show | edit | regenerate <id | tag>"));
    match sub.as_str() {
        "show" => {
            let ids = a.flag("--ids");
            let id = a
                .pos()
                .unwrap_or_else(|| die("which build? mason release notes show <id>"));
            finish(a);
            let n: u64 = id.trim_start_matches('#').parse().unwrap_or_else(|_| {
                die(&format!(
                    "{id:?} is not a release id; see `mason release list`"
                ))
            });
            let r = or_die(d.call("GET", &format!("/releases/{n}"), None));
            if json_out {
                return println!("{r:#}");
            }
            print!("{}", format_notes(&r, ids));
        }
        "edit" => {
            let text = a.opt("--text");
            let file = a.opt("--file");
            let id = a.pos().unwrap_or_else(|| {
                die("which build? mason release notes edit <id|tag> --text TEXT")
            });
            finish(a);
            let text = match (text, file) {
                (Some(t), None) => t,
                (None, Some(f)) => std::fs::read_to_string(&f)
                    .unwrap_or_else(|e| die(&format!("cannot read {f}: {e}"))),
                _ => die("give the new notes with --text TEXT or --file PATH"),
            };
            let body = serde_json::json!({"text": text});
            let r = or_die(d.call(
                "POST",
                &format!("/releases/{}/notes-edit", enc(&id)),
                Some(&body),
            ));
            if json_out {
                println!("{r:#}");
            } else {
                print!("{}", format_notes_act(&r));
            }
        }
        "regenerate" => {
            let force = a.flag("--force");
            let id = a
                .pos()
                .unwrap_or_else(|| die("which build? mason release notes regenerate <id|tag>"));
            finish(a);
            let body = serde_json::json!({"force": force});
            let r = or_die(d.call(
                "POST",
                &format!("/releases/{}/notes-regenerate", enc(&id)),
                Some(&body),
            ));
            if json_out {
                println!("{r:#}");
            } else {
                print!("{}", format_notes_act(&r));
            }
        }
        other => die(&format!(
            "no notes command {other:?}: show | edit | regenerate"
        )),
    }
}

/// The notes of a record: the body, then (with `ids`) each line's ids, the monitor-only list and
/// the stale flag. Pure.
pub fn format_notes(r: &Value, ids: bool) -> String {
    let mut o = format!(
        "{}/{} build {}: notes from {}{}\n",
        s(&r["project"]),
        s(&r["train"]),
        r["build"],
        match s(&r["notes_source"]) {
            "" => "nothing yet",
            x => x,
        },
        if r["notes_edited"] == Value::Bool(true) {
            " (edited by the owner)"
        } else {
            ""
        }
    );
    if let Some(b) = r["stale_for"].as_u64() {
        o.push_str(&format!("  may repeat what build {b} shipped\n"));
    }
    o.push_str(s(&r["notes"]));
    o.push('\n');
    if ids {
        for l in r["notes_lines"].as_array().into_iter().flatten() {
            let ids: Vec<&str> = l["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            o.push_str(&format!(
                "  [{}] {}  ({})\n",
                s(&l["section"]),
                s(&l["text"]),
                ids.join(", ")
            ));
        }
        let since: Vec<&str> = r["since_build"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !since.is_empty() {
            o.push_str(&format!("  new since build {}:\n", n(&r["previous_build"])));
            for x in since {
                o.push_str(&format!("    {x}\n"));
            }
        }
    }
    o
}

/// The answer to an edit or a regenerate. Pure.
pub fn format_notes_act(r: &Value) -> String {
    let mut o = format!(
        "build {}: notes {} ({})\n",
        n(&r["build"]),
        s(&r["state"]),
        s(&r["source"])
    );
    if let Some(w) = r["warning"].as_str() {
        o.push_str(&format!("  {w}\n"));
    }
    o
}

/// `mason release setup start|open <project>`: the release-setup chat of a project with no
/// releases (task 1692). Both print the session; `open` also reopens an ended one.
fn setup(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die("which setup command? start or open"));
    if sub != "start" && sub != "open" {
        die(&format!("no setup command {sub:?}: start or open"));
    }
    let project = a.pos().unwrap_or_else(|| {
        die(&format!(
            "which project? mason release setup {sub} <project>"
        ))
    });
    finish(a);
    let body = serde_json::json!({"project": project});
    let r = or_die(d.call("POST", &format!("/releases/setup/{sub}"), Some(&body)));
    if json_out {
        return println!("{r:#}");
    }
    let sess = &r["session"];
    println!(
        "release setup session #{} for {project} ({}){}",
        n(&sess["id"]),
        s(&sess["state"]),
        if sess["created"].as_bool() == Some(true) {
            ": started"
        } else {
            ""
        }
    );
    println!("chat with it: mason session show {}", n(&sess["id"]));
}

fn clear_failed(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release clear-failed <project>"));
    finish(a);
    let body = serde_json::json!({"project": project, "train": train});
    let r = or_die(d.call("POST", "/releases/clear-failed", Some(&body)));
    if json_out {
        println!("{r:#}");
    } else {
        println!(
            "cleared build {} ({}): {}",
            n(&r["build"]),
            s(&r["tag"]),
            s(&r["note"])
        );
    }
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

fn last_attempt(a: &mut Args, d: &Daemon, json_out: bool) {
    let train = a.opt("--train");
    let project = a
        .pos()
        .unwrap_or_else(|| die("which project? mason release last-attempt <project>"));
    finish(a);
    let mut path = format!("/releases/last-attempt?project={}", enc(&project));
    if let Some(t) = &train {
        path.push_str(&format!("&train={}", enc(t)));
    }
    let r = or_die(d.call("GET", &path, None));
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_attempts(&r));
    }
}

/// The last refused or failed attempts. Pure.
pub fn format_attempts(r: &Value) -> String {
    let rows: Vec<Value> = match r["attempts"].as_array() {
        Some(a) => a.clone(),
        None => vec![r.clone()],
    };
    let mut o = String::new();
    for x in &rows {
        let a = &x["attempt"];
        if a.is_null() {
            o.push_str(&format!(
                "{}: no refused or failed attempt\n",
                s(&x["train"])
            ));
        } else {
            o.push_str(&format!(
                "{}: {} refused or failed: {}\n",
                s(&x["train"]),
                s(&a["kind"]),
                s(&a["reason"])
            ));
        }
    }
    if o.is_empty() {
        o.push_str("no refused or failed attempts\n");
    }
    o
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// The closing line of every downloads view.
fn tracking_line(r: &Value) -> String {
    let mut o = match r["tracking_since"].as_str() {
        Some(d) => format!(
            "tracking since {d}; {} downloads before tracking\n",
            n(&r["before_tracking"])
        ),
        None => "no downloads recorded yet\n".into(),
    };
    if n(&r["suspect"]) > 0 {
        o.push_str(&format!(
            "{} probable scan downloads not counted above\n",
            n(&r["suspect"])
        ));
    }
    o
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
    if let Some(why) = r["ci_override"].as_str().filter(|x| !x.is_empty()) {
        o.push_str(&format!("  CI override: {why}\n"));
    }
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

/// `mason release plan create|add|drop|show|cancel|answer`: the tasks a build waits for.
fn plan(a: &mut Args, d: &Daemon, json_out: bool) {
    let sub = a
        .pos()
        .unwrap_or_else(|| die("which plan command? create, add, drop, show, cancel or answer"));
    match sub.as_str() {
        "create" => {
            let train = a.opt("--train");
            let version = a.opt("--version");
            let ci = a.opt("--ci-override");
            let start = a.flag("--start");
            let ask = a.flag("--ask");
            if start && ask {
                die("--start and --ask cannot go together");
            }
            let project = a.pos().unwrap_or_else(|| {
                die("which project? mason release plan create <project> <task>...")
            });
            let tasks = task_args(a);
            finish(a);
            let body = plan_create_body(
                &project,
                train.as_deref(),
                &tasks,
                version.as_deref(),
                if start { "start" } else { "ask" },
                ci.as_deref(),
            );
            let r = or_die(d.call("POST", "/releases/plans", Some(&body)));
            print_plan(&r, json_out);
        }
        "add" | "drop" => {
            let id = plan_number(a);
            let tasks = task_args(a);
            finish(a);
            let body = serde_json::json!({"tasks": tasks});
            let r = or_die(d.call("POST", &format!("/releases/plans/{id}/{sub}"), Some(&body)));
            print_plan(&r, json_out);
        }
        "cancel" => {
            let id = plan_number(a);
            finish(a);
            let r = or_die(d.call("POST", &format!("/releases/plans/{id}/cancel"), None));
            print_plan(&r, json_out);
        }
        "answer" => {
            let id = plan_number(a);
            let answer = a.pos().unwrap_or_else(|| die("answer drop, wait or build"));
            finish(a);
            let body = serde_json::json!({"answer": answer});
            let r = or_die(d.call("POST", &format!("/releases/plans/{id}/answer"), Some(&body)));
            print_plan(&r, json_out);
        }
        "show" => {
            let train = a.opt("--train");
            let what = a.pos();
            finish(a);
            let r = match what.as_deref() {
                Some(w) if w.trim_start_matches('#').parse::<u64>().is_ok() => or_die(d.call(
                    "GET",
                    &format!("/releases/plans/{}", w.trim_start_matches('#')),
                    None,
                )),
                Some(project) => {
                    let mut q = format!("/releases/plans?project={}", enc(project));
                    if let Some(t) = &train {
                        q.push_str(&format!("&train={}", enc(t)));
                    }
                    let all = or_die(d.call("GET", &q, None));
                    if json_out {
                        return println!("{all:#}");
                    }
                    let plans = all["plans"].as_array().cloned().unwrap_or_default();
                    // The open plan, or the latest.
                    match plans
                        .iter()
                        .find(|p| p["phase"] != "closed")
                        .or(plans.first())
                    {
                        Some(p) => p.clone(),
                        None => return println!("no release plan"),
                    }
                }
                None => die("which plan? give its number, or a project"),
            };
            print_plan(&r, json_out);
        }
        other => die(&format!(
            "no plan command {other:?}: create, add, drop, show, cancel or answer"
        )),
    }
}

fn plan_number(a: &mut Args) -> u64 {
    let w = a
        .pos()
        .unwrap_or_else(|| die("which plan? give its number"));
    w.trim_start_matches('#')
        .parse()
        .unwrap_or_else(|_| die(&format!("{w:?} is not a plan number")))
}

/// The rest of the positional words, each a task number (`12` or `#12`).
fn task_args(a: &mut Args) -> Vec<u64> {
    let mut v = vec![];
    while let Some(w) = a.pos() {
        v.push(
            w.trim_start_matches('#')
                .parse()
                .unwrap_or_else(|_| die(&format!("{w:?} is not a task number"))),
        );
    }
    v
}

/// The body of `POST /releases/plans`. Pure.
pub fn plan_create_body(
    project: &str,
    train: Option<&str>,
    tasks: &[u64],
    version: Option<&str>,
    action: &str,
    ci_override: Option<&str>,
) -> Value {
    serde_json::json!({
        "project": project, "train": train, "tasks": tasks, "version": version,
        "action": action, "ci_override": ci_override,
    })
}

fn print_plan(r: &Value, json_out: bool) {
    if json_out {
        println!("{r:#}");
    } else {
        print!("{}", format_plan(r));
    }
}

/// One plan as text. Pure.
pub fn format_plan(r: &Value) -> String {
    let mut o = format!(
        "plan {}: {}/{}  {} of {} landed  [{}{}]  version {}  on landing: {}\n",
        n(&r["id"]),
        s(&r["project"]),
        s(&r["train"]),
        n(&r["progress"]["landed"]),
        n(&r["progress"]["total"]),
        s(&r["phase"]),
        if r["outcome"].as_str().is_some_and(|x| !x.is_empty()) {
            format!(" {}", s(&r["outcome"]))
        } else {
            String::new()
        },
        r["version"].as_str().unwrap_or("(worked out at the start)"),
        s(&r["action"]),
    );
    for m in r["members"].as_array().into_iter().flatten() {
        let dropped = if m["dropped"] == Value::Bool(true) {
            "  (dropped)"
        } else {
            ""
        };
        o.push_str(&format!(
            "  #{}  {}{dropped}\n",
            n(&m["task"]),
            s(&m["state"])
        ));
    }
    if let Some(b) = r["build"].as_u64() {
        o.push_str(&format!("  build {b} started\n"));
    }
    if r["card"].is_object() {
        o.push_str(&format!(
            "  QUESTION: {}\n  answer with: mason release plan answer {} {}\n",
            s(&r["card"]["question"]),
            n(&r["id"]),
            r["card"]["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(s)
                .collect::<Vec<_>>()
                .join("|")
        ));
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
    fn the_start_request_and_its_answers() {
        let b = start_request("star", Some("ios"), None, true, false, None);
        assert_eq!(b["project"], "star");
        assert_eq!(b["version"], Value::Null);
        assert_eq!(b["allow_empty"], true);
        let out = format_start(&json!({"train": "ios", "version": "3.0.4", "build": 7,
            "tag": "v3.0.4-7", "note": "runs on"}));
        assert!(
            out.starts_with("started ios 3.0.4 (build 7)  tag v3.0.4-7"),
            "{out}"
        );
        let dry = format_start(&json!({"dry_run": true, "train": "ios", "version": "3.0.4",
            "build": 7, "tag": "v3.0.4-7", "gates": [
            {"gate": "version", "ok": true, "reason": ""},
            {"gate": "gate", "ok": false, "reason": "CI not green on abc123"}],
            "would_run": ["build"], "missing": ["workflow x"], "run": null,
            "note": "plan only: this train has no safe dry run"}));
        assert!(
            dry.contains("REFUSED  gate: CI not green on abc123"),
            "{dry}"
        );
        assert!(
            dry.contains("missing: workflow x") && dry.contains("no safe dry run"),
            "{dry}"
        );
        let none = format_attempts(&json!({"train": "ios", "attempt": null}));
        assert!(none.contains("no refused or failed attempt"), "{none}");
        let some = format_attempts(&json!({"train": "ios",
            "attempt": {"kind": "start", "reason": "build in progress"}}));
        assert!(some.contains("build in progress"), "{some}");
        assert!(
            format_act("cancel", &json!({"build": 3, "state": "cancelling"}))
                .contains("build 3: cancelling")
        );
    }

    #[test]
    fn the_tonight_request_and_its_answer() {
        let p = ["star".to_string(), "mason".to_string()];
        let b = tonight_request(&p, true, false, false).unwrap();
        assert_eq!(
            b,
            json!({"request": "first", "projects": ["star", "mason"]})
        );
        let b = tonight_request(&p[..1], false, true, false).unwrap();
        assert_eq!(b["request"], "skip");
        let b = tonight_request(&p, false, false, true).unwrap();
        assert_eq!(b["request"], "clear");
        assert!(tonight_request(&p, false, false, false).is_err());
        assert!(tonight_request(&p, true, true, false).is_err());
        assert!(tonight_request(&[], true, false, false).is_err());
        let out = format_tonight(&json!({"opens": "23:00", "first": ["star", "mason"],
            "skip": [], "notes": ["mason will not build unless something lands."]}));
        assert!(out.contains("opens at 23:00"), "{out}");
        assert!(
            out.contains("first: star, mason") && out.contains("skip:  none"),
            "{out}"
        );
        assert!(out.ends_with("unless something lands.\n"), "{out}");
    }

    #[test]
    fn the_night_reads_as_a_table_then_last_night() {
        let out = format_night(&json!({"mode": "watch",
            "heading": "Tonight: the window is open until 05:00",
            "note": "The scheduler only watches: nothing is really started.",
            "rows": [
                {"position": 1, "name": "star", "tickets": "3", "daysSinceReady": 2,
                    "state": "waiting", "start": "by 04:00", "reason": "It waits."},
                {"position": 2, "name": "mason", "tickets": "1", "state": "skipped",
                    "request": "skip", "reason": "The owner asked to skip it tonight."}],
            "lastNight": ["star/app: build 4 ready"]}));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Tonight: the window is open until 05:00", "{out}");
        assert!(lines[1].contains("nothing is really started"), "{out}");
        assert!(lines[2].starts_with("#  NAME   TICKETS  READY"), "{out}");
        assert!(lines[3].starts_with("1  star   3        2d ago"), "{out}");
        assert!(lines[4].starts_with("2  mason  1        never"), "{out}");
        assert!(
            out.ends_with("last night:\n  star/app: build 4 ready\n"),
            "{out}"
        );
        let none = format_night(&json!({"mode": "on", "heading": "h"}));
        assert_eq!(none, "h\nnothing to build\n");
        assert!(format_night(&json!({"mode": "off"})).contains("is off"));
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
    fn the_downloads_table_names_the_suspect_count() {
        let mut r = canned();
        assert!(!format_downloads(&r).contains("probable scan"));
        r["suspect"] = json!(24);
        r["notes"] = json!(["2026-12-20 02:07: 24 downloads looked like a scan"]);
        let t = format_downloads(&r);
        let line = "24 probable scan downloads not counted above\n";
        let (at, note) = (t.find(line), t.find("note: "));
        assert!(at.is_some() && at < note, "{t}");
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

    #[test]
    fn a_plan_reads_as_progress_members_and_its_question() {
        let r = json!({
            "id": 3, "project": "p", "train": "app", "version": null, "action": "ask",
            "phase": "open", "outcome": "", "build": null,
            "progress": {"landed": 2, "total": 3},
            "members": [
                {"task": 4, "state": "landed", "dropped": false},
                {"task": 6, "state": "canceled", "dropped": false},
            ],
            "card": {"kind": "member", "task": 6, "question": "Drop it?",
                     "options": ["drop", "wait", "build"]},
        });
        let out = format_plan(&r);
        assert!(out.contains("2 of 3 landed"), "{out}");
        assert!(out.contains("#6  canceled"), "{out}");
        assert!(
            out.contains("mason release plan answer 3 drop|wait|build"),
            "{out}"
        );
        let b = plan_create_body("p", None, &[1, 2], None, "start", None);
        assert_eq!(b["tasks"], json!([1, 2]));
        assert_eq!(b["action"], "start");
    }
}
