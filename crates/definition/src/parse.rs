// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading `.mason/mason.toml`. Every mistake is reported, not just the first,
//! and each names the key it is about. Unknown keys are mistakes: a typo must
//! not silently turn a setting off.

use crate::model::*;
use mason_adapter_api::editcheck::EditCheck;
use std::collections::BTreeMap;
use toml_edit::{DocumentMut, Item};

const TOP_KEYS: &[&str] = &[
    "schema",
    "start",
    "explored_entry",
    "step",
    "agent",
    "resource",
    "admission",
    "suite",
    "environment",
    "binding",
    "impact",
    "signature",
    "testing",
    "watch",
    "edit_check",
    "ci",
    "agent_scripts",
];
pub const STEP_KEYS: &[&str] = &[
    "type",
    "category",
    "next",
    "on_red",
    "max_rounds",
    "agent",
    "prompt",
    "model",
    "effort",
    "budget",
    "tools",
    "read_only",
    "command",
    "build",
    "suites",
    "when",
    "uses",
    "join",
    "policy",
    "gates",
    "repeat_new",
    "submit_gate",
    "submit_gate_reds",
    "submit_gate_suites",
    "extends",
    "pty",
];

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur.push(sub.min(prev[j] + 1).min(cur[j - 1] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// "unknown key `nxt`" plus "did you mean `next`?" when one is close.
pub fn unknown_key(path: &str, key: &str, allowed: &[&str]) -> Problem {
    let close = allowed
        .iter()
        .filter(|a| distance(key, a) <= 2)
        .min_by_key(|a| distance(key, a));
    let hint = close.map_or(String::new(), |c| format!("; did you mean `{c}`?"));
    Problem::new(path, format!("unknown key `{key}`{hint}"))
}

fn valid_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn string(item: &Item, path: &str, out: &mut Vec<Problem>) -> Option<String> {
    match item.as_str() {
        Some(s) => Some(s.to_string()),
        None => {
            out.push(Problem::new(path, "must be a string"));
            None
        }
    }
}

fn strings(item: &Item, path: &str, out: &mut Vec<Problem>) -> Option<Vec<String>> {
    let Some(a) = item.as_array() else {
        out.push(Problem::new(path, "must be a list of strings"));
        return None;
    };
    let mut v = vec![];
    for (i, x) in a.iter().enumerate() {
        match x.as_str() {
            Some(s) => v.push(s.to_string()),
            None => out.push(Problem::new(format!("{path}[{i}]"), "must be a string")),
        }
    }
    Some(v)
}

/// Which step type names beyond the built-in ones a definition may use.
#[derive(Clone, Copy)]
pub enum Plugins<'a> {
    /// Exactly these (the types the project's approved-or-not extensions provide).
    Named(&'a [String]),
    /// Any name: for a definition already validated and stored (a pinned one).
    Any,
}

impl Plugins<'_> {
    fn allows(&self, name: &str) -> bool {
        match self {
            Plugins::Named(n) => n.iter().any(|x| x == name),
            Plugins::Any => true,
        }
    }
}

/// A TOML value as JSON, for a plugin step's settings.
fn to_json(item: &Item) -> Option<serde_json::Value> {
    use serde_json::Value;
    use toml_edit::Value as T;
    if let Some(t) = item.as_table_like() {
        return Some(Value::Object(
            t.iter()
                .map(|(k, v)| Some((k.to_string(), to_json(v)?)))
                .collect::<Option<_>>()?,
        ));
    }
    Some(match item.as_value()? {
        T::String(s) => Value::String(s.value().clone()),
        T::Integer(i) => Value::from(*i.value()),
        T::Float(f) => serde_json::Number::from_f64(*f.value()).map(Value::Number)?,
        T::Boolean(b) => Value::Bool(*b.value()),
        T::Array(a) => Value::Array(
            a.iter()
                .map(|v| to_json(&Item::Value(v.clone())))
                .collect::<Option<_>>()?,
        ),
        T::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| Some((k.to_string(), to_json(&Item::Value(v.clone()))?)))
                .collect::<Option<_>>()?,
        ),
        T::Datetime(d) => Value::String(d.value().to_string()),
    })
}

fn parse_step(
    name: &str,
    item: &Item,
    plugins: Plugins<'_>,
    out: &mut Vec<Problem>,
) -> Option<Step> {
    let base = format!("step.{name}");
    let Some(t) = item.as_table_like() else {
        out.push(Problem::new(&base, "must be a table"));
        return None;
    };
    if !valid_name(name) {
        out.push(Problem::new(
            &base,
            "step names are lowercase letters, digits, - and _, starting with a letter",
        ));
    }
    let mut kind = None;
    let mut category = None;
    let mut step = Step::new(name, StepType::Agent, mson_cat());
    // A type that is not built in but a plugin provides: its other keys are its settings.
    let plugin_type = t
        .get("type")
        .and_then(|v| v.as_str())
        .filter(|s| StepType::from_name(s).is_none() && plugins.allows(s))
        .map(String::from);
    if let Some(pt) = &plugin_type {
        kind = Some(StepType::Plugin);
        step.plugin = Some(pt.clone());
    }
    for (k, v) in t.iter() {
        let path = format!("{base}.{k}");
        match k {
            "type" => {
                if let Some(s) = string(v, &path, out) {
                    match StepType::from_name(&s) {
                        Some(t) => kind = Some(t),
                        None if plugin_type.is_some() => {}
                        None => out.push(Problem::new(
                            &path,
                            format!(
                                "unknown step type `{s}`; the built-in types are {}{}",
                                StepType::ALL.map(StepType::name).join(", "),
                                match plugins {
                                    Plugins::Named(n) if !n.is_empty() => {
                                        format!(" and the plugins' {}", n.join(", "))
                                    }
                                    _ => String::new(),
                                }
                            ),
                        )),
                    }
                }
            }
            "category" => {
                if let Some(s) = string(v, &path, out) {
                    match category_from_name(&s) {
                        Some(c) => category = Some(c),
                        None => out.push(Problem::new(&path, format!("unknown category `{s}`; use exploring, developing, testing, review or landing"))),
                    }
                }
            }
            "next" => {
                if let Some(s) = v.as_str() {
                    step.next = vec![s.to_string()];
                } else if v.as_array().is_some() {
                    step.next = strings(v, &path, out).unwrap_or_default();
                } else {
                    out.push(Problem::new(
                        &path,
                        "must be a step name or a list of step names",
                    ));
                }
            }
            "on_red" => step.on_red = string(v, &path, out),
            "max_rounds" => match v.as_integer() {
                Some(n) if n >= 1 && n <= i64::from(u32::MAX) => step.max_rounds = Some(n as u32),
                _ => out.push(Problem::new(&path, "must be a whole number, 1 or more")),
            },
            "agent" => step.agent = string(v, &path, out),
            "prompt" => {
                if let Some(s) = string(v, &path, out) {
                    match prompt_file_problem(&s) {
                        Some(why) => out.push(Problem::new(&path, why)),
                        None => step.prompt = Some(s),
                    }
                }
            }
            "model" => step.model = string(v, &path, out),
            "effort" => step.effort = string(v, &path, out),
            "budget" => {
                if let Some(s) = string(v, &path, out) {
                    match parse_duration(&s) {
                        Some(d) => step.budget = Some(d),
                        None => out.push(Problem::new(
                            &path,
                            format!(
                                "`{s}` is not a duration; use forms like \"4h\", \"30m\", \"90s\""
                            ),
                        )),
                    }
                }
            }
            "tools" => step.tools = strings(v, &path, out),
            "read_only" => match v.as_bool() {
                Some(b) => step.read_only = Some(b),
                None => out.push(Problem::new(&path, "must be true or false")),
            },
            "pty" => match v.as_bool() {
                Some(b) => step.pty = b,
                None => out.push(Problem::new(&path, "must be true or false")),
            },
            "command" => step.command = string(v, &path, out),
            "build" => step.build = string(v, &path, out),
            "suites" => step.suites = strings(v, &path, out).unwrap_or_default(),
            "when" => step.when = string(v, &path, out),
            "policy" => step.policy = string(v, &path, out),
            "gates" => step.gates = strings(v, &path, out).unwrap_or_default(),
            "repeat_new" => match v.as_str() {
                Some("report") => step.repeat_new = Some(RepeatMode::Report),
                Some("enforce") => step.repeat_new = Some(RepeatMode::Enforce),
                _ => out.push(Problem::new(&path, "must be \"report\" or \"enforce\"")),
            },
            "submit_gate" => match v.as_bool() {
                Some(b) => step.submit_gate = Some(b),
                None => out.push(Problem::new(&path, "must be true or false")),
            },
            "submit_gate_reds" => match v.as_integer() {
                Some(n) if n >= 1 && n <= i64::from(u32::MAX) => {
                    step.submit_gate_reds = Some(n as u32)
                }
                _ => out.push(Problem::new(&path, "must be a whole number, 1 or more")),
            },
            "submit_gate_suites" => {
                step.submit_gate_suites = strings(v, &path, out).unwrap_or_default()
            }
            "join" => {
                if let Some(s) = string(v, &path, out) {
                    match s.as_str() {
                        "all-green" => step.join = Some(Join::AllGreen),
                        "first-red" => step.join = Some(Join::FirstRed),
                        _ => out.push(Problem::new(
                            &path,
                            "must be \"all-green\" or \"first-red\"",
                        )),
                    }
                }
            }
            // Resolved before the step is read (see `resolve_extends`): by now the step
            // already holds what it took from the one it extends.
            "extends" => {
                string(v, &path, out);
            }
            "uses" => match v.as_table_like() {
                Some(u) => {
                    for (r, n) in u.iter() {
                        match n.as_integer() {
                            Some(n) if n >= 1 => {
                                step.uses.insert(r.to_string(), n as u32);
                            }
                            _ => out.push(Problem::new(
                                format!("{path}.{r}"),
                                "must be a whole number, 1 or more",
                            )),
                        }
                    }
                }
                None => out.push(Problem::new(&path, "must be a table like { phone = 1 }")),
            },
            other if plugin_type.is_some() => match to_json(v) {
                Some(j) => {
                    step.config.insert(other.to_string(), j);
                }
                None => out.push(Problem::new(&path, "this value cannot be a plugin setting")),
            },
            other => out.push(unknown_key(&base, other, STEP_KEYS)),
        }
    }
    if kind.is_none() && t.get("type").is_none() {
        out.push(Problem::new(format!("{base}.type"), "required"));
    }
    if category.is_none() && t.get("category").is_none() {
        out.push(Problem::new(format!("{base}.category"), "required"));
    }
    if step.prompt.is_some() && kind.is_some_and(|k| k != StepType::Agent) {
        out.push(Problem::new(
            format!("{base}.prompt"),
            "only an agent step has a prompt file",
        ));
    }
    match (kind, category) {
        (Some(k), Some(c)) => {
            step.kind = k;
            step.category = c;
            Some(step)
        }
        _ => None,
    }
}

/// Why a step's prompt file name is not allowed: it names a file under `.mason/prompts/`.
fn prompt_file_problem(s: &str) -> Option<&'static str> {
    if s.trim().is_empty() {
        Some("must name a file under .mason/prompts/")
    } else if s.starts_with('/')
        || s.contains('\\')
        || s.split('/').any(|c| c == ".." || c.is_empty())
    {
        Some("must be a relative path under .mason/prompts/, without `..`")
    } else {
        None
    }
}

fn mson_cat() -> mason_core::State {
    mason_core::State::Exploring
}

/// The `[edit_check.<language>]` tables (s1427). Their values are judged in `validate`.
fn parse_edit_check(item: &Item, out: &mut Vec<Problem>) -> Vec<EditCheck> {
    let Some(t) = item.as_table_like() else {
        out.push(Problem::new(
            "edit_check",
            "must be a table of languages, like [edit_check.rust]",
        ));
        return vec![];
    };
    let mut checks = vec![];
    for (language, item) in t.iter() {
        let base = format!("edit_check.{language}");
        let Some(t) = item.as_table_like() else {
            out.push(Problem::new(&base, "must be a table"));
            continue;
        };
        let mut check = EditCheck {
            language: language.to_string(),
            ..EditCheck::default()
        };
        for (k, v) in t.iter() {
            let path = format!("{base}.{k}");
            match k {
                "globs" => check.globs = strings(v, &path, out).unwrap_or_default(),
                "command" => check.command = strings(v, &path, out).unwrap_or_default(),
                other => out.push(unknown_key(&base, other, &["globs", "command"])),
            }
        }
        checks.push(check);
    }
    checks
}

/// `[agent_scripts]` (task 4900). The rules of its values are here, with the reading.
fn parse_agent_scripts(item: &Item, out: &mut Vec<Problem>) -> AgentScripts {
    let mut s = AgentScripts::default();
    let Some(t) = item.as_table_like() else {
        out.push(Problem::new(
            "agent_scripts",
            "must be a table, [agent_scripts]",
        ));
        return s;
    };
    for (k, v) in t.iter() {
        let path = format!("agent_scripts.{k}");
        match k {
            "machines" => {
                s.machines = strings(v, &path, out).unwrap_or_default();
                let plain = |m: &String| {
                    !m.is_empty()
                        && m.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                };
                if !s.machines.iter().all(plain) {
                    out.push(Problem::new(
                        path,
                        "each must be a node's name or `coordinator`",
                    ));
                }
            }
            "max_minutes" | "max_per_task" => {
                match v.as_integer().and_then(|n| u32::try_from(n).ok()) {
                    Some(n) if n > 0 && n <= 24 * 60 => {
                        if k == "max_minutes" {
                            s.max_minutes = n;
                        } else {
                            s.max_per_task = n;
                        }
                    }
                    _ => out.push(Problem::new(path, "must be a whole number from 1 to 1440")),
                }
            }
            "folders_read" | "folders_write" => {
                let folders = strings(v, &path, out).unwrap_or_default();
                let absolute = |f: &String| {
                    f.starts_with('/') && f.len() > 1 && !f.split('/').any(|c| c == "..")
                };
                if !folders.iter().all(absolute) {
                    out.push(Problem::new(
                        path,
                        "each must be an absolute folder, not `/` and without `..`",
                    ));
                }
                if k == "folders_read" {
                    s.folders_read = folders;
                } else {
                    s.folders_write = folders;
                }
            }
            other => out.push(unknown_key(
                "agent_scripts",
                other,
                &[
                    "machines",
                    "max_minutes",
                    "max_per_task",
                    "folders_read",
                    "folders_write",
                ],
            )),
        }
    }
    s
}

/// A step that `extends` another takes every key the other has (and what that one
/// extends) that it does not set itself. One level of inheritance at a time, followed
/// to the end; a missing step or a loop is a problem on the `extends` key.
/// `[ci.agent_runs."<file>"]` (task 4303).
fn parse_ci(item: &Item, out: &mut Vec<Problem>) -> BTreeMap<String, AgentRun> {
    let mut runs = BTreeMap::new();
    let Some(t) = item.as_table_like() else {
        out.push(Problem::new(
            "ci",
            "must be a table, [ci.agent_runs.\"<file>.yml\"]",
        ));
        return runs;
    };
    for (k, v) in t.iter() {
        if k != "agent_runs" {
            out.push(unknown_key("ci", k, &["agent_runs"]));
            continue;
        }
        let Some(list) = v.as_table_like() else {
            out.push(Problem::new(
                "ci.agent_runs",
                "must be a table of workflow files",
            ));
            continue;
        };
        for (file, item) in list.iter() {
            let base = format!("ci.agent_runs.{file}");
            let Some(w) = item.as_table_like() else {
                out.push(Problem::new(&base, "must be a table"));
                continue;
            };
            let mut run = AgentRun {
                inputs: vec![],
                max_per_task: AGENT_RUNS_PER_TASK,
            };
            for (wk, wv) in w.iter() {
                match wk {
                    "inputs" => match wv.as_table_like() {
                        Some(i) => {
                            for (name, value) in i.iter() {
                                if let Some(s) =
                                    string(value, &format!("{base}.inputs.{name}"), out)
                                {
                                    run.inputs.push((name.to_string(), s));
                                }
                            }
                        }
                        None => out.push(Problem::new(
                            format!("{base}.inputs"),
                            "must be a table of strings",
                        )),
                    },
                    "max_per_task" => match wv.as_integer().and_then(|n| u32::try_from(n).ok()) {
                        Some(n) => run.max_per_task = n,
                        None => out.push(Problem::new(
                            format!("{base}.max_per_task"),
                            "must be a whole number",
                        )),
                    },
                    other => out.push(unknown_key(&base, other, &["inputs", "max_per_task"])),
                }
            }
            runs.insert(file.to_string(), run);
        }
    }
    runs
}

fn resolve_extends(
    steps: &dyn toml_edit::TableLike,
    name: &str,
    chain: &mut Vec<String>,
) -> Result<toml_edit::Table, Problem> {
    let path = format!("step.{name}.extends");
    let Some(item) = steps.get(name) else {
        return Err(Problem::new(&path, format!("`{name}` is not a step")));
    };
    let Some(own) = item.as_table_like() else {
        return Err(Problem::new(format!("step.{name}"), "must be a table"));
    };
    let mut merged = toml_edit::Table::new();
    if let Some(parent) = own.get("extends").and_then(|v| v.as_str()) {
        if chain.iter().any(|c| c == parent) || parent == name {
            return Err(Problem::new(
                &path,
                format!("`{name}` extends itself through `{parent}`"),
            ));
        }
        chain.push(name.to_string());
        let p = resolve_extends(steps, parent, chain).map_err(|e| {
            if e.path.ends_with(".extends") && e.message.contains("is not a step") {
                Problem::new(&path, e.message)
            } else {
                e
            }
        })?;
        chain.pop();
        for (k, v) in p.iter() {
            merged.insert(k, v.clone());
        }
    }
    for (k, v) in own.iter() {
        merged.insert(k, v.clone());
    }
    Ok(merged)
}

/// Read a definition. `Err` lists every problem found. Only the built-in step types
/// are known; see [`parse_with`] for plugins.
pub fn parse(text: &str) -> Result<Definition, Vec<Problem>> {
    parse_with(text, Plugins::Named(&[]))
}

/// Read a definition that may use the step types plugins provide.
pub fn parse_with(text: &str, plugins: Plugins<'_>) -> Result<Definition, Vec<Problem>> {
    let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        vec![Problem::new("", format!("not valid TOML: {e}"))]
    })?;
    let mut out = vec![];
    let mut schema = None;
    let mut start = None;
    let mut explored_entry = None;
    let mut steps: Vec<Step> = vec![];
    let mut agents = BTreeMap::new();
    let mut resources = BTreeMap::new();
    let mut watch_ci = None;
    let mut max_check_queue = None;
    let mut edit_check = vec![];
    let mut agent_runs = BTreeMap::new();
    let mut agent_scripts = AgentScripts::default();

    for (k, v) in doc.iter() {
        match k {
            "schema" => match v.as_integer() {
                Some(n) if n >= 0 => schema = Some(n as u32),
                _ => out.push(Problem::new("schema", "must be a whole number")),
            },
            "start" => start = string(v, "start", &mut out),
            "explored_entry" => explored_entry = string(v, "explored_entry", &mut out),
            "step" => match v.as_table_like() {
                Some(t) => {
                    for (name, item) in t.iter() {
                        let has_parent = item
                            .as_table_like()
                            .is_some_and(|x| x.get("extends").is_some());
                        let resolved = if has_parent {
                            match resolve_extends(t, name, &mut vec![]) {
                                Ok(table) => Item::Table(table),
                                Err(p) => {
                                    out.push(p);
                                    continue;
                                }
                            }
                        } else {
                            item.clone()
                        };
                        if let Some(s) = parse_step(name, &resolved, plugins, &mut out) {
                            steps.push(s);
                        }
                    }
                }
                None => out.push(Problem::new(
                    "step",
                    "must be a table of steps, like [step.develop]",
                )),
            },
            "agent" => match v.as_table_like() {
                Some(t) => {
                    for (name, item) in t.iter() {
                        let base = format!("agent.{name}");
                        let mut p = AgentProfile::default();
                        match item.as_table_like() {
                            Some(pt) => {
                                for (pk, pv) in pt.iter() {
                                    match pk {
                                        "tier" => {
                                            p.tier = string(pv, &format!("{base}.tier"), &mut out)
                                        }
                                        "model" => {
                                            p.model = string(pv, &format!("{base}.model"), &mut out)
                                        }
                                        "effort" => {
                                            p.effort =
                                                string(pv, &format!("{base}.effort"), &mut out)
                                        }
                                        other => out.push(unknown_key(
                                            &base,
                                            other,
                                            &["tier", "model", "effort"],
                                        )),
                                    }
                                }
                                agents.insert(name.to_string(), p);
                            }
                            None => out.push(Problem::new(&base, "must be a table")),
                        }
                    }
                }
                None => out.push(Problem::new(
                    "agent",
                    "must be a table of profiles, like [agent.light]",
                )),
            },
            "resource" => match v.as_table_like() {
                Some(t) => {
                    for (name, item) in t.iter() {
                        let count = item
                            .as_table_like()
                            .and_then(|r| r.get("count"))
                            .and_then(|c| c.as_integer())
                            .unwrap_or(1);
                        resources.insert(name.to_string(), count.max(1) as u32);
                    }
                }
                None => out.push(Problem::new(
                    "resource",
                    "must be a table, like [resource.phone]",
                )),
            },
            "admission" => match v.as_table_like() {
                Some(t) => {
                    for (key, item) in t.iter() {
                        match (key, item.as_integer()) {
                            ("max_check_queue", Some(n)) if n >= 0 => {
                                max_check_queue = Some(n as u32)
                            }
                            ("max_check_queue", _) => out.push(Problem::new(
                                "admission.max_check_queue",
                                "must be a whole number from 0 (0 turns it off)",
                            )),
                            (other, _) => {
                                out.push(unknown_key("admission", other, &["max_check_queue"]))
                            }
                        }
                    }
                }
                None => out.push(Problem::new("admission", "must be a table, [admission]")),
            },
            "watch" => watch_ci = crate::watch::parse(v, &mut out),
            "edit_check" => edit_check = parse_edit_check(v, &mut out),
            "ci" => agent_runs = parse_ci(v, &mut out),
            "agent_scripts" => agent_scripts = parse_agent_scripts(v, &mut out),
            // Read together below.
            "suite" | "environment" | "binding" | "impact" | "signature" | "testing" => {}
            other => out.push(unknown_key("", other, TOP_KEYS)),
        }
    }
    let testing = crate::testing_parse::parse(&doc, &mut out);
    if schema.is_none() && doc.get("schema").is_none() {
        out.push(Problem::new(
            "schema",
            "required; this version reads `schema = 1`",
        ));
    }
    if start.is_none() && doc.get("start").is_none() {
        out.push(Problem::new(
            "start",
            "required: the name of the first step",
        ));
    }
    if !out.is_empty() {
        return Err(out);
    }
    Ok(Definition {
        schema: schema.unwrap_or(0),
        start: start.unwrap_or_default(),
        explored_entry,
        steps,
        agents,
        resources,
        max_check_queue,
        testing,
        watch_ci,
        edit_check,
        agent_runs,
        agent_scripts,
        hash: hash(text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::State;

    #[test]
    fn the_agent_scripts_table_parses_and_its_bad_values_are_refused() {
        let base = crate::builtin::BUILTIN;
        assert!(parse(base).unwrap().agent_scripts.machines.is_empty());
        let d = parse(&format!(
            "{base}[agent_scripts]\nmachines = [\"marmot\", \"coordinator\"]\nmax_minutes = 90\n\
             folders_write = [\"/Volumes/qp\"]\n"
        ))
        .unwrap();
        assert_eq!(d.agent_scripts.machines, ["marmot", "coordinator"]);
        assert_eq!(d.agent_scripts.max_minutes, 90);
        assert_eq!(d.agent_scripts.max_per_task, AGENT_RUNS_PER_TASK);
        assert_eq!(d.agent_scripts.folders_write, ["/Volumes/qp"]);
        for bad in [
            "machines = [\"a b\"]\n",
            "max_minutes = 0\n",
            "max_per_task = -1\n",
            "folders_read = [\"relative\"]\n",
            "folders_write = [\"/a/../b\"]\n",
            "folders_write = [\"/\"]\n",
            "arguments = []\n",
        ] {
            assert!(
                parse(&format!("{base}[agent_scripts]\n{bad}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_ci_table_lists_the_workflows_agents_may_start() {
        let base =
            "schema = 1\nstart = \"s\"\n[step.s]\ntype = \"landing\"\ncategory = \"landing\"\n";
        assert!(parse(base).unwrap().agent_runs.is_empty());
        let d = parse(&format!(
            "{base}[ci.agent_runs.\"release.yml\"]\ninputs = {{ dry_run = \"true\" }}\n\
             [ci.agent_runs.\"ci.yml\"]\nmax_per_task = 1\n"
        ))
        .unwrap();
        let r = &d.agent_runs["release.yml"];
        assert_eq!(r.inputs, vec![("dry_run".into(), "true".into())]);
        assert_eq!(r.max_per_task, AGENT_RUNS_PER_TASK);
        assert_eq!(d.agent_runs["ci.yml"].max_per_task, 1);
        for bad in [
            "[ci.agent_runs.\"a.yml\"]\nref = \"main\"\n",
            "[ci]\nkind = \"x\"\n",
            "[ci.agent_runs.\"a.yml\"]\ninputs = { n = 1 }\n",
        ] {
            assert!(parse(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_admission_table_sets_the_check_queue_limit() {
        let base =
            "schema = 1\nstart = \"s\"\n[step.s]\ntype = \"landing\"\ncategory = \"landing\"\n";
        assert_eq!(parse(base).unwrap().max_check_queue, None);
        let d = parse(&format!("{base}[admission]\nmax_check_queue = 6\n")).unwrap();
        assert_eq!(d.max_check_queue, Some(6));
        let off = parse(&format!("{base}[admission]\nmax_check_queue = 0\n")).unwrap();
        assert_eq!(off.max_check_queue, Some(0));
        assert!(parse(&format!("{base}[admission]\nmax_check_queue = -1\n")).is_err());
        assert!(parse(&format!("{base}[admission]\nmax_queue = 1\n")).is_err());
    }

    #[test]
    fn watch_ci_is_off_unless_enabled_and_keys_are_checked() {
        let on = format!(
            "{OK}\n[watch.ci]\nenabled = true\nexclude = [\"Gherkin\"]\ngate = \"CI/pr-gate\"\nred_ticket_after = \"2h\"\nmax_open_auto = 1\n"
        );
        let r = parse(&on).unwrap().watch_ci.unwrap();
        assert_eq!(r.exclude, vec!["Gherkin"]);
        assert_eq!(r.gate.as_deref(), Some("CI/pr-gate"));
        assert_eq!((r.agreement, r.max_open_auto), (2, 1));
        assert_eq!(r.red_ticket_after_ms, 2 * 3_600_000);
        assert!(r.freeze_on_gate);
        assert!(parse(OK).unwrap().watch_ci.is_none());
        let off = format!("{OK}\n[watch.ci]\nenabled = false\n");
        assert!(parse(&off).unwrap().watch_ci.is_none());
        let bad = format!("{OK}\n[watch.ci]\nenabled = true\nagrement = 3\n");
        let e = parse(&bad).unwrap_err();
        assert!(e[0].message.contains("did you mean `agreement`"), "{e:?}");
        let bad = format!("{OK}\n[watch.ci]\nred_ticket_after = \"soon\"\n");
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn watch_ci_auto_revert_is_off_and_dry_run_by_default() {
        let on = format!("{OK}\n[watch.ci]\nenabled = true\n");
        let r = parse(&on).unwrap().watch_ci.unwrap();
        assert_eq!(
            (r.auto_revert, r.dry_run, r.max_reverts_per_day),
            (false, true, 1)
        );
        let set = format!("{on}auto_revert = true\ndry_run = false\nmax_reverts_per_day = 3\n");
        let r = parse(&set).unwrap().watch_ci.unwrap();
        assert_eq!(
            (r.auto_revert, r.dry_run, r.max_reverts_per_day),
            (true, false, 3)
        );
        assert!(parse(&format!("{on}dry_run = \"no\"\n")).is_err());
    }

    #[test]
    fn watch_ci_auto_approve_is_off_by_default_and_takes_only_confirmed() {
        let r = parse(&format!("{OK}\n[watch.ci]\nenabled = true\n"))
            .unwrap()
            .watch_ci
            .unwrap();
        assert!(!r.auto_approve);
        assert_eq!(r.auto_approve_max, 5);
        let on = format!(
            "{OK}\n[watch.ci]\nenabled = true\nauto_approve = \"confirmed\"\nauto_approve_max = 3\n"
        );
        let r = parse(&on).unwrap().watch_ci.unwrap();
        assert!(r.auto_approve);
        assert_eq!(r.auto_approve_max, 3);
        let bad = format!("{OK}\n[watch.ci]\nenabled = true\nauto_approve = \"always\"\n");
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn a_prompt_file_is_for_agent_steps_and_stays_under_the_prompts_directory() {
        let with = |old: &str, new: &str| OK.replacen(old, new, 1);
        let ok = with(
            "agent = \"fast\"\n",
            "agent = \"fast\"\nprompt = \"sec/review.md\"\n",
        );
        let d = parse(&ok).unwrap();
        assert_eq!(
            d.steps
                .iter()
                .find(|s| s.name == "explore")
                .unwrap()
                .prompt
                .as_deref(),
            Some("sec/review.md")
        );
        for bad in ["/etc/passwd", "../x.md", "a/../x.md", "", "a\\\\b.md"] {
            let t = with(
                "agent = \"fast\"\n",
                &format!("agent = \"fast\"\nprompt = \"{bad}\"\n"),
            );
            assert!(parse(&t).is_err(), "{bad:?} must be rejected");
        }
        let t = with("budget = \"4h\"\n", "budget = \"4h\"\n").replacen(
            "[step.test]\n",
            "[step.test]\nprompt = \"x.md\"\n",
            1,
        );
        let e = parse(&t).unwrap_err();
        assert!(
            e.iter().any(|p| p.message.contains("only an agent step")),
            "{e:?}"
        );
    }

    const OK: &str = r#"
schema = 1
start = "explore"
explored_entry = "develop"

[agent.fast]
model = "haiku"

[resource.phone]
count = 2

[step.explore]
type = "agent"
category = "exploring"
agent = "fast"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
budget = "4h"
tools = ["submit_change", "run_check"]
next = "test"

[step.test]
type = "test"
category = "testing"
command = "make test"
max_rounds = 2
on_red = "develop"
uses = { phone = 1 }
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

    #[test]
    fn a_full_definition_parses_into_typed_steps_in_file_order() {
        let d = parse(OK).unwrap();
        assert_eq!(
            (d.schema, d.start.as_str(), d.explored_entry.as_deref()),
            (1, "explore", Some("develop"))
        );
        assert_eq!(
            d.steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["explore", "develop", "test", "land"]
        );
        let t = d.step("test").unwrap();
        assert_eq!(
            (t.kind, t.category, t.max_rounds, t.on_red.as_deref()),
            (StepType::Test, State::Testing, Some(2), Some("develop"))
        );
        assert_eq!(t.uses["phone"], 1);
        assert_eq!(
            d.step("develop").unwrap().budget,
            Some(std::time::Duration::from_secs(14400))
        );
        assert_eq!(d.step("explore").unwrap().next, vec!["develop"]);
        assert_eq!(d.agents["fast"].model.as_deref(), Some("haiku"));
        assert_eq!(d.resources["phone"], 2);
        assert_eq!(d.hash, hash(OK));
    }

    #[test]
    fn mistakes_are_all_reported_with_the_key_they_are_about() {
        let bad = r#"
schema = 1
start = "a"
strat = "typo"
[step.a]
type = "robot"
category = "sideways"
nxt = "b"
max_rounds = 0
budget = "soon"
tools = "submit_plan"
read_only = "yes"
[step.B]
type = "agent"
category = "exploring"
"#;
        let e = parse(bad).unwrap_err();
        let has =
            |path: &str, frag: &str| e.iter().any(|p| p.path == path && p.message.contains(frag));
        assert!(
            has("", "unknown key `strat`; did you mean `start`?"),
            "{e:?}"
        );
        assert!(has("step.a.type", "unknown step type `robot`"), "{e:?}");
        assert!(
            has("step.a.category", "unknown category `sideways`"),
            "{e:?}"
        );
        assert!(
            has("step.a", "unknown key `nxt`; did you mean `next`?"),
            "{e:?}"
        );
        assert!(has("step.a.max_rounds", "1 or more"), "{e:?}");
        assert!(has("step.a.budget", "not a duration"), "{e:?}");
        assert!(has("step.a.tools", "list of strings"), "{e:?}");
        assert!(has("step.a.read_only", "true or false"), "{e:?}");
        assert!(has("step.B", "lowercase"), "{e:?}");
    }

    #[test]
    fn required_things_and_broken_toml() {
        let e = parse("[step.a]\ntype = \"agent\"\n").unwrap_err();
        assert!(e.iter().any(|p| p.path == "schema"));
        assert!(e.iter().any(|p| p.path == "start"));
        assert!(e
            .iter()
            .any(|p| p.path == "step.a.category" && p.message == "required"));
        let e = parse("schema = = 1").unwrap_err();
        assert!(e[0].message.contains("not valid TOML"));
    }
}
