// SPDX-License-Identifier: GPL-3.0-or-later

//! #3131: under `verify = "after"`, every task that qualifies to land alone goes in one batch
//! (one lint, one build, one push), and that batch goes through the alongside check like any
//! other. Real git and suites, as in `landing_verify_after.rs`; nothing here compares time.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn toml() -> String {
    toml_with("")
}

fn toml_with(extra: &str) -> String {
    format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nparallel = 4\nverify = \"after\"\n{extra}\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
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

/// Queue `n` tasks while the daemon drains, then let it form groups of at most two.
fn queued_and_landed(n: usize) -> (W, Vec<TaskId>) {
    // No limit on unproven groups (#4319): three may land before any verdict is in.
    let w = world_built(&toml_with("solo_max_size = 2\nmax_unproven = 0\n"), &[]);
    w.d.landing().set_draining(true);
    let tasks: Vec<TaskId> = (0..n)
        .map(|i| {
            let file = format!("d{i}/f.txt");
            let t = w.task(&format!("t{i}"), &[(file.as_str(), "1")]);
            // One at a time, so the queue order is the order of the ids.
            wait_for("the task to queue", 120, || {
                w.d.landing().queued(pid(&w)).contains(&t)
            });
            t
        })
        .collect();
    w.d.landing().set_draining(false);
    w.d.poke();
    wait_for("all to land", 600, || tasks.iter().all(|t| w.landed(*t)));
    (w, tasks)
}

/// The members of each group that landed alone, oldest group first.
fn groups(w: &W) -> Vec<Vec<u64>> {
    let mut rows = alone(w);
    rows.sort_by_key(|b| b.id);
    rows.iter()
        .map(|b| {
            let mut ids: Vec<u64> = b.tasks.split(',').map(|i| i.parse().unwrap()).collect();
            ids.sort_unstable();
            ids
        })
        .collect()
}

#[test]
fn a_solo_group_takes_at_most_its_limit_in_queue_order() {
    let (w, t) = queued_and_landed(3);
    assert_eq!(groups(&w)[0], [t[0].0, t[1].0], "{:?}", batches(&w));
}

#[test]
fn the_tasks_over_the_limit_form_the_next_group() {
    let (w, t) = queued_and_landed(5);
    let want = [vec![t[0].0, t[1].0], vec![t[2].0, t[3].0], vec![t[4].0]];
    assert_eq!(groups(&w), want, "{:?}", batches(&w));
}

fn landing_wait(w: &W, t: TaskId) -> Option<String> {
    let world = w.d.world().ok()?;
    let x = world.waits.get(&t)?;
    (x.class.as_deref() == Some("landing")).then(|| x.on.clone())
}

#[test]
fn a_task_over_the_limit_says_it_waits_while_the_group_runs() {
    let w = world_built(&toml_with("solo_max_size = 1\n"), &[]);
    let pidfile = w.s.root.path().join("build.pid");
    w.d.landing().set_draining(true);
    // The first lands alone, and its build hangs, so its group keeps running.
    let a = w.task(
        "first",
        &[
            ("a/one.txt", "1"),
            ("a/hang.build.alpha", pidfile.to_str().unwrap()),
        ],
    );
    wait_for("the first to queue", 120, || {
        w.d.landing().queued(pid(&w)).contains(&a)
    });
    let b = w.task("second", &[("b/two.txt", "2")]);
    wait_for("the second to queue", 120, || {
        w.d.landing().queued(pid(&w)).contains(&b)
    });
    w.d.landing().set_draining(false);
    w.d.poke();
    wait_for("the first group to be running", 240, || pidfile.exists());
    // A later task's wait is recorded by a look made while the group runs.
    let c = w.task("third", &[("c/three.txt", "3")]);
    wait_for("the third to name the batch", 120, || {
        landing_wait(&w, c).is_some_and(|on| on.contains("behind batch"))
    });
    assert_eq!(
        landing_wait(&w, b).as_deref(),
        Some("waiting for the next group")
    );
    if let Ok(p) = std::fs::read_to_string(&pidfile) {
        let _ = std::process::Command::new("/bin/kill")
            .arg(p.trim())
            .status();
    }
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
