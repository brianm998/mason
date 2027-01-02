// SPDX-License-Identifier: GPL-3.0-or-later
//! Which suites a change needs: selection, narrowing, fail-first ranking and the exit tier.

use super::*;

pub struct Sel {
    pub suite: Suite,
    pub selected: bool,
    pub why: String,
    pub(crate) whole: bool,
    pub(crate) candidate: bool,
}

/// Paths the task's branch changes against its base.
#[track_caller]
pub(crate) fn changed_paths(repo: &Path, base_ref: &str, branch: &str) -> Option<Vec<String>> {
    definition_selection::diff_paths(repo, &[&format!("{base_ref}...{branch}")]).ok()
}

/// Paths the worktree differs in from the merge base with `base_ref`: committed,
/// uncommitted and new files, so a `run_check` sees work not yet committed.
#[track_caller]
pub(crate) fn worktree_paths(wt: &Path, base_ref: &str) -> Option<Vec<String>> {
    let base = git::run(wt, &["merge-base", base_ref, "HEAD"]).ok()?;
    let mut v = definition_selection::diff_paths(wt, &[base.trim()]).ok()?;
    let new = git::run(wt, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    v.extend(new.lines().filter(|p| !p.is_empty()).map(String::from));
    v.sort();
    v.dedup();
    Some(v)
}

pub(super) fn task_impact(c: &Ctx, head: &str) -> Impact {
    let (_, mut impact) = Impact::task(&c.d, &c.project, head);
    impact.require_approval(|change| {
        change.reasons.is_empty() || definition_selection::approved_head(&c.d, c.task.0, head)
    });
    impact
}

/// A paths-only caller has no definition versions to compare.
pub fn plan_for(def: &Definition, step: &Step, paths: Option<Vec<String>>, when: When) -> Vec<Sel> {
    plan_impact(def, step, &Impact::paths(paths), when, false)
}

pub(crate) fn plan_impact(
    def: &Definition,
    step: &Step,
    impact: &Impact,
    when: When,
    candidate_commands: bool,
) -> Vec<Sel> {
    let t = &def.testing;
    let replacements = impact.change().map(|change| &change.replacements);
    let mut names = step.suites.clone();
    if candidate_commands {
        if let Some(change) = impact.change() {
            names.extend(
                change
                    .replacements
                    .keys()
                    .filter(|name| !step.suites.contains(name))
                    .cloned(),
            );
        }
    }
    let selection = impact.select(&t.impact, &names);
    let bound = |s: &Suite| {
        if t.bindings.is_empty() {
            when == When::TestStep
        } else {
            t.bindings
                .iter()
                .any(|b| b.level == s.level && b.when.contains(&when))
        }
    };
    let why_not = match when {
        When::Development => "its level is not bound to development",
        _ => "its level is not bound to the test step",
    };
    let unmapped_why = impact
        .paths
        .as_deref()
        .and_then(|p| t.impact.first_unmapped(p))
        .map(|f| format!("an unmapped path runs everything ({f})"))
        .or_else(|| impact.note())
        .unwrap_or_else(|| "an unmapped path runs everything".to_string());
    names
        .iter()
        .filter_map(|name| {
            let trusted = t.suite(name);
            let candidate = replacements
                .and_then(|s| s.get(name))
                .filter(|_| candidate_commands);
            let s = candidate.or(trusted)?;
            let whole = impact.whole(name);
            let (selected, why) = match &selection {
                _ if !bound(s) && !trusted.is_some_and(bound) => (false, why_not.to_string()),
                _ if whole => (true, impact.why(name).unwrap_or_default()),
                Selection::All => (true, unmapped_why.clone()),
                Selection::Some(v) if v.contains(name) => {
                    (true, "the impact map selects it".into())
                }
                Selection::Some(_) => (false, "the impact map does not select it".into()),
            };
            Some(Sel {
                suite: s.clone(),
                selected,
                why,
                whole,
                candidate: candidate.is_some(),
            })
        })
        .collect()
}

pub(super) fn task_plan(c: &Ctx, impact: &Impact) -> Vec<Sel> {
    plan_impact(&c.def, &c.step, impact, When::TestStep, true)
}

/// What a suite holds while its command runs: its own `uses` and those of its environment.
pub(crate) fn suite_uses(
    def: &Definition,
    suite: &Suite,
) -> std::collections::BTreeMap<String, u32> {
    let mut uses = suite.uses.clone();
    if let Some(e) = def.testing.environment(&suite.env) {
        // A device environment leases one device of its kind.
        if let Some(kind) = crate::targets::kind_of_env(e) {
            let u = uses.entry(kind.capability()).or_insert(0);
            *u = (*u).max(1);
        }
        for (k, v) in &e.uses {
            let u = uses.entry(k.clone()).or_insert(0);
            *u = (*u).max(*v);
        }
    }
    uses
}

/// Whether the step queues suite by suite instead of holding everything for the whole step:
/// some selected suite builds first, or needs the whole machine (s340), or two or more only
/// build and can run side by side (s345). A step-wide lease with `exclusive` in it would keep
/// every other build and test off the machine for the whole step, though only the exclusive
/// suites need that.
pub fn builds_per_suite(c: &Ctx) -> bool {
    let paths = changed_paths(&c.project.path, &c.project.base_ref(), &c.branch);
    let impact = Impact::paths(paths);
    if impact.changed_definition() {
        return true;
    }
    let chosen: Vec<Suite> = task_plan(c, &impact)
        .into_iter()
        .filter(|s| s.selected)
        .map(|s| s.suite)
        .collect();
    queues_per_suite(&c.def, &c.step, &chosen)
}

/// [`builds_per_suite`] over the selected suites.
pub(super) fn queues_per_suite(def: &Definition, step: &Step, chosen: &[Suite]) -> bool {
    chosen
        .iter()
        // One that may be left to landing asks for its own runner unit, so that its wait is bounded
        // and no lease of the whole step waits for it (decision 4756).
        .any(|s| {
            s.build.is_some() || s.may_be_left_to_landing() || run_needs(def, step, s).exclusive
        })
        || chosen.iter().filter(|s| compile_only(def, step, s)).count() > 1
}

/// What one suite's run holds in a step that queues suite by suite: the step's `uses` and the
/// suite's own. The step's `compile` is dropped for every suite: one that built first has had
/// its compile slot already, and one with no build does not compile, so holding `compile` for it
/// only reserved slots the compile queue needed (s471). A suite that does compile without a
/// build of its own says so in its own `uses` (`compile = 1`).
pub(crate) fn run_needs(def: &Definition, step: &Step, suite: &Suite) -> Needs {
    let mut uses = crate::jobs::tests_uses(&step.uses);
    for (k, v) in suite_uses(def, suite) {
        let have = uses.entry(k).or_insert(0);
        *have = (*have).max(v);
    }
    needs_of(&uses, None)
}

/// Everything a test step with suites holds while it runs: the step's own
/// `uses` plus those of each selected suite and its environment.
pub fn needs_for(c: &Ctx) -> Needs {
    let paths = changed_paths(&c.project.path, &c.project.base_ref(), &c.branch);
    let chosen = plan_for(&c.def, &c.step, paths, When::TestStep);
    needs_for_plan(c, chosen.iter().filter(|s| s.selected).map(|s| &s.suite))
}

pub(super) fn needs_for_plan<'a>(c: &Ctx, suites: impl IntoIterator<Item = &'a Suite>) -> Needs {
    let mut n = needs_of(&c.step.uses, None);
    for suite in suites {
        for (k, v) in suite_uses(&c.def, suite) {
            let have = n.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
    }
    n
}

/// The files a suite's `results_file` names under `cwd`: the path itself, or, when its last
/// segment has a wildcard (`build/test-results/test/*.xml`, one file per test class as
/// Gradle writes them), the matching files in that directory, sorted (s286). A wildcard in
/// an earlier segment is not expanded.
pub(crate) fn results_paths(cwd: &Path, f: &str) -> Vec<PathBuf> {
    let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
    if !name.contains(['*', '?']) {
        return vec![cwd.join(f)];
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(cwd.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| mason_testing::glob::matches(name, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    out.sort();
    out
}

/// A suite's results, read before it judges them: every file `results_file` names, one
/// after another (the parsers read test cases from the text, so several files read as one).
pub(crate) fn read_results(cwd: &Path, f: &str) -> std::io::Result<String> {
    let paths = results_paths(cwd, f);
    if paths.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no file matches",
        ));
    }
    let mut text = String::new();
    for p in paths {
        text.push_str(&crate::jobs::read_lossy(&p)?);
        text.push('\n');
    }
    Ok(text)
}

/// Remove a suite's results before it runs, so a run that writes none is not judged on the
/// last run's (and a tool that skips an up-to-date task runs it again).
pub(crate) fn remove_results(cwd: &Path, f: &str) {
    for p in results_paths(cwd, f) {
        let _ = std::fs::remove_file(p);
    }
}

pub(super) const PROJECT_TEST: &str = "{project_test}";

/// Whether any of the suite's commands names `{project_test}`.
pub(super) fn uses_project_test(s: &Suite) -> bool {
    let uses = |c: &str| c.contains(PROJECT_TEST);
    uses(&s.command)
        || s.build.as_deref().is_some_and(uses)
        || s.rerun.as_deref().is_some_and(uses)
        || s.skip.as_deref().is_some_and(uses)
        || s.fast_command.as_deref().is_some_and(uses)
        || s.shard_command.as_deref().is_some_and(uses)
        || s.dev_shard_command.as_deref().is_some_and(uses)
        || s.dev_command.as_deref().is_some_and(uses)
        || s.dev_build.as_deref().is_some_and(uses)
}

/// A suite with the project's `test` command written in: `{project_test}` in its
/// `command`, `build` and `rerun` becomes that command, so the owner's per-worktree
/// build directory (set in the project file's `test`) applies to a suite too.
pub(crate) fn with_project_test(suite: &Suite, test: Option<&str>) -> Result<Suite, String> {
    const KEY: &str = PROJECT_TEST;
    let mut s = suite.clone();
    if !uses_project_test(&s) {
        return Ok(s);
    }
    let Some(t) = test else {
        return Err(format!(
            "suite `{}` uses {KEY}, but the project has no `test` command",
            suite.name
        ));
    };
    // A development command lists packages itself (`-p a -p b`); `--workspace` would override
    // that list, so the project's test command goes in without it (its prefix, such as the
    // owner's CARGO_TARGET_DIR, stays).
    let narrow = t.replace(" --workspace", "");
    // A suite narrowed before this fill (a landing batch's `narrow_for_batch_plus`) carries the
    // expanded `dev_command`/`dev_build` in `command`/`build`: they get the narrow form too, or
    // each `-p` group would run the whole workspace (decision 2062). `rerun` names its tests
    // exactly and keeps the whole form, so it finds them in any package.
    let whole_or_narrow = if s.narrowed { narrow.as_str() } else { t };
    s.command = s.command.replace(KEY, whole_or_narrow);
    s.build = s.build.map(|b| b.replace(KEY, whole_or_narrow));
    s.rerun = s.rerun.map(|b| b.replace(KEY, t));
    s.skip = s.skip.map(|b| b.replace(KEY, t));
    s.fast_command = s.fast_command.map(|b| b.replace(KEY, t));
    s.shard_command = s.shard_command.map(|b| b.replace(KEY, t));
    s.dev_command = s.dev_command.map(|b| b.replace(KEY, &narrow));
    s.dev_shard_command = s.dev_shard_command.map(|b| b.replace(KEY, &narrow));
    s.dev_build = s.dev_build.map(|b| b.replace(KEY, &narrow));
    Ok(s)
}

/// Why a narrowed suite must not run as it is: its final `command` or `build` names a `-p`
/// group and still says `--workspace`, which overrides the group so each one runs the whole
/// workspace (decision 2062). `None` when it is fine to run.
pub(crate) fn workspace_widens_groups(s: &Suite) -> Option<String> {
    if !s.narrowed {
        return None;
    }
    let widens = |c: &str| {
        let words: Vec<&str> = c.split_whitespace().collect();
        words.contains(&"--workspace")
            && words
                .iter()
                .any(|w| *w == "-p" || *w == "--package" || w.starts_with("--package="))
    };
    let which = if widens(&s.command) {
        "command"
    } else if s.build.as_deref().is_some_and(widens) {
        "build"
    } else {
        return None;
    };
    Some(format!(
        "{}: refused: the narrowed {which} names -p groups but still says --workspace, which would run the whole workspace once per group",
        s.name
    ))
}

/// Do the shard lists name more than this run's own tests (#873)? A narrowed run takes its
/// share of the whole suite's lists, and a shard command that is not `scripts/test-shard.py`
/// (the exit scripts pick their share on the runner) does not read them at all. A shard that ran
/// none of the listed tests is then no defect.
pub(crate) fn lists_partial(s: &Suite) -> bool {
    let narrowed_cmd = s
        .dev_shard_command
        .as_deref()
        .is_some_and(|c| !crate::remote::unfilled(c));
    s.narrowed
        || narrowed_cmd
        || !s
            .shard_command
            .as_deref()
            .is_some_and(|c| c.contains("test-shard.py"))
}

/// What the shards of a suite are balanced by: each test's median on GitHub (a node runs short
/// tests about three times slower), else the one recorded before hosts were kept (#2903).
pub(crate) fn shard_weights(
    store: &mason_store::Store,
    project: &str,
    suite: &str,
) -> std::collections::BTreeMap<String, u64> {
    store
        .test_medians(project, suite, Some(crate::placetimes::GITHUB))
        .unwrap_or_default()
}

/// Which tests go to which shard, from the times and names this daemon has recorded for the
/// suite (#701). Nothing recorded gives empty lists: every test then runs on its hash shard.
pub(crate) fn shard_lists(
    d: &Arc<Daemon>,
    project: &str,
    suite: &Suite,
    shards: u32,
) -> Vec<Vec<String>> {
    let weights = shard_weights(&d.store, project, &suite.name);
    let mut names: std::collections::BTreeSet<String> = weights.keys().cloned().collect();
    names.extend(d.store.passing_names(&suite.name).unwrap_or_default());
    // A test that was running far past its time at a cut-off has a shard of its own, so a real
    // hang costs one shard (decision 2463).
    names.extend(suite.isolate.iter().cloned());
    crate::cutrerun::isolate(
        crate::shards::assign(&names, &weights, shards),
        &suite.isolate,
    )
}

/// `suite`'s `dev_shard_command` filled in with the pick `n`, when one runner's share of it can be
/// run by scripts/test-shard.py: the packages, or test targets (several are one call of the shard
/// script with every group's cargo command in it, so the runners share the union, decision 2924).
/// A single group filtered by name stays on one runner, so `None` (#880). So does a pick of several
/// groups that are all filtered: it is small tests by name, and eight runners would cost more than
/// they save (decision 2924). A pick with a group that is not filtered, a whole package or test
/// target, is split whatever else is in it, filtered groups included: each keeps its own filter.
pub fn dev_shard_for(suite: &Suite, n: &crate::scope::Narrow) -> Option<String> {
    use crate::scope::Narrow;
    let t = suite.dev_shard_command.as_deref()?;
    let filtered = |x: &String| x.contains(" -- ");
    match n {
        Narrow::Targets(g) if g.is_empty() => None,
        Narrow::Targets(g) if g.iter().any(filtered) && (g.len() < 2 || g.iter().all(filtered)) => {
            None
        }
        _ => Some(crate::scope::expand(t, n, false)),
    }
}

/// [`dev_shard_for`], also for a pick with name filters when `est_ms`, its expected time from
/// recorded target times, is over [`crate::targettimes::LONG_RUN_MS`] (#1278). A shorter or
/// unknown one stays on one runner.
pub fn dev_shard_for_long(
    suite: &Suite,
    n: &crate::scope::Narrow,
    est_ms: Option<u64>,
) -> Option<String> {
    use crate::scope::Narrow;
    if let Some(c) = dev_shard_for(suite, n) {
        return Some(c);
    }
    let t = suite.dev_shard_command.as_deref()?;
    match n {
        Narrow::Targets(g)
            if !g.is_empty() && est_ms.is_some_and(|e| e > crate::targettimes::LONG_RUN_MS) =>
        {
            Some(crate::scope::expand(t, n, false))
        }
        _ => None,
    }
}

/// [`dev_shard_for_long`] for a pick `n` of `suite`, with the expected time from `medians` (the
/// suite's recorded target times), and a note when a filtered pick was split for being long
/// (#1580). `landing`: the pick is a landing batch's, which is also split when it has no
/// recorded time and is big ([`crate::shard_width::is_big`], decision 2423): a long run that
/// stays on one runner is cut off at GitHub's limit, and the batch is held.
pub fn dev_shard_noted(
    suite: &Suite,
    n: &crate::scope::Narrow,
    medians: Option<&std::collections::BTreeMap<String, u64>>,
    landing: bool,
) -> (Option<String>, Option<String>) {
    let est = match (n, medians) {
        (crate::scope::Narrow::Targets(g), Some(m)) => crate::targettimes::upper_estimate_ms(g, m),
        _ => None,
    };
    let mut cmd = dev_shard_for_long(suite, n, est);
    let mut big = false;
    if let (true, None, None, crate::scope::Narrow::Targets(g)) = (landing, &cmd, est, n) {
        if !g.is_empty() && crate::shard_width::is_big(g) {
            cmd = suite
                .dev_shard_command
                .as_deref()
                .map(|t| crate::scope::expand(t, n, false));
            big = cmd.is_some();
        }
    }
    let note = match (&cmd, dev_shard_for(suite, n), est) {
        (Some(_), None, Some(e)) => Some(format!(
            "{}: the filtered pick is split across runners: estimated {} min, over {}",
            suite.name,
            e / 60_000,
            crate::targettimes::LONG_RUN_MS / 60_000
        )),
        (Some(_), None, None) if big => Some(format!(
            "{}: the filtered pick is split across runners: no recorded time and the pick is big",
            suite.name
        )),
        _ => None,
    };
    (cmd, note)
}

/// The rerun of a cut-off landing batch's suite (decision 2463): `picked`, the suite as the
/// batch ran it, over `rest` alone (the groups that had not finished), split as any landing pick
/// is. `hang`: tests that were running far past their recorded time at the kill; they run in a
/// shard of their own, and a pick with some is split even when it would not be for its size.
pub fn narrow_for_cut_rest(
    suite: &Suite,
    picked: &Suite,
    rest: &[String],
    hang: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<Suite, String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    if rest.is_empty() {
        return Err("nothing is left to run".into());
    }
    let n = crate::scope::Narrow::Targets(rest.to_vec());
    let mut s = picked.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (mut shard, _) = dev_shard_noted(suite, &n, medians, true);
    if shard.is_none() && !hang.is_empty() {
        shard = suite
            .dev_shard_command
            .as_deref()
            .map(|t| crate::scope::expand(t, &n, false));
    }
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    s.isolate = hang.to_vec();
    Ok(s)
}

/// A landing batch's narrowed run that is split takes at most [`crate::shard_width::LANDING_MAX_SHARDS`]
/// shards, however many the whole suite has (decision 2423).
pub(super) fn cap_landing_shards(s: &mut Suite, split: bool) {
    if split {
        s.shards = crate::shard_width::split_count(s.shards);
    }
}

/// Does `suite` run the change's exit scripts? The landing tier's suite runs the same command and
/// keeps its behaviour (#1291), so it is not one.
pub(crate) fn runs_changed_exit_scripts(suite: &Suite) -> bool {
    suite.level != "landing" && suite.command.contains("run-changed-exit-scripts")
}

/// Is `suite`'s command the exit-script runner, at any level? A rerun by script id works for it
/// at the landing level too (#2398).
pub(crate) fn is_exit_runner(suite: &Suite) -> bool {
    suite.command.contains("run-changed-exit-scripts")
}

/// The script an exit-scripts result line is about: the first word of its name (`s12 (not run: ...)`).
pub(crate) fn exit_id(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or("")
}

/// Is this the id of a script under scripts/exit (`s123`)? Other lines (`select-exit-scripts`) are
/// not scripts that can be run alone.
pub(crate) fn is_script_id(id: &str) -> bool {
    id.strip_prefix('s')
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// `command` run on the named scripts alone: the runner reads `MASON_EXIT_ONLY` (#1962). A list
/// the command already carries (the test step's own, decision 1762) is replaced, not added to: with
/// two prefixes the later would win.
pub(crate) fn exit_only_command(command: &str, ids: &[String]) -> String {
    let paths: Vec<String> = ids.iter().map(|i| format!("scripts/exit/{i}.sh")).collect();
    exit_only_paths_command(command, &paths)
}

/// What the runner and `scripts/cargo-only.sh` are given when a run has no exit script to run: no
/// file has this name, so the list is not empty (which means "select by the coverage map") and
/// nothing is run, and the runner prints `NONE` (decision 1762, #2374).
pub(crate) const EXIT_NONE: &str = "scripts/exit/(none)";

/// [`exit_only_command`] for scripts given as paths. An empty list is [`EXIT_NONE`].
pub(crate) fn exit_only_paths_command(command: &str, paths: &[String]) -> String {
    let list = if paths.is_empty() {
        EXIT_NONE.to_string()
    } else {
        paths.join(" ")
    };
    let command = command
        .strip_prefix("MASON_EXIT_ONLY='")
        .and_then(|r| r.split_once("' "))
        .map_or(command, |(_, rest)| rest);
    format!(
        "MASON_EXIT_ONLY='{}' {command}",
        list.replace('\'', "'\\''")
    )
}

/// The exit scripts a landing batch runs (decision 2200): the union of what its members add or
/// edit (`own`, from the batch's diff) and what was red for a member in its last round (`red`),
/// as sorted paths, each once. The map's picks are added on top of this list
/// (decision 2809, `exitcov::landing_picks`); with no fresh map this is the whole list.
pub fn landing_exit_scripts(own: &[String], red: &[String]) -> Vec<String> {
    let mut v: Vec<String> = own.iter().chain(red.iter()).cloned().collect();
    v.sort();
    v.dedup();
    v
}

/// The note a landing batch records for an exit suite that has no script to run.
pub const LANDING_NO_EXIT: &str = "no exit scripts in the batch";

/// Shards for an exit run of `scripts` scripts when the suite allows `max`: one per script, no
/// more than `max`, and none for no script (decision 2753). A shard with no script still costs a
/// job that prints nothing.
pub(crate) fn exit_shards(max: u32, scripts: usize) -> u32 {
    if scripts == 0 {
        0
    } else {
        max.min(u32::try_from(scripts).unwrap_or(u32::MAX))
    }
}

/// `suite` narrowed to the non-empty `list`: its command and shard command get `MASON_EXIT_ONLY`,
/// its shards follow the list, and it is marked narrowed so it records no evidence.
pub(crate) fn narrowed_exit_step(suite: &Suite, list: &[String]) -> Suite {
    let mut s = suite.clone();
    s.command = exit_only_paths_command(&suite.command, list);
    s.shard_command = suite
        .shard_command
        .as_deref()
        .map(|sc| exit_only_paths_command(sc, list));
    s.shards = exit_shards(suite.shards, list.len());
    s.min_tests = 1;
    s.narrowed = true;
    s
}

/// `command`, which [`exit_only_paths_command`] made, with the runner told to run `jobs` scripts
/// side by side. The list stays first: the callers read it there.
fn with_exit_jobs(command: &str, jobs: u32) -> String {
    match command
        .strip_prefix("MASON_EXIT_ONLY='")
        .and_then(|r| r.split_once("' "))
    {
        Some((list, rest)) if !rest.starts_with("MASON_EXIT_JOBS=") => {
            format!("MASON_EXIT_ONLY='{list}' MASON_EXIT_JOBS={jobs} {rest}")
        }
        _ => command.to_string(),
    }
}

/// `suite` (an exit tier suite running the changed-exit-scripts runner) narrowed to `list`
/// (decision 2200): its command and shard command get `MASON_EXIT_ONLY`. An empty list is `Err`
/// with the note to record and runs nothing: an empty `MASON_EXIT_ONLY` must never mean "every
/// script". The copy is marked narrowed, so it records no evidence.
pub fn narrow_exit_for_landing(suite: &Suite, list: &[String]) -> Result<(Suite, String), String> {
    if list.is_empty() {
        return Err(format!("{}: {BATCH_NOT_RUN}{LANDING_NO_EXIT}", suite.name));
    }
    let mut s = narrowed_exit_step(suite, list);
    if suite.jobs > 1 {
        s.command = with_exit_jobs(&s.command, suite.jobs);
        s.shard_command = s.shard_command.map(|c| with_exit_jobs(&c, suite.jobs));
    }
    let note = format!(
        "{}: narrowed to {} script(s) (the batch's own, its reds and the map's picks); the post-land run has the rest",
        suite.name,
        list.len()
    );
    Ok((s, note))
}

/// The exit scripts a task's test step runs (decision 1762), as paths: the ones its change adds or
/// edits relative to its merge base, those that failed in an earlier test step of the task (`reds`,
/// the names the step kept) and those red in its checks. Not the coverage selection: the landing
/// batch runs that. `None` when the branch's files cannot be read; the suite then keeps its own
/// selection.
pub(super) fn test_step_exit_scripts(c: &Ctx, reds: Option<&Vec<String>>) -> Option<Vec<String>> {
    let paths = worktree_paths(&c.wt, &c.project.base_ref())?;
    let mut v = crate::greenreuse::own_exit_scripts(&c.wt, &paths);
    v.extend(crate::greenreuse::exit_paths_of(
        &c.wt,
        reds.map_or(&[][..], |r| r.as_slice()),
    ));
    v.extend(crate::greenreuse::exit_paths_of(
        &c.wt,
        &crate::greenreuse::check_exit_red(&c.task_dir()),
    ));
    v.sort();
    v.dedup();
    Some(v)
}

/// The test step's exit-scripts suite narrowed to [`test_step_exit_scripts`] (decision 1762): its
/// command and shard command are given the list as `MASON_EXIT_ONLY`, as a develop check's are, so
/// GitHub, a node and this Mac run the same scripts. Marked narrowed, so the run records no green
/// of the suite at its base or for the tree and pays no debt. `None` for a suite that is not the
/// changed-exit-scripts runner, one that already names its scripts, or an unreadable branch.
pub(super) fn exit_own_step(
    c: &Ctx,
    suite: &Suite,
    reds: Option<&Vec<String>>,
) -> Option<StepNarrow> {
    if !runs_changed_exit_scripts(suite) || suite.command.starts_with("MASON_EXIT_ONLY=") {
        return None;
    }
    let list = test_step_exit_scripts(c, reds)?;
    if list.is_empty() {
        // Nothing to run is "not selected", not a pass of a script named `none`: no evidence,
        // no task green (#2374). The landing batch runs the scripts the change may affect.
        return Some(StepNarrow::NotRun(format!(
            "{}: not run, your change adds or edits no exit script; the landing batch runs the ones it may affect",
            suite.name
        )));
    }
    let s = narrowed_exit_step(suite, &list);
    let ids: Vec<&str> = list
        .iter()
        .map(|p| p.rsplit('/').next().unwrap_or(p).trim_end_matches(".sh"))
        .collect();
    let note = format!(
        "{}: narrowed to {} script(s) of your own and those red for you ({}); the landing batch runs the ones your change may affect",
        suite.name,
        list.len(),
        ids.join(", ")
    );
    Some(StepNarrow::Run(Box::new(s), note, None))
}

/// The step's `MASON_*` variables, with `MASON_HELD` naming what is leased for the
/// command about to run (not just the step's own `uses`).
/// What the test step does with one suite once narrowing is applied.
pub(super) enum StepNarrow {
    Whole,
    Run(Box<Suite>, String, Option<Vec<String>>),
    /// The suite is not run; the note says why (it runs whole later).
    NotRun(String),
}

/// The suite's `whole_later` claim, when it holds for this project now: `batch` needs a landing
/// tier that lists the suite, `ci` a `[ci]` section. A claim that does not hold changes nothing.
pub(super) fn whole_later_holds(c: &Ctx, suite: &Suite) -> Option<mason_testing::WholeLater> {
    let w = suite.whole_later?;
    let claim = [(suite.name.clone(), w.name().to_string())];
    let cfg = crate::landing::load_config(&c.d, c.project_id).ok()?;
    let ci = c.project.services.ci.is_some();
    mason_landing::config::whole_later_problems(&cfg, &claim, ci)
        .is_empty()
        .then_some(w)
}

/// A task's testing request, read from its overrides.
pub(crate) fn testing_of(d: &Daemon, task: u64) -> mason_core::testing_level::Testing {
    mason_core::testing_level::Testing::from_overrides(
        &d.store.task_overrides(task).unwrap_or_default(),
    )
}

/// The effective testing level of the task's change (#3303): what it filed, widened by what the
/// selector wants of the changed files, never narrowed unless the filer said `override`.
pub(super) fn effective_for(c: &Ctx, paths: Option<&[String]>) -> crate::scope::Effective {
    let all = match paths {
        Some(p) => p.to_vec(),
        None => worktree_paths(&c.wt, &c.project.base_ref()).unwrap_or_default(),
    };
    crate::scope::effective_level(
        testing_of(&c.d, c.task.0),
        &crate::scope::wants_for(&c.wt, &all),
    )
}

/// A suite with no build and no `uses` of its own or of its environment (a shell guard, the
/// format check): it costs seconds and no slot, so testing levels `none` and `smoke` keep it
/// (#3913). The step's own `uses` do not count, they are not the suite's need.
fn needs_nothing(def: &Definition, suite: &Suite) -> bool {
    suite.build.is_none() && suite_uses(def, suite).is_empty()
}

/// [`crate::scope::full_narrows`] for the task, over its own diff against the base.
fn filed_full_narrows(c: &Ctx) -> bool {
    let all = worktree_paths(&c.wt, &c.project.base_ref()).unwrap_or_default();
    crate::scope::full_narrows(
        testing_of(&c.d, c.task.0),
        &crate::scope::wants_for(&c.wt, &all),
    )
}

/// The level line the test step says, when the level is anything but the untouched default.
/// Below `medium` it names the `selected` suites that run because they need nothing.
pub(super) fn level_line<'a>(
    c: &Ctx,
    selected: impl IntoIterator<Item = &'a Suite>,
) -> Option<String> {
    use mason_core::testing_level::TestingLevel as L;
    let all = worktree_paths(&c.wt, &c.project.base_ref()).unwrap_or_default();
    let testing = testing_of(&c.d, c.task.0);
    let wants = crate::scope::wants_for(&c.wt, &all);
    let mut line = crate::scope::step_line(testing, &wants)?;
    if matches!(
        crate::scope::effective_level(testing, &wants).level,
        L::None | L::Smoke
    ) {
        let run: Vec<&str> = selected
            .into_iter()
            .filter(|s| needs_nothing(&c.def, s))
            .map(|s| s.name.as_str())
            .collect();
        if !run.is_empty() {
            line.push_str(&format!("; run as they need nothing: {}", run.join(", ")));
        }
    }
    Some(line)
}

/// What the effective level does to `suite` in the test step; `None` leaves it to the ordinary
/// selection (`medium`, the default: nothing changes).
fn level_step(c: &Ctx, suite: &Suite, reds: Option<&Vec<String>>) -> Option<StepNarrow> {
    use mason_core::testing_level::TestingLevel as L;
    // A filed level is read only when the task has one: the default changes nothing.
    let t = testing_of(&c.d, c.task.0);
    if !t.filed && !t.exact {
        return None;
    }
    // The task's own diff against the base, not only what changed since the last green step.
    let eff = effective_for(c, None);
    if eff.forced.is_some() {
        let _ = ensure_level_debt(&c.d, c.task, eff.level, eff.forced.as_deref());
    }
    match eff.level {
        L::Medium => None,
        // Filed `full`: the `medium` pick now, everything at landing (decision 4060).
        L::Full if filed_full_narrows(c) => None,
        L::Full => Some(StepNarrow::Whole),
        L::None | L::Smoke => {
            let _ = ensure_level_debt(&c.d, c.task, eff.level, eff.forced.as_deref());
            // A suite red since its last green is never left to a thinner run.
            if reds.is_some()
                || needs_nothing(&c.def, suite)
                || compile_only(&c.def, &c.step, suite)
            {
                return None;
            }
            let word = eff.level.word();
            if eff.level == L::Smoke && suite.narrow_packages {
                return Some(match narrow_packages_for_step(c, suite, None, None, Some(&[])) {
                    Ok((s, note, groups)) => StepNarrow::Run(
                        Box::new(s),
                        format!("{note}; testing level smoke: the smoke set only, the full test is owed"),
                        groups,
                    ),
                    Err(Some(note)) => StepNarrow::NotRun(note),
                    Err(None) => StepNarrow::Whole,
                });
            }
            Some(StepNarrow::NotRun(format!(
                "{}: not run at testing level {word}; the full test is owed as a debt",
                suite.name
            )))
        }
    }
}

pub(super) fn narrow_step(
    c: &Ctx,
    suite: &Suite,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    paths: Option<&[String]>,
) -> StepNarrow {
    // The task's testing level (#3303): `none` and `smoke` run less; `full` runs everything here
    // only when widened or with `override`.
    if let Some(n) = level_step(c, suite, reds) {
        return n;
    }
    // The exit scripts of a task's test step are its own (decision 1762), not the coverage map's.
    if let Some(own) = exit_own_step(c, suite, reds) {
        return own;
    }
    // A base-fix task that changes only docs has nothing for a cargo suite to prove (task 3117):
    // the red check runs (lint), the cargo tests do not, and the landing batch runs them whole.
    if suite.narrow_packages {
        let title =
            c.d.world()
                .ok()
                .and_then(|w| w.tasks.get(&c.task).map(|t| t.title.clone()));
        if let Some(title) = title.filter(|t| crate::base_fix_once::is_fix_title(t)) {
            let all = match (paths, since) {
                (Some(p), _) => Some(p.to_vec()),
                (None, Some(s)) => Some(s.paths.clone()),
                _ => worktree_paths(&c.wt, &c.project.base_ref()),
            };
            if all.is_some_and(|a| crate::base_fix_once::docs_only_fix(&title, &a)) {
                return StepNarrow::NotRun(format!(
                    "{}: not run, this base-fix change touches only docs; the red check ran and the landing batch runs the tests whole",
                    suite.name
                ));
            }
        }
    }
    // A landing split blamed this task for the suite alone: it runs whole once (decision 2502).
    if crate::blamed_whole::batch_of(&c.task_dir(), &suite.name).is_some() {
        return StepNarrow::Whole;
    }
    if suite.narrow_packages {
        let red_since = since.and(reds);
        let mut not_run = None;
        let step = package_step(red_since, || {
            match narrow_packages_for_step(c, suite, since, reds, paths) {
                Ok(x) => Some(x),
                Err(note) => {
                    not_run = note;
                    None
                }
            }
        });
        return match (step, not_run) {
            // A suite with reds since the last green step is never left unrun.
            (StepNarrow::Whole, Some(note)) if red_since.is_none() => StepNarrow::NotRun(note),
            (step, _) => step,
        };
    }
    let later = whole_later_holds(c, suite);
    narrow_units_for_step(c, suite, later, since, reds, paths).unwrap_or(StepNarrow::Whole)
}

/// [`narrow_step`] for a package-narrowed suite. Tests that failed since the last green step
/// (`red_since`) are not tracked by package, so the suite runs whole unless the narrowed pick
/// is known to hold every one of them ([`reds_in_pick`]). `narrow` gives `None` when the change
/// cannot be read or reaches everything: the suite runs whole.
pub(super) fn package_step(
    red_since: Option<&Vec<String>>,
    narrow: impl FnOnce() -> Option<(Suite, String, Option<Vec<String>>)>,
) -> StepNarrow {
    match narrow() {
        Some((s, ..)) if red_since.is_some_and(|r| !reds_in_pick(r, &s)) => StepNarrow::Whole,
        Some((s, n, g)) => StepNarrow::Run(Box::new(s), n, g),
        None => StepNarrow::Whole,
    }
}

/// The most of a task's own reds that run first in each shard of the main run.
pub(super) const FAIL_FIRST_CAP: usize = 20;

/// Whether a round's reds can all be run first: each is known by name, and there are no more
/// than it takes. A red with no names (a build, a hang) cannot be run by name.
pub(super) fn reds_fit_first_phase(reds: &[String]) -> bool {
    !reds.is_empty() && reds.len() <= FAIL_FIRST_CAP
}

/// The tests each shard of the main run runs first: the task's own reds that are not known-red,
/// when they all fit ([`reds_fit_first_phase`]); empty otherwise (nothing goes first).
pub(super) fn first_list(own_reds: &[String], known: &[String]) -> Vec<String> {
    if !reds_fit_first_phase(own_reds) {
        return vec![];
    }
    own_reds
        .iter()
        .filter(|t| !known.contains(t))
        .cloned()
        .collect()
}

/// Whether every red is known to be in `pick`'s tests: the pick names its tests
/// ([`Suite::selected_tests`], libtest filters) and each red contains one of them. A pick that
/// does not name its tests proves nothing, so the suite runs whole.
pub(super) fn reds_in_pick(reds: &[String], pick: &Suite) -> bool {
    !reds.is_empty()
        && reds
            .iter()
            .all(|r| pick.selected_tests.iter().any(|t| r.contains(t.as_str())))
}

/// The narrowed copy of `suite` for this task's test step (s386), with a note naming what it
/// runs, or `None` to run it whole: no `narrow_*` keys, the change unreadable, or
/// [`mason_testing::narrow::select`] picks nothing or most of it. With `whole_later`, see
/// [`mason_testing::narrow::select_later`].
pub(super) fn narrow_units_for_step(
    c: &Ctx,
    suite: &Suite,
    later: Option<mason_testing::WholeLater>,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    ordinary_paths: Option<&[String]>,
) -> Option<StepNarrow> {
    let n = suite.narrow.as_ref()?;
    // From a task's second test step on, the change is what differs from the last green step.
    let base = match since {
        Some(s) => s.tree.clone(),
        None => git::run(&c.wt, &["merge-base", &c.project.base_ref(), "HEAD"])
            .ok()?
            .trim()
            .to_string(),
    };
    let base = base.as_str();
    let paths = match (ordinary_paths, since) {
        (Some(p), _) => p.to_vec(),
        (None, Some(s)) => s.paths.clone(),
        _ => worktree_paths(&c.wt, &c.project.base_ref())?,
    };
    let listed = git::run(&c.wt, &["ls-files"]).ok()?;
    let files: std::collections::BTreeMap<String, String> = listed
        .lines()
        .filter(|p| mason_testing::glob::matches(&n.tests, p))
        .filter_map(|p| Some((p.to_string(), std::fs::read_to_string(c.wt.join(p)).ok()?)))
        .collect();
    let mut added: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    for p in paths.iter().filter(|p| files.contains_key(*p)) {
        let diff = git::run(&c.wt, &["diff", "-U0", base, "--", p]).unwrap_or_default();
        added.insert(p.clone(), added_lines(&diff));
    }
    // Star's coverage map (#1522): read once, with what this change needs to look itself up in it.
    let coverage = n.map.as_deref().map(|m| {
        std::fs::read_to_string(narrow_map_path(&c.wt, m))
            .map_err(|e| format!("unreadable: {e}"))
            .and_then(|t| mason_testing::narrow::Coverage::parse(&t))
    });
    let mut stale: std::collections::BTreeSet<String> = Default::default();
    let mut old_lines: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    if let Some(Ok(cov)) = &coverage {
        for p in paths
            .iter()
            .filter(|p| !mason_testing::glob::matches(&n.tests, p))
        {
            let same = !cov.dirty
                && git::run(&c.wt, &["diff", "--name-only", &cov.commit, base, "--", p])
                    .is_ok_and(|o| o.trim().is_empty());
            if !same {
                stale.insert(p.clone());
            }
            let diff = git::run(&c.wt, &["diff", "-U0", base, "--", p]).unwrap_or_default();
            old_lines.insert(p.clone(), old_side_lines(&diff));
        }
    }
    let view = match &coverage {
        Some(Ok(cov)) => Some(mason_testing::narrow::MapView {
            coverage: cov,
            stale: &stale,
            old_lines: &old_lines,
        }),
        _ => None,
    };
    let change = mason_testing::narrow::Change {
        paths: &paths,
        added: &added,
        map: view.as_ref(),
    };
    let map_note = match &coverage {
        None => String::new(),
        Some(Err(e)) => format!(" (narrow_map {e}; picked by test names)"),
        Some(Ok(_)) => map_note(&mason_testing::narrow::map_uses(n, &files, &change)),
    };
    let total = mason_testing::narrow::units(n, &files).len();
    let carried = |mut picked: Vec<mason_testing::narrow::Unit>| {
        // The tests that failed since the last green step run again whatever the change was.
        if let Some(r) = reds {
            for u in mason_testing::narrow::units(n, &files) {
                if r.iter().any(|f| red_in_unit(f, &u.name)) && !picked.contains(&u) {
                    picked.push(u);
                }
            }
        }
        picked
    };
    let (picked, case) = match later {
        None => (
            carried(mason_testing::narrow::select(n, &files, &change)?),
            None,
        ),
        Some(w) => match mason_testing::narrow::select_later(n, &files, &change) {
            mason_testing::narrow::Later::Whole => return None,
            mason_testing::narrow::Later::Run(u, case) => (carried(u), Some((w, case))),
            mason_testing::narrow::Later::NotRun => {
                let why = whole_later_why(n, &change);
                return Some(StepNarrow::NotRun(format!(
                    "{}: not run: {why}; runs whole at {}",
                    suite.name,
                    w.name()
                )));
            }
        },
    };
    let mut s = suite.clone();
    s.command = mason_testing::narrow::command(n, &picked);
    s.min_tests = 1;
    s.narrowed = true;
    let names: Vec<&str> = picked.iter().take(8).map(|u| u.name.as_str()).collect();
    let more = picked.len().saturating_sub(names.len());
    let list = format!(
        "{}{}",
        names.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    );
    let note = match case {
        None => format!(
            "{}: narrowed to {} of {} test units ({list}){map_note}; the landing batch runs it whole",
            suite.name,
            picked.len(),
            total
        ),
        Some((w, case)) => format!(
            "{}: narrowed to {} of {} test units ({list}){map_note}{}; runs whole at {}",
            suite.name,
            picked.len(),
            total,
            case.map_or(String::new(), |c| format!(" because {}", c.describe())),
            w.name()
        ),
    };
    Some(StepNarrow::Run(Box::new(s), note, None))
}

/// A run that ended red as vacuous: no test executed.
pub(super) fn narrow_vacuous(r: &SuiteRun) -> bool {
    matches!(
        r,
        SuiteRun::Product {
            red: Some((RedKind::Vacuous, _)),
            ..
        }
    )
}

/// Why nothing runs for a suite whose pick is empty and which has no smoke units.
pub(super) fn whole_later_why(
    n: &mason_testing::Narrow,
    change: &mason_testing::narrow::Change,
) -> &'static str {
    let never = change
        .paths
        .iter()
        .any(|p| n.never.iter().any(|g| mason_testing::glob::matches(g, p)));
    if never {
        "a changed path matches narrow_never, but none of the suite's tests is picked and narrow_smoke is empty"
    } else {
        "nothing in this change reaches its tests"
    }
}

/// A narrowed suite, its step note and its target groups.
pub(super) type NarrowedStep = (Suite, String, Option<Vec<String>>);

/// The package-mode narrowing of `suite` for a task's test step (s396): its `dev_command`
/// (and `dev_build`) with `{packages}` for the crates the change touches and their dependents,
/// as `run_check` does. `None` (runs whole) when the suite has no `dev_command`, or no package
/// list can be found. Like a test-unit narrowing, it records no evidence.
pub(super) fn narrow_packages_for_step(
    c: &Ctx,
    suite: &Suite,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    ordinary_paths: Option<&[String]>,
) -> Result<NarrowedStep, Option<String>> {
    let dc = suite.dev_command.as_ref().ok_or(None)?;
    let all = match (ordinary_paths, since) {
        (Some(p), _) => p.to_vec(),
        (None, Some(s)) => s.paths.clone(),
        _ => worktree_paths(&c.wt, &c.project.base_ref()).ok_or(None)?,
    };
    let (paths, dropped) = split_for_suite(&c.def, suite, &all);
    // A `{tests_for_change}` command narrows to test targets and adds the smoke set (decision
    // 0539); a `{packages}` one to whole packages.
    let named = [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    // `impact_budget`: the map's extra picks run in rank order up to the budget; the rest wait
    // for the landing batch (decision 1667).
    // The table form budgets by the tier of the whole change, and the brake turns it off while the
    // backstop is stale (decision 2806).
    let eff = crate::impact_brake::effective(
        &c.d,
        &c.project.id,
        crate::whole_every::schedule_of(&c.project).as_deref(),
        suite,
        &c.wt,
        &all,
        crate::daemon::now_ms(),
    );
    // Overloaded: direct tests only, the rest owed (#3139).
    let (eff, overloaded) =
        crate::impact_brake::under_load(eff, &c.d.cfg.flow, &crate::impact_brake::load_of(&c.d));
    let budget = eff.limit.map(|d| crate::affected::Budget {
        limit_ms: d.as_millis() as u64,
        times: c
            .d
            .store
            .test_medians(&c.project.id, &suite.name, None)
            .unwrap_or_default(),
        failed: reds.into_iter().flatten().cloned().collect(),
    });
    // A change whose only cargo-mapped paths are new stage, decision and exit files every task
    // adds for itself does not add the smoke set (decision 1978).
    let own_only =
        crate::scope::wants_tests(dc) && crate::scope::only_new_own_files_in(&c.wt, &paths);
    // A task filed `full` always runs the regression set in its test step (decision 4060).
    let always_regression = filed_full_narrows(c);
    // The project's test groups: what the testing step does not run of the pick (rule `testing`).
    let groups_plan = crate::scope::wants_tests(dc)
        .then(|| testing_plan(c, suite, reds))
        .flatten();
    let narrow = |plan: Option<(&crate::group_run::Plan<'_>, &Carried)>| {
        let known = plan.map(|_| crate::filtercheck::universe(&c.wt).tests);
        let filter = |pkgs: &[crate::affected::Pkg], lines: &[String]| match (plan, &known) {
            (Some((p, kept)), Some(k)) => apply_carrying(p, kept, pkgs, k, lines),
            _ => Default::default(),
        };
        crate::scope::narrow_grouped(
            &c.wt,
            &paths,
            crate::scope::wants_tests(dc),
            !own_only,
            &named,
            budget.as_ref(),
            true,
            &filter,
            always_regression,
        )
    };
    // A list too long to pass is shortened; one that cannot be leaves nothing out. The pick
    // itself still stands.
    let mut too_long = false;
    let n = match groups_plan {
        Some((mut plan, carried)) => {
            let built = crate::group_run::fit_left_out(
                &mut plan,
                |p| {
                    let r = narrow(Some((p, &carried)));
                    let f = match &r {
                        Ok((_, Some((f, _)))) => f.clone(),
                        _ => Default::default(),
                    };
                    (r, f)
                },
                |r| match r {
                    Ok(((filtered, ..), Some(_))) => {
                        narrowed_len(suite, filtered) <= NARROWED_COMMAND_MAX_BYTES
                    }
                    _ => true,
                },
            );
            match built {
                Some((r, f)) => r.map(|(sel, grouped)| (sel, grouped.map(|(_, bare)| (f, bare)))),
                None => {
                    too_long = true;
                    narrow(None)
                }
            }
        }
        None => narrow(None),
    };
    let (n, deferred, what_drove, selected, grouped) = match n {
        Ok(((n, notes, deferred, selected), grouped)) => {
            (n, deferred, notes.first().cloned(), selected, grouped)
        }
        Err(why) if own_only && why == "no test target reads what changed" => {
            return Err(Some(format!(
                "{}: only new stage/exit files changed; smoke set not added, and no test reads them, so it does not run",
                suite.name
            )));
        }
        Err(why) => {
            // A path that reaches every target (a root file) or no cargo: the suite runs whole.
            eprintln!(
                "suite {}: runs whole because {why} ({} changed paths)",
                suite.name,
                paths.len()
            );
            return Err(None);
        }
    };
    if let Some((f, _)) = &grouped {
        if matches!(&n, crate::scope::Narrow::Targets(t) if t.is_empty()) {
            return Err(Some(nothing_in_groups(&suite.name, f)));
        }
    }
    let (mut n, mut selected) = (n, selected);
    let widened = fit_narrow(&mut n, |n| narrowed_len(suite, n)).map_err(|len| {
        eprintln!(
            "suite {}: runs whole because {}",
            suite.name,
            too_long_why(len)
        );
        None
    })?;
    if !widened.is_empty() {
        // Which of a widened target's tests run is not named, so the selection check is off.
        selected.clear();
    }
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let medians = c.d.store.target_medians(&c.project.id, &suite.name).ok();
    // A shard runner reads the names left out from its `run.json`.
    let shard_pick = grouped.as_ref().map_or(&n, |(_, bare)| bare);
    let (shard, split_note) = dev_shard_noted(suite, shard_pick, medians.as_ref(), false);
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    s.selected_tests = selected;
    let left = left_out_note(&dropped);
    let note = format!(
        "{}: narrowed to {}{}; the landing batch runs it whole",
        suite.name,
        n.describe(),
        if left.is_empty() {
            String::new()
        } else {
            format!(" ({left})")
        }
    );
    let mut note = match split_note {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    if let Some(w) = widened_note(&suite.name, &widened) {
        eprintln!("suite {w}");
        note = format!("{note}; {w}");
    }
    // What made the pick the size it is (the first of the narrowing's notes).
    if let Some(w) = what_drove {
        eprintln!("suite {}: {w}", suite.name);
        note = format!("{note}; {w}");
    }
    if let Some(why) = &eff.braked {
        let line = format!("tier budgets off: {why}; every impact pick runs");
        eprintln!("suite {}: {line}", suite.name);
        note = format!("{note}; {line}");
    }
    if let Some(b) = eff.limit.filter(|_| !deferred.is_empty()) {
        let file = c.task_dir().join(crate::impact_brake::NAMES_FILE);
        let line = if eff.owed {
            let debt = crate::impact_brake::owe_deferred_why(
                &c.d,
                &c.project.id,
                c.task.0,
                &deferred,
                eff.tier,
                overloaded.as_deref(),
                crate::daemon::now_ms(),
            );
            crate::impact_brake::deferred_note(deferred.len(), debt, eff.tier)
        } else {
            let _ = std::fs::write(&file, deferred.join("\n") + "\n");
            deferred_line(deferred.len(), b)
        };
        eprintln!("suite {}: {line}", suite.name);
        note = format!("{note}; {line}");
    }
    // A run that leaves tests out is no run of the targets it names: none is reused or recorded.
    let groups = match &n {
        crate::scope::Narrow::Targets(t) if grouped.is_none() => Some(t.clone()),
        _ => None,
    };
    if let Some((f, _)) = grouped {
        s.selected_tests
            .retain(|x| f.kept.iter().any(|k| k.contains(x.as_str())));
        note = format!("{note}; {}", f.note());
        s.left_out = f.left;
    }
    if too_long {
        note = format!("{note}; test groups: the list to leave out is too long to pass, so nothing is left out");
    }
    if own_only {
        note = format!(
            "{note}; {}: only new stage/exit files changed; smoke set not added",
            suite.name
        );
    }
    Ok((s, note, groups))
}

/// The note of a suite whose every picked test is left out: not run, which is neither a pass of
/// those tests nor a failure.
pub(super) fn nothing_in_groups(suite: &str, f: &crate::group_run::Filtered) -> String {
    if f.by_group.is_empty() {
        return format!("{suite}: {ALL_CREDITED}; {}", f.note());
    }
    format!(
        "{suite}: not run, nothing in this step's groups; {}",
        f.note()
    )
}

/// What [`nothing_in_groups`] says when every picked test is green on the tree already: the suite
/// is reused, not merely left out.
pub(super) const ALL_CREDITED: &str = "every picked test already green on this tree, not run again";

/// What the testing step's test groups say of `suite` for this task, or `None` when the project
/// has none or the owner's `--testing-override` asked for everything.
fn testing_plan<'a>(
    c: &'a Ctx,
    suite: &Suite,
    reds: Option<&Vec<String>>,
) -> Option<(crate::group_run::Plan<'a>, Carried)> {
    let t = testing_of(&c.d, c.task.0);
    if t.exact && t.level == mason_core::testing_level::TestingLevel::Full {
        return None;
    }
    // A red whose test is not named cannot be picked out: run all of it.
    if reds.is_some_and(Vec::is_empty) {
        return None;
    }
    let forced: std::collections::BTreeSet<String> = reds.into_iter().flatten().cloned().collect();
    let tree = git::run(&c.wt, &["rev-parse", "HEAD^{tree}"]).ok()?;
    // What the task's own earlier runs passed, whether they ended green, red or cut.
    let (same, mut earlier) = super::keeppass::carried(
        &c.d,
        &c.project.id,
        &c.def,
        suite,
        &c.wt,
        c.task.0,
        tree.trim(),
    );
    if same.is_empty()
        && earlier.is_empty()
        && crate::test_groups::groups_of(&c.d, &c.project.id).is_none()
    {
        return None;
    }
    // Passed on this very tree already, here or elsewhere: not run again, unless it must.
    let mut credited = step_credit(&c.d, &c.project.id, &c.def, suite, &c.wt, tree.trim()).0;
    credited.extend(develop_passes(
        &c.d,
        &c.project.id,
        &c.def,
        suite,
        &c.wt,
        tree.trim(),
    ));
    let mut kept: std::collections::BTreeSet<String> = same.union(&earlier).cloned().collect();
    for known in crate::knownred::known_for(&c.d.store, &suite.name) {
        credited.remove(&known.test);
        kept.remove(&known.test);
    }
    credited.retain(|n| !forced.contains(n));
    kept.retain(|n| !forced.contains(n) && !credited.contains(n));
    earlier.retain(|n| kept.contains(n));
    let plan = crate::group_run::Plan {
        d: &c.d,
        project: &c.project.id,
        suites: vec![suite.name.clone()],
        step: mason_core::test_groups::Step::Testing,
        forced,
        credited,
    };
    Some((plan, Carried { kept, earlier }))
}

/// What a task's own earlier runs spare a testing step, beside what [`step_credit`] does.
struct Carried {
    kept: std::collections::BTreeSet<String>,
    /// Those of `kept` that passed on an earlier tree only.
    earlier: std::collections::BTreeSet<String>,
}

/// The longest command lines, and the most bytes of carried names, a pick may grow to by leaving
/// out what the task's earlier runs passed.
const CARRIED_LINES_MAX: usize = 64 * 1024;
const CARRIED_NAMES_MAX: usize = 48 * 1024;

/// [`crate::group_run::apply`], also leaving out what earlier runs of the task passed. They never
/// leave nothing to run: a run that was red may have been red for something no test name says
/// (a binary, a doc test, a later command), so the step still runs and is judged. A list too long
/// for a command keeps the slowest tests, or else none.
fn apply_carrying(
    plan: &crate::group_run::Plan<'_>,
    carried: &Carried,
    pkgs: &[crate::affected::Pkg],
    known: &[crate::filtercheck::Known],
    lines: &[String],
) -> crate::group_run::Filtered {
    let without = || crate::group_run::apply(plan, pkgs, known, lines);
    if carried.kept.is_empty() {
        return without();
    }
    let with = |names: &std::collections::BTreeSet<String>| {
        let mut p = crate::group_run::Plan {
            d: plan.d,
            project: plan.project,
            suites: plan.suites.clone(),
            step: plan.step,
            forced: plan.forced.clone(),
            credited: plan.credited.clone(),
        };
        p.credited.extend(names.iter().cloned());
        let mut f = crate::group_run::apply(&p, pkgs, known, lines);
        f.earlier = f
            .left
            .iter()
            .filter(|n| carried.earlier.contains(*n))
            .count();
        f
    };
    let fits = |f: &crate::group_run::Filtered| {
        f.lines.iter().map(String::len).sum::<usize>() <= CARRIED_LINES_MAX
    };
    let mut f = with(&carried.kept);
    if !f.nothing() && !fits(&f) {
        let medians = plan
            .d
            .store
            .test_medians(plan.project, &plan.suites[0], None)
            .unwrap_or_default();
        let mut slow: Vec<&String> = carried.kept.iter().collect();
        slow.sort_by_key(|n| std::cmp::Reverse(medians.get(n.as_str()).copied()));
        let mut bytes = 0;
        let some = slow
            .into_iter()
            .take_while(|n| {
                bytes += n.len() + " --skip ".len();
                bytes <= CARRIED_NAMES_MAX
            })
            .cloned()
            .collect();
        f = with(&some);
    }
    if f.nothing() || !fits(&f) {
        return without();
    }
    f
}

/// The names the testing step counts as green on `tree` from earlier runs, and whether that
/// tree has any of its own (else they are folded in from an earlier one, #3147).
fn step_credit(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tree: &str,
) -> (std::collections::BTreeSet<String>, bool) {
    let own = super::credit_for(d, project, def, suite, tree, "local", None);
    if let Some(cr) = own {
        return (cr.names, true);
    }
    let folded = super::credit_for(d, project, def, suite, tree, "local", Some(wt));
    (folded.map(|cr| cr.names).unwrap_or_default(), false)
}

/// The tests of a `develop` group that a local `run_check` saw pass on this very tree, as the
/// testing step credits them: none without test groups. A name two source files hold is left
/// out: the pass may be the other one's.
fn develop_passes(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tree: &str,
) -> Vec<String> {
    if crate::test_groups::groups_of(d, project).is_none() {
        return vec![];
    }
    let family = super::family_hash(def, suite);
    let passed: Vec<String> = d
        .store
        .credited_all(project, &family, tree, super::DEVELOP_KIND)
        .unwrap_or_default()
        .into_iter()
        .collect();
    if passed.is_empty() {
        return passed;
    }
    let out: std::collections::BTreeSet<String> = crate::test_groups::left_out_in(
        d,
        project,
        &[&suite.name],
        &passed,
        mason_core::test_groups::Step::Develop,
    )
    .into_iter()
    .map(|(name, _)| name)
    .collect();
    let universe = crate::filtercheck::universe(wt).tests;
    passed
        .into_iter()
        .filter(|n| !out.contains(n) && universe.iter().filter(|k| &k.full == n).count() < 2)
        .collect()
}

/// The tests the testing step's own runs on this Mac saw pass on this very tree. A name two
/// source files hold is left out: the pass may be the other one's.
fn local_step_passes(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tree: &str,
) -> Vec<String> {
    let family = super::family_hash(def, suite);
    let passed = d
        .store
        .credited_all(project, &family, tree, super::LOCAL_STEP_KIND)
        .unwrap_or_default();
    if passed.is_empty() {
        return vec![];
    }
    let universe = crate::filtercheck::universe(wt).tests;
    passed
        .into_iter()
        .filter(|n| universe.iter().filter(|k| &k.full == n).count() < 2)
        .collect()
}

/// Every test a batch member's testing step passed, or credited, on its green tree `tree`.
/// `wt` holds that tree. A name seen red on it is not one.
pub(crate) fn member_passes(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tree: &str,
) -> std::collections::BTreeSet<String> {
    let (mut names, own) = step_credit(d, project, def, suite, wt, tree);
    // The step folded before its run gave the tree greens of its own.
    if own {
        if let Some((_, folded, _)) = super::folded_credit(&d.store, wt, project, def, suite, tree)
        {
            names.extend(folded);
        }
    }
    names.extend(develop_passes(d, project, def, suite, wt, tree));
    names.extend(local_step_passes(d, project, def, suite, wt, tree));
    let family = super::family_hash(def, suite);
    for red in d
        .store
        .red_names(project, &family, tree)
        .unwrap_or_default()
    {
        names.remove(&red);
    }
    names
}

/// The test groups on a suite the step would run whole (a level widened to `full`, a changed
/// definition, a red outside the pick): its `dev_command` over the workspace less what is left
/// out. `whole` as it is when the groups leave nothing out or the command cannot be filtered.
pub(super) fn grouped_whole(c: &Ctx, suite: &Suite, reds: Option<&Vec<String>>) -> StepNarrow {
    let Some(dc) = suite
        .dev_command
        .as_ref()
        .filter(|dc| crate::scope::wants_tests(dc))
    else {
        return StepNarrow::Whole;
    };
    let Some((mut plan, carried)) = testing_plan(c, suite, reds) else {
        return StepNarrow::Whole;
    };
    let Some(pkgs) = crate::group_run::packages_of(&c.wt) else {
        return StepNarrow::Whole;
    };
    let known = crate::filtercheck::universe(&c.wt).tests;
    let built = crate::group_run::fit_left_out(
        &mut plan,
        |p| {
            let f = apply_carrying(p, &carried, &pkgs, &known, &["--workspace".to_string()]);
            let mut s = suite.clone();
            let run = crate::scope::Narrow::Targets(f.lines.clone());
            s.command = crate::scope::expand(dc, &run, false);
            (s, f)
        },
        |s| oversized_command(s).is_none(),
    );
    let Some((mut s, f)) = built else {
        return StepNarrow::Whole;
    };
    if f.left.is_empty() {
        return StepNarrow::Whole;
    }
    if f.nothing() {
        return StepNarrow::NotRun(nothing_in_groups(&suite.name, &f));
    }
    s.narrowed = true;
    s.min_tests = 1;
    let note = format!(
        "{}: runs less than the whole suite; {}",
        suite.name,
        f.note()
    );
    s.left_out = f.left;
    StepNarrow::Run(Box::new(s), note, None)
}

/// The batch (or landed range) a landing run of the test groups is for.
pub(crate) struct AtLanding<'a> {
    pub d: &'a Daemon,
    pub project: &'a str,
    /// The tree under test.
    pub wt: &'a Path,
    /// What it is compared with: the tests added or edited since run whatever their group.
    pub base: &'a str,
    /// The tasks in it: the tests one of them was filed to fix run whatever their group.
    pub tasks: &'a [u64],
    /// Tests seen red in this run of them: run whatever their group.
    pub reds: &'a std::collections::BTreeSet<String>,
    /// Tests a member passed with nothing since that reaches them: they need not run again.
    pub passed: &'a std::collections::BTreeSet<String>,
    /// Tests the `regression` suite passed on this tree in this round (#4464).
    pub regression: &'a std::collections::BTreeSet<String>,
    /// `passed` was found under `member_passes = "overlap"` (#4446), over this many files.
    pub overlap: Option<usize>,
    /// Those of `passed` that no member vouches for, only an earlier round of this batch
    /// (#4465), with that round's number.
    pub rounds: &'a std::collections::BTreeMap<String, u64>,
}

/// What the note of a run says of the tests left out because a member passed them. A batch with
/// it settles no debt.
pub(crate) const MEMBER_PASSED: &str = "left out because a member already passed";
/// The end of the same for the tests an earlier round of the batch passed (#4465).
pub(crate) const ROUND_PASSED: &str = "of this batch passed them";
/// The same of the tests the `regression` suite passed in the batch (#4464).
const REGRESSION_PASSED: &str =
    "regression test(s) not run again: the regression suite passed them on this tree";

/// What the landing step's test groups make of one suite.
pub(crate) enum LandingGroups {
    /// Nothing is left out; with a note when the list was too long to pass.
    Same(Option<String>),
    /// Every picked test is left out: the suite is not run.
    Nothing(String),
    /// The suite that runs, and what it leaves out.
    Run(Box<Suite>, String),
}

/// The tests of the smoke and regression sets: they run whatever their group.
fn set_names(
    wt: &Path,
    pkgs: &[crate::affected::Pkg],
    known: &[crate::filtercheck::Known],
) -> std::collections::BTreeSet<String> {
    let mut lines = vec![];
    for file in [crate::scope::SMOKE_FILE, crate::scope::REGRESSION_FILE] {
        if let Ok(text) = std::fs::read_to_string(wt.join(file)) {
            let mut groups = Default::default();
            lines.extend(crate::affected::add_smoke(&mut groups, &text));
            lines.extend(crate::affected::render(&groups));
        }
    }
    crate::group_run::names_of(pkgs, known, &lines)
}

/// What a landing run of `picked` (`suite` as narrowed, its command lines `lines`) leaves out:
/// by the landing step's test groups, and what a member already passed. `binaries` is a command
/// that names test binaries, which is only added to. A command that goes through
/// `scripts/test-shard.py` does not carry the names, so their number has no limit: the run reads
/// them from a file ([`Suite::left_by_file`]) or its `run.json`. Any other gets them as `--skip`.
pub(crate) fn landing_groups(
    at: &AtLanding<'_>,
    suite: &Suite,
    picked: &Suite,
    lines: &[String],
    binaries: bool,
) -> LandingGroups {
    use mason_core::test_groups::Step;
    let same = || LandingGroups::Same(None);
    let grouped =
        crate::test_groups::groups_of(at.d, at.project).is_some_and(|g| g.filters(Step::Landing));
    if lines.is_empty()
        || suite.name == super::REGRESSION_SUITE
        || (!grouped && at.passed.is_empty() && at.regression.is_empty())
    {
        return same();
    }
    let Some(dc) = suite
        .dev_command
        .as_deref()
        .filter(|dc| crate::scope::wants_tests(dc))
    else {
        return same();
    };
    let Some(pkgs) = crate::group_run::packages_of(at.wt) else {
        return same();
    };
    let known = crate::filtercheck::universe(at.wt).tests;
    // Run whatever says otherwise: the known reds and what a member was filed to fix.
    let now = crate::daemon::now_ms();
    let mut must = at.reds.clone();
    let mut fixes = std::collections::BTreeSet::new();
    for name in [suite.name.as_str(), super::CARGO_SUITE] {
        fixes.extend(crate::autoquarantine::fixed_by(
            &at.d.store,
            name,
            at.tasks,
            now,
        ));
        // The whole ledger: quarantines and the reds of the base.
        must.extend(
            crate::knownred::known_at(&at.d.store, name, at.base)
                .into_iter()
                .map(|k| k.test),
        );
    }
    must.extend(fixes.iter().cloned());
    // What the regression suite passed, by a name only one test of the tree holds.
    let mut places: std::collections::HashMap<&str, usize> = Default::default();
    for k in &known {
        *places.entry(k.full.as_str()).or_default() += 1;
    }
    let regression: std::collections::BTreeSet<String> = at
        .regression
        .difference(&must)
        .filter(|n| places.get(n.as_str()) == Some(&1))
        .cloned()
        .collect();
    // Run whatever their group.
    let mut forced = std::collections::BTreeSet::new();
    if grouped {
        forced = crate::group_run::changed_tests(at.wt, at.base);
        forced.extend(fixes);
        forced.extend(set_names(at.wt, &pkgs, &known));
        forced.extend(at.reds.iter().cloned());
    }
    let mut suites = vec![suite.name.clone()];
    if suite.name != super::CARGO_SUITE {
        suites.push(super::CARGO_SUITE.to_string());
    }
    let mut plan = crate::group_run::Plan {
        d: at.d,
        project: at.project,
        suites,
        step: Step::Landing,
        forced,
        credited: at
            .passed
            .difference(&must)
            .chain(&regression)
            .cloned()
            .collect(),
    };
    let by_file = if binaries { &picked.command } else { dc }.contains("test-shard.py");
    let build = |f: &crate::group_run::Filtered| -> Suite {
        let mut s = picked.clone();
        if binaries {
            if by_file {
                return s;
            }
            let dashes = if s.command.contains(" -- ") {
                ""
            } else {
                " --"
            };
            let skips: String = f.left.iter().map(|n| format!(" --skip {n}")).collect();
            s.command = format!("{}{dashes}{skips}", s.command);
            return s;
        }
        // A shard runner reads the names left out from its `run.json`.
        let bare = crate::scope::Narrow::Targets(f.bare.clone());
        let run = crate::scope::Narrow::Targets(if by_file { &f.bare } else { &f.lines }.clone());
        s.command = crate::scope::expand(dc, &run, false);
        if let Some(db) = &suite.dev_build {
            s.build = Some(crate::scope::expand(db, &run, true));
        }
        if !picked.narrowed {
            let medians = at.d.store.target_medians(at.project, &suite.name).ok();
            let (shard, _) = dev_shard_noted(suite, &bare, medians.as_ref(), true);
            cap_landing_shards(&mut s, shard.is_some());
            s.dev_shard_command = shard;
        } else if picked.dev_shard_command.is_some() {
            s.dev_shard_command = suite
                .dev_shard_command
                .as_deref()
                .map(|t| crate::scope::expand(t, &bare, false));
        }
        s
    };
    let again =
        |f: &crate::group_run::Filtered| f.left.iter().filter(|n| regression.contains(*n)).count();
    // Left out for a member before the list is shortened to fit: the first try's count.
    let mut passed_picked = None;
    let built = crate::group_run::fit_left_out(
        &mut plan,
        |p| {
            let f = crate::group_run::apply(p, &pkgs, &known, lines);
            passed_picked.get_or_insert(f.credited - again(&f));
            (build(&f), f)
        },
        |s| oversized_command(s).is_none(),
    );
    let Some((mut s, f)) = built else {
        return LandingGroups::Same(Some(format!(
            "{}: test groups: the list to leave out is too long to pass, so nothing is left out",
            suite.name
        )));
    };
    let by_passed = f.credited - again(&f);
    let unfit_member = passed_picked.unwrap_or_default().saturating_sub(by_passed);
    // Of those, the ones only an earlier round of the batch vouches for, by its number.
    let mut by_round = std::collections::BTreeMap::<u64, usize>::new();
    for name in &f.left {
        if let Some(round) = at.rounds.get(name).filter(|_| !regression.contains(name)) {
            *by_round.entry(*round).or_default() += 1;
        }
    }
    let from_rounds = by_round.values().sum::<usize>().min(by_passed);
    let by_member = by_passed - from_rounds;
    let too_long = if unfit_member > 0 {
        format!("; {unfit_member} more a member passed still run: the command would be too long")
    } else {
        String::new()
    };
    if f.left.is_empty() {
        return LandingGroups::Same(
            (!too_long.is_empty()).then(|| format!("{}{too_long}", suite.name)),
        );
    }
    let mut parts = vec![];
    if !f.by_group.is_empty() {
        let groups = crate::group_run::Filtered {
            credited: 0,
            unfit_credited: 0,
            ..f.clone()
        };
        parts.push(groups.note());
    } else if f.unfit_grouped > 0 {
        parts.push(format!(
            "test groups: {} more did not fit the command",
            f.unfit_grouped
        ));
    }
    if by_member > 0 {
        parts.push(format!(
            "{} test(s) {MEMBER_PASSED} them{}{too_long}",
            by_member,
            at.overlap
                .map(|k| format!(" (overlap rule: {k} file(s) both sides changed)"))
                .unwrap_or_default()
        ));
    } else if !too_long.is_empty() {
        parts.push(too_long.trim_start_matches("; ").to_string());
    }
    parts.extend(by_round.iter().map(|(round, left)| {
        format!("{left} test(s) left out because round {round} {ROUND_PASSED}")
    }));
    if again(&f) > 0 {
        parts.push(format!("{} {REGRESSION_PASSED}", again(&f)));
    }
    let said = parts.join("; ");
    if f.nothing() {
        return LandingGroups::Nothing(if f.by_group.is_empty() {
            let by = match (by_member, again(&f)) {
                (0, 0) if from_rounds > 0 => "in an earlier round of the batch",
                (_, 0) => "for a member",
                (0, _) => "in the regression suite",
                _ => "for a member or in the regression suite",
            };
            format!(
                "{}: not run, every picked test passed {by}; {said}",
                suite.name
            )
        } else {
            format!(
                "{}: not run, nothing in this step's groups; {said}",
                suite.name
            )
        });
    }
    s.narrowed = true;
    s.min_tests = 1;
    s.selected_tests
        .retain(|x| f.kept.iter().any(|k| k.contains(x.as_str())));
    let note = format!("{}: {said}", suite.name);
    s.left_by_file = by_file.then(|| {
        let grouped: std::collections::BTreeSet<&String> = f.grouped.iter().collect();
        f.left
            .iter()
            .filter(|n| !grouped.contains(n))
            .cloned()
            .collect()
    });
    s.left_out = f.left;
    LandingGroups::Run(Box::new(s), note)
}

/// The log line for impact picks the budget deferred to landing.
pub(super) fn deferred_line(n: usize, budget: Duration) -> String {
    format!(
        "{n} impact-selected tests deferred to landing: over the {} min budget",
        budget.as_secs() / 60
    )
}

/// A batch suite narrowed to the union diff `base..HEAD` in `wt` (s804): its `dev_command` (and
/// `dev_build`) over the affected tests plus the smoke set, the pick a task's test step makes.
/// `Err` says why it runs whole: no `dev_command`, an empty union, or a path that reaches every
/// target (`Cargo.lock`, `Cargo.toml`, `build.rs`, `tests/support/**`, ...). The copy is marked
/// narrowed, so it records no evidence.
pub fn narrow_for_batch(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
) -> Result<(Suite, String), String> {
    narrow_for_batch_plus(def, suite, wt, base, &[], None).map(|(s, note, _)| (s, note))
}

/// Starts the `Err` of [`narrow_for_batch_plus`] that says the suite has nothing to run for the
/// batch: the rest of the text is the note to record.
pub const BATCH_NOT_RUN: &str = "not run: ";

/// Is every path a doc (`docs/**` or a markdown file)? An empty union counts as docs only.
pub fn docs_only(paths: &[String]) -> bool {
    paths
        .iter()
        .all(|p| p.starts_with("docs/") || p.ends_with(".md"))
}

/// Add the landing `exit` tier's suites (decision 2161) to a batch's picked suites. They choose
/// their own scripts from the diff, so the impact map does not select them; a docs-only union
/// skips them, and a name the definition lacks is left out.
pub fn add_exit_tier(
    picked: &mut Vec<String>,
    exit: &[String],
    paths: &[String],
    defined: impl Fn(&str) -> bool,
) {
    if docs_only(paths) {
        return;
    }
    for s in exit {
        if defined(s) && !picked.contains(s) {
            picked.push(s.clone());
        }
    }
}

/// [`narrow_for_batch`], running the target groups `extra` too: the red tests of a ticketed
/// red full test (s1323). A suite whose `dev_command` takes no target groups cannot run them,
/// so it runs whole. Also returns the target groups the copy runs (none for a package pick).
pub fn narrow_for_batch_plus(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
    extra: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<(Suite, String, Vec<String>), String> {
    narrow_for_batch_paths(
        def,
        suite,
        wt,
        base,
        extra,
        medians,
        None,
        &mut String::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn narrow_for_batch_paths(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
    extra: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
    ordinary_paths: Option<&[String]>,
    explanation: &mut String,
) -> Result<(Suite, String, Vec<String>), String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    let paths;
    let all = match ordinary_paths {
        Some(paths) => paths,
        None => {
            paths = definition_selection::paths_between(wt, base, "HEAD")
                .ok_or("the union diff could not be read")?;
            &paths
        }
    };
    if all.is_empty() {
        return Err("the union changes nothing".into());
    }
    let (paths, dropped) = split_for_suite(def, suite, all);
    let named = [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    // A union whose only cargo-mapped paths are new stage, decision and exit files adds no smoke
    // set, and when no test reads them the suite is not run at landing (decision 2056). Red
    // tests to re-run (`extra`) keep today's behaviour.
    let own_only = extra.is_empty()
        && crate::scope::wants_tests(dc)
        && crate::scope::only_new_own_files_since(wt, Some(base), &paths);
    let mut n = match crate::scope::narrow_noted(
        wt,
        &paths,
        crate::scope::wants_tests(dc),
        !own_only,
        &named,
    ) {
        Ok((n, notes)) => {
            *explanation = notes
                .into_iter()
                .next()
                .unwrap_or_else(|| format!("{} changed file(s), {}", all.len(), n.describe()));
            n
        }
        Err(why) if own_only && why == "no test target reads what changed" => {
            return Err(format!(
                "{BATCH_NOT_RUN}{}: only new stage/exit files and client paths changed; not run at landing; the nightly full test runs it",
                suite.name
            ));
        }
        Err(why) => return Err(why),
    };
    if !extra.is_empty() {
        let crate::scope::Narrow::Targets(runs) = &mut n else {
            return Err(
                "the red tests of the last full test cannot be added to its dev_command".into(),
            );
        };
        for g in extra {
            if !runs.contains(g) {
                runs.push(g.clone());
            }
        }
    }
    let widened = fit_narrow(&mut n, |n| narrowed_len(suite, n)).map_err(too_long_why)?;
    // A pick whose whole-package groups cover every workspace member is the whole suite: its
    // own `command` runs the same tests in one build (decision 2086). Running whole never runs
    // fewer tests than the pick.
    let whole = crate::scope::whole_packages(&n);
    if !whole.is_empty() && crate::scope::workspace_members(wt).is_some_and(|m| m.is_subset(&whole))
    {
        return Err("the pick covers every package".into());
    }
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (shard, split_note) = dev_shard_noted(suite, &n, medians, true);
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    let left = left_out_note(&dropped);
    let note = format!(
        "{}: narrowed to {} over the batch's {} changed file(s){}; the scheduled full test runs it whole",
        suite.name,
        n.describe(),
        all.len(),
        if left.is_empty() {
            String::new()
        } else {
            format!(" ({left})")
        }
    );
    let note = match split_note {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    let note = match widened_note(&suite.name, &widened) {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    // Say when several whole-package groups were folded into one cargo run (decision 2086).
    let folded = match &n {
        crate::scope::Narrow::Targets(t) => {
            t.iter()
                .filter(|g| crate::scope::plain_packages(g).is_some())
                .count()
                > 1
        }
        crate::scope::Narrow::Packages(_) => false,
    };
    let note = if folded {
        format!("{note}; narrowed to {} packages in one run", whole.len())
    } else {
        note
    };
    // The target groups it runs, for the batch header's expected total (#2258).
    let groups = match n {
        crate::scope::Narrow::Targets(t) => t,
        crate::scope::Narrow::Packages(_) => vec![],
    };
    Ok((s, note, groups))
}

/// A batch-tier suite at testing level `smoke` (#3303): its `dev_command` over the smoke set
/// alone. `Err` says why it cannot be given (no `dev_command`, no smoke set).
pub fn narrow_for_batch_smoke(
    suite: &Suite,
    wt: &Path,
) -> Result<(Suite, String, Vec<String>), String> {
    use crate::scope::{LevelRun, Narrow};
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    let named = [Some(suite.command.as_str()), suite.dev_command.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let n = match crate::scope::level_run(
        wt,
        &[],
        mason_core::testing_level::TestingLevel::Smoke,
        &named,
    )? {
        LevelRun::Pick(n) => n,
        _ => return Err("no smoke selection".into()),
    };
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    let note = format!(
        "{}: testing level smoke, the smoke set only ({}); the scheduled full test runs it whole",
        suite.name,
        n.describe()
    );
    let groups = match n {
        Narrow::Targets(t) => t,
        Narrow::Packages(_) => vec![],
    };
    Ok((s, note, groups))
}

/// What the re-check after a split (#2262) runs of one batch-tier suite.
#[derive(Debug)]
pub enum DeltaPick {
    /// The suite narrowed to what differs, with its note and the test groups (or packages) it
    /// runs.
    Run(Box<Suite>, String, Vec<String>),
    /// Nothing the parked tasks changed is read by the suite's tests: it runs only the tests
    /// that were red. Says why.
    Nothing(String),
}

/// Why a [`crate::scope::narrow_against`] pick has nothing to run, as opposed to a reason to run
/// the suite whole.
pub(super) fn picks_nothing(why: &str) -> bool {
    matches!(
        why,
        "no test target reads what changed" | "nothing changed that it reads"
    )
}

/// A batch-tier suite narrowed for the re-check after a split (#2262): the tests that may answer
/// differently in the worktree `wt` (the remaining tasks' union) than in the tree `tested` (the
/// red round's union, the same base and remaining heads plus the parked tasks). The pick is the
/// one [`narrow_for_batch_plus`] makes (the changed files and the measured coverage; a file the map
/// cannot place runs its target or package whole), over the files that differ between the two
/// trees and with each compared with its text in `tested`, without the smoke set: every test of
/// the red round's pick that reads none of those files answers the same. `Err` says why the
/// re-check cannot narrow and runs the batch's whole pick instead.
pub fn narrow_for_split_delta(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tested: &str,
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<DeltaPick, String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    let diff = git::run(wt, &["diff", "--name-only", "--no-renames", "HEAD", tested])
        .map_err(|e| e.to_string())?;
    let all: Vec<String> = diff
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    if all.is_empty() {
        return Ok(DeltaPick::Nothing(
            "the parked tasks change nothing in the remaining tree".into(),
        ));
    }
    let (paths, _) = split_for_suite(def, suite, &all);
    if paths.is_empty() {
        return Ok(DeltaPick::Nothing(
            "the impact map sends the parked tasks' files only to other suites".into(),
        ));
    }
    let named = named_in(suite);
    let mut n = match crate::scope::narrow_against(
        wt,
        &paths,
        crate::scope::wants_tests(dc),
        false,
        &named,
        tested,
    ) {
        Ok((n, _)) => n,
        Err(why) if picks_nothing(&why) => return Ok(DeltaPick::Nothing(why)),
        Err(why) => return Err(why),
    };
    let widened = fit_narrow(&mut n, |n| narrowed_len(suite, n)).map_err(too_long_why)?;
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (shard, _) = dev_shard_noted(suite, &n, medians, true);
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    let note = format!(
        "{}: re-check narrowed to {} over the parked tasks' {} file(s)",
        suite.name,
        n.describe(),
        all.len()
    );
    let note = match widened_note(&suite.name, &widened) {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    let lines = match n {
        crate::scope::Narrow::Packages(p) => p,
        crate::scope::Narrow::Targets(t) => t,
    };
    Ok(DeltaPick::Run(Box::new(s), note, lines))
}

/// The tests of `suite` (of `known`, the worktree's) that may answer differently in `wt` than
/// in the tree `tested`, on which a batch member passed: what the selection landing narrows with
/// ([`narrow_for_split_delta`]) picks over every file that differs between the two, by name or
/// by a whole target. `Err` says why it cannot say: nothing passed there vouches for `wt`.
pub fn picked_since(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tested: &str,
    pkgs: &[crate::affected::Pkg],
    known: &[crate::filtercheck::Known],
) -> Result<std::collections::BTreeSet<String>, String> {
    picked_since_over(def, suite, wt, tested, pkgs, known, None).map(|(picked, _)| picked)
}

/// What `member_passes = "overlap"` picks a member's passes over (#4446).
#[derive(Debug, Default)]
pub(crate) struct Overlap {
    /// The files the member changed itself ([`member_files`]) and those the batch wrote for
    /// itself ([`batch_written`]).
    pub own: std::collections::BTreeSet<String>,
    /// The tests the batch adds or edits: one whose file differs runs whoever changed it.
    pub edited: std::collections::BTreeSet<String>,
}

/// [`picked_since`], over only the files of the difference that `only` names when it is given.
/// Gives with the pick the files of the difference it was made over.
#[allow(clippy::too_many_arguments)]
pub(crate) fn picked_since_over(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tested: &str,
    pkgs: &[crate::affected::Pkg],
    known: &[crate::filtercheck::Known],
    only: Option<&Overlap>,
) -> Result<
    (
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
    ),
    String,
> {
    git::run(wt, &["cat-file", "-e", &format!("{tested}^{{tree}}")])
        .map_err(|_| "its tested tree is not here".to_string())?;
    let compare = |renames: &str| {
        git::run(
            wt,
            &["diff", "--name-status", renames, "-z", tested, "HEAD"],
        )
        .map_err(|_| "its tested tree could not be compared".to_string())
    };
    // Without rename detection, so that the old name of a moved file is seen too.
    let diff = compare("--no-renames")?;
    let mut entries = diff.split('\0').filter(|p| !p.trim().is_empty());
    let (mut all, mut added, mut changed) = (vec![], vec![], vec![]);
    while let (Some(status), Some(path)) = (entries.next(), entries.next()) {
        match status.trim() {
            "A" => added.push(path.to_string()),
            "M" => changed.push(path.to_string()),
            _ => {}
        }
        all.push(path.to_string());
    }
    // The tests the batch edited run though only another side changed their file.
    let mut edited = std::collections::BTreeSet::new();
    if let Some(only) = only {
        edited.extend(
            known
                .iter()
                .filter(|k| only.edited.contains(&k.full) && all.contains(&k.path.join("/")))
                .map(|k| k.full.clone()),
        );
        // A file the member changed that was moved since is followed to its new name.
        let renames = compare("--find-renames")?;
        let mut fields = renames.split('\0').filter(|p| !p.trim().is_empty());
        let mut moved = vec![];
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if status.trim().starts_with(['R', 'C']) {
                let Some(to) = fields.next() else { break };
                if only.own.contains(path) {
                    moved.push(to.to_string());
                }
            }
        }
        all.retain(|p| only.own.contains(p) || moved.contains(p));
    }
    let over: std::collections::BTreeSet<String> = all.iter().cloned().collect();
    // `git show` trims what it prints; a file of the worktree is compared the same way.
    let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
    let old = |p: &str| git::run(wt, &["show", &format!("{tested}:{p}")]).ok();
    let existed = |p: &str| git::run(wt, &["cat-file", "-e", &format!("{tested}:{p}")]).is_ok();
    let inert = super::since::inert(pkgs, &added, &changed, &read, &old, &existed);
    // A lock file that only took the workspace's new version builds the same dependencies.
    let lock = all.iter().any(|p| p == "Cargo.lock")
        && changed.iter().any(|p| p == "Cargo.lock")
        && old("Cargo.lock")
            .zip(read("Cargo.lock"))
            .is_some_and(|(a, b)| super::since::lock_differs_only_in_own_versions(&a, &b));
    if lock {
        all.retain(|p| p != "Cargo.lock");
    }
    // What was passed over is still under the tests that read the source tree.
    let mut readers = if lock || inert.new_files.iter().any(|p| over.contains(p.as_str())) {
        super::since::tree_readers(wt, known)
    } else {
        Default::default()
    };
    readers.extend(edited);
    let (paths, _) = split_for_suite(def, suite, &all);
    if paths.is_empty() {
        return Ok((readers, over));
    }
    let narrowed = match crate::scope::narrow_since(wt, &paths, &named_in(suite), tested, &inert) {
        Ok(n) => n,
        Err(why) if picks_nothing(&why) => return Ok((readers, over)),
        Err(why) => return Err(why),
    };
    let lines = match narrowed {
        crate::scope::Narrow::Packages(p) => p,
        crate::scope::Narrow::Targets(t) => t,
    };
    let mut picked = crate::group_run::names_of(pkgs, known, &lines);
    picked.extend(readers);
    Ok((picked, over))
}

/// The files the member at `head` changed itself: what differs from its merge base with `base`
/// (a moved file under both names), and every path a commit of its own touched.
pub(crate) fn member_files(
    wt: &Path,
    base: &str,
    head: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
    let lines = |args: &[&str]| {
        let mut all = vec!["-c", "core.quotePath=false"];
        all.extend(args);
        git::run(wt, &all).map_err(|_| "a member's own changes could not be read".to_string())
    };
    let diff = lines(&[
        "diff",
        "--name-only",
        "--no-renames",
        &format!("{base}...{head}"),
    ])?;
    let commits = lines(&[
        "log",
        "--no-merges",
        "--no-renames",
        "--name-only",
        "--format=",
        &format!("{base}..{head}"),
    ])?;
    Ok(diff
        .lines()
        .chain(commits.lines())
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// The files the batch wrote itself in `wt`: what its own commits (over `base`, in no member's
/// `heads`) change, a merge compared with what git alone would have made of its parents. So the
/// files of a resolved conflict and of a fix-forward commit, and no file of a clean merge.
pub(crate) fn batch_written(
    wt: &Path,
    base: &str,
    heads: &[&str],
) -> Result<std::collections::BTreeSet<String>, String> {
    let mut args = vec![
        "-c",
        "core.quotePath=false",
        "log",
        "--remerge-diff",
        "--no-renames",
        "--name-only",
        "--format=",
        "HEAD",
        "--not",
        base,
    ];
    args.extend(heads);
    let out = git::run(wt, &args).map_err(|_| "the batch's own changes could not be read")?;
    Ok(out
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// The tests of the worktree that the smoke set and the regression set name. Some of them read
/// the source tree in ways no selection sees, so no member's pass stands in for them.
pub(crate) fn always_run(
    wt: &Path,
    pkgs: &[crate::affected::Pkg],
    known: &[crate::filtercheck::Known],
) -> std::collections::BTreeSet<String> {
    let lines: Vec<String> = [crate::scope::SMOKE_FILE, crate::scope::REGRESSION_FILE]
        .iter()
        .filter_map(|f| std::fs::read_to_string(wt.join(f)).ok())
        .flat_map(|text| {
            text.lines()
                .map(|l| l.split('#').next().unwrap_or("").trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|l| !l.is_empty())
        .collect();
    crate::group_run::names_of(pkgs, known, &lines)
}

/// The text of a suite's commands: a change to a file they name runs the suite whole.
fn named_in(suite: &Suite) -> String {
    [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

/// Whether `suite`'s run stops at its first failing test binary (a `cargo test` or `cargo
/// nextest` without `--no-fail-fast`, `project_test` standing for `{project_test}`): a red run of
/// it did not run every test it picked, so it vouches for none of the rest (#2262).
pub fn stops_at_first_failure(suite: &Suite, project_test: Option<&str>) -> bool {
    let text = [
        Some(suite.command.as_str()),
        suite.dev_command.as_deref(),
        suite.dev_shard_command.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(|c| c.replace("{project_test}", project_test.unwrap_or("")))
    .collect::<Vec<_>>()
    .join("\n");
    (text.contains("cargo test") || text.contains("cargo nextest"))
        && !text.contains("--no-fail-fast")
}

/// Where a suite's `narrow_map` is: `~/` is the home directory, else relative to the worktree.
pub(super) fn narrow_map_path(wt: &Path, m: &str) -> PathBuf {
    match (m.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => wt.join(m),
    }
}

/// The old-side line numbers a `git diff -U0` touches (`@@ -a,b +c,d @@`): the lines it removes
/// or changes, and for a pure insertion the line it follows (the map is of the old side).
pub(super) fn old_side_lines(diff: &str) -> Vec<u32> {
    let mut out = vec![];
    for l in diff.lines().filter(|l| l.starts_with("@@")) {
        let Some(minus) = l.split_whitespace().find(|w| w.starts_with('-')) else {
            continue;
        };
        let mut it = minus[1..].split(',');
        let start: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let count: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(1);
        if count == 0 {
            out.push(start.max(1));
        } else {
            out.extend(start..start + count);
        }
    }
    out
}

/// What the test step's note says about the coverage map: how many changed files it mapped,
/// and for each that fell back to test names, why.
pub(super) fn map_note(
    uses: &std::collections::BTreeMap<String, mason_testing::narrow::MapUse>,
) -> String {
    use mason_testing::narrow::MapUse;
    let mapped = uses
        .values()
        .filter(|u| matches!(u, MapUse::Mapped(_)))
        .count();
    let fell: Vec<String> = uses
        .iter()
        .filter_map(|(p, u)| match u {
            MapUse::Fallback(why) => Some(format!("{p}: {why}")),
            _ => None,
        })
        .collect();
    if fell.is_empty() {
        format!(" by star's coverage map ({mapped} changed file(s) mapped)")
    } else {
        format!(
            " by star's coverage map ({mapped} changed file(s) mapped; {} fell back to test names: {})",
            fell.len(),
            fell.join("; ")
        )
    }
}

/// The new-file line numbers a `git diff -U0` adds or changes (`@@ -a,b +c,d @@`).
pub(super) fn added_lines(diff: &str) -> Vec<u32> {
    let mut out = vec![];
    for l in diff.lines().filter(|l| l.starts_with("@@")) {
        let Some(plus) = l.split_whitespace().find(|w| w.starts_with('+')) else {
            continue;
        };
        let mut it = plus[1..].split(',');
        let start: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let count: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(1);
        out.extend(start..start + count);
    }
    out
}

/// The `CARGO_TARGET_DIR=path` a suite's commands set, when it is a plain path.
pub(super) fn target_dir_hint(suite: &Suite) -> Option<PathBuf> {
    [Some(suite.command.as_str()), suite.build.as_deref()]
        .into_iter()
        .flatten()
        .flat_map(|t| t.split_whitespace())
        .find_map(|w| w.strip_prefix("CARGO_TARGET_DIR="))
        .map(|v| v.trim_matches(|c| c == '"' || c == '\''))
        .filter(|v| !v.is_empty() && !v.contains('$'))
        .map(PathBuf::from)
}

/// A suite whose run needs `compile` and nothing else, with no build of its own: a build
/// that can run beside others of its kind (s345).
pub(super) fn compile_only(def: &Definition, step: &Step, suite: &Suite) -> bool {
    let n = run_needs(def, step, suite);
    suite.build.is_none()
        && !n.exclusive
        && !n.amounts.is_empty()
        && n.amounts.keys().all(|k| k == "compile")
}

/// The suite names of the project's landing `batch` tier (empty when it has none).
pub(super) fn landing_tier(d: &Daemon, pid: ProjectId) -> Vec<String> {
    crate::landing::load_config(d, pid)
        .ok()
        .and_then(|c| c.batch_suites().map(<[String]>::to_vec))
        .unwrap_or_default()
}

/// One `sh -c` argument is capped at 128 KiB on Linux; a narrowed command over this is widened
/// ([`fit_narrow`]), and one that still is over it runs whole.
pub(crate) const NARROWED_COMMAND_MAX_BYTES: usize = 96 * 1024;

/// The longest command that `suite`'s templates make of the pick `n`: its `dev_command`,
/// `dev_build` and `dev_shard_command`.
pub(crate) fn narrowed_len(suite: &Suite, n: &crate::scope::Narrow) -> usize {
    [
        (&suite.dev_command, false),
        (&suite.dev_build, true),
        (&suite.dev_shard_command, false),
    ]
    .into_iter()
    .filter_map(|(t, build)| Some(crate::scope::expand(t.as_deref()?, n, build).len()))
    .max()
    .unwrap_or(0)
}

/// Fits the pick `n` to [`NARROWED_COMMAND_MAX_BYTES`], `len` giving the longest command made of
/// it: while that is over the limit, the group with the longest list of test names becomes its
/// whole test target, which runs more tests and never fewer. Gives the targets widened, or as
/// `Err` the length of a pick that cannot fit, which runs whole.
pub(crate) fn fit_narrow(
    n: &mut crate::scope::Narrow,
    len: impl Fn(&crate::scope::Narrow) -> usize,
) -> Result<Vec<String>, usize> {
    let mut widened = vec![];
    loop {
        let now = len(n);
        if now <= NARROWED_COMMAND_MAX_BYTES {
            return Ok(widened);
        }
        let crate::scope::Narrow::Targets(groups) = n else {
            return Err(now);
        };
        let target = groups
            .iter()
            .filter_map(|g| g.split_once(" -- "))
            .max_by_key(|(_, names)| names.len())
            .map(|(target, _)| target.to_string())
            .ok_or(now)?;
        // The whole target stands where its first group did and covers its other groups.
        let mut placed = false;
        groups.retain_mut(|g| {
            if g.split(" -- ").next() != Some(target.as_str()) {
                return true;
            }
            g.clone_from(&target);
            !std::mem::replace(&mut placed, true)
        });
        widened.push(target);
    }
}

/// What a suite's note says of the targets [`fit_narrow`] widened.
pub(crate) fn widened_note(suite: &str, widened: &[String]) -> Option<String> {
    (!widened.is_empty()).then(|| {
        format!(
            "{suite}: the list of test names was too long for one command, so these run whole: {}",
            widened.join(", ")
        )
    })
}

/// Why a pick that [`fit_narrow`] cannot fit runs whole.
pub(crate) fn too_long_why(len: usize) -> String {
    format!("the narrowed command is {len} bytes (limit {NARROWED_COMMAND_MAX_BYTES})")
}

/// The longest of a suite's command, build and shard command, when it is over the bound.
fn oversized_command(s: &Suite) -> Option<usize> {
    let lens = [
        Some(s.command.len()),
        s.build.as_ref().map(|b| b.len()),
        s.dev_shard_command.as_ref().map(|b| b.len()),
    ];
    lens.into_iter()
        .flatten()
        .filter(|l| *l > NARROWED_COMMAND_MAX_BYTES)
        .max()
}

#[cfg(test)]
mod results_file_tests {
    use super::*;

    #[test]
    fn a_wildcard_results_file_reads_every_matching_file_and_a_plain_one_reads_itself() {
        // On 2026-11-14 star's test-desktop (`star-desktop/build/test-results/test/*.xml`)
        // had never been green: the pattern was opened as a file name.
        let dir = tempfile::tempdir().unwrap();
        let res = dir.path().join("build/test-results/test");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::write(res.join("TEST-b.xml"), "<testcase name=\"b\"/>").unwrap();
        std::fs::write(res.join("TEST-a.xml"), "<testcase name=\"a\"/>").unwrap();
        std::fs::write(res.join("output.bin"), "not results").unwrap();
        let pattern = "build/test-results/test/*.xml";
        let paths = results_paths(dir.path(), pattern);
        assert_eq!(paths, vec![res.join("TEST-a.xml"), res.join("TEST-b.xml")]);
        let text = read_results(dir.path(), pattern).unwrap();
        assert!(
            text.contains("name=\"a\"") && text.contains("name=\"b\""),
            "{text}"
        );
        assert!(!text.contains("not results"));
        // A plain path is the file itself, read as before.
        assert_eq!(
            read_results(dir.path(), "build/test-results/test/TEST-a.xml").unwrap(),
            "<testcase name=\"a\"/>\n"
        );
        // Removing before a run takes every match and leaves the rest.
        remove_results(dir.path(), pattern);
        assert!(results_paths(dir.path(), pattern).is_empty());
        assert!(res.join("output.bin").exists());
        // No match reads as "not written", as a missing plain file does.
        assert!(read_results(dir.path(), pattern).is_err());
        assert!(read_results(dir.path(), "missing.xml").is_err());
    }
}

#[cfg(test)]
mod narrow_batch_tests {
    use super::*;
    use mason_testing::ParserKind;

    fn git_in(d: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(d)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn put(d: &Path, p: &str, s: &str) {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, s).unwrap();
    }

    /// Three crates, `a`, `b` and `c`, one commit: the base. (A pick of `a` and `b` does not
    /// cover every package, so it stays narrowed.)
    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        put(
            r,
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        );
        for n in ["a", "b", "c"] {
            put(
                r,
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            );
            put(r, &format!("crates/{n}/src/lib.rs"), "");
        }
        git_in(r, &["init", "-q"]);
        git_in(r, &["add", "-A"]);
        git_in(r, &["commit", "-q", "-m", "base"]);
        d
    }

    fn base(d: &Path) -> String {
        git::run(d, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string()
    }

    fn commit(d: &Path, file: &str) {
        put(d, file, "// changed\n");
        git_in(d, &["add", "-A"]);
        git_in(d, &["commit", "-q", "-m", "change"]);
    }

    fn suite() -> Suite {
        let mut s = Suite::new("cw", "cargo test --workspace", ParserKind::Tap);
        s.dev_command = Some("cargo test {tests_for_change}".into());
        s
    }

    #[test]
    fn a_batch_touching_one_crate_runs_the_narrowed_command_over_the_union() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        let (s, note) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert!(s.narrowed);
        assert!(s.command.starts_with("cargo test "), "{}", s.command);
        assert!(s.command.contains("-p a"), "{}", s.command);
        assert!(!s.command.contains("-p b"), "{}", s.command);
        assert!(note.contains("scheduled full test"), "{note}");
        // A second commit in the other crate joins the union.
        commit(d.path(), "crates/b/src/lib.rs");
        let (s, _) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert!(
            s.command.contains("-p a") && s.command.contains("-p b"),
            "{}",
            s.command
        );
    }

    /// The cargo-workspace suite with this repository's own templates (.mason/mason.toml).
    fn real_suite() -> Suite {
        let run = r#"--config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]' -- -Z unstable-options --report-time"#;
        let mut s = Suite::new(
            "cargo-workspace",
            &format!(r#"RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" {{project_test}} {run}"#),
            ParserKind::Tap,
        );
        s.build = Some("{project_test} --no-run".into());
        s.rerun = Some("{project_test} -- --exact {tests}".into());
        s.dev_command = Some(format!(
            r#": {{packages}}; RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" {{project_test}} {{tests_for_change}} {run}"#
        ));
        s.dev_build = Some(": {packages}; {project_test} {tests_for_change} --no-run".into());
        s.dev_shard_command = Some(format!(
            r#"RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" python3 -I scripts/test-shard.py -- {{project_test}} {{tests_for_change}} {run}"#
        ));
        s
    }

    const PROJECT_TEST: &str = "cargo test --workspace --no-fail-fast --target-dir X";

    /// `real_suite` narrowed to the batch `base..HEAD` plus `extra`, then filled as `run_suite`
    /// fills it; asserts no command left carries `--workspace` and each names every group.
    fn narrowed_then_filled(d: &Path, b: &str, extra: &[String], groups: &[&str]) -> Suite {
        let (s, _, _) =
            narrow_for_batch_plus(&Definition::empty(), &real_suite(), d, b, extra, None).unwrap();
        let s = with_project_test(&s, Some(PROJECT_TEST)).unwrap();
        let mut cmds = vec![("command", s.command.clone())];
        cmds.extend(s.build.clone().map(|b| ("build", b)));
        cmds.extend(
            s.dev_shard_command
                .clone()
                .map(|c| ("dev_shard_command", c)),
        );
        for (what, c) in &cmds {
            assert!(!c.contains("--workspace"), "{what}: {c}");
            assert!(c.contains("--target-dir X"), "{what}: {c}");
            for g in groups {
                assert!(c.contains(g), "{what} lacks `{g}`: {c}");
            }
        }
        // A rerun names its tests exactly and keeps the whole form.
        assert!(s.rerun.as_deref().unwrap().contains("--workspace"));
        assert_eq!(workspace_widens_groups(&s), None);
        s
    }

    #[test]
    fn s2287_a_narrowed_batch_of_two_package_groups_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        commit(d.path(), "crates/b/src/lib.rs");
        let s = narrowed_then_filled(d.path(), &b, &[], &["-p a", "-p b"]);
        assert!(s.dev_shard_command.is_some(), "whole packages shard");
    }

    #[test]
    fn s2287_a_narrowed_lib_group_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        narrowed_then_filled(d.path(), &b, &["-p b --lib".to_string()], &["-p b --lib"]);
    }

    #[test]
    fn s2287_a_narrowed_filtered_test_group_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        let s = narrowed_then_filled(
            d.path(),
            &b,
            &["-p b --test it -- filter::".to_string()],
            &["-p b --test it"],
        );
        // The build builds the target; the command also filters it.
        assert!(s.command.contains("filter::"), "{}", s.command);
    }

    #[test]
    fn s2287_a_whole_suite_keeps_workspace_after_the_fill() {
        let s = with_project_test(&real_suite(), Some(PROJECT_TEST)).unwrap();
        assert!(s.command.contains("--workspace"), "{}", s.command);
        assert!(s.build.unwrap().contains("--workspace"));
    }

    #[test]
    fn s2287_a_narrowed_suite_with_workspace_and_a_group_is_refused() {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test --workspace -p a",
            ParserKind::Tap,
        );
        s.narrowed = true;
        let why = workspace_widens_groups(&s).expect("refused");
        assert!(why.contains("cargo-workspace"), "{why}");
        assert!(why.contains("--workspace"), "{why}");
        assert!(why.contains("command"), "{why}");
        // The build alone is refused too.
        s.command = "cargo test -p a".into();
        s.build = Some("cargo test --workspace -p a --no-run".into());
        assert!(workspace_widens_groups(&s).unwrap().contains("build"));
        // A whole suite's `--workspace` and a narrowed one without it are fine.
        s.build = Some("cargo test -p a --no-run".into());
        assert_eq!(workspace_widens_groups(&s), None);
        s.narrowed = false;
        s.command = "cargo test --workspace -p a".into();
        assert_eq!(workspace_widens_groups(&s), None);
    }

    #[test]
    fn s2311_a_batch_touching_every_members_manifest_runs_whole() {
        let d = repo();
        let b = base(d.path());
        for n in ["a", "b", "c"] {
            put(
                d.path(),
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n"),
            );
        }
        git_in(d.path(), &["add", "-A"]);
        git_in(d.path(), &["commit", "-q", "-m", "versions"]);
        let why = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap_err();
        assert!(why.contains("every package"), "{why}");
    }

    #[test]
    fn s2311_a_batch_of_two_of_three_crates_runs_them_in_one_command() {
        let d = repo();
        let b = base(d.path());
        // A crate's manifest runs the crate whole: a plain `-p` group each.
        for n in ["a", "b"] {
            put(
                d.path(),
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n"),
            );
        }
        git_in(d.path(), &["add", "-A"]);
        git_in(d.path(), &["commit", "-q", "-m", "versions"]);
        let (s, note) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert_eq!(s.command, "cargo test -p a -p b", "{}", s.command);
        assert!(note.contains("narrowed to 2 packages in one run"), "{note}");
    }

    #[test]
    fn a_batch_touching_cargo_lock_runs_whole() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "Cargo.lock");
        let why = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap_err();
        assert!(why.contains("Cargo.lock"), "{why}");
    }

    #[test]
    fn an_empty_union_and_a_suite_without_a_dev_command_run_whole() {
        let d = repo();
        let b = base(d.path());
        assert!(narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).is_err());
        commit(d.path(), "crates/a/src/lib.rs");
        let mut s = suite();
        s.dev_command = None;
        assert!(narrow_for_batch(&Definition::empty(), &s, d.path(), &b).is_err());
    }

    #[test]
    fn narrowed_command_over_the_argument_limit_runs_whole() {
        let mut s = suite();
        s.command = "x".repeat(NARROWED_COMMAND_MAX_BYTES + 1);
        assert_eq!(oversized_command(&s), Some(NARROWED_COMMAND_MAX_BYTES + 1));
        let mut s = suite();
        s.build = Some("y".repeat(NARROWED_COMMAND_MAX_BYTES + 5));
        assert_eq!(oversized_command(&s), Some(NARROWED_COMMAND_MAX_BYTES + 5));
        let mut s = suite();
        s.dev_shard_command = Some("z".repeat(NARROWED_COMMAND_MAX_BYTES + 9));
        assert_eq!(oversized_command(&s), Some(NARROWED_COMMAND_MAX_BYTES + 9));
    }

    /// `count` filters of 100 bytes each.
    fn names(prefix: &str, count: usize) -> String {
        (0..count)
            .map(|i| format!("{prefix}{i:0>99}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_longest_name_list_is_widened_to_its_target_until_the_command_fits() {
        use crate::scope::Narrow;
        let mut s = suite();
        s.dev_build = Some("cargo test {tests_for_change} --no-run".into());
        let short = "-p b --lib -- one two".to_string();
        let mut n = Narrow::Targets(vec![
            short.clone(),
            format!("-p a --test it -- {}", names("a", 1200)),
            format!("-p c --lib -- {}", names("c", 300)),
        ]);
        let widened = fit_narrow(&mut n, |n| narrowed_len(&s, n)).unwrap();
        assert_eq!(widened, ["-p a --test it"]);
        let Narrow::Targets(groups) = &n else {
            panic!("{n:?}")
        };
        assert_eq!(groups[..2], [short, "-p a --test it".to_string()]);
        assert!(groups[2].starts_with("-p c --lib -- c"), "kept its names");
        assert!(narrowed_len(&s, &n) <= NARROWED_COMMAND_MAX_BYTES);
        // Another group of a widened target is covered by it.
        let mut n = Narrow::Targets(vec![
            format!("-p a --lib -- {}", names("a", 1200)),
            "-p a --lib -- one".into(),
        ]);
        fit_narrow(&mut n, |n| narrowed_len(&s, n)).unwrap();
        assert_eq!(n, Narrow::Targets(vec!["-p a --lib".into()]));
    }

    #[test]
    fn a_pick_that_cannot_fit_runs_whole() {
        use crate::scope::Narrow;
        let s = suite();
        // No list of names to widen: the targets alone are over the limit.
        let mut n = Narrow::Targets((0..6000).map(|i| format!("-p a --test t{i}")).collect());
        let len = narrowed_len(&s, &n);
        assert!(len > NARROWED_COMMAND_MAX_BYTES);
        assert_eq!(fit_narrow(&mut n, |n| narrowed_len(&s, n)), Err(len));
        let mut n = Narrow::Packages((0..20000).map(|i| format!("p{i}")).collect());
        assert!(fit_narrow(&mut n, |n| narrowed_len(&s, n)).is_err());
    }

    #[test]
    fn narrowed_command_under_the_limit_is_unchanged() {
        let mut s = suite();
        s.command = "x".repeat(NARROWED_COMMAND_MAX_BYTES);
        assert_eq!(oversized_command(&s), None);
    }

    #[test]
    fn narrowed_suite_drops_the_whole_suites_total() {
        let mut s = SubProgress {
            total: Figure::expected(2356),
            ..SubProgress::default()
        };
        forget_whole_total(&mut s);
        assert_eq!(s.total, Figure::default());
    }

    #[test]
    fn narrowed_suite_keeps_a_reported_total() {
        let mut s = SubProgress {
            total: Figure::reported(337),
            ..SubProgress::default()
        };
        forget_whole_total(&mut s);
        assert_eq!(s.total, Figure::reported(337));
    }
}

#[cfg(test)]
mod narrowed_shard_tests {
    use super::*;
    use crate::scope::Narrow;

    fn suite() -> Suite {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test",
            mason_testing::ParserKind::Tap,
        );
        s.shards = 2;
        s.shard_command = Some("python3 -I scripts/test-shard.py -- cargo test".into());
        s.dev_shard_command =
            Some("python3 -I scripts/test-shard.py -- cargo test {tests_for_change}".into());
        s
    }

    fn targets(n: usize) -> Narrow {
        Narrow::Targets((0..n).map(|i| format!("-p c{i} --lib")).collect())
    }

    #[test]
    fn three_targets_split_as_one_call_of_the_shard_script_with_every_cargo_command_in_it() {
        let cmd = dev_shard_for(&suite(), &targets(3)).expect("split");
        for i in 0..3 {
            assert!(cmd.contains(&format!("-p c{i} --lib")), "{cmd}");
        }
        assert_eq!(cmd.matches("test-shard.py").count(), 1, "{cmd}");
        assert_eq!(cmd.matches(" +++ ").count(), 2, "{cmd}");
        assert!(!cmd.contains('{'), "{cmd}");
    }

    #[test]
    fn a_pick_of_several_groups_is_split_whether_or_not_one_of_them_is_filtered() {
        // Decision 2924: the group that is not filtered is the one that costs an hour, and the
        // filtered one keeps its own filter in the same call.
        let n = Narrow::Targets(vec![
            "-p a --lib -- some::module".into(),
            "-p b --lib".into(),
        ]);
        let cmd = dev_shard_for(&suite(), &n).expect("split");
        assert_eq!(cmd.matches("test-shard.py").count(), 1, "{cmd}");
        let (a, b) = cmd.split_once(" +++ ").expect("two groups");
        assert!(
            a.ends_with("some::module") && b.ends_with("-p b --lib"),
            "{cmd}"
        );
        // Filtered groups only stay on one runner, as a single filtered group does.
        let small = Narrow::Targets(vec!["-p a --lib -- x::".into(), "-p b --lib -- y::".into()]);
        assert_eq!(dev_shard_for(&suite(), &small), None);
    }

    #[test]
    fn a_name_filtered_pick_or_a_suite_without_the_key_stays_on_one_runner() {
        let filtered = Narrow::Targets(vec!["-p a --lib -- some::module".into()]);
        assert_eq!(dev_shard_for(&suite(), &filtered), None);
        let mut s = suite();
        s.dev_shard_command = None;
        assert_eq!(dev_shard_for(&s, &targets(3)), None);
    }

    #[test]
    fn a_step_pick_with_a_lib_filter_splits_and_says_so_only_when_long() {
        let n = Narrow::Targets(vec![
            "-p a --lib -- a:: b::".into(),
            "-p b --lib -- c::".into(),
        ]);
        let m = |a: u64, b: u64| {
            std::collections::BTreeMap::from([("a".to_string(), a), ("b".to_string(), b)])
        };
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m(20 * 60_000, 10 * 60_000)), false);
        assert!(cmd.expect("split").contains("a:: b::"));
        let note = note.expect("note");
        assert!(note.contains("estimated 30 min, over 15"), "{note}");
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m(60_000, 60_000)), false);
        assert!((cmd, note) == (None, None));
        let (cmd, note) = dev_shard_noted(&suite(), &n, None, false);
        assert!((cmd, note) == (None, None));
    }

    #[test]
    fn a_pick_with_a_bin_group_splits_and_says_so_when_long() {
        let n = Narrow::Targets(vec![
            "-p a --bin masond -- x:: y::".into(),
            "-p b --lib -- z::".into(),
        ]);
        let m = std::collections::BTreeMap::from([
            ("masond".to_string(), 20 * 60_000),
            ("b".to_string(), 10 * 60_000),
        ]);
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m), false);
        assert!(cmd.expect("split").contains("x:: y::"));
        assert!(note.expect("note").contains("over 15"));
    }

    #[test]
    fn a_filtered_pick_splits_only_when_its_recorded_time_is_over_the_threshold() {
        let filtered = Narrow::Targets(vec![
            "-p a --lib -- some::module".into(),
            "-p b --lib -- other::".into(),
            "-p c --lib -- third::".into(),
        ]);
        let long = Some(40 * 60 * 1000);
        let cmd = dev_shard_for_long(&suite(), &filtered, long).expect("split");
        assert_eq!(cmd.matches("test-shard.py").count(), 1, "{cmd}");
        assert_eq!(cmd.matches(" +++ ").count(), 2, "{cmd}");
        assert!(cmd.contains("some::module") && !cmd.contains('{'), "{cmd}");
        assert_eq!(
            dev_shard_for_long(&suite(), &filtered, Some(10 * 60 * 1000)),
            None
        );
        assert_eq!(dev_shard_for_long(&suite(), &filtered, None), None);
        // A pick that already splits does so whatever its time.
        assert!(dev_shard_for_long(&suite(), &targets(2), None).is_some());
    }

    /// The suite as `.mason/mason.toml` defines it: the shard script is named through the gate
    /// scripts' `${MASON_GATES:-.}`, a brace that is no unfilled placeholder.
    fn gated_suite() -> Suite {
        let mut s = suite();
        s.shards = 8;
        s.dev_shard_command = Some(
            "python3 -I \"${MASON_GATES:-.}/scripts/test-shard.py\" -- cargo test {tests_for_change}"
                .into(),
        );
        s
    }

    #[test]
    fn the_rerun_of_a_cut_off_pick_runs_the_rest_and_a_named_hang_forces_a_split_of_its_own() {
        let mut base = gated_suite();
        base.dev_command = Some("cargo test {tests_for_change}".into());
        let mut picked = base.clone();
        picked.narrowed = true;
        picked.command = "cargo test -p a --lib".into();
        let rest = vec!["-p a --lib -- one::".to_string()];
        // A small filtered pick with no recorded time stays on one runner.
        let s = narrow_for_cut_rest(&base, &picked, &rest, &[], None).unwrap();
        assert_eq!(s.command, "cargo test -p a --lib -- one::");
        assert!(s.narrowed && s.dev_shard_command.is_none() && s.isolate.is_empty());
        // With a hang named it is split, and the hang is set apart.
        let hang = vec!["one::slow".to_string()];
        let s = narrow_for_cut_rest(&base, &picked, &rest, &hang, None).unwrap();
        assert!(s
            .dev_shard_command
            .as_deref()
            .is_some_and(|c| c.contains("test-shard.py") && c.contains("-p a --lib")));
        assert_eq!((s.isolate.clone(), s.shards), (hang, 4));
        assert!(narrow_for_cut_rest(&base, &picked, &[], &[], None).is_err());
    }

    #[test]
    fn a_landing_pick_of_a_whole_crate_and_filtered_groups_with_no_time_is_split_and_capped() {
        // Filtered groups only, one of them the daemon's `it`, no recorded time.
        let n = Narrow::Targets(vec![
            "-p mason-store --test store -- c::".into(),
            "-p mason-daemon --test it -- a:: b::".into(),
        ]);
        let (cmd, note) = dev_shard_noted(&gated_suite(), &n, None, true);
        let cmd = cmd.expect("split");
        assert_eq!(cmd.matches("test-shard.py").count(), 1, "{cmd}");
        assert_eq!(cmd.matches(" +++ ").count(), 1, "{cmd}");
        assert!(
            note.expect("note")
                .contains("no recorded time and the pick is big"),
            "{cmd}"
        );
        // A task's own check keeps one runner for it, and so does a landing pick that is small.
        assert_eq!(
            dev_shard_noted(&gated_suite(), &n, None, false),
            (None, None)
        );
        let small = Narrow::Targets(vec!["-p mason-store --test store -- a::".into()]);
        assert_eq!(
            dev_shard_noted(&gated_suite(), &small, None, true),
            (None, None)
        );
        // A short recorded time keeps even a big pick on one runner.
        let m = std::collections::BTreeMap::from([
            ("it".to_string(), 60_000),
            ("store".to_string(), 60_000),
        ]);
        let (cmd, _) = dev_shard_noted(&gated_suite(), &n, Some(&m), true);
        assert!(cmd.is_none());
    }

    #[test]
    fn a_landing_split_takes_at_most_four_shards_of_the_suites_eight() {
        let mut s = gated_suite();
        cap_landing_shards(&mut s, true);
        assert_eq!(s.shards, 4);
        let mut s = gated_suite();
        cap_landing_shards(&mut s, false);
        assert_eq!(s.shards, 8);
        let mut s = gated_suite();
        s.shards = 3;
        cap_landing_shards(&mut s, true);
        assert_eq!(s.shards, 3);
    }

    #[test]
    fn a_narrowed_shard_command_through_the_gate_scripts_is_a_filled_one() {
        let n = Narrow::Targets(vec!["-p a --lib".into(), "-p b --lib".into()]);
        let mut s = gated_suite();
        s.narrowed = true;
        s.command = "narrowed".into();
        s.dev_shard_command = dev_shard_for(&s, &n);
        let sc = s.dev_shard_command.clone().expect("split");
        assert!(sc.contains("${MASON_GATES"), "{sc}");
        assert!(!crate::remote::unfilled(&sc), "{sc}");
        assert_eq!(crate::remote::jobs_of(Some(&s), "narrowed"), 8);
        assert!(lists_partial(&s));
    }

    #[test]
    fn shard_lists_are_partial_for_a_narrowed_run_and_for_a_command_that_does_not_read_them() {
        let mut s = suite();
        assert!(!lists_partial(&s));
        s.narrowed = true;
        assert!(lists_partial(&s));
        s.narrowed = false;
        s.shard_command = Some("MASON_EXIT_SHARD=1/2 bash x.sh".into());
        assert!(lists_partial(&s));
    }
}

#[cfg(test)]
mod narrow_map_tests {
    use super::*;
    use mason_testing::narrow::MapUse;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn the_old_side_of_a_diff_is_what_the_map_is_looked_up_by() {
        let diff = "@@ -10,2 +10,3 @@\n@@ -20 +21 @@\n@@ -30,0 +32,4 @@\n@@ -0,0 +1 @@\n";
        assert_eq!(old_side_lines(diff), [10, 11, 20, 30, 1]);
    }

    #[test]
    fn the_note_says_which_files_the_map_picked_and_why_the_others_fell_back() {
        let uses = BTreeMap::from([
            (
                "a.swift".to_string(),
                MapUse::Mapped(BTreeSet::from(["T".to_string()])),
            ),
            (
                "b.swift".to_string(),
                MapUse::Fallback("stale: changed since the map's commit".into()),
            ),
            (
                "c.swift".to_string(),
                MapUse::Fallback("absent from the map".into()),
            ),
        ]);
        let note = map_note(&uses);
        assert!(note.contains("coverage map"), "{note}");
        assert!(note.contains("1 changed file(s) mapped"), "{note}");
        assert!(note.contains("b.swift: stale"), "{note}");
        assert!(note.contains("c.swift: absent"), "{note}");
        let all = map_note(&BTreeMap::from([(
            "a.swift".to_string(),
            MapUse::Mapped(BTreeSet::new()),
        )]));
        assert!(
            all.contains("coverage map") && !all.contains("fell back"),
            "{all}"
        );
    }

    #[test]
    fn a_map_path_is_under_home_or_the_worktree() {
        let wt = Path::new("/w");
        assert_eq!(narrow_map_path(wt, "m/x.json"), Path::new("/w/m/x.json"));
        if let Some(h) = std::env::var_os("HOME") {
            assert_eq!(
                narrow_map_path(wt, "~/x.json"),
                PathBuf::from(h).join("x.json")
            );
        }
    }
}

#[cfg(test)]
mod landing_exit_tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn exit_suite() -> Suite {
        let mut s = Suite::new(
            "exit-scripts-landing",
            "bash scripts/run-changed-exit-scripts.sh",
            mason_testing::ParserKind::Regex,
        );
        s.min_tests = 3;
        s
    }

    #[test]
    fn an_empty_union_runs_nothing_and_says_so() {
        assert!(landing_exit_scripts(&[], &[]).is_empty());
        let why = narrow_exit_for_landing(&exit_suite(), &[]).unwrap_err();
        assert!(
            why.contains("not run: no exit scripts in the batch"),
            "{why}"
        );
    }

    #[test]
    fn two_members_editing_one_script_name_it_once() {
        let own = v(&[
            "scripts/exit/s2.sh",
            "scripts/exit/s1.sh",
            "scripts/exit/s2.sh",
        ]);
        let red = v(&["scripts/exit/s1.sh", "scripts/exit/s9.sh"]);
        assert_eq!(
            landing_exit_scripts(&own, &red),
            v(&[
                "scripts/exit/s1.sh",
                "scripts/exit/s2.sh",
                "scripts/exit/s9.sh"
            ])
        );
    }

    #[test]
    fn the_narrowed_suite_names_its_scripts_and_records_no_evidence() {
        let (s, _) = narrow_exit_for_landing(&exit_suite(), &v(&["scripts/exit/s1.sh"])).unwrap();
        assert!(s
            .command
            .starts_with("MASON_EXIT_ONLY='scripts/exit/s1.sh' "));
        assert!(s.narrowed);
        assert_eq!(s.min_tests, 1);
    }

    #[test]
    fn exit_shards_follow_the_script_count() {
        assert_eq!(exit_shards(4, 0), 0);
        assert_eq!(exit_shards(4, 1), 1);
        assert_eq!(exit_shards(4, 3), 3);
        assert_eq!(exit_shards(4, 9), 4);
    }

    #[test]
    fn narrowed_exit_suites_are_sized_to_the_list() {
        let mut base = exit_suite();
        base.shards = 4;
        base.shard_command = Some("bash scripts/run-changed-exit-scripts.sh".into());
        for (n, want) in [(1usize, 1u32), (3, 3), (9, 4)] {
            let list: Vec<String> = (0..n).map(|i| format!("scripts/exit/s{i}.sh")).collect();
            assert_eq!(
                narrow_exit_for_landing(&base, &list).unwrap().0.shards,
                want
            );
            assert_eq!(narrowed_exit_step(&base, &list).shards, want);
        }
        assert!(narrow_exit_for_landing(&base, &[]).is_err());
    }
}

#[cfg(test)]
mod shard_weight_tests {
    use super::shard_weights;

    #[test]
    fn shards_balance_on_github_times_not_a_nodes() {
        let d = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(d.path().join("s.db")).unwrap();
        let t = |n: &str, ms: u64| vec![(n.to_string(), ms)];
        for n in ["a", "b", "c", "d"] {
            store
                .record_test_times("p", "cargo", "github", &t(n, 100), 1)
                .unwrap();
        }
        store
            .record_test_times("p", "cargo", "marmot", &t("a", 300), 2)
            .unwrap();
        let w = shard_weights(&store, "p", "cargo");
        assert_eq!(w.get("a"), Some(&100));
        let names = w.keys().cloned().collect();
        let lists = crate::shards::assign(&names, &w, 2);
        assert_eq!(lists[0].len(), 2);
        assert_eq!(lists[1].len(), 2);
    }
}

#[cfg(test)]
pub(super) mod picked_since_tests {
    use super::*;

    pub(super) const DEF: &str = r#"schema = 1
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

[suite.cargo]
command = "cargo test --workspace"
dev_command = "cargo test {tests_for_change}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
level = "unit"
timeout = "5s"
"#;

    /// A one-crate workspace, then a commit that moves `b/src/data.txt` to `docs`. Gives the
    /// tree before the move for `first`, and after it for anything else.
    pub(super) fn moved(tested: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        let write = |p: &str, text: &str| {
            std::fs::create_dir_all(wt.join(p).parent().unwrap()).unwrap();
            std::fs::write(wt.join(p), text).unwrap();
        };
        let run = |args: &[&str]| git::run(wt, args).unwrap().trim().to_string();
        write(
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"b\"]\n",
        );
        write(
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write("b/src/lib.rs", "#[test]\nfn b_one() {}\n");
        write("b/src/data.txt", "a line that stays the same\n");
        run(&["init", "-q"]);
        let commit = |why: &str| {
            run(&["add", "-A"]);
            run(&[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@fixture",
                "commit",
                "-qm",
                why,
            ]);
        };
        commit("first");
        let first = run(&["rev-parse", "HEAD^{tree}"]);
        std::fs::create_dir_all(wt.join("docs")).unwrap();
        run(&["mv", "b/src/data.txt", "docs/data.txt"]);
        commit("moved");
        let at = match tested {
            "first" => first,
            _ => run(&["rev-parse", "HEAD^{tree}"]),
        };
        (dir, at)
    }

    /// A file moved out of a crate is a deletion there. Git's rename detection would name only
    /// where it went, a doc that picks nothing.
    #[test]
    fn the_old_name_of_a_moved_file_counts_as_a_change() {
        let (dir, tested) = moved("first");
        let wt = dir.path();
        let def = mason_definition::parse(DEF).unwrap();
        let suite = def.testing.suite("cargo").unwrap();
        let pkgs = crate::group_run::packages_of(wt).unwrap();
        let known = crate::filtercheck::universe(wt).tests;
        let picked = picked_since(&def, suite, wt, &tested, &pkgs, &known).unwrap();
        assert!(picked.contains("b_one"), "{picked:?}");
        let gone = "0000000000000000000000000000000000000001";
        assert_eq!(
            picked_since(&def, suite, wt, gone, &pkgs, &known),
            Err("its tested tree is not here".to_string())
        );
    }

    /// The file set of the overlap rule (#4446): the member's own paths, both names of a moved
    /// file, what its commits touched and put back, and the files a resolver or a fix wrote.
    #[test]
    fn the_overlap_rule_picks_over_the_members_and_the_batchs_own_files() {
        let (dir, tested) = moved("first");
        let wt = dir.path();
        let run = |args: &[&str]| git::run(wt, args).unwrap().trim().to_string();
        let commit = |files: &[(&str, &str)], why: &str| {
            for (p, text) in files {
                std::fs::write(wt.join(p), text).unwrap();
            }
            run(&["add", "-A"]);
            run(&["commit", "-qm", why]);
            run(&["rev-parse", "HEAD"])
        };
        run(&["config", "user.name", "T"]);
        run(&["config", "user.email", "t@fixture"]);
        let first = run(&["rev-parse", "HEAD~1"]);
        // The member: the move of `moved`, a clash, and a file it changes and puts back.
        commit(&[("clash", "member"), ("back", "1")], "member");
        std::fs::remove_file(wt.join("back")).unwrap();
        let head = commit(&[], "back again");
        run(&["checkout", "-qb", "base", &first]);
        let base = commit(&[("clash", "base"), ("theirs", "x")], "base");
        run(&["checkout", "-qb", "batch"]);
        assert!(git::run(wt, &["merge", "--no-ff", &head]).is_err());
        commit(&[("clash", "resolved")], "resolved");
        commit(&[("fixed", "x")], "fix forward");

        let names = |of: &std::collections::BTreeSet<String>| {
            of.iter().cloned().collect::<Vec<_>>().join(" ")
        };
        let own = member_files(wt, &base, &head).unwrap();
        assert_eq!(names(&own), "b/src/data.txt back clash docs/data.txt");
        let written = batch_written(wt, &base, &[&head]).unwrap();
        assert_eq!(names(&written), "clash fixed");

        let def = mason_definition::parse(DEF).unwrap();
        let suite = def.testing.suite("cargo").unwrap();
        let pkgs = crate::group_run::packages_of(wt).unwrap();
        let known = crate::filtercheck::universe(wt).tests;
        let only = Overlap {
            own: own.union(&written).cloned().collect(),
            edited: Default::default(),
        };
        let (_, over) =
            picked_since_over(&def, suite, wt, &tested, &pkgs, &known, Some(&only)).unwrap();
        // `theirs` is the base's alone.
        assert_eq!(names(&over), "b/src/data.txt clash docs/data.txt fixed");
    }
}

#[cfg(test)]
mod split_delta_tests {
    use super::*;

    /// The parked task moved a file of a crate to the docs. Its old name is what the remaining
    /// tree holds, and git's rename detection would not name it.
    #[test]
    fn a_file_moved_away_selects_the_tests_of_its_old_path() {
        let (dir, tested) = picked_since_tests::moved("tested");
        // The remaining tree still holds the file where it was.
        git::run(dir.path(), &["checkout", "-q", "HEAD~1"]).unwrap();
        let def = mason_definition::parse(picked_since_tests::DEF).unwrap();
        let suite = def.testing.suite("cargo").unwrap();
        let pick = narrow_for_split_delta(&def, suite, dir.path(), &tested, None).unwrap();
        let DeltaPick::Run(suite, ..) = pick else {
            panic!("nothing picked");
        };
        assert!(suite.command.contains("-p b"), "{}", suite.command);
    }
}
