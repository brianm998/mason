// SPDX-License-Identifier: GPL-3.0-or-later

//! Does an https remote get a credential through masond's own git config? masond ignores the
//! owner's `~/.gitconfig` (#2372), so an https project works only when its registration names a
//! `credential_helper` that produces a login. This module suggests the helper the owner's own
//! git uses for the host, checks with `git credential fill` that the one in force produces a
//! credential, and says when two projects name different helpers (the daemon-owned config
//! carries one). The credential is read to see that it exists and dropped at once.

use mason_landing::git;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(30);

/// The helper used when the owner's git has none for the host.
pub const FALLBACK_HELPER: &str = "osxkeychain";

/// The helper the owner's own git would use for `url`: `git config --get-urlmatch
/// credential.helper <url>` with the user's normal config (`user_config` replaces
/// `GIT_CONFIG_GLOBAL`, for tests). An empty entry (a reset) counts as none.
pub fn owners_helper(url: &str, user_config: Option<&Path>) -> Option<String> {
    // The owner's own config, not masond's: undo what `git::command` points git at.
    let mut c = git::command();
    c.args(["config", "--get-urlmatch", "credential.helper", url])
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(f) = user_config {
        c.env("GIT_CONFIG_GLOBAL", f)
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }
    let out = run(c, None).ok()?;
    out.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(String::from)
}

/// The helper to suggest for `url`: the owner's own, else [`FALLBACK_HELPER`].
pub fn suggestion(url: &str, user_config: Option<&Path>) -> String {
    owners_helper(url, user_config).unwrap_or_else(|| FALLBACK_HELPER.to_string())
}

/// Run `c`, feed it `input`, and return its stdout when it succeeds within the deadline.
fn run(mut c: Command, input: Option<&str>) -> Result<String, String> {
    c.stdout(Stdio::piped());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    if let Some(mut si) = child.stdin.take() {
        if let Some(i) = input {
            let _ = si.write_all(i.as_bytes());
        }
    }
    let mut so = child.stdout.take().ok_or("no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = so.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let out = reader.join().unwrap_or_default();
                return if st.success() {
                    Ok(out)
                } else {
                    Err(format!("exit {:?}", st.code()))
                };
            }
            Ok(None) if start.elapsed() < DEADLINE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".into());
            }
        }
    }
}

/// Does `git credential fill` for `url`, through the git config file `config` (masond's own),
/// return a username and a password? Never prompts. The output is dropped here.
pub fn fill_works(config: &Path, url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return true;
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit('@').next().unwrap_or(host);
    let mut input = format!("protocol=https\nhost={host}\n");
    if !path.is_empty() {
        input.push_str(&format!("path={path}\n"));
    }
    input.push('\n');
    let mut c = git::command();
    c.args(["credential", "fill"])
        .env("GIT_CONFIG_GLOBAL", config)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "true")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(out) = run(c, Some(&input)) else {
        return false;
    };
    let has = |k: &str| {
        out.lines()
            .any(|l| l.strip_prefix(k).is_some_and(|v| !v.trim().is_empty()))
    };
    has("username=") && has("password=")
}

/// [`fill_works`] with `helper` (or none) as the only helper, in a throwaway config: what
/// doctor does for a registration.
pub fn helper_works(helper: Option<&str>, url: &str) -> bool {
    static N: Mutex<u32> = Mutex::new(0);
    let n = {
        let mut g = N.lock().unwrap_or_else(|e| e.into_inner());
        *g += 1;
        *g
    };
    let dir = std::env::temp_dir().join(format!("mason-cred-{}-{n}", std::process::id()));
    let file = dir.join("gitconfig");
    let ok = git::write_global_config(
        &file,
        &helper
            .map(|h| (url.to_string(), h.to_string()))
            .into_iter()
            .collect::<Vec<_>>(),
    )
    .is_ok()
        && fill_works(&file, url);
    let _ = std::fs::remove_dir_all(&dir);
    ok
}

/// What one https project needs to be checked.
pub struct Probe<'a> {
    pub project: &'a str,
    pub url: &'a str,
    pub helper: Option<&'a str>,
}

/// The helpers that differ between https projects: `Some(text)` when they do. A project with
/// none does not conflict.
pub fn conflict(probes: &[Probe]) -> Option<String> {
    let mut named: Vec<(&str, &str)> = vec![];
    for p in probes {
        if let Some(h) = p.helper.filter(|h| !h.trim().is_empty()) {
            named.push((p.project, h));
        }
    }
    let first = named.first()?.1;
    if named.iter().all(|(_, h)| *h == first) {
        return None;
    }
    let list: Vec<String> = named.iter().map(|(p, h)| format!("{p}: `{h}`")).collect();
    Some(format!(
        "https projects name different credential helpers ({}) and masond's git config carries only the first; use the same helper in every registration",
        list.join(", ")
    ))
}

/// The alert text for a project whose remote yields no credential.
pub fn failure_text(project: &str, url: &str, tried: Option<&str>, suggested: &str) -> String {
    let tried = tried.map_or("no `credential_helper`".to_string(), |h| {
        format!("`credential_helper = \"{h}\"`")
    });
    format!(
        "{project}: git got no username or password for {url} through masond's git config ({tried}); pushes will fail. Set `credential_helper = \"{suggested}\"` in the registration and run `mason project reload --project {project}`"
    )
}

/// Alerts from a set of probes against the daemon's own config file: one per project that gets
/// no credential, and one for a helper conflict. `user_config` is for tests.
pub fn evaluate(
    config: &Path,
    probes: &[Probe],
    user_config: Option<&Path>,
) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for p in probes {
        if fill_works(config, p.url) {
            continue;
        }
        out.push((
            crate::ssh_keys::alert_key(p.project),
            "needs_you".to_string(),
            failure_text(p.project, p.url, p.helper, &suggestion(p.url, user_config)),
        ));
    }
    if let Some(text) = conflict(probes) {
        out.push((
            "credential-helper-conflict".to_string(),
            "needs_you".to_string(),
            text,
        ));
    }
    out
}

static LAST: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());

/// The alerts of the last [`refresh`].
pub fn alerts() -> Vec<(String, String, String)> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The https projects: id, url and the registration's helper.
fn https_projects(d: &crate::daemon::Daemon) -> Vec<(String, String, Option<String>)> {
    d.projects()
        .values()
        .filter_map(|p| {
            let remote = p.remote.as_deref()?;
            let url = if remote.contains(':') || remote.contains('/') {
                remote.to_string()
            } else {
                git::run(&p.path, &["remote", "get-url", remote]).ok()?
            };
            url.starts_with("https://")
                .then(|| (p.id.clone(), url, p.credential_helper.clone()))
        })
        .collect()
}

/// Refresh only the reloaded project's helper result. An SSH remote needs no probe.
pub fn refresh_project(d: &crate::daemon::Daemon, p: &crate::config::ProjectCfg) {
    let key = crate::ssh_keys::alert_key(&p.id);
    let url = p
        .remote
        .as_deref()
        .and_then(|r| crate::ssh_keys::repo_remote_url(&p.path, r));
    let Some(url) = url.filter(|u| u.starts_with("https://")) else {
        LAST.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|a| a.0 != key);
        return;
    };
    let config = d.cfg.data_dir.join("git").join("gitconfig");
    let project = p.id.clone();
    let helper = p.credential_helper.clone();
    let _ = std::thread::Builder::new()
        .name("credential-check".into())
        .spawn(move || {
            let alerts = evaluate(
                &config,
                &[Probe {
                    project: &project,
                    url: &url,
                    helper: helper.as_deref(),
                }],
                None,
            );
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            last.retain(|a| a.0 != key);
            last.extend(alerts);
        });
}

fn check_all(config: &Path, found: &[(String, String, Option<String>)]) {
    let probes: Vec<Probe> = found
        .iter()
        .map(|(project, url, helper)| Probe {
            project,
            url,
            helper: helper.as_deref(),
        })
        .collect();
    let alerts = evaluate(config, &probes, None);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = alerts;
}

/// Check every https project (git and the helper run, so this is on its own thread: start and
/// reload never wait for a helper) and keep the result for [`alerts`]. A passing check clears
/// the project's alert.
pub fn spawn_refresh(d: &crate::daemon::Daemon) {
    let config = d.cfg.data_dir.join("git").join("gitconfig");
    let found = https_projects(d);
    let _ = std::thread::Builder::new()
        .name("credential-check".into())
        .spawn(move || check_all(&config, &found));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!("!{}", p.display())
    }

    #[cfg(unix)]
    #[test]
    fn the_owners_url_scoped_helper_is_suggested() {
        let d = tempfile::tempdir().unwrap();
        let h = script(d.path(), "h.sh", "true");
        let cfg = d.path().join("user");
        std::fs::write(
            &cfg,
            format!(
                "[credential]\n\thelper = osxkeychain\n[credential \"https://github.com\"]\n\thelper =\n\thelper = {h}\n"
            ),
        )
        .unwrap();
        assert_eq!(suggestion("https://github.com/o/r.git", Some(&cfg)), h);
        // A host without a scoped entry gets the unscoped one; none at all, the fallback.
        assert_eq!(
            suggestion("https://example.org/o/r", Some(&cfg)),
            "osxkeychain"
        );
        let empty = d.path().join("empty");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(
            suggestion("https://github.com/o/r", Some(&empty)),
            FALLBACK_HELPER
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_helper_raises_the_alert_and_a_working_one_clears_it() {
        let d = tempfile::tempdir().unwrap();
        let silent = script(d.path(), "silent.sh", "cat >/dev/null");
        let good = script(
            d.path(),
            "good.sh",
            "cat >/dev/null; [ \"$1\" = get ] && printf 'username=u\\npassword=p\\n'; exit 0",
        );
        let url = "https://github.com/o/r.git";
        let user = d.path().join("user");
        std::fs::write(&user, format!("[credential]\n\thelper = {good}\n")).unwrap();
        let cfg = d.path().join("gitconfig");

        git::write_global_config(&cfg, &[(url.to_string(), silent.clone())]).unwrap();
        let probes = [Probe {
            project: "p",
            url,
            helper: Some(&silent),
        }];
        let alerts = evaluate(&cfg, &probes, Some(&user));
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!(alerts[0].0, crate::ssh_keys::alert_key("p"));
        assert!(alerts[0].2.contains(&silent), "{}", alerts[0].2);
        assert!(alerts[0].2.contains(&good), "{}", alerts[0].2);

        git::write_global_config(&cfg, &[(url.to_string(), good.clone())]).unwrap();
        let probes = [Probe {
            project: "p",
            url,
            helper: Some(&good),
        }];
        assert!(evaluate(&cfg, &probes, Some(&user)).is_empty());
        assert!(helper_works(Some(&good), url));
        assert!(!helper_works(Some(&silent), url));
    }

    #[test]
    fn two_different_helpers_are_a_conflict() {
        let one = [
            Probe {
                project: "a",
                url: "https://x/a",
                helper: Some("osxkeychain"),
            },
            Probe {
                project: "b",
                url: "https://x/b",
                helper: Some("osxkeychain"),
            },
            Probe {
                project: "c",
                url: "https://x/c",
                helper: None,
            },
        ];
        assert!(conflict(&one).is_none());
        let two = [
            Probe {
                project: "a",
                url: "https://x/a",
                helper: Some("osxkeychain"),
            },
            Probe {
                project: "b",
                url: "https://x/b",
                helper: Some("!gh auth git-credential"),
            },
        ];
        let text = conflict(&two).unwrap();
        assert!(
            text.contains("a: `osxkeychain`") && text.contains("b: `!gh auth"),
            "{text}"
        );
    }
}
