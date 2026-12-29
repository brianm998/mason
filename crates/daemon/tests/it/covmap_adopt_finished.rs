// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

use crate::support::*;
use mason_daemon::covmap::{self, CoverageMap};
use mason_step_host::registry::read_kv;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct World {
    _github: GroupChild,
    scratch: Scratch,
    daemon: std::sync::Arc<mason_daemon::Daemon>,
    dir: PathBuf,
    record: PathBuf,
    old: String,
    tip: String,
}

fn artifact(path: &Path, commit: &str, shard: u32) {
    let mut m = CoverageMap::new(commit, 100);
    m.insert_test(
        "c/it",
        &format!("t::test{shard}"),
        &Default::default(),
        &Default::default(),
    );
    assert!(Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w') as z:
 z.writestr('output.log', 'done')
 z.writestr('result.json', '{\"code\":0}')
 z.writestr('results/' + sys.argv[2], sys.argv[3])"
        ])
        .arg(path)
        .arg(covmap::results_name(shard))
        .arg(m.encode())
        .status()
        .unwrap()
        .success());
}

fn world(released: bool) -> World {
    let s = Scratch::new("true", happy_script());
    let root = s.root.path();
    let port = root.join("port");
    let mut github = GroupChild::spawn(
        Command::new(bin("mason-adapters", "fake-github"))
            .arg(root)
            .arg(&port),
    )
    .unwrap();
    wait_for("fake GitHub listening", 60, || {
        assert!(github.try_wait().unwrap().is_none());
        fs::read_to_string(&port).is_ok_and(|p| p.parse::<u16>().is_ok())
    });
    let port = fs::read_to_string(port).unwrap();
    fs::write(root.join("origin-path"), s.origin.to_str().unwrap()).unwrap();
    fs::write(root.join("token"), "fixture").unwrap();
    fs::write(
        root.join("run-42.json"),
        r#"{"id":42,"status":"completed","conclusion":"failure"}"#,
    )
    .unwrap();
    s.write_project("scratch", "true", &format!(
        "[self]\nholds = \"owner\"\n[remote_runs]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:{port}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\nruns_on = \"ubuntu-latest\"\n", root.join("token").display()));
    fs::write(s.config_dir.join("remote.toml"), "mode = \"remote\"\n").unwrap();
    let old = sh(&s.repo, &["rev-parse", "origin/main"]).trim().to_owned();
    s.push_files(
        &[(".github/workflows/mason-run.yml", "name: mason-run\n")],
        "workflow",
    );
    let daemon = s.start();
    let tip = sh(&s.repo, &["rev-parse", "origin/main"]).trim().to_owned();
    assert_ne!(old, tip);
    daemon.broker.set_limit("gha", 1).unwrap();
    daemon.broker.set_landing_units(0);
    let dir = root.join("map");
    fs::create_dir_all(dir.join("remote")).unwrap();
    let record = dir.join(format!("remote/covmap-{}.remote", &old[..12]));
    fs::write(&record, format!("sha={old}\nref=mason/run/scratch/old\nrun_id=42\ndispatched=1\nshards=1,2,3\nreleased={}\nref_deleted={}\n", released as u8, released as u8)).unwrap();
    covmap::store(&dir, &CoverageMap::new(&old, 100), &old);
    World {
        _github: github,
        scratch: s,
        daemon,
        dir,
        record,
        old,
        tip,
    }
}

#[test]
fn a_finished_run_left_by_an_earlier_daemon_is_collected_without_runner_units() {
    let w = world(false);
    let root = w.scratch.root.path();
    fs::write(
        root.join("artifacts-42.json"),
        r#"[{"id":2,"name":"mason-run-2"},{"id":3,"name":"mason-run-3"}]"#,
    )
    .unwrap();
    for k in [2, 3] {
        artifact(&root.join(format!("artifact-{k}.zip")), &w.old, k);
    }
    let _held = crate::gha_hop::hold(&w.daemon, "gha", 901);
    assert_eq!(w.daemon.broker.runners().gha, (1, 1));
    covmap::pass_in(&w.daemon, w.dir.clone());
    let runners = w.daemon.broker.runners();
    assert_eq!(runners.gha, (1, 1));
    assert_eq!(runners.waiting, 0);
    assert_eq!(read_kv(&w.record).unwrap()["collected"], "1");
    let m = covmap::accept(
        &fs::read_to_string(covmap::file_in(&w.dir)).unwrap(),
        &w.old,
    )
    .unwrap();
    assert_eq!(m.test_count(), 2);
    assert!(!root.join("dispatch.log").exists());
}

#[test]
fn a_map_run_that_cannot_be_collected_is_given_up_and_a_fresh_run_starts_at_the_tip() {
    let w = world(true);
    let root = w.scratch.root.path();
    fs::write(
        root.join("artifacts-42.json"),
        r#"[{"id":2,"name":"mason-run-2","expired":true}]"#,
    )
    .unwrap();
    covmap::pass_in(&w.daemon, w.dir.clone());
    assert_eq!(read_kv(&w.record).unwrap()["cancelled_by"], "stale");
    assert!(!root.join("dispatch.log").exists());
    artifact(&root.join("run-artifact.zip"), &w.tip, 1);
    covmap::pass_in(&w.daemon, w.dir.clone());
    let dispatch = fs::read_to_string(root.join("dispatch.log")).unwrap();
    assert!(
        dispatch.contains(&format!("covmap-{}", &w.tip[..12])),
        "{dispatch}"
    );
    let m = covmap::accept(
        &fs::read_to_string(covmap::file_in(&w.dir)).unwrap(),
        &w.tip,
    )
    .unwrap();
    assert_eq!(m.test_count(), 1);
}

#[test]
fn a_base_that_moves_while_the_map_waits_keeps_its_wait_and_the_run_takes_the_new_tip() {
    let w = world(false);
    let s = &w.scratch;
    let root = s.root.path();
    // No run is left going: a fresh one queues for the only unit.
    fs::remove_file(&w.record).unwrap();
    fs::write(w.dir.join("request"), "requested\n").unwrap();
    let held = crate::gha_hop::hold(&w.daemon, "gha", 901);
    let (daemon, dir) = (w.daemon.clone(), w.dir.clone());
    let pass = std::thread::spawn(move || covmap::pass_in(&daemon, dir));
    wait_for("the map queued for a runner", 60, || {
        covmap::load_state(&w.dir).waiting_since > 0
    });
    let since = covmap::load_state(&w.dir).waiting_since;
    s.push_files(&[("later.txt", "x\n")], "a landing");
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let moved = sh(&s.repo, &["rev-parse", "origin/main"]).trim().to_owned();
    assert_ne!(moved, w.tip);
    artifact(&root.join("run-artifact.zip"), &moved, 1);
    assert_eq!(covmap::load_state(&w.dir).waiting_since, since);
    assert_eq!(w.daemon.broker.runners().waiting, 1);
    drop(held);
    pass.join().unwrap();
    let dispatch = fs::read_to_string(root.join("dispatch.log")).unwrap();
    assert!(
        dispatch.contains(&format!("covmap-{}", &moved[..12])),
        "{dispatch}"
    );
    assert!(
        !dispatch.contains(&format!("covmap-{}", &w.tip[..12])),
        "{dispatch}"
    );
    covmap::accept(
        &fs::read_to_string(covmap::file_in(&w.dir)).unwrap(),
        &moved,
    )
    .unwrap();
}

#[test]
fn a_panic_in_a_reads_pass_ends_the_run_it_recorded() {
    let w = world(false);
    let rdir = w.dir.join("reads");
    fs::create_dir_all(&rdir).unwrap();
    fs::write(rdir.join("request"), "requested\n").unwrap();
    // Room for every shard the run asks for: the world caps `gha` at 1.
    w.daemon
        .broker
        .set_limit("gha", covmap::MAX_SHARDS)
        .unwrap();
    w.daemon.crash.arm_panic(Some("covmap-reads"));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        covmap::reads_pass(&w.daemon, &w.dir)
    }));
    assert!(r.is_err());
    let st = covmap::load_state(&rdir);
    assert_eq!((st.out_since, st.failures), (0, 1), "{st:?}");
    assert!(covmap::OnePass::take(&rdir).is_some(), "the pass is free");
}
