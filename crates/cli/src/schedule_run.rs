// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason schedule run`: ask the daemon to run a recurring job, then follow it. The daemon runs
//! the job on its own thread, so interrupting this command leaves it running, and nothing here
//! reports a failure the job did not have: a job that outlasts the follow, or a daemon that
//! stops answering, is said to be still running.

use crate::client::CallError;
use serde_json::{json, Value};
use std::time::Duration;

/// How often the daemon is asked how the run goes.
const EVERY: Duration = Duration::from_secs(3);
/// How many times it is asked before the command leaves the job to itself: 30 minutes.
const POLLS: usize = 600;
/// This many calls in a row without an answer and the command stops asking.
const MISSES: usize = 5;
/// The transport's words for a call that got no answer in time.
const NO_ANSWER: &str = "the daemon did not answer in time";

/// Run `name` and print what happens. The answer is the exit code: 0 when the job did its work
/// or is still at it, 1 when it failed, 2 when the daemon no longer knows the run.
pub fn run(
    name: &str,
    force: bool,
    mut call: impl FnMut(&str, &str, Option<&Value>) -> Result<Value, CallError>,
    mut sleep: impl FnMut(Duration),
    mut out: impl FnMut(String),
) -> Result<i32, CallError> {
    let body = json!({"name": name, "force": force});
    let r = match call("POST", "/schedules/run", Some(&body)) {
        Ok(r) => r,
        // A daemon from before this command answered only when the job ended.
        Err(CallError::Io(m)) if m == NO_ANSWER => {
            out(format!(
                "no answer yet from the daemon; {name} is probably still running. Do not run it \
                 again: `mason schedule list` shows how it goes, and so does masond's log"
            ));
            return Ok(0);
        }
        Err(e) => return Err(e),
    };
    // No start time: the answer is the whole story (a quick job, or an older daemon).
    let Some(started) = r["started_at"].as_u64() else {
        out(r["said"].as_str().unwrap_or("").to_string());
        return Ok(0);
    };
    let log = match r["log"].as_str() {
        Some(p) => format!("log: {p}"),
        None => "log: masond's log".to_string(),
    };
    out(format!(
        "started {name}; it runs in the daemon, and interrupting this command does not stop it"
    ));
    out(log.clone());
    let still = |out: &mut dyn FnMut(String), why: String| {
        out(format!(
            "{why}{name} is still running; `mason schedule list` shows how it goes"
        ));
        out(log.clone());
    };
    let mut misses = 0;
    for _ in 0..POLLS {
        sleep(EVERY);
        let now = match call("GET", "/schedules", None) {
            Ok(v) => v,
            Err(e) => {
                misses += 1;
                if misses < MISSES {
                    continue;
                }
                still(
                    &mut out,
                    format!("lost touch with the daemon ({e}); as far as is known, "),
                );
                return Ok(0);
            }
        };
        misses = 0;
        let run = now["manual_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|x| x["name"] == name && x["started_at"] == started);
        let Some(run) = run else {
            out(format!(
                "the daemon no longer knows this run of {name} (it restarted, which may have cut \
                 the job off): see `mason schedule list`"
            ));
            out(log);
            return Ok(2);
        };
        let Some(finished) = run["finished_at"].as_u64() else {
            continue;
        };
        let failed = run["failed"] == true;
        out(format!(
            "{name} {} after {}: {}",
            if failed { "failed" } else { "finished" },
            crate::ms_text(finished.saturating_sub(started)),
            run["said"].as_str().unwrap_or("")
        ));
        out(log);
        return Ok(i32::from(failed));
    }
    still(
        &mut out,
        format!(
            "not waiting longer than {} minutes: ",
            POLLS as u64 * EVERY.as_secs() / 60
        ),
    );
    Ok(0)
}

/// The line `mason schedule list` prints under a row: what a release schedule is waiting for.
/// `None` when the daemon gave no outlook (another kind, or not looked at since it started).
pub fn outlook_line(row: &Value) -> Option<String> {
    row["release_outlook"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| format!("    next build: {s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run against a daemon that answers `start` to the request and `polls` in turn (the last
    /// one again and again): the exit code, what was printed and how often it was asked.
    fn follow(start: Result<Value, &str>, polls: &[Result<Value, &str>]) -> (i32, String, usize) {
        let (mut said, mut asked) = (vec![], 0);
        let io = |r: &Result<Value, &str>| r.clone().map_err(|m| CallError::Io(m.to_string()));
        let code = run(
            "p/s",
            false,
            |method, _, _| {
                if method == "POST" {
                    return io(&start);
                }
                asked += 1;
                io(&polls[(asked - 1).min(polls.len() - 1)])
            },
            |every| assert!(every >= Duration::from_secs(2), "poll gently"),
            |line| said.push(line),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        (code, said.join("\n"), asked)
    }

    fn started() -> Result<Value, &'static str> {
        Ok(json!({"started_at": 1000, "log": "/x.log"}))
    }

    fn state(finished: Option<u64>, said: &str, failed: bool) -> Result<Value, &'static str> {
        Ok(json!({"manual_runs": [{"name": "p/s", "started_at": 1000,
            "finished_at": finished, "said": said, "failed": failed}]}))
    }

    #[test]
    fn a_release_outlook_is_listed_and_no_outlook_adds_no_line() {
        let say = "nothing newer than build 7 has passed Gherkin: full";
        assert_eq!(
            outlook_line(&json!({"release_outlook": say})),
            Some(format!("    next build: {say}"))
        );
        for row in [
            json!({"release_outlook": null}),
            json!({}),
            json!({"release_outlook": ""}),
        ] {
            assert_eq!(outlook_line(&row), None, "{row}");
        }
    }

    #[test]
    fn a_run_is_followed_to_its_end_and_the_exit_code_says_how_it_ended() {
        let running = state(None, "", false);
        let (code, said, asked) = follow(
            started(),
            &[running.clone(), state(Some(241_000), "ok in 240s", false)],
        );
        assert_eq!((code, asked), (0, 2), "{said}");
        assert!(
            said.contains("p/s finished after 4.0m: ok in 240s"),
            "{said}"
        );
        assert!(said.contains("log: /x.log"), "{said}");
        let (code, said, _) = follow(started(), &[state(Some(4000), "failed: exit 1", true)]);
        assert_eq!(code, 1);
        assert!(
            said.contains("p/s failed after 3.0s: failed: exit 1"),
            "{said}"
        );
    }

    #[test]
    fn a_long_run_or_a_lost_daemon_is_still_running_and_no_failure() {
        let (code, said, asked) = follow(started(), &[state(None, "", false)]);
        assert_eq!((code, asked), (0, POLLS), "{said}");
        assert!(
            said.contains("p/s is still running; `mason schedule list`"),
            "{said}"
        );
        let (code, said, asked) = follow(started(), &[Err("connection refused")]);
        assert_eq!((code, asked), (0, MISSES), "{said}");
        assert!(
            said.contains("lost touch") && said.contains("still running"),
            "{said}"
        );
        // One missed answer is nothing.
        let (code, _, asked) = follow(
            started(),
            &[
                Err("connection refused"),
                state(Some(2000), "ok in 1s", false),
            ],
        );
        assert_eq!((code, asked), (0, 2));
    }

    #[test]
    fn a_restarted_daemon_an_older_daemon_and_a_quick_job_are_each_said_plainly() {
        let (code, said, _) = follow(started(), &[Ok(json!({"manual_runs": []}))]);
        assert_eq!(code, 2);
        assert!(said.contains("no longer knows this run"), "{said}");
        let (code, said, asked) = follow(Ok(json!({"said": "ok in 9s"})), &[Err("unused")]);
        assert_eq!((code, said.as_str(), asked), (0, "ok in 9s", 0));
        let (code, said, asked) = follow(Err(NO_ANSWER), &[Err("unused")]);
        assert_eq!((code, asked), (0, 0));
        assert!(said.contains("probably still running"), "{said}");
    }
}
