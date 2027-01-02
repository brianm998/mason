// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 5066: a rerun that MASON itself cancelled says nothing about the change and is not the
//! runner's fault: the verdict names what the batch's earlier red run failed. The fake CI's
//! first run names a test; every later one is `bymason:`. No timing is asserted.

use crate::support;
use support::lw::*;
use support::*;

#[test]
fn a_cancelled_rerun_keeps_the_earlier_runs_failing_tests() {
    let log = std::sync::Mutex::new(std::path::PathBuf::new());
    let toml = "mode = \"direct-ci\"\nwindow = \"5s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"blame-by-author\", \"bisect\"]\n";
    let w = world_with(
        toml,
        &|s| {
            let (trigger, _, l) = ci_scripts(s.root.path(), &s.origin);
            let status = format!(
                "if [ $(wc -l < '{}') -le 1 ]; then said='names: integration=ExportTest.defaultNames'; \
                 else said='bymason: integration'; fi; \
                 echo red; echo integration; echo infra:; echo \"$said\"",
                l.display()
            );
            *log.lock().unwrap() = l;
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\ninfra_judge = false\npoll_s = 1\ntimeout_s = 120\n",
                q(&trigger),
                q(&status)
            )
        },
        &[],
    );
    let triggers = log.lock().unwrap().clone();
    let t = w.task("breaks CI", &[("x/ok.txt", "1")]);
    wait_for("it to be sent back", 120, || w.sent_back(t).is_some());
    let batches = w.d.store.batches(None, 50).unwrap();
    let notes: String = batches.iter().map(|b| format!("{}\n", b.note)).collect();
    assert!(
        std::fs::read_to_string(triggers).unwrap().lines().count() >= 2,
        "the red was rerun: {:?}\n{notes}",
        w.sent_back(t)
    );
    assert!(
        notes.contains("the failures are the earlier run's: integration (ExportTest.defaultNames)"),
        "{notes}"
    );
    assert!(!notes.contains("could not verify"), "{notes}");
}
