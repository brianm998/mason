// SPDX-License-Identifier: GPL-3.0-or-later

//! Gate scripts from the base commit (#2380). The suite commands come from the base's
//! definition, but the scripts they run (`scripts/build-suite.sh`, the exit-script runner, ...)
//! used to be read from the task's own worktree, so a task that edited one was judged by its own
//! edit. The files the definition declares in `[testing] gates` are written, read-only, from the
//! base commit to `<data_dir>/gates/<project>/<sha>/`, and every suite run gets `MASON_GATES`
//! pointing there. A command says `${MASON_GATES:-.}/scripts/x.sh`, so a run without the
//! variable (an older daemon) still uses the worktree's copy.

use mason_landing::git;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

/// The name of the environment variable that holds the directory.
pub const ENV: &str = "MASON_GATES";

/// Written last inside a directory: one without it is not complete and is not reused.
const COMPLETE: &str = ".complete";

/// A directory nothing has used for this long is removed.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// The directory of `project`'s gate files at `sha` under `root` (`<data_dir>/gates`).
pub fn dir_for(root: &Path, project: &str, sha: &str) -> PathBuf {
    root.join(safe(project)).join(sha)
}

fn safe(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The files of `sha` in `repo` that match one of `globs`, as `(path, blob)`.
fn listing(
    repo: &Path,
    sha: &str,
    globs: &[String],
) -> Result<Vec<(String, String, String)>, String> {
    let o = git::command_in(repo)
        .args(["ls-tree", "-r", "-z", sha])
        .output()
        .map_err(|e| format!("git ls-tree: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "git ls-tree {sha}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    let mut out = vec![];
    for rec in o.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let rec = String::from_utf8_lossy(rec);
        let Some((meta, path)) = rec.split_once('\t') else {
            continue;
        };
        let mut f = meta.split(' ');
        let (mode, kind, blob) = (f.next(), f.next(), f.next());
        // Regular files only: a symlink or a submodule is not a gate script.
        if kind != Some("blob") || mode == Some("120000") {
            continue;
        }
        if globs.iter().any(|g| mason_testing::glob::matches(g, path)) {
            if let (Some(blob), Some(mode)) = (blob, mode) {
                out.push((path.to_string(), blob.to_string(), mode.to_string()));
            }
        }
    }
    Ok(out)
}

fn blob(repo: &Path, id: &str) -> Result<Vec<u8>, String> {
    let o = git::command_in(repo)
        .args(["cat-file", "blob", id])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git cat-file: {e}"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(format!(
            "git cat-file {id}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(p: &Path, mode: u32) -> std::io::Result<()> {
    let mut perm = std::fs::metadata(p)?.permissions();
    perm.set_readonly(mode & 0o200 == 0);
    std::fs::set_permissions(p, perm)
}

/// Make a tree writable again and remove it (the copies are read-only).
pub fn remove_tree(p: &Path) {
    fn open_up(p: &Path) {
        let _ = set_mode(p, 0o755);
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    open_up(&e.path());
                } else {
                    let _ = set_mode(&e.path(), 0o644);
                }
            }
        }
    }
    open_up(p);
    let _ = std::fs::remove_dir_all(p);
}

fn seal(p: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(p)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            seal(&e.path())?;
        } else {
            set_mode(&e.path(), 0o555)?;
        }
    }
    set_mode(p, 0o555)
}

/// Write the files of `sha` (in `repo`) that match `globs` to the directory for `project` and
/// `sha` under `root`, read-only, and return it. A complete directory is reused. A partly written
/// one is removed first. The files go to a temporary directory that is renamed into place.
pub fn materialise(
    repo: &Path,
    root: &Path,
    project: &str,
    sha: &str,
    globs: &[String],
) -> Result<PathBuf, String> {
    let dir = dir_for(root, project, sha);
    if dir.join(COMPLETE).exists() {
        touch(&dir);
        return Ok(dir);
    }
    if dir.exists() {
        remove_tree(&dir);
    }
    let files = listing(repo, sha, globs)?;
    let parent = dir.parent().ok_or("no parent")?.to_path_buf();
    std::fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let tmp = parent.join(format!(".tmp-{sha}-{}", std::process::id()));
    if tmp.exists() {
        remove_tree(&tmp);
    }
    let built = (|| -> Result<(), String> {
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        for (path, id, _) in &files {
            let to = tmp.join(path);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut f = std::fs::File::create(&to).map_err(|e| format!("{path}: {e}"))?;
            f.write_all(&blob(repo, id)?)
                .map_err(|e| format!("{path}: {e}"))?;
        }
        std::fs::write(tmp.join(COMPLETE), sha).map_err(|e| e.to_string())?;
        seal(&tmp).map_err(|e| e.to_string())
    })();
    if let Err(e) = built {
        remove_tree(&tmp);
        return Err(e);
    }
    match std::fs::rename(&tmp, &dir) {
        Ok(()) => Ok(dir),
        // Another run made it first.
        Err(_) if dir.join(COMPLETE).exists() => {
            remove_tree(&tmp);
            Ok(dir)
        }
        Err(e) => {
            remove_tree(&tmp);
            Err(format!("{}: {e}", dir.display()))
        }
    }
}

fn touch(dir: &Path) {
    if let Ok(f) = std::fs::File::open(dir) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Remove the directories of SHAs nothing has used for a day.
pub fn prune(root: &Path) {
    let Ok(projects) = std::fs::read_dir(root) else {
        return;
    };
    for p in projects.flatten() {
        let Ok(shas) = std::fs::read_dir(p.path()) else {
            continue;
        };
        for s in shas.flatten() {
            let old = s
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > KEEP);
            if old {
                remove_tree(&s.path());
            }
        }
    }
}

/// The commit a run in `cwd` is judged against: its merge base with `base_ref` (a task's), or the
/// base tip itself (a landing batch's integration worktree, which is the tip plus merges).
fn base_of(cwd: &Path, base_ref: &str) -> Option<String> {
    let o = git::command_in(cwd)
        .args(["merge-base", "HEAD", base_ref])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// `MASON_GATES=<dir>` for a run of `project` in `cwd`, or `None` when the definition declares no
/// gates or they cannot be written (the run then uses the worktree's files, as before; this is
/// logged).
pub fn env_for(d: &crate::Daemon, project: &str, cwd: &Path) -> Option<(String, String)> {
    let pid = d.project_id_by_name(project)?;
    let globs = d.current_def(pid).testing.gates.clone();
    if globs.is_empty() {
        return None;
    }
    let base_ref = crate::remote::base_ref_of(d, project)?;
    let sha = base_of(cwd, &base_ref)?;
    let root = d.cfg.data_dir.join("gates");
    match materialise(cwd, &root, project, &sha, &globs) {
        Ok(dir) => {
            // Cheap, and a day's idle keeps nothing: do it as the directory in use is chosen.
            prune(&root);
            Some((ENV.to_string(), dir.display().to_string()))
        }
        Err(e) => {
            tracing::warn!(%project, "cannot write the gate scripts of {sha}: {e}; the run uses the worktree's");
            None
        }
    }
}

/// The gate files of `base_ref` as `(path, blob, mode)`: what a snapshot adds under
/// [`REMOTE_DIR`].
pub fn files_of(
    repo: &Path,
    base_ref: &str,
    globs: &[String],
) -> Result<Vec<(String, String, String)>, String> {
    listing(repo, base_ref, globs)
}

/// Where a snapshot sent to GitHub or a node carries the base's gate files, relative to the
/// checkout; the runner makes `MASON_GATES` absolute (a node daemon in `node_run`, the workflow
/// in `mason-run.yml`).
pub const REMOTE_DIR: &str = ".mason-gates";

/// The run's environment names the globs to the snapshot (the spec has no field for them; the
/// value is public like the rest of `.mason/run.json`'s env).
pub const GLOBS_ENV: &str = "MASON_GATES_GLOBS";

/// `env` for a run that goes off this machine: `MASON_GATES` pointing into the snapshot, and the
/// globs for the snapshot. Unchanged when the definition declares no gates.
pub fn remote_env(
    d: &crate::Daemon,
    project: &str,
    env: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = env.to_vec();
    let globs = d
        .project_id_by_name(project)
        .map(|pid| d.current_def(pid).testing.gates.clone())
        .unwrap_or_default();
    if !globs.is_empty() && !out.iter().any(|(k, _)| k == ENV) {
        out.push((ENV.to_string(), REMOTE_DIR.to_string()));
        out.push((GLOBS_ENV.to_string(), globs.join("\n")));
    }
    out
}

/// The globs a run's environment names (see [`remote_env`]).
pub fn globs_of(env: &[(String, String)]) -> Vec<String> {
    env.iter()
        .find(|(k, _)| k == GLOBS_ENV)
        .map(|(_, v)| v.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// The paths a pruning or test may want to know: every file under `dir`, sorted.
#[cfg(test)]
fn tree(dir: &Path) -> std::collections::BTreeSet<String> {
    fn go(d: &Path, base: &Path, out: &mut std::collections::BTreeSet<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                go(&p, base, out);
            } else {
                out.insert(p.strip_prefix(base).unwrap().display().to_string());
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    go(dir, dir, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(repo: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo() -> (tempfile::TempDir, String) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        git_ok(r, &["init", "-q"]);
        std::fs::create_dir_all(r.join("scripts/exit")).unwrap();
        std::fs::write(r.join("scripts/a.sh"), "echo a\n").unwrap();
        std::fs::write(r.join("scripts/exit/s1.sh"), "echo s\n").unwrap();
        std::fs::write(r.join("README.md"), "x\n").unwrap();
        git_ok(r, &["add", "-A"]);
        git_ok(
            r,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@x",
                "commit",
                "-q",
                "-m",
                "c",
            ],
        );
        let sha = git_ok(r, &["rev-parse", "HEAD"]);
        (t, sha)
    }

    fn globs() -> Vec<String> {
        vec!["scripts/*.sh".to_string()]
    }

    #[test]
    fn only_matching_files_are_written_read_only() {
        let (t, sha) = repo();
        let root = tempfile::tempdir().unwrap();
        let dir = materialise(t.path(), root.path(), "p", &sha, &globs()).unwrap();
        let got = tree(&dir);
        assert_eq!(
            got.into_iter().collect::<Vec<_>>(),
            vec![COMPLETE.to_string(), "scripts/a.sh".to_string()]
        );
        #[cfg(unix)]
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir.join("scripts/a.sh")), 0o555);
            assert_eq!(mode(&dir.join("scripts")), 0o555);
            assert_eq!(mode(&dir), 0o555);
        }
        #[cfg(not(unix))]
        assert!(std::fs::metadata(dir.join("scripts/a.sh"))
            .unwrap()
            .permissions()
            .readonly());
        remove_tree(root.path());
    }

    #[cfg(unix)]
    #[test]
    fn a_second_call_reuses_the_directory() {
        let (t, sha) = repo();
        let root = tempfile::tempdir().unwrap();
        let a = materialise(t.path(), root.path(), "p", &sha, &globs()).unwrap();
        #[cfg(unix)]
        let ino = std::fs::metadata(a.join("scripts/a.sh")).unwrap();
        let b = materialise(t.path(), root.path(), "p", &sha, &globs()).unwrap();
        assert_eq!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                ino.ino(),
                std::fs::metadata(b.join("scripts/a.sh")).unwrap().ino()
            );
        }
        remove_tree(root.path());
    }

    #[test]
    fn a_partly_written_directory_is_not_reused() {
        let (t, sha) = repo();
        let root = tempfile::tempdir().unwrap();
        let dir = dir_for(root.path(), "p", &sha);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("scripts/junk.sh"), "x").unwrap();
        let got = materialise(t.path(), root.path(), "p", &sha, &globs()).unwrap();
        assert!(!got.join("scripts/junk.sh").exists());
        assert!(got.join("scripts/a.sh").exists());
        remove_tree(root.path());
    }

    #[test]
    fn prune_keeps_a_recent_directory() {
        let (t, sha) = repo();
        let root = tempfile::tempdir().unwrap();
        let dir = materialise(t.path(), root.path(), "p", &sha, &globs()).unwrap();
        prune(root.path());
        assert!(dir.exists());
        remove_tree(root.path());
    }
}
