// SPDX-License-Identifier: GPL-3.0-or-later

//! #2657: a batch records the canonical landing step it is in, and the daemon's views report
//! it. Real git, real suites, the real coordinator, as in `landing.rs`; no timing is asserted:
//! every wait is for a recorded fact.

use crate::support;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// The step entries of the batch that held `task`, without the ones skipped.
fn ran(w: &W, batch: u64) -> Vec<(String, u64, String)> {
    w.d.store
        .batch_steps(batch)
        .unwrap()
        .into_iter()
        .filter(|s| s.outcome != "skipped")
        .map(|s| (s.step, s.round, s.outcome))
        .collect()
}

fn batch_of(w: &W, task: u64) -> Option<mason_store::BatchRow> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .find(|b| b.tasks.split(',').any(|t| t == task.to_string()))
}

fn line(w: &W, id: u64) -> Option<mason_protocol::BatchLine> {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .landing("")
        .batches
        .into_iter()
        .find(|b| b.id == id)
}

/// `needles` appear in `have`, in that order.
fn in_order(have: &[String], needles: &[&str]) -> bool {
    let mut it = have.iter();
    needles.iter().all(|n| it.any(|h| h == n))
}

#[test]
fn a_green_batch_passes_through_its_planned_steps_in_order_and_ends_landed() {
    let w = world(TOML, &[]);
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 120, || w.landed(a) && w.landed(b));
    wait_for("the batch to end", 60, || {
        batch_of(&w, a.0).is_some_and(|r| {
            ran(&w, r.id)
                .last()
                .is_some_and(|(s, _, o)| s == "ended" && o == "landed")
        })
    });
    let row = batch_of(&w, a.0).unwrap();
    let steps = ran(&w, row.id);
    let names: Vec<String> = steps.iter().map(|s| s.0.clone()).collect();
    assert!(
        in_order(
            &names,
            &["forming", "merging", "suites", "promoting", "ended"]
        ),
        "{steps:?}"
    );
    // Every step but the last was left as done; no step is still open.
    let all = w.d.store.batch_steps(row.id).unwrap();
    assert!(all.iter().all(|s| s.left_at.is_some()), "{all:?}");
    // What does not apply to this batch is skipped, not pending: no lint tier, no CI, no
    // fast tier, and a batch tier means no build floor of its own.
    let skipped: Vec<&str> = all
        .iter()
        .filter(|s| s.outcome == "skipped")
        .map(|s| s.step.as_str())
        .collect();
    for s in ["lint", "build", "fast", "ci"] {
        assert!(skipped.contains(&s), "{s} should be skipped: {all:?}");
    }
    // The views say the same.
    let l = line(&w, row.id).expect("the batch is on the landing page");
    let state = |id: &str| l.steps.iter().find(|s| s.id == id).map(|s| s.state.clone());
    assert_eq!(state("lint").as_deref(), Some("skipped"));
    assert_eq!(state("suites").as_deref(), Some("done"));
    assert_eq!(state("ended").as_deref(), Some("done"));
    assert!(l.current_step.is_none(), "{:?}", l.current_step);
    // The members' records are complete.
    for t in [a, b] {
        let p =
            w.d.progress_of_task(t)
                .into_iter()
                .find(|p| p.unit == "phases")
                .expect("a landing record");
        assert_eq!(p.done.value, p.total.value, "{p:?}");
    }
}

#[test]
fn a_red_batch_finds_its_cause_and_the_next_round_runs_its_steps_again() {
    let w = world(TOML, &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/red.integration", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    // While the ladder runs, the members say so, with their place among the batch's steps
    // (not "running suites").
    let mut said = String::new();
    wait_for("the members to name the cause search", 120, || {
        for t in [t1, t3] {
            for p in w.d.progress_of_task(t) {
                if p.message.contains("finding the cause") {
                    said = p.message.clone();
                    return true;
                }
            }
        }
        w.landed(t1) && w.landed(t3)
    });
    if !said.is_empty() {
        // "batch: step 7 of 7, finding the cause"
        let rest = said.strip_prefix("batch: step ").expect(&said);
        let (i, rest) = rest.split_once(" of ").expect(&said);
        let (n, name) = rest.split_once(", ").expect(&said);
        let (i, n): (u32, u32) = (i.parse().unwrap(), n.parse().unwrap());
        assert!(1 <= i && i <= n, "{said}");
        assert_eq!(name, "finding the cause", "{said}");
    }
    wait_for("the culprit to go back", 120, || w.sent_back(t2).is_some());
    wait_for("the innocent two to land", 120, || {
        w.landed(t1) && w.landed(t3)
    });
    let row = batch_of(&w, t2.0).unwrap();
    wait_for("the batch to end", 60, || {
        ran(&w, row.id).last().is_some_and(|s| s.0 == "ended")
    });
    let steps = ran(&w, row.id);
    let at = steps
        .iter()
        .position(|s| s.0 == "finding_cause")
        .unwrap_or_else(|| panic!("no finding_cause: {steps:?}"));
    // The suites that were red are left as failed...
    assert!(
        steps[..at]
            .iter()
            .any(|s| s.0 == "suites" && s.2 == "failed"),
        "{steps:?}"
    );
    // ...and a later round enters the steps again, numbered higher.
    let first_round = steps[0].1.max(1);
    assert!(
        steps[at..]
            .iter()
            .any(|s| s.0 == "merging" && s.1 > first_round),
        "{steps:?}"
    );
}

#[test]
fn a_batch_in_its_post_land_tier_is_live_and_holds_its_step_until_it_ends() {
    let w = world(
        &format!(
            "{TOML}[[tier]]\nname = \"post-land\"\nsuites = [\"smoke\"]\non_red = \"freeze\"\n"
        ),
        &[],
    );
    // The post-land suite waits for this file to go.
    let gate = w.s.root.path().join("post-land.gate");
    std::fs::write(&gate, "x").unwrap();
    let t = w.task(
        "lands and then waits",
        &[("x/gate.smoke", &gate.display().to_string())],
    );
    wait_for("it to land", 120, || w.landed(t));
    let mut found = None;
    wait_for("the batch to be in post_land", 120, || {
        let Some(r) = batch_of(&w, t.0) else {
            return false;
        };
        let open = w.d.store.batches_with_open_step().unwrap();
        if r.finished_at.is_some() && open.contains(&r.id) {
            found = Some(r);
        }
        found.is_some()
    });
    let row = found.unwrap();
    assert_eq!(row.phase, "landed");
    let l = line(&w, row.id).unwrap();
    assert!(l.running, "a batch holding the slot is live: {l:?}");
    assert_eq!(
        l.current_step.as_ref().map(|c| c.id.as_str()),
        Some("post_land")
    );
    // The ended entry comes after it, once the tier is done.
    std::fs::remove_file(&gate).unwrap();
    wait_for("the tier to finish and the batch to end", 120, || {
        ran(&w, row.id)
            .last()
            .is_some_and(|(s, _, o)| s == "ended" && o == "landed")
    });
    assert!(w.d.store.batches_with_open_step().unwrap().is_empty());
    assert!(!line(&w, row.id).unwrap().running);
}

#[test]
fn yielded_and_abandoned_batches_are_not_described_as_forming() {
    let w = world(TOML, &[]);
    let st = &w.d.store;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let y = st.add_batch("scratch", "1,2", now).unwrap();
    st.set_batch(y, "yielded", "", "", "stopped for an update", "", true, now)
        .unwrap();
    let ab = st.add_batch("scratch", "3", now).unwrap();
    st.add_batch_step(ab, "suites", 1, now).unwrap();
    st.abandon_batch(ab, "the daemon restarted", now).unwrap();
    for (id, word) in [(y, "yielded"), (ab, "abandoned")] {
        let l = line(&w, id).unwrap_or_else(|| panic!("no line for {id}"));
        assert_eq!(l.phase, word);
        assert!(
            !l.state_text.contains("forming") && l.state_text.contains(word),
            "{l:?}"
        );
        assert!(
            l.members.iter().all(|m| m.standing == word),
            "{:?}",
            l.members
        );
        assert!(!l.running);
    }
    // The abandoned batch's open step was cut off by the restart, and it ended abandoned.
    let steps = st.batch_steps(ab).unwrap();
    assert_eq!(steps[0].outcome, "interrupted", "{steps:?}");
    let last = steps.last().unwrap();
    assert_eq!(
        (last.step.as_str(), last.outcome.as_str()),
        ("ended", "abandoned")
    );
}

#[test]
fn the_store_ends_the_open_step_and_a_reopen_can_enter_it_again() {
    let w = world(TOML, &[]);
    let st = &w.d.store;
    let b = st.add_batch("scratch", "1", 10).unwrap();
    st.add_batch_step(b, "forming", 0, 10).unwrap();
    st.end_batch_step(b, "done", 11).unwrap();
    st.add_batch_step(b, "suites", 1, 12).unwrap();
    // The daemon restarted: the reopened runner ends what was open and enters it again.
    let left = st.end_batch_step(b, "interrupted", 20).unwrap();
    assert_eq!(left, Some(("suites".to_string(), 1)));
    st.add_batch_step(b, "suites", 1, 21).unwrap();
    let rows = st.batch_steps(b).unwrap();
    let got: Vec<(&str, &str, bool)> = rows
        .iter()
        .map(|r| (r.step.as_str(), r.outcome.as_str(), r.left_at.is_none()))
        .collect();
    assert_eq!(
        got,
        [
            ("forming", "done", false),
            ("suites", "interrupted", false),
            ("suites", "", true)
        ]
    );
    // The project's recent history reads the same rows.
    assert_eq!(st.project_batch_steps("scratch", 5).unwrap().len(), 3);
    assert_eq!(st.batches_with_open_step().unwrap(), vec![b]);
    // Nothing open: nothing to end.
    st.end_batch_step(b, "done", 30).unwrap();
    assert_eq!(st.end_batch_step(b, "done", 31).unwrap(), None);
}
