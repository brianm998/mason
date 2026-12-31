// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4779: the owner stops and starts a local model's server. The server is a loopback
//! stand-in that can be up or down, and `launchctl` is a recording runner: no real service is
//! touched.

#![cfg(target_os = "macos")]

use crate::principals::{call, live_run, served, token, SELF};
use crate::support::*;
use mason_core::{Activity, State, TaskId, WaitReason};
use mason_daemon::daemon::now_ms;
use mason_daemon::localservice::{self, Runner, START_LIMIT_MS};
use mason_daemon::{attention, holds, locallive, Daemon};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LABEL: &str = "com.example.model-server";

/// `launchctl` and `id` for one pretend agent. A `bootout` takes the stand-in server down.
struct Launchd {
    calls: Mutex<Vec<String>>,
    loaded: AtomicBool,
    up: Arc<AtomicBool>,
}

impl Launchd {
    fn actions(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|c| !c.starts_with("print") && !c.starts_with('-'))
            .cloned()
            .collect()
    }
}

impl Runner for Launchd {
    fn run(&self, prog: &str, args: &[String], _: Duration) -> Result<(i32, String), String> {
        self.calls.lock().unwrap().push(args.join(" "));
        if prog.ends_with("/id") {
            return Ok((0, "501\n".into()));
        }
        Ok(match args[0].as_str() {
            "print" if self.loaded.load(Ordering::SeqCst) => (0, "\tstate = running\n".into()),
            "print" => (113, "Could not find service".into()),
            "bootout" => {
                self.loaded.store(false, Ordering::SeqCst);
                self.up.store(false, Ordering::SeqCst);
                (0, String::new())
            }
            _ => {
                self.loaded.store(true, Ordering::SeqCst);
                (0, String::new())
            }
        })
    }
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    launchd: Arc<Launchd>,
    up: Arc<AtomicBool>,
    home: PathBuf,
    /// The develop session ends once this file exists.
    go: PathBuf,
    _server: listener::Listener,
}

fn account(name: &str, url: &str) -> String {
    format!(
        "[provider.{name}]\nadapter = \"claude\"\nbilling = \"free\"\nserver = \"openai\"\n\
         endpoint = \"{url}\"\nmodel = \"m\"\nservice = \"{LABEL}\"\n\
         co_author = \"M <noreply@example.com>\"\nsessions = 2\n"
    )
}

/// The accounts `names` on one server and one service; `held`: a develop session runs until
/// the world's `go` file exists.
fn world(names: &[&str], held: bool) -> World {
    let up = Arc::new(AtomicBool::new(true));
    let answers = up.clone();
    let (addr, server) = listener::Listener::start(move |connections| {
        for mut c in connections {
            let mut buf = [0u8; 2048];
            let _ = c.read(&mut buf);
            let (status, body) = if answers.load(Ordering::SeqCst) {
                ("200 OK", json!({"data": [{"id": "m"}]}))
            } else {
                ("500 Down", json!({}))
            };
            let _ = write!(c, "HTTP/1.0 {status}\r\n\r\n{body}");
        }
    });
    let s = Scratch::new("test -f hello.txt", happy_script());
    let go = s.script.parent().unwrap().join("go");
    if held {
        let mut dev = develop_turn();
        dev.as_array_mut()
            .unwrap()
            .insert(0, json!({"sh": gate_loop(&go, "0.05")}));
        let script = json!({"steps": {"explore": [explore_turn()], "develop": [dev]}});
        std::fs::write(&s.script, script.to_string()).unwrap();
    }
    let url = format!("http://{addr}");
    let providers: String = names.iter().map(|n| account(n, &url)).collect();
    std::fs::write(s.config_dir.join("providers.toml"), providers).unwrap();
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!("account = \"{}\"\n", names[0]),
    );
    let home = s.config_dir.join("home");
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    let log = home.join("server.log");
    std::fs::write(&log, "starting\nout of memory\n").unwrap();
    std::fs::write(
        agents.join(format!("{LABEL}.plist")),
        format!(
            "<dict><key>StandardErrorPath</key><string>{}</string></dict>",
            log.display()
        ),
    )
    .unwrap();
    let launchd = Arc::new(Launchd {
        calls: Mutex::default(),
        loaded: AtomicBool::new(true),
        up: up.clone(),
    });
    let d = s.start();
    d.model_servers.set_host(launchd.clone(), &home);
    World {
        s,
        d,
        launchd,
        up,
        home,
        go,
        _server: server,
    }
}

fn hold_why(d: &Daemon, account: &str) -> String {
    holds::hold_of(d, account).map_or_else(String::new, |h| format!("{}: {}", h.kind, h.why))
}

/// The text of the task's wait; empty when it does not wait.
fn waiting_on(d: &Daemon, t: TaskId) -> String {
    match &d.world().unwrap().tasks[&t].activity {
        Activity::Waiting(WaitReason::On(on)) => on.clone(),
        _ => String::new(),
    }
}

fn waits_for_the_owner(d: &Arc<Daemon>, t: TaskId) {
    wait_for("the task to say the server is stopped", 60, || {
        matches!(
            d.world().unwrap().tasks[&t].activity,
            Activity::Waiting(WaitReason::On(ref on)) if on.contains("stopped by the owner")
        )
    });
}

fn session_running(w: &World) -> TaskId {
    let t = file_task(&w.d, "Running");
    wait_for("the develop session to start", 90, || {
        w.d.store.launches_for_task(t.0).unwrap().len() >= 2
    });
    t
}

/// What the live view says of the server.
fn state(d: &Daemon) -> (String, String, u32) {
    locallive::sample(d);
    let v = locallive::view(d, now_ms());
    let p = &v.providers[0];
    assert!(p.can_control);
    (
        p.server_state.clone(),
        p.server_note.clone(),
        p.sessions_running,
    )
}

#[test]
fn a_stop_with_no_session_is_at_once_and_is_no_outage_until_the_start_answers() {
    let w = world(&["local"], false);
    let r = localservice::stop(&w.d, "local", false, "ann").unwrap();
    assert_eq!(r["state"], "stopped", "{r}");
    assert_eq!(w.launchd.actions(), [format!("bootout gui/501/{LABEL}")]);
    assert_eq!(hold_why(&w.d, "local"), "stopped: stopped by the owner");
    // No alarm and no attention item; not asked again on the backoff.
    let (raised, _) = attention::sync_alerts(&w.d);
    assert!(!raised.iter().any(|k| k.contains("local")), "{raised:?}");
    assert!(!holds::alerts(&w.d).iter().any(|a| a.0.contains("local")));
    let later = now_ms() + 3_600_000;
    assert!(matches!(
        holds::gate_at(&w.d, "local", 1, later),
        holds::Gate::Wait(_)
    ));
    let recorded = w.d.store.interventions(0).unwrap();
    assert!(
        recorded
            .iter()
            .any(|i| i.kind == "provider_server_stop" && i.who == "ann"),
        "{recorded:?}"
    );
    let t = file_task(&w.d, "Waiting");
    waits_for_the_owner(&w.d, t);

    let r = localservice::start(&w.d, "local", "ann").unwrap();
    assert_eq!(r["state"], "starting", "{r}");
    let plist = w.home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
    assert_eq!(
        w.launchd.actions()[1],
        format!("bootstrap gui/501 {}", plist.display())
    );
    w.up.store(true, Ordering::SeqCst);
    wait_state(&w.d, t, State::Landed, 120);
    assert_eq!(hold_why(&w.d, "local"), "");
    assert_eq!(state(&w.d).0, "running");
    // Starting a running server changes nothing and says so.
    let r = localservice::start(&w.d, "local", "ann").unwrap();
    assert!(
        r["message"].as_str().unwrap().contains("already running"),
        "{r}"
    );
    assert_eq!(w.launchd.actions().len(), 2);
}

#[test]
fn a_stop_waits_for_the_last_session_and_a_start_cancels_it() {
    let w = world(&["local"], true);
    let a = session_running(&w);
    let r = localservice::stop(&w.d, "local", false, "ann").unwrap();
    assert_eq!(r["state"], "stopping", "{r}");
    assert_eq!(r["sessions_running"], 1, "{r}");
    assert_eq!(state(&w.d).1, "stops when 1 session has ended");
    localservice::tick(&w.d, now_ms());
    assert!(w.launchd.actions().is_empty());
    // A start while it is stopping cancels the stop.
    let r = localservice::start(&w.d, "local", "ann").unwrap();
    assert_eq!(r["state"], "running", "{r}");
    assert_eq!(hold_why(&w.d, "local"), "");

    localservice::stop(&w.d, "local", false, "ann").unwrap();
    let b = file_task(&w.d, "Waiting");
    waits_for_the_owner(&w.d, b);
    let said = waiting_on(&w.d, b);
    assert!(said.contains("when its sessions end"), "{said}");
    let wait = w.d.provider_waits.get(b.0).unwrap();
    assert!(
        wait.reason.contains("when its sessions end"),
        "{}",
        wait.reason
    );
    assert!(w.d.store.launches_for_task(b.0).unwrap().is_empty());
    assert!(w.launchd.actions().is_empty());
    std::fs::write(&w.go, "").unwrap();
    wait_for("the server to stop after its last session", 120, || {
        !w.launchd.actions().is_empty()
    });
    assert_eq!(w.launchd.actions(), [format!("bootout gui/501/{LABEL}")]);
    wait_state(&w.d, a, State::Landed, 120);
    assert_eq!(hold_why(&w.d, "local"), "stopped: stopped by the owner");
    // The task that waited through it says so too.
    wait_for("the waiting task to say the server has stopped", 60, || {
        let said = waiting_on(&w.d, b);
        said.contains("stopped by the owner") && !said.contains("when its sessions end")
    });
    let after = w.d.provider_waits.get(b.0).unwrap();
    assert!(
        after.reason.starts_with("stopped by the owner")
            && !after.reason.contains("when its sessions end"),
        "{}",
        after.reason
    );
    assert_eq!(after.since_ms, wait.since_ms);
}

#[test]
fn a_stop_now_does_not_wait_for_the_session() {
    let w = world(&["local"], true);
    session_running(&w);
    let r = localservice::stop(&w.d, "local", true, "ann").unwrap();
    assert_eq!(r["state"], "stopped", "{r}");
    assert_eq!(w.launchd.actions(), [format!("bootout gui/501/{LABEL}")]);
    std::fs::write(&w.go, "").unwrap();
}

#[test]
fn a_server_that_never_answers_did_not_start() {
    let w = world(&["local"], false);
    let before = now_ms();
    localservice::stop(&w.d, "local", false, "ann").unwrap();
    localservice::start(&w.d, "local", "ann").unwrap();
    // A reading asked before the stop that says the server is up, and arrives only now.
    localservice::sampled(&w.d, "local", true, before);
    localservice::tick(&w.d, now_ms());
    assert_eq!(state(&w.d).0, "starting");
    localservice::tick(&w.d, now_ms() + START_LIMIT_MS);
    let (s, note, _) = state(&w.d);
    assert_eq!(s, "failed");
    assert!(note.starts_with("did not start: "), "{note}");
    assert!(note.contains("out of memory"), "{note}");
    // Still the owner's stop: no outage.
    assert_eq!(hold_why(&w.d, "local"), "stopped: stopped by the owner");
    // Started by hand later, it is running again and the hold is over.
    w.up.store(true, Ordering::SeqCst);
    wait_for("the live view to see the server", 60, || {
        state(&w.d).0 == "running"
    });
    assert_eq!(hold_why(&w.d, "local"), "");
}

#[test]
fn accounts_of_one_service_stop_together_and_a_pause_outlasts_the_stop() {
    let w = world(&["local", "other"], true);
    session_running(&w);
    holds::pause(&w.d, "other", "ann", None, "lunch").unwrap();
    // Stopped through the account with no session: the other's session is counted.
    let r = localservice::stop(&w.d, "other", false, "ann").unwrap();
    assert_eq!(r["sessions_running"], 1, "{r}");
    assert_eq!(r["other_accounts"], json!(["local"]), "{r}");
    assert!(hold_why(&w.d, "local").starts_with("stopped: "));
    assert!(hold_why(&w.d, "other").contains("lunch"));
    std::fs::write(&w.go, "").unwrap();
    wait_for("the server to stop after its last session", 120, || {
        !w.launchd.actions().is_empty()
    });
    localservice::start(&w.d, "local", "ann").unwrap();
    w.up.store(true, Ordering::SeqCst);
    wait_for("the server to be seen", 60, || {
        localservice::tick(&w.d, now_ms());
        hold_why(&w.d, "local").is_empty()
    });
    let other = hold_why(&w.d, "other");
    assert!(
        other.starts_with("manual: paused by ann") && other.contains("lunch"),
        "{other}"
    );
}

#[test]
fn a_stopped_server_stays_stopped_over_a_restart_until_it_answers() {
    let w = world(&["local"], false);
    localservice::stop(&w.d, "local", false, "ann").unwrap();
    w.d.shut_down();
    let d = w.s.start();
    d.model_servers.set_host(w.launchd.clone(), &w.home);
    assert_eq!(hold_why(&d, "local"), "stopped: stopped by the owner");
    assert_eq!(state(&d).0, "stopped");
    let t = file_task(&d, "Waiting");
    waits_for_the_owner(&d, t);
    // As after a login: the server is up, nobody asked MASON.
    w.up.store(true, Ordering::SeqCst);
    wait_for("the live view to see the server", 90, || {
        state(&d);
        hold_why(&d, "local").is_empty()
    });
    wait_state(&d, t, State::Landed, 120);
}

#[test]
fn only_the_owner_stops_and_starts_a_server() {
    let s = served(SELF);
    let (_task, run) = live_run(&s.d, "The agent's own");
    let tok = token(&s, run);
    for path in [
        "/providers/local/server/stop",
        "/providers/local/server/start",
    ] {
        let (code, out) = call(
            s.port,
            "POST",
            path,
            &[("x-mason-run-token", &tok)],
            &Value::Object(Default::default()),
        );
        assert_eq!(code, 403, "{path}: {out}");
        let (code, out) = call(s.port, "POST", path, &[], &json!({}));
        assert!(code == 401 || code == 403, "{path}: {code} {out}");
    }
}
