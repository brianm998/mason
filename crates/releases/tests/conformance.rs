// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine against a ReelVault tag list and first-parent log (docs/releases/pilots/reelvault.md).
//! The fixture says whether it was recorded or reconstructed; no network is used here.

use mason_releases::accounting::{landed, Commit};
use mason_releases::tags::parse_ls_remote;
use mason_releases::*;
use std::collections::BTreeMap;

const HISTORY: &str = include_str!("fixtures/reelvault-history.txt");
const ONE: &str = include_str!("fixtures/valid-reelvault.toml");
const TRAINS: &str = include_str!("fixtures/valid-reelvault-trains.toml");

fn sections() -> BTreeMap<String, Vec<String>> {
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur = String::new();
    for l in HISTORY.lines() {
        if let Some(n) = l.strip_prefix("## ") {
            cur = n.to_string();
        } else if !l.starts_with('#') {
            m.entry(cur.clone()).or_default().push(l.to_string());
        }
    }
    m
}

fn commits() -> Vec<Commit> {
    let mut out: Vec<Commit> = vec![];
    for l in &sections()["log"] {
        if let Some((sha, subject)) = l.split_once('\t') {
            let task = subject
                .split("/t")
                .nth(1)
                .and_then(|r| r.trim_end_matches('\'').parse().ok());
            out.push(Commit {
                sha: sha.into(),
                subject: subject.into(),
                files: vec![],
                task,
            });
        } else if !l.is_empty() {
            out.last_mut().unwrap().files.push(l.clone());
        }
    }
    out
}

fn expected(key: &str) -> String {
    sections()["expected"]
        .iter()
        .find_map(|l| l.strip_prefix(&format!("{key}: ")).map(String::from))
        .unwrap_or_else(|| panic!("no expected {key}"))
}

fn play_floor() -> u64 {
    let f = &sections()["play"][0];
    f.strip_prefix("floor: ").unwrap().parse().unwrap()
}

#[test]
fn last_public_default_version_and_build_follow_the_tag_list() {
    let mut t = parse(ONE).unwrap().trains.remove(0);
    t.build.floor = Some(play_floor());
    let p = plan(
        &t,
        &Facts {
            remote_tags: parse_ls_remote(&sections()["tags"].join("\n")),
            ..Default::default()
        },
    );
    assert_eq!(
        p.last_public.as_ref().unwrap().version,
        expected("last_public")
    );
    assert_eq!(p.default_version, Some(expected("default_version")));
    assert!(p.next_build > play_floor(), "{} <= floor", p.next_build);
}

/// A scope match written independently of the engine: a path prefix, minus `.md` files.
fn direct(scope: &[&str], md_excluded: bool, c: &Commit) -> bool {
    c.files.iter().any(|f| {
        scope.iter().any(|s| f.starts_with(&format!("{s}/")))
            && !(md_excluded && f.ends_with(".md"))
    })
}

fn summary(tasks: &[u64], untasked: usize) -> String {
    let t: Vec<String> = tasks.iter().map(u64::to_string).collect();
    format!("tasks={} untasked={untasked}", t.join(","))
}

#[test]
fn landed_counts_match_a_direct_scope_filter_and_the_recorded_values() {
    let log = commits();
    let cfg = parse(TRAINS).unwrap();
    let cases: [(&str, &[&str], bool); 3] = [
        ("desktop", &["desktop", "shared"], true),
        ("ios", &["ios", "shared"], false),
        ("android", &["android", "shared"], false),
    ];
    for (name, scope, md) in cases {
        let mut tasks: Vec<u64> = vec![];
        let mut untasked = 0;
        for c in log.iter().filter(|c| direct(scope, md, c)) {
            match c.task {
                Some(t) if !tasks.contains(&t) => tasks.push(t),
                Some(_) => {}
                None => untasked += 1,
            }
        }
        tasks.sort_unstable();
        let l = landed(cfg.train(name).unwrap(), &log);
        assert_eq!(
            summary(&l.tasks, l.untasked.len()),
            summary(&tasks, untasked),
            "{name}"
        );
        assert_eq!(
            summary(&l.tasks, l.untasked.len()),
            expected(&format!("train {name}")),
            "{name}"
        );
    }
    // The one-train fixture has no scope: every non-bump commit counts.
    let one = parse(ONE).unwrap().trains.remove(0);
    let l = landed(&one, &log);
    assert_eq!(
        summary(&l.tasks, l.untasked.len()),
        expected("train reelvault")
    );
}
