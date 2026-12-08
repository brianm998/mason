// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /releases/downloads` (D3, decision 1786): scripted snapshot rows, the totals, the
//! before-tracking figure, the buckets and the errors.

use crate::support::lw::*;
use mason_daemon::Daemon;
use mason_releases::{platform_of, Platform};
use mason_store::DownloadRow;
use serde_json::Value;
use std::sync::Arc;

const DAY: u64 = 86_400_000;
// 2026-11-30 00:00 UTC, a Monday.
const MON: u64 = 20_787 * DAY;

fn get(d: &Arc<Daemon>, path: &str) -> (u16, Value) {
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
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn row(asset: u64, name: &str, release: u64, tag: &str, count: u64, seen: u64) -> DownloadRow {
    DownloadRow {
        project: "scratch".into(),
        repo: "o/r".into(),
        release_id: release,
        tag: tag.into(),
        published_at: MON - 20 * DAY,
        asset_id: asset,
        asset_name: name.into(),
        count,
        seen_at: seen,
    }
}

fn ask(d: &Arc<Daemon>, query: &str) -> (u16, Value) {
    get(d, &format!("/releases/downloads?project=scratch{query}"))
}

fn seed(d: &Arc<Daemon>) {
    let t0 = MON + 12 * 3_600_000;
    d.store
        .record_download_snapshot(vec![
            row(1, "app.pkg", 10, "v1.0.0", 100, t0),
            row(2, "app.exe", 10, "v1.0.0", 40, t0),
            row(3, "data.bin", 12, "test-data", 70, t0),
        ])
        .unwrap();
    d.store
        .record_download_snapshot(vec![
            row(1, "app.pkg", 10, "v1.0.0", 106, t0 + 2 * DAY),
            // A release published after tracking began.
            row(9, "app2.deb", 11, "v1.1.0", 5, t0 + 2 * DAY),
        ])
        .unwrap();
    d.store.set_downloads_polled("o/r", t0 + 3 * DAY).unwrap();
}

#[test]
fn the_downloads_route_totals_buckets_and_hides_other_releases() {
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    seed(&w.d);
    let (code, v) = ask(&w.d, "&by=week");
    assert_eq!(code, 200, "{v}");
    let rels = v["releases"].as_array().unwrap();
    let tags: Vec<_> = rels.iter().map(|r| r["tag"].as_str().unwrap()).collect();
    assert_eq!(tags.len(), 2, "{v}");
    assert!(!tags.contains(&"test-data"));
    let r = |t: &str| rels.iter().find(|r| r["tag"] == t).unwrap();
    assert_eq!(r("v1.0.0")["total"], 146);
    assert_eq!(r("v1.0.0")["before_tracking"], 140);
    assert_eq!(r("v1.0.0")["since_tracking"], 6);
    // A2: first seen after tracking began.
    assert_eq!(r("v1.1.0")["before_tracking"], 0);
    assert_eq!(r("v1.1.0")["since_tracking"], 5);
    assert_eq!(v["before_tracking"], 140);
    let sum: u64 = v["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["total"].as_u64().unwrap())
        .sum();
    assert_eq!(sum, 11);
    assert_eq!(v["buckets"][0]["start"], "2026-11-30");
    assert_eq!(v["tracking_since"], "2026-11-30");
    assert_eq!(v["as_of"], MON + 12 * 3_600_000 + 3 * DAY);

    // A4: platform totals follow platform_of over the shown releases.
    let mut want = [0u64; 4];
    for (n, c) in [("app.pkg", 106), ("app.exe", 40), ("app2.deb", 5)] {
        want[match platform_of(n, &[]) {
            Platform::MacOs => 0,
            Platform::Windows => 1,
            Platform::Linux => 2,
            Platform::Other => 3,
        }] += c;
    }
    for (i, k) in ["macos", "windows", "linux", "other"].iter().enumerate() {
        assert_eq!(v["platforms"][k], want[i], "{k}");
    }

    let (_, v) = ask(&w.d, "&other=1");
    assert_eq!(v["releases"].as_array().unwrap().len(), 3);
    assert_eq!(v["platforms"]["other"], 70);
    assert_eq!(v["by"], "day");
    let (_, v) = ask(&w.d, "&release=v1.0.0");
    assert_eq!(v["releases"].as_array().unwrap().len(), 1);
    assert_eq!(v["releases"][0]["assets"].as_array().unwrap().len(), 2);
}

#[test]
fn the_downloads_route_says_what_is_missing() {
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    assert_eq!(get(&w.d, "/releases/downloads").0, 400);
    assert_eq!(get(&w.d, "/releases/downloads?project=nope").0, 404);
    assert_eq!(ask(&w.d, "&by=year").0, 400);
    assert_eq!(ask(&w.d, "&train=nope").0, 404);
    let (code, v) = ask(&w.d, "");
    assert_eq!(code, 200);
    assert_eq!(v["releases"].as_array().unwrap().len(), 0);
    assert_eq!(v["as_of"], Value::Null);
}
