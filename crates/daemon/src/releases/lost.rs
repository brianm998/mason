// SPDX-License-Identifier: GPL-3.0-or-later

//! The watchdog over release builds with no outcome (task 3759, decision 3707). A build is
//! **lost** when its provider run ended [`GRACE_MS`] ago and following it again has not
//! settled it, and **slow** when it has run longer than the larger of [`SLOW_FLOOR_MS`] and
//! three times the train's typical build. Both are warnings. The watchdog records no outcome
//! and cancels, reruns and deletes nothing: the one thing it does is follow a build nothing
//! follows, through the path a restart uses (task 3733). What it knows is kept in memory.

use super::runner::{run_of, span_of, waiting_for_runner, DEST_STEP, JOB_STEP};
use mason_adapter_api::release_provider::{ReleaseProvider, RunEnd, RunRef};
use mason_adapter_api::service::ErrorKind;
use mason_core::*;
use mason_engine::World;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const MINUTE_MS: u64 = 60_000;
/// Between two questions to the provider about one build.
pub const ASK_EVERY_MS: u64 = 5 * MINUTE_MS;
/// How long an ended run may stand with no outcome.
pub const GRACE_MS: u64 = 10 * MINUTE_MS;
/// No build is slow before this.
pub const SLOW_FLOOR_MS: u64 = 3 * 60 * MINUTE_MS;
/// Ready builds a train needs before its typical time counts.
const MIN_HISTORY: usize = 3;

/// What became of the watchdog's one try to follow a build again.
pub enum Followed {
    /// It is followed now.
    Started,
    /// Its lock is held: something follows it, or another build on the same bump branch.
    Held,
    /// It cannot be followed.
    Cannot(String),
}

/// What the watchdog asks of the outside.
pub trait Probe {
    /// The provider of the build's train; `None` when it cannot be set up, which is treated
    /// like an outage.
    fn provider(&self, r: &BuildRecord) -> Option<Arc<dyn ReleaseProvider>>;
    fn follow(&self, r: &BuildRecord) -> Followed;
}

/// One flagged build, in the words all three places show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub id: ReleaseId,
    pub project: ProjectId,
    pub train: String,
    /// MASON lost track of it; otherwise it has only run too long.
    pub lost: bool,
    pub line: String,
    /// The command to run and the run's link.
    pub detail: String,
}

#[derive(Clone, Debug)]
enum Verdict {
    /// What the provider says of the run, after its name: `says it failed`.
    Lost(String),
    Slow {
        ran_ms: u64,
        usual_ms: Option<u64>,
    },
}

#[derive(Clone, Debug, Default)]
struct Seen {
    next_ask: u64,
    ended_since: Option<u64>,
    followed_at: Option<u64>,
    url: String,
    verdict: Option<Verdict>,
}

#[derive(Default)]
pub struct Watch {
    seen: Mutex<BTreeMap<ReleaseId, Seen>>,
}

fn open(r: &BuildRecord) -> bool {
    !r.finished() && r.cancel_reason.is_empty()
}

/// Waiting at the release gate has its own limit (task 3060).
fn at_gate(r: &BuildRecord) -> bool {
    r.steps
        .iter()
        .any(|s| s.name == "gate" && s.state == ReleaseStepState::Started)
}

fn retried(r: &BuildRecord) -> bool {
    r.runs.iter().any(|x| x.step == super::alerts::RETRY_MARK)
}

fn gate_ms(r: &BuildRecord) -> u64 {
    r.steps
        .iter()
        .find(|s| s.name == "gate")
        .and_then(|s| Some(s.ended_at?.0.saturating_sub(s.started_at.0)))
        .unwrap_or(0)
}

/// How long the build has run: since it was created, less the gate. One being retried counts
/// from the step its retry started again.
fn ran_ms(r: &BuildRecord, now: u64) -> u64 {
    if retried(r) {
        let again = r
            .steps
            .iter()
            .filter(|s| !s.name.starts_with(DEST_STEP) && !s.name.starts_with(JOB_STEP))
            .map(|s| s.started_at.0)
            .max()
            .unwrap_or(r.created_at.0);
        return now.saturating_sub(again);
    }
    now.saturating_sub(r.created_at.0)
        .saturating_sub(gate_ms(r))
}

/// The median time of the train's ready builds that were not retried.
pub(crate) fn usual_ms(w: &World, r: &BuildRecord) -> Option<u64> {
    let mut times: Vec<u64> = w
        .releases
        .values()
        .filter(|x| x.project == r.project && x.train == r.train)
        .filter(|x| x.outcome == Some(ReleaseOutcome::Ready) && !retried(x))
        .filter_map(|x| {
            let end = x
                .steps
                .iter()
                .filter_map(|s| s.ended_at)
                .map(|t| t.0)
                .max()?;
            Some(ran_ms(x, end))
        })
        .collect();
    times.sort_unstable();
    (times.len() >= MIN_HISTORY).then(|| times[times.len() / 2])
}

fn slow(w: &World, r: &BuildRecord, now: u64) -> Option<Verdict> {
    let ran_ms = ran_ms(r, now);
    let usual_ms = usual_ms(w, r);
    let limit = SLOW_FLOOR_MS.max(usual_ms.map_or(0, |u| u.saturating_mul(3)));
    (ran_ms > limit).then_some(Verdict::Slow { ran_ms, usual_ms })
}

fn who(p: &dyn ReleaseProvider) -> &'static str {
    match p.name() {
        "github-actions" => "GitHub",
        other => other,
    }
}

impl Watch {
    /// Look at every open build at `now`. A provider is asked about a build at most every
    /// [`ASK_EVERY_MS`]; a provider that cannot answer changes nothing.
    pub fn pass(&self, w: &World, now: u64, probe: &dyn Probe) {
        let lock = || self.seen.lock().unwrap_or_else(|e| e.into_inner());
        lock().retain(|id, _| w.releases.get(id).is_some_and(open));
        for r in w.releases.values().filter(|r| open(r)) {
            // Not held across the provider's answer: the views read it.
            let mut s = lock().get(&r.id).cloned().unwrap_or_default();
            look(w, r, now, probe, &mut s);
            lock().insert(r.id, s);
        }
    }

    /// The builds flagged now. One whose outcome `w` has recorded is not.
    pub fn warnings(&self, w: &World) -> Vec<Warning> {
        let seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.iter()
            .filter_map(|(id, s)| {
                let r = w.releases.get(id).filter(|r| open(r) && !at_gate(r))?;
                Some(warning(w, r, s.verdict.as_ref()?, &s.url))
            })
            .collect()
    }
}

fn look(w: &World, r: &BuildRecord, now: u64, probe: &dyn Probe, s: &mut Seen) {
    if at_gate(r) {
        *s = Seen::default();
        return;
    }
    // A slow build's time goes on between two questions.
    if let Some(Verdict::Slow { ran_ms: ran, .. }) = &mut s.verdict {
        *ran = ran_ms(r, now);
    }
    let Some(run) = run_of(r, "build") else {
        s.verdict = slow(w, r, now);
        return;
    };
    if now < s.next_ask {
        return;
    }
    s.next_ask = now + ASK_EVERY_MS;
    let Some(provider) = probe.provider(r) else {
        return;
    };
    let id = RunRef(run.run_id.clone());
    let said = match provider.outcome(&id) {
        Ok(e) => match e.run {
            RunEnd::Running => None,
            RunEnd::Succeeded => Some("says it succeeded"),
            RunEnd::Failed => Some("says it failed"),
            RunEnd::Cancelled => Some("says it was cancelled"),
            RunEnd::Unseen => return,
        },
        Err(e) if e.kind == ErrorKind::NotFound => Some("no longer knows its run"),
        Err(_) => return,
    };
    s.url = if run.url.is_empty() {
        provider.run_url(&id).ok().flatten().unwrap_or_default()
    } else {
        run.url.clone()
    };
    let Some(said) = said else {
        s.ended_since = None;
        s.followed_at = None;
        s.verdict = slow(w, r, now);
        return;
    };
    let lost = Verdict::Lost(format!("{} {said}", who(provider.as_ref())));
    let since = *s.ended_since.get_or_insert(now);
    // An ended run is not newly called slow: what stood before stays.
    if now.saturating_sub(since) < GRACE_MS {
        return;
    }
    if let Some(at) = s.followed_at {
        if now.saturating_sub(at) >= ASK_EVERY_MS {
            s.verdict = Some(lost);
        }
        return;
    }
    match probe.follow(r) {
        Followed::Started => {
            tracing::info!(train = %r.train, build = r.build, "following the release build again");
            s.followed_at = Some(now);
        }
        // Whoever follows it is resting until it asks for a runner again (task 3822).
        Followed::Held if waiting_for_runner(r).is_some() => s.verdict = slow(w, r, now),
        Followed::Held => s.verdict = Some(lost),
        Followed::Cannot(why) => {
            tracing::warn!(train = %r.train, build = r.build, "cannot follow the release build: {why}");
            s.verdict = Some(lost);
        }
    }
}

fn span(ms: u64) -> String {
    span_of(u32::try_from(ms / MINUTE_MS).unwrap_or(u32::MAX))
}

fn warning(w: &World, r: &BuildRecord, v: &Verdict, url: &str) -> Warning {
    let title = super::alerts::title(w, r);
    let line = match v {
        Verdict::Lost(said) => format!("{title}: MASON lost track of this build; {said}"),
        Verdict::Slow { ran_ms, usual_ms } => {
            let usual = usual_ms.map_or_else(String::new, |u| format!(", usually {}", span(u)));
            format!("{title} has been running for {}{usual}", span(*ran_ms))
        }
    };
    let mut detail = format!("Run `mason release watch {}`.", r.id.0);
    if !url.is_empty() {
        detail = format!("{detail} The run: {url}");
    }
    Warning {
        id: r.id,
        project: r.project,
        train: r.train.clone(),
        lost: matches!(v, Verdict::Lost(_)),
        line,
        detail,
    }
}
