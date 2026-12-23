// SPDX-License-Identifier: GPL-3.0-or-later

//! Intake candidates (R1): an open issue MASON did not take is listed with why, unless a
//! rule filters it; one alert per outsider candidate, ever, also across a restart. And the
//! owner's actions on them (R2): take, dismiss, undismiss.

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::config::{ImportAs, TrackerCfg};
use mason_daemon::tracker::{sync_items, sync_with_rule};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn tracker_section(extra: &str) -> String {
    format!("[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"queued\"\nowner_logins = [\"octo-owner\"]\n{extra}")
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
    let owner = "octo-owner".to_string();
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
    let owner = "octo-owner".to_string();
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

// ---- R2: take, dismiss, undismiss ----------------------------------------------------

/// A tracker that lists what the test sets and records what MASON asks of it.
#[derive(Default)]
struct Fake {
    items: Mutex<Vec<Item>>,
    labels: Mutex<Vec<(u64, String)>>,
    comments: Mutex<Vec<(u64, String)>>,
    fail_label: Mutex<bool>,
}

impl TrackerAdapter for Fake {
    fn name(&self) -> &'static str {
        "fake-tracker"
    }
    fn capabilities(&self) -> TrackerCaps {
        TrackerCaps {
            labels: true,
            comments: true,
            ..Default::default()
        }
    }
    fn list(&self, _etag: Option<&str>) -> Result<Listing, ApiError> {
        Ok(Listing::Items {
            items: self.items.lock().unwrap().clone(),
            etag: None,
        })
    }
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.comments
            .lock()
            .unwrap()
            .push((item.number, note.into()));
        Ok(())
    }
    fn close(&self, _item: &Item, _note: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn set_priority(&self, number: u64, priority: &str) -> Result<(), ApiError> {
        for it in self.items.lock().unwrap().iter_mut() {
            if it.number == number {
                it.priority = priority.into();
            }
        }
        Ok(())
    }
    fn add_label(&self, number: u64, label: &str) -> Result<(), ApiError> {
        if *self.fail_label.lock().unwrap() {
            return Err(ApiError::new(ErrorKind::Auth, "the token cannot label"));
        }
        self.labels.lock().unwrap().push((number, label.into()));
        // The tracker now shows the label.
        for it in self.items.lock().unwrap().iter_mut() {
            if it.number == number {
                it.labels.push(label.into());
            }
        }
        Ok(())
    }
}

fn cfg() -> TrackerCfg {
    TrackerCfg {
        plugin: None,
        api: "x".into(),
        repo: "o/r".into(),
        token: "env:X".into(),
        label: "mason".into(),
        interval_s: 3600,
        webhook_secret: None,
        import_as: ImportAs::Proposed,
        require_label: false,
        ignore_labels: vec![],
        ignore_authors: vec![],
        refine: mason_daemon::config::RefineMode::Off,
        ..Default::default()
    }
}

/// A project that imports as proposed, with issues 102 and 103 from an outsider.
fn start_r2() -> (Scratch, Arc<Daemon>, ProjectId, Fake) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &tracker_section("").replace("import_as = \"queued\"", "import_as = \"proposed\""),
    );
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let f = Fake::default();
    *f.items.lock().unwrap() = vec![item(102, "stranger", &[]), item(103, "stranger", &[])];
    mason_daemon::tracker::poll_once(&d, pid, &f, &cfg()).unwrap();
    assert_eq!(numbers(&d, pid), vec![102, 103]);
    (s, d, pid, f)
}

fn state_of(d: &Arc<Daemon>, title: &str) -> Option<State> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == title)
        .map(|t| t.state)
}

fn owner(d: &Arc<Daemon>) -> String {
    d.cfg.owner_names[0].clone()
}

#[test]
fn take_labels_the_issue_and_the_task_appears_proposed() {
    let (_s, d, pid, f) = start_r2();
    let t = mason_daemon::intake::take(&d, pid, &f, &cfg(), 102, None, None, &owner(&d)).unwrap();
    assert!(t.labelled, "{t:?}");
    assert_eq!(*f.labels.lock().unwrap(), vec![(102, "mason".to_string())]);
    assert_eq!(state_of(&d, "Issue 102"), Some(State::Proposed));
    assert_eq!(numbers(&d, pid), vec![103]);
    // Taking does not raise trust: the task is still an outsider's.
    let w = d.world().unwrap();
    let task = w.tasks.values().find(|x| x.title == "Issue 102").unwrap();
    assert_eq!(task.trust, TrustSource::Outside);
}

#[test]
fn take_as_queued_queues_it_and_the_choice_is_for_that_issue_only() {
    let (_s, d, pid, f) = start_r2();
    let who = owner(&d);
    mason_daemon::intake::take(
        &d,
        pid,
        &f,
        &cfg(),
        102,
        Some(ImportAs::Queued),
        Some("high"),
        &who,
    )
    .unwrap();
    assert_eq!(state_of(&d, "Issue 102"), Some(State::Queued));
    mason_daemon::intake::take(&d, pid, &f, &cfg(), 103, None, None, &who).unwrap();
    assert_eq!(state_of(&d, "Issue 103"), Some(State::Proposed));
    let w = d.world().unwrap();
    let t = w.tasks.values().find(|x| x.title == "Issue 102").unwrap();
    assert_eq!(t.priority, Priority::High);
    let ev = d.store.intake_decision("scratch", 102).unwrap().unwrap();
    assert_eq!(ev.decision, "take-queued");
}

#[test]
fn when_labelling_fails_the_store_admits_it() {
    let (s, d, pid, f) = start_r2();
    *f.fail_label.lock().unwrap() = true;
    let t = mason_daemon::intake::take(&d, pid, &f, &cfg(), 102, None, None, &owner(&d)).unwrap();
    assert!(!t.labelled, "{t:?}");
    assert!(t.label_error.unwrap().contains("cannot label"));
    assert_eq!(state_of(&d, "Issue 102"), Some(State::Proposed));
    let row = d.store.intake_decision("scratch", 102).unwrap().unwrap();
    assert!(row.reason.contains("owner took it here"), "{row:?}");
    drop(d);
    // The admission outlives a restart: the issue is still not a candidate.
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    mason_daemon::tracker::poll_once(&d, pid, &f, &cfg()).unwrap();
    assert_eq!(numbers(&d, pid), vec![103]);
}

#[test]
fn a_task_or_an_unknown_issue_cannot_be_taken() {
    let (_s, d, pid, f) = start_r2();
    let who = owner(&d);
    let e = mason_daemon::intake::take(&d, pid, &f, &cfg(), 999, None, None, &who).unwrap_err();
    assert!(e.contains("not an intake candidate"), "{e}");
    mason_daemon::intake::take(&d, pid, &f, &cfg(), 102, None, None, &who).unwrap();
    let e = mason_daemon::intake::take(&d, pid, &f, &cfg(), 102, None, None, &who).unwrap_err();
    assert!(e.contains("already a task"), "{e}");
}

#[test]
fn dismiss_hides_counts_and_survives_a_restart_and_undismiss_reverses_it() {
    let (s, d, pid, f) = start_r2();
    let who = owner(&d);
    let sum = mason_daemon::intake::dismiss(&d, pid, &f, &cfg(), 103, "not ours", true, &who)
        .unwrap()
        .unwrap();
    assert_eq!((sum.candidates, sum.dismissed), (1, 1), "{sum:?}");
    assert_eq!(numbers(&d, pid), vec![102]);
    let c = f.comments.lock().unwrap().clone();
    assert_eq!(c.len(), 1);
    assert!(c[0].1.contains("not ours"), "{c:?}");
    drop(d);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let sum = mason_daemon::tracker::poll_once(&d, pid, &f, &cfg()).unwrap();
    assert_eq!((sum.candidates, sum.dismissed), (1, 1), "{sum:?}");
    assert_eq!(numbers(&d, pid), vec![102]);
    let sum = mason_daemon::intake::undismiss(&d, pid, &f, &cfg(), 103, &who)
        .unwrap()
        .unwrap();
    assert_eq!((sum.candidates, sum.dismissed), (2, 0), "{sum:?}");
    assert_eq!(numbers(&d, pid), vec![102, 103]);
    let e = mason_daemon::intake::undismiss(&d, pid, &f, &cfg(), 103, &who).unwrap_err();
    assert!(e.contains("not dismissed"), "{e}");
}

#[test]
fn an_issue_edited_after_its_dismissal_comes_back() {
    let (_s, d, pid, f) = start_r2();
    mason_daemon::intake::dismiss(&d, pid, &f, &cfg(), 103, "", false, &owner(&d))
        .unwrap()
        .unwrap();
    assert_eq!(numbers(&d, pid), vec![102]);
    // Edited well after the dismissal.
    for it in f.items.lock().unwrap().iter_mut() {
        if it.number == 103 {
            it.updated_ms = mason_daemon::daemon::now_ms() + 60_000;
        }
    }
    let sum = mason_daemon::tracker::poll_once(&d, pid, &f, &cfg()).unwrap();
    assert_eq!((sum.candidates, sum.dismissed), (2, 0), "{sum:?}");
    assert_eq!(numbers(&d, pid), vec![102, 103]);
}

fn post(d: &Arc<Daemon>, who: &str, path: &str, body: Value) -> u16 {
    let d = d.clone();
    let (who, path) = (who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            resp.status().as_u16()
        })
}

#[test]
fn a_caller_who_is_not_the_owner_is_refused() {
    let (_s, d, pid, f) = start_r2();
    for act in ["take", "dismiss", "undismiss"] {
        let code = post(
            &d,
            "stranger",
            &format!("/intake/scratch/102/{act}"),
            json!({}),
        );
        assert_eq!(code, 403, "{act}");
    }
    assert_eq!(numbers(&d, pid), vec![102, 103]);
    assert!(f.labels.lock().unwrap().is_empty());
}

#[test]
fn the_intake_page_reads_candidates_imports_with_their_brief_and_blocked_issues() {
    use mason_daemon::views::Ctx;
    let s = Scratch::new("true", json!({"steps": {}}));
    let section = tracker_section("").replace("import_as = \"queued\"", "import_as = \"proposed\"");
    s.write_project("scratch", "true", &section);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let owner = "octo-owner".to_string();
    // #1 is imported (labelled), #2 is an outsider candidate.
    let items = vec![
        item(1, &owner, &["mason"]),
        item(2, "stranger", &["question"]),
    ];
    sync_items(&d, pid, "mason", &items);
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == 1)
        .unwrap();
    // A needs_owner brief on its task, as refine leaves it.
    let dir = d.task_dir(TaskId(row.task));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("brief.json"),
        json!({"verdict": "needs_owner", "basis_ms": u64::MAX, "at_ms": 5, "brief": {
            "why": "which screen?", "questions_for_owner": ["in scope?"],
            "questions_for_reporter": ["which screen"]}})
        .to_string(),
    )
    .unwrap();
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    let header = ctx.header("");
    assert_eq!(
        header
            .candidates
            .iter()
            .map(|c| (c.number, c.outsider))
            .collect::<Vec<_>>(),
        vec![(2, true)]
    );
    let side = ctx.sidebar("");
    let rows: Vec<_> = side
        .sections
        .iter()
        .filter(|s| s.state == "proposed_imports")
        .flat_map(|s| s.rows.iter())
        .collect();
    assert_eq!(rows.len(), 1);
    let r = rows[0]
        .refine
        .as_ref()
        .expect("an imported proposal carries its refine state");
    assert_eq!(r.verdict, "needs_owner");
    assert_eq!(r.summary, "which screen?");
    assert_eq!(r.questions_for_owner, vec!["in scope?".to_string()]);
    assert_eq!(r.questions_for_reporter, vec!["which screen".to_string()]);
    assert!(r.retries_left > 0);
    // Rows that are not imports carry none.
    assert!(side
        .sections
        .iter()
        .filter(|s| s.state != "proposed_imports")
        .flat_map(|s| s.rows.iter())
        .all(|r| r.refine.is_none()));
}
