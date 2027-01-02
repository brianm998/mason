// SPDX-License-Identifier: GPL-3.0-or-later
//! Judging: reading a run's output into a verdict, the base-red check, the rerun and flaky
//! decisions, known red and the proof that excuses a red.

use super::*;

pub(super) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Reads a suite's output with its parser plugin.
pub(super) type PluginParse = dyn Fn(&str) -> Result<Results, String>;

/// What a finished attempt says, once parsed and judged.
pub(super) struct Judged {
    pub(super) results: Results,
    pub(super) verdict: Verdict,
    pub(super) output: String,
}

pub(super) fn judge_ran(suite: &Suite, ran: &Ran, cwd: &Path) -> Judged {
    judge_ran_with(suite, ran, cwd, None)
}

/// The red note for a results file the command did not write: the old text, then what the
/// runner said about how the command ended, so a killed runner or a step timeout can be told
/// from a crash in the suite. The leading text stays what feedback matching looks for.
pub(super) fn missing_results_why(file: &str, err: &str, ran: &Ran) -> String {
    let base = format!("the results file `{file}` was not written ({err})");
    let Some(st) = ran.step.as_ref() else {
        return base;
    };
    if st.cut {
        // The code and signal of a cut run are placeholders, not what the command did.
        return match st.timeout_min {
            Some(m) => format!(
                "{base}; no result.json: GitHub stopped the run step at its timeout-minutes ({m} min)"
            ),
            None => format!("{base}; no result.json: the run was cut off at its limit"),
        };
    }
    if !st.has_result {
        return base;
    }
    let mut facts = vec![
        format!("code {}", ran.code),
        format!("signal {}", ran.signal),
    ];
    if let Some(r) = st.run_s {
        facts.push(format!("run {r} s"));
    }
    if let Some(p) = &st.phase {
        facts.push(format!("phase {p}"));
    }
    if let (Some(t), Some(m)) = (st.total_s, st.timeout_min) {
        if t >= m * 60 {
            facts.push(format!("it used its whole timeout-minutes ({m} min)"));
        }
    }
    format!("{base}; the command ended with {}", facts.join(", "))
}

/// [`judge_ran`], reading the output with `plugin` when the suite names a parser plugin
/// (`Who::plugin_parser`). The verdict is judged from the cases exactly as for a built-in parser.
/// The "Compiler errors" block of a red that names no test: every distinct error line of the
/// whole output (up to 20, each with the line after it), so the agent sees what the tail hides.
/// `cut_log` is the full log's file when the output held here is only a tail (a GitHub run).
pub(super) fn compiler_errors_block(output: &str, cut_log: Option<&Path>) -> String {
    let errors = basered::compiler_errors(output, 20);
    let mut b = String::new();
    if !errors.is_empty() {
        b.push_str(&format!("Compiler errors:\n{errors}\n"));
    }
    if let Some(p) = cut_log {
        b.push_str(&format!(
            "(This output is cut to its tail; the full log is `{}`: `Read` it for the errors above the tail.)\n",
            p.display()
        ));
    }
    if !b.is_empty() {
        b.push('\n');
    }
    b
}

pub(super) fn judge_ran_with(
    suite: &Suite,
    ran: &Ran,
    cwd: &Path,
    plugin: Option<&PluginParse>,
) -> Judged {
    // A tree the stall watcher killed is red for that reason, whatever the partial
    // output parses to.
    if let Some(why) = &ran.stalled {
        return Judged {
            results: Results::default(),
            verdict: Verdict::Red {
                failures: vec![],
                why: why.clone(),
                unexplained: vec![],
            },
            output: ran.output.clone(),
        };
    }
    let text = match &suite.results_file {
        Some(f) => match read_results(cwd, f) {
            Ok(t) => t,
            Err(e) => {
                return Judged {
                    results: Results::default(),
                    verdict: Verdict::Red {
                        failures: vec![],
                        why: missing_results_why(f, &e.to_string(), ran),
                        unexplained: vec![],
                    },
                    output: ran.output.clone(),
                }
            }
        },
        None => ran.output.clone(),
    };
    let parsed = match plugin {
        Some(f) => f(&text),
        None => parse(suite.parser, &text, suite),
    };
    match parsed {
        Ok(mut results) => {
            // An exit script's log may quote a cargo run: the script's own line is its result.
            if is_exit_runner(suite) {
                results.broken.clear();
            }
            let exit = if ran.signal != 0 {
                Some(128 + ran.signal)
            } else {
                Some(ran.code)
            };
            let verdict = if ran.timed_out {
                Verdict::Red {
                    failures: results.failed_names(),
                    why: RAN_OUT_OF_TIME.into(),
                    // A run cut off whole has its own rules (s702): nothing more to keep.
                    unexplained: vec![],
                }
            } else {
                // Tests the shards left out because this tree already proved them are not run
                // here, yet they count toward the minimum: a rerun with 37 left to run of 2,500
                // is no run that proved too little (the evidence listing counts them alike).
                let credited = u32::try_from(super::evidence::credited_not_run(&ran.output))
                    .unwrap_or(u32::MAX);
                match judge(&results, suite.min_tests.saturating_sub(credited), exit) {
                    // Selected means executed: the smoke set always passes, so a pick whose own
                    // tests never ran proved nothing about the change (#2374).
                    Verdict::Green if !selected_executed(&results, &suite.selected_tests) => {
                        Verdict::Vacuous {
                            executed: 0,
                            needed: 1,
                        }
                    }
                    v => v,
                }
            };
            Judged {
                results,
                verdict,
                output: ran.output.clone(),
            }
        }
        Err(e) => Judged {
            results: Results::default(),
            verdict: Verdict::Red {
                failures: vec![],
                why: e,
                unexplained: vec![],
            },
            output: ran.output.clone(),
        },
    }
}

/// Did the cargo suite run the whole workspace and prove it, among the suites of a test step that
/// came before this one? Only a `Proven` run that was not narrowed counts: a narrowed run, a reused
/// or flaky or excused one did not execute every test, so the exit scripts must run their own
/// cargo lines (#2374). `whole` says the cargo run was not narrowed.
pub(super) fn cargo_suite_ran(outcomes: &[(String, SuiteOutcome)], whole: bool) -> bool {
    whole
        && outcomes
            .iter()
            .any(|(name, o)| name == CARGO_SUITE && matches!(o, SuiteOutcome::Proven))
}

/// A line for a check's answer naming the exit scripts its runner reported as too slow for a
/// check, from the whole log of the run of `suite`; `None` when there are none.
pub(crate) fn too_slow_note(suite: &str, output: &str) -> Option<String> {
    let slow: Vec<&str> = output
        .lines()
        .filter(|l| l.ends_with("too slow for a check)"))
        .filter_map(|l| l.strip_prefix("NOT RUN ")?.split_whitespace().next())
        .collect();
    (!slow.is_empty()).then(|| {
        format!(
            "{suite}: NOT RUN, too slow for a check: {}. Each needs a longer run than a check \
             gives one script. This is not a failure of your code, so do not chase it or run the \
             check again for it. The test step runs it and fails if it cannot finish there.",
            slow.join(", ")
        )
    })
}

/// The cargo-only scripts that passed, from the names of the cargo suite's passing tests.
pub(crate) fn cargo_only_passed<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<String> = names
        .filter_map(|n| n.strip_prefix(CARGO_ONLY_PREFIX))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Settle the deferred lines of an exit-scripts run that went beside the cargo suite (#1582): each
/// the cargo run passed becomes `PASS sNNN (from cargo-workspace)`. `passed` is
/// [`cargo_only_passed`] over the cargo run's results. Returns the scripts the cargo run did not
/// pass (its extras ran out of their budget, or the suite was not run there): nothing has run them.
pub(crate) fn settle_deferred(results: &mut Results, passed: &[String]) -> Vec<String> {
    let mut unpassed = vec![];
    for case in &mut results.cases {
        let Some(head) = case.name.strip_suffix(DEFERRED_SUFFIX) else {
            continue;
        };
        let head = head.trim_end();
        let id = head.strip_prefix("PASS ").unwrap_or(head).to_string();
        if passed.contains(&id) {
            case.name = format!("{head} {FROM_CARGO_SUFFIX}");
        } else {
            unpassed.push(id);
        }
    }
    unpassed
}

/// The deferred scripts in the text of an exit-scripts run that the cargo run's passes do not cover
/// (the rule of [`settle_deferred`], read from a log: `PASS sNNN (deferred to cargo-workspace)`).
/// `run_check` settles a run that went beside the cargo suite with it.
pub(crate) fn unanswered_in_log(log: &str, passed: &[String]) -> Vec<String> {
    let mut v: Vec<String> = log
        .lines()
        .filter_map(|l| {
            let head = l.trim_end().strip_suffix(DEFERRED_SUFFIX)?.trim_end();
            let id = head.rsplit(' ').next().filter(|id| !id.is_empty())?;
            Some(id.to_string())
        })
        .filter(|id| !passed.contains(id))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Did a test the pick named (not the smoke set) execute? `selected` are the libtest filters of
/// [`Suite::selected_tests`]; empty means the pick's names are not known, and the answer is yes.
/// A filter is a substring of the test's path, as libtest matches it.
pub(super) fn selected_executed(results: &Results, selected: &[String]) -> bool {
    selected.is_empty()
        || results.cases.iter().any(|c| {
            c.status != mason_testing::Status::Skip
                && !c.credited
                && selected.iter().any(|f| c.name.contains(f.as_str()))
        })
}

/// The line the exit runner prints when no script ran: it does not match `pass_regex`.
pub(super) const NONE_LINE: &str = "NONE";

/// A run that executed nothing, credited nothing and failed nothing, whose runner printed `NONE`:
/// it had nothing selected to run (#2374). Any other vacuous run stays vacuous.
pub(super) fn ran_none(results: &Results, output: &str) -> bool {
    results.executed() == 0
        && results.credited() == 0
        && results.failures().is_empty()
        && output.lines().any(|l| l.trim_end() == NONE_LINE)
}

/// A run with no executed case whose passes were all credited (a cache, another suite's run).
pub(super) fn only_credited(results: &Results) -> bool {
    results.executed() == 0 && results.credited() > 0 && results.failures().is_empty()
}

/// Where a run's credited passes came from, for a note.
pub(super) fn credit_sources(results: &Results) -> String {
    let has = |m: &str| {
        results
            .cases
            .iter()
            .any(|c| c.credited && c.name.contains(m))
    };
    let mut v = vec![];
    if has("(cached)") {
        v.push("an earlier run (cache)");
    }
    if has(FROM_CARGO_SUFFIX) || has(DEFERRED_SUFFIX) {
        v.push("the cargo-workspace run");
    }
    if v.is_empty() {
        v.push("elsewhere");
    }
    v.join(" and ")
}

/// Is a script of this run still waiting for the cargo run's answer? Such a run proves nothing yet.
pub(super) fn has_deferred(results: &Results) -> bool {
    results
        .cases
        .iter()
        .any(|c| c.name.ends_with(DEFERRED_SUFFIX))
}

/// An exit-scripts run that went beside the cargo suite, settled against the cargo run's passes.
/// `Err` names the deferred scripts the cargo run did not answer: the suite has to be run again,
/// after it, so that they run. A run that failed on its own stays as it was.
#[cfg(test)]
pub(super) fn settle_beside(ran: SuiteRun, passed: &[String]) -> Result<SuiteRun, Vec<String>> {
    settle_beside_keep(ran, passed).map_err(|e| e.1)
}

/// [`settle_beside`] that hands the settled run back with the unanswered scripts, so the follow-up
/// run can keep what the first run passed (#1962).
pub(super) fn settle_beside_keep(
    mut ran: SuiteRun,
    passed: &[String],
) -> Result<SuiteRun, Box<(SuiteRun, Vec<String>)>> {
    if let SuiteRun::Done {
        results: Some(r), ..
    } = &mut ran
    {
        let unpassed = settle_deferred(r, passed);
        if !unpassed.is_empty() {
            return Err(Box::new((ran, unpassed)));
        }
    }
    Ok(ran)
}

/// The command that reruns the exit scripts named by `tests` (result names) and nothing else, or
/// `None` when one of them is not a script id.
pub(super) fn exit_rerun_command(suite: &Suite, tests: &[String]) -> Option<String> {
    let mut ids: Vec<String> = tests.iter().map(|t| exit_id(t).to_string()).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() || !ids.iter().all(|i| is_script_id(i)) {
        return None;
    }
    Some(exit_only_command(&suite.command, &ids))
}

/// What a follow-up run of an exit-scripts suite has left to answer after its first run (#1962).
#[derive(Debug, Default, PartialEq)]
pub(super) struct ExitLeft {
    /// Every script to run, sorted: the three groups below, once each.
    pub(super) ids: Vec<String>,
    /// Deferred to the cargo suite, which did not answer them.
    pub(super) unanswered: Vec<String>,
    /// Never started (`not run: out of time`).
    pub(super) not_run: Vec<String>,
    /// Failed.
    pub(super) red: Vec<String>,
}

pub(super) fn exit_left(first: &Results, unpassed: &[String]) -> ExitLeft {
    let mut left = ExitLeft {
        unanswered: unpassed.to_vec(),
        ..Default::default()
    };
    for c in &first.cases {
        if c.status == mason_testing::Status::Pass || c.name.contains(DEFERRED_SUFFIX) {
            continue;
        }
        let id = exit_id(&c.name).to_string();
        if !is_script_id(&id) {
            continue;
        }
        if c.name.contains("(not run:") {
            left.not_run.push(id);
        } else {
            left.red.push(id);
        }
    }
    for v in [&mut left.unanswered, &mut left.not_run, &mut left.red] {
        v.sort();
        v.dedup();
    }
    left.ids = [&left.unanswered, &left.not_run, &left.red]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    left.ids.sort();
    left.ids.dedup();
    left
}

/// The first run's results with the follow-up's in place of its lines for `ids`: every pass of the
/// first run is kept, and each script has one line.
pub(super) fn merge_follow_up(first: &Results, second: &Results, ids: &[String]) -> Results {
    let mut cases: Vec<mason_testing::Case> = first
        .cases
        .iter()
        .filter(|c| !ids.iter().any(|i| i == exit_id(&c.name)))
        .cloned()
        .collect();
    cases.extend(second.cases.iter().cloned());
    Results::new(cases)
}

/// The scripts that failed in the first run and passed in the follow-up: flaky, not red. A script
/// that never started is not one of them.
pub(super) fn flaky_after_follow_up(first: &Results, second: &Results) -> Vec<String> {
    let mut v: Vec<String> = first
        .cases
        .iter()
        .filter(|c| c.status != mason_testing::Status::Pass && !c.name.contains("(not run:"))
        .map(|c| exit_id(&c.name).to_string())
        .filter(|id| {
            second
                .cases
                .iter()
                .any(|c| c.status == mason_testing::Status::Pass && exit_id(&c.name) == id)
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// What the first run of an exit-scripts suite left for the run after the cargo suite.
pub(super) struct FollowUp {
    pub(super) first: Results,
    pub(super) left: ExitLeft,
}

pub(super) fn follow_up_note(name: &str, left: &ExitLeft) -> String {
    format!(
        "{name}: ran {} left after the first run: {} unanswered by {CARGO_SUITE}, {} not run, {} red",
        left.ids.len(),
        left.unanswered.len(),
        left.not_run.len(),
        left.red.len()
    )
}

/// The same, read from a whole log of the cargo suite's run (`test cargo-only/sNNN ... ok`).
pub(crate) fn cargo_only_passed_in(log: &str) -> Vec<String> {
    cargo_only_passed(log.lines().filter_map(|l| {
        let rest = l.strip_prefix("test ")?;
        rest.split(" ... ")
            .next()
            .filter(|_| rest.contains(" ... ok"))
    }))
}

/// How many scripts the exit runner answered from the cargo run, from its output's `PASS` lines
/// (or the names of its cases).
pub(crate) fn from_cargo_count<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names
        .map(|n| n.strip_prefix("PASS ").unwrap_or(n))
        .filter(|n| n.ends_with(FROM_CARGO_SUFFIX))
        .count()
}

/// The line a check's answer or a test step's note carries for those scripts.
pub(crate) fn from_cargo_note(suite: &str, n: usize) -> Option<String> {
    (n > 0).then(|| {
        format!(
            "{suite}: {n} script(s) answered from the {CARGO_SUITE} run: their cargo tests ran \
             once, there, and each PASS is marked `{FROM_CARGO_SUFFIX}`"
        )
    })
}

/// Whether a run at the base finished and left its results file (when the suite names one).
pub(super) fn base_run_usable(suite: &Suite, ran: &Ran, wt: &Path) -> bool {
    run_finished(ran)
        && suite
            .results_file
            .as_ref()
            .is_none_or(|f| read_results(wt, f).is_ok())
}

/// Where a run of `suite` on the base goes: where the suite's own run goes (its `runs_on`, its
/// `remote = false`, its device rules), never the project's default runner. With no place a
/// base run of a Windows suite (`windows-check`) went to an Ubuntu runner, passed there, and
/// the batch it was compared with was blamed for develop's own Windows break (batch #1619).
pub(super) fn base_run_place<'a>(
    who: &Who,
    suite: &'a Suite,
) -> Option<(Option<TaskId>, &'a Suite)> {
    place_of_run(who.task.map(|(t, _)| t), suite)
}

/// The place of a run of `suite` owned by `task` (none for a landing batch or a debt): always
/// the suite's own, never "no place", which sends the run to the project's default runner.
fn place_of_run(task: Option<TaskId>, suite: &Suite) -> Option<(Option<TaskId>, &Suite)> {
    Some((task, suite))
}

/// Is there no `scripts/exit/<id>.sh` at `base`? A git error that is not "no such path" is no
/// answer, so the script counts as present and keeps today's reading.
pub fn script_absent_at(c_repo: &Path, base: &str, id: &str) -> bool {
    match git::run(
        c_repo,
        &["cat-file", "-e", &format!("{base}:scripts/exit/{id}.sh")],
    ) {
        Ok(_) => false,
        Err(e) => e.code == Some(128) && !e.timed_out,
    }
}

/// The tests red at the base that the ledger and the quarantine hold, for every suite of the
/// definition, and the tests this batch's own readings found red at the base.
pub(super) fn known_red_names(
    d: &Daemon,
    def: &Definition,
    report: Option<&crate::batch_red_tests::Report>,
) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for s in &def.testing.suites {
        names.extend(
            crate::knownred::known_at(&d.store, &s.name, "")
                .into_iter()
                .map(|k| k.test),
        );
    }
    if let Some(r) = report {
        names.extend(
            r.reds
                .iter()
                .filter(|t| t.base == "red" && t.outcome == "excused")
                .map(|t| t.name.clone()),
        );
    }
    names
}

/// What [`judge_absent_scripts`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AbsentJudgement {
    /// The failing scripts that are not at the base.
    pub absent: Vec<String>,
    /// Those of them whose only failures are red at the base.
    pub excused: Vec<String>,
    /// The excused ones as base readings `(script, its error here)`, to add to the base's.
    pub base_add: Vec<(String, String)>,
    /// What to tell the reader, or empty.
    pub note: String,
}

/// The failing exit scripts of `persistent` that `is_absent` says the base does not have, and
/// which of those fail only on tests that `known` holds red at the base. `base_failing` is what
/// the base run read as failing: a script it read is not judged again here.
pub fn judge_absent_scripts(
    persistent: &[String],
    quarantined: &[String],
    base_failing: &[(String, String)],
    errors: &[(String, String)],
    output: &str,
    is_absent: &dyn Fn(&str) -> bool,
    known: &dyn Fn(&str) -> bool,
) -> AbsentJudgement {
    let mut out = AbsentJudgement::default();
    for t in persistent {
        let id = exit_id(t);
        if !is_script_id(id)
            || quarantined.contains(t)
            || base_failing.iter().any(|(n, _)| n == t)
            || !is_absent(id)
        {
            continue;
        }
        out.absent.push(t.clone());
        let Some(named) = new_script_known_red(output, t, known) else {
            continue;
        };
        out.note.push_str(&format!(
            " {id} is new in this change; its only failure is {}, red at the base.",
            named.join(", ")
        ));
        let e = errors
            .iter()
            .find(|(n, _)| n == t)
            .map_or(String::new(), |(_, e)| e.clone());
        out.base_add.push((t.clone(), e));
        out.excused.push(t.clone());
    }
    out
}

/// A new exit script's judgement by its own output: the cargo tests its block names as failing,
/// when it names some and `known` holds every one of them (they fail at the base too, so the
/// script's red is the base's). `None` when it names none, or one is not known red.
pub fn new_script_known_red(
    output: &str,
    script: &str,
    known: &dyn Fn(&str) -> bool,
) -> Option<Vec<String>> {
    let block = crate::net::script_block(output, script).join("\n");
    let named = crate::rerun::failing_names(&block);
    (!named.is_empty() && named.iter().all(|n| known(n))).then_some(named)
}

/// What develop says of the tests that stayed red on the task's tree.
pub(super) enum AtBase {
    /// The tests that failed there, each with its first error (empty: they all passed), where
    /// that run was, as its `ran on ...` text says, and its output.
    Failing(Vec<(String, String)>, Option<String>, String),
    /// develop does not build: the build's first error and its output.
    Unbuilt(String, String),
    /// No run finished with the tests' names read.
    Unknown,
    /// A run finished (exit code 0, not cut off) and its filter selected no test: develop has no
    /// test of that name, so it says nothing of them. Not [`AtBase::Unknown`] (that is the
    /// machine's fault and is run again): nothing a rerun could change.
    NoneSelected,
}

/// Run only `tests` at `base`, with the suite's `rerun` command (`{tests}` filled in). A run
/// that did not finish (a signal, a timeout) or read no names is tried once more; if that
/// one fails the same way the answer is [`AtBase::Unknown`], not "green" (#494).
#[allow(clippy::too_many_arguments)]
pub(super) fn failing_at_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    template: &str,
    tests: &[String],
) -> AtBase {
    let cmd = base_check_command(template, tests);
    for _ in 0..2 {
        let tag = format!("t{}", now_ms());
        let run = run_on_base(who, c_repo, def, suite, base, lock, dev, &cmd, &tag);
        if let Some((error, output)) = run.as_ref().and_then(|r| {
            let build = r.0.iter().find(|f| f.0 == BUILD_CASE)?;
            Some((&build.1, &r.5))
        }) {
            return AtBase::Unbuilt(error.clone(), output.clone());
        }
        if let Some(answer) = base_answer(run) {
            return answer;
        }
    }
    AtBase::Unknown
}

/// What the base run of an exit-scripts suite says of the scripts that are red on the change.
#[derive(Debug, Default)]
pub(super) struct ExitAtBase {
    /// The asked names that failed at the base too, with the base's error. `None` when no run
    /// at the base gave a result, so nothing was compared.
    pub(super) failing: Option<Vec<(String, String)>>,
    /// The asked names the base run did not run: neither red nor passing there.
    pub(super) unchecked: Vec<String>,
    /// Where the base run was.
    pub(super) ran_on: Option<String>,
}

/// Run the scripts of `asked` at `base`, by id (`MASON_EXIT_ONLY`) and nothing else (#4311): the
/// runner's own selection there is the base's, which need not hold them. The run is pinned to
/// `host`, the one that showed the red, as a script can be red on one system only. A script the
/// base does not have is left to [`judge_absent_scripts`].
#[allow(clippy::too_many_arguments)]
pub(super) fn exit_at_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    host: &crate::batch_suite::RedHost,
    asked: &[String],
) -> ExitAtBase {
    let present: Vec<&String> = asked
        .iter()
        .filter(|t| !(is_script_id(exit_id(t)) && script_absent_at(c_repo, base, exit_id(t))))
        .collect();
    let mut ids: Vec<String> = present
        .iter()
        .map(|t| exit_id(t).to_string())
        .filter(|i| is_script_id(i))
        .collect();
    ids.sort();
    ids.dedup();
    let unchecked_all = || present.iter().map(|t| (*t).clone()).collect();
    if ids.is_empty() {
        return ExitAtBase {
            failing: present.is_empty().then(Vec::new),
            unchecked: unchecked_all(),
            ran_on: None,
        };
    }
    // What the task's own tree answered from its cargo run says nothing of the base.
    let mut there = who.clone();
    there.env.retain(|(k, _)| {
        ![
            TESTS_ALREADY_RAN_ENV,
            CARGO_ONLY_DEFER_ENV,
            CARGO_ONLY_PASSED_ENV,
            CARGO_ONLY_EXTRAS_ENV,
            crate::remote::FIRST_TESTS_ENV,
            crate::remote::SKIP_TESTS_ENV,
        ]
        .contains(&k.as_str())
    });
    there.cover.pin = Some(host.clone());
    let cmd = with_crash_all(&exit_only_command(&suite.command, &ids));
    for _ in 0..2 {
        let tag = format!("t{}", now_ms());
        let Some((failed, names, _, _, ran_on, _)) =
            run_on_base(&there, c_repo, def, suite, base, lock, dev, &cmd, &tag)
        else {
            continue;
        };
        if let Some((_, error)) = failed.iter().find(|f| f.0 == BUILD_CASE) {
            return ExitAtBase {
                failing: Some(
                    present
                        .iter()
                        .map(|t| ((*t).clone(), error.clone()))
                        .collect(),
                ),
                unchecked: vec![],
                ran_on,
            };
        }
        let answered = |n: &str| crate::exhausted::ran(n) && !n.contains(DEFERRED_SUFFIX);
        let mut failing = vec![];
        let mut unchecked = vec![];
        for t in &present {
            let id = exit_id(t);
            if !names.iter().any(|n| exit_id(n) == id && answered(n)) {
                unchecked.push((*t).clone());
            } else if let Some((_, error)) =
                failed.iter().find(|(n, _)| exit_id(n) == id && answered(n))
            {
                failing.push(((*t).clone(), error.clone()));
            }
        }
        return ExitAtBase {
            failing: Some(failing),
            unchecked,
            ran_on,
        };
    }
    ExitAtBase {
        failing: None,
        unchecked: unchecked_all(),
        ran_on: None,
    }
}

/// `held` are quarantined tests that failed this run and its rerun. Some are run alone at
/// `base`, which tells a test that is broken there from a change under test that broke it:
///
/// - those on probation whose fix `base` contains: each that fails there too is the fix's
///   regression ([`crate::autoquarantine::regressed`]);
/// - those of an automatic quarantine not on probation, once per base commit: one that fails at
///   two of them with no pass between is red at the base
///   ([`crate::autoquarantine::base_checked`], decision 4575).
#[allow(clippy::too_many_arguments)]
pub(super) fn held_at_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    template: &str,
    held: &[String],
) {
    let Some(pid) = who.d.project_id_by_name(&who.project) else {
        return;
    };
    let Some(p) = who.d.project(pid) else { return };
    if held.is_empty() || ahead_tree(who, base) {
        return;
    }
    let store = &who.d.store;
    let fixed: Vec<(String, u64, String)> = held
        .iter()
        .filter_map(|t| {
            let fix = crate::autoquarantine::fix_on_probation(store, &suite.name, t, now_ms())?;
            let merge = super::branch_merge(c_repo, &p.branch(fix), base)?;
            Some((t.clone(), fix, merge))
        })
        .collect();
    let loose: Vec<&String> = held
        .iter()
        .filter(|t| crate::autoquarantine::claim_base_check(store, &suite.name, t, base, now_ms()))
        .collect();
    let names: Vec<String> = fixed
        .iter()
        .map(|f| f.0.clone())
        .chain(loose.iter().map(|t| (*t).clone()))
        .collect();
    if names.is_empty() {
        return;
    }
    let AtBase::Failing(failing, ..) =
        failing_at_base(who, c_repo, def, suite, base, lock, dev, template, &names)
    else {
        for test in &loose {
            crate::autoquarantine::unclaim_base(store, &suite.name, test, base);
        }
        return;
    };
    let error_of = |test: &str| failing.iter().find(|f| f.0 == test).map(|f| f.1.as_str());
    for (test, fix, merge) in &fixed {
        let Some(error) = error_of(test) else {
            continue;
        };
        crate::autoquarantine::regressed(
            &who.d,
            pid,
            &crate::autoquarantine::Regression {
                suite: &suite.name,
                test,
                base,
                fix: *fix,
                merge,
                error,
            },
        );
    }
    for test in loose {
        crate::autoquarantine::base_checked(&who.d, pid, &suite.name, test, base, error_of(test));
    }
}

/// The base check's command for named tests: the template with every crash boundary visited, so
/// a sampled boundary is run, not skipped (#3283).
pub(super) fn base_check_command(template: &str, tests: &[String]) -> String {
    let cmd = template.replace(
        "{tests}",
        &tests.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" "),
    );
    with_crash_all(&cmd)
}

/// What one base run says: `None` when it says nothing (no result, or a skipped crash boundary,
/// which `run_on_base` reports as no result) and the check must be tried again.
pub(super) fn base_answer(run: Option<BaseRun>) -> Option<AtBase> {
    let (failing, _, executed, clean, ran_on, output) = run?;
    if executed > 0 {
        Some(AtBase::Failing(failing, ran_on, output))
    } else if clean {
        Some(AtBase::NoneSelected)
    } else {
        None
    }
}

/// The excerpt a ledger-filed task quotes: the captured output of the first failing test (its
/// `---- name stdout ----` block), else the last lines. A sharded run's last lines may belong to
/// a shard that passed (#1615).
pub(super) fn failure_tail(output: &str, tests: &[String]) -> String {
    let lines: Vec<&str> = output.lines().collect();
    for t in tests {
        let head = format!("---- {t} stdout ----");
        if let Some(at) = lines.iter().position(|l| l.trim() == head) {
            return lines[at..]
                .iter()
                .take(30)
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    tail(output, 30)
}

/// `tail` with each failing exit script's first output line next to its name, so a reader can tell
/// an outage from a real red without the whole log.
pub(super) fn with_first_errors(tail: String, output: &str, tests: &[String]) -> String {
    let lines: Vec<String> = tests
        .iter()
        .filter_map(|t| {
            let block = crate::net::script_block(output, t);
            let first = block
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())?
                .chars()
                .take(200)
                .collect::<String>();
            Some(format!("{t}: {first}"))
        })
        .take(20)
        .collect();
    if lines.is_empty() {
        tail
    } else {
        format!("{}\n{tail}", lines.join("\n"))
    }
}

pub(crate) use mason_store::NO_MESSAGE;

/// How each of `tests` failed: `(test, first error)`. The message of the parsed failure when it
/// says more than "failed", else the first error in the test's own `---- name stdout ----`
/// block (a panic line is joined with the message under it). Empty when none can be read.
pub(super) fn failure_errors(
    results: &Results,
    output: &str,
    tests: &[String],
) -> Vec<(String, String)> {
    let lines: Vec<&str> = output.lines().collect();
    tests
        .iter()
        .map(|t| {
            let msg = results
                .cases
                .iter()
                .find_map(|c| match &c.status {
                    mason_testing::Status::Fail(m) if &c.name == t => Some(m.as_str()),
                    _ => None,
                })
                .and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty()))
                .filter(|m| {
                    !matches!(
                        m.to_ascii_lowercase().as_str(),
                        "failed" | "fail" | "failure" | "not ok" | "unexpected" | NO_MESSAGE
                    )
                });
            let err = match msg {
                Some(m) => m.chars().take(300).collect(),
                None => {
                    let head = format!("---- {t} stdout ----");
                    lines
                        .iter()
                        .position(|l| l.trim() == head)
                        .map_or(String::new(), |at| block_error(&lines[at + 1..]))
                }
            };
            (t.clone(), err)
        })
        .collect()
}

/// The first error libtest's output gives for `test`, empty when it has none.
pub fn libtest_error(output: &str, test: &str) -> String {
    failure_errors(&Results::default(), output, &[test.to_string()])
        .pop()
        .map_or(String::new(), |(_, e)| e)
}

pub(super) fn reported_name(suite: &Suite, name: &str) -> String {
    if is_exit_runner(suite) && is_script_id(exit_id(name)) {
        exit_id(name).into()
    } else {
        name.into()
    }
}

pub(super) fn reported_red(
    suite: &Suite,
    name: &str,
    id: &str,
    ran: &Ran,
    output: &str,
    error: &str,
) -> mason_protocol::RedTest {
    let line = if error.contains("panicked at") {
        // The classifier joins the panic with its message for comparison. Show the log line.
        output
            .lines()
            .map(str::trim)
            .find(|line| line.contains("panicked at") && error.starts_with(line))
            .unwrap_or(error)
    } else if error.is_empty() {
        output
            .lines()
            .find(|l| {
                l.contains(name)
                    && (l.starts_with("not ok ") || l.starts_with("FAIL ") || l.contains("FAILED"))
            })
            .unwrap_or("")
    } else {
        error
    };
    let line: String = line.chars().take(300).collect();
    crate::batch_red_tests::observed(
        &suite.name,
        &reported_name(suite, name),
        id,
        ran.ran_on.as_deref(),
        &line,
    )
}

pub(super) fn report_passes(
    report: &mut crate::batch_red_tests::Report,
    suite: &Suite,
    results: &Results,
) {
    let names = results
        .cases
        .iter()
        .filter(|c| !c.credited && c.status == mason_testing::Status::Pass);
    report
        .passes
        .entry(suite.name.clone())
        .or_default()
        .extend(names.map(|c| reported_name(suite, &c.name)));
}

/// The error of one test's captured output (up to the next `----` block): a `panicked at` line
/// with the message under it, else the first line that reads as an error.
pub(super) fn block_error(lines: &[&str]) -> String {
    let block: Vec<&str> = lines
        .iter()
        .take(60)
        .take_while(|l| !l.trim_start().starts_with("---- "))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(i) = block.iter().position(|l| l.contains("panicked at")) {
        let msg = block.get(i + 1).copied().unwrap_or("");
        return format!("{} {msg}", block[i]).chars().take(300).collect();
    }
    if block.is_empty() {
        return String::new();
    }
    basered::first_error(&block.join("\n"))
}

/// What a run at the base found red, kept so its fix task quotes that run.
pub(super) struct SeenAtBase {
    /// Each test red there with its first error there.
    pub reds: Vec<(String, String)>,
    pub output: String,
    pub cmd: String,
}

/// Is `base`, for a landing batch's run, a commit the base branch does not hold
/// ([`crate::basecheck::off_base`])?
fn ahead_tree(who: &Who, base: &str) -> bool {
    batch_project(who).is_some_and(|p| crate::basecheck::off_base(&who.d, p, base))
}

/// Add the tests seen red at the base to the ledger and file one fix task each (the first
/// time only). Returns a note naming the fixes, or nothing.
///
/// `output`, `ran_on` and `errors` are the judged run's, on the change under test. Where `at_base`
/// ran one of the `tests`, the task's text, command and first errors are the base run's instead:
/// the change under test can fail a base-red test in its own way. An entry already on the ledger
/// takes an error from the base run only, never from the judged one; where it recorded none, the
/// base run's is stored in it. A `~ledger` re-run records under the suite's own name.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_known_red(
    who: &Who,
    suite: &Suite,
    base: &str,
    tests: &[String],
    output: &str,
    ran_on: Option<&str>,
    base_ran_on: Option<&str>,
    errors: &[(String, String)],
    at_base: Option<&SeenAtBase>,
) -> String {
    // A batch stacked on another reads "the base" from the tree of the batch ahead: what is red
    // there excuses this batch's members, and nothing is kept of it for the base branch.
    if ahead_tree(who, base) {
        return if tests.is_empty() {
            String::new()
        } else {
            format!(
                " Red at {}, the unlanded tree of the batch ahead: no known-red entry and no fix task.",
                &base[..base.len().min(10)]
            )
        };
    }
    let at_base = at_base.filter(|b| b.reds.iter().any(|(n, _)| tests.contains(n)));
    let mut errors = errors.to_vec();
    // A `~ledger` re-run's name is its own, not a suite's: the entries go under the suite's.
    let ledger_suite = crate::baselift::base_suite(&suite.name);
    let rerun = format!("{ledger_suite}~ledger");
    let ledger = who.d.store.ledger().unwrap_or_default();
    errors.retain(|(n, _)| {
        !ledger
            .iter()
            .any(|r| (r.suite == ledger_suite || r.suite == rerun) && &r.test == n)
    });
    let (output, cmd, ran_on) = match at_base {
        Some(b) => {
            errors.retain(|(n, _)| !b.reds.iter().any(|(m, _)| m == n));
            errors.extend(b.reds.iter().cloned());
            for (test, error) in &b.reds {
                for name in [ledger_suite, rerun.as_str()] {
                    if let Err(e) = who.d.store.ledger_fill_error(name, test, error) {
                        tracing::warn!(test, "known-red entry's error not stored: {e}");
                    }
                }
            }
            // The task's run is not the one quoted, so its logs are not the ones to fetch.
            (b.output.as_str(), b.cmd.as_str(), base_ran_on)
        }
        None => (output, suite.command.as_str(), ran_on),
    };
    if tests.is_empty() || crate::net::tool_failure(output).is_some() {
        return String::new();
    }
    let Some(pid) = who.d.project_id_by_name(&who.project) else {
        return String::new();
    };
    let tail = with_first_errors(failure_tail(output, tests), output, tests);
    // The run that saw the red holds its slot, so the alone runs go in it (#4448).
    let alone = red_alone::sift(
        &who.d,
        &red_alone::Red {
            project: pid,
            commit: base,
            suite: ledger_suite,
            tests,
            printed: &tail,
            held: true,
            command: None,
            build: None,
        },
    );
    let tests = &alone.standing(tests);
    let said = if alone.note.is_empty() {
        String::new()
    } else {
        format!(" {}.", alone.note)
    };
    if tests.is_empty() {
        return said;
    }
    let seen = crate::basecheck::Seen {
        project: pid,
        project_name: &who.project,
        task: who.task.map_or(0, |(t, _)| t.0),
        step: ledger_suite,
        base,
        cmd,
        log_tail: &tail,
        // The task's run on GitHub, to fetch its logs; else the node the base run was on.
        run: ran_on
            .filter(|r| r.contains("GitHub"))
            .or(base_ran_on.filter(|r| crate::node_exec::node_in(r).is_some())),
        follows: None,
    };
    let fixes =
        crate::basecheck::record_red_in(&who.d, ledger_suite, &seen, tests, &errors, output);
    let named: Vec<String> = fixes
        .iter()
        .filter_map(|(t, f)| f.as_ref().map(|f| format!("{t}: {}", f.text())))
        .collect();
    if named.is_empty() {
        said
    } else {
        format!(" Fix: {}.{said}", named.join("; "))
    }
}

/// The names of the tests a run executed and passed.
pub(super) fn passed_names(results: &Results) -> Vec<String> {
    results
        .cases
        .iter()
        .filter(|c| c.status == mason_testing::Status::Pass)
        .map(|c| c.name.clone())
        .collect()
}

/// Lift ledger entries for tests this run executed and passed. Only a run on the base
/// branch calls this; a run that did not execute a test never lifts it. Returns the names lifted.
pub(super) fn lift_proven(d: &Daemon, suite: &str, results: &Results) -> Vec<String> {
    lift_passed(&d.store, suite, results)
}

/// [`lift_proven`] on a store: the entries of `suite` whose test is among the run's passes.
pub(super) fn lift_passed(
    store: &mason_store::Store,
    suite: &str,
    results: &Results,
) -> Vec<String> {
    let passed = passed_names(results);
    if passed.is_empty() {
        return vec![];
    }
    let lifted = store.ledger_lift(suite, &passed).unwrap_or_default();
    for t in &lifted {
        tracing::info!(suite, test = %t, "known-red entry lifted: the test passed");
    }
    lifted
}

/// The results an excused run hands back with its verdict. Only a `~ledger` re-run keeps them: a
/// run that is red only for tests already excused still executed and passed the rest, and the
/// ledger credits those. Other runs go on without results, as they always did.
pub(super) fn excused_results(suite: &str, results: &Results) -> Option<Results> {
    suite.ends_with("~ledger").then(|| results.clone())
}

/// Run the failing tests again, straight away. Returns what still fails, or
/// `None` if the rerun could not tell (then nothing is called flaky).
/// Split failed-then-passed names into those that never started (`not run: out of time`) and
/// real flakes (#1499).
pub(super) fn split_not_run(tests: Vec<String>) -> (Vec<String>, Vec<String>) {
    tests.into_iter().partition(|t| t.contains("(not run:"))
}

/// How often a suite that is red only for want of the network is run again.
pub(super) const NETWORK_RERUNS: usize = 2;

/// How many times a suite is run again when the run of its failing tests at the base did not
/// finish (#2390). The line of a `SuiteRun::Network` that starts with the mark is that case.
pub(super) const BASE_UNKNOWN_RERUNS: usize = 2;

pub(super) const BASE_UNKNOWN_MARK: &str = "base unknown: ";

/// More persistent failures than this are a cut or broken run, not that many real reds: develop
/// is asked about a sample only (#3284).
pub(super) const BASE_ASK_BOUND: usize = 200;
/// The size of that sample.
pub(super) const BASE_ASK_SAMPLE: usize = 20;
/// The most names a failure reason lists; the rest are counted, the log has them all.
pub(super) const REASON_NAMES: usize = 50;

/// The names to ask develop about: those that ran and failed (an unfinished `(not run: ...)`
/// entry is rerun, never asked), and only a sample when there are more than the bound.
pub(super) fn base_ask(names: Vec<String>) -> Vec<String> {
    let mut ran: Vec<String> = names
        .into_iter()
        .filter(|t| !t.contains("(not run:"))
        .collect();
    if ran.len() > BASE_ASK_BOUND {
        ran.truncate(BASE_ASK_SAMPLE);
    }
    ran
}

/// A failure reason's test names, in backticks: at most [`REASON_NAMES`], then the count of the
/// rest.
pub(super) fn reason_names(names: &[String]) -> String {
    let shown = names.len().min(REASON_NAMES);
    let mut s = format!("`{}`", names[..shown].join("`, `"));
    if names.len() > shown {
        s.push_str(&format!(
            " and {} more (the log has all of them)",
            names.len() - shown
        ));
    }
    s
}

/// The line of a `SuiteRun::Network` (or `Built::Network`) that is "no result (infrastructure)":
/// the command could not be run or collected, which says nothing about the change (#2927).
pub(super) const INFRA_MARK: &str = "infrastructure: ";
/// The panic of a test that found a helper binary missing from the pack (`support::helper_path`).
pub const MISSING_HELPER_MARK: &str = "the helper binaries are built by the suite's build step";

/// True when every failed test failed with [`MISSING_HELPER_MARK`] and no other reason: the
/// prebuilt pack lacked a helper binary, which says nothing about the change (#3327). A failure
/// whose own section of the output does not carry the panic makes this false, so a test that ran
/// and failed for another reason is never excused.
pub fn all_failures_missing_helper(output: &str, failures: &[String]) -> bool {
    if failures.is_empty() {
        return false;
    }
    failures.iter().all(|name| {
        let head = format!("---- {name} stdout ----");
        let Some(at) = output.find(&head) else {
            return false;
        };
        let rest = &output[at + head.len()..];
        let end = rest.find("\n---- ").unwrap_or(rest.len());
        let end = rest[..end].find("\nfailures:").unwrap_or(end);
        rest[..end].contains(MISSING_HELPER_MARK)
    })
}

/// The no-result line of a run that [`all_failures_missing_helper`] excuses: the first missing
/// binary and its folder, as the panic names them. The prebuilt pack is blamed only when the
/// folder shows the tests ran from one (#4873).
pub fn missing_helper_reason(output: &str) -> String {
    let tail = format!(" is missing: {MISSING_HELPER_MARK}");
    let path = output.lines().find_map(|line| {
        let before = &line[..line.find(&tail)?];
        Some(Path::new(&before[before.find('/')?..]))
    });
    let Some((name, dir)) = path.and_then(|p| Some((p.file_name()?, p.parent()?))) else {
        return "a helper binary is missing".to_string();
    };
    let (name, dir) = (name.to_string_lossy(), dir.display().to_string());
    // Where a pack is unpacked (`mason-run.yml`, `node_split`, a nextest archive).
    let packed = ["mason-prebuilt", ".mason/prebuilt", "nextest-archive"]
        .iter()
        .any(|m| dir.contains(m));
    let pack = if packed {
        "the prebuilt pack lacks "
    } else {
        ""
    };
    let is = if packed { "" } else { " is missing" };
    format!("{pack}the helper binary `{name}`{is} in `{dir}`")
}

/// Like [`INFRA_MARK`], for a build that met an environmental failure: `run_build` waits.
pub(super) const ENV_BUILD_MARK: &str = "infrastructure: environment: ";

/// What an error of a hosted run is.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum HostErr {
    /// The daemon is stopping, or the controller detached: the task did not go away, the run
    /// is taken up again by the next daemon.
    Gone,
    /// No runner, or GitHub is down: wait, charged to no task.
    Env(String),
    /// Outside the code and not to be mended by waiting here: no result.
    Infra(String),
}

pub(super) fn host_error(shutting_down: bool, e: &str) -> HostErr {
    // Before the texts below: a memory stop quotes the output's last test, whatever its name.
    if !shutting_down && mason_step_host::memory::is_stop(e) {
        return HostErr::Infra(e.to_string());
    }
    if shutting_down || e.contains("Detached") || e.contains("the daemon is stopping") {
        return HostErr::Gone;
    }
    match crate::remote::environmental(e) {
        Some(w) => HostErr::Env(w.to_string()),
        None => HostErr::Infra(e.to_string()),
    }
}

/// Whether an environmental wait that began at `since` (ms) has lasted `bound` by `now` (ms).
pub(super) fn env_wait_over(since: Option<u64>, now: u64, bound: Duration) -> bool {
    since.is_some_and(|s| now.saturating_sub(s) >= bound.as_millis() as u64)
}

/// The clock of a step's environmental wait (#3847): from the first environmental failure to
/// now, less the time its runs since spent in the runner queue. Only a run tried, or a backoff,
/// counts toward `env_wait`. A result starts it afresh.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct EnvClock {
    since: Option<u64>,
    queued_ms: u64,
}

impl EnvClock {
    /// A wait is on at `now` (ms): the first call starts it.
    pub(super) fn start(&mut self, now: u64) {
        self.since.get_or_insert(now);
    }

    /// `ms` of the wait went to the runner queue. Before the wait starts there is none to take.
    pub(super) fn queued(&mut self, ms: u64) {
        if self.since.is_some() {
            self.queued_ms = self.queued_ms.saturating_add(ms);
        }
    }

    pub(super) fn over(&self, now: u64, bound: Duration) -> bool {
        let from = self.since.map(|s| s.saturating_add(self.queued_ms));
        env_wait_over(from, now, bound)
    }
}

pub(super) fn infra_run(why: &str, feedback: String) -> SuiteRun {
    SuiteRun::Network {
        line: format!("{INFRA_MARK}{why}"),
        feedback,
    }
}

/// The log line that makes a red the network's: the command ran to its own end, failed, no
/// test is reported failing, and the end of its log says the network was not there.
pub(super) fn network_red(
    failures: &[String],
    results: &Results,
    ran: &Ran,
    output: &str,
) -> Option<String> {
    let proves_nothing = failures.is_empty()
        && results.failed_names().is_empty()
        && !ran.timed_out
        && ran.stalled.is_none()
        && (ran.code != 0 || ran.signal != 0);
    proves_nothing
        .then(|| crate::net::log_failure(output))
        .flatten()
}

/// The network's line when a run that failed on its own says (by cargo's, git's or ssh's own
/// error in its output, wherever the run happened or was judged) that the network was not there, whatever tests it names failing.
pub(super) fn network_failed_run(ran: &Ran, output: &str) -> Option<String> {
    (!ran.timed_out && ran.stalled.is_none())
        .then(|| crate::net::tool_failure(output))
        .flatten()
}

/// Note a network red. `true`: it was waited for and the command is to run again.
pub(super) fn network_again(who: &Who, suite: &str, seen: &mut usize, line: &str) -> bool {
    let d = &who.d;
    d.net.note(now_ms(), who.task.map_or(0, |t| t.0 .0));
    if *seen >= NETWORK_RERUNS {
        return false;
    }
    *seen += 1;
    tracing::warn!(%suite, %line, "red for want of the network: running it again");
    if let Some(run) = who.run() {
        let note = format!(
            "{suite}: the network failed ({line}); running it again ({seen} of {NETWORK_RERUNS})"
        );
        d.progress_report(run, |p, now| p.set_message(&note, now));
    }
    std::thread::sleep(d.cfg.network_rerun);
    true
}

pub(super) mod base_red;
pub(super) mod suite_hold;

/// The gates the step names. Returns feedback if one fails.
pub(super) fn gates_failed(
    c: &Ctx,
    who: &Who,
    base: &str,
    results: &[(Suite, Results)],
    notes: &mut Vec<String>,
) -> Option<String> {
    let step = &c.step;
    let test_paths: Vec<String> = c
        .def
        .testing
        .suites
        .iter()
        .flat_map(|s| s.test_paths.clone())
        .collect();
    if step.gates.iter().any(|g| g == "assertion_scan") {
        let diff = git::run(&c.wt, &["diff", &format!("{base}..HEAD")]).unwrap_or_default();
        let found = gates::weakening(&diff, &test_paths);
        let message =
            git::run(&c.wt, &["log", "--format=%B", &format!("{base}..HEAD")]).unwrap_or_default();
        if !found.is_empty() && !gates::explains_weakening(&message) {
            let list: Vec<String> = found
                .iter()
                .map(|w| format!("  {}: {}", w.file, w.what))
                .collect();
            return Some(format!(
                "The change weakens assertions and does not say so:\n{}\nIf this is right, say why in the commit message, naming the assertions (it must mention \"assertion\" and give a reason). Otherwise put them back.",
                list.join("\n")
            ));
        }
        notes.push(if found.is_empty() {
            "assertion scan: nothing weakened".into()
        } else {
            "assertion scan: weakened, and explained in the commit message".into()
        });
    }
    if step.gates.iter().any(|g| g == "acceptance") {
        let criteria: Vec<String> = std::fs::read_to_string(c.task_dir().join("plan.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .map(|v| {
                crate::criteria::of_plan(&v)
                    .into_iter()
                    .map(|c| c.criterion)
                    .collect()
            })
            .unwrap_or_default();
        let mapping = std::fs::read_to_string(c.wt.join(".mason/acceptance.json"))
            .map_err(|_| "there is no .mason/acceptance.json".to_string())
            .and_then(|t| gates::parse_acceptance(&t));
        let all = Results::new(results.iter().flat_map(|(_, r)| r.cases.clone()).collect());
        match mapping {
            Err(e) => {
                return Some(format!(
                    "The acceptance gate needs a table of evidence: {e}. Write `.mason/acceptance.json` as {{\"criterion\": [\"test name\", ...]}} for each acceptance criterion in the plan:\n  {}",
                    criteria.join("\n  ")
                ))
            }
            Ok(m) => {
                let gaps = gates::acceptance_table(&criteria, &m, &all);
                if !gaps.is_empty() {
                    let list: Vec<String> = gaps
                        .iter()
                        .map(|g| match g {
                            gates::Gap::Unmapped(c) => format!("  no test is named for: {c}"),
                            gates::Gap::Missing { criterion, test } => format!("  `{test}` (for: {criterion}) did not run"),
                            gates::Gap::NotPassing { criterion, test } => format!("  `{test}` (for: {criterion}) did not pass"),
                        })
                        .collect();
                    return Some(format!("Acceptance criteria without evidence:\n{}", list.join("\n")));
                }
                notes.push("acceptance: every criterion has a passing test".into());
            }
        }
    }
    if step.gates.iter().any(|g| g == "negative_control") {
        for (suite, head) in results {
            let Ok(dev) = lease_dev(who, &c.def, suite) else {
                notes.push(format!(
                    "negative control: not run for `{}`, no free device",
                    suite.name
                ));
                continue;
            };
            let Some((_, base_names)) = baseline(
                who,
                &c.project.path,
                &c.def,
                suite,
                base,
                &c.d.repo_lock(c.project_id),
                dev.as_ref(),
            ) else {
                continue;
            };
            let new = gates::new_tests(head, &base_names);
            if new.is_empty() {
                continue;
            }
            let at_base = run_new_tests_at_base(c, who, suite, base, dev.as_ref());
            let bad = match at_base {
                Some(r) => gates::negative_control(&new, &r),
                None => new.clone(),
            };
            if !bad.is_empty() {
                return Some(format!(
                    "Negative control: these new tests do not fail against the old code, so they prove nothing about the change: {}",
                    bad.join(", ")
                ));
            }
            notes.push(format!(
                "negative control: {} new test(s) in `{}` fail without the change",
                new.len(),
                suite.name
            ));
        }
    }
    None
}

/// How one suite stands for a debt whose task landed as `landed`: the proof line when the suite
/// is green at a base holding that commit, either whole or with known-red tests skipped
/// (named in the line), and none when the task itself touched a skipped test.
pub(super) fn suite_proof(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let short = |b: &str| b[..b.len().min(10)].to_string();
    let greens = d
        .store
        .suite_green_bases(&row.project, suite)
        .unwrap_or_default();
    if let Some(i) = crate::anc::first_descendant(
        &p.path,
        landed,
        greens.iter().map(|(base, _)| base.as_str()),
    ) {
        let base = &greens[i].0;
        return Some(format!(
            "{suite} green on {} at {} since",
            p.base,
            short(base)
        ));
    }
    let skips = d
        .store
        .suite_skip_green_bases(&row.project, suite)
        .unwrap_or_default();
    let mut probe = crate::anc::AncProbe::new(&p.path, landed);
    for (base, skipped) in skips {
        if !probe.is_ancestor_of(&base) {
            continue;
        }
        if task_touched(p, landed, tip, &skipped).is_some() {
            continue;
        }
        return Some(format!(
            "{suite} green on {} at {} since, with known-red tests skipped: {}",
            p.base,
            short(&base),
            skipped.join(", ")
        ));
    }
    None
}

/// The tests a suite's note of a batch run says it set aside as known red.
pub(super) fn note_excused(note: &str) -> Vec<String> {
    let mut out = vec![];
    for marker in ["skipped, known red: ", "excused, quarantined: "] {
        if let Some((_, rest)) = note.split_once(marker) {
            out.extend(
                rest.split(", ")
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty()),
            );
        }
    }
    out
}

/// Whether a kept landing-batch run (`filter`, `detail` as `landing.rs` writes them) ran
/// `suite` whole: the full round (not a split or a delta), the suite in its list, not the fast
/// tier, not narrowed (or narrowed off for this suite, as its note says), and no note says the
/// owner or a force stopped it. The tests it set aside as known red are returned, for the
/// caller to check against the task's own changes. `None`: it did not run it whole.
pub(super) fn batch_ran_whole(filter: &str, detail: &str, suite: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = filter.split('|').collect();
    if parts.first() != Some(&"full") || !parts.get(1)?.split(',').any(|s| s == suite) {
        return None;
    }
    if parts.contains(&"fast=true") {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(detail).ok()?;
    let strs = |x: &serde_json::Value| -> Vec<String> {
        x.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(String::from))
            .collect()
    };
    if strs(&v["timed_out"]).iter().any(|s| s == suite) {
        return None;
    }
    let prefix = format!("{suite}: ");
    let notes: Vec<String> = strs(&v["notes"])
        .into_iter()
        .filter(|n| n.starts_with(&prefix))
        .collect();
    // Tests a test group left out were not run.
    if notes.iter().any(|n| {
        n.contains("by the owner")
            || n.contains("stopped")
            || n.contains("not selected")
            || n.contains("picked tests left out (")
            || n.contains(super::MEMBER_PASSED)
            || n.contains(super::ROUND_PASSED)
    }) {
        return None;
    }
    if parts.contains(&"narrow=narrow")
        && !notes
            .iter()
            .any(|n| n.starts_with(&format!("{suite}: the batch runs it whole because")))
    {
        return None;
    }
    Some(notes.iter().flat_map(|n| note_excused(n)).collect())
}

/// The id of the landing batch that landed task `task` of `project`, if one is recorded.
pub(super) fn landing_batch_of(d: &Arc<Daemon>, project: &str, task: u64) -> Option<u64> {
    let has = |list: &str| {
        list.split(',')
            .any(|t| t.trim().trim_start_matches('#').parse::<u64>().ok() == Some(task))
    };
    d.store
        .batches(Some(project), 100_000)
        .ok()?
        .into_iter()
        .find(|b| b.phase == "landed" && has(&b.tasks) && has(&b.landed))
        .map(|b| b.id)
}

/// Settle rule 1 (#2359): the landing batch the debt's task was verified in ran `suite` whole,
/// over the task's own head, and it was green (a known-red excuse counts unless the task itself
/// touched an excused test). A green recorded over the task's head is a green of the very tree
/// the debt's skip left unproved, so it cannot hide a red the task caused. Not settled when the
/// batch was stopped, narrowed or split for that suite, or the head differs from the commit that
/// landed (`landed`).
pub(super) fn batch_whole_proof(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let runs = d.store.green_batch_runs_with(&row.project, row.task).ok()?;
    for (tasks, filter, detail, _) in runs {
        let head_ok = tasks.split(',').any(|e| {
            e.split_once('@')
                .is_some_and(|(i, h)| i.parse::<u64>().ok() == Some(row.task) && h == landed)
        });
        if !head_ok {
            continue;
        }
        let Some(excused) = batch_ran_whole(&filter, &detail, suite) else {
            continue;
        };
        if !excused.is_empty() && task_touched(p, landed, tip, &excused).is_some() {
            continue;
        }
        let who = match landing_batch_of(d, &row.project, row.task) {
            Some(b) => format!("landing batch b{b} ran it whole"),
            None => "a landing batch ran it whole".to_string(),
        };
        return Some(format!(
            "{who}: {suite} green over the task's head {}{}",
            &landed[..landed.len().min(10)],
            if excused.is_empty() {
                String::new()
            } else {
                format!(", with known-red tests set aside: {}", excused.join(", "))
            }
        ));
    }
    None
}

/// Settle rule 2 (#2359): the suite's red record (a run at a base holding the task's commit)
/// names tests that are all either known red (the quarantine ledger) or tests the task has no
/// part in, and the task did not touch any of them. A test outside the task is one whose name
/// is not in the task's diff, whose module is in none of the task's changed files, and that
/// has failed on the same names in two debt runs in a row (`red_streak`); a red that names no
/// test never settles. Known red tests need no repeat. Heuristic by name and path (there is
/// no coverage map of the task here): it is why a red that the task did cause through code
/// it changed in a module of another name, and that fails only once, stays open.
pub(super) fn red_excuse(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let (base, tests, _) = d.store.suite_red(&row.project, suite).ok()??;
    if tests.is_empty() || !is_anc(&p.path, landed, &base) {
        return None;
    }
    let known = crate::knownred::known_at(&d.store, suite, &base);
    let (new, excused) = crate::knownred::split(&tests, &known);
    if task_touched(p, landed, tip, &tests).is_some() {
        return None;
    }
    let mut outside: Vec<String> = vec![];
    if !new.is_empty() {
        let sorted = mason_store::red_run_names(&tests);
        if row.red_streak < 2 || row.red_tests != sorted.join("\n") {
            return None;
        }
        let files = task_files(p, landed, tip)?;
        for t in &new {
            if touches_modules(&files, &red_modules(std::slice::from_ref(t))) {
                return None;
            }
            outside.push(t.clone());
        }
    }
    let mut parts = vec![];
    if !excused.is_empty() {
        parts.push(format!(
            "known red: {}",
            excused
                .iter()
                .map(|k| k.test.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !outside.is_empty() {
        parts.push(format!(
            "outside the task's files, same red in {} runs: {}",
            row.red_streak,
            outside.join(", ")
        ));
    }
    Some(format!(
        "red only on base reds / tests outside the task ({suite} at {}): {}",
        &base[..base.len().min(10)],
        parts.join("; ")
    ))
}

/// Starts the line of a red's feedback that says a test executable did not finish (#3979).
pub(super) const UNFINISHED_MARK: &str = "Not a pass, part of the run never finished: ";

/// Whether a red suite's feedback says part of its run never finished.
pub(super) fn part_unfinished(feedback: &str) -> bool {
    feedback.lines().any(|l| l.starts_with(UNFINISHED_MARK))
}

/// That line, with the tests known never to have reported.
pub(super) fn unfinished_note(unexplained: &[String], tests: &[String]) -> String {
    let named = if tests.is_empty() {
        String::new()
    } else {
        format!(". Not finished: {}", tests.join(", "))
    };
    format!("{UNFINISHED_MARK}{}{named}.", unexplained.join("; "))
}

/// The requested `tests` a rerun gave no result for: not listed at all, or starved (#3979). A
/// suite with no way to ask for names (the whole suite runs again) asks for none. A run that
/// ended `clean` and named none of them reports no names for what passed (a summary line only),
/// so its silence says nothing; one that named some of them, or did not end clean, owes them all.
pub(super) fn unanswered(
    suite: &Suite,
    tests: &[String],
    results: &Results,
    clean: bool,
) -> Vec<String> {
    let by_id = is_exit_runner(suite) && exit_rerun_command(suite, tests).is_some();
    if suite.rerun.is_none() && !by_id {
        return vec![];
    }
    let key = |n: &str| reported_name(suite, n);
    let answered: std::collections::BTreeSet<String> = results
        .cases
        .iter()
        .filter(|c| !results.starved.iter().any(|s| s.name == c.name))
        .map(|c| key(&c.name))
        .collect();
    let asked: Vec<&String> = tests.iter().filter(|t| !is_synthetic_case(t)).collect();
    if clean && results.starved.is_empty() && !asked.iter().any(|t| answered.contains(&key(t))) {
        return vec![];
    }
    asked
        .into_iter()
        .filter(|t| !answered.contains(&key(t)))
        .cloned()
        .collect()
}

/// The `why` of a run that was stopped at its time limit (s702).
pub const RAN_OUT_OF_TIME: &str = "it ran out of time";

/// Starts the line of a timed-out run's feedback that names the tests still running at the kill.
pub(super) const STILL_RUNNING: &str = "Still running at the kill: ";

/// The tests libtest reported as "has been running for over N seconds" that never printed a
/// result: what a run killed at its limit was still doing (s702).
pub fn still_running(output: &str) -> Vec<String> {
    let mut slow: Vec<String> = vec![];
    let mut done: std::collections::BTreeSet<&str> = Default::default();
    for l in output.lines() {
        let Some(rest) = l.trim().strip_prefix("test ") else {
            continue;
        };
        if let Some((name, _)) = rest.split_once(" has been running for over ") {
            if !slow.iter().any(|n| n == name) {
                slow.push(name.to_string());
            }
        } else if let Some((name, _)) = rest.split_once(" ... ") {
            done.insert(name);
        }
    }
    slow.retain(|n| !done.contains(n.as_str()));
    slow
}

/// Whether every failing name of a run cut at its limit was still running at the kill (true
/// when none failed): none of them gave a result, so the cut is no red round. A test that
/// failed before the cut has a result line and is not listed as running.
pub fn only_running_at_kill(failing: &[String], output: &str) -> bool {
    let still = still_running(output);
    failing.iter().all(|f| still.contains(f))
}

/// Whether a run cut at its time limit is not this task's red: the kill output names at least one
/// still-running test, and every still-running and every failing name is excused. A timeout that
/// names nothing stays red, because an unnamed hang could hide a real failure.
pub fn timeout_excused(output: &str, failing: &[String], excused: &[String]) -> bool {
    let still = still_running(output);
    !still.is_empty() && still.iter().chain(failing).all(|n| excused.contains(n))
}

/// How many more times a landing round runs a suite whose only red entries did not run.
pub(super) const MAX_CONTINUE_PASSES: usize = 6;

/// Split a red suite's failing names into those that ran and those that never started
/// (`s12 (not run: out of time; ...)`), by the one parser ([`crate::exhausted::ran`]).
pub(super) fn split_unrun_names(failing: &[String]) -> (Vec<String>, Vec<String>) {
    failing
        .iter()
        .cloned()
        .partition(|n| crate::exhausted::ran(n))
}

/// How many entries a red suite lists, when every one of them never started (`not run: ...`);
/// 0 when there is none, or when any entry did run and fail (a real red).
pub(super) fn unrun_only(failing: &[String]) -> usize {
    let (_, not_run) = split_unrun_names(failing);
    if not_run.len() == failing.len() {
        not_run.len()
    } else {
        0
    }
}

/// The reason of a step ended by scripts that never ran, even after the continue passes.
pub(super) fn unrun_reason(suite: &str, failing: &[String]) -> String {
    format!(
        "suite `{suite}` did not finish: {} script(s) never started ({}); no result, not a red round",
        failing.len(),
        failing.join(", ")
    )
}

/// Where the whole log of a suite's cut-off run is kept for the rerun (decision 2463).
pub fn cut_log_path(log_dir: &Path, id_prefix: &str, suite: &str) -> PathBuf {
    log_dir.join(format!("{id_prefix}-cut-{suite}.log"))
}

/// Whether a red suite's feedback is a timeout's: its run was stopped at its time limit.
pub(super) fn ran_out_of_time(feedback: &str) -> bool {
    feedback
        .lines()
        .any(|l| l.starts_with('`') && l.contains(&format!("({RAN_OUT_OF_TIME})")))
}

/// The names a timed-out run's feedback lists as still running, when the feedback is a timeout's
/// (`None` otherwise).
pub(super) fn timeout_names(feedback: &str) -> Option<Vec<String>> {
    ran_out_of_time(feedback).then(|| {
        feedback
            .lines()
            .find_map(|l| l.strip_prefix(STILL_RUNNING))
            .map(|r| {
                r.trim_end_matches('.')
                    .split(", ")
                    .filter(|n| !n.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    })
}

pub(super) fn network_reason(suite: &str, line: &str) -> String {
    if let Some(rest) = line.strip_prefix(INFRA_MARK) {
        return format!("suite `{suite}`: no result (infrastructure): {rest}");
    }
    if let Some(rest) = line.strip_prefix(BASE_UNKNOWN_MARK) {
        return format!(
            "suite `{suite}` is red and develop's answer for it is unknown, in {} runs: {rest}",
            BASE_UNKNOWN_RERUNS + 1,
        );
    }
    format!(
        "suite `{suite}` {} in {} runs and no test failed: {line}",
        crate::net::SUITE_REASON,
        NETWORK_RERUNS + 1
    )
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn a_base_run_is_placed_by_its_suite_so_a_windows_suite_is_not_read_on_ubuntu() {
        // Batch #1619 (2026-12-15): the base run of `windows-check` was given no place, went to the
        // default Ubuntu runner, read green, and the batch was blamed for develop's Windows break.
        let mut suite = Suite::new("windows-check", "x", mason_testing::ParserKind::Regex);
        suite.runs_on = Some("windows-2022".into());
        for task in [None, Some(TaskId(7))] {
            let (t, s) = place_of_run(task, &suite).expect("a base run always has a place");
            assert_eq!(t, task);
            assert_eq!(s.runs_on.as_deref(), Some("windows-2022"));
        }
    }

    #[test]
    fn the_tests_still_running_at_the_kill_are_the_slow_ones_with_no_result() {
        let out = "test a ... ok\ntest b has been running for over 60 seconds\ntest c has been running for over 60 seconds\ntest b has been running for over 120 seconds\ntest c ... ok <61.2s>\n";
        assert_eq!(still_running(out), vec!["b".to_string()]);
        assert!(still_running("1..1\nok 1 - x\n").is_empty());
    }

    #[test]
    fn a_timeout_is_excused_only_when_it_names_tests_and_all_are_excused() {
        let out = "test a::b has been running for over 60 seconds\ntest c has been running for over 60 seconds\n";
        let ex = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(timeout_excused(out, &ex(&["a::b"]), &ex(&["a::b", "c"])));
        assert!(!timeout_excused(out, &[], &ex(&["a::b"])));
        assert!(!timeout_excused(out, &ex(&["d"]), &ex(&["a::b", "c"])));
        assert!(!timeout_excused("nothing named\n", &[], &ex(&["a::b"])));
    }

    #[test]
    fn a_timeout_feedback_gives_its_names_and_another_red_gives_none() {
        let f = format!(
            "`s` is red ({RAN_OUT_OF_TIME}).\n{STILL_RUNNING}a::b, c.\nLast output of `s`:\n"
        );
        assert_eq!(
            timeout_names(&f),
            Some(vec!["a::b".to_string(), "c".to_string()])
        );
        let none = format!("`s` is red ({RAN_OUT_OF_TIME}).\nLast output of `s`:\n");
        assert_eq!(timeout_names(&none), Some(vec![]));
        assert_eq!(timeout_names("`s` is red (3 tests failed).\n"), None);
    }
}

#[cfg(test)]
mod not_run_tests {
    use super::split_not_run;

    #[test]
    fn not_run_scripts_are_not_flakes() {
        let (nr, flaky) = split_not_run(vec![
            "s3 (not run: out of time; run the check again to continue)".into(),
            "s4".into(),
        ]);
        assert_eq!(nr.len(), 1);
        assert!(nr[0].starts_with("s3"));
        assert_eq!(flaky, vec!["s4".to_string()]);
    }
}

#[cfg(test)]
mod not_run_split_tests {
    use super::split_unrun_names;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_not_run_lines_are_unfinished() {
        let (ran, not_run) = split_unrun_names(&v(&[
            "s5 (not run: out of time; run the check again to continue)",
            "s6 (not run: out of time; run the check again to continue)",
        ]));
        assert!(ran.is_empty());
        assert_eq!(not_run.len(), 2);
    }

    #[test]
    fn a_real_failure_stays_red_alone() {
        let (ran, not_run) = split_unrun_names(&v(&[
            "s02",
            "s5 (not run: out of time; run the check again to continue)",
        ]));
        assert_eq!(ran, v(&["s02"]));
        assert_eq!(not_run.len(), 1);
    }
}

#[cfg(test)]
mod executed_proof_tests {
    use super::*;
    use mason_testing::Case;

    fn outcomes(o: SuiteOutcome) -> Vec<(String, SuiteOutcome)> {
        vec![(CARGO_SUITE.to_string(), o)]
    }

    #[test]
    fn only_a_whole_proven_cargo_run_answers_for_the_exit_scripts_cargo_lines() {
        assert!(cargo_suite_ran(&outcomes(SuiteOutcome::Proven), true));
        // A narrowed run executed a pick and the smoke set, not every test.
        assert!(!cargo_suite_ran(&outcomes(SuiteOutcome::Proven), false));
        for o in [
            SuiteOutcome::Reused,
            SuiteOutcome::Flaky,
            SuiteOutcome::Excused,
            SuiteOutcome::NotSelected,
            SuiteOutcome::Vacuous,
        ] {
            assert!(!cargo_suite_ran(&outcomes(o), true));
        }
        assert!(!cargo_suite_ran(&[], true));
    }

    #[test]
    fn a_run_is_none_only_when_nothing_ran_and_the_runner_said_so() {
        let empty = Results::new(vec![]);
        assert!(ran_none(&empty, "NONE\n"));
        assert!(!ran_none(&empty, ""), "a silent run stays vacuous");
        let ran = Results::new(vec![Case::pass("s1")]);
        assert!(!ran_none(&ran, "PASS s1\nNONE\n"));
        let credited = Results::new(vec![Case::pass("s1 (cached)").credited()]);
        assert!(!ran_none(&credited, "NONE\n"));
    }

    #[test]
    fn a_none_run_with_zero_counts_is_none_whatever_its_exit_status() {
        // A kill after the runner printed NONE and its zero summary (#2789): nothing was
        // selected, so there is nothing to fail.
        let r = Results::new(vec![]);
        let out = "NONE\nexit-scripts: 0 passed, 0 failed, 0 not run (time budget 5400 s)\n";
        assert!(ran_none(&r, out));
    }

    #[test]
    fn credited_passes_alone_are_reused_not_proof() {
        let cached = Results::new(vec![
            Case::pass("s1 (cached)").credited(),
            Case::pass("s2 (from cargo-workspace)").credited(),
        ]);
        assert!(only_credited(&cached));
        assert!(credit_sources(&cached).contains("cache"));
        assert!(credit_sources(&cached).contains("cargo-workspace"));
        let mixed = Results::new(vec![Case::pass("s1"), Case::pass("s2 (cached)").credited()]);
        assert!(!only_credited(&mixed));
        assert!(!only_credited(&Results::new(vec![])));
    }

    #[test]
    fn a_pick_whose_selected_tests_never_ran_is_vacuous_though_smoke_passed() {
        let selected = vec!["suites::tests::renamed".to_string()];
        let smoke_only = Results::new(vec![Case::pass("smoke::a"), Case::pass("smoke::b")]);
        assert!(!selected_executed(&smoke_only, &selected));
        // An ignored match did not execute either.
        let ignored = Results::new(vec![
            Case::pass("smoke::a"),
            Case::skip("suites::tests::renamed_one"),
        ]);
        assert!(!selected_executed(&ignored, &selected));
        let ran = Results::new(vec![
            Case::pass("smoke::a"),
            Case::pass("suites::tests::renamed_one"),
        ]);
        assert!(selected_executed(&ran, &selected));
        // No names known (a whole target was picked): nothing to check.
        assert!(selected_executed(&smoke_only, &[]));
        // Through the judge: the run is Vacuous, which sends it to the whole-once path.
        let mut s = Suite::new("cargo-workspace", "x", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^PASS (.+)$".into());
        s.narrowed = true;
        s.selected_tests = selected;
        let ran = Ran {
            code: 0,
            signal: 0,
            output: "PASS smoke::a\nPASS smoke::b\n".into(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: true,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        };
        let j = judge_ran_with(&s, &ran, Path::new("."), None);
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
    }

    #[test]
    fn a_rerun_that_left_most_tests_credited_still_meets_min_tests() {
        // The real output of shard 8 of the outside-push rerun at 8e918c9438: three tests ran,
        // 1024 were credited, and `cargo-workspace` needs 100.
        let mut s = Suite::new("cargo-workspace", "x", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$".into());
        s.min_tests = 100;
        let ran = |output: &str| Ran {
            code: 0,
            signal: 0,
            output: output.into(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "github".into(),
        };
        let tests = "test flow_admission::a ... ok <3.156s>\n\
                     test testing::b ... ok <6.217s>\n\
                     test landing_progress::c ... ok <8.563s>\n\
                     test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 2554 filtered out; finished in 8.56s\n";
        let credited = format!(
            "{tests}test-shard: 1024 credited test(s) not run\n\
             test-shard: shard 8 of 8: 1 executables, 4 listed tests, 0 unmatched names, 0 failed\n"
        );
        let j = judge_ran_with(&s, &ran(&credited), Path::new("."), None);
        assert_eq!(j.verdict, Verdict::Green, "{:?}", j.verdict);
        // Without the credits it is a run that proved too little.
        let j = judge_ran_with(&s, &ran(tests), Path::new("."), None);
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
        // Credits alone are no proof: nothing ran.
        let j = judge_ran_with(
            &s,
            &ran("test-shard: 1024 credited test(s) not run\n"),
            Path::new("."),
            None,
        );
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
    }

    #[test]
    fn a_run_whose_only_failures_are_starved_for_a_world_is_not_red() {
        let mut s = Suite::new("cargo-workspace", "x", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        let ran = |output: &str| Ran {
            code: 101,
            signal: 0,
            output: output.into(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        };
        let starved = "test a::ok ... ok\ntest a::d ... FAILED\n\
                       mason-world-timeout 120000 a::d held by: ? (? s)\n";
        let j = judge_ran_with(&s, &ran(starved), Path::new("."), None);
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
        assert_eq!(j.results.failed_names(), Vec::<String>::new());
        assert!(j.results.starved_note().unwrap().contains("starved"));
        // The holder that hung is the red, and it names itself and not the starved test.
        let hung = format!("{starved}mason-world-hung 600000 a::b killed after 600 s\n");
        let j = judge_ran_with(&s, &ran(&hung), Path::new("."), None);
        match j.verdict {
            Verdict::Red { failures, .. } => assert_eq!(failures, ["world_slot_hung::a::b"]),
            v => panic!("{v:?}"),
        }
        // A real failure stays red.
        let real = format!("{starved}test a::e ... FAILED\n");
        let j = judge_ran_with(&s, &ran(&real), Path::new("."), None);
        match j.verdict {
            Verdict::Red { failures, .. } => assert_eq!(failures, ["a::e"]),
            v => panic!("{v:?}"),
        }
    }
}

#[cfg(test)]
mod compiler_errors_block_tests {
    use super::*;

    #[test]
    fn a_swiftpm_compile_failure_shows_its_error_before_the_tail() {
        let mut log = String::from("[1/9] Compiling StarCore\nSources/StarCore/A.swift:12:9: error: expression is 'async' but is not marked with 'await'\n  foo()\n");
        for i in 0..300 {
            log.push_str(&format!("[{i}] Compiling file{i}\n"));
        }
        log.push_str("error: fatalError\n");
        let tail = crate::jobs::tail(&log, 40);
        assert!(!tail.contains("not marked with 'await'"));
        let block = compiler_errors_block(&log, None);
        assert_eq!(block.matches("not marked with 'await'").count(), 1);
        assert!(block.starts_with("Compiler errors:\n"));
        assert!(!block.contains("full log"));
        let cut = compiler_errors_block(&log, Some(Path::new("/logs/x.log")));
        assert!(cut.contains("`/logs/x.log`"));
        assert_eq!(compiler_errors_block("ok\n", None), "");
    }
}

#[cfg(test)]
mod crash_base_tests {
    use super::*;

    #[test]
    fn a_base_check_of_named_failures_runs_every_crash_boundary() {
        let cmd = base_check_command(
            "cargo test -- --exact {tests}",
            &["a::b".to_string(), "c::d".to_string()],
        );
        assert!(cmd.contains("MASON_CRASH_ALL=1"), "{cmd}");
        assert!(
            cmd.ends_with("cargo test -- --exact 'a::b' 'c::d'"),
            "{cmd}"
        );
    }

    #[test]
    fn a_skipped_crash_boundary_at_the_base_is_unknown_not_green() {
        let out = "running 1 test\ncrash boundary host-queue@batch_after_promote is not in this run's sample (MASON_CRASH_ALL=1 visits all)\ntest ok ... ok\n";
        assert!(skipped_crash_boundary(out));
        assert!(!skipped_crash_boundary("test x ... ok\n"));
        // run_on_base gives no result for such a run; twice in a row is Unknown.
        let answers: Vec<Option<AtBase>> = (0..2).map(|_| base_answer(None)).collect();
        assert!(answers.iter().all(Option::is_none));
        // A real result still answers.
        assert!(matches!(
            base_answer(Some((vec![], vec![], 1, true, None, String::new()))),
            Some(AtBase::Failing(f, None, _)) if f.is_empty()
        ));
    }
}

#[cfg(test)]
mod cut_run_tests {
    use super::*;

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("t::n{i}")).collect()
    }

    #[test]
    fn a_cut_run_asks_develop_about_the_failures_before_the_cut_only() {
        let mut v = names(3);
        v.push("t::late (not run: out of time)".into());
        assert_eq!(base_ask(v), names(3));
    }

    #[test]
    fn more_failures_than_the_bound_asks_develop_about_a_sample() {
        assert_eq!(base_ask(names(BASE_ASK_BOUND)).len(), BASE_ASK_BOUND);
        assert_eq!(base_ask(names(BASE_ASK_BOUND + 1)), names(BASE_ASK_SAMPLE));
    }

    #[test]
    fn a_failure_reason_lists_at_most_fifty_names_and_the_count() {
        let r = reason_names(&names(11_000));
        assert!(r.contains("t::n49") && !r.contains("`t::n50`"));
        assert!(r.contains("10950 more"));
        assert_eq!(reason_names(&names(2)), "`t::n0`, `t::n1`");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_testing::Case;

    fn case(name: &str, ok: bool) -> Case {
        if ok {
            Case::pass(name)
        } else {
            Case::fail(name, "boom")
        }
    }

    fn seed(s: &mason_store::Store, suite: &str, test: &str) {
        s.ledger_seen_red(suite, test, "base", "abc", 1_000)
            .unwrap();
    }

    #[test]
    fn an_excused_red_ledger_run_lifts_the_tests_it_passed() {
        let d = tempfile::tempdir().unwrap();
        let s = mason_store::Store::open(d.path().join("s.db")).unwrap();
        for t in ["a::one", "a::two", "b::excused"] {
            seed(&s, "cargo-workspace", t);
        }
        let res = Results::new(vec![
            case("a::one", true),
            case("a::two", true),
            case("b::excused", false),
        ]);
        // A ledger re-run keeps its results even though its verdict is "excused".
        let kept = excused_results("cargo-workspace~ledger", &res).expect("kept for a ledger run");
        let lifted = lift_passed(&s, "cargo-workspace", &kept);
        assert_eq!(lifted, vec!["a::one".to_string(), "a::two".to_string()]);
        let left: Vec<String> = s.ledger().unwrap().into_iter().map(|r| r.test).collect();
        assert_eq!(left, vec!["b::excused".to_string()]);
        // Any other excused run credits nothing.
        assert!(excused_results("cargo-workspace", &res).is_none());
    }

    #[test]
    fn a_sharded_github_ledger_run_lifts_by_the_ledgers_test_names() {
        // Two shards' libtest output joined as the GitHub run 50557803664 returned it: a binary
        // header, then `test <name> ... ok <time>`; names are `module::test` for the `it` binary
        // and `path::tests::test` for a lib, exactly as the ledger stores them.
        let out = "     Running tests/it/main.rs (/home/runner/work/_temp/mason-prebuilt/debug/deps/it-1)\n\
running 3 tests\n\
test debt_repay_narrow::an_out_of_time_exit_scripts_result_leaves_the_debt_open ... ok <5.698s>\n\
test debt_repay_narrow::a_repay_after_a_restart_continues ... FAILED <1.0s>\n\
test module_list::every_file_is_a_module ... FAILED <0.1s>\n\
\n\
     Running unittests src/lib.rs (/home/runner/work/_temp/mason-prebuilt/debug/deps/mason_daemon-2)\n\
running 1 test\n\
test remote::tests::an_outage_is_environmental ... ok <0.000s>\n";
        // The suite's own pass and fail patterns (.mason/mason.toml), run over the merged output.
        let mut suite = mason_testing::Suite::new(
            "cargo-workspace~ledger",
            "x",
            mason_testing::ParserKind::Regex,
        );
        suite.pass_regex = Some(r"^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$".into());
        suite.fail_regex = Some(r"^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$".into());
        let res = mason_testing::parse::parse(suite.parser, out, &suite).expect("parses");
        let d = tempfile::tempdir().unwrap();
        let s = mason_store::Store::open(d.path().join("s.db")).unwrap();
        for t in [
            "debt_repay_narrow::an_out_of_time_exit_scripts_result_leaves_the_debt_open",
            "remote::tests::an_outage_is_environmental",
            "debt_repay_narrow::a_repay_after_a_restart_continues",
        ] {
            seed(&s, "cargo-workspace", t);
        }
        let mut lifted = lift_passed(&s, "cargo-workspace", &res);
        lifted.sort();
        assert_eq!(
            lifted,
            vec![
                "debt_repay_narrow::an_out_of_time_exit_scripts_result_leaves_the_debt_open"
                    .to_string(),
                "remote::tests::an_outage_is_environmental".to_string()
            ]
        );
        let left: Vec<String> = s.ledger().unwrap().into_iter().map(|r| r.test).collect();
        assert_eq!(
            left,
            vec!["debt_repay_narrow::a_repay_after_a_restart_continues".to_string()]
        );
    }
}
