// SPDX-License-Identifier: GPL-3.0-or-later

//! SR-12: which tracker authors are the owner.

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::tracker::sync_items;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;

fn start(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &format!("[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\n{extra}"),
    );
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn item(number: u64, author: &str, labels: &[&str]) -> Item {
    Item {
        id: format!("I_{number}"),
        number,
        title: format!("Issue {number}"),
        body: "text".into(),
        priority: "normal".into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        author: author.into(),
        open: true,
        ..Default::default()
    }
}

fn trust(d: &Arc<Daemon>, number: u64) -> Option<TrustSource> {
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == number)?;
    Some(d.world().unwrap().tasks[&TaskId(row.task)].trust)
}

#[test]
fn local_user_name_does_not_make_a_tracker_author_the_owner() {
    let (_s, d, pid) = start("");
    let local = d.cfg.owner_names[0].clone();
    let items = [item(1, &local, &[]), item(2, &local, &["mason"])];
    sync_items(&d, pid, "mason", &items);
    assert_eq!(trust(&d, 1), None, "not admitted as the owner's");
    assert_eq!(trust(&d, 2), Some(TrustSource::Outside));
    let c = d.intake_candidates(pid);
    assert_eq!(c.len(), 1, "{c:?}");
    assert!(c[0].outsider);
}

#[test]
fn configured_tracker_login_is_the_owner() {
    let (_s, d, pid) = start("owner_logins = [\"Octo-Owner\"]\n");
    let local = d.cfg.owner_names[0].clone();
    let items = [item(1, "octo-owner", &[]), item(2, &local, &[])];
    sync_items(&d, pid, "mason", &items);
    assert_eq!(trust(&d, 1), Some(TrustSource::Owner));
    assert_eq!(trust(&d, 2), None);
}
