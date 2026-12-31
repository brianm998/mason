// SPDX-License-Identifier: GPL-3.0-or-later

//! One answer per account: can it take a session now, and if not why and until
//! when; and is it costing extra right now (task 1643). The Providers screen
//! and the provider proxy both call [`availability`]; the facts it reads (hold,
//! slots, the provider's last snapshot, a local server probe) are plain inputs,
//! so the rules are testable without a daemon.

use crate::providers::{Billing, Overage as OveragePolicy};
use mason_adapter_api::usage::{OverageState, UsageSnapshot, WindowState};
use mason_store::AccountHold;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Accepting,
    /// Every slot is in use; a slot freeing is the only wait.
    Full,
    /// A limit (or the provider's refusal) holds it, usually until a reset.
    Waiting,
    /// The owner or a budget paused it; only the owner lifts it.
    Paused,
    NotLoggedIn,
    /// A provider outage, or a local model server that does not answer.
    Down,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Accepting => "accepting",
            State::Full => "full",
            State::Waiting => "waiting",
            State::Paused => "paused",
            State::NotLoggedIn => "not_logged_in",
            State::Down => "down",
        }
    }
}

/// What a probe of a local account's model server found. Other accounts: `Unknown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Unknown,
    Up,
    Down(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    pub state: State,
    /// Epoch milliseconds the wait ends, when known.
    pub until_ms: Option<u64>,
    pub reason: String,
    pub costs_extra_now: bool,
    pub sessions_used: u32,
    pub sessions_limit: u32,
}

pub struct Facts<'a> {
    pub billing: Billing,
    pub overage: OveragePolicy,
    pub hold: Option<&'a AccountHold>,
    pub snapshot: Option<&'a UsageSnapshot>,
    pub server: Server,
    pub sessions_used: u32,
    /// 0: no limit set.
    pub sessions_limit: u32,
    /// The hold's check is due and no session runs it yet: the next one will try the account.
    pub check_due: bool,
    pub now_ms: u64,
}

/// Said of a held account whose check is due (task 4594).
pub const NEXT_SESSION_TRIES: &str = "the next session will try it";

/// What a card says of pacing: whether new work is held back, and the sentence. `words` is what
/// pacing says of the account ([`Daemon::pacing_words`](crate::daemon::Daemon::pacing_words));
/// `lifted`: it is used all the same. Only an account that would take work is paced: a hold,
/// a full account or an outage says its own.
pub fn pacing(state: State, words: Option<&str>, lifted: bool) -> (bool, String) {
    match words {
        Some(w) if state == State::Accepting => {
            if lifted {
                (false, w.to_string())
            } else {
                let why = w.strip_prefix("Held: ").unwrap_or(w);
                (true, format!("Pacing: {why}"))
            }
        }
        _ => (false, String::new()),
    }
}

/// The one place the state is computed.
pub fn availability(f: &Facts) -> Availability {
    let now_s = f.now_ms / 1000;
    let snap = f.snapshot;
    // A window the provider says is blocked and whose reset has not passed.
    let window_blocked = snap.is_some_and(|s| {
        s.windows
            .iter()
            .any(|w| w.state == WindowState::Blocked && w.resets_at.is_none_or(|r| r > now_s))
    });
    let overage_in_use = snap.is_some_and(|s| s.overage.state == OverageState::InUse);
    let allow = f.overage == OveragePolicy::Allow;
    let costs_extra_now = match f.billing {
        Billing::Api => true,
        Billing::Subscription => allow && (overage_in_use || window_blocked),
        Billing::Credits | Billing::Free => false,
    };
    let hold = f.hold.filter(|h| h.until_ms.is_none_or(|u| u > f.now_ms));
    let (state, until_ms, reason) = if let Some(h) = hold {
        let state = match h.kind.as_str() {
            "outage" => State::Down,
            "credentials" => State::NotLoggedIn,
            "manual" | "budget" | "stopped" => State::Paused,
            _ => State::Waiting,
        };
        let reason = if h.why.is_empty() {
            // `describe` says itself when the check is due.
            crate::holds::describe(h, f.now_ms)
        } else if f.check_due {
            format!("{}; {NEXT_SESSION_TRIES}", h.why)
        } else {
            h.why.clone()
        };
        (state, h.until_ms, reason)
    } else if let Server::Down(why) = &f.server {
        (
            State::Down,
            None,
            format!("model server not answering: {why}"),
        )
    } else if let Some(b) = snap
        .and_then(|s| s.blocked.as_ref())
        .filter(|b| b.until.is_none_or(|u| u > now_s))
        .filter(|_| !(allow && f.billing == Billing::Subscription))
    {
        (
            State::Waiting,
            b.until.map(|u| u * 1000),
            format!("the provider refuses new work: {:?}", b.why),
        )
    } else if f.sessions_limit > 0 && f.sessions_used >= f.sessions_limit {
        (
            State::Full,
            None,
            format!("all {} sessions in use", f.sessions_limit),
        )
    } else {
        (State::Accepting, None, String::new())
    };
    Availability {
        state,
        until_ms,
        reason,
        costs_extra_now,
        sessions_used: f.sessions_used,
        sessions_limit: f.sessions_limit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_adapter_api::usage::{Blocked, BlockedWhy, Overage, Window};

    const NOW: u64 = 1_000_000_000;

    fn facts<'a>() -> Facts<'a> {
        Facts {
            billing: Billing::Subscription,
            overage: OveragePolicy::Hold,
            hold: None,
            snapshot: None,
            server: Server::Unknown,
            sessions_used: 0,
            sessions_limit: 2,
            check_due: false,
            now_ms: NOW,
        }
    }

    fn hold(kind: &str, until: Option<u64>) -> AccountHold {
        AccountHold {
            account: "a".into(),
            kind: kind.into(),
            why: String::new(),
            since_ms: 0,
            until_ms: until,
            backoff_ms: 0,
            probe_ms: NOW + 60_000,
            by: String::new(),
        }
    }

    fn blocked_window(resets: u64) -> UsageSnapshot {
        UsageSnapshot {
            windows: vec![Window {
                id: "five_hour".into(),
                state: WindowState::Blocked,
                resets_at: Some(resets),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn accepting_and_full() {
        let a = availability(&facts());
        assert_eq!(a.state, State::Accepting);
        assert!(!a.costs_extra_now);
        let a = availability(&Facts {
            sessions_used: 2,
            ..facts()
        });
        assert_eq!(a.state, State::Full);
        // No limit set: never full.
        let a = availability(&Facts {
            sessions_used: 9,
            sessions_limit: 0,
            ..facts()
        });
        assert_eq!(a.state, State::Accepting);
    }

    #[test]
    fn holds_map_to_states_with_until() {
        for (kind, st) in [
            ("limit", State::Waiting),
            ("overage", State::Waiting),
            ("outage", State::Down),
            ("credentials", State::NotLoggedIn),
            ("manual", State::Paused),
            ("stopped", State::Paused),
            ("budget", State::Paused),
        ] {
            let h = hold(kind, Some(NOW + 5000));
            let a = availability(&Facts {
                hold: Some(&h),
                ..facts()
            });
            assert_eq!(a.state, st, "{kind}");
            assert_eq!(a.until_ms, Some(NOW + 5000));
            assert!(!a.reason.is_empty());
        }
        // A hold whose reset passed is over.
        let h = hold("limit", Some(NOW - 1));
        let a = availability(&Facts {
            hold: Some(&h),
            ..facts()
        });
        assert_eq!(a.state, State::Accepting);
    }

    #[test]
    fn hold_outranks_full() {
        let h = hold("manual", None);
        let a = availability(&Facts {
            hold: Some(&h),
            sessions_used: 2,
            ..facts()
        });
        assert_eq!(a.state, State::Paused);
        assert_eq!(a.until_ms, None);
    }

    #[test]
    fn local_server_down() {
        let a = availability(&Facts {
            billing: Billing::Free,
            server: Server::Down("connection refused".into()),
            ..facts()
        });
        assert_eq!(a.state, State::Down);
        assert!(a.reason.contains("connection refused"));
        let a = availability(&Facts {
            billing: Billing::Free,
            server: Server::Up,
            ..facts()
        });
        assert_eq!(a.state, State::Accepting);
    }

    #[test]
    fn snapshot_block_waits_until_reset() {
        let mut s = blocked_window(NOW / 1000 + 100);
        s.blocked = Some(Blocked {
            why: BlockedWhy::Window("five_hour".into()),
            until: Some(NOW / 1000 + 100),
        });
        let a = availability(&Facts {
            snapshot: Some(&s),
            ..facts()
        });
        assert_eq!(a.state, State::Waiting);
        assert_eq!(a.until_ms, Some(NOW + 100_000));
        assert!(!a.costs_extra_now);
    }

    #[test]
    fn costs_extra_for_overage_allowed_past_window() {
        let mut s = blocked_window(NOW / 1000 + 100);
        s.blocked = Some(Blocked {
            why: BlockedWhy::Window("five_hour".into()),
            until: Some(NOW / 1000 + 100),
        });
        let a = availability(&Facts {
            overage: OveragePolicy::Allow,
            snapshot: Some(&s),
            ..facts()
        });
        assert_eq!(a.state, State::Accepting);
        assert!(a.costs_extra_now);
        // Overage in use says the same.
        let s = UsageSnapshot {
            overage: Overage {
                state: OverageState::InUse,
                resets_at: None,
            },
            ..Default::default()
        };
        let a = availability(&Facts {
            overage: OveragePolicy::Allow,
            snapshot: Some(&s),
            ..facts()
        });
        assert!(a.costs_extra_now);
        // Allowed but inside the window: not costing extra.
        let a = availability(&Facts {
            overage: OveragePolicy::Allow,
            ..facts()
        });
        assert!(!a.costs_extra_now);
    }

    #[test]
    fn costs_extra_for_api_only_among_the_rest() {
        let cost = |billing| availability(&Facts { billing, ..facts() }).costs_extra_now;
        assert!(cost(Billing::Api));
        assert!(!cost(Billing::Free));
        assert!(!cost(Billing::Credits));
        assert!(!cost(Billing::Subscription));
    }

    #[test]
    fn a_paced_account_is_reported_as_pacing_with_its_reason() {
        let held = "Held: usage window will not last (47%); new tasks start when the pace allows";
        assert_eq!(
            pacing(State::Accepting, Some(held), false),
            (
                true,
                "Pacing: usage window will not last (47%); new tasks start when the pace allows"
                    .into()
            )
        );
        // Set aside because the others are out: said, but not held back.
        let lifted = "Climbing fast (47%); used because the other accounts are out";
        assert_eq!(
            pacing(State::Accepting, Some(lifted), true),
            (false, lifted.into())
        );
        assert_eq!(
            pacing(State::Accepting, None, false),
            (false, String::new())
        );
    }

    #[test]
    fn a_held_account_stays_held_and_says_when_it_is_tried() {
        for state in [State::Waiting, State::Paused, State::Down, State::Full] {
            let got = pacing(state, Some("Held: pace"), false);
            assert_eq!(got, (false, String::new()), "{state:?}");
        }
        let mut h = hold("limit", None);
        h.why = "usage limit".into();
        let said = |check_due| {
            availability(&Facts {
                hold: Some(&h),
                check_due,
                ..facts()
            })
        };
        assert_eq!(said(false).reason, "usage limit");
        assert_eq!(said(true).state, State::Waiting);
        assert_eq!(
            said(true).reason,
            "usage limit; the next session will try it"
        );
    }
}
