// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of the full test (s782, decision 0775): when the whole test is worth running, when
//! a project is quiet enough to run it, and what the status says about it. No I/O and no clock:
//! the record, the repository's answers and the time all come in as values.
//!
//! A full test is run at a time of day (`at`) and when the project has been quiet for a while
//! (`when_quiet`). Both ask the same question, [`decide`]: is the base branch's tip already
//! fully tested? The record is the `full_tests` table; a row is a start, a finish and a verdict.

use crate::task::State;

pub const GREEN: &str = "green";
pub const RED: &str = "red";
pub const CUT_OFF: &str = "cut off";

/// The ways a full test starts.
pub const NIGHTLY: &str = "nightly";
pub const QUIET: &str = "quiet";
pub const MANUAL: &str = "manual";
/// The one full test of a project that follows the end of a testing pause (#2813).
pub const TESTING_PAUSE: &str = "testing-pause";
/// A landing batch asked, as only a newer full test would let it narrow (s1471).
pub const BATCH: &str = "batch";

/// One row of the record, as the decision needs it. Newest first when passed in a slice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tested {
    pub commit: String,
    pub trigger: String,
    pub started_ms: u64,
    /// 0 while it runs.
    pub finished_ms: u64,
    /// `green`, `red`, `cut off`, or empty while it runs.
    pub verdict: String,
    /// The red jobs of a red run. Empty when none were recorded, which reads as "unknown".
    pub red: Vec<RedJob>,
}

/// One job a red full test found red (s1323).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedJob {
    /// The workflow and job as the CI host names them, and the group a ticket may go by.
    pub workflow: String,
    pub job: String,
    pub group: String,
    /// What failed, from the job's log ([`red_signatures`]).
    pub signatures: Vec<String>,
    /// The open tickets or quarantine entries that stand behind it; `None`: nothing does.
    /// Looked up when a batch asks, never recorded.
    pub ticket: Option<String>,
}

impl RedJob {
    /// `workflow/job`.
    pub fn key(&self) -> String {
        crate::ci_watch::key(&self.workflow, &self.job)
    }
}

impl Tested {
    pub fn running(&self) -> bool {
        self.finished_ms == 0
    }
    /// A finished test that said something about its commit. A cut-off one did not.
    pub fn counts(&self) -> bool {
        !self.running() && (self.verdict == GREEN || self.verdict == RED)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub start: bool,
    pub reason: String,
}

pub fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

/// Start a full test of `tip` or skip, saying why. `runs` is the record, newest first.
/// `changed(sha)` lists the files that differ from `sha` to the tip (`None` when the commit is
/// not in the repository); `selects(files)` says whether any suite is selected by them (false
/// for README.md and docs); `when(ms)` writes a time for the reason.
pub fn decide(
    tip: &str,
    runs: &[Tested],
    changed: &dyn Fn(&str) -> Option<Vec<String>>,
    selects: &dyn Fn(&[String]) -> bool,
    when: &dyn Fn(u64) -> String,
) -> Decision {
    let out = |start, reason: String| Decision { start, reason };
    if let Some(r) = runs.iter().find(|r| r.running()) {
        return out(
            false,
            format!("a full test of {} is running", short(&r.commit)),
        );
    }
    let Some(last) = runs.iter().find(|r| r.counts()) else {
        return out(true, "no full test is on record".into());
    };
    if last.commit == tip {
        return out(
            false,
            format!(
                "the tip {} was fully tested at {} ({})",
                short(tip),
                when(last.finished_ms),
                last.verdict
            ),
        );
    }
    match changed(&last.commit) {
        None => out(
            true,
            format!(
                "the last fully tested commit {} is not in the repository; cannot tell what changed",
                short(&last.commit)
            ),
        ),
        // An empty diff is an identical tree (a merge commit that changes no file): nothing
        // differs, so nothing new is tested. `selects` alone reads an empty list as "select".
        Some(files) if files.is_empty() => out(
            false,
            format!(
                "the tip {} has the same tree as the fully tested {} ({} at {}); no file differs",
                short(tip),
                short(&last.commit),
                last.verdict,
                when(last.finished_ms)
            ),
        ),
        Some(files) if !selects(&files) => out(
            false,
            format!(
                "the tip {} differs from the fully tested {} ({} at {}) only in paths that select no suite ({} file(s))",
                short(tip),
                short(&last.commit),
                last.verdict,
                when(last.finished_ms),
                files.len()
            ),
        ),
        Some(files) => out(
            true,
            format!(
                "{} file(s) changed since the last full test {} ({} at {})",
                files.len(),
                short(&last.commit),
                last.verdict,
                when(last.finished_ms)
            ),
        ),
    }
}

// ---- the red tests of a red run (s1323) -------------------------------------------------------

const RERUN_HINT: &str = "to rerun pass `";

/// What failed in a job's log: [`crate::ci_watch::signatures`], plus the cargo rerun hint
/// as current cargo quotes it (in backticks). Sorted, each once.
pub fn red_signatures(log: &str) -> Vec<String> {
    let mut v = crate::ci_watch::signatures(log);
    for l in log.lines() {
        if let Some(i) = l.find(RERUN_HINT) {
            let rest = &l[i + RERUN_HINT.len()..];
            if let Some(e) = rest.find('`') {
                v.push(rest[..e].trim().to_string());
            }
        }
    }
    v.retain(|s| !s.is_empty());
    v.sort();
    v.dedup();
    if v.is_empty() {
        v.push(format!("shard red: {}", red_reason(log)));
    }
    v
}

/// Why a red job's log names no failing test or script: cut off by the time limit (the host
/// reports a cancel, so the runner never printed a `FAILED:` line), a script that was not run
/// for lack of time, an empty log, or nothing recognisable. Names the script the log stopped in.
pub fn red_reason(log: &str) -> String {
    let mut heading: Option<String> = None;
    let mut cancelled = false;
    let mut out_of_time: Option<String> = None;
    let mut last = String::new();
    for raw in log.lines() {
        let l = crate::ci_watch::clean_line(raw);
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        if let Some(rest) = l.strip_prefix("== scripts/exit/") {
            heading = Some(rest.trim_end_matches(".sh").trim().to_string());
        }
        if l.contains("The operation was canceled.") {
            cancelled = true;
        }
        if l.contains("(not run: out of time") && out_of_time.is_none() {
            out_of_time = Some(
                l.split_whitespace()
                    .skip_while(|w| *w != "FAIL")
                    .nth(1)
                    .unwrap_or("a script")
                    .to_string(),
            );
        }
        last = l.to_string();
    }
    if cancelled {
        return match heading {
            Some(h) => format!("cancelled (time limit or runner) in {h}"),
            None => "cancelled (time limit or runner)".to_string(),
        };
    }
    if let Some(id) = out_of_time {
        return format!("{id} not run: out of time");
    }
    if last.is_empty() {
        return "no log".to_string();
    }
    let cut: String = last.chars().take(120).collect();
    format!("no failing script named; last output: {cut}")
}

fn word(s: &str, extra: char) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == extra)
}

/// `-p <package>` and target flags only. A signature is text from a CI log and goes into a
/// shell command, so anything else is not a target.
fn cargo_target(s: &str) -> bool {
    let mut words = s.split_whitespace();
    if words.next() != Some("-p") || !words.next().is_some_and(|p| word(p, '-')) {
        return false;
    }
    while let Some(w) = words.next() {
        match w {
            "--lib" | "--bins" | "--doc" => {}
            "--test" | "--bin" => {
                if !words.next().is_some_and(|n| word(n, '-')) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// A test name that is safe as a libtest filter. Exit scripts and doc test names are not.
pub fn cargo_test_name(s: &str) -> bool {
    word(s, ':')
}

/// The cargo target groups (the arguments of `cargo test`) that run the red tests of `jobs`:
/// each job's failing target filtered to its failing tests, or whole when its log named none.
/// Names with no target run over `packages`, the whole workspace. A job that named neither
/// (a build error, a time limit, an exit script) adds nothing.
pub fn red_groups(jobs: &[RedJob], packages: &[String]) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut loose = std::collections::BTreeSet::new();
    for j in jobs {
        let names: Vec<&str> = j
            .signatures
            .iter()
            .map(String::as_str)
            .filter(|s| cargo_test_name(s))
            .collect();
        let targets: Vec<&String> = j.signatures.iter().filter(|s| cargo_target(s)).collect();
        if targets.is_empty() {
            loose.extend(names);
            continue;
        }
        for t in targets {
            // Doc test names hold spaces, so the other names are not theirs.
            if names.is_empty() || t.split_whitespace().any(|w| w == "--doc") {
                out.insert(t.clone());
            } else {
                out.insert(format!("{t} -- {}", names.join(" ")));
            }
        }
    }
    if !loose.is_empty() && !packages.is_empty() {
        let p: Vec<String> = packages.iter().map(|p| format!("-p {p}")).collect();
        let n: Vec<&str> = loose.into_iter().collect();
        out.insert(format!("{} -- {}", p.join(" "), n.join(" ")));
    }
    out.into_iter().collect()
}

/// What a batch note says of a [`Gate::NarrowPlus`]: each red job and what stands behind it.
pub fn backing_text(jobs: &[RedJob]) -> String {
    jobs.iter()
        .map(|j| {
            format!(
                "{} ({})",
                j.key(),
                j.ticket.as_deref().unwrap_or("no ticket")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- quiet ---------------------------------------------------------------------------------

/// Does a task in this state keep the project busy? Queued, exploring, developing, testing,
/// review and landing do (a landing batch is tasks in landing). Tasks waiting for the owner
/// (proposed, deferred, needs attention, failed) and finished ones do not.
pub fn busy_state(s: State) -> bool {
    matches!(
        s,
        State::Queued
            | State::Exploring
            | State::Developing
            | State::Testing
            | State::Review
            | State::Landing
    )
}

/// The quiet timer of one schedule. It starts when the project goes quiet, restarts whenever the
/// project stops being quiet, and fires once when it reaches the duration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuietTimer {
    /// When the project went quiet; `None` while it is busy (or not looked at yet).
    pub since: Option<u64>,
    /// It fired in this quiet spell.
    pub fired: bool,
}

impl QuietTimer {
    /// One look. Returns true exactly once per quiet spell, when it has lasted `dur_ms`.
    pub fn look(&mut self, busy: bool, now: u64, dur_ms: u64) -> bool {
        if busy {
            *self = QuietTimer::default();
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if !self.fired && now.saturating_sub(since) >= dur_ms {
            self.fired = true;
            return true;
        }
        false
    }

    /// Whole minutes quiet so far; `None` while busy.
    pub fn quiet_min(&self, now: u64) -> Option<u64> {
        self.since.map(|s| now.saturating_sub(s) / 60_000)
    }
}

// ---- showing ---------------------------------------------------------------------------------

/// `nightly at 01:00`, `quiet for 12 of 30 min`, or both joined by `; `. `quiet_min` is `None`
/// while the project is busy.
pub fn next_text(
    at_min: Option<u32>,
    when_quiet_ms: Option<u64>,
    quiet_min: Option<u64>,
) -> String {
    let mut parts = vec![];
    if let Some(a) = at_min {
        parts.push(format!("nightly at {:02}:{:02}", a / 60, a % 60));
    }
    if let Some(d) = when_quiet_ms {
        let of = d / 60_000;
        parts.push(match quiet_min {
            Some(m) if m >= of => format!("quiet for {of} min: fires once"),
            Some(m) => format!("quiet for {m} of {of} min"),
            None => format!("when quiet for {of} min (busy now)"),
        });
    }
    if parts.is_empty() {
        "no trigger".into()
    } else {
        parts.join("; ")
    }
}

// ---- the tasks in a range -------------------------------------------------------------------

/// The task numbers named by merge subjects such as `Merge branch 'mason/mason/t787'`: a branch
/// `mason/<project>/t<N>`. Sorted, each once. Batch branches (`mason/int/...`) name no task.
pub fn tasks_in(subjects: &[String]) -> Vec<u64> {
    let mut out: Vec<u64> = vec![];
    for s in subjects {
        let mut rest = s.as_str();
        while let Some(i) = rest.find("mason/") {
            rest = &rest[i + 6..];
            let token: &str = rest
                .split(|c: char| c == '\'' || c == '"' || c.is_whitespace())
                .next()
                .unwrap_or("");
            let mut segs = token.split('/');
            let (project, last) = (segs.next(), segs.next_back());
            if let (Some(p), Some(l)) = (project, last) {
                if p != "int" {
                    if let Some(n) = l.strip_prefix('t').and_then(|n| n.parse::<u64>().ok()) {
                        out.push(n);
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    #[test]
    fn the_quiet_timer_fires_once_per_quiet_spell() {
        let mut t = QuietTimer::default();
        let dur = 30 * MIN;
        // Busy, then quiet for 29 minutes: nothing.
        assert!(!t.look(true, 0, dur));
        assert!(!t.look(false, MIN, dur));
        assert!(!t.look(false, 30 * MIN, dur));
        assert_eq!(t.quiet_min(30 * MIN), Some(29));
        // A task is admitted: the timer restarts.
        assert!(!t.look(true, 31 * MIN, dur));
        assert_eq!(t.quiet_min(31 * MIN), None);
        assert!(!t.look(false, 32 * MIN, dur));
        assert!(!t.look(false, 61 * MIN, dur));
        // Quiet for 30: it fires.
        assert!(t.look(false, 62 * MIN, dur));
        // Quiet for another hour: it does not fire again.
        for m in [63, 90, 122] {
            assert!(!t.look(false, m * MIN, dur));
        }
        // Busy, then quiet again: it can fire again.
        assert!(!t.look(true, 130 * MIN, dur));
        assert!(!t.look(false, 131 * MIN, dur));
        assert!(t.look(false, 161 * MIN, dur));
    }

    #[test]
    fn only_work_in_the_pipeline_is_busy() {
        for s in State::ALL {
            let waiting = matches!(
                s,
                State::Proposed
                    | State::Deferred
                    | State::NeedsAttention
                    | State::Failed
                    | State::Canceled
                    | State::Landed
            );
            assert_eq!(busy_state(s), !waiting, "{s:?}");
        }
    }

    fn row(commit: &str, trigger: &str, finished: u64, verdict: &str) -> Tested {
        Tested {
            commit: commit.into(),
            trigger: trigger.into(),
            started_ms: 1,
            finished_ms: finished,
            verdict: verdict.into(),
            red: vec![],
        }
    }

    fn files(f: &[&str]) -> Option<Vec<String>> {
        Some(f.iter().map(|s| s.to_string()).collect())
    }

    fn selects(f: &[String]) -> bool {
        !f.iter()
            .all(|p| p.ends_with(".md") || p.starts_with("docs/"))
    }

    fn when(_: u64) -> String {
        "01:00".into()
    }

    #[test]
    fn a_different_commit_with_the_same_tree_is_not_started() {
        let done = [row("abc123", NIGHTLY, 5, GREEN)];
        // A merge commit: another id, no file differs (selects() alone would read [] as true).
        let d = decide("def456", &done, &|_| files(&[]), &|_| true, &when);
        assert!(!d.start, "{}", d.reason);
        assert!(d.reason.contains("same tree"), "{}", d.reason);
    }

    #[test]
    fn a_cut_off_run_does_not_stop_the_next_one() {
        let cut = [
            row("def456", NIGHTLY, 9, CUT_OFF),
            row("abc123", NIGHTLY, 5, GREEN),
        ];
        // The cut-off run of the tip itself does not count as testing it ...
        let d = decide("def456", &cut, &|_| files(&["a.rs"]), &selects, &when);
        assert!(d.start, "{}", d.reason);
        // ... and an identical tree is judged against the last counted run, not the cut-off one.
        let d = decide("def456", &cut[..1], &|_| None, &selects, &when);
        assert!(d.start, "{}", d.reason);
    }

    #[test]
    fn the_decision_starts_only_for_a_tip_not_fully_tested() {
        let done = [row("abc123", NIGHTLY, 5, GREEN)];
        // The tip was tested.
        let d = decide("abc123", &done, &|_| files(&[]), &selects, &when);
        assert!(!d.start);
        assert_eq!(d.reason, "the tip abc123 was fully tested at 01:00 (green)");
        // Only the README changed.
        let d = decide("def456", &done, &|_| files(&["README.md"]), &selects, &when);
        assert!(!d.start, "{}", d.reason);
        assert!(d.reason.contains("select no suite"));
        // A crate file changed.
        let d = decide(
            "def456",
            &done,
            &|_| files(&["README.md", "crates/core/src/lib.rs"]),
            &selects,
            &when,
        );
        assert!(d.start, "{}", d.reason);
        // A full test in flight (for any commit): no second one.
        let running = [row("def456", QUIET, 0, ""), done[0].clone()];
        let d = decide("def456", &running, &|_| files(&["a.rs"]), &selects, &when);
        assert!(!d.start);
        assert_eq!(d.reason, "a full test of def456 is running");
        // Nothing on record, or a commit the repository lost: start.
        assert!(decide("t", &[], &|_| None, &selects, &when).start);
        assert!(decide("t", &done, &|_| None, &selects, &when).start);
        // A cut-off test says nothing about its commit.
        let cut = [row("t", QUIET, 9, CUT_OFF)];
        assert!(decide("t", &cut, &|_| None, &selects, &when).start);
    }

    #[test]
    fn nightly_after_a_quiet_run_on_the_same_tip_skips_with_the_reason() {
        let done = [row("abc123", QUIET, 5, RED)];
        let d = decide("abc123", &done, &|_| files(&[]), &selects, &when);
        assert!(!d.start);
        assert!(d.reason.contains("fully tested") && d.reason.contains("(red)"));
    }

    #[test]
    fn the_next_trigger_is_written_out() {
        assert_eq!(
            next_text(Some(60), Some(30 * MIN), Some(12)),
            "nightly at 01:00; quiet for 12 of 30 min"
        );
        assert_eq!(
            next_text(None, Some(30 * MIN), None),
            "when quiet for 30 min (busy now)"
        );
        assert_eq!(next_text(Some(90), None, None), "nightly at 01:30");
        assert_eq!(next_text(None, None, None), "no trigger");
    }

    #[test]
    fn landed_tasks_are_read_from_merge_subjects() {
        let s: Vec<String> = [
            "Merge branch 'mason/mason/t787'",
            "Regenerate the README status block",
            "Merge remote-tracking branch 'origin/develop' into mason/int/mason/b488",
            "Merge branch 'mason/star/t12' into mason/int/star/b9",
            "Merge branch 'mason/mason/t787'",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(tasks_in(&s), vec![12, 787]);
    }

    fn red_job(job: &str, sigs: &[&str], ticket: Option<&str>) -> RedJob {
        RedJob {
            workflow: "CI".into(),
            job: job.into(),
            group: job.into(),
            signatures: sigs.iter().map(|s| s.to_string()).collect(),
            ticket: ticket.map(String::from),
        }
    }

    #[test]
    fn red_tests_are_read_from_a_log_and_only_cargo_words_reach_a_command() {
        let log = "2026 test a::b ... FAILED\n\
                   error: test failed, to rerun pass `-p mason-daemon --test it`\n\
                   FAILED: scripts/exit/s486.sh (exit 1)";
        assert_eq!(
            red_signatures(log),
            ["-p mason-daemon --test it", "a::b", "scripts/exit/s486.sh"]
        );
        let hostile = red_job(
            "x",
            &["-p a; rm -rf /", "-p a --config x", "$(boom)", "--list"],
            None,
        );
        assert!(red_groups(&[hostile], &["a".to_string()]).is_empty());
    }

    #[test]
    fn a_red_log_with_no_named_failure_gets_one_reason() {
        let cancelled = "2026-12-11T10:28:22.4Z == scripts/exit/s1779.sh\n\
                         2026-12-11T10:31:02.3Z ##[error]The operation was canceled.\n";
        let v = red_signatures(cancelled);
        assert_eq!(v.len(), 1);
        assert!(
            v[0].starts_with("shard red: ") && v[0].contains("s1779"),
            "{v:?}"
        );
        let oot = "== scripts/exit/s2.sh\nFAIL s3 (not run: out of time; run again)\n";
        let v = red_signatures(oot);
        assert_eq!(v, ["shard red: s3 not run: out of time"]);
        assert_eq!(red_signatures(""), ["shard red: no log"]);
        let named = red_signatures("FAILED: scripts/exit/s486.sh (exit 1)");
        assert_eq!(named, ["scripts/exit/s486.sh"]);
    }

    #[test]
    fn the_fallback_reason_is_never_a_rerun_target() {
        let j = red_job("x", &["shard red: no log"], None);
        assert!(red_groups(&[j], &["a".to_string()]).is_empty());
    }

    #[test]
    fn a_name_without_a_target_runs_over_the_workspace_and_a_target_without_names_whole() {
        let jobs = [
            red_job("a", &["m::t"], None),
            red_job("b", &["-p x --test it"], None),
            red_job("c", &["-p x --doc", "m::u"], None),
            red_job("windows", &[], None),
        ];
        assert_eq!(
            red_groups(&jobs, &["x".to_string(), "y".to_string()]),
            ["-p x --doc", "-p x --test it", "-p x -p y -- m::t"]
        );
    }
}
