// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason project test-groups <P>`: the table of a project's test groups and the changes to
//! them (`docs/test-groups.md`). Each change is one `set` of the project's settings route, so a
//! set of several keys is checked and written as a whole.

use crate::client::Daemon;
use serde_json::{json, Map, Value};

/// The usage of the command, part of its errors.
pub const USAGE: &str = "\
usage: mason project test-groups <P>                         the groups, their tests and time
       mason project test-groups <P> set <name> [--up-to S|none] [--steps a,b] [--on-red red|warn]
                                   (steps: develop, testing, landing, nightly)
       mason project test-groups <P> remove <name>
       mason project test-groups <P> --preset time           fast (<1s), medium (<20s), slow
a change that sets or unsets on_red also needs --yes (it weakens a guard)";

/// What the arguments after the project ask for.
#[derive(Debug, PartialEq)]
pub enum Ask {
    Show,
    /// The keys to set; `null` unsets.
    Set(Map<String, Value>),
    Remove(String),
    PresetTime,
}

fn key(name: &str, k: &str) -> String {
    format!("test_groups.{name}.{k}")
}

/// Read the arguments after the project (`--yes` already taken out).
pub fn parse(mut args: Vec<String>) -> Result<Ask, String> {
    let mut opt = |name: &str| -> Result<Option<String>, String> {
        let Some(i) = args.iter().position(|a| a == name) else {
            return Ok(None);
        };
        args.remove(i);
        if i < args.len() {
            Ok(Some(args.remove(i)))
        } else {
            Err(format!("{name} needs a value"))
        }
    };
    let up_to = opt("--up-to")?;
    let steps = opt("--steps")?;
    let on_red = opt("--on-red")?;
    let preset = opt("--preset")?;
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let options = up_to.is_some() || steps.is_some() || on_red.is_some();
    Ok(match (words.as_slice(), preset.as_deref()) {
        ([], Some("time")) if !options => Ask::PresetTime,
        ([], None) if !options => Ask::Show,
        (["remove", name], None) if !options => Ask::Remove(name.to_string()),
        (["set", name], None) if options => {
            let mut set = Map::new();
            if let Some(s) = up_to {
                let v = if s == "none" {
                    Value::Null
                } else {
                    let n: serde_json::Number = serde_json::from_str(&s).map_err(|_| {
                        format!("--up-to is a number of seconds or none, not {s:?}")
                    })?;
                    Value::Number(n)
                };
                set.insert(key(name, "up_to_s"), v);
            }
            if let Some(s) = steps {
                let list: Vec<&str> = s.split(',').map(str::trim).collect();
                set.insert(key(name, "steps"), json!(list));
            }
            if let Some(s) = on_red {
                set.insert(key(name, "on_red"), json!(s));
            }
            Ask::Set(set)
        }
        _ => return Err(USAGE.to_string()),
    })
}

/// The `test_groups.*` keys the project's file holds, from the settings answer.
fn written(settings: &Value) -> Vec<String> {
    settings["catalogue"]["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["entries"].as_array().into_iter().flatten())
        .filter(|e| !e["written"].is_null())
        .filter_map(|e| e["key"].as_str())
        .filter(|k| k.starts_with("test_groups."))
        .map(String::from)
        .collect()
}

/// The keys that make `ask` true of a project with these settings.
pub fn changes(ask: &Ask, settings: &Value) -> Result<Map<String, Value>, String> {
    Ok(match ask {
        Ask::Show => Map::new(),
        Ask::Set(set) => set.clone(),
        Ask::Remove(name) => {
            let prefix = format!("test_groups.{name}.");
            let set: Map<String, Value> = written(settings)
                .into_iter()
                .filter(|k| k.starts_with(&prefix))
                .map(|k| (k, Value::Null))
                .collect();
            if set.is_empty() {
                return Err(format!("there is no test group {name:?}"));
            }
            set
        }
        Ask::PresetTime => {
            let mut set: Map<String, Value> = written(settings)
                .into_iter()
                .map(|k| (k, Value::Null))
                .collect();
            for (name, up_to, steps) in [
                (
                    "fast",
                    Some(1),
                    &["develop", "testing", "landing", "nightly"][..],
                ),
                ("medium", Some(20), &["testing", "landing", "nightly"][..]),
                ("slow", None, &["nightly"][..]),
            ] {
                if let Some(s) = up_to {
                    set.insert(key(name, "up_to_s"), json!(s));
                }
                set.insert(key(name, "steps"), json!(steps));
            }
            set.insert(key("slow", "on_red"), json!("warn"));
            set
        }
    })
}

fn time(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1_000..=59_999 => format!("{:.1}s", ms as f64 / 1000.0),
        60_000..=3_599_999 => format!("{}m{:02}s", ms / 60_000, ms % 60_000 / 1000),
        _ => format!("{}h{:02}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    }
}

/// The table of the settings answer's `test_groups`; unmeasured tests last.
pub fn table(project: &str, test_groups: &Value) -> String {
    let Some(groups) = test_groups["groups"].as_array() else {
        return format!("{project} has no test groups (see `--preset time`)");
    };
    let mut rows = vec![[
        "GROUP".to_string(),
        "UP TO".into(),
        "STEPS".into(),
        "ON RED".into(),
        "TESTS".into(),
        "EST. TIME".into(),
    ]];
    for g in groups {
        let name = g["name"].as_str().unwrap_or("?");
        let (mut tests, mut wall) = (0, 0);
        for t in test_groups["summary"]["times"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["group"] == name)
        {
            tests += t["tests"].as_u64().unwrap_or(0);
            wall += t["wall_ms"].as_u64().unwrap_or(0);
        }
        rows.push([
            name.to_string(),
            g["up_to_s"]
                .as_f64()
                .map_or_else(|| "-".into(), |s| format!("{s}s")),
            g["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
            g["on_red"].as_str().unwrap_or("?").to_string(),
            tests.to_string(),
            time(wall),
        ]);
    }
    rows.push([
        "unmeasured".into(),
        "-".into(),
        "testing,landing,nightly".into(),
        "red".into(),
        test_groups["summary"]["unmeasured"]
            .as_u64()
            .unwrap_or(0)
            .to_string(),
        "-".into(),
    ]);
    let width: Vec<usize> = (0..6)
        .map(|i| rows.iter().map(|r| r[i].len()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            let line: Vec<String> = r
                .iter()
                .zip(&width)
                .map(|(c, w)| format!("{c:<w$}"))
                .collect();
            line.join("  ").trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The tests that run one at a time after the parallel pass, with their flaky sightings of the
/// last seven days; `None` when there is none.
pub fn alone_table(runs_alone: &Value) -> Option<String> {
    let rows = runs_alone.as_array().filter(|r| !r.is_empty())?;
    let mut out =
        "runs alone (flaky under load): sightings, nightly passes, suite, test".to_string();
    for r in rows {
        out.push_str(&format!(
            "\n  {:>3}  {:>2}/20  {}  {}",
            r["sightings"].as_u64().unwrap_or(0),
            r["passes"].as_u64().unwrap_or(0),
            r["suite"].as_str().unwrap_or("?"),
            r["test"].as_str().unwrap_or("?"),
        ));
    }
    Some(out)
}

/// The JSON answer: the test groups, with the runs-alone tests when there are any.
fn with_alone(settings: &Value) -> Value {
    let mut out = settings["test_groups"].clone();
    if settings["runs_alone"]
        .as_array()
        .is_some_and(|r| !r.is_empty())
    {
        if out.is_null() {
            out = json!({});
        }
        out["runs_alone"] = settings["runs_alone"].clone();
    }
    out
}

/// Run the command; the error is what to print.
pub fn run(
    d: &Daemon,
    project: &str,
    args: Vec<String>,
    yes: bool,
    json_out: bool,
) -> Result<(), String> {
    let ask = parse(args)?;
    let path = format!("/projects/{project}/settings");
    let call =
        |method: &str, body: Option<&Value>| d.call(method, &path, body).map_err(|e| e.to_string());
    let settings = call("GET", None)?;
    if ask != Ask::Show {
        let set = changes(&ask, &settings)?;
        let r = call("POST", Some(&json!({"set": set, "confirm": yes}))).map_err(|e| {
            if e.contains("confirm: true") {
                format!("{e}\nRun it again with --yes to apply it.")
            } else {
                e
            }
        })?;
        if json_out {
            println!("{r:#}");
            return Ok(());
        }
    }
    let now = if ask == Ask::Show {
        settings
    } else {
        call("GET", None)?
    };
    if json_out {
        println!("{:#}", with_alone(&now));
    } else {
        println!("{}", table(project, &now["test_groups"]));
        if let Some(text) = alone_table(&now["runs_alone"]) {
            println!("\n{text}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn settings(keys: &[&str]) -> Value {
        let entries: Vec<Value> = keys
            .iter()
            .map(|k| json!({"key": k, "written": 1}))
            .collect();
        json!({"catalogue": {"sections": [{"entries": entries}]}})
    }

    #[test]
    fn a_change_is_one_set_of_keys() {
        let set = parse(words("set fast --up-to 0.5 --steps develop,nightly")).unwrap();
        assert_eq!(
            json!(changes(&set, &Value::Null).unwrap()),
            json!({"test_groups.fast.up_to_s": 0.5,
                   "test_groups.fast.steps": ["develop", "nightly"]})
        );
        let have = settings(&["test_groups.a.steps", "test_groups.ab.steps"]);
        let gone = parse(words("remove a")).unwrap();
        assert_eq!(
            json!(changes(&gone, &have).unwrap()),
            json!({"test_groups.a.steps": null})
        );
        assert!(changes(&parse(words("remove b")).unwrap(), &have).is_err());
        let preset = changes(&parse(words("--preset time")).unwrap(), &have).unwrap();
        assert_eq!(preset["test_groups.a.steps"], Value::Null);
        assert_eq!(preset["test_groups.medium.up_to_s"], 20);
        assert_eq!(preset["test_groups.slow.on_red"], "warn");
        for bad in [
            "set fast",
            "set fast --up-to soon",
            "--preset size",
            "drop x",
        ] {
            assert!(parse(words(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_runs_alone_tests_are_listed_with_their_sightings() {
        let s = json!({"test_groups": null, "runs_alone": [
            {"suite": "cargo-workspace", "test": "a::b", "sightings": 4, "passes": 7}]});
        let t = alone_table(&s["runs_alone"]).unwrap();
        assert!(t.ends_with("    4   7/20  cargo-workspace  a::b"), "{t}");
        assert_eq!(with_alone(&s)["runs_alone"], s["runs_alone"]);
        assert_eq!(alone_table(&json!([])), None);
        assert_eq!(with_alone(&json!({"runs_alone": []})), Value::Null);
    }

    #[test]
    fn the_table_sums_the_suites_and_lists_unmeasured_last() {
        let t = table(
            "p",
            &json!({
                "groups": [{"name": "fast", "up_to_s": 1.0, "steps": ["develop", "nightly"],
                            "on_red": "red"}],
                "summary": {"unmeasured": 3, "times": [
                    {"group": "fast", "suite": "a", "tests": 2, "wall_ms": 700},
                    {"group": "fast", "suite": "b", "tests": 1, "wall_ms": 800}]},
            }),
        );
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 3, "{t}");
        assert!(
            lines[1].starts_with("fast") && lines[1].ends_with("3      1.5s"),
            "{t}"
        );
        assert!(lines[2].starts_with("unmeasured"), "{t}");
        assert!(lines[2].contains(" testing,landing,nightly "), "{t}");
        assert!(table("p", &Value::Null).contains("no test groups"));
    }
}
