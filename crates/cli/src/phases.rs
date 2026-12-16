// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason task show`'s timeline of a test step's phases (#1587): one line per suite and run,
//! with what it waited for, built, ran and reran, and on how many runners. The window in
//! brackets is the suite's first start and last end from the step's own first start, so suites
//! that ran at the same time show overlapping windows.

use serde_json::Value;

/// `m:ss` (or `h:mm:ss`) of a span in ms.
fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The timeline lines for `t["step_phases"]`: nothing when no phase was recorded.
pub fn lines(t: &Value) -> Vec<String> {
    let rows: Vec<&Value> = t["step_phases"].as_array().into_iter().flatten().collect();
    let mut runs: Vec<u64> = rows.iter().filter_map(|r| r["run"].as_u64()).collect();
    runs.sort_unstable();
    runs.dedup();
    let mut out = vec![];
    for run in runs {
        let of_run: Vec<&&Value> = rows.iter().filter(|r| r["run"] == run).collect();
        let t0 = of_run
            .iter()
            .filter_map(|r| r["start_ms"].as_u64())
            .min()
            .unwrap_or(0);
        let mut suites: Vec<(&str, u64)> = vec![];
        for r in &of_run {
            let (name, at) = (
                r["suite"].as_str().unwrap_or("?"),
                r["start_ms"].as_u64().unwrap_or(0),
            );
            match suites.iter_mut().find(|s| s.0 == name) {
                Some(s) => s.1 = s.1.min(at),
                None => suites.push((name, at)),
            }
        }
        suites.sort_by_key(|s| s.1);
        for (name, _) in suites {
            let mine: Vec<&&&Value> = of_run.iter().filter(|r| r["suite"] == name).collect();
            let first = mine.iter().filter_map(|r| r["start_ms"].as_u64()).min();
            let last = mine.iter().filter_map(|r| r["end_ms"].as_u64()).max();
            let parts: Vec<String> = mine
                .iter()
                .map(|r| {
                    let span = r["end_ms"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_sub(r["start_ms"].as_u64().unwrap_or(0));
                    let phase = r["phase"].as_str().unwrap_or("?");
                    let mut s = if phase == "wait" {
                        format!("waited {}", clock(span))
                    } else {
                        format!("{phase} {}", clock(span))
                    };
                    if let (Some(g), Some(w)) = (r["granted"].as_u64(), r["wanted"].as_u64()) {
                        s.push_str(&format!(" on {g} of {w} runners"));
                    }
                    s
                })
                .collect();
            out.push(format!(
                "  run {run:<4} {name} [{}-{}]: {}",
                clock(first.unwrap_or(t0).saturating_sub(t0)),
                clock(last.unwrap_or(t0).saturating_sub(t0)),
                parts.join(", ")
            ));
        }
    }
    out
}

pub fn batch_lines(batch: &Value) -> Vec<String> {
    let runs: Vec<mason_protocol::BatchSuiteRun> =
        serde_json::from_value(batch["suite_runs"].clone()).unwrap_or_default();
    let mut lines = vec![];
    // What each repair left, in full (s2959).
    let fixes: Vec<mason_protocol::FixResult> =
        serde_json::from_value(batch["fix_results"].clone()).unwrap_or_default();
    for f in &fixes {
        lines.push(format!(
            "repair round {} attempt {}: {} commit {} files [{}]",
            f.round,
            f.attempt,
            f.outcome,
            f.commit,
            f.files.join(", ")
        ));
        if !f.summary.is_empty() {
            lines.push(format!("  summary: {}", f.summary));
        }
    }
    let rungs: Vec<mason_protocol::RungDetail> =
        serde_json::from_value(batch["rungs"].clone()).unwrap_or_default();
    for r in &rungs {
        let members = if r.members.is_empty() {
            String::new()
        } else {
            format!(
                " of {}",
                r.members
                    .iter()
                    .map(|m| format!("#{m}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        lines.push(format!(
            "round {} rung {}{members}: {}",
            r.round, r.name, r.verdict
        ));
    }
    for run in runs {
        let result = if run.result.is_empty() {
            String::new()
        } else {
            format!(", {}", run.result)
        };
        let runner = if run.runner.is_empty() {
            String::new()
        } else {
            format!(" [runner {}]", run.runner)
        };
        lines.push(format!(
            "{} ({}): {}{runner}{result}",
            run.suite, run.round, run.actual
        ));
        if !run.scope.is_empty() {
            // Later lines of the scope (the tier counts) sit under it.
            for (i, line) in run.scope.lines().enumerate() {
                lines.push(if i == 0 {
                    format!("  scope: {line}")
                } else {
                    format!("  {line}")
                });
            }
        }
        if !run.placed.is_empty() {
            lines.push(format!("  placed: {}", run.placed));
        }
        let parts: Vec<_> = run
            .segments
            .iter()
            .map(|s| {
                let time = clock(s.duration_ms);
                match s.phase.as_str() {
                    "wait" => format!("waited {time} for a runner"),
                    phase if s.host.is_empty() => format!("{phase} {time}"),
                    phase => format!("{phase} {time} on {}", s.host),
                }
            })
            .collect();
        if !parts.is_empty() {
            lines.push(format!("  segments: {}", parts.join(", ")));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn batch_lines_print_scope_placement_and_segments() {
        let batch = json!({"suite_runs": [{
            "round": "b1-r", "suite": "cargo", "actual": "ran on node marmot (arm64); took 35 min",
            "scope": "whole: .mason/mason.toml changed (#7)", "placed": "on marmot",
            "segments": [{"phase": "wait", "duration_ms": 723000, "host": ""},
                         {"phase": "run", "duration_ms": 2110000, "host": "marmot"}]}]});
        let text = super::batch_lines(&batch).join("\n");
        assert!(
            text.contains("scope: whole: .mason/mason.toml changed (#7)"),
            "{text}"
        );
        assert!(text.contains("placed: on marmot"), "{text}");
        assert!(text.contains("segments: waited"), "{text}");
        assert!(text.contains("on marmot"), "{text}");
    }

    fn row(
        run: u64,
        suite: &str,
        phase: &str,
        a: u64,
        b: u64,
        g: Option<u64>,
    ) -> serde_json::Value {
        json!({"run": run, "suite": suite, "phase": phase, "start_ms": a, "end_ms": b,
               "granted": g, "wanted": g.map(|_| 8)})
    }

    #[test]
    fn one_line_per_suite_with_its_phases_and_runner_counts() {
        let t = json!({"step_phases": [
            row(5, "cargo-workspace", "wait", 1_000, 11_000, None),
            row(5, "cargo-workspace", "fail-first", 11_000, 493_000, None),
            row(5, "cargo-workspace", "run", 493_000, 3_243_000, Some(1)),
            row(5, "cargo-workspace", "rerun", 3_243_000, 3_546_000, None),
            row(5, "exit-scripts", "wait", 2_000, 612_000, None),
            row(5, "exit-scripts", "run", 612_000, 700_000, None),
        ]});
        let lines = super::lines(&t);
        assert_eq!(
            lines,
            vec![
                "  run 5    cargo-workspace [0:00-59:05]: waited 0:10, fail-first 8:02, run 45:50 on 1 of 8 runners, rerun 5:03",
                "  run 5    exit-scripts [0:01-11:39]: waited 10:10, run 1:28",
            ]
        );
    }

    #[test]
    fn no_phases_print_nothing() {
        assert!(super::lines(&json!({})).is_empty());
        assert!(super::lines(&json!({"step_phases": []})).is_empty());
    }

    #[test]
    fn an_hour_is_shown_with_hours() {
        assert_eq!(super::clock(3_725_000), "1:02:05");
    }
}
