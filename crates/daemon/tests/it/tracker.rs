// SPDX-License-Identifier: GPL-3.0-or-later

//! The tracker as an outside signal: what is imported and what is not, the
//! split of authority, mirroring out, and polling (ETag, a permanent error
//! stops it, refresh on demand), plus the webhook's signature check.

use crate::support;
use mason_adapter_api::service::*;
use mason_adapter_api::webhook::{hex, hmac_sha256};
use mason_core::*;
use mason_daemon::config::TrackerCfg;
use mason_daemon::tracker::{mirror_out, poll_once, sync_items, sync_with_rule};
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::{Arc, Mutex};
use support::*;

#[derive(Default)]
struct Fake {
    script: Mutex<Vec<Result<Listing, ApiError>>>,
    seen_etags: Mutex<Vec<Option<String>>>,
    sent: Mutex<Vec<(u64, String, bool)>>,
    fail_mirror: Mutex<bool>,
}

impl TrackerAdapter for Fake {
    fn name(&self) -> &'static str {
        "fake-tracker"
    }
    fn capabilities(&self) -> TrackerCaps {
        TrackerCaps {
            conditional_polling: true,
            comments: true,
            labels: true,
            webhooks: true,
            dependencies: false,
        }
    }
    fn list(&self, etag: Option<&str>) -> Result<Listing, ApiError> {
        self.seen_etags.lock().unwrap().push(etag.map(String::from));
        let mut s = self.script.lock().unwrap();
        if s.is_empty() {
            Ok(Listing::NotModified)
        } else {
            s.remove(0)
        }
    }
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        if *self.fail_mirror.lock().unwrap() {
            return Err(ApiError::new(ErrorKind::Unavailable, "down"));
        }
        self.sent
            .lock()
            .unwrap()
            .push((item.number, note.into(), false));
        Ok(())
    }
    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        if *self.fail_mirror.lock().unwrap() {
            return Err(ApiError::new(ErrorKind::Unavailable, "down"));
        }
        self.sent
            .lock()
            .unwrap()
            .push((item.number, note.into(), true));
        Ok(())
    }
}

fn item(n: u64, title: &str, author: &str, labels: &[&str]) -> Item {
    Item {
        id: format!("I_{n}"),
        number: n,
        title: title.into(),
        body: format!("body of {title}"),
        priority: "normal".into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        author: author.into(),
        open: true,
        is_pr: false,
        ..Default::default()
    }
}

fn cfg() -> TrackerCfg {
    TrackerCfg {
        plugin: None,
        api: "x".into(),
        repo: "o/r".into(),
        token: "env:X".into(),
        label: "mason".into(),
        interval_s: 30,
        webhook_secret: None,
        import_as: mason_daemon::config::ImportAs::Proposed,
        require_label: false,
        ignore_labels: vec![],
        ignore_authors: vec![],
        refine: mason_daemon::config::RefineMode::Off,
        ..Default::default()
    }
}

/// The owner's login on the fake tracker.
const LOGIN: &str = "octo-owner";

/// The project file's tracker section; `import_as` as the owner's machine config says it.
fn tracker_section(import_as: &str, extra: &str) -> String {
    format!("[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nowner_logins = [\"{LOGIN}\"]\nimport_as = \"{import_as}\"\n{extra}")
}

/// Imports are queued here: most of these tests are about what happens to a queued task.
fn world() -> (Scratch, Arc<Daemon>, ProjectId) {
    world_with(&tracker_section("queued", ""))
}

fn world_with(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    // Imported tasks are not claimed: nothing here is about running them.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn task_for(d: &Arc<Daemon>, n: u64) -> Option<Task> {
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == n)?;
    d.world().unwrap().tasks.get(&TaskId(row.task)).cloned()
}

#[test]
fn outside_issues_are_ignored_until_the_owner_labels_them_and_stay_untrusted() {
    let (_s, d, pid) = world();
    let owner = LOGIN.to_string();
    let mut pr = item(5, "A pull request", &owner, &["mason"]);
    pr.is_pr = true;
    let items = vec![
        item(1, "By the owner", &owner, &[]),
        item(2, "A drive-by", "stranger", &[]),
        item(3, "A stranger's, labeled", "stranger", &["mason"]),
        pr,
        Item {
            open: false,
            ..item(4, "Closed before we met", &owner, &[])
        },
    ];
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!((sum.imported, sum.ignored), (2, 2), "{sum:?}");
    assert_eq!(task_for(&d, 1).unwrap().trust, TrustSource::Owner);
    assert!(
        task_for(&d, 2).is_none(),
        "an unlabeled stranger's issue is not a task"
    );
    assert_eq!(
        task_for(&d, 3).unwrap().trust,
        TrustSource::Outside,
        "labeled, but the words are still untrusted"
    );
    assert!(task_for(&d, 5).is_none(), "a pull request is never a task");
    // The owner labels the drive-by: the next look imports it.
    let sum = sync_items(
        &d,
        pid,
        "mason",
        &[item(2, "A drive-by", "stranger", &["mason"])],
    );
    assert_eq!(sum.imported, 1);
    assert_eq!(task_for(&d, 2).unwrap().trust, TrustSource::Outside);
    // Looking again changes nothing.
    assert_eq!(
        sync_items(&d, pid, "mason", &items[..3]),
        mason_daemon::tracker::Summary {
            ignored: 0,
            // The three imported issues are seen again and have not changed.
            unchanged: 3,
            ..Default::default()
        }
    );
}

#[test]
fn the_tracker_owns_title_body_priority_and_closure() {
    let (_s, d, pid) = world();
    let owner = LOGIN.to_string();
    sync_items(&d, pid, "mason", &[item(1, "Old title", &owner, &[])]);
    let t = task_for(&d, 1).unwrap();
    assert_eq!(
        (t.title.as_str(), t.priority),
        ("Old title", Priority::Normal)
    );
    let mut edited = item(1, "New title", &owner, &[]);
    edited.body = "new body".into();
    edited.priority = "urgent".into();
    let sum = sync_items(&d, pid, "mason", std::slice::from_ref(&edited));
    assert_eq!(sum.updated, 1);
    let t = task_for(&d, 1).unwrap();
    assert_eq!(
        (t.title.as_str(), t.body.as_str(), t.priority),
        ("New title", "new body", Priority::Urgent)
    );
    // Closed there: the task is cancelled; its state is the database's, but closure is the tracker's.
    edited.open = false;
    let sum = sync_items(&d, pid, "mason", &[edited]);
    assert_eq!(sum.closed, 1);
    assert_eq!(task_for(&d, 1).unwrap().state, State::Canceled);
    d.store.verify().unwrap();
}

#[test]
fn state_is_mirrored_out_best_effort_and_never_blocks_work() {
    let (_s, d, pid) = world();
    let owner = LOGIN.to_string();
    sync_items(
        &d,
        pid,
        "mason",
        &[item(1, "Lands", &owner, &[]), item(2, "Fails", &owner, &[])],
    );
    let (t1, t2) = (task_for(&d, 1).unwrap().id, task_for(&d, 2).unwrap().id);
    let fake = Fake::default();
    // Nothing to say yet.
    mirror_out(&d, pid, &fake);
    assert!(fake.sent.lock().unwrap().is_empty());
    d.emit(EventKind::Canceled {
        task: t2,
        delete_branch: false,
    })
    .unwrap();
    // Make t1 land and t2 fail through the real events: put both in a step first.
    let def = d.current_def(pid);
    d.emit(EventKind::Admitted {
        task: t1,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "land".into(),
            state: State::Landing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepSucceeded {
        task: t1,
        next: Some(Next {
            step: String::new(),
            state: State::Landed,
        }),
    })
    .ok();
    // The tracker is down: mirroring fails, and nothing else is affected.
    *fake.fail_mirror.lock().unwrap() = true;
    mirror_out(&d, pid, &fake);
    assert!(fake.sent.lock().unwrap().is_empty());
    assert_eq!(
        d.store
            .tracker_items("scratch")
            .unwrap()
            .iter()
            .find(|r| r.number == 1)
            .unwrap()
            .mirrored,
        "",
        "not remembered, so it is tried again"
    );
    // It comes back: the landing closes the issue, once.
    *fake.fail_mirror.lock().unwrap() = false;
    mirror_out(&d, pid, &fake);
    mirror_out(&d, pid, &fake);
    let sent = fake.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((sent[0].0, sent[0].2), (1, true), "closed with a note");
    assert!(sent[0].1.contains("landed"));
}

#[test]
fn polling_is_conditional_a_permanent_error_stops_it_and_a_refresh_tries_once_more() {
    let (_s, d, pid) = world_with("");
    let fake = Fake::default();
    fake.script.lock().unwrap().push(Ok(Listing::Items {
        items: vec![item(1, "One", LOGIN, &["mason"])],
        etag: Some("\"e1\"".into()),
    }));
    let sum = poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert_eq!(sum.imported, 1);
    // The next look carries the ETag and the answer is "unchanged".
    let sum = poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert_eq!(sum, Default::default());
    assert_eq!(
        fake.seen_etags.lock().unwrap().clone(),
        vec![None, Some("\"e1\"".to_string())]
    );
    // The repository is gone: a permanent error. The poll stops and the owner is told at once.
    fake.script
        .lock()
        .unwrap()
        .push(Err(ApiError::new(ErrorKind::NotFound, "HTTP 404")));
    let e = poll_once(&d, pid, &fake, &cfg()).unwrap_err();
    assert!(e.contains("stopped"), "{e}");
    assert!(d.tracker_stopped(pid).is_some());
    assert!(
        mason_daemon::attention::alerts_now(&d)
            .iter()
            .any(|(_, k, t)| k == "tracker" && t.contains("stopped")),
        "attention is raised at once"
    );
    // A refresh asks once more; found again, the poll runs and the alert clears.
    d.tracker_refresh(pid);
    assert!(d.tracker_stopped(pid).is_none());
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert!(!mason_daemon::attention::alerts_now(&d)
        .iter()
        .any(|(_, k, _)| k == "tracker"));
}

#[test]
fn an_outage_is_retried_with_backoff_not_stopped() {
    let (_s, d, pid) = world_with("");
    let fake = Fake::default();
    fake.script
        .lock()
        .unwrap()
        .push(Err(ApiError::new(ErrorKind::Unavailable, "HTTP 503")));
    assert!(poll_once(&d, pid, &fake, &cfg()).is_err());
    assert!(
        d.tracker_stopped(pid).is_none(),
        "an outage is not permanent"
    );
    assert!(mason_daemon::attention::alerts_now(&d)
        .iter()
        .any(|(_, k, t)| k == "tracker" && t.contains("trying again")));
}

#[test]
fn a_webhook_is_acted_on_only_when_its_signature_verifies() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let secret_file = s.root.path().join("secret");
    std::fs::write(&secret_file, "s3cret\n").unwrap();
    s.write_project(
        "scratch",
        "true",
        &format!("[tracker]\nkind = \"github\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\nwebhook_secret = \"file:{}\"\ninterval_s = 3600\n", secret_file.display()),
    );
    let d = s.start();
    let body = json!({"action": "labeled", "repository": {"full_name": "o/r"}}).to_string();
    let sig = format!("sha256={}", hex(&hmac_sha256(b"s3cret", body.as_bytes())));
    let post = |sig: &str, body: &str| {
        let d = d.clone();
        let (sig, body) = (sig.to_string(), body.to_string());
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                use tower::ServiceExt;
                let req = axum::http::Request::builder()
                    .method("POST")
                    .uri("/hooks/github")
                    .header("x-hub-signature-256", sig)
                    .body(axum::body::Body::from(body))
                    .unwrap();
                mason_daemon::http::api_router(d)
                    .oneshot(req)
                    .await
                    .unwrap()
                    .status()
                    .as_u16()
            })
    };
    assert_eq!(post(&sig, &body), 200);
    assert_eq!(post("sha256=00", &body), 401, "a bad signature is refused");
    assert_eq!(
        post(&sig, &body.replace("labeled", "closed")),
        401,
        "a changed body is refused"
    );
    let other = json!({"repository": {"full_name": "someone/else"}}).to_string();
    let sig2 = format!("sha256={}", hex(&hmac_sha256(b"s3cret", other.as_bytes())));
    assert_eq!(
        post(&sig2, &other),
        401,
        "a repository the project does not track is refused"
    );
}

// ---- dependencies ----------------------------------------------------------------------

use mason_daemon::tracker::{sync_with_deps, NativeDeps};

fn native(pairs: &[(u64, &[(u64, bool)])]) -> NativeDeps {
    pairs
        .iter()
        .map(|(n, bs)| {
            (
                *n,
                bs.iter()
                    .map(|(b, open)| Blocker {
                        number: *b,
                        open: *open,
                    })
                    .collect(),
            )
        })
        .collect()
}

fn with_body(mut i: Item, body: &str) -> Item {
    i.body = body.into();
    i
}

fn alerts(d: &Arc<Daemon>) -> Vec<String> {
    mason_daemon::attention::alerts_now(d)
        .into_iter()
        .filter(|(_, k, _)| k == "tracker")
        .map(|(_, _, t)| t)
        // The poll thread knows no GitHub here; what it says is not what these tests are about.
        .filter(|t| !t.contains("is not answering") && !t.contains("poll stopped"))
        .collect()
}

#[test]
fn a_chain_is_imported_in_dependency_order_whatever_the_listing_order() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    // Newest first, as GitHub lists: 103 (body line) on 102 (native) on 101.
    let items = vec![
        with_body(item(103, "Third", &o, &[]), "Depends on #102"),
        item(102, "Second", &o, &[]),
        item(101, "First", &o, &[]),
    ];
    let nat = native(&[(103, &[]), (102, &[(101, true)]), (101, &[])]);
    let sum = sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    assert_eq!(sum.imported, 3, "{sum:?}");
    let (t1, t2, t3) = (
        task_for(&d, 101).unwrap(),
        task_for(&d, 102).unwrap(),
        task_for(&d, 103).unwrap(),
    );
    assert!(t1.id < t2.id && t2.id < t3.id, "dependency order");
    assert!(t1.blockers.is_empty());
    assert_eq!(t2.blockers.iter().copied().collect::<Vec<_>>(), vec![t1.id]);
    assert_eq!(t3.blockers.iter().copied().collect::<Vec<_>>(), vec![t2.id]);
    assert!(matches!(t3.activity, Activity::Held(_)));
    assert!(alerts(&d).is_empty());
}

#[test]
fn an_issue_whose_open_blocker_is_not_a_task_waits_and_says_so() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        with_body(item(2, "Dependent", &o, &[]), "Blocked by #1"),
        item(1, "A stranger's, unlabeled", "stranger", &[]),
    ];
    let sum = sync_with_deps(&d, pid, "mason", "o/r", &items, None);
    assert_eq!(sum.imported, 0);
    assert!(task_for(&d, 2).is_none());
    assert!(
        alerts(&d)
            .iter()
            .any(|t| t.contains("issue #2 is not imported") && t.contains("#1")),
        "{:?}",
        alerts(&d)
    );
    // The owner labels it: both come in, in order.
    let items = vec![
        with_body(item(2, "Dependent", &o, &[]), "Blocked by #1"),
        item(1, "A stranger's, labeled", "stranger", &["mason"]),
    ];
    assert_eq!(
        sync_with_deps(&d, pid, "mason", "o/r", &items, None).imported,
        2
    );
    assert!(alerts(&d).is_empty());
    assert!(task_for(&d, 1).unwrap().id < task_for(&d, 2).unwrap().id);
}

#[test]
fn a_closed_blocker_that_was_never_a_task_is_nothing_to_wait_for() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(7, "Dependent", &o, &[]),
        Item {
            open: false,
            ..item(3, "Long closed", &o, &[])
        },
    ];
    // Native names #3 (closed) and #99 (not listed, closed): both ignored.
    let nat = native(&[(7, &[(3, false), (99, false)])]);
    assert_eq!(
        sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat)).imported,
        1
    );
    assert!(task_for(&d, 7).unwrap().blockers.is_empty());
}

#[test]
fn a_cycle_among_issues_is_not_imported_and_the_alert_names_it() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        with_body(item(4, "Four", &o, &[]), "Depends on #5"),
        with_body(item(5, "Five", &o, &[]), "Depends on #4"),
        item(6, "Fine", &o, &[]),
    ];
    let sum = sync_with_deps(&d, pid, "mason", "o/r", &items, None);
    assert_eq!(sum.imported, 1);
    assert!(task_for(&d, 4).is_none() && task_for(&d, 5).is_none());
    assert!(
        alerts(&d).iter().any(|t| t.contains("#4 -> #5 -> #4")),
        "{:?}",
        alerts(&d)
    );
}

#[test]
fn a_change_on_the_tracker_holds_or_releases_a_queued_task_but_never_pulls_back_a_started_one() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(1, "A", &o, &[]),
        item(2, "B", &o, &[]),
        item(3, "C", &o, &[]),
    ];
    let nat = native(&[(1, &[]), (2, &[]), (3, &[])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    assert!(task_for(&d, 2).unwrap().blockers.is_empty());
    // A blocker is added on the tracker: the queued task is held.
    let nat = native(&[(1, &[]), (2, &[(1, true)]), (3, &[(1, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    assert!(matches!(
        task_for(&d, 2).unwrap().activity,
        Activity::Held(_)
    ));
    // The tracker's blocker goes away again: the queued task is released.
    let nat = native(&[(1, &[]), (2, &[]), (3, &[(1, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    assert!(
        task_for(&d, 2).unwrap().blockers.is_empty(),
        "removing a blocker releases a queued task"
    );
    assert_eq!(
        task_for(&d, 2).unwrap().activity,
        Activity::Waiting(WaitReason::Slot)
    );
    // A started task: add a new blocker after it started.
    let t1 = task_for(&d, 1).unwrap().id;
    let t2 = task_for(&d, 2).unwrap().id;
    d.emit(EventKind::Admitted {
        task: t2,
        entry: None,
    })
    .unwrap();
    let nat = native(&[(1, &[]), (2, &[(1, true)]), (3, &[(1, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    let t = task_for(&d, 2).unwrap();
    assert!(
        !t.blockers.contains(&t1),
        "a started task is not pulled back"
    );
    assert!(
        alerts(&d)
            .iter()
            .any(|a| a.contains("task #") && a.contains("not pulled back")),
        "{:?}",
        alerts(&d)
    );
}

#[test]
fn a_canceled_blocker_keeps_the_dependent_held_and_raises_an_alert() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![item(1, "A", &o, &[]), item(2, "B", &o, &[])];
    let nat = native(&[(1, &[]), (2, &[(1, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    // Issue 1 is closed on the tracker without landing: its task is canceled.
    let items = vec![
        Item {
            open: false,
            ..item(1, "A", &o, &[])
        },
        item(2, "B", &o, &[]),
    ];
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    assert_eq!(task_for(&d, 1).unwrap().state, State::Canceled);
    assert!(matches!(
        task_for(&d, 2).unwrap().activity,
        Activity::Held(_)
    ));
    // The alert is made from the world, under its own kind, and names the commands.
    let blocked: Vec<String> = mason_daemon::attention::alerts_now(&d)
        .into_iter()
        .filter(|(_, k, _)| k == "blocked")
        .map(|(_, _, t)| t)
        .collect();
    assert_eq!(blocked.len(), 1, "{blocked:?}");
    assert!(
        blocked[0].contains("canceled") && blocked[0].contains("held"),
        "{blocked:?}"
    );
    assert!(
        blocked[0].contains("mason task unblock") && blocked[0].contains("mason task revive"),
        "{blocked:?}"
    );
}

#[test]
fn owner_issues_are_never_refused_by_a_self_limit() {
    // Ticket 17: max_open guards work MASON starts itself, not the owner's own issues.
    let (_s, d, pid) = world_with(&format!(
        "{}[self]\nmax_open = 1\n",
        tracker_section("queued", "")
    ));
    let owner = LOGIN.to_string();
    let items = vec![
        item(1, "First", &owner, &[]),
        item(2, "Second", &owner, &[]),
        item(3, "Third", &owner, &[]),
        item(4, "Stranger's", "stranger", &[]),
    ];
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(
        (sum.imported, sum.refused, sum.ignored),
        (3, 0, 1),
        "{sum:?}"
    );
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(
        (sum.imported, sum.refused, sum.unchanged),
        (0, 0, 3),
        "{sum:?}"
    );
    assert!(task_for(&d, 2).is_some());
    assert!(task_for(&d, 3).is_some());
    assert!(not_imported(&d).is_empty(), "{:?}", not_imported(&d));
}

#[test]
fn the_last_poll_is_recorded_and_a_stop_keeps_the_counts_and_the_reason() {
    let (_s, d, pid) = world();
    let owner = LOGIN.to_string();
    assert!(d
        .tracker_record(pid)
        .is_none_or(|r| r.summary.imported == 0));
    let fake = Fake::default();
    fake.script.lock().unwrap().push(Ok(Listing::Items {
        items: vec![
            item(1, "One", &owner, &[]),
            item(2, "Drive-by", "stranger", &[]),
        ],
        etag: None,
    }));
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    let r = d.tracker_record(pid).unwrap();
    assert!(r.at_ms > 0 && r.error.is_none());
    assert_eq!((r.summary.imported, r.summary.ignored), (1, 1));
    fake.script
        .lock()
        .unwrap()
        .push(Err(ApiError::new(ErrorKind::NotFound, "HTTP 404")));
    poll_once(&d, pid, &fake, &cfg()).unwrap_err();
    let r = d.tracker_record(pid).unwrap();
    assert!(r.error.unwrap().contains("404"));
    assert_eq!(r.summary.imported, 1, "the last full look's counts stay");
    assert!(d.tracker_stopped(pid).is_some());
}

// ---- Stage 65: imports start proposed, refusals are visible, hand-filed tasks are adopted ----

/// The open issues of a recorded GitHub listing (`tests/fixtures/github_issues.json`), as
/// the GitHub adapter reads them. `OWNER` in the recording is the owner's login.
fn recorded() -> Vec<Item> {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/github_issues.json"),
    )
    .unwrap()
    .replace("OWNER", LOGIN);
    let http = Arc::new(mason_adapter_api::http::Recorded::from_json(&text).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let tok = dir.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let gh = mason_adapters::github::GitHub::new(
        http,
        "https://api.github.com",
        "o/r",
        mason_adapters::github::TokenRef::File(tok),
    );
    match gh.list(None).unwrap() {
        Listing::Items { items, .. } => items,
        Listing::NotModified => panic!("a first listing is never 304"),
    }
}

fn not_imported(d: &Arc<Daemon>) -> Vec<String> {
    alerts(d)
        .into_iter()
        .filter(|t| t.contains("not imported ("))
        .collect()
}

fn state_of(d: &Arc<Daemon>, task: TaskId) -> State {
    d.world().unwrap().tasks.get(&task).unwrap().state
}

#[test]
fn a_new_issue_becomes_a_proposed_task_that_waits_for_approval() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let items = recorded();
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(sum.imported, 6, "{sum:?}");
    let t = task_for(&d, 21).unwrap();
    assert_eq!(t.state, State::Proposed, "nothing starts without approval");
    assert_eq!(t.title, "Add paging");
    assert_eq!(t.body, "Body of issue 21");
    assert_eq!(task_for(&d, 26).unwrap().trust, TrustSource::Outside);
    // The monitors' row carries the issue; the sidebar lists it apart.
    let w = d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(&d, &w);
    let row = ctx.row(&t);
    assert_eq!(row.issue, 21);
    let sb = ctx.sidebar("");
    let ids = |s: &str| -> Vec<u64> {
        sb.sections
            .iter()
            .find(|x| x.state == s)
            .unwrap()
            .rows
            .iter()
            .map(|r| r.id)
            .collect()
    };
    assert!(ids("proposed_imports").contains(&t.id.0));
    assert!(!ids("proposed").contains(&t.id.0));
    // Approve starts it.
    d.emit(EventKind::Approved { task: t.id }).unwrap();
    assert_ne!(state_of(&d, t.id), State::Proposed);
    // A second pass imports nothing more.
    assert_eq!(sync_items(&d, pid, "mason", &items).imported, 0);
}

#[test]
fn import_as_queued_still_queues() {
    let (_s, d, pid) = world();
    sync_items(&d, pid, "mason", &recorded());
    assert_eq!(task_for(&d, 22).unwrap().state, State::Queued);
}

#[test]
fn proposed_imports_are_never_refused_by_a_limit_and_leave_no_alert() {
    let (_s, d, pid) = world_with(&format!(
        "{}[self]\nmax_open = 1\nper_week = 1\nmax_steps = 1\n",
        tracker_section("proposed", "")
    ));
    // The owner's own queued task fills max_open.
    file_task_as(&d, "mine", "x", false, TrustSource::Owner, false);
    let sum = sync_items(&d, pid, "mason", &recorded());
    assert_eq!((sum.imported, sum.refused), (6, 0), "{sum:?}");
    assert!(not_imported(&d).is_empty());
    assert!(d.tracker_pending(pid).is_empty());
}

#[test]
fn an_owner_issue_is_imported_past_a_self_cap_that_refuses_an_outside_one() {
    let (_s, d, pid) = world_with(&format!(
        "{}[self]\nmax_open = 50\nper_week = 1\n",
        tracker_section("queued", "")
    ));
    let items = [
        item(32, "outside", "stranger", &["mason"]),
        item(33, "second outside", "stranger", &["mason"]),
        item(31, "owner issue", LOGIN, &[]),
    ];
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!((sum.imported, sum.refused), (2, 1), "{sum:?}");
    assert_eq!(task_for(&d, 31).unwrap().trust, TrustSource::Owner);
    assert!(task_for(&d, 33).is_none());
}

#[test]
fn a_limit_refusal_raises_an_alert_naming_the_issues_and_clears_when_they_import() {
    let (_s, d, pid) = world_with(&format!(
        "{}[self]\nmax_open = 3\n",
        tracker_section("queued", "")
    ));
    let mut items = recorded();
    // Issues by an owner name are never refused for a count; outside issues the owner
    // labeled are, so make these outside ones.
    for it in items.iter_mut() {
        it.author = "stranger".into();
        if !it.labels.iter().any(|l| l == "mason") {
            it.labels.push("mason".into());
        }
    }
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!((sum.imported, sum.refused), (3, 3), "{sum:?}");
    let a = not_imported(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(
        a[0].contains("3 issues not imported (#24, #25, #26)")
            && a[0].contains("3 self-tasks are open and the limit is 3"),
        "{}",
        a[0]
    );
    let pending = d.tracker_pending(pid);
    assert_eq!(
        pending.iter().map(|w| w.number).collect::<Vec<_>>(),
        vec![24, 25, 26]
    );
    assert!(pending[0].reason.contains("the limit is 3"));
    // Close the three that were imported: their tasks stop, room opens, the rest import.
    for it in items.iter_mut().filter(|i| i.number <= 23) {
        it.open = false;
    }
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(
        (sum.closed, sum.imported, sum.refused),
        (3, 3, 0),
        "{sum:?}"
    );
    assert!(not_imported(&d).is_empty(), "{:?}", alerts(&d));
    assert!(d.tracker_pending(pid).is_empty());
}

#[test]
fn an_open_task_titled_with_the_issue_is_adopted_not_duplicated() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let mine = file_task_as(
        &d,
        "Add paging (GitHub #21)",
        "hand filed",
        false,
        TrustSource::Owner,
        true,
    );
    // A landed or canceled one is not adopted.
    let dead = file_task_as(
        &d,
        "Fix the cache (GitHub #22)",
        "x",
        false,
        TrustSource::Owner,
        true,
    );
    d.emit(EventKind::Canceled {
        task: dead,
        delete_branch: false,
    })
    .unwrap();
    let before = d.world().unwrap().tasks.len();
    let sum = sync_items(&d, pid, "mason", &recorded());
    assert_eq!(sum.adopted, 1, "{sum:?}");
    assert_eq!(
        task_for(&d, 21).unwrap().id,
        mine,
        "linked to the hand-filed task"
    );
    assert_eq!(task_for(&d, 21).unwrap().title, "Add paging (GitHub #21)");
    assert_ne!(
        task_for(&d, 22).unwrap().id,
        dead,
        "a canceled one is imported afresh"
    );
    assert_eq!(
        d.world().unwrap().tasks.len(),
        before + 5,
        "six issues, one adopted"
    );
    // And it stays one task on the next pass.
    assert_eq!(sync_items(&d, pid, "mason", &recorded()).imported, 0);
}

#[test]
fn an_issue_linked_to_a_canceled_task_raises_the_relink_alert_and_relink_clears_it() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let items = recorded();
    sync_items(&d, pid, "mason", &items);
    let t21 = task_for(&d, 21).unwrap().id;
    d.emit(EventKind::Canceled {
        task: t21,
        delete_branch: false,
    })
    .unwrap();
    sync_items(&d, pid, "mason", &items);
    let a = not_imported(&d);
    assert!(
        a.len() == 1
            && a[0].contains("#21")
            && a[0].contains("canceled")
            && a[0].contains("mason task relink <task> --issue 21"),
        "{a:?}"
    );
    assert_eq!(d.tracker_pending(pid)[0].number, 21);
    // Refusals.
    let live = file_task_as(&d, "Add paging again", "x", false, TrustSource::Owner, true);
    let e = mason_daemon::tracker::relink(&d, pid, 21, t21).unwrap_err();
    assert!(e.contains("canceled"), "{e}");
    let other = task_for(&d, 22).unwrap().id;
    let e = mason_daemon::tracker::relink(&d, pid, 21, other).unwrap_err();
    assert!(e.contains("already linked to issue #22"), "{e}");
    let e = mason_daemon::tracker::relink(&d, pid, 22, live).unwrap_err();
    assert!(e.contains("is linked to task"), "{e}");
    let e = mason_daemon::tracker::relink(&d, pid, 99, live).unwrap_err();
    assert!(e.contains("not a tracker item"), "{e}");
    // Done.
    mason_daemon::tracker::relink(&d, pid, 21, live).unwrap();
    assert_eq!(task_for(&d, 21).unwrap().id, live);
    assert!(not_imported(&d).is_empty(), "{:?}", alerts(&d));
    sync_items(&d, pid, "mason", &items);
    assert!(not_imported(&d).is_empty());
    // A closed issue has nothing to relink.
    let mut closed = items.clone();
    closed.iter_mut().for_each(|i| i.open = i.number != 22);
    sync_items(&d, pid, "mason", &closed);
    let again = file_task_as(&d, "x", "x", false, TrustSource::Owner, true);
    let e = mason_daemon::tracker::relink(&d, pid, 22, again).unwrap_err();
    assert!(e.contains("closed"), "{e}");
}

#[test]
fn relink_over_http_is_for_the_owner_only() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let items = recorded();
    sync_items(&d, pid, "mason", &items);
    let t21 = task_for(&d, 21).unwrap().id;
    d.emit(EventKind::Canceled {
        task: t21,
        delete_branch: false,
    })
    .unwrap();
    let live = file_task_as(&d, "Add paging again", "x", false, TrustSource::Owner, true);
    let owner = d.cfg.owner_names[0].clone();
    let post = |who: &str| {
        let d = d.clone();
        let who = who.to_string();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                use tower::ServiceExt;
                let req = axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/tasks/{}/relink", live.0))
                    .header("content-type", "application/json")
                    .header("x-mason-as", who)
                    .body(axum::body::Body::from(json!({"issue": 21}).to_string()))
                    .unwrap();
                mason_daemon::http::api_router(d)
                    .oneshot(req)
                    .await
                    .unwrap()
                    .status()
                    .as_u16()
            })
    };
    assert_eq!(post("stranger"), 403);
    assert_eq!(post(""), 403);
    assert_eq!(post(&owner), 200);
    assert_eq!(task_for(&d, 21).unwrap().id, live);
}

#[test]
fn closing_an_issue_cancels_its_proposed_task() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let mut items = recorded();
    sync_items(&d, pid, "mason", &items);
    assert_eq!(task_for(&d, 23).unwrap().state, State::Proposed);
    items.iter_mut().find(|i| i.number == 23).unwrap().open = false;
    let sum = sync_items(&d, pid, "mason", &items);
    assert_eq!(sum.closed, 1);
    assert_eq!(task_for(&d, 23).unwrap().state, State::Canceled);
    assert!(
        not_imported(&d).is_empty(),
        "a closed issue is not a relink case"
    );
}

#[test]
fn a_proposed_task_with_unlanded_blockers_shows_proposed_and_held() {
    let (_s, d, pid) = world_with(&tracker_section("proposed", ""));
    let o = LOGIN.to_string();
    let items = vec![
        with_body(item(102, "Second", &o, &[]), "Depends on #101"),
        item(101, "First", &o, &[]),
    ];
    sync_with_deps(&d, pid, "mason", "o/r", &items, None);
    let (t1, t2) = (task_for(&d, 101).unwrap(), task_for(&d, 102).unwrap());
    assert_eq!((t1.state, t2.state), (State::Proposed, State::Proposed));
    let w = d.world().unwrap();
    let row = mason_daemon::views::Ctx::new(&d, &w).row(&t2);
    assert_eq!(row.state, "proposed");
    assert_eq!(
        row.why_waiting,
        format!("Proposed, held behind #{}", t1.id.0)
    );
    let (open, held) = mason_daemon::selfguard::open_counts(w.tasks.values());
    assert_eq!(
        (open, held),
        (0, 0),
        "proposed tasks are neither open nor held"
    );
}

#[test]
fn a_release_is_not_undone_by_the_next_poll_and_lapses_when_github_changes_the_relationship() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(1, "A", &o, &[]),
        item(2, "B", &o, &[]),
        item(3, "C", &o, &[]),
    ];
    let nat = native(&[(1, &[]), (2, &[]), (3, &[(1, true), (2, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    let (t1, t2, t3) = (
        task_for(&d, 1).unwrap().id,
        task_for(&d, 2).unwrap().id,
        task_for(&d, 3).unwrap().id,
    );
    assert_eq!(task_for(&d, 3).unwrap().blockers.len(), 2);
    let msg = mason_daemon::blockers::release(
        &d,
        &d.cfg.owner_names[0],
        t3,
        mason_daemon::blockers::Which::From(vec![t1]),
    )
    .unwrap();
    assert!(msg.contains("still held by #"), "{msg}");
    // Two more polls with the same recorded answer: the release stands.
    for _ in 0..2 {
        sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
        let b = task_for(&d, 3).unwrap().blockers;
        assert_eq!(b.iter().copied().collect::<Vec<_>>(), vec![t2]);
    }
    // GitHub's relationship changes (a new blocker): the release lapses and the old one is back.
    let nat = native(&[(1, &[]), (2, &[]), (3, &[(1, true), (2, true), (4, true)])]);
    let mut items = items;
    items.push(item(4, "D", &o, &[]));
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    let b = task_for(&d, 3).unwrap().blockers;
    assert!(b.contains(&t1) && b.contains(&t2), "{b:?}");
}

#[test]
fn an_owner_addition_survives_edits_on_github() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(1, "A", &o, &[]),
        item(2, "B", &o, &[]),
        item(3, "C", &o, &[]),
    ];
    let nat = native(&[(1, &[]), (2, &[]), (3, &[(2, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    let (t1, t2, t3) = (
        task_for(&d, 1).unwrap().id,
        task_for(&d, 2).unwrap().id,
        task_for(&d, 3).unwrap().id,
    );
    mason_daemon::blockers::block(&d, &d.cfg.owner_names[0], t3, &[t1]).unwrap();
    // GitHub drops its own blocker, then lists the one the owner added too and drops it again.
    for deps in [&[][..], &[(1, true)][..], &[][..]] {
        let nat = native(&[(1, &[]), (2, &[]), (3, deps)]);
        sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
        let b = task_for(&d, 3).unwrap().blockers;
        assert!(b.contains(&t1), "{deps:?}: {b:?}");
        assert!(!b.contains(&t2), "{deps:?}: {b:?}");
    }
}

#[test]
fn blockers_say_where_they_came_from() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(1, "A", &o, &[]),
        item(2, "B", &o, &[]),
        item(3, "C", &o, &[]),
    ];
    let nat = native(&[(1, &[]), (2, &[]), (3, &[(2, true)])]);
    sync_with_deps(&d, pid, "mason", "o/r", &items, Some(&nat));
    let (t1, t3) = (task_for(&d, 1).unwrap().id, task_for(&d, 3).unwrap().id);
    mason_daemon::blockers::block(&d, &d.cfg.owner_names[0], t3, &[t1]).unwrap();
    let w = d.world().unwrap();
    let links = mason_daemon::blockers::links(&d, &w, &w.tasks[&t3]);
    let origin = |n: u64| {
        let id = task_for(&d, n).unwrap().id;
        links.iter().find(|l| l.task == id).unwrap().origin
    };
    assert_eq!((origin(2), origin(1)), ("from GitHub", "set by you"));
}

// ---- Stage 136: `[tracker] require_label` (a tracker shared with another pipeline) ----

fn cancel(d: &Arc<Daemon>, task: TaskId) {
    d.emit(EventKind::Canceled {
        task,
        delete_branch: false,
    })
    .unwrap();
}

#[test]
fn require_label_off_imports_the_owners_unlabelled_issue_and_on_ignores_it() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![item(1, "Owner, unlabelled", &o, &[])];
    let sum = sync_with_rule(&d, pid, "mason", false, "o/r", &items, None);
    assert_eq!((sum.imported, sum.ignored), (1, 0), "{sum:?}");
    assert_eq!(task_for(&d, 1).unwrap().trust, TrustSource::Owner);

    let (_s, d, pid) = world();
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert_eq!((sum.imported, sum.ignored), (0, 1), "{sum:?}");
    assert!(task_for(&d, 1).is_none());
}

#[test]
fn require_label_on_imports_labelled_issues_with_the_trust_of_their_author() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![
        item(1, "Owner, labelled", &o, &["mason"]),
        item(2, "Owner, other pipeline", &o, &["pipeline"]),
        item(3, "Stranger, labelled", "stranger", &["Mason"]),
        item(4, "Stranger, unlabelled", "stranger", &[]),
    ];
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert_eq!((sum.imported, sum.ignored), (2, 2), "{sum:?}");
    assert_eq!(task_for(&d, 1).unwrap().trust, TrustSource::Owner);
    assert_eq!(task_for(&d, 3).unwrap().trust, TrustSource::Outside);
    assert!(task_for(&d, 2).is_none() && task_for(&d, 4).is_none());
}

#[test]
fn require_label_on_names_an_unlabelled_blocker_and_ignores_what_it_blocks_in_silence() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    // A labelled issue blocked by an unlabelled open one waits, and says why.
    let items = vec![
        with_body(
            item(2, "Labelled dependent", &o, &["mason"]),
            "Blocked by #1",
        ),
        item(1, "Unlabelled blocker", &o, &[]),
    ];
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert_eq!(sum.imported, 0);
    assert!(task_for(&d, 1).is_none() && task_for(&d, 2).is_none());
    assert!(
        alerts(&d)
            .iter()
            .any(|t| t.contains("issue #2 is not imported") && t.contains("#1")),
        "{:?}",
        alerts(&d)
    );
    // The reverse: the unlabelled one is blocked by a labelled one. The blocker comes in,
    // the unlabelled issue is not MASON's, and nothing is said about it.
    let (_s, d, pid) = world();
    let items = vec![
        with_body(item(2, "Unlabelled dependent", &o, &[]), "Blocked by #1"),
        item(1, "Labelled blocker", &o, &["mason"]),
    ];
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert_eq!(sum.imported, 1);
    assert!(task_for(&d, 1).is_some() && task_for(&d, 2).is_none());
    assert!(alerts(&d).is_empty(), "{:?}", alerts(&d));
}

#[test]
fn an_unlabelled_issue_of_a_canceled_task_is_listed_as_waiting_only_when_the_label_is_not_required()
{
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let items = vec![item(1, "Unlabelled", &o, &[])];
    sync_with_rule(&d, pid, "mason", false, "o/r", &items, None);
    cancel(&d, task_for(&d, 1).unwrap().id);
    sync_with_rule(&d, pid, "mason", false, "o/r", &items, None);
    let w = d.tracker_pending(pid);
    assert!(
        w.len() == 1 && w[0].number == 1 && w[0].reason.contains("mason task relink"),
        "{w:?}"
    );
    sync_with_rule(&d, pid, "mason", true, "o/r", &items, None);
    assert!(d.tracker_pending(pid).is_empty());
    assert!(not_imported(&d).is_empty(), "{:?}", alerts(&d));
}

#[test]
fn a_label_added_after_the_cancel_files_the_issue_again_but_a_label_it_had_does_not() {
    let (_s, d, pid) = world();
    let o = LOGIN.to_string();
    let plain = vec![item(1, "Was unlabelled", &o, &[])];
    let tagged = vec![item(1, "Was unlabelled", &o, &["mason"])];
    sync_with_rule(&d, pid, "mason", false, "o/r", &plain, None);
    let first = task_for(&d, 1).unwrap().id;
    cancel(&d, first);
    // Still unlabelled: not MASON's under the rule, and not filed again.
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &plain, None);
    assert_eq!(sum.imported, 0);
    assert_eq!(task_for(&d, 1).unwrap().id, first);
    // The label arrives: a new task, and the issue is tied to it.
    let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &tagged, None);
    assert_eq!(sum.imported, 1, "{sum:?}");
    let second = task_for(&d, 1).unwrap().id;
    assert_ne!(second, first);
    assert_eq!(state_of(&d, first), State::Canceled);
    // Labelled at import, then canceled: it does not come back on later looks.
    cancel(&d, second);
    for _ in 0..2 {
        let sum = sync_with_rule(&d, pid, "mason", true, "o/r", &tagged, None);
        assert_eq!(sum.imported, 0, "{sum:?}");
        assert_eq!(task_for(&d, 1).unwrap().id, second);
    }
    let w = d.tracker_pending(pid);
    assert!(
        w.len() == 1 && w[0].reason.contains("mason task relink"),
        "{w:?}"
    );
}

const TRACKER_TOML: &str =
    "[tracker]\nkind = \"github\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T1259_UNSET\"\n";

fn tracker_banners(d: &Arc<Daemon>) -> Vec<mason_protocol::Banner> {
    mason_daemon::attention::sync_alerts(d);
    mason_daemon::views::Ctx::new(d, &d.world().unwrap())
        .header("")
        .banners
        .into_iter()
        .filter(|b| b.kind == "tracker")
        .collect()
}

#[test]
fn a_stopped_tracker_is_one_action_banner_naming_the_project_and_file_until_it_clears() {
    // The daemon's poll thread stops on the unset token before it sends anything, and a
    // stopped poll is not asked again, so nothing changes under the assertions.
    let (s, d, pid) = world_with(TRACKER_TOML);
    wait_for("the poll to stop and its banner to show", 60, || {
        d.tracker_stopped(pid).is_some() && !tracker_banners(&d).is_empty()
    });
    let got = tracker_banners(&d);
    assert_eq!(got.len(), 1, "one banner, not one per place: {got:?}");
    let b = &got[0];
    assert_eq!(b.level, "action");
    assert!(
        b.text.starts_with("scratch: the tracker poll stopped"),
        "{}",
        b.text
    );
    assert!(b.detail.contains("MASON_T1259_UNSET"), "{}", b.detail);
    let file = s.config_dir.join("projects").join("scratch.toml");
    assert!(
        b.detail.contains(&file.display().to_string()),
        "{}",
        b.detail
    );
    assert_eq!(b.target, "mason://landing");
    // Acknowledged, it is still open and still shown.
    let a = d.store.alerts(true).unwrap();
    let a = a.iter().find(|a| a.kind == "tracker").unwrap();
    d.store.ack_alert(&a.key, 1).unwrap();
    assert_eq!(tracker_banners(&d).len(), 1);
    // Cleared: the banner is gone with the alert.
    d.landing().clear(pid, "tracker");
    assert!(tracker_banners(&d).is_empty());
}

/// A tracker that answers every request with an empty list of issues.
fn empty_tracker() -> (String, listener::Listener) {
    use std::io::{Read, Write};
    let (addr, server) = listener::Listener::start(move |connections| {
        for mut s in connections {
            let mut buf = vec![];
            let mut chunk = [0u8; 4096];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut chunk) {
                    Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
            }
            let _ =
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]");
        }
    });
    (format!("http://{addr}"), server)
}

#[test]
fn reloading_a_changed_tracker_polls_a_stopped_poller_again_and_an_unrelated_edit_does_not() {
    // The daemon's own poll thread, on a registration naming an unset `env:` token.
    let (api, _server) = empty_tracker();
    let toml = TRACKER_TOML.replace("repo = ", &format!("api = \"{api}\"\nrepo = "));

    let (s, d, pid) = world_with(&toml);
    wait_for("the poll to stop and its banner to show", 60, || {
        d.tracker_stopped(pid).is_some() && tracker_banners(&d).len() == 1
    });
    let b = tracker_banners(&d).remove(0);
    assert!(b.detail.contains("MASON_T1259_UNSET"), "{}", b.detail);
    // An edit to something else leaves the stopped poll stopped.
    s.write_project("scratch", "echo hi", &toml);
    let changed = d.reload_registration("scratch").unwrap();
    assert!(!changed.iter().any(|k| k == "tracker"), "{changed:?}");
    assert!(d.tracker_stopped(pid).is_some());
    // The file is corrected and reloaded: banner and alert go, with no restart or refresh.
    let token = s.config_dir.join("tracker-token");
    std::fs::write(&token, "a-token\n").unwrap();
    let fixed = toml.replace(
        "env:MASON_T1259_UNSET",
        &format!("file:{}", token.display()),
    );
    s.write_project("scratch", "echo hi", &fixed);
    let changed = d.reload_registration("scratch").unwrap();
    assert!(changed.iter().any(|k| k == "tracker"), "{changed:?}");
    wait_for("the banner and its alert to go", 60, || {
        tracker_banners(&d).is_empty()
    });
    assert!(d.tracker_stopped(pid).is_none());
    assert!(!d
        .store
        .alerts(true)
        .unwrap()
        .iter()
        .any(|a| a.kind == "tracker"));
}
