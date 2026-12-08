// SPDX-License-Identifier: GPL-3.0-or-later

//! Background loops that survive a panic. A panic on a thread nobody joins ends that
//! thread silently, and with it the sweep, the alerts or the tracker polls; the daemon
//! goes on answering and looks healthy. Every long-lived loop is started here: each pass
//! runs under `catch_unwind`, a panic is filed as a `thread_panic` bug and logged, and
//! the loop goes on after a short pause.

use crate::daemon::Daemon;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Weak};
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

thread_local! {
    /// The daemon the loop on this thread belongs to (see [`sleep`]).
    static OWNER: std::cell::RefCell<Option<Weak<Daemon>>> = const { std::cell::RefCell::new(None) };
}

/// How often a sleeping loop looks whether its daemon is gone.
const SLICE: Duration = Duration::from_millis(250);

/// Sleep `dur` on a loop thread started by [`spawn_loop`], but wake early once its daemon is
/// gone. A loop that slept its whole interval before looking (update-check, covmap, debts and
/// the usage probe wait minutes to hours) kept its thread long after the daemon was dropped.
/// In the test binaries, which start a daemon per test inside one process, those threads piled
/// up to the per-process limit and `thread::spawn` failed with EAGAIN on macOS. On a thread
/// that is not a loop this is a plain sleep.
pub fn sleep(dur: Duration) {
    let end = std::time::Instant::now() + dur;
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return;
        }
        let gone = OWNER.with(|o| o.borrow().as_ref().is_some_and(|w| w.strong_count() == 0));
        if gone {
            return;
        }
        std::thread::sleep(left.min(SLICE));
    }
}

pub fn spawn_loop<F>(d: &Arc<Daemon>, name: impl Into<String>, mut pass: F)
where
    F: FnMut(&Weak<Daemon>) -> bool + Send + 'static,
{
    let name: String = name.into();
    let weak = Arc::downgrade(d);
    let n = name.clone();
    let caller = github_caller(&n);
    let _ = std::thread::Builder::new().name(name).spawn(move || loop {
        OWNER.with(|o| *o.borrow_mut() = Some(weak.clone()));
        // What the GitHub requests of this thread are counted under.
        let _caller = mason_adapter_api::github_budget::as_caller(caller);
        let r = catch_unwind(AssertUnwindSafe(|| {
            if let Some(d) = weak.upgrade() {
                d.crash.panic_point(&format!("loop:{n}"));
            }
            pass(&weak)
        }));
        match r {
            // A loop whose daemon is gone ends now, not after its next pass.
            Ok(true) if weak.strong_count() == 0 => break,
            Ok(true) => {}
            Ok(false) => break,
            Err(p) => {
                let Some(d) = weak.upgrade() else { break };
                report(&d, &format!("thread {n}"), p.as_ref());
                drop(d);
                std::thread::sleep(PAUSE);
            }
        }
    });
}
