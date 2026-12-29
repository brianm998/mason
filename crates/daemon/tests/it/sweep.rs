// SPDX-License-Identifier: GPL-3.0-or-later

//! The reconcile sweep: plant things the event path "missed" by writing to the
//! store behind the daemon's back, and check the sweep fixes them *and files
//! a bug*, but only once a condition has persisted across two passes.

use crate::support;
use mason_core::*;
use mason_daemon::sweep::sweep_once;
use serde_json::json;
use support::*;

fn raw(d: &std::sync::Arc<mason_daemon::Daemon>, kind: EventKind) -> Vec<Effect> {
    // Straight to the store: no effects are carried out, as if the event path dropped them.
    d.store
        .append(Event {
            at: Timestamp(1),
            kind,
        })
        .unwrap()
        .effects
}

fn plain_file(d: &std::sync::Arc<mason_daemon::Daemon>) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let fx = raw(
        d,
        EventKind::TaskFiled {
            project: pid,
            title: "missed".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        },
    );
    fx.iter()
        .find_map(|e| {
            if let Effect::TaskCreated { task } = e {
                Some(*task)
            } else {
                None
            }
        })
        .unwrap()
}

#[test]
fn a_task_nobody_admitted_is_admitted_and_a_bug_is_filed() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    let t = plain_file(&d); // queued, claimable, no admission happened
    assert_eq!(state_of(&d, t), State::Queued);

    assert!(
        sweep_once(&d).is_empty(),
        "first sighting: it might just be in flight"
    );
    assert_eq!(state_of(&d, t), State::Queued);
    assert_eq!(d.store.bugs().unwrap().len(), 0);

    assert_eq!(sweep_once(&d), vec!["missed_admit"], "second sighting: act");
    let bugs = d.store.bugs().unwrap();
    assert_eq!(bugs.len(), 1);
    assert_eq!(bugs[0].1, "missed_admit");
    assert!(bugs[0].2.contains(&format!("task {t}")), "{bugs:?}");
    wait_state(&d, t, State::Landed, 90); // and it then runs normally
}

#[test]
fn a_step_with_no_job_gets_one_and_a_bug_is_filed() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    let t = plain_file(&d);
    raw(
        &d,
        EventKind::Admitted {
            task: t,
            entry: None,
        },
    ); // the step opened, but the job was never started
    assert_eq!(state_of(&d, t), State::Exploring);
    assert_eq!(d.job_count(), 0);
    sweep_once(&d);
    assert_eq!(d.job_count(), 0, "not yet");
    assert_eq!(sweep_once(&d), vec!["missed_job"]);
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(
        d.store
            .bugs()
            .unwrap()
            .iter()
            .filter(|b| b.1 == "missed_job")
            .count(),
        1
    );
}

#[test]
fn a_step_host_left_running_for_a_closed_step_is_stopped() {
    let develop = json!([{"sh": TASK_SCRIPT_COMMIT}, {"sleep_ms": 60000}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    let d = s.start();
    let t = file_task(&d, "Orphan");
    wait_state(&d, t, State::Developing, 60);
    wait_for("the agent's host", 30, || {
        mason_step_host::registry::Registry::new(d.cfg.hosts_dir())
            .scan()
            .unwrap()
            .iter()
            .any(|h| h.state == mason_step_host::registry::HostState::Running)
    });
    // Close the step run behind the daemon's back, so its stop effect never happens.
    raw(
        &d,
        EventKind::Canceled {
            task: t,
            delete_branch: false,
        },
    );
    sweep_once(&d);
    assert_eq!(sweep_once(&d), vec!["orphan_host"]);
    wait_for("the orphan to be stopped", 20, || {
        mason_step_host::registry::Registry::new(d.cfg.hosts_dir())
            .scan()
            .unwrap()
            .iter()
            .all(|h| h.state != mason_step_host::registry::HostState::Running)
    });
}

#[test]
fn a_healthy_daemon_files_no_bugs_across_many_passes() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    let t = file_task(&d, "Normal work");
    let mut passes = 0;
    wait_for("the task to land", 90, || {
        passes += 1;
        let filed = sweep_once(&d);
        assert!(
            filed.is_empty(),
            "the sweep must not interfere with normal progress (pass {passes}): filed {filed:?}; bugs {:?}",
            d.store.bugs().unwrap()
        );
        state_of(&d, t) == State::Landed
    });
    for _ in 0..12 {
        assert!(sweep_once(&d).is_empty()); // includes the every-tenth-pass projection check
    }
    assert!(d.store.bugs().unwrap().is_empty());
}

#[test]
fn drifted_projections_are_detected_and_rebuilt() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    // Damage a projection behind the store's back. No task is running, so nothing
    // rewrites the damaged row by accident.
    let raw_db = rusqlite::Connection::open(d.cfg.store_path()).unwrap();
    raw_db
        .execute("UPDATE projects SET name = 'drifted'", [])
        .unwrap();
    drop(raw_db);
    let mut filed = vec![];
    for _ in 0..10 {
        filed.extend(sweep_once(&d));
    }
    assert!(filed.contains(&"projection_drift".to_string()), "{filed:?}");
    d.store.verify().unwrap();
}

#[test]
fn an_expired_override_is_deleted_and_files_no_bug() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    d.store
        .add_override("scratch", "step.develop.budget", "9", "brian", 1, 2)
        .unwrap();
    assert_eq!(d.store.expired_switches(10).unwrap().len(), 1);
    assert!(sweep_once(&d).is_empty());
    assert!(sweep_once(&d).is_empty());
    assert_eq!(d.store.expired_switches(10).unwrap().len(), 0);
    assert_eq!(d.store.bugs().unwrap().len(), 0);
}

/// The hosts running now whose id starts with `prefix`.
fn running_hosts(d: &mason_daemon::Daemon, prefix: &str) -> Vec<String> {
    mason_step_host::registry::Registry::new(d.cfg.hosts_dir())
        .scan()
        .unwrap()
        .into_iter()
        .filter(|h| h.state == mason_step_host::registry::HostState::Running)
        .map(|h| h.info.id)
        .filter(|id| id.starts_with(prefix))
        .collect()
}

/// `lw::CHECKS`, with every suite in a checkout named `checkout` waiting for `gate`.
fn gated_checks(checkout: &str, gate: &std::path::Path) -> String {
    lw::CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "case \"$(basename \"$PWD\")\" in {checkout}) {} ;; esac\necho \"1..1\"\n",
            gate_loop(gate, "0.05")
        ),
        1,
    )
}

/// Three passes, one more than the sweep needs to act, leave the one running host of `prefix`
/// alone and file nothing about it. `prefix` names the gated suite's host (`...-u-`), not the
/// build before it, which ends by itself.
fn left_alone(d: &std::sync::Arc<mason_daemon::Daemon>, prefix: &str) {
    wait_for("the run after the landing to start", 300, || {
        !running_hosts(d, prefix).is_empty()
    });
    let before = running_hosts(d, prefix);
    for pass in 1..=3 {
        let filed = sweep_once(d);
        assert!(
            !filed.contains(&"orphan_host".to_string()),
            "pass {pass}: {filed:?} {:?}",
            d.store.bugs().unwrap()
        );
    }
    assert_eq!(running_hosts(d, prefix), before);
}

#[test]
fn a_post_land_run_of_a_landed_batch_is_left_alone() {
    let gate = tempfile::tempdir().unwrap();
    let go = gate.path().join("go");
    let checks = gated_checks("scratch-post*", &go);
    let w = lw::world_built(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
        &[("checks.sh", checks.as_str())],
    );
    let _open = OpenOnDrop(go.clone());
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    let batch = w.d.store.batches(Some("scratch"), 50).unwrap()[0].id;
    left_alone(&w.d, &format!("b{batch}-post-u-"));
    std::fs::write(&go, "").unwrap();
    wait_for("the run to be recorded", 300, || {
        !w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap()
            .is_empty()
    });
    let runs =
        w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap();
    assert_eq!(runs[0].outcome, "green", "{runs:?}");
}

#[test]
fn an_untested_landings_check_is_left_alone() {
    use mason_daemon::suites::{skip, OWED_TO_FULL_TEST};
    let gate = tempfile::tempdir().unwrap();
    let go = gate.path().join("go");
    let checks = gated_checks("scratch-untested*", &go);
    let w = lw::world_built(
        "window = \"1s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &[("checks.sh", checks.as_str())],
    );
    let _open = OpenOnDrop(go.clone());
    let t = w.task_with("untested", &[("a/x.txt", "1")], |w, t| {
        let why = format!("{OWED_TO_FULL_TEST}in a hurry");
        skip(&w.d, t, "step:test", &why, "owner", false).unwrap();
    });
    wait_for("it to land", 300, || w.landed(t));
    let batch = w.d.store.batches(Some("scratch"), 50).unwrap()[0].id;
    left_alone(&w.d, &format!("b{batch}-untested-u-"));
    std::fs::write(&go, "").unwrap();
    wait_for("the check to be over", 300, || {
        let note = w.d.store.batch(batch).unwrap().unwrap().note;
        note.contains(mason_daemon::postland_untested::DONE)
    });
}

#[test]
fn a_host_of_a_finished_batch_with_no_run_in_progress_is_stopped() {
    use mason_step_host::launcher::{spawn_host, SpawnOptions};
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let batch = d.store.add_batch("scratch", "", 1).unwrap();
    d.store
        .set_batch(batch, "landed", "", "", "", "", true, 2)
        .unwrap();
    let id = format!("b{batch}-post-u-tests");
    spawn_host(&SpawnOptions {
        host_bin: d.cfg.host_bin.clone(),
        root: d.cfg.hosts_dir(),
        id: id.clone(),
        cmd: vec!["sh".into(), "-c".into(), "sleep 300".into()],
        cwd: None,
        env: vec![],
        clear_env: false,
        stdin: None,
        linger: std::time::Duration::from_secs(5),
        heartbeat: d.cfg.heartbeat,
        agent: false,
    })
    .unwrap();
    wait_for("the host to run", 60, || !running_hosts(&d, &id).is_empty());
    // A run of another batch is in progress; it covers only its own hosts.
    let _other = d.after_landing.enter(&format!("b{batch}5-post"));
    sweep_once(&d);
    assert_eq!(sweep_once(&d), vec!["orphan_host"]);
    wait_for("the host to be stopped", 60, || {
        running_hosts(&d, &id).is_empty()
    });
}
