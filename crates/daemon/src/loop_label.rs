// SPDX-License-Identifier: GPL-3.0-or-later

//! Names the work running on the event loop, so that a stall says what held it (#3741).
//!
//! [`labelled`] wraps a future: each poll is marked with its label while it runs and timed. A
//! poll of at least `stall_threshold` is remembered, and [`Daemon::record_stall`], which the
//! watchdog calls only after the loop is free again, names the longest one inside the stall.

use crate::daemon::Daemon;
use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use std::cell::Cell;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// How many slow polls are kept between two stall records.
const KEPT: usize = 32;

thread_local! {
    /// Slow polls recorded on this thread, so that an outer wrapper can tell an inner one
    /// has already named its slow poll.
    static RECORDED: Cell<u64> = const { Cell::new(0) };
}

struct SlowPoll {
    label: &'static str,
    took: Duration,
    thread: ThreadId,
    ended: Instant,
}

/// The slow polls since the last stall was recorded.
#[derive(Default)]
pub(crate) struct SlowPolls(Mutex<Vec<SlowPoll>>);

impl SlowPolls {
    fn push(&self, label: &'static str, took: Duration) {
        let mut v = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if v.len() == KEPT {
            v.remove(0);
        }
        v.push(SlowPoll {
            label,
            took,
            thread: std::thread::current().id(),
            ended: Instant::now(),
        });
        RECORDED.set(RECORDED.get() + 1);
    }

    /// The label of the longest slow poll on `me` that ended within a stall of `late` that is
    /// seen at `now`. Forgets every slow poll: each belongs to at most one stall.
    pub(crate) fn take_worst(
        &self,
        me: ThreadId,
        late: Duration,
        now: Instant,
    ) -> Option<&'static str> {
        let all = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        let window = late.saturating_add(Duration::from_millis(50));
        all.into_iter()
            .filter(|p| p.thread == me && now.saturating_duration_since(p.ended) <= window)
            .max_by_key(|p| p.took)
            .map(|p| p.label)
    }
}

/// A future whose polls carry a label. See [`labelled`].
pub struct Labelled<F> {
    d: Arc<Daemon>,
    label: &'static str,
    fut: Pin<Box<F>>,
}

/// Run `fut` with every poll marked as `label`; a poll that holds the thread for at least
/// `stall_threshold` is named by the stall it causes.
pub fn labelled<F: Future>(d: Arc<Daemon>, label: &'static str, fut: F) -> Labelled<F> {
    Labelled {
        d,
        label,
        fut: Box::pin(fut),
    }
}

impl<F: Future> Future for Labelled<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let (d, label) = (Arc::clone(&self.d), self.label);
        let before = d.swap_work(label);
        let recorded = RECORDED.get();
        let start = Instant::now();
        let out = self.fut.as_mut().poll(cx);
        let took = start.elapsed();
        d.restore_work(before);
        if took >= d.cfg.stall_threshold && RECORDED.get() == recorded {
            d.slow_polls.push(label, took);
        }
        out
    }
}

/// The method and route pattern, with no ids in it. Kept for the life of the process: there
/// are only as many as there are routes.
fn route_label(method: &Method, route: Option<&MatchedPath>) -> &'static str {
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let method = match *method {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        _ => "OTHER",
    };
    let Some(route) = route else {
        return "http-unmatched";
    };
    let name = format!("{method} {}", route.as_str());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let names = names.get_or_insert_default();
    if let Some(n) = names.get(name.as_str()) {
        return n;
    }
    let n: &'static str = name.leak();
    names.insert(n);
    n
}

/// Route middleware: label a handler by its route pattern. For `route_layer`.
pub(crate) async fn label_route(
    State(d): State<Arc<Daemon>>,
    req: Request,
    next: Next,
) -> Response {
    let label = route_label(req.method(), req.extensions().get::<MatchedPath>());
    labelled(d, label, next.run(req)).await
}

/// Outermost middleware of a listener: names a stall in its guards and other layers. A slow
/// handler is named by its route instead.
pub(crate) async fn label_request(
    State(d): State<Arc<Daemon>>,
    req: Request,
    next: Next,
) -> Response {
    labelled(d, "http-layers", next.run(req)).await
}
