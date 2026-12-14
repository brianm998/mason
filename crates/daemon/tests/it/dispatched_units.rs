// SPDX-License-Identifier: GPL-3.0-or-later

//! s1715: a GitHub run that was dispatched holds its runner units in the broker until its record
//! ends, whichever path dispatched it. A run found after a restart (its record says
//! `dispatched=1 completed=0`) with no holder is counted, under the check's own label, so the
//! test steps that wait for the pool are not passed by it.
//!
//! No duration is asserted: the units are looked at after the reconcile has run, and the end of
//! the run is written to its record before the probe that frees them is waited for.

use crate::support;
use crate::support::lw::*;
use mason_step_host::registry::write_kv;
use support::wait_for;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3
"#;

fn record(path: &std::path::Path, completed: bool) {
    write_kv(
        path,
        &[
            (
                "ref_name",
                "mason/run/p/t1688r1-check-exit-scripts3".to_string(),
            ),
            ("sha", "abc".to_string()),
            ("runs_on", "ubuntu-latest".to_string()),
            ("dispatched", "1".to_string()),
            ("completed", (completed as u8).to_string()),
            ("collected", (completed as u8).to_string()),
            ("shards", "1,2,3,4".to_string()),
        ],
    )
    .unwrap();
}

#[test]
fn a_dispatched_run_with_no_holder_is_counted_until_its_record_ends() {
    let (url, _n, _server) = crate::landing::silent_github();
    std::env::set_var("MASON_T1715_TOKEN", "x");
    let extra = move |_: &support::Scratch| {
        format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T1715_TOKEN\"\nruns_on = \"ubuntu-latest\"\n"
        )
    };
    let w = world_with("", &extra, &[(".mason/mason.toml", DEFINITION)]);
    let dir = w.d.cfg.data_dir.join("t").join("1688");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = dir.join("t1688r1-check-exit-scripts3.remote");
    record(&rec, false);
    let before = w.d.broker.used("gha");
    let found =
        mason_daemon::remote::reconcile_out_runs_in(&w.d.broker, std::slice::from_ref(&dir));
    assert_eq!(found, vec![rec.clone()]);
    assert_eq!(
        w.d.broker.used("gha"),
        before + 4,
        "the run's four jobs are counted"
    );
    // Counted once, however many times it is looked at.
    assert!(
        mason_daemon::remote::reconcile_out_runs_in(&w.d.broker, std::slice::from_ref(&dir))
            .is_empty()
    );
    assert_eq!(w.d.broker.used("gha"), before + 4);
    // The run ends: its units are freed by the broker's own probe.
    record(&rec, true);
    wait_for("the ended run's units to be freed", 180, || {
        w.d.broker.used("gha") == before
    });
}
