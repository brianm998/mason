// SPDX-License-Identifier: GPL-3.0-or-later

//! s3879: a write to the known-red ledger judges a red batch again. What the ledger now holds is
//! no longer the batch's: with nothing left the split or the repair session stops and the batch
//! lands on its verified tree; with something left the hunt goes on with that alone. No repair is
//! started for a test the ledger holds.
//!
//! Events are ordered with marker files in the scratch root, which the check script waits on.

use crate::support::{self, lw::W, *};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::time::Duration;

/// `batch` is red with `bad` in the tree, `other` with `poison`. While `hold` exists, a tree with
/// only some of the batch's files (a probe of the search) says so in `probing` and waits.
const CHECK: &str = r#"
M="@M@"
n=0
if [ -e bad ]; then n=$((n+1)); fi
if [ -e right ]; then n=$((n+1)); fi
if [ -e poison ]; then n=$((n+1)); fi
if [ "$n" = 1 ] && [ -e "$M/hold" ]; then
    touch "$M/probing"
    i=0
    while [ ! -e "$M/release" ] && [ "$i" -lt 600 ]; do sleep 1; i=$((i+1)); done
fi
echo '1..2'
rc=0
if [ -e bad ] && [ ! -e repair ]; then echo 'not ok 1 - batch'; rc=1; else echo 'ok 1 - batch'; fi
if [ -e poison ]; then echo 'not ok 2 - other'; rc=1; else echo 'ok 2 - other'; fi
exit $rc
"#;

fn fixture(actions: Value, ladder: &str) -> W {
    let scratch = Scratch::new("true", json!({"turns": [actions]}));
    scratch.write_project("scratch", "true", "");
    let definition = r#"
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let landing = format!(
        "window = \"60s\"\nmax_size = 2\nfix_timeout = \"120s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\n[on_red]\nladder = {ladder}\n"
    );
    let root = scratch.root.path().display().to_string();
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", &landing),
            ("checks.sh", &CHECK.replace("@M@", &root)),
        ],
        "re-judge fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

/// A repair that would turn `batch` green.
fn repair() -> Value {
    json!([{"sh": "echo repaired > repair && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"}])
}

fn pair(w: &W, second: &str) -> (TaskId, TaskId) {
    (
        w.task("first task", &[("bad", "1")]),
        w.task("second task", &[(second, "2")]),
    )
}

fn marker(w: &W, name: &str) -> std::path::PathBuf {
    w.s.root.path().join(name)
}

fn touch(w: &W, name: &str) {
    std::fs::write(marker(w, name), "").unwrap();
}

fn quarantine_batch(w: &W) {
    w.d.store
        .put_quarantine("integration", "batch", "brian", u64::MAX / 4, "task #99", 1)
        .unwrap();
}

fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
}

fn finished(w: &W) -> bool {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .last()
        .is_some_and(|b| b.finished_at.is_some())
}

fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_ledger_entry_lands_a_batch_red_only_on_that_test() {
    let w = fixture(repair(), "[\"bisect\"]");
    touch(&w, "hold");
    let (a, b) = pair(&w, "right");
    wait_for("the search to be probing", 180, || {
        marker(&w, "probing").exists()
    });
    quarantine_batch(&w);
    touch(&w, "release");
    wait_for("both tasks to land", 180, || {
        w.landed(a) && w.landed(b) && finished(&w)
    });
    assert!(w.sent_back(a).is_none() && w.sent_back(b).is_none());
    assert!(w.on_main("bad") && w.on_main("right"));
    let note = batch(&w).note;
    assert!(
        note.contains("batch: known red, not yours (fix: task #99)"),
        "{note}"
    );
}

#[test]
fn a_ledger_entry_stops_a_fix_forward_on_that_test() {
    let pidfile = tempfile::tempdir().unwrap();
    let pid = pidfile.path().join("pid");
    let blocking = json!([{"sh": format!("echo $$ > {}; exec sleep 600", pid.display())}]);
    let w = fixture(blocking, "[\"fix\", \"bisect\"]");
    let (a, b) = pair(&w, "right");
    wait_for("the repair session to start", 180, || pid.exists());
    quarantine_batch(&w);
    wait_for("both tasks to land", 180, || {
        w.landed(a) && w.landed(b) && finished(&w)
    });
    let rows = outcomes(&w);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "stopped", "{rows:?}");
    assert!(w.d.store.batch_splits(batch(&w).id).unwrap().is_empty());
    assert!(!w.on_main("repair"));
}

#[test]
fn a_batch_with_another_red_keeps_hunting_only_that_one() {
    let w = fixture(repair(), "[\"bisect\"]");
    touch(&w, "hold");
    let (a, b) = pair(&w, "poison");
    wait_for("the search to be probing", 180, || {
        marker(&w, "probing").exists()
    });
    quarantine_batch(&w);
    touch(&w, "release");
    wait_for("the culprit to go back and the other to land", 180, || {
        w.landed(a) && w.sent_back(b).is_some() && finished(&w)
    });
    assert!(w.sent_back(a).is_none());
    assert!(w.on_main("bad") && !w.on_main("poison"));
    let note = batch(&w).note;
    assert!(
        note.contains("batch: known red, not yours (fix: task #99)"),
        "{note}"
    );
}

#[test]
fn fix_forward_never_starts_for_a_known_red() {
    let w = fixture(repair(), "[\"fix\", \"bisect\"]");
    // Held by the ledger, but recorded with another error: the red is still the batch's to
    // explain, and no repair is started for it.
    w.d.store
        .ledger_seen_red_with(
            "integration",
            "batch",
            "base",
            "abc",
            1,
            "an entirely different failure",
            "scratch",
            u64::MAX / 4,
        )
        .unwrap();
    let (a, b) = pair(&w, "right");
    wait_for("the culprit to go back and the other to land", 180, || {
        w.sent_back(a).is_some() && w.landed(b) && finished(&w)
    });
    // Not "no agent ran": `a`, once sent back, starts its own develop round at once.
    let note = batch(&w).note;
    assert!(
        note.contains("fix-forward skipped: every red test is known red"),
        "{note}"
    );
    assert!(outcomes(&w).is_empty(), "no repair session was started");
    assert!(!w.on_main("repair"));
}
