// SPDX-License-Identifier: GPL-3.0-or-later

//! The setup-session rehearsal on a synthesized ReelVault-shaped snapshot.

use mason_releases::rehearsal::{check, parse_snapshot};

const LIKE: &str = include_str!("fixtures/reelvault-like.snapshot");
const FIXED: &str = include_str!("fixtures/reelvault-fixed.snapshot");

#[test]
fn reelvault_like_finds_every_item() {
    let f = check(&parse_snapshot(LIKE).unwrap());
    let ids: Vec<&str> = f.iter().map(|x| x.id).collect();
    let want: Vec<String> = (1..=13).map(|n| format!("R{n}")).collect();
    assert_eq!(ids, want.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(f.iter().all(|x| !x.evidence.is_empty()));
}

#[test]
fn existing_tasks_are_linked_not_refiled() {
    let f = check(&parse_snapshot(LIKE).unwrap());
    let get = |id: &str| f.iter().find(|x| x.id == id).unwrap();
    for id in ["R1", "R2"] {
        assert_eq!(get(id).linked_task, Some(1680));
        assert!(!get(id).new);
    }
    assert_eq!(get("R6").linked_task, Some(1681));
    assert!(!get("R6").new);
    let new: Vec<&str> = f.iter().filter(|x| x.new).map(|x| x.id).collect();
    assert_eq!(new.len(), 10);
    assert!(!new.contains(&"R1") && !new.contains(&"R2") && !new.contains(&"R6"));
}

#[test]
fn control_snapshot_is_clean() {
    assert!(check(&parse_snapshot(FIXED).unwrap()).is_empty());
}

#[test]
fn a_bad_line_names_its_number() {
    let e = parse_snapshot("a: b\nnonsense\n").unwrap_err();
    assert!(e.starts_with("line 2"), "{e}");
}
