// SPDX-License-Identifier: GPL-3.0-or-later

//! #2958: the landing card says why a batch or planned group is where it is. A batch is running
//! (a recorded one, as in `landing_stuck.rs`), two queued tasks are predicted to conflict with
//! its task, and a client-only task is queued too: the group's `kept_apart` names the running
//! batch, the batch's names the queued tasks, and the client-only group reads lane "clients".
//! Nothing is timed.

use crate::support;
use support::lw::*;
use support::wait_for;

const DEFINITION: &str = r#"schema = 1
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

[impact]
"crates/**" = ["cargo-workspace"]
"scripts/exit/**" = ["cargo-workspace"]
"docs/**" = ["cargo-workspace"]
"clients/swift/**" = ["swift-clients"]

[suite.cargo-workspace]
command = "sh checks.sh cargo-workspace"
parser = "tap"
min_tests = 1
level = "unit"

[suite.swift-clients]
command = "sh checks.sh swift-clients"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn a_predicted_conflict_shows_on_both_batches() {
    body(true)
}

#[test]
fn zz_plain_variant() {
    body(false)
}

fn body(defn: bool) {
    use std::io::Write;
    let mark = |m: &str| {
        let _ = writeln!(std::io::stderr(), "BADGES-MARK defn={defn} {m}");
    };
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(300));
        let _ = writeln!(std::io::stderr(), "BADGES-MARK watchdog fired");
        std::process::exit(1);
    });
    mark("start");
    let toml = "mode = \"direct\"\nwindow = \"600s\"\nmax_size = 5\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\", \"swift-clients\"]\n";
    let w = if defn {
        world(toml, &[(".mason/mason.toml", DEFINITION)])
    } else {
        world(toml, &[])
    };
    mark("world up");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    // Hold new batches back while the queue builds.
    w.d.landing().set_draining(true);
    let one = w.task("one", &[("crates/a/src/lib.rs", "// a\n")]);
    let two = w.task("two", &[("crates/b/src/lib.rs", "// b\n")]);
    let swift = if defn {
        w.task(
            "swift",
            &[
                ("clients/swift/App.swift", "// app\n"),
                ("docs/stages/s9001.md", "stage\n"),
                ("scripts/exit/s9001.sh", "true\n"),
            ],
        )
    } else {
        w.task("three", &[("crates/c/src/lib.rs", "// c\n")])
    };
    mark("tasks filed");
    wait_for("three queued", 60, || w.d.landing().queued(pid).len() == 3);

    // A batch that is running holds task 9999; both Rust tasks are predicted to conflict with it.
    mark("queued");
    mark(&format!("waits {:?}", mason_daemon::landing::queue_waits(&w.d, pid)));
    let _ = mason_daemon::landing::planned_groups(&w.d, pid);
    mark("planned before batch");
    let at = now();
    let batch = w.d.store.add_batch("scratch", "9999", at).unwrap();
    w.d.store
        .set_batch(batch, "merged", "", "", "", "", false, at)
        .unwrap();
    w.d.store.add_batch_step(batch, "suites", 1, at).unwrap();
    mark("batch added");
    let _ = mason_daemon::landing::planned_groups(&w.d, pid);
    mark("planned after batch");
    mason_daemon::landing::with_predict(&w.d, pid, |p| {
        p.note_pair(one.0, 9999, vec!["x.rs".into()]);
        p.note_pair(two.0, 9999, vec!["y.rs".into()]);
    });

    // The checks run in a closure so the cleanup below always runs: a daemon that is still
    // draining with a queue does not shut down.
    let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    mark("predicted");
    let world = w.d.world().unwrap();
    mark("world read");
    let groups = mason_daemon::landing::planned_groups(&w.d, pid);
    mark("planned_groups done");
    let x = mason_daemon::landing::plan_extras(&w.d, pid, &groups);
    mark(&format!("plan_extras done {:?}", x.from_running));
    let view = mason_daemon::views::Ctx::new(&w.d, &world).landing("");
    mark("view built");
    let card = view
        .cards
        .iter()
        .find(|c| c.project == "scratch")
        .expect("a card");
    let rust = card
        .planned
        .iter()
        .find(|g| g.tasks.contains(&one.0))
        .expect("the Rust group");
    assert_eq!(rust.lane, "rust");
    let named: Vec<u64> = rust
        .kept_apart
        .iter()
        .filter(|k| k.from_batch == batch && k.kind == "predicted")
        .map(|k| k.task)
        .collect();
    assert!(
        named.contains(&one.0) && named.contains(&two.0),
        "{:?}",
        rust.kept_apart
    );
    let text = &rust.kept_apart[0].text;
    assert!(
        text.contains("predicted conflict with #9999") && text.contains(&format!("batch #{batch}")),
        "{text}"
    );

    let line = card
        .batches
        .iter()
        .find(|b| b.id == batch)
        .expect("the batch line");
    let mut kept: Vec<u64> = line.kept_apart.iter().map(|k| k.task).collect();
    kept.sort_unstable();
    let mut want = vec![one.0, two.0];
    want.sort_unstable();
    assert_eq!(kept, want);

    let client = card
        .planned
        .iter()
        .find(|g| g.tasks.contains(&swift.0))
        .expect("the client-only group");
    if defn {
            assert_eq!(client.lane, "clients");
            assert_eq!(client.lane_text, "client-only");
        }
    }));
    // Leave nothing open for the daemon's shutdown to wait on: end the recorded batch, let the
    // queue land.
    w.d.store
        .set_batch(batch, "abandoned", "", "", "", "", true, now())
        .unwrap();
    w.d.landing().set_draining(false);
    w.d.landing().wake();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(240);
    while !(w.landed(one) && w.landed(two) && w.landed(swift)) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if let Err(e) = checked {
        std::panic::resume_unwind(e);
    }
}
