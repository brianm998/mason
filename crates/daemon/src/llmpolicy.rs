// SPDX-License-Identifier: GPL-3.0-or-later

//! The provider proxy's spend policy (task 1642): fiscal restraint (`fiscal-restraint`, called
//! `spending` before task 2187) never starts a session that costs extra money, `speed` uses
//! every account when work is waiting. `daemon.toml` `[llm] policy`
//! sets it at start, a project's `llm_policy` overrides it for that project, and
//! `mason llm policy speed|fiscal-restraint` changes the daemon's at run time: the choice is recorded as
//! an owner intervention and kept in `<data dir>/llm-policy` so a restart keeps it.

use crate::config::DaemonConfig;
use crate::daemon::Daemon;
use crate::proxy::{Policy, Routing};
use mason_adapter_api::{OverageState, UsageSnapshot, WindowState};

fn file(cfg: &DaemonConfig) -> std::path::PathBuf {
    cfg.data_dir.join("llm-policy")
}

fn routing_file(cfg: &DaemonConfig) -> std::path::PathBuf {
    cfg.data_dir.join("llm-routing")
}

/// The routing mode at start (task 2192): the one the owner last set at run time, else
/// `daemon.toml`'s.
pub fn initial_routing(cfg: &DaemonConfig) -> Routing {
    std::fs::read_to_string(routing_file(cfg))
        .ok()
        .and_then(|t| Routing::parse(t.trim()))
        .unwrap_or(cfg.llm_routing)
}

/// The policy at start: the one the owner last set at run time, else `daemon.toml`'s.
pub fn initial(cfg: &DaemonConfig) -> Policy {
    std::fs::read_to_string(file(cfg))
        .ok()
        .and_then(|t| Policy::parse(t.trim()))
        .unwrap_or(cfg.llm_policy)
}

impl Daemon {
    /// The daemon-wide routing mode now.
    pub fn llm_routing(&self) -> Routing {
        *self.llm_routing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The routing mode a project's tasks follow: its own override, else the daemon's.
    pub fn llm_routing_for(&self, project: mason_core::ProjectId) -> Routing {
        self.project(project)
            .and_then(|p| p.agent().llm_routing)
            .unwrap_or_else(|| self.llm_routing())
    }

    /// The daemon-wide policy now.
    pub fn llm_policy(&self) -> Policy {
        *self.llm_policy.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The policy a project's sessions follow: its own override, else the daemon's.
    pub fn llm_policy_for(&self, project: mason_core::ProjectId) -> Policy {
        self.project(project)
            .and_then(|p| p.agent().llm_policy)
            .unwrap_or_else(|| self.llm_policy())
    }

    /// Whether the account's plan limit (or prepaid amount) is already reached, so the next
    /// session would be billed extra. Only read for the account kinds where it matters.
    pub(crate) fn account_past_limit(&self, a: &crate::providers::Account) -> bool {
        use crate::providers::Billing;
        match a.billing {
            Billing::Credits => a
                .monthly_credit_usd
                .is_some_and(|amount| crate::holds::spent_this_cycle(self, a) >= amount),
            Billing::Subscription => self
                .store
                .usage_latest()
                .unwrap_or_default()
                .into_iter()
                .filter(|(acct, _, _)| acct == &a.name)
                .filter_map(|(_, _, j)| {
                    let v = serde_json::from_str(&j).ok()?;
                    crate::usage::snapshot_from_json(&v)
                })
                .any(|s| past_plan(&s)),
            _ => false,
        }
    }
}

/// A snapshot that says the plan's own limit is reached: extra billing in use, or a window full.
pub fn past_plan(s: &UsageSnapshot) -> bool {
    s.overage.state == OverageState::InUse
        || s.windows
            .iter()
            .any(|w| w.state == WindowState::Blocked || w.utilization.is_some_and(|u| u >= 1.0))
}

/// Change the daemon-wide policy (`POST /llm/policy`): recorded, kept across restarts, and
/// applied to the next admission.
pub fn set(d: &Daemon, who: &str, policy: Policy) -> Result<(), String> {
    let before = d.llm_policy();
    std::fs::write(file(&d.cfg), format!("{}\n", policy.name()))
        .map_err(|e| format!("could not keep the policy: {e}"))?;
    *d.llm_policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    crate::attention::intervene(
        d,
        "llm_policy",
        None,
        who,
        policy.name(),
        &format!("from {}", before.name()),
    );
    d.poke();
    Ok(())
}

/// Change the daemon-wide routing mode (`POST /llm/routing`): recorded, kept across restarts,
/// and applied to the next admission (task 2192).
pub fn set_routing(d: &Daemon, who: &str, mode: Routing) -> Result<(), String> {
    let before = d.llm_routing();
    std::fs::write(routing_file(&d.cfg), format!("{}\n", mode.name()))
        .map_err(|e| format!("could not keep the routing mode: {e}"))?;
    *d.llm_routing.lock().unwrap_or_else(|e| e.into_inner()) = mode;
    crate::attention::intervene(
        d,
        "llm_routing",
        None,
        who,
        mode.name(),
        &format!("from {}", before.name()),
    );
    d.poke();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_adapter_api::{Overage, Window};

    #[test]
    fn a_full_window_or_extra_billing_in_use_is_past_the_plan() {
        let mut s = UsageSnapshot::default();
        assert!(!past_plan(&s));
        s.windows.push(Window {
            utilization: Some(0.4),
            ..Default::default()
        });
        assert!(!past_plan(&s));
        s.windows[0].utilization = Some(1.0);
        assert!(past_plan(&s));
        let t = UsageSnapshot {
            overage: Overage {
                state: OverageState::InUse,
                resets_at: None,
            },
            ..Default::default()
        };
        assert!(past_plan(&t));
    }
}
