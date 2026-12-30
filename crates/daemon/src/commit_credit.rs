// SPDX-License-Identifier: GPL-3.0-or-later

//! Every commit an agent makes ends with a line naming the model that wrote it (task 4741,
//! decision 4413). The adapters tell the session the line; this is the check of the result:
//! a refusal at `submit_change`, and for the sessions MASON cannot send back (the batch fix
//! agent and the conflict resolver) the line added to the session's own commits.

use crate::adapter_registry::CreditSource;
use crate::attempts::Ran;
use crate::config::ProjectCfg;
use crate::providers::Account;
use crate::Daemon;
use mason_adapter_api::credit::{self, Commit, Credit, Wanted};
use mason_landing::git;
use mason_store::LaunchRow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Is `a` a local model, whose commits the vendor's own line would credit wrongly?
fn local(a: &Account) -> bool {
    a.server.is_some() || a.endpoint.is_some() || a.node.is_some()
}

/// The line `a` signs with: its own `co_author`, else the vendor's email with `model`, else
/// with the CLI's bare name. `None` for an account that must name one and does not.
pub(crate) fn line_of(a: &Account, model: Option<&str>) -> Option<Credit> {
    if let Some(c) = &a.co_author {
        return Some(c.clone());
    }
    let (email, bare) = match crate::adapter_registry::desc(a.adapter).credit {
        CreditSource::Cli { email, bare } | CreditSource::Told { email, bare } if !local(a) => {
            (email, bare)
        }
        _ => return None,
    };
    model
        .and_then(|m| Credit::new(m, email).ok())
        .or_else(|| Credit::new(bare, email).ok())
}

/// The trailers that count for a commit of a session on `current`, a task that `worked`
/// accounts have also run sessions of. A local model's commit counts only with a line an
/// account names: never with a vendor's.
pub(crate) fn wanted(current: &Account, worked: &[&Account], model_known: bool) -> Vec<Wanted> {
    let mut out = vec![];
    for a in std::iter::once(current).chain(worked.iter().copied()) {
        if let Some(c) = &a.co_author {
            out.push(Wanted::Exact(c.clone()));
        }
        if local(current) || local(a) {
            continue;
        }
        if let CreditSource::Cli { email, bare } | CreditSource::Told { email, bare } =
            crate::adapter_registry::desc(a.adapter).credit
        {
            out.push(Wanted::Vendor {
                email,
                bare,
                model_known,
            });
        }
    }
    out
}

fn credited(c: &Commit, wanted: &[Wanted]) -> bool {
    c.credits
        .iter()
        .any(|x| wanted.iter().any(|w| w.accepts(x)))
}

/// `s` as one word of a shell command.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Keeps a second identical line from being added.
const AMEND: &str = "git -c trailer.ifexists=addIfDifferent commit --amend --no-edit --trailer";

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(12)]
}

fn named(commits: &[&Commit]) -> String {
    commits
        .iter()
        .map(|c| format!("{} {:?}", short(&c.hash), c.subject))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Where a note about commits left as they are goes.
type Note = Box<dyn Fn(&str) + Send + Sync>;

/// The commits MASON's own command and test steps made on the task's branch, one hash a line.
const OWN: &str = "credit-own";

/// Held while a step's command runs in the task's worktree: the commits made meanwhile are no
/// agent's, so no later session answers for them. The tip they started at is kept in the task's
/// folder, so a daemon that restarts under a running command still knows it.
pub(crate) struct OwnCommits {
    wt: PathBuf,
    dir: PathBuf,
    before: Option<String>,
}

impl OwnCommits {
    pub fn watch(wt: &Path, task_dir: &Path, run: u64) -> OwnCommits {
        let kept = task_dir.join(format!("credit-before-r{run}"));
        let before = std::fs::read_to_string(&kept).ok().or_else(|| {
            let head = git::rev_parse(wt, "HEAD").ok()?;
            if let Err(e) = std::fs::write(&kept, &head) {
                tracing::warn!("the command's starting tip could not be kept: {e}");
            }
            Some(head)
        });
        OwnCommits {
            wt: wt.to_path_buf(),
            dir: task_dir.to_path_buf(),
            before: before.map(|s| s.trim().to_string()),
        }
    }
}

impl Drop for OwnCommits {
    fn drop(&mut self) {
        use std::io::Write;
        let Some(before) = &self.before else { return };
        let Ok(made) = git::run(&self.wt, &["rev-list", &format!("{before}..HEAD")]) else {
            return;
        };
        if made.trim().is_empty() {
            return;
        }
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(OWN))
            .and_then(|mut f| writeln!(f, "{}", made.trim()));
        if let Err(e) = written {
            tracing::warn!("the command's commits could not be noted: {e}");
        }
    }
}

/// The check of one develop or repair session's commits.
pub(crate) struct Check {
    pub wt: PathBuf,
    pub base_ref: String,
    /// Holds the branch tip the commits already looked at end at. Written when the first
    /// session of the branch starts, moved forward by each check that passes, so a later
    /// session answers for what an earlier one committed and never submitted. MASON's own
    /// commits since then are listed beside it ([`OwnCommits`]).
    pub start: PathBuf,
    pub wanted: Box<dyn Fn() -> Vec<Wanted> + Send + Sync>,
    /// The line a refusal gives.
    pub line: Box<dyn Fn() -> Credit + Send + Sync>,
    /// Records commits left as they are.
    pub note: Note,
}

impl Check {
    /// Remember the tip a session starts from, unless an earlier one's is still unchecked.
    pub fn begin(&self) {
        if self.start.is_file() {
            return;
        }
        if let Ok(head) = git::rev_parse(&self.wt, "HEAD") {
            if let Err(e) = std::fs::write(&self.start, head) {
                tracing::warn!("the session's starting tip could not be kept: {e}");
            }
        }
    }

    /// The refusal of a submission whose head is HEAD, or `None` when it may go on.
    pub fn problem(&self) -> Option<String> {
        let head = git::rev_parse(&self.wt, "HEAD").ok()?;
        let start = std::fs::read_to_string(&self.start)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| git::rev_parse(&self.wt, s).is_ok());
        let not_start = start.map(|s| format!("^{s}"));
        let not_base = format!("^{}", self.base_ref);
        let mut args = vec!["log", "--no-merges", credit::LOG_FORMAT, "HEAD", &not_base];
        if let Some(s) = &not_start {
            args.push(s);
        }
        let out = match git::run(&self.wt, &args) {
            Ok(o) => o,
            Err(e) => return Some(format!("the commit messages could not be read: {e}")),
        };
        let own = std::fs::read_to_string(self.start.with_file_name(OWN)).unwrap_or_default();
        let mut all = credit::parse_log(&out);
        all.retain(|c| !own.lines().any(|h| h == c.hash));
        let wanted = (self.wanted)();
        // Newest first, as git lists them.
        let bad: Vec<&Commit> = all.iter().filter(|c| !credited(c, &wanted)).collect();
        let Some(oldest) = bad.last() else {
            let _ = std::fs::write(&self.start, &head);
            return None;
        };
        let line = (self.line)().line();
        let amend = format!("{AMEND} {}", quoted(&line));
        let tip_bad = bad.iter().any(|c| c.hash == head);
        let only_tip = tip_bad && bad.len() == 1;
        let merged = !only_tip
            && git::run(
                &self.wt,
                &["rev-list", "--merges", &format!("{}..HEAD", oldest.hash)],
            )
            .map_or(true, |m| !m.trim().is_empty());
        let (ask, command): (Vec<&Commit>, String) = if only_tip {
            (bad.clone(), amend)
        } else if !merged {
            (
                bad.clone(),
                format!(
                    "git rebase --exec {} {}~1",
                    quoted(&amend),
                    short(&oldest.hash)
                ),
            )
        } else {
            // Rebuilding a resolved merge is a worse risk than a missing line.
            let (tip, rest): (Vec<&Commit>, Vec<&Commit>) =
                bad.iter().copied().partition(|c| c.hash == head);
            if !rest.is_empty() {
                (self.note)(&format!(
                    "commits left without their model's co-author line, since a merge lies \
                     after them: {}",
                    named(&rest)
                ));
            }
            if tip.is_empty() {
                let _ = std::fs::write(&self.start, &head);
                return None;
            }
            (tip, amend)
        };
        Some(format!(
            "these commits do not credit the model that wrote them: {}. Each commit message \
             ends with the line `{line}`. Run `{command}` and submit the new head",
            named(&ask)
        ))
    }
}

/// The model the session being checked named itself: that of its attempt in a round of two
/// (`ran`), else that of the run's newest launch. `None` while it named none. A model that was
/// only asked for is not one: the adapter may have dropped it, and then told the session the
/// CLI's bare name (task 4793, decision 4521).
fn reported(ran: &Ran, launches: &[LaunchRow]) -> Option<String> {
    let said = if ran.account.is_empty() {
        launches.last().map(|l| l.reported_model.as_str())
    } else {
        Some(ran.reported.as_str())
    };
    said.filter(|m| !m.is_empty()).map(str::to_string)
}

/// The accounts that have run a session of `task`.
fn worked_on(d: &Daemon, task: u64) -> Vec<&'static Account> {
    let mut names: Vec<String> = d
        .store
        .usage_runs_of_task(task)
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.account)
        .collect();
    names.sort();
    names.dedup();
    d.accounts
        .get()
        .iter()
        .filter(|a| names.contains(&a.name))
        .collect()
}

/// The check of the sessions of `task`'s run `run` on the project's account, or `None` when
/// the project wants no such lines. `ran` is what this attempt's sessions ran on.
#[allow(clippy::too_many_arguments)]
pub(crate) fn for_task(
    d: &std::sync::Arc<Daemon>,
    project: &ProjectCfg,
    wt: &Path,
    task: u64,
    run: u64,
    task_dir: &Path,
    ran: Arc<Mutex<Ran>>,
    note: Note,
) -> Option<Check> {
    if project.agent().commit_credit_off {
        return None;
    }
    let account = d
        .accounts
        .get()
        .iter()
        .find(|a| a.name == project.account)?;
    let model = {
        let d = d.clone();
        move || {
            let ran = ran.lock().unwrap_or_else(|e| e.into_inner()).clone();
            reported(&ran, &d.store.launches(run).unwrap_or_default())
        }
    };
    let (d, known) = (d.clone(), model.clone());
    Some(Check {
        wt: wt.to_path_buf(),
        base_ref: project.base_ref(),
        start: task_dir.join("credit-start"),
        wanted: Box::new(move || wanted(account, &worked_on(&d, task), known().is_some())),
        line: Box::new(move || {
            line_of(account, model().as_deref())
                .or_else(|| Credit::new("Model name", "noreply@vendor.example").ok())
                .expect("a fixed credit is valid")
        }),
        note,
    })
}

/// Git in `wt` with `env`, its stdout.
fn git_env(wt: &Path, args: &[&str], env: &[(&str, &str)]) -> Option<String> {
    let mut c = git::command_in(wt);
    c.args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Add `line` to each commit a session made after `before` that names no one `wanted`
/// accepts. The commits are rebuilt over the same trees, so nothing can conflict and merges
/// stay as they are; only the branch's own (first-parent) commits are touched. A failure
/// leaves the branch as the session left it: a repair is never thrown away for a line.
pub(crate) fn add_missing(wt: &Path, before: &str, line: &Credit, wanted: &[Wanted]) {
    let range = format!("{before}..HEAD");
    if !git::is_ancestor(wt, before, "HEAD") {
        return;
    }
    let Ok(list) = git::run(wt, &["rev-list", "--first-parent", "--reverse", &range]) else {
        return;
    };
    let mut moved: Option<(String, String)> = None;
    for hash in list.lines() {
        let format = "%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd%x00%T%x00%P%x00%B";
        let Some(raw) = git_env(
            wt,
            &[
                "log",
                "-1",
                "--date=raw",
                &format!("--format={format}"),
                hash,
            ],
            &[],
        ) else {
            return;
        };
        let f: Vec<&str> = raw.splitn(9, '\0').collect();
        let [an, ae, ad, cn, ce, cd, tree, parents, message] = f[..] else {
            return;
        };
        let has = git::run(wt, &["log", "-1", credit::LOG_FORMAT, hash])
            .ok()
            .and_then(|o| credit::parse_log(&o).pop())
            .is_some_and(|c| credited(&c, wanted));
        let parents: Vec<&str> = parents
            .split_whitespace()
            .map(|p| match &moved {
                Some((old, new)) if old == p => new.as_str(),
                _ => p,
            })
            .collect();
        let rebuilt = moved
            .as_ref()
            .is_some_and(|(_, new)| parents.contains(&new.as_str()));
        if has && !rebuilt {
            continue;
        }
        let file = std::env::temp_dir().join(format!("mason-credit-msg-{hash}"));
        if std::fs::write(&file, message.trim_end().to_string() + "\n").is_err() {
            return;
        }
        let path = file.display().to_string();
        let message = if has {
            std::fs::read_to_string(&file).ok()
        } else {
            git_env(
                wt,
                &[
                    "-c",
                    "trailer.ifexists=addIfDifferent",
                    "interpret-trailers",
                    "--trailer",
                    &line.line(),
                    &path,
                ],
                &[],
            )
        };
        let Some(message) = message else { return };
        if std::fs::write(&file, message).is_err() {
            return;
        }
        let mut args = vec!["commit-tree", tree, "-F", &path];
        for p in &parents {
            args.extend(["-p", p]);
        }
        let new = git_env(
            wt,
            &args,
            &[
                ("GIT_AUTHOR_NAME", an),
                ("GIT_AUTHOR_EMAIL", ae),
                ("GIT_AUTHOR_DATE", ad),
                ("GIT_COMMITTER_NAME", cn),
                ("GIT_COMMITTER_EMAIL", ce),
                ("GIT_COMMITTER_DATE", cd),
            ],
        );
        let _ = std::fs::remove_file(&file);
        let Some(new) = new else { return };
        moved = Some((hash.to_string(), new.trim().to_string()));
    }
    if let Some((old, new)) = moved {
        // The trees are the same, so only the branch moves.
        if let Err(e) = git::run(wt, &["update-ref", "HEAD", &new, &old]) {
            tracing::warn!("the co-author line could not be added: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn g(dir: &Path, args: &[&str]) -> String {
        git::run(dir, args).unwrap_or_else(|e| panic!("{e}"))
    }

    fn commit(dir: &Path, file: &str, message: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        g(dir, &["add", "-A"]);
        g(dir, &["commit", "-qm", message]);
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        g(d.path(), &["init", "-q", "-b", "main"]);
        g(d.path(), &["config", "user.name", "t"]);
        g(d.path(), &["config", "user.email", "t@t"]);
        commit(d.path(), "a", "init");
        g(d.path(), &["checkout", "-qb", "task"]);
        d
    }

    fn check(dir: &Path, notes: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> Check {
        let line = Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        let want = line.clone();
        Check {
            wt: dir.to_path_buf(),
            base_ref: "main".into(),
            start: dir.join(".git/credit-start"),
            wanted: Box::new(move || vec![Wanted::Exact(want.clone())]),
            line: Box::new(move || line.clone()),
            note: Box::new(move |t| notes.lock().unwrap().push(t.to_string())),
        }
    }

    /// The command of a refusal, run as the agent would.
    fn obey(dir: &Path, refusal: &str) {
        let command = refusal
            .split("Run `")
            .nth(1)
            .and_then(|r| r.split("` and submit").next())
            .unwrap();
        let st = Command::new("sh")
            .args(["-c", command])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(st.status.success(), "{command}: {st:?}");
    }

    #[test]
    fn several_commits_are_put_right_by_the_command_given() {
        let d = repo();
        let p = d.path();
        let c = check(p, Default::default());
        c.begin();
        commit(p, "b", "one");
        commit(p, "c", "two");
        let refusal = c.problem().unwrap();
        assert!(refusal.contains("git rebase --exec"), "{refusal}");
        assert!(
            refusal.contains("\"one\"") && refusal.contains("\"two\""),
            "{refusal}"
        );
        obey(p, &refusal);
        assert_eq!(c.problem(), None);
    }

    #[test]
    fn below_a_merge_only_the_tip_is_asked_for_and_the_rest_is_noted() {
        let d = repo();
        let p = d.path();
        let notes: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let c = check(p, notes.clone());
        c.begin();
        commit(p, "b", "below");
        g(p, &["checkout", "-q", "main"]);
        commit(p, "m", "base moves");
        g(p, &["checkout", "-q", "task"]);
        g(p, &["merge", "-q", "--no-edit", "main"]);
        commit(p, "c", "tip");
        let refusal = c.problem().unwrap();
        assert!(refusal.contains("commit --amend"), "{refusal}");
        assert!(!refusal.contains("\"below\""), "{refusal}");
        assert!(notes.lock().unwrap()[0].contains("\"below\""));
        obey(p, &refusal);
        assert_eq!(c.problem(), None);
    }

    #[test]
    fn a_repair_sessions_commits_get_the_line_over_the_same_trees() {
        let d = repo();
        let p = d.path();
        let before = g(p, &["rev-parse", "HEAD"]);
        commit(p, "b", "one");
        commit(p, "c", "two\n\nSigned-off-by: t <t@t>");
        let tree = g(p, &["rev-parse", "HEAD^{tree}"]);
        let line = Credit::parse("Qwen4 <noreply@qwen.ai>").unwrap();
        add_missing(p, &before, &line, &[Wanted::Exact(line.clone())]);
        assert_eq!(g(p, &["rev-parse", "HEAD^{tree}"]), tree);
        let log = g(p, &["log", credit::LOG_FORMAT, &format!("{before}..HEAD")]);
        let commits = credit::parse_log(&log);
        assert_eq!(commits.len(), 2);
        assert!(commits.iter().all(|c| c.credits == [line.clone()]), "{log}");
        assert!(g(p, &["log", "-1", "--format=%B"]).contains("Signed-off-by: t <t@t>"));
        let head = g(p, &["rev-parse", "HEAD"]);
        add_missing(p, &before, &line, &[Wanted::Exact(line.clone())]);
        assert_eq!(g(p, &["rev-parse", "HEAD"]), head, "nothing is added twice");
    }

    #[test]
    fn only_a_model_the_session_named_counts_as_known() {
        let accounts = crate::providers::parse_providers(
            "[provider.codex]\nadapter=\"codex\"\nbilling=\"subscription\"\n",
        )
        .unwrap();
        let bare = Credit::parse("Codex <noreply@openai.com>").unwrap();
        let takes_bare = |m: Option<String>| {
            wanted(&accounts[0], &[], m.is_some())
                .iter()
                .any(|w| w.accepts(&bare))
        };
        let row = |model: &str, said: &str| LaunchRow {
            model: model.into(),
            reported_model: said.into(),
            ..Default::default()
        };
        let none = Ran::default();
        // Asked for, and named by an earlier session only: neither is this session's.
        let rows = [row("sonnet", "sonnet"), row("gpt-asked", "")];
        assert_eq!(reported(&none, &rows), None);
        assert!(takes_bare(reported(&none, &rows)));
        let rows = [row("gpt-asked", "gpt-ran")];
        assert_eq!(reported(&none, &rows).as_deref(), Some("gpt-ran"));
        assert!(!takes_bare(reported(&none, &rows)));
        // In a round of two the newest launch may be the other attempt's.
        let mine = Ran {
            account: "codex".into(),
            asked: "gpt-asked".into(),
            ..Default::default()
        };
        assert_eq!(reported(&mine, &rows), None);
    }

    #[test]
    fn a_local_session_is_never_satisfied_by_a_vendors_line() {
        let accounts = crate::providers::parse_providers(
            "[provider.local]\nadapter=\"claude\"\nbilling=\"free\"\nendpoint=\"http://h:1\"\n\
             co_author=\"Qwen4 <noreply@qwen.ai>\"\n[provider.max]\nadapter=\"claude\"\n\
             billing=\"subscription\"\n",
        )
        .unwrap();
        let (local, max) = (&accounts[0], &accounts[1]);
        let claude = Credit::parse("claude-x <noreply@anthropic.com>").unwrap();
        let takes = |w: Vec<Wanted>| w.iter().any(|w| w.accepts(&claude));
        assert!(!takes(wanted(local, &[local, max], true)));
        assert!(takes(wanted(max, &[local, max], true)));
    }
}
