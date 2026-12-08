// SPDX-License-Identifier: GPL-3.0-or-later

//! Intake candidates (R1): an open issue MASON did not take is listed with why, unless a
//! rule filters it; one alert per outsider candidate, ever, also across a restart.

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::tracker::{sync_items, sync_with_rule};
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;

fn tracker_section(extra: &str) -> String {
    format!("[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"queued\"\n{extra}")
}

fn item(n: u64, author: &str, labels: &[&str]) -> Item {
    Item {
        id: format!("I_{n}"),
        number: n,
        title: format!("Issue {n}"),
        body: "text".into(),
        priority: "normal".into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        author: author.into(),
        open: true,
        created_ms: 1_000 + n,
        ..Default::default()
    }
}

fn start(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &tracker_section(extra));
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn numbers(d: &Arc<Daemon>, pid: ProjectId) -> Vec<u64> {
    d.intake_candidates(pid).iter().map(|c| c.number).collect()
}

fn intake_alerts(d: &Arc<Daemon>) -> Vec<String> {
    mason_daemon::attention::alerts_now(d)
        .into_iter()
        .filter(|(k, _, _)| k.ends_with(":intake-new"))
        .map(|(_, _, t)| t)
        .collect()
}

#[test]
fn an_old_unlabelled_outsider_issue_is_a_candidate_with_its_facts() {
    let (_s, d, pid) = start("");
    let owner = d.cfg.owner_names[0].clone();
    let mut old = item(512, "stranger", &["question"]);
    old.url = "https://example.test/o/r/issues/512".into();
    let items = vec![item(1, &owner, &[]), old, item(2, "stranger", &["mason"])];
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(
        (sum.imported, sum.candidates, sum.filtered),
        (2, 1, 0),
        "{sum:?}"
    );
    let c = &d.intake_candidates(pid)[0];
    assert_eq!(c.number, 512);
    assert_eq!(c.author, "stranger");
    assert_eq!(c.labels, vec!["question".to_string()]);
    assert_eq!(c.created_ms, 1_512);
    assert_eq!(c.url, "https://example.test/o/r/issues/512");
    assert_eq!(c.reason, "filed by an outsider and not labelled `mason`");
    assert!(c.outsider);
}

#[test]
fn ignore_labels_filter_and_count_but_never_list() {
    let (_s, d, pid) = start("ignore_labels = [\"pipe:*\"]\n");
    let items = vec![
        item(7, "stranger", &["pipe:failed"]),
        item(8, "stranger", &[]),
    ];
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!((sum.candidates, sum.filtered), (1, 1), "{sum:?}");
    assert_eq!(numbers(&d, pid), vec![8]);
}

#[test]
fn bots_are_filtered_and_an_owner_issue_under_require_label_is_a_candidate() {
    let (_s, d, pid) = start("");
    let owner = d.cfg.owner_names[0].clone();
    let items = vec![
        item(3, "dependabot[bot]", &[]),
        item(4, &owner, &[]),
        item(5, &owner, &["mason"]),
    ];
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert_eq!(
        (sum.imported, sum.candidates, sum.filtered),
        (1, 1, 1),
        "{sum:?}"
    );
    let c = &d.intake_candidates(pid)[0];
    assert_eq!((c.number, c.outsider), (4, false));
    assert!(
        intake_alerts(&d).is_empty(),
        "the owner's issue is not announced"
    );
}

#[test]
fn closing_removes_and_labelling_imports() {
    let (_s, d, pid) = start("");
    sync_items(&d, pid, "mason", &[item(9, "stranger", &[])]);
    assert_eq!(numbers(&d, pid), vec![9]);
    let sum = sync_items(&d, pid, "mason", &[item(9, "stranger", &["mason"])]);
    assert_eq!(sum.imported, 1);
    assert!(numbers(&d, pid).is_empty());
    sync_items(&d, pid, "mason", &[item(10, "stranger", &[])]);
    assert_eq!(numbers(&d, pid), vec![10]);
    let closed = Item {
        open: false,
        ..item(10, "stranger", &[])
    };
    let sum = sync_items(&d, pid, "mason", &[closed]);
    assert!(numbers(&d, pid).is_empty());
    assert_eq!(sum.gone, 1);
    assert!(intake_alerts(&d).is_empty(), "nothing left to announce");
}

#[test]
fn one_alert_per_new_outsider_candidate_and_a_restart_does_not_repeat_it() {
    let (s, d, pid) = start("");
    sync_items(&d, pid, "mason", &[item(6, "stranger", &[])]);
    let a = intake_alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(a[0].contains("#6"), "{a:?}");
    // Looking again does not announce it again, and several new ones are one summary.
    sync_items(
        &d,
        pid,
        "mason",
        &[
            item(6, "stranger", &[]),
            item(7, "other", &[]),
            item(10, "other", &[]),
        ],
    );
    let a = intake_alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(
        a[0].contains("2 new issues") && a[0].contains("#7") && a[0].contains("#10"),
        "{a:?}"
    );
    assert!(!a[0].contains("#6"), "{a:?}");
    assert_eq!(d.store.intake_alerted("scratch").unwrap().len(), 3);

    // A restart against the same store: the candidates come back, quietly.
    drop(d);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    sync_items(
        &d,
        pid,
        "mason",
        &[
            item(6, "stranger", &[]),
            item(7, "other", &[]),
            item(10, "other", &[]),
        ],
    );
    assert_eq!(numbers(&d, pid), vec![6, 7, 10]);
    assert!(intake_alerts(&d).is_empty(), "{:?}", intake_alerts(&d));
    // A genuinely new one still alerts.
    sync_items(&d, pid, "mason", &[item(11, "other", &[])]);
    assert_eq!(intake_alerts(&d).len(), 1);
}
