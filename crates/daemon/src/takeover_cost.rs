// SPDX-License-Identifier: GPL-3.0-or-later

//! What each masond takeover costs the work in flight (#2088): one row per takeover in the
//! store (`takeovers`), shown by `mason update --history` and `--show`, and on the monitor's
//! update panel.
//!
//! The old daemon keeps what it sees while it drains in a [`Pending`] (the checks and suites it
//! waited for, those held at the door and for how long, what it abandoned) and writes the row
//! just before the exec ([`exec`]). The new daemon marks the row served ([`served`], or adds a
//! `stopped` row after a stop on purpose and a `crash` row for a restart nobody asked for), and
//! for [`WINDOW_MS`] after that adds what it
//! sees to the latest row ([`record`]): agent runs recovered and how long their contract socket
//! was down, `run_check` calls answered as replays or as new calls that folded the base, agent
//! tool calls that found the controller away, landing batches reopened or abandoned, and step
//! hosts lost. All of it is counted here, apart from the logic of the takeover itself: the
//! callers make one call each.
//!
//! The pure parts take the time as an argument, so a test runs them on a fake clock.

use crate::daemon::{now_ms, Daemon};
use mason_store::{Store, TakeoverRow};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// How long after it serves the new daemon keeps adding to the takeover's row: 15 minutes.
pub const WINDOW_MS: u64 = 15 * 60 * 1000;

/// A check or suite held at the door of a draining takeover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub what: String,
    pub task: u64,
    pub held_ms: u64,
    /// It was still held when the daemon exec'd (what it waited for, it did not get).
    pub still_held: bool,
}

/// An agent run the new daemon found again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovered {
    pub task: u64,
    pub run: u64,
    /// How long its contract socket was down; `None` after a crash, when nobody knows.
    pub socket_down_ms: Option<u64>,
}

/// Agent tool calls that found the controller away, reported by `mason-mcp` at its next
/// successful connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolErrors {
    pub task: u64,
    pub calls: u64,
    pub down_ms: u64,
}

/// A landing batch the new daemon reopened or abandoned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchNote {
    pub batch: u64,
    /// `reopened` or `abandoned`.
    pub outcome: String,
    pub reason: String,
}

/// The detail of one takeover: the body of its row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    pub drain_start_ms: u64,
    pub drain_end_ms: u64,
    pub hit_cap: bool,
    /// The owner chose "Update now" while it waited.
    pub owner_now: bool,
    /// When the old daemon exec'd (0 for a crash or a stop).
    pub exec_ms: u64,
    /// Checks, suites and batches the drain waited for (by name, once each).
    pub waited: Vec<String>,
    /// What it gave up on and abandoned.
    pub abandoned: Vec<String>,
    pub held: Vec<Held>,
    pub recovered: Vec<Recovered>,
    pub replays: u64,
    pub new_calls: u64,
    pub folds: u64,
    pub tool_errors: Vec<ToolErrors>,
    pub batches: Vec<BatchNote>,
    pub hosts_lost: u64,
    /// Suite runs the new daemon cancelled instead of reattaching to.
    pub runs_discarded: u64,
    /// Suite runs the new daemon reattached to (or took the finished result of).
    pub runs_kept: u64,
    /// Why each discarded run was discarded, as `<run>: <reason>`: another tree, the command, or
    /// a batch assembled again.
    pub discarded_why: Vec<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect()
}

fn arr<T>(v: &Value, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.as_array().into_iter().flatten().map(f).collect()
}

impl Cost {
    pub fn to_json(&self) -> Value {
        json!({
            "drain_start_ms": self.drain_start_ms, "drain_end_ms": self.drain_end_ms,
            "hit_cap": self.hit_cap, "owner_now": self.owner_now, "exec_ms": self.exec_ms,
            "waited": self.waited, "abandoned": self.abandoned,
            "held": self.held.iter().map(|h| json!({"what": h.what, "task": h.task, "held_ms": h.held_ms, "still_held": h.still_held})).collect::<Vec<_>>(),
            "recovered": self.recovered.iter().map(|r| json!({"task": r.task, "run": r.run, "socket_down_ms": r.socket_down_ms})).collect::<Vec<_>>(),
            "replays": self.replays, "new_calls": self.new_calls, "folds": self.folds,
            "tool_errors": self.tool_errors.iter().map(|t| json!({"task": t.task, "calls": t.calls, "down_ms": t.down_ms})).collect::<Vec<_>>(),
            "batches": self.batches.iter().map(|b| json!({"batch": b.batch, "outcome": b.outcome, "reason": b.reason})).collect::<Vec<_>>(),
            "hosts_lost": self.hosts_lost,
            "runs_discarded": self.runs_discarded, "runs_kept": self.runs_kept,
            "discarded_why": self.discarded_why,
        })
    }

    pub fn from_json(v: &Value) -> Cost {
        let u = |k: &str| v[k].as_u64().unwrap_or(0);
        Cost {
            drain_start_ms: u("drain_start_ms"),
            drain_end_ms: u("drain_end_ms"),
            hit_cap: v["hit_cap"].as_bool().unwrap_or(false),
            owner_now: v["owner_now"].as_bool().unwrap_or(false),
            exec_ms: u("exec_ms"),
            waited: strs(&v["waited"]),
            abandoned: strs(&v["abandoned"]),
            held: arr(&v["held"], |h| Held {
                what: h["what"].as_str().unwrap_or("").into(),
                task: h["task"].as_u64().unwrap_or(0),
                held_ms: h["held_ms"].as_u64().unwrap_or(0),
                still_held: h["still_held"].as_bool().unwrap_or(false),
            }),
            recovered: arr(&v["recovered"], |r| Recovered {
                task: r["task"].as_u64().unwrap_or(0),
                run: r["run"].as_u64().unwrap_or(0),
                socket_down_ms: r["socket_down_ms"].as_u64(),
            }),
            replays: u("replays"),
            new_calls: u("new_calls"),
            folds: u("folds"),
            tool_errors: arr(&v["tool_errors"], |t| ToolErrors {
                task: t["task"].as_u64().unwrap_or(0),
                calls: t["calls"].as_u64().unwrap_or(0),
                down_ms: t["down_ms"].as_u64().unwrap_or(0),
            }),
            batches: arr(&v["batches"], |b| BatchNote {
                batch: b["batch"].as_u64().unwrap_or(0),
                outcome: b["outcome"].as_str().unwrap_or("").into(),
                reason: b["reason"].as_str().unwrap_or("").into(),
            }),
            hosts_lost: u("hosts_lost"),
            runs_discarded: u("runs_discarded"),
            runs_kept: u("runs_kept"),
            discarded_why: strs(&v["discarded_why"]),
        }
    }

    pub fn held_total_ms(&self) -> u64 {
        self.held.iter().map(|h| h.held_ms).sum()
    }

    pub fn tool_error_calls(&self) -> u64 {
        self.tool_errors.iter().map(|t| t.calls).sum()
    }

    fn batches_of(&self, outcome: &str) -> usize {
        self.batches.iter().filter(|b| b.outcome == outcome).count()
    }

    /// The longest a recovered run's contract socket was down.
    fn socket_down_max_ms(&self) -> Option<u64> {
        self.recovered.iter().filter_map(|r| r.socket_down_ms).max()
    }

    /// The totals, on one line.
    pub fn totals(&self) -> String {
        let mut s = format!(
            "drain {}{}; waited for {}, held {} at the door ({}), abandoned {}; recovered {} agent run(s){}; run_check {} replayed, {} new, {} folded the base; {} tool call(s) failed; batches {} reopened, {} abandoned; {} step host(s) lost; {} suite run(s) discarded, {} kept",
            secs(self.drain_end_ms.saturating_sub(self.drain_start_ms)),
            if self.hit_cap {
                " (hit the wait cap)"
            } else if self.owner_now {
                " (cut short by Update now)"
            } else {
                ""
            },
            self.waited.len(),
            self.held.len(),
            secs(self.held_total_ms()),
            self.abandoned.len(),
            self.recovered.len(),
            self.socket_down_max_ms()
                .map(|m| format!(", socket down up to {}", secs(m)))
                .unwrap_or_default(),
            self.replays,
            self.new_calls,
            self.folds,
            self.tool_error_calls(),
            self.batches_of("reopened"),
            self.batches_of("abandoned"),
            self.hosts_lost,
            self.runs_discarded,
            self.runs_kept,
        );
        if self.drain_start_ms == 0 {
            s = s.replacen("drain 0s; ", "no drain; ", 1);
        }
        if !self.discarded_why.is_empty() {
            s.push_str(&format!(
                "; discarded because: {}",
                self.discarded_why.join(", ")
            ));
        }
        s
    }

    /// The sentence for the monitor's update panel.
    pub fn panel_sentence(&self, row: &TakeoverRow) -> String {
        format!(
            "Last takeover ({} {}): {}.",
            row.kind,
            short(&row.to_sha),
            self.totals()
        )
    }
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(8)]
}

fn secs(ms: u64) -> String {
    if ms < 10_000 {
        format!("{}.{}s", ms / 1000, ms % 1000 / 100)
    } else {
        format!("{}s", ms / 1000)
    }
}

/// One line of `mason update --history`.
pub fn history_line(row: &TakeoverRow) -> String {
    let c = Cost::from_json(&serde_json::from_str(&row.body).unwrap_or(Value::Null));
    format!(
        "#{} {} {:<8} {} -> {}{}: {}",
        row.id,
        crate::update::clock_at(row.at_ms),
        row.kind,
        if row.from_sha.is_empty() {
            "?".into()
        } else {
            short(&row.from_sha).to_string()
        },
        short(&row.to_sha),
        if row.served_ms == 0 {
            " (not served)"
        } else {
            ""
        },
        c.totals()
    )
}

/// The downtime promised when no takeover has been served yet.
const DEFAULT_DOWNTIME_MS: u64 = 30_000;
const MIN_DOWNTIME_MS: u64 = 10_000;
const MAX_DOWNTIME_MS: u64 = 300_000;

/// How long a planned restart is expected to take: the median of `served_ms - at_ms` of the last
/// ten served takeovers, rounded up to 5 s and kept within 10 s to 5 min; 30 s with no history.
pub fn expected_downtime_ms(rows: &[TakeoverRow]) -> u64 {
    let mut served: Vec<&TakeoverRow> = rows.iter().filter(|r| r.served_ms > r.at_ms).collect();
    served.sort_by_key(|r| std::cmp::Reverse(r.at_ms));
    served.truncate(10);
    let mut took: Vec<u64> = served.iter().map(|r| r.served_ms - r.at_ms).collect();
    if took.is_empty() {
        return DEFAULT_DOWNTIME_MS;
    }
    took.sort_unstable();
    let median = took[took.len() / 2];
    (median.div_ceil(5_000) * 5_000).clamp(MIN_DOWNTIME_MS, MAX_DOWNTIME_MS)
}

/// The detail of `mason update --show <n>`.
pub fn detail_lines(row: &TakeoverRow) -> Vec<String> {
    let c = Cost::from_json(&serde_json::from_str(&row.body).unwrap_or(Value::Null));
    let mut out = vec![
        format!(
            "takeover #{}: {} {} -> {}",
            row.id,
            row.kind,
            if row.from_sha.is_empty() {
                "?"
            } else {
                &row.from_sha
            },
            row.to_sha
        ),
        format!(
            "  at {} ms; new daemon served at {} ms",
            row.at_ms, row.served_ms
        ),
        format!("  totals: {}", c.totals()),
    ];
    let list = |out: &mut Vec<String>, head: &str, items: Vec<String>| {
        out.push(format!("  {head}: {}", items.len()));
        out.extend(items.into_iter().map(|i| format!("    {i}")));
    };
    list(&mut out, "waited for", c.waited.clone());
    list(
        &mut out,
        "held at the door",
        c.held
            .iter()
            .map(|h| {
                format!(
                    "{} (task #{}) {}{}",
                    h.what,
                    h.task,
                    secs(h.held_ms),
                    if h.still_held {
                        ", still held at the exec"
                    } else {
                        ""
                    }
                )
            })
            .collect(),
    );
    list(&mut out, "abandoned", c.abandoned.clone());
    list(
        &mut out,
        "agent runs recovered",
        c.recovered
            .iter()
            .map(|r| {
                format!(
                    "task #{} run {}: socket down {}",
                    r.task,
                    r.run,
                    r.socket_down_ms.map_or("?".into(), secs)
                )
            })
            .collect(),
    );
    out.push(format!(
        "  run_check: {} replayed, {} new, {} folded the base",
        c.replays, c.new_calls, c.folds
    ));
    list(
        &mut out,
        "agent tool calls answered `pipeline controller unavailable`",
        c.tool_errors
            .iter()
            .map(|t| {
                format!(
                    "task #{}: {} call(s), controller away {}",
                    t.task,
                    t.calls,
                    secs(t.down_ms)
                )
            })
            .collect(),
    );
    list(
        &mut out,
        "landing batches",
        c.batches
            .iter()
            .map(|b| format!("#{} {}: {}", b.batch, b.outcome, b.reason))
            .collect(),
    );
    out.push(format!("  step hosts lost: {}", c.hosts_lost));
    out.push(format!(
        "  suite runs discarded: {}, kept: {}",
        c.runs_discarded, c.runs_kept
    ));
    out.extend(c.discarded_why.iter().map(|w| format!("    {w}")));
    out
}

// ---- the old daemon: what the drain sees -------------------------------------------------

/// What the old daemon has seen since a drain began; written as the row at the exec.
#[derive(Debug, Default)]
pub struct Pending {
    active: bool,
    kind: String,
    cost: Cost,
    /// Checks and suites at their door now: token -> (what, task, since).
    waiting: BTreeMap<u64, (String, u64, u64)>,
    next: u64,
}

/// `planned`, `urgent` or `owner`, from how the update was asked for.
pub fn kind_of(planned: bool, urgent: bool, auto: bool) -> &'static str {
    if urgent {
        "urgent"
    } else if planned || auto {
        "planned"
    } else {
        "owner"
    }
}

/// The part of a wait line that names the check, without its changing detail.
fn name_of(line: &str) -> &str {
    line.split(" (").next().unwrap_or(line)
}

impl Pending {
    /// How the takeover was asked for (`planned`, `urgent`, `owner`).
    pub fn set_kind(&mut self, kind: &str) {
        self.kind = kind.into();
    }

    pub fn drain_start(&mut self, now: u64) {
        self.active = true;
        self.cost = Cost {
            drain_start_ms: now,
            ..Default::default()
        };
        self.waiting.clear();
    }

    /// The lines the drain waits for now; each name once.
    pub fn saw(&mut self, lines: &[String]) {
        for l in lines {
            let n = name_of(l).to_string();
            if !self.cost.waited.contains(&n) {
                self.cost.waited.push(n);
            }
        }
    }

    /// The drain ends: `hit_cap` or `owner_now` with what it abandons, or neither.
    pub fn drain_end(&mut self, now: u64, hit_cap: bool, owner_now: bool, abandons: &[String]) {
        self.cost.drain_end_ms = now;
        self.cost.hit_cap = hit_cap;
        self.cost.owner_now = owner_now;
        self.cost.abandoned = abandons.iter().map(|l| name_of(l).to_string()).collect();
    }

    /// A check or suite reaches the door; `None` when no takeover drains.
    pub fn door_enter(&mut self, what: &str, task: u64, now: u64) -> Option<u64> {
        if !self.active {
            return None;
        }
        self.next += 1;
        self.waiting.insert(self.next, (what.into(), task, now));
        Some(self.next)
    }

    /// It leaves the door; `held_ms` is how long it waited if it did.
    pub fn door_leave(&mut self, token: u64, held_ms: Option<u64>) {
        let Some((what, task, _)) = self.waiting.remove(&token) else {
            return;
        };
        if let Some(held_ms) = held_ms.filter(|m| *m > 0) {
            self.cost.held.push(Held {
                what,
                task,
                held_ms,
                still_held: false,
            });
        }
    }

    /// The cost as the old daemon leaves it at `now`: what still waits at the door is held for
    /// the time it has waited.
    pub fn into_cost(mut self, now: u64) -> Cost {
        for (what, task, since) in std::mem::take(&mut self.waiting).into_values() {
            let held_ms = now.saturating_sub(since);
            // One that only just arrived is not held by the takeover.
            if held_ms > 0 {
                self.cost.held.push(Held {
                    what,
                    task,
                    held_ms,
                    still_held: true,
                });
            }
        }
        self.cost.exec_ms = now;
        self.cost
    }
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn pending<T>(f: impl FnOnce(&mut Pending) -> T) -> T {
    let mut g = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Pending::default))
}

/// How the takeover being prepared was asked for.
pub fn set_kind(kind: &str) {
    pending(|p| p.kind = kind.into());
}

pub fn drain_start() {
    pending(|p| p.drain_start(now_ms()));
}

pub fn drain_saw(lines: &[String]) {
    pending(|p| p.saw(lines));
}

pub fn drain_end(hit_cap: bool, owner_now: bool, abandons: &[String]) {
    pending(|p| p.drain_end(now_ms(), hit_cap, owner_now, abandons));
}

/// A check or suite reaches its door: the token to give [`door_leave`].
pub fn door_enter(what: &str, task: u64) -> Option<u64> {
    pending(|p| p.door_enter(what, task, now_ms()))
}

pub fn door_leave(token: Option<u64>, held_ms: Option<u64>) {
    if let Some(t) = token {
        pending(|p| p.door_leave(t, held_ms));
    }
}

/// The takeover failed or was given up: forget what was seen.
pub fn abort() {
    pending(|p| *p = Pending::default());
}

/// Write the row at the exec: `to` is the new runtime.
pub fn exec(d: &Daemon, to: &str) {
    let p = std::mem::take(&mut *PENDING.lock().unwrap_or_else(|e| e.into_inner()));
    exec_at(
        &d.store,
        p.unwrap_or_default(),
        d.cfg.runtime_sha.as_deref().unwrap_or(""),
        to,
        now_ms(),
    );
}

/// Write the row for what `p` saw, `from` one runtime `to` another, at `now`; its id.
pub fn exec_at(store: &Store, p: Pending, from: &str, to: &str, now: u64) -> Option<u64> {
    let kind = if p.kind.is_empty() {
        "planned"
    } else {
        &p.kind
    }
    .to_string();
    let cost = p.into_cost(now);
    store
        .add_takeover(now, from, to, &kind, 0, &cost.to_json().to_string())
        .ok()
}

// ---- the new daemon: what it sees after it serves --------------------------------------

/// The new daemon starts serving. `previous` is the kind of the health row before this
/// start: a `planned` one means a takeover wrote the row to complete; a `stopped` one means the
/// last daemon was told to stop; anything else but no row at all is a crash restart. Neither of
/// the last two has a drain to show.
pub fn served(d: &Daemon, previous: Option<&str>) {
    let to = d.cfg.runtime_sha.clone().unwrap_or_default();
    served_at(&d.store, &to, previous, now_ms());
}

pub fn served_at(store: &Store, to: &str, previous: Option<&str>, now: u64) {
    let _g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    match previous {
        Some("planned") => {
            let open = store
                .takeovers(1)
                .unwrap_or_default()
                .into_iter()
                .find(|r| r.served_ms == 0 && (r.to_sha == to || to.is_empty()));
            if let Some(r) = open {
                let _ = store.update_takeover(r.id, now, &r.body);
            }
        }
        Some(before) => {
            let kind = if before == "stopped" {
                "stopped"
            } else {
                "crash"
            };
            let _ = store.add_takeover(
                now,
                "",
                to,
                kind,
                now,
                &Cost::default().to_json().to_string(),
            );
        }
        None => {}
    }
}

/// Serialises read-modify-write of a row.
static STORE: Mutex<()> = Mutex::new(());

/// Add what the new daemon saw to the latest takeover, if one served in the last
/// [`WINDOW_MS`].
pub fn record(d: &Daemon, f: impl FnOnce(&mut Cost, &TakeoverRow)) {
    record_at(&d.store, now_ms(), f);
}

pub fn record_at(store: &Store, now: u64, f: impl FnOnce(&mut Cost, &TakeoverRow)) -> bool {
    let _g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(row) = store.takeovers(1).ok().and_then(|v| v.into_iter().next()) else {
        return false;
    };
    if row.served_ms == 0 || now >= row.served_ms + WINDOW_MS {
        return false;
    }
    let mut c = Cost::from_json(&serde_json::from_str(&row.body).unwrap_or(Value::Null));
    f(&mut c, &row);
    store
        .update_takeover(row.id, row.served_ms, &c.to_json().to_string())
        .is_ok()
}

/// An agent run found again whose contract socket was served at `socket_up_ms`.
pub fn recovered(d: &Daemon, task: u64, run: u64, socket_up_ms: u64) {
    record(d, |c, row| {
        c.recovered.push(Recovered {
            task,
            run,
            socket_down_ms: (c.exec_ms > 0).then(|| socket_up_ms.saturating_sub(c.exec_ms)),
        });
        let _ = row;
    });
}

/// A `run_check` call answered as a replay of the one before (`true`) or as a new call.
pub fn check_call(d: &Daemon, replay: bool) {
    record(d, |c, _| {
        if replay {
            c.replays += 1;
        } else {
            c.new_calls += 1;
        }
    });
}

/// A new `run_check` call merged the base.
pub fn check_fold(d: &Daemon) {
    record(d, |c, _| c.folds += 1);
}

/// `mason-mcp` of `task`'s agent found the controller away for `calls` calls.
pub fn tool_errors(d: &Daemon, task: u64, calls: u64, down_ms: u64) {
    record(d, |c, _| {
        c.tool_errors.push(ToolErrors {
            task,
            calls,
            down_ms,
        })
    });
}

/// A landing batch reopened or abandoned by the new daemon.
pub fn batch(d: &Daemon, batch: u64, outcome: &str, reason: &str) {
    record(d, |c, _| {
        c.batches.push(BatchNote {
            batch,
            outcome: outcome.into(),
            reason: reason.into(),
        })
    });
}

/// Suite runs given up after a restart, each with why, and `kept` runs kept.
pub fn suite_runs(d: &Daemon, discarded: Vec<String>, kept: u64) {
    record(d, |c, _| {
        c.runs_discarded += discarded.len() as u64;
        c.discarded_why.extend(discarded);
        c.runs_kept += kept;
    });
}

pub fn host_lost(d: &Daemon) {
    record(d, |c, _| c.hosts_lost += 1);
}

fn row_json(row: &TakeoverRow) -> Value {
    json!({
        "id": row.id, "at_ms": row.at_ms, "from": row.from_sha, "to": row.to_sha,
        "kind": row.kind, "served_ms": row.served_ms,
        "line": history_line(row), "lines": detail_lines(row),
        "cost": serde_json::from_str::<Value>(&row.body).unwrap_or(Value::Null),
    })
}

/// `GET /update/takeovers`: the latest takeovers, newest first.
pub fn history_json(d: &Daemon, limit: usize) -> Value {
    let rows = d.store.takeovers(limit).unwrap_or_default();
    json!({"takeovers": rows.iter().map(row_json).collect::<Vec<_>>()})
}

/// `GET /update/takeovers/{id}`.
pub fn show_json(d: &Daemon, id: u64) -> Option<Value> {
    d.store.takeover(id).ok().flatten().map(|r| row_json(&r))
}

/// The sentence on the update panel: the latest takeover's totals.
pub fn panel_sentence(d: &Daemon) -> Option<String> {
    let row = d.store.takeovers(1).ok()?.into_iter().next()?;
    let c = Cost::from_json(&serde_json::from_str(&row.body).unwrap_or(Value::Null));
    Some(c.panel_sentence(&row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path().join("s.db")).unwrap();
        (dir, s)
    }

    fn served_row(id: u64, at: u64, took: u64) -> TakeoverRow {
        TakeoverRow {
            id,
            at_ms: at,
            from_sha: String::new(),
            to_sha: String::new(),
            kind: "planned".into(),
            served_ms: at + took,
            body: String::new(),
        }
    }

    #[test]
    fn expected_downtime_is_the_median_of_recent_takeovers() {
        // Twelve takeovers: the two oldest (huge) fall outside the last ten.
        let mut rows = vec![served_row(1, 1, 200_000), served_row(2, 2, 200_000)];
        for (i, t) in [
            12_000u64, 14_000, 16_000, 18_000, 20_000, 22_000, 24_000, 26_000, 28_000, 31_000,
        ]
        .iter()
        .enumerate()
        {
            rows.push(served_row(10 + i as u64, 1_000 + i as u64, *t));
        }
        // Sorted: 12..31 s; the sixth (index 5) is 22 s, rounded up to 25 s.
        assert_eq!(expected_downtime_ms(&rows), 25_000);
        // A takeover not served yet does not count.
        rows.push(TakeoverRow {
            served_ms: 0,
            ..served_row(99, 99_999, 0)
        });
        assert_eq!(expected_downtime_ms(&rows), 25_000);
    }

    #[test]
    fn expected_downtime_defaults_with_no_history() {
        assert_eq!(expected_downtime_ms(&[]), 30_000);
        let unserved = TakeoverRow {
            served_ms: 0,
            ..served_row(1, 5, 0)
        };
        assert_eq!(expected_downtime_ms(&[unserved]), 30_000);
    }

    #[test]
    fn expected_downtime_is_clamped() {
        assert_eq!(expected_downtime_ms(&[served_row(1, 0, 1_000)]), 10_000);
        assert_eq!(
            expected_downtime_ms(&[served_row(1, 0, 3_600_000)]),
            300_000
        );
    }

    #[test]
    fn a_drain_holding_two_checks_records_both_with_their_fake_clock_time() {
        let mut p = Pending::default();
        p.drain_start(1_000);
        let a = p.door_enter("#7 check", 7, 1_500).unwrap();
        let b = p.door_enter("suite unit", 8, 2_000).unwrap();
        p.door_leave(a, Some(4_000));
        p.drain_end(9_000, false, false, &[]);
        // b is still at its door when the daemon exec's.
        let _ = b;
        let c = p.into_cost(12_000);
        assert_eq!(c.held.len(), 2);
        assert_eq!((c.held[0].task, c.held[0].held_ms), (7, 4_000));
        assert_eq!((c.held[1].task, c.held[1].held_ms), (8, 10_000));
        assert!(c.held[1].still_held);
        assert_eq!(c.drain_end_ms - c.drain_start_ms, 8_000);
    }

    #[test]
    fn no_door_is_kept_while_nothing_drains() {
        let mut p = Pending::default();
        assert_eq!(p.door_enter("#1 check", 1, 5), None);
    }

    #[test]
    fn a_wait_names_each_check_once_and_abandons_by_name() {
        let mut p = Pending::default();
        p.drain_start(0);
        p.saw(&["#1 check (tests, 3 min)".into()]);
        p.saw(&[
            "#1 check (tests, 4 min)".into(),
            "batch b4 (verifying)".into(),
        ]);
        p.drain_end(5, true, false, &["#1 check (tests, 9 min)".into()]);
        let c = p.into_cost(6);
        assert_eq!(c.waited, ["#1 check", "batch b4"]);
        assert_eq!(c.abandoned, ["#1 check"]);
        assert!(c.hit_cap);
    }

    #[test]
    fn a_takeover_after_which_one_check_replays_and_one_folds_is_recorded_once_each() {
        let (_d, s) = store();
        let id = exec_at(&s, Pending::default(), "aaaaaaaa1", "bbbbbbbb2", 1_000).unwrap();
        // Not served yet: nothing is added.
        assert!(!record_at(&s, 2_000, |c, _| c.replays += 1));
        served_at(&s, "bbbbbbbb2", Some("planned"), 5_000);
        assert!(record_at(&s, 6_000, |c, _| c.replays += 1));
        assert!(record_at(&s, 7_000, |c, _| {
            c.new_calls += 1;
            c.folds += 1;
        }));
        // After the window it adds nothing.
        assert!(!record_at(&s, 5_000 + WINDOW_MS, |c, _| c.replays += 1));
        let row = s.takeover(id).unwrap().unwrap();
        assert_eq!(row.served_ms, 5_000);
        let c = Cost::from_json(&serde_json::from_str(&row.body).unwrap());
        assert_eq!((c.replays, c.new_calls, c.folds), (1, 1, 1));
    }

    #[test]
    fn an_abandoned_batch_is_recorded_with_its_reason_and_survives_a_reopen_of_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        {
            let s = Store::open(&path).unwrap();
            exec_at(&s, Pending::default(), "a", "b", 10).unwrap();
            served_at(&s, "b", Some("planned"), 20);
            record_at(&s, 30, |c, _| {
                c.batches.push(BatchNote {
                    batch: 4,
                    outcome: "abandoned".into(),
                    reason: "no resume record".into(),
                })
            });
        }
        let s = Store::open(&path).unwrap();
        let row = s.takeovers(5).unwrap().remove(0);
        let c = Cost::from_json(&serde_json::from_str(&row.body).unwrap());
        assert_eq!(c.batches.len(), 1);
        assert_eq!(c.batches[0].reason, "no resume record");
        assert!(history_line(&row).contains("1 abandoned"));
    }

    #[test]
    fn a_restart_nobody_planned_is_a_crash_row_and_a_first_start_is_none() {
        let (_d, s) = store();
        served_at(&s, "c", None, 1);
        assert!(s.takeovers(5).unwrap().is_empty());
        served_at(&s, "c", Some("start"), 2);
        let r = s.takeovers(5).unwrap().remove(0);
        assert_eq!((r.kind.as_str(), r.served_ms), ("crash", 2));
    }

    #[test]
    fn a_start_after_a_clean_stop_is_not_a_crash_row() {
        let (_d, s) = store();
        served_at(&s, "c", Some("stopped"), 2);
        let r = s.takeovers(5).unwrap().remove(0);
        assert_eq!((r.kind.as_str(), r.served_ms), ("stopped", 2));
    }

    #[test]
    fn the_history_line_counts_the_totals() {
        let c = Cost {
            drain_start_ms: 1000,
            drain_end_ms: 31_000,
            held: vec![Held {
                what: "x".into(),
                task: 1,
                held_ms: 2_000,
                still_held: false,
            }],
            replays: 2,
            ..Default::default()
        };
        let row = TakeoverRow {
            id: 3,
            at_ms: 0,
            from_sha: "aaaaaaaaaa".into(),
            to_sha: "bbbbbbbbbb".into(),
            kind: "urgent".into(),
            served_ms: 1,
            body: c.to_json().to_string(),
        };
        let l = history_line(&row);
        assert!(l.contains("held 1 at the door (2.0s)"), "{l}");
        assert!(l.contains("2 replayed"), "{l}");
        assert!(detail_lines(&row).iter().any(|l| l.contains("x (task #1)")));
    }
}
