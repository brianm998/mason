// SPDX-License-Identifier: GPL-3.0-or-later

//! #3027: `[on_red] post_land_revert`. A post-land red pinned on one landing, reproduced on that
//! landing's commit and green on its parent, is reverted on the base and the task goes back to
//! development; any other red files "Fix or revert" as before; with the key off nothing is
//! reverted.
//!
//! Real git, real suites, the real coordinator, as in `landing_verify_after.rs`; no timing is
//! asserted.

use crate::support;
use mason_core::*;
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
    let counter = std::env::temp_dir().join(format!(
        "postland-revert-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let flaky = format!(
        "#!/bin/sh\nc='{}'\nn=$(cat \"$c\" 2>/dev/null || echo 0)\necho $((n + 1)) > \"$c\"\n\
         echo 1..1\nif [ \"$n\" -lt 4 ]; then echo 'not ok 1 - integration (flaky)'; exit 1; fi\n\
         echo 'ok 1 - integration'\n",
        counter.display()
    );
    let w = world_built_tweaked(
        &toml(true),
        "",
        &[("flaky.sh", &flaky)],
        false,
        &|d| {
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
        },
    );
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
    let body = w
        .d
        .store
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
