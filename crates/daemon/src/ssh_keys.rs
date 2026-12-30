// SPDX-License-Identifier: GPL-3.0-or-later

//! A push the host refuses for credentials is not the change's fault, and every other task of the
//! batch would meet the same wall. So landing is held for the project, an alert says which account
//! the host saw, and the owner picks the SSH key (from the monitor or `mason ssh-key`). Choosing
//! writes the project's `ssh_command` into its registration file (never the repository's
//! `.git/config`, which an agent can write), unlocks the key if it has a passphrase, and probes
//! the remote; only a probe that gets through lifts the hold.
//!
//! The passphrase never passes through MASON: `ssh-add` asks for it through `SSH_ASKPASS`, a
//! dialog on the daemon's own Mac, and keeps it in the Keychain. It is not a request field, a log
//! line or a store row.

use crate::daemon::{now_ms, Daemon};
use mason_landing::git;
use mason_landing::proc;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The owner of the pause that holds landing for a refused push.
pub const PAUSE_OWNER: &str = "masond:push-auth";
/// How long the hold lasts if nobody answers.
const HOLD_SECS: u64 = 7 * 24 * 3600;
const TOOL_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a remote may refuse the SSH key before the owner is told.
pub const SSH_REFUSAL_AFTER: Duration = Duration::from_secs(5 * 60);

/// What GitHub called us, per project: the alert's words. The pause row is the fact; this is
/// only what it says about it.
static SEEN: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn seen_map<T>(f: impl FnOnce(&mut HashMap<String, Option<String>>) -> T) -> T {
    f(SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default))
}

pub fn alert_key(project: &str) -> String {
    format!("push-auth:{project}")
}

/// Hold landing for `project` after the host refused our credentials.
pub fn hold(d: &Arc<Daemon>, project: &str, seen_as: Option<String>) {
    seen_map(|m| m.insert(project.to_string(), seen_as));
    if !held(d, project) {
        let now = now_ms();
        let _ = d
            .store
            .add_pause(project, "landing", PAUSE_OWNER, now, now + HOLD_SECS * 1000);
    }
    d.poke();
}

/// Is landing held for `project` because of a refused push?
pub fn held(d: &Daemon, project: &str) -> bool {
    d.store
        .pauses(now_ms())
        .unwrap_or_default()
        .iter()
        .any(|p| p.project == project && p.mode == "landing" && p.owner == PAUSE_OWNER)
}

/// Lift the hold, let what waited go on.
pub fn lift(d: &Arc<Daemon>, project: &str) {
    let _ = d
        .store
        .remove_pauses_of(project, "landing", PAUSE_OWNER, now_ms());
    seen_map(|m| m.remove(project));
    d.admit();
    d.landing().wake();
    d.poke();
}

/// The text of the alert, naming the account the host saw and the one the repository belongs to.
pub fn alert_text(d: &Daemon, project: &str, seen_as: Option<&str>, landing_held: bool) -> String {
    let owner = d
        .project_id_by_name(project)
        .and_then(|p| d.project(p))
        .and_then(|p| p.remote.clone().map(|r| (p.path.clone(), r)))
        .and_then(|(path, r)| remote_url(&path, &r))
        .and_then(|u| github_repo(&u))
        .and_then(|r| r.split('/').next().map(String::from));
    let saw = match seen_as {
        Some(u) => format!("it saw {u}"),
        None => "it did not accept the credentials".to_string(),
    };
    let belongs = owner.map_or(String::new(), |o| format!(", the repo belongs to {o}"));
    let held = if landing_held {
        " Landing is held."
    } else {
        ""
    };
    format!("{project}: GitHub refused the push: {saw}{belongs}.{held} Choose the SSH key.")
}

/// Put the keys whose passphrases the Keychain holds back into the SSH agent, which a reboot
/// empties. Never asks for anything (no `SSH_ASKPASS`, no stdin), and a failure is only logged.
/// `MASON_SSH_ADD` replaces `/usr/bin/ssh-add` (the one on `PATH` may not know the Apple flags).
pub fn load_keychain_at_start() {
    let bin = std::env::var_os("MASON_SSH_ADD").unwrap_or_else(|| "/usr/bin/ssh-add".into());
    if let Err(e) = load_keychain_with(Path::new(&bin)) {
        tracing::warn!(error = %e, "cannot load the Keychain's SSH keys");
    }
}

/// [`load_keychain_at_start`] with the `ssh-add` to run.
pub fn load_keychain_with(ssh_add: &Path) -> Result<(), String> {
    let o = proc::output(
        Command::new(ssh_add)
            .arg("--apple-load-keychain")
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_ASKPASS_REQUIRE"),
        TOOL_TIMEOUT,
    )
    .map_err(|e| format!("ssh-add did not finish: {e:?}"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ssh-add --apple-load-keychain failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

/// Is `err` an SSH remote refusing the key? An https refusal is not: no SSH key helps it.
pub fn ssh_refusal(err: &str) -> Option<git::AuthFailure> {
    let l = err.to_ascii_lowercase();
    let by_ssh = l.contains("permission denied (publickey")
        || (l.contains(" denied to ") && !l.contains("https://"));
    git::auth_failure(err).filter(|_| by_ssh)
}

pub fn refusal_alert_key(project: &str) -> String {
    format!("ssh-refused:{project}")
}

/// The `ssh-refused:<project>` alerts at `now`: an SSH remote has refused fetches for
/// [`SSH_REFUSAL_AFTER`]. A project whose landing hold or SSH switch already asks for a key has
/// that alert instead.
pub fn refusal_alerts(d: &Daemon, now: u64) -> Vec<(String, String, String)> {
    let pending = d
        .pending_ssh
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut out: Vec<_> = d
        .fetch_failing()
        .into_iter()
        .filter(|(_, since, _)| now.saturating_sub(*since) >= SSH_REFUSAL_AFTER.as_millis() as u64)
        .filter_map(|(pid, _, err)| {
            let refusal = ssh_refusal(&err)?;
            let p = d.project(pid)?;
            if held(d, &p.id) || pending.contains(&p.id) {
                return None;
            }
            let saw = refusal
                .seen_as
                .map_or(String::new(), |u| format!(" (it saw {u})"));
            Some((
                refusal_alert_key(&p.id),
                "needs_you".to_string(),
                format!(
                    "{0}: the remote refuses the SSH key{saw}, so fetches fail and work waits. \
                     Load the key with `ssh-add --apple-use-keychain <key>`, or choose another \
                     with `mason ssh-key use <path> --project {0}`.",
                    p.id
                ),
            ))
        })
        .collect();
    out.sort();
    out
}

/// The `push-auth:<project>` alerts that are true now (a hold, with what the host said), and the
/// other alerts about keys and credentials.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = upgrade_alerts(d);
    out.extend(refusal_alerts(d, now_ms()));
    out.extend(crate::https_credentials::alerts());
    out.extend(credential_alerts(d));
    for project in d
        .pending_ssh
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        out.push((
            format!("ssh-pending:{project}"),
            "needs_you".into(),
            format!("{project}: the remote now uses SSH. Choose a key to verify access."),
        ));
    }
    for p in d.store.pauses(now_ms()).unwrap_or_default() {
        if p.mode != "landing" || p.owner != PAUSE_OWNER {
            continue;
        }
        let seen = seen_map(|m| m.get(&p.project).cloned().flatten());
        out.push((
            alert_key(&p.project),
            "landing".to_string(),
            alert_text(d, &p.project, seen.as_deref(), true),
        ));
    }
    out
}

/// Put `ssh_command` into the project's registration file (`toml_edit`, so comments survive;
/// a temporary file and a rename) and apply it with a reload.
fn write_ssh_command(d: &Arc<Daemon>, project: &str, command: &str) -> Result<(), String> {
    let file = d
        .cfg
        .config_dir
        .join("projects")
        .join(format!("{project}.toml"));
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", file.display()))?;
    doc["ssh_command"] = toml_edit::value(command);
    let tmp = file.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &file).map_err(|e| format!("{}: {e}", file.display()))?;
    d.reload_registration(project).map_err(|e| e.join("; "))?;
    Ok(())
}

/// What is wrong with a project's https credentials, per project, as of the last start or
/// registration reload (the probe runs a helper, so it is not repeated with every alert pass).
/// The text never holds what a helper answered.
static CREDENTIALS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn credentials_map<T>(f: impl FnOnce(&mut HashMap<String, String>) -> T) -> T {
    f(CREDENTIALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default))
}

pub fn credentials_alert_key(project: &str) -> String {
    format!("git-credentials:{project}")
}

/// The `url` of remote `remote` in the repository's own `.git/config`, read from the file (no git
/// run, no config command). `remote` may already be a URL.
pub fn repo_remote_url(repo: &Path, remote: &str) -> Option<String> {
    if remote.contains("://") {
        return Some(remote.to_string());
    }
    let text = std::fs::read_to_string(repo.join(".git").join("config")).ok()?;
    let mut inside = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            let head = l.trim_start_matches('[').split(']').next().unwrap_or("");
            let mut it = head.splitn(2, char::is_whitespace);
            let sect = it.next().unwrap_or("");
            let name = it.next().unwrap_or("").trim().trim_matches('"');
            inside = sect.eq_ignore_ascii_case("remote") && name == remote;
        } else if inside {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case("url") {
                    return Some(v.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    None
}

/// The line to add to the registration: the `gh` form when `gh` is on PATH.
pub fn credential_advice(project: &str) -> String {
    credential_advice_for(project, None)
}

/// Like [`credential_advice`], suggesting the helper the owner's own git uses for `url` first.
pub fn credential_advice_for(project: &str, url: Option<&str>) -> String {
    if let Some(h) = url.and_then(|u| crate::https_credentials::owners_helper(u, None)) {
        return format!(
            "add `credential_helper = \"{h}\"` to ~/.config/mason/projects/{project}.toml and run `mason project reload --project {project}`"
        );
    }
    let gh = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("gh"))
            .find(|f| f.is_file())
    });
    let line = match gh {
        Some(g) => format!(
            "credential_helper = \"!{} auth git-credential\"",
            g.display()
        ),
        None if cfg!(target_os = "macos") => "credential_helper = \"osxkeychain\"".to_string(),
        None => "credential_helper = \"store\"".to_string(),
    };
    format!(
        "add `{line}` to ~/.config/mason/projects/{project}.toml and run `mason project reload --project {project}`"
    )
}

/// What is wrong with `p`'s credentials, if it has an http(s) remote. Needs the daemon's global
/// git config to be in place already when `probe` is set.
fn credential_problem(p: &crate::config::ProjectCfg, probe: bool) -> Option<String> {
    let remote = p.remote.as_deref()?;
    let url = repo_remote_url(&p.path, remote)?;
    let origin = git::credential_origin(&url)?;
    let shown = {
        // No user part in anything shown.
        let rest = url.split_once("://").map_or(url.as_str(), |x| x.1);
        let rest = rest
            .rsplit_once('@')
            .filter(|(a, _)| !a.contains('/'))
            .map_or(rest, |x| x.1);
        format!("{}://{rest}", url.split("://").next().unwrap_or("https"))
    };
    match p.credential_helper.as_deref().filter(|h| !h.trim().is_empty()) {
        None => Some(format!(
            "{}: the remote {shown} is http(s) and the registration names no `credential_helper`, so MASON's git has no credentials and every push will fail (could not read Username). {}",
            p.id,
            credential_advice_for(&p.id, Some(&url))
        )),
        Some(_) if probe && !git::credential_available(&origin) => Some(format!(
            "{}: the registration's `credential_helper` gives no password for {origin}, so pushes will fail. Check the helper (for `gh`: `gh auth status`), then run `mason project reload --project {}`",
            p.id, p.id
        )),
        Some(_) => None,
    }
}

/// Hand the registrations' git settings to the landing crate: each project's `ssh_command`, and
/// the daemon-owned global git config (with each project's `credential_helper`, scoped to its
/// own remote's host). Called at start and after a registration changes. Also looks again at
/// each https project's credentials (`git-credentials:<project>` alerts).
pub fn apply_registrations<'a>(
    data_dir: &Path,
    projects: impl Iterator<Item = &'a crate::config::ProjectCfg>,
) {
    let mut helpers: Vec<(String, String)> = vec![];
    let projects: Vec<&crate::config::ProjectCfg> = projects.collect();
    for p in &projects {
        git::set_ssh_command(&p.path, p.ssh_command.clone());
        if let (Some(h), Some(r)) = (p.credential_helper.clone(), p.remote.as_deref()) {
            if let Some(url) = repo_remote_url(&p.path, r) {
                helpers.push((url, h));
            }
        }
    }
    let file = data_dir.join("git").join("gitconfig");
    match git::write_global_config(&file, &helpers) {
        Ok(()) => git::set_global_config(Some(file)),
        Err(e) => tracing::warn!(error = %e, "cannot write the global git config"),
    }
    for p in projects {
        recheck_credentials(p);
    }
}

/// Look again at one project's credentials (a registration reload does this whether or not the
/// file changed, so an alert that came from the repository's remote is not stale after the owner
/// fixes the remote). Probes only when the registration names a helper. `true` when an alert
/// that was there is gone.
pub fn recheck_credentials(p: &crate::config::ProjectCfg) -> bool {
    let before = credential_problem_of(&p.id).is_some();
    let problem = credential_problem(p, true);
    let now = problem.is_some();
    credentials_map(|m| match problem {
        Some(t) => {
            m.insert(p.id.clone(), t);
        }
        None => {
            m.remove(&p.id);
        }
    });
    before && !now
}

/// The banner kind of an alert from [`alerts`]: the https-credentials ones (no key helps them)
/// are `git_credentials`; the push-refused holds and the `ssh-command:` upgrade stay `push_auth`.
pub fn banner_kind(key: &str, category: &str) -> &'static str {
    if key.starts_with("git-credentials:")
        || key == "credential-helper-conflict"
        || (key.starts_with("push-auth:") && category == "needs_you")
    {
        "git_credentials"
    } else {
        "push_auth"
    }
}

/// The scp form of a GitHub https remote (`git@github.com:o/r.git`); `None` for any other
/// host or an ssh remote already. Never takes anything but the existing remote's own text.
pub fn ssh_remote_url(url: &str) -> Option<String> {
    let u = url.trim();
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return None;
    }
    let (_, rest) = u.split_once("://")?;
    let (_, path) = rest.split_once('/')?;
    if path.contains('@') || u.contains(['?', '#']) {
        return None;
    }
    let repo = github_repo(u)?;
    if !repo.split('/').all(|part| {
        !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    }) {
        return None;
    }
    Some(format!("git@github.com:{repo}.git"))
}

/// Switch `project`'s repository remote from its GitHub https URL to the SSH form, then look at
/// the credentials again. `Ok` has the new URL.
pub fn use_ssh(d: &Arc<Daemon>, project: &str) -> Result<Value, String> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| format!("no project {project:?}"))?;
    let p = d.project(pid).ok_or("no such project")?;
    let remote = p.remote.clone().ok_or("the project has no remote")?;
    if remote.contains("://") || remote.contains(':') || remote.contains('/') {
        return Err(format!(
            "{project}'s registration names a URL, not a remote of the repository; change `remote` in the registration"
        ));
    }
    let url = repo_remote_url(&p.path, &remote).ok_or("the repository has no such remote")?;
    let new = ssh_remote_url(&url).ok_or_else(|| {
        format!(
            "{project}'s remote is not a GitHub https URL, so there is no SSH form to switch to"
        )
    })?;
    git::run(&p.path, &["remote", "set-url", &remote, &new])
        .map_err(|e| e.stderr.trim().to_string())?;
    d.pending_ssh
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(project.into());
    let cleared = recheck_credentials(p);
    crate::https_credentials::refresh_project(d, p);
    crate::attention::sync_alerts(d);
    Ok(json!({"ok": true, "url": new, "cleared": cleared}))
}

/// What is wrong with `project`'s credentials as of the last look, if anything.
pub fn credential_problem_of(project: &str) -> Option<String> {
    credentials_map(|m| m.get(project).cloned())
}

/// The `git-credentials:<project>` alerts that are true now.
pub fn credential_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let known: Vec<String> = d.projects().values().map(|p| p.id.clone()).collect();
    let mut out: Vec<_> = credentials_map(|m| {
        m.iter()
            .filter(|(k, _)| known.contains(k))
            .map(|(k, v)| (credentials_alert_key(k), "needs_you".to_string(), v.clone()))
            .collect()
    });
    out.sort();
    out
}

/// `core.sshCommand` in the repository's own config, read from the file (no git, no code run).
fn repo_ssh_command(repo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(repo.join(".git").join("config")).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("sshcommand")
            .then(|| v.trim().to_string())
    })
}

/// Projects whose repository has a `core.sshCommand` and whose registration has no
/// `ssh_command`: the daemon no longer reads the repository's, and does not adopt it, since an
/// agent could have written it.
pub fn upgrade_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    d.projects()
        .values()
        .filter(|p| p.ssh_command.is_none())
        .filter_map(|p| {
            let v = repo_ssh_command(&p.path)?;
            Some((
                format!("ssh-command:{}", p.id),
                "needs_you".to_string(),
                format!(
                    "{}: the repository's .git/config has `core.sshCommand = {v}`, which MASON no \
                     longer uses (an agent can write that file). To keep using that key run \
                     `mason ssh-key use <path-to-key>`, or set `ssh_command` in the project's \
                     registration file",
                    p.id
                ),
            ))
        })
        .collect()
}

/// The URL of `remote` in the repository at `path` (`remote` may already be a URL).
pub(crate) fn remote_url(path: &Path, remote: &str) -> Option<String> {
    if remote.contains(':') || remote.contains('/') {
        return Some(remote.to_string());
    }
    git::run(path, &["remote", "get-url", remote]).ok()
}

/// `owner/repo` of a GitHub remote URL (https, scp-like or ssh), if it is one.
pub fn github_repo(url: &str) -> Option<String> {
    let u = url.trim();
    let rest = ["https://", "http://", "ssh://", "git://"]
        .iter()
        .find_map(|s| u.strip_prefix(s))
        .map(|r| r.rsplit_once('@').map_or(r, |(_, h)| h))
        .map(|r| r.split_once('/'))
        .unwrap_or_else(|| {
            // scp-like: git@github.com:owner/repo.git
            let r = u.rsplit_once('@').map_or(u, |(_, h)| h);
            r.split_once(':')
        })?;
    let (host, path) = rest;
    let host = host.split(':').next().unwrap_or(host);
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut it = path.split('/');
    match (it.next(), it.next(), it.next()) {
        (Some(o), Some(r), None) if !o.is_empty() && !r.is_empty() => Some(format!("{o}/{r}")),
        _ => None,
    }
}

// ---- the candidates ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Key {
    /// The private key's file, if there is one.
    pub path: Option<PathBuf>,
    pub fingerprint: String,
    pub comment: String,
    pub in_agent: bool,
    pub encrypted: bool,
    pub on_owner_account: bool,
    pub seen_as: Option<String>,
}

impl Key {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "fingerprint": self.fingerprint,
            "comment": self.comment,
            "in_agent": self.in_agent,
            "encrypted": self.encrypted,
            "on_owner_account": self.on_owner_account,
            "seen_as": self.seen_as,
        })
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `ssh-keygen -lf` of public key text: `(fingerprint, comment)`.
fn fingerprint_of(pub_text: &str) -> Option<(String, String)> {
    let mut c = Command::new("ssh-keygen")
        .args(["-lf", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    use std::io::Write;
    c.stdin.take()?.write_all(pub_text.as_bytes()).ok()?;
    let out = c.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let mut it = line.split_whitespace();
    it.next()?; // bits
    let fp = it.next()?.to_string();
    let rest: Vec<&str> = it.collect();
    // The last word is the type, "(ED25519)"; what is before it is the comment.
    let comment = rest
        .split_last()
        .map_or(String::new(), |(_, c)| c.join(" "));
    Some((fp, comment))
}

fn agent_keys() -> Vec<(String, String)> {
    let Ok(o) = proc::output(Command::new("ssh-add").arg("-L"), TOOL_TIMEOUT) else {
        return vec![];
    };
    if !o.status.success() {
        return vec![];
    }
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.starts_with("ssh-") || l.starts_with("ecdsa-") || l.starts_with("sk-"))
        .filter_map(fingerprint_of)
        .collect()
}

/// Is the private key at `path` protected by a passphrase? `ssh-keygen -y -P ''` fails only then.
fn is_encrypted(path: &Path) -> bool {
    proc::output(
        Command::new("ssh-keygen")
            .args(["-y", "-P", "", "-f"])
            .arg(path),
        TOOL_TIMEOUT,
    )
    .map_or(true, |o| !o.status.success())
}

/// The fingerprints on the account's public key page (`<base>/<owner>.keys`). `None` if the page
/// could not be read. The base is `https://github.com` unless `MASON_GITHUB_URL` says otherwise.
fn account_fingerprints(owner: &str) -> Option<Vec<String>> {
    let base = std::env::var("MASON_GITHUB_URL").unwrap_or_else(|_| "https://github.com".into());
    let o = proc::output(
        Command::new(mason_adapter_api::http::curl_program())
            .args(["-fsS", "--max-time", "10"])
            .arg(format!("{base}/{owner}.keys")),
        TOOL_TIMEOUT,
    )
    .ok()
    .filter(|o| o.status.success())?;
    Some(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| fingerprint_of(l).map(|f| f.0))
            .collect(),
    )
}

/// The user GitHub says a key belongs to (`Hi <user>!`). Only possible when the key can sign
/// without asking: in the agent, or without a passphrase.
fn github_user_of(path: &Path) -> Option<String> {
    let host = std::env::var("MASON_GITHUB_SSH").unwrap_or_else(|_| "git@github.com".into());
    let o = proc::output(
        Command::new("ssh")
            .args(["-T", "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"])
            .args(["-o", "ConnectTimeout=10", "-i"])
            .arg(path)
            .arg(host),
        TOOL_TIMEOUT,
    )
    .ok()?;
    let text = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
    let rest = text.split("Hi ").nth(1)?;
    let user: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!user.is_empty()).then_some(user)
}

/// The keys in `ssh_dir` (every `*.pub` with its private key beside it) and in the agent, without
/// the questions that cost a round trip.
fn candidates(ssh_dir: &Path) -> Vec<Key> {
    let agent = agent_keys();
    let mut out: Vec<Key> = vec![];
    let mut files: Vec<PathBuf> = std::fs::read_dir(ssh_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "pub"))
        .collect();
    files.sort();
    for pubf in files {
        let private = pubf.with_extension("");
        if !private.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&pubf) else {
            continue;
        };
        let Some((fp, comment)) = fingerprint_of(&text) else {
            continue;
        };
        out.push(Key {
            in_agent: agent.iter().any(|(f, _)| *f == fp),
            path: Some(private),
            fingerprint: fp,
            comment,
            encrypted: false,
            on_owner_account: false,
            seen_as: None,
        });
    }
    for (fp, comment) in agent {
        if !out.iter().any(|k| k.fingerprint == fp) {
            out.push(Key {
                path: None,
                fingerprint: fp,
                comment,
                in_agent: true,
                encrypted: false,
                on_owner_account: false,
                seen_as: None,
            });
        }
    }
    out
}

/// The account a project's remote belongs to, for GitHub remotes.
fn remote_owner(d: &Daemon, project: &str) -> Option<String> {
    let p = d.project(d.project_id_by_name(project)?)?;
    let url = remote_url(&p.path, p.remote.as_deref()?)?;
    github_repo(&url)?.split('/').next().map(String::from)
}

/// Every candidate key for `project`, the owner's account first.
pub fn list(d: &Daemon, project: &str) -> Result<Vec<Key>, String> {
    d.project_id_by_name(project)
        .ok_or_else(|| format!("no project {project:?}"))?;
    let dir = home().ok_or("no home directory")?.join(".ssh");
    Ok(list_in(&dir, remote_owner(d, project).as_deref()))
}

pub fn list_in(ssh_dir: &Path, owner: Option<&str>) -> Vec<Key> {
    let mut keys = candidates(ssh_dir);
    let on_account = owner.and_then(account_fingerprints);
    std::thread::scope(|s| {
        for k in keys.iter_mut() {
            let on_account = on_account.as_ref();
            s.spawn(move || {
                if let Some(p) = k.path.as_deref() {
                    k.encrypted = is_encrypted(p);
                }
                k.on_owner_account = on_account.is_some_and(|f| f.contains(&k.fingerprint));
                if owner.is_some() && (k.in_agent || !k.encrypted) {
                    if let Some(p) = k.path.as_deref() {
                        k.seen_as = github_user_of(p);
                    }
                }
            });
        }
    });
    keys.sort_by_key(|k| (!k.on_owner_account, k.path.is_none()));
    keys
}

// ---- choosing ----------------------------------------------------------------------------

fn shell_word(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+=@%~".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// The `core.sshCommand` that uses only `key`.
pub fn ssh_command(key: &Path) -> String {
    let mut c = format!(
        "/usr/bin/ssh -i {} -o IdentitiesOnly=yes",
        shell_word(&key.display().to_string())
    );
    if cfg!(target_os = "macos") {
        c.push_str(" -o UseKeychain=yes -o AddKeysToAgent=yes");
    }
    c
}

/// The helper's file name: a `.cmd` on Windows (it opens a PowerShell dialog), a shell script
/// elsewhere.
pub fn askpass_file_name() -> &'static str {
    if cfg!(windows) {
        "mason-askpass.cmd"
    } else {
        "mason-askpass.sh"
    }
}

/// Where the askpass helper is: `MASON_ASKPASS`, else beside the running binary.
pub fn askpass_script() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MASON_ASKPASS") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = askpass_file_name();
    [
        dir.join(name),
        dir.join("../packaging").join(name),
        dir.join("../../packaging").join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Add `key` to the agent and the Keychain. `ssh-add` asks for the passphrase through `askpass`
/// (a dialog on this Mac); the passphrase is never seen here. `ssh_add` is `/usr/bin/ssh-add`
/// unless `MASON_SSH_ADD` says otherwise.
pub fn unlock(key: &Path, askpass: Option<&Path>) -> Result<(), String> {
    if !cfg!(target_os = "macos") && std::env::var_os("MASON_SSH_ADD").is_none() {
        return Err(format!(
            "this key has a passphrase and this host cannot ask for it: run `ssh-add {}` on the daemon's host by hand",
            key.display()
        ));
    }
    let askpass = askpass.ok_or(
        "the passphrase dialog (mason-askpass.sh) is not installed beside masond; run `ssh-add --apple-use-keychain <key>` by hand",
    )?;
    let bin = std::env::var("MASON_SSH_ADD").unwrap_or_else(|_| "/usr/bin/ssh-add".into());
    let mut cmd = Command::new(bin);
    if cfg!(target_os = "macos") && std::env::var_os("MASON_SSH_ADD").is_none() {
        cmd.arg("--apple-use-keychain");
    }
    cmd.arg(key)
        .env("SSH_ASKPASS", askpass)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env(
            "DISPLAY",
            std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into()),
        );
    // The owner has to see the dialog and answer it; that is not a step to hurry.
    let o = proc::output(&mut cmd, Duration::from_secs(180))
        .map_err(|e| format!("ssh-add did not finish: {e:?}"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ssh-add did not add the key (cancelled, or the passphrase was wrong): {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

/// Use `path` for `project`'s remote. `Ok` has what happened; `Err` is why the key was not
/// accepted (the hold stays).
pub fn choose(d: &Arc<Daemon>, project: &str, path: &str) -> Result<Value, String> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| format!("no project {project:?}"))?;
    let p = d.project(pid).ok_or("no such project")?;
    let remote = p.remote.clone().ok_or("the project has no remote")?;
    let dir = home().ok_or("no home directory")?.join(".ssh");
    choose_in(
        d,
        project,
        &p.path,
        &remote,
        &dir,
        path,
        askpass_script().as_deref(),
    )
}

pub fn choose_in(
    d: &Arc<Daemon>,
    project: &str,
    repo: &Path,
    remote: &str,
    ssh_dir: &Path,
    path: &str,
    askpass: Option<&Path>,
) -> Result<Value, String> {
    if repo_remote_url(repo, remote).is_some_and(|u| git::credential_origin(&u).is_some()) {
        return Err(format!(
            "{project}'s remote is https, so an SSH key is not used; switch the remote to SSH or add a credential_helper"
        ));
    }
    let wanted = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    // Only a key that was offered: a request cannot point git at an arbitrary file.
    let key = candidates(ssh_dir)
        .into_iter()
        .find(|k| {
            k.path
                .as_ref()
                .and_then(|p| std::fs::canonicalize(p).ok())
                .is_some_and(|p| p == wanted)
        })
        .ok_or_else(|| format!("{path} is not one of the keys in {}", ssh_dir.display()))?;
    let key_path = key.path.clone().unwrap_or(wanted);
    write_ssh_command(d, project, &ssh_command(&key_path))?;
    let mut unlocked = false;
    if !key.in_agent && is_encrypted(&key_path) {
        unlock(&key_path, askpass)?;
        unlocked = true;
    }
    match git::run(repo, &["ls-remote", remote, "HEAD"]) {
        Ok(_) => {
            d.pending_ssh
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(project);
            lift(d, project);
            crate::attention::sync_alerts(d);
            Ok(json!({"ok": true, "unlocked": unlocked, "path": key_path.display().to_string()}))
        }
        Err(e) => Err(format!(
            "the remote still refuses this key; landing stays held: {}",
            e.stderr.trim()
        )),
    }
}

/// Raise the hold for a failure whose text the host's refusal is in; `true` if it was one.
pub fn hold_if_refused(d: &Arc<Daemon>, project: &str, text: &str) -> bool {
    match git::auth_failure(text) {
        Some(a) => {
            hold(d, project, a.seen_as);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod git_credentials_tests {
    use super::*;

    #[test]
    fn a_github_https_remote_becomes_the_scp_form_and_nothing_else_does() {
        for u in [
            "https://github.com/o/r.git",
            "https://github.com/o/r",
            "https://user@github.com/o/r.git",
            "http://github.com/o/r/",
        ] {
            assert_eq!(
                ssh_remote_url(u).as_deref(),
                Some("git@github.com:o/r.git"),
                "{u}"
            );
        }
        for u in [
            "https://gitlab.com/o/r.git",
            "https://example.org/@github.com/o/r.git",
            "https://github.com/../r.git",
            "https://example.org/o/r",
            "git@github.com:o/r.git",
            "ssh://git@github.com/o/r.git",
            "https://github.com/o",
        ] {
            assert_eq!(ssh_remote_url(u), None, "{u}");
        }
    }

    #[test]
    fn only_the_https_credentials_alerts_get_their_own_banner_kind() {
        assert_eq!(
            banner_kind("git-credentials:p", "needs_you"),
            "git_credentials"
        );
        assert_eq!(banner_kind("push-auth:p", "needs_you"), "git_credentials");
        assert_eq!(banner_kind("push-auth:p", "landing"), "push_auth");
        assert_eq!(banner_kind("ssh-command:p", "needs_you"), "push_auth");
    }
}
