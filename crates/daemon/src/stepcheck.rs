// SPDX-License-Identifier: GPL-3.0-or-later

//! The checks of a New Project setup step (task 2115). A step may name one `check`; when the
//! owner ticks the step done, the daemon runs it and says what it found.
//!
//! The list is closed and every check only reads state: `file:<path>`, `env:<NAME>`,
//! `host_token:<provider>:<token_ref>[:scopes]`, `tool:<machine>:<name>` and `remote:<url>`. The
//! daemon never runs a command the agent or the owner wrote. A secret is never read into a
//! message: a `file:` check looks at the file's metadata only, and a token is used only to ask the
//! host who it belongs to.

use mason_adapter_api::service::{Account, ApiError, ErrorKind};
use std::path::{Path, PathBuf};

/// One check, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// A regular file, mode 0600 or stricter, under the config directory.
    File(PathBuf),
    /// An environment variable that is set in masond's environment.
    Env(String),
    /// A token that works on a host, and has these scopes when the host reports them.
    HostToken {
        provider: String,
        token_ref: String,
        scopes: Vec<String>,
    },
    /// A tool the inventory of a machine lists.
    Tool { machine: String, name: String },
    /// A repository `git ls-remote` can reach.
    Remote(String),
}

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok(String),
    Failed(String),
    /// The daemon cannot tell; the owner may tick the step by hand.
    Unknown(String),
}

impl Outcome {
    pub fn status(&self) -> &'static str {
        match self {
            Outcome::Ok(_) => "ok",
            Outcome::Failed(_) => "failed",
            Outcome::Unknown(_) => "unknown",
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Outcome::Ok(t) | Outcome::Failed(t) | Outcome::Unknown(t) => t,
        }
    }
}

/// What the checks may ask of the outside world; tests give a fake.
pub trait Probe {
    fn env_var(&self, name: &str) -> Option<String>;
    /// Who the token belongs to, on the host called `provider`.
    fn whoami(&self, provider: &str, token_ref: &str) -> Result<Account, ApiError>;
    /// The tools the inventory of `machine` lists, or `None` when there is no inventory.
    fn tools(&self, machine: &str) -> Option<Vec<String>>;
    /// Whether `git ls-remote` reaches `url`: `Err` says why not.
    fn ls_remote(&self, url: &str) -> Result<(), String>;
}

fn word(s: &str, what: &str) -> Result<(), String> {
    if s.is_empty()
        || s.len() > 100
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
    {
        return Err(format!(
            "{what} {s:?}: letters, digits, - _ . and + only (at most 100)"
        ));
    }
    Ok(())
}

/// Read a check. Syntax only: [`validate`] adds the rules that need the configuration.
pub fn parse(text: &str) -> Result<Check, String> {
    let (kind, rest) = text.split_once(':').unwrap_or((text, ""));
    let bad = |what: &str| format!("check {text:?}: {what}");
    match kind {
        "file" => {
            if rest.is_empty() {
                return Err(bad("file:<path> needs a path"));
            }
            Ok(Check::File(PathBuf::from(rest)))
        }
        "env" => {
            let ok = !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if !ok {
                return Err(bad("env:<NAME> needs a name in capitals, digits and _"));
            }
            Ok(Check::Env(rest.into()))
        }
        "host_token" => {
            let (provider, r) = rest.split_once(':').unwrap_or((rest, ""));
            word(provider, "provider").map_err(|e| bad(&e))?;
            let (rkind, after) = r.split_once(':').unwrap_or((r, ""));
            if !matches!(rkind, "env" | "file") || after.is_empty() {
                return Err(bad(
                    "host_token:<provider>:<token_ref>[:scopes], the token_ref being env:NAME or file:/path",
                ));
            }
            // `file:/a/b:repo,workflow`: the scopes are what follows the last colon when that
            // has no slash in it. An env reference is `NAME[:scopes]`.
            let (value, scopes) = match after.rsplit_once(':') {
                Some((v, s)) if !s.contains('/') && !v.is_empty() => (v, s),
                _ => (after, ""),
            };
            let scopes: Vec<String> = scopes
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            for s in &scopes {
                word(s, "scope").map_err(|e| bad(&e))?;
            }
            Ok(Check::HostToken {
                provider: provider.into(),
                token_ref: format!("{rkind}:{value}"),
                scopes,
            })
        }
        "tool" => {
            let (machine, name) = rest.split_once(':').unwrap_or((rest, ""));
            word(machine, "machine").map_err(|e| bad(&e))?;
            word(name, "tool").map_err(|e| bad(&e))?;
            Ok(Check::Tool {
                machine: machine.into(),
                name: name.into(),
            })
        }
        "remote" => {
            let ok = !rest.is_empty()
                && !rest.starts_with('-')
                && !rest.contains(char::is_whitespace)
                && rest.len() <= 500;
            if !ok {
                return Err(bad("remote:<url> needs a URL or path with no spaces"));
            }
            Ok(Check::Remote(rest.into()))
        }
        _ => Err(bad(
            "one of file:<path>, env:<NAME>, host_token:<provider>:<token_ref>[:scopes], tool:<machine>:<name>, remote:<url>",
        )),
    }
}

/// Parse a check and refuse what must not be checked: a file outside the config directory, a
/// token reference [`crate::newproject::token_ref_problem`] would refuse.
pub fn validate(text: &str, config_dir: &Path) -> Result<Check, String> {
    let c = parse(text)?;
    match &c {
        Check::File(p) => {
            if let Some(m) = file_problem(p, config_dir) {
                return Err(format!("check {text:?}: {m}"));
            }
        }
        Check::HostToken { token_ref, .. } => {
            if let Some(m) = crate::newproject::token_ref_problem(token_ref, config_dir) {
                return Err(format!("check {text:?}: {m}"));
            }
        }
        _ => {}
    }
    Ok(c)
}

fn file_problem(p: &Path, config_dir: &Path) -> Option<String> {
    let ok = p.is_absolute()
        && p.starts_with(config_dir)
        && p != config_dir
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
    (!ok).then(|| {
        format!(
            "a file to check must be inside {} (give the full path)",
            config_dir.display()
        )
    })
}

/// Run a check. Reads state only.
pub fn run(check: &Check, config_dir: &Path, probe: &dyn Probe) -> Outcome {
    match check {
        Check::File(p) => file(p, config_dir),
        Check::Env(n) => {
            if probe.env_var(n).is_some_and(|v| !v.is_empty()) {
                Outcome::Ok(format!("{n} is set"))
            } else {
                Outcome::Failed(format!(
                    "{n} is not set in the daemon's environment; set it where masond starts and restart it, or use a file under {} instead",
                    config_dir.display()
                ))
            }
        }
        Check::HostToken {
            provider,
            token_ref,
            scopes,
        } => match probe.whoami(provider, token_ref) {
            Ok(a) => {
                let Some(have) = &a.scopes else {
                    return if scopes.is_empty() {
                        Outcome::Ok(format!("the token works as {}", a.login))
                    } else {
                        Outcome::Unknown(format!(
                            "the token works as {}, but {provider} does not report its scopes, so {} cannot be checked",
                            a.login,
                            scopes.join(", ")
                        ))
                    };
                };
                let missing: Vec<&String> = scopes.iter().filter(|s| !have.contains(s)).collect();
                if missing.is_empty() {
                    Outcome::Ok(format!("the token works as {}", a.login))
                } else {
                    Outcome::Failed(format!(
                        "the token works as {} but lacks the scope {}: create it again with that scope",
                        a.login,
                        missing
                            .iter()
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                }
            }
            Err(e) => match e.kind {
                ErrorKind::Auth => Outcome::Failed(format!(
                    "{provider} refused the token ({}): check that it is the right one and has not expired",
                    e.detail
                )),
                ErrorKind::Unavailable | ErrorKind::RateLimited { .. } => Outcome::Unknown(
                    format!("{provider} could not be reached just now: {}", e.detail),
                ),
                _ => Outcome::Failed(format!("{provider}: {}", e.detail)),
            },
        },
        Check::Tool { machine, name } => match probe.tools(machine) {
            None => Outcome::Unknown(format!("there is no inventory of {machine} to look in")),
            Some(t) if t.iter().any(|x| x == name) => {
                Outcome::Ok(format!("{name} is on {machine}"))
            }
            Some(_) => Outcome::Failed(format!("{name} is not on {machine}")),
        },
        Check::Remote(url) => match probe.ls_remote(url) {
            Ok(()) => Outcome::Ok(format!("{url} can be reached")),
            Err(e) => Outcome::Failed(format!("git could not reach {url}: {e}")),
        },
    }
}

/// A file check looks at the metadata only: the content is never read.
fn file(p: &Path, config_dir: &Path) -> Outcome {
    if let Some(m) = file_problem(p, config_dir) {
        return Outcome::Failed(m);
    }
    let shown = p.display();
    let m = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Outcome::Failed(format!(
                "{shown} does not exist yet: create it as the step says"
            ))
        }
        Err(e) => return Outcome::Failed(format!("{shown} cannot be read: {e}")),
    };
    if !m.is_file() {
        return Outcome::Failed(format!("{shown} is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = m.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Outcome::Failed(format!(
                "{shown} is readable by others (mode {mode:04o}): run chmod 600 {shown}"
            ));
        }
        Outcome::Ok(format!("{shown} exists and only you can read it"))
    }
    #[cfg(not(unix))]
    {
        let _ = &m;
        Outcome::Ok(format!(
            "{shown} exists; owner-only permissions are not checked on this platform"
        ))
    }
}

/// The real probe: the daemon's environment, the hosts, git.
pub struct Live<'a> {
    pub d: &'a crate::daemon::Daemon,
}

impl Probe for Live<'_> {
    fn env_var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn whoami(&self, provider: &str, token_ref: &str) -> Result<Account, ApiError> {
        use mason_adapter_api::service::GitHostAdapter;
        let invalid = |e: String| ApiError::new(ErrorKind::Invalid, e);
        if provider == "github" {
            return crate::services::account_host(&self.d.cfg.newproject.github_api, token_ref)
                .map_err(|e| ApiError::new(ErrorKind::Auth, e))?
                .whoami();
        }
        let projects: Vec<crate::config::ProjectCfg> = self
            .d
            .projects()
            .values()
            .map(|p| crate::config::ProjectCfg::clone(p))
            .collect();
        crate::services::plugin_account_host(&projects, provider)
            .map_err(invalid)?
            .whoami()
    }

    fn tools(&self, _machine: &str) -> Option<Vec<String>> {
        // The machine assessment (#2114) keeps the inventory; until it exists there is none.
        None
    }

    fn ls_remote(&self, url: &str) -> Result<(), String> {
        git_ls_remote(url)
    }
}

/// `git ls-remote` against `url`, with no prompt for a password and a limit of 30 seconds.
pub fn git_ls_remote(url: &str) -> Result<(), String> {
    {
        let mut child = std::process::Command::new("git")
            .args(["ls-remote", "--exit-code", "--heads", "--", url])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("git did not start: {e}"))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(s)) => {
                    let mut err = String::new();
                    if let Some(mut e) = child.stderr.take() {
                        use std::io::Read;
                        let _ = e.read_to_string(&mut err);
                    }
                    // Exit 2 with --exit-code is "reached, but no heads": an empty repository,
                    // which is a repository.
                    return if s.success() || s.code() == Some(2) {
                        Ok(())
                    } else {
                        Err(err.lines().next().unwrap_or("it failed").to_string())
                    };
                }
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("it took longer than 30 seconds".into());
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake {
        env: HashMap<String, String>,
        account: Result<Account, ApiError>,
        tools: Option<Vec<String>>,
        remote: Result<(), String>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Fake {
                env: HashMap::new(),
                account: Ok(Account {
                    login: "me".into(),
                    scopes: None,
                }),
                tools: None,
                remote: Ok(()),
            }
        }
    }

    impl Probe for Fake {
        fn env_var(&self, n: &str) -> Option<String> {
            self.env.get(n).cloned()
        }
        fn whoami(&self, _: &str, _: &str) -> Result<Account, ApiError> {
            self.account.clone()
        }
        fn tools(&self, _: &str) -> Option<Vec<String>> {
            self.tools.clone()
        }
        fn ls_remote(&self, _: &str) -> Result<(), String> {
            self.remote.clone()
        }
    }

    fn go(check: &str, dir: &Path, f: &Fake) -> Outcome {
        run(&validate(check, dir).unwrap(), dir, f)
    }

    #[test]
    fn a_file_must_exist_and_be_regular() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let p = dir.join("tok");
        let check = format!("file:{}", p.display());
        let f = Fake::default();
        assert!(matches!(go(&check, dir, &f), Outcome::Failed(m) if m.contains("does not exist")));
        std::fs::write(&p, "SECRET-VALUE-123").unwrap();
        #[cfg(not(unix))]
        {
            let o = go(&check, dir, &f);
            assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
            assert!(!o.text().contains("SECRET"));
            assert!(!o.text().contains("only you"));
        }
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let c = format!("file:{}", sub.display());
        assert!(matches!(go(&c, dir, &f), Outcome::Failed(m) if m.contains("regular")));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let p = dir.join("tok");
        let check = format!("file:{}", p.display());
        let f = Fake::default();
        std::fs::write(&p, "SECRET-VALUE-123").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let o = go(&check, dir, &f);
        assert!(
            matches!(&o, Outcome::Failed(m) if m.contains("chmod 600")),
            "{o:?}"
        );
        assert!(!o.text().contains("SECRET"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let o = go(&check, dir, &f);
        assert!(matches!(o, Outcome::Ok(_)));
        assert!(!o.text().contains("SECRET"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(matches!(go(&check, dir, &f), Outcome::Ok(_)));
    }

    #[test]
    fn a_file_outside_the_config_directory_is_refused_at_validation() {
        let dir = Path::new("/home/x/.config/mason");
        for c in [
            "file:/etc/passwd",
            "file:/home/x/.config/mason/../../.ssh/id_rsa",
            "file:relative/path",
            "file:/home/x/.config/mason",
        ] {
            assert!(validate(c, dir).is_err(), "{c}");
        }
        assert!(validate("file:/home/x/.config/mason/p-github-token", dir).is_ok());
    }

    #[test]
    fn an_env_variable_is_set_or_not() {
        let dir = Path::new("/c");
        let mut f = Fake::default();
        assert!(matches!(go("env:MY_TOKEN", dir, &f), Outcome::Failed(m) if m.contains("not set")));
        f.env.insert("MY_TOKEN".into(), "abc".into());
        let o = go("env:MY_TOKEN", dir, &f);
        assert!(matches!(&o, Outcome::Ok(_)) && !o.text().contains("abc"));
        assert!(parse("env:lower").is_err());
    }

    #[test]
    fn a_host_token_works_is_refused_lacks_a_scope_or_cannot_be_verified() {
        let dir = Path::new("/home/x/.config/mason");
        let c = "host_token:github:file:/home/x/.config/mason/p-token:repo,workflow";
        assert_eq!(
            parse(c).unwrap(),
            Check::HostToken {
                provider: "github".into(),
                token_ref: "file:/home/x/.config/mason/p-token".into(),
                scopes: vec!["repo".into(), "workflow".into()],
            }
        );
        let mut f = Fake::default();
        // Scopes unknown: the token works, but the scopes cannot be verified.
        assert!(matches!(go(c, dir, &f), Outcome::Unknown(m) if m.contains("scopes")));
        // Without scopes asked for, working is enough.
        let bare = "host_token:github:file:/home/x/.config/mason/p-token";
        assert!(matches!(go(bare, dir, &f), Outcome::Ok(_)));
        f.account = Ok(Account {
            login: "me".into(),
            scopes: Some(vec!["repo".into()]),
        });
        assert!(matches!(go(c, dir, &f), Outcome::Failed(m) if m.contains("workflow")));
        f.account = Ok(Account {
            login: "me".into(),
            scopes: Some(vec!["repo".into(), "workflow".into()]),
        });
        assert!(matches!(go(c, dir, &f), Outcome::Ok(_)));
        f.account = Err(ApiError::new(ErrorKind::Auth, "401 Bad credentials"));
        assert!(matches!(go(c, dir, &f), Outcome::Failed(m) if m.contains("refused")));
        f.account = Err(ApiError::new(ErrorKind::Unavailable, "no answer"));
        assert!(matches!(go(c, dir, &f), Outcome::Unknown(_)));
        // A token reference outside the config directory is refused.
        assert!(validate("host_token:github:file:/etc/passwd", dir).is_err());
        assert_eq!(
            parse("host_token:github:env:GITHUB_TOKEN:repo").unwrap(),
            Check::HostToken {
                provider: "github".into(),
                token_ref: "env:GITHUB_TOKEN".into(),
                scopes: vec!["repo".into()],
            }
        );
    }

    #[test]
    fn a_tool_is_looked_up_in_the_inventory() {
        let dir = Path::new("/c");
        let mut f = Fake::default();
        assert!(matches!(
            go("tool:marmot:xcodebuild", dir, &f),
            Outcome::Unknown(_)
        ));
        f.tools = Some(vec!["git".into(), "xcodebuild".into()]);
        assert!(matches!(
            go("tool:marmot:xcodebuild", dir, &f),
            Outcome::Ok(_)
        ));
        assert!(
            matches!(go("tool:marmot:gradle", dir, &f), Outcome::Failed(m) if m.contains("gradle"))
        );
    }

    #[test]
    fn a_remote_is_reached_or_not() {
        let dir = Path::new("/c");
        let mut f = Fake::default();
        assert!(matches!(
            go("remote:https://x.example/a.git", dir, &f),
            Outcome::Ok(_)
        ));
        f.remote = Err("not found".into());
        assert!(
            matches!(go("remote:https://x.example/a.git", dir, &f), Outcome::Failed(m) if m.contains("not found"))
        );
        for bad in [
            "remote:",
            "remote:--upload-pack=x",
            "remote:a b",
            "shell:ls",
            "tool:m",
            "tool:m:a b",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_live_probe_reaches_a_bare_repository_and_not_a_missing_one() {
        let t = tempfile::tempdir().unwrap();
        let bare = t.path().join("r.git");
        let ok = std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&bare)
            .status()
            .unwrap();
        assert!(ok.success());
        assert!(git_ls_remote(&bare.display().to_string()).is_ok());
        assert!(git_ls_remote(&t.path().join("nope.git").display().to_string()).is_err());
    }
}
