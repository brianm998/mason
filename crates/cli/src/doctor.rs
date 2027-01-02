// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason doctor` (basic): check the machine and each project's configuration
//! and say what is wrong, in plain words. Never changes anything.

use mason_daemon::config::{load_projects, ProjectCfg};
use mason_landing::git;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// Worth knowing, not wrong: never counts as a failure.
    Note,
    Warn,
    Fail,
}

#[derive(Debug)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

fn ok(t: impl Into<String>) -> Finding {
    Finding {
        level: Level::Ok,
        text: t.into(),
    }
}
fn note(t: impl Into<String>) -> Finding {
    Finding {
        level: Level::Note,
        text: t.into(),
    }
}
fn warn(t: impl Into<String>) -> Finding {
    Finding {
        level: Level::Warn,
        text: t.into(),
    }
}
fn fail(t: impl Into<String>) -> Finding {
    Finding {
        level: Level::Fail,
        text: t.into(),
    }
}

/// Is the `mason` found first on PATH this program? Another tool's `mason` (Dart's, for one)
/// would answer `mason task add` with something else entirely, so say which it is and how to
/// choose. The identity is asked of the binary itself, never guessed from its path.
pub fn check_path_command(out: &mut Vec<Finding>) {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|e| e.canonicalize().ok());
    let Some(found) = on_path("mason") else {
        out.push(warn("`mason` is not on PATH, so typing `mason` finds nothing. Add this program's folder to PATH, or reinstall from a package (see docs/install.md)"));
        return;
    };
    if found.canonicalize().ok() == exe {
        out.push(ok(format!(
            "`mason` on PATH is this program ({})",
            found.display()
        )));
        return;
    }
    let help = std::process::Command::new(&found)
        .arg("--help")
        .output()
        .ok();
    let first = help
        .as_ref()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        })
        .unwrap_or_default();
    if first.starts_with("mason: command-line client for the MASON pipeline") {
        out.push(warn(format!("another copy of mason-pipeline is first on PATH: {}. This one is {}; put the one you want first on PATH", found.display(), exe.map(|e| e.display().to_string()).unwrap_or_default())));
    } else {
        out.push(warn(format!(
            "the `mason` on PATH ({}) is not mason-pipeline{}. Typing `mason` runs that one. Either put {} before it on PATH, or call this one by its full path or an alias (`alias mason-pipeline=...`); for Dart's, `dart pub global deactivate mason_cli` removes it",
            found.display(),
            if first.is_empty() { String::new() } else { format!(" (it says: {first:?})") },
            exe.and_then(|e| e.parent().map(|p| p.display().to_string())).unwrap_or_default()
        )));
    }
}

/// Is some launchd agent (or systemd user unit) running `mason-watchdog.sh`? Only a note when
/// not: the watchdog is optional, but it is the one thing that can say the daemon is dead.
pub fn check_watchdog(dirs: &[PathBuf], out: &mut Vec<Finding>) {
    let found = dirs.iter().any(|d| {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("mason-watchdog.sh"))
            })
    });
    if found {
        out.push(ok("the watchdog (mason-watchdog.sh) is installed"));
    } else {
        out.push(note("the watchdog is not installed: if masond dies or hangs with no monitor open, nobody is told. See \"The watchdog\" in docs/self-hosting.md"));
    }
}

/// The shell project commands run under (`sh`; on Windows, Git Bash). Missing on Windows is a
/// failure: no step, hook or push can run without it.
pub fn check_shell(found: Result<String, String>, out: &mut Vec<Finding>) {
    match found {
        Ok(t) => out.push(ok(t)),
        Err(e) => out.push(fail(e)),
    }
}

/// The `llvm-tools` rustup component, which the coverage map of the daemon's `it` tests needs
/// (#780). Without it a map cannot be made on this machine: say so instead of the job skipping
/// in silence. With remote runs on, GitHub makes the map and this machine does not need it.
pub fn check_llvm_tools(found: bool, out: &mut Vec<Finding>) {
    if found {
        out.push(ok(
            "llvm-tools is installed (the coverage map can be made here)",
        ));
    } else {
        out.push(note(
            "the llvm-tools component is not installed, so the coverage map that picks which \
             integration-test modules a change reaches cannot be made on this machine \
             (`rustup component add llvm-tools`); a project with [remote_runs] has GitHub make \
             it, otherwise selection stays on the name scan",
        ));
    }
}

/// Is there a unit written by `mason service install`?
pub fn check_service(dirs: &[PathBuf], out: &mut Vec<Finding>) {
    let found = dirs.iter().find_map(|d| {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n == crate::service::UNIT || n.starts_with(crate::service::LABEL)
                }) && crate::service::is_ours(p)
            })
    });
    match found {
        Some(p) => out.push(ok(format!("masond runs as a service (unit {} written by `mason service install`)", p.display()))),
        None => out.push(note("masond is not installed as a service: `mason service install` makes it start at login and restart if it dies")),
    }
}

fn watchdog_dirs() -> Vec<PathBuf> {
    let Some(h) = std::env::var_os("HOME").map(PathBuf::from) else {
        return vec![];
    };
    vec![
        h.join("Library/LaunchAgents"),
        h.join(".config/systemd/user"),
    ]
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(name))
            .find(|c| c.is_file())
    })
}

/// A short step host id: what every install must have room for.
const SHORT_HOST_ID: &str = "t999999r999999-99";

/// A long step host id: a check's build, run again on a fresh host. Suite names are the
/// project's own, so longer ids are possible; their socket is no longer than this one's.
const LONG_HOST_ID: &str = "t999999r999999-check-cargo-workspace-build99-host1";

/// The socket path of the step host `id` under `data_dir`.
fn host_socket_len(data_dir: &Path, id: &str) -> usize {
    mason_step_host::host::sock_path(&data_dir.join("h").join(id))
        .as_os_str()
        .len()
}

/// Which volume `store.db` is on, and a note when it shares the data directory's external disk.
fn check_store_volume(data_dir: &Path, config_dir: &Path, out: &mut Vec<Finding>) {
    let dir = match mason_daemon::config::load_store_dir(config_dir) {
        Ok(Some(d)) => d,
        Ok(None) => data_dir.to_path_buf(),
        Err(e) => {
            out.push(fail(e));
            return;
        }
    };
    let db = dir.join("store.db");
    // Before the first start the database may not exist yet: ask about the directory.
    let probe = if db.exists() { db.clone() } else { dir.clone() };
    let vol = mason_daemon::store_move::volume_of(&probe).unwrap_or_else(|| "unknown".into());
    out.push(ok(format!("store {} is on volume {vol}", db.display())));
    if vol.starts_with("/Volumes/") {
        out.push(warn(format!(
            "the store is on the external volume {vol}: set\n    [store]\n    dir = \"<a folder on the system disk>\"\n  in {}/daemon.toml and restart masond to move it",
            config_dir.display()
        )));
    }
}

/// What Spotlight answered when asked how many of the daemon's own files under `data_dir` it
/// holds: `mdfind -count`'s output, or `None` when it gave no answer.
fn spotlight_finding(data_dir: &Path, answer: Option<&str>) -> Finding {
    let dir = data_dir.display();
    match answer.and_then(|a| a.trim().parse::<u64>().ok()) {
        Some(0) => ok(format!("Spotlight does not index the data directory {dir}")),
        Some(_) => warn(format!(
            "Spotlight indexes the data directory {dir}, so it reads every worktree and log written there: add the folder under System Settings > Spotlight > Search Privacy"
        )),
        None => note(format!(
            "could not ask Spotlight whether it indexes the data directory {dir}"
        )),
    }
}

/// Ask Spotlight about the data directory (macOS). By the names of files the daemon writes
/// there: a query that matches every file takes half a minute on a large folder.
fn check_spotlight(data_dir: &Path, out: &mut Vec<Finding>) {
    // Before the first start there is nothing to find, which would read as "not indexed".
    if !cfg!(target_os = "macos") || !data_dir.join("daemon.lock").exists() {
        return;
    }
    let mut cmd = std::process::Command::new("/usr/bin/mdfind");
    cmd.args(["-count", "-onlyin"])
        .arg(data_dir)
        .arg(r#"kMDItemFSName == "daemon.lock" || kMDItemFSName == "daemon.json""#);
    let answer = mason_platform::net::output_within(&mut cmd, std::time::Duration::from_secs(20));
    out.push(spotlight_finding(data_dir, answer.as_deref()));
}

/// Whether step host sockets fit under `data_dir`. A long id's socket has a short fixed name
/// ([`mason_step_host::host::sock_path`]), so where a short id fits a long one does too.
fn check_sockets(data_dir: &Path, out: &mut Vec<Finding>) {
    use mason_step_host::host::MAX_SOCK_PATH as MAX;
    let short = host_socket_len(data_dir, SHORT_HOST_ID);
    let long = host_socket_len(data_dir, LONG_HOST_ID);
    if short > MAX || long > MAX {
        out.push(fail(format!("the data directory path is too long: step host sockets would need {} characters, and the limit is {MAX}. Use a shorter --data-dir", short.max(long))));
    } else {
        out.push(ok(format!("socket paths fit ({long} of {MAX} characters)")));
    }
}

pub use mason_daemon::ssh_keys::github_repo;

fn ago(ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64);
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..=89 => format!("{s}s ago"),
        90..=5399 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

/// The tracker: absent with a GitHub remote is a note; present, what the last
/// look found (from the running daemon, which is the only one that knows).
/// Which issues the tracker imports, as the project's `require_label` says.
fn import_rule(t: &mason_daemon::config::TrackerCfg) -> String {
    if t.require_label {
        format!("imports only issues labelled `{}`", t.label)
    } else {
        "imports the owner's issues and outsiders' labelled ones".into()
    }
}

/// Can MASON reach the project's remote the way masond does (never asking, with the
/// registration's `ssh_command`)? A refusal names the account the host saw. An https remote
/// needs the registration's `credential_helper`: masond ignores the system git config.
fn check_remote_access(p: &ProjectCfg, out: &mut Vec<Finding>) {
    let Some(remote) = p.remote.as_deref() else {
        return;
    };
    let name = &p.id;
    git::set_ssh_command(&p.path, p.ssh_command.clone());
    let url =
        git::run(&p.path, &["remote", "get-url", remote]).unwrap_or_else(|_| remote.to_string());
    check_https_credentials(p, &url, None, out);
    match git::run(&p.path, &["ls-remote", remote, "HEAD"]) {
        Ok(_) => out.push(ok(format!("project {name}: the remote {remote} accepts our credentials"))),
        Err(e) => match git::auth_failure(&e.stderr) {
            Some(a) => out.push(fail(format!(
                "project {name}: the remote refuses us{}. Pushes would fail and landing would be held; run `mason ssh-key list --project {name}` and `mason ssh-key use <path>`",
                a.seen_as.map_or(String::new(), |u| format!(": GitHub saw the account {u}"))
            ))),
            None => out.push(warn(format!(
                "project {name}: could not reach the remote {remote}: {}",
                e.stderr.lines().next().unwrap_or("").trim()
            ))),
        },
    }
}

/// An https remote needs a `credential_helper` in the registration, and that helper must hand
/// out a login through masond's own git config. The suggestion is the helper the owner's own git
/// uses for the host (`user_config` stands in for their `~/.gitconfig` in tests).
fn check_https_credentials(
    p: &ProjectCfg,
    url: &str,
    user_config: Option<&Path>,
    out: &mut Vec<Finding>,
) {
    if !url.starts_with("https://") {
        return;
    }
    let name = &p.id;
    let suggested = mason_daemon::https_credentials::suggestion(url, user_config);
    match p.credential_helper.as_deref() {
        None => out.push(warn(format!(
            "project {name}: the remote {url} is https and masond ignores the system git config, so no credential helper applies; set `credential_helper = \"{suggested}\"` in the registration and reload"
        ))),
        Some(h) if !mason_daemon::https_credentials::helper_works(Some(h), url) => {
            out.push(fail(format!(
                "project {name}: `credential_helper = \"{h}\"` gives no username or password for {url}; pushes would fail. Your own git uses `{suggested}` for this host: set `credential_helper = \"{suggested}\"` in the registration and reload"
            )));
        }
        Some(h) => out.push(ok(format!(
            "project {name}: credential helper `{h}` provides a login for {url}"
        ))),
    }
}

/// Two https projects naming different helpers: the daemon-owned git config carries one.
fn check_helper_conflict(ps: &[ProjectCfg], out: &mut Vec<Finding>) {
    let urls: Vec<(&ProjectCfg, String)> = ps
        .iter()
        .filter_map(|p| {
            let r = p.remote.as_deref()?;
            let url =
                git::run(&p.path, &["remote", "get-url", r]).unwrap_or_else(|_| r.to_string());
            url.starts_with("https://").then_some((p, url))
        })
        .collect();
    let probes: Vec<mason_daemon::https_credentials::Probe> = urls
        .iter()
        .map(|(p, url)| mason_daemon::https_credentials::Probe {
            project: &p.id,
            url,
            helper: p.credential_helper.as_deref(),
        })
        .collect();
    if let Some(text) = mason_daemon::https_credentials::conflict(&probes) {
        out.push(warn(text));
    }
}

fn check_tracker(p: &ProjectCfg, status: Option<&serde_json::Value>, out: &mut Vec<Finding>) {
    let name = &p.id;
    let Some(t) = &p.services.tracker else {
        let remote = p.remote.as_deref().unwrap_or("origin");
        if let Some(repo) = git::run(&p.path, &["remote", "get-url", remote])
            .ok()
            .and_then(|u| github_repo(&u))
        {
            out.push(note(format!(
                "project {name}: issues on {repo} are not imported; see docs/self-hosting.md"
            )));
        }
        return;
    };
    if t.owner_logins.is_empty() {
        out.push(note(format!(
            "project {name}: no `owner_logins` under [tracker], so only issues by the tracker token's own account count as yours and every other author is an outsider; if you file issues under another login, add `owner_logins = [\"your-login\"]` to the project file and run `mason project reload --project {name}`"
        )));
    }
    let Some(s) = status else {
        out.push(ok(format!(
            "project {name}: tracker {} configured, {}; the poll state is unknown while masond is not running",
            t.repo,
            import_rule(t)
        )));
        if t.require_label && t.ignore_labels.is_empty() {
            out.push(shared_tracker_warning(name));
        }
        return;
    };
    let Some(v) = s["trackers"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["project"] == name.as_str()))
    else {
        out.push(warn(format!(
            "project {name}: tracker {} is configured but masond does not report it (restart masond to read the changed config)",
            t.repo
        )));
        return;
    };
    if v["state"] == "stopped" {
        out.push(warn(format!(
            "project {name}: the tracker poll for {} stopped: {}",
            t.repo,
            v["reason"].as_str().unwrap_or("no reason recorded")
        )));
        return;
    }
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let mut line = match v["last_poll_ms"].as_u64() {
        Some(ms) => format!(
            "project {name}: tracker {} last polled {}: {} imported, {} ignored, {} unchanged, {} waiting for a slot; {}",
            t.repo, ago(ms), n("imported"), n("ignored"), n("unchanged"), n("waiting_slot"), import_rule(t)
        ),
        None => format!(
            "project {name}: tracker {} has not been polled yet; {}",
            t.repo,
            import_rule(t)
        ),
    };
    if v["candidates"].is_number() {
        line.push_str(&format!(
            "; intake: {}",
            intake_line(n("candidates"), n("filtered"), n("dismissed"), t)
        ));
    }
    let shared_unfiltered = t.require_label && t.ignore_labels.is_empty();
    if let Some(e) = v["error"].as_str() {
        line.push_str(&format!("; the last look failed: {e}"));
        out.push(warn(line));
    } else {
        out.push(ok(line));
    }
    if shared_unfiltered {
        out.push(shared_tracker_warning(name));
    }
}

/// "N candidates, M filtered, K dismissed; refine auto/off". The needs-you and
/// waiting-on-reporter counts are left out: the status does not carry them yet.
fn intake_line(
    candidates: u64,
    filtered: u64,
    dismissed: u64,
    t: &mason_daemon::config::TrackerCfg,
) -> String {
    let refine = match t.refine {
        mason_daemon::config::RefineMode::Auto => "auto",
        mason_daemon::config::RefineMode::Off => "off",
    };
    format!("{candidates} candidates, {filtered} filtered, {dismissed} dismissed; refine {refine}")
}

fn shared_tracker_warning(name: &str) -> Finding {
    warn(format!(
        "project {name}: `require_label = true` marks a tracker shared with another pipeline, but there is no `ignore_labels`, so that pipeline's labelled issues list as intake candidates; add `ignore_labels = [\"...\"]` under [tracker]"
    ))
}

/// What a project needs for remote runs (#703), read from the base branch's workflows and the
/// repository's settings on GitHub. Failures here make runs of this project stay on this Mac.
fn check_remote_run(p: &ProjectCfg, out: &mut Vec<Finding>) {
    use mason_adapter_api::http::{Curl, Http};
    use mason_adapters::github::{GitHub, TokenRef};
    let Some(r) = p.services.remote.as_ref() else {
        return;
    };
    let files = mason_adapters::github::workflow_files_at(&p.path, &p.base_ref());
    let live = TokenRef::parse(&r.token).map(|t| {
        let http: std::sync::Arc<dyn Http> = std::sync::Arc::new(Curl {
            timeout_s: 30,
            http2: false,
        });
        GitHub::new(http, &r.api, &r.repo, t)
    });
    let (repo, actions, cache) = match &live {
        Ok(gh) => (
            gh.repository().map_err(|e| e.detail),
            gh.actions_readable().map_err(|e| e.detail),
            gh.cache_usage_bytes().map_err(|e| e.detail),
        ),
        Err(e) => (Err(e.clone()), Err(e.clone()), Err(e.clone())),
    };
    let dispatch = match &live {
        Ok(gh) => gh.workflow_active(&r.workflow).map_err(|e| e.detail),
        Err(e) => Err(e.clone()),
    };
    out.extend(cache_usage_finding(&p.id, &r.repo, cache));
    out.extend(remote_run_findings(
        &p.id,
        &p.base_ref(),
        &r.repo,
        &r.workflow,
        &files,
        repo,
        actions,
        dispatch,
    ));
}

/// GitHub's Actions cache limit per repository.
const CACHE_LIMIT_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Warn when the repository's Actions caches near GitHub's 10 GB limit: past it GitHub evicts
/// the oldest, which are the ones the base branch's CI and the warm cache rely on. An unread
/// usage says nothing (the token may not see it).
fn cache_usage_finding(name: &str, repo_slug: &str, usage: Result<u64, String>) -> Option<Finding> {
    let bytes = usage.ok()?;
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if bytes >= CACHE_LIMIT_BYTES / 10 * 8 {
        Some(warn(format!(
            "project {name}: the Actions caches of {repo_slug} use {gb:.1} GB of GitHub's 10 GB limit; past it GitHub evicts the oldest, so the warm build cache and CI caches are lost. Delete the caches of old `mason/run/**` refs at https://github.com/{repo_slug}/actions/caches"
        )))
    } else {
        Some(ok(format!(
            "project {name}: the Actions caches of {repo_slug} use {gb:.1} GB of 10 GB"
        )))
    }
}

/// The findings for remote runs, from what was read. Pure, so it is tested on fake answers.
#[allow(clippy::too_many_arguments)]
fn remote_run_findings(
    name: &str,
    base: &str,
    repo_slug: &str,
    workflow: &str,
    files: &[(String, String)],
    repo: Result<serde_json::Value, String>,
    actions: Result<(), String>,
    dispatch: Result<(), String>,
) -> Vec<Finding> {
    use mason_adapters::runref::{self, PushProtection};
    let mut out = vec![];
    let problems = runref::workflow_problems(files, workflow);
    if problems.is_empty() {
        out.push(ok(format!(
            "project {name}: {workflow} on {base} accepts `workflow_dispatch` and does not run on pushes to `mason/run/**`, and no other workflow does"
        )));
    }
    for x in problems {
        out.push(fail(format!("project {name}: remote runs: {x}")));
    }
    match repo {
        Err(e) => out.push(warn(format!(
            "project {name}: could not read {repo_slug} on GitHub ({e}); the token, its Actions access and push protection are unchecked, so runs stay on this Mac"
        ))),
        Ok(v) => {
            match runref::push_problem(&v) {
                None => out.push(ok(format!("project {name}: the token can push to {repo_slug}"))),
                Some(x) => out.push(fail(format!("project {name}: remote runs: {x}"))),
            }
            match actions {
                Ok(()) => out.push(ok(format!("project {name}: the token can read Actions on {repo_slug}"))),
                Err(e) => out.push(fail(format!(
                    "project {name}: remote runs: the token cannot read Actions on {repo_slug} ({e}); give it Actions read access"
                ))),
            }
            match dispatch {
                Ok(()) => out.push(ok(format!(
                    "project {name}: GitHub lists {workflow} on {repo_slug} as active, so it can be dispatched"
                ))),
                Err(e) => out.push(fail(format!(
                    "project {name}: remote runs: GitHub does not list {workflow} on {repo_slug} as an active workflow ({e}), so a run cannot be dispatched; land the workflow with `workflow_dispatch` on the default branch, and give the token Actions write access (read access is not enough to start a run)"
                ))),
            }
            match runref::push_protection(&v) {
                PushProtection::Enabled => out.push(ok(format!(
                    "project {name}: secret-scanning push protection is on for {repo_slug}"
                ))),
                PushProtection::Disabled => out.push(warn(format!(
                    "project {name}: secret-scanning push protection is off for {repo_slug}. A task's work in progress is public once it is pushed to a run ref; turn it on at https://github.com/{repo_slug}/settings/security_analysis"
                ))),
                PushProtection::Unknown => out.push(warn(format!(
                    "project {name}: GitHub did not say whether secret-scanning push protection is on for {repo_slug} (the token may not see settings); check https://github.com/{repo_slug}/settings/security_analysis"
                ))),
            }
        }
    }
    out
}

/// A registered checkout whose base branch is behind the remote's (or has commits the remote
/// lacks) makes the release gate refuse. Reads the remote-tracking ref as it is; fetches nothing.
fn check_local_base(p: &ProjectCfg, remote: &str, out: &mut Vec<Finding>) {
    let name = &p.id;
    let base = &p.base;
    let (Ok(local), Ok(theirs)) = (
        git::rev_parse(&p.path, &format!("refs/heads/{base}")),
        git::rev_parse(&p.path, &format!("refs/remotes/{remote}/{base}")),
    ) else {
        return;
    };
    if local == theirs {
        return;
    }
    let behind = git::commits_ahead(&p.path, &local, &theirs).unwrap_or(0);
    let ahead = git::commits_ahead(&p.path, &theirs, &local).unwrap_or(0);
    let path = p.path.display();
    if ahead > 0 {
        out.push(warn(format!(
            "project {name}: the local {base} in {path} has {ahead} commits {remote}/{base} lacks{}; a release build is refused until they are pushed or dropped",
            if behind > 0 { format!(" and is {behind} behind it") } else { String::new() }
        )));
    } else {
        out.push(warn(format!(
            "project {name}: the local {base} in {path} is {behind} commits behind {remote}/{base}; a release build is refused until it is current: `git -C {path} fetch {remote} && git -C {path} merge --ff-only {remote}/{base}` (landing keeps it current after the next landing)"
        )));
    }
}

/// The credentials file of `[release.local]` (task 4335): there, the user's, and private.
fn check_release_credentials(p: &ProjectCfg, out: &mut Vec<Finding>) {
    use mason_daemon::config::ReleaseCfg;
    let Some(ReleaseCfg::GithubActions {
        local: Some(local), ..
    }) = &p.services.release
    else {
        return;
    };
    out.push(
        match mason_daemon::releases::local_job::env_file_values(&local.env_file) {
            Ok(_) => ok(format!(
                "project {}: the release credentials file is private",
                p.id
            )),
            Err(e) => fail(format!("project {}: release credentials: {e}", p.id)),
        },
    );
}

fn check_project(p: &ProjectCfg, agents: Option<&serde_json::Value>, out: &mut Vec<Finding>) {
    let name = &p.id;
    if !p.path.join(".git").exists() && !p.path.is_dir() {
        out.push(fail(format!(
            "project {name}: {} does not exist",
            p.path.display()
        )));
        return;
    }
    if git::run(&p.path, &["rev-parse", "--git-dir"]).is_err() {
        out.push(fail(format!(
            "project {name}: {} is not a git repository",
            p.path.display()
        )));
        return;
    }
    out.push(ok(format!(
        "project {name}: {} is a git repository",
        p.path.display()
    )));
    check_release_credentials(p, out);
    if let Some(parent) = mason_daemon::taskcache::shared_parent(p) {
        for (dir, bytes) in mason_daemon::taskcache::shared_deps_sizes(&parent) {
            let text = mason_daemon::taskcache::deps_note(&format!("{name}/{dir}"), bytes);
            out.push(if bytes > mason_daemon::taskcache::DEPS_LIMIT_BYTES {
                warn(text)
            } else {
                ok(text)
            });
        }
    }
    if let Some(r) = &p.remote {
        if git::run(&p.path, &["remote", "get-url", r]).is_err() {
            out.push(fail(format!(
                "project {name}: the remote {r:?} is not configured in the repository"
            )));
        } else {
            out.push(ok(format!("project {name}: remote {r:?} is configured")));
            check_local_base(p, r, out);
        }
    } else {
        out.push(warn(format!("project {name}: no remote; `direct` landing needs one (or the base branch checked out nowhere)")));
    }
    let base = p.base_ref();
    if git::rev_parse(&p.path, &base).is_err() {
        let hint = if p.remote.is_some() {
            " (try `git fetch`)"
        } else {
            ""
        };
        out.push(fail(format!(
            "project {name}: the base ref {base:?} does not exist{hint}"
        )));
    } else {
        out.push(ok(format!("project {name}: base ref {base:?} exists")));
    }
    // The pipeline definition on the base branch, if the project has one.
    let path = format!("{base}:.mason/mason.toml");
    // The step types the base branch's extensions provide (read from the commit, never run).
    let caps = mason_definition::Capabilities::now().with_plugins(
        git::rev_parse(&p.path, &base)
            .map(|sha| mason_daemon::plugins::scan_commit(&p.path, &sha).types())
            .unwrap_or_default(),
    );
    if git::ok(&p.path, &["cat-file", "-e", &path]) {
        match git::run(&p.path, &["show", &path]) {
            Ok(text) => match mason_definition::parse_with(
                &text,
                mason_definition::Plugins::Named(&caps.plugin_names()),
            ) {
                Err(ps) => ps.iter().for_each(|x| {
                    out.push(fail(format!(
                        "project {name}: .mason/mason.toml on {base}: {x}"
                    )))
                }),
                Ok(def) => {
                    let problems = mason_definition::validate(&def, &caps);
                    if problems.is_empty() {
                        out.push(ok(format!(
                            "project {name}: .mason/mason.toml on {base} is valid ({} steps)",
                            def.steps.len()
                        )));
                    } else {
                        problems.iter().for_each(|x| {
                            out.push(fail(format!(
                                "project {name}: .mason/mason.toml on {base}: {x}"
                            )))
                        });
                    }
                }
            },
            Err(e) => out.push(fail(format!(
                "project {name}: cannot read .mason/mason.toml on {base}: {e}"
            ))),
        }
    } else {
        out.push(ok(format!(
            "project {name}: no .mason/mason.toml on {base}, so the built-in pipeline is used"
        )));
    }
    check_unpushed_setup(p, out);
    check_landing(p, &base, out);
    check_session_hook(p, out);
    out.push(agent_finding(p, agents));
}

/// The project's agent binary: what the running daemon resolves it to (it is the daemon that
/// launches it), else what this shell's `PATH` gives, said as such.
fn agent_finding(p: &ProjectCfg, agents: Option<&serde_json::Value>) -> Finding {
    let name = &p.id;
    let theirs = agents
        .and_then(|a| a["projects"].as_array())
        .and_then(|a| a.iter().find(|v| v["project"] == name.as_str()));
    if let Some(v) = theirs {
        return daemon_agent_finding(name, v);
    }
    let w = mason_daemon::agentbin::wanted(p);
    let from = if agents.is_some() {
        "masond does not report this project, so only this shell's PATH was checked"
    } else {
        "masond did not say, so only this shell's PATH was checked"
    };
    let path = std::env::var_os("PATH");
    match mason_daemon::agentbin::resolve(&w.program, path.as_deref(), &p.path) {
        Ok(b) => ok(format!(
            "project {name}: agent binary {} ({from})",
            b.display()
        )),
        // A file the project names and nobody can run is wrong whoever looks.
        Err(e) if w.program != Path::new(w.cli) => {
            fail(format!("project {name}: {}: {e} ({from})", w.key))
        }
        Err(e) => warn(format!(
            "project {name}: {e} and no {} is set; agent steps cannot run ({from})",
            w.key
        )),
    }
}

/// One project's entry of the daemon's `/agents`.
fn daemon_agent_finding(name: &str, v: &serde_json::Value) -> Finding {
    let key = v["key"].as_str().unwrap_or("claude_bin");
    let why = v["held"].as_str().or_else(|| v["error"].as_str());
    match why {
        None => ok(format!(
            "project {name}: masond runs the agent binary {}",
            v["binary"].as_str().unwrap_or("?")
        )),
        Some(why) => {
            let text = format!(
                "project {name}: masond cannot run the agent binary: {why}. Set `{key}` in the project's registration file, then `mason project reload --project {name}`"
            );
            if v["needs_agent"].as_bool() == Some(false) {
                warn(format!("{text} (its pipeline has no agent step)"))
            } else {
                fail(text)
            }
        }
    }
}

/// The setup merged into the local base but not pushed: MASON branches tasks from
/// `<remote>/<base>`, so they run the built-in pipeline while the local branch looks set up.
fn check_unpushed_setup(p: &ProjectCfg, out: &mut Vec<Finding>) {
    let Some(r) = &p.remote else { return };
    let has = |rev: String| {
        git::ok(
            &p.path,
            &["cat-file", "-e", &format!("{rev}:.mason/mason.toml")],
        )
    };
    if has(p.base.clone()) && !has(p.base_ref()) {
        out.push(warn(format!(
            "project {}: {} has .mason/ here but {} does not, so tasks run the built-in pipeline; push it: `git push {r} {}`",
            p.id,
            p.base,
            p.base_ref(),
            p.base
        )));
    }
}

/// A project whose `.claude/settings.json` registers a Bash hook other than `mason hook bash`
/// keeps its sessions out of the queue and the refusals (#2201).
fn check_session_hook(p: &ProjectCfg, out: &mut Vec<Finding>) {
    let Ok(text) = std::fs::read_to_string(p.path.join(".claude/settings.json")) else {
        return;
    };
    for c in crate::hookbash::foreign_bash_hooks(&text) {
        out.push(warn(format!(
            "project {}: .claude/settings.json registers a Bash hook other than `mason hook bash` ({c}); \
             sessions of this project skip the shared queue and its refusals. Move what is specific to the project into `[hook.bash]` in .mason/mason.toml",
            p.id
        )));
    }
}

/// `.mason/landing.toml` on the base: it parses, the mode has what it needs, and
/// where CI is GitHub Actions a workflow can run on a candidate ref.
fn check_landing(p: &ProjectCfg, base: &str, out: &mut Vec<Finding>) {
    let name = &p.id;
    let spec = format!("{base}:.mason/landing.toml");
    let text = if git::ok(&p.path, &["cat-file", "-e", &spec]) {
        git::run(&p.path, &["show", &spec]).unwrap_or_default()
    } else {
        String::new()
    };
    let cfg = match mason_landing::config::parse(&text) {
        Ok(c) => c,
        Err(ps) => {
            for x in ps {
                out.push(fail(format!(
                    "project {name}: .mason/landing.toml on {base}: {x}"
                )));
            }
            return;
        }
    };
    let needs = mason_landing::config::service_problems(
        &cfg,
        p.remote.is_some(),
        p.services.host.is_some(),
        p.services.ci.is_some(),
    );
    if needs.is_empty() {
        out.push(ok(format!(
            "project {name}: landing mode `{}` has what it needs",
            cfg.mode.name()
        )));
    }
    for x in needs {
        out.push(fail(format!("project {name}: {x}")));
    }
    for x in mason_landing::config::narrow_problems(
        &cfg,
        mason_daemon::schedule::has_full_test_trigger(&p.schedules()),
    ) {
        out.push(fail(format!("project {name}: {x}")));
    }
    for x in mason_landing::config::unrun_tier_problems(&cfg) {
        out.push(warn(format!("project {name}: {x}")));
    }
    if (cfg.mode.uses_candidate_ref() || cfg.mode.uses_pr()) && cfg.batch_suites().is_none() {
        out.push(warn(format!(
            "project {name}: landing mode `{}` has no `[[tier]] name = \"batch\"`, so the batch union gets no local verification and a defect that exists only in the combination reaches CI",
            cfg.mode.name()
        )));
    }
    if matches!(cfg.mode, mason_landing::config::Mode::Direct) && cfg.batch_suites().is_none() {
        out.push(warn(format!(
            "project {name}: landing mode `direct` has no `[[tier]] name = \"batch\"`: landing runs no test on the merged tree"
        )));
    }
    let github_ci = p
        .services
        .ci
        .as_ref()
        .is_some_and(|c| matches!(c.kind, mason_daemon::config::CiKind::GithubActions { .. }));
    if github_ci && cfg.mode.uses_candidate_ref() {
        let problems = mason_adapters::github::workflow_problems_at(&p.path, base);
        if problems.is_empty() {
            out.push(ok(format!(
                "project {name}: a workflow runs on `mason/ci/**` or by dispatch"
            )));
        }
        for x in problems {
            out.push(fail(format!("project {name}: {}", x.0)));
        }
    }
}

/// The project x provider matrix (task 3151): one line per project and registered adapter, and
/// whether any pair is failing. Shared with `mason provider test --all`.
pub fn matrix_lines(
    ps: &[ProjectCfg],
    accounts: &[mason_daemon::providers::Account],
    config_dir: &Path,
) -> Vec<(Finding, String)> {
    use mason_daemon::agentbin::{matrix, Pair};
    let peers: Vec<&ProjectCfg> = ps.iter().collect();
    let mut out = vec![];
    for p in ps {
        for (a, pair) in matrix(p, &peers, accounts, config_dir) {
            let text = format!("project {}: provider {}: {}", p.id, a.name(), pair.text());
            let f = match &pair {
                Pair::Ready => ok(text.clone()),
                Pair::Denied | Pair::Idle(_) => note(text.clone()),
                Pair::Failing(_) => warn(format!(
                    "{text}. This is a MASON bug unless the provider is meant to be off (`agents_deny`)"
                )),
            };
            out.push((f, text));
        }
    }
    out
}

/// What `mason provider test --all` prints: the matrix; the code is 1 when a pair fails.
pub fn matrix_report(config_dir: &Path) -> Result<(Vec<String>, i32), String> {
    let accounts = mason_daemon::providers::load(config_dir)?;
    let ps = load_projects(config_dir).map_err(|e| e.join("; "))?;
    let rows = matrix_lines(&ps, &accounts, config_dir);
    let bad = rows.iter().any(|(f, _)| matches!(f.level, Level::Warn));
    Ok((rows.into_iter().map(|(_, t)| t).collect(), i32::from(bad)))
}

/// The effective tier mapping of the project's provider, entry by entry with
/// where each came from, and anything wrong with the files behind it.
fn check_providers(p: &ProjectCfg, config_dir: &Path, out: &mut Vec<Finding>) {
    use mason_daemon::tiermap as providers;
    let provider = p.agent().provider;
    let e = providers::effective(config_dir, provider, &p.overlay_text);
    for problem in &e.problems {
        out.push(warn(format!("project {}: {problem}", p.id)));
    }
    out.push(ok(format!(
        "project {}: provider {} maps tiers and levels as follows",
        p.id,
        providers::name(provider)
    )));
    if let Some(w) = p.lock_warning() {
        out.push(warn(w));
    }
    for line in p.agents_report() {
        out.push(ok(format!("project {}: agent {line}", p.id)));
    }
    let (bad, line) = p.sandbox_report(std::env::var_os("PATH").as_deref());
    let line = format!("project {}: {line}", p.id);
    out.push(if bad { warn(line) } else { note(line) });
    if !p.skipped_adapters.is_empty() {
        let names: Vec<&str> = p.skipped_adapters.iter().map(|a| a.name()).collect();
        out.push(ok(format!(
            "project {}: no account in providers.toml for {}; skipped until one is added",
            p.id,
            names.join(", ")
        )));
    }
    for (tier, level, entry, source) in e.mapping.rows() {
        out.push(ok(format!(
            "  {:<5} {:<6} -> model {:<12} effort {:<8} ({})",
            tier.name(),
            level.name(),
            entry.model.as_deref().unwrap_or("CLI default"),
            entry.effort.as_deref().unwrap_or("none"),
            source.label()
        )));
    }
    // Definition warnings, from the base branch as the daemon reads it.
    let at = format!("{}:.mason/mason.toml", p.base_ref());
    if let Ok(text) = git::run(&p.path, &["show", &at]) {
        let caps =
            mason_definition::Capabilities::now().with_efforts(providers::effort_levels(provider));
        if let Ok(def) = mason_definition::parse(&text) {
            for w in mason_definition::validate::warnings(&def, &caps) {
                out.push(warn(format!("project {}: {w}", p.id)));
            }
        }
    }
}

/// The last bench runs of each model account (`mason provider bench`, task 1636), newest last,
/// at most three. An account never benched says how to.
fn check_bench(
    accounts: &[mason_daemon::providers::Account],
    data_dir: &Path,
    out: &mut Vec<Finding>,
) {
    for a in accounts
        .iter()
        .filter(|a| a.server.is_some() || a.node.is_some())
    {
        let h = mason_daemon::modelbench::history(data_dir, &a.name);
        if h.is_empty() {
            out.push(note(format!(
                "account {}: never benched; `mason provider bench {}` measures its speed",
                a.name, a.name
            )));
        }
        for e in h.iter().rev().take(3).rev() {
            out.push(ok(format!("account {}: bench {}", a.name, e.line())));
        }
    }
}

/// One line per provider account: its adapter's CLI, its billing kind and the
/// projects that use it. Login is not probed: the adapters learn it only when
/// a step runs (the CLI's "Not logged in" result), so it is said so, not guessed.
fn check_accounts(
    accounts: &[mason_daemon::providers::Account],
    projects: &[ProjectCfg],
    out: &mut Vec<Finding>,
) {
    use mason_daemon::adapter_registry::desc;
    use mason_daemon::providers::adapter_name;
    for a in accounts {
        let users: Vec<&ProjectCfg> = projects.iter().filter(|p| p.account == a.name).collect();
        let cli = adapter_name(a.adapter);
        let set = users.iter().find_map(|p| (desc(a.adapter).bin)(p));
        let found = match set {
            Some(b) if b.is_file() => Ok(b),
            Some(b) => Err(format!(
                "{} (set for a project) does not exist",
                b.display()
            )),
            None => on_path(cli).ok_or_else(|| format!("`{cli}` is not on PATH")),
        };
        let names = if users.is_empty() {
            "no projects".to_string()
        } else {
            format!(
                "projects {}",
                users
                    .iter()
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let head = format!(
            "account {}: adapter {cli}, billing {}, {names}",
            a.name,
            a.billing.name()
        );
        match found {
            Ok(b) => out.push(ok(format!("{head}; CLI {}", b.display()))),
            Err(e) => out.push(warn(format!("{head}; CLI not found: {e}"))),
        }
        if let Some(why) = a.uncredited() {
            out.push(warn(why));
        }
        let mut more = vec![a.describe()];
        if let Some(m) = &a.model {
            more.push(format!("model {m}"));
        }
        if let Some(e) = &a.endpoint {
            more.push(format!("endpoint {e}"));
        }
        if let Some(n) = &a.node {
            more.push(format!("model server on node {n}"));
        }
        if let Some(f) = &a.env_file {
            more.push(format!("env file {}", f.display()));
        }
        if let Some(p) = a.priority {
            more.push(format!("priority {p}"));
        }
        if let Some(c) = a.monthly_credit_usd {
            more.push(format!(
                "credits ${c} a month from day {}",
                a.cycle_day.unwrap_or(1)
            ));
        }
        out.push(ok(format!("account {}: {}", a.name, more.join(", "))));
        out.push(ok(format!(
            "account {}: login is not checked here; {}",
            a.name,
            desc(a.adapter).login_note
        )));
        let caps = (desc(a.adapter).bare)().capabilities();
        out.push(ok(format!(
            "account {}: protections: {}; {}; {}",
            a.name,
            if caps.guard_hook {
                "command guard hook"
            } else {
                "no command hook (the sandbox and egress proxy are the guard)"
            },
            if caps.reads_instructions.is_empty() {
                "project instructions come in the prompt".to_string()
            } else {
                format!(
                    "reads {} itself, the other file comes in the prompt",
                    caps.reads_instructions.join(", ")
                )
            },
            if caps.skills {
                "skills as a plugin"
            } else {
                "skills as a prompt index"
            }
        )));
    }
    if mason_daemon::providers::credits_unclaimed(accounts) {
        out.push(ok(format!(
            "claude credits: {}",
            mason_daemon::providers::CREDITS_NOTE
        )));
    }
}

/// Warn when no channel reaches the owner with no monitor open.
pub fn check_notify(config_dir: &Path, out: &mut Vec<Finding>) {
    let settings = match std::fs::read_to_string(config_dir.join("notify.toml")) {
        Ok(t) => mason_daemon::notify::parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("notify.toml: {e}")),
    };
    match settings {
        Ok(s) if s.reaches_without_monitor() => out.push(ok("an alert can reach you with no monitor open")),
        Ok(_) => out.push(warn(format!(
            "{} Add to {}/notify.toml:\n    [speech]\n    daemon = true\n    command = [\"say\"]\n  or, for a phone:\n    [ntfy]\n    topic = \"<a topic only you know>\"",
            mason_daemon::notify::NO_REACH_LINE,
            config_dir.display()
        ))),
        Err(e) => out.push(fail(e)),
    }
}

pub fn run(data_dir: &Path, config_dir: &Path) -> Vec<Finding> {
    let mut out = vec![];
    match std::process::Command::new("git").arg("--version").output() {
        Ok(o) if o.status.success() => {
            out.push(ok(String::from_utf8_lossy(&o.stdout).trim().to_string()))
        }
        _ => out.push(fail("git is not installed or not on PATH")),
    }

    if std::fs::create_dir_all(data_dir).is_ok()
        && std::fs::write(data_dir.join(".doctor"), "x").is_ok()
    {
        let _ = std::fs::remove_file(data_dir.join(".doctor"));
        out.push(ok(format!(
            "data directory {} is writable",
            data_dir.display()
        )));
    } else {
        out.push(fail(format!(
            "cannot write to the data directory {}",
            data_dir.display()
        )));
    }
    check_sockets(data_dir, &mut out);
    check_store_volume(data_dir, config_dir, &mut out);
    check_spotlight(data_dir, &mut out);

    check_path_command(&mut out);
    check_shell(mason_platform::shell::describe(), &mut out);
    check_llvm_tools(mason_daemon::covmap::llvm_tools().is_some(), &mut out);
    check_watchdog(&watchdog_dirs(), &mut out);
    check_service(&watchdog_dirs(), &mut out);
    let exe = std::env::current_exe().unwrap_or_default();
    for b in ["masond", "step-host", "mason-mcp"] {
        let p = exe.with_file_name(b);
        if p.is_file() {
            out.push(ok(format!("{b} found next to mason")));
        } else {
            out.push(warn(format!(
                "{b} not found next to mason ({}); pass its path to masond explicitly",
                p.display()
            )));
        }
    }

    match mason_daemon::providers::load(config_dir) {
        Ok(accounts) => {
            let ps = load_projects(config_dir).unwrap_or_default();
            check_accounts(&accounts, &ps, &mut out);
            out.extend(
                matrix_lines(&ps, &accounts, config_dir)
                    .into_iter()
                    .map(|r| r.0),
            );
            check_bench(&accounts, data_dir, &mut out);
        }
        Err(e) => out.push(fail(e)),
    }
    match load_projects(config_dir) {
        Ok(ps) if ps.is_empty() => out.push(warn(format!(
            "no projects configured: add one as {}/projects/<id>.toml",
            config_dir.display()
        ))),
        Ok(ps) => {
            let live = crate::client::find(data_dir)
                .ok()
                .and_then(|d| d.call("GET", "/status", None).ok());
            let agents = crate::client::find(data_dir)
                .ok()
                .and_then(|d| d.call("GET", "/agents", None).ok());
            for p in &ps {
                check_project(p, agents.as_ref(), &mut out);
                check_providers(p, config_dir, &mut out);
                check_tracker(p, live.as_ref(), &mut out);
                check_remote_access(p, &mut out);
                check_remote_run(p, &mut out);
            }
            check_helper_conflict(&ps, &mut out);
        }
        Err(errs) => errs
            .into_iter()
            .for_each(|e| out.push(fail(format!("project config: {e}")))),
    }

    check_notify(config_dir, &mut out);

    match crate::client::find(data_dir) {
        Ok(d) => match d.call("GET", "/status", None) {
            Ok(s) => {
                out.push(ok(format!(
                    "masond is running (pid {}, {} step hosts)",
                    s["pid"], s["step_hosts_running"]
                )));
                if s["event_loop_stalls"].as_u64().unwrap_or(0) > 0 {
                    out.push(warn(format!(
                        "the event loop stalled {} time(s); worst {} ms",
                        s["event_loop_stalls"], s["worst_stall_ms"]
                    )));
                }
                if let Some(n) = s["thread_panics"]["count"].as_u64().filter(|n| *n > 0) {
                    out.push(warn(format!(
                        "{n} daemon thread panic(s) were caught and the thread went on; last: {}",
                        s["thread_panics"]["last"].as_str().unwrap_or("?")
                    )));
                }
                if s["bugs"].as_u64().unwrap_or(0) > 0 {
                    out.push(warn(format!(
                        "the daemon has filed {} bug(s) (see `mason status`)",
                        s["bugs"]
                    )));
                }
            }
            Err(e) => out.push(fail(format!("masond did not answer: {e}"))),
        },
        Err(e) => out.push(warn(e.to_string())),
    }
    out
}

#[cfg(test)]
mod tests {
    fn files(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }
    const RUN: &str = "on:\n  workflow_dispatch:\n";
    const CI: &str = "on:\n  push:\n    branches: [develop]\n";

    fn findings(
        f: &[(&str, &str)],
        repo: serde_json::Value,
        actions: Result<(), String>,
    ) -> Vec<super::Finding> {
        super::remote_run_findings(
            "p",
            "origin/main",
            "o/r",
            "mason-run.yml",
            &files(f),
            Ok(repo),
            actions,
            Ok(()),
        )
    }

    #[test]
    fn the_daemons_resolution_is_what_doctor_reports() {
        let entry = |held: Option<&str>, needs: bool| {
            serde_json::json!({"project": "p", "key": "claude_bin", "binary": "/x/claude",
                "error": null, "held": held, "needs_agent": needs})
        };
        let f = super::daemon_agent_finding("p", &entry(None, true));
        assert!(
            f.level == super::Level::Ok
                && f.text.contains("masond runs the agent binary /x/claude")
        );
        let f = super::daemon_agent_finding("p", &entry(Some("a launch failed"), true));
        assert!(f.level == super::Level::Fail);
        assert!(
            f.text.contains("a launch failed") && f.text.contains("claude_bin"),
            "{}",
            f.text
        );
        let f = super::daemon_agent_finding("p", &entry(Some("gone"), false));
        assert!(f.level == super::Level::Warn);
    }

    #[test]
    fn the_cache_usage_warns_near_the_limit() {
        let gb = 1024u64 * 1024 * 1024;
        let f = cache_usage_finding("p", "o/r", Ok(10 * gb + gb / 2)).unwrap();
        assert!(matches!(f.level, Level::Warn) && f.text.contains("10.5 GB"));
        let f = cache_usage_finding("p", "o/r", Ok(2 * gb)).unwrap();
        assert!(matches!(f.level, Level::Ok));
        assert!(cache_usage_finding("p", "o/r", Err("no".into())).is_none());
    }

    #[test]
    fn remote_checks_name_the_missing_trigger_and_pass_a_good_setup() {
        let good = serde_json::json!({"permissions": {"push": true},
            "security_and_analysis": {"secret_scanning_push_protection": {"status": "enabled"}}});
        let out = findings(
            &[("mason-run.yml", RUN), ("ci.yml", CI)],
            good.clone(),
            Ok(()),
        );
        assert!(
            out.iter().all(|f| f.level == super::Level::Ok),
            "{:?}",
            out.iter().map(|f| &f.text).collect::<Vec<_>>()
        );
        let out = findings(&[("ci.yml", CI)], good.clone(), Ok(()));
        assert!(out.iter().any(|f| f.level == super::Level::Fail
            && f.text.contains("no .github/workflows/mason-run.yml")));
        let out = findings(
            &[("mason-run.yml", "on:\n  pull_request:\n")],
            good.clone(),
            Ok(()),
        );
        assert!(out
            .iter()
            .any(|f| f.level == super::Level::Fail && f.text.contains("workflow_dispatch")));
        // GitHub not listing the workflow as active fails too (a dispatch would be refused).
        let r = super::remote_run_findings(
            "p",
            "origin/main",
            "o/r",
            "mason-run.yml",
            &files(&[("mason-run.yml", RUN)]),
            Ok(serde_json::json!({"permissions": {"push": true}})),
            Ok(()),
            Err("404".into()),
        );
        assert!(r
            .iter()
            .any(|f| f.level == super::Level::Fail && f.text.contains("cannot be dispatched")));
        let out = findings(
            &[("mason-run.yml", RUN), ("ci.yml", "on: push\n")],
            good,
            Ok(()),
        );
        assert!(out
            .iter()
            .any(|f| f.level == super::Level::Fail && f.text.contains("ci.yml also runs")));
    }

    #[test]
    fn push_protection_off_warns_with_the_settings_link_and_token_gaps_fail() {
        let off = serde_json::json!({"permissions": {"push": true},
            "security_and_analysis": {"secret_scanning_push_protection": {"status": "disabled"}}});
        let out = findings(&[("mason-run.yml", RUN)], off, Err("403".into()));
        assert!(out.iter().any(|f| f.level == super::Level::Warn
            && f.text
                .contains("https://github.com/o/r/settings/security_analysis")));
        assert!(out
            .iter()
            .any(|f| f.level == super::Level::Fail && f.text.contains("read Actions")));
        let ro = serde_json::json!({"permissions": {"push": false}});
        let out = findings(&[("mason-run.yml", RUN)], ro, Ok(()));
        assert!(out
            .iter()
            .any(|f| f.level == super::Level::Fail && f.text.contains("cannot push")));
    }

    #[test]
    fn doctor_reports_missing_llvm_tools() {
        let mut out = vec![];
        super::check_llvm_tools(false, &mut out);
        super::check_llvm_tools(true, &mut out);
        assert!(out[0]
            .text
            .contains("llvm-tools component is not installed"));
        assert!(out[0].text.contains("rustup component add llvm-tools"));
        assert_ne!(out[0].level, super::Level::Ok);
        assert_eq!(out[1].level, super::Level::Ok);
    }

    #[test]
    fn doctor_reports_whether_spotlight_indexes_the_data_directory() {
        let find = |a| super::spotlight_finding(std::path::Path::new("/d/mason"), a);
        let clear = find(Some("0\n"));
        assert_eq!(clear.level, super::Level::Ok);
        assert!(clear.text.contains("does not index"), "{}", clear.text);
        let indexed = find(Some("2\n"));
        assert_eq!(indexed.level, super::Level::Warn);
        assert!(indexed.text.contains("/d/mason"), "{}", indexed.text);
        assert!(indexed.text.contains("Search Privacy"), "{}", indexed.text);
        for unanswered in [None, Some("")] {
            assert_eq!(find(unanswered).level, super::Level::Note);
        }
    }

    #[test]
    fn doctor_reports_the_shell_or_what_to_install() {
        let mut out = vec![];
        super::check_shell(
            Ok("project commands run under C:/Git/bin/bash.exe".into()),
            &mut out,
        );
        super::check_shell(Err(mason_platform::shell::MISSING.into()), &mut out);
        assert_eq!(out[0].level, super::Level::Ok);
        assert!(out[0].text.contains("bash.exe"));
        assert_eq!(out[1].level, super::Level::Fail);
        assert!(out[1].text.contains("Git for Windows"));
    }

    use super::*;

    fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let run = |a: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(a)
                .current_dir(d.path())
                .status()
                .unwrap()
                .success());
        };
        run(&["init", "-q", "-b", "main"]);
        for (p, t) in files {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        run(&["add", "-A"]);
        run(&["commit", "-qm", "x"]);
        d
    }

    fn project(repo: &Path, extra: &str) -> ProjectCfg {
        mason_daemon::config::parse_project(
            "p",
            &format!(
                "path = \"{}\"\nbase = \"main\"\ntest = \"true\"\nremote = \"origin\"\n{extra}",
                repo.display()
            ),
        )
        .unwrap()
    }

    const GH_CI: &str =
        "[ci]\nkind = \"github-actions\"\nrepo = \"o/r\"\ntoken = \"env:GH_TOKEN\"\n";

    #[cfg(unix)]
    fn helper_script(dir: &Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!("!{}", p.display())
    }

    #[cfg(unix)]
    #[test]
    fn doctor_suggests_the_owners_helper_and_fails_a_silent_one() {
        let repo = repo_with(&[("a", "x")]);
        let tmp = tempfile::tempdir().unwrap();
        let url = "https://github.com/o/r.git";
        let good = helper_script(
            tmp.path(),
            "good.sh",
            "cat >/dev/null; [ \"$1\" = get ] && printf 'username=u\\npassword=p\\n'; exit 0",
        );
        let silent = helper_script(tmp.path(), "silent.sh", "cat >/dev/null");
        let user = tmp.path().join("user");
        std::fs::write(
            &user,
            format!("[credential \"https://github.com\"]\n\thelper =\n\thelper = {good}\n"),
        )
        .unwrap();
        let run = |extra: &str| {
            let p = project(repo.path(), extra);
            let mut out = vec![];
            super::check_https_credentials(&p, url, Some(&user), &mut out);
            out
        };
        // No helper set: the owner's own is suggested, not a hard-coded one.
        let out = run("");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].level, super::Level::Warn);
        assert!(out[0].text.contains(&good), "{}", out[0].text);
        assert!(!out[0].text.contains("osxkeychain"), "{}", out[0].text);
        // A helper that prints nothing fails the check and names the owner's.
        let out = run(&format!("credential_helper = \"{silent}\"\n"));
        assert_eq!(out[0].level, super::Level::Fail);
        assert!(
            out[0].text.contains(&silent) && out[0].text.contains(&good),
            "{}",
            out[0].text
        );
        // One that prints a login passes.
        let out = run(&format!("credential_helper = \"{good}\"\n"));
        assert_eq!(out[0].level, super::Level::Ok, "{}", out[0].text);
    }

    #[test]
    fn doctor_warns_when_https_projects_name_different_helpers() {
        let repo = repo_with(&[("a", "x")]);
        let mk = |id: &str, helper: &str| {
            let mut p = project(repo.path(), &format!("credential_helper = \"{helper}\"\n"));
            p.id = id.to_string();
            p.remote = Some("https://github.com/o/r.git".into());
            p
        };
        let mut out = vec![];
        super::check_helper_conflict(
            &[mk("a", "osxkeychain"), mk("b", "!gh auth git-credential")],
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert!(
            out[0].text.contains("different credential helpers"),
            "{}",
            out[0].text
        );
        let mut out = vec![];
        super::check_helper_conflict(&[mk("a", "osxkeychain"), mk("b", "osxkeychain")], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn doctor_checks_that_ci_can_run_on_a_candidate_ref() {
        let landing = ".mason/landing.toml";
        for (wf, ok) in [
            ("on:\n  push:\n    branches: [main]\n", false),
            ("on:\n  push:\n    branches: [\"mason/ci/**\"]\n", true),
            ("on:\n  workflow_dispatch:\n", true),
        ] {
            let d = repo_with(&[
                (landing, "mode = \"direct-ci\"\n"),
                (".github/workflows/ci.yml", wf),
            ]);
            let mut out = vec![];
            check_landing(&project(d.path(), GH_CI), "main", &mut out);
            let bad = out
                .iter()
                .filter(|f| matches!(f.level, Level::Fail))
                .map(|f| f.text.clone())
                .collect::<Vec<_>>();
            assert_eq!(bad.is_empty(), ok, "{wf:?}: {bad:?}");
            if !ok {
                assert!(bad[0].contains("mason/ci/**"), "{bad:?}");
            }
        }
        // No workflow at all.
        let d = repo_with(&[(landing, "mode = \"direct-ci\"\n")]);
        let mut out = vec![];
        check_landing(&project(d.path(), GH_CI), "main", &mut out);
        assert!(out
            .iter()
            .any(|f| matches!(f.level, Level::Fail) && f.text.contains("no workflow")));
    }

    #[test]
    fn doctor_names_what_a_landing_mode_lacks_and_reads_landing_toml_errors() {
        let d = repo_with(&[(".mason/landing.toml", "mode = \"pr-batch\"\n")]);
        let mut out = vec![];
        check_landing(&project(d.path(), ""), "main", &mut out);
        assert!(
            out.iter()
                .any(|f| matches!(f.level, Level::Fail) && f.text.contains("[host]")),
            "{:?}",
            out.iter().map(|f| &f.text).collect::<Vec<_>>()
        );
        let d = repo_with(&[(
            ".mason/landing.toml",
            "mode = \"direct\"\n[[tier]]\nname = \"batch\"\nci = \"x\"\n",
        )]);
        let mut out = vec![];
        check_landing(&project(d.path(), ""), "main", &mut out);
        assert!(out
            .iter()
            .any(|f| matches!(f.level, Level::Fail) && f.text.contains("direct-ci")));
        // No landing.toml: the default, direct landing, which needs nothing.
        let d = repo_with(&[("README", "x")]);
        let mut out = vec![];
        check_landing(&project(d.path(), ""), "main", &mut out);
        assert!(out.iter().all(|f| !matches!(f.level, Level::Fail)));
    }

    #[test]
    fn doctor_warns_when_a_ci_or_pr_mode_has_no_batch_tier() {
        let tier = "[[tier]]\nname = \"batch\"\nsuites = [\"a\"]\n";
        let warned = |toml: &str| {
            let d = repo_with(&[(".mason/landing.toml", toml)]);
            let mut out = vec![];
            check_landing(&project(d.path(), ""), "main", &mut out);
            out.iter()
                .any(|f| matches!(f.level, Level::Warn) && f.text.contains("batch"))
        };
        for m in [
            "direct-ci",
            "local-only-ci",
            "pr-each",
            "pr-batch",
            "host-queue",
        ] {
            assert!(warned(&format!("mode = \"{m}\"\n")), "{m}");
            assert!(!warned(&format!("mode = \"{m}\"\n{tier}")), "{m} with tier");
        }
        assert!(warned("mode = \"direct\"\n"), "direct without tier");
        assert!(!warned(&format!("mode = \"direct\"\n{tier}")));
        assert!(!warned("mode = \"local-only\"\n"));
    }

    #[test]
    fn star_example_has_a_cheap_batch_tier_the_impact_map_narrows() {
        let cfg = mason_landing::config::parse(include_str!(
            "../../../docs/migrations/star/.mason/landing.toml"
        ))
        .unwrap();
        let suites: Vec<String> = cfg.batch_suites().unwrap().to_vec();
        assert_eq!(suites, ["t0-pipeline-static", "t0-diff-check", "t0-i18n"]);
        let toml = include_str!("../../../docs/migrations/star/.mason/mason.toml");
        let testing = mason_definition::parse_with(toml, mason_definition::Plugins::Any)
            .unwrap_or_else(|e| panic!("{e:?}"))
            .testing;
        let sel = testing
            .impact
            .select(&["pipeline/src/x.py".to_string()], &suites);
        assert!(
            matches!(&sel, mason_testing::Selection::Some(v) if v.iter().any(|s| s == "t0-pipeline-static")),
            "{sel:?}"
        );
        let sel = testing
            .impact
            .select(&["somewhere/new.txt".to_string()], &suites);
        assert!(matches!(sel, mason_testing::Selection::All), "{sel:?}");
    }

    #[test]
    fn doctor_shows_the_bench_history_of_a_model_account() {
        let d = tempfile::tempdir().unwrap();
        let accts = mason_daemon::providers::parse_providers(
            "[provider.m]\nadapter=\"claude\"\nbilling=\"free\"\nnode=\"studio\"\n[provider.a]\nadapter=\"claude\"\nbilling=\"api\"\n",
        )
        .unwrap();
        let mut out = vec![];
        check_bench(&accts, d.path(), &mut out);
        let t: Vec<String> = out.iter().map(|f| f.text.clone()).collect();
        assert_eq!(t.len(), 1, "{t:?}");
        assert!(t[0].contains("account m: never benched"), "{t:?}");
        let e = mason_daemon::modelbench::Entry {
            at_ms: 1,
            account: "m".into(),
            model: "qwen".into(),
            server: "mlx".into(),
            decode_tps: Some(30.0),
            explore: (2, 2),
            ..Default::default()
        };
        mason_daemon::modelbench::append(d.path(), &e).unwrap();
        let mut out = vec![];
        check_bench(&accts, d.path(), &mut out);
        let t: Vec<String> = out.iter().map(|f| f.text.clone()).collect();
        assert_eq!(t.len(), 1, "{t:?}");
        assert!(
            t[0].contains("30.0 tokens/s") && t[0].contains("explore 2/2"),
            "{t:?}"
        );
    }

    #[test]
    fn provider_matrix_lists_every_pair() {
        let d = repo_with(&[("README", "x")]);
        let cfg = tempfile::tempdir().unwrap();
        let accts = mason_daemon::providers::parse_providers(
            "[provider.a]\nadapter=\"claude\"\nbilling=\"api\"\n",
        )
        .unwrap();
        let p = project(d.path(), "agents_deny = [\"codex\"]\n");
        let rows = matrix_lines(&[p], &accts, cfg.path());
        let n = mason_daemon::adapter_registry::names();
        assert_eq!(rows.len(), n.len());
        for name in n {
            assert!(
                rows.iter()
                    .any(|(_, t)| t.starts_with(&format!("project p: provider {name}:"))),
                "{name} missing: {rows:?}"
            );
        }
        let codex = rows
            .iter()
            .find(|(_, t)| t.contains("provider codex:"))
            .unwrap();
        assert!(codex.1.ends_with("denied"), "{}", codex.1);
        assert!(matches!(codex.0.level, Level::Note));
        // Without a binary or account for the others, those pairs fail loudly.
        assert!(rows
            .iter()
            .any(|(f, t)| matches!(f.level, Level::Warn) && t.contains("FAILING")));
    }

    #[test]
    fn doctor_lists_each_account_with_its_billing_and_projects() {
        let d = repo_with(&[("README", "x")]);
        let accts = mason_daemon::providers::parse_providers(
            "[provider.a]\nadapter=\"claude\"\nbilling=\"api\"\n[provider.b]\nadapter=\"codex\"\nbilling=\"subscription\"\n",
        )
        .unwrap();
        let mut p = project(d.path(), "");
        p.account = "b".into();
        let mut out = vec![];
        check_accounts(&accts, &[p], &mut out);
        let t: Vec<String> = out.iter().map(|f| f.text.clone()).collect();
        assert!(
            t.iter()
                .any(|x| x.contains("account a: adapter claude, billing api, no projects")),
            "{t:?}"
        );
        assert!(
            t.iter()
                .any(|x| x.contains("account b: adapter codex, billing subscription, projects p")),
            "{t:?}"
        );
    }

    fn notify_findings(toml: Option<&str>) -> Vec<Finding> {
        let dir = tempfile::tempdir().unwrap();
        if let Some(t) = toml {
            std::fs::write(dir.path().join("notify.toml"), t).unwrap();
        }
        let mut out = vec![];
        check_notify(dir.path(), &mut out);
        out
    }

    #[test]
    fn doctor_warns_when_no_channel_works_with_no_monitor_open() {
        let out = notify_findings(None);
        let w = out
            .iter()
            .find(|f| f.level == Level::Warn)
            .expect("a warning");
        assert!(w.text.contains("daemon = true") && w.text.contains("command = [\"say\"]"));
        assert!(w.text.contains("[ntfy]") && w.text.contains("topic"));
        let speech_off = notify_findings(Some("[speech]\ndaemon = true\n"));
        assert!(speech_off.iter().any(|f| f.level == Level::Warn));
    }

    #[test]
    fn doctor_is_quiet_with_push_or_daemon_speech() {
        for t in [
            "[ntfy]\ntopic = \"t\"\n",
            "[speech]\ndaemon = true\ncommand = [\"say\"]\n",
        ] {
            assert!(
                notify_findings(Some(t))
                    .iter()
                    .all(|f| f.level != Level::Warn),
                "{t}"
            );
        }
    }

    #[test]
    fn the_watchdog_is_noted_when_not_installed() {
        let d = tempfile::tempdir().unwrap();
        let mut out = vec![];
        check_watchdog(&[d.path().to_path_buf()], &mut out);
        assert!(matches!(out[0].level, Level::Note), "{}", out[0].text);
        std::fs::write(
            d.path().join("w.plist"),
            "<string>/x/scripts/mason-watchdog.sh</string>",
        )
        .unwrap();
        let mut out = vec![];
        check_watchdog(&[d.path().to_path_buf()], &mut out);
        assert!(matches!(out[0].level, Level::Ok));
    }

    #[test]
    fn github_remotes_are_recognised() {
        for (u, want) in [
            ("https://github.com/o/r.git", Some("o/r")),
            ("https://tok@github.com/o/r", Some("o/r")),
            ("git@github.com:o/r.git\n", Some("o/r")),
            ("ssh://git@github.com/o/r.git", Some("o/r")),
            ("git@gitlab.com:o/r.git", None),
            ("/srv/git/o/r.git", None),
            ("https://github.com/o", None),
        ] {
            assert_eq!(github_repo(u).as_deref(), want, "{u}");
        }
    }

    #[test]
    fn a_github_remote_without_a_tracker_is_a_note_not_a_failure() {
        let d = repo_with(&[("README", "x")]);
        let g = |a: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(a)
                .current_dir(d.path())
                .status()
                .unwrap()
                .success())
        };
        g(&["remote", "add", "origin", "git@github.com:me/thing.git"]);
        let mut out = vec![];
        check_tracker(&project(d.path(), ""), None, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0].level, Level::Note));
        assert_eq!(
            out[0].text,
            "project p: issues on me/thing are not imported; see docs/self-hosting.md"
        );
        // With a tracker the note is gone and the counts come from the daemon.
        let tr = "[tracker]\nkind = \"github\"\nrepo = \"me/thing\"\ntoken = \"env:T\"\nowner_logins = [\"me\"]\n";
        let st = serde_json::json!({"trackers": [{"project": "p", "state": "polling",
            "last_poll_ms": 1, "imported": 3, "ignored": 2, "unchanged": 1, "waiting_slot": 4}]});
        let mut out = vec![];
        check_tracker(&project(d.path(), tr), Some(&st), &mut out);
        assert!(
            out[0]
                .text
                .contains("3 imported, 2 ignored, 1 unchanged, 4 waiting for a slot"),
            "{}",
            out[0].text
        );
        let st = serde_json::json!({"trackers": [{"project": "p", "state": "stopped", "reason": "404"}]});
        let mut out = vec![];
        check_tracker(&project(d.path(), tr), Some(&st), &mut out);
        assert!(matches!(out[0].level, Level::Warn) && out[0].text.contains("stopped: 404"));
    }

    #[test]
    fn the_tracker_line_carries_the_intake_counts_and_a_shared_tracker_warns() {
        let d = repo_with(&[("README", "x")]);
        let st = serde_json::json!({"trackers": [{"project": "p", "state": "polling",
            "last_poll_ms": 1, "imported": 0, "ignored": 0, "unchanged": 0, "waiting_slot": 0,
            "candidates": 4, "filtered": 7, "dismissed": 2}]});
        let head = "[tracker]\nkind = \"github\"\nrepo = \"me/thing\"\ntoken = \"env:T\"\nowner_logins = [\"me\"]\n";
        let run = |extra: &str| {
            let mut out = vec![];
            check_tracker(
                &project(d.path(), &format!("{head}{extra}")),
                Some(&st),
                &mut out,
            );
            out
        };
        let out = run("");
        assert_eq!(out.len(), 1);
        assert!(
            out[0]
                .text
                .contains("intake: 4 candidates, 7 filtered, 2 dismissed; refine auto"),
            "{}",
            out[0].text
        );
        let out = run("refine = \"off\"\n");
        assert!(out[0].text.contains("refine off"), "{}", out[0].text);
        let out = run("require_label = true\n");
        assert_eq!(out.len(), 2);
        assert!(matches!(out[1].level, Level::Warn) && out[1].text.contains("ignore_labels"));
        let out = run("require_label = true\nignore_labels = [\"pipe:*\"]\n");
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn the_tracker_line_names_the_import_rule_in_force() {
        let d = repo_with(&[("README", "x")]);
        let st = serde_json::json!({"trackers": [{"project": "p", "state": "polling",
            "last_poll_ms": 1, "imported": 0, "ignored": 0, "unchanged": 0, "waiting_slot": 0}]});
        let head = "[tracker]\nkind = \"github\"\nrepo = \"me/thing\"\ntoken = \"env:T\"\nlabel = \"mason\"\nowner_logins = [\"me\"]\n";
        let text = |extra: &str| {
            let mut out = vec![];
            check_tracker(
                &project(d.path(), &format!("{head}{extra}")),
                Some(&st),
                &mut out,
            );
            out[0].text.clone()
        };
        let on = text("require_label = true\n");
        assert!(on.contains("imports only issues labelled `mason`"), "{on}");
        let off = text("");
        assert!(
            off.contains("imports the owner's issues and outsiders' labelled ones"),
            "{off}"
        );
        let mut out = vec![];
        check_tracker(&project(d.path(), head), None, &mut out);
        assert!(
            out[0].text.contains("outsiders' labelled ones"),
            "{}",
            out[0].text
        );
    }

    #[test]
    fn long_data_directories_are_caught() {
        assert!(host_socket_len(Path::new("/tmp/x"), SHORT_HOST_ID) < 100);
        let long = format!("/tmp/{}", "a".repeat(90));
        assert!(host_socket_len(Path::new(&long), SHORT_HOST_ID) > 100);
        let f = run(Path::new(&long), Path::new("/nonexistent"));
        assert!(f
            .iter()
            .any(|f| matches!(f.level, Level::Fail) && f.text.contains("too long")));
    }

    #[test]
    fn local_host_sockets_are_judged_for_short_and_long_ids() {
        let judged = |dir: &str| {
            let mut out = vec![];
            check_sockets(Path::new(dir), &mut out);
            assert_eq!(out.len(), 1);
            out.remove(0)
        };
        assert!(matches!(judged("/tmp/x").level, Level::Ok));
        // No room for a long id in its own directory: its socket gets the short name.
        let f = judged(&format!("/tmp/{}", "a".repeat(50)));
        assert!(matches!(f.level, Level::Ok), "{}", f.text);
        assert!(f.text.contains("(76 of 100 characters)"), "{}", f.text);
        let f = judged(&format!("/tmp/{}", "a".repeat(90)));
        assert!(matches!(f.level, Level::Fail), "{}", f.text);
    }
}
