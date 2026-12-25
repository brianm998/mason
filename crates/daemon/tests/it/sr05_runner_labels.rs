// SPDX-License-Identifier: GPL-3.0-or-later

//! SR-05 (decision 3686): every workflow job, and every runner the definition names, runs on a
//! known GitHub-hosted label. A custom label or a runner group is refused. The workflows are read
//! as text (the workspace has no YAML parser), so any form this does not understand is refused.

use std::path::{Path, PathBuf};

/// The hosted labels in use. Exact names, not `ubuntu-*`: a self-hosted runner can carry any
/// label, `macos-mine` included. Add a label here only when GitHub hosts it.
const HOSTED: &[&str] = &[
    "ubuntu-latest",
    "ubuntu-24.04",
    "ubuntu-24.04-arm",
    "macos-latest",
    "macos-14",
    "macos-15",
    "macos-15-intel",
    "windows-2022",
    // GitHub selects its Xcode 27 image by this label (.github/actionlint.yaml, s2754).
    "xcode-27",
];

/// The runner comes from a matrix in the same file, whose `os` values are checked.
const FROM_MATRIX: &str = "${{ matrix.os }}";
/// The runner comes from a dispatch input, so only a person or MASON with write access picks it.
const FROM_INPUT: &str = "${{ fromJSON(inputs.runs_on) }}";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(s)
}

fn hosted(label: &str) -> bool {
    HOSTED.contains(&unquote(label))
}

/// A label, or an inline list of labels.
fn all_hosted(value: &str) -> bool {
    match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        Some(list) => list.split(',').all(hosted),
        None => hosted(value),
    }
}

/// The events of the top-level `on:` block.
fn events(lines: &[&str]) -> Vec<String> {
    let Some(at) = lines.iter().position(|l| l.starts_with("on:")) else {
        return Vec::new();
    };
    let inline = lines[at]["on:".len()..].trim();
    if !inline.is_empty() {
        return vec![inline.to_string()];
    }
    lines[at + 1..]
        .iter()
        .take_while(|l| l.is_empty() || l.starts_with(' '))
        .filter(|l| l.starts_with("  ") && !l.starts_with("   ") && !l.trim().is_empty())
        .map(|l| l.trim().split(':').next().unwrap_or("").to_string())
        .collect()
}

/// What is wrong with the runners one workflow names; empty when nothing is.
fn problems(text: &str) -> Vec<String> {
    // Without comments.
    let lines: Vec<&str> = text
        .lines()
        .map(|l| {
            if l.trim_start().starts_with('#') {
                ""
            } else {
                l.split(" #").next().unwrap_or("").trim_end()
            }
        })
        .collect();
    let mut bad = Vec::new();
    let matrix = lines.iter().any(|l| l.contains(FROM_MATRIX));
    let mut os_lines = 0;
    for line in &lines {
        // `key: value`, `- key: value` or `- { key: value, ... }`.
        let item = line.trim_start();
        let item = item.strip_prefix("- ").unwrap_or(item).trim_start();
        let item = item.strip_prefix('{').unwrap_or(item).trim_start();

        if line.contains("runs-on") {
            let value = item.strip_prefix("runs-on:").map(str::trim);
            match value {
                Some(FROM_MATRIX) => {}
                Some(FROM_INPUT) => {
                    if events(&lines) != ["workflow_dispatch"] {
                        bad.push(format!("not dispatch-only, runner from an input: {line}"));
                    }
                }
                // An empty value is a block: a list, or a runner `group:` and `labels:`.
                Some(v) if all_hosted(v) => {}
                _ => bad.push(format!("runner not allowed: {line}")),
            }
        }
        if let Some(value) = item.strip_prefix("os:") {
            os_lines += 1;
            // In a flow mapping the value ends at the next key.
            let value = value.trim().trim_end_matches('}').trim_end();
            let value = match value.starts_with('[') {
                true => value,
                false => value.split(',').next().unwrap_or(""),
            };
            if !all_hosted(value) {
                bad.push(format!("matrix os not allowed: {line}"));
            }
        } else if matrix && (line.contains(" os:") || line.contains("{os:")) {
            bad.push(format!("write `os` as the first key of its line: {line}"));
        }
        // A job that calls another repository's workflow runs where that file says.
        if let Some(value) = item.strip_prefix("uses:").map(unquote) {
            if value.contains(".github/workflows/") && !value.starts_with("./") {
                bad.push(format!("reusable workflow from elsewhere: {line}"));
            }
        }
    }
    if matrix && os_lines == 0 {
        bad.push("runs on matrix.os with no `os:` values to check".into());
    }
    bad
}

#[test]
fn every_workflow_runs_on_an_allowed_hosted_runner() {
    let mut read = 0;
    let mut bad = Vec::new();
    for entry in std::fs::read_dir(root().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yml" | "yaml")
        ) {
            continue;
        }
        read += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        bad.extend(problems(&text).into_iter().map(|p| format!("{name}: {p}")));
    }
    assert!(read > 1, "no workflows read");

    // The runners MASON dispatches mason-run.yml with.
    let definition = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let mut runners = 0;
    for line in definition.lines().map(str::trim) {
        if line.starts_with('#') || !line.contains("runs_on") {
            continue;
        }
        runners += 1;
        let value = line
            .strip_prefix("runs_on")
            .and_then(|v| v.trim_start().strip_prefix('='))
            .map(|v| v.split('#').next().unwrap_or("").trim());
        if !value.is_some_and(all_hosted) {
            bad.push(format!(".mason/mason.toml: runner not allowed: {line}"));
        }
    }
    assert!(runners > 0, "no runs_on read");
    assert!(bad.is_empty(), "{}", bad.join("\n"));

    // The checker refuses what it is there to refuse.
    let job = |runs_on: &str| format!("jobs:\n  a:\n    runs-on:{runs_on}\n");
    for refused in [
        " self-hosted",
        " [self-hosted, linux]",
        " my-label",
        " macos-mine",
        " [ubuntu-latest, gpu]",
        "\n      group: ours",
        "\n      labels: ubuntu-latest",
        " { group: ours }",
        " ${{ vars.RUNNER }}",
    ] {
        assert!(!problems(&job(refused)).is_empty(), "accepted:{refused}");
    }
    let matrix = |os: &str| format!("    runs-on: {FROM_MATRIX}\n    matrix:\n{os}\n");
    for refused in [
        "        os: [ubuntu-latest, my-label]",
        "        include:\n          - { os: my-label, arch: a }",
        "        include:\n          - { arch: a, os: my-label }\n          - os: ubuntu-latest",
        "        os:\n          - ubuntu-latest",
        "        runner: [my-label]",
    ] {
        assert!(!problems(&matrix(refused)).is_empty(), "accepted:{refused}");
    }
    let input = |on: &str| format!("on:\n{on}jobs:\n  a:\n    runs-on: {FROM_INPUT}\n");
    assert!(problems(&input("  workflow_dispatch:\n")).is_empty());
    assert!(!problems(&input("  workflow_dispatch:\n  pull_request:\n")).is_empty());
    assert!(!problems("    uses: other/repo/.github/workflows/x.yml@main\n").is_empty());
}
