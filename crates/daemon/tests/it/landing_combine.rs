// SPDX-License-Identifier: GPL-3.0-or-later

//! `[combine]`: a backed-up landing queue lands as one batch, and a red one takes out only the
//! member the evidence names.

use crate::support::{lw::*, *};
use mason_core::TaskId;
#[cfg(unix)]
use mason_core::{FailClass, State};
use mason_store::BatchRow;
#[cfg(unix)]
use serde_json::{json, Value};

#[cfg(unix)]
const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 2

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

#[cfg(unix)]
fn develop_script() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo ok > file-$(basename \"$PWD\").txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

/// `max_size = 1`: the normal plan needs a batch for every task.
const BASE: &str =
    "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
                    [on_red]\nladder = [\"bisect\"]\n";

fn combine(min_tasks: usize) -> String {
    format!("{BASE}[combine]\nenabled = true\nmin_tasks = {min_tasks}\nmin_wait = \"0s\"\nmin_batches = 2\n")
}

/// `CHECKS` with `extra` run first.
fn checks(extra: &str) -> String {
    CHECKS.replacen("echo \"1..1\"\n", &format!("{extra}\necho \"1..1\"\n"), 1)
}

/// A suite run waits while the file that `hold.NAME` names is there, and says so.
const HOLD: &str = r#"h="$(find . -name "hold.$n" -not -path "./.git/*" | head -1)"
if [ -n "$h" ]; then f="$(cat "$h")"; i=0
  while [ -f "$f" ] && [ "$i" -lt 1500 ]; do touch "$f.entered"; sleep 0.2; i=$((i + 1)); done
fi"#;

/// A combined batch of two plain tasks and one whose `hold.SUITE` file keeps it running.
struct Held {
    _dir: tempfile::TempDir,
    file: std::path::PathBuf,
    tasks: Vec<TaskId>,
}

impl Held {
    fn release(&self) {
        std::fs::remove_file(&self.file).unwrap();
    }
}

fn held(w: &W, hold: &str) -> Held {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("held");
    std::fs::write(&file, "").unwrap();
    let tasks = queued(w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task("held", &[(hold, file.to_str().unwrap())]));
        t
    });
    let entered = dir.path().join("held.entered");
    wait_for("the combined batch to be verifying", 240, || {
        entered.exists()
    });
    Held {
        _dir: dir,
        file,
        tasks,
    }
}

fn mode_line(w: &W) -> String {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .landing("scratch")
        .modes
        .join("; ")
}

/// Tasks placed while a first batch is verifying, so that they all wait when it has landed.
fn queued(w: &W, add: impl FnOnce(&W) -> Vec<TaskId>) -> Vec<TaskId> {
    let before = batches(w).len();
    let gate = tempfile::tempdir().unwrap();
    let open = gate.path().join("open");
    std::fs::write(&open, "").unwrap();
    // The suite waits while the file the gate names is there.
    let first = w.task("first", &[("z/gate.integration", open.to_str().unwrap())]);
    let entered = gate.path().join("open.entered");
    wait_for("the first batch to be verifying", 240, || entered.exists());
    let tasks = add(w);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the tasks to be in the queue", 120, || {
        let in_queue = w.d.landing.queued(pid);
        tasks
            .iter()
            .all(|t| in_queue.contains(t) || mason_daemon::landing_hold::of(&w.d, *t).is_some())
    });
    assert_eq!(
        batches(w).len(),
        before + 1,
        "nothing starts beside the first batch"
    );
    std::fs::remove_file(&open).unwrap();
    wait_landed(w, &[first]);
    tasks
}

/// Tasks `t1`..`tN`, each adding a file of its own.
fn plain(w: &W, n: usize) -> Vec<TaskId> {
    (1..=n)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("a/{i}.txt"), "1")]))
        .collect()
}

fn batches(w: &W) -> Vec<BatchRow> {
    let mut b = w.d.store.batches(None, 100).unwrap();
    b.sort_by_key(|b| b.id);
    b
}

fn combined(w: &W) -> Vec<BatchRow> {
    batches(w)
        .into_iter()
        .filter(|b| b.note.contains("combined: "))
        .collect()
}

fn members(b: &BatchRow) -> Vec<u64> {
    let mut v: Vec<u64> = b.tasks.split(',').filter_map(|t| t.parse().ok()).collect();
    v.sort_unstable();
    v
}

fn ids(t: &[TaskId]) -> Vec<u64> {
    t.iter().map(|t| t.0).collect()
}

fn wait_landed(w: &W, tasks: &[TaskId]) {
    wait_for("the tasks to land", 240, || {
        tasks.iter().all(|t| w.landed(*t))
    });
}

fn wait_done(w: &W) {
    wait_for("every batch to finish", 120, || {
        batches(w).iter().all(|b| b.finished_at.is_some())
    });
}

fn sent(w: &W, tasks: &[TaskId]) -> Vec<Option<String>> {
    tasks.iter().map(|t| w.sent_back(*t)).collect()
}

#[test]
fn a_backed_up_queue_lands_as_one_batch_with_red_fixes_and_without_the_conflicting_task() {
    let w = world(&combine(3), &[]);
    let t = queued(&w, |w| {
        vec![
            w.task("one", &[("shared.txt", "one\n")]),
            w.task("two", &[("a/two.txt", "2")]),
            w.task("`alpha` is red on 0123456789", &[("a/fix.txt", "3")]),
            w.task("four", &[("shared.txt", "four\n")]),
        ]
    });
    wait_landed(&w, &t[..3]);
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(members(&c[0]), ids(&t[..3]), "{}", c[0].note);
    assert_eq!(c[0].phase, "landed");
    let left = format!("left out #{} (conflicts in shared.txt)", t[3].0);
    assert!(c[0].note.contains(&left), "{}", c[0].note);
    // It stayed queued, and then met the ordinary path.
    wait_for("the conflicting task to be answered", 120, || {
        w.sent_back(t[3]).is_some()
    });
}

#[test]
fn below_the_threshold_nothing_changes() {
    let w = world(&combine(4), &[]);
    let t = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &t);
    wait_done(&w);
    assert_eq!(batches(&w).len(), 4, "{:?}", batches(&w));
    assert!(combined(&w).is_empty());
}

#[test]
fn switched_off_it_changes_nothing() {
    let off = combine(3).replace("enabled = true", "enabled = false");
    let w = world(&off, &[]);
    let t = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &t);
    wait_done(&w);
    assert_eq!(batches(&w).len(), 4, "{:?}", batches(&w));
    assert!(combined(&w).is_empty());
}

#[test]
fn a_running_batch_is_not_cut_and_the_combined_one_follows_it() {
    let w = world(&combine(3), &[]);
    // `queued` holds a batch verifying while the queue backs up behind it.
    let rest = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &rest);
    wait_done(&w);
    let b = batches(&w);
    assert_eq!(b.len(), 2, "{b:?}");
    assert_eq!((members(&b[0]).len(), b[0].phase.as_str()), (1, "landed"));
    assert!(
        b[0].parked.is_empty() && !b[0].note.contains("combined: "),
        "{b:?}"
    );
    assert_eq!(members(&b[1]), ids(&rest));
    // Formed after the running one had ended, not beside it.
    assert!(b[1].at >= b[0].finished_at.unwrap(), "{b:?}");
    assert!(b[1].note.contains("combined: "), "{}", b[1].note);
}

#[test]
fn a_red_member_is_taken_out_alone_and_the_others_land() {
    let w = world_rerun(&combine(3), &[]);
    let t = queued(&w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task("bad", &[("z/red.integration", "1")]));
        t.push(w.task("good", &[("a/good.txt", "1")]));
        t
    });
    let good = [t[0], t[1], t[3]];
    wait_landed(&w, &good);
    wait_done(&w);
    assert_eq!(sent(&w, &good), vec![None, None, None]);
    let why = w.sent_back(t[2]).expect("the red member goes back");
    assert!(why.contains("red in combined batch"), "{why}");
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(c[0].phase, "landed", "{}", c[0].note);
    assert_eq!(c[0].parked, t[2].0.to_string(), "{}", c[0].note);
}

#[test]
fn a_red_nothing_pins_dissolves_the_batch_and_the_cooldown_holds() {
    // `integration` has no `rerun` here: no run can leave a member out and ask again.
    let w = world(&combine(3), &[]);
    let t = queued(&w, |w| {
        let mut t = vec![w.task("bad", &[("z/red.integration", "1")])];
        t.extend(plain(w, 3));
        t
    });
    wait_landed(&w, &t[1..]);
    wait_for("the red task to be answered", 120, || {
        w.sent_back(t[0]).is_some()
    });
    wait_done(&w);
    assert_eq!(sent(&w, &t[1..]), vec![None, None, None]);
    let why = w.sent_back(t[0]).unwrap();
    assert!(
        !why.contains("combined batch"),
        "a normal batch sent it: {why}"
    );
    let c = combined(&w);
    assert_eq!(
        c.len(),
        1,
        "no second one in the cooldown: {:?}",
        batches(&w)
    );
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(c[0].note.contains("dissolved"), "{}", c[0].note);
    let alerts: Vec<_> =
        w.d.landing
            .attention()
            .into_iter()
            .filter(|a| format!("{a:?}").contains("dissolved"))
            .collect();
    assert_eq!(alerts.len(), 1, "one alert, not one per member: {alerts:?}");
    let cooling = "was dissolved; no other forms for";
    assert!(mode_line(&w).contains(cooling), "{}", mode_line(&w));
}

#[test]
fn past_max_removals_a_red_batch_is_dissolved_even_when_a_member_could_be_named() {
    let none = combine(3).replace("enabled = true", "enabled = true\nmax_removals = 0");
    let w = world_rerun(&none, &[]);
    let t = queued(&w, |w| {
        let mut t = vec![w.task("bad", &[("z/red.integration", "1")])];
        t.extend(plain(w, 3));
        t
    });
    wait_landed(&w, &t[1..]);
    wait_for("the red task to be answered", 120, || {
        w.sent_back(t[0]).is_some()
    });
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(c[0].note.contains("max_removals"), "{}", c[0].note);
}

#[test]
fn a_held_or_untested_task_never_joins() {
    let w = world_built(&combine(2), &[]);
    let t = queued(&w, |w| {
        let t = plain(w, 4);
        mason_daemon::landing_hold::set(&w.d, t[0], "owner", "not yet").unwrap();
        mason_daemon::suites::skip(&w.d, t[1], "step:", "later", "owner", false).unwrap();
        t
    });
    wait_landed(&w, &t[2..]);
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(members(&c[0]), ids(&t[2..]), "{}", c[0].note);
    assert!(!w.landed(t[0]));
}

#[test]
fn a_frozen_task_never_joins() {
    let w = world(&combine(2), &[]);
    // The freeze is for the third task filed: the two before it are held.
    w.d.store
        .set_freeze("scratch", "test freeze", Some(2), 1)
        .unwrap();
    let t = plain(&w, 3);
    assert_eq!(t[2].0, 2, "task ids start at 0");
    wait_landed(&w, &t);
    wait_done(&w);
    // Only the fix passed the freeze, so it went alone; the rest were never in a batch with it.
    let b = batches(&w);
    assert_eq!(members(&b[0]), vec![t[2].0], "{b:?}");
    assert!(!b[0].note.contains("combined: "), "{}", b[0].note);
}

#[cfg(unix)]
#[test]
fn a_restart_resumes_the_combined_batch() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    let s = Scratch::new("true", develop_script());
    s.write_project("scratch", "true", "");
    // Both are in landing before it goes on, so both are eligible at once.
    let landing = "mode = \"direct\"\nwindow = \"4s\"\n[[tier]]\nname = \"batch\"\nsuites = \
                   [\"integration\"]\n[combine]\nenabled = true\nmin_tasks = 2\nmin_wait = \"0s\"\n\
                   min_batches = 1\n";
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (".mason/landing.toml", landing),
            (
                "checks.sh",
                "#!/bin/sh\necho 1..1\necho ok 1 - integration\n",
            ),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    // The push waits while `held` is there, so the reopened batch can be asked what it is.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("held");
    std::fs::write(&file, "").unwrap();
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ni=0\nwhile [ -f {path} ] && [ \"$i\" -lt 1500 ]; do\n  \
             touch {path}.entered; sleep 0.2; i=$((i + 1))\ndone\n",
            path = file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "batch_verified")]);
    wait_for("the daemon to answer", 120, || {
        s.mason(&["status", "--json"]).status.success()
    });
    s.mason_ok(&["pause", "--mode", "landing", "--for", "1h"]);
    for t in ["one", "two"] {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let in_state = |i: u32, state: &str| {
        let out = s.mason(&["task", "show", &i.to_string(), "--json"]).stdout;
        serde_json::from_slice::<Value>(&out).is_ok_and(|v| v["state"].as_str() == Some(state))
    };
    wait_for("both tasks to wait in landing", 270, || {
        in_state(0, "landing") && in_state(1, "landing")
    });
    s.mason_ok(&["resume", "--mode", "landing"]);
    wait_for("the injected crash", 270, || {
        first.child.try_wait().unwrap().is_some()
    });
    assert_eq!(first.child.wait().unwrap().signal(), Some(9));
    let second = s.masond(&[], &[]);
    let entered = dir.path().join("held.entered");
    wait_for("the reopened batch to be pushing", 270, || entered.exists());
    // Only a batch that is still combined is shown as one while it runs.
    let out = s.mason(&["landing"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("  combined batch #1: "), "{text}");
    std::fs::remove_file(&file).unwrap();
    wait_for("both tasks to land", 450, || {
        in_state(0, "landed") && in_state(1, "landed")
    });
    drop(second);
    kill_hosts(&s.data_dir);
    let store = mason_store::Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    assert_eq!(batches.len(), 1, "{batches:?}");
    let b = &batches[0];
    assert_eq!((b.phase.as_str(), members(b).len()), ("landed", 2), "{b:?}");
    assert!(b.note.contains("combined: "), "{}", b.note);
    let steps = store.batch_steps(b.id).unwrap();
    assert!(
        steps.iter().any(|x| x.outcome == "interrupted"),
        "{steps:?}"
    );
}

/// The hook of the origin refuses a base that holds `z/refuse`, as a protected branch would.
#[cfg(unix)]
fn refuse_pushes(s: &Scratch) {
    use std::os::unix::fs::PermissionsExt;
    let p = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/heads/main ] && \
         git ls-tree -r --name-only \"$new\" | grep -q '^z/refuse$'; then\n    \
         echo 'rejected by the hook' >&2; exit 1\n  fi\ndone\n",
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_service_failure_is_nobodys_red_and_starts_no_cooldown() {
    let w = world_cfg(&combine(3), &|_| String::new(), &|c| {
        c.auto_retry_tick = std::time::Duration::from_secs(3600);
    });
    refuse_pushes(&w.s);
    let t = queued(&w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task("refused", &[("z/refuse", "1")]));
        t
    });
    wait_for("the refused push to be answered", 240, || {
        t.iter().all(|t| task_of(&w.d, *t).state == State::Failed)
    });
    wait_done(&w);
    for t in &t {
        assert_eq!(task_of(&w.d, *t).failure_class, Some(FailClass::Outside));
    }
    assert_eq!(sent(&w, &t), vec![None, None, None]);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(!c[0].note.contains("dissolved"), "{}", c[0].note);
    assert!(!mode_line(&w).contains("dissolved"), "{}", mode_line(&w));
    assert!(w
        .d
        .landing
        .attention()
        .iter()
        .all(|a| !format!("{a:?}").contains("dissolved")));
    // No cooldown: the next backed-up queue is combined at once.
    let next = queued(&w, |w| {
        (1..=3)
            .map(|i| w.task(&format!("n{i}"), &[(&format!("b/{i}.txt"), "1")]))
            .collect()
    });
    wait_landed(&w, &next);
    wait_done(&w);
    assert_eq!(combined(&w).len(), 2, "{:?}", batches(&w));
}

#[test]
fn a_members_own_red_test_sends_back_only_that_member() {
    let w = world_new_tests(&combine(3));
    let skipped = |title: &str, file: &str, body: &str| {
        w.task_with(title, &[(file, body)], |w, t| {
            // A landing-only testing pause: the task stays eligible, and the batch runs its
            // own tests.
            w.d.store
                .add_debt(
                    t.0,
                    "scratch",
                    mason_daemon::suites::ALL_TESTS,
                    "testing pause #1 (landing)",
                    "brian",
                    false,
                    0,
                )
                .unwrap();
        })
    };
    let t = queued(&w, |_| {
        vec![
            skipped("good", "x/good.rs", "#[test]\nfn adds_fine() {}\n"),
            skipped("bad", "x/bad.rs", "#[test]\nfn adds_bad() {}\n"),
            skipped("also", "x/also.rs", "#[test]\nfn adds_more() {}\n"),
        ]
    });
    wait_landed(&w, &[t[0], t[2]]);
    wait_done(&w);
    let why = w.sent_back(t[1]).expect("the red member goes back");
    assert!(why.contains("its own test adds_bad failed"), "{why}");
    assert_eq!(sent(&w, &[t[0], t[2]]), vec![None, None]);
    assert_eq!(combined(&w)[0].parked, t[1].0.to_string());
}

#[test]
fn the_author_of_the_failing_test_is_sent_back() {
    let red = checks(
        r##"if [ "$n" = integration ] && grep -qs 'fn added_test' src/newtests.rs; then
  echo 1..1; echo "not ok 1 - newtests::added_test"
  echo "# panicked at src/newtests.rs:3: it fails"; exit 1
fi"##,
    );
    let w = world_rerun(&combine(3), &[("checks.sh", &red)]);
    let t = queued(&w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task(
            "adds a test",
            &[("src/newtests.rs", "#[test]\nfn added_test() {}\n")],
        ));
        t
    });
    wait_landed(&w, &t[..2]);
    wait_done(&w);
    let why = w.sent_back(t[2]).expect("the author goes back");
    assert!(why.contains("it wrote the failing test(s)"), "{why}");
    assert_eq!(sent(&w, &t[..2]), vec![None, None]);
    assert_eq!(combined(&w)[0].phase, "landed");
}

const LINT_RED: &str = r#"if [ "$n" = lint ] && [ -f x/def.rs ] && [ -f x/use.rs ]; then
  echo 'error[E0063]: missing field `extra` in initializer of `T`'
  echo ' --> x/use.rs:1:1'; echo 1..1; echo "not ok 1 - lint"; exit 1
fi
if [ "$n" = lint ] && [ -f x/lint.a ] && [ -f x/lint.b ]; then
  echo 'error: the two do not lint together'; echo 1..1; echo "not ok 1 - lint"; exit 1
fi"#;

fn linted() -> W {
    let toml = combine(3).replace(
        "[on_red]",
        "[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n[on_red]",
    );
    world(&toml, &[("checks.sh", &checks(LINT_RED))])
}

#[test]
fn a_lint_error_sends_back_the_member_it_is_about() {
    let w = linted();
    let t = queued(&w, |w| {
        vec![
            w.task("other", &[("a/other.txt", "1")]),
            w.task(
                "adds the field",
                &[(
                    "x/def.rs",
                    "pub struct T {\n    pub id: u64,\n    pub extra: String,\n}\n",
                )],
            ),
            // The error is shown in this one's file, and it is not the cause.
            w.task("uses it", &[("x/use.rs", "fn f() { T { id: 1 }; }\n")]),
        ]
    });
    wait_landed(&w, &[t[0], t[2]]);
    wait_done(&w);
    let why = w.sent_back(t[1]).expect("the cause goes back");
    assert!(why.contains("red in combined batch"), "{why}");
    assert_eq!(sent(&w, &[t[0], t[2]]), vec![None, None]);
}

#[test]
fn a_lint_red_nothing_pins_dissolves_with_nobody_sent_back() {
    let w = linted();
    let t = queued(&w, |w| {
        vec![
            w.task("other", &[("a/other.txt", "1")]),
            w.task("half", &[("x/lint.a", "1")]),
            w.task("other half", &[("x/lint.b", "1")]),
        ]
    });
    wait_for("the queue to be worked off", 240, || {
        t.iter().all(|t| w.landed(*t) || w.sent_back(*t).is_some())
    });
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(
        c[0].note.contains("dissolved: nothing pins"),
        "{}",
        c[0].note
    );
    // Whoever went back was sent by the normal batch that then tried it.
    for why in t.iter().filter_map(|t| w.sent_back(*t)) {
        assert!(!why.contains("combined batch"), "{why}");
    }
}

#[test]
fn a_test_that_only_flaked_sends_nobody_back() {
    let dir = tempfile::tempdir().unwrap();
    let once = dir.path().join("once");
    std::fs::write(&once, "").unwrap();
    let flaky = checks(
        r#"x="$(find . -name "flaky.$n" -not -path "./.git/*" | head -1)"
if [ -n "$x" ]; then
  echo 1..1
  if rm "$(cat "$x")" 2>/dev/null; then echo "not ok 1 - flaky_case"; exit 1; fi
  echo "ok 1 - flaky_case"; exit 0
fi"#,
    );
    let w = world_rerun(&combine(3), &[("checks.sh", &flaky)]);
    let t = queued(&w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task("flaky", &[("z/flaky.integration", once.to_str().unwrap())]));
        t
    });
    wait_landed(&w, &t);
    wait_done(&w);
    assert!(!once.exists(), "the run was red once");
    assert_eq!(sent(&w, &t), vec![None, None, None]);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!((c[0].phase.as_str(), c[0].parked.as_str()), ("landed", ""));
}

#[test]
fn a_red_the_base_has_too_is_excused_and_the_batch_lands() {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken");
    // Read before the gate: the first batch is past this line when the base breaks.
    let red = checks(&format!(
        "if [ -f {} ]; then echo 1..1; echo 'not ok 1 - known_red'; exit 1; fi",
        broken.display()
    ));
    let toml = format!("known_red_max = 10\n{}", combine(3));
    let w = world(&toml, &[("checks.sh", &red)]);
    let t = queued(&w, |w| {
        std::fs::write(&broken, "").unwrap();
        // Outside `[impact]`, so that `integration` runs.
        (1..=3)
            .map(|i| w.task(&format!("t{i}"), &[(&format!("z/{i}.txt"), "1")]))
            .collect()
    });
    wait_landed(&w, &t);
    wait_done(&w);
    assert_eq!(sent(&w, &t), vec![None, None, None]);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(c[0].phase, "landed", "{}", c[0].note);
    assert!(
        c[0].note.contains("excused") && c[0].note.contains("known_red"),
        "{}",
        c[0].note
    );
}

#[test]
fn land_now_starts_while_a_combined_batch_runs() {
    let w = world(&combine(3), &[("checks.sh", &checks(HOLD))]);
    let h = held(&w, "z/hold.integration");
    let running = "combined batch #2: ";
    assert!(mode_line(&w).contains(running), "{}", mode_line(&w));
    let urgent = w.task_with("urgent", &[("a/urgent.txt", "1")], |w, t| {
        w.d.store
            .set_landing_flag(t.0, "now", "brian", 0, None, None)
            .unwrap();
    });
    wait_landed(&w, &[urgent]);
    assert!(h.tasks.iter().all(|t| !w.landed(*t)));
    h.release();
    wait_landed(&w, &h.tasks);
    wait_done(&w);
    assert!(
        !mode_line(&w).contains("combined batch"),
        "{}",
        mode_line(&w)
    );
}

#[test]
fn nothing_forms_beside_a_combined_batch() {
    // `a/**` runs `alpha` and `b/**` runs `beta`, so the two share no file and no suite.
    let toml = format!("parallel = 2\n{}", combine(3)).replace(
        "suites = [\"integration\"]",
        "suites = [\"alpha\", \"beta\", \"integration\"]",
    );
    let w = world(&toml, &[("checks.sh", &checks(HOLD))]);
    let h = held(&w, "a/hold.alpha");
    let formed = batches(&w).len();
    // The normal plan would start these beside the batch.
    let later: Vec<TaskId> = (1..=2)
        .map(|i| w.task(&format!("l{i}"), &[(&format!("b/{i}.txt"), "1")]))
        .collect();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the later tasks to be in the queue", 120, || {
        later.iter().all(|t| w.d.landing.queued(pid).contains(t))
    });
    // Longer than the window: a slow machine can only make this pass, never fail.
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert_eq!(batches(&w).len(), formed, "{:?}", batches(&w));
    h.release();
    wait_landed(&w, &h.tasks);
    wait_landed(&w, &later);
}
