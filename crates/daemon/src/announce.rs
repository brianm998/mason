// SPDX-License-Identifier: GPL-3.0-or-later

//! Announcements (task 1706, decision 1826): a short card to a chat webhook when a build
//! reaches `ready`, and when a build is recorded as public. Both are switched per train in
//! the project's registration (`[announce.<train>]`); the webhook URL is a reference
//! (`env:NAME` or `file:/path`) and is never printed.
//!
//! `after_emit` is called by `Daemon::emit` after the event is appended. It returns at once
//! unless the event is one of the two and the train has that switch on; the post runs on its
//! own thread. At start (`start_pass`) the release events of the last day are walked again, and a
//! post that failed transiently is retried by the sweeper (`retry_pass`). A post is made once per tag and kind: the keys are kept in `announced.json` in
//! the data directory, so a restart or a replayed event adds nothing.

use crate::daemon::Daemon;
use mason_adapter_api::http::{Curl, Http, Request};
use mason_adapters::github::TokenRef;
use mason_core::{EventKind, ProjectId, ReleaseOutcome, ReleaseVisibility};
use mason_releases::announce::{body, decide, Facts, Switch, Trigger};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const FILE: &str = "announced.json";
const TRIES: u32 = 3;

static BACKOFF_MS: AtomicU64 = AtomicU64::new(1000);
static LOCK: Mutex<BTreeSet<(std::path::PathBuf, String)>> = Mutex::new(BTreeSet::new());

/// Shorten the wait between tries (tests).
pub fn set_backoff_ms(ms: u64) {
    BACKOFF_MS.store(ms, Ordering::SeqCst);
}

/// Which post, if any, an event asks for.
pub fn trigger_of(k: &EventKind) -> Option<Trigger> {
    match k {
        EventKind::ReleaseOutcomeRecorded {
            outcome: ReleaseOutcome::Ready,
            ..
        } => Some(Trigger::Ready),
        EventKind::ReleaseVisibilityChanged {
            visibility: ReleaseVisibility::Public,
            ..
        } => Some(Trigger::Public),
        _ => None,
    }
}

/// Posts of this data directory that are still being made.
pub fn in_flight(dir: &Path) -> usize {
    LOCK.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(d, _)| d == dir)
        .count()
}

/// The keys already posted.
pub fn announced(dir: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

fn record(dir: &Path, key: &str) {
    let mut all = announced(dir);
    all.insert(key.to_string());
    let list: Vec<&String> = all.iter().collect();
    let tmp = dir.join(format!("{FILE}.tmp"));
    if let Ok(text) = serde_json::to_string(&list) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(FILE));
        }
    }
}

/// A post that failed transiently after its tries and waits for the sweeper.
#[derive(Clone, Debug)]
struct Pending {
    webhook: String,
    payload: String,
    label: String,
    kind: &'static str,
    /// Retries made so far.
    retries: u32,
    next_ms: u64,
}

type Key = (std::path::PathBuf, String);

static PENDING: Mutex<BTreeMap<Key, Pending>> = Mutex::new(BTreeMap::new());

/// Retries by the sweeper after the tries of the first post, and the wait before the first one
/// (it doubles each time): decision 2398.
pub const MAX_RETRIES: u32 = 5;
pub const RETRY_BASE_MS: u64 = 60_000;
/// How far back the start pass reads release events.
pub const START_WINDOW_MS: u64 = 24 * 3_600_000;
/// How long a given-up post is shown to the owner.
const GAVE_UP_SHOWN_MS: u64 = 7 * 24 * 3_600_000;
const GAVE_UP_FILE: &str = "announce-gave-up.json";

fn gave_up(dir: &Path) -> Vec<(String, u64)> {
    std::fs::read_to_string(dir.join(GAVE_UP_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn record_gave_up(dir: &Path, key: &str, at: u64) {
    let mut all = gave_up(dir);
    all.retain(|(k, _)| k != key);
    all.push((key.to_string(), at));
    let tmp = dir.join(format!("{GAVE_UP_FILE}.tmp"));
    if let Ok(text) = serde_json::to_string(&all) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(GAVE_UP_FILE));
        }
    }
}

/// Called for every appended event. Cheap for every kind but the two.
pub fn after_emit(d: &Arc<Daemon>, kind: &EventKind) {
    let (project, train, build) = match kind {
        EventKind::ReleaseOutcomeRecorded {
            project,
            train,
            build,
            ..
        }
        | EventKind::ReleaseVisibilityChanged {
            project,
            train,
            build,
            ..
        } => (*project, train, *build),
        _ => return,
    };
    let Some(t) = trigger_of(kind) else { return };
    post_for(d, project, train, build, t);
}

/// Start the post a trigger asks for, on its own thread, unless the switch is off or the key
/// was posted, is being posted, or waits for a retry. The one path of the live hook, the start
/// pass and (through [`retry_pass`]) the retries.
fn post_for(d: &Arc<Daemon>, project: ProjectId, train: &str, build: u64, trigger: Trigger) {
    if d.demo {
        return;
    }
    let Some(p) = d.project(project) else { return };
    let Some(cfg) = p.services.announce.get(train) else {
        return;
    };
    let sw = Switch {
        ready: cfg.ready,
        public: cfg.public,
    };
    let Some(t) = decide(sw, Some(trigger)) else {
        return;
    };
    let Ok(world) = d.world() else { return };
    let Some(r) = world
        .releases
        .values()
        .find(|r| r.project == project && r.train == train && r.build == build)
    else {
        return;
    };
    let mut destinations: Vec<String> = vec![];
    for a in &r.artifacts {
        if !destinations.contains(&a.name) {
            destinations.push(a.name.clone());
        }
    }
    let facts = Facts {
        project: p.id.clone(),
        train: train.to_string(),
        version: r.version.clone(),
        build,
        tag: r.tag.clone(),
        destinations,
        notes: r.notes.clone(),
    };
    let key = format!("{}:{}:{}", t.name(), p.id, r.tag);
    let dir = d.cfg.data_dir.clone();
    {
        let mut claimed = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(dir.clone(), key.clone()));
        if waiting || announced(&dir).contains(&key) || !claimed.insert((dir.clone(), key.clone()))
        {
            return;
        }
    }
    let payload = body(cfg.format, t, &facts);
    let webhook = cfg.webhook.clone();
    let label = format!("{}/{}", p.id, train);
    std::thread::spawn(move || {
        let result = attempt(&webhook, &payload, TRIES);
        let mut claimed = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(()) => record(&dir, &key),
            Err(e) => {
                tracing::warn!("announce {label} {}: {}", t.name(), e.text);
                if e.permanent {
                    record(&dir, &key);
                } else {
                    PENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(
                        (dir.clone(), key.clone()),
                        Pending {
                            webhook,
                            payload,
                            label,
                            kind: t.name(),
                            retries: 0,
                            next_ms: crate::daemon::now_ms() + RETRY_BASE_MS,
                        },
                    );
                }
            }
        }
        claimed.remove(&(dir, key));
    });
}

fn attempt(webhook: &str, payload: &str, tries: u32) -> Result<(), Failure> {
    TokenRef::parse(webhook)
        .and_then(|r| r.read().map_err(|e| e.to_string()))
        .map_err(|text| Failure {
            text,
            permanent: false,
        })
        .and_then(|url| deliver(&Curl::default(), &url, payload, tries))
}

/// At start, after recovery: post what a restart cut off. Walks the release events of the last
/// day and asks for each one whose build is still `ready` (or public) and whose key is not in
/// `announced.json` or given up. The same path as the live hook, so the key is written only
/// after a post succeeded and a second start posts nothing.
pub fn start_pass(d: &Arc<Daemon>) {
    let since = crate::daemon::now_ms().saturating_sub(START_WINDOW_MS);
    let Ok(events) = d.store.release_events_since(since) else {
        return;
    };
    let Ok(world) = d.world() else { return };
    let dir = d.cfg.data_dir.clone();
    let done = announced(&dir);
    let given_up: Vec<String> = gave_up(&dir).into_iter().map(|(k, _)| k).collect();
    for e in events {
        let Some(t) = trigger_of(&e.kind) else {
            continue;
        };
        let (EventKind::ReleaseOutcomeRecorded {
            project,
            train,
            build,
            ..
        }
        | EventKind::ReleaseVisibilityChanged {
            project,
            train,
            build,
            ..
        }) = &e.kind
        else {
            continue;
        };
        let Some(r) = world
            .releases
            .values()
            .find(|r| r.project == *project && r.train == *train && r.build == *build)
        else {
            continue;
        };
        let current = match t {
            Trigger::Ready => r.outcome == Some(ReleaseOutcome::Ready),
            Trigger::Public => r.visibility == ReleaseVisibility::Public,
        };
        let Some(p) = d.project(*project) else {
            continue;
        };
        let key = format!("{}:{}:{}", t.name(), p.id, r.tag);
        if current && !done.contains(&key) && !given_up.contains(&key) {
            post_for(d, *project, train, *build, t);
        }
    }
}

/// From the sweeper: retry the posts whose time (`next_ms`) has come, one try each, on this
/// thread. Success writes the key; after [`MAX_RETRIES`] failed retries the post is given up
/// (kept in `announce-gave-up.json`, shown by [`alerts`]).
pub fn retry_pass(d: &Arc<Daemon>, now_ms: u64) {
    let dir = d.cfg.data_dir.clone();
    let due: Vec<(Key, Pending)> = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|((dd, _), p)| *dd == dir && p.next_ms <= now_ms)
        .map(|(k, p)| (k.clone(), p.clone()))
        .collect();
    for (k, p) in due {
        {
            let mut claimed = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if !claimed.insert(k.clone()) {
                continue;
            }
        }
        let result = attempt(&p.webhook, &p.payload, 1);
        let mut claimed = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(()) => {
                record(&dir, &k.1);
                pending.remove(&k);
            }
            Err(e) if e.permanent => {
                tracing::warn!("announce {} {}: {}", p.label, p.kind, e.text);
                record(&dir, &k.1);
                pending.remove(&k);
            }
            Err(e) => {
                tracing::warn!("announce {} {}: {}", p.label, p.kind, e.text);
                let retries = p.retries + 1;
                if retries >= MAX_RETRIES {
                    record_gave_up(&dir, &k.1, now_ms);
                    pending.remove(&k);
                } else if let Some(m) = pending.get_mut(&k) {
                    m.retries = retries;
                    m.next_ms = now_ms + (RETRY_BASE_MS << retries);
                }
            }
        }
        claimed.remove(&k);
    }
}

/// Posts that wait for a retry in this data directory.
pub fn waiting(dir: &Path) -> usize {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .filter(|(d, _)| d == dir)
        .count()
}

/// The owner alerts: posts given up in the last week. (key, kind, text)
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let since = crate::daemon::now_ms().saturating_sub(GAVE_UP_SHOWN_MS);
    gave_up(&d.cfg.data_dir)
        .into_iter()
        .filter(|(_, at)| *at >= since)
        .map(|(k, _)| {
            (
                format!("announce:{k}"),
                "notice".to_string(),
                format!(
                    "The announcement {k} could not be posted after {MAX_RETRIES} retries and was given up"
                ),
            )
        })
        .collect()
}

/// Why a post failed. `text` never holds the URL.
#[derive(Debug)]
pub struct Failure {
    pub text: String,
    /// Retrying will not help (the receiver refused it): the post is not tried again.
    pub permanent: bool,
}

fn scrub(s: &str, url: &str) -> String {
    let mut out = s.replace(url, "***");
    // Pieces of the URL that curl names on its own: the host and any path token.
    for part in url.split(['/', '?', '#']).filter(|p| p.len() >= 8) {
        out = out.replace(part, "***");
    }
    out
}

/// POST `payload`; up to `tries` tries on a transient failure. `Err` with `permanent` set is
/// a refusal that stays recorded as done (no point asking again).
pub fn deliver(http: &dyn Http, url: &str, payload: &str, tries: u32) -> Result<(), Failure> {
    let req = Request::post(url, payload).with("Content-Type", "application/json");
    let mut last = String::new();
    for i in 0..tries.max(1) {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(
                BACKOFF_MS.load(Ordering::SeqCst) * u64::from(i),
            ));
        }
        match http.send(&req) {
            Ok(r) if (200..300).contains(&r.status) => return Ok(()),
            Ok(r) if r.status == 429 || r.status >= 500 => {
                last = format!("the webhook answered {}", r.status)
            }
            Ok(r) => {
                return Err(Failure {
                    text: format!("the webhook refused the post: {}", r.status),
                    permanent: true,
                })
            }
            Err(e) => last = scrub(&e.0, url),
        }
    }
    Err(Failure {
        text: format!("{last} (after {tries} tries)"),
        permanent: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::ProjectId;

    #[test]
    fn only_ready_and_public_ask_for_a_post() {
        let out = |o| EventKind::ReleaseOutcomeRecorded {
            project: ProjectId(1),
            train: "t".into(),
            build: 1,
            outcome: o,
            errors: vec![],
        };
        assert_eq!(
            trigger_of(&out(ReleaseOutcome::Ready)),
            Some(Trigger::Ready)
        );
        for o in [
            ReleaseOutcome::FailedBeforeUpload,
            ReleaseOutcome::FailedAfterUpload,
            ReleaseOutcome::Unconfirmed,
            ReleaseOutcome::Cancelled,
        ] {
            assert_eq!(trigger_of(&out(o)), None, "{o:?}");
        }
        let vis = |v| EventKind::ReleaseVisibilityChanged {
            project: ProjectId(1),
            train: "t".into(),
            build: 1,
            visibility: v,
            observed: String::new(),
        };
        assert_eq!(
            trigger_of(&vis(ReleaseVisibility::Public)),
            Some(Trigger::Public)
        );
        for v in [
            ReleaseVisibility::Draft,
            ReleaseVisibility::Superseded,
            ReleaseVisibility::Discarded,
            ReleaseVisibility::Failed,
        ] {
            assert_eq!(trigger_of(&vis(v)), None, "{v:?}");
        }
        assert_eq!(trigger_of(&EventKind::Tick), None);
    }

    #[test]
    fn scrub_removes_the_url_and_its_long_parts() {
        let url = "https://hooks.example.com/services/T000/B000/SECRETSECRET";
        let s = scrub(&format!("could not reach {url} (SECRETSECRET)"), url);
        assert!(
            !s.contains("SECRETSECRET") && !s.contains("hooks.example.com"),
            "{s}"
        );
    }
}
