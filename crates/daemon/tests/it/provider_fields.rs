// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1631: a `free` and a `credits` account carry their model, endpoint, env file, order and
//! description into the usage view; a task lands on the credits account.

use crate::support::*;
use mason_core::*;
use mason_daemon::views::Ctx;

#[test]
fn free_and_credits_accounts_show_their_description() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("local.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.local]\nadapter = \"claude\"\nbilling = \"free\"\nmodel = \"qwen\"\n\
         endpoint = \"http://127.0.0.1:8080\"\nenv_file = \"local.env\"\npriority = 1\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\n\
         tier = \"local\"\nspeed_tps = 40\ncontext = 128000\n\
         [provider.prepaid]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 100\ncycle_day = 15\nenv_file = \"local.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"prepaid\"");
    let d = s.start();
    let t = file_task(&d, "Run on credits");
    wait_state(&d, t, State::Landed, 60);
    let w = d.world().unwrap();
    let v = Ctx::new(&d, &w).usage();
    let by = |n: &str| v.providers.iter().find(|p| p.name == n).unwrap();
    let l = by("local");
    assert_eq!(
        (l.billing.as_str(), l.model.as_str(), l.tier.as_str()),
        ("free", "qwen", "local")
    );
    assert_eq!(l.endpoint, "http://127.0.0.1:8080");
    assert!(l.env_file.ends_with("local.env"), "{}", l.env_file);
    assert_eq!(
        (l.has_priority, l.priority, l.speed_tps, l.context_tokens),
        (true, 1, 40.0, 128000)
    );
    assert_eq!(l.location, "local");
    // `where` was left out; a local tier implies it, and the view says it was not given.
    assert_eq!(l.defaulted, vec!["where"]);
    let c = by("prepaid");
    assert_eq!(c.billing, "credits");
    assert_eq!((c.monthly_credit_usd, c.cycle_day), (100.0, 15));
    assert_eq!(c.tier, "frontier");
    assert_eq!(c.defaulted, vec!["tier", "context", "where"]);
}
