// SPDX-License-Identifier: GPL-3.0-or-later

//! How far a suite run on GitHub has got, for the step's sub-count (#2207). Until the run ends
//! its output is not here, so the count comes from the run's jobs: shards done of shards, and,
//! as each shard's job completes, its log fed to the suite's [`LiveCount`], so the tests passed
//! so far rise shard by shard against the expected total.
//!
//! Display only. The verdict is the full parse of the finished run's output; nothing here
//! decides it, and a log that cannot be read, or a quota that runs short, only makes the count
//! stay at what it was.

use crate::daemon::Daemon;
use mason_adapters::github::ActionJob;
use mason_core::progress::{Figure, Source};
use mason_core::StepRunId;
use mason_testing::{LiveCount, Suite};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Below this many requests left in the `core` quota no shard's log is fetched: the counts fall
/// back to shards done.
pub const LOW_WATER: u64 = 500;

/// The biggest shard log read for counting.
pub const LOG_MAX: u64 = 64 * 1024 * 1024;

/// What a poll found.
#[derive(Clone, Debug, Default)]
pub struct Update {
    pub shards_done: u64,
    pub shards_total: u64,
    /// Tests passed in the finished shards whose logs were read; `None` while none was.
    pub tests: Option<u64>,
    unit: String,
    /// The step's live lines: one per job with its state, and what the test count is as of
    /// (see [`live_lines`]).
    pub live: Vec<String>,
    /// The total each run's sub-count had before it said shards, put back with the tests.
    saved: Arc<Mutex<HashMap<u64, Figure>>>,
}

#[derive(Default)]
struct State {
    /// The jobs whose log has been read, and what it held.
    read: HashMap<u64, u64>,
    /// Jobs whose log could not be read: not asked again.
    failed: HashSet<u64>,
}

/// Keeps the shards already counted across the polls of one run.
pub struct Tracker {
    suite: Option<Suite>,
    state: Mutex<State>,
    saved: Arc<Mutex<HashMap<u64, Figure>>>,
}

/// Whether the quota leaves room to fetch a log.
pub fn quota_allows() -> bool {
    use mason_adapter_api::github_budget as b;
    b::wait_s().is_none() && b::quota().is_none_or(|q| q.remaining >= LOW_WATER)
}

impl Tracker {
    /// `suite`: the suite whose parser counts the logs (none: shards only).
    pub fn new(suite: Option<&Suite>) -> Tracker {
        Tracker {
            suite: suite
                .filter(|s| LiveCount::new(s.parser, s).is_some())
                .cloned(),
            state: Mutex::default(),
            saved: Arc::default(),
        }
    }

    /// A poll's jobs. `fetch` reads a finished job's log; it is asked only when `quota_ok`.
    pub fn poll(
        &self,
        jobs: &[ActionJob],
        quota_ok: bool,
        fetch: impl FnMut(u64) -> Option<String>,
    ) -> Update {
        self.poll_at(jobs, quota_ok, fetch, crate::daemon::now_ms())
    }

    /// [`Tracker::poll`] at a given time (ms since the epoch).
    pub fn poll_at(
        &self,
        jobs: &[ActionJob],
        quota_ok: bool,
        mut fetch: impl FnMut(u64) -> Option<String>,
        now_ms: u64,
    ) -> Update {
        let run: Vec<&ActionJob> = jobs
            .iter()
            .filter(|j| crate::remote::is_run_job(&j.name))
            .collect();
        let done: Vec<&&ActionJob> = run.iter().filter(|j| j.status == "completed").collect();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(suite), true) = (&self.suite, quota_ok) {
            for j in &done {
                if st.read.contains_key(&j.id) || st.failed.contains(&j.id) {
                    continue;
                }
                let counted = fetch(j.id).and_then(|log| {
                    let mut live = LiveCount::new(suite.parser, suite)?;
                    live.feed(without_stamps(&log).as_bytes());
                    live.finish();
                    Some(live.counts().passed)
                });
                match counted {
                    Some(n) => {
                        st.read.insert(j.id, n);
                    }
                    None => {
                        st.failed.insert(j.id);
                    }
                }
            }
        }
        let unit = self.suite.as_ref().map_or("tests", |s| s.unit.as_str());
        Update {
            unit: unit.into(),
            shards_done: done.len() as u64,
            shards_total: run.len() as u64,
            tests: (!st.read.is_empty()).then(|| st.read.values().sum()),
            live: live_lines(&run, &st.read, now_ms, unit),
            saved: self.saved.clone(),
        }
    }
}

/// "10:05 UTC" for a time in ms since the epoch.
fn clock(ms: u64) -> String {
    let m = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02} UTC", m / 60, m % 60)
}

/// What a step out on GitHub shows while its jobs run: for the test count, when it is as of and
/// how many jobs it covers, then one line per job: "job 2/4 running 12 min on ubuntu-24.04",
/// "job 3/4 queued", "job 1/4 done, 1,845 tests". `run` are the run jobs in order; `read` is
/// the tests counted from each finished job's log. A job with no log read has no count.
/// Display only.
pub fn live_lines(
    run: &[&ActionJob],
    read: &HashMap<u64, u64>,
    now_ms: u64,
    unit: &str,
) -> Vec<String> {
    if run.is_empty() {
        return vec![];
    }
    let n = run.len();
    let mut out = vec![];
    if !read.is_empty() {
        out.push(format!(
            "{unit} as of {}, {} of {n} jobs reported",
            clock(now_ms),
            read.len()
        ));
    }
    for (i, j) in run.iter().enumerate() {
        let k = i + 1;
        out.push(match j.status.as_str() {
            "completed" => match read.get(&j.id) {
                Some(t) => format!("job {k}/{n} done, {t} {unit}"),
                None => format!("job {k}/{n} done"),
            },
            "in_progress" => {
                let since = j
                    .started_at
                    .as_deref()
                    .map(mason_adapters::github::iso_ms)
                    .filter(|t| *t > 0);
                let runner = j.labels.first().map_or("GitHub", String::as_str);
                match since {
                    Some(t) => format!(
                        "job {k}/{n} running {} on {runner}",
                        mason_core::progress_text::duration(now_ms.saturating_sub(t))
                    ),
                    None => format!("job {k}/{n} running on {runner}"),
                }
            }
            _ => format!("job {k}/{n} queued"),
        });
    }
    out
}

/// A run's jobs without any log: shards done of shards.
pub fn shards_only(jobs: &[ActionJob]) -> Update {
    Tracker::new(None).poll(jobs, false, |_| None)
}

/// GitHub starts each log line with a timestamp (`2026-12-09T10:00:00.1234567Z `).
fn without_stamps(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for line in log.lines() {
        let rest = match line.split_once(' ') {
            Some((t, r))
                if t.len() >= 20
                    && t.ends_with('Z')
                    && t.as_bytes()[0].is_ascii_digit()
                    && t.contains('T') =>
            {
                r
            }
            _ => line,
        };
        out.push_str(rest);
        out.push('\n');
    }
    out
}

/// Put an update on a run's sub-count `name`: tests passed once a shard's log was read, else
/// shards done of shards (a single shard says nothing). A figure the suite reported stays.
pub fn apply(d: &Daemon, run: StepRunId, name: &str, u: &Update) {
    if u.shards_total == 0 {
        return;
    }
    d.progress_live(run, u.live.clone());
    d.progress_sub(run, name, None, |s| {
        if s.done.source == Source::Reported {
            return;
        }
        match u.tests {
            Some(n) => {
                s.unit.clone_from(&u.unit);
                s.done = Figure::counted(n);
                let mut saved = u.saved.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(f) = saved.remove(&run.0) {
                    s.total = f;
                }
                if matches!(s.total.source, Source::Expected | Source::Minimum)
                    && s.done.value > s.total.value
                {
                    s.total.value = s.done.value;
                }
            }
            None if u.shards_total > 1 => {
                if s.unit != "shards" {
                    if s.total.is_real() {
                        let mut saved = u.saved.lock().unwrap_or_else(|e| e.into_inner());
                        saved.insert(run.0, s.total);
                    }
                    s.unit = "shards".into();
                }
                s.done = Figure::counted(u.shards_done);
                s.total = Figure::counted(u.shards_total);
            }
            None => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_testing::ParserKind;

    fn job(id: u64, name: &str, status: &str) -> ActionJob {
        ActionJob {
            id,
            name: name.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn shards(done: usize) -> Vec<ActionJob> {
        let mut v = vec![job(1, "plan", "completed")];
        for i in 0..4 {
            let st = if i < done { "completed" } else { "in_progress" };
            v.push(job(10 + i as u64, &format!("run ({i})"), st));
        }
        v
    }

    fn suite() -> Suite {
        let mut s = Suite::new("t", "true", ParserKind::Regex);
        s.pass_regex = Some(r"^PASS (\w+)".into());
        s.fail_regex = Some(r"^FAIL (\w+)".into());
        s
    }

    fn log(names: &[&str]) -> String {
        names
            .iter()
            .map(|n| format!("2026-12-09T10:00:00.1234567Z PASS {n}\n"))
            .collect()
    }

    #[test]
    fn two_of_four_shards_say_so() {
        let u = shards_only(&shards(2));
        assert_eq!((u.shards_done, u.shards_total, u.tests), (2, 4, None));
    }

    #[test]
    fn finished_shard_logs_sum_and_are_read_once() {
        let t = Tracker::new(Some(&suite()));
        let mut asked = vec![];
        let mut fetch = |id: u64| {
            asked.push(id);
            Some(if id == 10 {
                log(&["a", "b"])
            } else {
                log(&["c", "d", "e"])
            })
        };
        assert_eq!(t.poll(&shards(0), true, &mut fetch).tests, None);
        assert_eq!(t.poll(&shards(1), true, &mut fetch).tests, Some(2));
        assert_eq!(t.poll(&shards(2), true, &mut fetch).tests, Some(5));
        assert_eq!(t.poll(&shards(2), true, &mut fetch).tests, Some(5));
        assert_eq!(asked, vec![10, 11]);
    }

    #[test]
    fn a_low_quota_skips_the_fetch_and_catches_up_later() {
        let t = Tracker::new(Some(&suite()));
        let mut n = 0;
        let u = t.poll(&shards(2), false, |_| {
            n += 1;
            None
        });
        assert_eq!((n, u.tests, u.shards_done), (0, None, 2));
        let u = t.poll(&shards(2), true, |_| Some(log(&["a"])));
        assert_eq!(u.tests, Some(2));
    }

    #[test]
    fn a_four_shard_run_reads_zero_then_partial_then_full() {
        // The exit test: a fake GitHub that completes one shard at a time.
        let t = Tracker::new(Some(&suite()));
        let fake = |id: u64| Some(log(&[&format!("t{id}a"), &format!("t{id}b")]));
        let counts: Vec<Option<u64>> = (0..=4)
            .map(|k| t.poll(&shards(k), true, fake).tests)
            .collect();
        assert_eq!(counts, vec![None, Some(2), Some(4), Some(6), Some(8)]);
    }

    #[test]
    fn a_shard_whose_log_cannot_be_read_is_not_asked_again() {
        let t = Tracker::new(Some(&suite()));
        let mut n = 0;
        for _ in 0..3 {
            t.poll(&shards(1), true, |_| {
                n += 1;
                None
            });
        }
        assert_eq!(n, 1);
    }
}
