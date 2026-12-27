// SPDX-License-Identifier: GPL-3.0-or-later

//! Background loops that survive a panic. A panic on a thread nobody joins ends that
//! thread silently, and with it the sweep, the alerts or the tracker polls; the daemon
//! goes on answering and looks healthy. Every long-lived loop is started here: each pass
//! runs under `catch_unwind`, a panic is filed as a `thread_panic` bug and logged, and
//! the loop goes on after a short pause.

use crate::daemon::Daemon;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

/// The pause after a panic, so a pass that always panics does not spin.
pub const PAUSE: Duration = Duration::from_millis(500);

/// What a panic said, as text.
pub fn message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".into())
}

/// File and log a panic that was caught on `what`.
pub fn report(d: &Daemon, what: &str, p: &(dyn std::any::Any + Send)) {
    let msg = message(p);
    tracing::error!(thread = what, panic = %msg, "a thread panicked; it goes on");
    d.record_bug("thread_panic", &format!("{what} panicked: {msg}"));
}

/// Run `body`, the work of a thread nobody joins. A panic in it is reported, and `after_panic`
/// then clears what the body would have cleared had it ended.
pub fn guarded(d: &Daemon, what: &str, after_panic: impl FnOnce(), body: impl FnOnce()) {
    if let Err(p) = catch_unwind(AssertUnwindSafe(body)) {
        report(d, what, p.as_ref());
        after_panic();
    }
}

/// Start the loop `name`. `pass` is called again and again with a handle on the daemon
/// (it sleeps itself, so a pass never keeps the daemon alive while it waits) and returns
/// `false` when the loop should end (the daemon is gone). Injected panic point:
/// `loop:<name>`.
/// What is said, once, when GitHub's quota is used up: polling is paused until `reset_s` (epoch
/// seconds).
pub fn quota_text(reset_s: u64) -> String {
    format!(
        "GitHub API quota used up until {}; polling paused",
        crate::update::clock_at(reset_s * 1000)
    )
}

/// The name a loop's GitHub requests are counted under (`mason resources`).
pub(crate) fn github_caller(loop_name: &str) -> &'static str {
    match loop_name {
        "tracker" => "tracker",
        "ci-watch" => "ci-watch",
        "other-workflows" => "other-workflows",
        "release-downloads" => "release-downloads",
        "release-visibility" => "release-visibility",
        n if n.starts_with("landing-") => "landing",
        // Pays CI debts (`suites::pay_ci`).
        "debts" => "debt",
        // Follows the dispatched run of a full-test schedule (`ci_schedule::follow`).
        "introspect" => "schedule",
        // Cancels runs nobody collects (`hostedcheck::stop_unwanted`).
        "compile-watch" => "remote-hold",
        // Lists secret names for owner-action tasks (`owneraction::spawn`).
        "owner-actions" => "owner-actions",
        _ => "other",
    }
}

/// Shared with sleeping threads so they can wait without keeping the daemon alive.
#[derive(Default)]
pub(crate) struct Shutdown {
    stopped: Mutex<bool>,
    wake: Condvar,
    async_wake: tokio::sync::Notify,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Shutdown {
    pub(crate) fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
        self.async_wake.notify_waiters();
    }

    pub(crate) async fn notified(&self) {
        let notified = self.async_wake.notified();
        if !self.stopped() {
            notified.await;
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn wait(&self, dur: Duration) -> bool {
        let stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        let (stopped, _) = self
            .wake
            .wait_timeout_while(stopped, dur, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        *stopped
    }

    pub(crate) fn track(&self, thread: JoinHandle<()>) {
        let mut threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
        threads.retain(|t| !t.is_finished());
        threads.push(thread);
    }

    pub(crate) fn thread_names(&self) -> Vec<String> {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|t| !t.is_finished())
            .filter_map(|t| t.thread().name().map(str::to_owned))
            .collect()
    }
}

thread_local! {
    static OWNER: std::cell::RefCell<Option<Arc<Shutdown>>> = const { std::cell::RefCell::new(None) };
}

/// Wait for the next pass, waking on daemon shutdown or drop. A caller outside a
/// background loop sleeps normally.
pub fn sleep(dur: Duration) {
    let owner = OWNER.with(|o| o.borrow().clone());
    if let Some(owner) = owner {
        owner.wait(dur);
    } else {
        std::thread::sleep(dur);
    }
}

/// A pass can only acquire its daemon while it is still running.
pub(crate) struct LoopOwner(Weak<Daemon>);

impl LoopOwner {
    pub(crate) fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.0.upgrade().filter(|d| !d.is_shutting_down())
    }
}

pub(crate) fn spawn_loop<F>(d: &Arc<Daemon>, name: impl Into<String>, mut pass: F)
where
    F: FnMut(&LoopOwner) -> bool + Send + 'static,
{
    let name: String = name.into();
    let weak = LoopOwner(Arc::downgrade(d));
    let shutdown = d.shutdown.clone();
    let n = name.clone();
    let caller = github_caller(&n);
    let thread = std::thread::Builder::new().name(name).spawn(move || {
        OWNER.with(|o| *o.borrow_mut() = Some(shutdown.clone()));
        // What the GitHub requests of this thread are counted under.
        let _caller = mason_adapter_api::github_budget::as_caller(caller);
        while !shutdown.stopped() {
            let r = catch_unwind(AssertUnwindSafe(|| {
                if let Some(d) = weak.upgrade() {
                    d.crash.panic_point(&format!("loop:{n}"));
                }
                pass(&weak)
            }));
            match r {
                Ok(true) => {}
                Ok(false) => break,
                Err(p) => {
                    let Some(d) = weak.upgrade() else { break };
                    report(&d, &format!("thread {n}"), p.as_ref());
                    drop(d);
                    sleep(PAUSE);
                }
            }
        }
    });
    if let Ok(thread) = thread {
        d.shutdown.track(thread);
    }
}
