// SPDX-License-Identifier: GPL-3.0-or-later

use mason_core::*;
use mason_engine::ReduceError;
use mason_store::{Store, StoreError};

#[path = "fixtures/releases.rs"]
mod fixture;

fn open() -> (tempfile::TempDir, std::path::PathBuf, Store) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("mason.db");
    let s = Store::open(&p).unwrap();
    (d, p, s)
}

#[test]
fn table_rows_equal_the_world_after_append_and_after_reopen() {
    let (_d, p, s) = open();
    s.append(fixture::register()).unwrap();
    for e in fixture::fake_build("app", 1, 10) {
        s.append(e).unwrap();
    }
    for e in fixture::fake_build("web", 1, 100) {
        s.append(e).unwrap();
    }
    let world = s.world().unwrap();
    let want: Vec<BuildRecord> = world.releases.values().cloned().collect();
    assert_eq!(want.len(), 2);
    assert_eq!(s.releases(None, None).unwrap(), want);
    assert_eq!(s.releases(None, Some("web")).unwrap().len(), 1);
    assert_eq!(s.releases(Some(ProjectId(2)), None).unwrap().len(), 0);
    assert_eq!(s.release(want[0].id).unwrap(), Some(want[0].clone()));
    assert_eq!(s.release(ReleaseId(99)).unwrap(), None);
    s.verify().unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    assert_eq!(
        s.world()
            .unwrap()
            .releases
            .values()
            .cloned()
            .collect::<Vec<_>>(),
        want
    );
    assert_eq!(s.releases(None, None).unwrap(), want);
    s.verify().unwrap();
    // The record keeps its odd text through the table too.
    assert!(want[0].notes.contains(fixture::odd()));
    assert_eq!(want[0].errors[0], fixture::odd());
}

#[test]
fn build_number_not_reused_after_reopen() {
    let (_d, p, s) = open();
    s.append(fixture::register()).unwrap();
    s.append(fixture::created("app", 3, 10)).unwrap();
    drop(s);
    let s = Store::open(&p).unwrap();
    let w = s.world().unwrap();
    assert_eq!(w.next_build_number(fixture::PROJECT, "app"), 4);
    assert_eq!(w.next_build_number(fixture::PROJECT, "other"), 1);
    match s.append(fixture::created("app", 3, 11)) {
        Err(StoreError::Rejected(ReduceError::BuildNumberTaken { build: 3, .. })) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(s.releases(None, None).unwrap().len(), 1);
    s.append(fixture::created("app", 4, 12)).unwrap();
}

#[test]
fn download_snapshots_write_only_changes_and_keep_deleted_assets() {
    use mason_store::DownloadRow;
    let (_d, _p, s) = open();
    let row = |asset: u64, count: u64, at: u64| DownloadRow {
        project: "p".into(),
        repo: "o/r".into(),
        release_id: 1,
        tag: "v1".into(),
        published_at: 5,
        asset_id: asset,
        asset_name: format!("a{asset}"),
        count,
        seen_at: at,
    };
    assert_eq!(
        s.record_download_snapshot(vec![row(1, 4, 10), row(2, 0, 10)])
            .unwrap(),
        2
    );
    assert_eq!(
        s.record_download_snapshot(vec![row(1, 4, 20), row(2, 0, 20)])
            .unwrap(),
        0
    );
    assert_eq!(s.record_download_snapshot(vec![row(1, 6, 30)]).unwrap(), 1);
    // Asset 2 is gone from the next answer: no row, and its history stays.
    let all = s.download_snapshots("p", 0).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(s.download_snapshots("p", 30).unwrap().len(), 1);
    assert!(s.download_snapshots("q", 0).unwrap().is_empty());
    assert_eq!(s.downloads_polled("o/r").unwrap(), None);
    s.set_downloads_polled("o/r", 99).unwrap();
    assert_eq!(s.downloads_polled("o/r").unwrap(), Some(99));
}
