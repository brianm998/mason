// SPDX-License-Identifier: GPL-3.0-or-later

//! Blame is proved before a task goes back (#2100): a red the impact map points at several
//! tasks is run on those tasks alone and only the ones a run proves red go back; a red the
//! ladder cannot pin is put to a light LLM session (scripted here), which may name one task.
//! Nothing here asserts a duration.

use crate::support;
use serde_json::{json, Value};
use support::lw::*;
use support::*;

#[test]
fn a_red_batch_with_one_guilty_task_sends_back_only_that_task() {
    // `a/**` impacts alpha, so a red alpha blames both tasks that touched `a/`; only one of
    // them makes it red when run alone.
    let w = world(
        "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n",
        &[],
    );
    let fine_a = w.task("fine a", &[("a/fine.txt", "1")]);
    let bad = w.task("bad a", &[("a/red.alpha", "x")]);
    let other = w.task("bee", &[("b/ok.txt", "1")]);
    wait_for("the innocent tasks to land", 120, || {
        w.landed(fine_a) && w.landed(other)
    });
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(w.sent_back(fine_a).is_none());
    assert!(w.sent_back(other).is_none());
    assert!(w.on_main("a/fine.txt") && !w.on_main("a/red.alpha"));
}

#[test]
fn ask_with_a_scripted_reply_sends_back_the_one_task_it_names() {
    let _alone = scripted_alone();
    // No rung pins the red (the ladder has no impact or bisect step), so every task would go
    // back; the scripted session names the task whose diff adds `red.alpha`.
    let w = world(
        "window = \"2s\"\nllm_blame = true\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"ask\"]\n",
        &[],
    );
    mason_daemon::blamejudge::script(Some(Box::new(|prompt: &str| -> Option<Value> {
        let mut id = None;
        let mut named = None;
        for l in prompt.lines() {
            if let Some(n) = l.strip_prefix("--- task #") {
                id = n.trim().parse::<u64>().ok();
            }
            if l.contains("red.alpha") {
                named = id;
            }
        }
        named.map(|t| {
            json!({"verdict": "send_back", "tasks": [t], "note": "alpha is red because of your file", "reason": "its diff adds red.alpha"})
        })
    })));
    let _reset = Reset;
    let one = w.task("one", &[("b/one.txt", "1")]);
    let bad = w.task("bad", &[("a/red.alpha", "x")]);
    let two = w.task("two", &[("b/two.txt", "1")]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the others to land", 120, || w.landed(one) && w.landed(two));
    assert!(w.sent_back(one).is_none() && w.sent_back(two).is_none());
}

#[test]
fn ask_with_no_named_task_sends_every_task_back_as_before() {
    let _alone = scripted_alone();
    let w = world(
        "window = \"2s\"\nllm_blame = true\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"rerun-failed\", \"ask\"]\n",
        &[],
    );
    mason_daemon::blamejudge::script(Some(Box::new(|_: &str| {
        Some(json!({"verdict": "unsure", "reason": "cannot tell"}))
    })));
    let _reset = Reset;
    let one = w.task("one", &[("b/one.txt", "1")]);
    let bad = w.task("bad", &[("a/red.alpha", "x")]);
    wait_for("both to be sent back", 120, || {
        w.sent_back(bad).is_some() && w.sent_back(one).is_some()
    });
}

/// Ends the scripted replies when a test ends, however it ends.
struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        mason_daemon::blamejudge::script(None);
    }
}

static BLAME_SCRIPT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `blamejudge::script` is one process-wide slot, and tests run in parallel threads of this
/// binary: the two scripted tests hold this for their whole body so they never overlap.
fn scripted_alone() -> std::sync::MutexGuard<'static, ()> {
    BLAME_SCRIPT.lock().unwrap_or_else(|e| e.into_inner())
}
