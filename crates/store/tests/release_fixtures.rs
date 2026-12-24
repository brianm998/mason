// SPDX-License-Identifier: GPL-3.0-or-later

//! The upgrade promise for stored data (docs/compatibility.md): a database written by each
//! published release opens on this build, migrates, verifies, and reads the same. The
//! fixtures are made by crates/store/tests/fixtures/make-release-fixture.sh, one directory per release
//! under fixtures/releases/.

use mason_core::TaskId;
use mason_store::{migrations, Store};
use std::path::{Path, PathBuf};

fn fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/releases");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(
        dirs.iter().any(|d| d.ends_with("v0.1.0-7")),
        "the first published release's fixture is kept: {dirs:?}"
    );
    dirs
}

/// `(id, state, title)` of each `task` line of a fixture's MANIFEST.txt.
fn manifest_tasks(dir: &Path) -> Vec<(u64, String, String)> {
    std::fs::read_to_string(dir.join("MANIFEST.txt"))
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("task "))
        .map(|l| {
            let mut f = l.splitn(3, ' ');
            let id = f.next().unwrap().parse().unwrap();
            let state = f.next().unwrap().to_string();
            (id, state, f.next().unwrap().to_string())
        })
        .collect()
}

#[test]
fn each_release_fixture_opens_and_reads_the_same() {
    for dir in fixtures() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("store.db");
        std::fs::copy(dir.join("store.db"), &db).unwrap();
        let written = migrations::version(&rusqlite::Connection::open(&db).unwrap()).unwrap();
        assert!(written <= migrations::SCHEMA_VERSION, "{dir:?}");

        let expected = manifest_tasks(&dir);
        let mut states: Vec<&str> = expected.iter().map(|t| t.1.as_str()).collect();
        states.sort_unstable();
        assert_eq!(states, ["failed", "landed", "queued"], "{dir:?}");

        let store = Store::open(&db).unwrap_or_else(|e| panic!("{dir:?} does not open: {e}"));
        store
            .verify()
            .unwrap_or_else(|e| panic!("{dir:?} does not verify: {e}"));
        let world = store.world().unwrap();
        assert_eq!(world.tasks.len(), expected.len(), "{dir:?}");
        for (id, state, title) in &expected {
            let t = &world.tasks[&TaskId(*id)];
            assert_eq!(&t.title, title, "{dir:?} task {id}");
            assert_eq!(&format!("{:?}", t.state).to_lowercase(), state, "{dir:?}");
        }
        drop(store);

        let again = Store::open(&db).unwrap();
        assert!(
            *again.world().unwrap() == *world,
            "{dir:?} reads differently after a reopen"
        );
        assert_eq!(
            migrations::version(&rusqlite::Connection::open(&db).unwrap()).unwrap(),
            migrations::SCHEMA_VERSION,
            "{dir:?} was not migrated"
        );
    }
}

#[test]
fn release_fixtures_hold_no_personal_paths_or_secrets() {
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    for dir in fixtures() {
        let mut all = vec![];
        files(&dir, &mut all);
        assert!(all.len() > 5, "{dir:?}: {all:?}");
        for f in all {
            let text = String::from_utf8_lossy(&std::fs::read(&f).unwrap()).into_owned();
            for bad in [
                "/Users/",
                "/Volumes/",
                "/home/",
                "sk-ant-",
                "ghp_",
                "github_pat_",
                "PRIVATE KEY-----",
            ] {
                assert!(!text.contains(bad), "{} holds {bad:?}", f.display());
            }
        }
    }
}
