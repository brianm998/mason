// SPDX-License-Identifier: GPL-3.0-or-later

//! The provider proxy's choice (task 1641, decision 1625): which account a step that needs an
//! LLM session uses. Pure: the caller gathers each account's state and passes it in, so the
//! rules are tested without a daemon.
//!
//! Accounts are walked by `priority` (lower first, accounts without one last, ties in file
//! order). When the project states a preferred provider, that adapter's accounts are walked
//! first, then the other allowed ones, each group in that same order (decision 3639):
//! "preferred" means tried first, not "only". An account is skipped, with a reason, when it is not in the project's allow list,
//! has a different adapter than the project's agent, is below the step's tier floor, lacks a
//! capability the request needs, holds the session of a resumed step elsewhere, is held, is
//! paused, or has no free session. The first account left is the answer; if none is, the
//! answer is to wait, with every reason.
//!
//! Pacing (a usage window climbing fast, context parked on checks) never blocks the only
//! provider left (task 4589): see [`pacing_lifted`].

use crate::config::Provider;
use crate::providers::{Account, Billing, Overage, Tier};
use std::collections::BTreeMap;

/// What the owner values (task 1642): fiscal restraint (`fiscal-restraint`) never starts a
/// session that costs extra money and waits for a free account instead; `speed` uses every
/// account when work is waiting, including ones that bill extra. Called `spending` before task
/// 2187; [`Policy::parse`] still reads that name and `fiscal_restraint`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    FiscalRestraint,
    Speed,
}

impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Policy::FiscalRestraint => "fiscal-restraint",
            Policy::Speed => "speed",
        }
    }
    /// The policy a name means. Besides [`Policy::name`], `spending` (the name before task
    /// 2187, still in older daemon.toml, project files, recorded interventions and clients) and
    /// `fiscal_restraint` read as fiscal restraint.
    pub fn parse(s: &str) -> Option<Policy> {
        match s {
            "spending" | "fiscal_restraint" => Some(Policy::FiscalRestraint),
            _ => [Policy::FiscalRestraint, Policy::Speed]
                .into_iter()
                .find(|p| p.name() == s),
        }
    }
}

/// How new tasks are spread over accounts (task 2192), chosen alongside the [`Policy`].
/// `preferred-always` (default) is the strict priority walk; `preferred-normally` starts to
/// move a rising share of new tasks to the next accounts once the preferred account's worst
/// window passes its `critical_at`; `preferred` does the same from `warn_at`; `balanced` always
/// takes the account under the least pressure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Routing {
    #[default]
    PreferredAlways,
    PreferredNormally,
    Preferred,
    Balanced,
}

impl Routing {
    pub const ALL: [Routing; 4] = [
        Routing::PreferredAlways,
        Routing::PreferredNormally,
        Routing::Preferred,
        Routing::Balanced,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Routing::PreferredAlways => "preferred-always",
            Routing::PreferredNormally => "preferred-normally",
            Routing::Preferred => "preferred",
            Routing::Balanced => "balanced",
        }
    }

    pub fn parse(s: &str) -> Option<Routing> {
        Routing::ALL.into_iter().find(|r| r.name() == s)
    }
}

/// Does the account's next session cost extra money? An `api` account always does; a
/// subscription past its plan limit does when `overage = "allow"`; a credits account past its
/// amount does when the owner declared `purchased = true`. `past_limit` is whether the plan
/// limit (or the prepaid amount) is already reached.
pub fn costs_extra(a: &Account, past_limit: bool) -> bool {
    match a.billing {
        Billing::Api => true,
        Billing::Subscription => past_limit && a.overage == Overage::Allow,
        Billing::Credits => past_limit && a.purchased,
        Billing::Free => false,
    }
}

const RESTRAINT_SKIP: &str = "fiscal restraint: the next session costs extra";
const FREE_AT: &str = " | free at ";
/// What is said of a paced account that is used all the same ([`pacing_lifted`]).
pub const LIFTED_NOTE: &str = "used because the other accounts are out";

/// What the daemon knows of one account right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountState {
    /// Why the account is held (any hold kind), if it is.
    pub held: Option<String>,
    /// The hold is a spent amount (`credits` or `budget`). It can last weeks, so it does not
    /// count as an account being out when pacing is decided ([`pacing_lifted`]).
    pub held_spent: bool,
    /// Why the account is paused, if it is.
    pub paused: Option<String>,
    /// Why the usage pace or the parked context holds new work off the account. Unlike the
    /// other reasons it gives way when no other account is left ([`pacing_lifted`]).
    pub paced: Option<String>,
    /// Sessions free to promise.
    pub free: u32,
    /// The account's next session costs extra money ([`costs_extra`]).
    pub extra: bool,
    /// When a held or paused account is free again, as text.
    pub free_at: Option<String>,
    /// The account's limit windows with their trend (task 2192); filled only when a routing
    /// mode other than `preferred-always` asks for it.
    pub windows: Vec<WindowLoad>,
    /// The account has neither adapter windows nor a spend window (task 2195), so pressure cannot
    /// tell whether it is full. Under every routing mode but `preferred-always` it takes only
    /// overflow.
    pub no_usage: bool,
}

/// One limit window of an account, as routing sees it (task 2192).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowLoad {
    /// The window's name, such as `5-hour`.
    pub label: String,
    /// Used fraction, possibly above 1 for spend.
    pub used: f64,
    /// Seconds until the window resets, if known.
    pub resets_in: Option<u64>,
    /// Seconds until it reaches its limit at the rate it is filling (task 2186), if rising.
    pub runs_out_in: Option<u64>,
    /// The window's length in seconds, if known (task 2676).
    pub length_secs: Option<u64>,
}

impl WindowLoad {
    /// The fraction of the window that has gone by, 0..=1; `None` unless the reset time and
    /// the length are both known.
    pub fn elapsed(&self) -> Option<f64> {
        let (r, len) = (self.resets_in?, self.length_secs?);
        if len == 0 {
            return None;
        }
        Some((1.0 - r as f64 / len as f64).clamp(0.0, 1.0))
    }

    /// Used minus elapsed: positive is ahead of schedule (at its average rate so far it would
    /// hit the limit before it resets), negative is headroom that would be wasted.
    pub fn pace(&self) -> Option<f64> {
        self.elapsed().map(|e| self.used - e)
    }

    /// Does the window press on the account: at its rate it would reach the limit before it
    /// resets. A window that resets first, or has no rising trend, does not.
    pub fn pressures(&self) -> bool {
        match (self.runs_out_in, self.resets_in) {
            (Some(_), None) => true,
            (Some(out), Some(reset)) => out < reset,
            _ => false,
        }
    }
}

impl AccountState {
    /// The window that presses hardest: the highest used fraction among pressuring windows.
    pub fn worst_pressing(&self) -> Option<&WindowLoad> {
        self.windows
            .iter()
            .filter(|w| w.pressures())
            .max_by(|a, b| a.used.total_cmp(&b.used))
    }

    /// The account's pressure: its worst pressuring window's used fraction, 0 with none.
    pub fn pressure(&self) -> f64 {
        self.worst_pressing().map_or(0.0, |w| w.used)
    }

    /// Seconds to the earliest projected run-out over the pressuring windows; `u64::MAX`
    /// (infinite) with none.
    pub fn time_to_limit(&self) -> u64 {
        self.windows
            .iter()
            .filter(|w| w.pressures())
            .filter_map(|w| w.runs_out_in)
            .min()
            .unwrap_or(u64::MAX)
    }

    /// What `balanced` compares: the worst used fraction over all windows, a window that
    /// resets before it fills counting half.
    pub fn load(&self) -> f64 {
        self.windows
            .iter()
            .map(|w| if w.pressures() { w.used } else { w.used * 0.5 })
            .fold(0.0, f64::max)
    }

    /// What `balanced` compares (task 2676): the highest pace over the windows that have one;
    /// a window without one counts as in `load()`. Any full window makes the account infinite.
    pub fn pace_load(&self) -> f64 {
        if self.windows.iter().any(|w| w.used >= 1.0) {
            return f64::INFINITY;
        }
        self.windows
            .iter()
            .map(|w| {
                w.pace()
                    .unwrap_or(if w.pressures() { w.used } else { w.used * 0.5 })
            })
            .fold(f64::NEG_INFINITY, f64::max)
    }
}

/// What a step asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The step's name, for the tier floor.
    pub step: String,
    pub read_only: bool,
    /// The weakest tier the step may run on; `None`: any.
    pub min_tier: Option<Tier>,
    /// The step resumes a session that lives on this account.
    pub resume_on: Option<String>,
    /// The project's agent adapters (task 2195), preferred first: an account on any of them may
    /// serve the step. Empty reads as the default adapter.
    pub adapters: Vec<Provider>,
    /// The adapter the project itself prefers (`provider`, or the first of an explicit
    /// `agents`): its accounts are tried first. `None`: the owner's order alone. Not read from
    /// `adapters`, whose first entry is another one when the preferred CLI cannot be started.
    pub prefer: Option<Provider>,
    /// The project's `account`: the only one to use.
    pub pin: Option<String>,
    /// The project's `accounts`; empty means every account.
    pub allowed: Vec<String>,
    /// The spend policy that applies to the task's project.
    pub policy: Policy,
    /// The routing mode that applies to the task's project (task 2192).
    pub routing: Routing,
    /// How many of the last task starts each account took, for the deterministic share.
    pub starts: BTreeMap<String, u32>,
}

impl Request {
    /// The adapters the request may run on.
    pub fn adapter_list(&self) -> Vec<Provider> {
        if self.adapters.is_empty() {
            vec![Provider::default()]
        } else {
            self.adapters.clone()
        }
    }

    pub fn allows(&self, p: Provider) -> bool {
        (self.adapters.is_empty() && p == Provider::default()) || self.adapters.contains(&p)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Use this account; the others before it were skipped for the reasons.
    Use {
        account: String,
        skipped: Vec<(String, String)>,
    },
    /// No account will do now.
    Wait { skipped: Vec<(String, String)> },
}

impl Choice {
    pub fn account(&self) -> Option<&str> {
        match self {
            Choice::Use { account, .. } => Some(account),
            Choice::Wait { .. } => None,
        }
    }

    pub fn skipped(&self) -> &[(String, String)] {
        match self {
            Choice::Use { skipped, .. } | Choice::Wait { skipped } => skipped,
        }
    }
}

/// How strong a tier is, 0 the strongest.
fn rank(t: Tier) -> u8 {
    match t {
        Tier::Frontier => 0,
        Tier::Strong => 1,
        Tier::Basic => 2,
        Tier::Local => 3,
    }
}

/// The accounts in the owner's order.
pub fn by_priority(accounts: &[Account]) -> Vec<&Account> {
    let mut v: Vec<&Account> = accounts.iter().collect();
    // A stable sort keeps file order among equals.
    v.sort_by_key(|a| a.priority.unwrap_or(i64::MAX));
    v
}

/// The accounts in the order one request tries them: the preferred adapter's first, then the
/// others, each in [`by_priority`] order.
fn walk_order<'a>(accounts: &'a [Account], req: &Request) -> Vec<&'a Account> {
    let mut v = by_priority(accounts);
    if let Some(p) = req.prefer {
        // Stable, so the owner's order holds within each group.
        v.sort_by_key(|a| a.adapter != p);
    }
    v
}

/// The text of a list of skips: `a: held until 14:00; b: no free session`.
pub fn skipped_text(skipped: &[(String, String)]) -> String {
    skipped
        .iter()
        .map(|(a, why)| format!("{a}: {why}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// What a task that found no account says it waits for. One account that is only paced (a usage
/// window or parked context) reads as that account's own sentence, as before the proxy; else
/// every account is named with its reason.
pub fn wait_sentence(skipped: &[(String, String)]) -> String {
    let relevant: Vec<&(String, String)> = skipped
        .iter()
        .filter(|(_, w)| {
            !w.starts_with("the project is pinned") && !w.starts_with("not in the project")
        })
        .collect();
    if relevant.iter().any(|(_, w)| w.starts_with(RESTRAINT_SKIP)) {
        let next = relevant.iter().find(|(_, w)| {
            ["held:", "paused:", "full:"]
                .iter()
                .any(|p| w.starts_with(p))
        });
        return match next {
            Some((name, w)) => match w.rsplit_once(FREE_AT) {
                Some((_, at)) => {
                    format!("waiting: fiscal restraint, next free account {name} at {at}")
                }
                None => format!("waiting: fiscal restraint, next free account {name}"),
            },
            None => "waiting: fiscal restraint, no free account".into(),
        };
    }
    if let [(_, why)] = relevant.as_slice() {
        if let Some(p) = why.strip_prefix("paused: ") {
            return p.to_string();
        }
    }
    format!(
        "Waiting for an LLM session; no account will do now ({})",
        skipped_text(&relevant.into_iter().cloned().collect::<Vec<_>>())
    )
}

/// Why an account cannot serve the request whatever its state: the project's choice of
/// accounts, the adapter, the resumed session, a capability, the tier floor.
fn structural_skip(a: &Account, req: &Request) -> Option<String> {
    if let Some(p) = &req.pin {
        if &a.name != p {
            return Some(format!("the project is pinned to {p}"));
        }
    } else if !req.allowed.is_empty() && !req.allowed.contains(&a.name) {
        return Some("not in the project's accounts".into());
    }
    if !req.allows(a.adapter) {
        let want: Vec<&str> = req.adapter_list().iter().map(|p| p.name()).collect();
        return Some(if want.len() == 1 {
            format!(
                "its adapter is {}, the project's agent is {}",
                a.adapter.name(),
                want[0]
            )
        } else {
            format!(
                "its adapter is {}, the project's agents are {}",
                a.adapter.name(),
                want.join(", ")
            )
        });
    }
    if let Some(why) = a.uncredited() {
        return Some(why);
    }
    if let Some(on) = &req.resume_on {
        if &a.name != on {
            return Some(format!("the session being resumed lives on {on}"));
        }
    }
    if req.resume_on.is_some() && !crate::adapter_registry::can_resume(a.adapter) {
        return Some("its adapter cannot resume a session".into());
    }
    if req.read_only && !crate::adapter_registry::can_read_only(a.adapter) {
        return Some("its adapter cannot run read-only".into());
    }
    if let Some(floor) = req.min_tier {
        if rank(a.tier) > rank(floor) {
            return Some(format!(
                "tier {} is below the {} floor of {}",
                a.tier.name(),
                floor.name(),
                req.step
            ));
        }
    }
    None
}

/// The account to queue on when every account the request may use is held and one of them has a
/// free session: the task is admitted and waits at the hold's gate with its text, as it did
/// before the proxy. `None` when any usable account is not held (the proxy waits for that one
/// or sends the task elsewhere instead).
pub fn held_fallback(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
) -> Option<String> {
    let usable: Vec<&Account> = walk_order(accounts, req)
        .into_iter()
        .filter(|a| structural_skip(a, req).is_none())
        .collect();
    let st = |a: &Account| states.get(&a.name).cloned().unwrap_or_default();
    if usable.is_empty() || usable.iter().any(|a| st(a).held.is_none()) {
        return None;
    }
    usable
        .into_iter()
        .find(|a| st(a).paused.is_none() && st(a).paced.is_none() && st(a).free > 0)
        .map(|a| a.name.clone())
}

/// Does pacing give way on `a` for this request: is every other account it may structurally
/// use held, and at least one? A spent `credits` or `budget` hold is left out of that count. An
/// account that is only full or only paced is not held. Never for an account that is itself
/// held, or whose next session costs extra. Says nothing of whether `a` is paced or free.
pub fn pacing_lifted(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
    a: &Account,
) -> bool {
    let st = state_of(states, a);
    if st.held.is_some() || st.extra || structural_skip(a, req).is_some() {
        return false;
    }
    let mut others = accounts
        .iter()
        .filter(|o| o.name != a.name && structural_skip(o, req).is_none())
        .map(|o| state_of(states, o))
        .filter(|o| !(o.held.is_some() && o.held_spent))
        .peekable();
    others.peek().is_some() && others.all(|o| o.held.is_some())
}

/// Why `a` cannot take the request now, or `None` when it can.
fn skip_reason(
    a: &Account,
    states: &BTreeMap<String, AccountState>,
    req: &Request,
) -> Option<String> {
    if let Some(why) = structural_skip(a, req) {
        return Some(why);
    }
    state_skip(a, state_of(states, a), req)
}

/// [`skip_reason`] once the account fits the request: what its state says.
fn state_skip(a: &Account, st: &AccountState, req: &Request) -> Option<String> {
    let at = st
        .free_at
        .as_ref()
        .map_or(String::new(), |t| format!("{FREE_AT}{t}"));
    if let Some(h) = &st.held {
        return Some(format!("held: {h}{at}"));
    }
    if let Some(p) = st.paused.as_ref().or(st.paced.as_ref()) {
        return Some(format!("paused: {p}{at}"));
    }
    if st.free == 0 {
        return Some("full: no free session".into());
    }
    // A project pinned to this account is the owner's own choice of it, not the proxy's:
    // the policy only decides among accounts the proxy may pick.
    if st.extra && req.policy == Policy::FiscalRestraint && req.pin.as_deref() != Some(&a.name) {
        return Some(RESTRAINT_SKIP.into());
    }
    None
}

pub fn select(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
) -> Choice {
    let mut skipped: Vec<(String, String)> = vec![];
    // Position in the walk of each skip, so the answer lists only those before the account used.
    let mut at: Vec<usize> = vec![];
    let mut usable: Vec<&Account> = vec![];
    let mut walk: Vec<&str> = vec![];
    for (i, a) in walk_order(accounts, req).into_iter().enumerate() {
        walk.push(&a.name);
        match skip_reason(a, states, req) {
            Some(why) => {
                at.push(i);
                skipped.push((a.name.clone(), why));
            }
            None => usable.push(a),
        }
    }
    // Pacing never blocks the only provider left (task 4589). At most one account can have
    // every other one held.
    if usable.is_empty() {
        let lifted = walk_order(accounts, req).into_iter().find(|a| {
            state_of(states, a).paced.is_some() && pacing_lifted(accounts, states, req, a)
        });
        if let Some(a) = lifted {
            let unpaced = AccountState {
                paced: None,
                ..state_of(states, a).clone()
            };
            if let Some(i) = skipped.iter().position(|(n, _)| n == &a.name) {
                match state_skip(a, &unpaced, req) {
                    Some(why) => skipped[i].1 = format!("{why} (climbing fast; {LIFTED_NOTE})"),
                    None => {
                        skipped.remove(i);
                        at.remove(i);
                        usable.push(a);
                    }
                }
            }
        }
    }
    if usable.is_empty() {
        return Choice::Wait { skipped };
    }
    // An account without usage figures is never chosen by pressure: outside
    // `preferred-always` it takes only overflow, when the accounts that do report are all past
    // their threshold (task 2195).
    if req.routing != Routing::PreferredAlways
        && usable.iter().any(|a| state_of(states, a).no_usage)
    {
        let (blind, seen): (Vec<&Account>, Vec<&Account>) = usable
            .iter()
            .copied()
            .partition(|a| state_of(states, a).no_usage);
        if !seen.is_empty() {
            let overflow = seen.iter().all(|a| past_threshold(a, states, req));
            let (left, kept, why) = if overflow {
                (
                    seen,
                    blind,
                    "past its threshold, so the overflow goes to accounts without usage figures",
                )
            } else {
                (blind, seen, "no usage figures, so it takes only overflow")
            };
            for a in left {
                let pos = walk.iter().position(|n| *n == a.name).unwrap_or(0);
                at.push(pos);
                skipped.push((a.name.clone(), why.to_string()));
            }
            usable = kept;
        }
    }
    let first = usable[0];
    let (chosen, why) = if req.routing == Routing::PreferredAlways || usable.len() == 1 {
        (first, String::new())
    } else {
        route(&usable, states, req)
    };
    let chosen_at = walk.iter().position(|n| *n == chosen.name).unwrap_or(0);
    let mut i = 0;
    skipped.retain(|_| {
        i += 1;
        at[i - 1] < chosen_at
    });
    if chosen.name != first.name {
        let why = if why.is_empty() {
            "the preferred account is under pressure".to_string()
        } else {
            why
        };
        skipped.push((
            first.name.clone(),
            format!(
                "routing {}: {why}, sent to {}",
                req.routing.name(),
                chosen.name
            ),
        ));
    }
    Choice::Use {
        account: chosen.name.clone(),
        skipped,
    }
}

/// Has the account's worst pressing window reached the routing mode's threshold? (`balanced`
/// reads `critical_at`, as does `preferred-normally`; `preferred` reads `warn_at`.)
fn past_threshold(a: &Account, states: &BTreeMap<String, AccountState>, req: &Request) -> bool {
    let st = state_of(states, a);
    let thr = if req.routing == Routing::Preferred {
        a.warn_at
    } else {
        a.critical_at
    };
    st.worst_pressing().is_some() && st.pressure() >= thr
}

/// The account's state; one with nothing known when the map has none.
fn state_of<'s>(states: &'s BTreeMap<String, AccountState>, a: &Account) -> &'s AccountState {
    static NONE: std::sync::OnceLock<AccountState> = std::sync::OnceLock::new();
    states
        .get(&a.name)
        .unwrap_or_else(|| NONE.get_or_init(AccountState::default))
}

/// The used fraction as text: `86%`.
fn pct(u: f64) -> String {
    format!("{}%", (u * 100.0).round() as i64)
}

/// Modes other than `preferred-always`, among two or more usable accounts in walk order.
/// Returns the account and, when it is not the first, why the first was left.
fn route<'a>(
    usable: &[&'a Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
) -> (&'a Account, String) {
    let st = |a: &Account| state_of(states, a);
    // Accounts that cost nothing extra come before ones that do, under both policies.
    let free: Vec<&Account> = usable.iter().copied().filter(|a| !st(a).extra).collect();
    let candidates = if free.is_empty() {
        usable.to_vec()
    } else {
        free
    };
    let first = candidates[0];
    let left_text = |a: &Account| match st(a).worst_pressing() {
        Some(w) => format!("{} at {} of {}", a.name, pct(w.used), w.label),
        None => format!("{} is under pressure", a.name),
    };
    // What the first of the walk would have been, for the text.
    let walk_first = usable[0];
    if req.routing == Routing::Balanced {
        let mut best = candidates[0];
        for a in &candidates[1..] {
            if st(a).pace_load() < st(best).pace_load() {
                best = a;
            }
        }
        let why = if best.name == walk_first.name {
            String::new()
        } else if st(walk_first).extra {
            format!("{} would cost extra", walk_first.name)
        } else {
            // Name the window furthest ahead of its schedule, when one has a pace.
            let paced = st(walk_first)
                .windows
                .iter()
                .filter(|w| w.pace().is_some())
                .max_by(|a, b| a.pace().unwrap_or(0.0).total_cmp(&b.pace().unwrap_or(0.0)));
            match paced {
                Some(w) => format!(
                    "{} {} of {} at {} elapsed",
                    walk_first.name,
                    pct(w.used),
                    w.label,
                    pct(w.elapsed().unwrap_or(0.0))
                ),
                None => left_text(walk_first),
            }
        };
        return (best, why);
    }
    let threshold = |a: &Account| {
        if req.routing == Routing::Preferred {
            a.warn_at
        } else {
            a.critical_at
        }
    };
    let past = |a: &Account| st(a).pressure() >= threshold(a) && st(a).worst_pressing().is_some();
    let why_first = || {
        if st(walk_first).extra {
            format!("{} would cost extra", walk_first.name)
        } else {
            left_text(walk_first)
        }
    };
    let others: Vec<&Account> = candidates[1..]
        .iter()
        .copied()
        .filter(|a| !past(a))
        .collect();
    if candidates.len() == 1 || !past(first) {
        if first.name == walk_first.name {
            return (first, String::new());
        }
        // The walk's first account was set aside only because it would cost extra.
        return (first, why_first());
    }
    if others.is_empty() {
        // Every candidate is past its threshold: equals, the longest time to limit first.
        let mut best = first;
        for a in &candidates[1..] {
            if st(a).time_to_limit() > st(best).time_to_limit() {
                best = a;
            }
        }
        let why = if best.name == walk_first.name {
            String::new()
        } else {
            why_first()
        };
        return (best, why);
    }
    let thr = threshold(first);
    let u = st(first).pressure();
    let share = if thr >= 1.0 {
        1.0
    } else {
        ((u - thr) / (1.0 - thr)).clamp(0.0, 1.0)
    };
    let count = |a: &Account| f64::from(req.starts.get(&a.name).copied().unwrap_or(0));
    let on_first = count(first);
    let on_others: f64 = others.iter().map(|a| count(a)).sum();
    let next = on_first + on_others + 1.0;
    // Whichever side is further below its target share takes the next task.
    let to_others = share * next - on_others > (1.0 - share) * next - on_first;
    if to_others {
        // Within the others, the one that has taken the fewest of the recent starts.
        let mut best = others[0];
        for a in &others[1..] {
            if count(a) < count(best) {
                best = a;
            }
        }
        let why = if best.name == walk_first.name {
            String::new()
        } else {
            why_first()
        };
        (best, why)
    } else if first.name == walk_first.name {
        (first, String::new())
    } else {
        (first, why_first())
    }
}

/// Under `speed` and `preferred-always` the preferred account is used even when it bills
/// extra. When another usable account could take the task at no extra cost, this is the pair
/// `(preferred, other)` the owner is told about (task 2192).
pub fn billing_extra_while_free(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
) -> Option<(String, String)> {
    if req.routing != Routing::PreferredAlways || req.policy != Policy::Speed {
        return None;
    }
    let usable: Vec<&Account> = walk_order(accounts, req)
        .into_iter()
        .filter(|a| skip_reason(a, states, req).is_none())
        .collect();
    let extra = |a: &Account| states.get(&a.name).is_some_and(|s| s.extra);
    let first = usable.first()?;
    if !extra(first) {
        return None;
    }
    let other = usable[1..].iter().find(|a| !extra(a))?;
    Some((first.name.clone(), other.name.clone()))
}

/// The open "billing extra while another is free" alerts, one per stretch (task 2192): a
/// preferred account's alert is raised once when the condition starts and not again until it
/// has cleared and returned.
#[derive(Debug, Default)]
pub struct ExtraAlerts {
    open: BTreeMap<String, String>,
}

impl ExtraAlerts {
    /// Note what the latest evaluation found for one project's request. Returns the text when
    /// this starts a new stretch for that preferred account.
    pub fn update(&mut self, found: Option<(String, String)>) -> Option<String> {
        match found {
            Some((p, o)) => {
                if self.open.contains_key(&p) {
                    return None;
                }
                let text = billing_extra_text(&p, &o);
                self.open.insert(p, text.clone());
                Some(text)
            }
            None => None,
        }
    }

    /// The condition no longer holds for `preferred`: its stretch ends.
    pub fn clear(&mut self, preferred: &str) {
        self.open.remove(preferred);
    }

    /// Every open alert: `(preferred, text)`.
    pub fn open(&self) -> Vec<(String, String)> {
        self.open
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// The owner alert's text for [`billing_extra_while_free`].
pub fn billing_extra_text(preferred: &str, other: &str) -> String {
    format!(
        "{preferred} is billing extra while {other} is free; routing mode Preferred normally or Preferred would use it"
    )
}

/// The accounts of the same priority as `chosen` that could also have taken the request, in
/// file order, `chosen` included. Task 2102 (shadow routing): this changes no choice, it only
/// names the accounts a measured preference could have decided among.
pub fn equal_priority_peers(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
    chosen: &str,
) -> Vec<String> {
    let Some(prio) = accounts
        .iter()
        .find(|a| a.name == chosen)
        .map(|a| a.priority)
    else {
        return vec![];
    };
    accounts
        .iter()
        .filter(|a| a.priority == prio && skip_reason(a, states, req).is_none())
        .map(|a| a.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Billing;

    fn acct(name: &str, prio: Option<i64>, tier: Tier) -> Account {
        let mut a = Account::plain(name, Provider::Claude, Billing::Subscription);
        a.priority = prio;
        a.tier = tier;
        a
    }

    fn free(names: &[&str]) -> BTreeMap<String, AccountState> {
        names
            .iter()
            .map(|n| {
                (
                    n.to_string(),
                    AccountState {
                        free: 1,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    fn req() -> Request {
        Request {
            step: "develop".into(),
            read_only: false,
            min_tier: None,
            resume_on: None,
            adapters: vec![Provider::Claude],
            prefer: None,
            pin: None,
            allowed: vec![],
            policy: Policy::FiscalRestraint,
            routing: Routing::PreferredAlways,
            starts: BTreeMap::new(),
        }
    }

    fn three() -> Vec<Account> {
        vec![
            acct("late", None, Tier::Frontier),
            acct("second", Some(2), Tier::Frontier),
            acct("first", Some(1), Tier::Frontier),
        ]
    }

    #[test]
    fn the_lowest_priority_number_goes_first_and_no_priority_last() {
        let c = select(&three(), &free(&["late", "second", "first"]), &req());
        assert_eq!(c.account(), Some("first"));
        let c = select(&three(), &free(&["late", "second"]), &req());
        assert_eq!(c.account(), Some("second"));
        let c = select(&three(), &free(&["late"]), &req());
        assert_eq!(c.account(), Some("late"));
    }

    #[test]
    fn equal_priorities_keep_file_order() {
        let v = vec![
            acct("b", Some(1), Tier::Strong),
            acct("a", Some(1), Tier::Strong),
        ];
        assert_eq!(select(&v, &free(&["a", "b"]), &req()).account(), Some("b"));
    }

    #[test]
    fn a_full_account_is_skipped_with_its_reason() {
        let c = select(&three(), &free(&["second"]), &req());
        assert_eq!(c.account(), Some("second"));
        assert_eq!(c.skipped().len(), 1);
        assert_eq!(c.skipped()[0].0, "first");
        assert!(c.skipped()[0].1.contains("full"), "{:?}", c.skipped());
    }

    #[test]
    fn a_held_or_paused_account_is_skipped_whatever_the_hold_kind() {
        let mut s = free(&["late", "second", "first"]);
        s.get_mut("first").unwrap().held = Some("limit until 14:00".into());
        s.get_mut("second").unwrap().paused = Some("owner pause".into());
        let c = select(&three(), &s, &req());
        assert_eq!(c.account(), Some("late"));
        let text = skipped_text(c.skipped());
        assert!(text.contains("first: held: limit until 14:00"), "{text}");
        assert!(text.contains("second: paused: owner pause"), "{text}");
    }

    #[test]
    fn the_allow_list_and_the_pin_limit_the_accounts() {
        let all = free(&["late", "second", "first"]);
        let mut r = req();
        r.allowed = vec!["second".into(), "late".into()];
        let c = select(&three(), &all, &r);
        assert_eq!(c.account(), Some("second"));
        assert!(c.skipped()[0].1.contains("not in the project's accounts"));
        r.pin = Some("late".into());
        assert_eq!(select(&three(), &all, &r).account(), Some("late"));
        // A pinned project waits for its account while another is free.
        let c = select(&three(), &free(&["first", "second"]), &r);
        assert_eq!(c.account(), None);
        assert_eq!(c.skipped().len(), 3);
    }

    #[test]
    fn a_tier_floor_skips_weaker_accounts() {
        let v = vec![
            acct("cheap", Some(1), Tier::Basic),
            acct("mid", Some(2), Tier::Strong),
            acct("top", Some(3), Tier::Frontier),
        ];
        let all = free(&["cheap", "mid", "top"]);
        let mut r = req();
        assert_eq!(select(&v, &all, &r).account(), Some("cheap"));
        r.min_tier = Some(Tier::Strong);
        let c = select(&v, &all, &r);
        assert_eq!(c.account(), Some("mid"));
        assert!(c.skipped()[0]
            .1
            .contains("below the strong floor of develop"));
        r.min_tier = Some(Tier::Frontier);
        assert_eq!(select(&v, &all, &r).account(), Some("top"));
    }

    #[test]
    fn a_resumed_session_stays_on_its_account_even_when_it_is_full() {
        let mut r = req();
        r.resume_on = Some("late".into());
        let c = select(&three(), &free(&["first", "second"]), &r);
        assert_eq!(c.account(), None, "{c:?}");
        assert!(c
            .skipped()
            .iter()
            .any(|(a, w)| a == "first" && w.contains("lives on late")));
        assert_eq!(
            select(&three(), &free(&["first", "late"]), &r).account(),
            Some("late")
        );
    }

    #[test]
    fn another_adapter_is_skipped() {
        let mut x = Account::plain("x", Provider::Codex, Billing::Subscription);
        x.priority = Some(0);
        let v = vec![x, acct("c", Some(5), Tier::Frontier)];
        let c = select(&v, &free(&["x", "c"]), &req());
        assert_eq!(c.account(), Some("c"));
        assert!(c.skipped()[0].1.contains("adapter is codex"));
    }

    #[test]
    fn the_wait_sentence_names_every_relevant_account() {
        let sk = |a: &str, w: &str| (a.to_string(), w.to_string());
        assert_eq!(
            wait_sentence(&[sk("a", "paused: Held: window out")]),
            "Held: window out"
        );
        let t = wait_sentence(&[
            sk("a", "held: limit"),
            sk("b", "full: no free session"),
            sk("c", "not in the project's accounts"),
        ]);
        assert!(t.contains("a: held: limit") && t.contains("b: full"), "{t}");
        assert!(!t.contains("c:"), "{t}");
    }

    #[test]
    fn when_every_usable_account_is_held_the_task_queues_on_the_first_with_a_session() {
        let mut s = free(&["late", "second", "first"]);
        let held = |s: &mut BTreeMap<String, AccountState>, n: &str| {
            s.get_mut(n).unwrap().held = Some("limit".into())
        };
        for n in ["first", "second", "late"] {
            held(&mut s, n);
        }
        assert_eq!(
            held_fallback(&three(), &s, &req()).as_deref(),
            Some("first")
        );
        // One usable account that is not held: no fallback, the proxy picks it.
        s.get_mut("late").unwrap().held = None;
        assert_eq!(held_fallback(&three(), &s, &req()), None);
        // A pinned project's only usable account is held: it queues there.
        let mut r = req();
        r.pin = Some("second".into());
        held(&mut s, "late");
        assert_eq!(held_fallback(&three(), &s, &r).as_deref(), Some("second"));
    }

    fn pair() -> Vec<Account> {
        vec![
            acct("main", Some(1), Tier::Frontier),
            acct("spare", Some(2), Tier::Frontier),
        ]
    }

    /// `main` held, `spare` climbing.
    fn main_out_spare_paced() -> BTreeMap<String, AccountState> {
        let mut s = free(&["main", "spare"]);
        s.get_mut("main").unwrap().held = Some("limit".into());
        s.get_mut("spare").unwrap().paced = Some("Held: window out".into());
        s
    }

    #[test]
    fn a_paced_account_is_used_when_the_other_is_held_in_every_routing_mode() {
        for routing in Routing::ALL {
            let r = Request { routing, ..req() };
            let c = select(&pair(), &main_out_spare_paced(), &r);
            assert_eq!(c.account(), Some("spare"), "{routing:?} {c:?}");
        }
    }

    #[test]
    fn a_paced_account_is_refused_while_the_other_is_not_held() {
        let open = AccountState {
            free: 1,
            ..Default::default()
        };
        let full = AccountState::default();
        let mut s = main_out_spare_paced();
        s.insert("main".into(), open);
        assert_eq!(select(&pair(), &s, &req()).account(), Some("main"));
        s.insert("main".into(), full);
        let c = select(&pair(), &s, &req());
        assert_eq!(c.account(), None, "{c:?}");
        s.get_mut("main").unwrap().free = 1;
        s.get_mut("main").unwrap().paced = Some("Held: window out".into());
        let c = select(&pair(), &s, &req());
        assert_eq!(c.account(), None, "{c:?}");
    }

    #[test]
    fn a_spent_credits_or_budget_hold_does_not_lift_pacing() {
        let mut s = main_out_spare_paced();
        s.get_mut("main").unwrap().held_spent = true;
        assert_eq!(select(&pair(), &s, &req()).account(), None);
        // With a held account besides it, the rule applies.
        let mut three = pair();
        three.push(acct("other", Some(3), Tier::Frontier));
        s.insert(
            "other".into(),
            AccountState {
                held: Some("limit".into()),
                ..Default::default()
            },
        );
        assert_eq!(select(&three, &s, &req()).account(), Some("spare"));
    }

    #[test]
    fn the_only_usable_account_stays_paced() {
        let mut r = req();
        r.pin = Some("spare".into());
        let c = select(&pair(), &main_out_spare_paced(), &r);
        assert_eq!(c.account(), None, "{c:?}");
        assert_eq!(wait_sentence(c.skipped()), "Held: window out");
    }

    #[test]
    fn lifting_pacing_never_starts_a_session_that_costs_extra() {
        let mut s = main_out_spare_paced();
        s.get_mut("spare").unwrap().extra = true;
        for policy in [Policy::FiscalRestraint, Policy::Speed] {
            let r = Request { policy, ..req() };
            let c = select(&pair(), &s, &r);
            assert_eq!(c.account(), None, "{policy:?} {c:?}");
        }
    }

    #[test]
    fn a_full_account_that_pacing_lets_through_waits_as_full() {
        let mut s = main_out_spare_paced();
        s.get_mut("spare").unwrap().free = 0;
        let c = select(&pair(), &s, &req());
        let text = skipped_text(c.skipped());
        assert!(
            text.contains("spare: full: no free session (climbing fast; used because"),
            "{text}"
        );
        assert!(!text.contains("window out"), "{text}");
    }

    fn mixed() -> Vec<Account> {
        let mut free_acct = Account::plain("sub", Provider::Claude, Billing::Subscription);
        free_acct.priority = Some(1);
        let mut api = Account::plain("api", Provider::Claude, Billing::Api);
        api.priority = Some(2);
        vec![free_acct, api]
    }

    #[test]
    fn costs_extra_cases() {
        let mut sub = Account::plain("s", Provider::Claude, Billing::Subscription);
        assert!(!costs_extra(&sub, false) && !costs_extra(&sub, true));
        sub.overage = Overage::Allow;
        assert!(!costs_extra(&sub, false) && costs_extra(&sub, true));
        let mut cr = Account::plain("c", Provider::Claude, Billing::Credits);
        assert!(!costs_extra(&cr, false) && !costs_extra(&cr, true));
        cr.purchased = true;
        assert!(!costs_extra(&cr, false) && costs_extra(&cr, true));
        assert!(costs_extra(
            &Account::plain("a", Provider::Claude, Billing::Api),
            false
        ));
        assert!(!costs_extra(
            &Account::plain("f", Provider::Claude, Billing::Free),
            true
        ));
    }

    #[test]
    fn fiscal_restraint_skips_an_account_that_costs_extra_and_speed_uses_it() {
        let accts = mixed();
        let mut s = free(&["sub", "api"]);
        s.get_mut("api").unwrap().extra = true;
        s.get_mut("sub").unwrap().held = Some("limit until 14:00".into());
        s.get_mut("sub").unwrap().free_at = Some("14:00".into());
        let mut r = req();
        let c = select(&accts, &s, &r);
        assert_eq!(c.account(), None);
        assert_eq!(
            wait_sentence(c.skipped()),
            "waiting: fiscal restraint, next free account sub at 14:00"
        );
        r.policy = Policy::Speed;
        assert_eq!(select(&accts, &s, &r).account(), Some("api"));
        // Speed still prefers the cheaper account when it is free.
        s.get_mut("sub").unwrap().held = None;
        assert_eq!(select(&accts, &s, &r).account(), Some("sub"));
    }

    #[test]
    fn fiscal_restraint_with_nothing_else_says_no_free_account() {
        let mut s = free(&["api"]);
        s.get_mut("api").unwrap().extra = true;
        let c = select(&mixed()[1..], &s, &req());
        assert_eq!(
            wait_sentence(c.skipped()),
            "waiting: fiscal restraint, no free account"
        );
    }

    #[test]
    fn a_project_pinned_to_an_api_account_uses_it_under_fiscal_restraint() {
        let mut s = free(&["sub", "api"]);
        s.get_mut("api").unwrap().extra = true;
        let mut r = req();
        r.pin = Some("api".into());
        assert_eq!(select(&mixed(), &s, &r).account(), Some("api"));
    }

    #[test]
    fn policy_names_round_trip() {
        assert_eq!(Policy::parse("speed"), Some(Policy::Speed));
        assert_eq!(
            Policy::parse("fiscal-restraint"),
            Some(Policy::FiscalRestraint)
        );
        assert_eq!(Policy::FiscalRestraint.name(), "fiscal-restraint");
        assert_eq!(Policy::parse("fast"), None);
        assert_eq!(Policy::default(), Policy::FiscalRestraint);
    }

    #[test]
    fn the_old_name_spending_and_the_underscore_spelling_read_as_fiscal_restraint() {
        assert_eq!(Policy::parse("spending"), Some(Policy::FiscalRestraint));
        assert_eq!(
            Policy::parse("fiscal_restraint"),
            Some(Policy::FiscalRestraint)
        );
    }

    #[test]
    fn nothing_free_waits_with_a_reason_for_every_account() {
        let c = select(&three(), &BTreeMap::new(), &req());
        assert_eq!(c.account(), None);
        assert_eq!(c.skipped().len(), 3);
    }
    #[test]
    fn equal_priority_peers_are_the_usable_accounts_of_the_chosen_priority_and_change_no_choice() {
        let accounts = vec![
            acct("a", Some(1), Tier::Frontier),
            acct("b", Some(1), Tier::Frontier),
            acct("c", Some(1), Tier::Frontier),
            acct("d", Some(2), Tier::Frontier),
        ];
        // `c` has no free session: it is not a peer.
        let mut st = free(&["a", "b", "d"]);
        st.insert("c".into(), AccountState::default());
        let before = select(&accounts, &st, &req());
        assert_eq!(before.account(), Some("a"));
        let peers = equal_priority_peers(&accounts, &st, &req(), "a");
        assert_eq!(peers, ["a", "b"]);
        assert_eq!(equal_priority_peers(&accounts, &st, &req(), "d"), ["d"]);
        assert!(equal_priority_peers(&accounts, &st, &req(), "nope").is_empty());
        assert_eq!(select(&accounts, &st, &req()).account(), before.account());
    }

    // ---- routing modes (task 2192) ----

    fn pressing(label: &str, used: f64) -> WindowLoad {
        // Fills in 100 s at its rate, resets in 1000 s: it presses.
        WindowLoad {
            label: label.into(),
            used,
            resets_in: Some(1000),
            runs_out_in: Some(100),
            ..Default::default()
        }
    }

    fn two() -> Vec<Account> {
        vec![
            acct("pref", Some(1), Tier::Frontier),
            acct("other", Some(2), Tier::Frontier),
        ]
    }

    fn with_window(
        mut s: BTreeMap<String, AccountState>,
        name: &str,
        w: WindowLoad,
    ) -> BTreeMap<String, AccountState> {
        s.get_mut(name).unwrap().windows.push(w);
        s
    }

    /// Start `n` tasks one after the other; how many went to `other`.
    fn shifted(mode: Routing, policy: Policy, u: f64, n: u32) -> u32 {
        let states = with_window(free(&["pref", "other"]), "pref", pressing("5-hour", u));
        let mut r = req();
        r.routing = mode;
        r.policy = policy;
        let mut to_other = 0;
        for _ in 0..n {
            let c = select(&two(), &states, &r);
            let a = c.account().unwrap().to_string();
            if a == "other" {
                to_other += 1;
            }
            *r.starts.entry(a).or_default() += 1;
        }
        to_other
    }

    #[test]
    fn the_share_rises_linearly_from_the_start_threshold_to_the_limit() {
        for policy in [Policy::FiscalRestraint, Policy::Speed] {
            // preferred-normally: from critical_at (0.95).
            assert_eq!(shifted(Routing::PreferredNormally, policy, 0.80, 100), 0);
            assert_eq!(shifted(Routing::PreferredNormally, policy, 0.94, 100), 0);
            assert_eq!(shifted(Routing::PreferredNormally, policy, 0.95, 100), 0);
            assert!(shifted(Routing::PreferredNormally, policy, 0.975, 100).abs_diff(50) <= 1);
            assert_eq!(shifted(Routing::PreferredNormally, policy, 1.0, 100), 100);
            // preferred: from warn_at (0.8).
            assert_eq!(shifted(Routing::Preferred, policy, 0.79, 100), 0);
            assert_eq!(shifted(Routing::Preferred, policy, 0.80, 100), 0);
            assert!(shifted(Routing::Preferred, policy, 0.90, 100).abs_diff(50) <= 1);
            assert_eq!(shifted(Routing::Preferred, policy, 1.0, 100), 100);
            // A quarter of the way.
            assert!(shifted(Routing::Preferred, policy, 0.85, 100).abs_diff(25) <= 1);
            // preferred-always never shifts.
            assert_eq!(shifted(Routing::PreferredAlways, policy, 1.0, 100), 0);
        }
    }

    #[test]
    fn the_shift_is_the_same_every_time_it_is_asked() {
        assert_eq!(
            shifted(Routing::Preferred, Policy::Speed, 0.9, 40),
            shifted(Routing::Preferred, Policy::Speed, 0.9, 40)
        );
    }

    #[test]
    fn an_account_that_costs_extra_is_never_chosen_under_fiscal_restraint_in_any_mode() {
        for mode in Routing::ALL {
            let mut s = with_window(free(&["pref", "other"]), "pref", pressing("5-hour", 1.0));
            s.get_mut("other").unwrap().extra = true;
            let mut r = req();
            r.routing = mode;
            for _ in 0..10 {
                let c = select(&two(), &s, &r);
                assert_eq!(c.account(), Some("pref"), "{mode:?}");
                *r.starts.entry("pref".into()).or_default() += 1;
            }
            // And the preferred one costing extra is skipped for the free one.
            let mut s = free(&["pref", "other"]);
            s.get_mut("pref").unwrap().extra = true;
            assert_eq!(select(&two(), &s, &r).account(), Some("other"), "{mode:?}");
        }
    }

    #[test]
    fn under_speed_an_account_that_costs_nothing_extra_comes_before_one_that_does() {
        let mut s = free(&["pref", "other"]);
        s.get_mut("pref").unwrap().extra = true;
        let mut r = req();
        r.policy = Policy::Speed;
        // preferred-always spends on the preferred account.
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
        for mode in [
            Routing::PreferredNormally,
            Routing::Preferred,
            Routing::Balanced,
        ] {
            r.routing = mode;
            let c = select(&two(), &s, &r);
            assert_eq!(c.account(), Some("other"), "{mode:?}");
            let text = skipped_text(c.skipped());
            assert!(text.contains(&format!("routing {}", mode.name())), "{text}");
            assert!(text.contains("sent to other"), "{text}");
        }
        // Both costing extra: the policy decides, speed spends, on the first.
        s.get_mut("other").unwrap().extra = true;
        r.routing = Routing::PreferredNormally;
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
    }

    #[test]
    fn when_every_account_is_past_its_threshold_the_longest_time_to_limit_goes_first() {
        let mut s = free(&["pref", "other"]);
        let mut a = pressing("5-hour", 0.97);
        a.runs_out_in = Some(500);
        let mut b = pressing("weekly", 0.99);
        b.runs_out_in = Some(900);
        s.get_mut("pref").unwrap().windows.push(a);
        s.get_mut("other").unwrap().windows.push(b);
        let mut r = req();
        for mode in [Routing::PreferredNormally, Routing::Preferred] {
            r.routing = mode;
            assert_eq!(select(&two(), &s, &r).account(), Some("other"), "{mode:?}");
        }
        // Equal time: priority.
        s.get_mut("other").unwrap().windows[0].runs_out_in = Some(500);
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
    }

    #[test]
    fn an_account_past_its_own_threshold_gets_no_shifted_work() {
        let mut s = with_window(free(&["pref", "other"]), "pref", pressing("5-hour", 0.99));
        s.get_mut("other")
            .unwrap()
            .windows
            .push(pressing("5-hour", 0.96));
        let mut r = req();
        r.routing = Routing::PreferredNormally;
        // Both are past critical_at: equal treatment, equal run-out, so the preferred one.
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
        // other is under warn_at in `Preferred` terms only when below 0.8.
        s.get_mut("other").unwrap().windows[0].used = 0.5;
        assert_eq!(select(&two(), &s, &r).account(), Some("other"));
    }

    #[test]
    fn a_window_that_resets_first_does_not_press() {
        // 90% resetting in 10 minutes, would fill in 15: it resets first.
        let resets_first = WindowLoad {
            label: "5-hour".into(),
            used: 0.9,
            resets_in: Some(600),
            runs_out_in: Some(900),
            ..Default::default()
        };
        let mut s = with_window(free(&["pref", "other"]), "pref", resets_first);
        s.get_mut("other").unwrap().windows.push(WindowLoad {
            label: "weekly".into(),
            used: 0.6,
            resets_in: Some(5 * 86400),
            runs_out_in: None,
            ..Default::default()
        });
        let mut r = req();
        for mode in [Routing::PreferredNormally, Routing::Preferred] {
            r.routing = mode;
            for _ in 0..20 {
                assert_eq!(select(&two(), &s, &r).account(), Some("pref"), "{mode:?}");
                *r.starts.entry("pref".into()).or_default() += 1;
            }
            r.starts.clear();
        }
        assert_eq!(s["pref"].pressure(), 0.0);
        assert_eq!(s["pref"].time_to_limit(), u64::MAX);
    }

    fn paced(label: &str, used: f64, left: u64, len: u64) -> WindowLoad {
        WindowLoad {
            label: label.into(),
            used,
            resets_in: Some(left),
            length_secs: Some(len),
            ..Default::default()
        }
    }

    const WEEK: u64 = 7 * 86400;

    fn balanced_pick(codex_used: f64) -> (Option<String>, String) {
        let mut s = free(&["pref", "other"]);
        // "pref" is claude: 5-hour 0.70 with 1 h left, weekly 0.55 with 4 of 7 days left.
        let p = s.get_mut("pref").unwrap();
        p.windows.push(paced("5-hour", 0.70, 3600, 5 * 3600));
        p.windows.push(paced("weekly", 0.55, 4 * 86400, WEEK));
        s.get_mut("other")
            .unwrap()
            .windows
            .push(paced("weekly", codex_used, 4 * 86400, WEEK));
        let mut r = req();
        r.routing = Routing::Balanced;
        let c = select(&two(), &s, &r);
        (c.account().map(String::from), skipped_text(c.skipped()))
    }

    #[test]
    fn pace_is_used_minus_elapsed_and_none_without_length() {
        let w = paced("weekly", 0.12, 4 * 86400, WEEK);
        assert!((w.pace().unwrap() - (0.12 - 3.0 / 7.0)).abs() < 1e-9);
        let mut n = w.clone();
        n.length_secs = None;
        assert_eq!(n.pace(), None);
        n = w.clone();
        n.resets_in = None;
        assert_eq!(n.pace(), None);
    }

    fn balance_credits(spent: f64, subscription_used: f64) -> Choice {
        let mut accounts = two();
        accounts[1].billing = Billing::Credits;
        accounts[1].monthly_credit_usd = Some(100.0);
        let mut states = free(&["pref", "other"]);
        states.get_mut("pref").unwrap().windows.push(paced(
            "weekly",
            subscription_used,
            WEEK / 2,
            WEEK,
        ));
        states
            .get_mut("other")
            .unwrap()
            .windows
            .push(crate::pressure::spend_window(
                "credit cycle",
                65,
                0,
                100,
                100.0,
                &[(50, spent)],
            ));
        select(
            &accounts,
            &states,
            &Request {
                routing: Routing::Balanced,
                ..req()
            },
        )
    }

    #[test]
    fn balanced_sends_work_to_a_credits_account_behind_its_cycle() {
        assert_eq!(balance_credits(40.0, 0.5).account(), Some("other"));
        assert_eq!(balance_credits(70.0, 0.5).account(), Some("pref"));
    }

    #[test]
    fn a_spent_credit_cycle_is_never_chosen_by_balance() {
        for spent in [100.0, 110.0] {
            assert_eq!(balance_credits(spent, 0.99).account(), Some("pref"));
        }
    }

    #[test]
    fn balanced_prefers_the_account_behind_its_schedule() {
        let (a, _) = balanced_pick(0.12);
        assert_eq!(a.as_deref(), Some("other"));
        let (a, text) = balanced_pick(0.60);
        assert_eq!(a.as_deref(), Some("pref"));
        assert_eq!(text, "");
        // And the skip text names the pace when work moves away from the first account.
        let (_, text) = balanced_pick(0.12);
        assert!(text.contains("55% of weekly at 43% elapsed"), "{text}");
    }

    #[test]
    fn balanced_spreads_a_weekly_account_over_its_window() {
        let steps = 100u64;
        let mut codex = 0.0_f64;
        let mut codex_load = 0.0_f64;
        let mut r = req();
        r.routing = Routing::Balanced;
        for i in 0..steps {
            let left = WEEK - WEEK * i / steps;
            let elapsed = i as f64 / steps as f64;
            // claude's weekly window runs at a steady pace of 0.9 of the schedule.
            let claude = 0.9 * elapsed;
            let mut s = free(&["pref", "other"]);
            s.get_mut("pref")
                .unwrap()
                .windows
                .push(paced("weekly", claude, left, WEEK));
            s.get_mut("other")
                .unwrap()
                .windows
                .push(paced("weekly", codex, left, WEEK));
            let c = select(&two(), &s, &r);
            if c.account() == Some("other") {
                codex += 0.02;
            }
            assert!(codex <= elapsed + 0.05 + 0.02, "{codex} at {elapsed}");
            // load()-based picking: codex takes everything until its fraction meets claude's.
            let sl = s.clone();
            if sl["other"].load() < sl["pref"].load() {
                codex_load += 0.02;
            }
        }
        assert!(codex > 0.5, "codex was left idle: {codex}");
        // At the first step load() picks codex though its schedule allows nothing yet.
        let mut s = free(&["pref", "other"]);
        s.get_mut("pref")
            .unwrap()
            .windows
            .push(paced("weekly", 0.3, WEEK / 2, WEEK));
        s.get_mut("other")
            .unwrap()
            .windows
            .push(paced("weekly", 0.0, WEEK, WEEK));
        assert!(s["other"].load() < s["pref"].load());
        let _ = codex_load;
    }

    #[test]
    fn a_window_without_length_falls_back_to_load() {
        let mut a = AccountState::default();
        a.windows.push(pressing("5-hour", 0.6));
        assert!((a.pace_load() - a.load()).abs() < 1e-9);
    }

    #[test]
    fn a_full_window_is_never_picked_while_another_has_room() {
        let mut s = free(&["pref", "other"]);
        // "pref" is full yet far behind its schedule; "other" is well ahead of its own.
        s.get_mut("pref")
            .unwrap()
            .windows
            .push(paced("weekly", 1.0, WEEK, WEEK));
        s.get_mut("other")
            .unwrap()
            .windows
            .push(paced("weekly", 0.9, WEEK / 2, WEEK));
        let mut r = req();
        r.routing = Routing::Balanced;
        assert_eq!(select(&two(), &s, &r).account(), Some("other"));
        assert!(s["pref"].pace_load().is_infinite());
    }

    #[test]
    fn balanced_drains_two_accounts_to_equal_pressure() {
        let mut used = [0.0_f64, 0.0];
        let names = ["pref", "other"];
        let mut picks = [0u32; 2];
        let mut r = req();
        r.routing = Routing::Balanced;
        for _ in 0..10 {
            let mut s = free(&names);
            for (i, n) in names.iter().enumerate() {
                s.get_mut(*n)
                    .unwrap()
                    .windows
                    .push(pressing("5-hour", used[i]));
            }
            let c = select(&two(), &s, &r);
            let i = names.iter().position(|n| Some(*n) == c.account()).unwrap();
            used[i] += 0.05;
            picks[i] += 1;
        }
        assert_eq!(picks, [5, 5]);
        assert!((used[0] - used[1]).abs() < 1e-9, "{used:?}");
        // From the start, a tie goes to the preferred account.
        let s = free(&names);
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
    }

    #[test]
    fn a_shifted_task_says_which_mode_moved_it() {
        let s = with_window(free(&["pref", "other"]), "pref", pressing("5-hour", 0.86));
        let mut r = req();
        r.routing = Routing::Preferred;
        r.starts.insert("pref".into(), 5);
        let c = select(&two(), &s, &r);
        assert_eq!(c.account(), Some("other"));
        assert_eq!(
            skipped_text(c.skipped()),
            "pref: routing preferred: pref at 86% of 5-hour, sent to other"
        );
    }

    #[test]
    fn structural_skips_and_holds_apply_before_routing() {
        let mut s = with_window(free(&["pref", "other"]), "pref", pressing("5-hour", 1.0));
        s.get_mut("other").unwrap().held = Some("limit".into());
        let mut r = req();
        r.routing = Routing::Balanced;
        assert_eq!(select(&two(), &s, &r).account(), Some("pref"));
        r.pin = Some("other".into());
        assert_eq!(select(&two(), &s, &r).account(), None);
    }

    #[test]
    fn billing_extra_while_another_is_free_is_found_only_for_speed_and_preferred_always() {
        let mut s = free(&["pref", "other"]);
        s.get_mut("pref").unwrap().extra = true;
        let mut r = req();
        assert_eq!(billing_extra_while_free(&two(), &s, &r), None);
        r.policy = Policy::Speed;
        assert_eq!(
            billing_extra_while_free(&two(), &s, &r),
            Some(("pref".into(), "other".into()))
        );
        r.routing = Routing::Preferred;
        assert_eq!(billing_extra_while_free(&two(), &s, &r), None);
        r.routing = Routing::PreferredAlways;
        s.get_mut("other").unwrap().extra = true;
        assert_eq!(billing_extra_while_free(&two(), &s, &r), None);
    }

    #[test]
    fn the_extra_alert_is_raised_once_per_stretch() {
        let mut a = ExtraAlerts::default();
        let found = || Some(("pref".to_string(), "other".to_string()));
        let text = a.update(found()).unwrap();
        assert_eq!(
            text,
            "pref is billing extra while other is free; routing mode Preferred normally or Preferred would use it"
        );
        assert_eq!(a.update(found()), None);
        assert_eq!(a.open().len(), 1);
        a.clear("pref");
        assert!(a.open().is_empty());
        assert!(a.update(found()).is_some());
    }

    #[test]
    fn routing_names_round_trip_and_the_default_is_preferred_always() {
        assert_eq!(Routing::default(), Routing::PreferredAlways);
        for m in Routing::ALL {
            assert_eq!(Routing::parse(m.name()), Some(m));
        }
        assert_eq!(Routing::parse("fast"), None);
    }

    // ---- Multi-agent projects (task 2195) ----

    fn two_agents() -> (Vec<Account>, Request) {
        let mut c = acct("c", Some(5), Tier::Frontier);
        c.warn_at = 0.8;
        c.critical_at = 0.9;
        let mut x = Account::plain("x", Provider::Codex, Billing::Subscription);
        x.priority = Some(9);
        let mut r = req();
        r.adapters = vec![Provider::Claude, Provider::Codex];
        (vec![c, x], r)
    }

    fn blind_states(c_used: f64) -> BTreeMap<String, AccountState> {
        let mut st = free(&["c", "x"]);
        st.get_mut("x").unwrap().no_usage = true;
        if c_used > 0.0 {
            st.get_mut("c").unwrap().windows = vec![WindowLoad {
                label: "5-hour".into(),
                used: c_used,
                resets_in: Some(3600),
                runs_out_in: Some(60),
                ..Default::default()
            }];
        }
        st
    }

    #[test]
    fn a_two_agent_project_uses_the_codex_account_when_the_claude_ones_are_skipped() {
        let (v, r) = two_agents();
        let mut st = blind_states(0.0);
        st.get_mut("c").unwrap().held = Some("limit".into());
        let c = select(&v, &st, &r);
        assert_eq!(c.account(), Some("x"));
        assert!(c.skipped()[0].1.starts_with("held"));
        // The same request for a project of one agent skips it as another adapter.
        let mut one = r.clone();
        one.adapters = vec![Provider::Claude];
        let c = select(&v, &st, &one);
        assert!(c.account().is_none());
        assert!(c.skipped().iter().any(
            |(a, w)| a == "x" && w.contains("adapter is codex, the project's agent is claude")
        ));
    }

    #[test]
    fn the_projects_preferred_agent_is_tried_before_the_owners_order() {
        let (v, mut r) = two_agents();
        let mut st = free(&["c", "x"]);
        assert_eq!(select(&v, &st, &r).account(), Some("c"));
        r.prefer = Some(Provider::Codex);
        assert_eq!(select(&v, &st, &r).account(), Some("x"));
        st.get_mut("x").unwrap().held = Some("limit".into());
        let c = select(&v, &st, &r);
        assert_eq!(c.account(), Some("c"));
        assert_eq!(skipped_text(c.skipped()), "x: held: limit");
    }

    #[test]
    fn the_skip_text_of_a_two_agent_project_names_its_agents() {
        let (mut v, mut r) = two_agents();
        v.push(Account::plain(
            "g",
            crate::adapter_registry::lookup("opencode").unwrap(),
            Billing::Free,
        ));
        v[2].priority = Some(1);
        v[2].co_author =
            Some(mason_adapter_api::credit::Credit::parse("Qwen <noreply@qwen.ai>").unwrap());
        r.routing = Routing::PreferredAlways;
        let c = select(&v, &free(&["c", "x", "g"]), &r);
        assert_eq!(c.account(), Some("c"));
        assert!(c.skipped()[0].1.contains("agents are claude, codex"));
    }

    #[test]
    fn an_account_with_no_usage_figures_takes_only_overflow_outside_preferred_always() {
        let (mut v, mut r) = two_agents();
        // Even when the codex account is first in priority.
        v[1].priority = Some(0);
        for routing in [
            Routing::PreferredNormally,
            Routing::Preferred,
            Routing::Balanced,
        ] {
            r.routing = routing;
            // The claude account is fresh: never the codex one.
            let c = select(&v, &blind_states(0.0), &r);
            assert_eq!(c.account(), Some("c"), "{routing:?}");
            assert!(
                c.skipped()
                    .iter()
                    .any(|(a, w)| a == "x" && w.contains("no usage figures")),
                "{routing:?}: {:?}",
                c.skipped()
            );
            // Claude is past its threshold: the overflow goes to the codex account.
            let c = select(&v, &blind_states(0.97), &r);
            assert_eq!(c.account(), Some("x"), "{routing:?}");
        }
        // Held claude is overflow as well.
        r.routing = Routing::Balanced;
        let mut st = blind_states(0.0);
        st.get_mut("c").unwrap().held = Some("limit".into());
        assert_eq!(select(&v, &st, &r).account(), Some("x"));
        // `preferred-always` keeps the strict walk.
        r.routing = Routing::PreferredAlways;
        assert_eq!(select(&v, &blind_states(0.0), &r).account(), Some("x"));
    }

    #[test]
    fn an_account_with_no_usage_figures_alone_is_used_in_every_mode() {
        let (v, mut r) = two_agents();
        r.adapters = vec![Provider::Codex];
        for routing in Routing::ALL {
            r.routing = routing;
            assert_eq!(select(&v, &blind_states(0.0), &r).account(), Some("x"));
        }
    }

    #[test]
    fn a_credits_account_with_a_spend_window_is_weighed_like_a_plan_in_every_mode() {
        // The preferred account is a credits account (its window is the amount spent this
        // cycle, `pressure::credit_window`), the next a plan at 86% of its week.
        let mut k = Account::plain("k", Provider::Claude, Billing::Credits);
        k.priority = Some(1);
        k.monthly_credit_usd = Some(100.0);
        let mut c = acct("c", Some(2), Tier::Frontier);
        c.warn_at = 0.8;
        c.critical_at = 0.9;
        let v = vec![k, c];
        let window = |label: &str, used: f64, elapsed: f64, runs_out: Option<u64>| WindowLoad {
            label: label.into(),
            used,
            resets_in: Some(((1.0 - elapsed) * 1000.0) as u64),
            length_secs: Some(1000),
            runs_out_in: runs_out,
        };
        let mut st = free(&["k", "c"]);
        // $35 of $100 a third into the cycle (ahead of pace, but it outlasts the cycle).
        st.get_mut("k").unwrap().windows = vec![window("credits", 0.35, 0.33, None)];
        // The plan is at 86% with the week 40% gone, and runs out first.
        st.get_mut("c").unwrap().windows = vec![window("weekly", 0.86, 0.4, Some(100))];
        let mut r = req();
        for routing in Routing::ALL {
            r.routing = routing;
            assert_eq!(select(&v, &st, &r).account(), Some("k"), "{routing:?}");
        }
        // With the plan idle, balanced prefers whichever is further behind its schedule.
        st.get_mut("c").unwrap().windows = vec![window("weekly", 0.05, 0.5, None)];
        r.routing = Routing::Balanced;
        assert_eq!(select(&v, &st, &r).account(), Some("c"));
        r.routing = Routing::PreferredNormally;
        assert_eq!(select(&v, &st, &r).account(), Some("k"));
    }

    #[test]
    fn a_resumed_session_stays_on_its_adapter() {
        let (mut v, mut r) = two_agents();
        v[1].priority = Some(0);
        r.resume_on = Some("x".into());
        let c = select(&v, &blind_states(0.0), &r);
        assert_eq!(c.account(), Some("x"));
        r.resume_on = Some("c".into());
        r.routing = Routing::Balanced;
        let c = select(&v, &blind_states(0.0), &r);
        assert_eq!(c.account(), Some("c"));
        assert!(c
            .skipped()
            .iter()
            .any(|(a, w)| a == "x" && w.contains("being resumed")));
    }
}
