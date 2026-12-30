// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider list|order|add|remove|reload|adapters` (task 1647): the Providers screen's API from
//! the command line. `provider test`, `bench`, `stats`, `pause` and `resume` live elsewhere.

use crate::client::Daemon;
use serde_json::{json, Map, Value};

pub const COMMANDS: &str = "provider list | adapters | models NAME | order A B C... | map ADAPTER TIER.LEVEL MODEL|builtin | add NAME --adapter A --billing B [--KEY V]... | remove NAME | label NAME \"TEXT\" | label NAME --clear | reload";

/// A `mason provider` subcommand the daemon answers: the one list the early check and the
/// dispatch both read. `test` and `bench` are not here; they need no daemon.
#[derive(Clone, Copy, PartialEq)]
pub enum Sub {
    List,
    Adapters,
    Models,
    Order,
    Map,
    Add,
    Remove,
    Label,
    Reload,
    Stats,
    Pause,
    Resume,
}

impl Sub {
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "list" => Self::List,
            "adapters" => Self::Adapters,
            "models" => Self::Models,
            "order" => Self::Order,
            "map" => Self::Map,
            "add" => Self::Add,
            "remove" => Self::Remove,
            "label" => Self::Label,
            "reload" => Self::Reload,
            "stats" => Self::Stats,
            "pause" => Self::Pause,
            "resume" => Self::Resume,
            _ => return None,
        })
    }
}

/// The settings `add` takes as `--key value` (underscores or hyphens), and how each is typed.
const KEYS: &[(&str, Kind)] = &[
    ("adapter", Kind::Text),
    ("billing", Kind::Text),
    ("sessions", Kind::Whole),
    ("warn_at", Kind::Number),
    ("critical_at", Kind::Number),
    ("overage", Kind::Text),
    ("monthly_budget_usd", Kind::Number),
    ("monthly_credit_usd", Kind::Number),
    ("cycle_day", Kind::Whole),
    ("purchased", Kind::Bool),
    ("model", Kind::Text),
    ("co_author", Kind::Text),
    ("endpoint", Kind::Text),
    ("server", Kind::Text),
    ("node", Kind::Text),
    ("env_file", Kind::Text),
    ("priority", Kind::Whole),
    ("tier", Kind::Text),
    ("speed_tps", Kind::Number),
    ("context", Kind::Whole),
    ("where", Kind::Text),
];

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Whole,
    Number,
    Bool,
}

fn typed(key: &str, kind: Kind, v: &str) -> Result<Value, String> {
    match kind {
        Kind::Text => Ok(json!(v)),
        Kind::Whole => v
            .parse::<i64>()
            .map(|n| json!(n))
            .map_err(|_| format!("--{key} wants a whole number, not {v:?}")),
        Kind::Number => v
            .parse::<f64>()
            .map(|n| json!(n))
            .map_err(|_| format!("--{key} wants a number, not {v:?}")),
        Kind::Bool => match v {
            "true" | "yes" => Ok(json!(true)),
            "false" | "no" => Ok(json!(false)),
            _ => Err(format!("--{key} is true or false, not {v:?}")),
        },
    }
}

/// The body of `POST /providers` from `NAME` and the `--key value` pairs left in `rest`.
pub fn add_body(rest: &mut Vec<String>) -> Result<Value, String> {
    let mut m = Map::new();
    for (key, kind) in KEYS {
        for flag in [format!("--{key}"), format!("--{}", key.replace('_', "-"))] {
            if let Some(i) = rest.iter().position(|a| *a == flag) {
                rest.remove(i);
                if i >= rest.len() {
                    return Err(format!("{flag} needs a value"));
                }
                let v = rest.remove(i);
                m.insert((*key).into(), typed(key, *kind, &v)?);
            }
        }
    }
    match rest.as_slice() {
        [n] if !n.starts_with("--") => {
            m.insert("name".into(), json!(n));
        }
        [] => return Err("which account name?".into()),
        [.., x] => return Err(format!("unexpected argument {x:?}")),
    }
    Ok(Value::Object(m))
}

fn list_text(r: &Value) -> String {
    let mut out = String::new();
    for (i, p) in r["providers"].as_array().into_iter().flatten().enumerate() {
        let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
        let avail = s("availability");
        let why = s("availabilityReason");
        out.push_str(&format!(
            "{}. {:<14} {:<9} {:<13} {}{}\n   {}\n",
            i + 1,
            s("name"),
            s("adapterName"),
            s("billing"),
            if avail.is_empty() { s("status") } else { avail },
            if why.is_empty() {
                String::new()
            } else {
                format!(" ({why})")
            },
            s("description"),
        ));
        let serving: Vec<String> = p["serving"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                // 64-bit ids are JSON strings in the protocol's mapping.
                let n = mason_pipeline::uint(&t["task"]).unwrap_or(0);
                let step = t["step"].as_str().unwrap_or("");
                let wait = if t["waiting"].as_bool().unwrap_or(false) {
                    " (waiting)"
                } else {
                    ""
                };
                format!("#{n} {step}{wait}")
            })
            .collect();
        if !serving.is_empty() {
            out.push_str(&format!("   serving: {}\n", serving.join(", ")));
        }
        let t = &p["test"];
        if let Some(state) = t["state"].as_str() {
            out.push_str(&format!("   last test: {state}\n"));
        }
    }
    out.push_str(&format!(
        "spend policy: {}\n",
        r["policy"].as_str().unwrap_or("?")
    ));
    if let Some(n) = r["credits_note"].as_str() {
        out.push_str(&format!("note: {n}\n"));
    }
    out
}

fn adapters_text(r: &Value) -> String {
    let mut out = String::new();
    for a in r["adapters"].as_array().into_iter().flatten() {
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let kinds: Vec<&str> = a["billing"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.push_str(&format!(
            "{}\n   billing: {}\n   install: {}\n   log in:  {}\n",
            s("name"),
            kinds.join(", "),
            s("install"),
            s("login"),
        ));
    }
    out
}

/// `reloaded N accounts`.
fn reload_text(r: &Value) -> String {
    let n = r["reloaded"].as_u64().unwrap_or(0);
    format!("reloaded {n} account{}", if n == 1 { "" } else { "s" })
}

/// Run one of the subcommands; `rest` is what follows `provider`. Returns the exit code.
pub fn run(d: &Daemon, mut rest: Vec<String>, json_out: bool) -> Result<i32, String> {
    let sub = rest.remove(0);
    let call = |method: &str, path: &str, body: Option<&Value>| {
        d.call(method, path, body).map_err(|e| e.to_string())
    };
    let unknown = || format!("provider {sub}?\n  {COMMANDS}");
    match Sub::parse(&sub).ok_or_else(unknown)? {
        Sub::List => {
            if let Some(x) = rest.first() {
                return Err(format!("unexpected argument {x:?}"));
            }
            let r = call("GET", "/providers", None)?;
            print!(
                "{}",
                if json_out {
                    format!("{r:#}\n")
                } else {
                    list_text(&r)
                }
            );
        }
        Sub::Adapters => {
            let r = call("GET", "/providers/adapters", None)?;
            print!(
                "{}",
                if json_out {
                    format!("{r:#}\n")
                } else {
                    adapters_text(&r)
                }
            );
        }
        Sub::Models => {
            let name = match rest.as_slice() {
                [n] => n.clone(),
                [] => return Err("which account?".into()),
                [.., x] => return Err(format!("unexpected argument {x:?}")),
            };
            let r = call("GET", &format!("/providers/{name}/models"), None)?;
            print!(
                "{}",
                if json_out {
                    format!("{r:#}\n")
                } else {
                    models_text(&r)
                }
            );
        }
        Sub::Map => {
            let [adapter, cell, model] = rest.as_slice() else {
                return Err(
                    "usage: provider map <adapter> <tier>.<level> <model|builtin> \
                            (tier: deep, light, strong; or `diagnose` for the diagnosis session)"
                        .into(),
                );
            };
            let (tier, level) = cell.split_once('.').unwrap_or((cell.as_str(), ""));
            let model = if model == "builtin" {
                ""
            } else {
                model.as_str()
            };
            let r = call(
                "POST",
                &format!("/providers/mapping/{adapter}"),
                Some(&json!({"tier": tier, "level": level, "model": model})),
            )?;
            if json_out {
                println!("{r:#}");
            } else {
                println!(
                    "{adapter} {cell}: {}",
                    if model.is_empty() { "built-in" } else { model }
                );
                if let Some(n) = r["note"].as_str().filter(|n| !n.is_empty()) {
                    println!("note: {n}");
                }
                println!("(shared by every {adapter} account; the next session launch uses it)");
            }
        }
        Sub::Order => {
            if rest.is_empty() {
                return Err("name every account, first choice first: provider order A B C".into());
            }
            let r = call("POST", "/providers/order", Some(&json!({"order": rest})))?;
            if json_out {
                println!("{r:#}");
            } else {
                println!("order: {}", rest.join(" > "));
            }
        }
        Sub::Add => {
            let body = add_body(&mut rest)?;
            let r = call("POST", "/providers", Some(&body))?;
            if json_out {
                println!("{r:#}");
            } else {
                println!("added {}", r["added"].as_str().unwrap_or("?"));
                for line in r["instructions"].as_array().into_iter().flatten() {
                    println!("  - {}", line.as_str().unwrap_or(""));
                }
            }
        }
        Sub::Remove => {
            let name = match rest.as_slice() {
                [n] => n.clone(),
                [] => return Err("which account?".into()),
                [.., x] => return Err(format!("unexpected argument {x:?}")),
            };
            let r = call("DELETE", &format!("/providers/{name}"), None)?;
            if json_out {
                println!("{r:#}");
            } else {
                println!("removed {name}");
            }
        }
        Sub::Label => {
            let (name, label) = match rest.as_slice() {
                [n, f] if f == "--clear" => (n.clone(), String::new()),
                [n, l] if !l.starts_with("--") => (n.clone(), l.clone()),
                [n] if n != "--clear" => return Err("give the label in quotes, or --clear".into()),
                [] => return Err("which account?".into()),
                _ => return Err("usage: provider label NAME \"TEXT\" | label NAME --clear".into()),
            };
            let r = call(
                "POST",
                &format!("/providers/{name}/label"),
                Some(&json!({"label": label})),
            )?;
            if json_out {
                println!("{r:#}");
            } else if label.is_empty() {
                println!("{name}: label cleared");
            } else {
                println!("{name}: label {label:?}");
            }
        }
        Sub::Reload => {
            if let Some(x) = rest.first() {
                return Err(format!("unexpected argument {x:?}"));
            }
            let r = call("POST", "/providers/reload", Some(&json!({})))?;
            if json_out {
                println!("{r:#}");
            } else {
                println!("{}", reload_text(&r));
            }
        }
        // `main` runs these three itself.
        Sub::Stats | Sub::Pause | Sub::Resume => return Err(unknown()),
    }
    Ok(0)
}

/// `provider models NAME` as text: the rows, then the adapter's models strongest first.
pub fn models_text(r: &Value) -> String {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let mut out = format!("{} ({})\n", s(r, "account"), s(r, "adapter"));
    if r["shared"].as_bool().unwrap_or(false) {
        out += &format!("  {}\n", s(r, "sharedText"));
    }
    for row in r["rows"].as_array().into_iter().flatten() {
        let label = if row["level"].as_str().unwrap_or("").is_empty() {
            s(row, "tier")
        } else {
            format!("{} {}", s(row, "tier"), s(row, "level"))
        };
        let model = match s(row, "model") {
            m if m.is_empty() => "CLI default".to_string(),
            m => m,
        };
        let effort = match s(row, "effort") {
            e if e.is_empty() => String::new(),
            e => format!(", effort {e}"),
        };
        out += &format!("  {label:<16} {model}{effort}  [{}]", s(row, "source"));
        for o in row["overrides"].as_array().into_iter().flatten() {
            let m = s(o, "model");
            let e = s(o, "effort");
            out += &format!(
                "  (project {}: {})",
                s(o, "project"),
                [m, e]
                    .iter()
                    .filter(|x| !x.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        out += "\n";
    }
    out += "models, strongest first:\n";
    for m in r["models"].as_array().into_iter().flatten() {
        out += &format!("  {}\n", s(m, "name"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_reads_typed_flags_and_the_name() {
        let mut v: Vec<String> = [
            "fake",
            "--adapter",
            "claude",
            "--billing",
            "free",
            "--sessions",
            "2",
            "--warn-at",
            "0.5",
        ]
        .map(String::from)
        .to_vec();
        let b = add_body(&mut v).unwrap();
        assert_eq!(
            b,
            json!({"name": "fake", "adapter": "claude", "billing": "free", "sessions": 2, "warn_at": 0.5})
        );
    }

    #[test]
    fn reload_reports_the_count_and_takes_no_argument() {
        assert_eq!(reload_text(&json!({"reloaded": 3})), "reloaded 3 accounts");
        assert_eq!(reload_text(&json!({"reloaded": 1})), "reloaded 1 account");
    }

    #[test]
    fn add_refuses_a_bad_number_and_a_missing_name() {
        let mut v = vec!["--sessions".to_string(), "x".into()];
        assert!(add_body(&mut v).is_err());
        let mut v = vec!["--adapter".to_string(), "claude".into()];
        assert_eq!(add_body(&mut v).unwrap_err(), "which account name?");
    }
}
