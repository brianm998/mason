// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /releases/version`: gathers the facts the version engine reads (the remote's tags,
//! the local tags, MASON's records, the base commit's release.toml and version and build
//! files, the hooks) and returns the engine's answer. The rules are `mason_releases::history`;
//! nothing here decides a version.
//!
//! The provider's view of unrecorded tags is not read yet (#1696 feeds visibility into the
//! records this reads), so a tag with no record counts as public.

use super::Missing;
use crate::config::ProjectCfg;
use crate::Daemon;
use mason_core::*;
use mason_engine::World;
use mason_landing::git;
use mason_releases::write::read_capture;
use mason_releases::{plan, BuildSource, Config, Entry, Facts, Plan, Record, Scheme, Train};
use serde_json::{json, Value};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Why the answer could not be made.
#[derive(Debug)]
pub enum Error {
    Missing(Missing),
    /// The project cannot say: no release.toml, an unreadable remote, a hook that failed.
    Cannot(String),
}

impl From<Missing> for Error {
    fn from(m: Missing) -> Self {
        Error::Missing(m)
    }
}

const HOOK_LIMIT: Duration = Duration::from_secs(60);

/// Run a hook command in the checkout and return its trimmed output.
fn hook(dir: &std::path::Path, cmd: &str) -> Result<String, String> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {cmd:?}: {e}"))?;
    let mut out = child.stdout.take().ok_or("no output pipe")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() > HOOK_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{cmd:?} did not finish in {} s",
                    HOOK_LIMIT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("{cmd:?}: {e}")),
        }
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("{cmd:?} exited with {status}"));
    }
    Ok(text.trim().to_string())
}

/// The date as `YYYY.MM.DD` (UTC), for `calver`.
fn calver(now_ms: u64) -> String {
    let days = (now_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}.{month:02}.{day:02}")
}

/// The part of a project the version rules read: where the checkout is, the base branch and
/// the remote's name.
#[derive(Clone, Debug)]
pub struct Repo {
    pub path: std::path::PathBuf,
    pub base: String,
    pub remote: Option<String>,
}

impl Repo {
    pub fn base_ref(&self) -> String {
        match &self.remote {
            Some(r) => format!("{r}/{}", self.base),
            None => self.base.clone(),
        }
    }
}

impl From<&ProjectCfg> for Repo {
    fn from(p: &ProjectCfg) -> Repo {
        Repo {
            path: p.path.clone(),
            base: p.base.clone(),
            remote: p.remote.clone(),
        }
    }
}

pub(crate) fn show(p: &Repo, path: &str) -> Option<String> {
    // Kept by the commit the base names: a pass that asks again starts no git.
    crate::tip_cache::show(&p.path, &p.base_ref(), path)
}

/// The train's configuration at the base commit.
pub fn config_of(p: &ProjectCfg) -> Result<Config, String> {
    config_in(&Repo::from(p))
}

/// The train's configuration at the base commit of `p`.
pub fn config_in(p: &Repo) -> Result<Config, String> {
    let text = show(p, ".mason/release.toml")
        .ok_or("the base branch has no .mason/release.toml, so there are no trains")?;
    mason_releases::parse(&text).map_err(|e| {
        format!(
            "release.toml does not parse: {}",
            e.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        )
    })
}

fn project(w: &World, d: &Daemon, name: &str) -> Result<(ProjectId, ProjectCfg), Missing> {
    let pid = w
        .projects
        .values()
        .find(|p| p.name == name)
        .map(|p| p.id)
        .ok_or_else(|| Missing::Project(name.to_string()))?;
    let cfg = d
        .project(pid)
        .cloned()
        .ok_or_else(|| Missing::Project(name.to_string()))?;
    Ok((pid, cfg))
}

fn tag_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// The facts about `train`: everything the engine reads, gathered without deciding anything.
pub(crate) fn gather(
    w: &World,
    pid: ProjectId,
    p: &Repo,
    train: &Train,
    now_ms: u64,
) -> Result<Facts, String> {
    let local = git::run(&p.path, &["tag", "--list"]).map_err(|e| e.to_string())?;
    let local_tags = tag_lines(&local);
    // The remote is the authority; a project with no remote has only its own tags.
    let remote_tags = match &p.remote {
        Some(r) => {
            let out = git::run(&p.path, &["ls-remote", "--tags", "--refs", r])
                .map_err(|e| format!("cannot read the tags of remote {r}: {e}"))?;
            mason_releases::tags::parse_ls_remote(&out)
        }
        None => local_tags.clone(),
    };
    let records = w
        .releases
        .values()
        .filter(|r| r.project == pid && r.train == train.name)
        .map(|r| Record {
            tag: r.tag.clone(),
            version: r.version.clone(),
            build: r.build,
            public: matches!(
                r.visibility,
                ReleaseVisibility::Public | ReleaseVisibility::Superseded
            ),
        })
        .collect();
    let mut f = Facts {
        remote_tags,
        local_tags,
        records,
        ..Default::default()
    };
    if let BuildSource::Files(rules) = &train.build.source {
        for r in rules {
            if let Some(t) = show(p, &r.path) {
                let vals = read_capture(&t, &r.pattern)?;
                f.build_files
                    .extend(vals.iter().filter_map(|v| v.trim().parse::<u64>().ok()));
            }
        }
    }
    f.files_version = train.version.files.iter().find_map(|r| {
        let t = show(p, &r.path)?;
        read_capture(&t, &r.pattern).ok()?.into_iter().next()
    });
    if let Some(cmd) = &train.build.store_hook {
        let out = hook(&p.path, cmd)?;
        f.store_build = Some(
            out.parse()
                .map_err(|_| format!("the store hook printed {out:?}, not a build number"))?,
        );
    }
    match train.version.scheme {
        Scheme::Calver => f.calver = Some(calver(now_ms)),
        Scheme::Script => {
            if let Some(cmd) = &train.version.next {
                f.script = Some(hook(&p.path, cmd)?);
            }
        }
        Scheme::Semver => {}
    }
    Ok(f)
}

/// The plan from facts that were gathered without the remote or a hook: the local tags, the
/// base commit's build files and version files, and the date. It is what the Releases view
/// shows; the build itself uses `gather`, which also asks the remote and runs the hooks.
pub(crate) fn plan_local(base: &Facts, p: &ProjectCfg, train: &Train, now_ms: u64) -> Option<Plan> {
    let repo = Repo::from(p);
    let mut f = base.clone();
    if let BuildSource::Files(rules) = &train.build.source {
        for r in rules {
            if let Some(t) = show(&repo, &r.path) {
                let vals = read_capture(&t, &r.pattern).ok()?;
                f.build_files
                    .extend(vals.iter().filter_map(|v| v.trim().parse::<u64>().ok()));
            }
        }
    }
    f.files_version = train.version.files.iter().find_map(|r| {
        let t = show(&repo, &r.path)?;
        read_capture(&t, &r.pattern).ok()?.into_iter().next()
    });
    if train.version.scheme == Scheme::Calver {
        f.calver = Some(calver(now_ms));
    }
    Some(plan(train, &f))
}

fn entry_json(e: &Option<Entry>) -> Value {
    match e {
        Some(e) => {
            json!({"version": e.version, "build": e.build, "tag": e.tag, "public": e.public})
        }
        None => Value::Null,
    }
}

/// The JSON of a plan, and of the verdict on `check` when one is typed.
pub fn plan_json(project: &str, train: &str, plan: &Plan, check: Option<&str>) -> Value {
    let verdict = check.map(|typed| match plan.check(typed) {
        Ok(v) => json!({"version": v.version, "ok": true, "build": v.build, "tag": v.tag}),
        Err(r) => json!({
            "version": typed, "ok": false, "rule": r.rule.name(), "message": r.message,
        }),
    });
    json!({
        "project": project,
        "train": train,
        "scheme": match plan.scheme {
            Scheme::Semver => "semver",
            Scheme::Calver => "calver",
            Scheme::Script => "script",
        },
        "tag_pattern": plan.tag_pattern,
        "last_public": entry_json(&plan.last_public),
        "newest": entry_json(&plan.newest),
        "default_version": plan.default_version,
        "next_build": plan.next_build,
        "check": verdict,
    })
}

/// `GET /releases/version?project=&train=&check=`.
pub fn version_json(
    d: &Daemon,
    project_name: &str,
    train: Option<&str>,
    check: Option<&str>,
) -> Result<Value, Error> {
    let w = d.world().map_err(|e| Error::Cannot(e.to_string()))?;
    let (pid, p) = project(&w, d, project_name)?;
    let cfg = config_of(&p).map_err(Error::Cannot)?;
    let t = match train {
        Some(n) => cfg.train(n).ok_or_else(|| Missing::Train(n.to_string()))?,
        None if cfg.trains.len() == 1 => &cfg.trains[0],
        None => {
            return Err(Error::Cannot(format!(
                "the project has {} trains; name one ({})",
                cfg.trains.len(),
                cfg.trains
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        }
    };
    let facts =
        gather(&w, pid, &Repo::from(&p), t, crate::daemon::now_ms()).map_err(Error::Cannot)?;
    Ok(plan_json(project_name, &t.name, &plan(t, &facts), check))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_date_is_civil() {
        assert_eq!(calver(0), "1970.01.01");
        assert_eq!(calver(1_796_515_200_000), "2026.12.06");
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let st = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    #[test]
    fn config_in_reads_git_once_per_base_sha() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(p.join(".mason")).unwrap();
        std::fs::write(p.join(".mason/release.toml"), "# none\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "one"]);
        let repo = Repo {
            path: p.to_path_buf(),
            base: "main".into(),
            remote: None,
        };
        let before = crate::tip_cache::git_reads();
        let first = config_in(&repo).is_ok();
        for _ in 0..5 {
            assert_eq!(config_in(&repo).is_ok(), first);
        }
        assert_eq!(crate::tip_cache::git_reads() - before, 1);
        // The base moves: the next read asks git again, once.
        std::fs::write(p.join(".mason/release.toml"), "# two\n").unwrap();
        git(p, &["commit", "-q", "-a", "-m", "two"]);
        config_in(&repo).ok();
        config_in(&repo).ok();
        assert_eq!(crate::tip_cache::git_reads() - before, 2);
        // A base without the file is remembered too, until it moves.
        git(p, &["rm", "-q", ".mason/release.toml"]);
        git(p, &["commit", "-q", "-m", "three"]);
        for _ in 0..3 {
            assert!(config_in(&repo).is_err());
        }
        assert_eq!(crate::tip_cache::git_reads() - before, 3);
        std::fs::create_dir_all(p.join(".mason")).unwrap();
        std::fs::write(p.join(".mason/release.toml"), "# four\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "four"]);
        config_in(&repo).ok();
        assert_eq!(crate::tip_cache::git_reads() - before, 4);
    }
}
