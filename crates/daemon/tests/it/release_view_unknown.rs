// SPDX-License-Identifier: GPL-3.0-or-later

//! A project whose release state has not been read yet is not reported as having no
//! release.toml: its PROJECTS card is `known == false` and its Releases view is
//! `SETUP_UNSPECIFIED`. `SETUP_NONE` is sent only after a refresh found no release.toml. The
//! window is shown by state, not by a clock: the test holds the refresh off and forgets the
//! snapshots, so the daemon's own start-up refresh cannot race it.

use crate::release_accounting::TRAIN;
use crate::support::lw::*;
use crate::support::*;
use mason_daemon::releases::accounting;
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectReleaseCard, SetupState, ViewKind};

const CFG: &str = "mode = \"direct\"\nwindow = \"30s\"\n";

fn card(w: &W) -> ProjectReleaseCard {
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => {
            p.cards.into_iter().next().unwrap().release.unwrap()
        }
        other => panic!("no projects view: {other:?}"),
    }
}

fn setup(w: &W) -> i32 {
    let world = w.d.world().unwrap();
    mason_daemon::releases::view::project_releases(
        &world,
        "scratch",
        w.d.release_accounts().get("scratch"),
        || None,
    )
    .setup
}

#[test]
fn a_project_with_release_toml_is_not_reported_unconfigured_before_the_first_refresh() {
    let w = world(CFG, &[(".mason/release.toml", TRAIN)]);
    let guard = w.d.release_accounts().pause();
    w.d.release_accounts().forget_all();
    let c = card(&w);
    assert!(!c.known);
    assert_eq!(setup(&w), SetupState::SetupUnspecified as i32);
    drop(guard);
    accounting::refresh(&w.d);
    let c = card(&w);
    assert!(c.known && c.configured);
    assert_eq!(setup(&w), SetupState::SetupConfigured as i32);
}

#[test]
fn a_project_without_release_toml_is_unconfigured_only_after_a_refresh() {
    let w = world(CFG, &[]);
    let guard = w.d.release_accounts().pause();
    w.d.release_accounts().forget_all();
    let c = card(&w);
    assert!(!c.known);
    assert_eq!(setup(&w), SetupState::SetupUnspecified as i32);
    drop(guard);
    accounting::refresh(&w.d);
    let c = card(&w);
    assert!(c.known && !c.configured);
    assert_eq!(setup(&w), SetupState::SetupNone as i32);
}

#[test]
fn the_daemon_schedules_a_release_refresh_at_start() {
    let w = world(CFG, &[(".mason/release.toml", TRAIN)]);
    wait_for("the card's release state is known", 60, || card(&w).known);
    assert!(card(&w).configured);
}
