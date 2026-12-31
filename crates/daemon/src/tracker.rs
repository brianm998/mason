// SPDX-License-Identifier: GPL-3.0-or-later

//! The issue tracker as an outside signal (Part 3, Part 11). One thread polls
//! each project's tracker conditionally (an ETag, backoff, a permanent error
//! stops the poll and raises attention at once); a webhook or a person opening
//! a task refreshes at once. Items become tasks by these rules:
//!
//! - **Outside issues are ignored until the owner labels them.** An issue by
//!   the owner is imported; anyone else's only once it carries the project's
//!   label (only people with triage rights can put one on). Pull requests are
//!   never tasks. With `[tracker] require_label` (a tracker shared with another
//!   pipeline) the label alone decides, whoever filed the issue: see `admitted`.
//!   An issue first seen unlabelled whose task was canceled is filed again as a
//!   new task once it gains the label (decision 0131).
//! - **Outside text stays untrusted**: an issue by someone else is filed with
//!   `Outside` trust, so prompts fence it, whoever labeled it.
//! - **Imports start proposed** (`[tracker] import_as`, default `proposed`; the
//!   owner's machine config can say `queued`): nothing an outside signal creates
//!   starts without the owner's approval. A proposed import is never refused by a
//!   self-hosting limit; a queued one that a limit refuses is listed, with the
//!   reason, in an alert and in `pending`. Decision 0046.
//! - **Adopt, don't duplicate**: an open task titled `... (GitHub #N)` with no
//!   task linked to issue #N is linked, not imported twice. An issue whose task
//!   was canceled raises an alert naming `mason task relink`.
//! - **A split issue has several tasks** (#1750): the owner approving a refine brief's split
//!   files one task per part; `tracker_items.task` keeps the umbrella parent (canceled, never
//!   worked on) and `tracker_item_tasks` lists the children. The issue is not imported again,
//!   closes when every child is landed or canceled and one landed, and stays open (listed as
//!   waiting) while a child failed or when all were canceled.
//! - **The tracker owns title, body, priority and closure**; the database owns
//!   state. A change there reaches the task (`TrackerEdited`); a closure
//!   cancels it (branch kept). Exception, for an outside issue whose task the owner
//!   approved: the approved text is pinned (`Task::approved_text`), so an edit after
//!   approval becomes a reporter note plus an owner alert, and a close only an alert
//!   (`mason task cancel`). The text is applied again only by an owner edit. State goes back out as a comment or a close, best effort: a
//!   failure to mirror never blocks the work.

use crate::config::{ImportAs, TrackerCfg};
use crate::daemon::Daemon;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_store::{state_name, TrackerItemRow};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// What a stopped poll's alert says after the project name; the header tells a stopped poll
/// (the owner must edit the registration) from a transient outage by it (#1259).
pub const STOPPED: &str = "the tracker poll stopped";

#[derive(Default)]
pub struct Hub {
    pollers: Mutex<HashMap<ProjectId, Poller>>,
    /// The last listing and what the tracker said about its dependencies, so the
    /// dependencies can be looked at again on a timer when the listing's ETag
    /// does not change (a dependency edit may not touch it).
    seen: Mutex<HashMap<ProjectId, Seen>>,
    /// One look at a time: the poll thread and a refresh asked for by a person
    /// must not both import the same issue.
    one_at_a_time: Mutex<()>,
    cv: Condvar,
    /// What the last look at each project's tracker found, for doctor, `/status`
    /// and the monitors.
    records: Mutex<HashMap<ProjectId, PollRecord>>,
    /// Open issues that are not (or not rightly) tasks, with why, as of the last pass.
    pending: Mutex<HashMap<ProjectId, Vec<Waiting>>>,
    /// Open issues MASON did not take that the owner may want to look at, as of the last pass.
    candidates: Mutex<HashMap<ProjectId, Vec<Candidate>>>,
    /// Candidates alerted since this daemon started, so the alert stands while they are
    /// candidates. Whether one was ever alerted is the store's `intake_alerts`.
    intake_new: Mutex<HashMap<ProjectId, BTreeSet<u64>>>,
    /// Each tracker token's own account, as the adapter last said it.
    own_logins: Mutex<HashMap<ProjectId, String>>,
    /// Priorities the owner set with `mason task priority` that the tracker has
    /// not been told yet (project, issue number, priority). Until it is told, a
    /// listing that still carries the old label does not take the task's
    /// priority back.
    owner_priority: Mutex<HashMap<(ProjectId, u64), String>>,
    /// What says that a repository's issues did not change, without asking each one.
    feeds: crate::tracker_feed::Feeds,
}

impl Hub {
    pub(crate) fn wake(&self) {
        let _g = self.pollers.lock().unwrap_or_else(|e| e.into_inner());
        self.cv.notify_all();
    }

    /// The last listing the tracker gave for `pid` (empty before the first look).
    pub fn seen_items(&self, pid: ProjectId) -> Vec<Item> {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .map(|s| s.items.clone())
            .unwrap_or_default()
    }

    /// Remember a priority to push to the tracker's issue.
    pub fn set_owner_priority(&self, pid: ProjectId, number: u64, priority: &str) {
        self.owner_priority
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((pid, number), priority.to_string());
    }

    fn owner_priority(&self, pid: ProjectId, number: u64) -> Option<String> {
        self.owner_priority
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(pid, number))
            .cloned()
    }

    fn owner_priorities(&self, pid: ProjectId) -> Vec<(u64, String)> {
        self.owner_priority
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|((p, _), _)| *p == pid)
            .map(|((_, n), v)| (*n, v.clone()))
            .collect()
    }

    fn clear_owner_priority(&self, pid: ProjectId, number: u64) {
        self.owner_priority
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(pid, number));
    }
}

/// The outcome of the last look at a project's tracker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollRecord {
    /// Wall-clock milliseconds since the epoch.
    pub at_ms: u64,
    pub summary: Summary,
    /// Why the look failed (or the poll stopped), when it did.
    pub error: Option<String>,
}

/// An open issue that MASON did not take and the owner may want to (intake).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub labels: Vec<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub url: String,
    /// Why it was not admitted.
    pub reason: String,
    /// Filed by someone other than the owner.
    pub outsider: bool,
}

/// An issue the tracker could not import (or whose task is gone), and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub number: u64,
    pub title: String,
    pub reason: String,
}

/// Is the task an approved outside task whose pinned text differs from this title and body?
fn outside_pin_differs(d: &Daemon, task: TaskId, title: &str, body: &str) -> bool {
    d.world().ok().is_some_and(|w| {
        w.tasks.get(&task).is_some_and(|t| {
            t.trust == TrustSource::Outside
                && t.approved_text
                    .as_ref()
                    .is_some_and(|(pt, pb)| pt != title || pb != body)
        })
    })
}

struct Seen {
    items: Vec<Item>,
    /// When the dependencies were last asked about; `None` means ask again now.
    deps_at: Option<u64>,
}

/// Dependencies are asked again every this many poll intervals when the
/// listing has not changed.
const DEPS_EVERY_INTERVALS: u64 = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub imported: usize,
    pub updated: usize,
    pub closed: usize,
    /// Everything not taken and not waiting: the sum of `candidates`, `filtered`, `dismissed`
    /// and `gone`, plus the issues that wait on a blocker.
    pub ignored: usize,
    /// Open issues listed for the owner (intake candidates).
    pub candidates: usize,
    /// Open issues an `ignore_*` rule, a bot or the token's own account kept off the list.
    pub filtered: usize,
    /// Issues the owner dismissed from intake.
    pub dismissed: usize,
    /// Closed issues that were never imported.
    pub gone: usize,
    /// Imported issues that did not change since the last look.
    pub unchanged: usize,
    /// Issues a limit (or the cooldown) kept from being imported.
    pub refused: usize,
    /// Hand-filed tasks linked to their issue instead of imported twice.
    pub adopted: usize,
}

impl Hub {
    /// A changed `interval_s` takes effect for the running poller (its next look onward).
    pub fn set_interval(&self, p: ProjectId, interval_s: u64) {
        self.pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(p)
            .or_insert_with(|| Poller::new(interval_s))
            .interval_s = interval_s;
        self.cv.notify_all();
    }

    pub fn interval(&self, p: ProjectId) -> Option<u64> {
        self.pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p)
            .map(|po| po.interval_s)
    }

    /// Hold off a poll while the owner changes blockers, so the poll cannot read the
    /// old overrides and put a released blocker back.
    pub fn quiet(&self) -> std::sync::MutexGuard<'_, ()> {
        self.one_at_a_time.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn record(&self, p: ProjectId) -> Option<PollRecord> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p)
            .cloned()
    }

    fn set_record(&self, p: ProjectId, summary: Option<Summary>, error: Option<String>) {
        let at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_millis() as u64);
        let mut m = self.records.lock().unwrap_or_else(|e| e.into_inner());
        // A failed look, or one that found the listing unmodified, keeps the
        // counts of the last full one.
        let kept = summary
            .or_else(|| m.get(&p).map(|r| r.summary.clone()))
            .unwrap_or_default();
        m.insert(
            p,
            PollRecord {
                at_ms,
                summary: kept,
                error,
            },
        );
    }

    /// The counts as they stand after a look that found nothing new (an unmodified listing):
    /// what the last full look imported, updated or adopted is unchanged now; what it ignored
    /// or refused still is. `None` before any look.
    pub fn standing(&self, p: ProjectId) -> Option<Summary> {
        let m = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let last = &m.get(&p)?.summary;
        Some(Summary {
            imported: 0,
            updated: 0,
            closed: 0,
            ignored: last.ignored,
            candidates: last.candidates,
            filtered: last.filtered,
            dismissed: last.dismissed,
            gone: last.gone,
            unchanged: last.unchanged + last.imported + last.updated + last.adopted,
            refused: last.refused,
            adopted: 0,
        })
    }

    /// Ask now: the next look does not wait for its schedule, and a stopped
    /// poll gets one more try.
    pub fn refresh(&self, p: ProjectId) {
        self.feeds.unsettle(p);
        // The dependencies are asked about again too, whatever the ETag says.
        if let Some(seen) = self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&p)
        {
            seen.deps_at = None;
        }
        if let Some(poller) = self
            .pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&p)
        {
            poller.refresh();
        }
        self.cv.notify_all();
    }

    /// Ask now and read the whole listing again, whatever the ETag says (the owner changed
    /// what the poll admits without the tracker changing).
    pub fn resync(&self, p: ProjectId) {
        if let Some(poller) = self
            .pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&p)
        {
            poller.etag = None;
        }
        self.refresh(p);
    }

    pub fn refresh_all(&self) {
        self.feeds.unsettle_all();
        for seen in self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
        {
            seen.deps_at = None;
        }
        for p in self
            .pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
        {
            p.refresh();
        }
        self.cv.notify_all();
    }

    /// The issues not imported as of the last pass, by number.
    pub fn pending(&self, p: ProjectId) -> Vec<Waiting> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p)
            .cloned()
            .unwrap_or_default()
    }

    /// The intake candidates as of the last pass, by number.
    pub fn candidates(&self, p: ProjectId) -> Vec<Candidate> {
        self.candidates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p)
            .cloned()
            .unwrap_or_default()
    }

    pub fn stopped(&self, p: ProjectId) -> Option<String> {
        self.pollers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p)
            .and_then(|x| x.stopped().map(String::from))
    }
}

/// Where a project's tracker stands, for `/status`, doctor and the monitors.
pub fn state_json(d: &Daemon, pid: ProjectId) -> serde_json::Value {
    use serde_json::json;
    let Some(p) = d.project(pid) else {
        return json!(null);
    };
    let config = d
        .cfg
        .config_dir
        .join("projects")
        .join(format!("{}.toml", p.id));
    let Some(t) = &p.services.tracker else {
        return json!({"project": p.id, "state": "off", "config": config.display().to_string()});
    };
    let stopped = d.tracker.stopped(pid);
    let rec = d.tracker.record(pid);
    json!({
        "project": p.id,
        "state": if stopped.is_some() { "stopped" } else { "polling" },
        "repo": t.repo,
        "config": config.display().to_string(),
        "reason": stopped,
        "last_poll_ms": rec.as_ref().map(|r| r.at_ms),
        "error": rec.as_ref().and_then(|r| r.error.clone()),
        "imported": rec.as_ref().map(|r| r.summary.imported),
        "ignored": rec.as_ref().map(|r| r.summary.ignored),
        "candidates": rec.as_ref().map(|r| r.summary.candidates),
        "filtered": rec.as_ref().map(|r| r.summary.filtered),
        "dismissed": rec.as_ref().map(|r| r.summary.dismissed),
        "unchanged": rec.as_ref().map(|r| r.summary.unchanged),
        "waiting_slot": rec.as_ref().map(|r| r.summary.refused),
    })
}

/// One line for the monitors' project page.
pub fn state_line(d: &Daemon, pid: ProjectId) -> String {
    let v = state_json(d, pid);
    let g = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let (id, cfg) = (g("project"), g("config"));
    match v["state"].as_str() {
        Some("polling") => {
            let mut s = format!("{id}: tracker polling {}", g("repo"));
            if v["last_poll_ms"].is_null() {
                s.push_str(", not yet looked");
            } else {
                s.push_str(&format!(
                    ": {} imported, {} ignored, {} unchanged, {} waiting for a slot",
                    n("imported"),
                    n("ignored"),
                    n("unchanged"),
                    n("waiting_slot")
                ));
            }
            if let Some(e) = v["error"].as_str() {
                s.push_str(&format!(" (last look failed: {e})"));
            }
            format!("{s} ({cfg})")
        }
        Some("stopped") => format!(
            "{id}: tracker stopped: {} ({cfg})",
            v["reason"].as_str().unwrap_or("no reason recorded")
        ),
        _ => format!("{id}: tracker off; issues are not imported, add [tracker] to {cfg}"),
    }
}

/// Start the polling thread if any project has a tracker.
pub fn spawn(d: &Arc<Daemon>) {
    // Always started: a project that gains a tracker by a reload is picked up on the next
    // pass, and the loop is idle (one lock, one wait) while none has one.
    crate::bg::spawn_loop(d, "tracker", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        poll_due(&d, d.started.elapsed().as_secs());
        let tracker = d.tracker.clone();
        let shutdown = d.shutdown.clone();
        drop(d);
        let g = tracker.pollers.lock().unwrap_or_else(|e| e.into_inner());
        if !shutdown.stopped() {
            let _ = tracker.cv.wait_timeout(g, Duration::from_millis(500));
        }
        !shutdown.stopped()
    });
}

/// Look at every project whose poll is due at `now_s` (seconds since the start). Projects that
/// share a GitHub token are asked only when the account's issues say theirs changed
/// ([`crate::tracker_feed`]).
pub fn poll_due(d: &Arc<Daemon>, now_s: u64) {
    let projects = d.projects();
    let key_of = |t: &TrackerCfg| t.plugin.is_none().then(|| (t.api.clone(), t.token.clone()));
    for (pid, p) in &projects {
        let Ok(Some((adapter, cfg))) = crate::services::tracker(p) else {
            continue;
        };
        let due = {
            let mut m = d.tracker.pollers.lock().unwrap_or_else(|e| e.into_inner());
            let poller = m.entry(*pid).or_insert_with(|| Poller::new(cfg.interval_s));
            poller.due(now_s)
        };
        if !due {
            continue;
        }
        let feeds = &d.tracker.feeds;
        let shared = |k: &crate::tracker_feed::Key| {
            projects
                .values()
                .filter_map(|p| p.services.tracker.as_ref().and_then(key_of))
                .filter(|o| o == k)
                .count()
                > 1
        };
        let look = key_of(&cfg)
            .filter(shared)
            .and_then(|k| Some((crate::tracker_feed::reader(&k.0, &k.1).ok()?, k)))
            .map(|(gh, k)| {
                let read = |e: Option<&str>| gh.account_issues(e);
                feeds.look(&k, *pid, &cfg.repo, now_s, cfg.interval_s / 2, &read)
            });
        let quiet = look.is_some_and(|l| l.quiet);
        let gated = crate::tracker_feed::Gated {
            inner: adapter.as_ref(),
            quiet,
        };
        let polled = poll_once(d, *pid, &gated, &cfg);
        match look.and_then(|l| l.seq) {
            _ if quiet => {}
            // A listing cut at the page cap is not all of it: ask again each time.
            Some(seq) if polled.is_ok() && adapter.page_cap_hit().is_none() => {
                feeds.settle(*pid, seq, now_s)
            }
            _ => feeds.unsettle(*pid),
        }
    }
}

/// One look at the tracker: conditional, classified, and applied.
pub fn poll_once(
    d: &Arc<Daemon>,
    pid: ProjectId,
    adapter: &dyn TrackerAdapter,
    cfg: &TrackerCfg,
) -> Result<Summary, String> {
    let _one = d
        .tracker
        .one_at_a_time
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let p = d.project(pid).ok_or("no such project")?;
    let now = d.started.elapsed().as_secs();
    let etag = {
        let mut m = d.tracker.pollers.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(pid)
            .or_insert_with(|| Poller::new(cfg.interval_s))
            .etag
            .clone()
    };
    let listing = adapter.list(etag.as_deref());
    match adapter.page_cap_hit() {
        Some(cap) => d.landing().raise(
            pid,
            "tracker-pages",
            "tracker",
            &format!(
                "{}: the tracker has more open issues than the {cap} pages read in one poll; the rest are not read",
                p.id
            ),
        ),
        None => d.landing().clear(pid, "tracker-pages"),
    }
    let (observed, items) = match listing {
        Ok(Listing::NotModified) => (Observed::Unchanged, None),
        Ok(Listing::Items { items, etag }) => (Observed::Changed { etag }, Some(items)),
        Err(e) => (Observed::Failed(e), None),
    };
    let event = d
        .tracker
        .pollers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(pid)
        .or_insert_with(|| Poller::new(cfg.interval_s))
        .observe(now, observed);
    let key = "tracker";
    let mut summary = Summary::default();
    match event {
        PollEvent::Stopped { why } => {
            let text = format!("{}: {STOPPED}: {why}", p.id);
            d.landing().raise(pid, key, "tracker", &text);
            d.tracker.set_record(pid, None, Some(why));
            d.poke();
            return Err(text);
        }
        PollEvent::Backoff { why, .. } => {
            // The GitHub quota used up is said once, with the reset time, not as an outage
            // repeated on every failed poll.
            let text = match mason_adapter_api::github_budget::exhausted_until() {
                Some(t) => format!("{}: {}", p.id, crate::bg::quota_text(t)),
                None => format!(
                    "{}: the tracker is not answering ({why}); trying again",
                    p.id
                ),
            };
            d.landing().raise(pid, key, "tracker", &text);
            d.tracker.set_record(pid, None, Some(why.clone()));
            return Err(why);
        }
        PollEvent::Changed | PollEvent::Quiet => d.landing().clear(pid, key),
    }
    let deps_due = |d: &Arc<Daemon>| {
        d.tracker
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .is_some_and(|s| {
                s.deps_at
                    .is_none_or(|t| now.saturating_sub(t) >= DEPS_EVERY_INTERVALS * cfg.interval_s)
            })
    };
    let items = match items {
        Some(items) => Some(items),
        None if deps_due(d) && adapter.capabilities().dependencies => d
            .tracker
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .map(|s| s.items.clone()),
        None => None,
    };
    let looked = items.is_some();
    if let Some(items) = items {
        // Before anything asks who the owner is: the token's account is one of the answers.
        if let Some(l) = adapter.own_login() {
            d.tracker
                .own_logins
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pid, l);
        }
        let took = owner_took(d, &p.id);
        let native = adapter.capabilities().dependencies.then(|| {
            let mut m = NativeDeps::new();
            for it in items.iter().filter(|i| !i.is_pr && i.open) {
                if !admitted(
                    by_owner(d, pid, it),
                    carries(it, &cfg.label),
                    cfg.require_label,
                ) && !took.contains_key(&it.number)
                {
                    continue;
                }
                match adapter.blocked_by(it.number) {
                    Ok(b) => {
                        m.insert(it.number, b);
                    }
                    Err(e) => tracing::warn!(
                        issue = it.number,
                        "the tracker would not say what the issue is blocked by: {e}"
                    ),
                }
            }
            m
        });
        summary = sync_with_rule(
            d,
            pid,
            &cfg.label,
            cfg.require_label,
            &cfg.repo,
            &items,
            native.as_ref(),
        );
        d.tracker
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                pid,
                Seen {
                    items,
                    deps_at: Some(now),
                },
            );
    }
    mirror_out(d, pid, adapter);
    // Replies to questions the owner posted (#1751), before the refine looks for stale briefs.
    for n in crate::replies::poll(d, pid, adapter, crate::daemon::now_ms()) {
        tracing::info!(issue = n, "the reporter replied");
    }
    // Proposed tasks from the tracker that are due for a refine (#1749).
    crate::refine::tick(d, pid, cfg, crate::daemon::now_ms());
    d.tracker
        .set_record(pid, looked.then(|| summary.clone()), None);
    d.poke();
    Ok(summary)
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether an issue carries the project's label.
fn carries(it: &Item, label: &str) -> bool {
    it.labels.iter().any(|l| same(l, label))
}

/// The one rule for whether MASON takes an issue: the owner's issue or a labelled one,
/// or with `require_label` only a labelled one, whoever filed it.
fn admitted(owner: bool, labeled: bool, require_label: bool) -> bool {
    mason_core::intake::admitted(owner, labeled, require_label)
}

/// The issues the owner took here (`mason intake take`), each with the way it was asked to
/// come in (`None`: the project's `import_as`).
fn owner_took(d: &Daemon, project: &str) -> HashMap<u64, Option<ImportAs>> {
    d.store
        .intake_decisions(project)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let mode = match r.decision.as_str() {
                "take" => None,
                "take-proposed" => Some(ImportAs::Proposed),
                "take-queued" => Some(ImportAs::Queued),
                _ => return None,
            };
            Some((r.number, mode))
        })
        .collect()
}

/// Whether the issue is the owner's, by the logins of this project's tracker only.
fn by_owner(d: &Daemon, pid: ProjectId, it: &Item) -> bool {
    let p = d.project(pid);
    let logins: &[String] = p
        .as_ref()
        .and_then(|p| p.services.tracker.as_ref())
        .map_or(&[], |t| &t.owner_logins);
    let own = d
        .tracker
        .own_logins
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&pid)
        .cloned();
    mason_core::intake::tracker_owner(&it.author, logins, own.as_deref())
}

fn priority(s: &str) -> Priority {
    match s {
        "urgent" => Priority::Urgent,
        "high" => Priority::High,
        "low" => Priority::Low,
        _ => Priority::Normal,
    }
}

/// What the tracker said each issue is blocked by, by its own relationship.
/// An issue absent from the map was not asked, or the question failed: its
/// dependencies are left as they are.
pub type NativeDeps = HashMap<u64, Vec<Blocker>>;

/// Apply a listing with no dependency relationship from the tracker (body
/// lines still count; see [`sync_with_deps`]).
pub fn sync_items(d: &Arc<Daemon>, pid: ProjectId, label: &str, items: &[Item]) -> Summary {
    sync_with_deps(d, pid, label, "", items, None)
}

/// Where a blocker of an issue stands.
enum Blocked {
    /// A task (already imported, maybe landed or canceled).
    Task(u64, TaskId),
    /// An open issue that is not a task (yet): the dependent waits to be imported.
    Pending,
    /// Closed before it was ever a task, or not visible at all: nothing to wait for.
    Ignored,
}

fn ids(v: &[u64]) -> String {
    v.iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A cycle in `edges` (issue to the issues it waits for), as a path that
/// starts and ends at the same issue.
fn find_cycle(edges: &BTreeMap<u64, Vec<u64>>) -> Option<Vec<u64>> {
    fn walk(
        n: u64,
        edges: &BTreeMap<u64, Vec<u64>>,
        path: &mut Vec<u64>,
        done: &mut BTreeSet<u64>,
    ) -> Option<Vec<u64>> {
        if let Some(i) = path.iter().position(|x| *x == n) {
            let mut c = path[i..].to_vec();
            c.push(n);
            return Some(c);
        }
        if !done.insert(n) {
            return None;
        }
        path.push(n);
        for m in edges.get(&n).into_iter().flatten() {
            if let Some(c) = walk(*m, edges, path, done) {
                return Some(c);
            }
        }
        path.pop();
        None
    }
    let mut done = BTreeSet::new();
    for n in edges.keys() {
        if let Some(c) = walk(*n, edges, &mut vec![], &mut done) {
            return Some(c);
        }
    }
    None
}

/// Where a split issue's children stand, from their states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitStatus {
    /// Some child is still to land or be canceled.
    Running,
    /// Every child is landed or canceled and at least one landed: the issue closes.
    Done,
    /// Children that failed; the issue stays open until the owner retries or cancels them.
    Failed(Vec<TaskId>),
    /// Every child was canceled and none landed.
    Abandoned,
}

/// The status of a split's children, given their states (a missing child counts as canceled).
pub fn split_status(kids: &[(TaskId, Option<State>)]) -> SplitStatus {
    let failed: Vec<TaskId> = kids
        .iter()
        .filter(|(_, s)| *s == Some(State::Failed))
        .map(|(t, _)| *t)
        .collect();
    if !failed.is_empty() {
        return SplitStatus::Failed(failed);
    }
    let over = |s: &Option<State>| matches!(s, Some(State::Landed) | Some(State::Canceled) | None);
    if !kids.iter().all(|(_, s)| over(s)) {
        return SplitStatus::Running;
    }
    if kids.iter().any(|(_, s)| *s == Some(State::Landed)) {
        SplitStatus::Done
    } else {
        SplitStatus::Abandoned
    }
}

/// The intake pass: every open issue that is not a task and is not admitted is a candidate
/// (listed, with why) or filtered (counted). One alert for each new outsider candidate,
/// ever: what was alerted is in the store, so a restart does not announce them again.
fn intake_pass(
    d: &Arc<Daemon>,
    pid: ProjectId,
    label: &str,
    require_label: bool,
    items: &[Item],
    rows: &HashMap<u64, TrackerItemRow>,
    sum: &mut Summary,
) {
    use mason_core::intake::{classify, Class, Facts, Rules};
    let Some(p) = d.project(pid) else { return };
    let (ign_labels, ign_authors): (&[String], &[String]) = p
        .services
        .tracker
        .as_ref()
        .map_or((&[], &[]), |t| (&t.ignore_labels, &t.ignore_authors));
    let own = d
        .tracker
        .own_logins
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&pid)
        .cloned();
    let rules = Rules {
        label,
        require_label,
        ignore_labels: ign_labels,
        ignore_authors: ign_authors,
        own_login: own.as_deref(),
    };
    let decisions = d.store.intake_decisions(&p.id).unwrap_or_default();
    let mut found: Vec<Candidate> = vec![];
    for it in items.iter().filter(|i| !i.is_pr && i.open) {
        if rows.contains_key(&it.number) {
            continue;
        }
        let decision = decisions.iter().find(|r| r.number == it.number);
        // The owner took it here: it is imported, not a candidate.
        if decision.is_some_and(|r| r.decision.starts_with("take")) {
            continue;
        }
        let owner = by_owner(d, pid, it);
        let facts = Facts {
            author: &it.author,
            labels: &it.labels,
            by_owner: owner,
        };
        match classify(&facts, &rules) {
            Class::Admitted => {}
            Class::Filtered(_) => sum.filtered += 1,
            // Dismissed, and not edited since: remembered, hidden and counted.
            Class::Candidate(_)
                if decision
                    .is_some_and(|r| r.decision == "dismiss" && it.updated_ms <= r.at_ms) =>
            {
                sum.dismissed += 1
            }
            Class::Candidate(reason) => found.push(Candidate {
                number: it.number,
                title: it.title.clone(),
                author: it.author.clone(),
                labels: it.labels.clone(),
                created_ms: it.created_ms,
                updated_ms: it.updated_ms,
                url: if it.url.is_empty() {
                    issue_url(d, pid, it.number)
                } else {
                    it.url.clone()
                },
                reason,
                outsider: !owner,
            }),
        }
    }
    found.sort_by_key(|c| c.number);
    sum.candidates = found.len();

    // One alert per outsider candidate that was never alerted, ever.
    let alerted = d.store.intake_alerted(&p.id).unwrap_or_default();
    let fresh: Vec<&Candidate> = found
        .iter()
        .filter(|c| c.outsider && !alerted.contains(&c.number))
        .collect();
    let now = crate::daemon::now_ms();
    let mut live = d
        .tracker
        .intake_new
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let standing = live.entry(pid).or_default();
    let mut newly: BTreeSet<u64> = BTreeSet::new();
    for c in &fresh {
        if d.store.put_intake_alert(&p.id, c.number, now).is_ok() {
            newly.insert(c.number);
        }
    }
    // The alert says the latest new ones; it stands until they are no longer candidates.
    if !newly.is_empty() {
        *standing = newly;
    }
    standing.retain(|n| found.iter().any(|c| c.number == *n));
    let text = {
        let shown: Vec<&Candidate> = found
            .iter()
            .filter(|c| standing.contains(&c.number))
            .collect();
        match shown.as_slice() {
            [] => None,
            [c] => Some(format!(
                "{}: new issue #{} from {}: {}",
                p.id, c.number, c.author, c.title
            )),
            many => Some(format!(
                "{}: {} new issues from outside ({}); see `mason intake list`",
                p.id,
                many.len(),
                ids(&many.iter().map(|c| c.number).collect::<Vec<_>>())
            )),
        }
    };
    drop(live);
    match text {
        Some(t) => d.landing().raise(pid, "intake-new", "notice", &t),
        None => d.landing().clear(pid, "intake-new"),
    }
    d.tracker
        .candidates
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pid, found);
}

/// The issue's page on github.com, when the tracker is GitHub's own; empty otherwise.
fn issue_url(d: &Daemon, pid: ProjectId, n: u64) -> String {
    d.project(pid)
        .and_then(|p| p.services.tracker.as_ref())
        .filter(|t| t.api.trim_end_matches('/') == "https://api.github.com")
        .map_or_else(String::new, |t| {
            format!("https://github.com/{}/issues/{n}", t.repo)
        })
}

/// Apply a listing: import, edit, close, and carry dependencies. (The rules in
/// the module docs.)
///
/// Dependencies are the tracker's own relationship (`native`, `None` when the
/// tracker has none) joined with `Depends on #N` / `Blocked by #N` body lines
/// of `repo`. An issue is imported only once every open blocker is a task, so
/// import order follows dependency order, within one listing too.
pub fn sync_with_deps(
    d: &Arc<Daemon>,
    pid: ProjectId,
    label: &str,
    repo: &str,
    items: &[Item],
    native: Option<&NativeDeps>,
) -> Summary {
    sync_with_rule(d, pid, label, false, repo, items, native)
}

/// [`sync_with_deps`] with the project's `require_label` setting.
pub fn sync_with_rule(
    d: &Arc<Daemon>,
    pid: ProjectId,
    label: &str,
    require_label: bool,
    repo: &str,
    items: &[Item],
    native: Option<&NativeDeps>,
) -> Summary {
    let mut sum = Summary::default();
    let Some(p) = d.project(pid) else { return sum };
    let mut rows: HashMap<u64, TrackerItemRow> = d
        .store
        .tracker_items(&p.id)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.number, r))
        .collect();
    let took = owner_took(d, &p.id);
    // Issues the owner split into several tasks, and those tasks (#1750).
    let splits = d.store.tracker_item_tasks(&p.id).unwrap_or_default();
    // The admission rule, or the owner took the issue here.
    let admit = |it: &Item| {
        admitted(by_owner(d, pid, it), carries(it, label), require_label)
            || took.contains_key(&it.number)
    };
    let mut alerts: Vec<String> = vec![];
    let by_number: HashMap<u64, &Item> = items
        .iter()
        .filter(|i| !i.is_pr)
        .map(|i| (i.number, i))
        .collect();
    let native_open: HashMap<u64, bool> = native
        .into_iter()
        .flatten()
        .flat_map(|(_, bs)| bs.iter().map(|b| (b.number, b.open)))
        .collect();
    // What an issue says it waits for: the relationship, then its body.
    let wants = |it: &Item| -> Vec<u64> {
        let mut v: Vec<u64> = native
            .and_then(|m| m.get(&it.number))
            .into_iter()
            .flatten()
            .map(|b| b.number)
            .collect();
        for n in mason_definition::filing::dependencies(&it.body, repo) {
            if !v.contains(&n) {
                v.push(n);
            }
        }
        v.retain(|n| *n != it.number);
        v
    };
    let resolve = |rows: &HashMap<u64, TrackerItemRow>, n: u64| -> Blocked {
        if let Some(r) = rows.get(&n) {
            return Blocked::Task(n, TaskId(r.task));
        }
        match by_number
            .get(&n)
            .map(|i| i.open)
            .or(native_open.get(&n).copied())
        {
            Some(true) => Blocked::Pending,
            _ => Blocked::Ignored,
        }
    };

    // Imported issues: edits and closures.
    for it in items.iter().filter(|i| !i.is_pr) {
        let Some(row) = rows.get(&it.number) else {
            continue;
        };
        let mut row = row.clone();
        let labelled_now = carries(it, label);
        if require_label && it.open && labelled_now && row.labelled == Some(false) {
            let canceled = d
                .world()
                .ok()
                .and_then(|w| w.tasks.get(&TaskId(row.task)).map(|t| t.state))
                == Some(State::Canceled);
            // A split issue's parent ends canceled for good: the issue is not filed again
            // beside its children (decision 0131 does not apply).
            if canceled && !splits.contains_key(&it.number) {
                // Labelled after its task was canceled: not tied to that task any more.
                // The import below files it anew; the old row stays until that works.
                rows.remove(&it.number);
                continue;
            }
        }
        let relabelled = row.labelled != Some(labelled_now);
        row.labelled = Some(labelled_now);
        // A priority the owner set here and the tracker has not heard yet is not
        // undone by a listing that still carries the old label.
        let pending = d.tracker.owner_priority(pid, it.number);
        let tracker_priority = pending.as_deref().unwrap_or(&it.priority);
        let changed =
            row.title != it.title || row.body != it.body || row.priority != tracker_priority;
        // Outside text after the owner approved is not the task: it goes to the owner.
        let text_changed = row.title != it.title || row.body != it.body;
        let pinned = text_changed && outside_pin_differs(d, TaskId(row.task), &it.title, &it.body);
        if changed {
            if row.priority != tracker_priority {
                crate::autoquarantine::note_person_priority(&d.store, row.task);
            }
            if pinned {
                // Priority may still sync; the text stays as approved.
                if row.priority != tracker_priority {
                    if let Some(t) = d
                        .world()
                        .ok()
                        .and_then(|w| w.tasks.get(&TaskId(row.task)).cloned())
                    {
                        let _ = d.emit(EventKind::TrackerEdited {
                            task: t.id,
                            title: t.title.clone(),
                            body: t.body.clone(),
                            priority: priority(tracker_priority),
                        });
                    }
                }
                crate::ownernotes::append_as(
                    &d.task_dir(TaskId(row.task)),
                    crate::daemon::now_ms(),
                    crate::ownernotes::NOTE_STEP,
                    &format!(
                        "The issue changed on the tracker after approval (outside text, not the task). Its title is now {:?}; its body now reads:\n{}",
                        it.title, it.body
                    ),
                    "reporter",
                    "tracker",
                );
            } else {
                // The tracker owns these; the task takes them if it can still change.
                let _ = d.emit(EventKind::TrackerEdited {
                    task: TaskId(row.task),
                    title: it.title.clone(),
                    body: it.body.clone(),
                    priority: priority(tracker_priority),
                });
            }
            // A split issue's children are the owner's parts: they get a note, not the text.
            if let Some(kids) = splits.get(&it.number) {
                let now = crate::daemon::now_ms();
                for k in kids {
                    crate::ownernotes::append_as(
                        &d.task_dir(TaskId(*k)),
                        now,
                        crate::ownernotes::NOTE_STEP,
                        &format!(
                            "The issue changed on the tracker (outside text). Its title is now {:?}; its body now reads:\n{}",
                            it.title, it.body
                        ),
                        "reporter",
                        "tracker",
                    );
                }
            }
            // What a refined brief was made from has changed (#1749).
            if row.title != it.title || row.body != it.body {
                crate::refine::note_edit(d, TaskId(row.task), crate::daemon::now_ms());
            }
            row.title = it.title.clone();
            row.body = it.body.clone();
            row.priority = tracker_priority.to_string();
            sum.updated += 1;
        }
        if row.open && !it.open {
            // Closed there: the task stops, unless it is already over.
            let live = d.world().ok().and_then(|w| {
                w.tasks
                    .get(&TaskId(row.task))
                    .map(|t| (t.state, t.trust == TrustSource::Outside && t.approved))
            });
            // An approved outsider's close never cancels: the owner is alerted (see below).
            if let Some((s, held)) = live {
                if !held && !matches!(s, State::Landed | State::Canceled | State::Failed) {
                    let _ = d.emit(EventKind::Canceled {
                        task: TaskId(row.task),
                        delete_branch: false,
                    });
                }
            }
            // Every child of a split that has not landed stops the same way.
            for k in splits.get(&it.number).into_iter().flatten() {
                let st = d.world().ok().and_then(|w| {
                    w.tasks
                        .get(&TaskId(*k))
                        .map(|t| (t.state, t.trust == TrustSource::Outside && t.approved))
                });
                if let Some((s, held)) = st {
                    if !held && !matches!(s, State::Landed | State::Canceled | State::Failed) {
                        let _ = d.emit(EventKind::Canceled {
                            task: TaskId(*k),
                            delete_branch: false,
                        });
                    }
                }
            }
            sum.closed += 1;
        }
        if !changed && row.open == it.open {
            sum.unchanged += 1;
        }
        if changed || relabelled || row.open != it.open {
            row.open = it.open;
            let _ = d.store.put_tracker_item(&row);
        }
        rows.insert(it.number, row);
    }

    let mode = p
        .services
        .tracker
        .as_ref()
        .map_or(ImportAs::default(), |t| t.import_as);
    let mut pending: Vec<Waiting> = vec![];

    // Hand-filed tasks titled `(GitHub #N)`: link them, do not import a second one.
    if let Ok(w) = d.world() {
        for it in items.iter().filter(|i| !i.is_pr && i.open) {
            if rows.contains_key(&it.number) {
                continue;
            }
            if !admit(it) {
                continue;
            }
            let linked: BTreeSet<u64> = rows.values().map(|r| r.task).collect();
            let found = w
                .tasks
                .values()
                .filter(|t| t.project == pid)
                .filter(|t| !linked.contains(&t.id.0))
                .filter(|t| !matches!(t.state, State::Landed | State::Canceled | State::Failed))
                .find(|t| adopted_number(&t.title) == Some(it.number));
            let Some(t) = found else { continue };
            let row = TrackerItemRow {
                project: p.id.clone(),
                number: it.number,
                task: t.id.0,
                title: it.title.clone(),
                body: it.body.clone(),
                priority: it.priority.clone(),
                open: true,
                mirrored: String::new(),
                labelled: Some(carries(it, label)),
            };
            let _ = d.store.put_tracker_item(&row);
            let nums: Vec<u64> = wants(it)
                .into_iter()
                .filter(|n| matches!(resolve(&rows, *n), Blocked::Task(..)))
                .collect();
            let _ = d.store.set_tracker_deps(&p.id, it.number, &nums);
            rows.insert(it.number, row);
            sum.adopted += 1;
        }
        // An open issue tied to a canceled task: it will never run, and it is not
        // imported again. Say so, and how to put it right.
        for it in items.iter().filter(|i| !i.is_pr && i.open) {
            let Some(row) = rows.get(&it.number) else {
                continue;
            };
            if require_label && !carries(it, label) {
                // Not MASON's issue: another pipeline's, on a shared tracker.
                continue;
            }
            if let Some(kids) = splits.get(&it.number) {
                let states: Vec<(TaskId, Option<State>)> = kids
                    .iter()
                    .map(|k| (TaskId(*k), w.tasks.get(&TaskId(*k)).map(|t| t.state)))
                    .collect();
                match split_status(&states) {
                    SplitStatus::Failed(f) => {
                        for t in f {
                            let idx = kids.iter().position(|k| *k == t.0).unwrap_or(0);
                            pending.push(Waiting {
                                number: it.number,
                                title: it.title.clone(),
                                reason: format!(
                                    "split child #{} failed (part {} of {}); retry or cancel it",
                                    t.0,
                                    idx + 1,
                                    kids.len()
                                ),
                            });
                        }
                    }
                    SplitStatus::Abandoned => pending.push(Waiting {
                        number: it.number,
                        title: it.title.clone(),
                        reason: "split abandoned: every child was canceled; close the issue, dismiss it or refine it again".into(),
                    }),
                    _ => {}
                }
                continue;
            }
            if w.tasks
                .get(&TaskId(row.task))
                .is_some_and(|t| t.state == State::Canceled)
            {
                pending.push(Waiting {
                    number: it.number,
                    title: it.title.clone(),
                    reason: format!(
                        "linked to task #{}, which was canceled and will never run; link a live task with `mason task relink <task> --issue {}` (owner only), or close the issue",
                        row.task, it.number
                    ),
                });
            }
        }
    }

    // Outside issues that changed or closed after the owner approved: the task kept its
    // approved text and was not canceled, so the owner decides. Raised while it holds.
    if let Ok(w) = d.world() {
        for it in items.iter().filter(|i| !i.is_pr) {
            let Some(row) = rows.get(&it.number) else {
                continue;
            };
            let mut mine: Vec<TaskId> = vec![TaskId(row.task)];
            mine.extend(
                splits
                    .get(&it.number)
                    .into_iter()
                    .flatten()
                    .map(|k| TaskId(*k)),
            );
            let live: Vec<&Task> = mine
                .iter()
                .filter_map(|t| w.tasks.get(t))
                .filter(|t| t.trust == TrustSource::Outside && t.approved)
                .filter(|t| !matches!(t.state, State::Landed | State::Canceled | State::Failed))
                .collect();
            if !it.open {
                for t in &live {
                    pending.push(Waiting {
                        number: it.number,
                        title: it.title.clone(),
                        reason: format!(
                            "the issue was closed on the tracker by its reporter, task #{} was not canceled; if the work is no longer wanted run `mason task cancel {}` (branch kept)",
                            t.id.0, t.id.0
                        ),
                    });
                }
            } else if let Some(t) = live.iter().find(|t| {
                t.id.0 == row.task
                    && t.approved_text
                        .as_ref()
                        .is_some_and(|(pt, pb)| *pt != it.title || *pb != it.body)
            }) {
                pending.push(Waiting {
                    number: it.number,
                    title: it.title.clone(),
                    reason: format!(
                        "the issue changed on the tracker after approval; task #{} keeps the approved text and the new text is a reporter note. Nothing is needed to keep the approved text; to use the new text, cancel the task and refile it",
                        t.id.0
                    ),
                });
            }
        }
    }

    // New issues, in dependency order: repeat until a pass imports nothing.
    let mut waiting: Vec<&Item> = vec![];
    let mut importable: Vec<&Item> = vec![];
    for it in items.iter().filter(|i| !i.is_pr) {
        if rows.contains_key(&it.number) {
            continue;
        }
        if !it.open {
            sum.ignored += 1;
            sum.gone += 1;
            continue;
        }
        if !admit(it) {
            sum.ignored += 1;
            continue;
        }
        importable.push(it);
    }
    intake_pass(d, pid, label, require_label, items, &rows, &mut sum);
    loop {
        let mut progress = false;
        waiting.clear();
        for it in &importable {
            if rows.contains_key(&it.number) {
                continue;
            }
            let want = wants(it);
            let resolved: Vec<Blocked> = want.iter().map(|n| resolve(&rows, *n)).collect();
            if resolved.iter().any(|b| matches!(b, Blocked::Pending)) {
                waiting.push(it);
                continue;
            }
            // MASON's own repository takes tasks only within its limits; the item stays
            // unimported and is looked at again next time.
            let trust = if by_owner(d, pid, it) {
                TrustSource::Owner
            } else {
                TrustSource::Outside
            };
            let mode = took.get(&it.number).copied().flatten().unwrap_or(mode);
            let allowed = match mode {
                // A proposal spends nothing: only the rollback cooldown stops it.
                ImportAs::Proposed => crate::selfguard::check_filing_proposal(d, pid),
                ImportAs::Queued => crate::selfguard::check_filing_as(d, pid, trust),
            };
            if let Err(reason) = allowed {
                if !pending.iter().any(|w| w.number == it.number) {
                    pending.push(Waiting {
                        number: it.number,
                        title: it.title.clone(),
                        reason,
                    });
                }
                continue;
            }
            // Where a task runs is the owner's choice: a tracker body cannot claim it (#699).
            if let Err(reason) = mason_definition::filing::refuse_run_on_claim(
                &mason_definition::filing::parse(&it.body),
            ) {
                if !pending.iter().any(|w| w.number == it.number) {
                    pending.push(Waiting {
                        number: it.number,
                        title: it.title.clone(),
                        reason,
                    });
                }
                continue;
            }
            // The testing level is accepted from a tracker body; `testing_override` is not (#3302).
            let parsed = mason_definition::filing::parse(&it.body);
            let level = match mason_definition::filing::testing_override_claim(&parsed, false)
                .and_then(|_| mason_definition::filing::testing_claim(&parsed))
            {
                Ok(l) => l,
                Err(reason) => {
                    if !pending.iter().any(|w| w.number == it.number) {
                        pending.push(Waiting {
                            number: it.number,
                            title: it.title.clone(),
                            reason,
                        });
                    }
                    continue;
                }
            };
            // A priority the owner gave with `intake take` is not undone by the listing.
            let prio_now = d
                .tracker
                .owner_priority(pid, it.number)
                .unwrap_or_else(|| it.priority.clone());
            let held: Vec<(u64, TaskId)> = resolved
                .iter()
                .filter_map(|b| match b {
                    Blocked::Task(n, t) => Some((*n, *t)),
                    _ => None,
                })
                .collect();
            let appended = d.emit(EventKind::TaskFiled {
                project: pid,
                title: it.title.clone(),
                body: it.body.clone(),
                priority: priority(&prio_now),
                // Someone else's words stay untrusted, however they got in.
                trust,
                explored: false,
                proposed: mode == ImportAs::Proposed,
                blockers: held.iter().map(|(_, t)| *t).collect(),
                not_before: None,
            });
            let task = appended.ok().and_then(|a| {
                a.effects.iter().find_map(|e| match e {
                    Effect::TaskCreated { task } => Some(task.0),
                    _ => None,
                })
            });
            if let Some(task) = task {
                let _ = crate::http::record_testing(d, task, level, false, "tracker");
                let row = TrackerItemRow {
                    project: p.id.clone(),
                    number: it.number,
                    task,
                    title: it.title.clone(),
                    body: it.body.clone(),
                    priority: prio_now.clone(),
                    open: true,
                    mirrored: String::new(),
                    labelled: Some(carries(it, label)),
                };
                let _ = d.store.put_tracker_item(&row);
                let nums: Vec<u64> = held.iter().map(|(n, _)| *n).collect();
                let _ = d.store.set_tracker_deps(&p.id, it.number, &nums);
                rows.insert(it.number, row);
                pending.retain(|w| w.number != it.number);
                sum.imported += 1;
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    sum.ignored += waiting.len();
    sum.refused = pending
        .iter()
        .filter(|w| !w.reason.starts_with("linked to task") && !w.reason.starts_with("split "))
        .count();
    // What is still waiting: a cycle among the waiting issues is named, and so
    // is an open blocker that will never be imported.
    let waiting_nums: BTreeSet<u64> = waiting.iter().map(|i| i.number).collect();
    let edges: BTreeMap<u64, Vec<u64>> = waiting
        .iter()
        .map(|i| {
            (
                i.number,
                wants(i)
                    .into_iter()
                    .filter(|n| waiting_nums.contains(n))
                    .collect(),
            )
        })
        .collect();
    if let Some(c) = find_cycle(&edges) {
        alerts.push(format!(
            "issues {} depend on each other in a cycle ({}); none of them is imported until the cycle is broken",
            ids(&c[..c.len() - 1]),
            c.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(" -> ")
        ));
    }
    for it in &waiting {
        let outside: Vec<u64> = wants(it)
            .into_iter()
            .filter(|n| matches!(resolve(&rows, *n), Blocked::Pending) && !waiting_nums.contains(n))
            .collect();
        if !outside.is_empty() {
            alerts.push(format!(
                "issue #{} is not imported: it is blocked by open {} which MASON has not imported (not labeled for MASON, or outside this tracker); it is looked at again next poll",
                it.number,
                ids(&outside)
            ));
        }
    }

    // Imported issues: what the tracker now says they wait for reaches the task.
    let stored = d.store.tracker_deps(&p.id).unwrap_or_default();
    // The owner's overrides: a release holds until GitHub's relationship for the issue
    // changes; an addition holds always.
    let (mut released, added) = crate::blockers::overrides(d, &p.id);
    let w = d.world().ok();
    for it in items.iter().filter(|i| !i.is_pr && i.open) {
        let Some(row) = rows.get(&it.number) else {
            continue;
        };
        // Not asked, or the question failed: leave the dependencies as they were.
        if native.is_some_and(|m| !m.contains_key(&it.number)) {
            continue;
        }
        let want_all: BTreeSet<u64> = wants(it).into_iter().collect();
        match d.store.tracker_relationship(&p.id, it.number) {
            Ok(Some(old)) if old != want_all => {
                // GitHub changed what the issue is blocked by: a release no longer stands.
                let _ = d
                    .store
                    .drop_tracker_overrides(&p.id, it.number, Some("release"), None);
                released.remove(&it.number);
                let v: Vec<u64> = want_all.iter().copied().collect();
                let _ = d.store.set_tracker_relationship(&p.id, it.number, &v);
            }
            Ok(None) => {
                let v: Vec<u64> = want_all.iter().copied().collect();
                let _ = d.store.set_tracker_relationship(&p.id, it.number, &v);
            }
            _ => {}
        }
        let released_here = released.get(&it.number).cloned().unwrap_or_default();
        let added_here = added.get(&it.number).cloned().unwrap_or_default();
        let desired: BTreeSet<u64> = wants(it)
            .into_iter()
            .filter(|n| match resolve(&rows, *n) {
                Blocked::Task(_, t) => !released_here.contains(&t),
                _ => false,
            })
            .collect();
        let prev = stored.get(&it.number).cloned().unwrap_or_default();
        if desired == prev {
            continue;
        }
        let task = TaskId(row.task);
        let state = w.as_ref().and_then(|w| w.tasks.get(&task).map(|t| t.state));
        if !matches!(
            state,
            Some(State::Proposed | State::Deferred | State::Queued)
        ) {
            alerts.push(format!(
                "the dependencies of issue #{} changed on the tracker (now {}) but task #{} is already {}, so it is not pulled back; the change is not applied",
                it.number,
                if desired.is_empty() { "none".to_string() } else { ids(&desired.iter().copied().collect::<Vec<_>>()) },
                row.task,
                state.map_or("gone".to_string(), |s| state_name(s).to_string()),
            ));
            continue;
        }
        let mut recorded = prev.clone();
        for n in desired.difference(&prev) {
            let Blocked::Task(_, bt) = resolve(&rows, *n) else {
                continue;
            };
            match d.emit(EventKind::BlockerAdded { task, blocker: bt }) {
                Ok(_) => {
                    recorded.insert(*n);
                }
                Err(mason_store::StoreError::Rejected(
                    mason_engine::ReduceError::BlockerCycle(path),
                )) => alerts.push(format!(
                    "issue #{} cannot wait for #{n}: that would be a cycle ({})",
                    it.number,
                    path.iter()
                        .map(|t| format!("task #{}", t.0))
                        .collect::<Vec<_>>()
                        .join(" -> ")
                )),
                Err(e) => tracing::warn!(issue = it.number, "a dependency was not applied: {e}"),
            }
        }
        for n in prev.difference(&desired) {
            let bt = rows.get(n).map(|r| TaskId(r.task));
            if bt.is_some_and(|b| added_here.contains(&b)) {
                // The owner added this one too: GitHub dropping it does not remove it.
                recorded.remove(n);
            } else if let Some(bt) = bt {
                if d.emit(EventKind::BlockerRemoved { task, blocker: bt })
                    .is_ok()
                {
                    recorded.remove(n);
                }
            } else {
                recorded.remove(n);
            }
        }
        if recorded != prev {
            let v: Vec<u64> = recorded.iter().copied().collect();
            let _ = d.store.set_tracker_deps(&p.id, it.number, &v);
            sum.updated += 1;
        }
    }

    // A canceled or failed blocker never lands by itself: the alert for that is made from
    // the world (`attention::alerts_now`), so it also clears when the owner frees the task.
    pending.sort_by_key(|w| w.number);
    if pending.is_empty() {
        d.landing().clear(pid, "tracker-pending");
    } else {
        let mut groups: Vec<(String, Vec<u64>)> = vec![];
        for w in &pending {
            match groups.iter_mut().find(|(r, _)| *r == w.reason) {
                Some((_, v)) => v.push(w.number),
                None => groups.push((w.reason.clone(), vec![w.number])),
            }
        }
        let text = groups
            .iter()
            .map(|(r, v)| {
                format!(
                    "{} issue{} not imported ({}): {r}",
                    v.len(),
                    if v.len() == 1 { "" } else { "s" },
                    ids(v)
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        d.landing().raise(
            pid,
            "tracker-pending",
            "tracker",
            &format!("{}: {text}", p.id),
        );
    }
    d.tracker
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pid, pending);
    if alerts.is_empty() {
        d.landing().clear(pid, "tracker-deps");
    } else {
        alerts.sort();
        d.landing().raise(
            pid,
            "tracker-deps",
            "tracker",
            &format!("{}: {}", p.id, alerts.join("; ")),
        );
    }
    sum
}

/// The issue number in a trailing `(GitHub #N)` of a title, which marks a task a
/// person filed by hand for that issue.
pub fn adopted_number(title: &str) -> Option<u64> {
    let t = title.trim_end().strip_suffix(')')?;
    let (_, n) = t.rsplit_once("(GitHub #")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// Tie a live task to an open issue, in place of the one it was tied to (owner
/// only; the caller checks who). Refuses a task that is landed or canceled, one
/// already linked to a different issue's row that is still live, an issue the
/// tracker does not list as open, and an issue that already has a live task.
pub fn relink(d: &Arc<Daemon>, pid: ProjectId, issue: u64, task: TaskId) -> Result<(), String> {
    let p = d.project(pid).ok_or("no such project")?;
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or(format!("no task #{}", task.0))?;
    if t.project != pid {
        return Err(format!("task #{} is not in project {}", task.0, p.id));
    }
    if matches!(t.state, State::Landed | State::Canceled) {
        return Err(format!(
            "task #{} is {} and cannot be linked to an issue",
            task.0,
            state_name(t.state)
        ));
    }
    let rows = d.store.tracker_items(&p.id).map_err(|e| e.to_string())?;
    let Some(row) = rows.iter().find(|r| r.number == issue) else {
        return Err(format!(
            "issue #{issue} is not a tracker item of {}; nothing to relink",
            p.id
        ));
    };
    if !row.open {
        return Err(format!(
            "issue #{issue} is closed; there is nothing to relink"
        ));
    }
    if let Some(other) = w.tasks.get(&TaskId(row.task)) {
        if other.id != task && !matches!(other.state, State::Canceled) {
            return Err(format!(
                "issue #{issue} is linked to task #{}, which is {}; relink only replaces a canceled task",
                other.id.0,
                state_name(other.state)
            ));
        }
    }
    if let Some(r) = rows.iter().find(|r| r.task == task.0 && r.number != issue) {
        return Err(format!(
            "task #{} is already linked to issue #{}",
            task.0, r.number
        ));
    }
    let mut row = row.clone();
    row.task = task.0;
    row.mirrored = String::new();
    d.store.put_tracker_item(&row).map_err(|e| e.to_string())?;
    // The alert and the list say it was fixed at once, not at the next poll.
    let mut m = d.tracker.pending.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = m.get_mut(&pid) {
        v.retain(|x| x.number != issue);
        if v.is_empty() {
            d.landing().clear(pid, "tracker-pending");
        }
    }
    drop(m);
    d.tracker.refresh(pid);
    Ok(())
}

/// State back out: a comment, or a close when the work landed. Best effort,
/// and what was mirrored is remembered only when it worked.
pub fn mirror_out(d: &Arc<Daemon>, pid: ProjectId, adapter: &dyn TrackerAdapter) {
    // A priority the owner set here goes out as the issue's label; once it has,
    // the tracker's listing agrees and the pending note is dropped.
    for (number, prio) in d.tracker.owner_priorities(pid) {
        match adapter.set_priority(number, &prio) {
            Ok(()) => d.tracker.clear_owner_priority(pid, number),
            Err(e) => tracing::warn!(
                issue = number,
                "setting the issue's priority label failed (will try again): {e}"
            ),
        }
    }
    let Some(p) = d.project(pid) else { return };
    let Ok(w) = d.world() else { return };
    let splits = d.store.tracker_item_tasks(&p.id).unwrap_or_default();
    for row in d.store.tracker_items(&p.id).unwrap_or_default() {
        if let Some(kids) = splits.get(&row.number) {
            mirror_split(d, adapter, &row, kids, &w);
            continue;
        }
        let Some(t) = w.tasks.get(&TaskId(row.task)) else {
            continue;
        };
        let (tag, note, close) = match t.state {
            State::Landed => ("landed", "MASON landed this.".to_string(), true),
            State::Failed => (
                "failed",
                format!(
                    "MASON could not finish this: {}",
                    t.failure.as_deref().unwrap_or("no reason recorded")
                ),
                false,
            ),
            _ => continue,
        };
        if row.mirrored == tag {
            continue;
        }
        let item = Item {
            id: String::new(),
            number: row.number,
            title: row.title.clone(),
            body: row.body.clone(),
            priority: row.priority.clone(),
            labels: vec![],
            author: String::new(),
            open: row.open,
            is_pr: false,
            ..Default::default()
        };
        let r = if close && row.open {
            adapter.close(&item, &note)
        } else {
            adapter.mirror(&item, &note)
        };
        match r {
            Ok(()) => {
                let mut r2 = row.clone();
                r2.mirrored = tag.into();
                if close {
                    r2.open = false;
                }
                let _ = d.store.put_tracker_item(&r2);
            }
            Err(e) => tracing::warn!(
                task = row.task,
                "mirroring to the tracker failed (the work is not held up): {e}"
            ),
        }
    }
}

/// The tasks as `#a, #b, #c`.
fn task_list(kids: &[u64]) -> String {
    kids.iter()
        .map(|k| format!("#{k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// State back out for a split issue: one comment when the split was approved, one as each
/// child lands, and the close when the children are done. `row.mirrored` holds `;`-separated
/// keys (`split`, `<task>:landed`, `closed`) so each goes out once.
fn mirror_split(
    d: &Arc<Daemon>,
    adapter: &dyn TrackerAdapter,
    row: &TrackerItemRow,
    kids: &[u64],
    w: &mason_engine::World,
) {
    if !row.open {
        return;
    }
    let mut done: BTreeSet<String> = row
        .mirrored
        .split(';')
        .filter(|k| !k.is_empty())
        .map(String::from)
        .collect();
    let item = Item {
        number: row.number,
        title: row.title.clone(),
        body: row.body.clone(),
        priority: row.priority.clone(),
        open: row.open,
        ..Default::default()
    };
    let save = |done: &BTreeSet<String>, open: bool| {
        let mut r = row.clone();
        r.mirrored = done.iter().cloned().collect::<Vec<_>>().join(";");
        r.open = open;
        let _ = d.store.put_tracker_item(&r);
    };
    if !done.contains("split") {
        let note = format!("Split into {} tasks: {}.", kids.len(), task_list(kids));
        match adapter.mirror(&item, &note) {
            Ok(()) => {
                done.insert("split".into());
                save(&done, true);
            }
            Err(e) => {
                tracing::warn!(issue = row.number, "mirroring the split failed: {e}");
                return;
            }
        }
    }
    let states: Vec<(TaskId, Option<State>)> = kids
        .iter()
        .map(|k| (TaskId(*k), w.tasks.get(&TaskId(*k)).map(|t| t.state)))
        .collect();
    let status = split_status(&states);
    let landed: Vec<u64> = states
        .iter()
        .filter(|(_, s)| *s == Some(State::Landed))
        .map(|(t, _)| t.0)
        .collect();
    let fresh: Vec<u64> = landed
        .iter()
        .copied()
        .filter(|k| !done.contains(&format!("{k}:landed")))
        .collect();
    for (i, k) in fresh.iter().enumerate() {
        let last = i + 1 == fresh.len();
        let key = format!("{k}:landed");
        let note = format!(
            "Task #{k} of the split landed ({} of {} landed).",
            landed.len(),
            kids.len()
        );
        if last && status == SplitStatus::Done {
            let note = format!(
                "{note} All of {} are landed or canceled; closing this issue.",
                task_list(kids)
            );
            match adapter.close(&item, &note) {
                Ok(()) => {
                    done.insert(key);
                    done.insert("closed".into());
                    save(&done, false);
                }
                Err(e) => tracing::warn!(issue = row.number, "closing the split issue failed: {e}"),
            }
        } else {
            match adapter.mirror(&item, &note) {
                Ok(()) => {
                    done.insert(key);
                    save(&done, true);
                }
                Err(e) => {
                    tracing::warn!(issue = row.number, "mirroring a split child failed: {e}");
                    return;
                }
            }
        }
    }
    // Every landed child was already announced (or none landed before the last was canceled).
    if fresh.is_empty() && status == SplitStatus::Done && !done.contains("closed") {
        let note = format!(
            "All of {} are landed or canceled; closing this issue.",
            task_list(kids)
        );
        match adapter.close(&item, &note) {
            Ok(()) => {
                done.insert("closed".into());
                save(&done, false);
            }
            Err(e) => tracing::warn!(issue = row.number, "closing the split issue failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{adopted_number, split_status, SplitStatus};
    use mason_core::{State, TaskId};

    #[test]
    fn a_split_closes_when_all_are_over_and_one_landed() {
        let k = |a: Option<State>, b: Option<State>| vec![(TaskId(1), a), (TaskId(2), b)];
        let (l, c, r, f) = (
            Some(State::Landed),
            Some(State::Canceled),
            Some(State::Developing),
            Some(State::Failed),
        );
        assert_eq!(split_status(&k(l, l)), SplitStatus::Done);
        assert_eq!(split_status(&k(l, c)), SplitStatus::Done);
        assert_eq!(split_status(&k(l, r)), SplitStatus::Running);
        assert_eq!(split_status(&k(c, c)), SplitStatus::Abandoned);
        assert_eq!(split_status(&k(l, f)), SplitStatus::Failed(vec![TaskId(2)]));
    }

    #[test]
    fn a_trailing_github_number_is_read() {
        assert_eq!(adopted_number("Fix the thing (GitHub #12)"), Some(12));
        assert_eq!(adopted_number("Fix the thing (GitHub #12) "), Some(12));
        assert_eq!(adopted_number("(GitHub #3)"), Some(3));
        assert_eq!(adopted_number("Fix (GitHub #12) later"), None);
        assert_eq!(adopted_number("Fix (GitHub #)"), None);
        assert_eq!(adopted_number("Fix (GitHub #1a)"), None);
        assert_eq!(adopted_number("Fix (github #12)"), None);
        assert_eq!(adopted_number("Fix"), None);
    }
}
