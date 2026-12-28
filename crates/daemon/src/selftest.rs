// SPDX-License-Identifier: GPL-3.0-or-later

//! What a new build proves before it takes over (`masond selftest --db COPY`):
//! it reads the live configuration (`--config-dir`, task #3990), its migrations run on a copy of the real database and the copy is
//! consistent; the golden event logs recorded from earlier builds still replay
//! to the same states; and, in a sandbox of its own (a scratch repository, the
//! scripted stand-in agent, a throwaway data directory), a scripted task goes
//! from filed to landed. Nothing here touches the real database or any project.

use crate::config::DaemonConfig;
use crate::Daemon;
use mason_core::*;
use mason_engine::{reduce, World};
use mason_landing::git;
use mason_store::{decode_event, Store};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const GOLDEN: [(&str, &str); 5] = [
    (
        "landed_task",
        include_str!("../tests/fixtures/landed_task.events"),
    ),
    (
        "red_then_green",
        include_str!("../tests/fixtures/red_then_green.events"),
    ),
    (
        "skipped_exploring",
        include_str!("../tests/fixtures/skipped_exploring.events"),
    ),
    (
        "stage6_landed_task",
        include_str!("../tests/fixtures/stage6_landed_task.events"),
    ),
    (
        "stage6_red_then_green",
        include_str!("../tests/fixtures/stage6_red_then_green.events"),
    ),
];

pub fn run(db_copy: &Path, config_dir: Option<&Path>) -> Result<String, String> {
    let read = match config_dir {
        Some(dir) => {
            crate::config_check::check(dir)
                .map_err(|e| format!("this build cannot read the live configuration:\n{e}"))?;
            "configuration: the live files are readable"
        }
        None => "configuration: not given, so not checked",
    };
    let said = [
        read.to_string(),
        migrations(db_copy)?,
        golden()?,
        scripted_task(Kind::Lands)?,
        scripted_task(Kind::Gated)?,
    ];
    Ok(said.join("\n"))
}

/// Open the copy (which migrates it to this build's schema) and check it.
fn migrations(db: &Path) -> Result<String, String> {
    let store =
        Store::open(db).map_err(|e| format!("migrations on the copy of the database: {e}"))?;
    store
        .verify()
        .map_err(|e| format!("the migrated copy is inconsistent: {e}"))?;
    let n = store.last_seq().map_err(|e| e.to_string())?;
    Ok(format!(
        "migrations: the copy ({n} events) opens, migrates and verifies"
    ))
}

fn golden() -> Result<String, String> {
    let mut total = 0;
    for (name, text) in GOLDEN {
        let mut w = World::new();
        for line in text.lines() {
            let mut p = line.splitn(3, '\t');
            let at: u64 = p
                .next()
                .and_then(|x| x.parse().ok())
                .ok_or_else(|| format!("{name}: bad line"))?;
            let (kind, payload) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
            let kind = decode_event(kind, payload).map_err(|e| format!("{name}: {line}: {e:?}"))?;
            w = reduce(
                &w,
                &Event {
                    at: Timestamp(at),
                    kind,
                },
            )
            .map_err(|e| format!("{name}: an event was refused on replay: {e:?}"))?
            .0;
            w.check_invariants().map_err(|e| format!("{name}: {e:?}"))?;
            total += 1;
        }
        let t = w
            .tasks
            .get(&TaskId(0))
            .ok_or_else(|| format!("{name}: no task"))?;
        if t.state != State::Landed {
            return Err(format!("{name}: replays to {:?}, not landed", t.state));
        }
    }
    Ok(format!(
        "golden replay: {} recorded runs, {total} events, all land",
        GOLDEN.len()
    ))
}

fn sh(cwd: &Path, args: &[&str]) -> Result<String, String> {
    git::run(cwd, args).map_err(|e| e.to_string())
}

/// Which scripted task a sandbox runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A plain change: it goes from filed to landed.
    Lands,
    /// A `[self]` project with no `holds` key and a change to a protected path: it must stop
    /// for the owner's approval, with a hold for its head, and not land. A build that no
    /// longer calls the self-guard fails here, so it cannot take over (#2381).
    Gated,
}

/// The protected task must stop in `WaitStarted { class: "approval" }` with a hold row naming its
/// head, and must not land.
fn gated_outcome(
    d: &Arc<Daemon>,
    pid: ProjectId,
    task: TaskId,
    repo: &Path,
) -> Result<String, String> {
    let branch = d
        .project(pid)
        .ok_or("the sandbox project is missing")?
        .branch(task.0);
    let end = Instant::now() + Duration::from_secs(300);
    let hold = loop {
        let w = d.world().map_err(|e| e.to_string())?;
        match w.tasks.get(&task).map(|t| (t.state, t.failure.clone())) {
            Some((State::Landed, _)) => {
                return Err(format!(
                    "the scripted protected task #{} landed without stopping for the owner's approval: the build does not call the self-guard before landing",
                    task.0
                ))
            }
            Some((s @ (State::Failed | State::Canceled), why)) => {
                return Err(format!(
                    "the scripted protected task ended {s:?}: {}",
                    why.unwrap_or_default()
                ))
            }
            _ => {}
        }
        if let Some(h) = d.store.hold(task.0).map_err(|e| e.to_string())? {
            break h;
        }
        if Instant::now() > end {
            return Err(format!(
                "the scripted protected task #{} made no hold in {} s",
                task.0, 300
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let head = git::rev_parse(repo, &branch).map_err(|e| e.to_string())?;
    if hold.head != head || hold.approved_by.is_some() {
        return Err(format!(
            "the hold of the scripted protected task is for {:?} (approved by {:?}), not for its head {head}",
            hold.head, hold.approved_by
        ));
    }
    // The wait is recorded just after the hold; give it the chance to appear.
    let events = loop {
        let evs: Vec<Event> = d
            .store
            .read_since(0, usize::MAX >> 1)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|se| se.event)
            .collect();
        if check_gate_wired(task, &evs).is_ok() || Instant::now() > end {
            break evs;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    check_gate_wired(task, &events)?;
    let w = d.world().map_err(|e| e.to_string())?;
    if w.tasks.get(&task).map(|t| t.state) == Some(State::Landed) {
        return Err("the scripted protected task landed while waiting for approval".into());
    }
    Ok("sandbox: a protected change waited for the owner, held at its head".to_string())
}

/// Did the task stop for the owner's approval? `events` is the sandbox's event log. Passes
/// only if the task has a `WaitStarted` of class `approval`; a task that landed without one
/// fails, naming it.
pub fn check_gate_wired(task: TaskId, events: &[Event]) -> Result<(), String> {
    let waited = events.iter().any(|e| {
        matches!(&e.kind, EventKind::WaitStarted { task: t, class: Some(c), .. }
            if *t == task && c == "approval")
    });
    if waited {
        return Ok(());
    }
    let landed = events.iter().any(|e| {
        matches!(&e.kind, EventKind::StepSucceeded { task: t, next: Some(n) }
            if *t == task && n.state == State::Landed)
    });
    Err(format!(
        "the scripted protected task #{} never stopped for the owner's approval{}: the build does not call the self-guard before landing",
        task.0,
        if landed { " and landed" } else { "" }
    ))
}

fn scripted_task(kind: Kind) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let sib = |n: &str| exe.with_file_name(n);
    for need in ["step-host", "mason-mcp", "fake-claude"] {
        if !sib(need).is_file() {
            return Err(format!(
                "the build has no {need} next to masond, so the scripted task cannot run"
            ));
        }
    }
    let root: PathBuf = std::env::temp_dir().join(format!(
        "mason-selftest-{}-{}",
        std::process::id(),
        if kind == Kind::Gated { "gate" } else { "land" }
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let r = (|| -> Result<String, String> {
        let origin = root.join("o.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&origin).map_err(|e| e.to_string())?;
        sh(&origin, &["init", "-q", "--bare", "-b", "main"])?;
        sh(
            &root,
            &["clone", "-q", &origin.display().to_string(), "repo"],
        )?;
        sh(&repo, &["checkout", "-q", "-b", "main"])?;
        std::fs::write(repo.join("README"), "selftest\n").map_err(|e| e.to_string())?;
        sh(&repo, &["add", "-A"])?;
        sh(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        )?;
        sh(&repo, &["push", "-q", "origin", "main"])?;
        sh(&repo, &["checkout", "-q", "-b", "owner-work"])?;
        let script = root.join("script.json");
        std::fs::write(
            &script,
            serde_json::json!({"steps": {
                "explore": [[{"call": {"tool": "submit_plan", "args": {"summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file", "acceptance_criteria": ["hello.txt exists"]}}}]],
                "develop": [[
                    {"sh": "__EDIT__ && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'add hello'"},
                    {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
                ]]
            }})
            .to_string(),
        )
        .map_err(|e| e.to_string())?;
        let (edit, test_cmd, own) = match kind {
            Kind::Lands => ("echo hello > hello.txt", "test -f hello.txt", ""),
            Kind::Gated => (
                "mkdir -p .mason && echo x = 1 > .mason/x.toml",
                "test -f .mason/x.toml",
                "[self]\n",
            ),
        };
        let script_text = std::fs::read_to_string(&script)
            .map_err(|e| e.to_string())?
            .replace("__EDIT__", edit);
        std::fs::write(&script, script_text).map_err(|e| e.to_string())?;
        let config = root.join("c");
        std::fs::create_dir_all(config.join("projects")).map_err(|e| e.to_string())?;
        std::fs::write(
            config.join("projects/selftest.toml"),
            format!(
                "path = \"{}\"\nbase = \"main\"\nremote = \"origin\"\ntest = \"{}\"\nclaude_bin = \"{}\"\nstep_timeout_s = 120\ntest_timeout_s = 60\n{own}[agent_env]\nFAKE_CLAUDE_SCRIPT = \"{}\"\n",
                repo.display(),
                test_cmd,
                sib("fake-claude").display(),
                script.display()
            ),
        )
        .map_err(|e| e.to_string())?;
        let cfg = sandbox_config(root.join("d"), config, sib("step-host"), sib("mason-mcp"));
        let d: Arc<Daemon> =
            Daemon::start(cfg).map_err(|e| format!("the sandbox daemon did not start: {e}"))?;
        let pid = d
            .project_id_by_name("selftest")
            .ok_or("the sandbox project is missing")?;
        let appended = d
            .emit(EventKind::TaskFiled {
                project: pid,
                title: "self-test".into(),
                body: "Create hello.txt.".into(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed: false,
                blockers: vec![],
                not_before: None,
            })
            .map_err(|e| e.to_string())?;
        let task = appended
            .effects
            .iter()
            .find_map(|e| match e {
                Effect::TaskCreated { task } => Some(*task),
                _ => None,
            })
            .ok_or("the task was not created")?;
        if kind == Kind::Gated {
            return gated_outcome(&d, pid, task, &repo);
        }
        // Generous: the scripted task takes seconds on an idle machine, but this runs
        // before every update, on a machine that may be running many tasks' tests, and
        // a self-test that fails for want of a CPU blocks the update.
        wait_landed(&d, task, Duration::from_secs(300))?;
        let landed = sh(&origin, &["show", "main:hello.txt"])?;
        if landed.trim() != "hello" {
            return Err("the scripted task landed but its file is not on the remote".into());
        }
        d.store
            .verify()
            .map_err(|e| format!("the sandbox store is inconsistent: {e}"))?;
        // Hosts of the sandbox end with their steps; make sure none is left.
        mason_step_host::registry::reap_verified(&root.join("d/h"));
        Ok("sandbox: a scripted task went from filed to landed".to_string())
    })();
    let _ = std::fs::remove_dir_all(&root);
    r
}

/// The sandbox daemon's configuration. It measures nothing of the real machine (a fixed CPU
/// reading, so no heat shed, disk prober or syspolicyd sampler) and never asks GitHub for a
/// newer version: a hot or rate-limited coordinator must not hold the scripted landing.
pub fn sandbox_config(
    data: PathBuf,
    config: PathBuf,
    host_bin: PathBuf,
    mcp_bin: PathBuf,
) -> DaemonConfig {
    let mut cfg = DaemonConfig::new(data, config, host_bin, mcp_bin);
    cfg.sweep_interval = Duration::from_secs(3600);
    cfg.heartbeat = Duration::from_millis(100);
    cfg.hold_retry = Duration::from_millis(300);
    cfg.cpu = Some(crate::cpu::FakeCpu::new(0));
    cfg.no_update_checker = true;
    cfg
}

/// Wait up to `limit` for `task` to land in the sandbox; the error says what it waited on.
pub fn wait_landed(d: &Arc<Daemon>, task: TaskId, limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    loop {
        let w = d.world().map_err(|e| e.to_string())?;
        match w.tasks.get(&task).map(|t| (t.state, t.failure.clone())) {
            Some((State::Landed, _)) => return Ok(()),
            Some((s @ (State::Failed | State::Canceled), why)) => {
                return Err(match why {
                    Some(why) if !why.is_empty() => {
                        format!("the scripted task ended {s:?}: {why}")
                    }
                    _ => format!("the scripted task ended {s:?}"),
                })
            }
            _ => {}
        }
        if Instant::now() > end {
            drop(w);
            return Err(format!(
                "the scripted task did not land in {} s ({})",
                limit.as_secs(),
                timeout_report(d, task)
            ));
        }
        drop(w);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Where the scripted task stands: state, step, its open batch with phase, round and note, what
/// the broker says it waits for, and the newest progress note.
fn timeout_report(d: &Arc<Daemon>, task: TaskId) -> String {
    let (state, step, activity) = match d.world() {
        Ok(w) => {
            w.tasks
                .get(&task)
                .map_or(("missing".to_string(), String::new(), String::new()), |t| {
                    (
                        format!("{:?}", t.state),
                        format!("{:?}", t.step),
                        format!("{:?}", t.activity),
                    )
                })
        }
        Err(e) => (format!("unreadable: {e}"), String::new(), String::new()),
    };
    let batch = d
        .store
        .batches(None, 50)
        .unwrap_or_default()
        .into_iter()
        .find(|b| {
            b.finished_at.is_none() && b.tasks.split(',').any(|t| t.trim() == task.0.to_string())
        });
    let note = batch
        .as_ref()
        .and_then(|b| crate::batch_progress::note_of(b.id))
        .map(|n| format!("{} (step {})", n.detail, n.step));
    describe_wait(
        &state,
        &step,
        &activity,
        batch
            .as_ref()
            .map(|b| (b.id, b.phase.as_str(), b.round, b.note.as_str())),
        d.broker.explain_task(task).as_deref(),
        note.as_deref(),
    )
}

/// The words of a timeout: every part is named, and "none" says it is absent.
pub fn describe_wait(
    state: &str,
    step: &str,
    activity: &str,
    batch: Option<(u64, &str, u64, &str)>,
    wait: Option<&str>,
    note: Option<&str>,
) -> String {
    let batch = batch.map_or("batch: none open".to_string(), |(id, phase, round, n)| {
        format!("batch: #{id}, phase {phase}, round {round}, note \"{n}\"")
    });
    format!(
        "it is {state}; step {step}, activity {activity}; {batch}; wait: {}; newest note: {}",
        wait.unwrap_or("none"),
        note.unwrap_or("none")
    )
}
