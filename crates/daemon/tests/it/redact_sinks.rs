// SPDX-License-Identifier: GPL-3.0-or-later

//! One shared secret redactor on every stored and served sink (task 2415). An agent that says
//! secrets and a test step that prints them leave none behind: not in the archived journal, the
//! task's `.log` files, the logs page or the progress messages; the marker is there instead.
//! The secrets are built at runtime from pieces, so no source line is shaped like one.

use crate::support;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::hostarchive::pass;
use mason_daemon::http::render_logs;
use serde_json::json;
use std::path::Path;
use support::*;

const DAY: u64 = 86_400_000;

/// The pieces that must not survive, and the text that carries them, one per line.
fn leaks() -> (Vec<String>, Vec<String>) {
    let head = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let foot = ["-----END ", "PRIVATE KEY-----"].concat();
    let body = ["MIIEvQIBADANBgkqhkiG9w0", "BAQEFAASCBKcwggSj"].concat();
    let cred = ["fake-tok", "en-123"].concat();
    let url = format!("https://x:{cred}@example.invalid/repo.git");
    let jwt = [
        "ey",
        "JhbGciOiJIUzI1NiJ9.",
        "eyJzdWIiOiJmYWtlIn0.",
        "ZmFrZXNpZw",
    ]
    .concat();
    let pat = ["github", "_pat_", &"A1b2C3d4E5".repeat(4)].concat();
    let lines = vec![head, body.clone(), foot, url, jwt.clone(), pat.clone()];
    (vec![body, cred, jwt, pat], lines)
}

fn files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files_under(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn secrets_an_agent_says_and_a_test_prints_are_kept_nowhere() {
    let (pieces, lines) = leaks();
    // The agent says them in a message; the test step prints them.
    let say = lines.join("\n");
    let printed = format!(
        "printf '%s\\n' {}",
        lines
            .iter()
            .map(|l| format!("'{l}'"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let develop = json!([
        {"say": say},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        &printed,
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    let d = s.start_with(|c| {
        c.host_grace = std::time::Duration::from_secs(24 * 3600);
        c.retention_days = 10;
        c.sweep_interval = std::time::Duration::from_secs(3600);
    });
    let t = file_task(&d, "Leaks");
    wait_state(&d, t, State::Landed, 60);
    wait_for("the job", 15, || d.job_count() == 0);

    // Before the archive: the logs page already serves the live journals redacted.
    let live = render_logs(&d, t.0);
    for p in &pieces {
        assert!(!live.contains(p.as_str()), "the live logs page has {p}");
    }
    assert!(live.contains("[secret]"), "{live}");

    // The archive sweep moves the closed hosts, taking the secrets out of their journals.
    let w = d.world().unwrap();
    let r = pass(&d.cfg, &w, now_ms() + 2 * DAY);
    assert_eq!(r.failed, 0, "{r:?}");
    assert!(!r.moved.is_empty(), "{r:?}");

    let clean = |what: &str, text: &str| {
        for p in &pieces {
            assert!(!text.contains(p.as_str()), "{what} still has {p}");
        }
    };
    // The archived journals, and the task's `.log` files.
    let mut journals = vec![];
    files_under(&d.cfg.archived_hosts_dir(t.0), &mut journals);
    journals.retain(|p| p.file_name().is_some_and(|n| n == "journal"));
    assert!(!journals.is_empty());
    let mut marked_journal = false;
    for j in &journals {
        let text = std::fs::read_to_string(j).unwrap_or_default();
        clean(&j.display().to_string(), &text);
        marked_journal |= text.contains("[secret]");
    }
    assert!(marked_journal, "an archived journal holds the marker");
    let mut logs = vec![];
    for e in std::fs::read_dir(d.cfg.task_dir(t.0)).unwrap().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "log") {
            logs.push(p);
        }
    }
    let mut marked_log = false;
    for l in &logs {
        let text = std::fs::read_to_string(l).unwrap_or_default();
        clean(&l.display().to_string(), &text);
        marked_log |= text.contains("[secret]");
    }
    assert!(marked_log, "a task log holds the marker: {logs:?}");

    // The logs page, and the progress messages.
    let page = render_logs(&d, t.0);
    clean("the logs page", &page);
    assert!(page.contains("[secret]"), "{page}");
    for p in d.progress_of_task(t) {
        clean("a progress message", &p.message);
    }
}
