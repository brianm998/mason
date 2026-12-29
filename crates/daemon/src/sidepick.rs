// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4593: which account a side session (conflict resolution, trust review, blame, health,
//! challenger, refine, critic, validation, diagnosis, triage, release notes) runs on.
//!
//! The account used today (the project's, or the task's recorded one) stays while it accepts.
//! When it is held, the provider proxy is asked under the project's own rules (pin, accounts,
//! agents, policy, routing, pacing). A session that ends in a limit holds its account and is
//! started once more on another one. When nothing accepts, the project comes back unchanged, so
//! the caller's gate defers, waits or tells the owner as before.

use crate::config::{ProjectCfg, Provider};
use crate::providers::Account;
use crate::proxy::{AccountState, Request};
use crate::Daemon;
use mason_adapters::runner::HoldReason;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The account for a session that today runs on `today`, or `None` when no account accepts.
/// `today` accepts while it is not held and, for a read-only request, its adapter can run
/// read-only; an account that is not registered has no adapter to judge.
fn choose(
    today: &str,
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
    read_only_ok: &dyn Fn(Provider) -> bool,
) -> Option<String> {
    let fits = |a: &Account| !req.read_only || read_only_ok(a.adapter);
    let held = states.get(today).is_some_and(|s| s.held.is_some());
    if !held && accounts.iter().find(|a| a.name == today).is_none_or(fits) {
        return Some(today.to_string());
    }
    let rest: Vec<Account> = accounts.iter().filter(|a| fits(a)).cloned().collect();
    crate::proxy::select(&rest, states, req)
        .account()
        .map(String::from)
}

/// Is the account held for a side session now?
pub(crate) fn held(d: &Daemon, account: &str) -> bool {
    crate::holds::side_held_at(d, account, crate::daemon::now_ms()).is_some()
}

/// `project` with the account a side session of it should run on now set as its account.
/// Unchanged when the account accepts, or when no other one does.
pub(crate) fn pick(d: &Daemon, project: &ProjectCfg, read_only: bool) -> ProjectCfg {
    let mut out = project.clone();
    // The usual case, answered without reading every account's state.
    let open = d
        .accounts
        .iter()
        .find(|a| a.name == project.account)
        .is_none_or(|a| !read_only || crate::adapter_registry::can_read_only(a.adapter));
    if open && !held(d, &project.account) {
        return out;
    }
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return out;
    };
    let agent = project.agent();
    let routing = d.llm_routing_for(pid);
    let req = Request {
        step: String::new(),
        read_only,
        min_tier: None,
        resume_on: None,
        adapters: crate::agentbin::startable(d, pid, agent.adapters()),
        prefer: agent.preferred,
        pin: agent.account,
        allowed: agent.accounts,
        policy: d.llm_policy_for(pid),
        routing,
        starts: d.recent_start_counts(),
    };
    let states = d.side_states(routing != crate::proxy::Routing::PreferredAlways);
    if let Some(account) = choose(
        &project.account,
        &d.accounts,
        &states,
        &req,
        &crate::adapter_registry::can_read_only,
    ) {
        out.account = account;
    }
    out
}

/// [`pick`] for a kind that waits (validation): while no account accepts, look again, until one
/// does or the task's budget is reached.
pub(crate) fn pick_waiting(
    d: &Daemon,
    project: &ProjectCfg,
    read_only: bool,
    task: u64,
) -> ProjectCfg {
    loop {
        let p = pick(d, project, read_only);
        if !held(d, &p.account)
            || crate::task_budget::over(d, mason_core::TaskId(task)).is_some()
            || d.is_shutting_down()
        {
            return p;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Run a side session on the chosen account. `session` gets the project with that account and a
/// suffix for the session's keys (empty the first time), and says why the provider refused it,
/// if it did. A refusal holds the account, and the session is started once more, from the start,
/// when another account accepts.
pub(crate) fn run<T>(
    d: &Daemon,
    project: &ProjectCfg,
    read_only: bool,
    task: u64,
    session: impl FnMut(&ProjectCfg, &str) -> (T, Option<HoldReason>),
) -> T {
    run_from(
        d,
        project,
        pick(d, project, read_only),
        read_only,
        task,
        session,
    )
}

/// [`run`] when the first account is already chosen.
pub(crate) fn run_from<T>(
    d: &Daemon,
    project: &ProjectCfg,
    first: ProjectCfg,
    read_only: bool,
    task: u64,
    mut session: impl FnMut(&ProjectCfg, &str) -> (T, Option<HoldReason>),
) -> T {
    let (out, refused) = session(&first, "");
    let Some(reason) = refused else {
        return out;
    };
    crate::holds::observe_end(d, &first.account, task, &reason);
    let next = pick(d, project, read_only);
    if next.account == first.account || held(d, &next.account) {
        return out;
    }
    tracing::info!(
        task,
        from = %first.account,
        to = %next.account,
        "a side session was refused; starting it once more on another account"
    );
    let (out, refused) = session(&next, "b");
    if let Some(reason) = refused {
        crate::holds::observe_end(d, &next.account, task, &reason);
    }
    out
}

/// The account's own model (a local or node-hosted model's), which stands for the tier
/// mapping's.
pub(crate) fn account_model(d: &Daemon, account: &str) -> Option<String> {
    let a = d.accounts.iter().find(|a| a.name == account)?;
    if a.model.is_some() {
        return a.model.clone();
    }
    if !a.is_node_model() {
        return None;
    }
    crate::localmodel::place(d, a)
        .and_then(|p| p.ok())
        .map(|p| p.model)
}

/// What a worktree and its git state looked like before a session that writes, so the session
/// can be run again from the same place (a conflicted merge included).
pub(crate) struct Snapshot {
    head: String,
    /// The index and the merge's state files, `None` where there was none.
    state: Vec<(PathBuf, Option<Vec<u8>>)>,
    /// Every path git reported as changed or untracked, with its content (`None`: deleted).
    files: BTreeMap<String, Option<Vec<u8>>>,
}

fn dirty(wt: &Path) -> Option<Vec<String>> {
    let out = mason_landing::git::run_bytes(
        wt,
        &[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )
    .ok()?;
    Some(
        out.split(|b| *b == 0)
            .filter(|e| e.len() > 3)
            .map(|e| String::from_utf8_lossy(&e[3..]).into_owned())
            .collect(),
    )
}

impl Snapshot {
    pub(crate) fn take(wt: &Path) -> Option<Snapshot> {
        let git = |args: &[&str]| mason_landing::git::run(wt, args).ok();
        let head = git(&["rev-parse", "HEAD"])?;
        let files = dirty(wt)?
            .into_iter()
            .map(|p| {
                let body = std::fs::read(wt.join(&p)).ok();
                (p, body)
            })
            .collect();
        let state = ["index", "MERGE_HEAD", "MERGE_MSG", "MERGE_MODE"]
            .iter()
            .map(|name| {
                let path = wt.join(git(&["rev-parse", "--git-path", name])?);
                let body = std::fs::read(&path).ok();
                Some((path, body))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Snapshot { head, state, files })
    }

    /// Put the worktree back; `false` when it could not be done.
    pub(crate) fn restore(&self, wt: &Path) -> bool {
        let git = |args: &[&str]| mason_landing::git::run(wt, args);
        if git(&["rev-parse", "HEAD"]).ok().as_ref() != Some(&self.head)
            && git(&["reset", "--soft", "--quiet", &self.head]).is_err()
        {
            return false;
        }
        for (path, body) in &self.state {
            let done = match body {
                Some(b) => std::fs::write(path, b).is_ok(),
                None => !path.exists() || std::fs::remove_file(path).is_ok(),
            };
            if !done {
                return false;
            }
        }
        let Some(now) = dirty(wt) else {
            return false;
        };
        for p in now.iter().filter(|p| !self.files.contains_key(*p)) {
            // Clean before: the index has it, or the session made it.
            if git(&["checkout-index", "-f", "--", p]).is_err() {
                let _ = std::fs::remove_file(wt.join(p));
            }
        }
        for (p, body) in &self.files {
            let path = wt.join(p);
            match body {
                Some(b) => {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if std::fs::write(&path, b).is_err() {
                        return false;
                    }
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str, adapter: Provider) -> Account {
        let mut a = crate::providers::default_accounts().remove(0);
        a.name = name.into();
        a.adapter = adapter;
        a
    }

    fn states(held: &[&str]) -> BTreeMap<String, AccountState> {
        ["first", "second", "third"]
            .iter()
            .map(|n| {
                let st = AccountState {
                    held: held.contains(n).then(|| "at its limit".to_string()),
                    free: 1,
                    ..Default::default()
                };
                (n.to_string(), st)
            })
            .collect()
    }

    #[test]
    fn the_helper_keeps_todays_account_while_it_accepts() {
        let c = Provider::default();
        let accounts = [
            account("first", c),
            account("second", c),
            account("third", c),
        ];
        let req = Request::default();
        let ok = |_| true;
        let pick = |today, held: &[&str]| choose(today, &accounts, &states(held), &req, &ok);
        // Not the proxy's first choice, but the one in use: it stays.
        assert_eq!(pick("third", &[]).as_deref(), Some("third"));
        assert_eq!(pick("third", &["third"]).as_deref(), Some("first"));
        assert_eq!(
            pick("third", &["first", "third"]).as_deref(),
            Some("second")
        );
        assert_eq!(pick("third", &["first", "second", "third"]), None);
    }

    #[test]
    fn the_helper_skips_an_adapter_that_cannot_run_read_only() {
        let claude = Provider::default();
        let other = Provider::Codex;
        let accounts = [account("first", other), account("second", claude)];
        let ok = |p: Provider| p == claude;
        let mut req = Request {
            adapters: vec![other, claude],
            read_only: true,
            ..Default::default()
        };
        for today in ["first", "second"] {
            let got = choose(today, &accounts, &states(&[]), &req, &ok);
            assert_eq!(got.as_deref(), Some("second"), "{today}");
        }
        req.read_only = false;
        let got = choose("first", &accounts, &states(&[]), &req, &ok);
        assert_eq!(got.as_deref(), Some("first"));
    }
}
