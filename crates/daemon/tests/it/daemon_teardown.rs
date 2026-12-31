// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::{lw::world, wait_for};
use std::sync::Arc;

#[test]
fn dropping_a_world_releases_its_waiting_landing_job_and_coordinator() {
    let w = world("window = \"300s\"\n", &[]);
    let task = w.task("wait for a batch", &[("x/work.txt", "change")]);
    let project = w.d.project_id_by_name("scratch").unwrap();
    let daemon = Arc::downgrade(&w.d);
    let threads = w.d.thread_probe();
    wait_for("the task to queue in landing", 60, || {
        w.d.landing().queued(project).contains(&task)
    });
    let before = threads();
    assert!(before.iter().any(|n| n == "landing-scratch"), "{before:?}");
    assert!(before.iter().any(|n| n.starts_with("job-")), "{before:?}");

    drop(w);

    wait_for(
        "the world's daemon and its named threads to end",
        20,
        || daemon.upgrade().is_none() && threads().is_empty(),
    );
}

#[test]
fn an_idle_coordinator_releases_the_daemon_without_explicit_shutdown() {
    let w = world("window = \"1s\"\n", &[]);
    let task = w.task("land before teardown", &[("x/done.txt", "done")]);
    wait_for("the task to land and its job to end", 90, || {
        w.landed(task) && w.d.jobs_running() == 0
    });
    let daemon = Arc::downgrade(&w.d);
    let threads = w.d.thread_probe();
    assert!(threads().iter().any(|n| n == "landing-scratch"));
    drop(w.d);

    wait_for("the idle daemon and its named threads to end", 20, || {
        daemon.upgrade().is_none() && threads().is_empty()
    });
}

#[test]
fn shutdown_detaches_a_running_agent_without_stopping_its_host() {
    use crate::support::{explore_turn, file_task, wait_state, Scratch};
    use mason_core::State;
    use mason_step_host::registry::{HostState, Registry};
    use serde_json::json;

    let gate = tempfile::tempdir().unwrap();
    let ready = gate.path().join("ready");
    let script = format!(
        "touch '{}'; while [ -e '{}' ] && kill -0 {owner} 2>/dev/null; do sleep 1; done",
        ready.display(),
        ready.display(),
        owner = std::process::id()
    );
    let scratch = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [[{"sh": script}]]}}),
    );
    let d = scratch.start();
    let task = file_task(&d, "run until shutdown");
    wait_state(&d, task, State::Developing, 60);
    wait_for("the agent's live command", 30, || ready.exists());

    d.shut_down();

    wait_for("the daemon's job to detach from the host", 20, || {
        d.jobs_running() == 0
    });
    assert!(Registry::new(d.cfg.hosts_dir())
        .scan()
        .unwrap()
        .iter()
        .any(|host| host.state == HostState::Running));
    assert_eq!(d.world().unwrap().tasks[&task].state, State::Developing);
}

#[test]
fn a_fixture_listener_ends_although_its_first_wakes_fail() {
    use crate::support::listener::Listener;

    // Stands for a blocked `accept`: it returns only when a wake gets through.
    let (through, blocked) = std::sync::mpsc::channel();
    let (_, mut server) = Listener::start(move |_| blocked.recv().unwrap());
    // Beside the test thread, so a listener that stops trying fails the wait, not hangs.
    let ending = std::thread::spawn(move || {
        let mut tries = 0;
        server.end(|_| {
            tries += 1;
            if tries == 4 {
                through.send(()).unwrap();
            }
        });
        tries
    });
    wait_for("the listener to end", 30, || ending.is_finished());
    assert!(ending.join().unwrap() >= 4);
}

/// A daemon that reads the real machine starts the syspolicyd and thermal samplers: they end
/// with it, so a test binary does not pile them up. With an injected CPU reading none start.
#[cfg(target_os = "macos")]
#[test]
fn a_dropped_daemon_leaves_no_machine_sampler_behind() {
    use crate::support::bin;
    use mason_daemon::config::DaemonConfig;

    let dir = tempfile::tempdir().unwrap();
    // No injected CPU or disk: this is what makes the daemon measure the machine.
    let cfg = DaemonConfig::new(
        dir.path().join("d"),
        dir.path().join("c"),
        bin("mason-step-host", "step-host"),
        bin("mason-adapters", "mason-mcp"),
    );
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    mason_landing::git::keep_global_config();
    let d = mason_daemon::Daemon::start(cfg).unwrap();
    let threads = d.thread_probe();
    let samplers = || -> Vec<String> {
        threads()
            .into_iter()
            .filter(|n| n.starts_with("syspolicyd-") || n == "thermal-sampler")
            .collect()
    };
    let running = samplers();
    // The exit-script runner pins the CPU reading for a whole run (s2770 runs this module there),
    // and a daemon with an injected reading measures nothing.
    let injected = mason_daemon::testcfg::path("cpu_file").is_some();
    for name in [
        "syspolicyd-sampler",
        "syspolicyd-probe",
        "syspolicyd-watch",
        "thermal-sampler",
    ] {
        assert_eq!(
            running.iter().any(|n| n == name),
            !injected,
            "{name}, injected CPU: {injected}: {running:?}"
        );
    }

    drop(d);

    wait_for("the samplers to end", 30, || samplers().is_empty());
}
