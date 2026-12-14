// SPDX-License-Identifier: GPL-3.0-or-later

//! The cap on a train's drafts (task 2524, decision 2372): after a build ends `ready`, the
//! oldest MASON-made drafts over `[train.drafts] keep` are deleted, draft first and then the
//! tag. Which builds go is `mason_releases::drafts::over_cap`; this gathers the records, asks
//! the forge again before each deletion and records `discarded`.
//!
//! A failure here never fails the build that triggered it: it is returned as a list of
//! messages for the log, and the next ready build tries again (a draft whose tag was not
//! deleted stays out of `discarded`, so it is chosen again).

use super::runner::{Host, Ledger};
use mason_adapter_api::release_provider::{DeleteBy, ReleaseProvider, Visibility};
use mason_adapter_api::service::ErrorKind;
use mason_core::*;
use mason_releases::drafts::{over_cap, End, Row};
use mason_releases::visibility::V;

fn v_of(v: ReleaseVisibility) -> V {
    match v {
        ReleaseVisibility::Draft => V::Draft,
        ReleaseVisibility::Public => V::Public,
        ReleaseVisibility::Superseded => V::Superseded,
        ReleaseVisibility::Discarded => V::Discarded,
        ReleaseVisibility::Failed => V::Failed,
    }
}

fn end_of(o: Option<ReleaseOutcome>) -> End {
    match o {
        Some(ReleaseOutcome::Ready) => End::Ready,
        Some(ReleaseOutcome::FailedAfterUpload) => End::FailedAfterUpload,
        Some(ReleaseOutcome::FailedBeforeUpload | ReleaseOutcome::Cancelled) => End::NoDraft,
        Some(ReleaseOutcome::Unconfirmed) | None => End::Open,
    }
}

/// Delete the drafts of `train` over `keep`. Returns the builds deleted and what went wrong.
pub fn enforce(
    ledger: &dyn Ledger,
    provider: &dyn ReleaseProvider,
    host: &dyn Host,
    project: ProjectId,
    train: &str,
    keep: u32,
) -> (Vec<u64>, Vec<String>) {
    let mut done = vec![];
    let mut errors = vec![];
    let w = match ledger.world() {
        Ok(w) => w,
        Err(e) => {
            return (
                done,
                vec![format!("the draft cap could not read the store: {e}")],
            )
        }
    };
    let recs: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|r| r.project == project && r.train == train)
        .collect();
    let rows: Vec<Row> = recs
        .iter()
        .map(|r| Row {
            build: r.build,
            visibility: v_of(r.visibility),
            end: end_of(r.outcome),
        })
        .collect();
    let note = |build: u64, to: ReleaseVisibility, why: String| {
        ledger.emit(EventKind::ReleaseVisibilityChanged {
            project,
            train: train.to_string(),
            build,
            visibility: to,
            observed: why,
        })
    };
    let why = format!("over the draft cap of {keep}");
    for build in over_cap(&rows, keep) {
        let Some(r) = recs.iter().find(|r| r.build == build) else {
            continue;
        };
        let tag = &r.tag;
        let gone = match provider.visibility(tag) {
            Ok(Visibility::Published) => {
                if let Err(e) = note(
                    build,
                    ReleaseVisibility::Public,
                    "the release was published on the forge".into(),
                ) {
                    errors.push(e);
                }
                continue;
            }
            Ok(Visibility::Missing) => Ok(()),
            Ok(Visibility::Draft) => match provider.delete_draft(tag, DeleteBy::Owner) {
                Err(e) if e.kind != ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
            Err(e) => Err(format!("the forge could not be asked: {e}")),
        };
        if let Err(e) = gone {
            errors.push(format!("the draft of {tag} was not deleted: {e}"));
            continue;
        }
        if let Err(e) = host.delete_tag(tag) {
            errors.push(format!("the tag {tag} was not deleted: {e}"));
            continue;
        }
        match note(build, ReleaseVisibility::Discarded, why.clone()) {
            Ok(()) => done.push(build),
            Err(e) => errors.push(e),
        }
    }
    (done, errors)
}
