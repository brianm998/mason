// SPDX-License-Identifier: GPL-3.0-or-later

//! Hourly snapshots of every release asset's cumulative download count (#1974, D1).
//!
//! GitHub reports only a running total per asset, so the history starts at the first snapshot.
//! Each repo any project uses (`[remote_runs]`, `[ci]`, `[tracker]`, `[release]`, `[host]`) is
//! read once per pass and its assets are recorded under every project that names it. A row is
//! written only when an asset is new or its count changed (`Store::record_download_snapshot`).

use crate::config::{CiKind, HostCfg, ReleaseCfg};
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::github_budget::{self, Priority};
use mason_adapter_api::http::{Curl, Http};
use mason_adapters::github::{GitHub, TokenRef};
use mason_store::{DownloadRow, Store};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Seconds between two reads of a repo's releases.
pub const DEFAULT_POLL_S: u64 = 3600;

/// The interval; `MASON_DOWNLOAD_POLL_S` overrides it (tests, exit scripts).
pub fn poll_s() -> u64 {
    std::env::var("MASON_DOWNLOAD_POLL_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_POLL_S)
}

/// A repository to read, with the projects that name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub api: String,
    pub repo: String,
    pub token: String,
    pub projects: Vec<String>,
}

/// Every distinct repo the registered projects name, once, with all their projects.
pub fn release_repos(d: &Daemon) -> Vec<Target> {
    let mut out: Vec<Target> = vec![];
    let mut add = |project: &str, api: &str, repo: &str, token: &str| {
        if repo.is_empty() || token.is_empty() {
            return;
        }
        let at = out.iter().position(|t| t.repo == repo && t.api == api);
        let t = match at {
            Some(i) => &mut out[i],
            None => {
                out.push(Target {
                    api: api.to_string(),
                    repo: repo.to_string(),
                    token: token.to_string(),
                    projects: vec![],
                });
                out.last_mut().unwrap()
            }
        };
        if !t.projects.iter().any(|p| p == project) {
            t.projects.push(project.to_string());
        }
    };
    for p in d.projects().values() {
        let s = &p.services;
        if let Some(r) = &s.remote {
            add(&p.id, &r.api, &r.repo, &r.token);
        }
        if let Some(c) = &s.ci {
            if let CiKind::GithubActions {
                api, repo, token, ..
            } = &c.kind
            {
                add(&p.id, api, repo, token);
            }
        }
        if let Some(t) = &s.tracker {
            if t.plugin.is_none() {
                add(&p.id, &t.api, &t.repo, &t.token);
            }
        }
        if let Some(ReleaseCfg::GithubActions {
            api, repo, token, ..
        }) = &s.release
        {
            add(&p.id, api, repo, token);
        }
        if let Some(HostCfg::Github {
            api, repo, token, ..
        }) = &s.host
        {
            add(&p.id, api, repo, token);
        }
    }
    out
}

/// The rows of one answer: every asset of every non-draft release, for each project.
pub fn rows_of(target: &Target, releases: &[Value], now: u64) -> Vec<DownloadRow> {
    let mut out = vec![];
    for rel in releases {
        if rel["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        let Some(release_id) = rel["id"].as_u64() else {
            continue;
        };
        let tag = rel["tag_name"].as_str().unwrap_or_default();
        let published_at = rel["published_at"]
            .as_str()
            .map_or(0, mason_adapters::github::iso_ms);
        for a in rel["assets"].as_array().into_iter().flatten() {
            let (Some(asset_id), Some(count)) = (a["id"].as_u64(), a["download_count"].as_u64())
            else {
                continue;
            };
            for project in &target.projects {
                out.push(DownloadRow {
                    project: project.clone(),
                    repo: target.repo.clone(),
                    release_id,
                    tag: tag.to_string(),
                    published_at,
                    asset_id,
                    asset_name: a["name"].as_str().unwrap_or_default().to_string(),
                    count,
                    seen_at: now,
                });
            }
        }
    }
    out
}

/// What a read of one repo answers: `None` for 304, else the releases and the new ETag.
pub type Fetched = Result<Option<(Vec<Value>, Option<String>)>, String>;

/// In-memory state between passes: each repo's last ETag and last error said.
#[derive(Default)]
pub struct State {
    etags: HashMap<String, String>,
    said: HashMap<String, String>,
}

/// One pass: read every repo that is due and record. `fetch(target, etag)` reads a repo. A repo
/// is due when `interval_s` has passed since its stored poll time. Returns the rows written.
pub fn pass(
    store: &Store,
    targets: &[Target],
    state: &mut State,
    now: u64,
    interval_s: u64,
    mut fetch: impl FnMut(&Target, Option<&str>) -> Fetched,
) -> usize {
    let mut written = 0;
    for t in targets {
        let last = store.downloads_polled(&t.repo).ok().flatten();
        if last.is_some_and(|l| now < l.saturating_add(interval_s * 1000)) {
            continue;
        }
        let etag = state.etags.get(&t.repo).cloned();
        match fetch(t, etag.as_deref()) {
            Err(e) => {
                if state.said.get(&t.repo) != Some(&e) {
                    tracing::warn!(repo = %t.repo, "release downloads: {e}");
                    state.said.insert(t.repo.clone(), e);
                }
            }
            Ok(got) => {
                state.said.remove(&t.repo);
                if let Some((rel, new)) = got {
                    if let Some(n) = new {
                        state.etags.insert(t.repo.clone(), n);
                    }
                    match store.record_download_snapshot(rows_of(t, &rel, now)) {
                        Ok(n) => written += n,
                        Err(e) => {
                            tracing::warn!(repo = %t.repo, "release downloads: {e}");
                            continue;
                        }
                    }
                }
                let _ = store.set_downloads_polled(&t.repo, now);
            }
        }
    }
    written
}

/// Start the loop (`release-downloads`). Nothing runs where no project names a GitHub repo.
pub fn spawn(d: &Arc<Daemon>) {
    if release_repos(d).is_empty() {
        return;
    }
    let mut state = State::default();
    crate::bg::spawn_loop(d, "release-downloads", move |weak| {
        crate::bg::sleep(Duration::from_secs(30));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if github_budget::wait_s().is_some() {
            // The quota is used up: wait for the reset.
            return true;
        }
        let http: Arc<dyn Http> = Arc::new(Curl {
            timeout_s: 30,
            http2: false,
        });
        let targets = release_repos(&d);
        let written = pass(
            &d.store,
            &targets,
            &mut state,
            now_ms(),
            poll_s(),
            |t, etag| {
                if github_budget::wait_s().is_some() {
                    return Err("GitHub quota used up".into());
                }
                github_budget::paced(poll_s(), Priority::Background);
                let token = TokenRef::parse(&t.token).map_err(|e| e.to_string())?;
                GitHub::new(http.clone(), &t.api, &t.repo, token)
                    .releases_if(etag)
                    .map_err(|e| e.to_string())
            },
        );
        if written > 0 {
            // The Releases card and the Release page read numbers kept by the accounting.
            crate::releases::accounting::schedule(&d);
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("m.db")).unwrap();
        (d, s)
    }

    fn target(projects: &[&str]) -> Target {
        Target {
            api: "a".into(),
            repo: "o/r".into(),
            token: "t".into(),
            projects: projects.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn answer(count: u64) -> Vec<Value> {
        vec![
            json!({"id": 1, "tag_name": "v1", "draft": false, "published_at": "2026-01-01T00:00:00Z",
                   "assets": [{"id": 10, "name": "a.pkg", "download_count": count},
                              {"id": 11, "name": "b.zip", "download_count": 1}]}),
            json!({"id": 2, "tag_name": "v2", "draft": true,
                   "assets": [{"id": 12, "name": "c", "download_count": 9}]}),
        ]
    }

    #[test]
    fn passes_write_only_changes_and_skip_drafts() {
        let (_d, s) = store();
        let t = vec![target(&["p"])];
        let mut st = State::default();
        let go = |st: &mut State, now: u64, c: u64| {
            pass(&s, &t, st, now, 3600, |_, _| Ok(Some((answer(c), None))))
        };
        assert_eq!(go(&mut st, 1_000, 4), 2, "one row per asset, no draft");
        // Not yet due: nothing is read.
        assert_eq!(go(&mut st, 2_000, 9), 0);
        let hour = 3_600_000;
        assert_eq!(go(&mut st, 1_000 + hour, 4), 0, "unchanged: no rows");
        assert_eq!(go(&mut st, 1_000 + 2 * hour, 6), 1, "4 to 6: one row");
        assert_eq!(s.download_snapshots("p", 0).unwrap().len(), 3);
    }

    #[test]
    fn a_shared_repo_is_fetched_once_and_recorded_under_both() {
        let (_d, s) = store();
        let t = vec![target(&["p", "q"])];
        let mut st = State::default();
        let mut calls = 0;
        let n = pass(&s, &t, &mut st, 5, 3600, |_, _| {
            calls += 1;
            Ok(Some((answer(3), Some("\"e\"".into()))))
        });
        assert_eq!((calls, n), (1, 4));
        assert_eq!(s.download_snapshots("p", 0).unwrap().len(), 2);
        assert_eq!(s.download_snapshots("q", 0).unwrap().len(), 2);
        // The ETag is sent next time; a 304 writes nothing and keeps it.
        let mut sent = None;
        let n = pass(&s, &t, &mut st, 5 + 3_600_000, 3600, |_, e| {
            sent = e.map(String::from);
            Ok(None)
        });
        assert_eq!((n, sent.as_deref()), (0, Some("\"e\"")));
        assert_eq!(st.etags.get("o/r").map(String::as_str), Some("\"e\""));
    }

    #[test]
    fn a_failed_read_is_said_once_and_retried() {
        let (_d, s) = store();
        let t = vec![target(&["p"])];
        let mut st = State::default();
        for _ in 0..2 {
            pass(&s, &t, &mut st, 1, 3600, |_, _| Err("boom".into()));
        }
        assert_eq!(st.said.len(), 1);
        assert_eq!(s.downloads_polled("o/r").unwrap(), None);
    }

    #[test]
    fn requests_are_counted_under_the_loop_name() {
        assert_eq!(
            crate::bg::github_caller("release-downloads"),
            "release-downloads"
        );
    }
}
