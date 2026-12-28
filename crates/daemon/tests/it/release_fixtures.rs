// SPDX-License-Identifier: GPL-3.0-or-later

//! The upgrade promise for stored data and configuration (docs/compatibility.md): this
//! build's `masond`, started on a published release's whole fixture (the store and every
//! configuration file that release's user had), lists its tasks and accepts each file.
//! The fixtures: crates/store/tests/fixtures/releases/ (see crates/store/tests/fixtures/make-release-fixture.sh).

#![cfg(unix)]

use crate::support::*;
use mason_daemon::{config, notify, providers, sched, update};
use serde_json::json;
use std::path::{Path, PathBuf};

fn releases() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../store/tests/fixtures/releases");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty());
    dirs
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
fn a_daemon_starts_on_the_release_fixture_and_accepts_every_config_file() {
    for fx in releases() {
        start_on(&fx);
    }
}

fn start_on(fx: &Path) {
    let s = Scratch::new("true", json!({"steps": {}}));
    // The fixture's one project replaces the scratch world's.
    std::fs::remove_file(s.config_dir.join("projects/scratch.toml")).unwrap();
    let mason = read(&fx.join("project/.mason/mason.toml"));
    let landing = read(&fx.join("project/.mason/landing.toml"));
    s.push_files(
        &[
            (".mason/mason.toml", mason.as_str()),
            (".mason/landing.toml", landing.as_str()),
            (
                "run-tests.sh",
                read(&fx.join("project/run-tests.sh")).as_str(),
            ),
        ],
        "the release's project files",
    );

    // Every file of the release's config directory, with the fixture's paths moved here.
    let mut files = vec![];
    for e in std::fs::read_dir(fx.join("config")).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            std::fs::copy(&p, s.config_dir.join(&name)).unwrap();
            files.push(name);
        }
    }
    files.sort();
    // A file a later release adds must get its loader below.
    assert_eq!(
        files,
        [
            "daemon.toml",
            "notify.toml",
            "providers.toml",
            "resources.toml",
            "update.toml"
        ],
        "{fx:?}"
    );
    let registration = read(&fx.join("config/projects/fixture.toml"))
        .replace("/tmp/mason-fixture/repo", s.repo.to_str().unwrap())
        .replace(
            "/tmp/mason-fixture/bin/fake-claude",
            bin("mason-adapters", "fake-claude").to_str().unwrap(),
        )
        .replace("/tmp/mason-fixture/script.json", s.script.to_str().unwrap());
    std::fs::write(s.config_dir.join("projects/fixture.toml"), registration).unwrap();

    // The loaders that only warn when the daemon reads them.
    notify::parse(&read(&s.config_dir.join("notify.toml")))
        .unwrap_or_else(|e| panic!("{fx:?}: {e}"));
    providers::load(&s.config_dir).unwrap_or_else(|e| panic!("{fx:?}: {e}"));
    update::UpdateCfg::load(&s.config_dir).unwrap_or_else(|e| panic!("{fx:?}: {e}"));
    sched::load_resource_cfg(&s.config_dir).unwrap_or_else(|e| panic!("{fx:?}: {e}"));
    let projects = config::load_projects(&s.config_dir).unwrap_or_else(|e| panic!("{fx:?}: {e:?}"));
    assert_eq!(projects.len(), 1);
    mason_definition::parse(&mason).unwrap_or_else(|e| panic!("{fx:?}: mason.toml: {e:?}"));
    mason_landing::config::parse(&landing)
        .unwrap_or_else(|e| panic!("{fx:?}: landing.toml: {e:?}"));

    std::fs::create_dir_all(&s.data_dir).unwrap();
    std::fs::copy(fx.join("store.db"), s.data_dir.join("store.db")).unwrap();
    // The real `masond`: it reads `daemon.toml` as a user's does.
    let log = s.root.path().join("masond.log");
    let mut m = s.masond(&[], &[("MASON_TEST_STDERR", log.to_str().unwrap())]);
    s.wait_daemon(&mut m);

    let expected: Vec<String> = read(&fx.join("MANIFEST.txt"))
        .lines()
        .filter_map(|l| l.strip_prefix("task ").map(String::from))
        .collect();
    assert_eq!(expected.len(), 3, "{fx:?}");
    let listed = s.mason_ok(&["task", "list"]);
    for line in &expected {
        let mut f = line.splitn(3, ' ');
        let id: u64 = f.next().unwrap().parse().unwrap();
        let (state, title) = (f.next().unwrap(), f.next().unwrap());
        assert!(listed.contains(title), "{fx:?}: {listed}");
        let t = s.task_json(id);
        assert_eq!(t["title"], title, "{fx:?}");
        assert_eq!(t["state"], state, "{fx:?}: {t}");
    }

    let said = read(&log);
    for bad in [
        "was refused",
        "using the default",
        "unknown setting",
        "unknown key",
    ] {
        assert!(
            !said.contains(bad),
            "{fx:?}: the daemon said {bad:?}:\n{said}"
        );
    }
}
