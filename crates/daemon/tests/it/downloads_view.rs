// SPDX-License-Identifier: GPL-3.0-or-later

//! The DOWNLOADS view and the download fields of the RELEASES and RELEASE views (release-
//! downloads D4, decision 1858): scripted snapshot rows are built into views and compared with
//! the goldens in `schemas/golden/downloads/`, which are reviewed by hand and written by no
//! test; the figures are compared with `GET /releases/downloads` for the same rows.

use crate::support::lw::*;
use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::downloads::{downloads_view, numbers};
use mason_daemon::releases::view::{release_view_with, releases_view};
use mason_daemon::Daemon;
use mason_engine::{reduce_in_place, World};
use mason_protocol::{
    decode_server, encode_server, server_message, view::Body, Encoding, ServerMessage, View,
    ViewUpdate,
};
use mason_store::DownloadRow;
use serde_json::Value;
use std::sync::Arc;

const DAY: u64 = 86_400_000;
// 2026-11-30 00:00 UTC, a Monday.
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

fn tracked_world() -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| REPO.to_string(),
        &[(".mason/release.toml", TRAIN)],
    )
}

/// Two releases of the train and one CI release, tracked from T0 to T0 + 3 days.
fn seed_tracked(d: &Arc<Daemon>) {
    d.store
        .record_download_snapshot(vec![
            row(1, "app.pkg", 10, "v1.0.0-1", 100, T0),
            row(2, "app.exe", 10, "v1.0.0-1", 40, T0),
            row(3, "data.bin", 12, "test-data", 70, T0),
        ])
        .unwrap();
    d.store
        .record_download_snapshot(vec![
            row(1, "app.pkg", 10, "v1.0.0-1", 106, T0 + 2 * DAY),
            row(9, "app2.deb", 11, "v1.1.0-1", 5, T0 + 2 * DAY),
        ])
        .unwrap();
    d.store.set_downloads_polled("o/r", T0 + 3 * DAY).unwrap();
}

/// One release seen twice within a day.
fn seed_one_day(d: &Arc<Daemon>) {
    d.store
        .record_download_snapshot(vec![row(1, "app.pkg", 10, "v1.0.0-1", 10, T0)])
        .unwrap();
    d.store
        .record_download_snapshot(vec![row(1, "app.pkg", 10, "v1.0.0-1", 13, T0 + 3_600_000)])
        .unwrap();
    d.store
        .set_downloads_polled("o/r", T0 + 4 * 3_600_000)
        .unwrap();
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

fn view(b: Body) -> View {
    View { body: Some(b) }
}

fn cases() -> Vec<(&'static str, Value)> {
    let mut out = vec![];
    // 1. No GitHub repo: the project names none, so the numbers are unset.
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    out.push((
        "no-repo",
        serde_json::to_value(view(Body::Downloads(downloads_view(
            &w.d, "scratch", "", false,
        ))))
        .unwrap(),
    ));
    // 2. Tracked history with the CI release hidden.
    let w = tracked_world();
    seed_tracked(&w.d);
    out.push((
        "tracked-hidden-other",
        serde_json::to_value(view(Body::Downloads(downloads_view(
            &w.d, "scratch", "day", false,
        ))))
        .unwrap(),
    ));
    // 3. Tracked for one day only.
    let w = tracked_world();
    seed_one_day(&w.d);
    out.push((
        "one-day",
        serde_json::to_value(view(Body::Downloads(downloads_view(
            &w.d, "scratch", "week", false,
        ))))
        .unwrap(),
    ));
    // 4. A RELEASE with per-asset counts (and the card beside it).
    let w = tracked_world();
    seed_tracked(&w.d);
    let n = numbers(&w.d, "scratch");
    assert!(n.is_some());
    let m = mem_world();
    let snap = ProjectSnap {
        trains: [("scratch".to_string(), Snap::default())].into(),
        downloads: n.clone(),
        ..Default::default()
    };
    let mut o = serde_json::Map::new();
    o.insert(
        "releases".into(),
        serde_json::to_value(view(Body::Releases(releases_view(
            &m,
            "scratch",
            Some(snap),
        ))))
        .unwrap(),
    );
    o.insert(
        "release".into(),
        serde_json::to_value(view(Body::Release(release_view_with(
            &m,
            1,
            5_000,
            n.as_ref(),
        ))))
        .unwrap(),
    );
    out.push(("build-assets", Value::Object(o)));
    out
}

fn golden(name: &str) -> Value {
    let path = format!(
        "{}/../../schemas/golden/downloads/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn goldens_match_and_round_trip() {
    let mut wrong = vec![];
    for (name, got) in cases() {
        if got != golden(name) {
            wrong.push(format!(
                "the {name} views differ from schemas/golden/downloads/{name}.json; got:\n{}",
                serde_json::to_string_pretty(&got).unwrap()
            ));
            continue;
        }
        let vals: Vec<&Value> = if name == "build-assets" {
            got.as_object().unwrap().values().collect()
        } else {
            vec![&got]
        };
        for val in vals {
            let v: View = serde_json::from_value(val.clone()).unwrap();
            assert_eq!(&serde_json::to_value(&v).unwrap(), val, "{name}: json");
            let m = ServerMessage {
                body: Some(server_message::Body::View(ViewUpdate {
                    seq: 1,
                    view: Some(v),
                })),
            };
            let bytes = encode_server(&m, Encoding::Protobuf);
            assert_eq!(
                decode_server(&bytes, Encoding::Protobuf).unwrap(),
                m,
                "{name}: protobuf"
            );
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a number: {v}"))
}

#[test]
fn downloads_view_equals_the_route() {
    let w = tracked_world();
    seed_tracked(&w.d);
    for by in ["day", "week", "month"] {
        for other in [false, true] {
            let route = get(
                &w.d,
                &format!(
                    "/releases/downloads?project=scratch&by={by}{}",
                    if other { "&other=1" } else { "" }
                ),
            );
            let v = downloads_view(&w.d, "scratch", by, other);
            assert_eq!(v.by, by);
            assert_eq!(v.as_of_ms, u(&route["as_of"]));
            assert_eq!(v.tracking_since, route["tracking_since"].as_str().unwrap());
            assert_eq!(v.before_tracking, u(&route["before_tracking"]));
            let p = v.platforms.unwrap();
            for (k, n) in [
                ("macos", p.macos),
                ("windows", p.windows),
                ("linux", p.linux),
                ("other", p.other),
            ] {
                assert_eq!(n, u(&route["platforms"][k]), "{k}");
            }
            let rels = route["releases"].as_array().unwrap();
            assert_eq!(v.releases.len(), rels.len());
            for (a, b) in v.releases.iter().zip(rels) {
                assert_eq!(a.tag, b["tag"].as_str().unwrap());
                assert_eq!(a.total, u(&b["total"]));
                assert_eq!(a.before_tracking, u(&b["before_tracking"]));
                assert_eq!(a.since_tracking, u(&b["since_tracking"]));
                assert_eq!(a.last_7d, u(&b["last_7d"]));
                assert_eq!(a.last_30d, u(&b["last_30d"]));
                assert_eq!(a.assets.len(), b["assets"].as_array().unwrap().len());
            }
            let bs = route["buckets"].as_array().unwrap();
            assert_eq!(v.buckets.len(), bs.len());
            for (a, b) in v.buckets.iter().zip(bs) {
                assert_eq!(a.start, b["start"].as_str().unwrap());
                assert_eq!(a.total, u(&b["total"]));
                assert_eq!(a.macos, u(&b["macos"]));
                assert_eq!(a.linux, u(&b["linux"]));
            }
            assert_eq!(v.hidden_other, if other { 0 } else { 1 });
        }
    }
}

#[test]
fn releases_card_matches_route() {
    let w = tracked_world();
    seed_tracked(&w.d);
    let n = numbers(&w.d, "scratch").unwrap();
    let snap = ProjectSnap {
        trains: [("scratch".to_string(), Snap::default())].into(),
        downloads: Some(n),
        ..Default::default()
    };
    let v = releases_view(&mem_world(), "scratch", Some(snap));
    let card = v.trains[0].downloads.clone().unwrap();
    let route = get(&w.d, "/releases/downloads?project=scratch&train=scratch");
    let rels = route["releases"].as_array().unwrap();
    let sum = |k: &str| rels.iter().map(|r| u(&r[k])).sum::<u64>();
    assert_eq!(card.total, sum("total"));
    assert_eq!(card.last_7d, sum("last_7d"));
    assert_eq!(card.last_30d, sum("last_30d"));
    assert_eq!(card.as_of_ms, u(&route["as_of"]));
    assert_eq!(card.tracking_since_ms, T0);
    assert_eq!(card.daily_30.len(), 30);
    let tracked: u64 = rels.iter().map(|r| u(&r["since_tracking"])).sum();
    assert_eq!(
        card.daily_30.iter().map(|n| u64::from(*n)).sum::<u64>(),
        tracked
    );

    // No GitHub repo: unset, not zero.
    let v = releases_view(
        &mem_world(),
        "scratch",
        Some(ProjectSnap {
            trains: [("scratch".to_string(), Snap::default())].into(),
            ..Default::default()
        }),
    );
    assert!(v.trains[0].downloads.is_none());
}

#[test]
fn release_build_assets_match_the_draft() {
    let w = tracked_world();
    seed_tracked(&w.d);
    let n = numbers(&w.d, "scratch").unwrap();
    let v = release_view_with(&mem_world(), 1, 5_000, Some(&n));
    let b = v.downloads.unwrap();
    assert_eq!(b.total, 146);
    let names: Vec<&str> = b.assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["app.exe", "app.pkg"]);
    assert_eq!(b.assets[1].total, 106);
    // The rise of 6 was seen on Wednesday 2026-12-02: that day, that week and that month.
    assert_eq!((b.day_total, b.week_total, b.month_total), (0, 6, 6));
    // Without numbers (no GitHub repo) the field is unset.
    assert!(release_view_with(&mem_world(), 1, 5_000, None)
        .downloads
        .is_none());
}

#[test]
fn releases_view_without_setup_carries_project_downloads() {
    let w = tracked_world();
    seed_tracked(&w.d);
    let n = numbers(&w.d, "scratch").unwrap();
    let route = get(&w.d, "/releases/downloads?project=scratch");
    let total: u64 = route["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| u(&r["total"]))
        .sum();
    // A GitHub repo and no trains: the view carries the project-wide totals.
    let snap = ProjectSnap {
        downloads: Some(n.clone()),
        ..Default::default()
    };
    let v = releases_view(&mem_world(), "scratch", Some(snap));
    assert!(v.trains.is_empty());
    let d = v.downloads.unwrap();
    assert_eq!(d.total, total);
    assert_eq!(d.daily_30.len(), 30);
    // No GitHub repo: unset.
    let v = releases_view(&mem_world(), "scratch", Some(ProjectSnap::default()));
    assert!(v.downloads.is_none());
    assert!(releases_view(&mem_world(), "scratch", None)
        .downloads
        .is_none());
    // With trains the view carries none of its own.
    let snap = ProjectSnap {
        trains: [("scratch".to_string(), Snap::default())].into(),
        downloads: Some(n),
        ..Default::default()
    };
    assert!(releases_view(&mem_world(), "scratch", Some(snap))
        .downloads
        .is_none());
}
