// SPDX-License-Identifier: GPL-3.0-or-later

//! #3555: a red batch does not stop the queue. The next batch forms beside it, the cause hunt has
//! a time (`on_red.cause_cap`, moved by a test clock), a repair a gate refuses ends the hunt, and
//! a queued task names what it waits on. No timing is asserted.

use crate::landing_fix_rung::{agent, batch, fixture, pair};
use crate::support;
use mason_core::TaskId;
use std::path::PathBuf;
use std::time::Duration;
use support::lw::*;
use support::*;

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

[impact]
"x/**" = ["alpha"]
"y/**" = ["beta"]

[suite.alpha]
command = "sh alpha.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.beta]
command = "sh beta.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// `ladder` has no fix: the hunt is the rerun, then the blame by impact, which runs the one task
/// whose files reach the red suite alone.
const TOML: &str = "window = \"60s\"\nmax_size = 2\nparallel = 1\nspeculate = 0\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n\
    [on_red]\nladder = [\"rerun-failed\", \"blame-by-impact\", \"bisect\"]\n";

/// A batch of a good and a bad task whose hunt stands still: `alpha` is red at once over both, and
/// hangs over the bad task alone until `release` (or the end of the test process). `beta` hangs
/// over a tree with `y/slow.txt` until `release`, to hold a green batch in its verification.
pub(crate) struct Held {
    pub(crate) w: W,
    dir: PathBuf,
    pub(crate) good: TaskId,
    pub(crate) bad: TaskId,
}

impl Held {
    pub(crate) fn new() -> Held {
        let dir = tempfile::tempdir().unwrap().keep();
        let alpha = format!(
            "echo '1..1'\n\
             if [ -e x/bad.red ]; then\n\
             if [ ! -e y/good.txt ]; then\n\
             touch '{d}/held'\n\
             while [ ! -e '{d}/go' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\n\
             fi\n\
             echo 'not ok 1 - alpha'; exit 1\n\
             fi\n\
             if [ -e '{d}/holdgood' ] && [ -e y/good.txt ]; then\n\
             touch '{d}/goodheld'\n\
             while [ ! -e '{d}/go' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\n\
             fi\n\
             echo 'ok 1 - alpha'\n",
            d = dir.display(),
            owner = std::process::id()
        );
        let beta = format!(
            "if [ -e y/slow.txt ]; then\n\
             while [ ! -e '{d}/go' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\n\
             fi\n\
             echo '1..1'\necho 'ok 1 - beta'\n",
            d = dir.display(),
            owner = std::process::id()
        );
        let w = world(
            TOML,
            &[
                (".mason/mason.toml", DEFINITION),
                ("alpha.sh", &alpha),
                ("beta.sh", &beta),
            ],
        );
        let good = w.task("good", &[("y/good.txt", "1")]);
        let bad = w.task("bad", &[("x/bad.red", "1")]);
        let held = dir.join("held");
        wait_for_reporting(
            "the hunt to run the bad task alone",
            240,
            || held.exists(),
            || format!("{}{}", describe_task(&w.d, good), describe_task(&w.d, bad)),
        );
        Held { w, dir, good, bad }
    }

    fn release(&self) {
        std::fs::write(self.dir.join("go"), "").unwrap();
    }

    /// Every batch row and each of `tasks`, for a failure message.
    fn report(&self, tasks: &[TaskId]) -> String {
        let mut out = String::new();
        for b in self.w.d.store.batches(Some("scratch"), 20).unwrap() {
            out.push_str(&format!(
                "batch {} {:?} {:?}: {}\n",
                b.id, b.phase, b.tasks, b.note
            ));
        }
        for t in tasks {
            out.push_str(&describe_task(&self.w.d, *t));
            out.push('\n');
        }
        out
    }

    /// The row of the red batch: the first one.
    pub(crate) fn red(&self) -> mason_store::BatchRow {
        self.w
            .d
            .store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .min_by_key(|b| b.id)
            .unwrap()
    }
}

#[test]
fn a_red_batch_does_not_hold_the_next_batch() {
    let h = Held::new();
    let later = h.w.task("later", &[("y/later.txt", "3")]);
    let next = h.w.task("next", &[("y/next.txt", "4")]);
    wait_for_reporting(
        "the later pair to land beside the red batch",
        240,
        || h.w.landed(later) && h.w.landed(next),
        || h.report(&[h.good, h.bad, later, next]),
    );
    assert!(h.red().finished_at.is_none(), "{:?}", h.red());
    assert!(h.w.sent_back(h.bad).is_none() && !h.w.landed(h.good));
    h.release();
    wait_for("the red batch to settle", 240, || {
        h.w.sent_back(h.bad).is_some() && h.w.landed(h.good)
    });
    assert!(!h.w.on_main("x/bad.red"));
}

#[test]
fn the_cause_cap_divides_the_suspects_and_sends_nobody_back() {
    let h = Held::new();
    let first = h.red().id;
    // Past the default cap of 30 minutes. The hunt is never released.
    h.w.d
        .landing()
        .advance_cause_clock(Duration::from_secs(3600));
    wait_for_reporting(
        "the halves to settle",
        240,
        || h.w.sent_back(h.bad).is_some() && h.w.landed(h.good),
        || h.report(&[h.good, h.bad]),
    );
    let row = h.w.d.store.batch(first).unwrap().unwrap();
    assert!(row.finished_at.is_some(), "{row:?}");
    assert!(row.parked.is_empty() && row.landed.is_empty(), "{row:?}");
    for want in ["on_red.cause_cap", "nobody is sent back", "half 1", "half 2"] {
        assert!(row.note.contains(want), "{want}: {}", row.note);
    }
    // Red alone, on that half's own run.
    let why = h.w.sent_back(h.bad).unwrap();
    assert!(why.contains("alpha") && why.contains("red alone"), "{why}");
    assert!(h.w.sent_back(h.good).is_none());
    assert!(h.w.on_main("y/good.txt") && !h.w.on_main("x/bad.red"));
}

#[test]
fn a_division_survives_a_restart() {
    let h = Held::new();
    let first = h.red().id;
    std::fs::write(h.dir.join("holdgood"), "").unwrap();
    h.w.d
        .landing()
        .advance_cause_clock(Duration::from_secs(3600));
    // The first half is held in its verification, so the second still waits.
    let held = h.dir.join("goodheld");
    wait_for_reporting(
        "the first half to be tested",
        240,
        || held.exists(),
        || h.report(&[h.good, h.bad]),
    );
    let (good, bad, dir) = (h.good, h.bad, h.dir.clone());
    let W { s, d } = h.w;
    drop(d);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let w = W { s, d };
    std::fs::write(dir.join("go"), "").unwrap();
    wait_for_reporting(
        "the halves to settle after the restart",
        240,
        || w.sent_back(bad).is_some() && w.landed(good),
        || format!("{}{}", describe_task(&w.d, good), describe_task(&w.d, bad)),
    );
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    let both = |tasks: &str| {
        let ids: Vec<&str> = tasks.split(',').collect();
        ids.contains(&good.0.to_string().as_str()) && ids.contains(&bad.0.to_string().as_str())
    };
    assert!(
        rows.iter().all(|b| b.id == first || !both(&b.tasks)),
        "the halves were put back together: {rows:?}"
    );
}

/// Four tasks, one bad. The batch's own run is red at once; every later run over the bad task
/// hangs until the first batch has ended at its cap, so the hunt ends with nobody proven.
#[test]
fn a_task_red_alone_goes_back_and_the_others_land() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let alpha = format!(
        "if [ -e x/bad.red ]; then\n\
         if [ -e '{d}/seen' ]; then\n\
         touch '{d}/held'\n\
         while [ ! -e '{d}/go' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\n\
         fi\n\
         touch '{d}/seen'\n\
         echo '1..1'; echo 'not ok 1 - alpha'; exit 1\n\
         fi\n\
         echo '1..1'\necho 'ok 1 - alpha'\n",
        owner = std::process::id()
    );
    let w = world(
        &TOML.replace("max_size = 2", "max_size = 4"),
        &[
            (".mason/mason.toml", DEFINITION),
            ("alpha.sh", &alpha),
            ("beta.sh", "echo '1..1'\necho 'ok 1 - beta'\n"),
        ],
    );
    let one = w.task("one", &[("y/one.txt", "1")]);
    let two = w.task("two", &[("y/two.txt", "2")]);
    let bad = w.task("bad", &[("x/bad.red", "1")]);
    let three = w.task("three", &[("y/three.txt", "3")]);
    let held = dir.path().join("held");
    let report = || {
        [one, two, bad, three]
            .iter()
            .map(|t| describe_task(&w.d, *t))
            .collect::<String>()
    };
    wait_for_reporting("the hunt to stand still", 240, || held.exists(), report);
    let first = w.d.store.batches(Some("scratch"), 20).unwrap()[0].id;
    w.d.landing()
        .advance_cause_clock(Duration::from_secs(3600));
    wait_for_reporting(
        "the first batch to end",
        240,
        || w.d.store.batch(first).unwrap().unwrap().finished_at.is_some(),
        report,
    );
    std::fs::write(dir.path().join("go"), "").unwrap();
    wait_for_reporting(
        "the culprit back and the others landed",
        240,
        || w.sent_back(bad).is_some() && w.landed(one) && w.landed(two) && w.landed(three),
        report,
    );
    for t in [one, two, three] {
        assert!(w.sent_back(t).is_none());
    }
    assert!(!w.on_main("x/bad.red"));
}

#[test]
fn a_refused_fix_forward_divides_the_suspects() {
    // The repair deletes a test, which the gate refuses; no blame is pinned yet, so both are
    // suspects, and the bisect after the fix never runs. `left` and `right` are red together:
    // the first half lands, the second is red alone on top of it.
    let w = fixture(agent("git rm tests/batch.rs"), false, false);
    let (a, b) = pair(&w, "left");
    wait_for("one to land and the other to go back", 180, || {
        w.landed(a) && w.sent_back(b).is_some() && batch(&w).finished_at.is_some()
    });
    assert!(w.sent_back(a).is_none());
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    let row = rows.iter().min_by_key(|r| r.id).unwrap();
    assert!(row.note.contains("refused by a gate"), "{}", row.note);
    assert!(row.note.contains("nobody is sent back"), "{}", row.note);
    assert!(row.parked.is_empty(), "{row:?}");
    assert!(w.d.store.batch_splits(row.id).unwrap().is_empty());
    assert!(w.on_main("tests/batch.rs") && w.on_main("left") && !w.on_main("right"));
}

#[test]
fn a_queued_task_says_what_it_waits_on_when_a_red_batch_runs() {
    let h = Held::new();
    let red = h.red().id;
    // A second batch forms beside the red one and stays in its verification.
    let slow = h.w.task("slow", &[("y/slow.txt", "3")]);
    let second = || -> Option<u64> {
        let rows = h.w.d.store.batches(Some("scratch"), 20).unwrap();
        rows.iter().map(|b| b.id).find(|id| *id != red)
    };
    wait_for("the second batch to form", 240, || second().is_some());
    let second = second().unwrap();
    // The lane is taken by the green batch: the task waits on that one, not on the red one.
    let later = h.w.task("later", &[("y/later.txt", "4")]);
    let waits = || -> Option<String> {
        let world = h.w.d.world().ok()?;
        let x = world.waits.get(&later)?;
        (x.class.as_deref() == Some("landing")).then(|| x.on.clone())
    };
    let want = format!("behind batch #{second} (");
    wait_for_reporting(
        "the queued task to say what it waits on",
        120,
        || waits().is_some_and(|on| on.starts_with(&want)),
        || format!("{:?}", waits()),
    );
    assert!(h.red().finished_at.is_none(), "{:?}", h.red());
    h.release();
    wait_for("everything green to land", 240, || {
        h.w.landed(slow) && h.w.landed(later) && h.w.landed(h.good)
    });
}
