// SPDX-License-Identifier: GPL-3.0-or-later

//! Editing `.mason/release.toml` for the graphical editor's Release tab: a train's tag, version
//! scheme, build-number placement, workflows, assets, notes style and private destinations,
//! written with `toml_edit` so comments and ordering survive, and refused if the result is not
//! a valid configuration. Text in, text out; no I/O.
//!
//! The tag pattern, the version scheme and files, and where the build number lives are fixed
//! once a train has builds: changing them would orphan the tags and numbers already issued.
//! `has_builds` says whether the train has any; the daemon reads that from its store.

use crate::config::{self, Destination, PlayTrack};
use toml_edit::{value, Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// A field of a train by dotted path (`tag`, `version.scheme`, `github.workflows`, ...).
    Set {
        train: String,
        key: String,
        value: serde_json::Value,
    },
    Unset {
        train: String,
        key: String,
    },
    /// The train's destinations, in order: `[{"kind": "play", "track": "internal"}, ...]`.
    SetDestinations {
        train: String,
        destinations: Vec<serde_json::Value>,
    },
}

/// Fields the tab edits, and whether each is fixed once builds exist.
const FIELDS: &[(&str, bool)] = &[
    ("tag", true),
    ("version.scheme", true),
    ("version.files", true),
    ("version.next", true),
    ("build.input", true),
    ("build.files", true),
    ("build.floor", false),
    ("scope.paths", false),
    ("scope.exclude", false),
    ("github.workflows", false),
    ("assets.patterns", false),
    ("assets.require_signed", false),
    ("notes.style", false),
];

/// The message for a field that cannot change once builds exist.
pub const LOCKED_MSG: &str = "cannot change once the train has builds: it would orphan the tags and build numbers already issued";

fn doc(text: &str) -> Result<DocumentMut, String> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| format!("not valid TOML: {e}"))
}

fn json_value(v: &serde_json::Value) -> Result<Value, String> {
    use serde_json::Value as J;
    Ok(match v {
        J::String(s) => Value::from(s.as_str()),
        J::Bool(b) => Value::from(*b),
        J::Number(n) => Value::from(n.as_i64().ok_or("numbers here are whole numbers")?),
        J::Array(a) => {
            let mut arr = Array::new();
            for x in a {
                arr.push(json_value(x)?);
            }
            Value::from(arr)
        }
        J::Object(o) => {
            let mut t = InlineTable::new();
            for (k, x) in o {
                t.insert(k, json_value(x)?);
            }
            Value::from(t)
        }
        J::Null => return Err("null is not a value a release file holds".into()),
    })
}

fn train_mut<'a>(d: &'a mut DocumentMut, name: &str) -> Result<&'a mut Table, String> {
    d.get_mut("train")
        .and_then(Item::as_array_of_tables_mut)
        .and_then(|a: &mut ArrayOfTables| {
            a.iter_mut()
                .find(|t| t.get("name").and_then(Item::as_str) == Some(name))
        })
        .ok_or_else(|| format!("there is no train `{name}`"))
}

fn check_key(key: &str, has_builds: bool) -> Result<(), String> {
    let Some((_, locked)) = FIELDS.iter().find(|(k, _)| *k == key) else {
        return Err(format!(
            "`{key}` is not a release setting the editor changes; they are {}",
            FIELDS
                .iter()
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    if *locked && has_builds {
        return Err(format!("`{key}` {LOCKED_MSG}"));
    }
    Ok(())
}

/// The table that holds the last segment of `key`, made on the way when `make` is set.
fn parent<'a>(
    t: &'a mut Table,
    key: &str,
    make: bool,
) -> Option<(&'a mut dyn toml_edit::TableLike, String)> {
    let mut segs: Vec<&str> = key.split('.').collect();
    let last = segs.pop()?.to_string();
    let mut cur: &mut dyn toml_edit::TableLike = t;
    for s in segs {
        if cur.get(s).is_none() {
            if !make {
                return None;
            }
            cur.insert(s, Item::Table(Table::new()));
        }
        cur = cur.get_mut(s)?.as_table_like_mut()?;
    }
    Some((cur, last))
}

fn set_in(t: &mut dyn toml_edit::TableLike, key: &str, mut new: Item) {
    if let Some(old) = t.get_mut(key) {
        if let (Some(o), Some(n)) = (old.as_value(), new.as_value_mut()) {
            *n.decor_mut() = o.decor().clone();
        }
        *old = new;
    } else {
        t.insert(key, new);
    }
}

fn dest_item(v: &serde_json::Value) -> Result<Value, String> {
    let kind = v["kind"].as_str().ok_or("a destination needs a `kind`")?;
    if config::is_public_word(kind) {
        return Err(format!(
            "destination `{kind}` {}; the private kinds are github-draft, testflight, firebase, notarized, play",
            config::PUBLIC_MSG
        ));
    }
    let mut t = InlineTable::new();
    t.insert("kind", Value::from(kind));
    if let Some(tr) = v["track"].as_str() {
        if kind == "play" {
            config::parse_track(tr)?;
        }
        t.insert("track", Value::from(tr));
    }
    Ok(Value::from(t))
}

fn change(op: &Op, text: &str, has_builds: bool) -> Result<String, String> {
    let mut d = doc(text)?;
    match op {
        Op::Set {
            train,
            key,
            value: v,
        } => {
            check_key(key, has_builds)?;
            let t = train_mut(&mut d, train)?;
            let (p, last) = parent(t, key, true).ok_or("that setting cannot be made here")?;
            set_in(p, &last, Item::Value(json_value(v)?));
        }
        Op::Unset { train, key } => {
            check_key(key, has_builds)?;
            let t = train_mut(&mut d, train)?;
            if let Some((p, last)) = parent(t, key, false) {
                p.remove(&last);
            }
        }
        Op::SetDestinations {
            train,
            destinations,
        } => {
            let mut arr = Array::new();
            for x in destinations {
                arr.push(dest_item(x)?);
            }
            let t = train_mut(&mut d, train)?;
            set_in(t, "destinations", value(arr));
        }
    }
    Ok(d.to_string())
}

fn problems(text: &str) -> Vec<String> {
    match config::parse(text) {
        Ok(_) => vec![],
        Err(p) => p.iter().map(ToString::to_string).collect(),
    }
}

/// Apply an operation. Refused if the result is not a valid configuration or has a problem
/// the text did not have, or if it changes a field that is fixed once the train has builds.
pub fn apply(op: &Op, text: &str, has_builds: bool) -> Result<String, Vec<String>> {
    let new = change(op, text, has_builds).map_err(|e| vec![e])?;
    if new == text {
        return Ok(new);
    }
    let before = problems(text);
    let fresh: Vec<String> = problems(&new)
        .into_iter()
        .filter(|p| !before.contains(p))
        .collect();
    if fresh.is_empty() {
        Ok(new)
    } else {
        Err(fresh)
    }
}

fn dest_json(d: &Destination) -> serde_json::Value {
    match d {
        Destination::Play(PlayTrack::Internal) => {
            serde_json::json!({"kind": "play", "track": "internal"})
        }
        Destination::Play(PlayTrack::Closed(n)) => {
            serde_json::json!({"kind": "play", "track": format!("closed:{n}")})
        }
        o => serde_json::json!({"kind": o.kind()}),
    }
}

/// What the Release tab shows: each train's settings, and the private kinds it may choose.
/// `has_builds` names the trains that have builds (their fixed fields are shown read-only).
pub fn form(text: &str, built: &[String]) -> serde_json::Value {
    let (cfg, errors) = match config::parse(text) {
        Ok(c) => (c.trains, vec![]),
        Err(e) => (vec![], e.iter().map(ToString::to_string).collect()),
    };
    serde_json::json!({
        "trains": cfg.iter().map(|t| {
            let (workflows, provider) = match &t.provider {
                config::Provider::Github(g) => (
                    g.workflows.iter().map(|w| serde_json::json!({"file": w.file, "required": w.required})).collect::<Vec<_>>(),
                    "github-actions",
                ),
                config::Provider::Script(_) => (vec![], "script"),
            };
            serde_json::json!({
                "name": t.name,
                "tag": t.tag,
                "scheme": match t.version.scheme {
                    config::Scheme::Semver => "semver",
                    config::Scheme::Calver => "calver",
                    config::Scheme::Script => "script",
                },
                "build_from": match &t.build.source {
                    config::BuildSource::Input(i) => format!("input {i}"),
                    config::BuildSource::Files(f) => format!("{} file(s)", f.len()),
                },
                "provider": provider,
                "workflows": workflows,
                "assets": t.assets.patterns,
                "require_signed": t.assets.require_signed,
                "notes": match t.notes {
                    config::NotesStyle::UserFacing => "user-facing",
                    config::NotesStyle::Changelog => "changelog",
                },
                "destinations": t.destinations.iter().map(dest_json).collect::<Vec<_>>(),
                "has_builds": built.contains(&t.name),
            })
        }).collect::<Vec<_>>(),
        "kinds": ["github-draft", "testflight", "firebase", "notarized", "play"],
        "tracks": ["internal", "closed:<name>"],
        "problems": errors,
    })
}
