// SPDX-License-Identifier: GPL-3.0-or-later

//! Announcements (task 1706, decision 1826): a short card to a chat webhook when a build
//! reaches `ready`, and when a build is recorded as public. Both are switched per train in
//! the project's registration (`[announce.<train>]`); the webhook URL is a reference
//! (`env:NAME` or `file:/path`) and is never printed.
//!
//! `after_emit` is called by `Daemon::emit` after the event is appended. It returns at once
//! unless the event is one of the two and the train has that switch on; the post runs on its
//! own thread. A post is made once per tag and kind: the keys are kept in `announced.json` in
//! the data directory, so a restart or a replayed event adds nothing.

use crate::daemon::Daemon;
use mason_adapter_api::http::{Curl, Http, Request};
use mason_adapters::github::TokenRef;
use mason_core::{EventKind, ReleaseOutcome, ReleaseVisibility};
use mason_releases::announce::{body, decide, Facts, Switch, Trigger};
use std::collections::BTreeSet;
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
    let Some(t) = decide(sw, trigger_of(kind)) else {
        return;
    };
    let Ok(world) = d.world() else { return };
    let Some(r) = world
        .releases
        .values()
        .find(|r| r.project == project && r.train == *train && r.build == build)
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
        train: train.clone(),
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
        if announced(&dir).contains(&key) || !claimed.insert((dir.clone(), key.clone())) {
            return;
        }
    }
    let payload = body(cfg.format, t, &facts);
    let webhook = cfg.webhook.clone();
    let label = format!("{}/{}", p.id, train);
    std::thread::spawn(move || {
        let result = TokenRef::parse(&webhook)
            .and_then(|r| r.read().map_err(|e| e.to_string()))
            .map_err(|text| Failure {
                text,
                permanent: false,
            })
            .and_then(|url| deliver(&Curl::default(), &url, &payload, TRIES));
        let mut claimed = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(()) => record(&dir, &key),
            Err(e) => {
                tracing::warn!("announce {label} {}: {}", t.name(), e.text);
                if e.permanent {
                    record(&dir, &key);
                }
            }
        }
        claimed.remove(&(dir, key));
    });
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
