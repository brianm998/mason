// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2030: a job that leaves a detached process in its slot has it stopped when the job ends
//! (and the node counts it; the job's own step host may be counted too, so at least one); and a node with too much swap in use refuses a job, saying so.

use crate::support::*;
use mason_daemon::config::NodeSettings;
use mason_daemon::node_run::{JobState, StartReq};

fn alive(pid: &str) -> bool {
    mason_daemon::node_mem::alive(pid.parse().unwrap())
}

#[test]
fn a_finished_jobs_detached_process_is_stopped_and_counted() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let jobs = &d.node.jobs;
    let sha = sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string();
    let mirror = jobs.mirror_path("coord", "scratch");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    sh(
        s.root.path(),
        &[
            "clone",
            "-q",
            "--bare",
            s.repo.to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    // A signed copy of a small binary, started from the slot in a session of its own, so that the
    // step host's stopping of the job's process group does not reach it. On Linux the copy is of
    // perl: Ubuntu's /bin/sleep is a multi-call coreutils that refuses to run under another name.
    let command = r#"if [ "$(uname)" = Darwin ]; then cp /bin/sleep ./leftover; set -- 600;
else cp "$(command -v perl)" ./leftover; set -- -e 'sleep 600'; fi
{ codesign -f -s - ./leftover 2>/dev/null || true; }
perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' ./leftover "$@" >/dev/null 2>leftover.err </dev/null &
echo $! > leftover.pid"#;
    let req = StartReq {
        id: "left-1".into(),
        project: "scratch".into(),
        sha,
        build: None,
        command: command.into(),
        results_file: None,
        env: vec![],
        limit_s: 120,
        lease_s: 300,
        base: None,
    };
    let h = jobs
        .start(&d, "coord", req, &NodeSettings::default(), &|_| None)
        .expect("the job starts");
    let describe = || {
        let view = h.job.lock().map(|j| j.view()).unwrap_or_default();
        let dir = s.data_dir.join("node/jobs/coord/left-1");
        let mut logs = String::new();
        for f in ["prepare.log", "build.log", "run.log"] {
            let text = std::fs::read_to_string(dir.join(f)).unwrap_or_default();
            logs.push_str(&format!("--- {f}\n{text}\n"));
        }
        let slots = std::fs::read_dir(s.data_dir.join("node/work/coord/scratch"))
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let slot1 = s.data_dir.join("node/work/coord/scratch/scratch-slot-1");
        let err = std::fs::read_to_string(slot1.join("leftover.err")).unwrap_or_default();
        let ps = std::process::Command::new("sh")
            .args([
                "-c",
                "ps -eo pid,ppid,stat,args | grep -e leftover -e PID | grep -v grep",
            ])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        format!(
            "job: {view}\nleftovers stopped: {}\nslots: {slots:?}\nleftover.err: {err}\nps now:\n{ps}\n{logs}",
            jobs.leftovers_stopped()
        )
    };
    let r = try_wait_for_exact("the job to end", 120, 100, || {
        h.job.lock().unwrap().state != JobState::Running
    });
    assert!(r.is_ok(), "{r:?}\n{}", describe());
    let slot = s.data_dir.join("node/work/coord/scratch/scratch-slot-1");
    let pid = std::fs::read_to_string(slot.join("leftover.pid"))
        .unwrap_or_else(|e| panic!("no leftover.pid: {e}\n{}", describe()))
        .trim()
        .to_string();
    let r = try_wait_for_exact("the leftover to be stopped and counted", 120, 100, || {
        jobs.leftovers_stopped() >= 1 && !alive(&pid)
    });
    assert!(
        r.is_ok(),
        "{r:?}\npid {pid} alive: {}\n{}",
        alive(&pid),
        describe()
    );
    let st = mason_daemon::node_serve::status_value(&d, &NodeSettings::default(), None);
    assert!(st["leftovers_stopped"].as_u64().unwrap_or(0) >= 1, "{st}");

    // Swap over the limit with nothing running and normal pressure is stale: the
    // node accepts and says why. Normal pressure is pinned, or a machine under
    // real memory pressure gives no note. (The loaded wording is pinned by the unit test
    // swap_over_limit_with_jobs_running_refuses_with_the_limit_wording.)
    mason_daemon::node_serve::set_switch(&d, true, "test").unwrap();
    std::env::set_var("MASON_TEST_MEM_PRESSURE", "1");
    std::env::set_var("MASON_TEST_SWAP_USED_MB", "5000");
    let st = mason_daemon::node_serve::status_value(&d, &NodeSettings::default(), None);
    std::env::remove_var("MASON_TEST_SWAP_USED_MB");
    std::env::remove_var("MASON_TEST_MEM_PRESSURE");
    // `accepting` is not asserted: it also depends on real CPU, heat and disk
    // readings of the shared machine. Only swap must not be the refusal reason.
    assert!(
        !st["why_not"].as_str().unwrap_or("").contains("swap"),
        "{st}"
    );
    assert_eq!(st["memory"]["swap_note"], "stale: nothing running", "{st}");
}
