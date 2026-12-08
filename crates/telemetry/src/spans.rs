// SPDX-License-Identifier: GPL-3.0-or-later

//! Spans from the event log. The builder keeps its own copy of the world (the pure reducer),
//! so it sees what the daemon saw: which step run an event opened or closed, and which wait.
//!
//! One trace per task. A **task span** runs from the event that put the task into a step to the
//! one that ended it (landed, failed, canceled); a task retried or revived afterwards gets
//! another task span in the same trace. Under it, one **step span** per step run, and under the
//! step that was open when it began (else the task span) one **wait span** per wait.

use mason_core::{Event, EventKind, State, StepOutcome, StepRunId, TaskId};
use mason_engine::{reduce_in_place, World};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Longest string attribute that is sent: a wait's text can name many tests.
const MAX_TEXT: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TraceId(pub [u8; 16]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SpanId(pub [u8; 8]);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl TraceId {
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
}

impl SpanId {
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
}

/// How ids are made: a hash of the seed (what tells one daemon's log from another's) and the
/// numbers that name the thing. The daemon computes the same ids when it launches an agent.
#[derive(Clone, Debug)]
pub struct Ids {
    seed: String,
}

impl Ids {
    pub fn new(seed: impl Into<String>) -> Ids {
        Ids { seed: seed.into() }
    }

    fn hash(&self, kind: &str, parts: &[u64]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.seed.as_bytes());
        h.update([0]);
        h.update(kind.as_bytes());
        for p in parts {
            h.update([0]);
            h.update(p.to_be_bytes());
        }
        h.finalize().into()
    }

    pub fn trace(&self, task: TaskId) -> TraceId {
        let h = self.hash("trace", &[task.0]);
        let mut out = [0; 16];
        out.copy_from_slice(&h[..16]);
        TraceId(out)
    }

    fn span(&self, kind: &str, parts: &[u64]) -> SpanId {
        let h = self.hash(kind, parts);
        let mut out = [0; 8];
        out.copy_from_slice(&h[..8]);
        SpanId(out)
    }

    /// The span of step run `run` (run ids are unique in one log).
    pub fn step(&self, run: StepRunId) -> SpanId {
        self.span("step", &[run.0])
    }

    /// The W3C `traceparent` of a step run's span: what the run's agent hangs its spans under.
    pub fn traceparent(&self, task: TaskId, run: StepRunId) -> String {
        format!("00-{}-{}-01", self.trace(task).hex(), self.step(run).hex())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attr {
    Text(String),
    Int(u64),
}

impl Attr {
    pub(crate) fn text(s: &str) -> Attr {
        Attr::Text(s.chars().take(MAX_TEXT).collect())
    }
}

/// A finished span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub trace: TraceId,
    pub id: SpanId,
    pub parent: Option<SpanId>,
    pub name: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub attrs: Vec<(&'static str, Attr)>,
    pub error: bool,
}

impl Span {
    pub fn attr(&self, key: &str) -> Option<&Attr> {
        self.attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// One measured duration, for the metrics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measure {
    /// `mason.wait.duration` or `mason.queue.duration`.
    pub metric: &'static str,
    pub project: String,
    /// The wait's class; empty for the queue.
    pub class: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// What one event finished.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fed {
    pub spans: Vec<Span>,
    pub measures: Vec<Measure>,
}

struct OpenTask {
    id: SpanId,
    start_ms: u64,
}

struct OpenStep {
    run: StepRunId,
    start_ms: u64,
}

struct OpenWait {
    id: SpanId,
    parent: Option<SpanId>,
    since_ms: u64,
    on: String,
    class: String,
}

pub struct SpanBuilder {
    ids: Ids,
    world: World,
    tasks: BTreeMap<TaskId, OpenTask>,
    steps: BTreeMap<TaskId, OpenStep>,
    waits: BTreeMap<TaskId, OpenWait>,
    /// How many task spans and wait spans each task has had, so each gets its own id.
    episodes: BTreeMap<TaskId, u64>,
    wait_count: BTreeMap<TaskId, u64>,
}

fn state_name(s: State) -> &'static str {
    match s {
        State::Proposed => "proposed",
        State::Queued => "queued",
        State::Exploring => "exploring",
        State::Developing => "developing",
        State::Testing => "testing",
        State::Review => "review",
        State::Landing => "landing",
        State::NeedsAttention => "needs_attention",
        State::Failed => "failed",
        State::Canceled => "canceled",
        State::Landed => "landed",
        State::Deferred => "deferred",
    }
}

fn outcome_name(o: Option<StepOutcome>) -> &'static str {
    match o {
        Some(StepOutcome::Succeeded) => "succeeded",
        Some(StepOutcome::SentBack) => "sent_back",
        Some(StepOutcome::Failed) => "failed",
        Some(StepOutcome::Asked) => "asked",
        Some(StepOutcome::ExplorationRequested) => "exploration_requested",
        Some(StepOutcome::Superseded) => "superseded",
        Some(StepOutcome::Canceled) => "canceled",
        None => "unknown",
    }
}

impl SpanBuilder {
    pub fn new(ids: Ids) -> SpanBuilder {
        SpanBuilder {
            ids,
            world: World::new(),
            tasks: BTreeMap::new(),
            steps: BTreeMap::new(),
            waits: BTreeMap::new(),
            episodes: BTreeMap::new(),
            wait_count: BTreeMap::new(),
        }
    }

    fn project_of(&self, task: TaskId) -> String {
        self.world
            .tasks
            .get(&task)
            .and_then(|t| self.world.projects.get(&t.project))
            .map(|p| p.name.clone())
            .unwrap_or_default()
    }

    /// Take the next event of the log. An event the reducer refuses changes nothing.
    pub fn feed(&mut self, event: &Event) -> Fed {
        let mut out = Fed::default();
        let at = event.at.0;
        // What the queue measure needs is gone once the event is applied.
        let queued_since = match &event.kind {
            EventKind::Admitted { task, .. } => self
                .world
                .tasks
                .get(task)
                .filter(|t| t.state == State::Queued)
                .map(|t| (*task, t.state_entered_at.0)),
            _ => None,
        };
        let Ok((_, touched)) = reduce_in_place(&mut self.world, event) else {
            return out;
        };
        if let Some((task, since)) = queued_since {
            out.measures.push(Measure {
                metric: "mason.queue.duration",
                project: self.project_of(task),
                class: String::new(),
                start_ms: since,
                end_ms: at.max(since),
            });
        }
        let closed_no_change = matches!(event.kind, EventKind::ClosedNoChange { .. });
        for task in touched.tasks {
            self.sync(task, at, closed_no_change, &mut out);
        }
        out
    }

    /// Bring the open spans of one task in line with the world, finishing what ended.
    fn sync(&mut self, task: TaskId, at: u64, closed_no_change: bool, out: &mut Fed) {
        let Some(state) = self.world.tasks.get(&task).map(|t| t.state) else {
            return;
        };
        if state.is_step() && !self.tasks.contains_key(&task) {
            let n = self.episodes.entry(task).or_default();
            *n += 1;
            let id = self.ids.span("task", &[task.0, *n]);
            self.tasks.insert(task, OpenTask { id, start_ms: at });
        }
        let trace = self.ids.trace(task);
        let project = self.project_of(task);
        let task_span = self.tasks.get(&task).map(|t| t.id);

        // The wait ends before the step that held it.
        let now = self
            .world
            .waits
            .get(&task)
            .map(|w| (w.since.0, w.on.clone(), w.class_name()));
        let same = match (&now, self.waits.get(&task)) {
            (Some((since, on, _)), Some(o)) => o.since_ms == *since && o.on == *on,
            (None, None) => true,
            _ => false,
        };
        if !same {
            if let Some(w) = self.waits.remove(&task) {
                let end = at.max(w.since_ms);
                out.measures.push(Measure {
                    metric: "mason.wait.duration",
                    project: project.clone(),
                    class: w.class.clone(),
                    start_ms: w.since_ms,
                    end_ms: end,
                });
                out.spans.push(Span {
                    trace,
                    id: w.id,
                    parent: w.parent,
                    name: format!("wait {}", w.class),
                    start_ms: w.since_ms,
                    end_ms: end,
                    attrs: vec![
                        ("mason.kind", Attr::text("wait")),
                        ("mason.task", Attr::Int(task.0)),
                        ("mason.project", Attr::text(&project)),
                        ("mason.wait.on", Attr::text(&w.on)),
                        ("mason.wait.class", Attr::text(&w.class)),
                    ],
                    error: false,
                });
            }
        }

        let open_run = self.world.open_run(task);
        if self.steps.get(&task).map(|s| s.run) != open_run {
            if let Some(s) = self.steps.remove(&task) {
                if let Some(run) = self.world.step_runs.get(&s.run) {
                    let category = state_name(run.step);
                    let name = if run.name.is_empty() {
                        category
                    } else {
                        &run.name
                    };
                    out.spans.push(Span {
                        trace,
                        id: self.ids.step(s.run),
                        parent: task_span,
                        name: format!("step {name}"),
                        start_ms: s.start_ms,
                        end_ms: at.max(s.start_ms),
                        attrs: vec![
                            ("mason.kind", Attr::text("step")),
                            ("mason.task", Attr::Int(task.0)),
                            ("mason.project", Attr::text(&project)),
                            ("mason.run", Attr::Int(s.run.0)),
                            ("mason.step", Attr::text(name)),
                            ("mason.category", Attr::text(category)),
                            ("mason.attempt", Attr::Int(u64::from(run.attempt))),
                            ("mason.outcome", Attr::text(outcome_name(run.outcome))),
                        ],
                        error: run.outcome == Some(StepOutcome::Failed),
                    });
                }
            }
            if let Some(run) = open_run {
                self.steps.insert(task, OpenStep { run, start_ms: at });
            }
        }

        if !same {
            if let Some((since, on, class)) = now {
                let n = self.wait_count.entry(task).or_default();
                *n += 1;
                let id = self.ids.span("wait", &[task.0, *n]);
                let parent = self
                    .steps
                    .get(&task)
                    .map(|s| self.ids.step(s.run))
                    .or(task_span);
                self.waits.insert(
                    task,
                    OpenWait {
                        id,
                        parent,
                        since_ms: since,
                        on,
                        class,
                    },
                );
            }
        }

        let over = !state.is_step() && state != State::NeedsAttention;
        if over {
            if let Some(t) = self.tasks.remove(&task) {
                let outcome = if closed_no_change {
                    "closed_no_change"
                } else {
                    state_name(state)
                };
                out.spans.push(Span {
                    trace,
                    id: t.id,
                    parent: None,
                    name: format!("task #{}", task.0),
                    start_ms: t.start_ms,
                    end_ms: at.max(t.start_ms),
                    attrs: vec![
                        ("mason.kind", Attr::text("task")),
                        ("mason.task", Attr::Int(task.0)),
                        ("mason.project", Attr::text(&project)),
                        ("mason.outcome", Attr::text(outcome)),
                    ],
                    error: state == State::Failed,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::{FailClass, Next, Priority, ProjectId, Timestamp, TrustSource};

    fn script() -> Vec<Event> {
        // The reducer gives the first task filed the id 0.
        let (p, t) = (ProjectId(1), TaskId(0));
        let step = |step: &str, state| {
            Some(Next {
                step: step.into(),
                state,
            })
        };
        let kinds = vec![
            (
                1_000,
                EventKind::ProjectRegistered {
                    project: p,
                    name: "shop".into(),
                },
            ),
            (
                2_000,
                EventKind::TaskFiled {
                    project: p,
                    title: "t".into(),
                    body: "b".into(),
                    priority: Priority::Normal,
                    trust: TrustSource::Owner,
                    explored: false,
                    proposed: false,
                    blockers: vec![],
                    not_before: None,
                },
            ),
            (
                5_000,
                EventKind::Admitted {
                    task: t,
                    entry: None,
                },
            ),
            (
                6_000,
                EventKind::WaitStarted {
                    task: t,
                    on: "Waiting for LLM session (claude)".into(),
                    class: Some("llm:claude".into()),
                },
            ),
            (9_000, EventKind::WaitEnded { task: t }),
            (
                10_000,
                EventKind::StepSucceeded {
                    task: t,
                    next: step("develop", State::Developing),
                },
            ),
            (
                12_000,
                EventKind::StepFailed {
                    task: t,
                    reason: "no".into(),
                    class: Some(FailClass::Code),
                    cause: None,
                },
            ),
            (
                20_000,
                EventKind::Retried {
                    task: t,
                    to: State::Developing,
                    step: "develop".into(),
                    auto: false,
                },
            ),
            (
                25_000,
                EventKind::Canceled {
                    task: t,
                    delete_branch: false,
                },
            ),
        ];
        kinds
            .into_iter()
            .map(|(at, kind)| Event {
                at: Timestamp(at),
                kind,
            })
            .collect()
    }

    fn run(seed: &str) -> Fed {
        let mut b = SpanBuilder::new(Ids::new(seed));
        let mut all = Fed::default();
        for e in script() {
            let f = b.feed(&e);
            all.spans.extend(f.spans);
            all.measures.extend(f.measures);
        }
        all
    }

    fn of<'a>(f: &'a Fed, kind: &str) -> Vec<&'a Span> {
        f.spans
            .iter()
            .filter(|s| s.attr("mason.kind") == Some(&Attr::text(kind)))
            .collect()
    }

    #[test]
    fn a_scripted_log_gives_the_span_tree_with_durations() {
        let f = run("seed");
        let (tasks, steps, waits) = (of(&f, "task"), of(&f, "step"), of(&f, "wait"));
        assert_eq!((tasks.len(), steps.len(), waits.len()), (2, 3, 1));
        let ids = Ids::new("seed");
        assert!(f.spans.iter().all(|s| s.trace == ids.trace(TaskId(0))));
        // The first task span ends when the step fails; the retry opens another.
        assert_eq!((tasks[0].start_ms, tasks[0].end_ms), (5_000, 12_000));
        assert_eq!((tasks[1].start_ms, tasks[1].end_ms), (20_000, 25_000));
        assert!(tasks[0].error && !tasks[1].error);
        assert_eq!(
            tasks[1].attr("mason.outcome"),
            Some(&Attr::text("canceled"))
        );
        assert_ne!(tasks[0].id, tasks[1].id);
        assert!(tasks.iter().all(|t| t.parent.is_none()));
        assert_eq!(
            steps.iter().map(|s| s.duration_ms()).collect::<Vec<_>>(),
            [5_000, 2_000, 5_000]
        );
        assert_eq!(steps[0].parent, Some(tasks[0].id));
        assert_eq!(steps[1].parent, Some(tasks[0].id));
        assert_eq!(steps[2].parent, Some(tasks[1].id));
        assert_eq!(steps[1].name, "step develop");
        assert!(steps[1].error);
        assert_eq!(waits[0].parent, Some(steps[0].id));
        assert_eq!(waits[0].duration_ms(), 3_000);
        assert_eq!(
            waits[0].attr("mason.wait.class"),
            Some(&Attr::text("llm:claude"))
        );
        assert_eq!(
            waits[0].attr("mason.wait.on"),
            Some(&Attr::text("Waiting for LLM session (claude)"))
        );
        let measured: Vec<_> = f
            .measures
            .iter()
            .map(|m| (m.metric, m.class.as_str(), m.end_ms - m.start_ms))
            .collect();
        assert_eq!(
            measured,
            [
                ("mason.queue.duration", "", 3_000),
                ("mason.wait.duration", "llm:claude", 3_000)
            ]
        );
    }

    #[test]
    fn ids_come_from_the_seed_and_the_log_alone() {
        assert_eq!(run("seed"), run("seed"));
        assert_ne!(run("seed").spans[0].trace, run("other").spans[0].trace);
        let f = run("seed");
        let mut ids: Vec<_> = f.spans.iter().map(|s| s.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), f.spans.len());
        // What a launch is told is the step span the log later produces.
        let first = of(&f, "step")[0];
        let Some(Attr::Int(run)) = first.attr("mason.run") else {
            panic!("a step span names its run");
        };
        assert_eq!(
            Ids::new("seed").traceparent(TaskId(0), StepRunId(*run)),
            format!("00-{}-{}-01", first.trace.hex(), first.id.hex())
        );
    }
}
