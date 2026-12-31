// SPDX-License-Identifier: GPL-3.0-or-later

//! Stopping and starting a local model's server (task 4779): a local account may name the
//! launchd agent that runs it (`service = "label"` in `providers.toml`), and the owner stops and
//! starts that agent through MASON. `docs/local-models.md` says what each action does.
//!
//! The label is the only thing the owner gives: never a command. The daemon runs `launchctl`
//! and `id` and nothing else, through a [`Runner`] the tests replace.
//!
//! What the owner stopped is kept in the account's hold (`holds::STOPPED`), so it survives a
//! restart. Only "starting" and "did not start" are in memory.

use crate::daemon::{now_ms, Daemon};
use crate::localmodel;
use crate::provider_api::ApiError;
use crate::providers::Account;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The launchd label `mason service install` gives masond.
pub const MASOND_LABEL: &str = "io.github.brianm998.masond";
/// How long a started server may take to answer before it "did not start".
pub const START_LIMIT_MS: u64 = 2 * 60 * 1000;
/// The time limit of one action's program runs, all together.
const RUN_LIMIT: Duration = Duration::from_secs(10);
/// The time limit of the availability question asked here.
const PROBE_LIMIT: Duration = Duration::from_secs(1);
/// A server still answering this soon after its stop may only be on its way out.
const LINGER_MS: u64 = 30 * 1000;
/// How long a run just recovered after a restart counts as a session still to be found.
const RECOVERY_GRACE: Duration = Duration::from_secs(60);
/// How often the background looks.
const TICK: Duration = Duration::from_millis(500);

// ---- pure parts ----

/// A label is a launchd label: letters, digits, `.`, `-` and `_`, never MASON's own. `own` is
/// the label masond runs under, when launchd started it.
pub fn check_label(label: &str, own: Option<&str>) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    if label.is_empty() || !label.chars().all(plain) {
        return Err(format!(
            "`service` is the label of a launchd agent (letters, digits, `.`, `-` and `_`), \
             not {label:?}"
        ));
    }
    // macOS file names ignore case, so the label's plist would too.
    let mason = [Some(MASOND_LABEL), own]
        .into_iter()
        .flatten()
        .any(|m| m.eq_ignore_ascii_case(label));
    if mason {
        return Err(format!(
            "`service` {label:?} is MASON's own service; name the model server's"
        ));
    }
    Ok(())
}

/// May an account have `service = label`? `local`: it has a `server`.
pub fn check_service(
    label: &str,
    endpoint: Option<&str>,
    local: bool,
    macos: bool,
    own: Option<&str>,
) -> Result<(), String> {
    if !macos {
        return Err("`service` needs macOS (launchd); remove it on this system".into());
    }
    check_label(label, own)?;
    let loopback =
        endpoint.is_some_and(|e| crate::locallive::is_loopback(&crate::locallive::host_of(e)));
    if !local || !loopback {
        return Err(
            "`service` is for a local model account (`server`) whose `endpoint` is on this \
             machine, e.g. \"http://127.0.0.1:11434\""
                .into(),
        );
    }
    Ok(())
}

/// What launchd says of a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loaded {
    No,
    /// Loaded, with no process running.
    Idle,
    Running,
}

/// Read `launchctl print gui/<uid>/<label>`.
pub fn loaded_of(code: i32, out: &str) -> Loaded {
    if code != 0 {
        Loaded::No
    } else if out.lines().any(|l| l.trim() == "state = running") {
        Loaded::Running
    } else {
        Loaded::Idle
    }
}

/// The `launchctl` arguments that start the service; `None`: it runs already. Never `-k`.
pub fn start_args(l: Loaded, uid: &str, label: &str, plist: &Path) -> Option<Vec<String>> {
    match l {
        Loaded::No => Some(vec![
            "bootstrap".into(),
            format!("gui/{uid}"),
            plist.display().to_string(),
        ]),
        Loaded::Idle => Some(vec!["kickstart".into(), format!("gui/{uid}/{label}")]),
        Loaded::Running => None,
    }
}

/// The `launchctl` arguments that stop the service; `None`: it is not loaded. An unload, not a
/// kill: an agent with `KeepAlive` comes back after a kill.
pub fn stop_args(l: Loaded, uid: &str, label: &str) -> Option<Vec<String>> {
    (l != Loaded::No).then(|| vec!["bootout".into(), format!("gui/{uid}/{label}")])
}

/// The text of a `<string>` value of `key` in an XML plist.
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let after = plist.split(&format!("<key>{key}</key>")).nth(1)?;
    let value = after.trim_start().strip_prefix("<string>")?;
    let value = value.split("</string>").next()?;
    Some(
        value
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

/// The last lines of the log file the service's plist names, joined into one line.
fn log_end(plist: &Path) -> Option<String> {
    let text = std::fs::read_to_string(plist).ok()?;
    ["StandardErrorPath", "StandardOutPath"]
        .iter()
        .filter_map(|k| plist_string(&text, k))
        .find_map(|path| {
            let path = Path::new(&path);
            // A regular file only: a device or a pipe could block the read.
            if !std::fs::metadata(path).ok()?.is_file() {
                return None;
            }
            let mut f = std::fs::File::open(path).ok()?;
            let len = f.metadata().ok()?.len();
            f.seek(SeekFrom::Start(len.saturating_sub(2048))).ok()?;
            let mut bytes = vec![];
            f.take(2048).read_to_end(&mut bytes).ok()?;
            let text = String::from_utf8_lossy(&bytes);
            let mut lines: Vec<&str> = text
                .lines()
                .rev()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(3)
                .collect();
            lines.reverse();
            let joined: String = lines
                .join(" | ")
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            (!joined.is_empty()).then_some(joined)
        })
}

// ---- the programs ----

/// Runs a program within `limit` and returns (exit code, stdout and stderr).
pub trait Runner: Send + Sync {
    fn run(&self, prog: &str, args: &[String], limit: Duration) -> Result<(i32, String), String>;
}

struct RealRunner;

impl Runner for RealRunner {
    fn run(&self, prog: &str, args: &[String], limit: Duration) -> Result<(i32, String), String> {
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Into a file, not a pipe: no reader is needed beside the wait, and none can be held
        // past the limit by a process that keeps a pipe open.
        let path = std::env::temp_dir().join(format!(
            "mason-run-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let done = (|| {
            let mut child = Command::new(prog)
                .args(args)
                .stdin(Stdio::null())
                .stderr(out.try_clone().map_err(|e| e.to_string())?)
                .stdout(out)
                .spawn()
                .map_err(|e| format!("{prog}: {e}"))?;
            let end = Instant::now() + limit;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
                    Ok(None) if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    other => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(match other {
                            Err(e) => format!("{prog}: {e}"),
                            _ => format!("{prog} did not answer within {} s", limit.as_secs()),
                        });
                    }
                }
            }
        })();
        let text = std::fs::read(&path).unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        done.map(|code| (code, String::from_utf8_lossy(&text).into_owned()))
    }
}

/// `launchctl` for one action: the runner, the user, the plist and the time left.
struct Launchctl {
    runner: Arc<dyn Runner>,
    uid: String,
    plist: PathBuf,
    end: Instant,
}

impl Launchctl {
    fn run(&self, args: &[String]) -> Result<(i32, String), String> {
        let left = self.end.saturating_duration_since(Instant::now());
        self.runner.run("/bin/launchctl", args, left)
    }

    fn loaded(&self, label: &str) -> Result<Loaded, String> {
        let (code, out) = self.run(&["print".into(), format!("gui/{}/{label}", self.uid)])?;
        Ok(loaded_of(code, &out))
    }

    fn done(&self, args: &[String]) -> Result<(), String> {
        match self.run(args)? {
            (0, _) => Ok(()),
            (code, out) => Err(format!(
                "launchctl {} failed (exit {code}): {}",
                args[0],
                out.trim()
            )),
        }
    }
}

// ---- the daemon's part ----

#[derive(Default)]
struct Svc {
    /// When the owner last asked for a stop or a start. A reading asked before then says
    /// nothing about what that action left.
    acted: u64,
    /// When the start was asked for, until the server answers or the limit passes.
    starting: Option<u64>,
    /// The last start or stop did not work.
    failed: Option<String>,
    /// When this process stopped it.
    stopped_at: Option<u64>,
    /// It has not answered at least once since then.
    seen_down: bool,
}

struct Host {
    runner: Arc<dyn Runner>,
    home: PathBuf,
}

/// The daemon's model servers, by service label.
pub struct Servers {
    host: Mutex<Host>,
    state: Mutex<BTreeMap<String, Svc>>,
    /// One action at a time.
    action: Mutex<()>,
    ticked: Mutex<Option<Instant>>,
}

impl Default for Servers {
    fn default() -> Self {
        Servers {
            host: Mutex::new(Host {
                runner: Arc::new(RealRunner),
                home: PathBuf::from(std::env::var_os("HOME").unwrap_or_default()),
            }),
            state: Mutex::default(),
            action: Mutex::default(),
            ticked: Mutex::default(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Servers {
    /// Run programs through `runner` and read plists under `home` (tests).
    pub fn set_host(&self, runner: Arc<dyn Runner>, home: &Path) {
        *lock(&self.host) = Host {
            runner,
            home: home.to_path_buf(),
        };
    }

    fn launchctl(&self, label: &str) -> Result<Launchctl, String> {
        let (runner, home) = {
            let h = lock(&self.host);
            (h.runner.clone(), h.home.clone())
        };
        let end = Instant::now() + RUN_LIMIT;
        let (code, out) = runner.run("/usr/bin/id", &["-u".into()], RUN_LIMIT)?;
        if code != 0 {
            return Err(format!("id -u failed (exit {code}): {}", out.trim()));
        }
        Ok(Launchctl {
            runner,
            uid: out.trim().to_string(),
            plist: home
                .join("Library/LaunchAgents")
                .join(format!("{label}.plist")),
            end,
        })
    }

    fn edit(&self, label: &str, f: impl FnOnce(&mut Svc)) {
        f(lock(&self.state).entry(label.to_string()).or_default());
    }

    /// The owner asked for something: what was known of the service is replaced by `s`.
    fn acted(&self, label: &str, s: Svc) {
        self.edit(label, |old| {
            *old = Svc {
                acted: now_ms(),
                ..s
            }
        });
    }

    fn starting(&self, label: &str) -> Option<u64> {
        lock(&self.state).get(label).and_then(|s| s.starting)
    }

    fn failed(&self, label: &str) -> Option<String> {
        lock(&self.state).get(label).and_then(|s| s.failed.clone())
    }
}

/// The accounts that name the service `label`.
fn group(d: &Daemon, label: &str) -> Vec<&'static Account> {
    d.accounts
        .get()
        .iter()
        .filter(|a| a.service.as_deref() == Some(label))
        .collect()
}

fn service_of(d: &Daemon, account: &str) -> Option<&'static str> {
    d.accounts
        .get()
        .iter()
        .find(|a| a.name == account)?
        .service
        .as_deref()
}

/// The server of `account` is starting (the gate waits rather than calling that an outage).
pub(crate) fn is_starting(d: &Daemon, account: &str) -> bool {
    service_of(d, account).is_some_and(|l| d.model_servers.starting(l).is_some())
}

/// The sessions running on any of these accounts, those parked on a check included.
fn sessions(d: &Daemon, accounts: &[&Account]) -> u32 {
    let Ok(w) = d.world() else {
        return 0;
    };
    let live: u32 = accounts
        .iter()
        .map(|a| {
            let (working, parked) = d.llm_states(&w, &a.name);
            working + parked
        })
        .sum();
    // After a restart a live session has no slot until it is found again.
    let recovering: BTreeSet<_> = d
        .recovered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, at)| at.elapsed() < RECOVERY_GRACE)
        .filter_map(|(run, _)| w.step_runs.get(run).map(|r| r.task))
        .filter_map(|t| w.tasks.get(&t))
        .filter(|t| t.state.is_step() && d.step_needs_session(t) && !d.broker.has_lease(t.id))
        .filter(|t| accounts.iter().any(|a| a.name == d.account_of_task(t)))
        .map(|t| t.id)
        .collect();
    live + recovering.len() as u32
}

fn ask(d: &Daemon, a: &Account) -> Result<(), String> {
    let p = localmodel::place(d, a).ok_or("not a local model account")??;
    localmodel::probe_within(&p.endpoint, p.server, &p.model, PROBE_LIMIT)
}

fn stopping(d: &Daemon, accounts: &[&'static Account]) -> bool {
    accounts
        .iter()
        .any(|a| crate::holds::is_stopping(d, &a.name))
}

/// The server answers: nothing is starting or failed any more, and the holds that waited for
/// it end.
fn answered(d: &Daemon, label: &str, outage_too: bool) {
    d.model_servers.edit(label, |s| *s = Svc::default());
    for a in group(d, label) {
        crate::holds::server_answered(d, &a.name, outage_too);
    }
}

/// Unload the service; the accounts' holds then say "stopped by the owner". `Ok(false)`: it was
/// not loaded.
fn boot_out(d: &Daemon, label: &str, who: &str) -> Result<bool, String> {
    let done = d.model_servers.launchctl(label).and_then(|c| {
        match stop_args(c.loaded(label)?, &c.uid, label) {
            Some(args) => c.done(&args).map(|()| true),
            None => Ok(false),
        }
    });
    // Also when it failed: admission stays closed, and a server that answers reopens it.
    for a in group(d, label) {
        crate::holds::hold_stopped(d, &a.name, false, who);
    }
    d.model_servers.acted(
        label,
        Svc {
            stopped_at: Some(now_ms()),
            failed: done.as_ref().err().map(|e| format!("did not stop: {e}")),
            ..Svc::default()
        },
    );
    done
}

fn fail(status: u16, message: impl Into<String>) -> ApiError {
    ApiError {
        status,
        message: message.into(),
    }
}

/// The account and its service's label.
fn controlled(d: &Daemon, name: &str) -> Result<(&'static Account, &'static str), ApiError> {
    let a = d
        .accounts
        .get()
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| fail(404, format!("no account {name:?}")))?;
    let label = a.service.as_deref().ok_or_else(|| {
        fail(
            400,
            format!(
                "account {name} names no `service` in providers.toml, so MASON cannot stop or \
                 start its server"
            ),
        )
    })?;
    Ok((a, label))
}

fn reply(d: &Daemon, name: &str, label: &str, message: String) -> Value {
    let accounts = group(d, label);
    let (state, note) = state_of(d, label, None);
    let others: Vec<&str> = accounts
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| *n != name)
        .collect();
    let message = if others.is_empty() {
        message
    } else {
        format!("{message} The same server serves {}.", others.join(", "))
    };
    json!({
        "account": name,
        "state": state,
        "note": note,
        "sessions_running": sessions(d, &accounts),
        "other_accounts": others,
        "message": message,
    })
}

fn count(n: u32) -> String {
    format!("{n} session{}", if n == 1 { "" } else { "s" })
}

/// `POST /providers/{name}/server/stop`: no new session is admitted from now; the server is
/// unloaded when the last session ends, or at once with `at_once`.
pub fn stop(d: &Arc<Daemon>, name: &str, at_once: bool, who: &str) -> Result<Value, ApiError> {
    let _one = lock(&d.model_servers.action);
    let (_, label) = controlled(d, name)?;
    let accounts = group(d, label);
    // Closed first, counted after: a session admitted meanwhile is seen.
    for a in &accounts {
        crate::holds::hold_stopped(d, &a.name, true, who);
    }
    d.model_servers.acted(label, Svc::default());
    crate::attention::intervene(
        d,
        "provider_server_stop",
        None,
        who,
        name,
        if at_once { "now" } else { "" },
    );
    let running = sessions(d, &accounts);
    if running > 0 && !at_once {
        let msg = format!(
            "The server of {name} stops when {} ended; no new session starts.",
            if running == 1 {
                "1 session has".to_string()
            } else {
                format!("{} have", count(running))
            }
        );
        return Ok(reply(d, name, label, msg));
    }
    let was = boot_out(d, label, who)
        .map_err(|e| fail(502, format!("the server of {name} did not stop: {e}")))?;
    let msg = if was {
        format!("Stopped the server of {name}.")
    } else {
        format!(
            "The service {label} was not loaded; no new session starts on {name}. A server \
             started by hand keeps running."
        )
    };
    Ok(reply(d, name, label, msg))
}

/// `POST /providers/{name}/server/start`.
pub fn start(d: &Arc<Daemon>, name: &str, who: &str) -> Result<Value, ApiError> {
    let _one = lock(&d.model_servers.action);
    let (a, label) = controlled(d, name)?;
    let accounts = group(d, label);
    let record = || {
        crate::attention::intervene(d, "provider_server_start", None, who, name, "");
    };
    if stopping(d, &accounts) {
        record();
        d.model_servers.acted(label, Svc::default());
        for a in &accounts {
            crate::holds::cancel_stop(d, &a.name);
        }
        let msg = format!("The stop is cancelled; the server of {name} keeps running.");
        return Ok(reply(d, name, label, msg));
    }
    if ask(d, a).is_ok() {
        answered(d, label, true);
        let msg = format!("The server of {name} is already running; nothing changed.");
        return Ok(reply(d, name, label, msg));
    }
    record();
    let launched = d.model_servers.launchctl(label).and_then(|c| {
        let loaded = c.loaded(label)?;
        if loaded == Loaded::No && !c.plist.is_file() {
            return Err(format!("{} does not exist", c.plist.display()));
        }
        match start_args(loaded, &c.uid, label, &c.plist) {
            Some(args) => c.done(&args),
            None => Ok(()),
        }
    });
    if let Err(e) = launched {
        let why = format!("did not start: {e}");
        d.model_servers.acted(
            label,
            Svc {
                failed: Some(why.clone()),
                ..Svc::default()
            },
        );
        d.poke();
        return Err(fail(502, format!("the server of {name} {why}")));
    }
    d.model_servers.acted(
        label,
        Svc {
            starting: Some(now_ms()),
            ..Svc::default()
        },
    );
    d.poke();
    let msg = format!("Starting the server of {name}.");
    Ok(reply(d, name, label, msg))
}

/// Carry out what waits, at `now`: stop a server whose last session has ended, and see whether a
/// starting one answers or has had its time.
pub fn tick(d: &Daemon, now: u64) {
    let labels: BTreeSet<&str> = d
        .accounts
        .get()
        .iter()
        .filter_map(|a| a.service.as_deref())
        .collect();
    for label in labels {
        let _one = lock(&d.model_servers.action);
        let accounts = group(d, label);
        if stopping(d, &accounts) && sessions(d, &accounts) == 0 {
            let who = accounts
                .iter()
                .find_map(|a| crate::holds::hold_of(d, &a.name))
                .map(|h| h.by)
                .unwrap_or_default();
            if let Err(e) = boot_out(d, label, &who) {
                tracing::warn!(label, "the model server did not stop: {e}");
            }
            d.poke();
        }
        let Some(since) = d.model_servers.starting(label) else {
            continue;
        };
        let asked: Vec<Result<(), String>> = accounts.iter().map(|a| ask(d, a)).collect();
        if asked.iter().any(Result::is_ok) {
            answered(d, label, true);
        } else if now >= since.saturating_add(START_LIMIT_MS) {
            let mut why = format!(
                "did not start: {}",
                asked
                    .into_iter()
                    .find_map(Result::err)
                    .unwrap_or_else(|| "no answer".into())
            );
            let log = d
                .model_servers
                .launchctl(label)
                .ok()
                .and_then(|c| log_end(&c.plist));
            if let Some(log) = log {
                why.push_str(&format!("; its log ends: {log}"));
            }
            d.model_servers.edit(label, |s| {
                s.starting = None;
                s.failed = Some(why);
            });
            d.poke();
        }
    }
}

/// [`tick`] from the live view's thread, not more often than [`TICK`].
pub(crate) fn background(d: &Daemon) {
    {
        let mut at = lock(&d.model_servers.ticked);
        if at.is_some_and(|t| t.elapsed() < TICK) {
            return;
        }
        *at = Some(Instant::now());
    }
    tick(d, now_ms());
}

/// The live view's reading of `account`'s server, asked at `asked_ms`: `up` ends the owner's
/// stop, however the server came back.
pub fn sampled(d: &Daemon, account: &str, up: bool, asked_ms: u64) {
    let Some(label) = service_of(d, account) else {
        // The key was taken out of the file: a hold it left still ends by itself.
        if up {
            crate::holds::server_answered(d, account, false);
        }
        return;
    };
    let _one = lock(&d.model_servers.action);
    {
        let mut state = lock(&d.model_servers.state);
        let s = state.entry(label.to_string()).or_default();
        if asked_ms <= s.acted {
            return;
        }
        if let Some(at) = s.stopped_at {
            if !up {
                s.seen_down = true;
            } else if !s.seen_down && asked_ms < at.saturating_add(LINGER_MS) {
                return;
            }
        }
    }
    if !up || stopping(d, &group(d, label)) {
        return;
    }
    let starting = d.model_servers.starting(label).is_some();
    let stopped = group(d, label)
        .iter()
        .any(|a| crate::holds::is_stopped(d, &a.name));
    if starting || stopped || d.model_servers.failed(label).is_some() {
        answered(d, label, starting);
    }
}

/// The service's state and one sentence about it. `up`: what the last reading said, if any.
fn state_of(d: &Daemon, label: &str, up: Option<bool>) -> (&'static str, String) {
    let accounts = group(d, label);
    if d.model_servers.starting(label).is_some() {
        return ("starting", "waiting for the server to answer".into());
    }
    if stopping(d, &accounts) {
        let n = sessions(d, &accounts);
        let have = if n == 1 { "has" } else { "have" };
        return ("stopping", format!("stops when {} {have} ended", count(n)));
    }
    if let Some(why) = d.model_servers.failed(label) {
        return ("failed", why);
    }
    if accounts
        .iter()
        .any(|a| crate::holds::is_stopped(d, &a.name))
    {
        return ("stopped", "stopped by the owner".into());
    }
    match up {
        Some(false) => ("stopped", "the server is not answering".into()),
        _ => ("running", String::new()),
    }
}

/// `ProviderLive`'s `can_control`, `server_state`, `server_note` and `sessions_running`.
pub(crate) fn live_fields(d: &Daemon, a: &Account, up: bool) -> (bool, String, String, u32) {
    let Some(label) = a.service.as_deref() else {
        return (false, String::new(), String::new(), sessions(d, &[a]));
    };
    let (state, note) = state_of(d, label, Some(up));
    (true, state.into(), note, sessions(d, &group(d, label)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_a_name_never_a_path_or_masons_own() {
        for ok in ["com.example.model-server", "ollama_1", "A.b"] {
            assert!(check_label(ok, None).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../x",
            "/tmp/x",
            "a b",
            "a;rm",
            "é",
            MASOND_LABEL,
            "IO.GITHUB.BRIANM998.MASOND",
        ] {
            assert!(check_label(bad, None).is_err(), "{bad}");
        }
        // The label masond itself runs under, whatever its name.
        assert!(check_label("my.masond", Some("my.masond")).is_err());
        assert!(check_label("my.model", Some("my.masond")).is_ok());
    }

    #[test]
    fn service_needs_a_loopback_endpoint_and_macos() {
        let check =
            |endpoint, local, macos| check_service("com.example.m", endpoint, local, macos, None);
        for here in [
            "http://127.0.0.1:8080",
            "http://localhost:1/v1",
            "http://[::1]:2",
        ] {
            assert!(check(Some(here), true, true).is_ok(), "{here}");
        }
        for away in [
            Some("http://10.0.0.7:8080"),
            Some("http://studio.local:8080"),
            None,
        ] {
            let e = check(away, true, true).unwrap_err();
            assert!(e.contains("on this machine"), "{e}");
        }
        assert!(check(Some("http://127.0.0.1:1"), false, true).is_err());
        let e = check(Some("http://127.0.0.1:1"), true, false).unwrap_err();
        assert!(e.contains("macOS"), "{e}");
    }

    #[test]
    fn launchctl_arguments_follow_what_is_loaded() {
        let plist = Path::new("/h/Library/LaunchAgents/m.plist");
        let start = |l| start_args(l, "501", "m", plist).map(|a| a.join(" "));
        let stop = |l| stop_args(l, "501", "m").map(|a| a.join(" "));
        assert_eq!(loaded_of(113, "Could not find service"), Loaded::No);
        assert_eq!(loaded_of(0, "\tstate = not running\n"), Loaded::Idle);
        assert_eq!(loaded_of(0, "\tstate = running\n"), Loaded::Running);
        assert_eq!(
            start(Loaded::No).as_deref(),
            Some("bootstrap gui/501 /h/Library/LaunchAgents/m.plist")
        );
        assert_eq!(start(Loaded::Idle).as_deref(), Some("kickstart gui/501/m"));
        assert_eq!(start(Loaded::Running), None);
        assert_eq!(stop(Loaded::Running).as_deref(), Some("bootout gui/501/m"));
        assert_eq!(stop(Loaded::Idle).as_deref(), Some("bootout gui/501/m"));
        assert_eq!(stop(Loaded::No), None);
    }

    #[test]
    fn the_end_of_the_log_the_plist_names_is_read() {
        let dir = std::env::temp_dir().join(format!("mason-svc-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("a&b.log");
        std::fs::write(&log, "one\ntwo\n\nthree\nfour\n").unwrap();
        let plist = dir.join("m.plist");
        std::fs::write(
            &plist,
            format!(
                "<dict><key>StandardErrorPath</key>\n <string>{}</string></dict>",
                log.display().to_string().replace('&', "&amp;")
            ),
        )
        .unwrap();
        assert_eq!(log_end(&plist).as_deref(), Some("two | three | four"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_real_runner_gives_up_at_its_limit() {
        let e = RealRunner
            .run("/bin/sleep", &["600".into()], Duration::from_millis(100))
            .unwrap_err();
        assert!(e.contains("did not answer"), "{e}");
        let (code, out) = RealRunner
            .run(
                "/bin/sh",
                &["-c".into(), "echo a; echo b >&2; exit 3".into()],
                Duration::from_secs(30),
            )
            .unwrap();
        assert_eq!(code, 3);
        assert!(out.contains('a') && out.contains('b'), "{out}");
    }
}
