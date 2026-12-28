// SPDX-License-Identifier: GPL-3.0-or-later

//! The live transcript of a diagnosis session and the DIAGNOSIS view of it (task 3291).
//!
//! **What is kept.** Every diagnosis session (a task's, a cause's, a slowdown's) appends the
//! agent's messages and tool calls to `<data dir>/diagnoses/<id>/transcript.jsonl` as they
//! arrive, one JSON line each: `{id, at_ms, kind, text}` with `kind` one of `agent`, `tool` and
//! `status` (the shared message model of owner sessions). A text past [`TOOL_MAX`] bytes keeps its
//! head and tail. The step runner keeps no stream log of its own that a client can read (the
//! adapters' raw `stream.jsonl` is theirs, in each adapter's format), so the runner's agent-event
//! hook is the one source.
//!
//! **Which id.** A diagnosis has no row, and so no number, until it ends. A running session
//! writes under the key `live-<ms>-<n>`; when it ends and its row exists, its folder moves to
//! `diagnoses/<id>` (next to `facts.json` and `answer.json`), and the key keeps answering with the
//! number. A session that ends with no row (a hand-off) stays under its key. `meta.json` in the
//! folder says whose session it was.
//!
//! **Views.** [`view`] is the one JSON the `GET /v1/diagnoses/{id}` route, `mason diagnosis show`
//! and the DIAGNOSIS protocol view all read. [`chat`] opens (or returns) the owner session about
//! a diagnosis, seeded with its brief, its facts, the transcript so far and its verdict.

use crate::daemon::{now_ms, Daemon};
use crate::usersession::{Settings, KIND_PROBLEM};
use mason_adapter_api::{AgentEvent, AgentEventSink};
use mason_core::TaskId;
use mason_store::owner_sessions::OwnerSessionRow;
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The most bytes of one transcript message kept; past it the head and the tail stay.
pub const TOOL_MAX: usize = 20_000;
/// The most lines the view carries (the newest); the file and the HTTP route have all.
pub const VIEW_LINES: usize = 400;
/// The most characters of the transcript a chat's seed carries.
const SEED_TRANSCRIPT_MAX: usize = 30_000;
/// The shortest gap between two pokes of the views while a transcript grows.
const POKE_GAP_MS: u64 = 300;

/// `text` cut to at most about `max` bytes: its head and its tail, with a line between that says
/// how much went. A text within `max` is returned as it is.
pub fn bound(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let mut head = half;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - half;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n… {} bytes dropped …\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// One line of a transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: u64,
    pub at_ms: u64,
    /// `agent`, `tool` or `status`.
    pub kind: String,
    pub text: String,
}

impl Line {
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "at_ms": self.at_ms, "kind": self.kind, "text": self.text})
    }
}

/// The lines of the transcript in `dir`, in order; none when there is no file.
pub fn read_lines(dir: &Path) -> Vec<Line> {
    let Ok(text) = std::fs::read_to_string(dir.join("transcript.jsonl")) else {
        return vec![];
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|v| Line {
            id: v["id"].as_u64().unwrap_or(0),
            at_ms: v["at_ms"].as_u64().unwrap_or(0),
            kind: v["kind"].as_str().unwrap_or("status").to_string(),
            text: v["text"].as_str().unwrap_or("").to_string(),
        })
        .collect()
}

/// The transcript line an agent event makes, if it makes one: `(kind, text)`.
pub fn line_of(ev: &AgentEvent) -> Option<(&'static str, String)> {
    match ev {
        AgentEvent::Text(t) if !t.trim().is_empty() => Some(("agent", t.clone())),
        AgentEvent::ToolCall { name, summary } => Some((
            "tool",
            if summary.is_empty() {
                name.clone()
            } else {
                format!("{name}: {summary}")
            },
        )),
        AgentEvent::ToolError {
            tool, exit, line, ..
        } => Some((
            "tool",
            match exit {
                Some(c) => format!("{tool} failed (exit {c}): {line}"),
                None => format!("{tool} failed: {line}"),
            },
        )),
        _ => None,
    }
}

/// The appender of one transcript file: no daemon in it, so it is tested alone.
pub struct Writer {
    dir: PathBuf,
    next: u64,
}

impl Writer {
    /// A writer into `dir`, numbering after the lines the file has.
    pub fn new(dir: &Path) -> Writer {
        Writer {
            dir: dir.to_path_buf(),
            next: read_lines(dir).last().map_or(1, |l| l.id + 1),
        }
    }

    /// Append one line (its text bounded to [`TOOL_MAX`] bytes) and return it.
    pub fn push(&mut self, kind: &str, text: &str) -> Line {
        let line = Line {
            id: self.next,
            at_ms: now_ms(),
            kind: kind.to_string(),
            text: bound(text, TOOL_MAX),
        };
        self.next += 1;
        let _ = std::fs::create_dir_all(&self.dir);
        let opened = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("transcript.jsonl"));
        match opened {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", line.to_json());
            }
            Err(e) => tracing::warn!(dir = %self.dir.display(), "no transcript line: {e}"),
        }
        line
    }
}

/// The hook that turns a session's agent events into lines of `w`; `after` sees each line.
pub fn sink(w: Arc<Mutex<Writer>>, after: Arc<dyn Fn(&Line) + Send + Sync>) -> AgentEventSink {
    Arc::new(move |ev: &AgentEvent| {
        if let Some((kind, text)) = line_of(ev) {
            let line = lock(&w).push(kind, &text);
            after(&line);
        }
    })
}

/// `(scope, key)` of the sessions running now. The scope is the data directory: no two daemons
/// share one, and the tests start many in one process.
static RUNNING: Mutex<Vec<(String, String, u64)>> = Mutex::new(Vec::new());
/// `(scope, key, id)`: sessions whose folder moved to a numbered one.
static MOVED: Mutex<Vec<(String, String, u64)>> = Mutex::new(Vec::new());
static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn scope(d: &Daemon) -> String {
    d.cfg.data_dir.display().to_string()
}

fn root(d: &Daemon) -> PathBuf {
    d.cfg.data_dir.join("diagnoses")
}

struct Inner {
    ran_on: String,
    poked_ms: u64,
}

/// The writer of one session's transcript.
pub struct Recorder {
    d: Arc<Daemon>,
    key: String,
    dir: PathBuf,
    task: u64,
    kind: String,
    label: String,
    started_ms: u64,
    /// The newest diagnosis id of the task when the session began.
    before: u64,
    inner: Mutex<Inner>,
    writer: Arc<Mutex<Writer>>,
}

/// Ends the session's transcript when dropped: the folder moves to its diagnosis's number when
/// the session left a row.
pub struct Guard(Arc<Recorder>);

impl std::ops::Deref for Guard {
    type Target = Recorder;
    fn deref(&self) -> &Recorder {
        &self.0
    }
}

impl Guard {
    /// The hook to give the session's spec as `on_agent_event`.
    pub fn hook(&self) -> AgentEventSink {
        let me = self.0.clone();
        sink(
            self.0.writer.clone(),
            Arc::new(move |line: &Line| me.poked(line)),
        )
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.finish();
    }
}

impl Recorder {
    /// Begin the transcript of a diagnosis session of `task`. `kind` is `task`, `cause` or
    /// `slowdown`; `label` names the subject (a cause key, a problem key).
    pub fn begin(d: &Arc<Daemon>, task: u64, kind: &str, label: &str, ran_on: &str) -> Guard {
        let started_ms = now_ms();
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let key = format!("live-{started_ms}-{n}");
        let dir = root(d).join(&key);
        let before = d
            .store
            .diagnoses(Some(task))
            .ok()
            .and_then(|r| r.last().map(|r| r.id))
            .unwrap_or(0);
        let r = Arc::new(Recorder {
            d: d.clone(),
            key: key.clone(),
            dir,
            task,
            kind: kind.to_string(),
            label: label.to_string(),
            started_ms,
            before,
            inner: Mutex::new(Inner {
                ran_on: ran_on.to_string(),
                poked_ms: 0,
            }),
            writer: Arc::new(Mutex::new(Writer::new(&root(d).join(&key)))),
        });
        lock(&RUNNING).push((scope(d), key, task));
        r.write_meta(None, "");
        r.push("status", &format!("diagnosis started on {ran_on}"));
        Guard(r)
    }

    /// The key the session is known by until it has a number.
    pub fn key(&self) -> &str {
        &self.key
    }

    fn write_meta(&self, ended_ms: Option<u64>, end: &str) {
        let ran_on = lock(&self.inner).ran_on.clone();
        let _ = std::fs::create_dir_all(&self.dir);
        let meta = json!({
            "key": self.key, "task": self.task, "kind": self.kind, "label": self.label,
            "started_ms": self.started_ms, "ended_ms": ended_ms, "end": end, "ran_on": ran_on,
        });
        let _ = std::fs::write(self.dir.join("meta.json"), meta.to_string());
    }

    /// The model and effort the session ran on, when they change (a retry at another tier).
    pub fn ran_on(&self, text: &str) {
        lock(&self.inner).ran_on = text.to_string();
        self.write_meta(None, "");
    }

    /// Append one line.
    pub fn push(&self, kind: &str, text: &str) {
        let line = lock(&self.writer).push(kind, text);
        self.poked(&line);
    }

    /// The views follow the file, not every line of a busy one.
    fn poked(&self, line: &Line) {
        let mut g = lock(&self.inner);
        if line.at_ms >= g.poked_ms + POKE_GAP_MS {
            g.poked_ms = line.at_ms;
            drop(g);
            self.d.poke();
        }
    }

    fn finish(&self) {
        let s = scope(&self.d);
        {
            let mut r = lock(&RUNNING);
            if !r.iter().any(|(sc, k, _)| *sc == s && *k == self.key) {
                return;
            }
            r.retain(|(sc, k, _)| !(*sc == s && *k == self.key));
        }
        let row = self
            .d
            .store
            .diagnoses(Some(self.task))
            .ok()
            .and_then(|rows| rows.into_iter().find(|r| r.id > self.before));
        let end = row
            .as_ref()
            .map_or("no row", |r| r.verdict.as_str())
            .to_string();
        self.push("status", &format!("diagnosis ended: {end}"));
        self.write_meta(Some(now_ms()), &end);
        if let Some(row) = row {
            let to = root(&self.d).join(row.id.to_string());
            let _ = std::fs::create_dir_all(&to);
            let mut moved = true;
            if let Ok(rd) = std::fs::read_dir(&self.dir) {
                for e in rd.flatten() {
                    let name = e.file_name();
                    let dest = if name == "meta.json" {
                        to.join("session.json")
                    } else {
                        to.join(&name)
                    };
                    moved &= std::fs::rename(e.path(), dest).is_ok();
                }
            }
            if moved {
                let _ = std::fs::remove_dir(&self.dir);
                lock(&MOVED).push((s, self.key.clone(), row.id));
            }
        }
        self.d.poke();
    }
}

/// The live key of the newest diagnosis session running for `task` (what a client opens as
/// `mason://diagnosis/<key>`), if one runs.
pub fn running_key(d: &Daemon, task: u64) -> Option<String> {
    let s = scope(d);
    lock(&RUNNING)
        .iter()
        .rev()
        .find(|(sc, _, t)| *sc == s && *t == task)
        .map(|(_, k, _)| k.clone())
}

/// Whether the session under `key` is still running in this process.
fn is_running(d: &Daemon, key: &str) -> bool {
    let s = scope(d);
    lock(&RUNNING).iter().any(|(sc, k, _)| *sc == s && k == key)
}

/// Where a diagnosis is: its folder, its number if it has one, its live key if it had one.
pub struct Located {
    pub dir: PathBuf,
    pub id: Option<u64>,
    pub key: Option<String>,
}

/// The row is stored before the session's folder moves and `MOVED` is told, so for that moment a
/// number has no key. A chat opened under the key would then not be found by the number: find the
/// key from the live folder of the same task that still stands.
fn key_before_move(d: &Daemon, n: u64) -> Option<String> {
    let task = d
        .store
        .diagnoses(None)
        .ok()?
        .into_iter()
        .find(|r| r.id == n)?
        .task;
    let mut found: Vec<(u64, String)> = std::fs::read_dir(root(d))
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("live-"))
        .filter_map(|e| {
            let m: Value =
                serde_json::from_str(&std::fs::read_to_string(e.path().join("meta.json")).ok()?)
                    .ok()?;
            if m["task"].as_u64() != Some(task) {
                return None;
            }
            Some((
                m["started_ms"].as_u64().unwrap_or(0),
                m["key"].as_str()?.to_string(),
            ))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, k)| k)
}

/// Find a diagnosis by its number or by its live key.
pub fn locate(d: &Daemon, id: &str) -> Option<Located> {
    let id = id.trim().trim_start_matches('#');
    if let Ok(n) = id.parse::<u64>() {
        let known = d
            .store
            .diagnoses(None)
            .ok()
            .is_some_and(|r| r.iter().any(|r| r.id == n));
        let dir = root(d).join(n.to_string());
        if !known && !dir.exists() {
            return None;
        }
        let s = scope(d);
        let key = lock(&MOVED)
            .iter()
            .find(|(sc, _, i)| *sc == s && *i == n)
            .map(|(_, k, _)| k.clone())
            .or_else(|| key_before_move(d, n));
        return Some(Located {
            dir,
            id: Some(n),
            key,
        });
    }
    if !id.starts_with("live-") || id.contains(['/', '\\', '.']) {
        return None;
    }
    let s = scope(d);
    let moved = lock(&MOVED)
        .iter()
        .find(|(sc, k, _)| *sc == s && k == id)
        .map(|(_, _, i)| *i);
    if let Some(n) = moved {
        return Some(Located {
            dir: root(d).join(n.to_string()),
            id: Some(n),
            key: Some(id.to_string()),
        });
    }
    let dir = root(d).join(id);
    dir.exists().then(|| Located {
        dir,
        id: None,
        key: Some(id.to_string()),
    })
}

fn meta_of(dir: &Path) -> Value {
    ["meta.json", "session.json"]
        .iter()
        .find_map(|n| std::fs::read_to_string(dir.join(n)).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// The DIAGNOSIS view of one diagnosis: subject, state, model and effort, times, the transcript
/// (all lines after line `after`, at most the newest `limit`), the card when there is one, and
/// the open chat. `None` when no such diagnosis exists.
pub fn view(d: &Daemon, id: &str, after: u64, limit: usize) -> Option<Value> {
    let at = locate(d, id)?;
    let meta = meta_of(&at.dir);
    let row = at.id.and_then(|n| {
        d.store
            .diagnoses(None)
            .ok()
            .and_then(|r| r.into_iter().find(|r| r.id == n))
    });
    let args: Value = row
        .as_ref()
        .and_then(|r| serde_json::from_str(&r.args).ok())
        .unwrap_or(Value::Null);
    let task = row
        .as_ref()
        .map(|r| r.task)
        .or_else(|| meta["task"].as_u64())
        .unwrap_or(0);
    let running = at.key.as_deref().is_some_and(|k| is_running(d, k));
    let verdict = row.as_ref().map(|r| r.verdict.clone()).unwrap_or_default();
    let state = if running {
        "running".to_string()
    } else if !verdict.is_empty() {
        verdict.clone()
    } else {
        "ended".to_string()
    };
    let subject = args["cause_key"]
        .as_str()
        .or_else(|| meta["label"].as_str().filter(|l| !l.is_empty()))
        .map_or_else(|| format!("task #{task}"), String::from);
    let mut lines = read_lines(&at.dir);
    lines.retain(|l| l.id > after);
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    let mut card: Value = row
        .as_ref()
        .and_then(|r| serde_json::from_str(&r.card).ok())
        .unwrap_or(Value::Null);
    // A project problem's card also says which model each fix-now route would run on, so a
    // client shows it beside the route without knowing any model names (task 3293).
    if card.is_object() && args["kind"] == "problem" {
        if let Some(p) = args["key"]
            .as_str()
            .and_then(crate::diagproblem::project_of)
        {
            card["route_models"] = crate::diagproblem::route_models(d, &p);
        }
    }
    let ran_on = args["ran_on"]
        .as_str()
        .or_else(|| meta["ran_on"].as_str())
        .unwrap_or("")
        .to_string();
    let started = meta["started_ms"]
        .as_u64()
        .or_else(|| row.as_ref().map(|r| r.at_ms))
        .unwrap_or(0);
    Some(json!({
        "id": at.id.map_or_else(|| at.key.clone().unwrap_or_default(), |n| n.to_string()),
        "number": at.id,
        "key": at.key,
        "task": task,
        "subject": subject,
        "kind": meta["kind"].as_str().or_else(|| args["kind"].as_str()).unwrap_or("task"),
        "state": state,
        "running": running,
        "verdict": verdict,
        "ran_on": ran_on,
        "started_ms": started,
        "ended_ms": meta["ended_ms"].as_u64().unwrap_or(0),
        "transcript": lines.iter().map(Line::to_json).collect::<Vec<_>>(),
        "card": card,
        "chat_session": chat_session(d, &at, task).map(|s| s.id),
    }))
}

/// The marker line a diagnosis chat's seed starts with.
fn marker(token: &str) -> String {
    format!("[diagnosis-chat {token}]")
}

fn tokens_of(at: &Located) -> Vec<String> {
    at.id
        .map(|n| n.to_string())
        .into_iter()
        .chain(at.key.clone())
        .collect()
}

/// The row of the project problem a diagnosis of no task is about: the numbered one, or for a
/// running one the newest of the problem its session is labelled with.
fn problem_row(d: &Daemon, at: &Located) -> Option<DiagnosisRow> {
    let rows = d.store.diagnoses(Some(0)).ok()?;
    let row = match at.id {
        Some(n) => rows.into_iter().find(|r| r.id == n),
        None => {
            let meta = meta_of(&at.dir);
            if meta["kind"] != "problem" || meta["task"] != 0 {
                return None;
            }
            let key = meta["label"].as_str()?.to_string();
            rows.into_iter()
                .rfind(|r| crate::diagproblem::key_of_row(r).as_deref() == Some(&key))
        }
    }?;
    crate::diagproblem::key_of_row(&row).map(|_| row)
}

/// The open owner session about this diagnosis, if the owner has one.
fn chat_session(d: &Daemon, at: &Located, task: u64) -> Option<OwnerSessionRow> {
    let problem = (task == 0).then(|| problem_row(d, at)).flatten();
    // A problem's chat is a session of the project, marked with the number of its diagnosis.
    let marks: Vec<String> = match &problem {
        Some(r) => vec![marker(&r.id.to_string())],
        None => tokens_of(at).iter().map(|t| marker(t)).collect(),
    };
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| match problem {
            Some(_) => s.task.is_none() && s.kind == KIND_PROBLEM,
            None => s.task == Some(task),
        })
        .find(|s| {
            d.store
                .owner_messages(s.id, 0)
                .unwrap_or_default()
                .iter()
                .any(|m| {
                    m.kind == "tool"
                        && m.text
                            .lines()
                            .next()
                            .is_some_and(|l| marks.iter().any(|k| k == l))
                })
        })
}

/// The first message of a diagnosis chat: the brief, the facts, the transcript so far and the
/// verdict. Pure over its inputs.
pub fn seed_text(
    token: &str,
    brief: &str,
    facts: &str,
    transcript: &[Line],
    verdict: &str,
    running: bool,
) -> String {
    let mut s = format!("{}\nDiagnosis {token}: {brief}", marker(token));
    if running {
        s.push_str(
            "\n\nThe diagnosis agent is still running; this chat is next to it and does not \
             stop it.",
        );
    }
    if !facts.is_empty() {
        s.push_str(&format!("\n\nThe facts it was given:\n{facts}"));
    }
    let mut t = String::new();
    for l in transcript {
        t.push_str(&format!("[{}] {}\n", l.kind, l.text));
    }
    if !t.is_empty() {
        // The newest part when it is too long.
        let skip = t.len().saturating_sub(SEED_TRANSCRIPT_MAX);
        let mut at = skip;
        while !t.is_char_boundary(at) {
            at += 1;
        }
        s.push_str(&format!("\n\nThe agent's transcript so far:\n{}", &t[at..]));
    }
    if !verdict.is_empty() {
        s.push_str(&format!("\n\nIts verdict: {verdict}"));
    }
    s
}

/// The facts a diagnosis was given: its folder's `facts.json`, else its row's.
fn facts_of(d: &Daemon, at: &Located) -> String {
    std::fs::read_to_string(at.dir.join("facts.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|f| f.to_string())
        .or_else(|| {
            at.id.and_then(|n| {
                d.store
                    .diagnoses(None)
                    .ok()?
                    .into_iter()
                    .find(|r| r.id == n)
                    .and_then(|r| serde_json::from_str::<Value>(&r.args).ok())
                    .and_then(|a| a["facts"].as_str().map(String::from))
            })
        })
        .unwrap_or_default()
}

/// The seed of a chat about the diagnosis `view` shows, marked with `token`.
fn seed_of(d: &Daemon, at: &Located, view: &Value, token: &str, brief: &str) -> String {
    seed_text(
        token,
        brief,
        &facts_of(d, at),
        &read_lines(&at.dir),
        view["verdict"].as_str().unwrap_or(""),
        view["running"].as_bool().unwrap_or(false),
    )
}

fn stored(d: &Daemon, session: u64) -> Result<OwnerSessionRow, (u16, String)> {
    d.store
        .owner_session(session)
        .ok()
        .flatten()
        .ok_or((500, "the session was not stored".to_string()))
}

/// Held while a chat is looked up and opened, so asking twice gives one session.
static OPEN: Mutex<()> = Mutex::new(());

/// Open the owner session about a diagnosis, or return the one open (`true`: made now). Read-only
/// unless `b["access"]` is `write`. While the diagnosis runs, the chat opens next to it.
pub fn chat(
    d: &Arc<Daemon>,
    id: &str,
    who: &str,
    b: &Value,
) -> Result<(OwnerSessionRow, bool), (u16, String)> {
    let _one = lock(&OPEN);
    let at = locate(d, id).ok_or((404, format!("no diagnosis {id}")))?;
    let v = view(d, id, 0, usize::MAX).ok_or((404, format!("no diagnosis {id}")))?;
    let task = v["task"].as_u64().unwrap_or(0);
    if let Some(s) = chat_session(d, &at, task) {
        return Ok((s, false));
    }
    let chosen = Settings::from_json(b);
    if let Some(row) = (task == 0).then(|| problem_row(d, &at)).flatten() {
        let s = new_problem_session(d, &at, &v, &row, who, &chosen, None)?;
        return Ok((s, true));
    }
    let opened = crate::usersession::open_for_task_with(d, TaskId(task), who, true, &chosen)
        .map_err(|e| match e {
            crate::usersession::OpenError::StepRunning => {
                (409, "the task's step is running".to_string())
            }
            crate::usersession::OpenError::Other(e) => (500, e),
        })?;
    let brief = v["card"]["question"]
        .as_str()
        .or_else(|| v["subject"].as_str())
        .unwrap_or("")
        .to_string();
    let token = at
        .id
        .map_or_else(|| at.key.clone().unwrap_or_default(), |n| n.to_string());
    let seed = seed_of(d, &at, &v, &token, &brief);
    let _ = d
        .store
        .add_owner_message(opened.session.id, "tool", &seed, now_ms());
    crate::attention::intervene(
        d,
        "open_diagnosis_chat",
        Some(TaskId(task)),
        who,
        &token,
        "",
    );
    d.poke();
    Ok((stored(d, opened.session.id)?, true))
}

/// The `open_session` option of a problem with no tasks: the problem's chat, with write access
/// and the option's `brief` in its seed. The one already open is given both.
pub fn open_problem_session(
    d: &Arc<Daemon>,
    diagnosis: u64,
    brief: &str,
    who: &str,
) -> Result<OwnerSessionRow, (u16, String)> {
    let _one = lock(&OPEN);
    let id = diagnosis.to_string();
    let at = locate(d, &id).ok_or((404, format!("no diagnosis {id}")))?;
    let row = problem_row(d, &at).ok_or((404, format!("diagnosis {id} is of no problem")))?;
    let write = Settings {
        access: Some("write".into()),
        ..Default::default()
    };
    let asked = (!brief.is_empty()).then(|| format!("What the owner chose to do: {brief}"));
    let Some(s) = chat_session(d, &at, 0) else {
        let v = view(d, &id, 0, usize::MAX).ok_or((404, format!("no diagnosis {id}")))?;
        return new_problem_session(d, &at, &v, &row, who, &write, asked.as_deref());
    };
    if s.access != "write" {
        crate::usersession::settings(d, s.id, &write, who).map_err(|e| (409, e))?;
    }
    if let Some(text) = asked {
        add_seed(d, s.id, row.id, &text);
    }
    d.poke();
    stored(d, s.id)
}

/// A seed row of a problem's chat: its meta names the diagnosis, and so its worktree.
fn add_seed(d: &Daemon, session: u64, diagnosis: u64, text: &str) {
    let meta = json!({"diagnosis": diagnosis}).to_string();
    let _ = d
        .store
        .add_owner_message_kind(session, "tool", "tool", text, &meta, now_ms());
}

/// A new owner session about the project of a problem, in the diagnosis' worktree at its base.
fn new_problem_session(
    d: &Arc<Daemon>,
    at: &Located,
    v: &Value,
    row: &DiagnosisRow,
    who: &str,
    chosen: &Settings,
    asked: Option<&str>,
) -> Result<OwnerSessionRow, (u16, String)> {
    let args: Value = serde_json::from_str(&row.args).unwrap_or_default();
    let key = args["key"].as_str().unwrap_or_default();
    let name = crate::diagproblem::project_of(key).unwrap_or_default();
    let pid = d
        .project_id_by_name(&name)
        .ok_or((404, format!("no project {name}")))?;
    let project = d
        .project(pid)
        .ok_or((404, format!("no project {name}")))?
        .clone();
    let (wt, branch) =
        crate::diagcause::make_diag_worktree(d, row.id, &project).map_err(|e| (500, e))?;
    let session = d
        .store
        .add_owner_session_for_project(pid.0, KIND_PROBLEM, d.account_of(pid), who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    if !chosen.is_empty() {
        if let Err(e) = crate::usersession::settings(d, session, chosen, who) {
            let _ = d.store.set_owner_session_state(session, "ended", now_ms());
            d.poke();
            return Err((500, e));
        }
    }
    let token = row.id.to_string();
    let brief = args["problem_line"].as_str().unwrap_or(key);
    let mut seed = seed_of(d, at, v, &token, brief);
    seed.push_str(&format!(
        "\n\nThis is about project {name}, problem `{key}`. A worktree of the project at its base \
         is at {} on branch {branch}. Nothing is pushed or landed from it by itself.",
        wt.display()
    ));
    if let Some(a) = asked {
        seed.push_str(&format!("\n\n{a}"));
    }
    add_seed(d, session, row.id, &seed);
    crate::attention::intervene(d, "open_diagnosis_chat", None, who, &token, "");
    d.poke();
    stored(d, session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_text_is_kept_whole() {
        assert_eq!(bound("abc", 10), "abc");
    }

    #[test]
    fn a_long_text_keeps_its_head_and_tail() {
        let t = format!("{}{}{}", "H".repeat(100), "m".repeat(500), "T".repeat(100));
        let b = bound(&t, 200);
        assert!(b.starts_with(&"H".repeat(100)));
        assert!(b.ends_with(&"T".repeat(100)));
        assert!(b.contains("bytes dropped"));
        assert!(b.len() < 300);
    }

    #[test]
    fn bounding_never_splits_a_character() {
        let t = "é".repeat(500);
        let b = bound(&t, 101);
        assert!(b.contains("bytes dropped"));
    }

    #[test]
    fn events_make_lines() {
        assert_eq!(
            line_of(&AgentEvent::Text("hi".into())),
            Some(("agent", "hi".into()))
        );
        assert_eq!(
            line_of(&AgentEvent::ToolCall {
                name: "Read".into(),
                summary: "a.rs".into()
            }),
            Some(("tool", "Read: a.rs".into()))
        );
        assert_eq!(line_of(&AgentEvent::Model("m".into())), None);
    }

    #[test]
    fn the_seed_carries_marker_facts_transcript_and_verdict() {
        let lines = vec![Line {
            id: 1,
            at_ms: 1,
            kind: "agent".into(),
            text: "looking".into(),
        }];
        let s = seed_text("7", "why it failed", "FACTS", &lines, "retry", false);
        assert_eq!(s.lines().next(), Some("[diagnosis-chat 7]"));
        for part in ["why it failed", "FACTS", "[agent] looking", "retry"] {
            assert!(s.contains(part), "{part}");
        }
        assert!(seed_text("k", "b", "", &[], "", true).contains("does not stop it"));
    }
}
