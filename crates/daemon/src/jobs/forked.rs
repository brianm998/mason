// SPDX-License-Identifier: GPL-3.0-or-later

//! Two develop sessions for one round (task 1392, decision 1410). Attempt A runs in the task's
//! worktree and is told to make the smallest fix; attempt B runs in `<worktree>-alt`, started
//! from the base, and is told to rethink the approach. Each is tested as a `run_check` would
//! test it; the first green one becomes the task's branch and the other is removed. The step's
//! result is then concluded as a single session's would be, and the test step judges it.

use super::*;
use crate::attempts::{self, Candidate, Report};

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

/// Make the second attempt's worktree. `None`, and a single session runs, when it cannot be.
pub(super) fn open(c: &Ctx) -> Option<Ctx> {
    let mut name = c.wt.file_name()?.to_os_string();
    name.push("-alt");
    let wt = c.wt.with_file_name(name);
    let branch = format!("{}-alt", c.branch);
    let dir = alt_dir(c);
    // A worktree of this run (a daemon restarted during the round) is kept; any other under
    // this name is left over from a round that never finished.
    let marker = dir.join("worktree");
    let fresh = !marker.exists();
    if fresh {
        remove(c, &wt, &branch);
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
        remove(c, &wt, &branch);
        return None;
    }
    Some(Ctx {
        d: c.d.clone(),
        task: c.task,
        run: c.run,
        state: c.state,
        attempt: c.attempt,
        project: c.project.clone(),
        live_noted: Default::default(),
        project_id: c.project_id,
        title: c.title.clone(),
        body: c.body.clone(),
        trust: c.trust,
        wt,
        branch,
        def: c.def.clone(),
        step: c.step.clone(),
        res: c.res.clone(),
        lease: Default::default(),
        agent_wait: Default::default(),
        cause: Default::default(),
        alt: true,
        spent: Default::default(),
    })
}

/// Remove the second attempt's worktree and branch.
fn remove(c: &Ctx, wt: &Path, branch: &str) {
    let lock = c.d.repo_lock(c.project_id);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if wt.exists() {
        git::remove_worktree(&c.project.path, wt);
    }
    if git::branch_exists(&c.project.path, branch) {
        if let Err(e) = git::run(&c.project.path, &["branch", "-q", "-D", branch]) {
            tracing::warn!(task = c.task.0, "cannot delete the branch {branch}: {e}");
        }
    }
}

/// The second attempt's session slot. It waits only while attempt A's session is going: a
/// second session is worth starting only beside the first, within the account's limits.
fn alt_lease(c: &Ctx, wanted: &dyn Fn() -> bool) -> bool {
    if !matches!(
        crate::holds::gate(&c.d, &c.project.account, c.task.0),
        crate::holds::Gate::Open
    ) {
        return false;
    }
    let needs = crate::sched::needs_of(&c.step.uses, Some(&c.project.account));
    match acquire_needs_while(c, needs, wanted) {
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

/// Test a submitted attempt the way an unscoped `run_check` does: the same suites or command,
/// the same slots and placement.
fn test(c: &Ctx, dir: &Path, session: Session) -> Attempt {
    c.release_lease();
    if session.timeout.is_some() || !submitted(&session.report) {
        return Attempt {
            session,
            candidate: None,
        };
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

/// Make the second attempt's commits the task's branch, with what its submission wrote.
fn promote(c: &Ctx, alt: &Ctx, dir: &Path) -> Result<(), String> {
    let head = git::rev_parse(&alt.wt, "HEAD").map_err(|e| e.to_string())?;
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
    git::run(&c.wt, &["reset", "-q", "--hard", &head]).map_err(|e| e.to_string())?;
    git::run(&c.wt, &["clean", "-q", "-fd"]).map_err(|e| e.to_string())?;
    Ok(())
}

/// Run both attempts, keep one, and conclude the step with it.
pub(super) fn run(c: &Ctx, alt: Ctx, input: &SessionInput) {
    let dir = c.task_dir();
    let other = alt_dir(c);
    let a_done = AtomicBool::new(false);
    let prompt_a = format!("{}\n\n{NOTE_A}", input.prompt);
    let prompt_b = format!("{}\n\n{}", input.prompt, note_b(c));
    let (a, b) = std::thread::scope(|s| {
        let b = s.spawn(|| {
            if !alt_lease(&alt, &|| !a_done.load(Ordering::SeqCst)) {
                return None;
            }
            let input = SessionInput {
                prompt: &prompt_b,
                // The one-shot note is attempt A's to keep.
                keep_note: &|| {},
                parks: false,
                ..*input
            };
            let done = run_session(&alt, &input, &other).map(|s| test(&alt, &other, s));
            alt.release_lease();
            done
        });
        let input = SessionInput {
            prompt: &prompt_a,
            parks: false,
            ..*input
        };
        let guard = super::SetOnDrop(&a_done);
        let a = run_session(c, &input, &dir);
        drop(guard);
        let a = a.map(|s| test(c, &dir, s));
        (a, b.join().ok().flatten())
    });
    // A daemon that is stopping judges nothing: the step runs again and finds both sessions.
    if c.d.is_shutting_down() {
        return;
    }
    let Some(a) = a.filter(|_| still_open(c)) else {
        remove(c, &alt.wt, &alt.branch);
        return;
    };
    let green = |x: &Attempt| x.candidate.as_ref().is_some_and(|k| k.green);
    let mut all = vec![a];
    all.extend(b);
    let reports: Vec<Report> = all
        .iter()
        .zip([("A", c), ("B", &alt)])
        .map(|(x, (name, ctx))| Report {
            name,
            submitted: submitted(&x.session.report),
            green: green(x),
            tokens: ctx.spent.load(Ordering::SeqCst),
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
    let mut winner = attempts::pick(&only)
        .map(|k| candidates[k].0)
        .or_else(|| candidates.first().map(|(i, _)| *i))
        .unwrap_or(0);
    if winner == 1 {
        if let Err(why) = promote(c, &alt, &dir) {
            // Both worktrees stay for the owner to look at.
            return c.fail(format!(
                "the second attempt was chosen but cannot become the task's branch: {why}"
            ));
        }
    }
    if all.len() < 2 {
        winner = 0;
        tracing::info!(task = c.task.0, "the second develop attempt did not run");
    } else if let Err(e) = attempts::record(&dir, c.run.0, &reports, winner) {
        tracing::warn!(task = c.task.0, "cannot record the attempts: {e}");
    }
    remove(c, &alt.wt, &alt.branch);
    let kept = all.swap_remove(winner);
    for lost in all {
        // What the discarded attempt noticed outside the task is still worth filing.
        if !lost.session.report.proposals.is_empty() {
            crate::proposals::file_from_report(
                &c.d,
                c.task,
                c.project_id,
                &lost.session.report.proposals,
                &dir,
            );
        }
    }
    conclude_session(c, input.kind, kept.session, &dir);
}
