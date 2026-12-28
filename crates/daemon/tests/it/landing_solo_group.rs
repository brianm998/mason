// SPDX-License-Identifier: GPL-3.0-or-later

//! #3131: under `verify = "after"`, every task that qualifies to land alone goes in one batch
//! (one lint, one build, one push), and that batch goes through the alongside check like any
//! other. Real git and suites, as in `landing_verify_after.rs`; nothing here compares time.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nparallel = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn batches(w: &W) -> Vec<mason_store::BatchRow> {
    w.d.store.batches(Some("scratch"), 50).unwrap()
}

fn alone(w: &W) -> Vec<mason_store::BatchRow> {
    batches(w)
        .into_iter()
        .filter(|b| b.note.contains(mason_daemon::landing::LANDED_ALONE))
        .collect()
}

#[test]
fn tasks_that_qualify_alone_form_one_batch() {
    let w = world_built(&toml(), &[]);
    // Nothing forms while the daemon drains, so both tasks are queued when it resumes.
    w.d.landing().set_draining(true);
    let a = w.task("one", &[("a/one.txt", "1")]);
    let b = w.task("two", &[("b/two.txt", "2")]);
    wait_for("both tasks to queue", 120, || {
        w.d.landing().queued(pid(&w)).len() == 2
    });
    w.d.landing().set_draining(false);
    w.d.poke();
    wait_for("both to land", 300, || w.landed(a) && w.landed(b));
    let solo = alone(&w);
    assert_eq!(solo.len(), 1, "{:?}", batches(&w));
    let ids: Vec<&str> = solo[0].tasks.split(',').collect();
    assert_eq!(ids.len(), 2, "{:?}", solo[0].tasks);
}

#[test]
fn a_solo_batch_waits_for_a_running_batch_it_overlaps() {
    let w = world_built(&toml(), &[]);
    let root = w.s.root.path().to_path_buf();
    let pidfile = root.join("build.pid");
    // The first lands alone; its build hangs, so its batch keeps running.
    let a = w.task(
        "first",
        &[
            ("a/one.txt", "1"),
            ("a/hang.build.alpha", pidfile.to_str().unwrap()),
        ],
    );
    wait_for("the first batch to be running", 240, || pidfile.exists());
    // The second shares the `alpha` suite with it: it may not run alongside.
    let b = w.task("second", &[("a/two.txt", "2")]);
    wait_for("the second to be queued", 120, || {
        w.d.landing().queued(pid(&w)).contains(&b)
    });
    // It stays queued as long as the first runs: no second batch is formed for it.
    assert!(!w.landed(a) && !w.landed(b));
    assert_eq!(batches(&w).len(), 1, "{:?}", batches(&w));
    assert!(w.d.landing().queued(pid(&w)).contains(&b));
    // Free the hung build so the world shuts down cleanly.
    if let Ok(p) = std::fs::read_to_string(&pidfile) {
        let _ = std::process::Command::new("/bin/kill")
            .arg(p.trim())
            .status();
    }
}
