// SPDX-License-Identifier: GPL-3.0-or-later

//! #3977: a post-land hold keeps what was red, and lifts only when each of those names was
//! proved green. Real git, real suites, the real coordinator; no timing is asserted.
//!
//! `integration` prints the TAP lines of a file outside the tree: `batch` in a landing batch's
//! checkout (on a `mason/` branch), `post` in a post-land or lift run.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use std::path::PathBuf;

const RED: &str = "1..1\nnot ok 1 - s1336\n";
const TWO_RED: &str = "1..2\nnot ok 1 - s1336\nnot ok 2 - s2\n";
const OTHER: &str = "1..1\nok 1 - other\n";

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

fn checks() -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"if [ "$n" = integration ] && [ -f state.integration ]; then
  d="$(cat state.integration)"
  case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) f="$d/batch";; *) f="$d/post";; esac
  cat "$f"; if grep -q '^not ok' "$f"; then exit 1; fi; exit 0
fi
echo "1..1"
"#,
        1,
    )
}

/// The directory outside the tree that says what `integration` prints.
struct Says(PathBuf);

impl Says {
    fn new(batch: &str, post: &str) -> Says {
        let dir = outside_path("says");
        std::fs::create_dir_all(&dir).unwrap();
        let says = Says(dir);
        says.set("batch", batch);
        says.set("post", post);
        says
    }

    fn set(&self, which: &str, tap: &str) {
        std::fs::write(self.0.join(which), tap).unwrap();
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Says {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pid(d: &Daemon) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn red_of(d: &Daemon) -> Vec<(String, String)> {
    d.landing()
        .post_land_hold(pid(d))
        .map(|h| h.red)
        .unwrap_or_default()
}

fn named(tests: &[&str]) -> Vec<(String, String)> {
    tests
        .iter()
        .map(|t| ("integration".to_string(), t.to_string()))
        .collect()
}

fn land(w: &W, title: &str, files: &[(&str, &str)]) {
    let t = w.task(title, files);
    wait_for("it to land", 300, || w.landed(t));
}

fn run_over(d: &Daemon) {
    wait_for("the post-land run to be over", 300, || {
        d.store.postland_pending().unwrap().is_empty()
    });
}

/// A world held after a landing whose post-land run printed `post`.
fn held_world(says: &Says) -> W {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    land(&w, "breaks it", &[("state.integration", says.path())]);
    wait_for("the hold", 300, || !red_of(&w.d).is_empty());
    run_over(&w.d);
    w
}

/// Two landings one after the other: when the second is on the base, the first's batch is over,
/// with whatever it does to the hold.
fn land_two_more(w: &W) {
    land(w, "another", &[("one.more", "1")]);
    land(w, "and another", &[("two.more", "1")]);
}

/// Two of these tests that started together shared a directory, so each read what the other's
/// `integration` printed.
#[test]
fn tests_that_start_together_share_no_directory_outside_the_tree() {
    let start = std::sync::Barrier::new(8);
    let made: Vec<PathBuf> = std::thread::scope(|sc| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                sc.spawn(|| {
                    start.wait();
                    (0..5_000).map(|_| outside_path("n")).collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    let names: std::collections::BTreeSet<_> = made.iter().collect();
    assert_eq!(names.len(), made.len());
}

#[test]
fn a_verified_batch_that_did_not_run_the_red_script_keeps_the_hold() {
    let says = Says::new(OTHER, RED);
    let w = held_world(&says);
    assert_eq!(red_of(&w.d), named(&["s1336"]));
    // The ledger keeps how it failed and whose it is.
    let entry =
        w.d.store
            .ledger()
            .unwrap()
            .into_iter()
            .find(|e| e.suite == "integration" && e.test == "s1336")
            .expect("the red is in the known-red record");
    assert_eq!(entry.project, "scratch");
    assert!(!entry.first_error.is_empty());

    land_two_more(&w);
    assert_eq!(red_of(&w.d), named(&["s1336"]), "still held");
    assert_eq!(
        w.d.store.postland_hold_red("scratch").unwrap(),
        named(&["s1336"])
    );
}

#[test]
fn a_run_that_passes_the_red_script_lifts_the_hold() {
    let says = Says::new(OTHER, TWO_RED);
    let w = held_world(&says);
    assert_eq!(red_of(&w.d), named(&["s1336", "s2"]));

    // One of the two proved: the other is still held.
    says.set("batch", "1..1\nok 1 - s1336\n");
    land(&w, "fixes one", &[("fix.one", "1")]);
    wait_for("one name to be left", 300, || {
        red_of(&w.d) == named(&["s2"])
    });

    says.set("batch", "1..1\nok 1 - s2\n");
    land(&w, "fixes the other", &[("fix.two", "1")]);
    wait_for("the hold to lift", 300, || {
        w.d.landing().post_land_hold(pid(&w.d)).is_none()
    });
    assert!(w.d.store.postland_holds().unwrap().is_empty());
}

#[test]
fn a_range_with_nothing_to_run_keeps_the_hold() {
    let says = Says::new(OTHER, RED);
    let w = held_world(&says);
    // A commit that changes no file selects no suite.
    let pusher = w.s.repo.parent().unwrap().join("pusher");
    sh(&pusher, &["pull", "-q", "origin", "main"]);
    sh(&pusher, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    sh(&pusher, &["push", "-q", "origin", "HEAD:main"]);
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let tip = sh(&w.s.repo, &["rev-parse", "origin/main"]);

    let W { s, d } = w;
    d.store
        .add_postland_pending("scratch", 9001, tip.trim())
        .unwrap();
    d.shut_down();
    let d2 = s.start();
    run_over(&d2);
    assert!(
        d2.store
            .postland_runs(Some("scratch"), 0, u64::MAX >> 1)
            .unwrap()
            .iter()
            .any(|r| r.tip == tip.trim() && r.detail == "no suite to run"),
        "the range selected nothing"
    );
    assert_eq!(red_of(&d2), named(&["s1336"]), "still held");
}

#[test]
fn the_hold_is_in_place_before_the_bisect_runs() {
    let says = Says::new(OTHER, RED);
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    let gate = says.0.join("gate");
    let entered = says.0.join("gate.entered");
    // Two landings that owe one post-land run: the bisect runs the first, which has no
    // `one.txt` and so waits at the gate.
    w.s.push_files(
        &[
            ("state.integration", says.path()),
            ("gate.integration", gate.to_str().unwrap()),
        ],
        "first",
    );
    w.s.push_files(&[("one.txt", "1")], "second");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let first = sh(&w.s.repo, &["rev-parse", "origin/main~1"]);
    let second = sh(&w.s.repo, &["rev-parse", "origin/main"]);
    std::fs::write(&gate, "x").unwrap();

    let W { s, d } = w;
    d.store
        .add_postland_pending("scratch", 9001, first.trim())
        .unwrap();
    d.store
        .add_postland_pending("scratch", 9002, second.trim())
        .unwrap();
    d.shut_down();
    let d2 = s.start();
    wait_for("the bisect to run", 300, || entered.exists());
    assert_eq!(red_of(&d2), named(&["s1336"]), "held while it bisects");
    assert_eq!(
        d2.store.postland_hold_red("scratch").unwrap(),
        named(&["s1336"])
    );
    std::fs::remove_file(&gate).unwrap();
    run_over(&d2);
    let hold = d2.landing().post_land_hold(pid(&d2)).unwrap();
    assert!(
        hold.reason.contains("after batch #9001"),
        "refined with the culprit: {}",
        hold.reason
    );
}

#[test]
fn the_red_names_survive_a_restart() {
    let says = Says::new(OTHER, RED);
    let w = held_world(&says);
    let W { s, d } = w;
    d.shut_down();
    let d2 = s.start();
    assert_eq!(red_of(&d2), named(&["s1336"]));
    let w = W { s, d: d2 };
    land_two_more(&w);
    assert_eq!(red_of(&w.d), named(&["s1336"]), "still held");
}

/// A held world whose red has its fix filed, and that fix.
fn held_with_fix(says: &Says) -> (W, TaskId) {
    let w = held_world(says);
    let fix = w.d.landing().post_land_hold(pid(&w.d)).unwrap().fix;
    (w, TaskId(fix.expect("a fix task")))
}

fn queued(w: &W) -> Task {
    let t = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    w.d.world().unwrap().tasks[&t].clone()
}

fn filed(w: &W) -> usize {
    w.d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.starts_with("Fix or revert"))
        .count()
}

/// Make the post-land run of a commit pushed now, and wait for it to be over.
fn run_again(w: W, file: &str, batch: u64) -> W {
    w.s.push_files(&[(file, "1")], file);
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let tip = sh(&w.s.repo, &["rev-parse", "origin/main"]);
    let W { s, d } = w;
    d.store
        .add_postland_pending("scratch", batch, tip.trim())
        .unwrap();
    d.shut_down();
    let d = s.start();
    run_over(&d);
    W { s, d }
}

/// Replace the ledger entry of the red script with one that records `error`.
fn record_error(w: &W, error: &str, fix: TaskId) {
    let now = mason_daemon::daemon::now_ms();
    let name = ["s1336".to_string()];
    w.d.store.ledger_lift("integration", &name).unwrap();
    w.d.store
        .ledger_seen_red_with(
            "integration",
            "s1336",
            "base",
            "abc",
            now,
            error,
            "scratch",
            now + 3_600_000,
        )
        .unwrap();
    w.d.store
        .ledger_set_fix("integration", "s1336", fix.0)
        .unwrap();
}

#[test]
fn a_known_red_with_a_live_fix_admits_other_tasks() {
    let says = Says::new(OTHER, RED);
    let (w, fix) = held_with_fix(&says);
    let t = queued(&w);
    assert_eq!(w.d.post_land_admission_hold(&t), None);
    assert_eq!(red_of(&w.d), named(&["s1336"]), "the row stays");
    let world = w.d.world().unwrap();
    let said = mason_daemon::redlane::goes_on(&w.d, &world, pid(&w.d), 10);
    assert_eq!(
        said,
        Some(format!(
            "known red: s1336 (fix #{}); other work goes on",
            fix.0
        ))
    );

    // A later run red the same way raises nothing new.
    let reason = w.d.landing().post_land_hold(pid(&w.d)).unwrap().reason;
    let w = run_again(w, "third", 9001);
    let hold = w.d.landing().post_land_hold(pid(&w.d)).unwrap();
    assert_eq!((hold.reason, hold.red), (reason, named(&["s1336"])));
    assert_eq!(filed(&w), 1);
    let runs =
        w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX >> 1)
            .unwrap();
    assert!(
        runs.iter().any(|r| r.detail.contains("known red")),
        "{runs:?}"
    );

    // One that fails another way than recorded is a new red: it holds.
    record_error(&w, "assertion failed: another thing entirely", fix);
    let t = queued(&w);
    assert_eq!(w.d.post_land_admission_hold(&t), None);
    let w = run_again(w, "fourth", 9002);
    assert!(w.d.post_land_admission_hold(&t).is_some());
}

#[test]
fn the_hold_applies_again_when_the_fix_fails() {
    let says = Says::new(OTHER, RED);
    let (w, fix) = held_with_fix(&says);
    let t = queued(&w);
    assert_eq!(w.d.post_land_admission_hold(&t), None);
    w.d.emit(EventKind::Canceled {
        task: fix,
        delete_branch: false,
    })
    .unwrap();
    assert!(w.d.post_land_admission_hold(&t).is_some());
}

#[test]
fn an_entry_without_an_error_keeps_the_hold() {
    let says = Says::new(OTHER, RED);
    let (w, fix) = held_with_fix(&says);
    let t = queued(&w);
    record_error(&w, "", fix);
    assert!(w.d.post_land_admission_hold(&t).is_some());
}

const HOUR: u64 = 3_600_000;

/// A held world with `extra` in the project file, and its fix canceled so the hold holds.
fn held_without_fix(says: &Says, extra: &str) -> W {
    let c = checks();
    let w = world_built_extra(&toml(), extra, &[("checks.sh", c.as_str())], false);
    land(&w, "breaks it", &[("state.integration", says.path())]);
    wait_for("the hold", 300, || !red_of(&w.d).is_empty());
    run_over(&w.d);
    let fix = w.d.landing().post_land_hold(pid(&w.d)).unwrap().fix;
    w.d.emit(EventKind::Canceled {
        task: TaskId(fix.expect("a fix task")),
        delete_branch: false,
    })
    .unwrap();
    w
}

fn since_of(d: &Daemon) -> u64 {
    d.landing().post_land_hold(pid(d)).unwrap().since
}

fn hold_alerts(d: &Daemon, now: u64) -> Vec<(String, String, String)> {
    let world = d.world().unwrap();
    let mut a = mason_daemon::redlane::alerts(d, &world, now);
    a.retain(|a| a.0.starts_with("post-land-hold-lifted:"));
    a
}

#[test]
fn a_hold_past_its_limit_admits_tasks_and_still_bars_landing_alone() {
    let says = Says::new(OTHER, RED);
    // One second: the hold is past it by the time the next task has been tested.
    let w = held_without_fix(&says, "post_land_hold_max_s = 1\n");
    let t = queued(&w);
    let since = since_of(&w.d);
    assert!(w.d.post_land_admission_hold_at(&t, since + 999).is_some());
    assert_eq!(w.d.post_land_admission_hold_at(&t, since + 1_000), None);
    assert_eq!(red_of(&w.d), named(&["s1336"]), "the hold stays");

    // It still may not land alone: it goes through a batch.
    let later = w.task("lands in a batch", &[("later.one", "1")]);
    wait_for("it to land", 300, || w.landed(later));
    let rows = w.d.store.batches(Some("scratch"), 50).unwrap();
    let row = rows
        .iter()
        .find(|b| b.landed.split(',').any(|n| n.trim() == later.0.to_string()))
        .expect("its batch");
    assert!(
        !row.note.starts_with(mason_daemon::landing::LANDED_ALONE),
        "{}",
        row.note
    );
}

#[test]
fn the_limit_counts_from_the_first_hold_across_a_restart_and_a_renewal() {
    let says = Says::new(OTHER, RED);
    let w = held_without_fix(&says, "");
    let hold = w.d.landing().post_land_hold(pid(&w.d)).unwrap();
    let began = hold.since - 5 * HOUR;
    w.d.store
        .put_postland_hold_red("scratch", &hold.reason, hold.fix, &hold.red, began)
        .unwrap();
    let W { s, d } = w;
    d.shut_down();
    let d = s.start();
    assert_eq!(since_of(&d), began, "kept across the restart");

    // A new name while the first is still red: the same hold.
    says.set("post", "1..1\nnot ok 1 - s2\n");
    let w = run_again(W { s, d }, "renews", 9001);
    assert_eq!(red_of(&w.d), named(&["s1336", "s2"]));
    assert_eq!(since_of(&w.d), began);
    assert_eq!(w.d.store.stamp_postland_hold("scratch", 1).unwrap(), began);

    // Once it is gone, a red starts afresh.
    assert!(w.d.landing().lift_post_land_hold_stored(&w.d, pid(&w.d)));
    // Another name: the two above are known reds with a live fix, which put no hold.
    says.set("post", "1..1\nnot ok 1 - s3\n");
    let w = run_again(w, "red.again", 9002);
    assert!(since_of(&w.d) > began + 4 * HOUR);
}

#[test]
fn a_hold_past_its_limit_alerts_once() {
    let says = Says::new(OTHER, RED);
    let w = held_without_fix(&says, "post_land_hold_max_s = 7200\n");
    let since = since_of(&w.d);
    let fix =
        w.d.landing()
            .post_land_hold(pid(&w.d))
            .unwrap()
            .fix
            .unwrap();
    assert!(hold_alerts(&w.d, since + 2 * HOUR - 1).is_empty());
    let first = hold_alerts(&w.d, since + 2 * HOUR);
    assert_eq!(first.len(), 1, "{first:?}");
    let text = &first[0].2;
    assert!(text.contains("s1336"), "{text}");
    assert!(text.contains(&format!("fix #{fix} is canceled")), "{text}");
    // Later, it is the same condition: the same key, so it is not told again.
    let later = hold_alerts(&w.d, since + 9 * HOUR);
    assert_eq!(later.len(), 1, "{later:?}");
    assert_eq!(later[0].0, first[0].0);
}

#[test]
fn a_limit_of_zero_never_lifts() {
    let says = Says::new(OTHER, RED);
    let w = held_without_fix(&says, "post_land_hold_max_s = 0\n");
    let t = queued(&w);
    let later = since_of(&w.d) + 1_000 * HOUR;
    assert!(w.d.post_land_admission_hold_at(&t, later).is_some());
    assert!(hold_alerts(&w.d, later).is_empty());
}
