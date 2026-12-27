// SPDX-License-Identifier: GPL-3.0-or-later

//! Two develop sessions for one round (task 1392, decision 1410). Attempt A runs in the task's
//! worktree and is told to make the smallest fix; attempt B runs in `<worktree>-alt`, started
//! from the base, and is told to rethink the approach. Each is tested as a `run_check` would
//! test it; the first green one becomes the task's branch and the other is removed. The step's
//! result is then concluded as a single session's would be, and the test step judges it.
//!
//! A restarted daemon goes on where this one stopped (task 3795): the second worktree's marker
//! says the round began as two, each attempt's verdict is kept once it has one, and the choice
//! is written down before the task's branch changes. A step that is over (cancelled, retried,
//! failed) stops both attempts and removes the second worktree; what a dead daemon left is the
//! worktree sweep's.

use super::*;
use crate::attempts::{self, Candidate, Choice, Did, Verdict};

const NOTE_A: &str = "This round runs two attempts side by side, in separate worktrees, and only \
one is kept: the first whose tests pass. You are attempt A: make the smallest fix for what keeps \
coming back red, and leave the rest of the change as it is.";

fn note_b(c: &Ctx) -> String {
    format!(
        "This round runs two attempts side by side, in separate worktrees, and only one is kept: \
         the first whose tests pass. You are attempt B: rethink the approach. Your worktree is on \
         a branch of its own that starts from `{base}`, without the earlier work. That work is on \
         `{branch}` (`git diff {base}...{branch}`): take what holds up, and do the part that keeps \
         coming back red a different way. Commit on the branch you are on and submit its head.",
        base = c.project.base_ref(),
        branch = c.branch,
    )
}

/// The second attempt's own folder in the task's folder.
pub(super) fn alt_dir(c: &Ctx) -> PathBuf {
    c.task_dir().join(format!("alt-r{}", c.run.0))
}

/// Does this develop round get two attempts?
pub(super) fn wanted(c: &Ctx, dir: &Path) -> bool {
    c.project.agent().develop_attempts
        && !attempts::decided(dir, c.run.0)
        && attempts::trigger(&crate::roundbudget::of_task(dir))
}

fn marker(c: &Ctx) -> PathBuf {
    alt_dir(c).join("worktree")
}

/// Did this run already make its second worktree (before a restart)?
pub(super) fn started(c: &Ctx) -> bool {
    marker(c).exists()
}

/// The second worktree and its branch.
fn places(c: &Ctx) -> Option<(PathBuf, String)> {
    let mut name = c.wt.file_name()?.to_os_string();
    name.push("-alt");
    Some((c.wt.with_file_name(name), format!("{}-alt", c.branch)))
}

/// Was a second attempt kept for the owner within the project's keep period?
fn kept_for_the_owner(c: &Ctx) -> bool {
    let file = c.task_dir().join(attempts::KEPT_FILE);
    let since: Option<u64> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| t.trim().parse().ok());
    let period = c.project.keep.failed_h.saturating_mul(3_600_000);
    let kept = since.is_some_and(|s| now_ms().saturating_sub(s) < period);
    if !kept {
        let _ = std::fs::remove_file(file);
    }
    kept
}

/// What the second attempt runs on: the three `attempt_b_*` settings as they were when its
/// round began.
#[derive(Default)]
struct Own {
    account: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

const OWN_FILE: &str = "own.json";

impl Own {
    /// Read at the round's first start and kept: a restart must find the session it started.
    fn of(c: &Ctx) -> Own {
        let file = alt_dir(c).join(OWN_FILE);
        if let Some(v) = std::fs::read(&file)
            .ok()
            .and_then(|t| serde_json::from_slice::<Value>(&t).ok())
        {
            let s = |k: &str| v[k].as_str().map(String::from);
            return Own {
                account: s("account"),
                model: s("model"),
                effort: s("effort"),
            };
        }
        let agent = c.project.agent();
        Own {
            account: agent.attempt_b_account,
            model: agent.attempt_b_model,
            effort: agent.attempt_b_effort,
        }
    }

    fn keep(&self, c: &Ctx) -> std::io::Result<()> {
        let v = serde_json::json!({
            "account": self.account,
            "model": self.model,
            "effort": self.effort,
        });
        std::fs::write(alt_dir(c).join(OWN_FILE), v.to_string())
    }
}

/// Make the second attempt's worktree. `None`, and a single session runs, when it cannot be.
pub(super) fn open(c: &Ctx) -> Option<Ctx> {
    let (wt, branch) = places(c)?;
    let dir = alt_dir(c);
    // A worktree of this run (a daemon restarted during the round) is kept; any other under
    // this name is left over from a round that never finished.
    let marker = marker(c);
    let fresh = !marker.exists();
    if fresh && kept_for_the_owner(c) {
        tracing::warn!(
            task = c.task.0,
            "one session runs: an earlier second attempt is still kept in {}",
            wt.display()
        );
        return None;
    }
    {
        let lock = c.d.repo_lock(c.project_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let owner = c.task_dir().join(attempts::OWNER_FILE);
        if let Err(e) = std::fs::write(owner, c.run.0.to_string()) {
            tracing::warn!(task = c.task.0, "no second develop attempt: {e}");
            return None;
        }
        if fresh {
            remove_locked(c, &wt, &branch);
        }
    }
    let made = wait_out_environment(c, "preparing the second worktree", || {
        let lock = c.d.repo_lock(c.project_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::ensure_worktree(&c.project.path, &wt, &branch, &c.project.base_ref())
    })
    .and_then(|()| {
        if fresh {
            crate::schedule_place::setup_checkout(&c.d, &c.def, &wt)?;
        }
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&marker, wt.to_string_lossy().as_bytes()))
            .map_err(|e| e.to_string())
    });
    if let Err(why) = made {
        tracing::warn!(
            task = c.task.0,
            "no second develop attempt, one session runs: {why}"
        );
        discard(c);
        return None;
    }
    let own = Own::of(c);
    if let Err(e) = own.keep(c) {
        tracing::warn!(task = c.task.0, "no second develop attempt: {e}");
        discard(c);
        return None;
    }
    let mut project = c.project.clone();
    if let Some(name) = &own.account {
        if !c.d.accounts.iter().any(|a| &a.name == name) {
            tracing::warn!(
                task = c.task.0,
                "no second develop attempt, one session runs: `attempt_b_account` {name:?} is not in providers.toml"
            );
            discard(c);
            return None;
        }
        project.account = name.clone();
    }
    let provider = super::project_provider(&c.d, &project);
    let mut res = c.res.clone();
    if project.account != c.project.account {
        // A named account with no model uses its provider's own tier mapping.
        res.model = None;
        if provider != c.provider() {
            res.effort = None;
        }
    }
    // Named for the second attempt, so it goes in after the drop above.
    let effort = own.effort.filter(|e| {
        let takes = crate::tiermap::effort_levels(provider).contains(e);
        if !takes {
            tracing::warn!(task = c.task.0, "{} does not take the effort {e}", provider.name());
        }
        takes
    });
    let model = own.model.filter(|m| {
        let foreign = mason_adapter_api::foreign_model(provider.name(), m);
        if let Some(whose) = foreign {
            tracing::warn!(
                task = c.task.0,
                "{m} is a {whose} model; the second attempt's {} account used its own",
                provider.name()
            );
        }
        foreign.is_none()
    });
    Some(Ctx {
        d: c.d.clone(),
        task: c.task,
        run: c.run,
        state: c.state,
        attempt: c.attempt,
        project,
        live_noted: Default::default(),
        project_id: c.project_id,
        title: c.title.clone(),
        body: c.body.clone(),
        trust: c.trust,
        wt,
        branch,
        def: c.def.clone(),
        step: c.step.clone(),
        res,
        own_model: model,
        own_effort: effort,
        ran: Default::default(),
        lease: Default::default(),
        agent_wait: Default::default(),
        cause: Default::default(),
        alt: true,
        spent: Default::default(),
        found_again: Default::default(),
    })
}

/// Remove a worktree and branch; the repository lock is held.
fn remove_locked(c: &Ctx, wt: &Path, branch: &str) {
    if wt.exists() {
        git::remove_worktree(&c.project.path, wt);
    }
    if git::branch_exists(&c.project.path, branch) {
        if let Err(e) = git::run(&c.project.path, &["branch", "-q", "-D", branch]) {
            tracing::warn!(task = c.task.0, "cannot delete the branch {branch}: {e}");
        }
    }
}

/// Remove the second attempt's worktree and branch and what would resume it, unless a later
/// run of the task has made them its own.
fn discard(c: &Ctx) {
    let Some((wt, branch)) = places(c) else {
        return;
    };
    let lock = c.d.repo_lock(c.project_id);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let owner = c.task_dir().join(attempts::OWNER_FILE);
    let mine = std::fs::read_to_string(&owner).is_ok_and(|t| t.trim() == c.run.0.to_string());
    if !mine {
        return;
    }
    remove_locked(c, &wt, &branch);
    let other = alt_dir(c);
    let _ = std::fs::remove_file(marker(c));
    let _ = std::fs::remove_file(other.join(format!("accepted-r{}.json", c.run.0)));
    let _ = std::fs::remove_file(other.join(format!("asked-r{}.json", c.run.0)));
    let _ = std::fs::remove_file(other.join(format!("replies-r{}.jsonl", c.run.0)));
    attempts::drop_verdict(&c.task_dir(), c.run.0, "b");
    attempts::drop_ran(&c.task_dir(), c.run.0, "a");
    attempts::drop_ran(&c.task_dir(), c.run.0, "b");
    let _ = std::fs::remove_file(other.join(OWN_FILE));
    let _ = std::fs::remove_file(owner);
}

/// The second attempt's session slot. It waits only while `wanted`: a second session is worth
/// starting only beside the first, within the account's limits.
pub(super) fn alt_lease(c: &Ctx, wanted: &dyn Fn() -> bool) -> bool {
    let gate = crate::holds::gate(&c.d, &c.project.account, c.task.0);
    if gate != crate::holds::Gate::Open {
        // Never another account instead: the comparison would be wrong. A second account's
        // probe is not this attempt's to make; on the first's it is the first's claim.
        let own = c
            .d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&c.task).map(|t| c.d.account_of_task(t)))
            .is_some_and(|first| first != c.project.account);
        if own && gate == crate::holds::Gate::Probe {
            crate::holds::session_ended(&c.d, &c.project.account, c.task.0, true);
        }
        tracing::info!(
            task = c.task.0,
            "the second develop attempt does not start: account {} is held",
            c.project.account
        );
        return false;
    }
    let needs = crate::sched::needs_of(&c.step.uses, Some(&c.project.account));
    match acquire_needs_while(c, needs, wanted) {
        // The slot the first attempt gave back as it ended is granted to a waiting request
        // before the wait looks again: it is not wanted by then.
        Ok(l) if !wanted() => {
            drop(l);
            c.d.admit();
            false
        }
        Ok(l) => {
            *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            true
        }
        Err(_) => false,
    }
}

/// One attempt: its session's end and, for a submitted change, what its tests said.
struct Attempt {
    session: Session,
    candidate: Option<Candidate>,
}

fn submitted(report: &StepReport) -> bool {
    matches!(&report.end, StepEnd::Accepted { tool, .. } if tool == "submit_change")
}

fn show(c: &Ctx, state: &'static str) {
    attempts::live_update(&c.d, c.task.0, c.run.0, |l| {
        l.state = state;
        l.silent_ms = None;
    });
}

/// Test a submitted attempt the way an unscoped `run_check` does: the same suites or command,
/// the same slots and placement.
fn test(c: &Ctx, dir: &Path, session: Session) -> Attempt {
    c.release_lease();
    if session.timeout.is_some() || !submitted(&session.report) || !step_open(c) {
        return Attempt {
            session,
            candidate: None,
        };
    }
    if c.alt {
        show(c, "testing");
    }
    let extra =
        mason_adapter_api::DeadlineExtra::kept_in(dir.join(format!("attempt-credit-r{}", c.run.0)));
    let mut checks = test_checks(c, dir, extra);
    // No agent waits for this check: no base merge under it, no session slot to take back.
    checks.base_fold = None;
    checks.slots.no_agent = true;
    let green = matches!(
        checks.check("tests", &CheckScope::default()),
        CheckRun::Done { passed: true, .. }
    );
    c.release_lease();
    let patch = git::run(
        &c.wt,
        &["diff", &format!("{}...HEAD", c.project.base_ref())],
    )
    .unwrap_or_default();
    Attempt {
        session,
        candidate: Some(Candidate {
            green,
            finished_ms: now_ms(),
            patch,
        }),
    }
}

fn head_of(c: &Ctx) -> String {
    git::rev_parse(&c.wt, "HEAD")
        .map(|h| h.trim().to_string())
        .unwrap_or_default()
}

fn verdict_of(c: &Ctx, a: &Attempt) -> Verdict {
    let submission = match &a.session.report.end {
        StepEnd::Accepted { tool, submission } if a.candidate.is_some() => {
            Some((tool.clone(), submission.clone()))
        }
        _ => None,
    };
    let k = a.candidate.as_ref();
    Verdict {
        submission,
        head: head_of(c),
        green: k.is_some_and(|k| k.green),
        finished_ms: k.map_or(0, |k| k.finished_ms),
        patch: k.map_or_else(String::new, |k| k.patch.clone()),
        tokens: c.spent.load(Ordering::SeqCst),
        ran: c.ran.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        proposals: a.session.report.proposals.clone(),
    }
}

/// The session of a kept verdict, as far as concluding the step needs it.
fn session_of(v: &Verdict) -> Session {
    let end = match &v.submission {
        Some((tool, submission)) => StepEnd::Accepted {
            tool: tool.clone(),
            submission: submission.clone(),
        },
        // Never the kept one: the second attempt that submitted nothing.
        None => StepEnd::Failed(FailReason::NoResult { nudges: 0 }),
    };
    Session {
        report: StepReport::ended(end, v.proposals.clone()),
        timeout: None,
        budget: None,
    }
}

/// An attempt judged before a restart.
fn judged(c: &Ctx, v: Verdict) -> Attempt {
    c.spent.store(v.tokens, Ordering::SeqCst);
    *c.ran.lock().unwrap_or_else(|e| e.into_inner()) = v.ran.clone();
    Attempt {
        session: session_of(&v),
        candidate: v.submission.is_some().then_some(Candidate {
            green: v.green,
            finished_ms: v.finished_ms,
            patch: v.patch,
        }),
    }
}

fn state_after(a: &Attempt) -> &'static str {
    if a.candidate.as_ref().is_some_and(|k| k.green) {
        "green"
    } else {
        "red"
    }
}

/// Run attempt B to its verdict. `None` when it never ran.
fn second(
    c: &Ctx,
    alt: &Ctx,
    input: &SessionInput,
    resumed: bool,
    a_done: &AtomicBool,
) -> Option<Attempt> {
    let dir = c.task_dir();
    let other = alt_dir(c);
    if let Some(v) = attempts::verdict(&dir, c.run.0, "b").filter(|v| v.head == head_of(alt)) {
        let a = judged(alt, v);
        attempts::live_update(&c.d, c.task.0, c.run.0, |l| {
            l.earlier_tokens = alt.spent.load(Ordering::SeqCst)
        });
        show(alt, state_after(&a));
        return Some(a);
    }
    if !alt.found_again.load(Ordering::SeqCst) {
        // After a restart the first attempt takes its slot back before a second is started.
        while resumed
            && !a_done.load(Ordering::SeqCst)
            && step_open(c)
            && c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_none()
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        if resumed && a_done.load(Ordering::SeqCst) {
            return None;
        }
        if !alt_lease(alt, &|| !a_done.load(Ordering::SeqCst)) || !step_open(c) {
            alt.release_lease();
            return None;
        }
    }
    show(alt, "working");
    let done = run_session(alt, input, &other).map(|s| test(alt, &other, s));
    alt.release_lease();
    if let Some(a) = done.as_ref().filter(|_| step_open(c)) {
        attempts::save_verdict(&dir, c.run.0, "b", &verdict_of(alt, a));
        show(alt, state_after(a));
    }
    done
}

/// The entry of the second attempt in the task's view, while the round runs.
struct Shown<'a>(&'a Ctx);

impl<'a> Shown<'a> {
    fn begin(c: &'a Ctx) -> Shown<'a> {
        // Kept, so that how long it has run survives a restart.
        let file = alt_dir(c).join("started-ms");
        let since = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or_else(|| {
                let now = now_ms();
                let _ = std::fs::write(&file, now.to_string());
                now
            });
        let entry = attempts::Live {
            run: c.run.0,
            state: "waiting for a session",
            since_ms: since,
            ..Default::default()
        };
        let mut m =
            c.d.second_attempts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
        m.insert(c.task.0, entry);
        Shown(c)
    }

    fn end(c: &Ctx) {
        let mut m =
            c.d.second_attempts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
        if m.get(&c.task.0).is_some_and(|l| l.run == c.run.0) {
            m.remove(&c.task.0);
        }
    }
}

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        Shown::end(self.0);
    }
}

/// While the attempts run: once the step is over (cancelled, retried, failed), stop their
/// sessions and local checks. Checks elsewhere stop by their own look at the run.
fn stop_when_over(c: &Ctx, done: &AtomicBool) {
    let hosts = format!("t{}r{}", c.task.0, c.run.0);
    let mut n = 0u32;
    while !done.load(Ordering::SeqCst) && !c.d.is_shutting_down() {
        std::thread::sleep(Duration::from_millis(50));
        n += 1;
        if n.is_multiple_of(5) && !step_open(c) && !c.d.is_shutting_down() {
            c.d.stop_hosts(&hosts);
        }
    }
}

/// Make the second attempt's commits the task's branch, with what its submission wrote.
fn promote(c: &Ctx, head: &str, dir: &Path) -> Result<(), String> {
    if head.is_empty() {
        return Err("its head could not be read".into());
    }
    // First the accepted submission: a daemon that dies from here on, and runs this step
    // again, finds the submission that goes with the branch.
    let from = alt_dir(c);
    for name in [
        format!("accepted-r{}.json", c.run.0),
        format!("weakening-note-r{}.txt", c.run.0),
        format!("source-free-note-r{}.txt", c.run.0),
    ] {
        let (src, dst) = (from.join(&name), dir.join(&name));
        if src.exists() {
            std::fs::copy(&src, &dst).map_err(|e| format!("{name}: {e}"))?;
        } else {
            let _ = std::fs::remove_file(dst);
        }
    }
    let lock = c.d.repo_lock(c.project_id);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    git::run(&c.wt, &["reset", "-q", "--hard", head]).map_err(|e| e.to_string())?;
    git::run(&c.wt, &["clean", "-q", "-fd"]).map_err(|e| e.to_string())?;
    Ok(())
}

/// Carry out a written choice and conclude the step with it. Safe to repeat.
/// `session` is the kept attempt's when this process ran it.
pub(super) fn finish(c: &Ctx, kind: StepKind, mut choice: Choice, session: Option<Session>) {
    let dir = c.task_dir();
    if !step_open(c) {
        if !c.d.is_shutting_down() {
            discard(c);
        }
        return;
    }
    if choice.winner == 1 && !choice.promoted {
        if let Err(why) = promote(c, &choice.kept.head, &dir) {
            // Both worktrees stay for the owner to look at.
            let kept = dir.join(attempts::KEPT_FILE);
            let _ = std::fs::write(kept, now_ms().to_string());
            return c.fail(format!(
                "the second attempt was chosen but cannot become the task's branch: {why}"
            ));
        }
        c.d.crash.point("attempt_promoted");
        choice.promoted = true;
        attempts::save_choice(&dir, c.run.0, &choice);
    }
    if let Err(e) = attempts::record(&dir, c.run.0, &choice.reports(), choice.winner) {
        tracing::warn!(task = c.task.0, "cannot record the attempts: {e}");
    }
    discard(c);
    file_lost(c, &choice.lost_proposals, &dir);
    let session = session.unwrap_or_else(|| session_of(&choice.kept));
    conclude_session(c, kind, session, &dir);
}

/// What the discarded attempt noticed outside the task is still worth filing.
fn file_lost(c: &Ctx, proposals: &[serde_json::Value], dir: &Path) {
    if !proposals.is_empty() {
        crate::proposals::file_from_report(&c.d, c.task, c.project_id, proposals, dir);
    }
}

/// Run both attempts, keep one, and conclude the step with it. `resumed`: the round began
/// before a restart.
/// `prompt_b` is the step's prompt as attempt B's provider reads it.
pub(super) fn run(c: &Ctx, alt: Ctx, input: &SessionInput, prompt_b: &str, resumed: bool) {
    let dir = c.task_dir();
    if resumed {
        let session = mason_adapters::hosted::adoptable_invocation(
            &c.d.cfg.hosts_dir(),
            &session_key(&alt),
        );
        alt.found_again.store(session.is_some(), Ordering::SeqCst);
    }
    let _shown = Shown::begin(c);
    let restored = attempts::verdict(&dir, c.run.0, "a").map(|v| judged(c, v));
    // With A already judged, B is only picked up again, never started.
    let resumed = resumed || restored.is_some();
    let a_done = AtomicBool::new(restored.is_some());
    let over = AtomicBool::new(false);
    let prompt_a = format!("{}\n\n{NOTE_A}", input.prompt);
    let prompt_b = format!("{prompt_b}\n\n{}", note_b(c));
    let (a, b) = std::thread::scope(|s| {
        s.spawn(|| stop_when_over(c, &over));
        let _over = super::SetOnDrop(&over);
        let b = s.spawn(|| {
            let input = SessionInput {
                prompt: &prompt_b,
                // The one-shot note is attempt A's to keep.
                keep_note: &|| {},
                parks: false,
                ..*input
            };
            second(c, &alt, &input, resumed, &a_done)
        });
        let input = SessionInput {
            prompt: &prompt_a,
            parks: false,
            ..*input
        };
        let guard = super::SetOnDrop(&a_done);
        let a = match restored {
            Some(a) => Some(a),
            None => {
                let ran = run_session(c, &input, &dir);
                drop(guard);
                let a = ran.map(|s| test(c, &dir, s));
                if let Some(a) = a
                    .as_ref()
                    .filter(|a| a.candidate.is_some() && step_open(c))
                {
                    attempts::save_verdict(&dir, c.run.0, "a", &verdict_of(c, a));
                }
                a
            }
        };
        (a, b.join().ok().flatten())
    });
    // A daemon that is stopping judges nothing: the step runs again and finds both sessions.
    if c.d.is_shutting_down() {
        return;
    }
    let Some(a) = a.filter(|_| step_open(c)) else {
        discard(c);
        return;
    };
    let mut all = vec![a];
    all.extend(b);
    let did: Vec<Did> = all
        .iter()
        .zip([c, &alt])
        .map(|(x, ctx)| Did {
            submitted: submitted(&x.session.report),
            green: x.candidate.as_ref().is_some_and(|k| k.green),
            tokens: ctx.spent.load(Ordering::SeqCst),
            ran: ctx.ran.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        })
        .collect();
    // The first green attempt; with none, A's submission if it has one, else B's, else
    // however A ended. The test step judges whatever is submitted.
    let candidates: Vec<(usize, Candidate)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, x)| Some((i, x.candidate.clone()?)))
        .collect();
    let only: Vec<Candidate> = candidates.iter().map(|(_, k)| k.clone()).collect();
    let winner = attempts::pick(&only)
        .map(|k| candidates[k].0)
        .or_else(|| candidates.first().map(|(i, _)| *i))
        .unwrap_or(0);
    let two = all.len() == 2;
    if !two {
        tracing::info!(task = c.task.0, "the second develop attempt did not run");
    }
    let kept = all.swap_remove(winner);
    let lost: Vec<serde_json::Value> = all
        .into_iter()
        .flat_map(|x| x.session.report.proposals)
        .collect();
    if two && kept.candidate.is_some() {
        let ctx = if winner == 1 { &alt } else { c };
        let choice = Choice {
            winner,
            promoted: false,
            kept: verdict_of(ctx, &kept),
            attempts: did,
            lost_proposals: lost,
        };
        attempts::save_choice(&dir, c.run.0, &choice);
        return finish(c, input.kind, choice, Some(kept.session));
    }
    if two {
        // Neither submitted: nothing changes a branch, and A's end is the step's.
        let none = Choice {
            winner,
            promoted: false,
            kept: verdict_of(c, &kept),
            attempts: did,
            lost_proposals: vec![],
        };
        if let Err(e) = attempts::record(&dir, c.run.0, &none.reports(), winner) {
            tracing::warn!(task = c.task.0, "cannot record the attempts: {e}");
        }
    }
    discard(c);
    file_lost(c, &lost, &dir);
    conclude_session(c, input.kind, kept.session, &dir);
}
