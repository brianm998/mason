// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 15: each landing mode end to end against a local fake git host and a
//! fake CI (scripts over the bare repository): green, red with a culprit, and,
//! in the CI modes, a base that moves while CI runs.

use crate::support;
use mason_core::*;
use mason_landing::git;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::lw::*;
use support::*;

pub(crate) fn toml_sized(mode: &str, size: usize, more: &str) -> String {
    format!("mode = \"{mode}\"\nwindow = \"30s\"\nmax_size = {size}\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n{more}")
}

fn toml(mode: &str, more: &str) -> String {
    toml_sized(mode, 2, more)
}

/// For a test that files one task: a batch of exactly `max_size` forms at once, so the window
/// is not waited out.
pub(crate) fn toml_solo(mode: &str, more: &str) -> String {
    toml_sized(mode, 1, more)
}

fn remote_branches(s: &Scratch) -> Vec<String> {
    sh(
        &s.origin,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .lines()
    .filter(|b| b.starts_with("mason/ci/") || b.starts_with("mason/pr/"))
    .map(String::from)
    .collect()
}

fn triggers(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().count())
}

// ---- direct-ci ------------------------------------------------------------------------------

fn ci_world(mode: &str) -> (W, PathBuf) {
    ci_world_in(&toml(mode, ""))
}

fn ci_world_solo(mode: &str) -> (W, PathBuf) {
    ci_world_in(&toml_solo(mode, ""))
}

fn ci_world_in(landing: &str) -> (W, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let w = world_with(
        landing,
        &|s| {
            let (sec, l) = ci_section(s);
            *log.lock().unwrap() = l;
            sec
        },
        &[],
    );
    let l = log.lock().unwrap().clone();
    (w, l)
}

#[test]
fn direct_ci_pushes_a_candidate_runs_ci_and_fast_forwards_the_base() {
    let (w, log) = ci_world("direct-ci");
    let a = w.task("one", &[("x/a.txt", "1")]);
    let b = w.task("two", &[("x/b.txt", "2")]);
    wait_for("both to land", 90, || w.landed(a) && w.landed(b));
    assert_eq!(triggers(&log), 1, "one CI run for the whole batch");
    let t = std::fs::read_to_string(&log).unwrap();
    assert!(t.starts_with("mason/ci/scratch-b1-"), "{t}");
    assert!(w.on_main("x/a.txt") && w.on_main("x/b.txt"));
    // A fast-forward: no merge commit at the tip other than the batch's own merges, and the
    // candidate ref is gone.
    wait_for("the candidate to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
    assert!(w.d.store.open_refs("scratch").unwrap().is_empty());
}

#[test]
fn direct_ci_red_goes_to_the_same_ladder_and_only_the_culprit_is_parked() {
    let (w, log) = ci_world("direct-ci");
    let ok = w.task("fine", &[("x/ok.txt", "1")]);
    let bad = w.task("breaks CI", &[("red.integration", "x")]);
    wait_for("the good one to land", 120, || w.landed(ok));
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(w.on_main("x/ok.txt") && !w.on_main("red.integration"));
    assert!(
        triggers(&log) >= 3,
        "CI ran for the batch, the rerun and the bisection: {}",
        triggers(&log)
    );
    wait_for("every candidate to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
}

// ---- [ci.local]: a red a local suite reproduces is searched for locally (s213) ----------------

fn local_world(map: &str) -> (W, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let t = format!("mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 4\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[ci.local]\n{map}\n");
    let w = world_with(
        &t,
        &|s| {
            let (sec, l) = ci_section(s);
            *log.lock().unwrap() = l;
            sec
        },
        &[],
    );
    let l = log.lock().unwrap().clone();
    (w, l)
}

fn four(w: &W) -> (Vec<TaskId>, TaskId) {
    let ok: Vec<TaskId> = (0..3)
        .map(|i| w.task(&format!("fine {i}"), &[(&format!("x/ok{i}.txt"), "1")]))
        .collect();
    let bad = w.task("breaks CI", &[("red.integration", "x")]);
    (ok, bad)
}

fn redbase_alert(w: &W) -> Option<String> {
    mason_daemon::attention::alerts_now(&w.d)
        .into_iter()
        .find(|(k, kind, _)| k.ends_with(":redbase") && kind == "landing")
        .map(|(_, _, t)| t)
}

#[test]
fn ci_red_in_a_mapped_job_finds_the_culprit_locally_and_dispatches_ci_once_more() {
    let (w, log) = local_world("integration = [\"integration\"]");
    let (ok, bad) = four(&w);
    wait_for("the good three to land", 150, || {
        ok.iter().all(|t| w.landed(*t))
    });
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(w.on_main("x/ok0.txt") && !w.on_main("red.integration"));
    // The batch's CI run, and the one on the union without the culprit: no rerun, no
    // bisection through CI.
    assert_eq!(
        triggers(&log),
        2,
        "{}",
        std::fs::read_to_string(&log).unwrap()
    );
    wait_for("every candidate to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
}

#[test]
fn ci_red_in_an_unmapped_job_still_bisects_through_ci() {
    let (w, log) = local_world("other = [\"integration\"]");
    let (ok, bad) = four(&w);
    wait_for("the good three to land", 240, || {
        ok.iter().all(|t| w.landed(*t))
    });
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(
        triggers(&log) >= 3,
        "CI ran for the batch, the rerun and the bisection: {}",
        triggers(&log)
    );
}

#[test]
fn mapped_suites_green_here_while_ci_is_red_asks_the_owner_and_does_not_bisect() {
    let (w, log) = local_world("integration = [\"smoke\"]");
    let (ok, bad) = four(&w);
    wait_for("the owner to be asked", 120, || redbase_alert(&w).is_some());
    let text = redbase_alert(&w).unwrap();
    assert!(
        text.contains("smoke is green here: environment difference"),
        "{text}"
    );
    assert_eq!(triggers(&log), 1, "no rerun and no bisection through CI");
    assert!(ok.iter().chain([&bad]).all(|t| !w.landed(*t)));
    assert!(ok.iter().chain([&bad]).all(|t| w.sent_back(*t).is_none()));
    assert!(!w.on_main("x/ok0.txt"));
}

/// Two tasks that are each green alone and red together on the batch suite (a duplicate item that
/// exists only in the union): the first lands, the second is probed on top of it, is red there and
/// is told, naming the first. The union itself is never pushed to CI.
#[test]
fn direct_ci_batch_red_only_on_the_union_lands_the_first_and_tells_the_second() {
    let checks = "#!/bin/sh\necho \"1..1\"\nif [ -n \"$(cat a/*.txt 2>/dev/null | sort | uniq -d)\" ]; then echo \"not ok 1 - $1\"; exit 1; fi\necho \"ok 1 - $1\"\n";
    let w = world_with(
        &toml("direct-ci", ""),
        &|s| ci_section(s).0,
        &[("checks.sh", checks)],
    );
    let one = w.task("adds the item", &[("a/one.txt", "dup-item\n")]);
    let two = w.task("adds it too", &[("a/two.txt", "dup-item\n")]);
    wait_for("task one to land", 120, || w.landed(one));
    wait_for("task two to be sent back", 60, || {
        w.sent_back(two).is_some()
    });
    let why = w.sent_back(two).unwrap();
    assert!(why.contains("alpha"), "{why}");
    assert!(why.contains(&format!("#{}", one.0)), "{why}");
    assert!(w.sent_back(one).is_none() && !w.landed(two));
    assert!(w.on_main("a/one.txt") && !w.on_main("a/two.txt"));
    wait_for("every candidate to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
}

#[test]
fn direct_ci_folds_in_a_moved_base_and_runs_ci_again() {
    let (w, log) = ci_world_solo("direct-ci");
    let t = w.task("slow one", &[("x/a.txt", "1"), ("slow.ci", "x")]);
    wait_for("CI to start", 60, || triggers(&log) >= 1);
    // The base moves while CI runs.
    w.s.push_files(&[("moved.txt", "m")], "somebody else lands");
    wait_for("it to land", 120, || w.landed(t));
    assert_eq!(triggers(&log), 2, "CI ran again on the new tip");
    assert!(w.on_main("moved.txt") && w.on_main("x/a.txt"));
}

// ---- local-only-ci ----------------------------------------------------------------------------

fn local_head(w: &W, rev: &str) -> String {
    sh(&w.s.repo, &["rev-parse", rev])
}

#[test]
fn local_only_ci_leaves_the_base_to_the_owner_and_only_the_candidate_leaves() {
    let (w, log) = ci_world_solo("local-only-ci");
    let before = sh(&w.s.origin, &["rev-parse", "main"]);
    let t = w.task("local", &[("x/a.txt", "1")]);
    wait_for("it to land", 90, || w.landed(t));
    assert_eq!(triggers(&log), 1);
    assert_eq!(
        sh(&w.s.origin, &["rev-parse", "main"]),
        before,
        "the remote's base is the owner's to push"
    );
    assert_eq!(
        sh(&w.s.repo, &["show", "main:x/a.txt"]),
        "1",
        "the local base moved"
    );
    wait_for("the candidate to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
    let _ = local_head(&w, "main");
}

#[test]
fn local_only_ci_red_parks_the_culprit_and_a_moved_local_base_is_folded_in() {
    let (w, log) = ci_world("local-only-ci");
    let ok = w.task("fine", &[("x/ok.txt", "1"), ("slow.ci", "x")]);
    let bad = w.task("breaks CI", &[("red.integration", "x")]);
    wait_for("CI to start", 60, || triggers(&log) >= 1);
    // The owner commits to the local base while CI runs.
    let tmp = w.s.root.path().join("owner-wt");
    owner_worktree(&w.s.repo, &tmp);
    std::fs::write(tmp.join("owner.txt"), "o").unwrap();
    sh(&tmp, &["add", "-A"]);
    sh(
        &tmp,
        &[
            "-c",
            "user.name=o",
            "-c",
            "user.email=o@o",
            "commit",
            "-qm",
            "owner work",
        ],
    );
    let new = sh(&tmp, &["rev-parse", "HEAD"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", &new]);
    sh(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    wait_for("the good one to land", 180, || w.landed(ok));
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert_eq!(sh(&w.s.repo, &["show", "main:owner.txt"]), "o");
    assert_eq!(sh(&w.s.repo, &["show", "main:x/ok.txt"]), "1");
    assert!(git::run(&w.s.repo, &["cat-file", "-e", "main:red.integration"]).is_err());
}

// ---- the pull-request modes ---------------------------------------------------------------------

fn pr_world(mode: &str, approval: bool, queue: bool) -> W {
    world_with(
        &toml(mode, ""),
        &|s| {
            format!("{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\ntimeout_s = 120\n", host_section(s, approval, queue))
        },
        &[],
    )
}

fn prs(w: &W) -> usize {
    std::fs::read_dir(w.s.root.path().join("host-state/prs")).map_or(0, |d| {
        d.flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count()
    })
}

#[test]
fn pr_each_opens_one_pull_request_per_task_and_merges_each() {
    let w = pr_world("pr-each", false, false);
    let a = w.task("one", &[("x/a.txt", "1")]);
    let b = w.task("two", &[("x/b.txt", "2")]);
    wait_for("both to land", 120, || w.landed(a) && w.landed(b));
    assert_eq!(prs(&w), 2, "one pull request per task");
    assert!(w.on_main("x/a.txt") && w.on_main("x/b.txt"));
    wait_for("the branches to be deleted", 30, || {
        remote_branches(&w.s).is_empty()
    });
}

#[test]
fn a_pr_wait_shows_the_hosts_checks_and_the_batch_phases_on_each_member() {
    let w = pr_world("pr-batch", true, false);
    // The host says four of seven checks are done, one running; PR #1 is the batch's.
    let prs_dir = w.s.root.path().join("host-state/prs");
    std::fs::create_dir_all(&prs_dir).unwrap();
    std::fs::write(
        prs_dir.join("1.counts"),
        r#"{"done": 4, "total": 7, "running": "lint"}"#,
    )
    .unwrap();
    let a = w.task("one", &[("x/a.txt", "1")]);
    let b = w.task("two", &[("x/b.txt", "2")]);
    let seen = |t: TaskId| {
        w.d.progress_of_task(t)
            .into_iter()
            .find(|p| p.step == "land" || p.unit == "phases")
    };
    wait_for("the checks to show on both members", 120, || {
        [a, b].iter().all(|t| {
            seen(*t).is_some_and(|p| {
                p.subs
                    .iter()
                    .any(|s| s.name == "checks" && s.done.value == 4 && s.total.value == 7)
            })
        })
    });
    for t in [a, b] {
        let p = seen(t).unwrap();
        assert_eq!(p.unit, "phases", "{p:?}");
        // The total is the batch's own steps (forming, merging, what its suites plan,
        // promoting), not a fixed four (#2657).
        assert!(p.total.value >= 3, "{p:?}");
        // The message is whatever the batch said last: its phase, or (each poll of the host's
        // checks) the check that is running. Which one a read catches depends on timing.
        assert!(
            p.message.starts_with("batch: ") || p.message.starts_with("check running: "),
            "{p:?}"
        );
        assert!(
            p.subs.iter().any(|s| s.unit == "tests"),
            "the batch's suite counts are sub-counts: {p:?}"
        );
    }
    // Approve the open pull request so the batch can end.
    let dir = w.s.root.path().join("host-state");
    wait_for("both to land", 120, || {
        mason_adapters::fakehost::FakeHost::approve(&dir, 1);
        w.landed(a) && w.landed(b)
    });
}

#[test]
fn pr_batch_opens_one_pull_request_for_the_batch() {
    let w = pr_world("pr-batch", false, false);
    let a = w.task("one", &[("x/a.txt", "1")]);
    let b = w.task("two", &[("x/b.txt", "2")]);
    wait_for("both to land", 120, || w.landed(a) && w.landed(b));
    assert_eq!(prs(&w), 1, "one pull request for the whole batch");
    assert!(w.on_main("x/a.txt") && w.on_main("x/b.txt"));
}

#[test]
fn pr_batch_red_checks_go_to_the_ladder_and_a_required_approval_is_waited_for() {
    let w = pr_world("pr-batch", true, false);
    let ok = w.task("fine", &[("x/ok.txt", "1")]);
    let bad = w.task("breaks checks", &[("red.integration", "x")]);
    let dir = w.s.root.path().join("host-state");
    let report = || {
        let mut records: Vec<_> = std::fs::read_dir(dir.join("prs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        records.sort();
        let records: Vec<_> = records
            .iter()
            .map(|path| (path.file_name(), std::fs::read_to_string(path)))
            .collect();
        format!(
            "{}\n{}\nalerts: {:?}\nrefs: {:?}\nfake host PR files: {records:#?}",
            describe_task(&w.d, ok),
            describe_task(&w.d, bad),
            mason_daemon::attention::alerts_now(&w.d),
            remote_branches(&w.s),
        )
    };
    // The culprit is found by bisection over pull requests; then the clean one waits for an approval.
    wait_for_reporting(
        "the culprit to be sent back",
        120,
        || w.sent_back(bad).is_some(),
        report,
    );
    let mut review_alert = None;
    wait_for_reporting(
        "the alert that an approval is wanted",
        60,
        || {
            review_alert = mason_daemon::attention::alerts_now(&w.d)
                .into_iter()
                .find_map(|(key, kind, text)| {
                    if kind != "needs_you" {
                        return None;
                    }
                    let number = text
                        .strip_prefix("scratch: pull request #")?
                        .strip_suffix(" is waiting for an approval")?
                        .parse::<u64>()
                        .ok()?;
                    Some((key, number))
                });
            review_alert.is_some()
        },
        report,
    );
    let (alert_key, number) = review_alert.unwrap();
    assert!(w.sent_back(ok).is_none(), "{}", report());
    assert!(!w.landed(ok), "it must wait for the approval");
    assert!(!w.on_main("x/ok.txt"), "{}", report());
    mason_adapters::fakehost::FakeHost::approve(&dir, number);
    wait_for_reporting("the good PR to land", 60, || w.landed(ok), report);
    assert!(w.sent_back(ok).is_none(), "{}", report());
    assert!(w.on_main("x/ok.txt") && !w.on_main("red.integration"));
    wait_for_reporting(
        "every candidate ref to clear",
        30,
        || remote_branches(&w.s).is_empty() && w.d.store.open_refs("scratch").unwrap().is_empty(),
        report,
    );
    wait_for_reporting(
        "the review alert to clear",
        30,
        || {
            !mason_daemon::attention::alerts_now(&w.d)
                .iter()
                .any(|(key, _, _)| key == &alert_key)
        },
        report,
    );
}

/// A red batch pull request reaches the task's detail as links: the pull request and each
/// failed check, as http(s) URLs a client can open.
#[test]
fn a_red_batch_pull_request_gives_the_task_detail_ci_links() {
    let checks = "#!/bin/sh\nn=\"$1\"\necho \"1..1\"\nif [ -n \"$(find . -name \"red.$n\" -not -path \"./.git/*\")\" ]; then\n  [ \"$n\" = integration ] && echo \"FAILED: lint\"\n  echo \"not ok 1 - $n\"; exit 1\nfi\necho \"ok 1 - $n\"\n";
    let w = world_with(
        &toml("pr-batch", ""),
        &|s| {
            format!("{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\ntimeout_s = 120\n", host_section(s, false, false))
        },
        &[("checks.sh", checks)],
    );
    let state = w.s.root.path().join("host-state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("with-jobs"), "").unwrap();
    let _fine = w.task("fine", &[("x/ok.txt", "1")]);
    let bad = w.task("breaks checks", &[("red.integration", "x")]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    let detail = {
        let world = w.d.world().unwrap();
        mason_daemon::views::Ctx::new(&w.d, &world)
            .task_detail(bad.0)
            .unwrap()
    };
    let pr = detail
        .ci_links
        .iter()
        .find(|l| l.kind == "pull_request")
        .unwrap_or_else(|| panic!("no pull request link: {:?}", detail.ci_links));
    assert!(pr.label.starts_with("PR #"), "{pr:?}");
    assert!(
        pr.url.starts_with("https://fake-host.example/pr/"),
        "{pr:?}"
    );
    let lint = detail
        .ci_links
        .iter()
        .find(|l| l.kind == "check" && l.label == "lint")
        .unwrap_or_else(|| panic!("no check link: {:?}", detail.ci_links));
    assert!(lint.url.ends_with("/checks/lint"), "{lint:?}");
    assert!(detail
        .ci_links
        .iter()
        .all(|l| l.url.starts_with("https://") || l.url.starts_with("http://")));
}

#[test]
fn host_queue_hands_the_pull_request_to_the_hosts_own_queue() {
    let w = pr_world("host-queue", false, true);
    let a = w.task("one", &[("x/a.txt", "1")]);
    let b = w.task("two", &[("x/b.txt", "2")]);
    wait_for("both to land", 120, || w.landed(a) && w.landed(b));
    assert_eq!(prs(&w), 1);
    assert!(w.on_main("x/a.txt") && w.on_main("x/b.txt"));
    let st = std::fs::read_to_string(w.s.root.path().join("host-state/prs/1.json")).unwrap();
    assert!(
        st.contains("\"queued\":true") && st.contains("\"state\":\"merged\""),
        "{st}"
    );
}

#[test]
fn host_queue_red_is_found_before_the_queue_and_never_queued() {
    let w = pr_world("host-queue", false, true);
    let ok = w.task("fine", &[("x/ok.txt", "1")]);
    let bad = w.task("breaks checks", &[("red.integration", "x")]);
    wait_for("the good one to land", 180, || w.landed(ok));
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(!w.on_main("red.integration"));
}

#[test]
fn a_ci_mode_without_a_remote_or_ci_section_holds_landing_naming_what_is_missing() {
    let w = world("mode = \"direct-ci\"\n", &[]);
    let t = w.task("never", &[("x/n.txt", "1")]);
    // Decision 3127: the refused file fails nobody; a condition names what is missing.
    let refusal = || {
        w.d.landing()
            .attention()
            .into_iter()
            .find(|(k, _, _)| k.ends_with(":config-refused"))
            .map(|(_, _, text)| text)
    };
    wait_for("the hold", 60, || refusal().is_some());
    assert!(refusal().unwrap().contains("[ci]"));
    assert_ne!(state_of(&w.d, t), State::Failed);
    assert!(task_of(&w.d, t).failure.is_none());
    let _ = Duration::from_secs(1);
}

// ---- direct and local-only: the same matrix without CI -------------------------------------------

fn plain_world(mode: &str) -> W {
    world(&toml(mode, ""), &[])
}

#[test]
fn plain_direct_lands_a_batch_parks_a_culprit_and_folds_in_a_moved_base() {
    let w = plain_world("direct");
    let ok = w.task("fine", &[("x/ok.txt", "1"), ("a/slow.alpha", "x")]);
    let bad = w.task("breaks the suite", &[("red.alpha", "x")]);
    // The base moves while the suites run.
    w.s.push_files(&[("moved.txt", "m")], "somebody else lands");
    wait_for("the good one to land", 120, || w.landed(ok));
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(w.on_main("x/ok.txt") && w.on_main("moved.txt") && !w.on_main("red.alpha"));
}

#[test]
fn plain_local_only_lands_on_the_local_base_and_leaves_the_push_to_the_owner() {
    let w = plain_world("local-only");
    let before = sh(&w.s.origin, &["rev-parse", "main"]);
    let ok = w.task("fine", &[("x/ok.txt", "1")]);
    let bad = w.task("breaks the suite", &[("red.alpha", "x")]);
    wait_for("the good one to land", 120, || w.landed(ok));
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert_eq!(
        sh(&w.s.origin, &["rev-parse", "main"]),
        before,
        "nothing was pushed"
    );
    assert_eq!(sh(&w.s.repo, &["show", "main:x/ok.txt"]), "1");
    assert!(git::run(&w.s.repo, &["cat-file", "-e", "main:red.alpha"]).is_err());
    // The owner commits to the local base; the next landing folds it in.
    let tmp = w.s.root.path().join("owner-wt");
    owner_worktree(&w.s.repo, &tmp);
    std::fs::write(tmp.join("owner.txt"), "o").unwrap();
    sh(&tmp, &["add", "-A"]);
    sh(
        &tmp,
        &[
            "-c",
            "user.name=o",
            "-c",
            "user.email=o@o",
            "commit",
            "-qm",
            "owner work",
        ],
    );
    let new = sh(&tmp, &["rev-parse", "HEAD"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", &new]);
    sh(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    // Two tasks, so the follow-up batch is full (`max_size = 2`) and forms at once.
    let next = w.task("later", &[("x/later.txt", "1")]);
    let next2 = w.task("later too", &[("x/later2.txt", "1")]);
    wait_for("the next to land on top", 120, || {
        w.landed(next) && w.landed(next2)
    });
    assert_eq!(sh(&w.s.repo, &["show", "main:owner.txt"]), "o");
    assert_eq!(sh(&w.s.repo, &["show", "main:x/later.txt"]), "1");
}

/// The owner's worktree on `main`. The daemon prunes stale worktree records while it cleans up
/// a landed task, and git's own `worktree add` can lose that race ("could not open
/// .../locked"), so a failed add is retried; it leaves nothing behind when it fails.
fn owner_worktree(repo: &std::path::Path, tmp: &std::path::Path) {
    let mut last = String::new();
    for _ in 0..10 {
        match git::run(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                tmp.to_str().unwrap(),
                "main",
            ],
        ) {
            Ok(_) => return,
            Err(e) => last = e.to_string(),
        }
        let _ = git::run(repo, &["worktree", "prune"]);
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    panic!("owner worktree: {last}");
}
