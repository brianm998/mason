// SPDX-License-Identifier: GPL-3.0-or-later

//! The client protocol over one WebSocket (Part 16). A client says hello with
//! the last event sequence number it saw and gets a snapshot (new, or too far
//! behind) or just the events it missed. After that the daemon pushes new
//! events and recomputed views as things change, and answers commands.
//!
//! Frames are binary protobuf, or text in the proto3 JSON mapping: the first
//! frame decides which, and the daemon answers in kind. Commands run through
//! the very same handlers as the HTTP API (the command line uses this socket
//! too), so there is one implementation of every operation.

use crate::daemon::Daemon;
use crate::slow_views::{Sample, Why};
use crate::views::{summarize, Ctx};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State as Shared;
use axum::response::Response;
use mason_core::access::Principal;
use mason_core::*;
use mason_protocol::{
    client_message::Body as C, command::Body as Cmd, server_message::Body as S, *,
};
use mason_store::{measure_reads, ReadMeasure};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// Further behind than this and a client gets a snapshot instead of the events.
const RESUME_LIMIT: u64 = 2000;

/// `peer` is set only on the LAN listener, where the token check has already run.
///
/// The principal is fixed here, at the upgrade, from what the guard derived (#2378), and every
/// command in the session carries it. A call that reaches the handler with none came in-process,
/// past every guard, and is the daemon's own.
pub async fn handler(
    Shared(d): Shared<Arc<Daemon>>,
    peer: Option<axum::Extension<crate::lan::Peer>>,
    principal: Option<axum::Extension<mason_core::access::Principal>>,
    ws: WebSocketUpgrade,
) -> Response {
    let peer = peer.map(|p| p.0);
    let principal = principal
        .map(|p| p.0)
        .unwrap_or(mason_core::access::Principal::OwnerLocal);
    let revoked = d.lan.revoked.subscribe(); // SR-17
    ws.on_upgrade(move |sock| {
        let labelled_d = d.clone();
        let fut = session(d, sock, peer, principal, revoked);
        crate::loop_label::labelled(labelled_d, "ws-session", fut)
    })
}

#[derive(Clone)]
struct Sub {
    views: Vec<ViewKind>,
    project: String,
    task: u64,
    editor_step: String,
    cpu_span_ms: u64,
    disk_span_ms: u64,
    row_bodies: bool,
    /// The release build for the Release view (0: none).
    release: u64,
    /// The diagnosis for the Diagnosis view (empty: none).
    diagnosis: String,
    /// The bucket width and the other-releases switch of the Downloads view.
    downloads_by: String,
    downloads_other: bool,
    /// The span of the Timeline view (0: 24 hours).
    timeline_span_ms: u64,
    /// The task graph's layout choice (empty: auto).
    graph_layout: String,
    /// The task graph folds the owner opened.
    graph_expanded: Vec<u64>,
    /// The monitor's selected projects, for the landing cards (empty: all).
    projects: Vec<String>,
    /// The owner chat session whose updates are pushed (0: none).
    session: u64,
    /// Whether the connection is the owner's (the Welcome's `owner`), for views that offer
    /// owner-only actions.
    owner: bool,
}

impl Default for Sub {
    fn default() -> Self {
        Sub {
            views: vec![ViewKind::Header, ViewKind::Sidebar, ViewKind::Home],
            project: String::new(),
            task: 0,
            editor_step: String::new(),
            cpu_span_ms: 0,
            disk_span_ms: 0,
            row_bodies: false,
            release: 0,
            diagnosis: String::new(),
            downloads_by: String::new(),
            downloads_other: false,
            timeline_span_ms: 0,
            graph_layout: String::new(),
            graph_expanded: vec![],
            projects: vec![],
            session: 0,
            owner: false,
        }
    }
}

fn frame(m: &ServerMessage, e: Encoding) -> Message {
    match e {
        Encoding::Protobuf => Message::Binary(encode_server(m, e).into()),
        Encoding::Json => Message::Text(
            String::from_utf8(encode_server(m, e))
                .unwrap_or_default()
                .into(),
        ),
    }
}

fn server(body: S) -> ServerMessage {
    ServerMessage { body: Some(body) }
}

/// How long one send to a client may take. A client that stops reading fills both
/// socket buffers, and `send` then never completes: the session loop is parked in it
/// and never reads the client's commands again. Past this the client is treated as
/// gone (it reconnects and resumes from its last sequence number).
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// A progress push that took this long to send says the reader is slow: progress
/// is dropped for as long again, as the next one carries the whole record anyway.
const SLOW_SEND: Duration = Duration::from_millis(500);

#[derive(Debug, PartialEq, Eq)]
enum Sent {
    Ok,
    /// The socket failed or closed.
    Failed,
    /// The client did not take the frame within the limit.
    TimedOut,
}

/// Run one send future under `limit`.
async fn within<F>(limit: Duration, fut: F) -> Sent
where
    F: std::future::Future<Output = Result<(), axum::Error>>,
{
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(())) => Sent::Ok,
        Ok(Err(_)) => Sent::Failed,
        Err(_) => Sent::TimedOut,
    }
}

/// Send one frame; `false` means the session must end. A client that did not read
/// within `WS_SEND_TIMEOUT` is logged and counted (`mason health`).
async fn send(d: &Daemon, sock: &mut WebSocket, m: ServerMessage, e: Encoding) -> bool {
    let what = match &m.body {
        Some(S::StepProgress(_)) => "step progress",
        Some(S::View(_)) => "view",
        Some(S::Result(_)) => "command result",
        Some(S::Snapshot(_)) => "snapshot",
        Some(S::Events(_)) => "events",
        _ => "message",
    };
    match within(WS_SEND_TIMEOUT, sock.send(frame(&m, e))).await {
        Sent::Ok => true,
        Sent::Failed => false,
        Sent::TimedOut => {
            d.ws_slow_closed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tracing::warn!(
                "closing a monitor session: the client did not read a {what} within {}s",
                WS_SEND_TIMEOUT.as_secs()
            );
            false
        }
    }
}

/// The body of `POST /tasks/{id}/answer` for an Answer command. An empty `context` is left out.
fn answer_body(a: &Answer, actor: &str) -> Value {
    if a.cancel_wait {
        return json!({"cancel_wait": true, "as": actor});
    }
    let mut b = json!({"answer": a.answer, "hash": a.card_hash, "as": actor});
    if !a.context.trim().is_empty() {
        b["context"] = json!(a.context);
    }
    // A steps_run that is not a JSON object is left out, so the daemon's own check never sees it.
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&a.steps_run) {
        b["steps_run"] = v;
    }
    b
}

fn decode(msg: &Message) -> Option<(Encoding, Result<ClientMessage, String>)> {
    match msg {
        Message::Binary(b) => Some((Encoding::Protobuf, decode_client(b, Encoding::Protobuf))),
        Message::Text(t) => Some((Encoding::Json, decode_client(t.as_bytes(), Encoding::Json))),
        _ => None,
    }
}

/// The order to build a subscription's views in: the page's own, then the sidebar and header,
/// then the rest. The monitors list the views every page shows first, so the list order does not
/// name the page: its views are those outside that set. With none, Home counts as the page, and
/// Releases (which every page asks for) goes ahead of it, being all the Releases page shows.
fn build_order(views: &[ViewKind]) -> Vec<ViewKind> {
    let has_page = views.iter().any(|k| !general(*k));
    let mut ordered = views.to_vec();
    // A stable sort: views of one rank keep the client's order.
    ordered.sort_by_key(|k| rank(*k, has_page));
    ordered
}

/// `build_order`'s rank of one view; `has_page` says the list has a view that is not general.
/// Ranks 0 and 1 are the page on screen.
fn rank(k: ViewKind, has_page: bool) -> u8 {
    use ViewKind::{Header, Home, Releases, Sidebar};
    match k {
        k if !general(k) => 0,
        Releases if !has_page => 0,
        Home if !has_page => 1,
        Sidebar => 2,
        Header => 3,
        _ => 4,
    }
}

/// A view every page shows.
fn general(k: ViewKind) -> bool {
    use ViewKind::{Header, Home, Releases, Sidebar, Usage};
    matches!(k, Header | Sidebar | Home | Usage | Releases)
}

/// What asked for views, and when.
#[derive(Clone, Copy)]
struct Ask {
    at: Instant,
    why: Why,
}

impl Ask {
    fn now(why: Why) -> Ask {
        Ask {
            at: Instant::now(),
            why,
        }
    }
}

/// How one built view came to be, until it is handed to the socket.
struct Timing {
    ask: Ask,
    kind: ViewKind,
    project: String,
    page: bool,
    /// When its build began, and how long its reads waited for a connection.
    started: Instant,
    store_wait: Duration,
}

/// The view is about to be handed to the socket: record how long it took.
fn note_view(d: &Daemon, t: Timing) {
    let total = t.ask.at.elapsed();
    let queue = t.started.saturating_duration_since(t.ask.at).min(total);
    let store = t.store_wait.min(total - queue);
    let holder = d
        .slow_views
        .is_slow(total)
        .then(|| d.store.longest_hold_since(t.ask.at))
        .flatten();
    d.slow_views.record(
        crate::daemon::now_ms(),
        Sample {
            kind: format!("{:?}", t.kind),
            project: t.project,
            why: t.ask.why,
            page: t.page,
            queue,
            store,
            build: total - queue - store,
            holder,
        },
    );
}

/// Whether a view's content follows `Subscribe.project` and `projects`. A new kind is taken
/// to, until it is listed here.
fn project_scoped(kind: ViewKind) -> bool {
    !matches!(
        kind,
        ViewKind::Usage
            | ViewKind::TaskDetail
            | ViewKind::CpuHistory
            | ViewKind::DiskHistory
            | ViewKind::Release
            | ViewKind::Diagnosis
            | ViewKind::Projects
    )
}

/// Build a subscription's views in the order it lists them, handing each to `emit` with the
/// sequence number they are computed at. It stops before the next view once `wanted` says no,
/// or `emit` returns false.
fn build_views(
    d: &Daemon,
    sub: &Sub,
    ask: Ask,
    wanted: impl Fn() -> bool,
    mut emit: impl FnMut(u64, View, Timing) -> bool,
) -> u64 {
    // What comes before the first view is part of its build.
    let mut begun = Some(Instant::now());
    let (seq, mut setup) = measure_reads(|| d.store.last_seq().unwrap_or(0));
    if !wanted() {
        return seq;
    }
    let Ok(w) = d.world() else {
        return seq;
    };
    let has_page = sub.views.iter().any(|k| !general(*k));
    let mut ctx = Ctx::new(d, &w);
    ctx.row_bodies = sub.row_bodies;
    ctx.release = sub.release;
    ctx.diagnosis = sub.diagnosis.clone();
    ctx.downloads_by = sub.downloads_by.clone();
    ctx.downloads_other = sub.downloads_other;
    ctx.timeline_span_ms = sub.timeline_span_ms;
    ctx.graph_layout = sub.graph_layout.clone();
    ctx.graph_expanded = sub.graph_expanded.clone();
    ctx.projects = sub.projects.clone();
    ctx.viewer_owner = sub.owner;
    for k in &sub.views {
        if !wanted() {
            break;
        }
        let started = begun.take().unwrap_or_else(Instant::now);
        let (view, reads) = measure_reads(|| {
            ctx.view(
                *k,
                &sub.project,
                sub.task,
                &sub.editor_step,
                sub.cpu_span_ms,
                sub.disk_span_ms,
            )
        });
        let ReadMeasure { wait } = std::mem::take(&mut setup);
        if let Some(v) = view {
            let timing = Timing {
                ask,
                kind: *k,
                project: sub.project.clone(),
                page: rank(*k, has_page) <= 1,
                started,
                store_wait: wait + reads.wait,
            };
            if !emit(seq, v, timing) {
                break;
            }
        }
    }
    seq
}

/// The current views for a subscription, all at once.
fn compute(d: &Daemon, sub: &Sub, ask: Ask) -> (u64, Vec<(View, Timing)>) {
    let mut views = vec![];
    let seq = build_views(
        d,
        sub,
        ask,
        || true,
        |_, v, t| {
            views.push((v, t));
            true
        },
    );
    (seq, views)
}

fn records(d: &Daemon, after: u64, limit: usize) -> Vec<EventRecord> {
    d.store
        .read_since(after, limit)
        .unwrap_or_default()
        .iter()
        .map(|e| {
            let (kind, summary, task) = summarize(&e.event.kind);
            EventRecord {
                seq: e.seq,
                at_ms: e.event.at.0,
                kind,
                summary,
                task,
            }
        })
        .collect()
}

/// SR-17: `talk`, for as long as the session's device (if it has one) may stay connected.
async fn session(
    d: Arc<Daemon>,
    mut sock: WebSocket,
    peer: Option<crate::lan::Peer>,
    principal: mason_core::access::Principal,
    revoked: tokio::sync::broadcast::Receiver<u64>,
) {
    let Some(device) = peer.as_ref().map(|p| p.device) else {
        return talk(d, &mut sock, peer, principal).await;
    };
    tokio::select! {
        biased;
        () = revocation(revoked, device) => {
            let _ = within(WS_SEND_TIMEOUT, sock.send(Message::Close(None))).await;
        }
        () = talk(d, &mut sock, peer, principal) => {}
    }
}

/// Returns when `device` may no longer be connected.
async fn revocation(mut revoked: tokio::sync::broadcast::Receiver<u64>, device: u64) {
    loop {
        match revoked.recv().await {
            Ok(id) if id != device => {}
            // This device, or some were missed: it must prove its token again.
            _ => return,
        }
    }
}

/// Whether the device's row still allows it. No answer from the store is a no.
async fn device_is_live(d: &Arc<Daemon>, device: u64) -> bool {
    let d2 = d.clone();
    let live = d.pool.run(move || d2.store.device_is_live(device)).await;
    matches!(live, Ok(Ok(true)))
}

async fn talk(
    d: Arc<Daemon>,
    sock: &mut WebSocket,
    peer: Option<crate::lan::Peer>,
    principal: mason_core::access::Principal,
) {
    // The first frame must be a hello, and decides the encoding.
    let first = tokio::time::timeout(Duration::from_secs(10), sock.recv()).await;
    let Ok(Some(Ok(msg))) = first else { return };
    // A snapshot is asked for by the hello.
    let greeted = Ask::now(Why::Snapshot);
    if let Some(p) = &peer {
        if !device_is_live(&d, p.device).await {
            return;
        }
    }
    let Some((enc, decoded)) = decode(&msg) else {
        return;
    };
    let hello = match decoded {
        Ok(ClientMessage {
            body: Some(C::Hello(h)),
        }) => h,
        Ok(_) => {
            let _ = send(
                &d,
                sock,
                server(S::Error(Error {
                    message: "say hello first".into(),
                })),
                enc,
            )
            .await;
            return;
        }
        Err(e) => {
            let _ = send(
                &d,
                sock,
                server(S::Error(Error {
                    message: format!("not a message: {e}"),
                })),
                enc,
            )
            .await;
            return;
        }
    };
    if !mason_protocol::accepts(hello.protocol) {
        // Too old (or newer than this daemon): say what is needed, in a Welcome the
        // client can still read, so that it can stay read-only and tell its user why.
        let mut msg = format!(
            "this daemon serves protocols {} to {PROTOCOL}, not {}",
            mason_protocol::MIN_PROTOCOL,
            hello.protocol
        );
        if hello.protocol < mason_protocol::MIN_PROTOCOL {
            msg.push_str(": this monitor is too old for this daemon; update the monitor");
        }
        let welcome = Welcome {
            protocol: PROTOCOL,
            seq: 0,
            resume: ResumeKind::UpToDate as i32,
            daemon: "masond".into(),
            demo: d.demo,
            version: d.cfg.runtime_sha.clone().unwrap_or_else(|| "dev".into()),
            min_protocol: mason_protocol::MIN_PROTOCOL,
            owner: false,
            role: String::new(),
            now_ms: crate::daemon::now_ms(),
        };
        let _ = send(&d, sock, server(S::Welcome(welcome)), enc).await;
        let _ = send(&d, sock, server(S::Error(Error { message: msg })), enc).await;
        return;
    }
    // Note this client for the update plan's lockout warning; the note ends with the connection.
    static CONNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _seen = hello.client.starts_with("mason-monitor").then(|| {
        d.monitors.add(
            CONNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            crate::monitor_lockout::Seen {
                client: hello.client.clone(),
                version: hello.client_version.clone(),
                protocol: hello.protocol,
            },
        )
    });
    // Subscribe to the bus before reading, so nothing slips between.
    let mut bus = d.bus.subscribe();
    let mut progress_bus = d.progress_bus.subscribe();
    let mut session_bus = d.session_bus.subscribe();
    let mut restart_bus = d.restart_bus.subscribe();
    let mut sub = Sub::default();
    if hello.commands_only {
        sub.views.clear();
    }
    let d2 = d.clone();
    let Ok(last) = on_view_pool(&d, move || d2.store.last_seq().unwrap_or(0)).await else {
        return;
    };
    let behind = last.saturating_sub(hello.last_seq);
    let resume = if hello.commands_only {
        ResumeKind::UpToDate
    } else if hello.last_seq == 0 || hello.last_seq > last || behind > RESUME_LIMIT {
        ResumeKind::Snapshot
    } else if behind == 0 {
        ResumeKind::UpToDate
    } else {
        ResumeKind::Events
    };
    let welcome = Welcome {
        protocol: PROTOCOL,
        seq: last,
        resume: resume as i32,
        daemon: "masond".into(),
        demo: d.demo,
        version: d.cfg.runtime_sha.clone().unwrap_or_else(|| "dev".into()),
        min_protocol: mason_protocol::MIN_PROTOCOL,
        // What the welcome tells a monitor is a hint for what to draw, not authority. On this Mac
        // the owner's local process may say whom it shows the screen to (`--as`), so a monitor can
        // be told to draw a non-owner's view; a device or an agent is what its credential says.
        owner: match principal {
            Principal::OwnerLocal => crate::attention::is_owner(&d, &hello.actor),
            other => other.is_owner(),
        },
        role: peer.as_ref().map_or("", |p| p.role.as_str()).to_string(),
        now_ms: crate::daemon::now_ms(),
    };
    let viewer_owner = welcome.owner;
    sub.owner = viewer_owner;
    if !send(&d, sock, server(S::Welcome(welcome)), enc).await {
        return;
    }
    let mut sent = last;
    let mut owed = false;
    let mut skip_progress_until = tokio::time::Instant::now();
    match resume {
        ResumeKind::Snapshot => {
            let (d2, sub_views) = (
                d.clone(),
                Sub {
                    views: sub.views.clone(),
                    project: sub.project.clone(),
                    task: sub.task,
                    editor_step: sub.editor_step.clone(),
                    cpu_span_ms: sub.cpu_span_ms,
                    disk_span_ms: sub.disk_span_ms,
                    row_bodies: sub.row_bodies,
                    release: sub.release,
                    diagnosis: sub.diagnosis.clone(),
                    downloads_by: sub.downloads_by.clone(),
                    downloads_other: sub.downloads_other,
                    timeline_span_ms: sub.timeline_span_ms,
                    graph_layout: sub.graph_layout.clone(),
                    graph_expanded: sub.graph_expanded.clone(),
                    projects: sub.projects.clone(),
                    session: sub.session,
                    owner: sub.owner,
                },
            );
            // Never an empty snapshot: wait for room, and failing that close, so
            // the client reconnects (and says so) rather than drawing nothing.
            let Ok((seq, views)) =
                on_view_pool(&d, move || compute(&d2, &sub_views, greeted)).await
            else {
                return;
            };
            sent = seq.max(last);
            let views = views
                .into_iter()
                .map(|(v, t)| {
                    note_view(&d, t);
                    v
                })
                .collect();
            if !send(&d, sock, server(S::Snapshot(Snapshot { seq, views })), enc).await {
                return;
            }
        }
        ResumeKind::Events => {
            // Only what was missed, then the views as they stand.
            let (d2, after) = (d.clone(), hello.last_seq);
            let Ok(events) =
                on_view_pool(&d, move || records(&d2, after, RESUME_LIMIT as usize + 1)).await
            else {
                return;
            };
            if let Some(l) = events.last() {
                sent = sent.max(l.seq);
            }
            if !send(&d, sock, server(S::Events(Events { events })), enc).await {
                return;
            }
            match push_views(&d, sock, &sub, greeted, enc).await {
                Push::Closed => return,
                Push::Busy => owed = true,
                Push::Sent => {}
            }
        }
        _ => {}
    }

    // Off the session loop: commands (concurrent, ordered only within one task) and
    // view rebuilds, which come back through `out`.
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Out>();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    {
        let d2 = d.clone();
        let client = crate::http::client_marker(&hello.client);
        let run = move |c: Command| {
            let (d3, client) = (d2.clone(), client.clone());
            async move { run_command_as(&d3, c, &principal, &client).await }
        };
        let out = out_tx.clone();
        let commands = dispatch_commands(cmd_rx, CONN_COMMANDS_IN_FLIGHT, run, move |r| {
            out.send(Out::Result(r)).is_ok()
        });
        tokio::spawn(crate::loop_label::labelled(
            d.clone(),
            "ws-commands",
            commands,
        ));
    }
    // At most one rebuild queued or running; a tick meanwhile only marks it dirty.
    // `gen` counts subscriptions; a build for an older one stops at its next view.
    let gen = Arc::new(AtomicU64::new(0));
    let mut pending = false;
    let mut dirty = false;
    let mut shown = Shown::default();
    // When the last rebuild started, how long to leave after that start before the next one
    // (`rebuild_gap` of how long the last took), and whether one waits for it to pass: a busy
    // bus asks for a rebuild many times a second, and the newest state is what the one rebuild
    // after the gap computes, so the ones skipped in between are not missed.
    let mut last_rebuild: Option<tokio::time::Instant> = None;
    let mut last_gap = std::time::Duration::ZERO;
    let mut gap_wait = false;
    // What the next rebuild serves (the oldest event not yet served), and what the running one
    // does.
    let mut ask: Option<Ask> = None;
    let mut launched: Option<Ask> = None;
    macro_rules! rebuild {
        () => {
            if pending {
                dirty = true;
            } else if !rebuild_due(last_rebuild, last_gap, tokio::time::Instant::now()) {
                gap_wait = true;
                dirty = false;
                owed = false;
            } else {
                pending = true;
                dirty = false;
                owed = false;
                gap_wait = false;
                last_rebuild = Some(tokio::time::Instant::now());
                let ordered = Sub {
                    views: build_order(&sub.views),
                    ..sub.clone()
                };
                let serving = ask.take().unwrap_or_else(|| Ask::now(Why::Event));
                launched = Some(serving);
                spawn_rebuild(&d, &out_tx, ordered, serving, sent, &gen);
            }
        };
    }
    if owed {
        owed = false;
        rebuild!();
    }

    // A badge can appear with nothing else changing (time passes): re-evaluate the lists
    // every `BADGE_EVERY`. The views are hashed, so only a changed view is sent (#2206).
    let mut badge_tick = tokio::time::interval(BADGE_EVERY);
    badge_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    badge_tick.reset();
    loop {
        tokio::select! {
            _ = badge_tick.tick(), if sub.views.iter().any(|v| matches!(
                v, ViewKind::Sidebar | ViewKind::Home | ViewKind::TaskGraph | ViewKind::TaskDetail)) => {
                ask.get_or_insert_with(|| Ask::now(Why::Event));
                rebuild!();
            }
            // A rebuild that waited out the gap.
            _ = tokio::time::sleep_until(last_rebuild.map_or_else(tokio::time::Instant::now, |t| t + last_gap)), if gap_wait && !pending => {
                rebuild!();
            }
            // Views are owed (the pool was busy): try again shortly, no event needed.
            _ = tokio::time::sleep(VIEW_RETRY), if owed => {
                rebuild!();
            }
            Some(o) = out_rx.recv() => {
                match o {
                    Out::Result(r) => {
                        if !send(&d, sock, server(S::Result(r)), enc).await { return }
                    }
                    Out::Events(events) => {
                        sent = events.last().map_or(sent, |r| r.seq);
                        if !send(&d, sock, server(S::Events(Events { events })), enc).await { return }
                    }
                    // Stale if the subscription has changed since it was built.
                    Out::View { gen: g, seq, view, timing } => {
                        if g == gen.load(Ordering::SeqCst) {
                            note_view(&d, *timing);
                            if !send_views(&d, sock, seq, vec![*view], &mut shown, enc).await {
                                return;
                            }
                        }
                    }
                    Out::Rebuilt { gen: g, at, ok } => {
                        pending = false;
                        if let Some(t) = last_rebuild {
                            last_gap = rebuild_gap(at.saturating_duration_since(t));
                        }
                        if !ok {
                            owed = true;
                            dirty = false;
                            ask = launched.or(ask);
                            continue;
                        }
                        if g != gen.load(Ordering::SeqCst) {
                            // The subscription changed meanwhile: its views go out at once.
                            dirty = true;
                            last_rebuild = None;
                        }
                        if dirty {
                            rebuild!();
                        }
                    }
                    // The pool had no room for the newly asked-for views: they are owed, and a
                    // rebuild brings them.
                    Out::FirstRefused { gen: g, ask: refused } => {
                        if g == gen.load(Ordering::SeqCst) {
                            owed = true;
                            ask = Some(refused);
                        }
                    }
                }
            }
            incoming = sock.recv() => {
                let Some(Ok(msg)) = incoming else { return };
                if matches!(msg, Message::Close(_)) { return }
                let Some((_, decoded)) = decode(&msg) else { continue };
                match decoded {
                    Err(e) => {
                        if !send(&d, sock, server(S::Error(Error { message: format!("not a message: {e}") })), enc).await { return }
                    }
                    Ok(ClientMessage { body: Some(C::Ping(p)) }) => {
                        if !send(&d, sock, server(S::Pong(Pong { nonce: p.nonce })), enc).await { return }
                    }
                    Ok(ClientMessage { body: Some(C::Subscribe(s)) }) => {
                        let asked_at = Instant::now();
                        let old = std::mem::replace(&mut sub, Sub {
                            views: s.views.iter().filter_map(|v| ViewKind::try_from(*v).ok()).collect(),
                            project: s.project,
                            task: s.task,
                            editor_step: s.editor_step,
                            cpu_span_ms: s.cpu_span_ms,
                            disk_span_ms: s.disk_span_ms,
                            row_bodies: s.row_bodies,
                            release: s.release,
                            diagnosis: s.diagnosis,
                            downloads_by: s.downloads_by,
                            downloads_other: s.downloads_other,
                            timeline_span_ms: s.timeline_span_ms,
                            graph_layout: s.graph_layout,
                            graph_expanded: s.graph_expanded,
                            projects: s.projects,
                            session: s.session,
                            owner: viewer_owner,
                        });
                        gen.fetch_add(1, Ordering::SeqCst);
                        // What the client did not have (or what follows the task or project
                        // it changed) goes first, on its own job.
                        let moved = old.project != sub.project || old.projects != sub.projects;
                        let first: Vec<ViewKind> = build_order(&sub.views).into_iter().filter(|k| {
                            !old.views.contains(k)
                                || (moved && project_scoped(*k))
                                || (*k == ViewKind::TaskDetail && old.task != sub.task)
                                || (*k == ViewKind::Release && old.release != sub.release)
                                || (*k == ViewKind::Diagnosis && old.diagnosis != sub.diagnosis)
                                || (*k == ViewKind::Downloads
                                    && (old.downloads_by != sub.downloads_by
                                        || old.downloads_other != sub.downloads_other))
                                || (*k == ViewKind::Timeline && old.timeline_span_ms != sub.timeline_span_ms)
                                || (*k == ViewKind::TaskGraph && (old.graph_layout != sub.graph_layout
                                    || old.graph_expanded != sub.graph_expanded))
                                || (*k == ViewKind::Editor && old.editor_step != sub.editor_step)
                                || (*k == ViewKind::CpuHistory && old.cpu_span_ms != sub.cpu_span_ms)
                                || (*k == ViewKind::DiskHistory && old.disk_span_ms != sub.disk_span_ms)
                        }).collect();
                        // A view asked for again, or for another project, goes out whole.
                        if moved || !first.is_empty() {
                            shown.hash.clear();
                        }
                        let why = if moved { Why::ProjectChange } else { Why::NewPage };
                        let subscribed = Ask { at: asked_at, why };
                        // With nothing to build first, the rebuild is what was asked for.
                        ask = first.is_empty().then_some(subscribed);
                        if !first.is_empty() {
                            spawn_first(&d, &out_tx, Sub { views: first, ..sub.clone() }, subscribed, &gen);
                        }
                        // Then the rest, as one rebuild once any running one lands. A new
                        // subscription is not held back by the gap.
                        last_rebuild = None;
                        if pending { dirty = true } else { rebuild!(); }
                    }
                    Ok(ClientMessage { body: Some(C::Command(c)) }) => {
                        if cmd_tx.send(c).is_err() { return }
                    }
                    Ok(_) => {
                        if !send(&d, sock, server(S::Error(Error { message: "unexpected message".into() })), enc).await { return }
                    }
                }
            }
            update = progress_bus.recv() => {
                use tokio::sync::broadcast::error::RecvError;
                let u = match update {
                    Ok(u) => u,
                    // Missed some: the next one carries the whole record anyway.
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                if !wants_progress(&d, &sub, &u) { continue }
                let m = StepProgress {
                    seq: sent,
                    task: u.task,
                    run: u.run,
                    step: u.cell.step.clone(),
                    progress: Some(u.cell),
                    now_ms: u.now_ms,
                    log: u.log,
                };
                // A slow reader gets no progress for a while: the next one is whole.
                if tokio::time::Instant::now() < skip_progress_until { continue }
                let began = tokio::time::Instant::now();
                if !send(&d, sock, server(S::StepProgress(m)), enc).await { return }
                skip_progress_until = progress_pause(began, began.elapsed());
            }
            note = restart_bus.recv() => {
                let Ok(n) = note else { continue };
                let m = Restarting {
                    reason: n.reason.clone(),
                    to: n.to.clone(),
                    expected_back_ms: n.expected_back_ms as i64,
                    planned_downtime_ms: n.planned_downtime_ms as i64,
                };
                let ok = send(&d, sock, server(S::Restarting(m)), enc).await;
                // Counted either way, so the announcer does not wait for a session that is gone.
                d.restart_acks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if !ok { return }
            }
            push = session_bus.recv() => {
                use tokio::sync::broadcast::error::RecvError;
                let u = match push {
                    Ok(u) => u,
                    // Missed some: the next update carries the partial text whole, and a
                    // client that notices a gap in `after` fetches the session again.
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                if sub.session == 0 || sub.session != u.session { continue }
                let m = SessionUpdate {
                    session: u.session,
                    after: u.after,
                    messages: u.rows.iter().map(|r| OwnerMessage {
                        id: r.id,
                        role: r.role.clone(),
                        text: r.text.clone(),
                        at_ms: r.at_ms,
                        kind: if r.kind.is_empty() { r.role.clone() } else { r.kind.clone() },
                        meta: r.meta.clone(),
                    }).collect(),
                    partial: u.partial.clone(),
                    working: u.working,
                };
                if !send(&d, sock, server(S::SessionUpdate(m)), enc).await { return }
            }
            tick = bus.recv() => {
                match tick {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return,
                }
                ask.get_or_insert_with(|| Ask::now(Why::Event));
                // A burst of events is one update.
                tokio::time::sleep(Duration::from_millis(10)).await;
                while bus.try_recv().is_ok() {}
                rebuild!();
            }
        }
    }
}

/// Until when progress pushes are dropped, after one that took `took` to send.
fn progress_pause(began: tokio::time::Instant, took: Duration) -> tokio::time::Instant {
    if took >= SLOW_SEND {
        began + took * 2
    } else {
        began
    }
}

/// Does a subscription show this run's row? The task it watches, or a list
/// (sidebar, home) of its project.
fn wants_progress(d: &Daemon, sub: &Sub, u: &crate::progress::Update) -> bool {
    if sub.views.is_empty() {
        return false;
    }
    if sub.task == u.task {
        return true;
    }
    let lists = sub.views.iter().any(|v| {
        matches!(
            v,
            ViewKind::Sidebar | ViewKind::Home | ViewKind::TaskGraph | ViewKind::Timeline
        )
    });
    lists
        && (sub.project.is_empty()
            || d.project(ProjectId(u.project))
                .is_some_and(|p| p.id == sub.project))
}

/// How often the task lists are re-evaluated for a health badge that time alone brings.
const BADGE_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// The most time left between the starts of two rebuilds of one subscription.
const MAX_REBUILD_GAP: std::time::Duration = std::time::Duration::from_secs(1);

/// How many times as long as a rebuild took the next one waits to start, so rebuilds use at
/// most about a fifth of a core.
const REBUILD_GAP_FACTOR: u32 = 4;

/// The least time between the starts of two rebuilds of one subscription, given how long the
/// last took. Events that come in meanwhile are served by the one rebuild after it (it reads
/// the newest state), so a busy bus does not recompute every view back to back, while a cheap
/// rebuild (a small store) is followed by the next at once and only an expensive one is spaced.
fn rebuild_gap(took: std::time::Duration) -> std::time::Duration {
    took.saturating_mul(REBUILD_GAP_FACTOR).min(MAX_REBUILD_GAP)
}

/// Whether a rebuild may start at `now`, the last one having started at `last` and asking for
/// `gap` before the next.
fn rebuild_due(
    last: Option<tokio::time::Instant>,
    gap: std::time::Duration,
    now: tokio::time::Instant,
) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= gap)
}

/// How soon to try again when the view pool was full.
const VIEW_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
/// How long a connecting client waits for the view pool before the socket is closed.
const VIEW_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Run `f` on the view pool, waiting a few seconds for room. `Err` means it
/// never ran (the pool stayed full, or the work was lost).
async fn on_view_pool<T: Send + 'static>(
    d: &Arc<Daemon>,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, crate::pool::PoolError> {
    use crate::pool::PoolError;
    let end = tokio::time::Instant::now() + VIEW_WAIT;
    let f = Arc::new(std::sync::Mutex::new(Some(f)));
    loop {
        let g = f.clone();
        let job = move || g.lock().ok().and_then(|mut o| o.take()).map(|f| f());
        // Accepted but never started (every thread stuck) also runs out of time.
        let r = match tokio::time::timeout_at(end, d.view_pool.run(job)).await {
            Ok(r) => r,
            Err(_) => return Err(PoolError::Busy),
        };
        match r {
            Ok(Some(v)) => return Ok(v),
            Ok(None) | Err(PoolError::Lost) => return Err(PoolError::Lost),
            Err(PoolError::Busy) if tokio::time::Instant::now() < end => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await
            }
            Err(PoolError::Busy) => return Err(PoolError::Busy),
        }
    }
}

/// Something finished off the session loop.
enum Out {
    Result(CommandResult),
    /// The events since `sent`, ahead of a rebuild's views.
    Events(Vec<EventRecord>),
    /// One view, as soon as it is built.
    View {
        gen: u64,
        seq: u64,
        view: Box<View>,
        timing: Box<Timing>,
    },
    /// A rebuild ended at `at`; not `ok` if it never ran or was lost.
    Rebuilt {
        gen: u64,
        at: tokio::time::Instant,
        ok: bool,
    },
    /// The newly asked-for views were never built.
    FirstRefused {
        gen: u64,
        ask: Ask,
    },
}

/// Build `sub`'s views on the pool thread, sending each as it is ready, until the session's
/// subscription is no longer `gen` or the session is gone.
fn stream_views(
    d: &Daemon,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
    sub: &Sub,
    ask: Ask,
    gen: u64,
    latest: &AtomicU64,
) {
    build_views(
        d,
        sub,
        ask,
        || latest.load(Ordering::SeqCst) == gen,
        |seq, v, t| {
            let (view, timing) = (Box::new(v), Box::new(t));
            out.send(Out::View {
                gen,
                seq,
                view,
                timing,
            })
            .is_ok()
        },
    );
}

fn spawn_rebuild(
    d: &Arc<Daemon>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
    sub: Sub,
    ask: Ask,
    after: u64,
    latest: &Arc<AtomicU64>,
) {
    let (d, out, latest) = (d.clone(), out.clone(), latest.clone());
    let gen = latest.load(Ordering::SeqCst);
    let labelled_d = d.clone();
    let task = async move {
        let (d2, out2) = (d.clone(), out.clone());
        let ok = d
            .view_pool
            .run(move || {
                // Events go out whatever the subscription has become.
                let events = records(&d2, after, 1000);
                if !events.is_empty() {
                    let _ = out2.send(Out::Events(events));
                }
                stream_views(&d2, &out2, &sub, ask, gen, &latest);
            })
            .await
            .is_ok();
        let at = tokio::time::Instant::now();
        let _ = out.send(Out::Rebuilt { gen, at, ok });
    };
    tokio::spawn(crate::loop_label::labelled(labelled_d, "ws-rebuild", task));
}

fn spawn_first(
    d: &Arc<Daemon>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
    sub: Sub,
    ask: Ask,
    latest: &Arc<AtomicU64>,
) {
    let (d, out, latest) = (d.clone(), out.clone(), latest.clone());
    let gen = latest.load(Ordering::SeqCst);
    let labelled_d = d.clone();
    let task = async move {
        let (d2, out2) = (d.clone(), out.clone());
        let res = d
            .view_pool
            .run(move || stream_views(&d2, &out2, &sub, ask, gen, &latest))
            .await;
        if res.is_err() {
            let _ = out.send(Out::FirstRefused { gen, ask });
        }
    };
    tokio::spawn(crate::loop_label::labelled(
        labelled_d,
        "ws-first-view",
        task,
    ));
}

type Kind = std::mem::Discriminant<mason_protocol::view::Body>;

/// What a session has been sent: the newest seq and a hash of the last encoding, per view kind.
#[derive(Default)]
struct Shown {
    seq: HashMap<Kind, u64>,
    hash: HashMap<Kind, u64>,
}

/// The hash of a view's encoded bytes (the seq left out, so only the content counts).
fn view_hash(v: View) -> (u64, View) {
    use std::hash::{Hash, Hasher};
    let m = server(S::View(ViewUpdate {
        seq: 0,
        view: Some(v),
    }));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    encode_server(&m, Encoding::Protobuf).hash(&mut h);
    let S::View(u) = m.body.expect("built above") else {
        unreachable!("built above")
    };
    (h.finish(), u.view.expect("built above"))
}

/// Send views, skipping any older than one of that kind already sent (two jobs can
/// finish out of order) and any identical to the last one sent.
async fn send_views(
    d: &Daemon,
    sock: &mut WebSocket,
    seq: u64,
    views: Vec<View>,
    shown: &mut Shown,
    e: Encoding,
) -> bool {
    for v in views {
        let Some(kind) = v.body.as_ref().map(std::mem::discriminant) else {
            continue;
        };
        if shown.seq.get(&kind).is_some_and(|s| *s > seq) {
            continue;
        }
        let newer = shown.seq.get(&kind).is_none_or(|s| *s < seq);
        shown.seq.insert(kind, seq);
        let (h, v) = view_hash(v);
        // A demo client waits for the step's seq, so it gets every view at every new seq.
        if shown.hash.insert(kind, h) == Some(h) && !(d.demo && newer) {
            continue;
        }
        if !send(
            d,
            sock,
            server(S::View(ViewUpdate { seq, view: Some(v) })),
            e,
        )
        .await
        {
            return false;
        }
    }
    true
}

enum Push {
    Sent,
    /// The pool was full or the work lost; the caller owes the views.
    Busy,
    Closed,
}

async fn push_views(
    d: &Arc<Daemon>,
    sock: &mut WebSocket,
    sub: &Sub,
    ask: Ask,
    e: Encoding,
) -> Push {
    let (d2, s2) = (
        d.clone(),
        Sub {
            views: sub.views.clone(),
            project: sub.project.clone(),
            task: sub.task,
            editor_step: sub.editor_step.clone(),
            cpu_span_ms: sub.cpu_span_ms,
            disk_span_ms: sub.disk_span_ms,
            row_bodies: sub.row_bodies,
            release: sub.release,
            diagnosis: sub.diagnosis.clone(),
            downloads_by: sub.downloads_by.clone(),
            downloads_other: sub.downloads_other,
            timeline_span_ms: sub.timeline_span_ms,
            graph_layout: sub.graph_layout.clone(),
            graph_expanded: sub.graph_expanded.clone(),
            projects: sub.projects.clone(),
            session: sub.session,
            owner: sub.owner,
        },
    );
    let Ok((seq, views)) = d.view_pool.run(move || compute(&d2, &s2, ask)).await else {
        return Push::Busy;
    };
    for (v, timing) in views {
        note_view(d, timing);
        if !send(
            d,
            sock,
            server(S::View(ViewUpdate { seq, view: Some(v) })),
            e,
        )
        .await
        {
            return Push::Closed;
        }
    }
    Push::Sent
}

// ---- commands --------------------------------------------------------------

/// What an HTTP-style call looks like for a command.
struct Call {
    method: &'static str,
    path: String,
    body: Option<Value>,
    /// The action this is, if it acts on a task: it must be in the task's
    /// allowed actions.
    needs: Option<(u64, &'static str)>,
}

/// A query value with what a URL needs escaped.
fn enc_q(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn call_for(c: &Command) -> Result<Call, String> {
    let post = |path: String, body: Option<Value>, needs: Option<(u64, &'static str)>| Call {
        method: "POST",
        path,
        body,
        needs,
    };
    Ok(match c.body.as_ref().ok_or("an empty command")? {
        Cmd::AddTask(a) => post(
            "/tasks".into(),
            Some(json!({
                "project": a.project, "title": a.title, "body": a.body,
                "priority": if a.priority.is_empty() { "normal" } else { &a.priority },
                "proposed": a.proposed, "explored": a.explored,
                "after": a.after,
            })),
            None,
        ),
        Cmd::Release(r) => {
            let (method, path, body) = crate::releases::commands::ws_call(
                &r.action,
                &crate::releases::commands::WsFields {
                    project: r.project.clone(),
                    train: r.train.clone(),
                    version: r.version.clone(),
                    id: r.id.clone(),
                    allow_empty: r.allow_empty,
                    dry_run: r.dry_run,
                    ci_override: r.ci_override.clone(),
                    tasks: r.tasks.clone(),
                    projects: r.projects.clone(),
                    plan: r.plan.clone(),
                    answer: r.answer.clone(),
                    plan_action: r.plan_action.clone(),
                    text: r.answer.clone(),
                    force: r.plan_action == "force",
                },
            )?;
            Call {
                method,
                path,
                body,
                needs: None,
            }
        }
        Cmd::CiSetup(c) => {
            if !matches!(c.action.as_str(), "start" | "open" | "connect") {
                return Err(format!("unknown CI setup action {:?}", c.action));
            }
            if !crate::config::valid_id(&c.project) {
                return Err(format!("not a project name: {:?}", c.project));
            }
            post(
                format!("/projects/{}/ci/setup/{}", c.project, c.action),
                None,
                None,
            )
        }
        Cmd::Cancel(t) => post(
            format!("/tasks/{}/cancel", t.task),
            None,
            Some((t.task, "cancel")),
        ),
        Cmd::Retry(r) => post(
            format!("/tasks/{}/retry", r.task),
            Some({
                let mut b = json!({});
                if !r.from.is_empty() {
                    b["to"] = json!(r.from);
                }
                if r.seen != 0 {
                    b["seen"] = json!(r.seen);
                }
                if r.restart {
                    b["restart"] = json!(true);
                }
                if !r.message.is_empty() {
                    b["message"] = json!(r.message);
                }
                b
            }),
            Some((r.task, "retry")),
        ),
        Cmd::Approve(t) => post(
            format!("/tasks/{}/approve", t.task),
            (!t.priority.is_empty()).then(|| json!({"priority": t.priority})),
            Some((t.task, "approve")),
        ),
        // No `needs`: a priority is not one of the task's `allowed_actions`
        // (clients draw buttons from those); the route checks who and when.
        Cmd::SetTaskPriority(p) => post(
            format!("/tasks/{}/priority", p.task),
            Some(json!({"priority": p.priority})),
            None,
        ),
        Cmd::Defer(t) => post(
            format!("/tasks/{}/defer", t.task),
            None,
            Some((t.task, "defer")),
        ),
        Cmd::Undefer(t) => post(
            format!("/tasks/{}/undefer", t.task),
            None,
            Some((t.task, "undefer")),
        ),
        Cmd::ApproveHold(h) => post(
            format!("/tasks/{}/approve", h.task),
            Some(json!({"diff_hash": h.diff_hash})),
            Some((h.task, "approve")),
        ),
        Cmd::Reject(r) => post(
            format!("/tasks/{}/reject", r.task),
            Some(json!({"reason": r.reason})),
            Some((r.task, "reject")),
        ),
        Cmd::ExploreAnyway(t) => post(
            format!("/tasks/{}/explore-anyway", t.task),
            None,
            Some((t.task, "explore_anyway")),
        ),
        Cmd::Answer(a) => post(
            format!("/tasks/{}/answer", a.task),
            Some(answer_body(a, &c.actor)),
            Some((a.task, "answer")),
        ),
        Cmd::Skip(s) => {
            let mut body = json!({"reason": c.reason, "owner": c.actor, "deferred": s.deferred});
            let mut action = "skip_test";
            match &s.scope {
                Some(skip::Scope::Suite(x)) => body["suite"] = json!(x),
                Some(skip::Scope::Step(x)) => body["step"] = json!(x),
                Some(skip::Scope::AllTests(true)) => {
                    body["all"] = json!(true);
                    action = "skip_all_tests";
                }
                Some(skip::Scope::AllTests(false)) | None => {
                    return Err("name a suite or a step to skip".into())
                }
            }
            post(
                format!("/tasks/{}/skip", s.task),
                Some(body),
                Some((s.task, action)),
            )
        }
        Cmd::LandNow(t) => post(
            format!("/tasks/{}/land-now", t.task),
            Some(json!({"reason": c.reason, "as": c.actor})),
            Some((t.task, "land_now")),
        ),
        Cmd::SetPlacement(p) => match p.scope.as_str() {
            "global" => post("/remote".into(), Some(json!({"mode": p.mode})), None),
            "project" => post(
                "/remote".into(),
                Some(json!({"mode": p.mode, "project": p.project})),
                None,
            ),
            "task" => post(
                format!("/tasks/{}/run_on", p.task),
                Some(json!({"to": p.mode})),
                None,
            ),
            other => return Err(format!("unknown placement scope {other:?}")),
        },
        Cmd::LandNowBatch(b) => post(
            format!("/batches/{}/land-now", b.batch),
            Some(json!({"as": c.actor})),
            None,
        ),
        Cmd::SetTierModel(m) => post(
            format!("/providers/mapping/{}", m.adapter),
            Some(json!({"tier": m.tier, "level": m.level, "model": m.model, "as": c.actor})),
            None,
        ),
        Cmd::CloseWindow(p) => post(
            format!("/projects/{}/landing/close-window", p.project),
            Some(json!({"as": c.actor})),
            None,
        ),
        Cmd::SetProviderLabel(l) => post(
            format!("/providers/{}/label", l.name),
            Some(json!({"label": l.label})),
            None,
        ),
        Cmd::Force(t) => post(
            format!("/tasks/{}/force", t.task),
            Some(json!({"reason": c.reason, "as": c.actor})),
            Some((t.task, "force")),
        ),
        Cmd::Unblock(u) => post(
            format!("/tasks/{}/unblock", u.task),
            Some(if u.all || u.from.is_empty() {
                json!({"all": true})
            } else {
                json!({"from": u.from})
            }),
            Some((u.task, "unblock")),
        ),
        Cmd::Block(b) => post(
            format!("/tasks/{}/block", b.task),
            Some(json!({"after": b.after})),
            Some((b.task, "block")),
        ),
        Cmd::Revive(t) => post(
            format!("/tasks/{}/revive", t.task),
            None,
            Some((t.task, "revive")),
        ),
        Cmd::Diagnose(t) => post(
            format!("/tasks/{}/diagnose", t.task),
            None,
            Some((t.task, "diagnose")),
        ),
        Cmd::PayDebt(x) => post(format!("/debts/{}/run", x.debt), None, None),
        Cmd::WaiveDebt(x) => post(
            format!("/debts/{}/waive", x.debt),
            Some(json!({"reason": c.reason, "as": c.actor})),
            None,
        ),
        Cmd::BatchDetail(b) => Call {
            method: "GET",
            path: format!("/batches/{}", b.batch),
            body: None,
            needs: None,
        },
        Cmd::BatchHistory(h) => Call {
            method: "GET",
            path: format!(
                "/batches?project={}&before={}&limit={}",
                enc_q(&h.project),
                h.before,
                h.limit
            ),
            body: None,
            needs: None,
        },
        Cmd::ListDebts(l) => Call {
            method: "GET",
            path: format!("/debts?unresolved=1&project={}", enc_q(&l.project)),
            body: None,
            needs: None,
        },
        Cmd::Pause(p) => post(
            "/pause".into(),
            Some(
                json!({"project": p.project, "mode": p.mode, "for_s": p.for_seconds, "owner": c.actor}),
            ),
            None,
        ),
        Cmd::Resume(r) => post(
            "/resume".into(),
            Some(json!({"project": r.project, "mode": r.mode})),
            None,
        ),
        Cmd::SetLimit(l) => post(
            "/resources/limit".into(),
            Some(json!({"resource": l.resource, "units": l.units})),
            None,
        ),
        Cmd::SetGate(g) => post(
            "/resources/gate".into(),
            Some(if g.reset {
                json!({"name": g.name, "value": null})
            } else {
                json!({"name": g.name, "value": g.value})
            }),
            None,
        ),
        Cmd::Raw(r) => Call {
            method: match r.method.to_uppercase().as_str() {
                "GET" => "GET",
                "POST" => "POST",
                "DELETE" => "DELETE",
                other => return Err(format!("method {other:?} is not part of the API")),
            },
            path: r.path.clone(),
            body: if r.json.is_empty() {
                None
            } else {
                Some(
                    serde_json::from_str(&r.json)
                        .map_err(|e| format!("the body is not JSON: {e}"))?,
                )
            },
            needs: None,
        },
    })
}

fn result(
    id: &str,
    ok: bool,
    status: u32,
    error: impl Into<String>,
    json: String,
) -> CommandResult {
    CommandResult {
        id: id.to_string(),
        ok,
        error: error.into(),
        status,
        json,
    }
}

/// Commands one connection may have running at once.
const CONN_COMMANDS_IN_FLIGHT: usize = 4;
/// Commands running at once across all connections, so one client cannot flood the
/// blocking pool.
const GLOBAL_COMMANDS_IN_FLIGHT: usize = 32;

fn global_commands() -> &'static Arc<tokio::sync::Semaphore> {
    static S: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    S.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(GLOBAL_COMMANDS_IN_FLIGHT)))
}

/// What a command is about, for the order it runs in: a task (or proposal), or an owner session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OrderKey {
    Task(u64),
    Session(u64),
}

/// The task or owner session a command is about, if it names one: commands on the same one keep
/// their send order; all others may overlap. A chat's Stop must not overtake the message whose turn
/// it stops: it would find no turn, and the turn would run on.
fn order_key(c: &Command) -> Option<OrderKey> {
    let call = call_for(c).ok()?;
    if let Some((t, _)) = call.needs {
        return Some(OrderKey::Task(t));
    }
    let mut parts = call.path.trim_start_matches('/').split('/');
    let (what, id) = (parts.next()?, parts.next()?);
    let key = match what {
        "tasks" | "proposals" => OrderKey::Task,
        "sessions" => OrderKey::Session,
        _ => return None,
    };
    id.split('?').next()?.parse().ok().map(key)
}

/// Run a connection's commands: at most `cap` at a time, in send order among those with
/// the same `order_key`, results handed to `emit` as they finish (clients match by id).
/// Stops when `emit` returns false or the sender is gone and all is done.
async fn dispatch_commands<F, Fut>(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    cap: usize,
    run: F,
    emit: impl Fn(CommandResult) -> bool + Send,
) where
    F: Fn(Command) -> Fut + Send,
    Fut: std::future::Future<Output = CommandResult> + Send + 'static,
{
    use std::collections::{HashSet, VecDeque};
    let (done_tx, mut done_rx) =
        tokio::sync::mpsc::unbounded_channel::<(Option<OrderKey>, CommandResult)>();
    let mut waiting: VecDeque<(Option<OrderKey>, Command)> = VecDeque::new();
    let mut active: HashSet<OrderKey> = HashSet::new();
    let mut running = 0usize;
    let mut open = true;
    loop {
        // Start what may start, scanning in send order.
        let mut i = 0;
        while i < waiting.len() && running < cap {
            let blocked = waiting[i].0.is_some_and(|k| active.contains(&k));
            if blocked {
                i += 1;
                continue;
            }
            let (key, c) = waiting.remove(i).expect("in range");
            if let Some(k) = key {
                active.insert(k);
            }
            running += 1;
            let fut = run(c);
            let tx = done_tx.clone();
            tokio::spawn(async move {
                let _permit = global_commands().clone().acquire_owned().await.ok();
                let r = fut.await;
                let _ = tx.send((key, r));
            });
        }
        if !open && running == 0 && waiting.is_empty() {
            return;
        }
        tokio::select! {
            c = rx.recv(), if open => match c {
                Some(c) => {
                    let k = order_key(&c);
                    waiting.push_back((k, c));
                }
                None => open = false,
            },
            Some((key, r)) = done_rx.recv() => {
                running -= 1;
                if let Some(k) = key {
                    active.remove(&k);
                }
                if !emit(r) {
                    return;
                }
            }
        }
    }
}

/// Run a command through the same router the HTTP API uses, as a monitor would send it. For a call
/// made in-process (tests): no credential was presented, so nothing is derived and the command's
/// own actor is the identity, as before. A session never comes here: its principal was derived at
/// the upgrade and every command carries it (`run_command_as`).
pub async fn run_command(d: &Arc<Daemon>, c: Command) -> CommandResult {
    dispatch(d, c, None, "monitor").await
}

/// As `run_command`, for the session's principal: the route access table decides whether it may
/// make the call, the actor is the one derived from it, never the one the client names (that is
/// kept as a display note), and a viewer's token changes nothing. `client` is what the session's
/// hello named (`http::client_marker`), recorded with an intervention.
pub async fn run_command_as(
    d: &Arc<Daemon>,
    c: Command,
    principal: &Principal,
    client: &str,
) -> CommandResult {
    dispatch(d, c, Some(principal), client).await
}

async fn dispatch(
    d: &Arc<Daemon>,
    c: Command,
    principal: Option<&Principal>,
    client: &str,
) -> CommandResult {
    let id = c.id.clone();
    let call = match call_for(&c) {
        Ok(x) => x,
        Err(e) => return result(&id, false, 400, e, String::new()),
    };
    if let Some(principal) = principal {
        // Decide on the parsed path, without its query or fragment.
        let Ok(uri) = call.path.parse::<axum::http::Uri>() else {
            return result(&id, false, 400, "the path does not parse", String::new());
        };
        let decided = uri.path();
        if !mason_core::access::is_self_push(call.method, decided) {
            if let mason_core::access::Access::Refuse(code, why) =
                mason_core::access::authorize(principal.kind(), call.method, decided)
            {
                return result(&id, false, u32::from(code), why, String::new());
            }
        }
    }
    // A command outside the task's allowed actions is refused: the list in
    // the view is the one rule.
    if let Some((task, action)) = call.needs {
        let d2 = d.clone();
        let verdict = d
            .pool
            .run(move || {
                let w = d2.world().map_err(|e| e.to_string())?;
                let t = w
                    .tasks
                    .get(&TaskId(task))
                    .ok_or(format!("no task #{task}"))?;
                let ctx = Ctx::new(&d2, &w);
                if ctx.allowed_actions(t).iter().any(|a| a == action) {
                    Ok(())
                } else {
                    Err(format!(
                        "{action} is not available for task #{task} while it is {}",
                        mason_store::state_name(t.state)
                    ))
                }
            })
            .await
            .unwrap_or_else(|_| Err("the daemon is busy".into()));
        if let Err(e) = verdict {
            let status = if e.starts_with("no task") { 404 } else { 409 };
            return result(&id, false, status, e, String::new());
        }
    }
    let mut req = axum::http::Request::builder()
        .method(call.method)
        .uri(&call.path);
    // (Only a request that has a body says it is JSON.)
    if call.body.is_some() {
        req = req.header("content-type", "application/json");
    }
    // What the client wrote as its actor is a note (`x-mason-display`); the identity the handlers
    // check is the one derived from the principal.
    if !c.actor.is_empty() {
        req = req.header("x-mason-as", c.actor.replace(['\r', '\n'], " "));
    }
    if !c.reason.is_empty() {
        req = req.header("x-mason-reason", c.reason.replace(['\r', '\n'], " "));
    }
    let body = call.body.map_or_else(String::new, |b| b.to_string());
    let Ok(mut req) = req.body(axum::body::Body::from(body)) else {
        return result(&id, false, 400, "that is not a valid path", String::new());
    };
    if let Some(principal) = principal {
        crate::principal::rewrite_identity(req.headers_mut(), d, principal);
        req.extensions_mut().insert(*principal);
    }
    // The client's name is for the intervention record only: nothing decides on it.
    if let Ok(v) = axum::http::HeaderValue::from_str(client) {
        req.headers_mut().insert("x-mason-client", v);
    }
    let resp = match crate::http::api_router(d.clone()).oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).to_string();
    if status.is_success() {
        result(&id, true, u32::from(status.as_u16()), "", text)
    } else {
        let error = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        result(&id, false, u32::from(status.as_u16()), error, text)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_page_is_built_first_then_the_sidebar_and_header() {
        use ViewKind::*;
        // What the monitors send: the general views, the page's, then Releases.
        let sent = |page: &[ViewKind]| {
            let mut v = vec![Header, Sidebar, Home, Usage];
            v.extend_from_slice(page);
            if !v.contains(&Releases) {
                v.push(Releases);
            }
            v
        };
        let rest = [Home, Usage, Releases];
        for page in [
            &[TaskDetail][..],
            &[Landing],
            &[Landed],
            &[Projects, Landing],
            &[Timeline],
            &[CpuHistory, DiskHistory],
            &[Release],
            &[Downloads],
            &[Landing, CpuHistory, DiskHistory, TaskGraph],
            &[TaskGraph],
            &[Editor],
            &[Diagnosis],
        ] {
            let want = [page, &[Sidebar, Header], &rest[..]].concat();
            assert_eq!(build_order(&sent(page)), want, "{page:?}");
        }
        // Home with nothing of its own, and the Releases page: the same subscription.
        assert_eq!(
            build_order(&sent(&[])),
            [Releases, Home, Sidebar, Header, Usage]
        );
        assert_eq!(
            build_order(&[Header, Sidebar, Home]),
            [Home, Sidebar, Header]
        );
        // A page this daemon does not know asks for nothing more than the general views; a
        // hidden window for less.
        assert_eq!(build_order(&[Header, Sidebar]), [Sidebar, Header]);
        assert_eq!(build_order(&[]), []);
    }

    #[test]
    fn a_rebuild_waits_for_the_gap_after_the_last_one() {
        let t0 = tokio::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let gap = ms(400);
        assert!(rebuild_due(None, gap, t0), "the first goes at once");
        assert!(!rebuild_due(Some(t0), gap, t0));
        assert!(!rebuild_due(Some(t0), gap, t0 + gap - ms(1)));
        assert!(rebuild_due(Some(t0), gap, t0 + gap));
        // A clock that reads earlier than the last start does not underflow.
        assert!(!rebuild_due(Some(t0 + gap), gap, t0));
    }

    #[test]
    fn a_cheap_rebuild_is_followed_at_once_and_an_expensive_one_is_spaced() {
        let t0 = tokio::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        // Nothing measurable: the next is due at once.
        assert_eq!(rebuild_gap(ms(0)), ms(0));
        assert!(rebuild_due(Some(t0), rebuild_gap(ms(0)), t0));
        // A few milliseconds: a few times that, far under a client's latency budget.
        assert_eq!(rebuild_gap(ms(5)), ms(20));
        assert!(rebuild_gap(ms(5)) < ms(100));
        // Hundreds of milliseconds: it waits, and is capped.
        assert!(!rebuild_due(Some(t0), rebuild_gap(ms(200)), t0 + ms(100)));
        assert!(rebuild_due(Some(t0), rebuild_gap(ms(200)), t0 + ms(800)));
        assert_eq!(rebuild_gap(ms(5000)), MAX_REBUILD_GAP);
    }

    #[test]
    fn an_answer_carries_its_context_only_when_there_is_some() {
        let mut a = Answer {
            task: 1,
            answer: "2".into(),
            card_hash: "h".into(),
            context: String::new(),
            steps_run: String::new(),
            cancel_wait: false,
        };
        assert!(answer_body(&a, "me").get("context").is_none());
        a.context = "the flaky one".into();
        assert_eq!(answer_body(&a, "me")["context"], "the flaky one");
    }

    #[test]
    fn an_answer_carries_steps_run_only_when_it_is_a_json_object() {
        let mut a = Answer {
            task: 1,
            answer: "2".into(),
            card_hash: "h".into(),
            ..Default::default()
        };
        assert!(answer_body(&a, "me").get("steps_run").is_none());
        a.steps_run = "not json".into();
        assert!(answer_body(&a, "me").get("steps_run").is_none());
        a.steps_run = r#"{"version":1,"steps":[{"status":"done"}]}"#.into();
        assert_eq!(answer_body(&a, "me")["steps_run"]["version"], 1);
        // Dropping a wait sends no answer and no card hash (task 4302).
        a.cancel_wait = true;
        assert_eq!(
            answer_body(&a, "me"),
            json!({"cancel_wait": true, "as": "me"})
        );
    }

    use super::*;

    fn cmd(id: &str, body: Cmd) -> Command {
        Command {
            id: id.into(),
            body: Some(body),
            ..Default::default()
        }
    }
    #[test]
    fn a_release_command_is_the_route_of_the_same_name() {
        let c = cmd(
            "r",
            Cmd::Release(mason_protocol::ReleaseCommand {
                action: "retry".into(),
                id: "v1.0.0-3".into(),
                ..Default::default()
            }),
        );
        let call = call_for(&c).unwrap();
        assert_eq!(
            (call.method, call.path.as_str()),
            ("POST", "/releases/v1.0.0-3/retry")
        );
        let c = cmd(
            "r",
            Cmd::Release(mason_protocol::ReleaseCommand {
                action: "start".into(),
                project: "star".into(),
                dry_run: true,
                ..Default::default()
            }),
        );
        let call = call_for(&c).unwrap();
        assert_eq!(call.path, "/releases/start");
        assert_eq!(call.body.unwrap()["dry_run"], true);
        let c = cmd(
            "r",
            Cmd::Release(mason_protocol::ReleaseCommand {
                action: "night-first".into(),
                projects: vec!["star".into(), "mason".into()],
                ..Default::default()
            }),
        );
        let call = call_for(&c).unwrap();
        assert_eq!(call.path, "/releases/night/request");
        assert_eq!(
            call.body.unwrap(),
            serde_json::json!({"request": "first", "projects": ["star", "mason"]})
        );
        let c = cmd(
            "r",
            Cmd::Release(mason_protocol::ReleaseCommand {
                action: "publish".into(),
                ..Default::default()
            }),
        );
        assert!(call_for(&c).is_err());
    }

    #[test]
    fn a_ci_setup_command_is_the_route_of_its_action() {
        let ci = |action: &str| {
            cmd(
                "c",
                Cmd::CiSetup(mason_protocol::CiSetupCommand {
                    action: action.into(),
                    project: "star".into(),
                }),
            )
        };
        for action in ["start", "open"] {
            let call = call_for(&ci(action)).unwrap();
            assert_eq!(call.method, "POST");
            assert_eq!(call.path, format!("/projects/star/ci/setup/{action}"));
        }
        assert!(call_for(&ci("remove")).is_err());
    }

    #[test]
    fn set_task_priority_posts_to_the_priority_route() {
        let c = cmd(
            "p",
            Cmd::SetTaskPriority(mason_protocol::SetTaskPriority {
                task: 12,
                priority: "urgent".into(),
            }),
        );
        let call = call_for(&c).unwrap();
        assert_eq!(call.method, "POST");
        assert_eq!(call.path, "/tasks/12/priority");
        assert_eq!(call.body.unwrap()["priority"], "urgent");
    }

    #[test]
    fn set_provider_label_posts_to_the_label_route() {
        let c = cmd(
            "p",
            Cmd::SetProviderLabel(mason_protocol::SetProviderLabel {
                name: "alpha".into(),
                label: "Work".into(),
            }),
        );
        let call = call_for(&c).unwrap();
        assert_eq!(call.method, "POST");
        assert_eq!(call.path, "/providers/alpha/label");
        assert_eq!(call.body.unwrap()["label"], "Work");
    }

    fn approve(id: &str, task: u64) -> Command {
        cmd(
            id,
            Cmd::Approve(mason_protocol::ApproveTask {
                task,
                ..Default::default()
            }),
        )
    }
    fn retry(id: &str, task: u64) -> Command {
        cmd(
            id,
            Cmd::Retry(mason_protocol::Retry {
                task,
                ..Default::default()
            }),
        )
    }
    fn ssh(id: &str) -> Command {
        cmd(
            id,
            Cmd::Raw(mason_protocol::Raw {
                method: "POST".into(),
                path: "/projects/x/ssh-key".into(),
                json: String::new(),
            }),
        )
    }

    /// A fake runner: ids listed in `held` wait on a latch; every start is logged.
    struct Fake {
        latch: Arc<tokio::sync::Notify>,
        held: Vec<String>,
        started: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl Fake {
        fn new(held: &[&str]) -> Self {
            Fake {
                latch: Arc::new(tokio::sync::Notify::new()),
                held: held.iter().map(|s| s.to_string()).collect(),
                started: Arc::default(),
            }
        }
        fn runner(
            &self,
        ) -> impl Fn(Command) -> std::pin::Pin<Box<dyn std::future::Future<Output = CommandResult> + Send>>
        {
            let (latch, held, started) =
                (self.latch.clone(), self.held.clone(), self.started.clone());
            move |c: Command| {
                let (latch, held, started) = (latch.clone(), held.clone(), started.clone());
                Box::pin(async move {
                    started.lock().unwrap().push(c.id.clone());
                    if held.contains(&c.id) {
                        latch.notified().await;
                    }
                    result(&c.id, true, 200, "", String::new())
                })
            }
        }
    }

    fn start(
        fake: &Fake,
        cap: usize,
    ) -> (
        tokio::sync::mpsc::UnboundedSender<Command>,
        tokio::sync::mpsc::UnboundedReceiver<CommandResult>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (otx, orx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(dispatch_commands(rx, cap, fake.runner(), move |r| {
            otx.send(r).is_ok()
        }));
        (tx, orx)
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_command_does_not_delay_one_for_another_task() {
        let fake = Fake::new(&["ssh"]);
        let (tx, mut rx) = start(&fake, 4);
        tx.send(ssh("ssh")).unwrap();
        tx.send(approve("a", 7)).unwrap();
        let r = rx.recv().await.unwrap();
        assert_eq!(r.id, "a", "results carry their command ids");
        fake.latch.notify_one();
        assert_eq!(rx.recv().await.unwrap().id, "ssh");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_for_the_message_sent_before_it() {
        let chat = |id: &str, what: &str| {
            cmd(
                id,
                Cmd::Raw(mason_protocol::Raw {
                    method: "POST".into(),
                    path: format!("/sessions/7/{what}"),
                    json: "{}".into(),
                }),
            )
        };
        let fake = Fake::new(&["message"]);
        let (tx, mut rx) = start(&fake, 4);
        tx.send(chat("message", "messages")).unwrap();
        tx.send(chat("stop", "stop")).unwrap();
        // Task 7 is not session 7: it overtakes them.
        tx.send(approve("task", 7)).unwrap();
        assert_eq!(rx.recv().await.unwrap().id, "task");
        assert_eq!(*fake.started.lock().unwrap(), vec!["message", "task"]);
        fake.latch.notify_one();
        assert_eq!(rx.recv().await.unwrap().id, "message");
        assert_eq!(rx.recv().await.unwrap().id, "stop");
    }

    #[tokio::test(start_paused = true)]
    async fn commands_for_one_task_complete_in_send_order() {
        let fake = Fake::new(&["a"]);
        let (tx, mut rx) = start(&fake, 4);
        tx.send(approve("a", 7)).unwrap();
        tx.send(retry("b", 7)).unwrap();
        tx.send(approve("c", 8)).unwrap();
        assert_eq!(rx.recv().await.unwrap().id, "c");
        // b has not started while a is held.
        assert_eq!(*fake.started.lock().unwrap(), vec!["a", "c"]);
        fake.latch.notify_one();
        assert_eq!(rx.recv().await.unwrap().id, "a");
        assert_eq!(rx.recv().await.unwrap().id, "b");
    }

    #[tokio::test(start_paused = true)]
    async fn more_than_the_cap_queue_rather_than_run() {
        let fake = Fake::new(&["1", "2"]);
        let (tx, mut rx) = start(&fake, 2);
        for (i, id) in ["1", "2", "3"].iter().enumerate() {
            tx.send(approve(id, 10 + i as u64)).unwrap();
        }
        // Let everything settle with 1 and 2 held: 3 is queued, not started.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*fake.started.lock().unwrap(), vec!["1", "2"]);
        fake.latch.notify_one();
        assert!(rx.recv().await.is_some());
        assert_eq!(fake.started.lock().unwrap().len(), 3);
    }

    #[test]
    fn order_keys_name_the_task() {
        assert_eq!(order_key(&approve("x", 5)), Some(OrderKey::Task(5)));
        assert_eq!(order_key(&ssh("x")), None);
        let raw = |p: &str| {
            cmd(
                "x",
                Cmd::Raw(mason_protocol::Raw {
                    method: "POST".into(),
                    path: p.into(),
                    json: String::new(),
                }),
            )
        };
        assert_eq!(order_key(&raw("/tasks/9/session")), Some(OrderKey::Task(9)));
        assert_eq!(
            order_key(&raw("/proposals/4/publish")),
            Some(OrderKey::Task(4))
        );
        // A chat's message and the Stop after it; not the same thing as task 7.
        for p in ["/sessions/7/messages", "/sessions/7/stop", "/sessions/7"] {
            assert_eq!(order_key(&raw(p)), Some(OrderKey::Session(7)), "{p}");
        }
        assert_eq!(order_key(&raw("/sessions?state=all")), None);
        assert_eq!(order_key(&raw("/sessions/choices")), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_that_never_completes_times_out_in_virtual_time() {
        let r = within(WS_SEND_TIMEOUT, std::future::pending()).await;
        assert_eq!(r, Sent::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn a_prompt_send_and_a_failed_one_are_told_apart() {
        assert_eq!(within(WS_SEND_TIMEOUT, async { Ok(()) }).await, Sent::Ok);
        let failed = within(WS_SEND_TIMEOUT, async { Err(axum::Error::new("closed")) }).await;
        assert_eq!(failed, Sent::Failed);
    }

    #[tokio::test(start_paused = true)]
    async fn progress_is_dropped_only_after_a_slow_send() {
        let t = tokio::time::Instant::now();
        assert_eq!(progress_pause(t, Duration::from_millis(1)), t);
        let until = progress_pause(t, SLOW_SEND);
        assert!(until > t);
        tokio::time::advance(SLOW_SEND * 2).await;
        assert!(tokio::time::Instant::now() >= until, "it drains again");
    }
}
