// SPDX-License-Identifier: GPL-3.0-or-later

//! The `script` release provider against stub release scripts (task 1688, decision 1676).
//! The stubs are shell scripts, so no binary needs signing. No test asserts a duration:
//! each wait polls for a fact, with a long limit that only guards against a hang.

use mason_adapter_api::release_provider::*;
use mason_adapter_api::release_script::{ExitTable, ScriptOutcome as S};
use mason_adapters::release_script::ScriptRelease;
use mason_platform::process::{signal_group, Signal};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct World {
    _t: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
    stubs: PathBuf,
    sha: String,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn world() -> World {
    let t = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(t.path()).unwrap();
    let (data, project, stubs) = (root.join("data"), root.join("proj"), root.join("stubs"));
    for d in [&data, &project, &stubs] {
        fs::create_dir_all(d).unwrap();
    }
    git(&project, &["init", "-q"]);
    fs::write(project.join("f"), "x").unwrap();
    git(&project, &["add", "f"]);
    git(&project, &["commit", "-qm", "c"]);
    let sha = git(&project, &["rev-parse", "HEAD"]);
    World {
        _t: t,
        data,
        project,
        stubs,
        sha,
    }
}

fn table() -> ExitTable {
    ExitTable(vec![
        (0, S::Done),
        (1, S::FailedBeforeUpload),
        (5, S::FailedAfterUpload),
        (6, S::Unconfirmed),
    ])
}

fn provider(w: &World, command: String, watch: String) -> ScriptRelease {
    let mut p = ScriptRelease::new(
        "proj",
        command,
        watch,
        table(),
        &w.data.join("releases"),
        &w.project,
        None,
    );
    p.ssh_auth_sock = Some("/tmp/agent.sock".into());
    p
}

fn stub(w: &World, name: &str, body: &str) -> String {
    let p = w.stubs.join(name);
    fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    format!("sh {}", p.display())
}

fn rel(w: &World, tag: &str) -> ReleaseRef {
    ReleaseRef {
        version: "3.0.4".into(),
        build: 17,
        sha: w.sha.clone(),
        tag: tag.into(),
    }
}

fn finished(p: &ScriptRelease, run: &RunRef) -> RunEvidence {
    for _ in 0..6000 {
        let e = p.outcome(run).unwrap();
        if e.run != RunEnd::Running && p.poll(run).unwrap().state != RunState::Running {
            return e;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the stub never finished");
}

fn names(p: &ScriptRelease, run: &RunRef) -> Vec<(String, RunState)> {
    p.poll(run)
        .unwrap()
        .steps
        .into_iter()
        .map(|s| (s.name, s.state))
        .collect()
}

fn lines(path: &Path) -> usize {
    fs::read_to_string(path).map_or(0, |s| s.lines().count())
}

#[test]
fn markers_become_steps_and_other_output_only_the_log() {
    let w = world();
    let s = stub(
        &w,
        "m.sh",
        "echo hello\necho '::release-step releasable start'\necho '::release-step releasable done a=b'\n\
         echo '::release-step nosuch done'\necho ' ::release-step gate done'\necho err >&2\n\
         echo '::release-step build skip'\necho '::release-step draft fail'\nexit 0",
    );
    let p = provider(&w, s, "true".into());
    let run = p.start(&rel(&w, "v3.0.4-17")).unwrap();
    finished(&p, &run);
    assert_eq!(
        names(&p, &run),
        vec![
            ("releasable".into(), RunState::Succeeded),
            ("build".into(), RunState::Succeeded),
            ("draft".into(), RunState::Failed),
        ]
    );
    let log = p.poll(&run).unwrap().log_tail.unwrap();
    for l in [
        "hello",
        "err",
        "::release-step nosuch done",
        " ::release-step gate done",
    ] {
        assert!(log.contains(l), "{l} missing from {log}");
    }
    let dir = w.data.join("releases/proj/v3.0.4-17");
    assert_eq!(lines(&dir.join("steps.jsonl")), 4);
}

#[test]
fn each_code_of_the_table_gives_its_outcome() {
    let w = world();
    let cases = [
        (0, Some(Outcome::Ready)),
        (1, Some(Outcome::FailedBeforeUpload)),
        (5, Some(Outcome::FailedAfterUpload)),
        (6, Some(Outcome::Unconfirmed)),
        (7, Some(Outcome::Unconfirmed)),
        (137, Some(Outcome::Unconfirmed)),
    ];
    for (code, want) in cases {
        let s = stub(
            &w,
            &format!("c{code}.sh"),
            &format!("echo '::release-step gate done'\nexit {code}"),
        );
        let p = provider(&w, s, "true".into());
        let run = p.start(&rel(&w, &format!("v1-{code}"))).unwrap();
        assert_eq!(classify(&finished(&p, &run)), want, "code {code}");
    }
}

#[test]
fn a_death_by_signal_is_unconfirmed_never_failed_before_upload() {
    let w = world();
    let s = stub(&w, "k.sh", "kill -9 $$");
    let p = provider(&w, s, "true".into());
    let run = p.start(&rel(&w, "v2-1")).unwrap();
    assert_eq!(classify(&finished(&p, &run)), Some(Outcome::Unconfirmed));
}

#[test]
fn the_stub_gets_the_environment_and_a_clone_at_the_sha() {
    let w = world();
    let out = w.stubs.join("env.txt");
    let s = stub(
        &w,
        "e.sh",
        &format!(
            "{{ echo V=$MASON_RELEASE_VERSION; echo B=$MASON_RELEASE_BUILD; echo T=$MASON_RELEASE_TAG; \
             echo S=$MASON_RELEASE_SHA; echo X=$MASON_RELEASE_STEPS; echo A=$SSH_AUTH_SOCK; \
             echo H=$(git rev-parse HEAD); echo ARGS=$1/$2; pwd -P; }} > {}",
            out.display()
        ),
    );
    let p = provider(&w, format!("{s} {{version}} {{build}}"), "true".into());
    let r = rel(&w, "v3.0.4-17");
    let run = p.start(&r).unwrap();
    assert_eq!(classify(&finished(&p, &run)), Some(Outcome::Ready));
    let got = fs::read_to_string(&out).unwrap();
    let want = format!(
        "V=3.0.4\nB=17\nT=v3.0.4-17\nS={0}\nX=1\nA=/tmp/agent.sock\nH={0}\nARGS=3.0.4/17\n",
        w.sha
    );
    assert!(got.starts_with(&want), "{got}");
    let cwd = PathBuf::from(got.lines().last().unwrap());
    assert!(cwd.starts_with(w.data.join("releases")), "{cwd:?}");
    assert_ne!(cwd, w.project);
    assert!(fs::read_to_string(w.project.join(".git/HEAD"))
        .unwrap()
        .contains("ref:"));
}

#[test]
fn a_run_killed_mid_run_and_resumed_with_watch_records_steps_and_outcome_once() {
    let w = world();
    let mark = w.stubs.join("mark");
    let first = stub(
        &w,
        "first.sh",
        &format!(
            "echo '::release-step releasable start'\necho '::release-step releasable done'\n\
             echo '::release-step gate start'\ntouch {}\nsleep 600",
            mark.display()
        ),
    );
    let watch = stub(
        &w,
        "watch.sh",
        "echo \"tag=$MASON_RELEASE_TAG\"\necho '::release-step gate start'\necho '::release-step gate done'\n\
         echo '::release-step build start'\necho '::release-step build done'\nexit 0",
    );
    let p = provider(&w, first, format!("{watch} {{tag}}"));
    let run = p.start(&rel(&w, "v3.0.4-18")).unwrap();
    for _ in 0..6000 {
        if mark.exists() && names(&p, &run).iter().any(|(n, _)| n == "gate") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let dir = w.data.join("releases/proj/v3.0.4-18");
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
    signal_group(v["pgid"].as_u64().unwrap() as u32, Signal::Kill).unwrap();
    // Killed, not finished: unconfirmed for now, and no outcome is on record.
    assert_eq!(classify(&finished(&p, &run)), Some(Outcome::Unconfirmed));
    assert!(!dir.join("outcome.json").exists());
    assert_eq!(p.resume("v3.0.4-18").unwrap(), Some(run.clone()));
    // A second resume while the first still runs, or after it, starts nothing more.
    let again = p.resume("v3.0.4-18").unwrap();
    assert_eq!(again, Some(run.clone()));
    for _ in 0..6000 {
        if dir.join("outcome.json").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(classify(&finished(&p, &run)), Some(Outcome::Ready));
    assert_eq!(
        names(&p, &run),
        vec![
            ("releasable".into(), RunState::Succeeded),
            ("gate".into(), RunState::Succeeded),
            ("build".into(), RunState::Succeeded),
        ]
    );
    // releasable start/done, gate start (first run), gate done, build start/done: gate start once.
    assert_eq!(lines(&dir.join("steps.jsonl")), 6);
    let o: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("outcome.json")).unwrap()).unwrap();
    assert_eq!(o["outcome"], "Ready");
    let log = fs::read_to_string(dir.join("log.txt")).unwrap();
    assert_eq!(log.matches("tag=v3.0.4-18").count(), 1);
    // A finished run is not started again.
    assert_eq!(p.resume("v3.0.4-18").unwrap(), Some(run.clone()));
    assert_eq!(lines(&dir.join("steps.jsonl")), 6);
    assert_eq!(p.locate("v3.0.4-18", &w.sha).unwrap(), Some(run));
    assert_eq!(p.resume("v9-9").unwrap(), None);
}

#[test]
fn cancel_stops_the_run_and_keeps_what_the_markers_showed() {
    let w = world();
    let mark = w.stubs.join("cm");
    let s = stub(
        &w,
        "cancel.sh",
        &format!(
            "echo '::release-step destinations start'\ntouch {}\nsleep 600",
            mark.display()
        ),
    );
    let p = provider(&w, s, "true".into());
    let run = p.start(&rel(&w, "v4-1")).unwrap();
    for _ in 0..6000 {
        if mark.exists() && !names(&p, &run).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(p.cancel(&run).unwrap());
    let e = finished(&p, &run);
    assert!(e.upload_started);
    assert_eq!(classify(&e), Some(Outcome::Cancelled));
    assert!(!p.cancel(&run).unwrap());
}

#[test]
fn unsafe_values_and_unknown_shas_are_refused() {
    let w = world();
    let p = provider(&w, "true".into(), "true".into());
    let mut r = rel(&w, "v5-1");
    r.version = "1;rm -rf".into();
    assert!(p.start(&r).is_err());
    let mut r = rel(&w, "v5-2");
    r.sha = "0123456789abcdef0123456789abcdef01234567".into();
    assert!(p.start(&r).is_err());
    assert!(p.start(&rel(&w, "../x")).is_err());
}
