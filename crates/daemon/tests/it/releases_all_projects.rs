// SPDX-License-Identifier: GPL-3.0-or-later

//! #2588: the Releases view carries every project in `projects`; a single named project keeps
//! the old shape.

use crate::support::*;
use mason_daemon::releases::accounting::ProjectSnap;
use mason_daemon::releases::view::all_projects_releases;
use mason_daemon::views::Ctx;
use mason_engine::World;
use mason_protocol::{view::Body, SetupState, ViewKind};

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn entries_are_configured_setting_up_or_none() {
    let w = World::new();
    let v = all_projects_releases(
        &w,
        &names(&["a", "b", "c"]),
        |n| {
            match n {
                "a" => Some(ProjectSnap {
                    error: Some("broken".into()),
                    ..Default::default()
                }),
                // Read, and found no release.toml.
                "c" => Some(ProjectSnap::default()),
                _ => None,
            }
        },
        |n| (n == "b").then(|| vec![("repo", "doing".to_string())]),
    );
    assert!(v.project.is_empty() && v.trains.is_empty());
    let got: Vec<(&str, i32)> = v
        .projects
        .iter()
        .map(|p| (p.project.as_str(), p.setup))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a", SetupState::SetupConfigured as i32),
            ("b", SetupState::SetupSettingUp as i32),
            ("c", SetupState::SetupNone as i32),
        ]
    );
    assert_eq!(v.projects[1].trains.len(), 1);
    assert!(v.projects[2].trains.is_empty());
}

fn releases(ctx: &Ctx, project: &str) -> mason_protocol::ReleasesView {
    match ctx
        .view(ViewKind::Releases, project, 0, "", 0, 0)
        .unwrap()
        .body
    {
        Some(Body::Releases(r)) => r,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_view_fills_projects_for_no_project_and_honours_the_filter() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    // The daemon reads release state at start; wait for it so the state is settled.
    mason_daemon::releases::accounting::refresh(&d);
    let w = d.world().unwrap();
    let mut ctx = Ctx::new(&d, &w);
    let all = releases(&ctx, "");
    assert_eq!(all.projects.len(), 1);
    assert_eq!(all.projects[0].project, "scratch");
    assert_eq!(all.projects[0].setup, SetupState::SetupNone as i32);

    ctx.projects = names(&["nobody"]);
    assert!(
        releases(&ctx, "").projects.is_empty(),
        "the filter limits entries"
    );

    // Exactly one name: the old single-project shape.
    ctx.projects = names(&["scratch"]);
    let one = releases(&ctx, "");
    assert_eq!(one.project, "scratch");
    assert!(one.projects.is_empty());

    ctx.projects = vec![];
    let named = releases(&ctx, "scratch");
    assert_eq!(named.project, "scratch");
    assert!(named.projects.is_empty());
}
