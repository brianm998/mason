// SPDX-License-Identifier: GPL-3.0-or-later

//! Running an agent CLI under a step host, so the session outlives the
//! controller. The session is followed through the host's journal; after a
//! restart [`attach`] picks the same session up again from byte zero.

use crate::claude::{decide, parse_line, Dialect, ParseState};
use mason_adapter_api::{AdapterError, AgentEvent, Canceller, Outcome, SessionHandle, SessionSpec};
use mason_step_host::client::{ClientError, Event, HostClient};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::protocol::{CURRENT, PREVIOUS};
use mason_step_host::registry::{read_journal, status_of, ExitRecord, HostState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct HostLaunch {
    pub host_bin: PathBuf,
    /// The registry root. Keep it short: the host's socket lives under it.
    pub root: PathBuf,
    pub heartbeat: Duration,
    /// How long a finished host waits for its result to be collected.
    pub linger: Duration,
}

/// Invocation ids for `key`, sorted: `key-1`, `key-2`, …
fn invocations(root: &Path, key: &str) -> Vec<(u32, String)> {
    let prefix = format!("{key}-");
    let mut v: Vec<(u32, String)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let n = name.strip_prefix(&prefix)?.parse::<u32>().ok()?;
            e.path().is_dir().then_some((n, name))
        })
        .collect();
    v.sort();
    v
}

/// The number the next invocation of `key` takes. A host that never came up
/// leaves no directory but its input file, and that still counts: its number is
/// not used again, so every attempt stays on record.
fn next_invocation(root: &Path, key: &str) -> u32 {
    let from_dirs = invocations(root, key).last().map_or(0, |(n, _)| *n);
    let prefix = format!("{key}-");
    let from_inputs = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.strip_prefix(&prefix)?
                .strip_suffix(".in")?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(0);
    from_dirs.max(from_inputs) + 1
}

/// How the invocations of one step run, under every key it used (`key`, and
/// `keyu1`, … after the retry ladder), ended: the ids of those whose host was
/// lost or never came up, oldest first. A directory is a record that survives a
/// daemon restart, so this is how losses are counted across one.
pub fn lost_invocations(root: &Path, key: &str) -> Vec<String> {
    let mut out: Vec<(u32, u32, String)> = vec![];
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(id) = name.strip_suffix(".in") else {
            continue;
        };
        let Some(rest) = id.strip_prefix(key) else {
            continue;
        };
        // `-N`, or `uK-N` for a ladder retry: nothing else belongs to this run.
        let (k, tail) = match rest.strip_prefix('u') {
            Some(r) => {
                let digits = r.len() - r.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                match r[..digits].parse::<u32>() {
                    Ok(k) => (k, &r[digits..]),
                    Err(_) => continue,
                }
            }
            None => (0, rest),
        };
        let Some(n) = tail.strip_prefix('-').and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let gone = silent_stop(&root.join(id)).is_some()
            || match status_of(&root.join(id)) {
                Ok(s) => s.state == HostState::Lost,
                Err(_) => true,
            };
        if gone {
            out.push((k, n, id.to_string()));
        }
    }
    out.sort();
    out.into_iter().map(|(_, _, id)| id).collect()
}

/// How close two hosts' last heartbeats must be for their loss to be one event.
pub const MASS_LOSS_WINDOW_MS: u64 = 30_000;

/// The step run an invocation id belongs to: `t7r2` of `t7r2-3` or `t7r2u1-3`.
fn run_of(id: &str) -> &str {
    let end = id.find(['-', 'u']).unwrap_or(id.len());
    &id[..end]
}

fn last_beat(root: &Path, id: &str) -> Option<u64> {
    std::fs::read_to_string(root.join(id).join("hb"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Was the host `id` lost together with the host of another step run: their last
/// heartbeats within [`MASS_LOSS_WINDOW_MS`] of each other? Then the machine, a
/// daemon restart or a mass kill took them, not anything about this run, and the
/// loss does not count against its restarts.
pub fn lost_with_others(root: &Path, id: &str) -> bool {
    let Some(mine) = last_beat(root, id) else {
        return false;
    };
    let me = run_of(id);
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(other) = name.strip_suffix(".in") else {
            continue;
        };
        if run_of(other) == me || !other.starts_with('t') {
            continue;
        }
        let gone = matches!(status_of(&root.join(other)), Ok(s) if s.state == HostState::Lost);
        if !gone {
            continue;
        }
        if last_beat(root, other).is_some_and(|b| b.abs_diff(mine) <= MASS_LOSS_WINDOW_MS) {
            return true;
        }
    }
    false
}

pub fn latest_invocation(root: &Path, key: &str) -> Option<String> {
    invocations(root, key).pop().map(|(_, id)| id)
}

/// What a host's journal begins with when it could not start the CLI.
const NEVER_STARTED: &[u8] = b"step-host: failed to start ";

/// The step host's `failed to start ["program", …]: error` without the arguments. `None`
/// for any other line.
fn without_arguments(line: &str) -> Option<String> {
    let said = std::str::from_utf8(NEVER_STARTED).ok()?;
    let command = line.strip_prefix(said)?.strip_prefix('[')?;
    let end = command.find("\", ").or_else(|| command.find("\"]"))?;
    let (_, error) = command.rsplit_once("]: ")?;
    Some(format!("{said}{}: {error}", &command[..=end]))
}

/// The invocation of `key` a restarted controller may take over: the newest, unless its host
/// could not start the CLI, in which case there is no session in it.
pub fn adoptable_invocation(root: &Path, key: &str) -> Option<String> {
    latest_invocation(root, key).filter(|id| {
        !read_journal(&root.join(id), 0, NEVER_STARTED.len()).is_ok_and(|b| b == NEVER_STARTED)
    })
}

/// Start a host for the next invocation of `key`. Returns its id.
pub fn spawn(
    h: &HostLaunch,
    key: &str,
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    stdin: &str,
) -> Result<String, AdapterError> {
    let n = next_invocation(&h.root, key);
    let id = format!("{key}-{n}");
    std::fs::create_dir_all(&h.root).map_err(AdapterError::Spawn)?;
    let input = h.root.join(format!("{id}.in"));
    std::fs::write(&input, stdin).map_err(AdapterError::Spawn)?;
    let mut cmd = vec![program.display().to_string()];
    cmd.extend(args.iter().cloned());
    let opts = SpawnOptions {
        host_bin: h.host_bin.clone(),
        root: h.root.clone(),
        id: id.clone(),
        cmd,
        cwd: Some(cwd.to_path_buf()),
        env: env.to_vec(),
        clear_env: true,
        stdin: Some(input),
        linger: h.linger,
        heartbeat: h.heartbeat,
        agent: true,
    };
    spawn_host(&opts).map_err(AdapterError::HostStart)?;
    Ok(id)
}

/// The file MASON leaves in a host's directory when it stopped the session for
/// going silent. The stop leaves a normal exit record, so this is what makes the
/// invocation count as one that has to be continued.
const SILENT_MARK: &str = "silent";

/// Why this host's session was stopped for silence, if it was.
pub fn silent_stop(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(SILENT_MARK)).ok()
}

/// Ask the host to stop. Returns whether the request was delivered.
fn stop_host(sock: &Path) -> bool {
    match HostClient::connect(sock, PREVIOUS, CURRENT, "adapter") {
        Ok(mut c) => c.stop(500).is_ok(),
        Err(_) => false,
    }
}

/// Keep asking the host to stop until the session has ended (or a minute has passed). One
/// attempt could be lost to a host slow to accept on a loaded machine, and the session would
/// then run on past its deadline.
fn stop_host_until_done(sock: &Path, done: &AtomicBool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done.load(Ordering::SeqCst) && Instant::now() < end {
        stop_host(sock);
        let wait = Instant::now() + Duration::from_secs(1);
        while !done.load(Ordering::SeqCst) && Instant::now() < wait {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Append a line of non-JSON output, keeping about the last 2000 bytes once the
/// buffer passes 4000. The cut moves forward to a character boundary: a byte
/// offset inside a multi-byte character would panic the slice.
pub(crate) fn push_stderr(buf: &mut String, line: &str) {
    buf.push_str(line);
    buf.push('\n');
    if buf.len() > 4000 {
        let mut cut = buf.len() - 2000;
        while !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

struct Feed {
    st: ParseState,
    partial: Vec<u8>,
    stderr: String,
    tx: Sender<AgentEvent>,
    session_id: Arc<Mutex<Option<String>>>,
    progress: Option<mason_adapter_api::ProgressSink>,
    on_tokens: Option<mason_adapter_api::TokensSink>,
    stream: String,
    /// Bytes of output seen so far, for the idle watcher.
    seen: Arc<AtomicU64>,
    /// Bytes of output split into lines so far.
    consumed: u64,
    /// Output up to this offset was there before this controller took the session over.
    replay_to: u64,
}

impl Feed {
    /// Output at an absolute journal offset: counted, then parsed.
    fn chunk(&mut self, offset: u64, b: &[u8]) {
        self.seen.fetch_add(b.len() as u64, Ordering::SeqCst);
        if let Some(p) = &self.progress {
            p(&self.stream, offset, b);
        }
        self.bytes(b);
    }

    fn bytes(&mut self, b: &[u8]) {
        self.partial.extend_from_slice(b);
        while let Some(i) = self.partial.iter().position(|c| *c == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=i).collect();
            self.consumed += line.len() as u64;
            self.line(&String::from_utf8_lossy(&line[..line.len() - 1]));
        }
    }

    fn flush(&mut self) {
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.line(&String::from_utf8_lossy(&rest));
        }
    }

    fn line(&mut self, l: &str) {
        let evs = parse_line(l, &mut self.st);
        if evs.is_empty()
            && serde_json::from_str::<serde_json::Value>(l).is_err()
            && !l.trim().is_empty()
        {
            // The step host's own line quotes the whole command, arguments and all: kept
            // short, so the start of it survives the cuts and says what happened.
            let short = self
                .stderr
                .is_empty()
                .then(|| without_arguments(l))
                .flatten();
            push_stderr(&mut self.stderr, short.as_deref().unwrap_or(l));
        }
        if let Some(id) = &self.st.session_id {
            *self.session_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
        }
        if let (Some(f), Some(t)) = (&self.on_tokens, self.st.take_live()) {
            f(&self.stream, &t);
        }
        let replayed = self.consumed <= self.replay_to;
        for e in evs {
            let e = if replayed { as_replayed(e) } else { e };
            let _ = self.tx.send(e);
        }
    }
}

/// An event of output a former controller had already read: a cache turn in it did not
/// happen now.
fn as_replayed(e: AgentEvent) -> AgentEvent {
    match e {
        AgentEvent::CacheTurn {
            write_5m, write_1h, ..
        } => AgentEvent::ReplayedCacheTurn { write_5m, write_1h },
        e => e,
    }
}

/// [`attach_as`] for a session found again after a controller restart: what its journal
/// already holds is a replay.
pub fn reattach_as(
    h: &HostLaunch,
    id: String,
    spec: &SessionSpec,
    dialect: Dialect,
) -> Box<dyn SessionHandle> {
    let held = std::fs::metadata(h.root.join(&id).join("journal")).map_or(0, |m| m.len());
    follow_as(h, id, spec, dialect, held)
}

/// Follow a host's journal to the end and report how the session ended.
pub fn attach(h: &HostLaunch, id: String, spec: &SessionSpec) -> Box<dyn SessionHandle> {
    attach_as(h, id, spec, Dialect::Claude)
}

/// [`attach`] for a CLI whose output is `dialect`.
pub fn attach_as(
    h: &HostLaunch,
    id: String,
    spec: &SessionSpec,
    dialect: Dialect,
) -> Box<dyn SessionHandle> {
    follow_as(h, id, spec, dialect, 0)
}

fn follow_as(
    h: &HostLaunch,
    id: String,
    spec: &SessionSpec,
    dialect: Dialect,
    replay_to: u64,
) -> Box<dyn SessionHandle> {
    let dir = h.root.join(&id);
    let invocation = id.clone();
    let sock = mason_step_host::host::sock_path(&dir);
    let (tx, rx) = channel();
    let session_id = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));

    if let Some(d) = spec.deadline {
        let (sock, timed_out, done) = (sock.clone(), timed_out.clone(), done.clone());
        let dir0 = dir.clone();
        let extra = spec.deadline_extra.clone();
        thread::spawn(move || {
            let end = Instant::now() + mason_step_host::registry::remaining_limit(d, &dir0);
            while Instant::now() < end + extra.get() {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            timed_out.store(true, Ordering::SeqCst);
            stop_host_until_done(&sock, &done);
        });
    }

    // For the end: whether a fired deadline really cut the session short (s355).
    let (budget, budget_extra) = (spec.deadline, spec.deadline_extra.clone());
    let seen = Arc::new(AtomicU64::new(0));
    let idled = Arc::new(AtomicBool::new(false));
    if let Some(p) = spec
        .idle
        .clone()
        .filter(|p| !p.alert_after.is_zero() || !p.stop_after.is_zero() || p.waiting.is_some())
    {
        let (dir, sock, seen, idled, done) = (
            dir.clone(),
            sock.clone(),
            seen.clone(),
            idled.clone(),
            done.clone(),
        );
        let contract = spec.contract.clone();
        thread::spawn(move || watch_idle(&p, &dir, &sock, &seen, &idled, &done, contract));
    }

    let accepted = spec.accepted.clone();
    let codex_home = crate::codex::home_from(&spec.env);
    {
        let progress = spec.progress.clone();
        let detach = spec.detach.clone();
        let on_tokens = spec.on_tokens.clone();
        let (sid, cancelled, timed_out, done, idled) = (
            session_id.clone(),
            cancelled.clone(),
            timed_out.clone(),
            done.clone(),
            idled.clone(),
        );
        thread::spawn(move || {
            let mut st = ParseState::new(dialect);
            st.codex_home = codex_home;
            let mut feed = Feed {
                st,
                partial: vec![],
                stderr: String::new(),
                tx: tx.clone(),
                session_id: sid,
                progress,
                on_tokens,
                stream: dir
                    .file_name()
                    .map_or(String::new(), |n| n.to_string_lossy().into_owned()),
                seen,
                consumed: 0,
                replay_to,
            };
            let exit = follow(
                &dir,
                &sock,
                &mut feed,
                detach.as_deref().map(|stop| stop as &dyn Fn() -> bool),
            );
            feed.flush();
            done.store(true, Ordering::SeqCst);
            // A re-attached session that had ended on its own within its budget did not time
            // out, though the timer fired at once (s355).
            let timed_out = timed_out.load(Ordering::SeqCst)
                && budget.is_none_or(|d| {
                    mason_step_host::registry::ran_past(d + budget_extra.get(), &dir)
                });
            let outcome = if timed_out {
                Outcome::Timeout
            } else if cancelled.load(Ordering::SeqCst) {
                Outcome::NoResult
            } else if idled.load(Ordering::SeqCst) {
                Outcome::HostLost {
                    detail: silent_stop(&dir)
                        .unwrap_or_else(|| "stopped after going silent".into()),
                }
            } else {
                match exit {
                    Some(rec) => decide(
                        &feed.st,
                        accepted.is_set(),
                        (rec.signal == 0).then_some(rec.code),
                        &feed.stderr,
                    ),
                    None => Outcome::HostLost {
                        detail: "the step host was lost before the agent finished".into(),
                    },
                }
            };
            let _ = tx.send(AgentEvent::Finished(outcome));
        });
    }

    let sock2 = mason_step_host::host::sock_path(&h.root.join(&id));
    let cancel_flag = cancelled.clone();
    let done2 = done.clone();
    let canceller: Canceller = Arc::new(move || {
        cancel_flag.store(true, Ordering::SeqCst);
        // First try here; if it does not get through, keep trying off the caller's thread.
        if !stop_host(&sock2) {
            let (sock, done) = (sock2.clone(), done2.clone());
            thread::spawn(move || stop_host_until_done(&sock, &done));
        }
    });
    Box::new(Session {
        rx,
        session_id,
        canceller,
        finished: false,
        invocation,
    })
}

/// What one look at a session calls for.
#[derive(Debug, PartialEq, Eq)]
enum Silence {
    /// Not silent: it printed, a call is in flight, or its wait excuses it.
    Broken,
    /// Quiet, and inside the limits.
    Within,
    /// Past the alert limit, for this long.
    Alert(Duration),
    /// Past the stop limit, for this long.
    Stop(Duration),
}

/// The idle watcher's clock; time is passed in.
struct Quiet {
    /// Since the session last printed or had a call in flight.
    unheard: Instant,
    /// Since the silence last counted: an excused wait starts it again.
    counted: Instant,
}

impl Quiet {
    fn new(now: Instant) -> Quiet {
        Quiet {
            unheard: now,
            counted: now,
        }
    }

    fn look(
        &mut self,
        p: &mason_adapter_api::IdlePolicy,
        now: Instant,
        output: bool,
        busy: bool,
    ) -> Silence {
        if output || busy {
            *self = Quiet::new(now);
        }
        let excused = p.waiting.as_ref().is_some_and(|w| {
            (w.look)(mason_adapter_api::IdleLook {
                output,
                busy,
                quiet: now.saturating_duration_since(self.unheard),
            })
        });
        if excused {
            self.counted = now;
        }
        if output || busy || excused {
            return Silence::Broken;
        }
        let quiet = now.saturating_duration_since(self.counted);
        if !p.stop_after.is_zero() && quiet >= p.stop_after {
            Silence::Stop(quiet)
        } else if !p.alert_after.is_zero() && quiet >= p.alert_after {
            Silence::Alert(quiet)
        } else {
            Silence::Within
        }
    }
}

/// Watch for silence: no new output, no contract call in flight and no wait that
/// excuses it. Past the alert limit it reports the silence; past the stop limit it
/// leaves a note in the host's directory and stops the host. Ends when the session does.
fn watch_idle(
    p: &mason_adapter_api::IdlePolicy,
    dir: &Path,
    sock: &Path,
    seen: &AtomicU64,
    idled: &AtomicBool,
    done: &AtomicBool,
    contract: Option<mason_adapter_api::ContractHandle>,
) {
    let limits: Vec<Duration> = [p.alert_after, p.stop_after]
        .into_iter()
        .filter(|d| !d.is_zero())
        .collect();
    let mut tick = limits.iter().min().map_or(Duration::from_secs(1), |m| {
        (*m / 20).clamp(Duration::from_millis(5), Duration::from_secs(1))
    });
    if let Some(w) = &p.waiting {
        tick = tick.min(w.every);
    }
    let mut clock = Quiet::new(Instant::now());
    let mut last = seen.load(Ordering::SeqCst);
    let mut alerted = false;
    while !done.load(Ordering::SeqCst) {
        thread::sleep(tick);
        let now = seen.load(Ordering::SeqCst);
        let busy = contract.as_ref().is_some_and(|c| c.call_in_flight());
        let output = std::mem::replace(&mut last, now) != now;
        match clock.look(p, Instant::now(), output, busy) {
            Silence::Broken => {
                if alerted {
                    alerted = false;
                    (p.report)(None);
                }
            }
            Silence::Within => {}
            Silence::Alert(quiet) => {
                alerted = true;
                (p.report)(Some(quiet.as_millis() as u64));
            }
            Silence::Stop(quiet) => {
                let mut note = format!(
                    "the session was stopped after {} of silence (no output, no tool call in flight)",
                    human(quiet)
                );
                if let Some(more) = p.waiting.as_ref().and_then(|w| (w.note)()) {
                    note = format!("{note}; {more}");
                }
                let _ = std::fs::write(dir.join(SILENT_MARK), &note);
                idled.store(true, Ordering::SeqCst);
                if alerted {
                    (p.report)(None);
                }
                stop_host(sock);
                return;
            }
        }
    }
    if alerted {
        (p.report)(None);
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::{Quiet, Silence};
    use mason_adapter_api::{IdlePolicy, IdleWait};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn policy(waiting: Arc<AtomicBool>) -> IdlePolicy {
        IdlePolicy {
            alert_after: Duration::from_secs(60),
            stop_after: Duration::from_secs(5400),
            report: Arc::new(|_| {}),
            waiting: Some(IdleWait {
                every: Duration::from_secs(1),
                look: Arc::new(move |_| waiting.load(Ordering::SeqCst)),
                note: Arc::new(|| None),
            }),
        }
    }

    #[test]
    fn a_wait_is_not_silence_however_long_and_the_limits_count_from_its_end() {
        let waiting = Arc::new(AtomicBool::new(true));
        let p = policy(waiting.clone());
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut q = Quiet::new(start);
        for s in [30, 61, 5401, 20_000] {
            assert_eq!(q.look(&p, at(s), false, false), Silence::Broken);
        }
        waiting.store(false, Ordering::SeqCst);
        assert_eq!(q.look(&p, at(20_010), false, false), Silence::Within);
        assert_eq!(
            q.look(&p, at(20_060), false, false),
            Silence::Alert(Duration::from_secs(60))
        );
        assert_eq!(
            q.look(&p, at(25_400), false, false),
            Silence::Stop(Duration::from_secs(5400))
        );
    }

    #[test]
    fn a_quiet_session_with_nothing_to_wait_for_is_alerted_and_stopped() {
        let p = policy(Arc::default());
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut q = Quiet::new(start);
        assert!(matches!(
            q.look(&p, at(61), false, false),
            Silence::Alert(_)
        ));
        assert_eq!(q.look(&p, at(62), true, false), Silence::Broken);
        assert_eq!(q.look(&p, at(100), false, false), Silence::Within);
        assert!(matches!(
            q.look(&p, at(5462), false, false),
            Silence::Stop(_)
        ));
    }
}

fn human(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 120 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// Stream the journal into `feed`. `Some(record)` if the child exited,
/// `None` if the host died without one.
fn follow(
    dir: &Path,
    sock: &Path,
    feed: &mut Feed,
    detach: Option<&dyn Fn() -> bool>,
) -> Option<ExitRecord> {
    let mut have = 0u64;
    while !detach.is_some_and(|stop| stop()) {
        if let Ok(mut c) = HostClient::connect(sock, PREVIOUS, CURRENT, "adapter") {
            if c.attach(have).is_ok() {
                loop {
                    let next = match detach {
                        Some(stop) => c.next_event_until(stop),
                        None => c.next_event(),
                    };
                    match next {
                        Ok(Event::Data { offset, bytes }) if offset == have => {
                            let at = have;
                            have += bytes.len() as u64;
                            feed.chunk(at, &bytes);
                        }
                        Ok(Event::Exit(mut rec)) => {
                            rec.ended_ms = ExitRecord::read(dir).map_or(0, |r| r.ended_ms);
                            let _ = c.release();
                            return Some(rec);
                        }
                        Ok(Event::Heartbeat { .. }) => {}
                        Err(ClientError::Detached) => return None,
                        Ok(Event::Data { .. }) | Err(_) => break,
                    }
                }
            }
        }
        // The socket is unavailable: the host may have finished and left, or died.
        if let Ok(rec) = ExitRecord::read(dir) {
            drain_disk(dir, &mut have, rec.output_len, feed);
            return Some(rec);
        }
        match status_of(dir) {
            Ok(s) if s.state == HostState::Lost => {
                drain_disk(dir, &mut have, u64::MAX, feed);
                return None;
            }
            Err(_) => return None,
            _ => thread::sleep(Duration::from_millis(50)),
        }
    }
    None
}

fn drain_disk(dir: &Path, have: &mut u64, until: u64, feed: &mut Feed) {
    while *have < until {
        let want = ((until - *have).min(64 * 1024)) as usize;
        match read_journal(dir, *have, want) {
            Ok(b) if !b.is_empty() => {
                let at = *have;
                *have += b.len() as u64;
                feed.chunk(at, &b);
            }
            _ => break,
        }
    }
}

struct Session {
    rx: Receiver<AgentEvent>,
    session_id: Arc<Mutex<Option<String>>>,
    canceller: Canceller,
    finished: bool,
    /// The host's id: what a restarted controller follows again from byte zero.
    invocation: String,
}

impl SessionHandle for Session {
    fn invocation_id(&self) -> Option<String> {
        Some(self.invocation.clone())
    }

    fn session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn next_event(&mut self) -> Option<AgentEvent> {
        if self.finished {
            return None;
        }
        loop {
            match self.rx.recv_timeout(Duration::from_secs(3600)) {
                Ok(e) => {
                    if matches!(e, AgentEvent::Finished(_)) {
                        self.finished = true;
                    }
                    return Some(e);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.finished = true;
                    return Some(AgentEvent::Finished(Outcome::Crash {
                        detail: "event stream lost".into(),
                    }));
                }
            }
        }
    }

    fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }
}

#[allow(dead_code)]
fn _assert_client_error_is_used(_: ClientError) {}

#[cfg(test)]
mod start_failure_tests {
    use super::without_arguments;

    #[test]
    fn a_failure_to_start_keeps_the_program_and_the_error_not_the_arguments() {
        let cmd = vec!["/x/claude".to_string(), "-p".into(), "long ]: ".repeat(900)];
        let line = format!("step-host: failed to start {cmd:?}: No such file (os error 2)");
        assert_eq!(
            without_arguments(&line).as_deref(),
            Some("step-host: failed to start \"/x/claude\": No such file (os error 2)")
        );
        let alone = format!("step-host: failed to start {:?}: gone", ["/x/claude"]);
        assert_eq!(
            without_arguments(&alone).as_deref(),
            Some("step-host: failed to start \"/x/claude\": gone")
        );
        assert_eq!(without_arguments("claude: command not found"), None);
    }
}

#[cfg(test)]
mod run_of_tests {
    use super::{lost_with_others, run_of};

    #[test]
    fn run_of_names_the_step_run_of_an_invocation_id() {
        assert_eq!(run_of("t7r2-3"), "t7r2");
        assert_eq!(run_of("t7r2u1-3"), "t7r2");
        assert_eq!(run_of("t7r2"), "t7r2");
    }

    #[test]
    fn a_host_with_no_heartbeat_or_no_lost_neighbour_was_not_lost_with_others() {
        let d = tempfile::tempdir().unwrap();
        assert!(!lost_with_others(d.path(), "t1r1-1"));
        std::fs::create_dir_all(d.path().join("t1r1-1")).unwrap();
        std::fs::write(d.path().join("t1r1-1").join("hb"), "1000").unwrap();
        assert!(!lost_with_others(d.path(), "t1r1-1"));
    }
}

#[cfg(test)]
mod stderr_tests {
    use super::push_stderr;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn the_cut_keeps_the_buffer_valid_and_bounded(
            lines in proptest::collection::vec("[a-zé€😀 ]{0,300}", 1..60)
        ) {
            let mut buf = String::new();
            for l in &lines {
                push_stderr(&mut buf, l);
                prop_assert!(buf.len() <= 4000 + 4 + 1 + 1200);
            }
        }
    }
}

#[cfg(test)]
mod replay_tests {
    use super::{Dialect, Feed, ParseState};
    use mason_adapter_api::AgentEvent;
    use std::sync::mpsc::channel;

    #[test]
    fn a_turn_the_journal_already_held_is_a_replay_and_a_later_one_is_not() {
        let line = |id: &str| {
            format!(
                "{{\"type\":\"assistant\",\"message\":{{\"id\":\"{id}\",\"content\":[],\
                 \"usage\":{{\"cache_read_input_tokens\":5}}}}}}\n"
            )
        };
        let (held, new) = (line("a"), line("b"));
        let (tx, rx) = channel();
        let mut feed = Feed {
            st: ParseState::new(Dialect::Claude),
            partial: vec![],
            stderr: String::new(),
            tx,
            session_id: Default::default(),
            progress: None,
            on_tokens: None,
            stream: String::new(),
            seen: Default::default(),
            consumed: 0,
            replay_to: held.len() as u64,
        };
        feed.chunk(0, format!("{held}{new}").as_bytes());
        let turns: Vec<bool> = rx
            .try_iter()
            .filter_map(|e| match e {
                AgentEvent::ReplayedCacheTurn { .. } => Some(true),
                AgentEvent::CacheTurn { .. } => Some(false),
                _ => None,
            })
            .collect();
        assert_eq!(turns, [true, false]);
    }
}
