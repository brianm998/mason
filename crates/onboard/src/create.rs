// SPDX-License-Identifier: GPL-3.0-or-later

//! Create a new repository from nothing and set it up for MASON: the step the New Project
//! wizard calls. `init` and `adopt` start from a repository that exists; [`create`] makes one
//! (`git init`, the starter files, a first commit), then runs the same [`crate::setup`] with
//! `land = merge`, so `.mason/` is on the base branch at once. The owner chose to create this
//! repository, so there is nothing to protect and a setup branch waiting for a merge would only
//! be friction. No daemon and no LLM in here; registering and filing tasks are the caller's.

use crate::questions::{self, Flags, Mode};
use crate::{filing_file, identity, overlay_path, Validator};
use mason_landing::git;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What the New Project session decided: the repository to make.
#[derive(Clone, Debug)]
pub struct Blueprint {
    /// The project id (lowercase letters, digits, `-` and `_`).
    pub id: String,
    /// The new directory. It may exist if it is empty.
    pub dir: PathBuf,
    /// The base branch; empty means `main`.
    pub base: String,
    pub description: String,
    /// Starter files `(relative path, contents)`: README.md, .gitignore, AGENTS.md, a build/test
    /// entry point.
    pub files: Vec<(String, String)>,
    /// A clone URL when a host created the repository; `None` is fully local.
    pub remote: Option<String>,
}

impl Blueprint {
    pub fn base_branch(&self) -> &str {
        if self.base.trim().is_empty() {
            "main"
        } else {
            self.base.trim()
        }
    }
}

/// What [`plan_create`] found. Nothing was written.
#[derive(Clone, Debug, Default, Serialize)]
pub struct CreatePlan {
    /// `(path, contents)`: repository paths, and the overlay as `projects/<id>.toml`.
    pub files: Vec<(String, String)>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// What [`create`] did.
#[derive(Clone, Debug, Serialize)]
pub struct Created {
    pub id: String,
    pub dir: PathBuf,
    pub base: String,
    pub overlay: PathBuf,
    /// Repository files committed: the starter files, then `.mason/` and the notes.
    pub files: Vec<String>,
    /// The base branch was pushed to this remote's `origin`.
    pub pushed: bool,
    /// The closing report of the setup.
    pub report: String,
    pub warnings: Vec<String>,
}

fn clean_rel(p: &str) -> Result<(), String> {
    let path = Path::new(p);
    let bad = p.is_empty()
        || path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            ) || c.as_os_str() == ".git"
        });
    if bad {
        return Err(format!(
            "starter file {p:?} must be a relative path inside the repository"
        ));
    }
    if p == ".mason" || p.starts_with(".mason/") {
        return Err(format!("starter file {p:?}: .mason/ is written by MASON"));
    }
    Ok(())
}

/// What stops the blueprint before anything is written.
fn refusals(b: &Blueprint, config_dir: &Path) -> Vec<String> {
    let mut e = vec![];
    if !questions::valid_project_id(&b.id) {
        e.push(format!(
            "project id {:?} must be lowercase letters, digits, - and _",
            b.id
        ));
    }
    if b.dir.exists() {
        match std::fs::read_dir(&b.dir) {
            Ok(mut it) => {
                if !b.dir.is_dir() || it.next().is_some() {
                    e.push(format!("{} exists and is not empty", b.dir.display()));
                }
            }
            Err(_) => e.push(format!("{} exists and is not a directory", b.dir.display())),
        }
    }
    let overlay = overlay_path(config_dir, &b.id);
    if overlay.exists() {
        e.push(format!(
            "{} already exists (project {:?} is registered); pick another id",
            overlay.display(),
            b.id
        ));
    }
    for (p, _) in &b.files {
        if let Err(x) = clean_rel(p) {
            e.push(x);
        }
    }
    e
}

fn remote_is_github(url: &str) -> bool {
    questions::parse_remote(url).is_some_and(|r| r.host == "github.com")
}

/// The flags for this blueprint: the caller's choices stay, what they left open is filled from
/// the blueprint (tracker, landing, base, id, and `land`).
fn derive_flags(b: &Blueprint, choices: &Flags) -> Flags {
    let mut f = choices.clone();
    f.yes = true;
    f.force = false;
    f.no_prove = true;
    f.prove_only = false;
    f.id = Some(b.id.clone());
    f.base = Some(b.base_branch().to_string());
    if f.tracker.is_none() {
        let t = match &b.remote {
            Some(u) if remote_is_github(u) => "github",
            _ => "local",
        };
        f.tracker = Some(t.into());
    }
    if f.landing.is_none() {
        f.landing = Some("direct".into());
    }
    f.land = Some(if b.remote.is_some() { "push" } else { "merge" }.into());
    f
}

/// What would be written. Writes nothing and runs nothing.
pub fn plan_create(b: &Blueprint, choices: &Flags, config_dir: &Path) -> CreatePlan {
    let mut p = CreatePlan {
        errors: refusals(b, config_dir),
        ..Default::default()
    };
    if !p.errors.is_empty() {
        return p;
    }
    let flags = derive_flags(b, choices);
    let remote = b.remote.as_deref().and_then(questions::parse_remote);
    let d = questions::Detected {
        root: b.dir.clone(),
        id: b.id.clone(),
        remote_name: b.remote.as_ref().map(|_| "origin".to_string()),
        remote,
        branch: b.base_branch().to_string(),
        ..Default::default()
    };
    let a = match questions::resolve(
        &flags,
        &d,
        &mut Mode {
            interactive: false,
            ask: &mut |_| None,
        },
        &mut |_| {},
    ) {
        Ok(a) => a,
        Err(e) => {
            p.errors.push(e);
            return p;
        }
    };
    p.warnings.extend(a.warnings.iter().cloned());
    let test_cmd = a.test.clone().unwrap_or_else(|| "true".to_string());
    p.files.extend(b.files.iter().cloned());
    p.files.push((
        ".mason/mason.toml".into(),
        questions::render_mason_toml(a.workflow, &[]),
    ));
    p.files.push((
        ".mason/landing.toml".into(),
        questions::render_landing_toml(a.workflow, a.landing, &a.base),
    ));
    let target = filing_file(|f| b.files.iter().any(|(p, _)| p == f));
    let existing = b
        .files
        .iter()
        .find(|(p, _)| p == target)
        .map(|(_, t)| t.as_str())
        .unwrap_or("");
    if let Some(text) = questions::with_filing(existing) {
        p.files.retain(|(p, _)| p != target);
        p.files.push((target.to_string(), text));
    }
    p.files.push((
        format!("projects/{}.toml", a.id),
        questions::render_overlay(&a, &d, &test_cmd),
    ));
    p
}

/// Make the repository and set it up. On any failure what this call made is removed again: the
/// directory only if `create` made it (a pre-existing empty one is emptied and kept), the
/// overlay and machine files only if `create` wrote them. A push to a remote cannot be undone.
pub fn create(
    b: &Blueprint,
    choices: &Flags,
    config_dir: &Path,
    progress: &mut dyn FnMut(&str),
    validate: Validator,
) -> Result<Created, String> {
    let errors = refusals(b, config_dir);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let dir_existed = b.dir.is_dir();
    let overlay = overlay_path(config_dir, &b.id);
    let machine_files: Vec<(PathBuf, bool)> = ["notify.toml", "resources.toml"]
        .iter()
        .map(|n| config_dir.join(n))
        .map(|p| {
            let had = p.exists();
            (p, had)
        })
        .collect();
    let projects_existed = config_dir.join("projects").exists();
    let config_existed = config_dir.exists();

    let result = build(b, choices, config_dir, progress, validate);
    if result.is_err() {
        if dir_existed {
            if let Ok(rd) = std::fs::read_dir(&b.dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        let _ = std::fs::remove_dir_all(&p);
                    } else {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        } else {
            let _ = std::fs::remove_dir_all(&b.dir);
        }
        let _ = std::fs::remove_file(&overlay);
        for (p, had) in &machine_files {
            if !had {
                let _ = std::fs::remove_file(p);
            }
        }
        if !projects_existed {
            let _ = std::fs::remove_dir(config_dir.join("projects"));
        }
        if !config_existed {
            let _ = std::fs::remove_dir(config_dir);
        }
    }
    result
}

fn build(
    b: &Blueprint,
    choices: &Flags,
    config_dir: &Path,
    progress: &mut dyn FnMut(&str),
    validate: Validator,
) -> Result<Created, String> {
    let base = b.base_branch().to_string();
    std::fs::create_dir_all(&b.dir).map_err(|e| format!("{}: {e}", b.dir.display()))?;
    let dir = b.dir.canonicalize().unwrap_or_else(|_| b.dir.clone());
    let git_cmd =
        |args: &[&str]| git::run(&dir, args).map_err(|e| format!("git {}: {e}", args.join(" ")));
    git_cmd(&["init", "-q", "-b", &base])?;
    for (p, text) in &b.files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap_or(&dir)).map_err(|e| format!("{p}: {e}"))?;
        std::fs::write(&f, text).map_err(|e| format!("{p}: {e}"))?;
    }
    git_cmd(&["add", "-A"])?;
    let mut commit = identity(&dir);
    commit.extend(
        [
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Start the project",
            "-m",
            &b.description,
        ]
        .map(String::from),
    );
    let refs: Vec<&str> = commit.iter().map(String::as_str).collect();
    git_cmd(&refs)?;
    progress("created the repository and its first commit");

    let mut pushed = false;
    if let Some(url) = &b.remote {
        git_cmd(&["remote", "add", "origin", url])?;
        git_cmd(&["push", "-q", "-u", "origin", &base])
            .map_err(|e| format!("pushing {base} to the new remote failed: {e}"))?;
        pushed = true;
        progress(&format!("pushed {base} to origin"));
    }

    let flags = derive_flags(b, choices);
    let applied = crate::apply_validated(&dir, &flags, config_dir, progress, validate)?;
    if applied.landed.refused || !applied.landed.merged {
        return Err(format!(
            "the setup could not be put on {base}:\n{}",
            applied.report
        ));
    }
    // Merged, so the setup branch is only noise.
    let _ = git::run(&dir, &["branch", "-d", crate::questions::SETUP_BRANCH]);
    let mut files: Vec<String> = b.files.iter().map(|(p, _)| p.clone()).collect();
    let tracked = git_cmd(&["ls-tree", "-r", "--name-only", "HEAD"])?;
    for l in tracked.lines() {
        if !files.iter().any(|f| f == l) {
            files.push(l.to_string());
        }
    }
    Ok(Created {
        id: applied.id,
        dir,
        base,
        overlay: applied.overlay,
        files,
        pushed,
        report: applied.report,
        warnings: applied.warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::basic_validate;
    use crate::questions::SETUP_BRANCH;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).to_string()
    }

    /// Flags with an agent binary the machine can see, no suites and no tests on purpose.
    fn choices(home: &Path) -> Flags {
        let bin = home.join("claude");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        mason_platform::fs::set_executable(&bin, true).unwrap();
        Flags {
            agent: Some("claude".into()),
            agent_bin: Some(bin.display().to_string()),
            suites: Some("skip".into()),
            test: Some("true".into()),
            alerts: Some("none".into()),
            machine: questions::Machine {
                env: Some(vec![]),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// A distinct id per call: the setup's scratch worktree is named by process and id.
    fn blueprint(root: &Path, remote: Option<String>) -> Blueprint {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let id = format!(
            "newthing{}",
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        Blueprint {
            dir: root.join(&id),
            id,
            base: String::new(),
            description: "a new thing".into(),
            files: vec![
                ("README.md".into(), "# new thing\n".into()),
                ("src/main.txt".into(), "hello\n".into()),
            ],
            remote,
        }
    }

    #[test]
    fn create_local_makes_a_repository_with_mason_on_the_base_branch() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let b = blueprint(t.path(), None);
        let c = create(&b, &choices(t.path()), &cfg, &mut |_| {}, &basic_validate).unwrap();
        assert!(!c.pushed);
        let dir = &c.dir;
        assert_eq!(git(dir, &["branch", "--show-current"]).trim(), "main");
        let tree = git(dir, &["ls-tree", "-r", "--name-only", "main"]);
        for f in [
            "README.md",
            "src/main.txt",
            ".mason/mason.toml",
            ".mason/landing.toml",
            "AGENTS.md",
        ] {
            assert!(tree.lines().any(|l| l == f), "{f} in {tree}");
        }
        assert!(c.files.iter().any(|f| f == ".mason/mason.toml"));
        let overlay = std::fs::read_to_string(overlay_path(&cfg, &b.id)).unwrap();
        basic_validate(&b.id, &overlay).unwrap();
        // A local tracker is the default and writes no tracker section.
        assert!(
            !overlay.contains("tracker") && !overlay.contains("github"),
            "{overlay}"
        );
        let landing = std::fs::read_to_string(dir.join(".mason/landing.toml")).unwrap();
        assert!(landing.contains("direct"), "{landing}");
        assert!(git(dir, &["branch", "--list", SETUP_BRANCH])
            .trim()
            .is_empty());
    }

    #[test]
    fn create_makes_the_starter_commit_and_the_setup_commit() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let b = blueprint(t.path(), None);
        let f = choices(t.path());
        let r = create(&b, &f, &cfg, &mut |_| {}, &basic_validate);
        let c = r.unwrap();
        let authors = git(&c.dir, &["log", "--format=%an <%ae>", "main"]);
        // The stand-in is used only when git has no identity (scripts/exit/s2134.sh runs this
        // test with an empty HOME and GIT_CONFIG_GLOBAL, so it is checked there).
        let none = !git::run(&c.dir, &["config", "user.email"]).is_ok_and(|e| !e.trim().is_empty());
        if none {
            assert!(
                authors.lines().all(|l| l == "MASON <mason@localhost>"),
                "{authors}"
            );
        }
        assert_eq!(
            authors.lines().count(),
            2,
            "starter commit and setup commit: {authors}"
        );
    }

    #[test]
    fn create_with_a_bare_remote_sets_origin_and_pushes_the_base() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let bare = t.path().join("bare.git");
        git(
            t.path(),
            &["init", "-q", "--bare", "-b", "main", "bare.git"],
        );
        let url = format!("file://{}", bare.display());
        let b = blueprint(t.path(), Some(url.clone()));
        let c = create(&b, &choices(t.path()), &cfg, &mut |_| {}, &basic_validate).unwrap();
        assert!(c.pushed);
        assert_eq!(git(&c.dir, &["remote", "get-url", "origin"]).trim(), url);
        let remote_tree = git(&bare, &["ls-tree", "-r", "--name-only", "main"]);
        assert!(remote_tree.contains(".mason/mason.toml"), "{remote_tree}");
        assert!(remote_tree.contains("README.md"), "{remote_tree}");
        assert_eq!(
            git(&bare, &["rev-parse", "main"]),
            git(&c.dir, &["rev-parse", "main"])
        );
    }

    #[test]
    fn create_refuses_and_writes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let f = choices(t.path());
        // Non-empty directory.
        let b = blueprint(t.path(), None);
        std::fs::create_dir_all(&b.dir).unwrap();
        std::fs::write(b.dir.join("x"), "x").unwrap();
        let e = create(&b, &f, &cfg, &mut |_| {}, &basic_validate).unwrap_err();
        assert!(e.contains("not empty"), "{e}");
        assert!(!b.dir.join(".git").exists() && !cfg.exists());
        // Existing overlay.
        std::fs::create_dir_all(cfg.join("projects")).unwrap();
        std::fs::write(overlay_path(&cfg, "other"), "x").unwrap();
        let mut b2 = blueprint(t.path(), None);
        b2.id = "other".into();
        b2.dir = t.path().join("other");
        let e = create(&b2, &f, &cfg, &mut |_| {}, &basic_validate).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        assert!(!b2.dir.exists());
        // Invalid id.
        let mut b3 = blueprint(t.path(), None);
        b3.id = "Bad Id".into();
        b3.dir = t.path().join("bad");
        let e = create(&b3, &f, &cfg, &mut |_| {}, &basic_validate).unwrap_err();
        assert!(e.contains("lowercase"), "{e}");
        assert!(!b3.dir.exists());
        assert_eq!(std::fs::read_dir(cfg.join("projects")).unwrap().count(), 1);
    }

    #[test]
    fn create_rolls_back_when_the_validator_fails() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let b = blueprint(t.path(), None);
        let no = |_: &str, _: &str| -> Result<(), String> { Err("nope".into()) };
        let e = create(&b, &choices(t.path()), &cfg, &mut |_| {}, &no).unwrap_err();
        assert!(e.contains("nope"), "{e}");
        assert!(!b.dir.exists());
        assert!(!overlay_path(&cfg, &b.id).exists());
        // A pre-existing empty directory is kept, and emptied again.
        std::fs::create_dir_all(&b.dir).unwrap();
        create(&b, &choices(t.path()), &cfg, &mut |_| {}, &no).unwrap_err();
        assert!(b.dir.is_dir());
        assert_eq!(std::fs::read_dir(&b.dir).unwrap().count(), 0);
        assert!(!overlay_path(&cfg, &b.id).exists());
    }

    #[test]
    fn plan_create_writes_nothing_and_lists_the_files() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("cfg");
        let b = blueprint(t.path(), None);
        let p = plan_create(&b, &choices(t.path()), &cfg);
        assert!(p.errors.is_empty(), "{p:?}");
        let names: Vec<&str> = p.files.iter().map(|(n, _)| n.as_str()).collect();
        let overlay = format!("projects/{}.toml", b.id);
        for n in [
            "README.md",
            ".mason/mason.toml",
            ".mason/landing.toml",
            "AGENTS.md",
            overlay.as_str(),
        ] {
            assert!(names.contains(&n), "{n} in {names:?}");
        }
        assert!(!b.dir.exists() && !cfg.exists());
        let mut bad = b.clone();
        bad.id = "X".into();
        assert!(!plan_create(&bad, &choices(t.path()), &cfg)
            .errors
            .is_empty());
    }
}
