// SPDX-License-Identifier: GPL-3.0-or-later

//! #3309: `provider_view` shows one account's tier mapping with each cell's source, the projects
//! that override a cell, and the adapter's models strongest first.

use crate::support::*;
use mason_definition::tiers::{Level, Mapping, Tier};

fn view(s: &Scratch) -> mason_protocol::ProviderModelsView {
    let d = s.start();
    mason_daemon::tiermap::provider_view(&d, "claude").expect("the claude account exists")
}

fn row<'a>(
    v: &'a mason_protocol::ProviderModelsView,
    tier: &str,
    level: &str,
) -> &'a mason_protocol::ProviderModelRow {
    v.rows
        .iter()
        .find(|r| r.tier == tier && r.level == level)
        .unwrap_or_else(|| panic!("no row {tier} {level}"))
}

#[test]
fn provider_models_view_matches_builtin_without_a_file() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let v = view(&s);
    assert_eq!(v.adapter, "claude");
    assert!(!v.shared && v.shared_text.is_empty());
    let b = Mapping::builtin("claude");
    for t in Tier::ALL {
        for l in Level::ALL {
            let want = b.entry(t, l);
            let r = row(&v, t.name(), l.name());
            assert_eq!(r.model, want.model.unwrap_or_default());
            assert_eq!(r.effort, want.effort.unwrap_or_default());
            assert_eq!(r.source, "built-in");
            assert!(r.overrides.is_empty());
        }
    }
    // Nine cells plus the two diagnosis rows.
    assert_eq!(v.rows.len(), 11);
    assert!(v.rows.iter().all(|r| r.source == "built-in"));
    assert_eq!(row(&v, "diagnose", "").source, "built-in");
    assert_eq!(row(&v, "repeat_diagnose", "").source, "built-in");
}

#[test]
fn provider_models_view_names_provider_file_and_project_override_sources() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    std::fs::create_dir_all(s.config_dir.join("providers")).unwrap();
    std::fs::write(
        s.config_dir.join("providers/claude.toml"),
        "[deep]\nlow = { model = \"opus\", effort = \"low\" }\n",
    )
    .unwrap();
    s.write_project(
        "star",
        "true",
        "[provider.claude.light]\nlow = { model = \"sonnet\" }\n",
    );
    let v = view(&s);
    let deep = row(&v, "deep", "low");
    assert_eq!((deep.model.as_str(), deep.effort.as_str()), ("opus", "low"));
    assert_eq!(deep.source, "provider file");
    assert!(deep.overrides.is_empty());
    let light = row(&v, "light", "low");
    assert_eq!(light.model, "haiku");
    assert_eq!(light.source, "built-in");
    assert_eq!(light.overrides.len(), 1);
    assert_eq!(
        (
            light.overrides[0].project.as_str(),
            light.overrides[0].model.as_str()
        ),
        ("star", "sonnet")
    );
}

#[test]
fn provider_models_view_lists_claude_models_strongest_first() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let v = view(&s);
    let names: Vec<&str> = v.models.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(names, ["opus", "sonnet", "haiku"]);
    assert!(v.models.iter().all(|m| !m.cli_default));
}
