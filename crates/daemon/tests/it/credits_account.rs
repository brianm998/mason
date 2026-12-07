// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1640: a `credits` account is held when its cost for the cycle reaches the amount, and
//! on the "credit balance is too low" error, and is released on the next cycle day. The clock
//! is injected: no waiting, no network.

use crate::support::*;
use mason_adapters::runner::{HoldReason, TokenTotals};
use mason_daemon::holds::{self, Gate};
use mason_daemon::usage::{cycle_start, next_cycle, record_tokens, Attempt};
use std::sync::Arc;

fn spend(d: &Arc<mason_daemon::Daemon>, key: &str, usd: f64) {
    let t = TokenTotals {
        cost_usd: Some(usd),
        ..Default::default()
    };
    let a = Attempt {
        key,
        task: 7,
        project: "scratch",
        step: "develop",
        account: "prepaid",
        model: None,
        ..Default::default()
    };
    record_tokens(d, &a, &t);
}

fn daemon() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("c.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.prepaid]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 10\ncycle_day = 15\nwarn_at = 0.5\nenv_file = \"c.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"prepaid\"");
    let d = s.start();
    (s, d)
}

#[test]
fn the_amount_holds_the_account_until_the_next_cycle_day() {
    let (_s, d) = daemon();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    spend(&d, "a", 6.0);
    assert!(holds::hold_of(&d, "prepaid").is_none());
    assert!(
        d.store
            .warnings()
            .unwrap()
            .iter()
            .any(|(a, w, r)| a == "prepaid" && w == "credits" && *r == next_cycle(now, 15)),
        "warned past warn_at"
    );
    spend(&d, "b", 4.0);
    let h = holds::hold_of(&d, "prepaid").expect("held at the amount");
    assert_eq!(h.kind, "credits");
    assert_eq!(h.until_ms, Some(next_cycle(now, 15) * 1000));
    assert!(matches!(
        holds::gate_at(&d, "prepaid", 1, now * 1000),
        Gate::Wait(_)
    ));
    // The cycle date passes: released, and the new cycle has no spend to hold again.
    let later = (next_cycle(now, 15) + 1) * 1000;
    assert!(matches!(
        holds::gate_at(&d, "prepaid", 1, later),
        Gate::Open
    ));
    assert!(holds::hold_of(&d, "prepaid").is_none());
    holds::check_credits_at(&d, "prepaid", later);
    assert!(holds::hold_of(&d, "prepaid").is_none());
    assert!(cycle_start(later / 1000, 15) > now);
}

#[test]
fn the_credit_balance_error_holds_until_the_next_cycle_day() {
    let (_s, d) = daemon();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    holds::observe_end(
        &d,
        "prepaid",
        1,
        &HoldReason::CreditsExhausted {
            detail: "Your credit balance is too low to access the Anthropic API".into(),
        },
    );
    let h = holds::hold_of(&d, "prepaid").expect("held");
    assert_eq!(h.kind, "credits");
    let until = h.until_ms.unwrap() / 1000;
    assert!(until > now && until <= next_cycle(now, 15) + 1);
    assert!(holds::release(&d, "prepaid", "ann").unwrap());
}
