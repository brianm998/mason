// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3290: the PROJECTS card lists every red problem as its own row, each with the state of
//! its fix. A red base (the CI watch's freeze, with its fix task open) and a failed release
//! build show together; the health line keeps naming the worst one. No timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectsView, ViewKind};
use support::lw::*;

const CFG: &str = "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn view_of(w: &W) -> ProjectsView {
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => p,
        other => panic!("no projects view: {other:?}"),
    }
}

#[test]
fn projects_view_lists_a_red_base_and_a_failed_release_together() {
    let w = world(CFG, &[]);
    let pid = *w
        .d
        .world()
        .unwrap()
        .projects
        .keys()
        .next()
        .expect("the project is registered");

    // A failed release build, and the numbers that make the card read as configured.
    for kind in [
        EventKind::ReleaseBuildCreated {
            project: pid,
            train: "app".into(),
            build: 1,
            version: "1.0.0".into(),
            tag: "v1.0.0-1".into(),
            base_sha: "abc".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        },
        EventKind::ReleaseOutcomeRecorded {
            project: pid,
            train: "app".into(),
            build: 1,
            outcome: ReleaseOutcome::FailedBeforeUpload,
            errors: vec!["build failed".into()],
        },
    ] {
        w.d.emit(kind).unwrap();
    }
    let mut snap = ProjectSnap::default();
    snap.trains.insert("app".into(), Snap::default());
    w.d.release_accounts().put("scratch", snap);

    // A red base: the CI watch's freeze, with its fix task still open.
    let fix = w.d.world().unwrap().tasks.len() as u64 + 100;
    w.d.store
        .set_ci_freeze("scratch", "CI red", Some(fix), 1000)
        .unwrap();

    let card = view_of(&w).cards.remove(0);
    let h = card.health.expect("a health");
    assert_eq!(h.level, "error");
    let kinds: Vec<&str> = h.problems.iter().map(|p| p.kind.as_str()).collect();
    assert_eq!(kinds, ["red_base", "release_failed"], "{h:?}");
    assert_eq!(h.line, "The base branch is red", "old clients read the worst");
    assert_eq!(h.problems[0].line, h.line);
    assert!(
        h.problems[1].line.starts_with("scratch app 1.0.0 build 1 failed: build failed ("),
        "{h:?}"
    );
    assert!(h.problems[1].open.starts_with("mason://release/"), "{h:?}");
    assert!(h.problems[1].key.starts_with("release:scratch:"), "{h:?}");
    // The fix task does not exist in the world, so nobody is on either problem yet.
    assert!(h.problems.iter().all(|p| p.fix_state == "none"), "{h:?}");
    assert_ne!(h.problems[0].key, h.problems[1].key);
}
