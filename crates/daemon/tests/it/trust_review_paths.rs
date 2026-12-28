// SPDX-License-Identifier: GPL-3.0-or-later

//! #2940: the trust reviewer (#2939) also judges the three paths that used to decide protected
//! changes alone: a fix-forward repair, a conflict resolution and the `submit_change` scan. The
//! reviewer's reply is scripted ([`trustreview::script`]); state is polled, never timed.

use crate::support;
use mason_core::*;
use mason_daemon::trustreview;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use support::lw::*;
use support::*;

const GATE: &str = "crates/testing/src/verdict.rs";
const SELF: &str = "[self]\nholds = \"owner\"\n";

/// The reviewer's script for one daemon. Dropped before the world, it leaves a reviewer that
/// never answers, so a gate that runs while the world stops never starts a real session.
struct Scripted {
    dir: PathBuf,
    asked: Arc<AtomicUsize>,
}

impl Drop for Scripted {
    fn drop(&mut self) {
        trustreview::script(&self.dir, Some(Box::new(|_| None)));
    }
}

impl Scripted {
    fn count(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn reply(verdict: &str) -> Option<Value> {
    Some(json!({
        "verdict": verdict,
        "summary": "it edits the verdict file",
        "concerns": if verdict == "approve" { json!([]) } else { json!(["it loosens the verdict"]) },
        "recommendation": if verdict == "approve" { "approve" } else { "reject it" },
    }))
}

/// Every review is approved, but those whose prompt contains `only` get `verdict`.
fn scripted(dir: &std::path::Path, only: &'static str, verdict: &'static str) -> Scripted {
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    trustreview::script(
        dir,
        Some(Box::new(move |prompt| {
            n.fetch_add(1, Ordering::SeqCst);
            reply(if prompt.contains(only) {
                verdict
            } else {
                "approve"
            })
        })),
    );
    Scripted {
        dir: dir.to_path_buf(),
        asked,
    }
}

// ---- (a) fix-forward --------------------------------------------------------------------

/// Red while `bad` is in the exit script (or `left` and `right` are both there) until a repair.
const FIRST: &str = r#"
echo '1..1'
if [ ! -e repair ] && [ -e left ] && [ -e right ]; then
    echo 'not ok 1 - first'
    exit 1
fi
if grep -q bad scripts/exit/old.sh; then
    echo 'not ok 1 - first'
    exit 1
fi
echo 'ok 1 - first'
"#;

fn fixture_with(turns: Vec<Value>, project_extra: &str) -> W {
    let scratch = Scratch::new("true", json!({"turns": turns}));
    scratch.write_project("scratch", "true", project_extra);
    let definition = r#"
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 5

[suite.first]
command = "sh first.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    // The tests using this queue two tasks: the batch is full, and forms, when the second
    // arrives.
    let landing = "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"first\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\n";
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", landing),
            ("first.sh", FIRST),
            ("scripts/exit/old.sh", "ok\n"),
        ],
        "fix-forward fixture",
    );
    retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

/// A repair session that edits and commits.
fn agent(edit: &str) -> Value {
    json!([{"sh": format!(
        "{edit} && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"
    )}])
}

fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .rfind(|b| b.finished_at.is_some())
        .or_else(|| w.d.store.batches(Some("scratch"), 20).unwrap().pop())
        .unwrap()
}

/// Waits for a finished batch that holds every one of `tasks`.
fn finished(w: &W, tasks: &[TaskId]) {
    wait_for("the batch with both tasks to finish", 240, || {
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .iter()
            .any(|b| {
                b.finished_at.is_some()
                    && tasks
                        .iter()
                        .all(|t| b.tasks.split(',').any(|x| x.trim() == t.0.to_string()))
            })
    });
}

fn broken_script_batch(w: &W) -> (TaskId, TaskId) {
    let a = w.task("breaks a script", &[("scripts/exit/old.sh", "bad\n")]);
    let b = w.task("other", &[("other", "1")]);
    finished(w, &[a, b]);
    (a, b)
}

#[test]
fn an_approved_repair_of_a_protected_file_goes_on_to_verification() {
    let w = fixture_with(vec![agent("echo ok > scripts/exit/old.sh")], SELF);
    let s = scripted(&w.d.cfg.config_dir, "fix-forward", "approve");
    let (a, b) = {
        let a = w.task("breaks a script", &[("scripts/exit/old.sh", "bad\n")]);
        let b = w.task("other", &[("other", "1")]);
        (a, b)
    };
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    let got: Vec<String> = outcomes(&w)
        .iter()
        .map(|r| r["outcome"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got, ["fixed"], "{:?}", outcomes(&w));
    assert!(s.count() >= 2, "the task gate and the repair");
}

#[test]
fn an_objection_sets_the_repair_aside_and_notes_why() {
    let w = fixture_with(vec![agent("echo ok > scripts/exit/old.sh")], SELF);
    let _s = scripted(&w.d.cfg.config_dir, "fix-forward", "object");
    broken_script_batch(&w);
    let all = outcomes(&w);
    assert_eq!(all[0]["outcome"], "refused by gate", "{all:?}");
    let detail = all[0]["detail"].as_str().unwrap();
    for want in [
        "protected path scripts/exit/old.sh",
        "objects",
        "it loosens the verdict",
    ] {
        assert!(detail.contains(want), "{want}: {detail}");
    }
    let note = batch(&w).note;
    assert!(note.contains("it loosens the verdict"), "{note}");
    // No owner card for it: the ladder carries on.
    assert!(!w
        .d
        .landing()
        .attention()
        .iter()
        .any(|a| a.0.contains("self-hold")));
}

// ---- (b) conflict resolution -------------------------------------------------------------

const RESOLVE: &str =
    "#!/bin/sh\nfor f in $MASON_CONFLICT_FILES; do printf 'merged\\n' > \"$f\"; done\n";

fn resolution_world() -> W {
    world_with(
        "window = \"20m\"\nmax_size = 2\nresolver = \"sh resolve.sh\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &|_| SELF.to_string(),
        &[
            ("checks.sh", CHECKS),
            ("resolve.sh", RESOLVE),
            (GATE, "base\n"),
        ],
    )
}

#[test]
fn an_approved_resolution_of_a_protected_file_is_not_held() {
    let w = resolution_world();
    let s = scripted(&w.d.cfg.config_dir, "conflict resolution", "approve");
    // Two tasks branch from the same base, so the second conflicts with the first.
    let one = w.task("one", &[(GATE, "from one\n")]);
    let two = w.task("two", &[(GATE, "from two\n")]);
    wait_for("both tasks to land", 300, || w.landed(one) && w.landed(two));
    let h = w.d.store.hold(two.0).unwrap();
    assert!(
        h.as_ref().is_none_or(|h| h
            .approved_by
            .as_deref()
            .is_some_and(|b| b.starts_with("reviewer:"))),
        "{h:?}"
    );
    assert!(s.count() >= 1);
}

#[test]
fn an_objection_holds_the_resolution_with_the_reviewers_words() {
    let w = resolution_world();
    let _s = scripted(&w.d.cfg.config_dir, "conflict resolution", "object");
    let (_one, two) = {
        let one = w.task("one", &[(GATE, "from one\n")]);
        let two = w.task("two", &[(GATE, "from two\n")]);
        (one, two)
    };
    wait_for("the resolution to be held", 300, || {
        w.d.store.hold(two.0).ok().flatten().is_some_and(|h| {
            h.reasons.starts_with("conflict resolution: ") && h.approved_by.is_none()
        })
    });
    let h = w.d.store.hold(two.0).unwrap().unwrap();
    for want in [
        "objects",
        "it edits the verdict file",
        "it loosens the verdict",
        "reject it",
    ] {
        assert!(h.reasons.contains(want), "{want}: {}", h.reasons);
    }
    assert!(!w.landed(two));
}

// ---- (c) and (d) submit_change -----------------------------------------------------------

const ASSERTS: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n";
const WEAKEN: &str =
    "printf '#[test]\\nfn pairs() {\\n    assert!(true);\\n}\\n' > crates/engine/tests/a.rs \
                      && git add -A && git -c user.name=t -c user.email=t@t commit -qm weaken";

fn submitting() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": TASK_SCRIPT_COMMIT},
        {"sh": WEAKEN},
        {"call": {"tool": "submit_change", "args": {"summary": "weakens a test", "head": "$HEAD"}}}
    ]]}});
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "[self]\nholds = \"review\"\n",
    );
    s.push_files(&[("crates/engine/tests/a.rs", ASSERTS)], "a test");
    retry_git(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    (s, d)
}

fn review_notes(d: &mason_daemon::Daemon, t: TaskId) -> String {
    std::fs::read_dir(d.cfg.task_dir(t.0))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".review"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .collect::<String>()
        })
        .unwrap_or_default()
}

fn weakening_cards(d: &mason_daemon::Daemon, t: TaskId) -> usize {
    d.world()
        .unwrap()
        .decisions
        .values()
        .filter(|x| x.task == t && x.question.contains("weakening"))
        .count()
}

#[test]
fn a_weakening_the_reviewer_approves_is_accepted_with_a_recorded_waiver() {
    let (_s, d) = submitting();
    let s = scripted(&d.cfg.config_dir, "weakening", "approve");
    let t = file_task_as(
        &d,
        "Weakens",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the reviewer's waiver", 120, || {
        d.store.hold(t.0).ok().flatten().is_some_and(|h| {
            h.approved_by
                .as_deref()
                .is_some_and(|b| b.starts_with("reviewer:"))
        })
    });
    let h = d.store.hold(t.0).unwrap().unwrap();
    assert!(h.reasons.contains("waived-finding"), "{}", h.reasons);
    assert!(
        h.reasons.contains("it edits the verdict file"),
        "{}",
        h.reasons
    );
    assert!(s.count() >= 1);
    // (d) Nothing is left for the owner to decide: no `weakening` card, and the task is not
    // waiting for an answer.
    assert_eq!(weakening_cards(&d, t), 0);
    assert!(mason_daemon::attention::card_of(&d, &task_of(&d, t)).is_none());
    assert!(mason_daemon::selfguard::reviewer_approved(
        &d,
        t,
        &h.diff_hash
    ));
}

#[test]
fn a_weakening_the_reviewer_objects_to_is_refused_with_its_concerns() {
    let (_s, d) = submitting();
    let s = scripted(&d.cfg.config_dir, "weakening", "object");
    let t = file_task_as(
        &d,
        "Weakens",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the reviewer's objection", 120, || {
        review_notes(&d, t).contains("it loosens the verdict")
    });
    let said = review_notes(&d, t);
    assert!(said.contains("objects"), "{said}");
    assert!(said.contains("reject it"), "{said}");
    assert!(s.count() >= 1);
    // No waiver was recorded, and nothing was asked of the owner by the pipeline itself.
    assert!(d
        .store
        .hold(t.0)
        .unwrap()
        .is_none_or(|h| h.approved_by.is_none()));
}

#[test]
fn a_review_at_submission_is_stored_with_its_reasons() {
    let (_s, d) = submitting();
    let _r = scripted(&d.cfg.config_dir, "weakening", "object");
    let t = file_task_as(
        &d,
        "Weakens",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the stored review", 120, || {
        trustreview::recorded(&d, t.0).is_some()
    });
    let r = trustreview::recorded(&d, t.0).unwrap();
    assert_eq!(r.verdict, "object");
    assert_eq!(r.summary, "it edits the verdict file");
    assert_eq!(r.concerns, vec!["it loosens the verdict"]);
    assert_eq!(r.recommendation, "reject it");
    assert!(!r.hash.is_empty() && !r.model.is_empty());
    assert_eq!(trustreview::task_json(&d, t.0)["verdict"], "object");
}
