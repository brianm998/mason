// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner-action tasks (#1694): never given to an agent, filed and ticked only by the owner,
//! closed by the re-check once the names exist, and only names are ever asked of the API.

use crate::support::*;
use mason_core::*;
use mason_daemon::owneraction;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// A fake GitHub that lists secret names and records the request lines.
#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) secrets: Vec<String>,
    /// The status every list answers with (200 lists the names).
    pub(crate) status: u16,
    pub(crate) seen: Vec<String>,
}

pub(crate) fn fake_api() -> (String, Arc<Mutex<Fake>>, listener::Listener) {
    let state = Arc::new(Mutex::new(Fake {
        status: 200,
        ..Default::default()
    }));
    let st = state.clone();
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
            let head = String::from_utf8_lossy(&buf).to_string();
            let line = head.lines().next().unwrap_or("").to_string();
            let path = line.split(' ').nth(1).unwrap_or("").to_string();
            let mut g = st.lock().unwrap();
            g.seen
                .push(format!("{} {}", line.split(' ').next().unwrap_or(""), path));
            let (code, body) = if g.status != 200 {
                (
                    g.status,
                    json!({"message": "Resource not accessible by personal access token"}),
                )
            } else if path.contains("/actions/variables") {
                (
                    200,
                    json!({"total_count": 1, "variables": [{"name": "V", "value": "never-read"}]}),
                )
            } else {
                let list: Vec<Value> = g.secrets.iter().map(|n| json!({"name": n})).collect();
                (200, json!({"total_count": list.len(), "secrets": list}))
            };
            let body = body.to_string();
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    (format!("http://{addr}"), state, server)
}

struct W {
    _s: Scratch,
    _tok: tempfile::TempDir,
    d: Arc<mason_daemon::Daemon>,
    pid: ProjectId,
    fake: Arc<Mutex<Fake>>,
    _server: listener::Listener,
}

fn world(configured: bool) -> W {
    let (api, fake, _server) = fake_api();
    let tok = tempfile::tempdir().unwrap();
    let tf = tok.path().join("token");
    std::fs::write(&tf, "ghp_fake\n").unwrap();
    let extra = if configured {
        format!(
            "[services.secrets]\napi = \"{api}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\n",
            tf.display()
        )
    } else {
        String::new()
    };
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &extra);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    W {
        _s: s,
        _tok: tok,
        d,
        pid,
        fake,
        _server,
    }
}

fn items(names: &[&str]) -> Value {
    json!(names
        .iter()
        .map(|n| json!({"name": n, "scope": "repo", "how": format!("add {n}"), "encode": "base64"}))
        .collect::<Vec<_>>())
}

fn file(w: &W, names: &[&str]) -> TaskId {
    let list = owneraction::parse_checklist(&items(names)).unwrap();
    owneraction::file(
        &w.d,
        w.pid,
        "add the secrets",
        "The release needs them.",
        list,
        vec![],
    )
    .unwrap()
}

fn post(d: &Arc<mason_daemon::Daemon>, who: &str, path: &str, body: Value) -> (u16, Value) {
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
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn open_items(w: &W, t: TaskId) -> usize {
    let world = w.d.world().unwrap();
    let ticks = world.owner_ticks.get(&t).cloned().unwrap_or_default();
    world.owner_actions[&t]
        .iter()
        .filter(|i| !ticks.contains(&i.name))
        .count()
}

#[test]
fn two_of_three_names_leave_one_open_and_the_third_closes_the_task() {
    let w = world(true);
    let t = file(&w, &["A", "B", "C"]);
    w.fake.lock().unwrap().secrets = vec!["A".into(), "C".into()];
    assert!(owneraction::recheck_all(&w.d).is_empty());
    assert_eq!(task_of(&w.d, t).state, State::Queued);
    // The gate names the missing secret and the task.
    let e = owneraction::gate(&w.d, w.pid, &["A".into(), "B".into()]).unwrap_err();
    assert_eq!((e.name.as_str(), e.task), ("B", t.0));
    // Names the gate was not asked about do not matter.
    assert!(owneraction::gate(&w.d, w.pid, &["A".into()]).is_ok());
    w.fake.lock().unwrap().secrets.push("B".into());
    assert_eq!(owneraction::recheck_all(&w.d), vec![t]);
    let task = task_of(&w.d, t);
    assert_eq!(task.state, State::Landed);
    assert_eq!(task.landed, Some(LandedOutcome::ClosedNoChange));
    assert!(owneraction::gate(&w.d, w.pid, &["B".into()]).is_ok());
}

#[test]
fn only_list_endpoints_are_called_and_never_a_write_or_a_single_value() {
    let w = world(true);
    let _t = file(&w, &["A"]);
    w.fake.lock().unwrap().secrets = vec!["A".into()];
    owneraction::recheck_all(&w.d);
    let seen = w.fake.lock().unwrap().seen.clone();
    assert!(!seen.is_empty());
    for r in &seen {
        let (m, p) = r.split_once(' ').unwrap();
        assert_eq!(m, "GET");
        let path = p.split('?').next().unwrap();
        assert_eq!(path, "/repos/o/r/actions/secrets", "{r}");
    }
}

#[test]
fn a_403_is_cant_verify_until_the_owner_ticks_and_a_readable_missing_item_cannot_be_ticked() {
    let w = world(true);
    let t = file(&w, &["A", "B"]);
    w.fake.lock().unwrap().status = 403;
    assert!(owneraction::recheck_all(&w.d).is_empty());
    let world_now = w.d.world().unwrap();
    let v = owneraction::view(&w.d, &world_now, t, &world_now.owner_actions[&t]);
    assert_eq!(v[0]["ticked"], false);
    assert_eq!(v[0]["status"], "cant_verify", "{v}");
    owneraction::tick(&w.d, t, "A").unwrap();
    assert_eq!(open_items(&w, t), 1);
    assert_eq!(task_of(&w.d, t).state, State::Queued);
    owneraction::tick(&w.d, t, "B").unwrap();
    // The last tick starts the grace (#2328); the task closes once it has passed.
    assert_eq!(task_of(&w.d, t).state, State::Queued);
    pass_grace(&w.d);
    assert_eq!(task_of(&w.d, t).state, State::Landed);

    // A token that can read the names: a missing item is not done, whatever is ticked.
    let t2 = file(&w, &["C"]);
    {
        let mut g = w.fake.lock().unwrap();
        g.status = 200;
        g.secrets.clear();
    }
    let e = owneraction::tick(&w.d, t2, "C").unwrap_err();
    assert!(e.contains("missing"), "{e}");
    assert_eq!(task_of(&w.d, t2).state, State::Queued);
    assert!(owneraction::tick(&w.d, t2, "nope").is_err());
}

/// Move the daemon's clock past the close grace and run the scheduled re-check.
fn pass_grace(d: &Arc<mason_daemon::Daemon>) {
    d.set_clock_ms(d.clock_ms() + d.owner_close_grace_ms() + 1);
    owneraction::close_graced(d);
}

#[test]
fn the_cant_verify_text_names_the_permission() {
    use mason_releases::config::SecretScope;
    use mason_releases::secrets::{status, Presence, Status};
    let p = [(SecretScope::Repo, Presence::Denied)];
    assert_eq!(
        status("A", &SecretScope::Repo, &p),
        Status::CantVerify("can't verify: needs a token with Secrets: read".into())
    );
}

#[test]
fn without_a_token_in_the_registration_only_ticks_close_the_task() {
    let w = world(false);
    let t = file(&w, &["A"]);
    assert!(owneraction::recheck_all(&w.d).is_empty());
    assert!(w.fake.lock().unwrap().seen.is_empty());
    owneraction::tick(&w.d, t, "A").unwrap();
    pass_grace(&w.d);
    assert_eq!(task_of(&w.d, t).state, State::Landed);
}

#[test]
fn only_the_owner_files_or_ticks_and_a_value_is_refused() {
    let w = world(true);
    let owner = w.d.cfg.owner_names[0].clone();
    let body = json!({"project": "scratch", "title": "keys", "summary": "The release needs it.",
        "owner_action": items(&["A"])});
    for who in ["", "an-agent", "outside"] {
        let (code, _) = post(&w.d, who, "/tasks", body.clone());
        assert_eq!(code, 403, "{who:?}");
    }
    assert!(w.d.world().unwrap().owner_actions.is_empty());
    let (code, v) = post(&w.d, &owner, "/tasks", body);
    assert_eq!(code, 200, "{v}");
    let t = TaskId(v["task"].as_u64().unwrap());
    // An item that carries a value is refused.
    let with_value = json!({"project": "scratch", "title": "keys", "summary": "s",
        "owner_action": [{"name": "A", "scope": "repo", "how": "h", "value": "hunter2"}]});
    let (code, v) = post(&w.d, &owner, "/tasks", with_value);
    assert_eq!(code, 400, "{v}");
    for who in ["", "an-agent"] {
        let (code, _) = post(
            &w.d,
            who,
            &format!("/tasks/{}/tick", t.0),
            json!({"item": "A"}),
        );
        assert_eq!(code, 403, "{who:?}");
    }
    w.fake.lock().unwrap().status = 403;
    let (code, v) = post(
        &w.d,
        &owner,
        &format!("/tasks/{}/tick", t.0),
        json!({"item": "A"}),
    );
    assert_eq!(code, 200, "{v}");
    // The last tick waits out the grace (#2328); only the owner may undo it.
    assert_eq!(task_of(&w.d, t).state, State::Queued);
    for who in ["", "an-agent"] {
        let (code, _) = post(
            &w.d,
            who,
            &format!("/tasks/{}/untick", t.0),
            json!({"item": "A"}),
        );
        assert_eq!(code, 403, "{who:?}");
    }
    pass_grace(&w.d);
    assert_eq!(task_of(&w.d, t).state, State::Landed);
}

#[test]
fn no_agent_claims_an_owner_action_task() {
    let w = world(true);
    let t = file(&w, &["A"]);
    let world_now = w.d.world().unwrap();
    assert_eq!(
        task_of(&w.d, t).activity,
        Activity::Waiting(WaitReason::On(owner_action::OWNER_ACTION_WAIT.into()))
    );
    // Sessions are free, and still nothing is claimed (the reducer also refuses `Admitted`,
    // see crates/engine/tests/owner_action.rs).
    assert!(w.d.admission(&world_now).is_none());
    // Nothing about it ever starts a step run.
    let mine = task_of(&w.d, t);
    assert_eq!(mine.state, State::Queued);
    assert!(mine.started_at.is_none());
}
