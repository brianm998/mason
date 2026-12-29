// SPDX-License-Identifier: GPL-3.0-or-later

//! #2658: the current landing step says how far along it is (a figure and a line of detail) and
//! the batch line separates the verification round from the split search. Display only: nothing
//! here reads a verdict. No timing is asserted; every wait is for a recorded fact, and what a
//! test can only catch while a batch is running is checked on every look but not required to
//! be seen (the end state carries the same facts).

use crate::support;
use mason_daemon::batch_progress as bp;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// Batch progress is kept by batch id for the whole process, so these tests take turns.
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn line(w: &W, id: u64) -> Option<mason_protocol::BatchLine> {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .landing("")
        .batches
        .into_iter()
        .find(|b| b.id == id)
}

/// Batch progress is kept in process-wide lists keyed by the batch id, and every daemon's store
/// counts from 1, so a test running beside this one in the binary writes under the same ids.
/// Ended batches of another project use up the low ids: this world's batches get ids no other
/// test reaches.
fn own_batch_ids(w: &W) {
    own_batch_ids_n(w, 40);
}

/// As `own_batch_ids`, with a count no other test in the binary uses.
fn own_batch_ids_n(w: &W, n: usize) {
    for _ in 0..n {
        let id = w.d.store.add_batch("other", "", now()).unwrap();
        w.d.store
            .set_batch(id, "landed", "", "", "", "", true, now())
            .unwrap();
    }
}

/// A live batch of three members, as the daemon records it, in `step`.
fn live_batch(w: &W, step: &str) -> u64 {
    own_batch_ids(w);
    let st = &w.d.store;
    let b = st.add_batch("scratch", "1,2,3", now()).unwrap();
    st.set_batch(b, "verifying", "", "", "", "", false, now())
        .unwrap();
    st.add_batch_step(b, step, 1, now()).unwrap();
    b
}

fn batch_of(w: &W, task: u64) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .find(|b| b.tasks.split(',').any(|t| t == task.to_string()))
        .expect("the task's batch")
}

/// "split run 2 of ~5" as `(2, 5)`.
fn split_words(detail: &str) -> Option<(u64, u64)> {
    let rest = detail.strip_prefix("split run ")?;
    let (k, total) = rest.split_once(" of ~")?;
    Some((k.parse().ok()?, total.parse().ok()?))
}

#[test]
fn a_merging_batch_reads_member_k_of_n_and_then_the_resolver() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    let b = live_batch(&w, "merging");
    let mut asm = mason_landing::batch::AsmProgress {
        total: 3,
        done: 1,
        ..Default::default()
    };
    let (done, total, detail) = bp::merging_note(&asm, &[1, 2, 3], 60);
    bp::set_note(b, "merging", &detail, Some((done, total, "members", false)));
    let c = line(&w, b).unwrap().current_step.unwrap();
    assert_eq!(c.id, "merging");
    assert_eq!(c.detail, "member 2 of 3 (#2)");
    let p = c.progress.unwrap();
    assert_eq!((p.done, p.total, p.unit.as_str()), (1, 3, "members"));
    assert!(!p.approximate);
    // A conflict: the resolver's line, with its limit.
    asm.conflicts = 1;
    asm.running = vec![(2, "x/a.txt".into())];
    let (done, total, detail) = bp::merging_note(&asm, &[1, 2, 3], 60);
    bp::set_note(b, "merging", &detail, Some((done, total, "members", false)));
    let c = line(&w, b).unwrap().current_step.unwrap();
    assert_eq!(
        c.detail,
        "resolving conflicts in #2 (x/a.txt), up to 60 min"
    );
    // A note written for a step the batch has left is not shown.
    bp::set_note(b, "ci", "3 of 4 CI jobs finished", None);
    let c = line(&w, b).unwrap().current_step.unwrap();
    assert!(!c.detail.contains("CI jobs"), "{c:?}");
}

#[test]
fn five_planned_suites_two_held_for_a_node_read_suite_k_of_5_and_why_they_wait() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    own_batch_ids_n(&w, 200);
    let b = live_batch(&w, "suites");
    let names = ["alpha", "beta", "gamma", "delta", "epsilon"];
    let planned: Vec<(String, String)> = names
        .iter()
        .map(|n| (n.to_string(), "batch".to_string()))
        .collect();
    let ids: Vec<String> = ["gamma", "delta"]
        .iter()
        .map(|n| format!("b{b}-r1-0-u-{n}"))
        .collect();
    // The notes are a process-wide list capped at 64 batches, and tests beside this one in the
    // binary write batches of their own: a note can be evicted between writing it and reading
    // it. Write it again and read again until one read finds it; each read is of what was just
    // written, so this waits for an effect and asserts nothing about speed.
    let mut found = None;
    wait_for("the batch's note to be read back", 120, || {
        bp::plan_suites(b, "suites", &planned);
        for id in &ids {
            mason_daemon::nodewait::set_waiting(
                id,
                Some((mason_daemon::nodewait::Why::Full, now())),
            );
        }
        let l = line(&w, b);
        for id in &ids {
            mason_daemon::nodewait::set_waiting(id, None);
        }
        let current = l.as_ref().and_then(|l| l.current_step.clone());
        match current {
            Some(c) if c.progress.is_some() && !c.waiting.is_empty() => {
                found = Some((c, l));
                true
            }
            _ => false,
        }
    });
    let (c, l) = found.unwrap();
    let l = l.expect("the batch's line");
    assert!(l.card_text.ends_with("suite 1 of 5"), "{l:?}");
    assert!(l.card_progress.is_some(), "{l:?}");
    let p = c.progress.clone().expect("a figure for the planned suites");
    assert_eq!((p.total, p.unit.as_str()), (5, "suites"), "{c:?}");
    assert!(c.detail.starts_with("suite 1 of 5"), "{c:?}");
    assert_eq!(
        c.waiting, "2 of 5 suites waiting for a node (node full: every job slot is in use)",
        "{c:?}"
    );
}

#[test]
fn a_green_batch_never_split_reports_split_round_0_and_verify_round_1() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    own_batch_ids(&w);
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    let mut seen = vec![];
    wait_for("both to land", 120, || {
        if let Some(row) =
            w.d.store
                .batches(Some("scratch"), 5)
                .unwrap()
                .into_iter()
                .next()
        {
            if let Some(l) = line(&w, row.id) {
                seen.push((l.split_round, l.verify_round));
            }
        }
        w.landed(a) && w.landed(b)
    });
    assert!(
        seen.iter().all(|(split, _)| *split == 0),
        "split_round stays 0 until a split starts: {seen:?}"
    );
    let row = batch_of(&w, a.0);
    wait_for("the batch to end", 60, || {
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .iter()
            .any(|r| r.id == row.id && r.finished_at.is_some())
    });
    let l = line(&w, row.id).unwrap();
    assert_eq!((l.split_round, l.verify_round), (0, 1), "{l:?}");
    // The push was the last thing the promoting step said, whether or not the base moved.
    let n = bp::note_of(row.id).expect("a note");
    assert_eq!(
        (n.step.as_str(), n.detail.as_str()),
        ("promoting", "pushing")
    );
}

#[test]
fn a_red_batch_reports_its_rung_and_split_runs_never_past_the_bound() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    // Batch ids restart at 1 in every store: give this batch ids of its own, as the green test does.
    own_batch_ids(&w);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    let bad = w.task("three", &[("x/red.integration", "boom")]);
    let t4 = w.task("four", &[("x/four.txt", "4")]);
    let mut looked = 0;
    wait_for("the culprit to go back and the rest to land", 180, || {
        if let Some(row) =
            w.d.store
                .batches(Some("scratch"), 5)
                .unwrap()
                .into_iter()
                .next()
        {
            if let Some(c) = line(&w, row.id).and_then(|l| l.current_step) {
                looked += 1;
                // Whenever a split run is named, it is within its bound.
                if let Some((k, total)) = split_words(&c.detail) {
                    assert!(1 <= k && k <= total, "{c:?}");
                    let p = c.progress.clone().expect("a figure");
                    assert!(p.approximate && p.done <= p.total, "{c:?}");
                }
            }
        }
        w.sent_back(bad).is_some() && w.landed(t1) && w.landed(t2) && w.landed(t4)
    });
    assert!(looked > 0);
    let row = batch_of(&w, bad.0);
    let r = bp::rounds_of(row.id);
    assert!(r.split, "the batch went red and split: {r:?}");
    assert!(r.split_done >= 1, "{r:?}");
    // K is the bound for four candidates, raised only when the search ran past it.
    let bound = mason_landing::plan::bisect_bound(4) as u64;
    assert_eq!(r.split_total, bound.max(r.split_done), "{r:?}");
    assert!(r.split_done <= r.split_total);
    assert!(r.limit >= 4, "the round limit is max_fold + n + 3: {r:?}");
    let l = line(&w, row.id).unwrap();
    assert!(l.split_round >= 1 && l.verify_round >= 1, "{l:?}");
}

#[test]
fn a_pr_batch_waiting_for_review_says_so() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let w = world_with(
        &crate::landing_modes::toml_solo("pr-batch", ""),
        &|s| {
            format!("{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\ntimeout_s = 120\n", host_section(s, true, false))
        },
        &[],
    );
    let t = w.task("needs a review", &[("x/ok.txt", "1")]);
    let dir = w.s.root.path().join("host-state");
    let mut saw = None;
    wait_for("the step to say it waits for review", 120, || {
        if let Some(row) =
            w.d.store
                .batches(Some("scratch"), 5)
                .unwrap()
                .into_iter()
                .next()
        {
            if let Some(c) = line(&w, row.id).and_then(|l| l.current_step) {
                if c.detail == "waiting for review" {
                    saw = Some(c);
                }
            }
        }
        saw.is_some()
    });
    assert_eq!(saw.unwrap().id, "promoting");
    let number = std::fs::read_dir(dir.join("prs"))
        .unwrap()
        .flatten()
        .filter_map(|e| e.path().file_stem()?.to_str()?.parse::<u64>().ok())
        .next()
        .expect("the pull request");
    mason_adapters::fakehost::FakeHost::approve(&dir, number);
    wait_for("it to land", 60, || w.landed(t));
}
