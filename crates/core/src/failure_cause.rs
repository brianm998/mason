// SPDX-License-Identifier: GPL-3.0-or-later

//! Which failing scripts have one cause (task 3745). Scripts whose first failing line is the same
//! once paths, numbers, hashes and timestamps are masked are one cause, and get one fix task.

/// One failing script and the output of its run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub name: String,
    pub log: String,
}

/// The failures of one cause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cause {
    /// The masked first failing line: what makes them one cause.
    pub key: String,
    /// The first failing line of the first of them, as it was printed.
    pub line: String,
    /// The names, sorted.
    pub names: Vec<String>,
    /// The log of the first of them that has one.
    pub log: String,
}

/// Words that mark a line as the one that says what failed.
const MARKS: [&str; 12] = [
    "error",
    "fail",
    "panicked",
    "assert",
    "expected",
    "not found",
    "no such",
    "missing",
    "timed out",
    "refused",
    "denied",
    "cannot",
];

/// Whether `line` reports that nothing failed, however much it says `fail`: a passing summary
/// (`test result: ok. 27 passed; 0 failed`) or a `PASS` line. A runner's `|` in front is ignored.
pub fn reports_no_failure(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix('|').unwrap_or(t).trim_start();
    if t.starts_with("PASS") {
        return true;
    }
    let low = t.to_ascii_lowercase();
    let zero = low
        .match_indices("0 failed")
        .any(|(i, _)| !low[..i].ends_with(|c: char| c.is_ascii_digit()));
    zero && low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == "ok")
}

/// The first line of `log` that says something failed, else its last line that says anything.
/// A line that reports no failure ([`reports_no_failure`]) is never it. Empty for an empty log.
pub fn first_failing_line(log: &str) -> &str {
    let lines = || {
        log.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !reports_no_failure(l))
    };
    lines()
        .find(|l| {
            let low = l.to_ascii_lowercase();
            MARKS.iter().any(|m| low.contains(m))
        })
        .or_else(|| lines().next_back())
        .unwrap_or("")
}

/// One word with what differs from run to run masked.
fn mask_word(word: &str) -> String {
    // A path (with what surrounds it: quotes, a `:line:column` tail) is one token.
    if word.contains('/') {
        return "<path>".into();
    }
    let mut out = String::new();
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_alphanumeric() {
            out.push(c);
            continue;
        }
        let mut run = String::from(c);
        while let Some(n) = chars.peek().copied().filter(char::is_ascii_alphanumeric) {
            run.push(n);
            chars.next();
        }
        let digits = run.chars().any(|c| c.is_ascii_digit());
        if digits && run.len() >= 7 && run.chars().all(|c| c.is_ascii_hexdigit()) {
            out.push_str("<hash>");
            continue;
        }
        let mut last_digit = false;
        for c in run.chars() {
            if c.is_ascii_digit() {
                if !last_digit {
                    out.push('#');
                }
                last_digit = true;
            } else {
                out.push(c);
                last_digit = false;
            }
        }
    }
    out
}

/// `line` with paths, numbers, hashes and timestamps masked.
pub fn mask(line: &str) -> String {
    line.split_whitespace()
        .map(mask_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The failures grouped by cause, in the order each cause first appears among the sorted names.
/// A failure with no output is a cause of its own.
pub fn group(failures: &[Failure]) -> Vec<Cause> {
    let mut sorted: Vec<&Failure> = failures.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out: Vec<Cause> = vec![];
    for f in sorted {
        let line = first_failing_line(&f.log);
        let key = if line.is_empty() {
            format!("no output: {}", f.name)
        } else {
            mask(line)
        };
        match out.iter_mut().find(|c| c.key == key) {
            Some(c) => {
                if !c.names.contains(&f.name) {
                    c.names.push(f.name.clone());
                }
            }
            None => out.push(Cause {
                key,
                line: line.to_string(),
                names: vec![f.name.clone()],
                log: f.log.clone(),
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, log: &str) -> Failure {
        Failure {
            name: name.into(),
            log: log.into(),
        }
    }

    #[test]
    fn paths_numbers_hashes_and_timestamps_are_masked() {
        let a = "error: 3 of 9 at /tmp/a/x.rs:12:5 commit 0ae06574e8 2026-12-22T10:01:02Z";
        let b = "error: 14 of 90 at /var/b/y.rs:1:1 commit ffee1234abcd 2027-01-03T23:59:59Z";
        assert_eq!(mask(a), mask(b));
        assert_ne!(mask("error: no socket"), mask("error: no database"));
    }

    #[test]
    fn the_first_failing_line_is_taken_and_else_the_last_line() {
        assert_eq!(
            first_failing_line("ok\n  Error: boom\nerror: later\n"),
            "Error: boom"
        );
        assert_eq!(first_failing_line("one\ntwo\n\n"), "two");
        assert_eq!(first_failing_line(""), "");
    }

    /// The tail of #4747: passing summaries come before the failure.
    #[test]
    fn a_passing_summary_is_not_the_first_failing_line() {
        let log = "...........................\n\
            test result: ok. 27 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\
            PASS s2100 failover\n\
            running 16 tests\n\
            no_suite_command_runs_a_script_by_a_bare_path --- FAILED\n";
        assert_eq!(
            first_failing_line(log),
            "no_suite_command_runs_a_script_by_a_bare_path --- FAILED"
        );
        assert!(!reports_no_failure(
            "test result: FAILED. 5 passed; 10 failed"
        ));
        assert!(reports_no_failure(
            "    | test result: ok. 4 passed; 0 failed"
        ));
    }

    #[test]
    fn one_cause_holds_every_script_and_silent_ones_stand_alone() {
        let g = group(&[
            f("s2", "error: port 5001 taken"),
            f("s1", "error: port 4002 taken"),
            f("s3", "error: no socket"),
            f("s4", ""),
            f("s5", ""),
        ]);
        let names: Vec<&[String]> = g.iter().map(|c| c.names.as_slice()).collect();
        assert_eq!(g.len(), 4, "{names:?}");
        assert_eq!(g[0].names, ["s1", "s2"]);
        assert_eq!(g[0].line, "error: port 4002 taken");
    }
}
