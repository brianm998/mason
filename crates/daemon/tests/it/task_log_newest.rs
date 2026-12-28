// SPDX-License-Identifier: GPL-3.0-or-later

//! A task log over the limit keeps its newest part (task 3988). The long output is appended
//! to the journals of a landed task's first and last hosts.

use crate::support;
use mason_core::*;
use mason_daemon::http::{last_log_lines, logs_from, render_logs};
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use support::*;

const LIMIT: usize = 400_000;
const NOTE: &str = " bytes of earlier output left out)";

/// A landed task, and the journals of its hosts in the log's order.
fn landed() -> (Scratch, Arc<Daemon>, TaskId, Vec<PathBuf>) {
    let s = Scratch::new("true", happy_script());
    let d = s.start_with(|c| {
        c.host_grace = std::time::Duration::from_secs(24 * 3600);
        c.sweep_interval = std::time::Duration::from_secs(3600);
    });
    let t = file_task(&d, "Lands");
    wait_state(&d, t, State::Landed, 60);
    wait_for("the job", 15, || d.job_count() == 0);
    let journals: Vec<PathBuf> = render_logs(&d, t.0)
        .lines()
        .filter(|l| l.starts_with("=== step run "))
        .filter_map(|l| l.split_once('[')?.1.split_once(']'))
        .map(|(id, _)| d.cfg.hosts_dir().join(id).join("journal"))
        .collect();
    assert!(journals.len() >= 2, "{journals:?}");
    (s, d, t, journals)
}

/// Append numbered lines of about `bytes` in all, and return them.
fn append(journal: &PathBuf, tag: &str, bytes: usize) -> String {
    let mut text = String::new();
    let mut n = 0;
    while text.len() < bytes {
        text.push_str(&format!("{tag} {n} é password: hunter2hunter2 end\n"));
        n += 1;
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(journal)
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
    text.replace("hunter2hunter2", "[secret]")
}

/// The bytes the first line says were left out, and the text after it.
fn split_note(text: &str) -> (usize, &str) {
    let (note, rest) = text.split_once('\n').unwrap();
    let n = note.strip_prefix('(').and_then(|n| n.strip_suffix(NOTE));
    (n.expect(note).parse().unwrap(), rest)
}

#[test]
fn a_long_log_keeps_its_newest_part_and_says_what_was_cut() {
    let (_s, d, t, journals) = landed();
    append(&journals[0], "old", 500_000);
    let new = append(journals.last().unwrap(), "new", 100_000);

    let (text, next) = logs_from(&d, t.0, 0);
    let (omitted, rest) = split_note(&text);
    assert_eq!(omitted + rest.len(), next);
    assert!(
        rest.len() <= LIMIT && rest.len() > LIMIT - 100,
        "{}",
        rest.len()
    );
    assert!(rest.ends_with(&new), "the newest output is shown, in order");
    // It starts on a whole line, so no character and no redacted value is cut.
    assert!(rest.starts_with("old "), "{}", &rest[..60]);
    assert!(!text.contains("hunter2"));
}

#[test]
fn following_a_long_log_neither_repeats_nor_skips() {
    let (_s, d, t, journals) = landed();
    let last = journals.last().unwrap();
    append(&journals[0], "old", 500_000);
    let (_, mut next) = logs_from(&d, t.0, 0);
    assert_eq!(logs_from(&d, t.0, next), (String::new(), next));

    // Each poll moves the kept part's start and gives exactly what was added.
    for tag in ["one", "two"] {
        let added = append(last, tag, 50_000);
        let (text, after) = logs_from(&d, t.0, next);
        assert_eq!(text, added);
        assert_eq!(after, next + added.len());
        next = after;
    }

    // More than the limit between two polls: the gap is said, not hidden.
    let added = append(last, "burst", 600_000);
    let (text, after) = logs_from(&d, t.0, next);
    let (omitted, rest) = split_note(&text);
    assert_eq!(after, next + added.len());
    assert_eq!(next + omitted + rest.len(), after);
    assert!(added.ends_with(rest));
}

#[test]
fn the_log_tail_of_a_long_task_is_its_newest_lines() {
    let (_s, d, t, journals) = landed();
    append(&journals[0], "old", 500_000);
    let new = append(journals.last().unwrap(), "new", 5_000);
    let want: Vec<&str> = new.lines().collect();
    let want = want[want.len() - 40..].join("\n");

    assert_eq!(last_log_lines(&d, t.0, 40), want);
    let w = d.world().unwrap();
    let detail = Ctx::new(&d, &w).task_detail(t.0).unwrap();
    assert_eq!(detail.log_tail, want);
}
