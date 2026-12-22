// SPDX-License-Identifier: GPL-3.0-or-later

//! #3027: `[on_red] post_land_revert`. A post-land red pinned on one landing, reproduced on that
//! landing's commit and green on its parent, is reverted on the base and the task goes back to
//! development; any other red files "Fix or revert" as before; with the key off nothing is
//! reverted.
//!
//! Real git, real suites, the real coordinator, as in `landing_verify_after.rs`; no timing is
//! asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn toml(revert: bool) -> String {
    format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\
         [on_red]\npost_land_revert = {revert}\n"
    )
}

fn filed(w: &W, what: &str) -> usize {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::TaskFiled { title, .. } if title.contains(what)),
        )
        .count()
}

fn reopened(w: &W, t: TaskId) -> Option<String> {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .find_map(|e| match &e.event.kind {
            EventKind::Reopened { task, reason, .. } if *task == t => Some(reason.clone()),
            _ => None,
        })
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

#[test]
fn a_pinned_reproduced_culprit_is_reverted_and_sent_back() {
    let w = world_built(&toml(true), &[]);
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the revert", 300, || reopened(&w, bad).is_some());
    let reason = reopened(&w, bad).unwrap();
    assert!(reason.contains("reverted from"), "{reason}");
    assert!(!w.on_main("stale.a"), "the revert is on the base");
    assert!(!w.on_main("stale.b"));
    assert!(w
        .d
        .store
        .batches(Some("scratch"), 50)
        .unwrap()
        .iter()
        .any(|b| b.note.starts_with("revert of #")));
    wait_for("the hold to be absent", 60, || {
        w.d.landing().post_land_hold(pid(&w)).is_none()
    });
    assert_eq!(filed(&w, "Fix or revert"), 0);
}

#[test]
fn a_red_that_does_not_reproduce_files_fix_or_revert() {
    // `integration` is red on its first four invocations (the post-land run and its rerun, each
    // of which the suite judge repeats once when it is red) and green after (the confirmation
    // on the landing's own commit).
    let counter = std::env::temp_dir().join(format!(
        "postland-revert-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let flaky = format!(
        "#!/bin/sh\nc='{}'\nn=$(cat \"$c\" 2>/dev/null || echo 0)\necho $((n + 1)) > \"$c\"\n\
         echo 1..1\nif [ \"$n\" -lt 4 ]; then echo 'not ok 1 - integration (flaky)'; exit 1; fi\n\
         echo 'ok 1 - integration'\n",
        counter.display()
    );
    let w = world_built_tweaked(
        &toml(true),
        "",
        &[("flaky.sh", &flaky)],
        false,
        &|d| {
            // The post-land run runs what the landed range's impact picks (#3132): `a/**` also
            // picks `integration`, so the flaky suite is the one that runs for this landing.
            d.replacen(
                "\"a/**\" = [\"alpha\"]",
                "\"a/**\" = [\"alpha\", \"integration\"]",
                1,
            )
            .replacen(
                "command = \"sh checks.sh integration\"",
                "command = \"sh flaky.sh\"",
                1,
            )
        },
    );
    let t = w.task("lands", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the fix task", 300, || filed(&w, "Fix or revert") == 1);
    assert!(w.on_main("a/x.txt"), "nothing was reverted");
    assert!(reopened(&w, t).is_none());
    let _ = std::fs::remove_file(&counter);
}

#[test]
fn with_the_key_off_nothing_is_reverted() {
    let w = world_built(&toml(false), &[]);
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the fix task", 300, || filed(&w, "Fix or revert") == 1);
    assert!(w.on_main("stale.a"));
    assert!(reopened(&w, bad).is_none());
    // The daemon files the task before it writes the hold.
    wait_for("the hold to be set", 60, || {
        w.d.landing().post_land_hold(pid(&w)).is_some()
    });
    assert!(w.d.landing().post_land_hold(pid(&w)).is_some());
}
