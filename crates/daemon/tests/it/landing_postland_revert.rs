// SPDX-License-Identifier: GPL-3.0-or-later

//! #3027: `[on_red] post_land_revert`. A post-land red pinned on one landing, reproduced on that
//! landing's commit and green on its parent, is reverted on the base and the task goes back to
//! development; any other red files "Fix or revert" as before; with the key off nothing is
//! reverted.
//!
//! #4321: of a batch of several tasks only the one that turned the names red is reverted, all
//! when they cannot be told apart; a direct push is reverted when its grace is over and no fix
//! is coming; a migration is never reverted, and each refusal is named on the batch.
//!
//! Real git, real suites, the real coordinator, as in `landing_verify_after.rs`; no timing is
//! asserted.

use crate::support;
use mason_core::*;
use mason_daemon::outside_push::{pass_at, GRACE_MS, REVERT_GRACE_MS};
use support::lw::*;
use support::*;

fn toml(revert: bool) -> String {
    format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\
         [on_red]\npost_land_revert = {revert}\n"
    )
}

fn filed(w: &W, what: &str) -> usize {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::TaskFiled { title, .. } if title.contains(what)),
        )
        .count()
}

fn reopened(w: &W, t: TaskId) -> Option<String> {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .find_map(|e| match &e.event.kind {
            EventKind::Reopened { task, reason, .. } if *task == t => Some(reason.clone()),
            _ => None,
        })
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

#[test]
fn a_pinned_reproduced_culprit_is_reverted_and_sent_back() {
    let w = world_built(&toml(true), &[]);
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the revert", 300, || reopened(&w, bad).is_some());
    let reason = reopened(&w, bad).unwrap();
    assert!(reason.contains("reverted from"), "{reason}");
    assert!(!w.on_main("stale.a"), "the revert is on the base");
    assert!(!w.on_main("stale.b"));
    assert!(w
        .d
        .store
        .batches(Some("scratch"), 50)
        .unwrap()
        .iter()
        .any(|b| b.note.starts_with("revert of #")));
    wait_for("the hold to be absent", 60, || {
        w.d.landing().post_land_hold(pid(&w)).is_none()
    });
    assert_eq!(filed(&w, "Fix or revert"), 0);
}

#[test]
fn a_red_that_does_not_reproduce_files_fix_or_revert() {
    // `integration` is red on its first four invocations (the post-land run and its rerun, each
    // of which the suite judge repeats once when it is red) and green after (the confirmation
    // on the landing's own commit).
    let counter = outside_path("postland-revert");
    let flaky = format!(
        "#!/bin/sh\nc='{}'\nn=$(cat \"$c\" 2>/dev/null || echo 0)\necho $((n + 1)) > \"$c\"\n\
         echo 1..1\nif [ \"$n\" -lt 4 ]; then echo 'not ok 1 - integration (flaky)'; exit 1; fi\n\
         echo 'ok 1 - integration'\n",
        counter.display()
    );
    let w = world_built_tweaked(&toml(true), "", &[("flaky.sh", &flaky)], false, &|d| {
        // The post-land run runs what the landed range's impact picks (#3132): `a/**` also
        // picks `integration`, so the flaky suite is the one that runs for this landing.
        d.replacen(
            "\"a/**\" = [\"alpha\"]",
            "\"a/**\" = [\"alpha\", \"integration\"]",
            1,
        )
        .replacen(
            "command = \"sh checks.sh integration\"",
            "command = \"sh flaky.sh\"",
            1,
        )
    });
    let t = w.task("lands", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the fix task", 300, || filed(&w, "Fix or revert") == 1);
    assert!(w.on_main("a/x.txt"), "nothing was reverted");
    assert!(reopened(&w, t).is_none());
    let _ = std::fs::remove_file(&counter);
}

/// `integration` in a post-land run (a checkout on no `mason/` branch), when `state.integration`
/// is in the tree, prints what the directory it names says.
fn checks(post: &str) -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            r#"case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) ;; *)
  if [ "$n" = integration ] && [ -f state.integration ]; then
    d="$(cat state.integration)"
    {post}
    cat "$d/$f"; if grep -q '^not ok' "$d/$f"; then exit 1; fi; exit 0
  fi
;; esac
echo "1..1"
"#
        ),
        1,
    )
}

/// A directory outside the tree holding the TAP files `checks` prints.
fn says(files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "postland-says-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, tap) in files {
        std::fs::write(dir.join(name), tap).unwrap();
    }
    dir
}

const RED: &str = "1..1\nnot ok 1 - s1336\n";

#[test]
fn a_run_that_only_ran_out_of_time_moves_no_blame() {
    // Two landings owe one post-land run. The tip is red; the bisect's run of the first only
    // runs out of time, so it cannot say the first is to blame.
    let dir = says(&[
        ("tip", RED),
        (
            "first",
            "1..1\nnot ok 1 - s1336 (not run: out of time; run the check again to continue)\n",
        ),
    ]);
    let c = checks(r#"f=first; [ -f two.txt ] && f=tip"#);
    let w = world_built(&toml(false), &[("checks.sh", c.as_str())]);
    w.s.push_files(&[("state.integration", dir.to_str().unwrap())], "first");
    w.s.push_files(&[("two.txt", "1")], "second");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let first = sh(&w.s.repo, &["rev-parse", "origin/main~1"]);
    let second = sh(&w.s.repo, &["rev-parse", "origin/main"]);

    let W { s, d } = w;
    d.store
        .add_postland_pending("scratch", 9001, first.trim())
        .unwrap();
    d.store
        .add_postland_pending("scratch", 9002, second.trim())
        .unwrap();
    d.shut_down();
    let w = W { d: s.start(), s };
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    let hold = w.d.landing().post_land_hold(pid(&w)).unwrap();
    assert!(hold.reason.contains("after batch #9002"), "{}", hold.reason);
    // The fix task names the command that fits a landing that is no merge.
    let body =
        w.d.store
            .read_since(0, 100_000)
            .unwrap()
            .into_iter()
            .find_map(|e| match e.event.kind {
                EventKind::TaskFiled { body, title, .. } if title.contains("Fix or revert") => {
                    Some(body)
                }
                _ => None,
            })
            .unwrap();
    assert!(
        body.contains(&format!("`git revert {}`", second.trim())),
        "{body}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_confirming_run_red_on_another_test_reverts_nothing() {
    // The first four invocations are the post-land run and its rerun (see above), red on s1336;
    // the confirming run on the landing's commit is red on another test.
    let dir = says(&[("red", RED), ("other", "1..1\nnot ok 1 - s2\n")]);
    let c = checks(
        r#"c="$d/count"; k=$(cat "$c" 2>/dev/null || echo 0); echo $((k + 1)) > "$c"
    f=other; [ "$k" -lt 4 ] && f=red"#,
    );
    let w = world_built(&toml(true), &[("checks.sh", c.as_str())]);
    let t = w.task("lands", &[("state.integration", dir.to_str().unwrap())]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    assert!(w.on_main("state.integration"), "nothing was reverted");
    assert!(reopened(&w, t).is_none());
    assert_eq!(filed(&w, "Fix or revert"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_the_key_off_nothing_is_reverted() {
    let w = world_built(&toml(false), &[]);
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the fix task", 300, || filed(&w, "Fix or revert") == 1);
    assert!(w.on_main("stale.a"));
    assert!(reopened(&w, bad).is_none());
    // The daemon files the task before it writes the hold.
    wait_for("the hold to be set", 60, || {
        w.d.landing().post_land_hold(pid(&w)).is_some()
    });
    assert!(w.d.landing().post_land_hold(pid(&w)).is_some());
}

/// File `members` while an earlier landing is held at its lint, so that they queue up and then
/// land together as one batch. A task on the base lands alone as soon as it queues, so nothing
/// else puts several in one batch under `verify = "after"`.
fn landed_together(w: &W, members: &[&[(&str, &str)]]) -> Vec<TaskId> {
    let gate = outside_path("revert-batch-gate");
    std::fs::write(&gate, "").unwrap();
    w.task("earlier", &[("gate.lint", gate.to_str().unwrap())]);
    let entered = std::path::PathBuf::from(format!("{}.entered", gate.display()));
    wait_for("the earlier landing to be held", 300, || entered.exists());
    let tasks: Vec<TaskId> = members
        .iter()
        .enumerate()
        .map(|(i, files)| w.task(&format!("member {i}"), files))
        .collect();
    std::fs::remove_file(&gate).unwrap();
    wait_for("the members to land", 300, || {
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .iter()
            .any(|b| b.landed.split(',').count() == members.len())
    });
    tasks
}

fn batch_note(w: &W, what: &str) -> Option<String> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .find(|n| n.contains(what))
}

#[test]
fn the_red_member_of_a_batch_of_three_is_reverted_alone() {
    let w = world_built(&toml(true), &[]);
    let tasks = landed_together(
        &w,
        &[
            &[("one.txt", "1")],
            &[("stale.a", "1"), ("stale.b", "1")],
            &[("three.txt", "3")],
        ],
    );
    let (first, bad, last) = (tasks[0], tasks[1], tasks[2]);
    wait_for("the revert", 300, || reopened(&w, bad).is_some());
    assert!(!w.on_main("stale.a"), "the culprit is off the base");
    assert!(w.on_main("one.txt"), "the other members stay");
    assert!(w.on_main("three.txt"));
    assert!(reopened(&w, first).is_none());
    assert!(reopened(&w, last).is_none());
    let rows = w.d.store.reverts("scratch").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].action, "reverted");
}

#[test]
fn members_that_cannot_be_told_apart_are_reverted_together() {
    // With only one of the two files the run only runs out of time, so it cannot clear
    // whichever member was merged first.
    let c = CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if [ "$n" = integration ] && has one.txt && has two.txt; then echo 1..1; echo "not ok 1 - s1336"; exit 1; fi
if [ "$n" = integration ] && { has one.txt || has two.txt; }; then
  echo 1..1; echo "not ok 1 - s1336 (not run: out of time; run the check again to continue)"; exit 1
fi
echo "1..1"
"#,
        1,
    );
    let w = world_built(&toml(true), &[("checks.sh", c.as_str())]);
    let tasks = landed_together(&w, &[&[("one.txt", "1")], &[("two.txt", "2")]]);
    wait_for("both to be sent back", 300, || {
        tasks.iter().all(|t| reopened(&w, *t).is_some())
    });
    assert!(!w.on_main("one.txt"));
    assert!(!w.on_main("two.txt"));
}

#[test]
fn a_migration_is_never_reverted() {
    let w = world_built(&toml(true), &[]);
    let bad = w.task(
        "adds a migration",
        &[
            ("stale.a", "1"),
            ("stale.b", "1"),
            ("crates/store/src/migrations.rs", "// a step\n"),
        ],
    );
    wait_for("the fix task", 300, || filed(&w, "Fix or revert") == 1);
    wait_for("the refusal", 60, || {
        batch_note(&w, "not reverted: it changes the store migrations").is_some()
    });
    assert!(w.on_main("stale.a"));
    assert!(w.on_main("crates/store/src/migrations.rs"));
    assert!(reopened(&w, bad).is_none());
    assert!(w.d.store.reverts("scratch").unwrap().is_empty());
}

#[test]
fn a_refusal_is_named_on_the_batch() {
    let w = world_built(&toml(true), &[]);
    let bad = w.task("Fix a thing", &[("stale.a", "1"), ("stale.b", "1")]);
    let why = format!("not reverted: task #{} is a fix task", bad.0);
    wait_for("the refusal on the batch", 300, || {
        batch_note(&w, &why).is_some()
    });
    wait_for("the refusal on the incident", 60, || {
        mason_daemon::incident::all_of(&w.d, "scratch")
            .iter()
            .any(|i| i.line("main", i.opened_ms).contains(&why))
    });
    assert!(w.on_main("stale.a"));
}

/// A direct push that turns `integration` red, run and confirmed by the watch: the clock at the
/// confirmation and the fix tasks it filed. The clock is a day ahead, so the daemon's own pass
/// finds nothing due.
fn red_direct_push(w: &W) -> (u64, Vec<u64>) {
    let t0 = mason_daemon::daemon::now_ms() + 86_400_000;
    assert!(pass_at(&w.d, t0).is_empty());
    w.s.push_files(&[("red.integration", "x\n")], "hand merge that breaks it");
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    assert!(pass_at(&w.d, t0 + 1).is_empty());
    let at = t0 + 1 + GRACE_MS;
    let ran = pass_at(&w.d, at);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(!ran[0].green, "{ran:?}");
    (at, ran[0].fixes.clone())
}

const DIRECT: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\
     [on_red]\npost_land_revert = true\n";

fn reverted_alert(w: &W) -> bool {
    w.d.landing()
        .attention()
        .iter()
        .any(|(_, _, text)| text.contains("after a direct push: reverted"))
}

#[test]
fn a_direct_push_is_reverted_only_after_its_grace() {
    let w = world_built(DIRECT, &[]);
    let (at, _) = red_direct_push(&w);
    pass_at(&w.d, at + REVERT_GRACE_MS - 1);
    assert!(w.on_main("red.integration"), "still in its grace");
    assert!(!reverted_alert(&w));
    pass_at(&w.d, at + REVERT_GRACE_MS);
    assert!(!w.on_main("red.integration"), "reverted");
    assert!(reverted_alert(&w), "{:?}", w.d.landing().attention());
    let rows = w.d.store.reverts("scratch").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
}

#[test]
fn a_fix_that_is_landing_stops_the_revert_of_a_direct_push() {
    let w = world_built(DIRECT, &[]);
    let (at, fixes) = red_direct_push(&w);
    let fix = TaskId(fixes[0]);
    // The fix is held in its batch's run while this file is there.
    let gate = outside_path("revert-fix-gate");
    std::fs::write(&gate, "").unwrap();
    w.branch_for(
        fix,
        "the fix",
        &[("gate.integration", gate.to_str().unwrap())],
    );
    w.to_landing(fix);
    pass_at(&w.d, at + REVERT_GRACE_MS);
    assert!(w.on_main("red.integration"), "left to the fix");
    assert!(!reverted_alert(&w));
    assert!(w.d.store.reverts("scratch").unwrap().is_empty());
    let _ = std::fs::remove_file(&gate);
}
