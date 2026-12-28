// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason schedule run` on a real `masond` with the real CLI: the daemon starts the job and
//! answers at once, the CLI follows it to its end, and the job does not depend on the CLI. Each
//! job here blocks until the test releases it, so a daemon that answered only when the job ended
//! would never print the line the test waits for first.

use crate::support::*;
use serde_json::json;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

const NAME: &str = "scratch/cmd";

/// A daemon whose `cmd` schedule touches `started`, waits for `release`, touches `done` and
/// exits with `exit`.
struct World {
    // Dropped first: the daemon stops before its directories go.
    _m: Masond,
    s: Scratch,
    dir: tempfile::TempDir,
}

impl World {
    fn new(exit: i32, env: &[(&str, &str)]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display();
        // It ends by itself if the test goes away with its directory.
        let command = format!(
            "touch {at}/started; while [ -d {at} ] && [ ! -e {at}/release ]; do sleep 0.1; done; \
             touch {at}/done; exit {exit}"
        );
        let s = Scratch::new("true", json!({"steps": {}}));
        s.write_project(
            "scratch",
            "true",
            &format!(
                "\n[schedule.cmd]\nkind = \"command\"\nevery = \"1h\"\ncommand = {command:?}\n"
            ),
        );
        let mut m = s.masond(&[], env);
        s.wait_daemon(&mut m);
        World { _m: m, s, dir }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn release(&self) {
        std::fs::write(self.file("release"), "").unwrap();
    }

    fn cli(&self) -> Cli {
        Cli::start(&self.s.data_dir, &self.s.config_dir)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::write(self.file("release"), "");
    }
}

/// `mason schedule run scratch/cmd`, its output read line by line as it comes.
struct Cli {
    child: Child,
    lines: Receiver<String>,
    said: Vec<String>,
}

impl Cli {
    fn start(data: &Path, config: &Path) -> Cli {
        let mut child = Command::new(bin("mason-pipeline", "mason"))
            .arg("--data-dir")
            .arg(data)
            .arg("--config-dir")
            .arg(config)
            .args(["schedule", "run", NAME])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mason runs");
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Cli {
            child,
            lines,
            said: vec![],
        }
    }

    /// Read until a line holds `what`. Gives up rather than hang the run.
    fn read_until(&mut self, what: &str) {
        wait_for(&format!("mason to print {what:?}"), 90, || {
            let over = self.child.try_wait().unwrap().is_some();
            self.said.extend(self.lines.try_iter());
            over || self.said.iter().any(|l| l.contains(what))
        });
        // A command that has ended has nothing more to send than what is on its way.
        if !self.said.iter().any(|l| l.contains(what)) {
            self.said.extend(self.lines.iter());
        }
        let said = self.said.join("\n");
        assert!(said.contains(what), "mason never printed {what:?}: {said}");
    }

    /// Wait for the command to end: its exit code and everything it printed.
    fn end(mut self) -> (i32, String) {
        wait_for("mason to exit", 90, || {
            self.child.try_wait().unwrap().is_some()
        });
        let code = self.child.wait().unwrap().code().unwrap_or(-1);
        let mut said = self.said;
        said.extend(self.lines.iter());
        let mut err = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        (code, format!("{}\n{err}", said.join("\n")))
    }
}

#[test]
fn the_run_starts_at_once_a_second_is_refused_and_a_failing_job_fails_the_command() {
    let w = World::new(3, &[]);
    let mut first = w.cli();
    first.read_until("started scratch/cmd");
    wait_for("the job to start", 60, || w.file("started").exists());

    let (code, said) = w.cli().end();
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("scratch/cmd, started "), "{said}");
    assert!(said.contains(" ago, is already running"), "{said}");
    let list = w.s.mason_ok(&["schedule", "list"]);
    assert!(list.contains("[running "), "{list}");
    let unknown = w.s.mason(&["schedule", "run", "scratch/nope"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no schedule"));

    w.release();
    let (code, said) = first.end();
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("scratch/cmd failed after "), "{said}");
    assert!(said.contains("failed: exit 3"), "{said}");
    assert!(said.contains("scratch-cmd.log"), "{said}");
}

#[test]
fn interrupting_the_command_does_not_stop_the_job() {
    let w = World::new(0, &[]);
    let mut cli = w.cli();
    cli.read_until("started scratch/cmd");
    wait_for("the job to start", 60, || w.file("started").exists());
    cli.child.kill().unwrap();
    cli.child.wait().unwrap();
    assert!(!w.file("done").exists());

    w.release();
    wait_for("the job to end", 90, || {
        let list = w.s.mason_ok(&["schedule", "list"]);
        w.file("done").exists() && list.contains("ok in ") && !list.contains("[running ")
    });
}

#[test]
fn a_job_that_panics_fails_the_command_and_leaves_no_claim() {
    let w = World::new(0, &[("MASON_PANIC_AT", "schedule-job")]);
    w.release();
    let (code, said) = w.cli().end();
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("the job panicked"), "{said}");
    // The panic point fires once: the next run is accepted and does its work.
    let (code, said) = w.cli().end();
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("scratch/cmd finished after "), "{said}");
    assert!(said.contains(": ok in "), "{said}");
}
