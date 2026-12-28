// SPDX-License-Identifier: GPL-3.0-or-later

//! #2095: a failure carries a typed cause set where it was raised, and its class comes from the
//! cause, not from the wording of the reason. Every outside cause is retried by the daemon with no
//! owner action; an event logged with no cause is still classified from its text. The delays are
//! zero and the tests call one retry pass themselves, so nothing waits on a clock.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| {
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn failed(d: &Arc<Daemon>, reason: &str, cause: Option<FailCause>, old_class: bool) -> TaskId {
    let t = file_task(d, "x");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: reason.into(),
        // An event from before causes carried no class either, or one from the text.
        class: cause.map(|c| c.class()).filter(|_| !old_class),
        cause,
    })
    .unwrap();
    t
}

fn auto_retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::Retried { task, auto: true, .. } if *task == t),
        )
        .count()
}

fn pass_retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    mason_daemon::autoretry::pass(d);
    auto_retries(d, t)
}

#[test]
fn each_outside_cause_is_retried_with_no_owner_action() {
    for cause in [
        FailCause::HostLost,
        FailCause::HostStart,
        FailCause::ApiUnreachable,
        FailCause::GitRemote,
        FailCause::NoResult,
        FailCause::Network,
        FailCause::CheckNoResult,
        FailCause::LandingService,
        FailCause::Timeout { queue_pct: 80 },
    ] {
        let (_s, d) = world();
        // Wording that no text rule matches: only the cause says it is outside.
        let t = failed(&d, "something went sideways", Some(cause), false);
        assert_eq!(task_of(&d, t).failure_cause, Some(cause));
        assert_eq!(task_of(&d, t).failure_class, Some(FailClass::Outside));
        assert_eq!(pass_retries(&d, t), 1, "{cause:?}");
    }
}

#[test]
fn a_cause_about_the_code_is_not_retried() {
    for cause in [
        FailCause::RedRounds,
        FailCause::Review,
        FailCause::Weakening,
        FailCause::AgentError,
        FailCause::CodeOther,
        FailCause::Tampered,
        FailCause::MemoryLimit,
        FailCause::Timeout { queue_pct: 20 },
    ] {
        let (_s, d) = world();
        // The text says lost host, the cause says code: the cause wins.
        let t = failed(&d, "the step host was lost 3 times", Some(cause), false);
        assert_eq!(pass_retries(&d, t), 0, "{cause:?}");
    }
}

/// A base-red failure is the one cause about the code that is retried (#2921): it is looked at
/// again once the freeze on its project has lifted. This project is not frozen.
#[test]
fn a_base_red_failure_is_retried_when_its_project_is_not_frozen() {
    let (_s, d) = world();
    let t = failed(
        &d,
        "the step host was lost 3 times",
        Some(FailCause::BaseRed),
        false,
    );
    assert_eq!(pass_retries(&d, t), 1);
}

#[test]
fn a_reworded_message_keeps_its_class_because_the_class_comes_from_the_cause() {
    let (_s, d) = world();
    // The class was not logged, only the cause: the cause still decides.
    let t = failed(
        &d,
        "host gone, text reworded",
        Some(FailCause::HostLost),
        true,
    );
    assert_eq!(task_of(&d, t).failure_class, None);
    assert_eq!(pass_retries(&d, t), 1);
}

#[test]
fn an_event_with_no_cause_is_classified_from_its_text_as_before() {
    let (_s, d) = world();
    let lost = failed(&d, "the step host was lost 3 times", None, false);
    assert_eq!(task_of(&d, lost).failure_cause, None);
    assert_eq!(pass_retries(&d, lost), 1);
    let red = failed(&d, "still red after 3 rounds", None, false);
    assert_eq!(pass_retries(&d, red), 0);
    assert_eq!(
        FailClass::classify(State::Testing, "the step host was lost 3 times"),
        FailClass::Outside
    );
}

#[test]
fn the_default_backoff_is_two_ten_and_sixty_minutes_then_the_task_stays_failed() {
    use mason_daemon::autoretry::{due, Due};
    let delays = mason_daemon::config::DaemonConfig::new("/x", "/y", "/h".into(), "/m".into())
        .auto_retry_delays;
    let mins: Vec<u64> = delays.iter().map(|d| d.as_secs() / 60).collect();
    assert_eq!(mins, vec![2, 10, 60]);
    // The clock is a parameter: no waiting.
    let t0 = 1_000_000;
    assert_eq!(due(&delays, 0, t0, t0 + 119_000), Due::At(t0 + 120_000));
    assert_eq!(due(&delays, 2, t0, t0 + 3_600_000), Due::Now);
    assert_eq!(due(&delays, 3, t0, u64::MAX / 2), Due::GiveUp);
}

#[test]
fn a_timeout_that_mostly_waited_is_outside_and_one_that_worked_is_code() {
    assert_eq!(
        FailCause::Timeout { queue_pct: 51 }.class(),
        FailClass::Outside
    );
    assert_eq!(
        FailCause::Timeout { queue_pct: 50 }.class(),
        FailClass::Code
    );
    for c in [
        FailCause::Timeout { queue_pct: 73 },
        FailCause::HostLost,
        FailCause::MemoryLimit,
        FailCause::CodeOther,
    ] {
        assert_eq!(FailCause::parse(&c.name()), Some(c));
    }
}
