// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason check [--explain] [--base REF] [--paths P...] [--suite S...] [--dir D] [--json]`
//! (#2203): the suites MASON's test step would select for this worktree's diff, explained, or run
//! where the test step would run them. The daemon selects (`mason_daemon::checkcmd`); this file
//! asks it, prints, and polls a run.

use crate::client::Daemon;
use serde_json::{json, Value};

pub const USAGE: &str =
    "mason check [--explain] [--base REF] [--paths P...] [--suite S...] [--dir D] [--json]";

/// What the command line asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opts {
    pub explain: bool,
    pub base: Option<String>,
    pub paths: Vec<String>,
    pub suites: Vec<String>,
    pub dir: Option<String>,
}

/// Read the arguments after `check`. `--paths` and `--suite` take every word up to the next
/// option, and may be given more than once.
pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0;
    let value = |i: usize, name: &str| -> Result<String, String> {
        args.get(i + 1)
            .filter(|v| !v.starts_with("--"))
            .cloned()
            .ok_or_else(|| format!("{name} needs a value"))
    };
    while i < args.len() {
        match args[i].as_str() {
            "--explain" => o.explain = true,
            "--base" => {
                o.base = Some(value(i, "--base")?);
                i += 1;
            }
            "--dir" => {
                o.dir = Some(value(i, "--dir")?);
                i += 1;
            }
            "--paths" | "--suite" | "--suites" => {
                let name = args[i].clone();
                let mut n = 0;
                while let Some(v) = args.get(i + 1).filter(|v| !v.starts_with("--")) {
                    if name == "--paths" {
                        o.paths.push(v.clone());
                    } else {
                        o.suites.push(v.clone());
                    }
                    i += 1;
                    n += 1;
                }
                if n == 0 {
                    return Err(format!("{name} needs a value"));
                }
            }
            other => return Err(format!("unknown argument {other:?}: {USAGE}")),
        }
        i += 1;
    }
    Ok(o)
}

/// The body the daemon's `/check/explain` and `/check/run` take.
pub fn body(o: &Opts, cwd: &str) -> Value {
    json!({
        "dir": o.dir.clone().unwrap_or_else(|| cwd.to_string()),
        "base": o.base,
        "paths": o.paths,
        "suites": o.suites,
    })
}

/// The `--json` answer: the selection, and for a run each suite's verdict and whether all passed.
/// One shape for both, so a caller reads `suites[].selected`/`reason` either way.
pub fn json_answer(explain: &Value, run: Option<&Value>) -> Value {
    let mut v = json!({
        "project": explain["project"],
        "worktree": explain["worktree"],
        "base": explain["base"],
        "paths_from": explain["paths_from"],
        "paths": explain["paths"],
        "suites": explain["suites"],
    });
    if let Some(r) = run {
        v["verdicts"] = r["verdicts"].clone();
        v["passed"] = json!(r["passed"].as_bool().unwrap_or(false));
    }
    v
}

/// The selection in words, one suite a line.
pub fn explain_lines(explain: &Value) -> Vec<String> {
    let mut out = vec![format!(
        "{} at {} against {} ({} changed paths{})",
        explain["project"].as_str().unwrap_or("?"),
        explain["worktree"].as_str().unwrap_or("?"),
        explain["base"].as_str().unwrap_or("?"),
        explain["paths"].as_array().map_or(0, Vec::len),
        if explain["paths_from"] == "--paths" {
            ", from --paths"
        } else {
            ""
        }
    )];
    for s in explain["suites"].as_array().into_iter().flatten() {
        let mark = if s["selected"].as_bool().unwrap_or(false) {
            "run "
        } else {
            "skip"
        };
        out.push(format!(
            "  {mark} {:<20} {}: {}",
            s["suite"].as_str().unwrap_or("?"),
            s["reason"].as_str().unwrap_or("?"),
            s["why"].as_str().unwrap_or("")
        ));
        for p in s["paths"].as_array().into_iter().flatten() {
            out.push(format!(
                "         {} (impact {})",
                p["path"].as_str().unwrap_or("?"),
                p["glob"].as_str().unwrap_or("?")
            ));
        }
        if let Some(c) = s["coverage"].as_str() {
            out.push(format!("         {c}"));
        }
        if s["tests"].is_object() {
            out.extend(mason_daemon::narrowing::explain_lines(&s["tests"]));
        }
    }
    out
}

/// Run `mason check`; the exit code. Without `--explain` it is non-zero if any selected suite is
/// red or did not run.
pub fn run(args: Vec<String>, d: &Daemon, json_out: bool) -> i32 {
    let o = match parse(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("mason: {e}");
            return 2;
        }
    };
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".into());
    let b = body(&o, &cwd);
    if o.explain {
        return match d.call("POST", "/check/explain", Some(&b)) {
            Ok(v) => {
                if json_out {
                    println!("{:#}", json_answer(&v, None));
                } else {
                    for l in explain_lines(&v) {
                        println!("{l}");
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("mason: {e}");
                1
            }
        };
    }
    let started = match d.call("POST", "/check/run", Some(&b)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mason: {e}");
            return 1;
        }
    };
    let explain = started["explain"].clone();
    let id = started["id"].as_u64().unwrap_or(0);
    // Progress goes to stderr under --json, so stdout stays one JSON document.
    let say = |l: &str| {
        if json_out {
            eprintln!("{l}");
        } else {
            println!("{l}");
        }
    };
    for l in explain_lines(&explain) {
        say(&l);
    }
    let mut since = 0u64;
    let last = loop {
        let p = match d.call(
            "POST",
            "/check/poll",
            Some(&json!({"id": id, "since": since})),
        ) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mason: {e}");
                return 1;
            }
        };
        for l in p["lines"].as_array().into_iter().flatten() {
            say(l.as_str().unwrap_or(""));
        }
        since = p["next"].as_u64().unwrap_or(since);
        if p["done"].as_bool().unwrap_or(false) {
            break p;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    };
    let passed = last["passed"].as_bool().unwrap_or(false);
    if json_out {
        println!("{:#}", json_answer(&explain, Some(&last)));
    } else {
        let verdicts = last["verdicts"].as_array().cloned().unwrap_or_default();
        let bad: Vec<String> = verdicts
            .iter()
            .filter(|v| v["verdict"] != "green")
            .map(|v| {
                let failing: Vec<&str> = v["failing"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                format!(
                    "{} ({}{})",
                    v["suite"].as_str().unwrap_or("?"),
                    v["verdict"].as_str().unwrap_or("?"),
                    if failing.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", failing.join(", "))
                    }
                )
            })
            .collect();
        if bad.is_empty() {
            println!("All {} selected suites are green.", verdicts.len());
        } else {
            println!("Not green: {}", bad.join("; "));
        }
    }
    i32::from(!passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn paths_and_suites_take_several_words() {
        let o = parse(&args(
            "--explain --paths a.rs b.rs --base origin/x --suite fmt --suite clippy",
        ))
        .unwrap();
        assert!(o.explain);
        assert_eq!(o.paths, vec!["a.rs", "b.rs"]);
        assert_eq!(o.suites, vec!["fmt", "clippy"]);
        assert_eq!(o.base.as_deref(), Some("origin/x"));
        assert!(parse(&args("--paths")).is_err());
        assert!(parse(&args("--bogus")).is_err());
    }

    /// The `--json` shape: the selection's keys, and for a run the verdicts and `passed`.
    #[test]
    fn the_json_answer_has_one_shape() {
        let explain = json!({
            "project": "p", "worktree": "/w", "base": "origin/main", "paths_from": "--paths",
            "paths": ["a.txt"],
            "suites": [{"suite": "fast", "selected": true, "reason": "path", "why": "the impact map selects it",
                        "paths": [{"path": "a.txt", "glob": "**"}], "coverage": null}],
        });
        let e = json_answer(&explain, None);
        let keys: Vec<&String> = e.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec![
                "base",
                "paths",
                "paths_from",
                "project",
                "suites",
                "worktree"
            ]
        );
        assert_eq!(e["suites"][0]["reason"], "path");
        assert_eq!(e["suites"][0]["paths"][0]["glob"], "**");
        let run = json!({"done": true, "passed": false,
            "verdicts": [{"suite": "fast", "verdict": "red", "proof": "1 failing", "failing": ["t"], "where": "on this Mac", "log": null}]});
        let r = json_answer(&explain, Some(&run));
        assert_eq!(r["passed"], false);
        assert_eq!(r["verdicts"][0]["failing"][0], "t");
        assert_eq!(r["suites"], e["suites"]);
    }

    #[test]
    fn the_explanation_names_each_suite_and_its_reason() {
        let explain = json!({
            "project": "p", "worktree": "/w", "base": "origin/main", "paths_from": "diff",
            "paths": ["a.txt"],
            "suites": [
                {"suite": "fast", "selected": true, "reason": "path", "why": "the impact map selects it",
                 "paths": [{"path": "a.txt", "glob": "**"}], "coverage": "coverage: narrowed to 1 packages (x)"},
                {"suite": "slow", "selected": false, "reason": "not-bound", "why": "its level is not bound to the test step",
                 "paths": [], "coverage": null}],
        });
        let l = explain_lines(&explain).join("\n");
        assert!(l.contains("run  fast"), "{l}");
        assert!(l.contains("a.txt (impact **)"), "{l}");
        assert!(l.contains("coverage: narrowed"), "{l}");
        assert!(l.contains("skip slow"), "{l}");
    }

    #[test]
    fn the_test_level_pick_reaches_both_the_words_and_the_json() {
        let tests = json!({
            "binaries": [
                {"id": "p/lib", "total": 3, "picked": 1, "whole": null,
                 "reasons": {"changed functions": 1},
                 "tests": [{"test": "t_one", "reasons": ["changed functions"]}]},
                {"id": "q/lib", "total": 9, "whole": "the coverage map does not cover it",
                 "whole_kind": "not in the coverage map", "tests": []}],
            "totals": {"binaries": 2, "whole": 1, "picked": 1, "reasons": {}, "whole_reasons": {}},
        });
        let explain = json!({
            "project": "p", "worktree": "/w", "base": "b", "paths_from": "diff", "paths": ["a.rs"],
            "suites": [{"suite": "cargo", "selected": true, "reason": "path", "why": "",
                        "paths": [], "coverage": "coverage: narrowed to 1 packages (p)",
                        "tests": tests}],
        });
        let l = explain_lines(&explain).join("\n");
        assert!(l.contains("t_one <- changed functions"), "{l}");
        assert!(
            l.contains("q/lib: whole, the coverage map does not cover it"),
            "{l}"
        );
        let j = json_answer(&explain, None);
        assert_eq!(
            j["suites"][0]["tests"]["binaries"][0]["tests"][0]["reasons"][0],
            "changed functions"
        );
    }
}
