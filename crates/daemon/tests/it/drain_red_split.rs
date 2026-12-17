// SPDX-License-Identifier: GPL-3.0-or-later

//! A self-update drain does not wait for a red batch that is only splitting (#3084).

use mason_daemon::update::{red_split_note, takeover_waits_for};

fn row(phase: &str, round: u64, at: u64) -> mason_store::BatchRow {
    mason_store::BatchRow {
        id: 1731,
        project: "a".into(),
        at,
        finished_at: None,
        phase: phase.into(),
        tasks: "1,2".into(),
        landed: String::new(),
        parked: String::new(),
        note: String::new(),
        head: String::new(),
        round,
        base_tip: String::new(),
    }
}

fn waits(b: &mason_store::BatchRow) -> bool {
    takeover_waits_for(b, &["a".to_string()], 100)
}

#[test]
fn a_red_splitting_batch_is_not_waited_for() {
    assert!(!waits(&row("red", 1, 50)));
}

#[test]
fn a_red_batch_in_a_later_round_is_not_waited_for() {
    assert!(!waits(&row("red", 4, 50)));
}

#[test]
fn a_promoting_batch_still_holds_the_drain() {
    assert!(waits(&row("promoting", 1, 50)));
    assert!(waits(&row("fixing", 2, 50)));
}

#[test]
fn a_verifying_round_two_batch_still_holds_the_drain() {
    assert!(waits(&row("verifying", 2, 50)));
}

#[test]
fn red_split_note_names_the_batch_and_says_it_is_not_waited_for() {
    assert_eq!(red_split_note(&[]), None);
    let n = red_split_note(&["a #1731 (red)".to_string()]).unwrap();
    assert!(n.contains("a #1731 (red)") && n.contains("not waited for"));
}
