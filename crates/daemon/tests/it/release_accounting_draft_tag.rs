// SPDX-License-Identifier: GPL-3.0-or-later

//! Release accounting (#3063): a draft build's tag is not created until it is published, so the
//! counts start from the record's `base_sha` and never from the start of history.

use crate::release_accounting::{get, ids, land, tag, TRAIN};
use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::releases::accounting;
use mason_daemon::Daemon;
use std::sync::Arc;

fn record(d: &Arc<Daemon>, pid: ProjectId, version: &str, n: u64, base: &str, public: bool) {
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "scratch".into(),
        build: n,
        version: version.into(),
        tag: format!("v{version}-{n}"),
        base_sha: base.into(),
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    if public {
        d.emit(EventKind::ReleaseVisibilityChanged {
            project: pid,
            train: "scratch".into(),
            build: n,
            visibility: ReleaseVisibility::Public,
            observed: "published".into(),
        })
        .unwrap();
    }
}

fn head(repo: &std::path::Path) -> String {
    sh(repo, &["fetch", "-q", "origin"]);
    let out = std::process::Command::new("git")
        .args(["rev-parse", "origin/main"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn start() -> W {
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", TRAIN)],
    );
    mason_daemon::attention::pause(&w.d, "", "claims", "test", 3600).unwrap();
    w
}

#[test]
fn since_build_counts_from_a_drafts_commit_when_its_tag_is_missing() {
    let w = start();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let repo = &w.s.repo;
    land(repo, 90, "src/old.rs");
    land(repo, 91, "src/older.rs");
    land(repo, 92, "src/oldest.rs");
    tag(repo, "v1.0.0-1");
    record(&w.d, pid, "1.0.0", 1, &head(repo), true);
    land(repo, 101, "src/a.rs");
    // The draft: built from this commit, its tag never created.
    record(&w.d, pid, "1.0.1", 2, &head(repo), false);
    land(repo, 102, "src/b.rs");
    land(repo, 103, "src/c.rs");

    accounting::refresh(&w.d);
    let (code, v) = get(&w.d, "/releases/accounting?project=scratch");
    assert_eq!(code, 200, "{v}");
    let t = &v["trains"][0];
    let build = ids(&t["since_build"]["tasks"]);
    let public = ids(&t["since_public"]["tasks"]);
    assert_eq!(build, vec![102, 103], "{t}");
    assert_eq!(public, vec![101, 102, 103], "{t}");
    assert!(build.iter().all(|x| public.contains(x)));
}

#[test]
fn an_unresolvable_public_tag_does_not_count_all_history() {
    let w = start();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let repo = &w.s.repo;
    land(repo, 90, "src/old.rs");
    land(repo, 91, "src/older.rs");
    // A public record whose tag was never pushed.
    record(&w.d, pid, "1.0.0", 1, &head(repo), true);
    land(repo, 101, "src/a.rs");

    accounting::refresh(&w.d);
    let (code, v) = get(&w.d, "/releases/accounting?project=scratch");
    assert_eq!(code, 200, "{v}");
    let t = &v["trains"][0];
    assert_eq!(ids(&t["since_public"]["tasks"]), vec![101], "{t}");
    assert_eq!(ids(&t["since_build"]["tasks"]), vec![101], "{t}");
}
