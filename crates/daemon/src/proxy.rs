// SPDX-License-Identifier: GPL-3.0-or-later

//! The provider proxy's choice (task 1641, decision 1625): which account a step that needs an
//! LLM session uses. Pure: the caller gathers each account's state and passes it in, so the
//! rules are tested without a daemon.
//!
//! Accounts are walked by `priority` (lower first, accounts without one last, ties in file
//! order). An account is skipped, with a reason, when it is not in the project's allow list,
//! has a different adapter than the project's agent, is below the step's tier floor, lacks a
//! capability the request needs, holds the session of a resumed step elsewhere, is held, is
//! paused, or has no free session. The first account left is the answer; if none is, the
//! answer is to wait, with every reason.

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

/// What the daemon knows of one account right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountState {
    /// Why the account is held (any hold kind), if it is.
    pub held: Option<String>,
    /// Why the account is paused, if it is.
    pub paused: Option<String>,
    /// Sessions free to promise.
    pub free: u32,
    /// The account's next session costs extra money ([`costs_extra`]).
    pub extra: bool,
    /// When a held or paused account is free again, as text.
    pub free_at: Option<String>,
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
    /// The project's agent adapter: sessions are built for it.
    pub adapter: Provider,
    /// The project's `account`: the only one to use.
    pub pin: Option<String>,
    /// The project's `accounts`; empty means every account.
    pub allowed: Vec<String>,
    /// The spend policy that applies to the task's project.
    pub policy: Policy,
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
    if a.adapter != req.adapter {
        return Some(format!(
            "its adapter is {}, the project's agent is {}",
            a.adapter.name(),
            req.adapter.name()
        ));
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
    let usable: Vec<&Account> = by_priority(accounts)
        .into_iter()
        .filter(|a| structural_skip(a, req).is_none())
        .collect();
    let st = |a: &Account| states.get(&a.name).cloned().unwrap_or_default();
    if usable.is_empty() || usable.iter().any(|a| st(a).held.is_none()) {
        return None;
    }
    usable
        .into_iter()
        .find(|a| st(a).paused.is_none() && st(a).free > 0)
        .map(|a| a.name.clone())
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
    let st = states.get(&a.name).cloned().unwrap_or_default();
    let at = st
        .free_at
        .as_ref()
        .map_or(String::new(), |t| format!("{FREE_AT}{t}"));
    if let Some(h) = st.held {
        return Some(format!("held: {h}{at}"));
    }
    if let Some(p) = st.paused {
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
    for a in by_priority(accounts) {
        match skip_reason(a, states, req) {
            Some(why) => skipped.push((a.name.clone(), why)),
            None => {
                return Choice::Use {
                    account: a.name.clone(),
                    skipped,
                }
            }
        }
    }
    Choice::Wait { skipped }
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
            adapter: Provider::Claude,
            pin: None,
            allowed: vec![],
            policy: Policy::FiscalRestraint,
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
}
