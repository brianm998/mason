// SPDX-License-Identifier: GPL-3.0-or-later

//! Noticing that the owner published a draft, and the owner's cleanup of superseded drafts
//! (task 1696, decision 1822).
//!
//! MASON never publishes. The owner makes a build public on GitHub; a periodic pass asks the
//! provider about every `draft` or `superseded` build of a configured train and records what
//! it finds (`ReleaseVisibilityChanged`). The rules are `mason_releases::visibility`; this
//! file asks and records.
//!
//! [`cleanup`] is the only place that deletes a draft for the owner. It lists first, deletes
//! only with `confirm`, re-asks the forge before each delete and refuses a published release.
//! Nothing schedules it: the callers are the CLI, the HTTP route and the protocol command.

use super::runner::Ledger;
use super::version::{config_of, Error};
use super::Missing;
use crate::Daemon;
use mason_adapter_api::github_budget::{self, Priority};
use mason_adapter_api::release_provider::{DeleteBy, ReleaseProvider, Visibility};
use mason_adapter_api::service::ErrorKind;
use mason_core::*;
use mason_releases::visibility::{changes, cleanup_candidates, watched, Row, Seen, V};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Seconds between two passes.
pub const DEFAULT_POLL_S: u64 = 300;

/// The interval; `MASON_RELEASE_VISIBILITY_POLL_S` overrides it (tests, exit scripts).
pub fn poll_s() -> u64 {
    std::env::var("MASON_RELEASE_VISIBILITY_POLL_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_POLL_S)
}

fn to_core(v: V) -> ReleaseVisibility {
    match v {
        V::Draft => ReleaseVisibility::Draft,
        V::Public => ReleaseVisibility::Public,
        V::Superseded => ReleaseVisibility::Superseded,
        V::Discarded => ReleaseVisibility::Discarded,
        V::Failed => ReleaseVisibility::Failed,
    }
}

fn from_core(v: ReleaseVisibility) -> V {
    match v {
        ReleaseVisibility::Draft => V::Draft,
        ReleaseVisibility::Public => V::Public,
        ReleaseVisibility::Superseded => V::Superseded,
        ReleaseVisibility::Discarded => V::Discarded,
        ReleaseVisibility::Failed => V::Failed,
    }
}

/// A build the watcher may ask about: it ended without failing, so its draft exists.
fn settled(r: &BuildRecord) -> bool {
    matches!(
        r.outcome,
        Some(ReleaseOutcome::Ready | ReleaseOutcome::Unconfirmed)
    )
}

/// One change that was recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub train: String,
    pub build: u64,
    pub to: ReleaseVisibility,
}

/// One pass over `trains` of `project`: ask the provider about each watched build, record the
/// changes. A build the provider cannot answer for is left as it is. Returns what was recorded.
pub fn pass(
    ledger: &dyn Ledger,
    provider: &dyn ReleaseProvider,
    project: ProjectId,
    trains: &[String],
) -> Result<Vec<Applied>, String> {
    // Every watched build's tag is asked about at once: one listing answers for all.
    let w = ledger.world()?;
    let mut tags: Vec<String> = w
        .releases
        .values()
        .filter(|r| r.project == project && trains.contains(&r.train) && settled(r))
        .filter(|r| watched(from_core(r.visibility)))
        .map(|r| r.tag.clone())
        .collect();
    tags.sort_unstable();
    tags.dedup();
    let found = provider.visibilities(&tags);
    let found: std::collections::BTreeMap<String, Visibility> = tags
        .into_iter()
        .zip(found)
        .filter_map(|(t, v)| Some((t, v.ok()?)))
        .collect();
    let mut applied = vec![];
    for train in trains {
        let w = ledger.world()?;
        let mut builds: Vec<&BuildRecord> = w
            .releases
            .values()
            .filter(|r| r.project == project && r.train == *train && settled(r))
            .collect();
        builds.sort_by_key(|r| r.build);
        let rows: Vec<Row> = builds
            .iter()
            .map(|r| Row {
                build: r.build,
                visibility: from_core(r.visibility),
                seen: if watched(from_core(r.visibility)) {
                    found.get(&r.tag).map(|v| match v {
                        Visibility::Draft => Seen::Draft,
                        Visibility::Published => Seen::Published,
                        Visibility::Missing => Seen::Missing,
                    })
                } else {
                    None
                },
            })
            .collect();
        for c in changes(&rows) {
            ledger.emit(EventKind::ReleaseVisibilityChanged {
                project,
                train: train.clone(),
                build: c.build,
                visibility: to_core(c.to),
                observed: c.observed,
            })?;
            applied.push(Applied {
                train: train.clone(),
                build: c.build,
                to: to_core(c.to),
            });
        }
    }
    Ok(applied)
}

/// [`pass`], then the notes of every newer draft of a train that has a build that turned public
/// (task 1697): written again from the new baseline, or flagged when the owner edited them.
/// With `background` the notes are made on a thread of their own, so a long session does not
/// hold the pass up.
pub fn pass_with_notes(
    d: &Arc<Daemon>,
    provider: &dyn ReleaseProvider,
    project: ProjectId,
    trains: &[String],
    background: bool,
) -> Result<Vec<Applied>, String> {
    let applied = pass(d, provider, project, trains)?;
    let public: Vec<(String, u64)> = applied
        .iter()
        .filter(|a| a.to == ReleaseVisibility::Public)
        .map(|a| (a.train.clone(), a.build))
        .collect();
    if public.is_empty() {
        return Ok(applied);
    }
    let d2 = d.clone();
    let work = move || {
        for (train, build) in public {
            super::notes::on_public(&d2, project, &train, build);
        }
    };
    if background {
        let _ = std::thread::Builder::new()
            .name("release-notes".into())
            .spawn(work);
    } else {
        work();
    }
    Ok(applied)
}

/// What a cleanup did or would do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    /// `(train, build, tag)` of every superseded draft.
    pub candidates: Vec<(String, u64, String)>,
    pub deleted: Vec<(String, u64, String)>,
    /// `(tag, why)`: not deleted.
    pub refused: Vec<(String, String)>,
}

/// List, or with `confirm` delete, the superseded drafts of `project` (one `train`, or all).
/// A release the forge now reports as published is refused (and noted as public); a draft the
/// forge no longer has is only recorded as discarded.
pub fn cleanup(
    ledger: &dyn Ledger,
    provider: &dyn ReleaseProvider,
    project: ProjectId,
    train: Option<&str>,
    confirm: bool,
) -> Result<Cleanup, String> {
    let w = ledger.world()?;
    let rows: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|r| r.project == project && train.is_none_or(|t| t == r.train))
        .collect();
    let mut out = Cleanup::default();
    let mut trains: Vec<&str> = rows.iter().map(|r| r.train.as_str()).collect();
    trains.sort_unstable();
    trains.dedup();
    for t in trains {
        let of: Vec<(u64, V)> = rows
            .iter()
            .filter(|r| r.train == t)
            .map(|r| (r.build, from_core(r.visibility)))
            .collect();
        for b in cleanup_candidates(&of) {
            let r = rows.iter().find(|r| r.train == t && r.build == b).unwrap();
            out.candidates.push((t.to_string(), b, r.tag.clone()));
        }
    }
    if !confirm {
        return Ok(out);
    }
    for (t, b, tag) in out.candidates.clone() {
        let note = |to: ReleaseVisibility, why: &str| {
            ledger.emit(EventKind::ReleaseVisibilityChanged {
                project,
                train: t.clone(),
                build: b,
                visibility: to,
                observed: why.into(),
            })
        };
        match provider.visibility(&tag) {
            Ok(Visibility::Published) => {
                note(
                    ReleaseVisibility::Public,
                    "the release was published on the forge",
                )?;
                out.refused.push((
                    tag,
                    "it is published: a published release is never deleted".into(),
                ));
            }
            Ok(Visibility::Missing) => {
                note(
                    ReleaseVisibility::Discarded,
                    "the draft is gone from the forge",
                )?;
                out.deleted.push((t, b, tag));
            }
            Ok(Visibility::Draft) => match provider.delete_draft(&tag, DeleteBy::Owner) {
                Ok(()) => {
                    note(
                        ReleaseVisibility::Discarded,
                        "deleted by the owner's cleanup of superseded drafts",
                    )?;
                    out.deleted.push((t, b, tag));
                }
                Err(e) if e.kind == ErrorKind::NotFound => {
                    note(
                        ReleaseVisibility::Discarded,
                        "the draft is gone from the forge",
                    )?;
                    out.deleted.push((t, b, tag));
                }
                Err(e) => out.refused.push((tag, e.to_string())),
            },
            Err(e) => out
                .refused
                .push((tag, format!("the forge could not be asked: {e}"))),
        }
    }
    Ok(out)
}

/// The JSON of a cleanup.
pub fn cleanup_json(c: &Cleanup, confirmed: bool) -> Value {
    let row = |(t, b, tag): &(String, u64, String)| json!({"train": t, "build": b, "tag": tag});
    json!({
        "confirmed": confirmed,
        "would_delete": if confirmed { vec![] } else { c.candidates.iter().map(row).collect() },
        "deleted": c.deleted.iter().map(row).collect::<Vec<_>>(),
        "refused": c.refused.iter().map(|(t, w)| json!({"tag": t, "why": w})).collect::<Vec<_>>(),
    })
}

/// The provider and the project of a name, for the owner's commands.
fn provider_of(
    d: &Arc<Daemon>,
    project: &str,
) -> Result<(ProjectId, Arc<dyn ReleaseProvider>), Error> {
    let w = d.world().map_err(|e| Error::Cannot(e.to_string()))?;
    let pid = w
        .projects
        .values()
        .find(|p| p.name == project)
        .map(|p| p.id)
        .ok_or_else(|| Missing::Project(project.to_string()))?;
    let cfg = d
        .project(pid)
        .ok_or_else(|| Missing::Project(project.to_string()))?;
    let p = crate::services::release(cfg, &d.cfg.data_dir)
        .map_err(Error::Cannot)?
        .ok_or_else(|| Error::Cannot(format!("{project} has no [release] provider")))?;
    Ok((pid, p))
}

/// `mason release cleanup`, `POST /releases/cleanup` and the protocol command all land here.
/// Without `confirm` it only lists.
pub fn cleanup_json_for(
    d: &Arc<Daemon>,
    project: &str,
    train: Option<&str>,
    confirm: bool,
) -> Result<Value, Error> {
    let (pid, p) = provider_of(d, project)?;
    let c = cleanup(d, p.as_ref(), pid, train, confirm).map_err(Error::Cannot)?;
    Ok(cleanup_json(&c, confirm))
}

/// Start the loop (`release-visibility`). Each pass reads every configured train of every
/// project that has a release provider and a release.toml.
pub fn spawn(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "release-visibility", move |weak| {
        crate::bg::sleep(Duration::from_secs(poll_s()));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if github_budget::wait_s().is_some() {
            return true;
        }
        let projects: Vec<(ProjectId, crate::config::ProjectCfg)> = d
            .projects()
            .into_iter()
            .map(|(k, v)| (k, v.clone()))
            .collect();
        for (pid, cfg) in projects {
            if cfg.services.release.is_none() {
                continue;
            }
            let Ok(conf) = config_of(&cfg) else { continue };
            let trains: Vec<String> = conf.trains.iter().map(|t| t.name.clone()).collect();
            let Ok(Some(p)) = crate::services::release(&cfg, &d.cfg.data_dir) else {
                continue;
            };
            github_budget::paced(poll_s(), Priority::Background);
            if let Err(e) = pass_with_notes(&d, p.as_ref(), pid, &trains, true) {
                tracing::warn!(project = %cfg.id, "release visibility: {e}");
            }
        }
        true
    });
}
