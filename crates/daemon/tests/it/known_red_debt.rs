// SPDX-License-Identifier: GPL-3.0-or-later

//! Known-red is a debt matched by error (#2387): a landing batch red on a ledger test fails it
//! the way the entry records is excused; the same test failing another way goes back to its
//! task; and more unexpired entries than `known_red_max` freeze landing and show in the header.

use crate::support;
use mason_daemon::views::Ctx;
use support::lw::*;
use support::*;

const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `integration`: red for every `red.NAME` file in the tree (only the ones asked for when the
/// rerun names some). Each red test prints a libtest-style block whose message is the file's
/// content, which is what the ledger entry's error is compared with.
const CHECKS: &str = r#"#!/bin/sh
shift
names=$(find . -name 'red.*' -not -path './.git/*' | sed 's|.*/red[.]||' | sort)
bad=0; i=0
out=""
for n in $names; do
  if [ $# -eq 0 ] || echo " $* " | grep -q " $n "; then
    i=$((i + 1)); echo "not ok $i - $n"; bad=1
    f=$(find . -name "red.$n" -not -path './.git/*' | head -1)
    out="$out
---- $n stdout ----
thread '$n' panicked at x.rs:1:1:
$(cat "$f")
"
  fi
done
if [ $bad -eq 0 ]; then echo "ok 1 - fine"; echo "1..1"; exit 0; fi
echo "1..$i"
printf '%s\n' "$out"
exit 1
"#;

const RERUN: &str = "#!/bin/sh\nexec sh checks.sh integration \"$@\"\n";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn debt_world(toml: &str, entries: &[(&str, &str)]) -> W {
    let w = world_rerun(toml, &[("checks.sh", CHECKS), ("rerun.sh", RERUN)]);
    let t = now();
    for (test, error) in entries {
        w.d.store
            .ledger_seen_red_with(
                "integration",
                test,
                "base",
                "0123456789abcdef",
                t,
                error,
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
    }
    w
}

#[test]
fn a_batch_red_on_a_ledger_test_with_the_recorded_error_is_excused() {
    let w = debt_world(
        "window = \"2s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[(
            "t_base",
            "thread 't_base' panicked at x.rs:1:1: red on develop",
        )],
    );
    let a = w.task("one", &[("x/red.t_base", "red on develop")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(a) && w.landed(b));
    assert!(w.sent_back(a).is_none() && w.sent_back(b).is_none());
}

#[test]
fn the_same_test_red_with_another_message_goes_back_to_its_task() {
    let w = debt_world(
        "window = \"2s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[(
            "t_base",
            "thread 't_base' panicked at x.rs:1:1: red on develop",
        )],
    );
    let a = w.task("bad", &[("x/red.t_base", "a different assertion")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the innocent one to land", 240, || w.landed(b));
    wait_for("the culprit to go back", 60, || w.sent_back(a).is_some());
    assert!(w.sent_back(b).is_none());
    assert!(!w.on_main("x/red.t_base"));
}

#[test]
fn more_entries_than_the_ceiling_freeze_landing_and_show_in_the_header() {
    let w = debt_world(TOML, &[("t_one", "e1"), ("t_two", "e2")]);
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    let freezes = w.d.store.freezes().unwrap();
    assert_eq!(freezes.len(), 1, "{freezes:?}");
    assert_eq!(freezes[0].source, "known-red-ceiling");
    let world = w.d.world().unwrap();
    let header = Ctx::new(&w.d, &world).header("");
    assert_eq!((header.known_red, header.known_red_max), (2, 1));
    assert!(
        header.banners.iter().any(|b| b.kind == "known_red_ceiling"),
        "{:?}",
        header.banners
    );
    // An entry that expires brings the count back to the ceiling and lifts the freeze.
    mason_daemon::attention::known_red_ceiling_pass(
        &w.d,
        now() + mason_store::KNOWN_RED_TTL_MS + 1,
    );
    assert!(w.d.store.freezes().unwrap().is_empty());
}

#[test]
fn each_daemon_reports_its_own_ceiling_in_the_header() {
    let one = debt_world(TOML, &[("t_one", "e1")]);
    let five = debt_world(
        "window = \"2s\"\nmax_size = 3\nknown_red_max = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[("t_one", "e1")],
    );
    mason_daemon::attention::known_red_ceiling_pass(&one.d, now());
    mason_daemon::attention::known_red_ceiling_pass(&five.d, now());
    let (wo, wf) = (one.d.world().unwrap(), five.d.world().unwrap());
    assert_eq!(Ctx::new(&one.d, &wo).header("").known_red_max, 1);
    assert_eq!(Ctx::new(&five.d, &wf).header("").known_red_max, 5);
}

fn exit_entry(d: &mason_daemon::Daemon, test: &str) {
    let t = now();
    d.store
        .ledger_seen_red_with(
            "exit-scripts",
            test,
            "base",
            "0123456789abcdef",
            t,
            "e",
            "scratch",
            t + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
}

fn entries(d: &mason_daemon::Daemon) -> Vec<String> {
    d.store
        .ledger()
        .unwrap()
        .into_iter()
        .map(|r| r.test)
        .collect()
}

#[test]
fn an_entry_of_a_script_deleted_from_develop_is_lifted_with_the_reason() {
    let (s, d, t, log) = crate::debt_moot::exit_world();
    exit_entry(&d, "s1");
    exit_entry(&d, "s2");
    // Stored under the name a `~ledger` re-run runs by.
    d.store
        .ledger_seen_red(
            "exit-scripts~ledger",
            "s3",
            "base",
            "0123456789abcdef",
            now(),
        )
        .unwrap();
    // Added by hand, with no project recorded.
    d.store
        .put_quarantine(
            "exit-scripts",
            "s3",
            "brian",
            now() + 3_600_000,
            "why",
            now(),
        )
        .unwrap();
    crate::debt_moot::delete_script(&s, "main", "s1");
    crate::debt_moot::delete_script(&s, "main", "s3");
    mason_daemon::suites::after_landing(&d, t);
    assert_eq!(entries(&d), vec!["s2".to_string()]);
    let why: Vec<_> = d
        .store
        .interventions(0)
        .unwrap()
        .into_iter()
        .filter(|i| i.kind == "known_red_lifted")
        .collect();
    assert_eq!(why.len(), 3, "{why:?}");
    assert!(
        why.iter()
            .all(|i| i.reason.starts_with("script deleted from main in ")),
        "{why:?}"
    );
    assert!(!log.exists(), "nothing ran");
}

#[test]
fn an_entry_of_a_script_missing_only_on_a_task_branch_stays() {
    let (s, d, t, _log) = crate::debt_moot::exit_world();
    exit_entry(&d, "s1");
    // Never on the base at all: a script still on its way there.
    exit_entry(&d, "s9");
    crate::debt_moot::delete_script(&s, "a-task", "s1");
    mason_daemon::suites::after_landing(&d, t);
    assert_eq!(entries(&d), vec!["s1".to_string(), "s9".to_string()]);
}
