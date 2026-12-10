// SPDX-License-Identifier: GPL-3.0-or-later

//! Extension notices (s1752, decision 1742): a line in the owner's notification bar that only
//! the project understands, with one button.
//!
//! An approved extension on the base branch that provides `notice:<name>` is asked
//! `notice.check` every five minutes, and right after a `command` schedule of its project
//! finishes. While the answer says `show: true` the alert `notice:<project>/<name>` is open and
//! the banner carries the action; the owner's click runs `notice.act` (`POST
//! /notices/<project>/<name>/act`) on the coordinator, and the check runs again at once.
//!
//! A check that fails keeps the previous answer; three failures in a row raise one alert. A
//! provider the owner has not approved runs nothing and raises one alert with the approve
//! command. Checks run on their own threads, one at a time per project, never on the tick.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::ProjectId;
use mason_landing::git;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often each project's notices are checked.
pub const INTERVAL_MS: u64 = 5 * 60_000;
/// Consecutive failed checks before the alert.
pub const FAILS_BEFORE_ALERT: u32 = 3;
/// The longest banner line.
pub const TEXT_MAX: usize = 80;
const PREFIX: &str = "notice:";

/// What the last good `notice.check` said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub show: bool,
    pub text: String,
    pub detail: String,
    pub action_label: String,
}

#[derive(Clone, Debug, Default)]
struct Failing {
    count: u32,
    error: String,
    log: String,
}

#[derive(Default)]
struct Inner {
    /// `(project, name)` -> the last answer.
    answers: BTreeMap<(String, String), Answer>,
    failing: BTreeMap<(String, String), Failing>,
    /// `(project, extension)` -> the approve command's message.
    unapproved: BTreeMap<(String, String), String>,
    /// Project -> when it was last checked.
    last: BTreeMap<String, u64>,
    /// Projects with a check queued or running on a thread.
    queued: BTreeSet<String>,
    locks: BTreeMap<String, Arc<Mutex<()>>>,
}

/// One daemon's notices.
#[derive(Default)]
pub struct Notices(Mutex<Inner>);

impl Notices {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The notices a project's base tip provides: `(name, extension folder)`.
fn provided(p: &ProjectCfg) -> Vec<(String, String)> {
    let Ok(sha) = git::rev_parse(&p.path, &p.base_ref()) else {
        return vec![];
    };
    let mut out = vec![];
    for e in &crate::plugins::scan_commit(&p.path, &sha).extensions {
        if let Ok(m) = &e.manifest {
            for x in &m.extras {
                if let Some(n) = x.strip_prefix(PREFIX) {
                    out.push((n.to_string(), e.dir.clone()));
                }
            }
        }
    }
    out
}

fn cut(s: &str) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TEXT_MAX {
        line
    } else {
        let head: String = line.chars().take(TEXT_MAX - 1).collect();
        format!("{}…", head.trim_end())
    }
}

/// Read a `notice.check` answer.
pub fn parse_answer(v: &Value) -> Result<Answer, String> {
    mason_plugins::rpc::check_notice(v)?;
    let show = v["show"].as_bool().unwrap_or(false);
    let text = v["text"].as_str().unwrap_or("").trim();
    Ok(Answer {
        show,
        text: cut(text),
        detail: v["detail"].as_str().unwrap_or("").trim().to_string(),
        action_label: cut(v["action_label"].as_str().unwrap_or("")),
    })
}

fn params(p: &ProjectCfg) -> Value {
    json!({"project": p.id, "project_dir": p.path.to_string_lossy()})
}

fn call_check(p: &ProjectCfg, name: &str) -> Result<Answer, String> {
    crate::plugins::with_provider(p, &format!("{PREFIX}{name}"), |plugin| {
        let v = plugin
            .call("notice.check", &params(p), Duration::from_secs(60))
            .map_err(|e| format!("notice `{name}`: {e}"))?;
        parse_answer(&v).map_err(|e| format!("notice `{name}`: {e}"))
    })
}

/// Check every notice of the project now, and wait for it. Tests and the act endpoint call
/// this; the timer and the schedules go through [`request`].
pub fn check_now(d: &Daemon, pid: ProjectId) {
    check_quietly(d, pid);
    d.poke();
}

fn check_quietly(d: &Daemon, pid: ProjectId) {
    let Some(p) = d.project(pid) else { return };
    let lock = d
        .notices
        .lock()
        .locks
        .entry(p.id.clone())
        .or_default()
        .clone();
    let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
    d.notices.lock().queued.remove(&p.id);
    let wanted = if p.config_dir.as_os_str().is_empty() {
        vec![]
    } else {
        provided(p)
    };
    let mut results = vec![];
    for (name, ext) in &wanted {
        results.push((name.clone(), ext.clone(), call_check(p, name)));
    }
    let mut g = d.notices.lock();
    g.last.insert(p.id.clone(), now_ms());
    // What the base tip no longer provides is gone, with its alerts.
    let keep: BTreeSet<&String> = wanted.iter().map(|w| &w.0).collect();
    let keep_ext: BTreeSet<&String> = wanted.iter().map(|w| &w.1).collect();
    let mine = |k: &(String, String)| k.0 == p.id;
    g.answers.retain(|k, _| !mine(k) || keep.contains(&k.1));
    g.failing.retain(|k, _| !mine(k) || keep.contains(&k.1));
    g.unapproved
        .retain(|k, _| !mine(k) || keep_ext.contains(&k.1));
    for (name, ext, r) in results {
        let key = (p.id.clone(), name.clone());
        match r {
            Ok(a) => {
                g.unapproved.remove(&(p.id.clone(), ext));
                g.failing.remove(&key);
                g.answers.insert(key, a);
            }
            Err(e) if e.contains("needs approval") => {
                let msg = e
                    .split_once("needs approval")
                    .map(|(_, rest)| format!("needs approval{rest}"))
                    .unwrap_or(e);
                g.failing.remove(&key);
                g.unapproved.insert((p.id.clone(), ext), msg);
            }
            Err(e) => {
                g.unapproved.remove(&(p.id.clone(), ext.clone()));
                let f = g.failing.entry(key).or_default();
                f.count += 1;
                f.error = e.lines().next().unwrap_or("").to_string();
                f.log = p
                    .config_dir
                    .join("plugin-logs")
                    .join(format!("{}-{ext}.log", p.id))
                    .display()
                    .to_string();
            }
        }
    }
}

/// Queue a check of the project on its own thread (a no-op while one is already queued).
pub fn request(d: &Arc<Daemon>, project: &str) {
    let Some(pid) = d.project_id_by_name(project) else {
        return;
    };
    if !d.notices.lock().queued.insert(project.to_string()) {
        return;
    }
    let weak = Arc::downgrade(d);
    let spawned = std::thread::Builder::new()
        .name(format!("notice-{project}"))
        .spawn(move || {
            if let Some(d) = weak.upgrade() {
                check_now(&d, pid);
            }
        });
    if spawned.is_err() {
        d.notices.lock().queued.remove(project);
    }
}

/// Queue a check of every project whose last one is older than [`INTERVAL_MS`].
pub fn tick(d: &Arc<Daemon>) {
    let now = now_ms();
    for p in d.projects().values() {
        let due = d
            .notices
            .lock()
            .last
            .get(&p.id)
            .is_none_or(|t| now.saturating_sub(*t) >= INTERVAL_MS);
        if due {
            request(d, &p.id);
        }
    }
}

/// The loop that calls [`tick`].
pub fn spawn(d: &Arc<Daemon>) {
    let every = d.cfg.sweep_interval.min(Duration::from_secs(30));
    crate::bg::spawn_loop(d, "notices", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        // Sleep first: the definitions are still loading at start, and a test's daemon (whose
        // sweep interval is long) leaves the checks to its own calls.
        drop(d);
        crate::bg::sleep(every);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        tick(&d);
        true
    });
}

/// The last answer of `<project>/<name>`.
pub fn answer(d: &Daemon, project: &str, name: &str) -> Option<Answer> {
    d.notices
        .lock()
        .answers
        .get(&(project.to_string(), name.to_string()))
        .cloned()
}

/// Every notice with its last answer, for `mason notice list`.
pub fn list_json(d: &Daemon, project: &str) -> Value {
    let g = d.notices.lock();
    let rows: Vec<Value> = g
        .answers
        .iter()
        .filter(|(k, _)| project.is_empty() || k.0 == project)
        .map(|((p, n), a)| {
            json!({
                "project": p, "name": n, "showing": a.show, "text": a.text,
                "detail": a.detail, "action_label": a.action_label,
                "failing": g.failing.get(&(p.clone(), n.clone())).map_or(0, |f| f.count),
            })
        })
        .collect();
    json!({"notices": rows})
}

/// The alerts: one per notice that shows, per provider that needs approval, per notice whose
/// checks failed three times in a row.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let live: BTreeSet<String> = d.projects().values().map(|p| p.id.clone()).collect();
    let g = d.notices.lock();
    let mut out = vec![];
    for ((p, n), a) in &g.answers {
        if a.show && live.contains(p) {
            out.push((format!("notice:{p}/{n}"), "notice".into(), a.text.clone()));
        }
    }
    for ((p, n), f) in &g.failing {
        if f.count >= FAILS_BEFORE_ALERT && live.contains(p) {
            out.push((
                format!("notice-failed:{p}/{n}"),
                "failed".into(),
                format!(
                    "{p}: the notice `{n}` has failed {} checks in a row: {}. Log: {}",
                    f.count, f.error, f.log
                ),
            ));
        }
    }
    for ((p, ext), why) in &g.unapproved {
        if live.contains(p) {
            out.push((
                format!("notice-approval:{p}/{ext}"),
                "needs_you".into(),
                format!("{p}: extension `{ext}` provides a notice and {why}"),
            ));
        }
    }
    // Task 2192: the preferred account bills extra while another is free (one per stretch).
    for (preferred, text) in d
        .routing_alerts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open()
    {
        out.push((
            format!("routing-extra:{preferred}"),
            "needs_you".into(),
            text,
        ));
    }
    out
}

/// Run the button of `<project>/<name>`: `notice.act`, then a check at once. `Err` is
/// `(http status, message)`.
pub fn act(d: &Daemon, project: &str, name: &str) -> Result<Value, (u16, String)> {
    let Some(pid) = d.project_id_by_name(project) else {
        return Err((404, format!("no project `{project}`")));
    };
    let Some(p) = d.project(pid) else {
        return Err((404, format!("no project `{project}`")));
    };
    let r = crate::plugins::with_provider(p, &format!("{PREFIX}{name}"), |plugin| {
        plugin
            .call("notice.act", &params(p), Duration::from_secs(60))
            .map_err(|e| format!("notice `{name}`: {e}"))
    });
    let v = match r {
        Ok(v) => v,
        Err(e) if e.contains("no extension on") => return Err((404, e)),
        Err(e) => return Err((502, e)),
    };
    check_now(d, pid);
    Ok(json!({
        "ok": v["ok"].as_bool().unwrap_or(false),
        "message": v["message"].as_str().unwrap_or(""),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read_and_cut() {
        let a = parse_answer(&json!({"show": true, "text": "x".repeat(200)})).unwrap();
        assert_eq!(a.text.chars().count(), TEXT_MAX);
        assert!(parse_answer(&json!({"text": "a"})).is_err());
        assert!(parse_answer(&json!({"show": true})).is_err());
        assert!(parse_answer(&json!({"show": false})).is_ok());
        assert!(parse_answer(&json!({"show": false, "text": 3})).is_err());
    }
}
