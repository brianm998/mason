// SPDX-License-Identifier: GPL-3.0-or-later

//! A long `run_check` wait must not cost the whole context again (#1525).
//!
//! An agent that waits on a check for longer than the provider's prompt cache lives comes
//! back to a cold cache and pays to write its whole context again. Per session, chosen from
//! the context's size and how long the check has run, this module does one of three things:
//!
//! - **today's behaviour** (a provider that reports no cache lifetime, or a check that ends
//!   before the cache would lapse): the call returns when the check is done;
//! - **interim answer**: shortly before the lifetime ends the call is answered "still
//!   running, call again". The check goes on in a worker of its own, and the next call with
//!   the same name and scope attaches to it. The short turn between the two reads the whole
//!   context and renews the cache. It costs the agent no work: no turn or budget counts it;
//! - **fresh continuation**: where renewing would cost more than starting over, the agent's
//!   turn is ended and the daemon continues the step in a new session whose brief says what
//!   was changed, what was being checked and the result.
//!
//! The lifetime is what the provider's usage fields say was written (`CacheTurn`), never a
//! constant. The lifetime runs from the session's last model turn, whose time is kept in the
//! task's folder so that a restarted daemon does not count it again from zero. Nothing here
//! does I/O except that file, the thread that runs the check and the clock it is given, so
//! tests inject them.

use mason_adapter_api::contract::{CheckHandler, CheckRun, CheckScope};
use mason_adapter_api::AgentEvent;
use mason_adapters::claude::cache_read_permille;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// How the choice is made. The constants are price ratios, not a provider's lifetime: a
/// 5-minute write costs 1.25 input tokens and a 1-hour write 2. What a cache read costs
/// depends on the session's model ([`cache_read_permille`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    /// The interim answer is given this long before the lifetime ends.
    pub margin: Duration,
    /// Tokens a fresh session writes before it is where the old one was: the step's prompt,
    /// the brief and what it reads again.
    pub fresh_start_tokens: u64,
    /// The longest a retaking of the agent's session slot may wait for the interim turn. A
    /// turn that cannot start in time renews nothing, so the wait goes on as it did.
    pub retake_budget: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            margin: Duration::from_secs(120),
            fresh_start_tokens: 30_000,
            retake_budget: Duration::from_secs(60),
        }
    }
}

/// What to do with a check that is still going at the edge of the cache lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Answer "still running" now; the agent calls again.
    Interim,
    /// End the session and continue in a fresh one.
    Fresh,
}

impl Policy {
    /// How long a call waits before it must answer, from the cache lifetime the provider
    /// reported. `None`: the provider reported none (or one too short to act on), so the call
    /// waits for the check as it always did.
    pub fn interval(&self, ttl_s: Option<u64>) -> Option<Duration> {
        let ttl = Duration::from_secs(ttl_s.filter(|t| *t > 0)?);
        let i = ttl.checked_sub(self.margin)?;
        (i >= Duration::from_secs(30)).then_some(i)
    }

    /// Weighted token cost of writing `tokens` once, by the lifetime written.
    fn write_cost(tokens: u64, ttl_s: u64) -> u64 {
        if ttl_s >= 3600 {
            tokens * 2
        } else {
            tokens * 5 / 4
        }
    }

    /// The check has run `elapsed` and is still going; the context holds `context` tokens of
    /// a session on `model` (empty when not known). Keeping warm costs a read of the whole context per lifetime still to wait; starting
    /// over costs `fresh_start_tokens` written. `expected_left` is what is known of the wait
    /// still ahead; without it a check that has run this long is assumed to run as long again.
    pub fn plan(
        &self,
        ttl_s: u64,
        context: u64,
        elapsed: Duration,
        expected_left: Option<Duration>,
        model: &str,
    ) -> Plan {
        let Some(interval) = self.interval(Some(ttl_s)) else {
            return Plan::Interim;
        };
        let left = expected_left.unwrap_or_else(|| elapsed.max(interval));
        let renewals = left.as_secs().div_ceil(interval.as_secs().max(1));
        let warm = renewals * context * cache_read_permille(model) / 1000;
        let fresh = Self::write_cost(self.fresh_start_tokens, ttl_s);
        if renewals >= 1 && warm > fresh {
            Plan::Fresh
        } else {
            Plan::Interim
        }
    }
}

/// What one resume of the agent after a wait read from the cache and wrote to it, or (kind
/// `first`) what a session's first turn did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeRecord {
    /// `interim`, `final`, `fresh` or `first`.
    pub kind: &'static str,
    /// How long the agent had no model turn.
    pub gap_ms: u64,
    /// The daemon restarted between the last model turn and the answer.
    pub restart: bool,
    pub read: u64,
    pub write_5m: u64,
    pub write_1h: u64,
    pub write_other: u64,
}

impl ResumeRecord {
    pub fn text(&self) -> String {
        format!(
            "{} resume after {} s{}: read {} tokens, wrote {} (5 min {}, 1 h {}, other {})",
            self.kind,
            self.gap_ms / 1000,
            if self.restart {
                " (daemon restarted in between)"
            } else {
                ""
            },
            self.read,
            self.write_5m + self.write_1h + self.write_other,
            self.write_5m,
            self.write_1h,
            self.write_other
        )
    }
}

type Watcher = (Arc<dyn Probe>, Arc<dyn Time>);

#[derive(Default)]
struct FactsInner {
    ttl_s: Option<u64>,
    context: u64,
    /// The session's model as its stream named it; empty until it does.
    model: String,
    /// A model turn was seen, so a later one is not the session's first.
    turned: bool,
    /// A wait ended: the next model turn is the resume it caused.
    mark: Option<(&'static str, u64, bool)>,
    pending: Option<Arc<Pending>>,
    /// What watches the pending check of a fresh continuation.
    watcher: Option<Watcher>,
    /// Where the last turn is kept, and the clock that says when a turn happens.
    keep: Option<(PathBuf, Arc<dyn Time>)>,
    last_turn: Option<LastTurn>,
}

#[derive(Clone, Copy)]
struct LastTurn {
    /// Wall-clock time.
    at_ms: u64,
    /// Read back from the folder: a former daemon saw this turn.
    kept: bool,
}

impl FactsInner {
    /// The longest lifetime written this turn is the one the next turn can rely on.
    fn wrote(&mut self, write_5m: u64, write_1h: u64) {
        if write_1h > 0 {
            self.ttl_s = Some(3600);
        } else if write_5m > 0 {
            self.ttl_s = Some(300);
        }
    }

    /// A model turn happened now: keep when, for a daemon that takes over.
    fn turned(&mut self) {
        let Some((file, time)) = &self.keep else {
            return;
        };
        let at_ms = time.wall_ms();
        self.last_turn = Some(LastTurn { at_ms, kept: false });
        let text = serde_json::json!({ "at_ms": at_ms, "ttl_s": self.ttl_s }).to_string();
        let tmp = file.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}

/// What the stream said of one session's cache, shared by the sink that reads the stream and
/// the check handler that decides.
#[derive(Default)]
pub struct Facts(Mutex<FactsInner>);

impl Facts {
    fn lock(&self) -> std::sync::MutexGuard<'_, FactsInner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The lifetime of what was last written, from its kind. A turn that wrote nothing, or
    /// wrote with no breakdown, leaves what is known as it was.
    pub fn ttl_s(&self) -> Option<u64> {
        self.lock().ttl_s
    }

    pub fn context(&self) -> u64 {
        self.lock().context
    }

    pub fn set_ttl_s(&self, ttl: Option<u64>) {
        self.lock().ttl_s = ttl;
    }

    pub fn model(&self) -> String {
        self.lock().model.clone()
    }

    pub fn set_model(&self, model: &str) {
        self.lock().model = model.to_string();
    }

    pub fn set_context(&self, tokens: u64) {
        self.lock().context = tokens;
    }

    /// Keep the last turn's time and the lifetime in `file`, reading back what a former
    /// daemon left there. Only the first call of a process does anything.
    pub fn keep_in(&self, file: PathBuf, time: Arc<dyn Time>) {
        let mut g = self.lock();
        if g.keep.is_some() {
            return;
        }
        let kept = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        if let Some(v) = kept {
            if let Some(at_ms) = v["at_ms"].as_u64() {
                g.last_turn = Some(LastTurn { at_ms, kept: true });
                g.ttl_s = g.ttl_s.or(v["ttl_s"].as_u64());
            }
        }
        g.keep = Some((file, time));
    }

    /// How long ago the last model turn was at `wall_ms`, and whether a former daemon saw it.
    /// A clock that went backwards counts as no time passed.
    fn since_turn(&self, wall_ms: u64) -> Option<(u64, bool)> {
        self.lock()
            .last_turn
            .map(|t| (wall_ms.saturating_sub(t.at_ms), t.kept))
    }

    /// Take an event of the stream. A `CacheTurn` that follows a marked wait is the resume's
    /// cost, and the first one of all is what the session began with; both are returned for
    /// recording.
    pub fn observe(&self, ev: &AgentEvent) -> Option<ResumeRecord> {
        let mut g = self.lock();
        match ev {
            AgentEvent::Context { used, .. } => {
                g.context = *used;
                None
            }
            AgentEvent::CacheTurn {
                read,
                write_5m,
                write_1h,
                write_other,
            } => {
                g.wrote(*write_5m, *write_1h);
                g.turned();
                let first = !std::mem::replace(&mut g.turned, true);
                let (kind, gap_ms, restart) =
                    g.mark.take().or(first.then_some(("first", 0, false)))?;
                Some(ResumeRecord {
                    kind,
                    gap_ms,
                    restart,
                    read: *read,
                    write_5m: *write_5m,
                    write_1h: *write_1h,
                    write_other: *write_other,
                })
            }
            AgentEvent::ReplayedCacheTurn { write_5m, write_1h } => {
                g.wrote(*write_5m, *write_1h);
                None
            }
            _ => None,
        }
    }

    /// The agent is about to be answered after `gap_ms` without a model turn.
    pub fn mark_resume(&self, kind: &'static str, gap_ms: u64, restart: bool) {
        self.lock().mark = Some((kind, gap_ms, restart));
    }

    fn set_pending(&self, p: Arc<Pending>, watcher: Option<Watcher>) {
        let mut g = self.lock();
        g.pending = Some(p);
        g.watcher = watcher;
    }

    /// The check a fresh continuation waits for, taken: its name, scope and reply text.
    /// Waits while `still_open` says the step is wanted; `None` when it is not, or when no
    /// check was left pending.
    pub fn await_fresh(&self, still_open: &dyn Fn() -> bool) -> Option<Finished> {
        let (p, watcher) = {
            let g = self.lock();
            (g.pending.clone()?, g.watcher.clone())
        };
        loop {
            if let Some(f) = p.take_if_done(Duration::from_secs(2)) {
                self.lock().pending = None;
                return Some(f);
            }
            if !still_open() {
                return None;
            }
            // No second start here: the new session is told and asks again.
            if let Some((probe, time)) = &watcher {
                if p.orphaned(&**probe, &**time) {
                    let holds = probe.holds();
                    tracing::warn!(check = %p.name, %holds, "the check has nothing left to start it");
                    probe.abandon();
                    self.lock().pending = None;
                    return Some(Finished {
                        name: p.name.clone(),
                        scope: p.scope.clone(),
                        passed: None,
                        text: lost_text(&holds, false),
                    });
                }
            }
        }
    }
}

/// What the agent is told of a check that was given up.
fn lost_text(holds: &str, twice: bool) -> String {
    format!(
        "The check could not be run{}: for {} min it had no command, no lease and no request \
         waiting in the broker ({holds}). This is a fault of MASON, not of your change. Call \
         `run_check` again.",
        if twice {
            ", and neither could the one started in its place"
        } else {
            ""
        },
        ORPHAN_AFTER.as_secs() / 60
    )
}

/// The facts of one step run's session, made on first use.
pub fn facts(run: u64) -> Arc<Facts> {
    static M: OnceLock<Mutex<HashMap<u64, Arc<Facts>>>> = OnceLock::new();
    M.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(run)
        .or_default()
        .clone()
}

/// A finished check, as the brief of a fresh session tells it.
pub struct Finished {
    pub name: String,
    pub scope: String,
    pub passed: Option<bool>,
    pub text: String,
}

/// One check running in a worker of its own.
pub struct Pending {
    key: String,
    name: String,
    scope: String,
    /// When it began, by the injected clock.
    started_ms: u64,
    /// The early-red watch's generation of this run (0: none, #1610).
    gen: u64,
    result: Mutex<Option<CheckRun>>,
    cv: Condvar,
    taken: AtomicBool,
    /// The call, to start it again.
    call: (String, CheckScope),
    /// This run is the second: the first was given up.
    again: bool,
    /// Since when every look found nothing, and when the last look was.
    watch: Mutex<(Option<u64>, Option<u64>)>,
}

impl Pending {
    fn finish(&self, r: CheckRun) {
        *self.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        self.cv.notify_all();
    }

    fn take(&self) -> Option<CheckRun> {
        let r = self.result.lock().unwrap_or_else(|e| e.into_inner()).take();
        if r.is_some() {
            self.taken.store(true, Ordering::SeqCst);
        }
        r
    }

    /// Has the check had nothing at all for [`ORPHAN_AFTER`], by `time`?
    fn orphaned(&self, probe: &dyn Probe, time: &dyn Time) -> bool {
        let now = time.now_ms();
        let mut w = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        if w.1
            .is_some_and(|t| now.saturating_sub(t) < LOOK_EVERY.as_millis() as u64)
        {
            return false;
        }
        w.1 = Some(now);
        let nothing = probe.standing() == Standing::Nothing
            && self
                .result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
        if !nothing {
            w.0 = None;
            return false;
        }
        let since = *w.0.get_or_insert(now);
        now.saturating_sub(since) >= ORPHAN_AFTER.as_millis() as u64
    }

    fn take_if_done(&self, limit: Duration) -> Option<Finished> {
        {
            let g = self.result.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .cv
                .wait_timeout_while(g, limit, |r| r.is_none())
                .unwrap_or_else(|e| e.into_inner());
        }
        let r = self.take()?;
        let (passed, text) = match r {
            CheckRun::Done { passed, summary } => (Some(passed), summary),
            CheckRun::Running { summary } | CheckRun::Long { id: summary } => (None, summary),
            CheckRun::Unknown => (None, "unknown check".into()),
        };
        Some(Finished {
            name: self.name.clone(),
            scope: self.scope.clone(),
            passed,
            text,
        })
    }
}

/// The clock and the wait, injected so that no test sleeps.
pub trait Time: Send + Sync {
    fn now_ms(&self) -> u64;
    /// Milliseconds since the Unix epoch: the only time that means the same after a restart.
    fn wall_ms(&self) -> u64;
    /// Wait for `p` for at most `limit`; true if it has finished.
    fn wait(&self, p: &Pending, limit: Duration) -> bool;
}

/// The real clock.
pub struct RealTime(std::time::Instant);

impl Default for RealTime {
    fn default() -> Self {
        RealTime(std::time::Instant::now())
    }
}

impl Time for RealTime {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }

    fn wall_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    fn wait(&self, p: &Pending, limit: Duration) -> bool {
        let g = p.result.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) =
            p.cv.wait_timeout_while(g, limit, |r| r.is_none())
                .unwrap_or_else(|e| e.into_inner());
        g.is_some()
    }
}

/// Where the check in hand stands now, from the daemon's live view (#4812).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// A command of it is out; the first one started `for_ms` ago.
    Running { for_ms: u64 },
    /// A request of it waits in the broker. `ran`: an earlier command of it did run.
    Queued {
        class: String,
        /// 1 is next in line.
        place: usize,
        for_ms: u64,
        why: String,
        ran: bool,
    },
    /// It waits on something the broker does not queue (a node, a takeover).
    Waiting { on: String },
    /// It holds a lease and has no command out.
    Holding,
    /// No command, no lease, no waiting request and no named wait.
    Nothing,
}

/// The daemon's view of the check, injected so that tests fake it.
pub trait Probe: Send + Sync {
    /// A new run of the check begins.
    fn begin(&self);
    fn standing(&self) -> Standing;
    /// What the broker holds for the task, for the log.
    fn holds(&self) -> String;
    /// The run in hand is given up: close what it left open.
    fn abandon(&self);
}

/// How long a check may have no command, lease or waiting request before it is started again.
pub const ORPHAN_AFTER: Duration = Duration::from_secs(600);
/// The longest a wait goes without looking for such a check.
const WATCH_SLICE: Duration = Duration::from_secs(30);
/// The shortest time between two looks: each one reads the broker.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// What the wrapper needs of the agent's session slot.
pub trait AgentSlot: Send + Sync {
    /// The agent waits on a check again: its slot goes back.
    fn give_back(&self);
    /// Take the slot back for a short turn, waiting at most `budget`. False: not in time, and
    /// the agent does not hold one.
    fn retake_within(&self, budget: Duration) -> bool;
}

/// The key of a check call: its name and what it narrows to, not the call's id.
fn key_of(name: &str, scope: &CheckScope) -> String {
    format!(
        "{name}|{:?}|{:?}|{}|{}|{}|{:?}",
        scope.tests, scope.packages, scope.changed, scope.full, scope.merge_base, scope.suite
    )
}

fn scope_words(scope: &CheckScope) -> String {
    let mut parts = vec![];
    if let Some(s) = &scope.suite {
        parts.push(format!("suite {s}"));
    }
    if !scope.tests.is_empty() {
        parts.push(format!("tests {}", scope.tests.join(", ")));
    }
    if !scope.packages.is_empty() {
        parts.push(format!("packages {}", scope.packages.join(", ")));
    }
    if scope.changed {
        parts.push("changed".into());
    }
    if parts.is_empty() {
        "everything the step tests".into()
    } else {
        parts.join("; ")
    }
}

/// A [`CheckHandler`] that runs the inner one in a worker and answers per [`Policy`].
pub struct LongWait<H: CheckHandler + 'static> {
    inner: Arc<H>,
    slot: Arc<dyn AgentSlot>,
    facts: Arc<Facts>,
    policy: Policy,
    time: Arc<dyn Time>,
    pending: Mutex<Option<Arc<Pending>>>,
    /// The last reply was not a check's answer: the inner handler is not told it was written.
    interim: AtomicBool,
    /// Failures seen while the check runs, told to the waiting call (#1610).
    early: Option<crate::earlyred::Early>,
    /// The daemon's view of the check, and the task it is of (for the log).
    probe: Option<(u64, Arc<dyn Probe>)>,
}

/// How a wait for a run ended.
enum Waited {
    Done,
    News(String),
    Timeout,
    /// The check was given up twice: the answer says so.
    Lost(CheckRun),
}

/// How often a wait looks for news of a failure.
const NEWS_SLICE: Duration = Duration::from_millis(250);
/// A check that ends soon answers its verdict; news of a failure is for checks still going
/// after this long.
const NEWS_AFTER: Duration = Duration::from_secs(30);
/// The longest an ended run is waited for before a new one starts.
const END_GRACE: Duration = Duration::from_secs(30);

impl<H: CheckHandler + 'static> LongWait<H> {
    pub fn new(
        inner: Arc<H>,
        slot: Arc<dyn AgentSlot>,
        facts: Arc<Facts>,
        policy: Policy,
        time: Arc<dyn Time>,
        early: Option<crate::earlyred::Early>,
    ) -> Self {
        LongWait {
            inner,
            slot,
            facts,
            policy,
            time,
            pending: Mutex::new(None),
            interim: AtomicBool::new(false),
            early,
            probe: None,
        }
    }

    /// Watch the check of `task` through `probe` (#4812): the interim answer says where it
    /// stands, and one with nothing to start it is started again.
    pub fn with_probe(mut self, task: u64, probe: Arc<dyn Probe>) -> Self {
        self.probe = Some((task, probe));
        self
    }

    /// How long the agent has had no model turn, and whether the daemon restarted meanwhile.
    /// With no kept turn, the time since this call began.
    fn gap(&self, call_start: u64) -> (u64, bool) {
        self.facts
            .since_turn(self.time.wall_ms())
            .unwrap_or_else(|| (self.time.now_ms().saturating_sub(call_start), false))
    }

    fn mark(&self, kind: &'static str, call_start: u64) {
        let (gap, restart) = self.gap(call_start);
        self.facts.mark_resume(kind, gap, restart);
    }

    /// Wait for `p` for at most `limit`, looking for news of a failure on the way, and for a
    /// check that nothing will start: `p` then becomes the run started in its place.
    fn wait_news(&self, p: &mut Arc<Pending>, limit: Duration) -> Waited {
        let step = match (&self.early, &self.probe) {
            (Some(_), _) => NEWS_SLICE,
            (None, Some(_)) => WATCH_SLICE,
            (None, None) => limit,
        };
        let mut left = limit;
        loop {
            let slice = left.min(step);
            if self.time.wait(p, slice) {
                return Waited::Done;
            }
            // `news` marks the news told, so it is asked for only once the check is old enough.
            if let Some(e) = &self.early {
                let age = self.time.now_ms().saturating_sub(p.started_ms);
                if age >= NEWS_AFTER.as_millis() as u64 {
                    if let Some(n) = e.watch.news(p.gen) {
                        return Waited::News(n);
                    }
                }
            }
            if let Some((task, probe)) = &self.probe {
                if p.orphaned(&**probe, &*self.time) {
                    match self.start_again(*task, &**probe, p) {
                        Ok(new) => *p = new,
                        Err(r) => return Waited::Lost(r),
                    }
                }
            }
            left = left.saturating_sub(slice);
            if left.is_zero() {
                return Waited::Timeout;
            }
        }
    }

    /// `p` has nothing to start it. The first time, it is given up and the same call is run
    /// again (which also ends whatever of `p` still waits); the second time, `Err` is the
    /// answer for the agent.
    fn start_again(
        &self,
        task: u64,
        probe: &dyn Probe,
        p: &Arc<Pending>,
    ) -> Result<Arc<Pending>, CheckRun> {
        let holds = probe.holds();
        tracing::warn!(
            task,
            check = %p.name,
            scope = %p.scope,
            again = p.again,
            %holds,
            "the check has no command, lease or waiting request"
        );
        probe.abandon();
        if p.again {
            p.taken.store(true, Ordering::SeqCst);
            return Err(CheckRun::Done {
                passed: false,
                summary: lost_text(&holds, true),
            });
        }
        let (name, scope) = &p.call;
        let new = self.start(name, scope, p.started_ms, true);
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(new.clone());
        Ok(new)
    }

    /// Run `name` in a worker of its own.
    fn start(&self, name: &str, scope: &CheckScope, started_ms: u64, again: bool) -> Arc<Pending> {
        if let Some((_, probe)) = &self.probe {
            probe.begin();
        }
        let gen = self.early.as_ref().map_or(0, |e| e.watch.begin((e.tree)()));
        let p = Arc::new(Pending {
            key: key_of(name, scope),
            name: name.to_string(),
            scope: scope_words(scope),
            started_ms,
            gen,
            result: Mutex::new(None),
            cv: Condvar::new(),
            taken: AtomicBool::new(false),
            call: (name.to_string(), scope.clone()),
            again,
            watch: Mutex::new((None, None)),
        });
        let (inner, worker) = (self.inner.clone(), p.clone());
        std::thread::spawn(move || {
            let (name, scope) = &worker.call;
            let r = inner.run_scoped(name, scope);
            worker.finish(r);
        });
        p
    }

    /// The interim answer: where the check stands, not how long the call has waited.
    fn interim_text(&self, elapsed: Duration) -> String {
        const AGAIN: &str = "Nothing is lost. Call `run_check` again with the same arguments: \
                             the call attaches to this run. Do not start other work meanwhile.";
        let min = |ms: u64| ms / 60_000;
        let at = match self.probe.as_ref().map(|(_, p)| p.standing()) {
            None => format!("It has run {} min and goes on.", elapsed.as_secs() / 60),
            Some(Standing::Running { for_ms }) => {
                format!("It has run {} min and goes on.", min(for_ms))
            }
            Some(Standing::Queued {
                class,
                place,
                for_ms,
                why,
                ran,
            }) => format!(
                "It is queued for {class}, {} in line, for {} min; {}.\n{why}\n",
                mason_scheduler::ordinal(place),
                min(for_ms),
                if ran {
                    "no command is running now"
                } else {
                    "no command has started"
                }
            ),
            Some(Standing::Waiting { on }) => {
                format!("It is waiting for {on}; no command is running.")
            }
            Some(Standing::Holding) => "It holds its slot; no command is running yet.".into(),
            Some(Standing::Nothing) => format!(
                "It has no command, lease or waiting request. If that lasts {} min it is started \
                 again.",
                ORPHAN_AFTER.as_secs() / 60
            ),
        };
        format!("{at} {AGAIN}")
    }

    /// The answer that tells the agent of a failure while the check goes on, when its session
    /// slot can be had in time; `None` otherwise (the wait goes on).
    fn news_reply(&self, news: &str, call_start: u64) -> Option<CheckRun> {
        if !self.slot.retake_within(self.policy.retake_budget) {
            return None;
        }
        self.mark("interim", call_start);
        self.interim.store(true, Ordering::SeqCst);
        Some(CheckRun::Running {
            summary: format!(
                "FAILED so far (the check is not over):\n{news}\nThe check is still running; \
                 nothing is lost. Call `run_check` again with the same arguments to wait for its \
                 end. To start fixing now, change the tree and call `run_check` again: this run \
                 is then ended, red and unfinished (never green, never proof), and a new one \
                 starts."
            ),
        })
    }

    /// Wait until the run is done, answering early with news of a failure when there is one.
    /// `Err` is the early answer; `Ok` means the run is done.
    fn wait_done(&self, p: &mut Arc<Pending>, call_start: u64) -> Result<(), CheckRun> {
        loop {
            match self.wait_news(p, Duration::from_secs(3600)) {
                Waited::Done => return Ok(()),
                Waited::News(n) => {
                    if let Some(r) = self.news_reply(&n, call_start) {
                        return Err(r);
                    }
                }
                Waited::Timeout => {}
                Waited::Lost(r) => return Err(r),
            }
        }
    }

    /// The pending run of this call, or a new one. `true` when the call attached.
    fn find_or_start(&self, name: &str, scope: &CheckScope) -> (Arc<Pending>, bool) {
        let key = key_of(name, scope);
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = g.as_ref() {
            if p.key == key && !p.taken.load(Ordering::SeqCst) {
                // A run that has failed, on a tree the agent has since changed, is ended: the
                // agent is fixing, and its answer would be about the old tree (#1610).
                let stale = self.early.as_ref().filter(|_| p.gen != 0).filter(|e| {
                    e.watch.red(p.gen) && e.watch.began_on(p.gen).is_some_and(|t| t != (e.tree)())
                });
                match stale {
                    None => return (p.clone(), true),
                    Some(e) => {
                        e.watch.end(p.gen);
                        // Its bookkeeping settles before the new run's begins.
                        let r = p.result.lock().unwrap_or_else(|e| e.into_inner());
                        let _ =
                            p.cv.wait_timeout_while(r, END_GRACE, |r| r.is_none())
                                .unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
        }
        let p = self.start(name, scope, self.time.now_ms(), false);
        *g = Some(p.clone());
        (p, false)
    }

    fn reply_of(&self, p: &Pending, call_start: u64) -> CheckRun {
        let r = p.take().unwrap_or(CheckRun::Unknown);
        // A short wait is no resume worth a record.
        let (gap, restart) = self.gap(call_start);
        if gap >= 60_000 {
            self.facts.mark_resume("final", gap, restart);
        }
        r
    }
}

impl<H: CheckHandler + 'static> CheckHandler for LongWait<H> {
    fn run(&self, name: &str) -> CheckRun {
        self.run_scoped(name, &CheckScope::default())
    }

    fn run_scoped(&self, name: &str, scope: &CheckScope) -> CheckRun {
        self.interim.store(false, Ordering::SeqCst);
        let call_start = self.time.now_ms();
        let (mut p, attached) = self.find_or_start(name, scope);
        if attached {
            // The agent is awake and holds its slot; it waits again.
            self.slot.give_back();
        }
        let ttl_s = self.facts.ttl_s();
        let passed = self
            .facts
            .since_turn(self.time.wall_ms())
            .map_or(Duration::ZERO, |(ms, _)| Duration::from_millis(ms));
        // What is left of the interval since the last turn. A lifetime that has already
        // lapsed has nothing to renew.
        let first = self
            .policy
            .interval(ttl_s)
            .filter(|_| passed < Duration::from_secs(ttl_s.unwrap_or(0)))
            .map(|i| i.saturating_sub(passed));
        let Some(first) = first else {
            // No lifetime to renew: the call returns when the check is done.
            return match self.wait_done(&mut p, call_start) {
                Ok(()) => self.reply_of(&p, call_start),
                Err(r) => r,
            };
        };
        loop {
            match self.wait_news(&mut p, first) {
                Waited::Done => return self.reply_of(&p, call_start),
                Waited::News(n) => {
                    if let Some(r) = self.news_reply(&n, call_start) {
                        return r;
                    }
                }
                Waited::Timeout => break,
                Waited::Lost(r) => return r,
            }
        }
        let now = self.time.now_ms();
        let elapsed = Duration::from_millis(now.saturating_sub(p.started_ms));
        let ttl = self.facts.ttl_s().unwrap_or(0);
        let (context, model) = (self.facts.context(), self.facts.model());
        match self.policy.plan(ttl, context, elapsed, None, &model) {
            Plan::Fresh => {
                let watcher = self
                    .probe
                    .as_ref()
                    .map(|(_, probe)| (probe.clone(), self.time.clone()));
                self.facts.set_pending(p, watcher);
                self.mark("fresh", call_start);
                self.interim.store(true, Ordering::SeqCst);
                CheckRun::Long { id: "fresh".into() }
            }
            Plan::Interim => {
                if self.slot.retake_within(self.policy.retake_budget) {
                    self.mark("interim", call_start);
                    self.interim.store(true, Ordering::SeqCst);
                    CheckRun::Running {
                        summary: self.interim_text(elapsed),
                    }
                } else {
                    // No session in time: an answer now would renew nothing. Wait as before.
                    match self.wait_done(&mut p, call_start) {
                        Ok(()) => self.reply_of(&p, call_start),
                        Err(r) => r,
                    }
                }
            }
        }
    }

    fn answered(&self, name: &str, scope: &CheckScope) {
        if !self.interim.swap(false, Ordering::SeqCst) {
            self.inner.answered(name, scope);
        }
    }
}

/// Keep one resume's cost: in the task's folder, and on the task page as a history line.
pub fn record_resume(dir: &Path, run: u64, rec: &ResumeRecord) {
    use std::io::Write;
    let at = crate::daemon::now_ms();
    let line = format!(
        "{{\"run\":{run},\"at\":{at},\"kind\":\"{}\",\"gap_ms\":{},\"restart\":{},\"read\":{},\"write_5m\":{},\"write_1h\":{},\"write_other\":{}}}\n",
        rec.kind, rec.gap_ms, rec.restart, rec.read, rec.write_5m, rec.write_1h, rec.write_other
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("resumes.jsonl"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// What a fresh session is told on top of the step's own prompt.
pub fn brief(prompt: &str, changed: &str, f: &Finished) -> String {
    let result = match f.passed {
        Some(true) => "PASSED",
        Some(false) => "FAILED",
        None => "ended without a verdict",
    };
    format!(
        "{prompt}\n\n## Continuing in a new session\n\nYour earlier session waited so long for a \
         check that continuing it would have meant reading its whole transcript again, so this \
         session carries on from here. Everything you committed is in the worktree.\n\n\
         What was changed (`git log` and `git status` of the worktree):\n{changed}\n\n\
         What was being checked: `{}`, on {}.\n\nThe result: check {}: {result}.\n{}\n\n\
         Carry on from this result: fix what it shows, or submit if it is green and the change \
         is complete.",
        f.name,
        f.scope,
        f.name,
        f.text.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;

    /// A clock that moves only when a wait runs out. While the test holds the check at its
    /// gate the wait gives up at once (nothing can finish it); once the test has opened the
    /// gate (`open`) it waits for the result however long that takes.
    #[derive(Default)]
    struct Fake {
        now: AtomicU64,
        open: AtomicBool,
    }

    impl Time for Fake {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
        fn wall_ms(&self) -> u64 {
            WALL + self.now.load(Ordering::SeqCst)
        }
        fn wait(&self, p: &Pending, limit: Duration) -> bool {
            let real = if self.open.load(Ordering::SeqCst) {
                Duration::from_secs(60)
            } else {
                Duration::from_millis(10)
            };
            let g = p.result.lock().unwrap();
            let (g, _) = p.cv.wait_timeout_while(g, real, |r| r.is_none()).unwrap();
            if g.is_some() {
                return true;
            }
            self.now
                .fetch_add(limit.as_millis() as u64, Ordering::SeqCst);
            false
        }
    }

    /// The fake wall clock's start.
    const WALL: u64 = 1_800_000_000_000;

    /// A check held by a gate; counts its runs.
    struct Gated {
        runs: AtomicU64,
        gate: Mutex<mpsc::Receiver<()>>,
    }

    impl CheckHandler for Gated {
        fn run(&self, _: &str) -> CheckRun {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let _ = self.gate.lock().unwrap().recv();
            CheckRun::Done {
                passed: true,
                summary: "all green".into(),
            }
        }
    }

    #[derive(Default)]
    struct Slots {
        given: AtomicU64,
        retaken: AtomicU64,
        in_time: AtomicBool,
    }

    impl AgentSlot for Slots {
        fn give_back(&self) {
            self.given.fetch_add(1, Ordering::SeqCst);
        }
        fn retake_within(&self, _: Duration) -> bool {
            self.retaken.fetch_add(1, Ordering::SeqCst);
            self.in_time.load(Ordering::SeqCst)
        }
    }

    struct Rig {
        lw: LongWait<Gated>,
        gate: mpsc::Sender<()>,
        inner: Arc<Gated>,
        slots: Arc<Slots>,
        facts: Arc<Facts>,
        time: Arc<Fake>,
    }

    impl Rig {
        /// Let the held check finish.
        fn release(&self) {
            self.time.open.store(true, Ordering::SeqCst);
            self.gate.send(()).unwrap();
        }
    }

    fn rig(ttl: Option<u64>, context: u64) -> Rig {
        let (tx, rx) = mpsc::channel();
        let inner = Arc::new(Gated {
            runs: AtomicU64::new(0),
            gate: Mutex::new(rx),
        });
        let slots = Arc::new(Slots::default());
        slots.in_time.store(true, Ordering::SeqCst);
        let facts = Arc::new(Facts::default());
        facts.set_ttl_s(ttl);
        facts.set_context(context);
        let time = Arc::new(Fake::default());
        let lw = LongWait::new(
            inner.clone(),
            slots.clone(),
            facts.clone(),
            Policy::default(),
            time.clone(),
            None,
        );
        Rig {
            lw,
            gate: tx,
            inner,
            slots,
            facts,
            time,
        }
    }

    fn text_of(r: &CheckRun) -> &'static str {
        match r {
            CheckRun::Done { .. } => "done",
            CheckRun::Running { .. } => "running",
            CheckRun::Long { .. } => "fresh",
            CheckRun::Unknown => "unknown",
        }
    }

    #[test]
    fn a_check_that_outlasts_the_lifetime_gets_an_interim_answer_and_the_next_call_attaches() {
        let r = rig(Some(3600), 200_000);
        let first = r.lw.run("tests");
        assert_eq!(text_of(&first), "running");
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 1);
        // The interim reply is not a check's answer: the inner handler is not told.
        r.lw.answered("tests", &CheckScope::default());
        // The same call again attaches to the run that is still going; the check then ends.
        r.release();
        let last = r.lw.run("tests");
        assert!(matches!(last, CheckRun::Done { passed: true, .. }));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
        assert_eq!(r.slots.given.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_short_check_behaves_as_today() {
        let r = rig(Some(3600), 200_000);
        r.release();
        let out = r.lw.run("tests");
        assert!(matches!(out, CheckRun::Done { passed: true, .. }));
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_provider_that_reports_no_lifetime_keeps_today_behaviour() {
        let r = rig(None, 900_000);
        std::thread::scope(|s| {
            let h = s.spawn(|| r.lw.run("tests"));
            r.release();
            assert!(matches!(h.join().unwrap(), CheckRun::Done { .. }));
        });
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_large_context_facing_a_long_wait_is_continued_fresh_with_the_brief() {
        let r = rig(Some(3600), 900_000);
        let out = r.lw.run("tests");
        assert_eq!(text_of(&out), "fresh");
        // No session slot was asked for: the agent's turn ends.
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 0);
        r.release();
        let done = r.facts.await_fresh(&|| true).expect("the check's result");
        assert_eq!(done.passed, Some(true));
        let text = brief("TASK", " abc change\n", &done);
        assert!(text.starts_with("TASK"));
        assert!(
            text.contains("abc change") && text.contains("PASSED") && text.contains("all green")
        );
        // Taken once: a later call starts a run of its own.
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_session_in_time_means_no_interim_answer() {
        let r = rig(Some(3600), 100_000);
        r.slots.in_time.store(false, Ordering::SeqCst);
        std::thread::scope(|s| {
            let h = s.spawn(|| r.lw.run("tests"));
            while r.slots.retaken.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            r.release();
            assert!(matches!(h.join().unwrap(), CheckRun::Done { .. }));
        });
    }

    #[test]
    fn the_policy_follows_the_reported_lifetime_and_the_price_of_starting_over() {
        let p = Policy::default();
        assert_eq!(p.interval(None), None);
        assert_eq!(p.interval(Some(3600)), Some(Duration::from_secs(3480)));
        assert_eq!(p.interval(Some(300)), Some(Duration::from_secs(180)));
        assert_eq!(p.interval(Some(60)), None);
        let hour = Duration::from_secs(3600);
        // A modest context is renewed; a very large one, or a very long wait, starts over.
        assert_eq!(p.plan(3600, 200_000, hour, None, ""), Plan::Interim);
        assert_eq!(p.plan(3600, 900_000, hour, None, ""), Plan::Fresh);
        assert_eq!(p.plan(3600, 250_000, hour * 3, None, ""), Plan::Fresh);
        assert_eq!(p.plan(3600, 250_000, hour, Some(hour * 6), ""), Plan::Fresh);
        assert_eq!(p.plan(3600, 250_000, hour, Some(hour), ""), Plan::Interim);
        // The same wait of the same context: dear enough to start over where a read costs a
        // tenth, worth renewing where it costs a twentieth.
        let on = |model| p.plan(3600, 400_000, hour, None, model);
        assert_eq!(on("claude-haiku-5-5"), Plan::Fresh);
        assert_eq!(on("claude-opus-5-6"), Plan::Interim);
        assert_eq!(on("claude-sonnet-5-6[1m]"), Plan::Interim);
        assert_eq!(on("claude-opus-5"), Plan::Fresh);
        assert_eq!(on("some-new-model"), Plan::Fresh);
        assert_eq!(cache_read_permille("claude-fable-5-2-20261101"), 25);
        assert_eq!(cache_read_permille("some-new-model"), 100);
    }

    #[test]
    fn what_a_resume_wrote_and_read_is_recorded_once() {
        let f = Facts::default();
        let turn = |read, w1h| AgentEvent::CacheTurn {
            read,
            write_5m: 0,
            write_1h: w1h,
            write_other: 0,
        };
        let first = f.observe(&turn(0, 50_000)).expect("the first turn");
        assert_eq!((first.kind, first.write_1h), ("first", 50_000));
        assert_eq!(f.ttl_s(), Some(3600));
        f.mark_resume("interim", 3_400_000, false);
        let rec = f.observe(&turn(50_000, 100)).expect("the resume");
        assert_eq!((rec.kind, rec.read, rec.write_1h), ("interim", 50_000, 100));
        assert_eq!(f.observe(&turn(50_100, 10)), None);
        // A turn that wrote nothing keeps the lifetime known.
        assert_eq!(f.ttl_s(), Some(3600));
        let five = AgentEvent::CacheTurn {
            read: 0,
            write_5m: 10,
            write_1h: 0,
            write_other: 0,
        };
        f.observe(&five);
        assert_eq!(f.ttl_s(), Some(300));
    }

    const TURN: AgentEvent = AgentEvent::CacheTurn {
        read: 50_000,
        write_5m: 0,
        write_1h: 100,
        write_other: 0,
    };

    /// A new daemon's rig: the folder holds a turn a former one saw `ago_s` seconds ago.
    fn restarted(tag: &str, ago_s: Option<u64>) -> (Rig, std::path::PathBuf) {
        let file = std::env::temp_dir().join(format!("longwait-{}-{tag}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        if let Some(ago) = ago_s {
            let at = WALL - ago * 1000;
            std::fs::write(&file, format!("{{\"at_ms\":{at},\"ttl_s\":3600}}")).unwrap();
        }
        let r = rig(None, 200_000);
        r.facts.keep_in(file.clone(), r.time.clone());
        (r, file)
    }

    #[test]
    fn a_call_after_a_restart_waits_only_what_is_left_since_the_last_turn() {
        let (r, file) = restarted("left", Some(40 * 60));
        assert_eq!(text_of(&r.lw.run("tests")), "running");
        assert_eq!(r.time.now_ms(), 18 * 60_000);
        let rec = r.facts.observe(&TURN).expect("the resume");
        assert_eq!((rec.gap_ms, rec.restart), (58 * 60_000, true));
        assert!(rec.text().contains("restarted"));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn little_left_of_the_interval_is_answered_at_once() {
        let (r, file) = restarted("little", Some(59 * 60));
        assert_eq!(text_of(&r.lw.run("tests")), "running");
        assert_eq!(r.time.now_ms(), 0);
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn a_lapsed_lifetime_is_not_renewed() {
        let (r, file) = restarted("lapsed", Some(3600));
        std::thread::scope(|s| {
            let h = s.spawn(|| r.lw.run("tests"));
            r.release();
            assert!(matches!(h.join().unwrap(), CheckRun::Done { .. }));
        });
        assert_eq!(r.slots.retaken.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn with_no_kept_turn_the_whole_interval_is_waited() {
        let (r, file) = restarted("none", None);
        r.facts.set_ttl_s(Some(3600));
        assert_eq!(text_of(&r.lw.run("tests")), "running");
        assert_eq!(r.time.now_ms(), 58 * 60_000);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn the_turn_is_read_back_by_new_facts_and_replayed_events_do_not_move_it() {
        let (r, file) = restarted("kept", None);
        r.time.now.store(5_000, Ordering::SeqCst);
        r.facts.observe(&TURN);
        r.time.now.store(65_000, Ordering::SeqCst);
        let fresh = Facts::default();
        fresh.keep_in(file.clone(), r.time.clone());
        assert_eq!(fresh.ttl_s(), Some(3600));
        fresh.observe(&AgentEvent::ReplayedCacheTurn {
            write_5m: 0,
            write_1h: 10,
        });
        assert_eq!(fresh.since_turn(r.time.wall_ms()), Some((60_000, true)));
        // A wall clock that went backwards: no time passed.
        assert_eq!(fresh.since_turn(WALL), Some((0, true)));
        let again = Facts::default();
        again.keep_in(file.clone(), r.time.clone());
        assert_eq!(again.since_turn(r.time.wall_ms()), Some((60_000, true)));
        let _ = std::fs::remove_file(file);
    }

    /// A check that reports a failure at once and then blocks on a marker file (#1610). Run 2,
    /// when `second_green`, answers green at once.
    struct Blocked {
        watch: Arc<crate::earlyred::Watch>,
        runs: AtomicU64,
        marker: std::path::PathBuf,
        saw_ended: AtomicBool,
        line: &'static str,
        second_green: bool,
    }

    impl CheckHandler for Blocked {
        fn run(&self, _: &str) -> CheckRun {
            let n = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
            let gen = self.watch.current();
            if n >= 2 && self.second_green {
                return CheckRun::Done {
                    passed: true,
                    summary: "all green".into(),
                };
            }
            self.watch.note(gen, "test ok::fine ... ok");
            self.watch.note(gen, self.line);
            loop {
                if self.marker.exists() {
                    return CheckRun::Done {
                        passed: self.line.is_empty(),
                        summary: "final".into(),
                    };
                }
                if self.watch.ended(gen) {
                    self.saw_ended.store(true, Ordering::SeqCst);
                    return CheckRun::Done {
                        passed: false,
                        summary: crate::earlyred::ENDED.into(),
                    };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    struct EarlyRig {
        lw: LongWait<Blocked>,
        inner: Arc<Blocked>,
        time: Arc<Fake>,
        tree: Arc<AtomicU64>,
    }

    fn early_rig(tag: &str, line: &'static str, second_green: bool) -> EarlyRig {
        let marker = std::env::temp_dir().join(format!("early-red-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let watch = Arc::new(crate::earlyred::Watch::default());
        let inner = Arc::new(Blocked {
            watch: watch.clone(),
            runs: AtomicU64::new(0),
            marker,
            saw_ended: AtomicBool::new(false),
            line,
            second_green,
        });
        let slots = Arc::new(Slots::default());
        slots.in_time.store(true, Ordering::SeqCst);
        let time = Arc::new(Fake::default());
        let tree = Arc::new(AtomicU64::new(1));
        let t = tree.clone();
        let lw = LongWait::new(
            inner.clone(),
            slots,
            Arc::new(Facts::default()),
            Policy::default(),
            time.clone(),
            Some(crate::earlyred::Early {
                watch,
                tree: Arc::new(move || t.load(Ordering::SeqCst).to_string()),
            }),
        );
        EarlyRig {
            lw,
            inner,
            time,
            tree,
        }
    }

    impl EarlyRig {
        fn finish(&self) {
            self.time.open.store(true, Ordering::SeqCst);
            std::fs::write(&self.inner.marker, b"go").unwrap();
        }
    }

    #[test]
    fn early_red_failure_is_told_while_the_check_is_still_blocked() {
        let r = early_rig("told", "test m::bad ... FAILED", false);
        let first = r.lw.run("tests");
        let CheckRun::Running { summary } = &first else {
            panic!("expected STILL RUNNING, got {}", text_of(&first));
        };
        assert!(summary.contains("m::bad") && summary.contains("FAILED so far"));
        // The inner run is blocked on the marker: it has not finished.
        assert!(!r.inner.marker.exists());
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
        r.lw.answered("tests", &CheckScope::default());
        // The same call, tree unchanged, attaches and gets the final answer.
        r.finish();
        let last = r.lw.run("tests");
        assert!(matches!(&last, CheckRun::Done { passed: false, summary } if summary == "final"));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(&r.inner.marker);
    }

    #[test]
    fn early_red_a_check_that_ends_soon_answers_its_verdict_not_news() {
        let r = early_rig("soon", "test m::bad ... FAILED", false);
        r.finish();
        let out = r.lw.run("tests");
        assert!(matches!(&out, CheckRun::Done { passed: false, summary } if summary == "final"));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(&r.inner.marker);
    }

    #[test]
    fn early_red_a_run_without_a_failure_line_answers_once_at_its_end() {
        let r = early_rig("green", "", false);
        r.finish();
        let out = r.lw.run("tests");
        assert!(matches!(out, CheckRun::Done { passed: true, .. }));
        let _ = std::fs::remove_file(&r.inner.marker);
    }

    #[test]
    fn early_red_a_changed_tree_ends_the_unfinished_run_and_starts_a_new_one() {
        let r = early_rig("ended", "test m::bad ... FAILED", true);
        let first = r.lw.run("tests");
        assert_eq!(text_of(&first), "running");
        r.lw.answered("tests", &CheckScope::default());
        // The agent fixes something and asks again.
        r.tree.store(2, Ordering::SeqCst);
        r.time.open.store(true, Ordering::SeqCst);
        let second = r.lw.run("tests");
        assert!(
            r.inner.saw_ended.load(Ordering::SeqCst),
            "the old run was ended"
        );
        assert!(matches!(second, CheckRun::Done { passed: true, .. }));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 2);
        // The ended run was never answered as a check result: the marker was never written.
        assert!(!r.inner.marker.exists());
    }

    /// The daemon's view, set by the test. With `tick`, each look moves the clock that much.
    struct View {
        at: Mutex<Standing>,
        abandoned: AtomicU64,
        tick: Option<(Arc<Fake>, u64)>,
    }

    impl Probe for View {
        fn begin(&self) {}
        fn standing(&self) -> Standing {
            if let Some((time, ms)) = &self.tick {
                time.now.fetch_add(*ms, Ordering::SeqCst);
            }
            self.at.lock().unwrap().clone()
        }
        fn holds(&self) -> String {
            "leases held: nothing".into()
        }
        fn abandon(&self) {
            self.abandoned.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn watched(ttl: Option<u64>, at: Standing) -> (Rig, Arc<View>) {
        let mut r = rig(ttl, 100_000);
        let view = Arc::new(View {
            at: Mutex::new(at),
            abandoned: AtomicU64::new(0),
            tick: None,
        });
        r.lw = r.lw.with_probe(7, view.clone());
        (r, view)
    }

    fn summary_of(r: CheckRun) -> String {
        match r {
            CheckRun::Running { summary } => summary,
            CheckRun::Done { summary, .. } => summary,
            other => panic!("{}", text_of(&other)),
        }
    }

    #[test]
    fn a_check_that_has_not_started_is_queued_and_a_started_one_is_running() {
        let (r, view) = watched(
            Some(3600),
            Standing::Queued {
                class: "test-suite".into(),
                place: 2,
                for_ms: 58 * 60_000,
                why: "behind #9".into(),
                ran: false,
            },
        );
        let queued = summary_of(r.lw.run("tests"));
        assert!(
            queued.starts_with(
                "It is queued for test-suite, 2nd in line, for 58 min; no command has started."
            ),
            "{queued}"
        );
        assert!(
            queued.contains("behind #9") && !queued.contains("has run"),
            "{queued}"
        );
        *view.at.lock().unwrap() = Standing::Running { for_ms: 7 * 60_000 };
        let running = summary_of(r.lw.run("tests"));
        assert!(running.starts_with("It has run 7 min"), "{running}");
        // A check with somewhere to go is never started again.
        assert_eq!(view.abandoned.load(Ordering::SeqCst), 0);
        r.release();
        assert!(matches!(
            r.lw.run("tests"),
            CheckRun::Done { passed: true, .. }
        ));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_check_with_nothing_to_start_it_is_started_again_once_then_refused() {
        let (r, view) = watched(None, Standing::Nothing);
        let out = r.lw.run("tests");
        assert!(matches!(out, CheckRun::Done { passed: false, .. }));
        let text = summary_of(out);
        assert!(
            text.contains("could not be run") && text.contains("leases held: nothing"),
            "{text}"
        );
        assert!(r.time.now_ms() >= 2 * ORPHAN_AFTER.as_millis() as u64);
        assert_eq!(view.abandoned.load(Ordering::SeqCst), 2);
        while r.inner.runs.load(Ordering::SeqCst) < 2 {
            std::thread::yield_now();
        }
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 2);
        // The next call is a check of its own.
        *view.at.lock().unwrap() = Standing::Holding;
        r.time.open.store(true, Ordering::SeqCst);
        for _ in 0..3 {
            r.gate.send(()).unwrap();
        }
        assert!(matches!(
            r.lw.run("tests"),
            CheckRun::Done { passed: true, .. }
        ));
        assert_eq!(r.inner.runs.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_fresh_continuation_is_told_of_a_check_with_nothing_to_start_it() {
        let mut r = rig(Some(3600), 900_000);
        let view = Arc::new(View {
            at: Mutex::new(Standing::Nothing),
            abandoned: AtomicU64::new(0),
            tick: Some((r.time.clone(), ORPHAN_AFTER.as_millis() as u64)),
        });
        // Watched only once the session has ended, so that the call itself starts nothing again.
        assert_eq!(text_of(&r.lw.run("tests")), "fresh");
        r.lw = r.lw.with_probe(7, view.clone());
        let p = r.facts.lock().pending.clone().expect("the pending check");
        r.facts.set_pending(p, Some((view.clone(), r.time.clone())));
        let done = r.facts.await_fresh(&|| true).expect("an answer");
        assert_eq!(done.passed, None);
        assert!(done.text.contains("could not be run"), "{}", done.text);
        assert_eq!(view.abandoned.load(Ordering::SeqCst), 1);
        r.release();
    }
}
