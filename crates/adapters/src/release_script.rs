// SPDX-License-Identifier: GPL-3.0-or-later

//! The `script` release provider (task 1688, decision 1676): a project's own release
//! script becomes a train without being rewritten.
//!
//! The script runs in a dedicated clone under `<data>/releases/<project>/clone`, checked
//! out at the build's sha, never in the project path or a task worktree. Its
//! `::release-step` lines become steps, everything else goes to the log, and its exit
//! code maps to an outcome through the train's table. A run leaves files in
//! `<data>/releases/<project>/<tag>/`: `run.json` (pid, status, exit code), `steps.jsonl`
//! (a step is appended only when its state changes, so a `watch` replay adds nothing),
//! `log.txt` and `outcome.json` (written once).

use mason_adapter_api::release_provider::*;
use mason_adapter_api::release_script::{evidence_for, parse_marker, ExitTable, MarkerState};
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_platform::process::{self, Signal};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Run directories this process supervises right now. Between the child's exit and the
/// supervisor's last write the files still say "running" and the pid is gone; this keeps
/// `resume` from starting a second `watch` in that gap.
static LIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn invalid(m: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::Invalid, m)
}
fn io_err(what: &str, e: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorKind::Unavailable, format!("{what}: {e}"))
}

pub struct ScriptRelease {
    /// The train's command; `{version}`, `{build}`, `{tag}` and `{sha}` are substituted.
    pub command: String,
    /// Resumes an interrupted run; `{tag}` (and the others) are substituted.
    pub watch: String,
    /// The command a dry run runs, with every store upload skipped (`[release]
    /// dry_run_command`). None: the train has no safe dry run.
    pub dry_run_command: Option<String>,
    pub table: ExitTable,
    /// `<data>/releases/<project>`.
    pub root: PathBuf,
    /// Where the clone comes from the first time: the project's remote, else its path.
    pub source: String,
    /// The project's remote; the clone's `origin` points at it so the script can push tags.
    pub remote: Option<String>,
    /// Passed on to the script (it pushes tags); normally from the daemon's environment.
    pub ssh_auth_sock: Option<String>,
}

impl ScriptRelease {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        project: &str,
        command: String,
        watch: String,
        table: ExitTable,
        releases_dir: &Path,
        project_path: &Path,
        remote: Option<String>,
    ) -> ScriptRelease {
        ScriptRelease {
            command,
            watch,
            dry_run_command: None,
            table,
            root: releases_dir.join(project),
            source: remote
                .clone()
                .unwrap_or_else(|| project_path.display().to_string()),
            remote,
            ssh_auth_sock: std::env::var("SSH_AUTH_SOCK").ok(),
        }
    }

    fn clone_dir(&self) -> PathBuf {
        self.root.join("clone")
    }

    fn run_dir(&self, tag: &str) -> Result<PathBuf, ApiError> {
        let ok = !tag.is_empty()
            && !tag.starts_with(['-', '.'])
            && tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c));
        if !ok {
            return Err(invalid(format!("tag {tag:?} is not a safe directory name")));
        }
        Ok(self.root.join(tag))
    }

    fn check(&self, r: &ReleaseRef) -> Result<(), ApiError> {
        let word = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
        };
        if !word(&r.version) || !word(&r.tag) || !r.sha.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(invalid(
                "version, tag or sha has characters a command may not carry",
            ));
        }
        if r.sha.is_empty() {
            return Err(invalid("a release needs a sha"));
        }
        self.run_dir(&r.tag).map(|_| ())
    }

    fn expand(&self, cmd: &str, r: &ReleaseRef) -> String {
        cmd.replace("{version}", &r.version)
            .replace("{build}", &r.build.to_string())
            .replace("{tag}", &r.tag)
            .replace("{sha}", &r.sha)
    }

    /// The release clone, at `sha`: cloned once, then cleaned, fetched and checked out.
    fn prepare_clone(&self, sha: &str) -> Result<PathBuf, ApiError> {
        let dir = self.clone_dir();
        let git = |args: &[&str], cwd: &Path| {
            Command::new("git")
                .args(args)
                .current_dir(cwd)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| io_err("git", e))
        };
        if !dir.join(".git").exists() {
            fs::create_dir_all(&self.root).map_err(|e| io_err("create release dir", e))?;
            let o = git(&["clone", "--quiet", &self.source, "clone"], &self.root)?;
            if !o.status.success() {
                return Err(io_err("git clone", String::from_utf8_lossy(&o.stderr)));
            }
        }
        if let Some(r) = &self.remote {
            git(&["remote", "set-url", "origin", r], &dir)?;
        }
        // Offline is fine when the sha is already here; the checkout says if it is not.
        let _ = git(&["fetch", "--quiet", "--tags", "origin"], &dir);
        let _ = git(&["clean", "-fdxq"], &dir);
        let o = git(&["checkout", "--quiet", "--force", "--detach", sha], &dir)?;
        if !o.status.success() {
            return Err(ApiError::new(
                ErrorKind::NotFound,
                format!("sha {sha}: {}", String::from_utf8_lossy(&o.stderr).trim()),
            ));
        }
        let _ = git(&["clean", "-fdxq"], &dir);
        Ok(dir)
    }

    fn read_json(path: &Path) -> Option<Value> {
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    }

    fn write_run(dir: &Path, v: &Value) -> Result<(), ApiError> {
        let tmp = dir.join("run.json.tmp");
        fs::write(&tmp, v.to_string()).map_err(|e| io_err("write run.json", e))?;
        fs::rename(&tmp, dir.join("run.json")).map_err(|e| io_err("write run.json", e))
    }

    /// Start `cmdline` in the clone and supervise it on a thread.
    fn launch(&self, dir: &Path, r: &ReleaseRef, cmdline: &str) -> Result<(), ApiError> {
        let clone = self.prepare_clone(&r.sha)?;
        let mut c =
            mason_platform::shell::shell_command(cmdline).map_err(|e| io_err("shell", e))?;
        c.current_dir(&clone)
            .env("MASON_RELEASE_VERSION", &r.version)
            .env("MASON_RELEASE_BUILD", r.build.to_string())
            .env("MASON_RELEASE_TAG", &r.tag)
            .env("MASON_RELEASE_SHA", &r.sha)
            .env("MASON_RELEASE_STEPS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(s) = &self.ssh_auth_sock {
            c.env("SSH_AUTH_SOCK", s);
        }
        let key = dir.display().to_string();
        LIVE.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(key.clone());
        let mut child = match process::spawn_group(&mut c) {
            Ok(ch) => ch,
            Err(e) => {
                LIVE.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|k| *k != key);
                return Err(io_err("start the release script", e));
            }
        };
        let pid = child.id();
        let run = json!({
            "status": "running", "pid": pid, "pgid": pid, "cmd": cmdline,
            "version": r.version, "build": r.build, "sha": r.sha, "tag": r.tag,
        });
        if let Err(e) = Self::write_run(dir, &run) {
            let _ = process::signal_group(pid, Signal::Kill);
            let _ = child.wait();
            LIVE.lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|k| *k != key);
            return Err(e);
        }
        let out = child.stdout.take();
        let err = child.stderr.take();
        let dir = dir.to_path_buf();
        let table = self.table.clone();
        std::thread::spawn(move || {
            let lock = Arc::new(Mutex::new(()));
            let readers: Vec<_> = [
                out.map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
                err.map(|e| Box::new(e) as _),
            ]
            .into_iter()
            .flatten()
            .map(|rd| {
                let (d, l) = (dir.clone(), lock.clone());
                std::thread::spawn(move || pump(rd, &d, &l))
            })
            .collect();
            let status = child.wait();
            for h in readers {
                let _ = h.join();
            }
            finish(&dir, &table, status.ok());
            LIVE.lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|k| *k != key);
        });
        Ok(())
    }

    fn steps(dir: &Path) -> Vec<(String, MarkerState)> {
        let mut out: Vec<(String, MarkerState)> = Vec::new();
        for l in fs::read_to_string(dir.join("steps.jsonl"))
            .unwrap_or_default()
            .lines()
        {
            let Ok(v) = serde_json::from_str::<Value>(l) else {
                continue;
            };
            let (Some(n), Some(s)) = (
                v["name"].as_str(),
                v["state"].as_str().and_then(MarkerState::parse),
            ) else {
                continue;
            };
            match out.iter_mut().find(|(x, _)| x == n) {
                Some(e) => e.1 = s,
                None => out.push((n.to_string(), s)),
            }
        }
        out
    }

    fn upload_started(dir: &Path) -> bool {
        Self::steps(dir).iter().any(|(n, _)| n == "destinations")
    }

    fn live(dir: &Path) -> bool {
        let k = dir.display().to_string();
        LIVE.lock().unwrap_or_else(|e| e.into_inner()).contains(&k)
    }

    /// The run's state from its files: `None` when there is no such run.
    fn state(dir: &Path) -> Option<(String, Option<i32>)> {
        let run = Self::read_json(&dir.join("run.json"))?;
        let status = run["status"].as_str()?.to_string();
        let code = run["code"].as_i64().map(|c| c as i32);
        if status == "running" && !Self::live(dir) {
            let alive = run["pid"]
                .as_u64()
                .is_some_and(|p| process::is_alive(p as u32));
            return Some((if alive { "running" } else { "killed" }.into(), None));
        }
        Some((status, code))
    }
}

/// Copy a pipe into the log; marker lines also become steps.
fn pump(rd: Box<dyn std::io::Read + Send>, dir: &Path, lock: &Mutex<()>) {
    let mut rd = std::io::BufReader::new(rd);
    let mut buf = Vec::new();
    while matches!(rd.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
        buf.clear();
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("log.txt"))
        {
            let _ = writeln!(f, "{line}");
        }
        if let Some(ev) = parse_marker(&line) {
            record_step(dir, &ev.name, ev.state, &ev.fields);
        }
    }
}

/// Append a step event unless it repeats the step's latest state.
fn record_step(dir: &Path, name: &str, state: MarkerState, fields: &[(String, String)]) {
    let same = ScriptRelease::steps(dir)
        .iter()
        .any(|(n, s)| n == name && *s == state);
    if same {
        return;
    }
    let f: serde_json::Map<String, Value> =
        fields.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    if let Ok(mut fh) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("steps.jsonl"))
    {
        let _ = writeln!(
            fh,
            "{}",
            json!({"name": name, "state": state.as_str(), "fields": f})
        );
    }
}

/// The child is gone: record how, and the outcome once. A death by signal is not
/// final (`watch` may resume it); a cancelled run stays cancelled.
fn finish(dir: &Path, table: &ExitTable, status: Option<std::process::ExitStatus>) {
    let Some(mut run) = ScriptRelease::read_json(&dir.join("run.json")) else {
        return;
    };
    let code = status.and_then(|s| s.code());
    let cancelled = run["status"] == "cancelled";
    let outcome = if cancelled {
        Some("cancelled".to_string())
    } else if let Some(c) = code {
        run["status"] = json!("exited");
        run["code"] = json!(c);
        Some(format!(
            "{:?}",
            classify(&evidence_for(
                Some(c),
                table,
                ScriptRelease::upload_started(dir)
            ))
            .unwrap_or(Outcome::Unconfirmed)
        ))
    } else {
        run["status"] = json!("killed");
        None
    };
    let _ = ScriptRelease::write_run(dir, &run);
    if let Some(o) = outcome {
        // `create_new`: the outcome is written once.
        if let Ok(mut f) = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join("outcome.json"))
        {
            let _ = write!(f, "{}", json!({"outcome": o, "code": code}));
        }
    }
}

impl ReleaseProvider for ScriptRelease {
    fn name(&self) -> &'static str {
        "script"
    }

    fn create_draft(&self, _r: &ReleaseRef) -> Result<Draft, ApiError> {
        Err(invalid(
            "the script provider has no drafts: the script makes whatever release it makes",
        ))
    }

    fn plan(&self, r: &ReleaseRef) -> Result<Plan, ApiError> {
        self.check(r)?;
        let mut missing = Vec::new();
        if self.command.trim().is_empty() {
            missing.push("release command".to_string());
        }
        if self.ssh_auth_sock.is_none() {
            missing.push("SSH_AUTH_SOCK (the script pushes tags)".to_string());
        }
        Ok(Plan {
            would_run: vec![self.expand(&self.command, r)],
            missing,
        })
    }

    fn start(&self, r: &ReleaseRef) -> Result<RunRef, ApiError> {
        self.check(r)?;
        let dir = self.run_dir(&r.tag)?;
        if dir.join("run.json").exists() {
            return Err(invalid(format!("{} already has a run; resume it", r.tag)));
        }
        fs::create_dir_all(&dir).map_err(|e| io_err("create run dir", e))?;
        self.launch(&dir, r, &self.expand(&self.command, r))?;
        Ok(RunRef(r.tag.clone()))
    }

    fn start_dry_run(&self, r: &ReleaseRef) -> Result<Option<RunRef>, ApiError> {
        let Some(cmd) = &self.dry_run_command else {
            return Ok(None);
        };
        self.check(r)?;
        let name = format!("dry-{}", r.tag);
        let dir = self.run_dir(&name)?;
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| io_err("create run dir", e))?;
        self.launch(&dir, r, &self.expand(cmd, r))?;
        Ok(Some(RunRef(name)))
    }

    fn locate(&self, tag: &str, sha: &str) -> Result<Option<RunRef>, ApiError> {
        let dir = self.run_dir(tag)?;
        Ok(Self::read_json(&dir.join("run.json"))
            .filter(|v| v["sha"] == sha)
            .map(|_| RunRef(tag.to_string())))
    }

    fn poll(&self, run: &RunRef) -> Result<RunSnapshot, ApiError> {
        let dir = self.run_dir(&run.0)?;
        let (status, code) =
            Self::state(&dir).ok_or_else(|| ApiError::new(ErrorKind::NotFound, "no such run"))?;
        let state = match status.as_str() {
            "running" => RunState::Running,
            "cancelled" => RunState::Cancelled,
            "exited"
                if code.and_then(|c| self.table.get(c))
                    == Some(mason_adapter_api::release_script::ScriptOutcome::Done) =>
            {
                RunState::Succeeded
            }
            _ => RunState::Failed,
        };
        let steps = Self::steps(&dir)
            .into_iter()
            .map(|(name, s)| StepState {
                name,
                state: match s {
                    MarkerState::Start => RunState::Running,
                    MarkerState::Fail => RunState::Failed,
                    // A skipped step did not fail the run (decision 1676).
                    MarkerState::Done | MarkerState::Skip => RunState::Succeeded,
                },
            })
            .collect();
        let tail: Vec<String> = fs::read_to_string(dir.join("log.txt"))
            .unwrap_or_default()
            .lines()
            .rev()
            .take(20)
            .map(String::from)
            .collect();
        let log_tail =
            (!tail.is_empty()).then(|| tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
        Ok(RunSnapshot {
            state,
            steps,
            jobs: Vec::new(),
            warnings: Vec::new(),
            log_tail,
        })
    }

    fn artifacts(&self, _run: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        Ok(Vec::new())
    }

    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        let dir = self.run_dir(&run.0)?;
        let (status, code) =
            Self::state(&dir).ok_or_else(|| ApiError::new(ErrorKind::NotFound, "no such run"))?;
        let up = Self::upload_started(&dir);
        let mut e = evidence_for(code, &self.table, up);
        match status.as_str() {
            "running" => e.run = RunEnd::Running,
            "cancelled" => e.run = RunEnd::Cancelled,
            "killed" => e.run = RunEnd::Unseen,
            _ => {}
        }
        Ok(e)
    }

    fn rerun_failed(&self, _run: &RunRef) -> Result<RunRef, ApiError> {
        Err(invalid(
            "a script train re-runs through its watch command (resume)",
        ))
    }

    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError> {
        let dir = self.run_dir(&run.0)?;
        let Some((status, _)) = Self::state(&dir) else {
            return Ok(false);
        };
        if status != "running" {
            return Ok(false);
        }
        let Some(mut v) = Self::read_json(&dir.join("run.json")) else {
            return Ok(false);
        };
        let Some(pgid) = v["pgid"].as_u64().map(|p| p as u32) else {
            return Ok(false);
        };
        v["status"] = json!("cancelled");
        Self::write_run(&dir, &v)?;
        let _ = process::signal_group(pgid, Signal::Term);
        let gone = |dir: &Path| !Self::live(dir) && !process::is_alive(pgid);
        if !process::wait_until(Duration::from_secs(5), || gone(&dir)) {
            let _ = process::signal_group(pgid, Signal::Kill);
            process::wait_until(Duration::from_secs(5), || gone(&dir));
        }
        Ok(true)
    }

    fn resume(&self, tag: &str) -> Result<Option<RunRef>, ApiError> {
        let dir = self.run_dir(tag)?;
        let Some((status, _)) = Self::state(&dir) else {
            return Ok(None);
        };
        let me = RunRef(tag.to_string());
        if status != "killed" {
            return Ok(Some(me));
        }
        let Some(v) = Self::read_json(&dir.join("run.json")) else {
            return Ok(None);
        };
        let r = ReleaseRef {
            version: v["version"].as_str().unwrap_or_default().into(),
            build: v["build"].as_u64().unwrap_or_default(),
            sha: v["sha"].as_str().unwrap_or_default().into(),
            tag: tag.into(),
        };
        self.check(&r)?;
        self.launch(&dir, &r, &self.expand(&self.watch, &r))?;
        Ok(Some(me))
    }

    fn visibility(&self, _tag: &str) -> Result<Visibility, ApiError> {
        Err(invalid(
            "a script train has no forge to ask; the host provider reports visibility",
        ))
    }

    fn delete_draft(&self, _tag: &str, _by: DeleteBy) -> Result<(), ApiError> {
        Err(invalid(
            "a script train has no forge; the host provider deletes drafts",
        ))
    }
}
