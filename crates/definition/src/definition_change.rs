// SPDX-License-Identifier: GPL-3.0-or-later

//! Compare the two definitions of a change without loading either into the daemon.

use crate::{parse_with, validate, Capabilities, Plugins};
use mason_testing::Suite;
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{DocumentMut, Item, Value};

pub const PATH: &str = ".mason/mason.toml";

#[derive(Debug, Default)]
pub struct Change {
    /// Reasons by selected suite, including names that were removed.
    pub suites: BTreeMap<String, Vec<String>>,
    /// Head definitions of added or edited suites. The caller must authorize their execution.
    pub replacements: BTreeMap<String, Suite>,
    /// Every classified edit, including impact entries with empty suite lists.
    pub reasons: Vec<String>,
    edits: Vec<Edit>,
}

#[derive(Debug, PartialEq)]
struct Edit {
    table: &'static str,
    key: String,
    before: Option<Source>,
    after: Option<Source>,
}

impl Change {
    pub fn covered_by(&self, approved: &[Change]) -> bool {
        self.edits
            .iter()
            .all(|edit| approved.iter().any(|change| change.edits.contains(edit)))
    }

    fn edit(
        &mut self,
        table: &'static str,
        key: &str,
        before: Option<&Item>,
        after: Option<&Item>,
    ) {
        self.edits.push(Edit {
            table,
            key: key.to_owned(),
            before: before.map(source),
            after: after.map(source),
        });
    }

    fn record(&mut self, why: String, names: impl IntoIterator<Item = String>) {
        for name in names {
            self.suites.entry(name).or_default().push(why.clone());
        }
        self.reasons.push(why);
    }
}

/// An error means every suite is required. Compare source values as well as loading the two
/// definitions: the loader can normalize values or ignore fields irrelevant to its own model.
pub fn definition_change_suites(
    base: &str,
    head: &str,
    caps: &Capabilities,
) -> Result<Change, &'static str> {
    let read = |text: &str| {
        let def = parse_with(text, Plugins::Named(&caps.plugin_names()))
            .map_err(|_| "a definition could not be parsed")?;
        if !validate(&def, caps).is_empty() {
            return Err("a definition is invalid");
        }
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|_| "a definition could not be parsed")?;
        Ok((def, doc))
    };
    let (before, old) = read(base)?;
    let (after, new) = read(head)?;
    let outside = |doc: &DocumentMut| {
        doc.iter()
            .filter(|(key, _)| !matches!(*key, "suite" | "impact"))
            .map(|(key, item)| (key.to_owned(), source(item)))
            .collect::<Vec<_>>()
    };
    if outside(&old) != outside(&new) {
        return Err("a change outside suite and impact tables");
    }

    let mut change = Change::default();
    for (name, old_item, new_item) in entries(&old, &new, "suite") {
        let why = match (old_item, new_item) {
            (None, Some(_)) => format!("suite {name} added"),
            (Some(_), None) => format!("suite {name} removed"),
            (Some(a), Some(b)) => {
                let keys = different_keys(a, b);
                if keys.is_empty() {
                    continue;
                }
                format!("suite {name} {} changed", keys.join(", "))
            }
            (None, None) => unreachable!(),
        };
        if let Some(suite) = after.testing.suite(name) {
            change.replacements.insert(name.to_owned(), suite.clone());
        }
        change.edit("suite", name, old_item, new_item);
        change.record(why, [name.to_owned()]);
    }

    for (glob, old_item, new_item) in entries(&old, &new, "impact") {
        if old_item.map(source) == new_item.map(source) {
            continue;
        }
        let suites: BTreeSet<_> = [&before.testing.impact, &after.testing.impact]
            .into_iter()
            .flat_map(|map| map.entries.iter().chain(&map.overrides))
            .filter(|(key, _)| key == glob)
            .flat_map(|(_, suites)| suites.iter().cloned())
            .collect();
        let action = match (old_item, new_item) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "changed",
        };
        change.edit("impact", glob, old_item, new_item);
        let picked = suites.iter().cloned().collect::<Vec<_>>().join(", ");
        let why = if picked.is_empty() {
            format!("impact {glob:?} {action}")
        } else {
            format!("impact {glob:?} {action}, selects {picked}")
        };
        change.record(why, suites);
    }
    Ok(change)
}

fn table(item: Option<&Item>) -> BTreeMap<&str, &Item> {
    item.and_then(Item::as_table_like)
        .map(|table| table.iter().collect())
        .unwrap_or_default()
}

fn entries<'a>(
    old: &'a DocumentMut,
    new: &'a DocumentMut,
    key: &str,
) -> Vec<(&'a str, Option<&'a Item>, Option<&'a Item>)> {
    let old = table(old.get(key));
    let new = table(new.get(key));
    keys(&old, &new)
        .into_iter()
        .map(|key| (key, old.get(key).copied(), new.get(key).copied()))
        .collect()
}

fn keys<'a>(old: &BTreeMap<&'a str, &Item>, new: &BTreeMap<&'a str, &Item>) -> BTreeSet<&'a str> {
    old.keys().chain(new.keys()).copied().collect()
}

fn different_keys<'a>(a: &'a Item, b: &'a Item) -> Vec<&'a str> {
    let a = table(Some(a));
    let b = table(Some(b));
    keys(&a, &b)
        .into_iter()
        .filter(|k| a.get(k).map(|v| source(v)) != b.get(k).map(|v| source(v)))
        .collect()
}

/// Preserve source values and table order, dropping comments and formatting.
#[derive(Debug, PartialEq)]
enum Source {
    Scalar(String),
    Array(Vec<Self>),
    Table(Vec<(String, Self)>),
}

fn source(item: &Item) -> Source {
    let fields = |table: &dyn toml_edit::TableLike| {
        Source::Table(
            table
                .iter()
                .map(|(key, item)| (key.to_owned(), source(item)))
                .collect(),
        )
    };
    if let Some(table) = item.as_table_like() {
        fields(table)
    } else if let Some(array) = item.as_array_of_tables() {
        Source::Array(array.iter().map(|table| fields(table)).collect())
    } else {
        item.as_value().map_or_else(
            || Source::Scalar(String::new()),
            |value| match value {
                Value::Array(array) => Source::Array(
                    array
                        .iter()
                        .map(|v| source(&Item::Value(v.clone())))
                        .collect(),
                ),
                _ => Source::Scalar(value.to_string().trim().to_owned()),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"schema = 1
start = "land"
[step.land]
type = "landing"
category = "landing"

[suite.alpha]
command = "echo alpha"
dev_command = "echo dev alpha {packages}"
parser = "tap"
level = "unit"

[suite.beta]
command = "echo beta"
parser = "tap"
level = "unit"
"#;

    fn classify(base: &str, head: &str) -> Result<Change, &'static str> {
        definition_change_suites(base, head, &Capabilities::everything())
    }

    #[test]
    fn suite_changes() {
        let added = "\n[suite.delta]\ncommand = 'echo delta'\nparser = 'tap'\nlevel = 'unit'\n";
        let with_extra = format!("{BASE}{added}");
        let change = classify(BASE, &with_extra).unwrap();
        assert_eq!(change.suites.keys().collect::<Vec<_>>(), ["delta"]);
        assert_eq!(change.replacements["delta"].command, "echo delta");
        assert_eq!(change.reasons, ["suite delta added"]);

        let removed = classify(&with_extra, BASE).unwrap();
        assert_eq!(removed.suites.keys().collect::<Vec<_>>(), ["delta"]);
        assert!(removed.replacements.is_empty());
        assert_eq!(removed.reasons, ["suite delta removed"]);

        let edited = BASE
            .replace("echo alpha", "printf alpha")
            .replace("echo dev alpha", "printf dev alpha");
        let change = classify(BASE, &edited).unwrap();
        assert_eq!(change.suites.keys().collect::<Vec<_>>(), ["alpha"]);
        assert_eq!(change.reasons, ["suite alpha command, dev_command changed"]);
        assert_eq!(change.replacements["alpha"].command, "printf alpha");
    }

    #[test]
    fn impact_changes() {
        let before = format!("{BASE}\n[impact]\n'old/**' = ['alpha']\n'src/**' = ['alpha']\n");
        let after = format!(
            "{BASE}\n[impact]\n'new/**' = ['beta']\n'src/**' = {{ suites = ['beta'], override = true }}\n"
        );
        let change = classify(&before, &after).unwrap();
        assert_eq!(change.suites.keys().collect::<Vec<_>>(), ["alpha", "beta"]);
        assert!(change.replacements.is_empty());
        let changed = r#"impact "src/**" changed, selects alpha, beta"#.to_owned();
        assert!(change.suites["alpha"].contains(&changed));
        assert!(change.suites["beta"].contains(&changed));
        assert_eq!(change.reasons.len(), 3);
    }

    #[test]
    fn conservative_fallback() {
        for extra in [
            "\n[pipeline]\nmode = 'anything'\n",
            "\n[landing]\nmode = 'direct'\n",
            "\n[resource.compile]\ncount = 2\n",
            "\n[testing]\ngates = ['scripts/**']\n",
            "\n[environment.dev]\ntype = 'local'\n",
            "\n[admission]\nmax_check_queue = 3\n",
            "\n[unfinished\n",
            "\n[suite.invalid]\ncommand = 'true'\n",
        ] {
            let head = format!("{BASE}{extra}");
            assert!(classify(BASE, &head).is_err(), "{extra}");
            assert!(classify(&head, BASE).is_err(), "{extra}");
        }
        assert!(classify(
            BASE,
            &BASE.replace("start = \"land\"", "start = \"missing\"")
        )
        .is_err());
        // Even a valid field in a step cannot be scoped to a suite.
        assert!(classify(BASE, &BASE.replace("[step.land]", "[step.land]\nuses = {}")).is_err());
        assert!(classify(BASE, "").is_err());
    }

    #[test]
    fn identical_definition() {
        let change = classify(BASE, BASE).unwrap();
        assert!(change.suites.is_empty());
        assert!(change.reasons.is_empty());
    }

    #[test]
    fn definition_change_exit_selection() {
        let command = BASE.replace("echo alpha", "printf alpha");
        let scoped = classify(BASE, &command).unwrap();
        let names: Vec<_> = scoped.suites.keys().map(String::as_str).collect();
        assert_eq!(names, ["alpha"]);
        println!("command edit selected {}", names.join(", "));

        let pipeline = format!("{BASE}\n[pipeline]\nchanged = true\n");
        let result = classify(BASE, &pipeline);
        assert!(result.is_err());
        println!("pipeline edit selected all suites");
    }
}
