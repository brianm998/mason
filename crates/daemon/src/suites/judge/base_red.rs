// SPDX-License-Identifier: GPL-3.0-or-later

//! A red the base has too (s246, decision 0241).
//!
//! When a suite is red at the test step in a way that names no failing test (its build failed,
//! its run proved nothing, or it was red with no test names), the same suite is looked at at the
//! merge base, once per (base commit, suite). If the base is red the same way, the change is not
//! to blame: the task is not sent back and no round is spent. It waits in its test step with the
//! wait class `base-red`, one urgent task is filed for the base, and when the base branch moves
//! and the suite is green there the new base is folded in and the step runs again. The wait also
//! ends when the project's current definition no longer lists the suite for the step, and a task
//! whose own definition drops the suite does not wait at all: the suite is excused (s4866).
//!
//! The wait is recorded in the `base_red` table, so a restarted daemon finds it again without
//! running the suite a second time.

use super::*;
use crate::basecheck::{run_key, short, BASE_RUNS};
use mason_store::{BaseProfile, BaseRedWait};
use mason_testing::basered::{same_red, BaseSide};
use std::collections::BTreeMap;

/// How long a base run that the suite's extension parser could not read is not made again: it
/// costs a whole suite and says nothing until something changes. A new extension is tried at once.
const UNREAD_PAUSE: Duration = Duration::from_secs(3600);

/// Those runs (project, base, suite and the extension's copy), and when each was made.
static UNREAD: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

/// Where the approved copy of the extension parser `name` is, when it can be used: it is
/// approved as it stands and it starts.
fn parser_copy(who: &Who, name: &str) -> Result<PathBuf, String> {
    let p = who.project_cfg().ok_or("no project")?;
    let what = format!("parser:{name}");
    crate::plugins::with_provider(&p, &what, |_| Ok(()))?;
    Ok(crate::plugins::approved_provider(&p, &what)?.0.dir)
}

/// How a suite stands against its base.
pub(in crate::suites) enum Gate {
    /// The base is not red the same way: the task's red stands.
    NotBase,
    /// The base is green again, or the suite's parser now waits for the owner's approval: the
    /// step runs again.
    Cleared,
    /// The task went away while it waited.
    Gone,
    /// The owner skipped the suite while it waited.
    Skipped,
    /// The base is red the same way and the task's own definition takes the suite out of the
    /// step: the step goes on. The line says so.
    Excused(String),
    /// The project's current definition no longer lists the suite for the step: run the step
    /// again under it.
    Dropped(Arc<Definition>),
}

/// Whether `def` has this step and no longer lists `suite` in it.
pub(super) fn drops(def: &Definition, step: &str, suite: &str) -> bool {
    def.step(step)
        .is_some_and(|s| !s.suites.iter().any(|n| n == suite))
}

/// Whether this task is the one filed to fix this red: it cannot wait for itself.
fn is_own_fix(c: &Ctx, suite: &str, error: &str) -> bool {
    crate::incident::open_of(&c.d, &c.project.id)
        .iter()
        .any(|i| i.fix == Some(c.task.0) && i.suite == suite)
        || matches!(
            existing_filing(c, suite, error),
            Some(crate::basecheck::Fix::Task(n)) if n == c.task.0
        )
}

/// Whether the definition on the task's branch is valid and drops `suite` from the step.
fn task_drops(c: &Ctx, suite: &str) -> bool {
    let what = ".mason/mason.toml on the task's branch";
    git::run(&c.wt, &["show", "HEAD:.mason/mason.toml"])
        .ok()
        .and_then(|text| crate::defs::check_text(&text, &c.d.caps_for(&c.project), what).ok())
        .is_some_and(|def| drops(&def, &c.step.name, suite))
}

fn side(p: &BaseProfile) -> BaseSide {
    BaseSide {
        build_error: p.build_error.clone(),
        vacuous: p.vacuous,
        red: p.red,
        failing: p.failing.clone(),
        first_error: p.first_error.clone(),
    }
}

/// What the build or the run says, without the header the step wrapped around it.
pub(in crate::suites) fn output_of(feedback: &str) -> &str {
    feedback
        .split_once("Last output:\n")
        .map_or(feedback, |(_, o)| o)
}

/// The file beside a base worktree that names the run host using it.
fn host_marker(wt: &Path) -> PathBuf {
    let mut p = wt.as_os_str().to_owned();
    p.push(".host");
    PathBuf::from(p)
}

/// The id of the step host that still runs in the base worktree `wt`, if one does: the marker names
/// it, its directory under `hosts_dir` holds a `host.kv`, and the checkout is there (#1962).
pub(in crate::suites) fn live_base_host(hosts_dir: &Path, wt: &Path) -> Option<String> {
    if !wt.is_dir() {
        return None;
    }
    let id = std::fs::read_to_string(host_marker(wt)).ok()?;
    let id = id.trim();
    (!id.is_empty() && hosts_dir.join(id).join("host.kv").exists()).then(|| id.to_string())
}

/// The extension the suite's parser comes from, when it is on the project's base and not
/// approved as it stands: its name and hash.
pub(in crate::suites) fn unapproved_parser(c: &Ctx, suite: &Suite) -> Option<(String, String)> {
    let name = suite.plugin_parser.as_deref()?;
    crate::plugins::unapproved_provider(&c.d, &c.project, &format!("parser:{name}"))
}

/// What a wait for a parser's approval came to.
pub(in crate::suites) enum ParserWait {
    /// The task went away while it waited.
    Gone,
    /// The wait is over (approved, skipped, or the parser changed): the step starts over.
    Restart,
    /// The project's current definition no longer lists the suite: run the step under it.
    Dropped(Arc<Definition>),
}

/// A suite whose parser the owner has not approved would be red for that alone, which no agent
/// can fix: the step waits as a plugin step does. `None` when there is nothing to wait for.
pub(in crate::suites) fn wait_for_parser(c: &Ctx, suite: &Suite) -> Option<ParserWait> {
    let want = unapproved_parser(c, suite)?;
    let mut looked = Instant::now();
    let mut dropped = None;
    let waited = crate::plugins::wait_for_approval(c, &want.0, &want.1, &mut || {
        if super::skip_for(&c.d, c.task, &suite.name, &c.step.name).is_some() {
            return true;
        }
        if looked.elapsed() < c.d.cfg.base_red_poll {
            return false;
        }
        looked = Instant::now();
        let _ = c.d.fetch_remote(c.project_id);
        let cur = c.d.current_def(c.project_id);
        if cur.hash != c.def.hash && drops(&cur, &c.step.name, &suite.name) {
            dropped = Some(cur);
            return true;
        }
        unapproved_parser(c, suite).as_ref() != Some(&want)
    });
    Some(match waited {
        crate::plugins::Waited::Gone => ParserWait::Gone,
        _ => dropped.map_or(ParserWait::Restart, ParserWait::Dropped),
    })
}

/// The suite at `base`: from the cache, or by building and running it in a throwaway worktree.
/// `None` when it could not be told (no device, the run was stopped).
///
/// With `no_result` the suite is run afresh, not read from the cache, and the slot is given why
/// its run could give no result (a memory stop, a command that could not run; decision 4648).
#[allow(clippy::too_many_arguments)]
pub(super) fn profile(
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suite: &Suite,
    needs: &Needs,
    base: &str,
    mut no_result: Option<&mut Option<String>>,
) -> Option<BaseProfile> {
    let d = &who.d;
    let fresh = no_result.is_some();
    let cached = || {
        (!fresh)
            .then(|| d.store.baseline_profile(base, &suite.name).ok().flatten())
            .flatten()
    };
    if let Some(p) = cached() {
        return Some(p);
    }
    let one_run = BASE_RUNS.lock_for(&run_key(&c.project.id, base, &suite.name));
    // The task left testing while it waited: there is no run to make for it.
    let _one = one_run.take(c, &format!("`{}` at {}", suite.name, short(base)))?;
    if let Some(p) = cached() {
        return Some(p);
    }
    // An extension parser that cannot be used says nothing about the base: the suite is not run
    // and nothing is stored, so a later approval is seen. A fresh look runs all the same, as it
    // asks only whether the run gives a result.
    let mut unread_key = None;
    if let (false, Some(name)) = (fresh, suite.plugin_parser.as_deref()) {
        let copy = parser_copy(who, name)
            .inspect_err(|e| tracing::debug!("no base profile of {}: {e}", suite.name))
            .ok()?;
        let key = format!(
            "{}\n{}",
            run_key(&c.project.id, base, &suite.name),
            copy.display()
        );
        let made = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
        if made.get(&key).is_some_and(|at| at.elapsed() < UNREAD_PAUSE) {
            return None;
        }
        unread_key = Some(key);
    }
    let unread = std::rc::Rc::new(std::cell::Cell::new(false));
    let dev = lease_dev(who, &c.def, suite).ok()?;
    let wt = who.log_dir.join(format!(
        "base-{}{}",
        suite.name,
        if fresh { "-hold" } else { "" }
    ));
    // A run of this base that a live step host still holds (a restarted daemon resuming the step,
    // or a second caller) owns the directory: it is neither removed nor set up again, and the run
    // below attaches to that host's result (#1962).
    let live = live_base_host(&d.cfg.hosts_dir(), &wt);
    // A fresh look never attaches to the host of an earlier one.
    let again = if fresh {
        format!("-h{}", now_ms())
    } else {
        String::new()
    };
    let run_id = live
        .clone()
        .unwrap_or_else(|| format!("{}-bp{}-{}{again}", who.id_prefix, short(base), suite.name));
    if live.is_none() {
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&c.project.path, &wt);
            git::run(
                &c.project.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
            )
            .ok()?;
        }
        // A base that could not be set up says nothing about the base: not cached.
        if let Err(e) = crate::jobs::setup_own_checkout(&c.def, &wt) {
            tracing::warn!("base profile of {} at {base}: {e}", suite.name);
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&c.project.path, &wt);
            return None;
        }
        let _ = std::fs::write(host_marker(&wt), &run_id);
    }
    let mut who = who.clone();
    // The base holds no workflow edit of the task, so its run is not restricted for one (#3737).
    let at_base = suite.at_base();
    // Placed as the task's own suite is (#1608): on GitHub or a node the build is the first part
    // of the run's command, and no local compile or test slot is taken.
    let off = crate::remote::executor_for(
        &who.d,
        &who.project,
        crate::remote::Kind::Suite,
        who.place(&at_base),
    )
    .is_off_machine();
    let result = (|| {
        // A run on a place the suite forbids says nothing about the base: not stored (#3737).
        if suite.github_only && !off {
            return None;
        }
        if let Some(b) = suite.build.as_ref().filter(|_| !off && live.is_none()) {
            let needs = needs_of(&crate::jobs::build_uses(), None);
            who.env = held_env(c, &needs);
            if !lease(c, needs) {
                return None;
            }
            // Host ids are per command: one for each base, or a second base would get the first's result.
            let mut n = 100 + usize::from_str_radix(&base[..base.len().min(6)], 16).unwrap_or(0);
            if fresh {
                n += now_ms() as usize;
            }
            let ran = run_build(&who, suite, b, n, &wt);
            c.release_lease();
            match ran {
                // No network: the base says nothing either way.
                Built::Gone => return None,
                Built::Network { line, .. } => {
                    if let Some(slot) = no_result.as_deref_mut() {
                        let why = line.strip_prefix(super::INFRA_MARK).unwrap_or(&line);
                        *slot = Some(why.to_string());
                    }
                    return None;
                }
                Built::Red(fb) => {
                    return Some(BaseProfile {
                        build_error: Some(basered::first_error(output_of(&fb))),
                        ..Default::default()
                    })
                }
                Built::Ok => {}
            }
        }
        if !off {
            who.env = held_env(c, needs);
            if !lease(c, needs.clone()) {
                return None;
            }
        }
        let out = (|| {
            if let Err(e) = env_up(&who, &c.def, suite, &wt, dev.as_ref()) {
                if let Some(slot) = no_result.as_deref_mut() {
                    *slot = Some(e.to_string());
                }
                return None;
            }
            if let Some(f) = &suite.results_file {
                super::remove_results(&wt, f);
            }
            let ran = run_hosted(
                &who.d,
                &who.project,
                &run_id,
                &crate::jobs::pty_wrap(
                    suite.pty,
                    &lifecycle::with_device(&suite.command, dev_id(dev.as_ref())),
                ),
                &wt,
                suite.timeout.unwrap_or(Duration::from_secs(1800)),
                &who.log_dir,
                who.check(&suite.name),
                who.run(),
                None,
                who.thresholds(),
                who.env.clone(),
                who.place(&at_base),
                &who.cover,
            );
            let ran = match ran {
                Ok(ran) => ran,
                Err(e) => {
                    if let Some(slot) = no_result.as_deref_mut() {
                        *slot = Some(e);
                    }
                    return None;
                }
            };
            if ran.stop != Stop::No {
                return None;
            }
            if suite.github_only && ran.host != crate::placetimes::GITHUB {
                return None;
            }
            // A cut-off run, a missing results file or starved tests are no verdict on the
            // base: never stored, so a load problem is not taken for a red develop.
            if !super::base_run_usable(suite, &ran, &wt) {
                return None;
            }
            let parser = who.plugin_parser(suite).map(|read| {
                let unread = unread.clone();
                Box::new(move |text: &str| read(text).inspect_err(|_| unread.set(true)))
                    as Box<PluginParse>
            });
            let j = judge_ran_with(suite, &ran, &wt, parser.as_deref());
            if !j.results.starved.is_empty() {
                return None;
            }
            let (vacuous, red) = match &j.verdict {
                Verdict::Green => (false, false),
                Verdict::Vacuous { .. } => (true, false),
                Verdict::Red { .. } => (false, true),
            };
            let first_error = if red {
                let e = basered::first_error(&j.output);
                match (&j.verdict, e.is_empty()) {
                    (Verdict::Red { why, .. }, true) => why.clone(),
                    _ => e,
                }
            } else {
                String::new()
            };
            Some(BaseProfile {
                failing: j.results.failed_names(),
                names: j.results.names(),
                executed: j.results.executed(),
                build_error: None,
                vacuous,
                red,
                first_error,
            })
        })();
        env_down(&who, &c.def, suite, &wt, dev.as_ref());
        if !off {
            c.release_lease();
        }
        out
    })();
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
        let _ = std::fs::remove_file(host_marker(&wt));
    }
    let p = result?;
    // A run the extension parser could not read is no verdict on the base: never stored.
    if unread.get() {
        if let Some(key) = unread_key {
            let mut made = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
            made.insert(key, Instant::now());
        }
        return fresh.then_some(p);
    }
    let _ = d
        .store
        .put_baseline_profile(base, &suite.name, &p, now_ms());
    Some(p)
}

/// The open task or tracker issue that already covers this red, if any.
fn existing_filing(c: &Ctx, suite: &str, error: &str) -> Option<crate::basecheck::Fix> {
    use crate::basecheck::Fix;
    if let Ok(w) = c.d.world() {
        let mut open: Vec<&Task> = w
            .tasks
            .values()
            .filter(|t| t.project == c.project_id && !t.state.is_terminal())
            .filter(|t| basered::is_title_for(&t.title, suite, error))
            .collect();
        open.sort_by_key(|t| t.id.0);
        if let Some(t) = open.first() {
            return Some(Fix::Task(t.id.0));
        }
    }
    let norm = basered::normalise(error);
    if norm.is_empty() {
        return None;
    }
    // A fix task already filed by the base check (s177, s281, s282) for a test that names this
    // error covers it too: one red on the base files one task.
    if let Some(f) = crate::basecheck::existing_fix(c, error) {
        return Some(f);
    }
    c.d.store
        .tracker_items(&c.project.id)
        .unwrap_or_default()
        .into_iter()
        .find(|it| it.open && it.title.contains(&format!("`{suite}` is red")))
        .map(|it| Fix::Issue(it.number))
}

/// One urgent task for this red on the base, unless one is already open.
fn file_once(
    c: &Ctx,
    suite: &str,
    base: &str,
    kind: RedKind,
    error: &str,
) -> Option<crate::basecheck::Fix> {
    use crate::basecheck::Fix;
    let sig = crate::redfix::signature(suite, base);
    let existing = existing_filing(c, suite, error);
    if let Some(Fix::Issue(n)) = existing {
        return Some(Fix::Issue(n));
    }
    let mut red = crate::incident::Red::new(c.project_id, suite, base);
    red.error = error;
    red.evidence = format!("Also met by task #{}'s base check.", c.task.0);
    let known = || match existing_filing(c, suite, error) {
        Some(Fix::Task(n)) => Some(n),
        _ => None,
    };
    crate::incident::report(&c.d, &red, known, || {
        let what = match kind {
            RedKind::Build => "its build fails",
            RedKind::Vacuous => "its run proves nothing (too few tests run)",
            RedKind::Nameless => "its run is red and names no failing test",
        };
        let body = format!(
            "Suite `{suite}` is red on `{base}` (the merge base of task #{}): {what}.\n\n\
             First error:\n```\n{error}\n```\n\n\
             Tasks that meet the same red wait in their test step (wait class `base-red`) and are \
             not sent back; they fold in the base and run the step again once the suite is green \
             there.\n\nFiled by the test step's base check.\n\n{}\n",
            c.task.0,
            crate::redfix::mark_line(&sig)
        );
        Some(crate::incident::Filing::urgent(
            basered::title(suite, short(base), error),
            body,
        ))
    })
    .map(Fix::Task)
}

/// The longest the base-red question waits for a session slot.
const SLOT_WAIT: Duration = Duration::from_secs(600);

/// Is the base-red question still wanted after waiting `waited` for a slot, with its step
/// still `open`?
fn slot_wanted(open: bool, waited: Duration) -> bool {
    open && waited < SLOT_WAIT
}

/// Both the base and the task are red but the first lines differ (#2100): ask a light session
/// whether it is one cause. Only an explicit `same` excuses the task; `unsure`, no reply and
/// `different` keep the answer the comparison gave. The question and the reply are kept in the
/// step's log directory.
fn judged_same(
    c: &Ctx,
    who: &Who,
    suite: &Suite,
    first_error: &str,
    task_output: &str,
    base: &BaseSide,
) -> bool {
    use mason_landing::judge;
    if base.green() {
        return false;
    }
    let base_text = format!(
        "{}\nfailing tests: {}{}",
        base.build_error
            .as_deref()
            .map(|e| format!("build error: {e}"))
            .unwrap_or_else(|| if base.vacuous {
                "the run executed too few tests".to_string()
            } else {
                format!("first error: {}", base.first_error)
            }),
        if base.failing.is_empty() {
            "none named".to_string()
        } else {
            base.failing.join(", ")
        },
        "\n(only the base's first error and test names are kept, not its log)"
    );
    let prompt = judge::cause_prompt(
        &suite.name,
        first_error,
        &judge::tail(task_output, 60),
        &base_text,
    );
    let wt = if c.wt.exists() {
        c.wt.clone()
    } else {
        c.project.path.clone()
    };
    let began = Instant::now();
    let reply = crate::blamejudge::ask(
        &who.d,
        c.task,
        &c.project,
        &wt,
        "base-red check",
        &prompt,
        &|| slot_wanted(crate::jobs::still_open(c), began.elapsed()),
        &mut |_, why| {
            if let Some(why) = why {
                tracing::info!(task = c.task.0, %why, "base-red check waits for a model session");
            }
        },
    );
    let cause = reply.as_ref().map_or(judge::Cause::Unsure, judge::cause_of);
    let _ = std::fs::write(
        who.log_dir
            .join(format!("base-red-judge-{}.txt", suite.name)),
        format!(
            "{prompt}\n\nReply: {}\nRead as: {cause:?}\n",
            reply.as_ref().map_or("none".to_string(), |r| r.to_string())
        ),
    );
    tracing::info!(task = c.task.0, suite = %suite.name, ?cause, "base-red cause check");
    cause == judge::Cause::Same
}

/// Compare a red with the base. If the base is red the same way, wait for it to be fixed.
/// `resume` is the wait a restarted daemon found recorded: no new filing, no new comparison.
/// The step's lease is given back first, as the runs at the base take their own (`needs` for the
/// suite's) and a wait holds nothing: a caller that goes on takes it again.
#[allow(clippy::too_many_arguments)]
pub(in crate::suites) fn gate(
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suite: &Suite,
    needs: &Needs,
    tree_base: &str,
    kind: RedKind,
    first_error: &str,
    task_output: &str,
    resume: Option<BaseRedWait>,
) -> Gate {
    let d = &c.d;
    c.release_lease();
    let excused = |first_error: &str| {
        let _ = d.store.clear_base_red(c.task.0);
        Gate::Excused(format!(
            "{}: excused, red on {} too ({}), and the task takes it out of the step",
            suite.name,
            short(tree_base),
            first_error.split_whitespace().collect::<Vec<_>>().join(" ")
        ))
    };
    let mut seen = tree_base.to_string();
    let text;
    let fix;
    if let Some(w) = &resume {
        if task_drops(c, &suite.name) {
            c.emit(EventKind::WaitEnded { task: c.task });
            return excused(first_error);
        }
        // A base whose profile has since been dropped is looked at again, not waited past.
        seen = match d.store.baseline_profile(&w.base, &suite.name) {
            Ok(None) => String::new(),
            _ => w.base.clone(),
        };
        text = w.text.clone();
        fix = None;
    } else {
        let Some(p) = profile(c, who, lock, suite, needs, tree_base, None) else {
            return Gate::NotBase;
        };
        let base_side = side(&p);
        if !same_red(kind, first_error, &base_side)
            && !judged_same(c, who, suite, first_error, task_output, &base_side)
        {
            return Gate::NotBase;
        }
        if task_drops(c, &suite.name) {
            return excused(first_error);
        }
        if is_own_fix(c, &suite.name, first_error) {
            return Gate::NotBase;
        }
        fix = file_once(c, &suite.name, tree_base, kind, first_error);
        text = format!(
            "`{}` is red on {} too: {}",
            suite.name,
            short(tree_base),
            match kind {
                RedKind::Vacuous => "it runs no tests".to_string(),
                _ => first_error.split_whitespace().collect::<Vec<_>>().join(" "),
            }
        );
        let _ = d.store.put_base_red(&BaseRedWait {
            task: c.task.0,
            suite: suite.name.clone(),
            kind: kind.name().into(),
            first_error: first_error.into(),
            base: tree_base.into(),
            text: text.clone(),
            at_ms: now_ms(),
        });
    }
    let wait_text = match &fix {
        Some(f) => format!("{text} (fix: {})", f.text()),
        None => text.clone(),
    };
    let waiting = c.emit(EventKind::WaitStarted {
        task: c.task,
        on: wait_text,
        class: Some("base-red".into()),
    });
    let end = |waiting: bool| {
        if waiting {
            c.emit(EventKind::WaitEnded { task: c.task });
        }
    };
    let check = who.check(&suite.name);
    let mut first = resume.is_some();
    loop {
        match check() {
            Stop::Gone => return Gate::Gone,
            Stop::Skipped => {
                end(waiting);
                let _ = d.store.clear_base_red(c.task.0);
                return Gate::Skipped;
            }
            Stop::No => {}
        }
        if !first {
            std::thread::sleep(d.cfg.base_red_poll);
        }
        first = false;
        let _ = d.fetch_remote(c.project_id);
        let cur = d.current_def(c.project_id);
        if cur.hash != c.def.hash && drops(&cur, &c.step.name, &suite.name) {
            end(waiting);
            let _ = d.store.clear_base_red(c.task.0);
            return Gate::Dropped(cur);
        }
        // No base can be read until the parser is approved: the step starts over and waits for
        // that, with the owner's alert.
        if unapproved_parser(c, suite).is_some() {
            end(waiting);
            let _ = d.store.clear_base_red(c.task.0);
            return Gate::Cleared;
        }
        let Ok(tip) = git::rev_parse(&c.project.path, &c.project.base_ref()) else {
            continue;
        };
        if tip == seen {
            continue;
        }
        // No profile (no device, a fetch error, an unfinished run): the tip is not marked seen,
        // so the next poll tries it again.
        let Some(p) = profile(c, who, lock, suite, needs, &tip, None) else {
            continue;
        };
        seen = tip.clone();
        if side(&p).green() {
            end(waiting);
            let _ = d.store.clear_base_red(c.task.0);
            let line = format!(
                "`{}` was red on {} too ({}); {} is green, so the step ran again with it folded in{}",
                suite.name,
                short(tree_base),
                text.rsplit_once(": ").map_or(&*text, |(_, e)| e),
                short(&tip),
                fix.as_ref()
                    .map_or(String::new(), |f| format!(" (fix: {})", f.text()))
            );
            let _ = std::fs::write(
                c.task_dir().join(format!("basered-r{}.excused", c.run.0)),
                line,
            );
            return Gate::Cleared;
        }
        // Still red at the new base: keep waiting, now against it.
        let _ = d.store.put_base_red(&BaseRedWait {
            task: c.task.0,
            suite: suite.name.clone(),
            kind: kind.name().into(),
            first_error: first_error.into(),
            base: tip,
            text: text.clone(),
            at_ms: now_ms(),
        });
    }
}

#[cfg(test)]
mod live_host_tests {
    use super::*;

    #[test]
    fn a_live_host_on_the_base_path_is_found_and_the_directory_kept() {
        let t = tempfile::tempdir().unwrap();
        let hosts = t.path().join("hosts");
        let wt = t.path().join("base-exit-scripts");
        assert_eq!(live_base_host(&hosts, &wt), None);
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("Cargo.toml"), "x").unwrap();
        std::fs::write(host_marker(&wt), "t1-bpabc-exit-scripts\n").unwrap();
        // The marker alone is not a live host.
        assert_eq!(live_base_host(&hosts, &wt), None);
        std::fs::create_dir_all(hosts.join("t1-bpabc-exit-scripts")).unwrap();
        std::fs::write(hosts.join("t1-bpabc-exit-scripts/host.kv"), "pid=1").unwrap();
        // A second caller gets the first run's id, so it attaches; nothing removes the checkout.
        assert_eq!(
            live_base_host(&hosts, &wt).as_deref(),
            Some("t1-bpabc-exit-scripts")
        );
        assert!(wt.join("Cargo.toml").exists());
        // Once the host is gone the directory is free to be replaced.
        std::fs::remove_dir_all(hosts.join("t1-bpabc-exit-scripts")).unwrap();
        assert_eq!(live_base_host(&hosts, &wt), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_for_a_slot_ends_with_the_step_or_its_limit() {
        assert!(slot_wanted(true, Duration::ZERO));
        assert!(!slot_wanted(false, Duration::ZERO));
        assert!(!slot_wanted(true, SLOT_WAIT));
    }
}
