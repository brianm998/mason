// SPDX-License-Identifier: GPL-3.0-or-later

//! A poll where nearly every asset of a repo rose by one is a probable scan: the downloads route
//! and the Releases card report it as `suspect` and keep it out of the 7/30 day counts.

use crate::support::lw::*;
use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::downloads::numbers;
use mason_daemon::releases::view::releases_view;
use mason_daemon::Daemon;
use mason_engine::{reduce_in_place, World};
use mason_store::DownloadRow;
use serde_json::Value;
use std::sync::Arc;

const DAY: u64 = 86_400_000;
const MON: u64 = 20_787 * DAY;
const T0: u64 = MON + 12 * 3_600_000;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

const REPO: &str =
    "[ci]\nkind = \"github-actions\"\nrepo = \"o/r\"\ntoken = \"env:MASON_TEST_NO_TOKEN\"\n";

fn get(d: &Arc<Daemon>, path: &str) -> Value {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
}

fn row(asset: u64, name: &str, release: u64, tag: &str, count: u64, seen: u64) -> DownloadRow {
    DownloadRow {
        project: "scratch".into(),
        repo: "o/r".into(),
        release_id: release,
        tag: tag.into(),
        // Noon UTC: the goldens name the date in the owner's zone, so midnight UTC would read as the day before west of Greenwich.
        published_at: MON - 20 * DAY + 12 * 3_600_000,
        asset_id: asset,
        asset_name: name.into(),
        count,
        seen_at: seen,
    }
}


fn row(asset: u64, name: &str, release: u64, tag: &str, count: u64, seen: u64) -> DownloadRow {
    DownloadRow {
        project: "scratch".into(),
        repo: "o/r".into(),
        release_id: release,
        tag: tag.into(),
        // Noon UTC: the goldens name the date in the owner's zone, so midnight UTC would read as the day before west of Greenwich.
        published_at: MON - 20 * DAY + 12 * 3_600_000,
        asset_id: asset,
        asset_name: name.into(),
        count,
        seen_at: seen,
    }
}

fn tracked_world() -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| REPO.to_string(),
        &[(".mason/release.toml", TRAIN)],
    )
}

fn mem_world() -> World {
    let mut w = World::new();
    for (at, kind) in [
        (
            100,
            EventKind::ProjectRegistered {
                project: ProjectId(1),
                name: "scratch".into(),
            },
        ),
        (
            1000,
            EventKind::ReleaseBuildCreated {
                project: ProjectId(1),
                train: "scratch".into(),
                build: 1,
                version: "1.0.0".into(),
                tag: "v1.0.0-1".into(),
                base_sha: "abc1234".into(),
                trigger: "owner".into(),
                previous_build: None,
                last_public: None,
                landed: 2,
                incoming: 1,
                log_path: String::new(),
            },
        ),
    ] {
        reduce_in_place(
            &mut w,
            &Event {
                at: Timestamp(at),
                kind,
            },
        )
        .unwrap();
    }
    w
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// Eight assets of one release, all first seen at T0, all up by 1 two days later.
fn seed_sweep(d: &Arc<Daemon>) {
    let first: Vec<DownloadRow> = (1..=8)
        .map(|i| row(i, &format!("a{i}.pkg"), 10, "v1.0.0-1", 10, T0))
        .collect();
    let second: Vec<DownloadRow> = (1..=8)
        .map(|i| row(i, &format!("a{i}.pkg"), 10, "v1.0.0-1", 11, T0 + 2 * DAY))
        .collect();
    d.store.record_download_snapshot(first).unwrap();
    d.store.record_download_snapshot(second).unwrap();
    d.store.set_downloads_polled("o/r", T0 + 3 * DAY).unwrap();
}

#[test]
fn the_downloads_route_reports_a_sweep_as_suspect() {
    let w = tracked_world();
    seed_sweep(&w.d);
    let route = get(&w.d, "/releases/downloads?project=scratch");
    assert_eq!(u(&route["suspect"]), 8);
    let rel = &route["releases"][0];
    assert_eq!(u(&rel["suspect"]), 8);
    assert_eq!(u(&rel["since_tracking"]), 8);
    assert_eq!((u(&rel["last_7d"]), u(&rel["last_30d"])), (0, 0));
    assert!(route["buckets"].as_array().unwrap().is_empty());
    assert_eq!(u(&rel["total"]), 88);
    let notes = route["notes"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n.as_str().unwrap().contains("8 downloads looked like a scan")),
        "{notes:?}"
    );
}

#[test]
fn the_card_summary_carries_suspect() {
    let w = tracked_world();
    seed_sweep(&w.d);
    let n = numbers(&w.d, "scratch").unwrap();
    let snap = ProjectSnap {
        trains: [("scratch".to_string(), Snap::default())].into(),
        downloads: Some(n),
        ..Default::default()
    };
    let v = releases_view(&mem_world(), "scratch", Some(snap));
    let card = v.trains[0].downloads.clone().unwrap();
    let route = get(&w.d, "/releases/downloads?project=scratch&train=scratch");
    assert_eq!(card.suspect, u(&route["suspect"]));
    assert_eq!(card.suspect, 8);
    assert_eq!((card.last_7d, card.last_30d), (0, 0));
    assert_eq!(card.total, 88);
    assert_eq!(card.daily_30.iter().sum::<u32>(), 0);
}
