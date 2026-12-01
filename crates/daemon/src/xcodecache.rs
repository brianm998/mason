// SPDX-License-Identifier: GPL-3.0-or-later

//! The Xcode compilation cache (`xcode_cache` in the project file, decision 1406). Off unless
//! the project names a store: then every command of a task's step and of its `run_check` gets
//! `XCODE_XCCONFIG_FILE`, a file of build settings that `xcodebuild` puts above the project's
//! own. It turns Xcode's cache on, points it at one store the whole project shares, and
//! replaces the paths that differ from task to task with fixed names, so that two worktrees ask
//! for the same cache keys. The settings cannot go in the environment themselves: Xcode ignores
//! an environment variable for any setting that has a default, the cache switch among them.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::taskcache::{check_path, expand_name};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The variable `xcodebuild` reads a file of overriding build settings from.
pub const CONFIG_ENV: &str = "XCODE_XCCONFIG_FILE";

/// The variable that names the store, for [`prepare`] (Xcode reads the setting from the file).
pub const STORE_ENV: &str = "COMPILATION_CACHE_CAS_PATH";

/// The file of settings, in the task's own directory.
const CONFIG_NAME: &str = "xcode-cache.xcconfig";

/// The file MASON puts in a store it made. A directory without it is never pruned.
const MARKER: &str = ".mason-xcode-cache";

/// Xcode's own build directories, mapped by their settings: they are not always under the
/// worktree (a derived data directory elsewhere).
const BUILD_DIR_MAPS: &str = "\"$(OBJROOT)=/^mason-obj\" \"$(SYMROOT)=/^mason-sym\" \
     \"$(MODULE_CACHE_DIR)=/^mason-modules\"";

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
    if !fits(&expanded) {
        return Err("the path contains `\"`, `$`, `//` or a newline".into());
    }
    let mut all = keep.to_vec();
    all.push(data_dir.to_path_buf());
    let p = check_path(&expanded, home, &all).map_err(|e| e.to_string())?;
    if let Some(k) = keep.iter().find(|k| p.starts_with(k)) {
        return Err(format!("the path is inside {}", k.display()));
    }
    Ok(p)
}

/// Whether a path can be written in an xcconfig file: `$` would be expanded, `//` starts a
/// comment and `"` ends a quoted entry.
fn fits(path: &str) -> bool {
    !path.contains(['"', '$', '\n']) && !path.contains("//")
}

/// One quoted list entry per directory and name, for `*_OTHER_PREFIX_MAPPINGS`. A directory
/// reached through a symlink is listed under both its names: the compiler may see either. Paths
/// that cannot be written are left out (their compiles miss).
fn prefix_mappings(dirs: &[(PathBuf, &str)]) -> String {
    let mut out: Vec<String> = vec![];
    for (dir, name) in dirs {
        let real = std::fs::canonicalize(dir).ok();
        for d in std::iter::once(dir).chain(real.iter().filter(|r| *r != dir)) {
            let d = d.to_string_lossy();
            if !d.is_empty() && fits(&d) && !d.contains('=') {
                out.push(format!("\"{d}={name}\""));
            }
        }
    }
    out.push(BUILD_DIR_MAPS.to_string());
    out.join(" ")
}

/// What a project's store adds to one task's builds.
#[derive(Debug)]
struct Cache {
    store: PathBuf,
    /// The text of the settings file.
    config: String,
}

/// The settings for a store and the directories whose paths differ from task to task.
/// `inherited` is a settings file the daemon's own environment names: it is read first.
fn config_text(store: &Path, dirs: &[(PathBuf, &str)], inherited: Option<&str>) -> String {
    let maps = prefix_mappings(dirs);
    let include = inherited
        .filter(|f| fits(f))
        .map(|f| format!("#include? \"{f}\"\n"))
        .unwrap_or_default();
    format!(
        "// Written by MASON (`xcode_cache`).\n\
         {include}\
         COMPILATION_CACHE_ENABLE_CACHING = YES\n\
         COMPILATION_CACHE_CAS_PATH = {store}\n\
         SWIFT_ENABLE_PREFIX_MAPPING = YES\n\
         CLANG_ENABLE_PREFIX_MAPPING = YES\n\
         SWIFT_OTHER_PREFIX_MAPPINGS = $(inherited) {maps}\n\
         CLANG_OTHER_PREFIX_MAPPINGS = $(inherited) {maps}\n",
        store = store.display()
    )
}

/// `None` without the setting; an error (to be logged) for a path the rules refuse.
fn cache_for(
    template: Option<&str>,
    home: &Path,
    data_dir: &Path,
    keep: &[PathBuf],
    dirs: &[(PathBuf, &str)],
    inherited: Option<&str>,
) -> Result<Option<Cache>, String> {
    let Some(t) = template else {
        return Ok(None);
    };
    let store = store_path(t, home, data_dir, keep)?;
    let config = config_text(&store, dirs, inherited);
    Ok(Some(Cache { store, config }))
}

/// Write the settings to `dir` and return the variables that make a command use them.
fn write_env(cache: &Cache, dir: &Path) -> std::io::Result<Vec<(String, String)>> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(CONFIG_NAME);
    // Only when it differs, and by rename: a running build may be reading it.
    if std::fs::read_to_string(&file).ok().as_deref() != Some(cache.config.as_str()) {
        let new = dir.join(format!("{CONFIG_NAME}.new"));
        std::fs::write(&new, &cache.config)?;
        std::fs::rename(new, &file)?;
    }
    Ok(vec![
        (CONFIG_ENV.into(), file.to_string_lossy().into_owned()),
        (STORE_ENV.into(), cache.store.to_string_lossy().into_owned()),
    ])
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
    let own = PathBuf::from(crate::taskcache::own_dir(d, task));
    let mut dirs: Vec<(PathBuf, &str)> = vec![
        (wt.to_path_buf(), "/^mason-worktree"),
        (own.clone(), "/^mason-task-cache"),
    ];
    if let Some(t) = &p.task_cache {
        let build = crate::taskcache::expand(t, task, &home);
        dirs.push((PathBuf::from(build), "/^mason-build"));
    }
    let inherited = std::env::var(CONFIG_ENV).ok();
    cache_for(
        Some(template),
        &home,
        &d.cfg.data_dir,
        &keep,
        &dirs,
        inherited.as_deref(),
    )
    .and_then(|c| match c {
        Some(c) => write_env(&c, &own).map_err(|e| format!("cannot write its settings: {e}")),
        None => Ok(vec![]),
    })
    .unwrap_or_else(|why| {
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

/// The hits and the cacheable tasks of one of Xcode's summary lines,
/// `note: 9 hits / 39 cacheable tasks (23%)`.
fn stats(line: &str) -> Option<(u64, u64)> {
    let rest = line.trim().strip_prefix("note: ")?;
    let (hits, rest) = rest.split_once(" hits / ")?;
    let (total, _) = rest.split_once(" cacheable task")?;
    let (hits, total) = (hits.parse().ok()?, total.parse().ok()?);
    (hits <= total).then_some((hits, total))
}

/// One line for all the builds a log holds, or `None` when it reports no cache.
pub fn summary(lines: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
    let (mut hits, mut total) = (0u64, 0u64);
    for (h, t) in lines.into_iter().filter_map(|l| stats(l.as_ref())) {
        hits = hits.saturating_add(h);
        total = total.saturating_add(t);
    }
    (total > 0).then(|| {
        format!(
            "xcode cache: {hits} hits, {} misses ({}% of {total})",
            total - hits,
            hits.saturating_mul(100) / total
        )
    })
}

/// Append [`summary`] to a command's finished log, if the log reports a cache.
pub fn note_hit_rate(log: &Path) {
    let Ok(f) = std::fs::File::open(log) else {
        return;
    };
    let lines = std::io::BufReader::new(f)
        .split(b'\n')
        .map_while(Result::ok)
        .map(|l| String::from_utf8_lossy(&l).into_owned());
    let Some(line) = summary(lines) else {
        return;
    };
    let written = std::fs::OpenOptions::new()
        .append(true)
        .open(log)
        .and_then(|mut f| writeln!(f, "\n{line}"));
    if let Err(e) = written {
        tracing::warn!("cannot add the cache's line to {}: {e}", log.display());
    }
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

    fn for_task(template: Option<&str>, task: u64) -> Result<Option<Cache>, String> {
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
        cache_for(
            template,
            Path::new(HOME),
            Path::new("/Users/me/Library/mason"),
            &keep(),
            &dirs,
            None,
        )
    }

    fn line<'a>(config: &'a str, setting: &str) -> &'a str {
        config
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{setting} = ")))
            .unwrap_or_else(|| panic!("no {setting} in {config}"))
    }

    #[test]
    fn without_the_setting_nothing_is_made() {
        assert!(matches!(for_task(None, 1), Ok(None)));
    }

    #[test]
    fn two_tasks_share_one_store_and_map_their_own_paths_to_the_same_names() {
        let a = for_task(Some("~/.cache/xcode-cas"), 1).unwrap().unwrap();
        let b = for_task(Some("$HOME/.cache/xcode-cas"), 2)
            .unwrap()
            .unwrap();
        for c in [&a, &b] {
            assert_eq!(c.store, Path::new("/Users/me/.cache/xcode-cas"));
            assert_eq!(line(&c.config, "COMPILATION_CACHE_ENABLE_CACHING"), "YES");
            assert_eq!(
                line(&c.config, "COMPILATION_CACHE_CAS_PATH"),
                "/Users/me/.cache/xcode-cas"
            );
            assert_eq!(line(&c.config, "SWIFT_ENABLE_PREFIX_MAPPING"), "YES");
            assert_eq!(line(&c.config, "CLANG_ENABLE_PREFIX_MAPPING"), "YES");
        }
        let maps = line(&a.config, "SWIFT_OTHER_PREFIX_MAPPINGS");
        assert_eq!(
            maps,
            format!(
                "$(inherited) \"/Users/me/Library/mason/w/p/1=/^mason-worktree\" \
                 \"/Users/me/Library/mason/c/1=/^mason-task-cache\" {BUILD_DIR_MAPS}"
            )
        );
        assert_eq!(line(&a.config, "CLANG_OTHER_PREFIX_MAPPINGS"), maps);
        assert!(b.config.contains("w/p/2=/^mason-worktree"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_directory_is_mapped_under_both_names() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().canonicalize().unwrap().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = real.with_file_name("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let maps = prefix_mappings(&[(link.clone(), "/^w")]);
        for p in [&link, &real] {
            assert!(maps.contains(&format!("\"{}=/^w\"", p.display())), "{maps}");
        }
    }

    #[test]
    fn the_environment_names_the_written_file_and_the_store() {
        let t = tempfile::tempdir().unwrap();
        let c = for_task(Some("~/.cache/xcode-cas"), 1).unwrap().unwrap();
        let env = write_env(&c, t.path()).unwrap();
        let file = t.path().join(CONFIG_NAME);
        assert_eq!(
            env,
            [
                (CONFIG_ENV.to_string(), file.display().to_string()),
                (STORE_ENV.to_string(), "/Users/me/.cache/xcode-cas".into()),
            ]
        );
        assert_eq!(std::fs::read_to_string(file).unwrap(), c.config);
    }

    #[test]
    fn a_settings_file_already_named_is_read_first() {
        let text = config_text(Path::new("/s"), &[], Some("/etc/mine.xcconfig"));
        let include = text.find("#include? \"/etc/mine.xcconfig\"").unwrap();
        assert!(include < text.find("COMPILATION_CACHE_ENABLE_CACHING").unwrap());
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
            "/tmp//comment",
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

    /// As Xcode 26.1.1 printed them for the fixture (the s1416 spike).
    const STATS: &str = "note: replay cache hit\nCache hit\n\
        note: 9 hits / 39 cacheable tasks (23%)\n\n** BUILD SUCCEEDED **\n";

    #[test]
    fn the_summary_adds_up_every_build_of_a_log() {
        assert_eq!(
            summary(STATS.lines()).as_deref(),
            Some("xcode cache: 9 hits, 30 misses (23% of 39)")
        );
        assert_eq!(
            summary(STATS.repeat(2).lines()).as_deref(),
            Some("xcode cache: 18 hits, 60 misses (23% of 78)")
        );
        assert_eq!(
            summary(["** BUILD SUCCEEDED **", "note: Building targets"]),
            None
        );
        assert_eq!(summary(["note: 0 hits / 0 cacheable tasks (0%)"]), None);
    }

    #[test]
    fn a_log_gets_the_line_only_when_it_reports_a_cache() {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("suite.log");
        std::fs::write(&log, "test result: ok\n").unwrap();
        note_hit_rate(&log);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "test result: ok\n");
        std::fs::write(&log, STATS).unwrap();
        note_hit_rate(&log);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with(STATS), "{text}");
        assert!(text.ends_with("\nxcode cache: 9 hits, 30 misses (23% of 39)\n"));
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
