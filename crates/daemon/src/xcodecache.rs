// SPDX-License-Identifier: GPL-3.0-or-later

//! The Xcode compilation cache (`xcode_cache` in the project file, decision 1406). Off unless
//! the project names a store: then every command of a task's step and of its `run_check` gets,
//! in its environment, the build settings that turn Xcode's cache on, point it at one store the
//! whole project shares, and replace the task's own paths with fixed names, so that two
//! worktrees at different paths ask for the same cache keys. `xcodebuild` reads build settings
//! from its environment, below what the project itself sets.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::taskcache::{check_path, expand_name};
use std::path::{Path, PathBuf};

/// The variable that names the store.
pub const STORE_ENV: &str = "COMPILATION_CACHE_CAS_PATH";

/// The file MASON puts in a store it made. A directory without it is never pruned.
const MARKER: &str = ".mason-xcode-cache";

/// Check an `xcode_cache` template when the project file is read: one store for all tasks.
pub fn check_template(t: &str) -> Result<(), String> {
    if t.trim().is_empty() {
        return Err("`xcode_cache` is empty".into());
    }
    if t.contains("{task}") {
        return Err(
            "`xcode_cache` must not contain `{task}`: all the project's tasks share one store"
                .into(),
        );
    }
    Ok(())
}

/// The store the template names, if the path rules allow it. `keep` is every directory the
/// store must neither contain nor be inside: the project, the worktrees, the landing area; the
/// data directory it must not contain.
fn store_path(
    template: &str,
    home: &Path,
    data_dir: &Path,
    keep: &[PathBuf],
) -> Result<PathBuf, String> {
    let expanded = expand_name(template, "", home);
    // The settings quote paths with `"`.
    if expanded.contains(['"', '\n']) {
        return Err("the path contains a quote or a newline".into());
    }
    let mut all = keep.to_vec();
    all.push(data_dir.to_path_buf());
    let p = check_path(&expanded, home, &all).map_err(|e| e.to_string())?;
    if let Some(k) = keep.iter().find(|k| p.starts_with(k)) {
        return Err(format!("the path is inside {}", k.display()));
    }
    Ok(p)
}

/// One quoted list entry per directory and name, for `*_OTHER_PREFIX_MAPPINGS`. A directory
/// reached through a symlink is listed under both its names. Paths that cannot be quoted are
/// left out (their compiles miss).
fn prefix_mappings(dirs: &[(PathBuf, &str)]) -> String {
    let mut out: Vec<String> = vec![];
    for (dir, name) in dirs {
        let real = std::fs::canonicalize(dir).ok();
        for d in std::iter::once(dir).chain(real.iter().filter(|r| *r != dir)) {
            let d = d.to_string_lossy();
            if !d.is_empty() && !d.contains(['"', '\n', '=']) {
                out.push(format!("\"{d}={name}\""));
            }
        }
    }
    out.join(" ")
}

/// The environment for a store and the directories whose paths differ from task to task.
fn vars(store: &Path, dirs: &[(PathBuf, &str)]) -> Vec<(String, String)> {
    let maps = prefix_mappings(dirs);
    [
        ("COMPILATION_CACHE_ENABLE_CACHING", "YES".to_string()),
        (STORE_ENV, store.to_string_lossy().into_owned()),
        // One `remark:` line per cacheable compile, which [`summary`] counts.
        ("COMPILATION_CACHE_ENABLE_DIAGNOSTIC_REMARKS", "YES".into()),
        ("SWIFT_ENABLE_PREFIX_MAPPING", "YES".into()),
        ("CLANG_ENABLE_PREFIX_MAPPING", "YES".into()),
        ("SWIFT_OTHER_PREFIX_MAPPINGS", maps.clone()),
        ("CLANG_OTHER_PREFIX_MAPPINGS", maps),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// What a project's `xcode_cache` adds to a command's environment: nothing without the setting
/// or with a path the rules refuse (the refusal is returned, to be logged).
fn env_for(
    template: Option<&str>,
    home: &Path,
    data_dir: &Path,
    keep: &[PathBuf],
    dirs: &[(PathBuf, &str)],
) -> Result<Vec<(String, String)>, String> {
    match template {
        None => Ok(vec![]),
        Some(t) => Ok(vars(&store_path(t, home, data_dir, keep)?, dirs)),
    }
}

/// The variables for a command of `task` running in the worktree `wt`. Empty unless the project
/// sets `xcode_cache` to a path the rules allow.
pub fn env(d: &Daemon, p: &ProjectCfg, task: u64, wt: &Path) -> Vec<(String, String)> {
    let Some(template) = p.xcode_cache.as_deref() else {
        return vec![];
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let keep = [p.path.clone(), d.cfg.worktrees_dir(), d.cfg.landing_dir()];
    let mut dirs: Vec<(PathBuf, &str)> = vec![(wt.to_path_buf(), "/^mason-worktree")];
    let own = crate::taskcache::own_dir(d, task);
    dirs.push((PathBuf::from(own), "/^mason-task-cache"));
    if let Some(t) = &p.task_cache {
        let build = crate::taskcache::expand(t, task, &home);
        dirs.push((PathBuf::from(build), "/^mason-build"));
    }
    env_for(Some(template), &home, &d.cfg.data_dir, &keep, &dirs).unwrap_or_else(|why| {
        tracing::warn!(
            task,
            project = %p.id,
            "xcode_cache `{template}` is not used: {why}"
        );
        vec![]
    })
}

/// Make the store if it is not there, and mark it as MASON's. A directory that already holds
/// something else is left unmarked, so it is never pruned.
fn mark(store: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(store)?;
    if std::fs::read_dir(store)?.next().is_none() {
        std::fs::write(
            store.join(MARKER),
            "MASON's Xcode compilation cache. Everything here may be removed to free disk.\n",
        )?;
    }
    Ok(())
}

/// Before a build whose environment is `env`: make the store it names and, when the disk is
/// under its floor, prune it. Nothing when `env` names no store.
pub fn prepare(d: &Daemon, env: &[(String, String)]) {
    let Some((_, store)) = env.iter().find(|(k, _)| k == STORE_ENV) else {
        return;
    };
    let store = Path::new(store);
    if let Err(e) = mark(store) {
        tracing::warn!("cannot make the Xcode cache {}: {e}", store.display());
        return;
    }
    let n = prune(store, &|| d.broker.disk_free_and_floor(store));
    if n > 0 {
        tracing::warn!(
            "the disk is under its floor: removed {n} entries of the Xcode cache {}",
            store.display()
        );
    }
}

/// The newest modification time of `p` or anything under it.
fn newest(p: &Path) -> std::time::SystemTime {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return std::time::SystemTime::UNIX_EPOCH;
    };
    let own = m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    if !m.is_dir() {
        return own;
    }
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| newest(&e.path()))
        .fold(own, std::cmp::Ord::max)
}

/// While `reading` (free and floor, in MB) says the disk is under its floor, remove the store's
/// entries, the longest unused first. An entry is a whole top-level file or directory, so that
/// no database loses part of itself. Only a store MASON marked is touched. The count removed.
pub fn prune(store: &Path, reading: &dyn Fn() -> Option<(u64, u64)>) -> usize {
    let low = || reading().is_some_and(|(free, floor)| free < floor);
    if !store.join(MARKER).is_file() || !low() {
        return 0;
    }
    let mut entries: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name() != MARKER)
        .map(|e| (newest(&e.path()), e.path()))
        .collect();
    entries.sort();
    let mut n = 0;
    for (_, path) in entries {
        if !low() {
            break;
        }
        // `symlink_metadata`: a link is removed, never followed.
        let removed = if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match removed {
            Ok(()) => n += 1,
            Err(e) => tracing::warn!("cannot remove {}: {e}", path.display()),
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{DiskSource, FakeDisk};

    const HOME: &str = "/Users/me";

    fn keep() -> Vec<PathBuf> {
        vec![
            PathBuf::from("/Users/me/git/proj"),
            PathBuf::from("/Users/me/Library/mason/w"),
        ]
    }

    fn for_task(template: Option<&str>, task: u64) -> Result<Vec<(String, String)>, String> {
        let dirs = [
            (
                PathBuf::from(format!("/Users/me/Library/mason/w/p/{task}")),
                "/^mason-worktree",
            ),
            (
                PathBuf::from(format!("/Users/me/Library/mason/c/{task}")),
                "/^mason-task-cache",
            ),
        ];
        env_for(
            template,
            Path::new(HOME),
            Path::new("/Users/me/Library/mason"),
            &keep(),
            &dirs,
        )
    }

    fn get<'a>(env: &'a [(String, String)], k: &str) -> &'a str {
        env.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("no {k}"))
    }

    #[test]
    fn without_the_setting_nothing_is_added() {
        assert_eq!(for_task(None, 1), Ok(vec![]));
    }

    #[test]
    fn two_tasks_share_one_store_and_map_their_own_paths_to_the_same_names() {
        let a = for_task(Some("~/.cache/xcode-cas"), 1).unwrap();
        let b = for_task(Some("$HOME/.cache/xcode-cas"), 2).unwrap();
        for env in [&a, &b] {
            assert_eq!(get(env, "COMPILATION_CACHE_ENABLE_CACHING"), "YES");
            assert_eq!(get(env, STORE_ENV), "/Users/me/.cache/xcode-cas");
            assert_eq!(get(env, "SWIFT_ENABLE_PREFIX_MAPPING"), "YES");
            assert_eq!(get(env, "CLANG_ENABLE_PREFIX_MAPPING"), "YES");
        }
        assert_eq!(
            get(&a, "SWIFT_OTHER_PREFIX_MAPPINGS"),
            "\"/Users/me/Library/mason/w/p/1=/^mason-worktree\" \
             \"/Users/me/Library/mason/c/1=/^mason-task-cache\""
        );
        assert_eq!(
            get(&a, "CLANG_OTHER_PREFIX_MAPPINGS"),
            get(&a, "SWIFT_OTHER_PREFIX_MAPPINGS")
        );
        assert!(get(&b, "SWIFT_OTHER_PREFIX_MAPPINGS").contains("w/p/2=/^mason-worktree"));
    }

    #[test]
    fn a_path_outside_the_allowed_roots_is_refused() {
        for bad in [
            "/Users",
            "~",
            "relative/store",
            "~/git/proj",
            "~/git",
            "~/git/proj/cas",
            "~/Library/mason",
            "~/Library/mason/w/p/1/cas",
            "~/a/../b",
            "$NOT_A_VARIABLE_1406",
            "/tmp/has\"quote",
        ] {
            assert!(for_task(Some(bad), 1).is_err(), "{bad}");
        }
        assert!(for_task(Some("~/Library/mason/xcode-cas"), 1).is_ok());
    }

    #[test]
    fn the_template_is_one_store_for_every_task() {
        assert!(check_template("~/.cache/cas").is_ok());
        assert!(check_template("~/.cache/cas/{task}").is_err());
        assert!(check_template("  ").is_err());
    }

    /// A marked store with an older and a newer entry.
    fn store() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("cas");
        mark(&s).unwrap();
        for (name, age_s) in [("old", 3600), ("new", 60)] {
            let dir = s.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("data"), "x").unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age_s);
            for p in [dir.join("data"), dir] {
                std::fs::File::open(p).unwrap().set_modified(at).unwrap();
            }
        }
        (t, s)
    }

    const FLOOR_MB: u64 = 20 * 1024;

    #[test]
    fn nothing_is_pruned_at_or_above_the_floor() {
        let (_t, s) = store();
        let disk = FakeDisk::new_gb(0);
        for free in [FLOOR_MB, FLOOR_MB + 1] {
            disk.set_mb(free);
            assert_eq!(
                prune(&s, &|| disk.free_mb(&s).map(|f| (f, FLOOR_MB))),
                0,
                "{free}"
            );
        }
        assert!(s.join("old/data").exists() && s.join("new/data").exists());
        // No reading, no floor: nothing goes.
        assert_eq!(prune(&s, &|| None), 0);
    }

    #[test]
    fn under_the_floor_the_oldest_entries_go_until_it_is_met() {
        let (_t, s) = store();
        let disk = FakeDisk::new_gb(0);
        disk.set_mb(FLOOR_MB - 1);
        // Removing the old entry brings the disk back over the floor.
        let n = prune(&s, &|| {
            if !s.join("old").exists() {
                disk.set_mb(FLOOR_MB + 1);
            }
            disk.free_mb(&s).map(|f| (f, FLOOR_MB))
        });
        assert_eq!(n, 1);
        assert!(!s.join("old").exists() && s.join("new/data").exists());
        // A disk that stays low loses the rest, but the store and its mark remain.
        disk.set_mb(0);
        assert_eq!(prune(&s, &|| disk.free_mb(&s).map(|f| (f, FLOOR_MB))), 1);
        assert!(s.join(MARKER).exists() && !s.join("new").exists());
    }

    #[test]
    fn a_directory_that_held_something_else_is_never_pruned() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("mine"), "x").unwrap();
        mark(t.path()).unwrap();
        assert_eq!(prune(t.path(), &|| Some((0, FLOOR_MB))), 0);
        assert!(t.path().join("mine").exists());
    }
}
