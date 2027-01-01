// SPDX-License-Identifier: GPL-3.0-or-later

//! A release job built on this Mac (task 4335, decision 4214), after GitHub lost it for want of
//! a runner. This file is release trust: it reads the signing credentials and starts the
//! owner's command with them.
//!
//! The recipe is in the machine's registration file only (`[release.local]`), never in a
//! repository. The command runs in a dedicated clone at the tag's sha. The values of
//! `env_file` go into that process's environment and nowhere else: the log is redacted of them,
//! and no event, record or reason carries the command's output.
//!
//! Before the command starts, the tag on the remote must still be at the sha MASON released and
//! that sha must be on the project's base or release branch: a moved tag is refused.
//!
//! The release scripts change the user's keychain search list and put it back when they exit,
//! so one local job runs at a time, the list is saved before it starts and restored after it,
//! however it ends. What is running is kept in `<releases>/local-running.json`, so a daemon
//! that restarted can stop an orphan and put the list back.

use mason_adapter_api::release_script::{parse_marker, MarkerState};
use mason_platform::process::{self, Signal};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a job waits for this Mac to have room before GitHub is asked again.
pub const ROOM_WAIT: Duration = Duration::from_secs(30 * 60);
/// How often a running command is looked at.
const LOOK: Duration = Duration::from_millis(50);
/// A value shorter than this is not a secret worth mangling the log over.
const SHORTEST_SECRET: usize = 3;
/// The shortest line of a multi-line value that is redacted on its own.
const SHORTEST_LINE: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recipe {
    pub command: String,
    /// Paths in the clone that the command makes; `{version}` and `{build}` are filled in.
    pub files: Vec<String>,
    pub time_limit: Duration,
    /// The command uploads to a store, though its job's name is not mapped to a destination.
    pub uploads: bool,
    /// Jobs whose files the command reads from `$MASON_INPUTS`.
    pub needs: Vec<String>,
    /// The workflow artifact `files` stand in for: their folder in a dependant's inputs.
    pub artifact: Option<String>,
    /// The command creates `$MASON_UPLOAD_MARK` before it uploads anything, so one that ended
    /// without it uploaded nothing.
    pub marks_upload: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCfg {
    /// `KEY=VALUE` lines: owned by the user, readable by nobody else.
    pub env_file: PathBuf,
    /// Keyed by the job's name, as `[release.steps]` has it.
    pub jobs: BTreeMap<String, Recipe>,
}

#[cfg(unix)]
fn private_to_user(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let at = path.display();
    let md = fs::metadata(path).map_err(|e| format!("cannot read {at}: {e}"))?;
    if !md.is_file() {
        return Err(format!("{at} is not a file"));
    }
    if md.uid() != crate::node_doctor::effective_uid() {
        return Err(format!("{at} is not owned by this user"));
    }
    if md.mode() & 0o077 != 0 {
        return Err(format!(
            "{at} is readable or writable by others (mode {:o}): chmod 600 it",
            md.mode() & 0o777
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_to_user(path: &Path) -> Result<(), String> {
    Err(format!(
        "{}: the credentials file is only used on Unix",
        path.display()
    ))
}

/// The variables of the credentials file, or why it is refused. `KEY=VALUE`, an optional
/// `export `, `#` comments; a quoted value may span lines. No error names a value.
pub fn env_file_values(path: &Path) -> Result<Vec<(String, String)>, String> {
    private_to_user(path)?;
    let at = path.display();
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {at}: {e}"))?;
    let mut out = vec![];
    let mut lines = text.lines().enumerate();
    while let Some((n, line)) = lines.next() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let bad = |why: &str| format!("{at} line {}: {why}", n + 1);
        let (key, value) = line.split_once('=').ok_or_else(|| bad("not KEY=VALUE"))?;
        let key = key.trim();
        let name = !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !name {
            return Err(bad("not a variable name"));
        }
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let value = match quote {
            None => value.trim_end().to_string(),
            Some(q) => {
                let mut v = value[1..].to_string();
                loop {
                    if let Some(body) = v.trim_end().strip_suffix(q) {
                        break body.to_string();
                    }
                    let (_, more) = lines.next().ok_or_else(|| bad("the quote is not closed"))?;
                    v.push('\n');
                    v.push_str(more);
                }
            }
        };
        out.push((key.to_string(), value));
    }
    Ok(out)
}

/// What is replaced in the log, longest first.
fn secrets_of(env: &[(String, String)]) -> Vec<String> {
    let mut out = vec![];
    for (_, v) in env {
        if v.len() >= SHORTEST_SECRET {
            out.push(v.clone());
        }
        if v.contains('\n') {
            let lines = v.lines().map(str::trim);
            out.extend(lines.filter(|l| l.len() >= SHORTEST_LINE).map(String::from));
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.len()));
    out
}

fn redact(line: &str, secrets: &[String]) -> String {
    let mut line = line.to_string();
    for s in secrets {
        if line.contains(s) {
            line = line.replace(s, "[redacted]");
        }
    }
    mason_core::redact::secrets(&line).0
}

/// When the process `pid` started: with the pid, what names it. `None`: not known.
#[cfg(target_os = "macos")]
pub fn started_at(pid: u32) -> Option<String> {
    process::bsd_info(pid).flatten().map(|i| i.lstart)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn started_at(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The 22nd field; the second, a name in parentheses, may hold spaces.
    let after = stat.rsplit_once(')')?.1;
    after.split_whitespace().nth(19).map(String::from)
}

#[cfg(not(unix))]
pub fn started_at(pid: u32) -> Option<String> {
    process::start_time(pid)
}

// ---- room and the one slot -----------------------------------------------------------------

/// A request for room on this Mac; dropping it gives the room back.
pub trait Ticket {
    fn granted(&mut self) -> bool;
}

/// Where room on this Mac is asked for.
pub trait Room: Send + Sync {
    fn request(&self, label: &str) -> Box<dyn Ticket>;
}

/// A `compile` lease of the daemon's broker, in the release work class: ahead of landing.
pub struct BrokerRoom(pub Arc<crate::sched::Broker>);

struct BrokerTicket {
    broker: Arc<crate::sched::Broker>,
    id: u64,
}

impl Ticket for BrokerTicket {
    fn granted(&mut self) -> bool {
        matches!(
            self.broker.lease_poll(self.id),
            crate::sched::LeaseState::Granted { .. }
        )
    }
}

impl Drop for BrokerTicket {
    fn drop(&mut self) {
        self.broker.lease_close(self.id);
    }
}

impl Room for BrokerRoom {
    fn request(&self, label: &str) -> Box<dyn Ticket> {
        let uses = BTreeMap::from([("compile".to_string(), 1u32)]);
        let id = self.0.lease_open_release(label, &uses);
        // The daemon holds it: a lease with no process is taken back.
        self.0.lease_set_pid(id, std::process::id());
        Box::new(BrokerTicket {
            broker: self.0.clone(),
            id,
        })
    }
}

/// One local release job at a time on the machine.
#[derive(Default)]
pub struct Slot(Mutex<bool>);

struct Held(Arc<Slot>);

impl Slot {
    fn try_take(self: &Arc<Self>) -> Option<Held> {
        let mut taken = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *taken {
            return None;
        }
        *taken = true;
        Some(Held(self.clone()))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        *(self.0).0.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }
}

// ---- the job -------------------------------------------------------------------------------

/// One job to build.
pub struct JobRun<'a> {
    pub job: &'a str,
    pub tag: &'a str,
    pub sha: &'a str,
    pub version: &'a str,
    pub build: u64,
    /// Its command uploads to a store: once started it is never run again by itself, unless
    /// the recipe marks the upload and it did not.
    pub destination: bool,
    /// Give up on room after [`ROOM_WAIT`], because GitHub can still be asked.
    pub bounded: bool,
}

/// How a local job ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Built {
    Passed {
        xcode: String,
    },
    /// Nothing was uploaded: GitHub may be asked again.
    NotBuilt(String),
    /// This Mac had no room within [`ROOM_WAIT`]; nothing ran.
    NoRoom,
    /// An upload may have happened.
    Unconfirmed(String),
    Cancelled,
}

/// What the runner asks of the clock and the owner while a job is built.
pub struct Watch<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    pub now_ms: &'a dyn Fn() -> u64,
    /// One pause while waiting for room.
    pub rest: &'a dyn Fn(),
    /// Called once, right before the command starts: the record of it must be kept first.
    pub starting: &'a dyn Fn() -> Result<(), String>,
}

/// The local builds of one project.
pub struct LocalBuilds {
    pub cfg: LocalCfg,
    /// `<data>/releases`.
    pub releases: PathBuf,
    pub project: String,
    /// Where the clone comes from: the project's remote, else its path.
    pub source: String,
    pub remote: Option<String>,
    /// The branches a released sha may be on: the base and the train's release branch.
    pub branches: Vec<String>,
    /// `security`, for the keychain search list.
    pub security: PathBuf,
    pub xcodebuild: PathBuf,
    pub room: Arc<dyn Room>,
    pub slot: Arc<Slot>,
}

/// A file name for a job's name or a tag.
fn slug(s: &str) -> String {
    let safe: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-+".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let sum = s
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b.into()));
    format!("{}-{sum:08x}", safe.trim_start_matches('.'))
}

fn git(args: &[&str], cwd: &Path) -> Result<String, String> {
    let o = mason_landing::git::command_in(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(format!(
            "git {}: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

impl LocalBuilds {
    pub fn recipe(&self, job: &str) -> Option<&Recipe> {
        self.cfg.jobs.get(job)
    }

    fn dir(&self, tag: &str) -> PathBuf {
        self.releases
            .join(&self.project)
            .join("local")
            .join(slug(tag))
    }

    /// Where the files the jobs of `tag` made are kept, a folder for each job.
    pub fn files_dir(&self, tag: &str) -> PathBuf {
        self.dir(tag).join("files")
    }

    /// The files `job` made.
    pub fn job_files(&self, tag: &str, job: &str) -> PathBuf {
        self.files_dir(tag).join(slug(job))
    }

    /// What the command of `job` finds at `$MASON_INPUTS`.
    pub fn inputs_dir(&self, tag: &str, job: &str) -> PathBuf {
        self.dir(tag).join("inputs").join(slug(job))
    }

    /// A folder name for `name`: itself when it is a plain name.
    pub fn folder(name: &str) -> String {
        let plain = Path::new(name)
            .components()
            .eq([std::path::Component::Normal(name.as_ref())]);
        if plain {
            name.to_string()
        } else {
            slug(name)
        }
    }

    /// The job may have uploaded to a store, so it is never run again by itself.
    /// `destination`: its command uploads.
    pub fn may_have_uploaded(&self, tag: &str, job: &str, destination: bool) -> bool {
        self.upload_begun(tag, job)
            || (destination && !self.recipe(job).is_some_and(|r| r.marks_upload))
    }

    /// The redacted log of a job.
    pub fn log_path(&self, tag: &str, job: &str) -> PathBuf {
        self.dir(tag).join(format!("{}.log", slug(job)))
    }

    fn upload_mark(&self, tag: &str, job: &str) -> PathBuf {
        self.dir(tag).join(format!("{}.uploading", slug(job)))
    }

    /// The job's command said it began an upload.
    pub fn upload_begun(&self, tag: &str, job: &str) -> bool {
        self.upload_mark(tag, job).exists()
    }

    fn running_file(&self) -> PathBuf {
        self.releases.join("local-running.json")
    }

    fn keychains(&self) -> Result<Vec<String>, String> {
        let o = Command::new(&self.security)
            .args(["list-keychains", "-d", "user"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot list the keychains: {e}"))?;
        if !o.status.success() {
            return Err("cannot list the keychains".into());
        }
        Ok(String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(|l| l.trim().trim_matches('"').to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }

    fn restore_keychains(&self, saved: &[String]) -> Result<(), String> {
        if saved.is_empty() || self.keychains().is_ok_and(|now| now == saved) {
            return Ok(());
        }
        let done = Command::new(&self.security)
            .args(["list-keychains", "-d", "user", "-s"])
            .args(saved)
            .stdin(Stdio::null())
            .status()
            .map_err(|e| format!("cannot restore the keychain list: {e}"))?;
        if done.success() {
            Ok(())
        } else {
            Err("the keychain list was not restored".into())
        }
    }

    /// Stop whatever an earlier daemon left running and put the keychain list back. Only for
    /// the holder of the slot, or for the build that was running it.
    fn clear_orphan(&self) -> Result<(), String> {
        let file = self.running_file();
        let Ok(text) = fs::read_to_string(&file) else {
            return Ok(());
        };
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if let (Some(pid), Some(started)) = (v["pid"].as_u64(), v["started"].as_str()) {
            let pid = pid as u32;
            // Only the same process: its pid may be another's by now.
            if started_at(pid).as_deref() == Some(started) {
                let _ = process::signal_group(pid, Signal::Kill);
                process::wait_until(Duration::from_secs(10), || !process::is_alive(pid));
            }
        }
        let saved: Vec<String> = v["keychains"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
        self.restore_keychains(&saved)?;
        let _ = fs::remove_file(file);
        Ok(())
    }

    /// After a restart, for a job whose end nobody saw: clean up after it, unless another job
    /// of this daemon holds the machine (it has cleaned up already).
    pub fn recover(&self) {
        let Some(_held) = self.slot.try_take() else {
            return;
        };
        if let Err(e) = self.clear_orphan() {
            tracing::warn!("local release job: {e}");
        }
    }

    fn write_running(&self, v: &Value) -> Result<(), String> {
        let file = self.running_file();
        let tmp = file.with_extension("tmp");
        fs::write(&tmp, v.to_string())
            .and_then(|()| fs::rename(&tmp, &file))
            .map_err(|e| format!("cannot write {}: {e}", file.display()))
    }

    fn clone_at(&self, tag: &str, sha: &str) -> Result<PathBuf, String> {
        let root = self.releases.join(&self.project).join("local");
        let dir = root.join("clone");
        if !dir.join(".git").exists() {
            fs::create_dir_all(&root)
                .map_err(|e| format!("cannot make the clone's folder: {e}"))?;
            git(&["clone", "--quiet", &self.source, "clone"], &root)?;
        }
        if let Some(r) = &self.remote {
            git(&["remote", "set-url", "origin", r], &dir)?;
        }
        git(
            &["fetch", "--quiet", "--prune", "--tags", "--force", "origin"],
            &dir,
        )?;
        self.trusted(&dir, tag, sha)?;
        let _ = git(&["clean", "-fdxq"], &dir);
        git(&["checkout", "--quiet", "--force", "--detach", sha], &dir)?;
        let _ = git(&["clean", "-fdxq"], &dir);
        Ok(dir)
    }

    /// The remote still has `tag` at `sha`, and `sha` is on one of [`Self::branches`].
    fn trusted(&self, clone: &Path, tag: &str, sha: &str) -> Result<(), String> {
        let name = format!("refs/tags/{tag}");
        let peeled = format!("{name}^{{}}");
        let listed = git(&["ls-remote", "origin", &name, &peeled], clone)?;
        let at = |want: &str| {
            listed.lines().find_map(|l| {
                let (sha, r) = l.split_once('\t')?;
                (r == want).then_some(sha)
            })
        };
        match at(&peeled).or_else(|| at(&name)) {
            Some(found) if found == sha => {}
            Some(found) => {
                return Err(format!(
                    "refused: the tag {tag} on the remote is at {found}, not at the released {sha}"
                ))
            }
            None => return Err(format!("refused: the remote has no tag {tag}")),
        }
        let on = self.branches.iter().any(|b| {
            let branch = format!("refs/remotes/origin/{b}");
            git(&["merge-base", "--is-ancestor", sha, &branch], clone).is_ok()
        });
        if on {
            Ok(())
        } else {
            Err(format!(
                "refused: {sha} is on none of the branches {}",
                self.branches.join(", ")
            ))
        }
    }

    fn xcode_version(&self) -> String {
        Command::new(&self.xcodebuild)
            .arg("-version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                text.lines().next().map(|l| l.trim().to_string())
            })
            .unwrap_or_else(|| "Xcode, version not read".into())
    }

    /// Wait for the slot and for room, at most [`ROOM_WAIT`] when `bounded`. `Ok(None)`: the
    /// owner cancelled.
    fn wait_for_room(
        &self,
        label: &str,
        bounded: bool,
        w: &Watch,
    ) -> Result<Option<(Box<dyn Ticket>, impl Drop)>, Built> {
        let since = (w.now_ms)();
        let mut held = None;
        let mut ticket: Option<Box<dyn Ticket>> = None;
        loop {
            if (w.cancelled)() {
                return Ok(None);
            }
            if held.is_none() {
                held = self.slot.try_take();
                // At once: an orphan of an earlier daemon must not run on while this waits.
                if held.is_some() {
                    self.clear_orphan().map_err(Built::NotBuilt)?;
                }
            }
            if held.is_some() {
                let t = ticket.get_or_insert_with(|| self.room.request(label));
                if t.granted() {
                    return Ok(ticket.zip(held));
                }
            }
            if bounded && (w.now_ms)().saturating_sub(since) >= ROOM_WAIT.as_millis() as u64 {
                return Err(Built::NoRoom);
            }
            (w.rest)();
        }
    }

    /// Build the job. Blocks until its command ends, is cancelled or is out of time.
    pub fn build(&self, run: &JobRun, w: &Watch) -> Built {
        let Some(recipe) = self.recipe(run.job) else {
            return Built::NotBuilt("it has no recipe".into());
        };
        let env = match env_file_values(&self.cfg.env_file) {
            Ok(env) => env,
            Err(e) => return Built::NotBuilt(e),
        };
        let label = format!("release {} {} {}", self.project, run.tag, run.job);
        let _room = match self.wait_for_room(&label, run.bounded, w) {
            Ok(Some(room)) => room,
            Ok(None) => return Built::Cancelled,
            Err(end) => return end,
        };
        let made = self.job_files(run.tag, run.job);
        let _ = fs::remove_dir_all(&made);
        let ready = self
            .clone_at(run.tag, run.sha)
            .and_then(|clone| Ok((clone, self.keychains()?)))
            .and_then(|x| {
                fs::create_dir_all(&made)
                    .and_then(|()| fs::create_dir_all(self.inputs_dir(run.tag, run.job)))
                    .map(|()| x)
                    .map_err(|e| format!("cannot make the job's folders: {e}"))
            });
        let (clone, keychains) = match ready {
            Ok(x) => x,
            Err(e) => return Built::NotBuilt(e),
        };
        let out = self.run_command(run, recipe, &env, &clone, &keychains, w);
        if let Err(e) = self.restore_keychains(&keychains) {
            tracing::error!("local release job: {e}");
        } else {
            let _ = fs::remove_file(self.running_file());
        }
        let out = match out {
            Built::Passed { .. } => match self.keep_files(run, recipe, &clone) {
                Ok(()) => out,
                Err(why) => self.failed(run, why),
            },
            other => other,
        };
        // Whatever the command wrote from the credentials goes with it.
        let _ = git(&["clean", "-fdxq"], &clone);
        out
    }

    /// The job did not pass: what that means depends on whether it may have uploaded.
    fn failed(&self, run: &JobRun, why: String) -> Built {
        if self.may_have_uploaded(run.tag, run.job, run.destination) {
            Built::Unconfirmed(why)
        } else {
            Built::NotBuilt(why)
        }
    }

    fn keep_files(&self, run: &JobRun, recipe: &Recipe, clone: &Path) -> Result<(), String> {
        for f in &recipe.files {
            let f = f
                .replace("{version}", run.version)
                .replace("{build}", &run.build.to_string());
            let rel = Path::new(&f);
            let inside = rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
            let from = clone.join(rel);
            let (Some(name), true) = (rel.file_name(), inside) else {
                return Err(format!("`files` entry {f} is not a path inside the clone"));
            };
            // A link could name any file of the user's.
            if !fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
                return Err(format!("the command did not make {f}"));
            }
            fs::copy(&from, self.job_files(run.tag, run.job).join(name))
                .map_err(|e| format!("cannot keep {f}: {e}"))?;
        }
        Ok(())
    }

    fn run_command(
        &self,
        run: &JobRun,
        recipe: &Recipe,
        env: &[(String, String)],
        clone: &Path,
        keychains: &[String],
        w: &Watch,
    ) -> Built {
        let not = Built::NotBuilt;
        let log = self.log_path(run.tag, run.job);
        let _ = fs::remove_file(&log);
        let _ = fs::remove_file(self.upload_mark(run.tag, run.job));
        let mut c = match mason_platform::shell::shell_command(&recipe.command) {
            Ok(c) => c,
            Err(e) => return not(e),
        };
        c.current_dir(clone)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .env("VERSION", run.version)
            .env("BUILD_NUMBER", run.build.to_string())
            // Where a recipe finds the files of the jobs it needs (task 4335).
            .env("MASON_INPUTS", self.inputs_dir(run.tag, run.job))
            // A recipe with `marks_upload` creates this file before it uploads anything.
            .env("MASON_UPLOAD_MARK", self.upload_mark(run.tag, run.job))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // The list is on disk before the command can change it.
        if let Err(e) = self.write_running(&json!({"keychains": keychains})) {
            return not(e);
        }
        if let Err(e) = (w.starting)() {
            return not(e);
        }
        let mut child = match process::spawn_group(&mut c) {
            Ok(ch) => ch,
            Err(e) => return not(format!("cannot start the command: {e}")),
        };
        let pid = child.id();
        let running = json!({
            "keychains": keychains, "pid": pid, "started": started_at(pid),
        });
        if let Err(e) = self.write_running(&running) {
            let _ = process::signal_group(pid, Signal::Kill);
            let _ = child.wait();
            return self.failed(run, e);
        }
        let mut tails = match tails_of(&mut child) {
            Ok(t) => t,
            Err(e) => {
                let _ = process::signal_group(pid, Signal::Kill);
                let _ = child.wait();
                return self.failed(run, e);
            }
        };
        let sink = Sink {
            log,
            mark: self.upload_mark(run.tag, run.job),
            secrets: secrets_of(env),
        };
        let deadline = Instant::now() + recipe.time_limit;
        let ended = loop {
            tails.iter_mut().for_each(|t| t.drain(&sink));
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(e) => break Err(self.failed(run, format!("cannot watch the command: {e}"))),
            }
            if (w.cancelled)() {
                break Err(Built::Cancelled);
            }
            if Instant::now() >= deadline {
                let why = format!(
                    "it was killed at its time limit of {} s",
                    recipe.time_limit.as_secs()
                );
                break Err(self.failed(run, why));
            }
            std::thread::sleep(LOOK);
        };
        // Stragglers go too.
        let _ = process::signal_group(pid, Signal::Kill);
        let _ = child.wait();
        // A process that left the group may hold a pipe open: not for long.
        let until = Instant::now() + Duration::from_secs(10);
        while tails.iter().any(|t| t.pipe.is_some()) && Instant::now() < until {
            tails.iter_mut().for_each(|t| t.drain(&sink));
            std::thread::sleep(LOOK);
        }
        tails.iter_mut().for_each(|t| t.flush(&sink));
        match ended {
            Ok(s) if s.success() => Built::Passed {
                xcode: self.xcode_version(),
            },
            Ok(s) => self.failed(
                run,
                s.code().map_or_else(
                    || "the command was killed".into(),
                    |c| format!("the command exited with {c}"),
                ),
            ),
            // A cancel after an upload began leaves it in doubt.
            Err(Built::Cancelled) if self.may_have_uploaded(run.tag, run.job, run.destination) => {
                Built::Unconfirmed("the owner cancelled it while it was uploading".into())
            }
            Err(end) => end,
        }
    }
}

/// Where a command's output goes: the log, redacted, and the mark of an upload's start.
struct Sink {
    log: PathBuf,
    mark: PathBuf,
    secrets: Vec<String>,
}

impl Sink {
    fn line(&self, bytes: &[u8]) {
        let line = String::from_utf8_lossy(bytes);
        let line = line.trim_end();
        let uploading = parse_marker(line)
            .is_some_and(|m| m.name.starts_with("destinations") && m.state != MarkerState::Skip);
        if uploading {
            let _ = fs::write(&self.mark, "");
        }
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
        {
            let _ = writeln!(f, "{}", redact(line, &self.secrets));
        }
    }
}

/// One of the command's pipes, read without waiting; `None` once it is closed.
#[cfg_attr(not(unix), allow(dead_code))]
struct Tail {
    pipe: Option<Box<dyn Read>>,
    buf: Vec<u8>,
}

impl Tail {
    /// Take what is there now.
    fn drain(&mut self, sink: &Sink) {
        let mut chunk = [0u8; 8192];
        // Bounded, so a command that never stops writing is still watched.
        for _ in 0..256 {
            let Some(pipe) = &mut self.pipe else {
                break;
            };
            match pipe.read(&mut chunk) {
                Ok(0) => self.pipe = None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => self.pipe = None,
            }
            while let Some(end) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=end).collect();
                sink.line(&line);
            }
        }
    }

    /// The last line, which no newline ended.
    fn flush(&mut self, sink: &Sink) {
        if !self.buf.is_empty() {
            sink.line(&std::mem::take(&mut self.buf));
        }
    }
}

#[cfg(unix)]
fn tails_of(child: &mut std::process::Child) -> Result<Vec<Tail>, String> {
    use nix::fcntl::{fcntl, FcntlArg, OFlag};
    let cannot = |e| format!("cannot read the command's output: {e}");
    let mut out = vec![];
    let tail = |pipe: Box<dyn Read>| Tail {
        pipe: Some(pipe),
        buf: vec![],
    };
    if let Some(o) = child.stdout.take() {
        fcntl(&o, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(cannot)?;
        out.push(tail(Box::new(o)));
    }
    if let Some(e) = child.stderr.take() {
        fcntl(&e, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(cannot)?;
        out.push(tail(Box::new(e)));
    }
    Ok(out)
}

#[cfg(not(unix))]
fn tails_of(_child: &mut std::process::Child) -> Result<Vec<Tail>, String> {
    Err("a release job is only built on Unix".into())
}
