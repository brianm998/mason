// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 16 against the real `masond`: an update while an agent session runs,
//! a build that crashes, one that fails its self-test, and the rule against
//! going backwards. The "new code" is the same binaries copied into a runtime of
//! their own, so what is tested is the machinery, not a code difference.

#![cfg(unix)]

use crate::support;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::orphans::blocking_loop;
use support::*;

// The copies are signed because macOS's syspolicyd adds a signature to an unsigned
// binary as it scans it, and segfaults if the file is deleted meanwhile. These
// live in a scratch directory that goes when the test ends, and while syspolicyd
// is down every new process on the machine waits for it.
const BUILD: &str = r#"mkdir -p target/release
for b in masond step-host mason-mcp fake-claude; do
  cp "$BINDIR/$b" target/release/$b
  ! command -v codesign >/dev/null || codesign -s - -f target/release/$b
done
if [ -f crash ]; then
  printf '#!/bin/sh\n[ "$1" = selftest ] && exec "%s/masond" "$@"\n[ "$1" = compat ] && exec "%s/masond" "$@"\nexit 1\n' "$BINDIR" "$BINDIR" > target/release/masond
  chmod +x target/release/masond
fi
if [ -f bad-start ]; then
  printf '#!/bin/sh\n[ "$1" = selftest ] && exec "%s/masond" "$@"\n[ "$1" = compat ] && exec "%s/masond" "$@"\nexec "%s/masond" "$@" --data-dir "%s"\n' "$BINDIR" "$BINDIR" "$BINDIR" "$(cat bad-start)" > target/release/masond
  chmod +x target/release/masond
fi
if [ -f selftest-noisy ]; then
  printf '#!/bin/sh\n[ "$1" = selftest ] && { echo "noisy failure first line" >&2; head -c 3000000 /dev/zero | tr "\\0" x >&2; echo >&2; exit 1; }\nexec "%s/masond" "$@"\n' "$BINDIR" > target/release/masond
  chmod +x target/release/masond
fi
if [ -f selftest-fails ]; then
  printf '#!/bin/sh\n[ "$1" = selftest ] && { echo "migration 99 failed" >&2; exit 1; }\nexec "%s/masond" "$@"\n' "$BINDIR" > target/release/masond
  chmod +x target/release/masond
fi
"#;

fn bindir() -> PathBuf {
    let m = bin("mason-daemon", "masond");
    bin("mason-step-host", "step-host");
    bin("mason-adapters", "mason-mcp");
    bin("mason-adapters", "fake-claude");
    m.parent().unwrap().to_path_buf()
}

/// A source repository with commits c1, c2, ... (c1 is the oldest), and `update.toml`.
pub(crate) struct Src {
    pub(crate) shas: Vec<String>,
}

pub(crate) fn source(s: &Scratch, files: &[&[(&str, &str)]]) -> Src {
    let repo = s.root.path().join("source");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    let mut shas = vec![];
    for (i, fs) in files.iter().enumerate() {
        std::fs::write(repo.join("version"), format!("c{}", i + 1)).unwrap();
        for (p, t) in *fs {
            std::fs::write(repo.join(p), t).unwrap();
        }
        sh(&repo, &["add", "-A"]);
        sh(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                &format!("c{}", i + 1),
            ],
        );
        shas.push(sh(&repo, &["rev-parse", "HEAD"]));
    }
    std::fs::write(
        s.config_dir.join("update.toml"),
        format!(
            "repo = \"{}\"\nchannel = \"main\"\nbuild = {:?}\nbins = [\"masond\", \"step-host\", \"mason-mcp\", \"fake-claude\"]\n",
            repo.display(),
            format!("BINDIR='{}'\n{BUILD}", bindir().display())
        ),
    )
    .unwrap();
    Src { shas }
}

pub(crate) fn status(s: &Scratch) -> Value {
    serde_json::from_str(&s.mason_ok(&["update", "status", "--json"])).unwrap()
}

fn daemon_pid(s: &Scratch) -> u64 {
    let t = std::fs::read_to_string(s.data_dir.join("daemon.json")).unwrap();
    serde_json::from_str::<Value>(&t).unwrap()["pid"]
        .as_u64()
        .unwrap()
}

/// An agent that commits, says so by creating `gate/started`, then stays
/// mid-session until `gate/release` exists (or
/// the gate directory is gone, so a failed test leaves nothing spinning). It ends
/// when the test says so, never because time ran out: a fixed sleep let a slow
/// self-test outlast the agent, and the host then exited normally, code 0.
fn gated_script(gate: &Path) -> Value {
    let wait = format!(
        "touch '{0}/started'; {1}",
        gate.display(),
        blocking_loop(gate, &gate.join("release"), std::process::id(), "0.2")
    );
    json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": TASK_SCRIPT_COMMIT},
        {"sh": wait},
        {"call": {"tool": "submit_change", "args": {"summary": "done after a wait", "head": "$HEAD"}}}
    ]]}})
}

fn running_hosts(s: &Scratch) -> Vec<(String, u32)> {
    mason_step_host::registry::Registry::new(s.data_dir.join("h"))
        .scan()
        .expect("the host registry can be scanned")
        .into_iter()
        .filter(|h| h.state == mason_step_host::registry::HostState::Running)
        .map(|h| (h.info.id.clone(), h.info.host_pid))
        .collect()
}

/// What became of every host under the data directory: state, pids and whether
/// they are alive, the exit record, heartbeat age, journal tail, and the tail of
/// the daemon's log when `MASON_TEST_LOG` names a file. For a failure message.
fn host_report(s: &Scratch) -> String {
    use mason_step_host::registry::{pid_alive, Registry};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let reg = Registry::new(s.data_dir.join("h"));
    let mut out = String::new();
    match reg.scan() {
        Err(e) => out += &format!("registry scan failed: {e}\n"),
        Ok(hosts) => {
            for h in hosts {
                let dir = reg.host_dir(&h.info.id);
                out += &format!(
                    "host {} state={:?}\n  host_pid={} alive={} child_pid={} alive={}\n  exit.kv: {}\n  heartbeat age: {:?} ms, journal {} bytes\n",
                    h.info.id,
                    h.state,
                    h.info.host_pid,
                    pid_alive(h.info.host_pid),
                    h.info.child_pid,
                    pid_alive(h.info.child_pid),
                    std::fs::read_to_string(dir.join("exit.kv"))
                        .map_or_else(|e| format!("({e})"), |t| t.replace('\n', " ")),
                    h.last_heartbeat_ms.map(|t| now.saturating_sub(t)),
                    h.journal_len,
                );
                if let Ok(j) = std::fs::read(dir.join("journal")) {
                    let tail = &j[j.len().saturating_sub(400)..];
                    out += &format!("  journal tail: {:?}\n", String::from_utf8_lossy(tail));
                }
            }
        }
    }
    if let Ok(p) = std::env::var("MASON_TEST_LOG") {
        if let Ok(t) = std::fs::read_to_string(&p) {
            let lines: Vec<&str> = t.lines().collect();
            out += &format!(
                "daemon log tail ({p}):\n{}\n",
                lines[lines.len().saturating_sub(60)..].join("\n")
            );
        }
    }
    out
}

pub(crate) fn wait_status(s: &Scratch, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        let o = s.mason(&["update", "status", "--json"]);
        if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
            if f(&v) {
                return v;
            }
        }
        assert!(
            Instant::now() < end,
            "timed out waiting for {what}; the last status: {}",
            String::from_utf8_lossy(&o.stdout)
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(crate) fn start(s: &Scratch) -> Masond {
    // The planner looks every 30 s in production; a test that waits for it to act need not.
    let mut m = s.masond(
        &["--managed", "--healthy-after-ms", "1500"],
        &[("TEST_CONFIG:update_plan_tick_ms", "200")],
    );
    s.wait_daemon(&mut m);
    m
}

#[test]
fn an_update_while_an_agent_session_runs_does_not_interrupt_it() {
    let gate = tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap();
    let s = Scratch::new("test -f hello.txt", gated_script(gate.path()));
    let src = source(&s, &[&[]]);
    let mut m = start(&s);
    s.mason_ok(&[
        "task",
        "add",
        "Slow work",
        "--body",
        "Create hello.txt.",
        "--explored",
    ]);
    // The agent is mid-session: it has committed and is waiting on the gate. Its
    // marker, not the first running host, says so: the explore step has a host too,
    // and a fixed sleep is no proof that the develop step got as far as the wait.
    wait_for("the agent to reach its wait", 120, || {
        gate.path().join("started").exists()
    });
    wait_for("the agent's host to run", 60, || {
        !running_hosts(&s).is_empty()
    });
    let (host_before, pid_before) = (running_hosts(&s)[0].clone(), daemon_pid(&s));

    let out = s.mason_ok(&["update"]);
    assert!(
        out.contains("taking over") && out.contains(&src.shas[0]),
        "{out}"
    );
    let v = wait_status(&s, "the new runtime to answer", 60, |v| {
        v["running"] == src.shas[0].as_str()
    });
    assert_eq!(v["current"], src.shas[0].as_str());
    // Same process (exec keeps the pid) and the very same step host: the session was not touched.
    assert_eq!(daemon_pid(&s), pid_before, "exec keeps the pid");
    let after = running_hosts(&s).first().cloned();
    assert_eq!(
        after,
        Some(host_before.clone()),
        "the agent's host is not the same running process after the update\n{}",
        host_report(&s)
    );
    // Only now may the agent finish.
    std::fs::write(gate.path().join("release"), "").unwrap();
    // The task carries on and lands, once, with one attempt at developing.
    let end = Instant::now() + Duration::from_secs(240);
    loop {
        let t = s.task_json(0);
        if t["state"] == "landed" {
            break;
        }
        assert!(t["state"] != "failed", "{t:#}");
        assert!(
            Instant::now() < end,
            "the task never landed after the update: {t:#}"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
    let log = s.origin_log();
    assert_eq!(
        log.iter().filter(|m| *m == "add hello").count(),
        1,
        "{log:?}"
    );
    let t = s.task_json(0);
    assert_eq!(
        t["attempts"]["developing"].as_u64().unwrap_or(1),
        1,
        "the session was not restarted: {t:#}"
    );
    // The database was backed up before the takeover, and the build left its log.
    let backups: Vec<_> = std::fs::read_dir(s.data_dir.join("runtimes/backups"))
        .unwrap()
        .flatten()
        .collect();
    assert!(
        backups
            .iter()
            .any(|b| b.file_name().to_string_lossy().starts_with("store-")),
        "{backups:?}"
    );
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}

#[test]
fn a_build_that_crashes_is_rolled_back_by_itself_with_an_alert() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[], &[("crash", "x")]]);
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 90, |v| {
        v["running"] == src.shas[0].as_str()
    });
    // Healthy long enough to be recorded as such: the daemon writes the mark to the
    // boot log, so wait for it rather than for a guess at how long it takes.
    let boots = s.data_dir.join("runtimes/boots.log");
    let healthy = format!("{} healthy", src.shas[0]);
    wait_for("c1 to be recorded healthy", 120, || {
        std::fs::read_to_string(&boots).is_ok_and(|t| t.lines().any(|l| l.contains(&healthy)))
    });
    // c2 builds and passes its self-test, then dies the moment it starts.
    // (The command line gives up waiting for a daemon that does not come back, and says so.)
    let o = s.mason_with_env(
        &["update", "--sha", &src.shas[1]],
        &[("MASON_UPDATE_WAIT_S", "2")],
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("has not come back"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let end = Instant::now() + Duration::from_secs(60);
    while m.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < end,
            "the crashing build never took over (and died)"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // The service manager restarts the daemon, again and again, as launchd or systemd would.
    let mut tries = 0;
    let mut alive: Option<std::process::Child> = None;
    while alive.is_none() {
        tries += 1;
        assert!(tries <= 8, "no daemon came up after {tries} restarts");
        let cfg = s.config();
        let mut c = s
            .command(env!("CARGO_BIN_EXE_masond"))
            .args(["--managed", "--healthy-after-ms", "1500"])
            // A free port, as every other test daemon has: the default may be a real daemon's.
            .args(["--port", "0"])
            .args([
                "--data-dir",
                &s.data_dir.display().to_string(),
                "--config-dir",
                &s.config_dir.display().to_string(),
            ])
            .args([
                "--host-bin",
                &cfg.host_bin.display().to_string(),
                "--mcp-bin",
                &cfg.mcp_bin.display().to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Either it dies (a crash, counted, and the next start follows) or it is the
        // daemon answering: `daemon.json` then holds its pid. No guess at how long a
        // crashing start takes to die; the limit only stops a hang.
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            if c.try_wait().unwrap().is_some() {
                break;
            }
            if std::fs::read_to_string(s.data_dir.join("daemon.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|v| v["pid"].as_u64() == Some(u64::from(c.id())))
            {
                alive = Some(c);
                break;
            }
            assert!(
                Instant::now() < end,
                "start {tries} neither died nor came up"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let mut daemon = alive.unwrap();
    let v = wait_status(&s, "the rolled-back daemon", 60, |v| {
        v["running"].is_string()
    });
    assert_eq!(
        v["running"],
        src.shas[0].as_str(),
        "back on the previous runtime: {v:#}"
    );
    assert!(
        v["bad"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| *b == src.shas[1].as_str()),
        "{v:#}"
    );
    let alert = v["alert"].as_str().expect("an alert is raised");
    assert!(
        alert.contains("crashed three times") && alert.contains("rolled back"),
        "{alert}"
    );
    assert!(
        (3..=4).contains(&tries),
        "three crashes, not more: the loader started {tries} times"
    );
    // The alert is what a monitor shows, and it stands until acknowledged.
    let alerts = s.mason_ok(&["alerts"]);
    assert!(alerts.contains("rolled back"), "{alerts}");
    s.mason_ok(&["update", "ack"]);
    assert!(status(&s)["alert"].is_null());
    // The bad build is not tried again by accident.
    let msg = s.mason(&["update", "--sha", &src.shas[1]]);
    let _ = msg;
    let end = Instant::now() + Duration::from_secs(30);
    let v = wait_status(&s, "the refusal", 30, |v| v["phase"] == "failed");
    assert!(
        v["error"].as_str().unwrap().contains("rolled back from"),
        "{v:#}"
    );
    assert!(Instant::now() < end);
    let _ = daemon.kill();
    let _ = daemon.wait();
    kill_hosts(&s.data_dir);
}

#[test]
fn a_build_that_fails_its_self_test_never_takes_over() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[("selftest-fails", "x")]]);
    let _m = start(&s);
    let pid = daemon_pid(&s);
    let o = s.mason(&["update"]);
    assert!(!o.status.success(), "the update must fail");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        said.contains("self-test failed") && said.contains("migration 99 failed"),
        "{said}"
    );
    assert!(said.contains("the running daemon is unchanged"), "{said}");
    let v = status(&s);
    assert!(
        v["running"].is_null() && v["current"].is_null(),
        "nothing was switched: {v:#}"
    );
    assert_eq!(daemon_pid(&s), pid);
    let _ = src;
}

#[test]
fn the_updater_refuses_to_go_backwards_unless_told_to_roll_back() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[], &[]]);
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[1]]);
    wait_status(&s, "c2 to run", 90, |v| {
        v["running"] == src.shas[1].as_str()
    });
    // Backwards, by sha and by a branch pointing at the older commit: refused, and nothing changes.
    let o = s.mason(&["update", "--sha", &src.shas[0]]);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!o.status.success(), "{said}");
    assert!(
        said.contains("ancestor") && said.contains("1 commit(s)") && said.contains("--rollback"),
        "{said}"
    );
    assert_eq!(status(&s)["running"], src.shas[1].as_str());
    // Asked for on purpose, it goes.
    s.mason_ok(&["update", "--sha", &src.shas[0], "--rollback"]);
    wait_status(&s, "the rollback", 90, |v| {
        v["running"] == src.shas[0].as_str()
    });
    // The same version again is not an update.
    let o = s.mason(&["update", "--sha", &src.shas[0]]);
    assert!(!o.status.success());
    assert!(format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
    .contains("already running"));
    let _ = m.child.kill();
}

#[test]
fn the_self_test_runs_on_a_copy_and_a_bad_database_fails_it() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    drop(d);
    let copy = s.root.path().join("copy.db");
    std::fs::copy(s.data_dir.join("store.db"), &copy).unwrap();
    let masond = Path::new(env!("CARGO_BIN_EXE_masond"));
    bindir();
    let ok = s
        .command(masond)
        .args(["selftest", "--db"])
        .arg(&copy)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ok.stdout).to_string();
    assert!(
        ok.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        said.contains("migrations:")
            && said.contains("golden replay: 5 recorded runs")
            && said.contains("sandbox: a scripted task went from filed to landed"),
        "{said}"
    );
    // The original was not touched: the copy is what migrated.
    for ext in ["db-wal", "db-shm"] {
        let _ = std::fs::remove_file(copy.with_extension(ext));
    }
    std::fs::write(&copy, b"this is not a database at all").unwrap();
    let bad = s
        .command(masond)
        .args(["selftest", "--db"])
        .arg(&copy)
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("self-test FAILED"));
    kill_hosts(&s.data_dir);
}

/// One more commit on the source's main, changing `file`.
fn advance(s: &Scratch, file: &str) -> String {
    let repo = s.root.path().join("source");
    let p = repo.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, format!("{file} changed")).unwrap();
    sh(&repo, &["add", "-A"]);
    sh(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "advance",
        ],
    );
    sh(&repo, &["rev-parse", "HEAD"])
}

/// The source of a self-update build is a `git archive`, so its build is told the commit (#4010).
#[test]
fn a_self_update_build_is_given_its_commit() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("source");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a"), "1").unwrap();
    sh(&repo, &["add", "-A"]);
    sh(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "one",
        ],
    );
    let sha = sh(&repo, &["rev-parse", "HEAD"]);
    let rt = mason_daemon::update::Runtimes::new(&root.path().join("data"));
    std::fs::create_dir_all(&rt.root).unwrap();
    sh(
        &rt.root,
        &[
            "clone",
            "-q",
            "--mirror",
            repo.to_str().unwrap(),
            rt.mirror().to_str().unwrap(),
        ],
    );
    let seen = root.path().join("seen");
    let build = format!(
        "printf %s \"$MASON_BUILD_SHA\" > '{}' && mkdir -p target/release && \
         for b in masond step-host mason-mcp; do \
         printf '#!/bin/sh\\n' > target/release/$b; chmod +x target/release/$b; done",
        seen.display()
    );
    let text = format!("repo = \"unused\"\nbuild = '''\n{build}\n'''\n");
    let cfg = mason_daemon::update::UpdateCfg::parse(&text).unwrap();
    mason_daemon::update::build(&cfg, &rt, &sha).unwrap();
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), sha);
}

fn append_config(s: &Scratch, more: &str) {
    let p = s.config_dir.join("update.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, format!("{t}{more}\n")).unwrap();
}

/// POST a body to the daemon; the HTTP status and the answer come back.
fn post(s: &Scratch, path: &str, body: &str) -> (String, String) {
    let t = std::fs::read_to_string(s.data_dir.join("daemon.json")).unwrap();
    let port = serde_json::from_str::<Value>(&t).unwrap()["port"]
        .as_u64()
        .unwrap();
    let out = Command::new("curl")
        .args(["-s", "-w", "\n%{http_code}", "-X", "POST"])
        .args(["-H", "content-type: application/json"])
        .args([
            "-H",
            &format!("x-mason-secret: {}", owner_secret_in(&s.data_dir)),
        ])
        .args(["-d", body])
        .arg(format!("http://127.0.0.1:{port}{path}"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (answer, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    (code.to_string(), answer.to_string())
}

/// Ask for a monitor build as a monitor would; the HTTP status comes back.
fn post_monitor(s: &Scratch, kind: &str) -> String {
    post(s, "/update/monitor", &format!("{{\"kind\":\"{kind}\"}}")).0
}

#[test]
fn update_now_with_no_update_waiting_is_a_409_with_a_reason() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let _src = source(&s, &[&[("a", "1")]]);
    let _m = start(&s);
    let (code, answer) = post(&s, "/update/now", "{}");
    assert_eq!(code, "409", "{answer}");
    assert!(answer.contains("no update is waiting"), "{answer}");
    assert_eq!(status(&s)["waiting"], "");
}

#[test]
fn the_daemon_notices_it_is_behind_and_builds_a_monitor_when_asked() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[("a", "1")], &[("b", "2")]]);
    append_config(
        &s,
        "check_interval_s = 1\nmonitor_swift_build = \"mkdir \\\"$MASON_MONITOR_OUT/MASON.app\\\" && echo \\\"$MASON_BUILD_SHA\\\" > \\\"$MASON_MONITOR_OUT/MASON.app/stamp\\\"\"",
    );
    let _m = start(&s);
    s.mason_ok(&["update"]);
    let first = wait_status(&s, "running the tip", 60, |v| {
        v["running"] == src.shas[1].as_str()
    });
    assert_eq!(first["outdated"], false);

    // A docs-only landing is not a reason to rebuild the daemon.
    let docs = advance(&s, "docs/note.md");
    wait_status(&s, "seeing the docs commit", 30, |v| {
        v["latest"] == docs.as_str()
    });
    assert_eq!(status(&s)["outdated"], false);

    // Code is. The check needs no asking.
    let code = advance(&s, "crates/x.rs");
    let v = wait_status(&s, "noticing it is behind", 30, |v| v["outdated"] == true);
    assert_eq!(
        (v["latest"].as_str(), v["behind"].as_u64()),
        (Some(code.as_str()), Some(2))
    );

    // A monitor build is asked for by kind and ends up in its own directory.
    let swift = advance(&s, "clients/swift/App.swift");
    assert_eq!(post_monitor(&s, "nope"), "400");
    assert_eq!(post_monitor(&s, "swift"), "200");
    let app = s
        .data_dir
        .join("runtimes/monitors")
        .join(format!("swift-{swift}/MASON.app"));
    let end = Instant::now() + Duration::from_secs(30);
    while !app.join("stamp").exists() {
        assert!(Instant::now() < end, "the monitor was not built");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        std::fs::read_to_string(app.join("stamp")).unwrap().trim(),
        swift
    );
}

#[test]
fn a_daemon_with_no_update_toml_says_nothing() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let _m = start(&s);
    let v = status(&s);
    assert_eq!(
        (v["outdated"].as_bool(), v["latest"].as_str()),
        (Some(false), Some(""))
    );
}

// ---- the daemon's own updates (#1082) -----------------------------------------------------------

/// Let the daemon look at the channel every second and give `[auto]` its settings.
pub(crate) fn auto_cfg(s: &Scratch, auto: &str) {
    // Automatic updates are off unless asked for; these tests ask, unless they say otherwise.
    let on = if auto.contains("enabled") {
        ""
    } else {
        "enabled = true\n"
    };
    write_auto(s, &format!("[auto]\n{on}{auto}\n"));
}

/// The tests of this file test the planner's priorities, not the gap, so it is 0 here
/// (`update_gap.rs` tests the gap).
fn write_auto(s: &Scratch, auto_table: &str) {
    write_auto_gap(s, auto_table, 0)
}

pub(crate) fn write_auto_gap(s: &Scratch, auto_table: &str, min_gap_s: u64) {
    let p = s.config_dir.join("update.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    // These tests take over right after their first takeover; the settle time has its own
    // `decide()` tests, so it is 0 here.
    let auto_table = auto_table.replacen("[auto]\n", "[auto]\nsettle_s = 0\n", 1);
    std::fs::write(
        &p,
        format!("check_interval_s = 1\nupdate_wait_max_s = 0\nmin_gap_s = {min_gap_s}\n{t}\n{auto_table}"),
    )
    .unwrap();
}

/// A new commit on the channel, with `msg` as its message.
pub(crate) fn push(s: &Scratch, files: &[(&str, &str)], msg: &str) -> String {
    let repo = s.root.path().join("source");
    for (p, t) in files {
        if let Some(dir) = Path::new(p).parent() {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
        }
        std::fs::write(repo.join(p), t).unwrap();
    }
    sh(&repo, &["add", "-A"]);
    sh(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            msg,
        ],
    );
    sh(&repo, &["rev-parse", "HEAD"])
}

pub(crate) fn plan_text(v: &Value) -> String {
    v["plan"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// A scripted agent whose `run_check` (no call id) blocks until `gate/release` exists.
pub(crate) fn check_script(gate: &Path) -> (String, Value) {
    let cmd = format!(
        "case ${{MASON_STEP+set}} in set) ;; *) touch '{0}/started'; while [ ! -e '{0}/release' ] && [ -d '{0}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done;; esac; test -f hello.txt",
        gate.display(), owner = std::process::id()
    );
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "ok", "head": "$HEAD"}}}
    ]]}});
    (cmd, script)
}

#[test]
fn a_docs_only_commit_causes_no_takeover_and_the_status_says_none() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[]]);
    auto_cfg(&s, "normal_max_wait_s = 0\ncost_max = 100");
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    let pid = daemon_pid(&s);
    let docs = push(&s, &[("docs/note.md", "hello")], "docs only");
    let v = wait_status(&s, "the status to say none", 600, |v| {
        plan_text(v).contains("none:")
    });
    assert_eq!(v["running"], src.shas[0].as_str(), "{v:#}");
    assert_eq!(v["latest"], docs.as_str(), "{v:#}");
    assert_eq!(daemon_pid(&s), pid);
    assert_eq!(status(&s)["running"], src.shas[0].as_str());
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}

#[test]
fn a_daemon_change_waits_for_a_check_without_a_call_id_and_an_urgent_one_does_not() {
    let gate = tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap();
    let (cmd, script) = check_script(gate.path());
    let s = Scratch::new(&cmd, script);
    let src = source(&s, &[&[]]);
    auto_cfg(&s, "normal_max_wait_s = 100000");
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    s.mason_ok(&[
        "task",
        "add",
        "Checks its work",
        "--body",
        "Create hello.txt.",
    ]);
    wait_for("the check to start", 600, || {
        gate.path().join("started").exists()
    });

    // A change to the daemon's code: it waits, and says for what.
    let normal = push(
        &s,
        &[("crates/daemon/src/x.rs", "// x")],
        "change the daemon",
    );
    let v = wait_status(&s, "the update to wait", 600, |v| {
        plan_text(v).contains("would start over")
    });
    assert_eq!(v["running"], src.shas[0].as_str(), "{v:#}");
    assert!(plan_text(&v).contains("normal"), "{v:#}");
    assert!(
        v["cost_now"].as_str().unwrap().contains("would start over"),
        "{v:#}"
    );

    // A commit message saying `Update-Urgent:` no longer makes an update urgent (#2417): it
    // replaces the waiting one, stays normal and does not take over while the check runs.
    let urgent = push(
        &s,
        &[("crates/daemon/src/y.rs", "// y")],
        "fix the updater\n\nUpdate-Urgent: checks never returned",
    );
    assert_ne!(normal, urgent);
    let v = wait_status(&s, "the newer build to replace the waiting one", 600, |v| {
        v["latest"] == urgent.as_str() && plan_text(v).contains("would start over")
    });
    assert_eq!(v["running"], src.shas[0].as_str(), "{v:#}");
    assert!(!gate.path().join("release").exists());
    std::fs::write(gate.path().join("release"), "").unwrap();
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}

#[test]
fn a_normal_update_goes_when_the_check_ends() {
    let gate = tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap();
    let (cmd, script) = check_script(gate.path());
    let s = Scratch::new(&cmd, script);
    let src = source(&s, &[&[]]);
    auto_cfg(&s, "normal_max_wait_s = 100000");
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    s.mason_ok(&[
        "task",
        "add",
        "Checks its work",
        "--body",
        "Create hello.txt.",
    ]);
    wait_for("the check to start", 600, || {
        gate.path().join("started").exists()
    });
    let next = push(
        &s,
        &[("crates/daemon/src/x.rs", "// x")],
        "change the daemon",
    );
    wait_status(&s, "the update to wait", 600, |v| {
        plan_text(v).contains("would start over")
    });
    assert_eq!(status(&s)["running"], src.shas[0].as_str());
    std::fs::write(gate.path().join("release"), "").unwrap();
    wait_status(
        &s,
        "the update to take over once the check ended",
        600,
        |v| v["running"] == next.as_str(),
    );
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}

#[test]
fn auto_disabled_starts_no_update() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[]]);
    auto_cfg(&s, "enabled = false");
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    let next = push(
        &s,
        &[("crates/daemon/src/x.rs", "// x")],
        "change the daemon",
    );
    wait_status(&s, "the check to see it", 600, |v| {
        v["latest"] == next.as_str()
    });
    // One more check after the one that saw the commit: the earlier pass has finished.
    let seen = status(&s)["checked_at_ms"].as_u64();
    wait_status(&s, "a later check", 600, |v| {
        v["checked_at_ms"].as_u64() > seen
    });
    assert_eq!(status(&s)["running"], src.shas[0].as_str());
    assert_eq!(plan_text(&status(&s)), "");
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}

#[test]
fn without_an_auto_table_the_daemon_starts_no_update() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(&s, &[&[]]);
    write_auto(&s, "");
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    let next = push(
        &s,
        &[("crates/daemon/src/x.rs", "// x")],
        "change the daemon",
    );
    wait_status(&s, "the check to see it", 600, |v| {
        v["latest"] == next.as_str()
    });
    // One more check after the one that saw the commit: the earlier pass has finished.
    let seen = status(&s)["checked_at_ms"].as_u64();
    wait_status(&s, "a later check", 600, |v| {
        v["checked_at_ms"].as_u64() > seen
    });
    assert_eq!(status(&s)["running"], src.shas[0].as_str());
    assert_eq!(plan_text(&status(&s)), "");
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}
