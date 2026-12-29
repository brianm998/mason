// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason push` (#4316): argument parsing, the wait for the daemon's answer, and installing the
//! `pre-push` hook. The daemon does the checking and the pushing.

use crate::client::Daemon;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const USAGE: &str = "usage: mason push [--project P] [--override REASON]\n       mason push --install-hook [--project P]";

/// A parsed `mason push`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Push {
    pub project: Option<String>,
    pub override_reason: Option<String>,
    pub install_hook: bool,
}

/// The arguments after `mason push`.
pub fn parse(args: &[String]) -> Result<Push, String> {
    let mut out = Push::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--project" => out.project = Some(value("--project")?),
            "--override" => {
                let why = value("--override")?;
                if why.trim().is_empty() {
                    return Err(format!("--override needs a reason\n{USAGE}"));
                }
                out.override_reason = Some(why);
            }
            "--install-hook" => out.install_hook = true,
            x => return Err(format!("unknown argument {x:?}\n{USAGE}")),
        }
    }
    if out.install_hook && out.override_reason.is_some() {
        return Err(format!("--install-hook pushes nothing\n{USAGE}"));
    }
    Ok(out)
}

/// Git as the person runs it (their configuration and all), so the hook goes where their own
/// git looks for it.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn call(d: &Daemon, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    d.call(method, path, body).map_err(|e| e.to_string())
}

/// Run `mason push`; the process's exit code.
pub fn run(d: &Daemon, args: &[String]) -> Result<i32, String> {
    let push = parse(args)?;
    let cwd = std::env::current_dir().map_err(|e| format!("no working directory: {e}"))?;
    let top = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"])?);
    let mut body = json!({"cwd": top});
    if let Some(p) = &push.project {
        body["project"] = json!(p);
    }
    if push.install_hook {
        return install(d, &body);
    }
    let head = git(&top, &["rev-parse", "HEAD"])?;
    if !git(&top, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        eprintln!("mason: uncommitted changes are not pushed; only what is committed is");
    }
    body["head"] = json!(head);
    if let Some(why) = &push.override_reason {
        body["override"] = json!(why);
    }
    let started = call(d, "POST", "/push", Some(&body))?;
    let id = started["id"]
        .as_u64()
        .ok_or("the daemon did not start the push")?;
    let mut said = 0;
    loop {
        let s = call(d, "GET", &format!("/push/{id}"), None)?;
        for line in s["lines"].as_array().into_iter().flatten().skip(said) {
            println!("{}", line.as_str().unwrap_or_default());
            said += 1;
        }
        let r = &s["report"];
        if !r.is_null() {
            return Ok(finish(r));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Print how the push ended; 0 when it was pushed.
fn finish(r: &Value) -> i32 {
    let pushed = r["pushed"].as_bool() == Some(true);
    let message = r["message"].as_str().unwrap_or_default();
    let output = r["output"].as_str().unwrap_or_default();
    if pushed {
        println!("{message}");
        return 0;
    }
    if !output.is_empty() {
        println!("{output}");
    }
    eprintln!("mason: {message}");
    1
}

fn install(d: &Daemon, body: &Value) -> Result<i32, String> {
    let t = call(d, "POST", "/push/target", Some(body))?;
    let repo = PathBuf::from(t["path"].as_str().ok_or("no project path")?);
    let base = t["base"].as_str().ok_or("no base branch")?;
    let file = repo.join(git(&repo, &["rev-parse", "--git-path", "hooks/pre-push"])?);
    let text = mason_daemon::push::install_hook(&file, base)?;
    println!("{}:\n\n{text}", file.display());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_options_are_read_and_an_override_needs_its_reason() {
        let p = parse(&v(&["--project", "m", "--override", "ci is down"])).unwrap();
        assert_eq!(
            (p.project.as_deref(), p.override_reason.as_deref()),
            (Some("m"), Some("ci is down"))
        );
        assert!(parse(&v(&["--install-hook"])).unwrap().install_hook);
        assert!(parse(&v(&["--override"]))
            .unwrap_err()
            .contains("needs a value"));
        assert!(parse(&v(&["--override", " "]))
            .unwrap_err()
            .contains("reason"));
        assert!(parse(&v(&["--force"]))
            .unwrap_err()
            .contains("unknown argument"));
        assert!(parse(&v(&["--install-hook", "--override", "x"])).is_err());
    }
}
