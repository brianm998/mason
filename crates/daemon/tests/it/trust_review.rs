// SPDX-License-Identifier: GPL-3.0-or-later

//! #2939: a strong reviewing model judges a protected change before the owner is asked. The
//! reviewer's reply is scripted ([`trustreview::script`]); state is polled, never timed.

use crate::support;
use mason_core::*;
use mason_daemon::trustreview;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use support::lw::*;
use support::*;

const GATE: &str = "crates/testing/src/verdict.rs";
const WEAK: &str = "#[test]\nfn t() {\n    std::thread::sleep(std::time::Duration::from_millis(200));\n    assert!(done());\n}\n";

/// The reviewer's script for one world: `trustreview::script` is keyed by the daemon's config
/// directory, so the tests run side by side, each with its own. It is dropped before the world
/// is, so on drop it leaves a reviewer that never answers: a gate that runs while the world stops
/// asks the owner and never starts a real session.
struct Scripted {
    dir: PathBuf,
    asked: Arc<AtomicUsize>,
}

impl Drop for Scripted {
    fn drop(&mut self) {
        trustreview::script(&self.dir, Some(Box::new(|_| None)));
    }
}

fn scripted(w: &W, f: impl Fn(usize) -> Option<Value> + Send + Sync + 'static) -> Scripted {
    let dir = w.d.cfg.config_dir.clone();
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    trustreview::script(
        &dir,
        Some(Box::new(move |_| f(n.fetch_add(1, Ordering::SeqCst)))),
    );
    Scripted { dir, asked }
}

impl Scripted {
    fn count(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn say(verdict: &str) -> Option<Value> {
    Some(json!({
        "verdict": verdict,
        "summary": "it edits the verdict file",
        "concerns": if verdict == "approve" { json!([]) } else { json!(["it loosens the verdict"]) },
        "recommendation": if verdict == "approve" { "approve" } else { "reject it" },
    }))
}

fn world(extra: &'static str) -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &move |_| format!("[self]\nholds = \"owner\"\n{extra}"),
        &[
            (GATE, "// the verdict\n"),
            ("crates/daemon/src/selfguard.rs", "// guard\n"),
        ],
    )
}

fn hold(w: &W, t: TaskId) -> Option<mason_store::HoldRow> {
    w.d.store.hold(t.0).unwrap()
}

fn card(w: &W, t: TaskId) -> Option<String> {
    let key = format!("self-hold:{}", t.0);
    w.d.landing()
        .attention()
        .into_iter()
        .find(|a| a.0.ends_with(&format!(":{key}")))
        .map(|a| a.2)
}

/// The owner is asked: an unapproved hold and the card.
fn asked_owner(w: &W, t: TaskId) -> String {
    wait_for("the owner card", 60, || card(w, t).is_some());
    assert!(hold(w, t).unwrap().approved_by.is_none());
    assert!(!w.landed(t));
    card(w, t).unwrap()
}

// ---- (a) -------------------------------------------------------------------------------

#[test]
fn an_approved_protected_change_goes_through_with_no_owner_hold() {
    let w = world("");
    let s = scripted(&w, |_| say("approve"));
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("it to land", 120, || w.landed(t));
    let h = hold(&w, t).unwrap();
    assert!(
        h.approved_by
            .as_deref()
            .is_some_and(|b| b.starts_with("reviewer:")),
        "{:?}",
        h.approved_by
    );
    assert_eq!(h.approved_by.as_deref(), Some("reviewer:opus"));
    assert!(
        h.reasons.contains("it edits the verdict file"),
        "{}",
        h.reasons
    );
    assert!(card(&w, t).is_none(), "the owner was asked");
    assert_eq!(s.count(), 1);
}

// ---- (b) -------------------------------------------------------------------------------

#[test]
fn an_objection_raises_the_owner_card_with_the_reviewers_words() {
    let w = world("");
    let _s = scripted(&w, |_| say("object"));
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let text = asked_owner(&w, t);
    for want in [
        "objects",
        "it edits the verdict file",
        "it loosens the verdict",
        "reject it",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
}

// ---- (c) -------------------------------------------------------------------------------

#[test]
fn unsure_asks_the_owner() {
    let w = world("");
    let _s = scripted(&w, |_| say("unsure"));
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let text = asked_owner(&w, t);
    assert!(
        text.contains("is unsure") && text.contains("reject it"),
        "{text}"
    );
}

#[test]
fn a_reviewer_that_fails_asks_the_owner_and_says_so() {
    let w = world("");
    let _s = scripted(&w, |_| None);
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let text = asked_owner(&w, t);
    assert!(text.contains("the reviewer could not run"), "{text}");
}

// ---- (d) -------------------------------------------------------------------------------

#[test]
fn a_weakening_finding_the_reviewer_approves_is_waived() {
    let w = world("");
    let _s = scripted(&w, |_| say("approve"));
    // Landing deletes the task's branch, so the scan below reads the commit the gate judged
    // (the hold's head) against the base as it was before the task.
    let p =
        w.d.project(w.d.project_id_by_name("scratch").unwrap())
            .unwrap();
    let base0 = mason_landing::git::rev_parse(&p.path, &p.base).unwrap();
    let t = w.task(
        "edit a verdict",
        &[(GATE, "// a change\n"), ("crates/x/tests/t.rs", WEAK)],
    );
    wait_for("it to land", 120, || w.landed(t));
    let h = hold(&w, t).unwrap();
    assert!(h
        .approved_by
        .as_deref()
        .is_some_and(|b| b.starts_with("reviewer:")));
    let (found, _) =
        mason_daemon::selfguard::submission_scan(&p.path, &base0, &base0, &h.head).unwrap();
    assert!(!found.is_empty());
    assert!(mason_daemon::selfguard::waiver_covers_findings(
        &w.d, t, &found
    ));
    // A later commit with no new finding: the same findings, moved, stay covered.
    let moved: Vec<_> = found
        .iter()
        .cloned()
        .map(|mut f| {
            f.line = f.line.map(|l| l + 40);
            f
        })
        .collect();
    assert!(mason_daemon::selfguard::waiver_covers_findings(
        &w.d, t, &moved
    ));
    let mut more = found.clone();
    let mut extra = found[0].clone();
    extra.file = "crates/x/tests/other.rs".into();
    more.push(extra);
    assert!(!mason_daemon::selfguard::waiver_covers_findings(
        &w.d, t, &more
    ));
}

// ---- (f) -------------------------------------------------------------------------------

#[test]
fn a_change_to_the_reviewers_own_files_always_asks_the_owner() {
    let w = world("");
    let s = scripted(&w, |_| say("approve"));
    let t = w.task(
        "edit the guard",
        &[("crates/daemon/src/selfguard.rs", "// weaker guard\n")],
    );
    let text = asked_owner(&w, t);
    assert!(
        text.contains("only you decide") && text.contains("selfguard.rs"),
        "{text}"
    );
    assert_eq!(s.count(), 1, "the reviewer still gave its opinion");
}

// ---- (g) -------------------------------------------------------------------------------

#[test]
fn review_owner_keeps_the_owner_first() {
    let w = world("review = \"owner\"\n");
    let s = scripted(&w, |_| say("approve"));
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let text = asked_owner(&w, t);
    assert!(!text.contains("reviewer"), "{text}");
    assert_eq!(s.count(), 0, "no reviewer was asked");
}

// ---- (h) -------------------------------------------------------------------------------

#[test]
fn the_strong_tier_is_opus_on_claude_and_high_effort_on_codex() {
    use mason_definition::tiers::{Level, Mapping, Tier};
    let (c, x) = (Mapping::builtin("claude"), Mapping::builtin("codex"));
    for l in Level::ALL {
        assert_eq!(c.entry(Tier::Strong, l).model.as_deref(), Some("opus"));
        let e = x.entry(Tier::Strong, l);
        assert_eq!((e.model, e.effort.as_deref()), (None, Some("high")));
    }
}

// ---- (e) -------------------------------------------------------------------------------

struct Fx {
    w: W,
    dir: tempfile::TempDir,
}

/// A test that fails before it writes `go` must not leave the test step waiting for it: the
/// world would wait for that step as it stops.
impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::write(self.file("go"), "");
    }
}

impl Fx {
    fn file(&self, n: &str) -> PathBuf {
        self.dir.path().join(n)
    }
}

fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().display().to_string();
    let cmd = format!("touch {p}/started; while [ ! -f {p}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done", owner = std::process::id());
    let w = world_full(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\n".to_string(),
        &[(GATE, "// the verdict\n"), ("docs/notes.md", "notes\n")],
        &cmd,
        true,
    );
    Fx { w, dir }
}

#[test]
fn a_rebase_with_the_same_protected_hash_is_not_reviewed_again() {
    let fx = fixture();
    let w = &fx.w;
    let s = scripted(w, |_| say("approve"));
    let t = task_at_test(w, &[(GATE, "// a change\n")]);
    wait_for("the tests to start", 120, || fx.file("started").exists());
    assert_eq!(s.count(), 1);
    assert!(hold(w, t)
        .unwrap()
        .approved_by
        .as_deref()
        .is_some_and(|b| b.starts_with("reviewer:")));
    // A commit on a file that is not protected: the same `p:` hash.
    let br = format!("mason/scratch/t{}", t.0);
    move_branch(w, t, &br, &|d| write(d, &[("docs/notes.md", "other\n")]));
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(s.count(), 1, "no second review");
}

#[test]
fn a_new_protected_hunk_voids_the_approval_and_reviews_again() {
    let fx = fixture();
    let w = &fx.w;
    let s = scripted(w, |_| say("approve"));
    let t = task_at_test(w, &[(GATE, "// a change\n")]);
    wait_for("the tests to start", 120, || fx.file("started").exists());
    assert_eq!(s.count(), 1);
    let br = format!("mason/scratch/t{}", t.0);
    move_branch(w, t, &br, &|d| {
        write(d, &[(GATE, "// a different change\n")])
    });
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(s.count(), 2, "one review for each hunk");
}

fn commit_all(dir: &Path, msg: &str) {
    sh(dir, &["add", "-A"]);
    sh(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            msg,
        ],
    );
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (p, body) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }
}

/// A task that starts at its test step with a branch carrying `files`.
fn task_at_test(w: &W, files: &[(&str, &str)]) -> TaskId {
    let t = file_task_as(&w.d, "edit a verdict", "x", true, TrustSource::Owner, false);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let br = format!("mason/scratch/t{}", t.0);
    let tmp = w.s.root.path().join(format!("mk{}", t.0));
    retry_git(&w.s.repo, &["fetch", "-q", "origin"]);
    add_worktree(&w.s.repo, &br, &tmp);
    write(&tmp, files);
    commit_all(&tmp, "the change");
    retry_git(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    let def = w.d.current_def(pid);
    w.d.emit(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "test".into(),
            state: State::Testing,
            route: Route::Flag,
        }),
    })
    .unwrap();
    t
}

/// Move the task's branch with `edit` applied on top of `onto` (a ref), without checking it out.
fn move_branch(w: &W, t: TaskId, onto: &str, edit: &dyn Fn(&Path)) {
    let br = format!("mason/scratch/t{}", t.0);
    let tmp = w.s.root.path().join(format!("mv{}", t.0));
    retry_git(
        &w.s.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tmp.to_str().unwrap(),
            onto,
        ],
    );
    edit(&tmp);
    if tmp.join(".git").exists() {
        sh(&tmp, &["add", "-A"]);
        let dirty = !sh(&tmp, &["status", "--porcelain"]).trim().is_empty();
        if dirty {
            commit_all(&tmp, "another commit");
        }
    }
    let sha = sh(&tmp, &["rev-parse", "HEAD"]);
    retry_git(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    retry_git(
        &w.s.repo,
        &["update-ref", &format!("refs/heads/{br}"), sha.trim()],
    );
}

// ---- a diff too big for the prompt (#3983) ----------------------------------------------

const BIG: &str = "a_big.txt";
const TESTS: &str = "crates/x/tests/t.rs";

/// More than the prompt carries.
fn filler() -> String {
    "// filler line of a big change\n".repeat(5_000)
}

fn big_world() -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\n".to_string(),
        &[
            (GATE, "// the verdict\n"),
            (TESTS, "#[test]\nfn t() {\n    assert_eq!(a, 1);\n}\n"),
        ],
    )
}

/// A reviewer that approves, after the `git_read` commands `reads` gives for the prompt.
/// The prompts it saw are kept.
fn approving(
    w: &W,
    reads: impl Fn(&str) -> Vec<String> + Send + Sync + 'static,
) -> (Scripted, Arc<std::sync::Mutex<Vec<String>>>) {
    let dir = w.d.cfg.config_dir.clone();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let asked = Arc::new(AtomicUsize::new(0));
    let (s2, n) = (seen.clone(), asked.clone());
    trustreview::script(
        &dir,
        Some(Box::new(move |prompt| {
            n.fetch_add(1, Ordering::SeqCst);
            s2.lock().unwrap().push(prompt.to_string());
            let mut v = say("approve")?;
            v["git_read"] = json!(reads(prompt));
            Some(v)
        })),
    );
    (Scripted { dir, asked }, seen)
}

#[test]
fn a_cut_diff_names_the_cut_files_and_puts_findings_first() {
    let w = big_world();
    let (_s, seen) = approving(&w, |_| vec![]);
    let big = filler();
    let t = w.task(
        "a big change",
        &[
            (BIG, &big),
            (GATE, "// a change\n"),
            (TESTS, "#[test]\nfn t() {\n    assert!(true);\n}\n"),
        ],
    );
    // The only file cut has no finding: the approval stands.
    wait_for("it to land", 120, || w.landed(t));
    let prompt = seen.lock().unwrap()[0].clone();
    let at = |p: &str| {
        prompt
            .find(&format!("diff --git a/{p} b/{p}"))
            .unwrap_or_else(|| panic!("{p} is not in the prompt"))
    };
    assert!(at(TESTS) < at(GATE), "the finding comes first");
    assert!(at(GATE) < at(BIG), "then the protected file, then the rest");
    let cut = &prompt[prompt.find("THE DIFF WAS CUT").expect("no cut note")..];
    assert!(cut.contains(&format!("- {BIG}\n")), "{cut}");
    assert!(!cut.contains(&format!("- {TESTS}")), "{cut}");
    assert!(!cut.contains(&format!("- {GATE}")), "{cut}");
    assert!(cut.contains("The commit range is `"), "{cut}");
}

#[test]
fn an_approval_that_never_read_a_cut_finding_is_unsure() {
    let w = big_world();
    let weak = format!("#[test]\nfn t() {{\n    assert!(true);\n}}\n{}", filler());
    let (s, _) = approving(&w, |_| vec![]);
    let t = w.task("weaken without a look", &[(TESTS, &weak)]);
    let text = asked_owner(&w, t);
    assert!(
        text.contains("is unsure") && text.contains("without reading") && text.contains(TESTS),
        "{text}"
    );
    drop(s);
    // The same approval after reading the range the prompt names is taken.
    let (_s, _) = approving(&w, |prompt| {
        let range = prompt
            .split_once("The commit range is `")
            .and_then(|(_, r)| r.split_once('`'))
            .map_or("", |(r, _)| r);
        vec![format!("diff {range} -- {TESTS}")]
    });
    let t = w.task("weaken after a look", &[(TESTS, &weak)]);
    wait_for("it to land", 120, || w.landed(t));
}

// ---- task 4593 -------------------------------------------------------------------------

#[test]
fn a_review_on_another_providers_account_gets_that_providers_model() {
    const PROVIDERS: &str = "[provider.side]\nadapter = \"claude\"\nbilling = \"subscription\"\n\
         priority = 1\n[provider.cx]\nadapter = \"codex\"\nbilling = \"subscription\"\n\
         priority = 2\n";
    const CODEX: &str = "[strong]\nlow = { model = \"gpt-judge\" }\n\
         medium = { model = \"gpt-judge\" }\nhigh = { model = \"gpt-judge\" }\n";
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|s| {
            std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
            std::fs::create_dir_all(s.config_dir.join("providers")).unwrap();
            std::fs::write(s.config_dir.join("providers/codex.toml"), CODEX).unwrap();
            format!(
                "codex_bin = \"{}\"\nagents = [\"claude\", \"codex\"]\nagents_ack = [\"codex-without-guard-hook\"]\n[self]\nholds = \"owner\"\n",
                bin("mason-adapters", "fake-codex").display()
            )
        },
        &[(GATE, "// the verdict\n")],
    );
    mason_daemon::holds::hold(&w.d, "side", "test", None, "at its limit").unwrap();
    let _s = scripted(&w, |_| say("approve"));
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("it to land", 120, || w.landed(t));
    let h = hold(&w, t).unwrap();
    assert_eq!(h.approved_by.as_deref(), Some("reviewer:gpt-judge"));
}
