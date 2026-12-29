// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! s3729 (#3751): the exit scripts that only searched the repository's text, only called another
//! script or gate, or checked nothing are gone. Each is in `docs/exit-scripts/converted.tsv` with a
//! `lint.toml` row or the reason it was dropped. The further tests here are the checks of those
//! scripts that a table row cannot express and that read named files only; the ones that walk the
//! tree are `scripts/check-shrunk-scripts.py`, a row of `repo-scan`. Runs the census and one
//! helper of s22.sh.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn no_exit_script_only_searches_repository_text() {
    // The classifier itself, not the committed census, which could be stale.
    let out = Command::new("python3")
        .args(["-I", "docs/exit-scripts/exit-census.py"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let census = String::from_utf8(out.stdout).unwrap();
    let left: Vec<&str> = census
        .lines()
        .filter(|l| matches!(l.split('\t').nth(1), Some("text-lint" | "wrapper" | "dead")))
        .collect();
    assert!(
        left.is_empty(),
        "a text check belongs in docs/exit-scripts/lint.toml, not in a script: {left:#?}"
    );
}

#[test]
fn every_removed_script_names_its_replacement_or_reason() {
    let ids: BTreeSet<String> = read("docs/exit-scripts/lint.toml")
        .lines()
        .filter_map(|l| l.strip_prefix("id = \"")?.strip_suffix('"'))
        .map(str::to_string)
        .collect();
    let mut outcomes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for l in read("docs/exit-scripts/converted.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .skip(1)
    {
        let f: Vec<&str> = l.split('\t').collect();
        assert_eq!(f.len(), 4, "{l}");
        let (script, outcome, what) = (f[0], f[2], f[3]);
        assert!(!what.trim().is_empty(), "{l}");
        match outcome {
            "row" => assert!(ids.contains(what), "{script}: no lint row {what}"),
            "dropped" | "kept" => {}
            other => panic!("{script}: unknown outcome {other}"),
        }
        outcomes
            .entry(script.to_string())
            .or_default()
            .insert(outcome.to_string());
    }
    let mut removed = 0;
    for (script, o) in &outcomes {
        let there = root().join("scripts/exit").join(script).exists();
        if o.contains("kept") {
            assert!(there, "{script} is listed as kept but is gone");
        } else {
            assert!(!there, "{script} is listed as removed but still exists");
            removed += 1;
        }
    }
    assert_eq!(
        removed, 155,
        "a removed script has lost its lines in the table"
    );
}

#[test]
fn every_readme_link_target_exists() {
    let readme = read("README.md");
    for part in readme.split("](").skip(1) {
        let link = part.split(')').next().unwrap();
        let path = link.split('#').next().unwrap();
        if path.is_empty() || path.contains("://") {
            continue;
        }
        assert!(root().join(path).exists(), "README.md links to {link}");
    }
}

#[test]
fn the_social_card_is_1280_by_640() {
    let png = std::fs::read(root().join("docs/images/social_card.png")).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let at = |i: usize| u32::from_be_bytes(png[i..i + 4].try_into().unwrap());
    assert_eq!((at(16), at(20)), (1280, 640));
}

#[test]
fn a_root_design_md_stays_a_pointer() {
    let text = std::fs::read_to_string(root().join("DESIGN.md")).unwrap_or_default();
    assert!(text.lines().count() <= 5, "the design is docs/DESIGN.md");
}

#[test]
fn the_pinned_keys_agree() {
    let pin = |text: &str, before: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(before))
            .and_then(|l| l.split('"').next())
            .unwrap_or_else(|| panic!("no line starts with {before}"))
            .to_string()
    };
    let sh = pin(&read("scripts/install.sh"), "PINNED_PUBKEY=\"");
    let rs = pin(
        &read("crates/daemon/src/release.rs"),
        "pub const PINNED_PUBKEY: &str = \"",
    );
    assert_eq!(sh, rs, "install.sh and release.rs pin different keys");
    assert_eq!(sh.len(), 56, "{sh}");
}

/// Section 3 of s22.sh reads what the review filed. It must first wait, once, for the whole review:
/// the first proposal appears before the refusals are written (was s1431).
#[test]
fn s22_reads_the_review_only_after_it_completed() {
    let text = read("scripts/exit/s22.sh");
    let section = text
        .split_once("echo \"== 3.")
        .and_then(|(_, rest)| rest.split_once("echo \"== 4."))
        .expect("s22.sh has no section 3")
        .0;
    let wait = section
        .find("wait_for 60 \"the review to complete\" review_done")
        .expect("section 3 does not wait 60 s for the review to complete");
    for later in ["refused=$(find", "analyst-refused.txt", "m health"] {
        let at = section
            .rfind(later)
            .unwrap_or_else(|| panic!("section 3 no longer has: {later}"));
        assert!(
            wait < at,
            "section 3 has `{later}` before the review completed"
        );
    }
    assert_eq!(section.matches("wait_for ").count(), 1, "one wait");
    assert!(!section.contains("|| true"), "section 3 hides a failure");
    assert!(
        !section
            .lines()
            .any(|l| l.trim_start().starts_with("sleep ")),
        "section 3 sleeps"
    );

    let done = section
        .lines()
        .find(|l| l.starts_with("review_done()"))
        .expect("section 3 has no review_done");
    let holds = |reply: &str| {
        Command::new("bash")
            .arg("-c")
            .arg(format!(
                "m() {{ printf '%s\\n' \"$REPLY_TEXT\"; }}\n{done}\nreview_done"
            ))
            .env("REPLY_TEXT", reply)
            .output()
            .unwrap()
            .status
            .success()
    };
    for reply in [
        "{}",
        "{\"last\": null}",
        "{\"last\": {\"task\": 1}}",
        "not json",
    ] {
        assert!(!holds(reply), "review_done holds for: {reply}");
    }
    assert!(holds(
        "{\"last\": {\"task\": 1, \"completed\": 1700000000000}}"
    ));
}
