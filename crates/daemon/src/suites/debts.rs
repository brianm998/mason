// SPDX-License-Identifier: GPL-3.0-or-later
//! Debts: skips, settling and paying what was owed.

use super::*;

pub(super) fn record_skip_debt(d: &Arc<Daemon>, c: &Ctx, suite: &str) -> Option<()> {
    // The debt was recorded when the skip was requested; nothing to add.
    let _ = (d, c, suite);
    Some(())
}

/// The tests a diff adds: a `fn` line right after a `#[test]`-like attribute line, both added.
/// A file under `tests/` names its module by its stem (`debt_owed_tests::name`), the rest give the
/// bare name. Sorted and without repeats.
pub fn added_tests(diff: &str) -> Vec<String> {
    let mut out = vec![];
    let mut module = String::new();
    let mut attr = false;
    for line in diff.lines() {
        if let Some(f) = line.strip_prefix("+++ b/") {
            module = match f.strip_suffix(".rs") {
                Some(stem) if f.contains("/tests/") || f.starts_with("tests/") => stem
                    .rsplit('/')
                    .next()
                    .map(|m| format!("{m}::"))
                    .unwrap_or_default(),
                _ => String::new(),
            };
            attr = false;
            continue;
        }
        let Some(added) = line.strip_prefix('+') else {
            attr = false;
            continue;
        };
        let t = added.trim();
        if t.starts_with("#[") && t.contains("test") {
            attr = true;
        } else if attr && t.starts_with("#[") {
            // Another attribute between the test attribute and its fn.
        } else {
            if attr {
                let name = t.strip_prefix("pub ").unwrap_or(t);
                let name = name.strip_prefix("async ").unwrap_or(name);
                if let Some(rest) = name.strip_prefix("fn ") {
                    let n: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !n.is_empty() {
                        out.push(format!("{module}{n}"));
                    }
                }
            }
            attr = false;
        }
    }
    out.sort();
    out.dedup();
    out
}

/// What a skip of `scope` owes for a task whose change touches `paths` and adds `tests`: one line
/// per suite the scope names (a step's suites narrowed to those the impact map selects for the
/// change, when that leaves any), per exit script the change adds or edits, and per test it adds.
pub fn owed_list(
    def: &Definition,
    scope: &str,
    paths: Option<&[String]>,
    tests: &[String],
) -> String {
    let mut suites: Vec<String> = debt_suites(def, &[], scope)
        .into_iter()
        .map(|s| s.name)
        .collect();
    if let (Some(("step", step)), Some(paths)) = (scope.split_once(':'), paths) {
        if let Some(step) = def.step(step) {
            let picked: Vec<String> = plan_for(def, step, Some(paths.to_vec()), When::TestStep)
                .into_iter()
                .filter(|s| s.selected)
                .map(|s| s.suite.name)
                .filter(|n| suites.contains(n))
                .collect();
            if !picked.is_empty() {
                suites = picked;
            }
        }
    }
    let mut lines: Vec<String> = suites.into_iter().map(|n| format!("suite:{n}")).collect();
    for p in paths.unwrap_or_default() {
        let id = p
            .strip_prefix("scripts/exit/")
            .and_then(|f| f.strip_suffix(".sh"));
        if let Some(id) = id.filter(|i| !i.contains('/') && is_script_id(i)) {
            lines.push(format!("exit:{id}"));
        }
    }
    lines.extend(tests.iter().map(|t| format!("test:{t}")));
    lines.join("\n")
}

/// Record what the skip `debt` of `task` owes and the task's head commit. Nothing is recorded
/// when the task has no branch yet: the debt then owes its scope.
pub(super) fn record_owed(d: &Arc<Daemon>, debt: u64, task: TaskId, def: &Definition, scope: &str) {
    let Some(p) = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project))
        .and_then(|pid| d.project(pid).cloned())
    else {
        return;
    };
    let branch = p.branch(task.0);
    let Ok(head) = git::rev_parse(&p.path, &branch) else {
        return;
    };
    let base = p.base_ref();
    let paths = changed_paths(&p.path, &base, &branch);
    let tests = git::run(&p.path, &["diff", "-U0", &format!("{base}...{branch}")])
        .map(|diff| added_tests(&diff))
        .unwrap_or_default();
    let owed = owed_list(def, scope, paths.as_deref(), &tests);
    let _ = d.store.set_debt_owed(debt, &owed, head.trim());
}

/// The owed lines of a debt as bullet points for a task body; empty for an older debt.
pub fn owed_bullets(owed: &str) -> Vec<String> {
    owed.lines()
        .filter_map(|l| {
            let (kind, name) = l.split_once(':')?;
            Some(match kind {
                "suite" => format!("suite `{name}` is green"),
                "exit" => format!("exit script `{name}` passes"),
                "test" => format!("test `{name}` passes"),
                _ => return None,
            })
        })
        .collect()
}

/// Why `skip` refuses a repay task, and the three ways out.
pub(super) const REPAY_SKIP_REFUSED: &str = "a repay task's run is the payment and cannot be skipped: cancel the task to leave the debt open, `mason debt waive` it, or wait for the run";

/// Skip a suite or a whole step by force, now or ahead of time. The task's
/// running suite is stopped within a moment, green lanes keep their results,
/// the closing verdict is downgraded, and a debt is recorded. `tests:all` makes the
/// task immune to testing: every check, suite and test tier is skipped for it until it lands.
pub fn skip(
    d: &Arc<Daemon>,
    task: TaskId,
    scope: &str,
    reason: &str,
    owner: &str,
    deferred: bool,
) -> Result<u64, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("no such task")?;
    let project = d.project(t.project).ok_or("no such project")?.id.clone();
    if crate::repay::is_repay(d, task.0) {
        return Err(REPAY_SKIP_REFUSED.into());
    }
    if scope == ALL_TESTS {
        if matches!(t.state, State::Landed | State::Canceled) {
            return Err("the task is done; there is no testing left to skip".into());
        }
        if let Some(id) = immune(d, task) {
            return Err(format!(
                "the task is already immune to testing (debt #{id})"
            ));
        }
        let id = d
            .store
            .add_debt(
                task.0,
                &project,
                ALL_TESTS,
                reason,
                owner,
                deferred,
                now_ms(),
            )
            .map_err(|e| e.to_string())?;
        record_owed(d, id, task, &d.current_def(t.project), ALL_TESTS);
        return Ok(id);
    }
    let (kind, name) = scope
        .split_once(':')
        .ok_or("scope is `suite:NAME`, `step:NAME` or `tests:all`")?;
    // A task that has not started yet is pinned to nothing (an empty hash), and
    // `pinned_def("")` is the built-in graph: judge it by the project's current one instead
    // (s1007 went red when its task was still queued at the skip).
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    // A client that has no step name for the row (a task waiting in `base-red` shows none)
    // leaves it empty: that means the task's test step.
    let test_scope;
    let (scope, name) = if kind == "step" && name.is_empty() {
        let test = test_step_name(&def).ok_or("this project has no test step")?;
        test_scope = format!("step:{test}");
        (test_scope.as_str(), test)
    } else {
        (scope, name.to_string())
    };
    let name = name.as_str();
    match kind {
        "suite" if def.testing.suite(name).is_none() => {
            return Err(format!("there is no suite `{name}`"))
        }
        "step" if def.step(name).is_none() => return Err(format!("there is no step `{name}`")),
        "suite" | "step" => {}
        _ => return Err("scope is `suite:NAME` or `step:NAME`".into()),
    }
    let scope = landing_scope(&def, t.state, scope);
    // Only the Test step reads a step skip; a skip of any other step would be recorded and do
    // nothing, so it is refused (s1007).
    if let Some(("step", n)) = scope.split_once(':') {
        if def
            .step(n)
            .is_none_or(|s| s.kind != mason_definition::StepType::Test)
        {
            return Err(format!(
                "step `{n}` cannot be skipped: only the test step can. To get a task past \
                 review use `mason task force` or `mason task land-now`"
            ));
        }
    }
    let id = d
        .store
        .add_debt(task.0, &project, &scope, reason, owner, deferred, now_ms())
        .map_err(|e| e.to_string())?;
    record_owed(d, id, task, &def, &scope);
    Ok(id)
}

/// A task at testing level `none` or `smoke` owes the full test (#3303): record that debt once,
/// in the shape of a `task skip` debt, so the debt machinery and the nightly full test pay it.
/// Returns the debt's id, or `None` when the task is gone, done, or the store refused.
pub fn ensure_level_debt(
    d: &Arc<Daemon>,
    task: TaskId,
    level: mason_core::testing_level::TestingLevel,
    forced: Option<&str>,
) -> Option<u64> {
    let mut reason = format!(
        "testing level {}: the test step and the batch ran less than the full test, which is owed",
        level.word()
    );
    // An override below what the selector wanted is a forced narrowing, like a `land-now`.
    if let Some(f) = forced {
        reason.push_str(&format!(
            "; forced narrowing, the selector wanted more: {f}"
        ));
    }
    ensure_owed_debt(d, task, &reason)
}

/// The same debt for a red-fix batch that ran less than the full test (the red check, lint, the
/// build and what the change selects): the full test is owed, once per task.
pub fn ensure_red_fix_debt(d: &Arc<Daemon>, task: TaskId, why: &str) -> Option<u64> {
    ensure_owed_debt(
        d,
        task,
        &format!("red-fix batch: ran less than the full test, which is owed ({why})"),
    )
}

fn ensure_owed_debt(d: &Arc<Daemon>, task: TaskId, reason: &str) -> Option<u64> {
    let w = d.world().ok()?;
    let t = w.tasks.get(&task)?;
    if matches!(t.state, State::Landed | State::Canceled) {
        return None;
    }
    if let Some(open) = d.store.debts(Some(task.0), true).ok().and_then(|v| {
        v.into_iter()
            .find(|x| x.scope == LEVEL_TESTS || x.scope == ALL_TESTS)
    }) {
        return Some(open.id);
    }
    let project = d.project(t.project)?.id.clone();
    let id = d
        .store
        .add_debt(
            task.0,
            &project,
            LEVEL_TESTS,
            reason,
            "mason",
            true,
            now_ms(),
        )
        .ok()?;
    record_owed(d, id, task, &d.current_def(t.project), LEVEL_TESTS);
    Some(id)
}

/// Whether an open debt skips a step that nothing reads a skip of (any step but the Test
/// step), so it has no effect. Debts recorded before such skips were refused (s1007).
pub fn skip_has_no_effect(d: &Arc<Daemon>, debt: &mason_store::DebtRow) -> bool {
    let Some(("step", name)) = debt.scope.split_once(':') else {
        return false;
    };
    if debt.status != "open" {
        return false;
    }
    let Ok(w) = d.world() else {
        return false;
    };
    let Some(t) = w.tasks.get(&TaskId(debt.task)) else {
        return false;
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.step(name)
        .is_some_and(|s| s.kind != mason_definition::StepType::Test)
}

/// The scope a skip is recorded against. A task in landing is shown with its landing step, and
/// the clients send that step's name, but what landing can honour is a skip of the Test step
/// (`tests_skipped`, and a batch's verification, read `step:<Test step>`). So a `step:` scope
/// that names a step other than the Test step is, for a task in landing, the Test step's.
/// Every other scope stays as it was.
pub fn landing_scope(def: &Definition, state: State, scope: &str) -> String {
    let Some(("step", name)) = scope.split_once(':') else {
        return scope.to_string();
    };
    let named_is_test = def
        .step(name)
        .is_some_and(|s| s.kind == mason_definition::StepType::Test);
    match test_step_name(def) {
        Some(test) if state == State::Landing && !named_is_test => format!("step:{test}"),
        _ => scope.to_string(),
    }
}

/// The suites a debt's scope names in `def`. Immunity (`tests:all`) owes the Test step's
/// suites, or every suite when there is no Test step.
///
/// A force or an early Land now (`landing:force`, `landing:land_now`) skipped the landing tier
/// and owes its suites: `tier` (the batch tier's suite names; empty when the project has none,
/// then the Test step's suites).
pub(super) fn debt_suites(def: &Definition, tier: &[String], scope: &str) -> Vec<Suite> {
    if scope == ALL_TESTS || scope == LEVEL_TESTS {
        return match test_step_name(def) {
            Some(test) => debt_suites(def, tier, &format!("step:{test}")),
            None => def.testing.suites.clone(),
        };
    }
    let (kind, name) = scope.split_once(':').unwrap_or(("", ""));
    match kind {
        "landing" if matches!(name, "force" | "land_now") => {
            if tier.is_empty() {
                match test_step_name(def) {
                    Some(test) => debt_suites(def, tier, &format!("step:{test}")),
                    None => vec![],
                }
            } else {
                tier.iter()
                    .filter_map(|n| def.testing.suite(n).cloned())
                    .collect()
            }
        }
        "suite" => def.testing.suite(name).cloned().into_iter().collect(),
        "step" => def
            .step(name)
            .map(|s| {
                s.suites
                    .iter()
                    .filter_map(|n| def.testing.suite(n).cloned())
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    }
}

/// The task's last commit as the second parent of the oldest merge in `tip`'s history whose
/// subject starts `Merge branch '<branch>'`; `None` when no such merge exists. For a task whose
/// branch has been deleted, so its debt can still be proven landed and paid.
pub(super) fn merged_branch_commit(
    path: &std::path::Path,
    branch: &str,
    tip: &str,
) -> Option<String> {
    let merge = branch_merge(path, branch, tip)?;
    let second = git::run(path, &["rev-parse", &format!("{merge}^2")]).ok()?;
    Some(second.trim().to_string())
}

/// The oldest merge of `branch` in `tip`'s history.
pub(super) fn branch_merge(path: &std::path::Path, branch: &str, tip: &str) -> Option<String> {
    let subject = format!("Merge branch '{branch}'");
    let out = git::run(
        path,
        &[
            "log",
            "--merges",
            "--fixed-strings",
            "--format=%H%x09%s",
            &format!("--grep={subject}"),
            tip,
        ],
    )
    .ok()?;
    out.lines()
        .filter_map(|l| l.split_once('\t'))
        // The closing quote keeps `t96` from matching `t966`.
        .filter(|(_, s)| s.starts_with(&subject))
        .map(|(h, _)| h.trim().to_string())
        .next_back()
}

/// The commit a debt's task landed, when the base branch `tip` contains it. Recorded on the
/// debt the first time it is seen; `None` when the task's branch is gone or never landed, so a
/// debt without proof of landing is never closed. A branch head on the base proves nothing by
/// itself: before the task's first commit it is a commit of the base. It counts once the task
/// has landed, or when a merge on the base names it.
pub(super) fn debt_landed(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    tip: &str,
) -> Option<String> {
    let landed = if row.landed.is_empty() {
        let branch = p.branch(row.task);
        match git::run(
            &p.path,
            &["rev-parse", "--verify", &format!("{branch}^{{commit}}")],
        ) {
            Ok(c) => {
                let head = c.trim().to_string();
                let has_landed = d
                    .world()
                    .ok()
                    .and_then(|w| w.tasks.get(&TaskId(row.task)).map(|t| t.state))
                    == Some(State::Landed);
                if !has_landed
                    && merged_branch_commit(&p.path, &branch, tip).as_deref() != Some(&head)
                {
                    return None;
                }
                head
            }
            // The branch is deleted once its task lands; the merge on the base names it still.
            Err(_) => merged_branch_commit(&p.path, &branch, tip)?,
        }
    } else {
        row.landed.clone()
    };
    if !is_anc(&p.path, &landed, tip) {
        return None;
    }
    if row.landed.is_empty() {
        let _ = d.store.set_debt_landed(row.id, &landed);
    }
    Some(landed)
}

/// When the task of `row` landed, in ms: the commit time of its landed commit, once the base's
/// tip contains it. `None` while the task has not landed (or its project is gone).
pub fn debt_landed_at_ms(d: &Arc<Daemon>, row: &mason_store::DebtRow) -> Option<u64> {
    let p = d.project(d.project_id_by_name(&row.project)?)?.clone();
    let tip = base_tip(&p)?;
    let landed = debt_landed(d, &p, row, &tip)?;
    let t = git::run(&p.path, &["show", "-s", "--format=%ct", &landed]).ok()?;
    t.trim().parse::<u64>().ok().map(|s| s * 1000)
}

/// What one [`repair_debt_landed`] pass changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LandedRepair {
    /// Recorded commits set to the second parent of the merge that names the task's branch.
    pub merged: usize,
    /// Recorded commits emptied: no merge names the branch and the task never landed.
    pub cleared: usize,
    /// Paid debts opened again: a green their proof cites lacks the task's commit.
    pub reopened: usize,
}

/// What a repair reads of one project's base, in two git calls.
struct BaseHistory {
    first_parent: std::collections::HashSet<String>,
    /// Branch name to the second parent of the oldest merge that names it.
    merges: std::collections::HashMap<String, String>,
}

fn base_history(path: &std::path::Path, tip: &str) -> Option<BaseHistory> {
    let line = git::run(path, &["rev-list", "--first-parent", tip]).ok()?;
    let log = git::run(path, &["log", "--merges", "--format=%P%x09%s", tip]).ok()?;
    let merges = log
        .lines()
        .filter_map(|l| {
            let (parents, subject) = l.split_once('\t')?;
            let branch = subject.strip_prefix("Merge branch '")?.split_once('\'')?.0;
            Some((branch.to_string(), parents.split(' ').nth(1)?.to_string()))
        })
        // Newest first, so the oldest merge of a branch is the one kept.
        .collect();
    Some(BaseHistory {
        first_parent: line.lines().map(|l| l.trim().to_string()).collect(),
        merges,
    })
}

/// The commits of the greens a proof cites as `green on <base> at <sha>`.
fn cited_greens<'a>(how: &'a str, base: &str) -> Vec<&'a str> {
    let marker = format!("green on {base} at ");
    how.split(marker.as_str())
        .skip(1)
        .map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_hexdigit());
            &rest[..end.unwrap_or(rest.len())]
        })
        .collect()
}

/// Why a debt paid by greens has no proof for `commit` (empty: the task landed nothing).
/// `Err` when git cannot tell, so the row is left alone.
fn unproven(
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    commit: &str,
) -> Result<Option<String>, ()> {
    if row.status != "paid" || row.last_result == "moot" {
        return Ok(None);
    }
    let mut lacking = vec![];
    for green in cited_greens(&row.how, &p.base) {
        let full = git::run(
            &p.path,
            &["rev-parse", "--verify", &format!("{green}^{{commit}}")],
        )
        .map_err(|_| ())?;
        if commit.is_empty() || !is_anc(&p.path, commit, full.trim()) {
            lacking.push(green);
        }
    }
    if lacking.is_empty() {
        return Ok(None);
    }
    let what = if commit.is_empty() {
        "the task landed no commit".to_string()
    } else {
        format!("the task's commit {}", &commit[..commit.len().min(10)])
    };
    Ok(Some(format!(
        "reopened: the green at {} does not cover {what}",
        lacking.join(", ")
    )))
}

/// Correct the `landed` commits recorded before 9575634c2d took only a real landing: a commit
/// of the base's first-parent line that a merge of the task's branch contradicts, or that no
/// merge names while the task is not `Landed` (a `Landed` task with no merge was
/// fast-forwarded). A debt paid by greens that lack the corrected commit is opened again. A row
/// git or the world cannot answer for is left alone. A second pass changes nothing.
pub fn repair_debt_landed(d: &Arc<Daemon>) -> LandedRepair {
    let mut done = LandedRepair::default();
    let (Ok(rows), Ok(w)) = (d.store.debts(None, false), d.world()) else {
        return done;
    };
    let mut histories = std::collections::HashMap::new();
    for row in rows.iter().filter(|r| !r.landed.is_empty()) {
        let Some(p) = d
            .project_id_by_name(&row.project)
            .and_then(|pid| d.project(pid).cloned())
        else {
            continue;
        };
        let history = histories
            .entry(row.project.clone())
            .or_insert_with(|| base_history(&p.path, &base_tip(&p)?));
        let Some(history) = history else {
            continue;
        };
        if !history.first_parent.contains(&row.landed) {
            continue;
        }
        let commit = match history.merges.get(&p.branch(row.task)) {
            Some(second) if *second != row.landed => second.clone(),
            Some(_) => continue,
            None => match w.tasks.get(&TaskId(row.task)) {
                Some(t) if t.state != State::Landed => String::new(),
                _ => continue,
            },
        };
        let Ok(reopen) = unproven(&p, row, &commit) else {
            continue;
        };
        if !d
            .store
            .correct_debt_landed(row.id, &row.landed, &commit, reopen.as_deref())
            .unwrap_or(false)
        {
            continue;
        }
        tracing::info!(
            debt = row.id,
            old = %row.landed,
            new = %commit,
            reopened = reopen.as_deref().unwrap_or(""),
            "debt landed commit corrected"
        );
        if commit.is_empty() {
            done.cleared += 1;
        } else {
            done.merged += 1;
        }
        done.reopened += usize::from(reopen.is_some());
    }
    tracing::info!(
        merged = done.merged,
        cleared = done.cleared,
        reopened = done.reopened,
        "debt landed repair done"
    );
    done
}

/// The part of a test's name that appears in source: the last `::` or `.` segment.
pub(super) fn test_leaf(test: &str) -> &str {
    let t = test.rsplit("::").next().unwrap_or(test);
    t.rsplit('.').next().unwrap_or(t).trim()
}

/// Answers of settlement's git questions, kept by commit: a commit's ancestry and the diff of
/// a merge never change, so a pass that finds nothing new starts no git. Only full 40-digit
/// commit names are kept (a ref name moves). No verdict changes: only how often git is asked.
pub(super) static SETTLE_MEMO: std::sync::Mutex<
    Option<std::collections::HashMap<String, Option<String>>>,
> = std::sync::Mutex::new(None);

pub(super) fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `f()`, kept under `key` when `shas` are all full commit names.
pub(super) fn memo(
    key: String,
    shas: &[&str],
    f: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let keep = shas.iter().all(|s| is_sha(s));
    let lock = || SETTLE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if keep {
        if let Some(v) = lock().get_or_insert_with(Default::default).get(&key) {
            return v.clone();
        }
    }
    let v = f();
    if keep {
        let mut g = lock();
        let m = g.get_or_insert_with(Default::default);
        if m.len() > 20_000 {
            m.clear();
        }
        m.insert(key, v.clone());
    }
    v
}

/// The base's tip commit, read from the ref files when they allow it, else by git.
pub(super) fn base_tip(p: &crate::config::ProjectCfg) -> Option<String> {
    crate::file_hold::read_ref(&p.path, &p.base_ref()).or_else(|| {
        git::run(&p.path, &["rev-parse", &p.base_ref()])
            .ok()
            .map(|t| t.trim().to_string())
    })
}

/// `git merge-base --is-ancestor`, answered from the ancestor set of `b` that one `git
/// rev-list` listed ([`crate::anc`]); no git process per pair.
pub(super) fn is_anc(repo: &std::path::Path, a: &str, b: &str) -> bool {
    crate::anc::is_ancestor(repo, a, b)
}

/// The commit on the base's first-parent line that holds the task's commit `landed`: a merge
/// (its first parent is the base before the task) or the task's own commit when fast-forwarded.
/// `None` when the history cannot be read.
pub(super) fn task_entry(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Option<String> {
    memo(
        format!("entry\0{}\0{landed}\0{tip}", p.path.display()),
        &[landed, tip],
        || task_entry_git(p, landed, tip),
    )
}

pub(super) fn task_entry_git(
    p: &crate::config::ProjectCfg,
    landed: &str,
    tip: &str,
) -> Option<String> {
    if landed == tip {
        return Some(landed.to_string());
    }
    let range = format!("{landed}..{tip}");
    let l = git::run(
        &p.path,
        &["rev-list", "--first-parent", "--ancestry-path", &range],
    )
    .ok()?;
    Some(match l.lines().last().map(str::trim) {
        // Only a merge that took the task's commit as its second parent is the entry;
        // otherwise the task's commit is itself on the line (fast-forwarded).
        Some(c)
            if git::run(&p.path, &["rev-parse", &format!("{c}^2")])
                .is_ok_and(|x| x.trim() == landed) =>
        {
            c.to_string()
        }
        _ => landed.to_string(),
    })
}

/// The files the debt's own task changed, one path per line; `None` when they cannot be read.
pub(super) fn task_files(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Option<String> {
    let entry = task_entry(p, landed, tip)?;
    memo(
        format!("files\0{}\0{entry}", p.path.display()),
        &[&entry],
        || {
            git::run(
                &p.path,
                &["diff", "--name-only", &format!("{entry}^1"), &entry],
            )
            .ok()
        },
    )
}

/// Whether the debt's own task added or changed one of these tests: a line its diff against
/// the base adds or removes names the test. Errs toward yes (an unreadable diff counts).
pub(super) fn task_touched(
    p: &crate::config::ProjectCfg,
    landed: &str,
    tip: &str,
    skipped: &[String],
) -> Option<String> {
    let Some(entry) = task_entry(p, landed, tip) else {
        return skipped.first().cloned();
    };
    let Some(diff) = memo(
        format!("diff0\0{}\0{entry}", p.path.display()),
        &[&entry],
        || git::run(&p.path, &["diff", "-U0", &format!("{entry}^1"), &entry]).ok(),
    ) else {
        return skipped.first().cloned();
    };
    let changed: Vec<&str> = diff
        .lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .collect();
    skipped
        .iter()
        .find(|t| {
            let leaf = test_leaf(t);
            !leaf.is_empty() && changed.iter().any(|l| l.contains(leaf))
        })
        .cloned()
}

/// How one suite stands for a debt, by any of the rules that settle it: a recorded green
/// ([`suite_proof`]), the landing batch's whole run ([`batch_whole_proof`]) or a red that is
/// not the task's ([`red_excuse`]).
pub(super) fn suite_settled(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let moved = is_moved_base_debt(&row.reason);
    suite_proof(d, p, row, suite, landed, tip)
        .or_else(|| {
            (!moved)
                .then(|| batch_whole_proof(d, p, row, suite, landed, tip))
                .flatten()
        })
        .or_else(|| red_excuse(d, p, row, suite, landed, tip))
        .or_else(|| red_before_landing(d, p, row, suite, landed, tip))
}

/// The def key under which a CI run's red tests of `suite` are kept in `test_reds`.
pub fn ci_red_key(suite: &str) -> String {
    format!("ci:{suite}")
}

/// Settle by history: every test the suite's latest red at a base holding the task's commit
/// names was already red on a tree of the base from before the task landed, and the task's diff
/// does not touch it. The failing tests come from the suite's red record (when its base holds
/// the task), the debt's own last red run, and the failing names of CI runs at trees holding
/// the task. A red that names no test never settles.
pub(super) fn red_before_landing(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let mut raw: Vec<String> = vec![];
    if let Ok(Some((base, tests, _))) = d.store.suite_red(&row.project, suite) {
        if is_anc(&p.path, landed, &base) {
            raw.extend(tests);
        }
    }
    if row.last_result == "red" {
        raw.extend(row.red_tests.lines().map(str::to_string));
    }
    let holding: std::collections::HashSet<String> =
        trees_holding(p, landed, tip).into_iter().collect();
    if let Ok(reds) = d.store.reds_for_key(&row.project, &ci_red_key(suite)) {
        raw.extend(
            reds.into_iter()
                .filter(|(t, _)| holding.contains(t))
                .map(|(_, n)| n),
        );
    }
    let failing = mason_store::red_run_names(&raw);
    if failing.is_empty() {
        return None;
    }
    // The trees of the base before the task's entry: a red on one of them is not the task's.
    let entry = task_entry(p, landed, tip)?;
    let before: std::collections::HashSet<String> = git::run(
        &p.path,
        &["log", "-n", "400", "--format=%T", &format!("{entry}^1")],
    )
    .ok()?
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| !l.is_empty() && !holding.contains(l))
    .collect();
    if task_touched(p, landed, tip, &failing).is_some() {
        return None;
    }
    let mut seen: Vec<String> = vec![];
    for t in &failing {
        let at = d
            .store
            .red_trees_of(&row.project, t)
            .ok()?
            .into_iter()
            .filter(|(tree, _)| before.contains(tree))
            .max_by_key(|(_, at)| *at)?;
        seen.push(format!(
            "{t} red at tree {} ({})",
            &at.0[..at.0.len().min(10)],
            crate::autoquarantine::date_of(at.1)
        ));
    }
    Some(format!(
        "red before #{} landed: {}",
        row.task,
        seen.join(", ")
    ))
}

/// Whether `name` is a suite the definition no longer has. A definition with no suites at all
/// is taken as unloaded, not as proof that the suite is gone.
pub(super) fn suite_gone(def: &Definition, name: &str) -> bool {
    !def.testing.suites.is_empty() && def.testing.suite(name).is_none()
}

/// The commit of the base's first-parent line that deleted `scripts/exit/<id>.sh`, when the
/// script is not in the tree of `tip` (decision 3481). `None` when it is there, when the base
/// never deleted it, or when git cannot tell: then nothing is cleared.
fn script_deleted_in(repo: &std::path::Path, tip: &str, id: &str) -> Option<String> {
    if script_present(repo, tip, id)? {
        return None;
    }
    let path = format!("scripts/exit/{id}.sh");
    let commit = git::run(
        repo,
        &[
            "log",
            "-1",
            "-s",
            "--format=%H",
            "--first-parent",
            "--no-renames",
            "--diff-filter=D",
            tip,
            "--",
            &path,
        ],
    )
    .ok()?;
    Some(commit.trim().to_string()).filter(|c| !c.is_empty())
}

/// Is the script in the tree of `tip`? `None` when git cannot tell.
fn script_present(repo: &std::path::Path, tip: &str, id: &str) -> Option<bool> {
    let path = format!("scripts/exit/{id}.sh");
    let listed = git::run(repo, &["ls-tree", "--name-only", tip, "--", &path]).ok()?;
    Some(!listed.trim().is_empty())
}

/// Lift the known-red entries of an exit-script suite whose script was deleted from the base
/// branch, whoever added them, and record why. Nothing is run. An entry with no project recorded
/// is lifted only when no project with that exit suite still has the script or cannot be read.
pub(super) fn lift_deleted_scripts(d: &Arc<Daemon>) {
    let Ok(rows) = d.store.ledger() else {
        return;
    };
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|r| is_script_id(exit_id(&r.test)))
        .collect();
    if rows.is_empty() {
        return;
    }
    let projects: Vec<_> = d
        .projects()
        .into_iter()
        .map(|(pid, p)| (pid, p.clone()))
        .collect();
    for row in rows {
        let id = exit_id(&row.test);
        let mut gone: Option<(String, String, String)> = None;
        let mut keep = false;
        for (pid, p) in &projects {
            if !row.project.is_empty() && row.project != p.id {
                continue;
            }
            if !d
                .current_def(*pid)
                .testing
                .suite(crate::baselift::base_suite(&row.suite))
                .is_some_and(is_exit_runner)
            {
                continue;
            }
            let Some(tip) = base_tip(p) else {
                keep = true;
                continue;
            };
            match script_deleted_in(&p.path, &tip, id) {
                Some(commit) => gone = Some((p.id.clone(), p.base.clone(), commit)),
                None => keep |= script_present(&p.path, &tip, id) != Some(false),
            }
        }
        let Some((project, base, commit)) = gone.filter(|_| !keep) else {
            continue;
        };
        if d.store
            .remove_quarantine(&row.suite, &row.test)
            .map_or(true, |n| n == 0)
        {
            continue;
        }
        let why = format!(
            "script deleted from {base} in {}",
            &commit[..commit.len().min(10)]
        );
        tracing::info!(suite = %row.suite, test = %row.test, "known-red entry lifted: {why}");
        let detail = format!("{}: {} lifted from the known-red list", row.suite, row.test);
        let _ = d.store.record_intervention(
            "known_red_lifted",
            row.fix_task,
            &project,
            "mason",
            &detail,
            &why,
            now_ms(),
        );
    }
}

/// An owed list without the `exit:` lines whose script was deleted from the base at `tip`.
struct LiveOwed {
    owed: String,
    /// `sNNN (deleted in <commit>)` per dropped line; empty when nothing was dropped.
    dropped: Vec<String>,
}

fn live_owed(p: &crate::config::ProjectCfg, tip: &str, owed: &str) -> LiveOwed {
    let mut dropped = vec![];
    let kept: Vec<&str> = owed
        .lines()
        .filter(|l| {
            let gone = l
                .trim()
                .strip_prefix("exit:")
                .map(str::trim)
                .filter(|i| is_script_id(i))
                .and_then(|i| script_deleted_in(&p.path, tip, i).map(|c| (i, c)));
            match gone {
                Some((i, c)) => {
                    dropped.push(format!("{i} (deleted in {})", &c[..c.len().min(10)]));
                    false
                }
                None => true,
            }
        })
        .collect();
    LiveOwed {
        owed: kept.join("\n"),
        dropped,
    }
}

/// The moot reason of a debt whose owed list was only deleted exit scripts and the exit suite
/// that ran them.
fn only_deleted_scripts(def: &Definition, base: &str, live: &LiveOwed) -> Option<String> {
    let nothing_else = live.owed.lines().all(|l| {
        l.trim().is_empty()
            || l.trim()
                .strip_prefix("suite:")
                .and_then(|n| def.testing.suite(n.trim()))
                .is_some_and(is_exit_runner)
    });
    (!live.dropped.is_empty() && nothing_else).then(|| {
        format!(
            "moot: every exit script this debt owes was deleted from {base}: {}",
            live.dropped.join(", ")
        )
    })
}

fn deleted_scripts_moot(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
) -> Option<String> {
    if !row.owed.contains("exit:") {
        return None;
    }
    let def = d.current_def(d.project_id_by_name(&p.id)?);
    let live = live_owed(p, &base_tip(p)?, &row.owed);
    only_deleted_scripts(&def, &p.base, &live)
}

/// [`narrow_to_owed`] on what is left of an owed list after deleted scripts were dropped: with no
/// `exit:` line left, the exit suite does not run at all, never whole.
fn narrow_to_live(suites: &mut Vec<Suite>, live: &LiveOwed) {
    narrow_to_owed(suites, &live.owed);
    if !live.dropped.is_empty() && !live.owed.lines().any(|l| l.trim().starts_with("exit:")) {
        suites.retain(|s| !is_exit_runner(s));
    }
}

/// Whether `head`, the branch head of `task`, is the base commit the branch was cut from: on
/// the base's first-parent line, named by no merge of the branch, and committed before the task
/// was filed. `false` when git cannot tell, so the debt stays.
fn never_left_base(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    task: u64,
    head: &str,
    tip: &str,
) -> bool {
    let Some(filed_ms) = d.world().ok().and_then(|w| {
        let t = w.tasks.get(&TaskId(task))?;
        Some(t.state_log.first().map_or(t.enqueued_at, |m| m.at).0)
    }) else {
        return false;
    };
    // Whole seconds, and strictly earlier: a commit of the filing second may be the task's.
    let older = git::run(&p.path, &["show", "-s", "--format=%ct", head])
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .is_some_and(|secs| secs < filed_ms / 1000);
    if !older {
        return false;
    }
    let on_line = memo(
        format!("bare\0{}\0{head}\0{tip}", p.path.display()),
        &[head, tip],
        || {
            let line = git::run(&p.path, &["rev-list", "--first-parent", tip]).ok()?;
            line.lines().any(|l| l.trim() == head).then(String::new)
        },
    )
    .is_some();
    on_line && merged_branch_commit(&p.path, &p.branch(task), tip).is_none()
}

/// Why an open debt can never matter, or `None` (s1619). Nothing is proven by it: the debt is
/// closed with a `how` that starts `moot:`, apart from the proofs `settle_debts` writes.
/// - A `step:` skip of a step other than the Test step has no effect (`skip_has_no_effect`).
/// - Every exit script it owes was deleted from the base, and it owes nothing else.
/// - The task was canceled and its commit was never seen on the base (`landed` empty, and the
///   branch is neither an ancestor of the base tip nor named by a merge on it). A revived task
///   is not canceled, so it is not moot; a skip acts only while its debt is open, so once this
///   closes the debt a revived task is tested in full. A debt ever proven landed stays. A branch
///   that never left the base ([`never_left_base`]) is not on it in this sense.
pub(super) fn moot_reason(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
) -> Option<String> {
    if skip_has_no_effect(d, row) {
        let name = row.scope.strip_prefix("step:").unwrap_or(&row.scope);
        return Some(format!(
            "moot: `{name}` is not the test step, so skipping it had no effect"
        ));
    }
    if let Some(how) = deleted_scripts_moot(d, p, row) {
        return Some(how);
    }
    if !row.landed.is_empty() {
        return None;
    }
    let canceled = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(row.task)).map(|t| t.state))
        == Some(State::Canceled);
    if !canceled {
        return None;
    }
    let tip = base_tip(p)?;
    // A canceled task whose branch is on the base keeps its debts too, though such a head is not
    // recorded as its landing (`debt_landed`): it may be a commit of the base.
    let branch_on_base = git::run(
        &p.path,
        &[
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", p.branch(row.task)),
        ],
    )
    .is_ok_and(|head| {
        is_anc(&p.path, head.trim(), tip.trim())
            && !never_left_base(d, p, row.task, head.trim(), tip.trim())
    });
    if branch_on_base || debt_landed(d, p, row, tip.trim()).is_some() {
        return None;
    }
    Some(format!(
        "moot: task #{} was canceled and its branch never merged into {}",
        row.task, p.base
    ))
}

/// Close every open debt whose suites (all of its step's, for a step) have been recorded
/// green at a base that contains the commit its task landed. A green with known-red tests
/// skipped counts too, unless the debt's own task touched a skipped test; the skipped tests
/// are written in `how`. The proof is written on the debt. Returns how many were closed.
pub fn settle_debts(d: &Arc<Daemon>) -> usize {
    settle_debts_counting(d).0
}

/// What a debt's proof reads, as one number: the tip, the commit its task landed, its own
/// record, and, per suite, the greens, the greens with skips, the red record, the known-red
/// ledger and the landing batches' runs. `None` when a read failed (the debt is then looked at).
pub(super) fn proof_inputs(
    d: &Arc<Daemon>,
    row: &mason_store::DebtRow,
    suites: &[Suite],
    tip: &str,
    landed: &str,
) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (
        tip,
        landed,
        &row.reason,
        row.red_streak,
        &row.red_tests,
        row.attempts,
        row.tried_at,
    )
        .hash(&mut h);
    for s in suites {
        s.name.hash(&mut h);
        d.store
            .suite_green_bases(&row.project, &s.name)
            .ok()?
            .hash(&mut h);
        d.store
            .suite_skip_green_bases(&row.project, &s.name)
            .ok()?
            .hash(&mut h);
        d.store.suite_red(&row.project, &s.name).ok()?.hash(&mut h);
        for k in crate::knownred::known_at(&d.store, &s.name, "") {
            k.test.hash(&mut h);
        }
    }
    d.store
        .green_batch_runs_with(&row.project, row.task)
        .ok()?
        .hash(&mut h);
    Some(h.finish())
}

/// The debts [`settle_debts_counting`] looked at, by debt id, with the inputs of their last look
/// that closed nothing and when it was. A debt whose inputs are the same is not looked at again
/// until an hour has passed (the hour bounds what an input missed here could delay). Lost on a
/// restart: the first pass looks at everything. Kept in the [`Daemon`], not by its address in a
/// process-wide map: a later daemon can get the address of a dropped one (several run in one
/// process in tests), its debt ids start at 1 again, and it would take the record for its own.
pub(crate) type SettleSeen = Mutex<std::collections::HashMap<u64, (u64, std::time::Instant)>>;

pub(super) const SETTLE_SEEN_FOR: Duration = Duration::from_secs(3600);

/// [`settle_debts`], and how many open debts it skipped because nothing their proof reads
/// changed since the last pass that found nothing to close.
pub fn settle_debts_counting(d: &Arc<Daemon>) -> (usize, usize) {
    single_flight_settle(Arc::as_ptr(d) as usize, || settle_pass(d))
}

/// Per daemon: (a pass is running, another was asked for meanwhile).
static SETTLE_FLIGHT: Mutex<Option<std::collections::HashMap<usize, (bool, bool)>>> =
    Mutex::new(None);

/// One settling pass at a time per daemon: a call made while a pass runs only marks it dirty
/// and returns (0, 0); the running pass goes round once more when it ends. Counts are the
/// sums over the rounds this call ran.
fn single_flight_settle(me: usize, pass: impl Fn() -> (usize, usize)) -> (usize, usize) {
    fn state<R>(f: impl FnOnce(&mut (bool, bool)) -> R, me: usize) -> R {
        let mut m = SETTLE_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        f(m.get_or_insert_with(Default::default)
            .entry(me)
            .or_default())
    }
    if state(
        |s| {
            let was = s.0;
            if was {
                s.1 = true;
            } else {
                s.0 = true;
            }
            was
        },
        me,
    ) {
        return (0, 0);
    }
    // A pass that panics still leaves the daemon idle.
    struct Done(usize);
    impl Drop for Done {
        fn drop(&mut self) {
            // On a normal return the loop already went idle; clearing again here could undo
            // a pass another call has started since.
            if std::thread::panicking() {
                state(|s| *s = (false, false), self.0);
            }
        }
    }
    let _done = Done(me);
    let mut closed = 0;
    loop {
        let (c, skipped) = pass();
        closed += c;
        // Check for a rerun and go idle under one lock, so a call made in between is never
        // lost.
        let again = state(
            |s| {
                if s.1 {
                    s.1 = false;
                } else {
                    *s = (false, false);
                }
                s.0
            },
            me,
        );
        if !again {
            return (closed, skipped);
        }
    }
}

fn settle_pass(d: &Arc<Daemon>) -> (usize, usize) {
    let Ok(rows) = d.store.debts(None, true) else {
        return (0, 0);
    };
    let open: std::collections::HashSet<u64> = rows.iter().map(|r| r.id).collect();
    let (mut closed, mut skipped) = (0, 0);
    for row in rows {
        let Some(pid) = d.project_id_by_name(&row.project) else {
            continue;
        };
        let Some(p) = d.project(pid).cloned() else {
            continue;
        };
        if let Some(how) = moot_reason(d, &p, &row) {
            if d.store.moot_debt(row.id, now_ms(), &how).unwrap_or(false) {
                closed += 1;
            }
            continue;
        }
        let def = d.current_def(pid);
        if let Some(name) = row.scope.strip_prefix("suite:") {
            if suite_gone(&def, name) {
                let how = format!(
                    "suite `{name}` is no longer in the project's definition, so nothing can pay this debt"
                );
                if d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false) {
                    closed += 1;
                }
                continue;
            }
        }
        if row.scope.starts_with(crate::impact_brake::LIST_SCOPE) {
            if settle_tests_list(d, &p, &row) {
                closed += 1;
            }
            continue;
        }
        let suites = debt_suites(&def, &landing_tier(d, pid), &row.scope);
        if suites.is_empty() {
            continue;
        }
        let Some(tip) = base_tip(&p) else {
            continue;
        };
        let Some(landed) = debt_landed(d, &p, &row, &tip) else {
            continue;
        };
        if let Some(how) = settle_by_tests(d, &p, &def, &row, &landed, &tip) {
            if d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false) {
                closed += 1;
                tracing::info!(debt = row.id, "debt settled: {how}");
            }
            continue;
        }
        let inputs = proof_inputs(d, &row, &suites, &tip, &landed);
        let unchanged = inputs.is_some_and(|i| {
            d.settle_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&row.id)
                .is_some_and(|(j, at)| *j == i && at.elapsed() < SETTLE_SEEN_FOR)
        });
        if unchanged {
            skipped += 1;
            continue;
        }
        let mut proofs = vec![];
        for s in &suites {
            match suite_settled(d, &p, &row, &s.name, &landed, &tip) {
                Some(x) => proofs.push(x),
                None => break,
            }
        }
        if proofs.len() != suites.len() {
            if let Some(i) = inputs {
                d.settle_seen
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(row.id, (i, std::time::Instant::now()));
            }
        }
        if proofs.len() == suites.len() {
            let how = format!(
                "{} (base holds the task's commit {})",
                proofs.join("; "),
                &landed[..landed.len().min(10)]
            );
            if d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false) {
                closed += 1;
                tracing::info!(debt = row.id, "debt settled: {how}");
            }
        }
    }
    d.settle_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|id, _| open.contains(id));
    (closed, skipped)
}

/// The owed tests of a debt's list (`test:` lines), as recorded by the skip.
pub(super) fn owed_tests(owed: &str) -> Vec<&str> {
    owed.lines()
        .filter_map(|l| l.strip_prefix("test:"))
        .collect()
}

/// The trees of the commits that hold `landed` (it and its descendants up to `tip`, newest
/// first, at most 400): a green recorded on any of them ran with the task's code in it.
pub(super) fn trees_holding(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Vec<String> {
    let mut trees: Vec<String> = vec![];
    let range = format!("{landed}..{tip}");
    if let Ok(out) = git::run(
        &p.path,
        &["log", "--ancestry-path", "-n", "400", "--format=%T", &range],
    ) {
        trees.extend(
            out.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty()),
        );
    }
    if let Ok(t) = git::run(&p.path, &["rev-parse", &format!("{landed}^{{tree}}")]) {
        trees.push(t.trim().to_string());
    }
    trees.sort();
    trees.dedup();
    trees
}

/// Whether the green store has `owed` green: the name is equal to a green name or ends it after
/// a `::` (the store names a test from its crate root, the owed list from its file).
fn green_has(greens: &std::collections::BTreeSet<String>, owed: &str) -> bool {
    greens.contains(owed) || greens.iter().any(|g| g.ends_with(&format!("::{owed}")))
}

/// Settle a debt from per-test greens (#3140): every test its owed list names is green in the
/// green store on some tree that holds the task's landed commit, whichever run recorded it
/// (post-land, nightly, another task's test step, a repay task). A debt with no owed test is
/// not settled here. Returns the proof text.
pub(super) fn settle_by_tests(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    row: &mason_store::DebtRow,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let owed = owed_tests(&row.owed);
    if owed.is_empty() {
        return None;
    }
    let mut hashes: Vec<String> = def
        .testing
        .suites
        .iter()
        .map(|s| family_hash(def, s))
        .collect();
    hashes.sort();
    hashes.dedup();
    let mut greens = std::collections::BTreeSet::new();
    for tree in trees_holding(p, landed, tip) {
        for h in &hashes {
            greens.extend(
                d.store
                    .credited_all(&row.project, h, &tree, GREEN_KIND)
                    .ok()?,
            );
        }
    }
    owed.iter().all(|t| green_has(&greens, t)).then(|| {
        format!(
            "all {} owed test(s) are green on a tree holding the task's commit {}",
            owed.len(),
            &landed[..landed.len().min(10)]
        )
    })
}

/// How one suite stood in a run on a commit (#3348): green, or red on the named tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSuite {
    pub suite: String,
    /// Empty and `green`: it passed. Empty and not `green`: it was red and named no test.
    pub failing: Vec<String>,
    pub green: bool,
}

/// Whether a run paid `suite`: green, or red only on tests that are known-red ledger entries
/// with a fix task. A red that names no test, or any test outside the ledger, pays nothing.
fn run_pays_suite(r: &RunSuite, known: &[crate::knownred::Known]) -> bool {
    if r.green {
        return true;
    }
    if r.failing.is_empty() {
        return false;
    }
    let (new, excused) = crate::knownred::split(&r.failing, known);
    new.is_empty()
        && excused
            .iter()
            .all(|k| k.fix.as_deref().is_some_and(|f| !f.is_empty()))
}

/// The proof text when a run on `commit` pays every one of `owed` (the suites a debt owes), or
/// `None` when any is missing from the run or not paid by it.
pub fn run_proof(
    owed: &[String],
    run: &str,
    commit: &str,
    results: &[RunSuite],
    known: &dyn Fn(&str) -> Vec<crate::knownred::Known>,
) -> Option<String> {
    if owed.is_empty() {
        return None;
    }
    let mut ledger_only: Vec<String> = vec![];
    for s in owed {
        let r = results.iter().find(|r| &r.suite == s)?;
        if !run_pays_suite(r, &known(s)) {
            return None;
        }
        if !r.green {
            ledger_only.extend(r.failing.iter().cloned());
        }
    }
    ledger_only.sort();
    ledger_only.dedup();
    let mut how = format!(
        "{} paid {} on {}",
        run,
        owed.join(", "),
        &commit[..commit.len().min(10)]
    );
    if !ledger_only.is_empty() {
        how.push_str(&format!(
            ", red only on known-red ledger tests with a fix task: {}",
            ledger_only.join(", ")
        ));
    }
    Some(how)
}

/// Pay every open debt whose suites `results` (a run on `commit`) all pay and whose task's landed
/// head is an ancestor of `commit` (#3348). `owed_by` gives the suites a debt owes and `in_range`
/// says whether its task is in the commit's history; both are given so the choice can be tested
/// without a repository. Returns `(debt, how)` for each debt to close.
pub fn debts_paid_by_run(
    rows: &[mason_store::DebtRow],
    run: &str,
    commit: &str,
    results: &[RunSuite],
    owed_by: &dyn Fn(&mason_store::DebtRow) -> Vec<String>,
    in_range: &dyn Fn(&mason_store::DebtRow) -> bool,
    known: &dyn Fn(&str) -> Vec<crate::knownred::Known>,
) -> Vec<(u64, String)> {
    rows.iter()
        .filter(|r| r.status == "open")
        .filter(|r| {
            r.scope.starts_with("suite:") || r.scope == ALL_TESTS || r.scope.starts_with("step:")
        })
        .filter(|r| in_range(r))
        .filter_map(|r| run_proof(&owed_by(r), run, commit, results, known).map(|how| (r.id, how)))
        .collect()
}

/// A run named `run` on `commit` of `project` finished with `results`: close the debts it pays
/// (see [`debts_paid_by_run`]). Returns how many were closed.
pub fn settle_by_run(
    d: &Arc<Daemon>,
    project: &str,
    run: &str,
    commit: &str,
    results: &[RunSuite],
) -> usize {
    let Some(pid) = d.project_id_by_name(project) else {
        return 0;
    };
    let Some(p) = d.project(pid).cloned() else {
        return 0;
    };
    let Ok(rows) = d.store.debts(None, true) else {
        return 0;
    };
    let rows: Vec<_> = rows.into_iter().filter(|r| r.project == project).collect();
    let def = d.current_def(pid);
    let tier = landing_tier(d, pid);
    let owed_by = |r: &mason_store::DebtRow| -> Vec<String> {
        debt_suites(&def, &tier, &r.scope)
            .into_iter()
            .map(|s| s.name)
            .collect()
    };
    let in_range = |r: &mason_store::DebtRow| debt_landed(d, &p, r, commit).is_some();
    let known = |s: &str| crate::knownred::known_at(&d.store, s, commit);
    let mut closed = 0;
    for (id, how) in debts_paid_by_run(&rows, run, commit, results, &owed_by, &in_range, &known) {
        if d.store.pay_debt(id, now_ms(), &how).unwrap_or(false) {
            closed += 1;
            tracing::info!(debt = id, "debt settled: {how}");
        }
    }
    closed
}

/// Whether none of `tests` is named anywhere in the tree of `tip` any more.
fn tests_gone(p: &crate::config::ProjectCfg, tip: &str, tests: &[&str]) -> bool {
    tests.iter().all(|t| {
        let leaf = test_leaf(t);
        !leaf.is_empty()
            && git::command_in(&p.path)
                .args(["grep", "-q", "-F", leaf, tip])
                .output()
                .is_ok_and(|o| o.status.code() == Some(1))
    })
}

/// What [`triage_backlog`] did and what it left.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Triage {
    /// Debts closed by a proof or as moot by the ordinary pass.
    pub settled: usize,
    /// Debts closed as moot because every owed test is gone from the base.
    pub moot: Vec<u64>,
    /// The debts still open, grouped by their owed list (the scope for an older debt).
    pub open: Vec<(String, Vec<u64>)>,
}

/// The one-time triage of the open backlog (#3140): settle what later greens cover, close as
/// moot the debts of canceled tasks and those whose owed tests no longer exist (the owed list
/// is only tests and every one is gone from the base), and group the rest by owed list.
pub fn triage_backlog(d: &Arc<Daemon>) -> Triage {
    let settled = settle_debts(d);
    let mut t = Triage {
        settled,
        ..Default::default()
    };
    let rows = d.store.debts(None, true).unwrap_or_default();
    let mut groups: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
    for row in rows {
        let gone = (|| {
            let owed = owed_tests(&row.owed);
            let only_tests = !owed.is_empty() && row.owed.lines().all(|l| l.starts_with("test:"));
            if !only_tests {
                return None;
            }
            let p = d.project(d.project_id_by_name(&row.project)?)?.clone();
            let tip = base_tip(&p)?;
            debt_landed(d, &p, &row, &tip)?;
            tests_gone(&p, &tip, &owed).then_some(())
        })();
        if gone.is_some() {
            let how = "moot: every test this debt owes is gone from the base".to_string();
            if d.store.moot_debt(row.id, now_ms(), &how).unwrap_or(false) {
                t.moot.push(row.id);
                continue;
            }
        }
        let key = if row.owed.is_empty() {
            row.scope.clone()
        } else {
            row.owed.lines().collect::<Vec<_>>().join(", ")
        };
        groups.entry(key).or_default().push(row.id);
    }
    t.open = groups.into_iter().collect();
    t
}

/// Settle a `tests:list` debt (decision 2806): a green full test (the nightly or a whole batch)
/// of a commit that holds the task's landed commit ran the deferred tests with everything else.
/// A red leaves the debt open: the red run files its fix through the nightly red path, and the
/// next green of a base that holds the fix pays it. Returns whether it was paid.
pub fn settle_tests_list(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
) -> bool {
    let Some(tip) = base_tip(p) else {
        return false;
    };
    let Some(landed) = debt_landed(d, p, row, &tip) else {
        return false;
    };
    let Some(schedule) = crate::whole_every::schedule_of(p) else {
        return false;
    };
    let rows: Vec<(String, String)> = d
        .store
        .full_tests(&p.id, &schedule)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.commit, r.verdict))
        .collect();
    let Some(proof) =
        crate::impact_brake::settled_by(&rows, &landed, &|a, b| is_anc(&p.path, a, b))
    else {
        return false;
    };
    let how = format!(
        "{proof} (base holds the task's commit {})",
        &landed[..landed.len().min(10)]
    );
    d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false)
}

/// Ask the debt-settle loop to look at the open debts: new greens were recorded.
pub fn request_settle(d: &Daemon) {
    d.debt_settle_wake.store(true, Ordering::SeqCst);
}

/// The least time between two passes of the debt-settle loop.
pub(super) const SETTLE_GAP: Duration = Duration::from_secs(120);

/// Settle the open debts on a thread of their own (s2700), after [`request_settle`]. The
/// CI-watch thread records greens and moves on: with hundreds of debts a settling pass took
/// half an hour there, and every project's CI freeze was set and lifted that late.
pub fn spawn_debt_settle(d: &Arc<Daemon>) {
    let mut triaged = false;
    crate::bg::spawn_loop(d, "debt-settle", move |weak| {
        crate::bg::sleep(Duration::from_millis(500));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if !std::mem::replace(&mut triaged, true) {
            // Not with the idle pass off: a test that sets up debts by hand also repairs and
            // settles them by hand, and a pass of this thread running beside its call would
            // leave the call with nothing done (one pass at a time).
            if !d.cfg.debt_interval.is_zero() {
                // Before the first settling, which would read a wrong commit.
                repair_debt_landed(&d);
                let t = triage_backlog(&d);
                tracing::info!(
                    settled = t.settled,
                    moot = t.moot.len(),
                    groups = t.open.len(),
                    "debt backlog triage: {}",
                    t.open
                        .iter()
                        .map(|(k, ids)| format!("[{k}] x{}", ids.len()))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
        }
        if !d.debt_settle_wake.swap(false, Ordering::SeqCst) {
            return true;
        }
        let (closed, skipped) = settle_debts_counting(&d);
        tracing::info!(closed, skipped, "debt-settle pass");
        drop(d);
        crate::bg::sleep(SETTLE_GAP);
        true
    });
}

/// The error of a payment that stopped waiting because its daemon is shutting down or its debt
/// was closed by another path. The debt stays as it was; it is not marked tried.
pub const PAY_CANCELLED: &str = "cancelled: the debt was closed or the daemon is shutting down";

/// Whether a payment of `debt` should keep waiting: the daemon runs and the debt is still open.
pub fn debt_wait_goes_on(d: &Daemon, debt: u64) -> bool {
    if d.is_shutting_down() {
        return false;
    }
    match d.store.debt(debt) {
        Ok(row) => row.is_some_and(|x| x.status == "open"),
        Err(_) => true,
    }
}

/// The names of the suites a debt of `scope` owes under `def` and the landing `tier`.
pub fn debt_suite_names_in(def: &Definition, tier: &[String], scope: &str) -> Vec<String> {
    debt_suites(def, tier, scope)
        .into_iter()
        .map(|s| s.name)
        .collect()
}

/// The names of the suites a debt of `scope` owes, from the definition in force now (empty for a
/// scope that runs no suite, such as `ci:`).
pub fn debt_suite_names(d: &Daemon, pid: ProjectId, scope: &str) -> Vec<String> {
    let def = d.current_def(pid);
    debt_suites(&def, &landing_tier(d, pid), scope)
        .into_iter()
        .map(|s| s.name)
        .collect()
}

/// A debt's suites run as at most `debt_units` shards; the shard lists are made from `shards`.
pub(super) fn cap_debt_shards(suites: &mut [Suite], debt_units: u32) {
    for s in suites.iter_mut() {
        s.shards = s.shards.min(debt_units.max(1));
    }
}

/// `[remote_runs] debt_units` when a project has no `[remote_runs]`.
pub(super) const DEFAULT_DEBT_UNITS: u32 = crate::sched::DEFAULT_DEBT_CAP_UNITS;

/// The rank of a debt payment or ledger re-run: the debts band, behind all task work. While its
/// project is frozen on the entries a re-run would lift (`frozen`), the landing band instead,
/// ahead of task checks, oldest entry (`at`) first (#2978).
pub fn debt_rank(frozen: bool, at: u64, id: u64) -> mason_scheduler::Rank {
    let rank = mason_scheduler::Rank::new(false, 0, 0, at, id, false);
    if frozen {
        rank.landing()
    } else {
        rank.debt()
    }
}

/// Hold what the definition's test step `uses` (`compile` and `test-suite` for MASON) while a
/// debt runs, ranked in the debts band (behind all task work), so a payment queues like a
/// test step and never runs beside a full set of them, nor ahead of any task (#835). Nothing to hold gives `Ok(None)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn hold_for_debt(
    d: &Arc<Daemon>,
    def: &Definition,
    project: &str,
    task: TaskId,
    debt: u64,
    at: u64,
    suite: Option<&Suite>,
    debt_units: u32,
    what: &str,
    frozen: bool,
    goes_on: &dyn Fn() -> bool,
    as_task: Option<mason_scheduler::Rank>,
) -> Result<Option<crate::sched::Lease>, String> {
    let Some(step) = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
    else {
        return Ok(None);
    };
    let needs = needs_of(&step.uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    // A payment that runs on GitHub holds runner pool units, not this machine's slots (#761).
    let mut _waiting = None;
    // The units are those of the jobs the debt's suite starts (#818).
    let pooled = match suite {
        Some(s) => crate::remote::suite_pool_needs(d, project, Some(task), &needs, s, false),
        None => crate::remote::pool_needs(d, project, &needs, Some(task)),
    };
    // A repay task's run is task work: its wait is labelled as the task's, and it holds no share
    // of the `gha-debt` cap (#3233).
    let task_work = as_task.is_some();
    let needs = match pooled {
        Some(n) => {
            let (kind, owner) = if task_work {
                let name = suite.map_or("", |s| s.name.as_str());
                let units = n.amounts.get(mason_scheduler::GHA).copied().unwrap_or(0);
                (
                    format!("repay #{debt}: {name} waiting for {units} runners"),
                    format!("repay #{debt}"),
                )
            } else {
                ("debt payment".to_string(), format!("debt #{}", task.0))
            };
            _waiting = Some(crate::remote_runs::waiting(d, task.0, &kind, &owner));
            n
        }
        None => needs,
    };
    // Debt payments together hold at most `debt_units` runner units: each asks for its `gha`
    // units from the `gha-debt` pool too, which has that size.
    let mut needs = needs;
    if let (false, Some(g)) = (task_work, needs.amounts.get(mason_scheduler::GHA).copied()) {
        d.broker
            .set_pool_units(mason_scheduler::GHA_DEBT, debt_units);
        needs
            .amounts
            .insert(mason_scheduler::GHA_DEBT.to_string(), g.min(debt_units));
    }
    if needs.amounts.keys().any(|n| n.starts_with("device:")) {
        d.targets.declare_all(d);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:")
            && !name.starts_with("device:")
            && name != mason_scheduler::GHA_DEBT
        {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
    }
    // The debts band: behind all task work, the landing band and every step, oldest first.
    // A repay task's payment is task work: it takes the rank of the task's test step.
    let rank = as_task.unwrap_or_else(|| debt_rank(frozen, at, debt));
    let place = if task_work {
        "as task work"
    } else if frozen {
        "ahead of task work: its project is frozen"
    } else {
        "behind task work"
    };
    // Beside: the task may still hold a step's own request (a debt paid by hand).
    d.broker
        .acquire_beside(
            task,
            &format!("{what} ({place})"),
            rank,
            needs,
            goes_on,
            &mut |_| {},
        )
        .map(Some)
        .map_err(|_| PAY_CANCELLED.to_string())
}

/// The path-and-module words of red tests: every `::`, `.` or `/` segment but the last of each
/// name, with `-` read as `_`, three characters or more.
pub(super) fn red_modules(tests: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in tests {
        let segs: Vec<&str> = t.split(['/', '.']).flat_map(|x| x.split("::")).collect();
        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
            let seg = seg.trim().replace('-', "_");
            if seg.len() >= 3 && !out.contains(&seg) {
                out.push(seg);
            }
        }
    }
    out
}

/// Whether a file in `files` (one path per line) has a path component, extension off, named
/// like one of the `modules`.
pub(super) fn touches_modules(files: &str, modules: &[String]) -> bool {
    files.lines().any(|f| {
        f.split(['/', '.'])
            .map(|c| c.replace('-', "_"))
            .any(|c| modules.contains(&c))
    })
}

/// Whether the suite's last red record keeps it from running for debts at `tip`: yes at the
/// base it was red at; at a later one only until a landing touched a module of the red tests or
/// `debt_red_backoff` has passed (#774).
pub(super) fn red_blocks(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    suite: &str,
    tip: &str,
    now: u64,
) -> bool {
    let Ok(Some((base, tests, at))) = d.store.suite_red(&p.id, suite) else {
        return false;
    };
    if now.saturating_sub(at) >= d.cfg.debt_red_backoff.as_millis() as u64 {
        return false;
    }
    if base == tip {
        return true;
    }
    let modules = red_modules(&tests);
    if modules.is_empty() {
        return true;
    }
    match git::run(&p.path, &["diff", "--name-only", &base, tip]) {
        Ok(files) => !touches_modules(&files, &modules),
        // A base that cannot be compared with is no reason to hold the suite back.
        Err(_) => false,
    }
}

/// Mark every open debt of the project that needs `suite` as tried: the suite was red on
/// `tests` (empty: the red named none). A debt whose last `debt_red_stop` runs failed on the
/// same tests stops being retried (#2359); `stuck_debts` raises the one attention line.
pub fn mark_tried_covering(d: &Arc<Daemon>, project: &str, suite: &str, tests: &[String]) {
    let Some(pid) = d.project_id_by_name(project) else {
        return;
    };
    let (def, tier) = (d.current_def(pid), landing_tier(d, pid));
    for row in d.store.debts(None, true).unwrap_or_default() {
        if row.project == project
            && !row.scope.starts_with("ci:")
            && debt_suites(&def, &tier, &row.scope)
                .iter()
                .any(|s| s.name == suite)
        {
            let streak = d.store.debt_red_run(row.id, now_ms(), tests).unwrap_or(0);
            let stop = u64::from(d.cfg.debt_red_stop);
            if stop > 0 && streak >= stop {
                let _ = d.store.set_debt_stuck(row.id, now_ms());
            }
        }
    }
}

/// The open debts the idle pass stopped retrying, as one attention text: the debts and the
/// tests they keep failing on. `None` when there are none.
pub fn stuck_debts_text(d: &Daemon) -> Option<String> {
    let rows: Vec<_> = d
        .store
        .debts(None, true)
        .ok()?
        .into_iter()
        .filter(|r| r.stuck_at > 0)
        .collect();
    if rows.is_empty() {
        return None;
    }
    let mut tests: Vec<String> = rows
        .iter()
        .flat_map(|r| r.red_tests.lines().map(str::to_string))
        .collect();
    tests.sort();
    tests.dedup();
    let more = |n: usize, shown: usize| {
        if n > shown {
            format!(" and {} more", n - shown)
        } else {
            String::new()
        }
    };
    let ids: Vec<String> = rows.iter().take(15).map(|r| format!("#{}", r.id)).collect();
    Some(format!(
        "{} skip debt(s) stopped retrying after {} red runs on the same tests: debts {}{}; tests {}{}",
        rows.len(),
        d.cfg.debt_red_stop,
        ids.join(", "),
        more(rows.len(), 15),
        tests.iter().take(8).cloned().collect::<Vec<_>>().join(", "),
        more(tests.len(), 8)
    ))
}

/// Whether the project's runs go to GitHub (a node uses no `gha` unit) and the `gha` pool has no idle unit: a debt run
/// then waits for the next pass instead of queueing behind every task.
pub(super) fn gha_full(d: &Arc<Daemon>, project: &str) -> bool {
    matches!(
        crate::remote::executor_global(d, project),
        crate::remote::Executor::GitHub { .. }
    ) && d
        .broker
        .limit("gha")
        .is_some_and(|l| d.broker.used("gha") >= l)
}

/// One thing the idle pass may run: a debt to run it for, and which suite of its scope (`None`
/// for a CI debt, which runs as a whole).
pub(super) struct Pick {
    pub(super) row: mason_store::DebtRow,
    pub(super) suite: Option<String>,
    pub(super) tip: String,
}

/// The next suite some open debt needs and that may run now, or `None`. A suite is needed when
/// a landed debt's scope names it and no proof of it is recorded; it may run when it has not run
/// in this pass at this tip and its red record (if any) does not hold it back.
pub(super) fn next_pick(
    d: &Arc<Daemon>,
    ran: &[(String, String, String)],
) -> Option<Result<Pick, ()>> {
    let rows = d.store.debts(None, true).ok()?;
    let now = now_ms();
    for row in rows {
        // The idle pass gave up on it after repeated reds on the same tests (#2359).
        if row.stuck_at > 0 {
            continue;
        }
        let Some(pid) = d.project_id_by_name(&row.project) else {
            continue;
        };
        let Some(p) = d.project(pid).cloned() else {
            continue;
        };
        let Some(tip) = base_tip(&p) else {
            continue;
        };
        let Some(landed) = debt_landed(d, &p, &row, &tip) else {
            continue;
        };
        if row.scope.starts_with("ci:") {
            let key = (row.project.clone(), tip.clone(), row.scope.clone());
            // A CI debt that was tried and failed is tried again after the backoff, as a
            // suite debt is (s1619).
            let backoff = d.cfg.debt_red_backoff.as_millis() as u64;
            let due = row.tried_at == 0 || now.saturating_sub(row.tried_at) >= backoff;
            if due && !ran.contains(&key) {
                return Some(Ok(Pick {
                    row,
                    suite: None,
                    tip,
                }));
            }
            continue;
        }
        let backoff = d.cfg.debt_red_backoff.as_millis() as u64;
        for s in debt_suites(&d.current_def(pid), &landing_tier(d, pid), &row.scope) {
            if suite_settled(d, &p, &row, &s.name, &landed, &tip).is_some() {
                continue;
            }
            let key = (row.project.clone(), tip.clone(), s.name.clone());
            if ran.contains(&key) {
                continue;
            }
            let allowed = match d.store.suite_red(&p.id, &s.name) {
                Ok(Some(_)) => !red_blocks(d, &p, &s.name, &tip, now),
                // No red on record: a debt that was tried waits out the backoff.
                _ => row.tried_at == 0 || now.saturating_sub(row.tried_at) >= backoff,
            };
            if !allowed {
                continue;
            }
            if gha_full(d, &row.project) {
                return Some(Err(()));
            }
            return Some(Ok(Pick {
                suite: Some(s.name.clone()),
                row,
                tip,
            }));
        }
    }
    None
}

/// The id of the debt the idle pass would run next (and which suite of its scope, `None` for a
/// CI debt), without running it. For tests of what is due and what waits out the backoff.
pub fn next_due_debt(d: &Arc<Daemon>) -> Option<(u64, Option<String>)> {
    match next_pick(d, &[])? {
        Ok(p) => Some((p.row.id, p.suite)),
        Err(()) => None,
    }
}

/// No longer scheduled (#3141: [`crate::repay::file_due`] files repay tasks instead); kept as a
/// seam for the tests of the pick and settle rules.
///
/// Run the suites that open debts need, one at a time, as work below every task: only while the
/// compile queue is empty and a slot is free (and, with remote on, the `gha` pool has an idle
/// unit). The pass picks suites, not debts (#774): each suite runs at most once per base tip
/// however many debts of whatever scope need it, [`settle_debts`] then closes every debt the
/// recorded green covers, and a suite that was red is not run again until a landing touched a
/// module of its red tests or `debt_red_backoff` passed. Only debts whose task landed count.
pub fn run_idle_debts(d: &Arc<Daemon>) {
    if d.idle_run.swap(true, Ordering::SeqCst) {
        return;
    }
    struct Reset(Arc<Daemon>);
    impl Drop for Reset {
        fn drop(&mut self) {
            self.0.idle_run.store(false, Ordering::SeqCst);
        }
    }
    let _reset = Reset(d.clone());
    // (project, tip, suite or CI scope) already run in this pass.
    let mut ran: Vec<(String, String, String)> = vec![];
    loop {
        settle_debts(d);
        let c = d.broker.compilation();
        // A limit of 0 means no `compile` pool is declared: nothing to wait for.
        if !c.pending.is_empty() || (c.limit > 0 && c.used >= c.limit) {
            return;
        }
        // Debt payments go to GitHub only when nothing else waits for a runner (#766).
        if d.broker.gha_waiting() > 0 {
            return;
        }
        let Some(Ok(pick)) = next_pick(d, &ran) else {
            return;
        };
        let (row, tip) = (pick.row, pick.tip);
        let unit = pick.suite.clone().unwrap_or_else(|| row.scope.clone());
        ran.push((row.project.clone(), tip, unit.clone()));
        let started = now_ms();
        match pay_with(d, row.id, pick.suite.as_deref()) {
            Ok(m) => tracing::info!(debt = row.id, "idle run: {m}"),
            Err(e) if e == PAY_CANCELLED || e == PAY_YIELDED => {
                tracing::info!(debt = row.id, "idle run: {e}");
                if d.is_shutting_down() || e == PAY_YIELDED {
                    return;
                }
            }
            Err(e) => {
                if pick.suite.is_some() {
                    // The tests this run found red; a record older than the run is not its.
                    let tests = match d.store.suite_red(&row.project, &unit) {
                        Ok(Some((_, t, at))) if at >= started => t,
                        _ => vec![],
                    };
                    mark_tried_covering(d, &row.project, &unit, &tests);
                } else {
                    let _ = d.store.debt_tried(row.id, now_ms());
                }
                tracing::warn!(debt = row.id, "idle run: {e}");
            }
        }
    }
}

/// `*` matches any run of characters; everything else matches itself.
pub(super) fn glob_match(pat: &str, text: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut at = first.len();
    let end = text.len() - last.len();
    for mid in &parts[1..parts.len() - 1] {
        match text[at..end].find(mid) {
            Some(i) => at += i + mid.len(),
            None => return false,
        }
    }
    true
}

/// Look at the open debts once an hour (`debt_interval`), the first time soon after start: close
/// those a green covers and file repay tasks for those still open `repay_after` after landing.
pub fn spawn_debts(d: &Arc<Daemon>) {
    let every = d.cfg.debt_interval;
    // A zero interval turns the idle pass off (a test that pays by hand).
    if every.is_zero() {
        return;
    }
    // The debt share follows the clock and the queue, so it is handed to the scheduler every
    // minute (#3301); the debts themselves are looked at every `debt_interval`.
    let tick = every.min(Duration::from_secs(60));
    let mut first = true;
    let mut last: Option<std::time::Instant> = None;
    crate::bg::spawn_loop(d, "debts", move |weak| {
        crate::bg::sleep(tick);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        crate::repay::apply_share(&d);
        let due = last.is_none_or(|t| t.elapsed() >= every);
        if first || due {
            first = false;
            last = Some(std::time::Instant::now());
            // The idle pass is retired (#3141): debts a day old get a repay task instead.
            settle_debts(&d);
            crate::repay::file_due(&d);
        }
        true
    });
}

/// Pay a debt by running the skipped suite on the base branch's tip. Green
/// pays it; red leaves it open and says why.
/// The debts a run is paying now, for the landing view's debt state (#1568), by daemon and debt
/// id: debt ids start at 1 in every store, so daemons sharing one process (the `it` tests) must not
/// see each other's payments.
pub(super) static PAYING: std::sync::Mutex<std::collections::BTreeSet<(usize, u64)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn daemon_key(d: &Daemon) -> usize {
    std::ptr::from_ref(d) as usize
}

/// Whether a run of this daemon is paying this debt now.
pub fn debt_running(d: &Daemon, id: u64) -> bool {
    PAYING
        .lock()
        .is_ok_and(|g| g.contains(&(daemon_key(d), id)))
}

/// Marks a debt as being paid until dropped.
pub(super) struct Paying((usize, u64));

impl Paying {
    fn mark(d: &Daemon, id: u64) -> Paying {
        let key = (daemon_key(d), id);
        if let Ok(mut g) = PAYING.lock() {
            g.insert(key);
        }
        Paying(key)
    }
}

impl Drop for Paying {
    fn drop(&mut self) {
        if let Ok(mut g) = PAYING.lock() {
            g.remove(&self.0);
        }
    }
}

/// The error of a payment whose run was stopped to let waiting work through: not a result, the
/// debt stays open and is not marked tried.
pub const PAY_YIELDED: &str = "stopped to let waiting work through; the debt stays open";

/// A debt payment's or ledger re-run's stop flag, by the id prefix of its runs.
pub(super) struct YieldEntry {
    pub(super) prefix: String,
    pub(super) debt: u64,
    pub(super) flag: Arc<std::sync::atomic::AtomicBool>,
}

pub(super) static YIELDABLE: std::sync::Mutex<Vec<YieldEntry>> = std::sync::Mutex::new(Vec::new());

/// Debts whose run was stopped for waiting work, and what it gave way to, until they run again.
pub(super) static YIELDED: std::sync::Mutex<std::collections::BTreeMap<u64, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Registers the stop flag of a run's debt until dropped.
pub(super) struct Yieldable(String);

impl Yieldable {
    pub(super) fn new(prefix: &str, debt: u64) -> (Yieldable, Arc<std::sync::atomic::AtomicBool>) {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Ok(mut g) = YIELDABLE.lock() {
            g.push(YieldEntry {
                prefix: format!("{prefix}-"),
                debt,
                flag: flag.clone(),
            });
        }
        if debt > 0 {
            if let Ok(mut g) = YIELDED.lock() {
                g.remove(&debt);
            }
        }
        (Yieldable(format!("{prefix}-")), flag)
    }
}

impl Drop for Yieldable {
    fn drop(&mut self) {
        if let Ok(mut g) = YIELDABLE.lock() {
            g.retain(|e| e.prefix != self.0);
        }
    }
}

/// Tell the run `key` (the id of a GitHub run of a debt payment or ledger re-run of this
/// daemon) to stop for the request `to`; its payment then ends with [`PAY_YIELDED`]. `false`:
/// no payment of this daemon owns the run.
pub fn yield_run(key: &str, to: &str) -> bool {
    let Ok(g) = YIELDABLE.lock() else {
        return false;
    };
    let Some(e) = g.iter().find(|e| key.starts_with(&e.prefix)) else {
        return false;
    };
    e.flag.store(true, Ordering::SeqCst);
    if e.debt > 0 {
        if let Ok(mut y) = YIELDED.lock() {
            y.insert(e.debt, to.to_string());
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn yield_test_register(
    prefix: &str,
    debt: u64,
) -> (impl Drop, Arc<std::sync::atomic::AtomicBool>) {
    Yieldable::new(prefix, debt)
}

/// Has the run `key` been told to stop, and not ended yet?
pub fn yield_pending(key: &str) -> bool {
    YIELDABLE.lock().is_ok_and(|g| {
        g.iter()
            .any(|e| key.starts_with(&e.prefix) && e.flag.load(Ordering::SeqCst))
    })
}

/// What the debt's last run was stopped for, while it has not run again.
pub fn debt_yielded(debt: u64) -> Option<String> {
    YIELDED.lock().ok().and_then(|g| g.get(&debt).cloned())
}

/// Starts the error of a repay run whose suites ended only in scripts that never started.
pub const PAY_UNFINISHED: &str = "unfinished:";

/// Starts the error of a repay run whose only non-green suites named no failure but flaky or
/// quarantined tests: no code change can satisfy it, so the debt stays open, unpaid.
pub const PAY_FLAKY: &str = "flaky-only:";

/// The names a suite set aside, when that is all that keeps it from green: a cut-off run whose
/// failures were all flaky or quarantined. A finished one is [`paid_on_rerun_or_quarantine`]'s.
fn set_aside_only(run: &SuiteRun) -> Option<&str> {
    match run {
        SuiteRun::Product {
            feedback, failing, ..
        } if failing.is_empty() => feedback
            .split("Last output of `")
            .next()?
            .lines()
            .find_map(|l| l.strip_prefix(SET_ASIDE_ONLY)),
        SuiteRun::Done {
            outcome: SuiteOutcome::Excused,
            notes,
            ..
        } => notes.iter().find_map(|n| n.strip_prefix(SET_ASIDE_ONLY)),
        _ => None,
    }
}

/// What a repay run records, per tree, for a suite that passed (kept across a restart).
fn repay_credit_key(s: &Suite) -> String {
    format!("repay:{}:{}", s.name, s.command)
}

/// Whether a note's text (after its `<suite>: `) only says where or how the suite ran, and gives no
/// verdict: the notes `run_suite` adds for a remote or resumed run, and a reused baseline.
fn informational(text: &str) -> bool {
    [
        "ran on GitHub (",
        "ran on node ",
        "split ",
        "result kept from before the restart (",
        "lost host after ",
        "baseline reused from ",
    ]
    .iter()
    .any(|p| text.starts_with(p))
        || text.contains(" test executables had finished green in the cut-off run")
}

/// A red run's first feedback line, past the `(<suite>: ran on ...)` line of a remote run.
fn verdict_line(feedback: &str) -> Option<&str> {
    feedback.lines().find(|l| {
        !l.strip_prefix('(')
            .and_then(|l| l.strip_suffix(')'))
            .and_then(|l| l.split_once(": "))
            .is_some_and(|(_, t)| informational(t))
    })
}

/// The notes that excuse a failure (`<suite>: excused, <why>: <tests>`). The others beside them
/// only say where the suite ran or what it took from an earlier run, and decide nothing.
fn excusals(notes: &[String]) -> impl Iterator<Item = &String> {
    notes.iter().filter(|n| n.contains(": excused, "))
}

/// How many scripts a red suite's notes excuse as failing at the base, when every excusal is of
/// that kind and every name excused is a script that never started (`not run: out of time`); 0
/// otherwise.
fn only_unrun_excused(notes: &[String]) -> usize {
    let mut names: Vec<String> = vec![];
    for n in excusals(notes) {
        let Some((_, rest)) = n.split_once(evidence::BASE_EXCUSED_MARK) else {
            return 0;
        };
        let Some((_, list)) = rest.split_once("): ") else {
            return 0;
        };
        names.extend(
            list.split(" Fix: ")
                .next()
                .unwrap_or("")
                .split(", ")
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        );
    }
    unrun_only(&names)
}

/// A suite that is not green but owes nothing a code change could pay: every failure passed on a
/// rerun (`Flaky`), or every failure is quarantined. Base-excused and timeout excusals are not.
/// An excused run says why in one note; the others (tests reused, where it ran) excuse nothing.
fn paid_on_rerun_or_quarantine(outcome: &SuiteOutcome, notes: &[String]) -> bool {
    match outcome {
        SuiteOutcome::Flaky => true,
        SuiteOutcome::Excused => {
            // Prior passes and runner location are separate notes. Require a
            // quarantine and reject any other excusal, including base and timeout.
            let mut quarantined = false;
            for note in notes {
                if let Some((_, reason)) = note.split_once(": excused, ") {
                    match reason.strip_prefix("quarantined: ") {
                        Some(names) if !names.trim().is_empty() => quarantined = true,
                        _ => return false,
                    }
                }
            }
            quarantined
        }
        _ => false,
    }
}

const QUARANTINE_NOTE: &str = ": excused, quarantined: ";

fn names_after(notes: &[String], marker: &str) -> Vec<String> {
    let mut v: Vec<String> = notes
        .iter()
        .filter_map(|n| n.split_once(marker).map(|(_, l)| l))
        .flat_map(|l| l.split(", "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Tests a run saw fail and then pass on a rerun.
fn flaky_names(notes: &[String]) -> Vec<String> {
    let mut v = names_after(notes, "flaky, passed on an immediate rerun: ");
    v.extend(names_after(notes, "flaky, passed on an in-place rerun: "));
    v.sort();
    v.dedup();
    v
}

/// Tests a run excused because they are quarantined.
fn quarantined_names(notes: &[String]) -> Vec<String> {
    names_after(notes, QUARANTINE_NOTE)
}

/// Keep of `suites` only those the owed list names (`suite:` lines; a name no longer in the
/// definition is dropped), and run the exit-scripts suite on the `exit:` scripts alone. An empty
/// or unreadable list leaves the scope as it is.
pub(super) fn narrow_to_owed(suites: &mut Vec<Suite>, owed: &str) {
    let lines = |kind: &str| -> Vec<String> {
        owed.lines()
            .filter_map(|l| l.trim().strip_prefix(kind)?.strip_prefix(':'))
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect()
    };
    let names = lines("suite");
    if !names.is_empty() {
        suites.retain(|s| names.contains(&s.name));
    }
    let exits: Vec<String> = lines("exit")
        .into_iter()
        .filter(|i| is_script_id(i))
        .collect();
    if !exits.is_empty() {
        let paths: Vec<String> = exits
            .iter()
            .map(|i| format!("scripts/exit/{i}.sh"))
            .collect();
        for s in suites.iter_mut().filter(|s| is_exit_runner(s)) {
            *s = narrowed_exit_step(s, &paths);
        }
    }
}

/// The paths the merge that brought `landed` into `tip` changed (its diff against the first
/// parent); `landed` itself when it is a merge.
fn landing_paths(repo: &std::path::Path, landed: &str, tip: &str) -> Option<Vec<String>> {
    let parents = git::run(repo, &["rev-list", "--parents", "-n", "1", landed]).ok()?;
    let merge = if parents.split_whitespace().count() > 2 {
        landed.to_string()
    } else {
        let out = git::run(
            repo,
            &[
                "log",
                "--first-parent",
                "--merges",
                "--ancestry-path",
                "--reverse",
                "--format=%H",
                &format!("{landed}..{tip}"),
            ],
        )
        .ok()?;
        out.lines().next()?.trim().to_string()
    };
    if merge.is_empty() {
        return None;
    }
    crate::definition_selection::diff_paths(repo, &[&format!("{merge}^1"), &merge]).ok()
}

/// What an old debt (one with no owed list) owes, worked out from its task's landing diff.
fn owed_from_landing(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    def: &Definition,
) -> Option<String> {
    let tip = base_tip(p)?;
    let landed = debt_landed(d, p, row, &tip)?;
    let paths = landing_paths(&p.path, &landed, &tip)?;
    if paths.is_empty() {
        return None;
    }
    Some(owed_list(def, &row.scope, Some(&paths), &[]))
}

pub fn pay(d: &Arc<Daemon>, debt: u64) -> Result<String, String> {
    pay_with(d, debt, None)
}

/// [`pay`], or with `only` set, run just that one suite of the debt's scope on the tip: what the
/// idle pass does, so a suite runs once however many debts need it. A green is recorded for the
/// base and closes the debts it covers through [`settle_debts`]; a red is recorded in `suite_red`.
pub(super) fn pay_with(d: &Arc<Daemon>, debt: u64, only: Option<&str>) -> Result<String, String> {
    pay_inner(d, debt, only, None)
}

/// A repay task's payment of its debt (`crate::repay`): the debt's suites run as task work, at the
/// rank of the task's test step, never stopped for waiting work and not behind other payments.
pub struct RepayRun {
    pub task: TaskId,
    pub rank: mason_scheduler::Rank,
    /// The commit to run on: the task's branch once an agent fixed something; the base tip when
    /// `None`.
    pub rev: Option<String>,
    /// Run the suites anew instead of reattaching to the last run's answer.
    pub again: bool,
}

/// Pay `debt` for the repay task of `run`. A red run is an `Err` that names the failing tests.
pub fn pay_repay(d: &Arc<Daemon>, debt: u64, run: &RepayRun) -> Result<String, String> {
    pay_inner(d, debt, None, Some(run))
}

fn pay_inner(
    d: &Arc<Daemon>,
    debt: u64,
    only: Option<&str>,
    repay: Option<&RepayRun>,
) -> Result<String, String> {
    let row = d
        .store
        .debt(debt)
        .map_err(|e| e.to_string())?
        .ok_or("no such debt")?;
    if row.status == "waived" {
        return Ok("already waived".into());
    }
    if row.status != "open" {
        return Ok("already paid".into());
    }
    let _paying = Paying::mark(d, row.id);
    let pid = d
        .project_id_by_name(&row.project)
        .ok_or("its project is gone")?;
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    if row.scope.starts_with("ci:") {
        return pay_ci(d, &row, &p);
    }
    // A debt that owes only deleted scripts is closed without a run, or a wait for one.
    if let Some(how) = deleted_scripts_moot(d, &p, &row) {
        d.store
            .moot_debt(debt, now_ms(), &how)
            .map_err(|e| e.to_string())?;
        return Ok(format!("closed as {how}"));
    }
    let mut suites = debt_suites(&def, &landing_tier(d, pid), &row.scope);
    if let Some(name) = only {
        suites.retain(|s| s.name == name);
    }
    // A repay pays only what the skip left owed (an old debt: what its task's landing touched).
    let owed = if repay.is_some() && row.owed.trim().is_empty() {
        owed_from_landing(d, &p, &row, &def).unwrap_or_default()
    } else {
        row.owed.clone()
    };
    if repay.is_some() {
        narrow_to_owed(&mut suites, &owed);
    }
    if suites.is_empty() {
        return Err("the debt's suite no longer exists in the definition".into());
    }
    // A debt never waits for more runner units than `debt_units`: a sharded suite runs as at
    // most that many shards, and its shard lists are made for that many.
    let debt_units =
        crate::remote::remote_cfg(d, &row.project).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    // A repay task is task work: its suites keep their own shards.
    if repay.is_none() {
        cap_debt_shards(&mut suites, debt_units);
    }
    // One payment at a time in this daemon. The wait ends when the daemon shuts down or the
    // debt is closed meanwhile; there is no fixed timeout.
    let _one = if repay.is_some() {
        None
    } else {
        Some(loop {
            match d.paying.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if d.is_shutting_down() {
                        return Err(PAY_CANCELLED.into());
                    }
                    // Another payment may have settled this one while it waited.
                    if d.store
                        .debt(debt)
                        .map_err(|e| e.to_string())?
                        .is_some_and(|x| x.status != "open")
                    {
                        return Err(PAY_CANCELLED.into());
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
    };
    // Another payment may have settled this one while it waited.
    if d.store
        .debt(debt)
        .map_err(|e| e.to_string())?
        .is_some_and(|x| x.status != "open")
    {
        return Ok("already paid".into());
    }
    // The runner units are those of the suite that runs: the first suite's are held here, and
    // each later suite gives them back and asks for its own (#3391).
    let hold_for = |s: Option<&Suite>| {
        hold_for_debt(
            d,
            &def,
            &row.project,
            repay.map_or(TaskId(row.task), |r| r.task),
            debt,
            row.at,
            s,
            debt_units,
            &format!("debt #{debt}"),
            false,
            &|| debt_wait_goes_on(d, debt),
            repay.map(|r| r.rank),
        )
    };
    let mut lease = hold_for(suites.first())?;
    let mut held_for: Option<usize> = Some(0);
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()]).map_err(|e| e.to_string())?;
    let tip = tip.trim().to_string();
    // Owed scripts since deleted from the base are not run (decision 3481). What is left is all
    // this payment runs, whichever one suite was asked for, and pays the debt itself.
    let live = live_owed(&p, &tip, &owed);
    let mut only = only;
    if !live.dropped.is_empty() {
        if let Some(how) = only_deleted_scripts(&def, &p.base, &live) {
            d.store
                .moot_debt(debt, now_ms(), &how)
                .map_err(|e| e.to_string())?;
            return Ok(format!("closed as {how}"));
        }
        only = None;
        suites = debt_suites(&def, &landing_tier(d, pid), &row.scope);
        narrow_to_live(&mut suites, &live);
        if suites.is_empty() {
            return Err(format!(
                "still owed: with the deleted scripts dropped, only tests are left, which later greens settle ({})",
                live.dropped.join(", ")
            ));
        }
        if repay.is_none() {
            cap_debt_shards(&mut suites, debt_units);
        }
        // The units held were for the suites as they were.
        drop(lease.take());
        held_for = None;
    }
    // What the run checks out: the base's tip, or a repay task's fixed branch.
    let run_rev = repay
        .and_then(|r| r.rev.clone())
        .unwrap_or_else(|| tip.clone());
    let dir = match repay {
        Some(r) => d.cfg.task_dir(r.task.0).join(format!("repay-{debt}")),
        None => d.cfg.task_dir(row.task).join(format!("debt-{debt}")),
    };
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &[
                "worktree",
                "add",
                "--detach",
                &wt.to_string_lossy(),
                &run_rev,
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_own_checkout(&def, &wt) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        return Err(e);
    }
    // A repay task is task work: nothing registers it to be stopped for waiting work.
    let (_yieldable, yield_flag) = if repay.is_some() {
        (None, Arc::new(std::sync::atomic::AtomicBool::new(false)))
    } else {
        let (y, f) = Yieldable::new(&format!("debt{debt}"), debt);
        (Some(y), f)
    };
    let mut who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: if repay.is_some() {
            format!("repay{debt}")
        } else {
            format!("debt{debt}")
        },
        sink: None,
        env: vec![],
        trust_base: true,
        fresh: false,
        candidate: false,
        credit: true,
        members: Members::default(),
        reuse: None,
        stop: Some(yield_flag.clone()),
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover {
            giver: lease.as_ref().map(|l| l.giver()),
            runners: lease.as_ref().and_then(|l| l.granted_runners()),
            ..Cover::default()
        },
        local_passes: false,
    };
    let tree_hash = git::run(&wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())?;
    let tree = Tree {
        tree: tree_hash,
        base: tip.clone(),
    };
    let mut verdicts = vec![];
    let mut all_green = true;
    // The tests a red run named, for the backoff (#774).
    let mut red_tests: Vec<String> = vec![];
    // Tests a run excused as also failing at the merge base (named only in its note).
    let mut excused_tests: Vec<String> = vec![];
    let mut red_suite: Option<String> = None;
    let mut flaked: Vec<String> = vec![];
    let mut quarantined: Vec<String> = vec![];
    let mut network: Option<String> = None;
    // A suite of a repay run that ended only in scripts that never started (out of time).
    let mut unfinished: Option<String> = None;
    // A suite of a repay run that set aside only flaky or quarantined tests (names them).
    let mut flaky_only: Option<String> = None;
    for (si, s) in suites.iter().enumerate() {
        // A repay keeps what an earlier attempt proved on this very tree: a restart goes on at
        // the first suite not yet green.
        let credit_key = repay_credit_key(s);
        if repay.is_some()
            && matches!(
                d.store.command_run(&tree.tree, &credit_key),
                Ok(Some((true, _, _)))
            )
        {
            verdicts.push(format!(
                "{}: green on this exact tree in an earlier attempt",
                s.name
            ));
            continue;
        }
        if held_for != Some(si) {
            // Give back the earlier suite's units, then ask for this suite's own.
            drop(lease.take());
            lease = match hold_for(Some(s)) {
                Ok(l) => l,
                Err(e) => {
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    git::remove_worktree(&p.path, &wt);
                    return Err(e);
                }
            };
            held_for = Some(si);
            who.cover.giver = lease.as_ref().map(|l| l.giver());
            who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
        }
        // A run made again after a flaky-only one must not reattach to it (#3534).
        if repay.is_some_and(|r| r.again) {
            super::run::forget_attempts(&who, &s.name);
        }
        let r = run_suite(&who, &p.path, &lock, &def, s, &wt, &tree, &mut |_| {});
        match r {
            r if repay.is_some() && set_aside_only(&r).is_some() => {
                // Not paid, but nothing for develop to fix either.
                all_green = false;
                let why = format!("{}: {}", s.name, set_aside_only(&r).unwrap_or_default());
                verdicts.push(why.clone());
                flaky_only.get_or_insert(why);
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven | SuiteOutcome::Reused,
                results,
                notes,
            } => {
                // A deferred debt runs on the base branch's tip: what passed there is proven.
                if let Some(r) = &results {
                    lift_proven(d, &s.name, r);
                }
                if repay.is_some() {
                    let _ = d.store.put_command_run(
                        &tree.tree,
                        &credit_key,
                        true,
                        "repay",
                        &[],
                        now_ms(),
                    );
                }
                verdicts.push(notes.join("; "))
            }
            SuiteRun::Done { outcome, notes, .. }
                if paid_on_rerun_or_quarantine(&outcome, &notes) =>
            {
                // Flaky (already recorded) or quarantined: nothing a code change could fix.
                flaked.extend(flaky_names(&notes));
                quarantined.extend(quarantined_names(&notes));
                if repay.is_some() {
                    let _ = d.store.put_command_run(
                        &tree.tree,
                        &credit_key,
                        true,
                        "repay",
                        &[],
                        now_ms(),
                    );
                }
                verdicts.push(notes.join("; "));
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Warned,
                notes,
                ..
            } => {
                // Not paid for the tests that failed, but nothing a code change is owed for.
                all_green = false;
                let why = notes.join("; ");
                verdicts.push(why.clone());
                flaky_only.get_or_insert(why);
            }
            SuiteRun::Done { notes, .. } if repay.is_some() && only_unrun_excused(&notes) > 0 => {
                // The same scripts never started at the base either: unfinished, not red.
                all_green = false;
                unfinished.get_or_insert(format!(
                    "{}: {} script(s) never started (out of time), none that ran failed",
                    s.name,
                    only_unrun_excused(&notes)
                ));
                verdicts.push(notes.join("; "));
            }
            SuiteRun::Done { notes, .. } => {
                all_green = false;
                red_suite.get_or_insert(s.name.clone());
                for n in &notes {
                    if let Some((_, rest)) = n.split_once(evidence::BASE_EXCUSED_MARK) {
                        if let Some((_, list)) = rest.split_once("): ") {
                            excused_tests.extend(
                                list.split(" Fix: ")
                                    .next()
                                    .unwrap_or("")
                                    .split(", ")
                                    .map(|t| t.trim().to_string())
                                    .filter(|t| !t.is_empty()),
                            );
                        }
                    }
                }
                verdicts.push(notes.join("; "));
            }
            SuiteRun::Product {
                feedback, failing, ..
            } if repay.is_some() && unrun_only(&failing) > 0 => {
                // Scripts that never started are no failure: nothing to fix, nothing red.
                all_green = false;
                let n = unrun_only(&failing);
                unfinished.get_or_insert(format!(
                    "{}: {n} script(s) never started (out of time), none that ran failed",
                    s.name
                ));
                verdicts.push(verdict_line(&feedback).unwrap_or("unfinished").to_string());
            }
            SuiteRun::Product {
                feedback, failing, ..
            } => {
                all_green = false;
                red_suite.get_or_insert(s.name.clone());
                red_tests.extend(failing);
                verdicts.push(verdict_line(&feedback).unwrap_or("red").to_string());
            }
            SuiteRun::Network { line, .. } => {
                all_green = false;
                network = Some(network_reason(&s.name, &line));
                break;
            }
            SuiteRun::Gone => all_green = false,
        }
    }
    drop(lease);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    // Stopped for waiting work and nothing red came first: no result, the debt stays open and
    // is not marked tried.
    if yield_flag.load(Ordering::SeqCst) && red_suite.is_none() {
        return Err(PAY_YIELDED.into());
    }
    if let Some(name) = &red_suite {
        let _ = d
            .store
            .put_suite_red(&row.project, name, &tip, &red_tests, now_ms());
    } else if let Some(why) = network {
        // Neither paid nor red: it is tried again, as a run that could not start is.
        return Err(why);
    } else if let Some(why) = flaky_only.filter(|_| unfinished.is_none()) {
        return Err(format!(
            "{PAY_FLAKY} {why}; the debt stays open and the suites already green are kept"
        ));
    } else if let Some(why) = unfinished {
        // Out of time is no red: the debt stays open, and what passed is kept for the next run.
        return Err(format!(
            "{PAY_UNFINISHED} {why}; the debt stays open and the suites already green are kept"
        ));
    }
    if all_green {
        for s in &suites {
            let _ = d.store.clear_suite_red(&row.project, &s.name);
        }
    }
    let _ = who.project;
    // Tests a green run skipped as known red at this tip. A debt whose own task touched one of
    // them is not paid by a run that never ran it (s476).
    let mut skipped_at_tip: Vec<String> = vec![];
    if all_green {
        for s in &suites {
            let skips = d
                .store
                .suite_skip_green_bases(&row.project, &s.name)
                .unwrap_or_default();
            if let Some((_, sk)) = skips.into_iter().find(|(b, _)| *b == tip) {
                skipped_at_tip.extend(sk);
            }
        }
        if let Some(landed) = debt_landed(d, &p, &row, &tip) {
            if let Some(t) = task_touched(&p, &landed, &tip, &skipped_at_tip) {
                let _ = d.store.debt_tried(debt, now_ms());
                return Err(format!(
                    "still owed: the task touched `{t}`, which the run skipped as known red"
                ));
            }
        }
    }
    if all_green && only.is_some() {
        // The green is recorded for the tip; every debt it covers closes in `settle_debts`.
        return Ok(format!("suite green at {}", &tip[..tip.len().min(10)]));
    }
    if all_green {
        let mut how = match repay {
            Some(r) if r.rev.is_some() => format!(
                "green when run by repay task #{} on its fixed branch at {} (base {})",
                r.task.0,
                &run_rev[..run_rev.len().min(10)],
                &tip[..tip.len().min(10)]
            ),
            Some(r) => format!(
                "green when run by repay task #{} on {} at {}",
                r.task.0,
                p.base_ref(),
                &tip[..tip.len().min(10)]
            ),
            None => format!(
                "green when run on {} at {}",
                p.base_ref(),
                &tip[..tip.len().min(10)]
            ),
        };
        if !skipped_at_tip.is_empty() {
            skipped_at_tip.sort();
            skipped_at_tip.dedup();
            how.push_str(&format!(
                ", with known-red tests skipped: {}",
                skipped_at_tip.join(", ")
            ));
        }
        flaked.sort();
        flaked.dedup();
        if !flaked.is_empty() {
            how.push_str(&format!(
                ", with flaky tests that passed on a rerun: {}",
                flaked.join(", ")
            ));
        }
        quarantined.sort();
        quarantined.dedup();
        if !quarantined.is_empty() {
            how.push_str(&format!(
                ", with quarantined tests excused: {}",
                quarantined.join(", ")
            ));
        }
        d.store
            .pay_debt(debt, now_ms(), &how)
            .map_err(|e| e.to_string())?;
        Ok(format!("paid: {}", verdicts.join("; ")))
    } else {
        let _ = d.store.debt_tried(debt, now_ms());
        let mut text = format!("still owed: {}", verdicts.join("; "));
        if repay.is_some() && !red_tests.is_empty() {
            red_tests.sort();
            red_tests.dedup();
            text.push_str(&format!("\nfailing tests: {}", red_tests.join(", ")));
        }
        if repay.is_some() && !excused_tests.is_empty() {
            excused_tests.sort();
            excused_tests.dedup();
            text.push_str(&format!("\nexcused tests: {}", excused_tests.join(", ")));
        }
        Err(text)
    }
}

#[cfg(test)]
mod land_now_debt_tests {
    use super::*;
    use mason_testing::ParserKind;

    #[test]
    fn a_forced_or_land_now_debt_owes_the_suites_of_the_tier_it_skipped() {
        let mut def = Definition::empty();
        for n in ["unit", "integration", "smoke"] {
            def.testing.suites.push(Suite::new(n, "x", ParserKind::Tap));
        }
        let tier = vec!["integration".to_string(), "smoke".to_string()];
        for scope in ["landing:force", "landing:land_now"] {
            let names: Vec<String> = debt_suites(&def, &tier, scope)
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert_eq!(names, ["integration", "smoke"], "{scope}");
        }
        // A tier that names a suite the definition lost owes the rest, not an error.
        let gone = vec!["integration".to_string(), "removed".to_string()];
        assert_eq!(debt_suites(&def, &gone, "landing:force").len(), 1);
        // Other scopes are as before.
        assert_eq!(debt_suites(&def, &tier, "suite:unit").len(), 1);
        assert!(debt_suites(&def, &tier, "landing:other").is_empty());
    }

    #[test]
    fn a_ci_scope_names_the_workflow_or_ci() {
        // `ci:` debts are paid by running CI on the base, not by suites.
        let def = Definition::empty();
        assert!(debt_suites(&def, &[], "ci:build").is_empty());
    }
}

#[cfg(test)]
mod merged_branch_tests {
    use super::merged_branch_commit;
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_deleted_branch_is_found_by_its_merge_and_t96_does_not_match_t966() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "root"]);
        git(d, &["checkout", "-q", "-b", "mason/mason/t966"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let work = git(d, &["rev-parse", "HEAD"]);
        git(d, &["checkout", "-q", "main"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "other"]);
        git(
            d,
            &[
                "merge",
                "-q",
                "--no-ff",
                "mason/mason/t966",
                "-m",
                "Merge branch 'mason/mason/t966'",
            ],
        );
        git(d, &["branch", "-q", "-D", "mason/mason/t966"]);
        assert_eq!(
            merged_branch_commit(d, "mason/mason/t966", "main"),
            Some(work)
        );
        assert_eq!(merged_branch_commit(d, "mason/mason/t96", "main"), None);
    }
}

#[cfg(test)]
mod debt_units_tests {
    use super::*;

    #[test]
    fn a_debt_of_eight_shards_runs_as_four_and_the_lists_are_made_for_four() {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test",
            mason_testing::ParserKind::Tap,
        );
        s.shards = 8;
        let mut v = vec![s];
        cap_debt_shards(&mut v, 4);
        assert_eq!(v[0].shards, 4);
        let names: std::collections::BTreeSet<String> = (0..20).map(|i| format!("t{i}")).collect();
        let weights = std::collections::BTreeMap::new();
        let lists = crate::shards::assign(&names, &weights, v[0].shards);
        assert_eq!(lists.len(), 4);
        let mut small = vec![Suite::new("a", "b", mason_testing::ParserKind::Tap)];
        small[0].shards = 2;
        cap_debt_shards(&mut small, 4);
        assert_eq!(small[0].shards, 2, "a smaller suite is not raised");
    }

    #[test]
    fn cargo_only_results_are_read_from_names_and_logs() {
        let names = [
            "cargo-only/s477",
            "a::b",
            "cargo-only/s12",
            "cargo-only/",
            "cargo-only/x y",
        ];
        assert_eq!(cargo_only_passed(names.into_iter()), vec!["s12", "s477"]);
        let log = "test a::b ... ok\ntest cargo-only/s477 ... ok\ntest cargo-only/s9 ... FAILED\n";
        assert_eq!(cargo_only_passed_in(log), vec!["s477"]);
        assert!(cargo_only_passed_in("MASON-CARGO-ONLY s9 FAILED\n").is_empty());
    }

    #[test]
    fn scripts_answered_from_cargo_are_counted_and_said() {
        let names = [
            "s477 (from cargo-workspace)",
            "s1",
            "PASS s2 (from cargo-workspace)",
        ];
        assert_eq!(from_cargo_count(names.into_iter()), 2);
        assert!(from_cargo_note("exit-scripts", 0).is_none());
        let n = from_cargo_note("exit-scripts", 2).unwrap();
        assert!(
            n.contains("2 script(s) answered from the cargo-workspace run"),
            "{n}"
        );
    }

    #[test]
    fn the_cargo_run_is_followed_by_the_cargo_only_scripts_and_keeps_both_statuses() {
        let c = with_cargo_only_for("cargo test -p x -- --report-time mod::", None);
        assert!(
            c.contains("{ cargo test -p x -- --report-time mod::\n}"),
            "{c}"
        );
        assert!(
            c.contains("bash \"${MASON_GATES:-.}/scripts/cargo-only.sh\" run"),
            "{c}"
        );
        assert!(c.ends_with("exit $mason_wrap_co"), "{c}");
        assert!(!c.contains("MASON_EXIT_ONLY"), "{c}");
    }

    #[test]
    fn a_checks_own_scripts_are_given_to_the_cargo_only_helper_alone() {
        let c = with_cargo_only_for(
            "cargo test -p x",
            Some("scripts/exit/s1.sh scripts/exit/s2.sh"),
        );
        // Set for the helper's call, after the cargo run has ended: not for the run's tests.
        let at = c
            .find(
                "MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' MASON_CARGO_ONLY_RUN_LOG",
            )
            .unwrap();
        assert!(at > c.find("{ cargo test -p x\n}").unwrap(), "{c}");
        assert!(!with_cargo_only_for("cargo test -p x", None).contains("MASON_EXIT_ONLY"));
    }

    #[test]
    fn a_test_steps_own_exit_list_replaces_a_list_the_command_has_and_none_is_not_empty() {
        let paths = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = exit_only_paths_command(
            "bash scripts/run-changed-exit-scripts.sh",
            &paths(&["scripts/exit/s1.sh", "scripts/exit/s2.sh"]),
        );
        assert_eq!(
            c,
            "MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' bash scripts/run-changed-exit-scripts.sh"
        );
        // The follow-up and the rerun of a red name their own scripts: one prefix, theirs.
        assert_eq!(
            exit_only_command(&c, &paths(&["s2"])),
            "MASON_EXIT_ONLY='scripts/exit/s2.sh' bash scripts/run-changed-exit-scripts.sh"
        );
        // No script: a name no file has, not an empty list (which the runner reads as "select").
        assert_eq!(
            exit_only_paths_command("bash r.sh", &[]),
            "MASON_EXIT_ONLY='scripts/exit/(none)' bash r.sh"
        );
    }

    #[test]
    fn the_cargo_only_helper_is_run_from_the_gate_directory() {
        let c = with_cargo_only_for("cargo test", None);
        assert!(
            c.contains("bash \"${MASON_GATES:-.}/scripts/cargo-only.sh\" run"),
            "{c}"
        );
        assert!(
            c.contains("[ -f \"${MASON_GATES:-.}/scripts/cargo-only.sh\" ]"),
            "{c}"
        );
    }

    #[test]
    fn a_narrowed_run_of_several_groups_keeps_its_own_status_through_the_wrapper() {
        // The narrowed command sets `mason_rc` itself (scope::expand); the wrapper's own
        // variables must not be the same ones, or every such run read as red.
        let dir = tempfile::tempdir().unwrap();
        for (a, b, status) in [("true", "true", 0), ("true", "(exit 7)", 1)] {
            let cmd = format!(
                "mason_rc=0; ( {a} ) || mason_rc=1; ( {b} ) || mason_rc=1; [ $mason_rc -eq 0 ]"
            );
            let got = std::process::Command::new("/bin/sh")
                .args(["-c", &with_cargo_only_for(&cmd, None)])
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert_eq!(got.code(), Some(status), "{cmd}");
        }
    }

    #[test]
    fn a_project_without_the_cargo_only_helper_keeps_the_cargo_runs_status() {
        let dir = tempfile::tempdir().unwrap();
        for (cmd, status) in [("true", 0), ("(exit 7)", 7)] {
            let got = std::process::Command::new("/bin/sh")
                .args(["-c", &with_cargo_only_for(cmd, None)])
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert_eq!(got.code(), Some(status), "{cmd}");
        }
    }
}

#[cfg(test)]
mod debt_settle_rules {
    use super::*;

    const WHOLE: &str = "full|checks,lint|fast=false|narrow=whole";

    fn detail(notes: &[&str], timed_out: &[&str]) -> String {
        serde_json::json!({"notes": notes, "timed_out": timed_out}).to_string()
    }

    #[test]
    fn a_full_whole_round_that_listed_the_suite_counts() {
        assert_eq!(
            batch_ran_whole(WHOLE, &detail(&[], &[]), "checks"),
            Some(vec![])
        );
    }

    #[test]
    fn a_suite_not_in_the_round_or_a_split_or_the_fast_tier_does_not_count() {
        let d = detail(&[], &[]);
        assert_eq!(batch_ran_whole(WHOLE, &d, "other"), None);
        assert_eq!(
            batch_ran_whole("split|alone=None|checks", &d, "checks"),
            None
        );
        assert_eq!(
            batch_ran_whole("full|checks|fast=true|narrow=whole", &d, "checks"),
            None
        );
    }

    #[test]
    fn a_suite_the_owner_stopped_or_that_timed_out_does_not_count() {
        let stopped = detail(&["checks: skipped by the owner (debt #5)"], &[]);
        assert_eq!(batch_ran_whole(WHOLE, &stopped, "checks"), None);
        let late = detail(&[], &["checks"]);
        assert_eq!(batch_ran_whole(WHOLE, &late, "checks"), None);
        // Nor a run its test groups left tests out of.
        let grouped = detail(
            &["checks: test groups: 1 of 3 picked tests left out (slow 1)"],
            &[],
        );
        assert_eq!(batch_ran_whole(WHOLE, &grouped, "checks"), None);
        let reused = detail(
            &["checks: 3 test(s) left out because a member already passed them"],
            &[],
        );
        assert_eq!(batch_ran_whole(WHOLE, &reused, "checks"), None);
        // Another suite's stop note says nothing of this one.
        let other = detail(&["lint: skipped by the owner (debt #5)"], &[]);
        assert!(batch_ran_whole(WHOLE, &other, "checks").is_some());
    }

    #[test]
    fn a_narrowed_round_counts_only_for_a_suite_its_note_says_ran_whole() {
        let f = "full|checks|fast=false|narrow=narrow";
        assert_eq!(batch_ran_whole(f, &detail(&[], &[]), "checks"), None);
        let whole = detail(
            &["checks: the batch runs it whole because the pick is everything"],
            &[],
        );
        assert_eq!(batch_ran_whole(f, &whole, "checks"), Some(vec![]));
    }

    #[test]
    fn known_red_tests_a_round_set_aside_are_returned() {
        let n = detail(
            &["checks: green, 9 tests ran; skipped, known red: a::b, c::d"],
            &[],
        );
        assert_eq!(
            batch_ran_whole(WHOLE, &n, "checks"),
            Some(vec!["a::b".to_string(), "c::d".to_string()])
        );
        assert_eq!(
            note_excused("checks: excused, quarantined: x"),
            vec!["x".to_string()]
        );
    }
}

#[cfg(test)]
mod settle_single_flight_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_call_during_a_pass_runs_no_second_pass_but_one_rerun() {
        let me = 0x5e77_0001;
        let passes = Cell::new(0);
        let inner = Cell::new((99, 99));
        let r = single_flight_settle(me, || {
            passes.set(passes.get() + 1);
            if passes.get() == 1 {
                // Asked for while this pass runs: marks dirty, runs nothing itself.
                inner.set(single_flight_settle(me, || {
                    passes.set(passes.get() + 100);
                    (7, 7)
                }));
            }
            (1, 5)
        });
        assert_eq!(inner.get(), (0, 0));
        assert_eq!(passes.get(), 2, "one pass plus exactly one rerun");
        assert_eq!(r, (2, 5));
        // Idle again: the next call runs a pass.
        assert_eq!(single_flight_settle(me, || (3, 4)), (3, 4));
    }
}

#[cfg(test)]
mod repay_skip_tests {
    use super::*;

    #[test]
    fn skip_message_for_a_repay_task_names_cancel_waive_and_wait() {
        for word in ["cancel", "mason debt waive", "wait"] {
            assert!(REPAY_SKIP_REFUSED.contains(word), "{REPAY_SKIP_REFUSED}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knownred::Known;

    fn debt(id: u64, task: u64, scope: &str) -> mason_store::DebtRow {
        mason_store::DebtRow {
            id,
            task,
            project: "p".into(),
            scope: scope.into(),
            status: "open".into(),
            ..Default::default()
        }
    }

    fn res(suite: &str, failing: &[&str], green: bool) -> RunSuite {
        RunSuite {
            suite: suite.into(),
            failing: failing.iter().map(|s| s.to_string()).collect(),
            green,
        }
    }

    fn owes(r: &mason_store::DebtRow) -> Vec<String> {
        match r.scope.as_str() {
            "tests:all" | "step:test" => vec!["unit".into(), "it".into()],
            s => vec![s.strip_prefix("suite:").unwrap().to_string()],
        }
    }

    fn ledger(s: &str) -> Vec<Known> {
        if s == "unit" {
            vec![Known {
                test: "a::flaky".into(),
                fix: Some("task #9".into()),
                ..Default::default()
            }]
        } else {
            vec![]
        }
    }

    #[test]
    fn a_green_full_run_pays_every_debt_whose_task_it_contains() {
        let rows = vec![
            debt(1, 1, "suite:unit"),
            debt(2, 2, "tests:all"),
            debt(3, 3, "step:test"),
        ];
        let results = vec![res("unit", &[], true), res("it", &[], true)];
        let paid = debts_paid_by_run(
            &rows,
            "full test",
            "abcdef0123456789",
            &results,
            &owes,
            &|_| true,
            &ledger,
        );
        let ids: Vec<u64> = paid.iter().map(|p| p.0).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert!(paid[1].1.contains("full test") && paid[1].1.contains("abcdef0123"));
        // A tests:all debt owing a suite the run did not cover stays open.
        let partial = vec![res("unit", &[], true)];
        let paid = debts_paid_by_run(&rows, "r", "abc", &partial, &owes, &|_| true, &ledger);
        assert_eq!(paid.iter().map(|p| p.0).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn a_red_run_whose_reds_are_all_ledger_entries_pays_debts() {
        let rows = vec![debt(1, 1, "suite:unit"), debt(2, 2, "tests:all")];
        let results = vec![res("unit", &["a::flaky"], false), res("it", &[], true)];
        let paid = debts_paid_by_run(
            &rows,
            "post-land run b1",
            "abc",
            &results,
            &owes,
            &|_| true,
            &ledger,
        );
        assert_eq!(paid.len(), 2);
        assert!(paid[0].1.contains("a::flaky") && paid[0].1.contains("post-land run b1"));
        // An entry with no fix task does not excuse the red.
        let no_fix = |_: &str| {
            vec![Known {
                test: "a::flaky".into(),
                fix: None,
                ..Default::default()
            }]
        };
        assert!(
            debts_paid_by_run(&rows, "r", "abc", &results, &owes, &|_| true, &no_fix).is_empty()
        );
    }

    #[test]
    fn a_red_run_with_a_new_red_pays_nothing_for_that_suite() {
        let rows = vec![
            debt(1, 1, "suite:unit"),
            debt(2, 2, "suite:it"),
            debt(3, 3, "tests:all"),
        ];
        let results = vec![
            res("unit", &["a::flaky", "b::new"], false),
            res("it", &[], true),
        ];
        let paid = debts_paid_by_run(&rows, "r", "abc", &results, &owes, &|_| true, &ledger);
        assert_eq!(paid.iter().map(|p| p.0).collect::<Vec<_>>(), [2]);
        // A red that names no test pays nothing either.
        let unnamed = vec![res("unit", &[], false), res("it", &[], true)];
        let paid = debts_paid_by_run(&rows, "r", "abc", &unnamed, &owes, &|_| true, &ledger);
        assert_eq!(paid.iter().map(|p| p.0).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn a_debt_of_a_task_not_in_the_range_stays_open() {
        let rows = vec![debt(1, 1, "suite:unit"), debt(2, 2, "suite:unit")];
        let results = vec![res("unit", &[], true)];
        let in_range = |r: &mason_store::DebtRow| r.task == 1;
        let paid = debts_paid_by_run(&rows, "r", "abc", &results, &owes, &in_range, &ledger);
        assert_eq!(paid.iter().map(|p| p.0).collect::<Vec<_>>(), [1]);
        let mut closed = debt(3, 1, "suite:unit");
        closed.status = "paid".into();
        assert!(
            debts_paid_by_run(&[closed], "r", "abc", &results, &owes, &|_| true, &ledger)
                .is_empty()
        );
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// The red a cut-off run makes from these sets, as `run_suite` words it.
    fn cut_red(tests: &[&str], excused: &[&str], flaky: &[&str], quarantined: &[&str]) -> SuiteRun {
        let note = super::super::set_aside_note(
            &names(tests),
            &names(excused),
            &names(flaky),
            &names(quarantined),
        );
        SuiteRun::Product {
            feedback: format!(
                "`cw` is red (it ran out of time).\n{}Last output of `cw`:\n",
                note.map(|n| format!("{n}\n")).unwrap_or_default()
            ),
            failing: names(tests),
            red: None,
        }
    }

    #[test]
    fn a_repay_run_red_only_on_flakes_keeps_the_debt_open_and_sends_nothing_to_develop() {
        let run = cut_red(&[], &[], &["a::b"], &[]);
        assert_eq!(set_aside_only(&run), Some("a::b"));
    }

    #[test]
    fn a_repay_run_red_only_on_quarantined_tests_keeps_the_debt_open() {
        let run = cut_red(&[], &["c::d"], &[], &["c::d"]);
        assert_eq!(set_aside_only(&run), Some("c::d"));
    }

    #[test]
    fn a_repay_run_with_a_real_red_still_sends_the_task_to_develop() {
        // A named failure beside a flake, a test red at the base, and a red naming nothing.
        assert_eq!(
            set_aside_only(&cut_red(&["e::f"], &[], &["a::b"], &[])),
            None
        );
        assert_eq!(
            set_aside_only(&cut_red(&[], &["g::h"], &["a::b"], &[])),
            None
        );
        assert_eq!(set_aside_only(&cut_red(&[], &[], &[], &[])), None);
        // The line in a test's own output is not the pipeline's.
        let run = SuiteRun::Product {
            feedback: format!("`cw` is red.\nLast output of `cw`:\n{SET_ASIDE_ONLY}x"),
            failing: vec![],
            red: None,
        };
        assert_eq!(set_aside_only(&run), None);
    }
}

#[cfg(test)]
mod paid_flake_tests {
    use super::*;

    fn n(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn a_flaky_suite_pays() {
        let notes = n("cw: flaky, passed on an immediate rerun: a::b, c::d");
        assert!(paid_on_rerun_or_quarantine(&SuiteOutcome::Flaky, &notes));
        assert_eq!(flaky_names(&notes), vec!["a::b", "c::d"]);
    }

    #[test]
    fn a_quarantine_excused_suite_pays() {
        let notes = n("cw: excused, quarantined: x::y");
        assert!(paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
        assert_eq!(quarantined_names(&notes), vec!["x::y"]);
    }

    #[test]
    fn quarantine_with_reused_passes_and_restart_notes_pays() {
        let mut notes = vec![
            "cw: 8240 test(s) already green on this tree, not run again".to_string(),
            "cw: result kept from before the restart (ran on GitHub (ubuntu-latest))".to_string(),
        ];
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
        notes.insert(1, "cw: excused, quarantined: x::y".to_string());
        assert!(paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
        assert_eq!(quarantined_names(&notes), vec!["x::y"]);
        notes.push(
            "cw: excused, ran out of time with only excused tests running or failing: z".into(),
        );
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
    }

    #[test]
    fn informational_notes_do_not_block_a_quarantine_payment() {
        let notes: Vec<String> = [
            "cw: 8240 test(s) already green on this tree, not run again",
            "cw: excused, quarantined: x::y",
            "cw: result kept from before the restart (ran on GitHub, run u)",
        ]
        .map(String::from)
        .to_vec();
        assert!(paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
        assert_eq!(quarantined_names(&notes), vec!["x::y"]);
    }

    #[test]
    fn base_excused_does_not_pay() {
        let notes = n(&format!("cw: {}abc): t::u", evidence::BASE_EXCUSED_MARK));
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
    }

    #[test]
    fn timeout_excused_does_not_pay() {
        let notes = n("cw: excused, ran out of time: t::u");
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &[]));
    }

    #[test]
    fn mixed_excusals_do_not_pay() {
        let notes = vec![
            "cw: excused, quarantined: x::y".to_string(),
            format!("cw: {}abc): t::u", evidence::BASE_EXCUSED_MARK),
        ];
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes));
    }

    /// Where a remote run's note says it ran, as `run_suite` appends it.
    fn places() -> Vec<String> {
        let node = crate::node_exec::ran_on("marmot", "arm64", 180);
        let github = "ran on GitHub (ubuntu-latest), run https://x/1, picked up after 757 s";
        [
            github.to_string(),
            format!("{node}, base: set main@abc"),
            format!("{node}; split 4 ways, 2 at a time"),
            "split 2 ways: shard 1 on node marmot, 3 s; shard 2 on GitHub, 4 s".to_string(),
            format!("result kept from before the restart ({github})"),
            format!("lost host after 2 of 5 executables; reran 3; {node}"),
        ]
        .iter()
        .map(|p| format!("cw: {p}"))
        .collect()
    }

    const QUARANTINED: &str = "cw: excused, quarantined: x::y";

    #[test]
    fn a_quarantine_pays_on_github_and_node_runs() {
        for place in places() {
            let notes = vec![QUARANTINED.to_string(), place];
            assert!(
                paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes),
                "{notes:?}"
            );
            assert_eq!(quarantined_names(&notes), vec!["x::y"]);
        }
    }

    #[test]
    fn a_location_note_does_not_hide_or_make_a_verdict() {
        let others = [
            format!("cw: {}abc): t::u", evidence::BASE_EXCUSED_MARK),
            "cw: excused, ran out of time with only excused tests running or failing: t::u".into(),
            "cw: excused, for a new reason: t::u".into(),
        ];
        for place in places() {
            let alone = vec![place.clone()];
            assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &alone));
            for other in &others {
                let notes = vec![QUARANTINED.to_string(), other.clone(), place.clone()];
                assert!(
                    !paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes),
                    "{notes:?}"
                );
            }
        }
    }

    #[test]
    fn only_unrun_counts_with_location_note() {
        let unrun = format!(
            "cw: {}abc): s1 (not run: out of time), s2 (not run: out of time)",
            evidence::BASE_EXCUSED_MARK
        );
        let reused = "cw: baseline reused from abc, nothing between it and def touches the suite";
        for place in places() {
            let notes = vec![unrun.clone(), reused.to_string(), place.clone()];
            assert_eq!(only_unrun_excused(&notes), 2, "{notes:?}");
            assert_eq!(
                only_unrun_excused(&[QUARANTINED.to_string(), place.clone()]),
                0
            );
            assert_eq!(only_unrun_excused(&[place]), 0);
        }
    }

    #[test]
    fn a_remote_red_reports_the_line_after_where_it_ran() {
        for place in places() {
            let feedback = format!("({place})\n`cw` is red (exit 101).\nLast output");
            assert_eq!(verdict_line(&feedback), Some("`cw` is red (exit 101)."));
        }
        assert_eq!(verdict_line("`cw` is red.\nmore"), Some("`cw` is red."));
    }

    /// `notes` with what a run on GitHub that resumed an earlier one adds around them (#3512).
    fn hosted(notes: &[String]) -> Vec<String> {
        let mut v = n("cw: 8151 test(s) already green on this tree, not run again");
        v.extend_from_slice(notes);
        v.extend(n(
            "cw: ran on GitHub (ubuntu-latest), run http://x/1, picked up after 6 s",
        ));
        v
    }

    #[test]
    fn where_a_suite_ran_does_not_change_what_its_excusals_pay() {
        let quarantined = hosted(&n("cw: excused, quarantined: x::y"));
        assert!(paid_on_rerun_or_quarantine(
            &SuiteOutcome::Excused,
            &quarantined
        ));
        assert_eq!(quarantined_names(&quarantined), vec!["x::y"]);

        let base = format!("cw: {}abc): t::u", evidence::BASE_EXCUSED_MARK);
        for owed in [
            vec![],
            n(&base),
            n("cw: excused, ran out of time with only excused tests running or failing: t::u"),
            vec!["cw: excused, quarantined: x::y".to_string(), base.clone()],
        ] {
            let notes = hosted(&owed);
            assert!(
                !paid_on_rerun_or_quarantine(&SuiteOutcome::Excused, &notes),
                "{notes:?}"
            );
        }
    }

    #[test]
    fn scripts_that_never_started_are_counted_wherever_the_suite_ran() {
        let unrun = format!(
            "cw: {}abc): s1 (not run: out of time; 3 left)",
            evidence::BASE_EXCUSED_MARK
        );
        assert_eq!(only_unrun_excused(&n(&unrun)), 1);
        assert_eq!(only_unrun_excused(&hosted(&n(&unrun))), 1);
        // A script that ran and failed, a quarantine, or no excusal at all is not that.
        let failed = format!("cw: {}abc): s2", evidence::BASE_EXCUSED_MARK);
        assert_eq!(only_unrun_excused(&hosted(&n(&failed))), 0);
        assert_eq!(
            only_unrun_excused(&hosted(&[unrun, "cw: excused, quarantined: x::y".into()])),
            0
        );
        assert_eq!(only_unrun_excused(&hosted(&[])), 0);
    }

    #[test]
    fn proven_is_not_this_arms_business() {
        assert!(!paid_on_rerun_or_quarantine(&SuiteOutcome::Proven, &[]));
    }
}
