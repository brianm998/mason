// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason hook edit-snapshot` and `mason hook edit-check` (s1427, decision 1417). The
//! first, before an edit, keeps the file as it was. The second, after it, runs the
//! project's parse-only command on both versions and tells the agent only the errors the
//! edit added.
//!
//! Both fail open and stay silent: no policy, no snapshot, a missing tool, a command
//! over its time box or output with no error lines says nothing. Nothing is reverted.

use mason_adapter_api::editcheck::{EditCheck, Policy, PLACEHOLDER};
use mason_core::ci_schedule::path_matches;
use mason_platform::process::{signal_group, spawn_group, Signal};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long one run of the command may take.
pub const TIME_BOX: Duration = Duration::from_secs(2);
/// Lines shown on each side of an error's line.
const CONTEXT: usize = 2;
/// Errors reported for one edit; the rest are counted.
const SHOWN: usize = 5;
/// How much of a command's output is read.
const MAX_OUTPUT: u64 = 1 << 20;

/// A started command.
pub trait Running {
    /// Its output (stdout and stderr) once it has exited; `None` while it runs.
    fn poll(&mut self) -> io::Result<Option<String>>;
    /// Stop it and everything it started.
    fn kill(&mut self);
}

pub trait Runner {
    /// Start `argv` in `cwd`; it may write its output into `scratch`.
    fn start(&self, argv: &[String], cwd: &Path, scratch: &Path) -> io::Result<Box<dyn Running>>;
}

/// The commands as real processes. Output goes to a file, so a grandchild left holding
/// it cannot keep the hook waiting.
struct Processes;

struct Process {
    child: std::process::Child,
    output: PathBuf,
}

impl Runner for Processes {
    fn start(&self, argv: &[String], cwd: &Path, scratch: &Path) -> io::Result<Box<dyn Running>> {
        let (program, args) = argv.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        let output = scratch.join("output");
        let file = std::fs::File::create(&output)?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file);
        let child = spawn_group(&mut cmd)?;
        Ok(Box::new(Process { child, output }))
    }
}

impl Running for Process {
    fn poll(&mut self) -> io::Result<Option<String>> {
        if self.child.try_wait()?.is_none() {
            return Ok(None);
        }
        let mut bytes = vec![];
        std::fs::File::open(&self.output)?
            .take(MAX_OUTPUT)
            .read_to_end(&mut bytes)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn kill(&mut self) {
        let _ = signal_group(self.child.id(), Signal::Kill);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One error a command reported in the file it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Found {
    /// Without the file, line or column: what two runs are compared by.
    message: String,
    line: usize,
    column: usize,
}

/// `<path>:<line>:<column>`, as both compilers write a place.
fn place(s: &str) -> Option<(&str, usize, usize)> {
    let mut parts = s.rsplitn(3, ':');
    let column = parts.next()?.trim().parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    Some((parts.next()?, line, column))
}

/// The errors in `output` about `file`. Anything else (formatting differences, warnings,
/// notes, errors about other files) is not one.
fn errors(language: &str, output: &str, file: &Path) -> Vec<Found> {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // Compilers may name the file through a resolved link, so only its end is compared:
    // the scratch directory it is in and its name.
    let tail: PathBuf = file
        .parent()
        .and_then(Path::file_name)
        .into_iter()
        .chain([name.as_ref()])
        .collect();
    let ours = |p: &str| Path::new(p).ends_with(&tail);
    let dir = file.parent().map(|d| d.display().to_string());
    // A message that quotes the path must read the same for both versions.
    let plain = |m: &str| match &dir {
        Some(d) if !d.is_empty() => m.replace(d.as_str(), ""),
        _ => m.to_string(),
    };
    let mut found = vec![];
    match language {
        // `error[E0765]: message`, then ` --> path:line:column`.
        "rust" => {
            let mut message: Option<&str> = None;
            for line in output.lines() {
                if line.starts_with("error:") || line.starts_with("error[") {
                    // `error[internal]` is rustfmt about its own formatting.
                    message = Some(line).filter(|l| !l.starts_with("error[internal]"));
                } else if let Some(at) = line.trim_start().strip_prefix("--> ") {
                    if let (Some(m), Some((p, line, column))) = (message.take(), place(at)) {
                        if ours(p) {
                            found.push(Found {
                                message: plain(m),
                                line,
                                column,
                            });
                        }
                    }
                }
            }
        }
        // `path:line:column: error: message`.
        "swift" => {
            for line in output.lines() {
                let Some((at, m)) = line.split_once(": error: ") else {
                    continue;
                };
                if let Some((p, line, column)) = place(at) {
                    if ours(p) {
                        found.push(Found {
                            message: format!("error: {}", plain(m)),
                            line,
                            column,
                        });
                    }
                }
            }
        }
        _ => {}
    }
    found
}

/// The errors of `after` that `before` did not have, counted: an error that only moved
/// to another line is the same error. Among equal messages, one whose source line is
/// unchanged is taken to be the old one.
fn added(before: &[Found], before_text: &str, after: Vec<Found>, after_text: &str) -> Vec<Found> {
    let source = |text: &str, line: usize| {
        let at = line.checked_sub(1);
        at.and_then(|i| text.lines().nth(i))
            .map(|l| l.trim().to_string())
    };
    let mut old: Vec<Option<&Found>> = before.iter().map(Some).collect();
    let mut left: Vec<Option<Found>> = after.into_iter().map(Some).collect();
    for same_source in [true, false] {
        for new in &mut left {
            let Some(n) = new else { continue };
            let matched = old.iter_mut().find(|o| {
                o.is_some_and(|o| {
                    o.message == n.message
                        && (!same_source
                            || source(before_text, o.line) == source(after_text, n.line))
                })
            });
            if let Some(o) = matched {
                *o = None;
                *new = None;
            }
        }
    }
    left.into_iter().flatten().collect()
}

/// One run under the time box. `None`: it could not be run or did not finish, so there
/// is nothing to say.
fn run(
    runner: &dyn Runner,
    check: &EditCheck,
    file: &Path,
    cwd: &Path,
    limit: Duration,
) -> Option<Vec<Found>> {
    let path = file.display().to_string();
    let argv: Vec<String> = check
        .command
        .iter()
        .map(|a| a.replace(PLACEHOLDER, &path))
        .collect();
    let mut running = runner.start(&argv, cwd, file.parent()?).ok()?;
    let started = Instant::now();
    loop {
        match running.poll() {
            Ok(Some(output)) => return Some(errors(&check.language, &output, file)),
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                running.kill();
                return None;
            }
        }
    }
}

/// The file an `Edit`, `Write` or `MultiEdit` call names, the check for it, its path in
/// the worktree, and where this session keeps its two versions.
struct Target<'a> {
    file: PathBuf,
    relative: String,
    check: &'a EditCheck,
    scratch: PathBuf,
}

fn read_policy(path: &Path) -> Option<Policy> {
    let text = std::fs::read_to_string(path).ok()?;
    Policy::from_json(&serde_json::from_str(&text).ok()?)
}

fn target<'a>(input: &str, policy: &'a Policy, policy_file: &Path) -> Option<Target<'a>> {
    let v: Value = serde_json::from_str(input).ok()?;
    if !matches!(v["tool_name"].as_str()?, "Edit" | "Write" | "MultiEdit") {
        return None;
    }
    let file = PathBuf::from(v["tool_input"]["file_path"].as_str()?);
    let file = match v["cwd"].as_str() {
        Some(cwd) if file.is_relative() => Path::new(cwd).join(file),
        _ => file,
    };
    // A new file cannot be resolved itself, so its nearest existing directory is.
    let resolve = |p: &Path| {
        p.ancestors()
            .find_map(|a| {
                let real = std::fs::canonicalize(a).ok()?;
                Some(real.join(p.strip_prefix(a).ok()?))
            })
            .unwrap_or_else(|| p.to_path_buf())
    };
    let relative = resolve(&file)
        .strip_prefix(resolve(&policy.worktree))
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?
        .join("/");
    let check = policy
        .checks
        .iter()
        .find(|c| path_matches(&relative, &c.globs))?;
    // Beside the policy, in the session's own directory.
    let scratch = policy_file
        .parent()?
        .join("edit-check")
        .join(mason_definition::model::hash(&relative));
    Some(Target {
        file,
        relative,
        check,
        scratch,
    })
}

/// Keep the file as it is before the edit, or the fact that there is none.
pub fn hook_snapshot(input: &str, policy_file: &Path) {
    let Some(policy) = read_policy(policy_file) else {
        return;
    };
    let Some(t) = target(input, &policy, policy_file) else {
        return;
    };
    // An earlier call's snapshot must never pass for this one's.
    let _ = std::fs::remove_dir_all(&t.scratch);
    let Some(name) = t.file.file_name() else {
        return;
    };
    let before = t.scratch.join("before");
    if std::fs::create_dir_all(&before).is_err() {
        return;
    }
    let kept = match std::fs::read(&t.file) {
        Ok(bytes) => std::fs::write(before.join(name), bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::write(t.scratch.join("absent"), "")
        }
        Err(e) => Err(e),
    };
    if kept.is_err() {
        let _ = std::fs::remove_dir_all(&t.scratch);
    }
}

/// The `PostToolUse` answer for an edit that added errors; `None` for everything else.
pub fn hook_check(input: &str, policy_file: &Path) -> Option<Value> {
    check_with(input, policy_file, &Processes, TIME_BOX)
}

fn check_with(
    input: &str,
    policy_file: &Path,
    runner: &dyn Runner,
    limit: Duration,
) -> Option<Value> {
    let policy = read_policy(policy_file)?;
    let t = target(input, &policy, policy_file)?;
    let report = report(&t, &policy.worktree, runner, limit);
    let _ = std::fs::remove_dir_all(&t.scratch);
    Some(json!({"hookSpecificOutput": {
        "hookEventName": "PostToolUse",
        "additionalContext": report?,
    }}))
}

fn report(t: &Target<'_>, cwd: &Path, runner: &dyn Runner, limit: Duration) -> Option<String> {
    let name = t.file.file_name()?;
    let before = t.scratch.join("before").join(name);
    let existed = before.is_file();
    // No snapshot: the old errors are unknown, so none can be called new.
    if !existed && !t.scratch.join("absent").is_file() {
        return None;
    }
    // Both versions are checked from like places, so what the command says about
    // their surroundings (a module file that is not beside them) is the same for both.
    let after = t.scratch.join("after").join(name);
    std::fs::create_dir_all(after.parent()?).ok()?;
    let bytes = std::fs::read(&t.file).ok()?;
    std::fs::write(&after, &bytes).ok()?;
    let now = run(runner, t.check, &after, cwd, limit)?;
    if now.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    let (old, old_text) = if existed {
        let old = run(runner, t.check, &before, cwd, limit)?;
        let bytes = std::fs::read(&before).ok()?;
        (old, String::from_utf8_lossy(&bytes).into_owned())
    } else {
        (vec![], String::new())
    };
    let new = added(&old, &old_text, now, &text);
    if new.is_empty() {
        return None;
    }
    let mut out = format!(
        "MASON: this edit added {} parse error(s) to {} (errors it already had are left out):\n",
        new.len(),
        t.relative
    );
    let lines: Vec<&str> = text.lines().collect();
    for e in new.iter().take(SHOWN) {
        out.push_str(&format!(
            "\n{}:{}:{}: {}\n",
            t.relative, e.line, e.column, e.message
        ));
        let first = e.line.saturating_sub(CONTEXT).max(1);
        let last = e.line.saturating_add(CONTEXT).min(lines.len());
        for n in first..=last {
            let mark = if n == e.line { '>' } else { ' ' };
            let line: String = lines[n - 1].chars().take(200).collect();
            out.push_str(&format!("{mark} {n:>5} | {line}\n"));
        }
    }
    if new.len() > SHOWN {
        out.push_str(&format!("\n...and {} more.\n", new.len() - SHOWN));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// What the fake command does when run on one version of the file.
    #[derive(Clone)]
    enum Does {
        /// Print one error for every line holding `E<n>`, naming the file it was given.
        Parse,
        Print(&'static str),
        Hang,
        Missing,
    }

    struct Fake {
        does: Does,
        killed: Rc<Cell<u32>>,
        ran: RefCell<Vec<String>>,
    }

    struct FakeRunning {
        output: Option<String>,
        killed: Rc<Cell<u32>>,
    }

    impl Running for FakeRunning {
        fn poll(&mut self) -> io::Result<Option<String>> {
            Ok(self.output.clone())
        }
        fn kill(&mut self) {
            self.killed.set(self.killed.get() + 1);
        }
    }

    impl Runner for Fake {
        fn start(&self, argv: &[String], _: &Path, _: &Path) -> io::Result<Box<dyn Running>> {
            let file = argv.last().unwrap().clone();
            self.ran.borrow_mut().push(file.clone());
            let output = match &self.does {
                Does::Missing => return Err(io::ErrorKind::NotFound.into()),
                Does::Hang => None,
                Does::Print(s) => Some(s.to_string()),
                Does::Parse => {
                    let text = std::fs::read_to_string(&file)?;
                    let mut out = String::new();
                    for (i, line) in text.lines().enumerate() {
                        for word in line.split_whitespace().filter(|w| w.starts_with('E')) {
                            out.push_str(&format!(
                                "error: bad {word}\n --> {file}:{}:1\n  |\n\n",
                                i + 1
                            ));
                        }
                    }
                    Some(out)
                }
            };
            Ok(Box::new(FakeRunning {
                output,
                killed: self.killed.clone(),
            }))
        }
    }

    fn fake(does: Does) -> Fake {
        Fake {
            does,
            killed: Rc::default(),
            ran: RefCell::default(),
        }
    }

    struct Session {
        _dir: tempfile::TempDir,
        worktree: PathBuf,
        policy: PathBuf,
    }

    fn session() -> Session {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        let policy = dir.path().join("edit_check.json");
        let content = Policy {
            worktree: worktree.clone(),
            checks: vec![EditCheck {
                language: "rust".into(),
                globs: vec!["**/*.rs".into()],
                command: vec!["check".into(), PLACEHOLDER.into()],
            }],
        };
        std::fs::write(&policy, content.to_json().to_string()).unwrap();
        Session {
            _dir: dir,
            worktree,
            policy,
        }
    }

    impl Session {
        fn input(&self, file: &str) -> String {
            json!({"tool_name": "Write", "tool_input":
                {"file_path": self.worktree.join(file).display().to_string()}})
            .to_string()
        }

        /// Snapshot, write `after`, check.
        fn edit(&self, before: Option<&str>, after: &str, runner: &Fake) -> Option<String> {
            let file = self.worktree.join("src/a.rs");
            match before {
                Some(b) => std::fs::write(&file, b).unwrap(),
                None => {
                    let _ = std::fs::remove_file(&file);
                }
            }
            let input = self.input("src/a.rs");
            hook_snapshot(&input, &self.policy);
            std::fs::write(&file, after).unwrap();
            let out = check_with(&input, &self.policy, runner, Duration::ZERO)?;
            let out = &out["hookSpecificOutput"];
            assert_eq!(out["hookEventName"], "PostToolUse");
            Some(out["additionalContext"].as_str().unwrap().to_string())
        }
    }

    #[test]
    fn a_new_syntax_error_is_reported_with_its_place_and_context() {
        let s = session();
        let out = s
            .edit(
                Some("one\ntwo\nthree\nfour\nfive\nsix\n"),
                "one\ntwo\nthree\nfour E1\nfive\nsix\nseven\n",
                &fake(Does::Parse),
            )
            .unwrap();
        assert_eq!(
            out,
            "MASON: this edit added 1 parse error(s) to src/a.rs (errors it already had are \
             left out):\n\nsrc/a.rs:4:1: error: bad E1\n      2 | two\n      3 | three\n\
             >     4 | four E1\n      5 | five\n      6 | six\n"
        );
    }

    #[test]
    fn errors_already_there_are_left_out_even_when_they_move() {
        let s = session();
        let runner = fake(Does::Parse);
        let out = s.edit(Some("x E1\n"), "x E1\ny E2\n", &runner).unwrap();
        assert!(out.contains("added 1 parse error"), "{out}");
        assert!(out.contains("src/a.rs:2:1: error: bad E2"), "{out}");
        assert!(!out.contains("error: bad E1"), "{out}");
        assert_eq!(s.edit(Some("x E1\n"), "\n\nx E1\n", &runner), None);
        assert_eq!(s.edit(Some("x E1\ny\n"), "y\n", &runner), None);
    }

    #[test]
    fn of_two_equal_messages_the_added_one_is_named() {
        let s = session();
        let out = s
            .edit(Some("old E1\n"), "new E1\nold E1\n", &fake(Does::Parse))
            .unwrap();
        assert!(out.contains("src/a.rs:1:1:"), "{out}");
        assert!(!out.contains("src/a.rs:2:1:"), "{out}");
    }

    #[test]
    fn every_error_of_a_new_file_is_new_and_a_clean_edit_runs_once() {
        let s = session();
        let runner = fake(Does::Parse);
        let out = s.edit(None, "a E1\n", &runner).unwrap();
        assert!(out.contains("error: bad E1"), "{out}");
        assert_eq!(runner.ran.borrow().len(), 1);
        assert_eq!(s.edit(Some("a E1\n"), "a\n", &runner), None);
        assert_eq!(runner.ran.borrow().len(), 2, "nothing to subtract from");
    }

    #[test]
    fn a_command_over_its_time_box_is_killed_and_says_nothing() {
        let s = session();
        let runner = fake(Does::Hang);
        assert_eq!(s.edit(Some("a\n"), "a E1\n", &runner), None);
        assert_eq!(runner.killed.get(), 1);
    }

    #[test]
    fn a_missing_tool_or_output_without_errors_is_silent() {
        let s = session();
        assert_eq!(s.edit(Some("a\n"), "b\n", &fake(Does::Missing)), None);
        let noise = "Diff in a.rs:1:\n-fn  f() {}\n+fn f() {}\n\
                     Error writing files: failed to resolve mod `x`: gone\n\
                     warning: odd\n --> a.rs:1:1\n";
        assert_eq!(s.edit(Some("a\n"), "b\n", &fake(Does::Print(noise))), None);
        // The real runner, with a program that is not there.
        let input = s.input("src/a.rs");
        hook_snapshot(&input, &s.policy);
        let mut policy = read_policy(&s.policy).unwrap();
        policy.checks[0].command[0] = "mason-no-such-checker".into();
        std::fs::write(&s.policy, policy.to_json().to_string()).unwrap();
        assert_eq!(hook_check(&input, &s.policy), None);
    }

    #[test]
    fn only_matching_files_in_the_worktree_with_a_snapshot_are_checked() {
        let s = session();
        let runner = fake(Does::Print("never"));
        let check = |input: &str| check_with(input, &s.policy, &runner, Duration::ZERO);
        std::fs::write(s.worktree.join("notes.md"), "E1\n").unwrap();
        std::fs::write(s.worktree.join("src/a.rs"), "E1\n").unwrap();
        let outside = s.worktree.parent().unwrap().join("b.rs");
        std::fs::write(&outside, "E1\n").unwrap();
        for file in ["notes.md", "../b.rs"] {
            let input = s.input(file);
            hook_snapshot(&input, &s.policy);
            assert_eq!(check(&input), None);
        }
        // No snapshot was taken.
        assert_eq!(check(&s.input("src/a.rs")), None);
        assert_eq!(check("not json"), None);
        assert!(runner.ran.borrow().is_empty());
    }

    #[test]
    fn swift_errors_are_read_and_notes_are_not() {
        let file = Path::new("/s/after/d.swift");
        let out = "/s/after/d.swift:4:1: error: expected ')' in expression list\n\
                   1 | fn f( {\n  |     `- note: to match this opening '('\n\
                   /s/after/d.swift:1:3: warning: unused\n\
                   /s/after/other.swift:1:3: error: elsewhere\n";
        assert_eq!(
            errors("swift", out, file),
            [Found {
                message: "error: expected ')' in expression list".into(),
                line: 4,
                column: 1
            }]
        );
    }
}
