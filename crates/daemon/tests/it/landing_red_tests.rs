// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::{lw, wait_for};
use mason_daemon::views::Ctx;
use mason_protocol::{BatchDetail, RedTest};

const CHECKS: &str = r#"#!/bin/sh
shift
count=0
red=0
for name in ${*:-base_test culprit_test}; do
  count=$((count + 1))
  case "$name" in
    base_test) path=x/base.rs ;;
    culprit_test) path=x/culprit.rs ;;
    *) exit 2 ;;
  esac
  if [ -f "$path" ]; then
    echo "not ok $count - $name"
    echo "---- $name stdout ----"
    echo "thread '$name' panicked at $path:7:3:"
    echo "assertion failed"
    red=1
  else
    echo "ok $count - $name"
  fi
done
echo "1..$count"
exit "$red"
"#;

const RERUN: &str = "#!/bin/sh\nexec sh checks.sh integration \"$@\"\n";

fn config(size: usize) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n"
    )
}

fn detail(w: &lw::W, batch: u64) -> BatchDetail {
    let world = w.d.world().unwrap();
    Ctx::new(&w.d, &world).batch_detail(batch)
}

fn red<'a>(detail: &'a BatchDetail, name: &str) -> &'a RedTest {
    detail
        .red_tests
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("missing {name}: {:?}", detail.red_tests))
}

#[test]
fn mixed_batch_cli_after_restart() {
    let w = lw::world_rerun(
        &config(4),
        &[
            ("checks.sh", CHECKS),
            ("rerun.sh", RERUN),
            ("x/base.rs", "base_test\n"),
        ],
    );
    let a = w.task("first", &[("b/first.txt", "1")]);
    let b = w.task("second", &[("b/second.txt", "2")]);
    let culprit = w.task("culprit", &[("x/culprit.rs", "fn culprit_test() {}\n")]);
    let c = w.task("third", &[("b/third.txt", "3")]);
    wait_for("the four-task batch to finish", 180, || {
        w.sent_back(culprit).is_some() && [a, b, c].into_iter().all(|t| w.landed(t))
    });
    let batch =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .find(|b| b.tasks.split(',').count() == 4)
            .expect("batch of four");
    let report = detail(&w, batch.id);
    assert_eq!(report.red_tests.len(), 2, "{report:?}");
    let base = red(&report, "base_test");
    assert_eq!(base.base, "red");
    assert_eq!(base.outcome, "excused");
    assert!(base.parked_tasks.is_empty());
    assert!(
        base.base_verdict
            .starts_with("red at the base (ledger, fix #"),
        "{base:?}"
    );
    let base_verdict = base.base_verdict.clone();

    let bad = red(&report, "culprit_test");
    assert_eq!(bad.suite, "integration");
    assert_eq!(bad.location, "x/culprit.rs:7");
    assert!(bad.first_failure_line.contains("panicked"));
    assert!(bad.first_run.starts_with(&format!("b{}-", batch.id)));
    assert_eq!(bad.rerun, "reproduced");
    assert_eq!(bad.base, "green");
    assert_eq!(bad.outcome, "parked");
    assert_eq!(bad.parked_tasks, [culprit.0]);
    assert!(
        bad.suspects
            .iter()
            .any(|s| s.task == culprit.0 && s.reason.contains("culprit.rs")),
        "{bad:?}"
    );
    assert!(bad
        .reproduced_by
        .iter()
        .any(|s| s.reproduced && report.splits[s.split as usize].tasks == [culprit.0]));
    assert!(bad
        .reproduced_by
        .iter()
        .any(|s| !s.reproduced && report.splits[s.split as usize].tasks.is_empty()));

    // The subprocess opens the same store after the original daemon drops.
    let lw::W { s, d } = w;
    drop(d);
    let mut restarted = s.masond(&[], &[]);
    s.wait_daemon(&mut restarted);
    let status = s.mason_ok(&["landing"]);
    assert!(
        status.contains(&format!(
            "base_test — real, {base_verdict}, excused (base red) [integration]"
        )),
        "{status}"
    );
    assert!(
        status.contains(&format!(
            "culprit_test — real, green at the base, pinned on #{} (split ",
            culprit.0
        )),
        "{status}"
    );
    assert!(status.contains("reproduced it alone)"), "{status}");
    let status: serde_json::Value =
        serde_json::from_str(&s.mason_ok(&["landing", "--json"])).unwrap();
    let finished = status["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == batch.id)
        .unwrap();
    let persisted: Vec<RedTest> = serde_json::from_value(finished["red_tests"].clone()).unwrap();
    assert_eq!(persisted, report.red_tests);
}

#[test]
fn an_immediate_rerun_keeps_the_flaky_red_test_in_the_batch_detail() {
    let dir = tempfile::tempdir().unwrap();
    let marker = lw::q(dir.path().join("first").to_str().unwrap());
    let checks = format!(
        "echo '1..1'\nif [ ! -e \"{marker}\" ]; then\n  touch \"{marker}\"\n  echo 'not ok 1 - flaky_test'\n  exit 1\nfi\necho 'ok 1 - flaky_test'\n"
    );
    let w = lw::world_rerun(&config(1), &[("checks.sh", &checks), ("rerun.sh", RERUN)]);
    let task = w.task("add file", &[("x/fine.txt", "green")]);
    wait_for("the flaky batch to land", 120, || w.landed(task));
    let batch = w.d.store.batches(Some("scratch"), 1).unwrap().remove(0);
    let report = detail(&w, batch.id);
    let test = red(&report, "flaky_test");
    assert_eq!(test.first_failure_line, "not ok 1 - flaky_test");
    assert_eq!(test.rerun, "passed");
    assert_eq!(test.base, "not_run");
    assert_eq!(test.outcome, "flaky");
}
