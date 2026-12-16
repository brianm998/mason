// SPDX-License-Identifier: GPL-3.0-or-later

//! #2812: while a testing pause is on, batches form at the pause's size, not landing.toml's
//! `max_size`, and a due `whole_every` forces nothing; once it ends the file applies again.
//! No timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::{landing, testing_pause, whole_every};
use support::lw::*;
use support::*;

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

const TOML: &str = "window = \"600s\"\nmax_size = 12\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\nwhole_every = { landings = 1 }\n";

fn forced(w: &W) -> Option<String> {
    let cfg = landing::read_config(&w.d, pid(w)).unwrap();
    let p = w.d.project(pid(w)).unwrap();
    whole_every::forced_reason(&w.d, p, &cfg, mason_daemon::daemon::now_ms())
}

#[test]
fn a_pause_sets_the_batch_size_and_suspends_whole_every_until_it_ends() {
    let checks = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - $1\"\n";
    let w = world(TOML, &[("checks.sh", checks)]);
    // The file's rule is due.
    assert!(forced(&w).is_some());

    let p = testing_pause::start_sized(
        &w.d,
        pid(&w),
        "landing",
        "until_empty",
        &[],
        2,
        "queue is long",
        &owner(&w),
        mason_daemon::daemon::now_ms(),
        2,
    )
    .unwrap();
    assert_eq!(p.batch_size, 2);
    assert_eq!(testing_pause::status_json(&w.d, pid(&w))["batch_size"], 2);
    assert!(forced(&w).is_none());

    // Two tasks form a batch at the pause's size although the file says 12 and the window is long.
    let t: Vec<TaskId> = (0..2)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    let formed = || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .find(|b| b.tasks.split(',').count() == 2 && b.note.contains("testing paused"))
    };
    wait_for_reporting(
        "a batch of two",
        120,
        || formed().is_some(),
        || {
            format!(
                "{:?} queued {:?}",
                w.d.store.batches(Some("scratch"), 10),
                w.d.landing().queued(pid(&w))
            )
        },
    );
    let b = formed().unwrap();
    assert!(b.note.contains("batches of 2, whole runs paused"), "{b:?}");
    let _ = t;

    // Ending it brings the file's rule back.
    testing_pause::end(&w.d, pid(&w), Some(&owner(&w)), "owner").unwrap();
    assert!(forced(&w).is_some());
}

#[test]
fn a_batch_size_outside_the_range_is_refused() {
    let w = world(TOML, &[]);
    for n in [0, testing_pause::MAX_BATCH + 1] {
        let r = testing_pause::start_sized(
            &w.d,
            pid(&w),
            "landing",
            "waiting",
            &[],
            1,
            "x",
            &owner(&w),
            mason_daemon::daemon::now_ms(),
            n,
        );
        assert_eq!(r.unwrap_err().0, 400);
    }
}
