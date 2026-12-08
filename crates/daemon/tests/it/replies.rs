// SPDX-License-Identifier: GPL-3.0-or-later

//! Reporter replies (#1751): a posted question puts the task in waiting; a reporter comment
//! becomes a `reporter` note, ends the wait and stales the brief; the owner's own comment does
//! not; a restart does not re-alert; tasks that are not waiting cost no request; a tracker
//! without comments leaves the task waiting.

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::config::TrackerCfg;
use mason_daemon::tracker::{poll_once, sync_items};
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::{Arc, Mutex};

fn tracker_section() -> String {
    "[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\nrefine = \"off\"\n".into()
}

#[derive(Default)]
struct Fake {
    comments: Mutex<Vec<Comment>>,
    asked: Mutex<Vec<(u64, u64)>>,
    can: bool,
}

impl TrackerAdapter for Fake {
    fn name(&self) -> &'static str {
        "fake-replies"
    }
    fn capabilities(&self) -> TrackerCaps {
        TrackerCaps {
            comments: self.can,
            ..Default::default()
        }
    }
    fn list(&self, _etag: Option<&str>) -> Result<Listing, ApiError> {
        Ok(Listing::NotModified)
    }
    fn own_login(&self) -> Option<String> {
        Some("mason-bot".into())
    }
    fn mirror(&self, _item: &Item, _note: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn close(&self, _item: &Item, _note: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn comments(&self, number: u64, since_ms: u64) -> Result<Vec<Comment>, ApiError> {
        self.asked.lock().unwrap().push((number, since_ms));
        Ok(self.comments.lock().unwrap().clone())
    }
}

fn cfg() -> TrackerCfg {
    TrackerCfg {
        refine: mason_daemon::config::RefineMode::Off,
        ..Default::default()
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &tracker_section());
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let it = Item {
        id: "I_7".into(),
        number: 7,
        title: "Issue 7".into(),
        body: "text".into(),
        priority: "normal".into(),
        labels: vec!["mason".into()],
        author: "stranger".into(),
        open: true,
        ..Default::default()
    };
    sync_items(&d, pid, "mason", &[it]);
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == 7)
        .unwrap();
    (s, d, pid, TaskId(row.task))
}

fn comment(id: &str, author: &str, body: &str) -> Comment {
    Comment {
        id: id.into(),
        author: author.into(),
        body: body.into(),
        at_ms: mason_daemon::daemon::now_ms() + 10,
    }
}

fn reply_alerts(d: &Arc<Daemon>) -> Vec<String> {
    mason_daemon::attention::alerts_now(d)
        .into_iter()
        .filter(|(k, _, _)| k.ends_with(":reply-7"))
        .map(|(_, _, t)| t)
        .collect()
}

fn reporter_notes(d: &Arc<Daemon>, t: TaskId) -> Vec<serde_json::Value> {
    mason_daemon::ownernotes::list(&d.task_dir(t))
        .into_iter()
        .filter(|n| n["kind"] == "reporter")
        .collect()
}

#[test]
fn a_reporter_reply_is_a_fenced_note_ends_the_wait_and_stales_the_brief() {
    let (_s, d, pid, t) = start();
    let dir = d.task_dir(t);
    std::fs::create_dir_all(&dir).unwrap();
    // A brief made before the question.
    std::fs::write(
        dir.join("brief.json"),
        json!({"basis_ms": 1, "at_ms": 1, "verdict": "needs_owner", "brief": {}}).to_string(),
    )
    .unwrap();
    mason_daemon::replies::start_wait(&dir, mason_daemon::daemon::now_ms());
    let fake = Fake {
        can: true,
        ..Default::default()
    };
    // An owner comment (the token's account) is not a reply.
    fake.comments
        .lock()
        .unwrap()
        .push(comment("1", "mason-bot", "which screen?"));
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert!(mason_daemon::replies::waiting_since(&dir).is_some());
    assert!(reporter_notes(&d, t).is_empty());
    assert!(reply_alerts(&d).is_empty());

    fake.comments
        .lock()
        .unwrap()
        .push(comment("2", "stranger", "the settings screen"));
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    let n = reporter_notes(&d, t);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0]["comment_id"], "2");
    assert_eq!(n[0]["by"], "stranger");
    assert!(mason_daemon::replies::waiting_since(&dir).is_none());
    assert!(mason_daemon::refine::stale(&dir));
    let a = reply_alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(
        a[0].contains("reporter replied") && a[0].contains("#7"),
        "{a:?}"
    );
    // Never in the owner section.
    assert!(mason_daemon::ownernotes::block(&dir).is_none());
}

#[test]
fn a_restart_does_not_add_or_announce_the_same_comment_again() {
    let (s, d, pid, t) = start();
    let fake = Fake {
        can: true,
        ..Default::default()
    };
    fake.comments
        .lock()
        .unwrap()
        .push(comment("2", "stranger", "the settings screen"));
    mason_daemon::replies::start_wait(&d.task_dir(t), mason_daemon::daemon::now_ms());
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert_eq!(reporter_notes(&d, t).len(), 1);
    drop(d);

    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    assert!(reply_alerts(&d).is_empty());
    // Waiting again (a second question): the old comment is already a note.
    mason_daemon::replies::start_wait(&d.task_dir(t), mason_daemon::daemon::now_ms());
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert_eq!(reporter_notes(&d, t).len(), 1);
    assert!(reply_alerts(&d).is_empty(), "{:?}", reply_alerts(&d));
}

#[test]
fn no_comment_request_for_a_task_that_is_not_waiting() {
    let (_s, d, pid, _t) = start();
    let fake = Fake {
        can: true,
        ..Default::default()
    };
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert!(fake.asked.lock().unwrap().is_empty());
}

#[test]
fn a_tracker_without_comments_leaves_the_task_waiting_and_overdue_is_flagged() {
    let (_s, d, pid, t) = start();
    let dir = d.task_dir(t);
    let long_ago = mason_daemon::daemon::now_ms() - 15 * 86_400_000;
    mason_daemon::replies::start_wait(&dir, long_ago);
    let fake = Fake::default();
    poll_once(&d, pid, &fake, &cfg()).unwrap();
    assert!(fake.asked.lock().unwrap().is_empty());
    assert_eq!(mason_daemon::replies::waiting_since(&dir), Some(long_ago));
    let task = task_of(&d, t);
    let v = mason_daemon::replies::view(&d, &task, mason_daemon::daemon::now_ms());
    assert_eq!(v["overdue"], true);
}
