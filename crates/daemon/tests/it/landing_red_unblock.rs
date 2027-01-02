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

/// A batch that is red at once, while every run over only some of its members hangs until
/// `release`: its bisect stands still, the hunt ends at its cap with every member a suspect, and
/// the halves wait too until they are released.
struct Stuck {
    w: W,
    dir: PathBuf,
    ids: Vec<TaskId>,
    bad: TaskId,
}

impl Stuck {
    /// One task per name, in that order; the one named `bad` makes `alpha` red.
    fn new(names: &[&str]) -> Stuck {
        // Every run over only some of the members hangs.
        let some = format!("[ $n -gt 0 ] && [ $n -lt {} ]", names.len());
        Stuck::hanging(names, &some, DEFINITION)
    }

    /// [`Stuck::new`], hanging the runs the shell test `hang` picks.
    fn hanging(names: &[&str], hang: &str, definition: &str) -> Stuck {
        let dir = tempfile::tempdir().unwrap().keep();
        let hang = hang.replace("{dir}", &dir.display().to_string());
        let files: Vec<String> = names
            .iter()
            .map(|n| match *n {
                "bad" => "x/bad.red".to_string(),
                n => format!("x/{n}.txt"),
            })
            .collect();
        let alpha = format!(
            "n=0\n\
             for f in {all}; do if [ -e $f ]; then n=$((n+1)); fi; done\n\
             if {hang}; then\n\
             while [ ! -e '{d}/release' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\n\
             fi\n\
             if [ -e '{d}/broken' ]; then echo 'BUILD FAILED'; exit 1; fi\n\
             echo '1..1'\n\
             if [ -e '{d}/basered' ]; then echo 'not ok 1 - alpha'; exit 1; fi\n\
             if [ -e x/bad.red ]; then echo 'not ok 1 - alpha'; exit 1; fi\n\
             echo 'ok 1 - alpha'\n",
            all = files.join(" "),
            d = dir.display(),
            owner = std::process::id()
        );
        let toml = TOML
            .replace("max_size = 2", &format!("max_size = {}", names.len()))
            .replace(r#""blame-by-impact", "#, "");
        let w = world(
            &toml,
            &[
                (".mason/mason.toml", definition),
                ("alpha.sh", &alpha),
                ("beta.sh", "echo '1..1'\necho 'ok 1 - beta'\n"),
            ],
        );
        let ids: Vec<TaskId> = names
            .iter()
            .zip(&files)
            .map(|(n, f)| w.task(n, &[(f, "1")]))
            .collect();
        let bad = ids[names.iter().position(|n| *n == "bad").unwrap()];
        // The batch's own run is red and its search has started.
        wait_for_reporting(
            "the batch to be searched",
            240,
            || {
                let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
                rows.iter().any(|b| b.phase == "red")
            },
            || report(&w, &ids),
        );
        Stuck { w, dir, ids, bad }
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.dir.join(name), "").unwrap();
    }

    fn first(&self) -> mason_store::BatchRow {
        let rows = self.w.d.store.batches(Some("scratch"), 20).unwrap();
        rows.into_iter().min_by_key(|b| b.id).unwrap()
    }

    /// Past the default cap of 30 minutes, and on until the red batch has ended.
    fn cap(&self) {
        self.w
            .d
            .landing()
            .advance_cause_clock(Duration::from_secs(3600));
        wait_for_reporting(
            "the red batch to end at its cap",
            240,
            || self.first().finished_at.is_some(),
            || report(&self.w, &self.ids),
        );
    }

    fn good(&self) -> Vec<TaskId> {
        self.ids
            .iter()
            .copied()
            .filter(|t| *t != self.bad)
            .collect()
    }
}

/// Every batch row and each of `tasks`, for a failure message.
fn report(w: &W, tasks: &[TaskId]) -> String {
    let mut out = String::new();
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        out.push_str(&format!(
            "batch {} {:?} {:?}: {}\n",
            b.id, b.phase, b.tasks, b.note
        ));
    }
    for t in tasks {
        out.push_str(&describe_task(&w.d, *t));
        out.push('\n');
    }
    out
}

fn settled(w: &W, bad: TaskId, good: &[TaskId]) {
    wait_for_reporting(
        "the culprit back and the others landed",
        240,
        || w.sent_back(bad).is_some() && good.iter().all(|t| w.landed(*t)),
        || report(w, good),
    );
    assert!(good.iter().all(|t| w.sent_back(*t).is_none()));
    // Red alone, on its own half's run.
    let why = w.sent_back(bad).unwrap();
    assert!(
        why.contains("alpha") && why.contains("red alone"),
        "{why}\n{}\n{}",
        report(w, &[bad]),
        w.d.store
            .meta("landing_division:scratch")
            .unwrap()
            .unwrap_or_default()
    );
    assert!(!w.on_main("x/bad.red"), "{}", report(w, &[bad]));
}

#[test]
fn the_cause_cap_divides_the_suspects_and_sends_nobody_back() {
    let h = Stuck::new(&["one", "bad"]);
    h.cap();
    let row = h.first();
    assert!(row.finished_at.is_some(), "{row:?}");
    assert!(row.parked.is_empty(), "{row:?}");
    assert!(row.landed.is_empty(), "{row:?}");
    for want in [
        "on_red.cause_cap",
        "nobody is sent back",
        "half 1",
        "half 2",
    ] {
        assert!(row.note.contains(want), "{want}: {}", row.note);
    }
    assert!(h.w.sent_back(h.bad).is_none());
    assert!(h.good().iter().all(|t| h.w.sent_back(*t).is_none()));
    assert!(!h.w.on_main("x/one.txt"), "nothing lands unproven");
    h.touch("release");
    settled(&h.w, h.bad, &h.good());
    assert!(h.w.on_main("x/one.txt"));
}

/// Printed by a red run, so the search tries `bad` alone first, then the base alone.
const NAMES_BAD: &str = "[ -e x/bad.red ] && echo 'x/bad.red broke';";

/// The verdicts the split search has kept so far.
fn split_verdicts(w: &W) -> u64 {
    let db = rusqlite::Connection::open(w.d.cfg.store_path()).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM batch_runs WHERE filter LIKE 'split%'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .unwrap() as u64
}

#[test]
fn the_cause_cap_sends_back_the_member_its_runs_already_prove() {
    // `alpha` can run its failing test alone, so the search probes both halves and the base at
    // once. Only the innocent task's probe is held: the batch was red twice, `bad` alone is red
    // and the base alone green when the cap is reached.
    let by_name = DEFINITION.replace(
        "command = \"sh alpha.sh\"",
        "command = \"sh alpha.sh\"\nrerun = \"sh alpha.sh {tests}\"",
    );
    let h = Stuck::hanging(
        &["one", "bad"],
        "[ -e x/one.txt ] && [ ! -e x/bad.red ]",
        &by_name,
    );
    wait_for_reporting(
        "the runs of the bad task and of the base to be kept",
        240,
        || split_verdicts(&h.w) >= 2,
        || report(&h.w, &h.ids),
    );
    h.w.d
        .landing()
        .advance_cause_clock(Duration::from_secs(3600));
    // The search ends once the held probe does, past the cap.
    h.touch("release");
    wait_for_reporting(
        "the proven task to go back and the other to land",
        240,
        || h.w.sent_back(h.bad).is_some() && h.w.landed(h.good()[0]),
        || report(&h.w, &h.ids),
    );
    let why = h.w.sent_back(h.bad).unwrap();
    assert!(
        why.contains("already prove"),
        "{why}\n{}",
        report(&h.w, &h.ids)
    );
    assert!(h.w.sent_back(h.good()[0]).is_none());
    let row = h.first();
    assert!(!row.note.contains("nobody is sent back"), "{}", row.note);
    assert!(!h.w.on_main("x/bad.red"));
}

#[test]
fn the_cause_cap_blames_nobody_while_the_base_is_unread() {
    // `bad` alone is red, but the base alone, asked after it, never answers.
    let seen = "[ -e x/bad.red ] && [ ! -e x/one.txt ] && : > '{dir}/seen';";
    let base = "[ ! -e x/bad.red ] && [ ! -e x/one.txt ] && [ -e '{dir}/seen' ]";
    let hang = format!("{{ {NAMES_BAD} {seen} {base}; }}");
    let h = Stuck::hanging(&["bad", "one"], &hang, DEFINITION);
    wait_for_reporting(
        "the run of the bad task to be kept",
        240,
        || split_verdicts(&h.w) >= 1,
        || report(&h.w, &h.ids),
    );
    h.cap();
    let row = h.first();
    assert!(
        row.note.contains("nobody is sent back"),
        "{}",
        report(&h.w, &h.ids)
    );
    assert!(h.ids.iter().all(|t| h.w.sent_back(*t).is_none()));
    h.touch("release");
}

#[test]
fn a_lone_suspect_is_tested_alone_and_the_rest_lands() {
    // The blame by impact narrows the red to the one task that reaches `alpha`.
    let h = Held::new();
    let first = h.red().id;
    h.w.d
        .landing()
        .advance_cause_clock(Duration::from_secs(3600));
    wait_for_reporting(
        "the red batch to end at its cap",
        240,
        || h.red().finished_at.is_some(),
        || h.report(&[h.good, h.bad]),
    );
    let row = h.red();
    assert!(row.parked.is_empty(), "{row:?}");
    assert!(row.note.contains("on_red.cause_cap"), "{}", row.note);
    assert!(row.note.contains("land in the next batch"), "{}", row.note);
    h.release();
    wait_for_reporting(
        "the suspect back and the rest landed",
        240,
        || h.w.sent_back(h.bad).is_some() && h.w.landed(h.good),
        || h.report(&[h.good, h.bad]),
    );
    assert!(h.w.sent_back(h.good).is_none());
    let rows = h.w.d.store.batches(Some("scratch"), 20).unwrap();
    assert!(
        rows.iter()
            .any(|b| b.id != first && b.landed == h.good.0.to_string()),
        "the rest lands in the next batch: {rows:?}"
    );
    assert!(h.w.on_main("y/good.txt") && !h.w.on_main("x/bad.red"));
}

/// Divide a pair, let every later run fail the way `flag` says, the base's too, and wait for an
/// alert that says `alert`: neither task goes back.
fn halves_held_when_the_base_fails(flag: &str, alert: &str) {
    let h = Stuck::new(&["one", "bad"]);
    h.cap();
    h.touch(flag);
    h.touch("release");
    wait_for_reporting(
        "the halves to be held",
        240,
        || {
            let said = h.w.d.landing().attention();
            said.iter().any(|(_, _, text)| text.contains(alert))
        },
        || report(&h.w, &h.ids),
    );
    for t in &h.ids {
        assert!(h.w.sent_back(*t).is_none(), "{}", report(&h.w, &h.ids));
        assert!(!h.w.landed(*t), "{}", report(&h.w, &h.ids));
    }
}

#[test]
fn a_lone_half_is_not_sent_back_for_a_red_base() {
    halves_held_when_the_base_fails("basered", "red on the base alone too");
}

#[test]
fn a_half_with_a_build_failure_of_the_machines_is_held() {
    halves_held_when_the_base_fails("broken", "build failure that names no test");
}

#[test]
fn a_task_red_alone_goes_back_and_the_others_land() {
    // The half that holds the bad task divides again.
    let h = Stuck::new(&["one", "two", "bad", "three"]);
    h.cap();
    h.touch("release");
    let good = h.good();
    settled(&h.w, h.bad, &good);
    let rows = h.w.d.store.batches(Some("scratch"), 20).unwrap();
    assert!(
        rows.iter()
            .filter(|b| b.note.contains("nobody is sent back"))
            .count()
            >= 2,
        "{rows:?}"
    );
}

#[test]
fn a_division_survives_a_restart() {
    let h = Stuck::new(&["one", "bad"]);
    // Frozen, so that no half forms before the daemon stops and nothing runs when it does.
    h.w.d.store.set_freeze("scratch", "held", None, 1).unwrap();
    h.cap();
    let first = h.first().id;
    let (good, bad, dir) = (h.good(), h.bad, h.dir.clone());
    let W { s, d } = h.w;
    // Stopped for good before the next one starts: two would share the store and worktrees.
    let threads = d.thread_probe();
    d.shut_down();
    drop(d);
    wait_for("the first daemon to stop", 60, || threads().is_empty());
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let w = W { s, d };
    std::fs::write(dir.join("release"), "").unwrap();
    w.d.store.clear_freeze("scratch").unwrap();
    settled(&w, bad, &good);
    let both = |tasks: &str| {
        let ids: Vec<u64> = tasks.split(',').filter_map(|t| t.parse().ok()).collect();
        ids.contains(&bad.0) && ids.contains(&good[0].0)
    };
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    assert!(
        rows.iter().all(|b| b.id == first || !both(&b.tasks)),
        "the halves were put back together: {rows:?}"
    );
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
    assert!(row.finished_at.is_some(), "{row:?}");
    assert!(row.landed.is_empty(), "{row:?}");
    assert!(w.d.store.batch_splits(row.id).unwrap().is_empty());
    assert!(w.on_main("tests/batch.rs"));
    assert!(w.on_main("left"));
    assert!(!w.on_main("right"));
    let why = w.sent_back(b).unwrap();
    assert!(why.contains("red alone"), "{why}");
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
