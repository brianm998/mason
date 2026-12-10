// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2179: each account lists the tasks it is serving, and a task row carries its account.
//! Two accounts; a lease held for a task on each (as a step's session holds one). The usage view
//! lists each task under its own account only, a row shows the proxy's choice or else the
//! project's pin, and the list empties when the session ends.

use crate::support::*;
use mason_core::{TaskId, TrustSource};
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use std::sync::Arc;

fn daemon() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", happy_script());
    std::fs::write(s.config_dir.join("c.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.sub]\nadapter = \"claude\"\nbilling = \"subscription\"\n\
         [provider.prepaid]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 10\ncycle_day = 15\nenv_file = \"c.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "true", "account = \"prepaid\"");
    let d = s.start();
    (s, d)
}

/// A proposed task never runs, so only the leases below touch the broker.
fn idle_task(d: &Arc<Daemon>, title: &str) -> TaskId {
    file_task_as(d, title, "body", false, TrustSource::Owner, true)
}

fn lease(d: &Arc<Daemon>, task: TaskId, account: &str) -> mason_daemon::sched::Lease {
    d.broker
        .acquire(
            task,
            &format!("#{}", task.0),
            mason_scheduler::Rank::new(false, 1, 0, task.0, task.0, false),
            mason_scheduler::Needs::of(&[(&mason_daemon::sched::llm_resource(account), 1)]),
            &|| true,
            &mut |_| {},
        )
        .expect("a lease")
}

fn serving(d: &Arc<Daemon>, account: &str) -> Vec<u64> {
    let w = d.world().unwrap();
    Ctx::new(d, &w)
        .usage()
        .providers
        .into_iter()
        .find(|p| p.name == account)
        .unwrap()
        .serving
        .iter()
        .map(|t| t.task)
        .collect()
}

#[test]
fn each_account_lists_its_own_tasks_and_rows_carry_the_account() {
    let (s, d) = daemon();
    let a = idle_task(&d, "first");
    let b = idle_task(&d, "second");
    // The proxy chose `sub` for the second task; the first has only its project's pin.
    let dir = s.data_dir.join("task-accounts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(b.0.to_string()), "sub").unwrap();

    assert!(serving(&d, "sub").is_empty() && serving(&d, "prepaid").is_empty());
    let la = lease(&d, a, "prepaid");
    let lb = lease(&d, b, "sub");
    assert_eq!(serving(&d, "prepaid"), vec![a.0]);
    assert_eq!(serving(&d, "sub"), vec![b.0]);

    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    let sub = ctx
        .usage()
        .providers
        .into_iter()
        .find(|p| p.name == "sub")
        .unwrap();
    assert_eq!(sub.serving[0].title, "second");
    assert_eq!(sub.serving[0].project, "scratch");
    assert!(!sub.serving[0].waiting && sub.serving[0].since_ms > 0);
    assert_eq!(
        ctx.row(&w.tasks[&a]).account,
        "prepaid",
        "the project's pin"
    );
    assert_eq!(ctx.row(&w.tasks[&b]).account, "sub", "the proxy's choice");

    drop(la);
    assert!(serving(&d, "prepaid").is_empty());
    assert_eq!(serving(&d, "sub"), vec![b.0]);
    drop(lb);
    assert!(serving(&d, "sub").is_empty());
}
