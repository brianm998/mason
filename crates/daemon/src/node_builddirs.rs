// SPDX-License-Identifier: GPL-3.0-or-later
//! The build directories a node keeps between jobs (decision 1785).
//!
//! A slot keeps its `target` between jobs, and a job's cargo may write to
//! `$HOME/.cache/mason-target/<slot name>` instead. Cargo's macOS default leaves one more set of
//! `*.rcgu.o` per crate hash at every rebuild, so on 2026-12-07 a node's `deps` held 0.7 to 1.7
//! million entries and one `clippy` run took 20 to 35 minutes. The coordinator already prunes and
//! bounds its own build directories (decisions 0482 and 0561, `taskcache`); this module applies
//! the same rules to a node's, before each job, with the same functions.

use crate::taskcache::{
    deps_size, prepare_dir, remove_aside_in_background, resume_removals, Prepared, DEPS_LIMIT_BYTES,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The text between a slot's job and the node's cache: `~/.cache/mason-target`.
pub fn cache_root(home: &Path) -> PathBuf {
    home.join(".cache").join("mason-target")
}

/// One shell word starting at `s` (after leading blanks): quotes and `$( )` are kept as written.
fn shell_word(s: &str) -> &str {
    let s = s.trim_start();
    let (mut single, mut double, mut depth) = (false, false, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '(' if !single && i > 0 && s[..i].ends_with('$') => depth += 1,
            '(' if !single && depth > 0 => depth += 1,
            ')' if !single && depth > 0 => depth -= 1,
            c if !single && !double && depth == 0 && (c.is_whitespace() || ";&|".contains(c)) => {
                return &s[..i];
            }
            _ => {}
        }
    }
    s
}

/// A target directory word with `$HOME`, `~` and `$(basename "$PWD")` expanded. `None` when
/// anything else is left to expand, or the result is not under `home`'s cache or the slot.
fn expand(word: &str, slot: &Path, home: &Path) -> Option<PathBuf> {
    let name = slot.file_name()?.to_str()?;
    let mut w = word.to_string();
    for f in [
        "$(basename \"$PWD\")",
        "$(basename $PWD)",
        "$(basename \"${PWD}\")",
        "$(basename ${PWD})",
    ] {
        w = w.replace(f, name);
    }
    let w = w.replace(['"', '\''], "");
    let (h, p) = (home.to_str()?, slot.to_str()?);
    let w = w
        .replace("${HOME}", h)
        .replace("$HOME", h)
        .replace("${PWD}", p)
        .replace("$PWD", p);
    let w = match w.strip_prefix("~/") {
        Some(rest) => format!("{h}/{rest}"),
        None => w,
    };
    if w.is_empty() || w.contains(['$', '`', '(', ')']) || w.split('/').any(|c| c == "..") {
        return None;
    }
    let path = if Path::new(&w).is_absolute() {
        PathBuf::from(w)
    } else {
        slot.join(w)
    };
    (path.starts_with(cache_root(home)) || path.starts_with(slot)).then_some(path)
}

/// The directory a cargo in `slot` writes to when the job's `command` or `env` name one, in
/// order: `--target-dir` in the command, `CARGO_TARGET_DIR=` in the command, then
/// `CARGO_TARGET_DIR` in `env`. `None` when none is named or it cannot be worked out.
pub fn named_target_dir(
    command: &str,
    env: &[(String, String)],
    slot: &Path,
    home: &Path,
) -> Option<PathBuf> {
    if let Some(i) = command.find("--target-dir") {
        let rest = &command[i + "--target-dir".len()..];
        let rest = rest.strip_prefix('=').unwrap_or(rest);
        return expand(shell_word(rest), slot, home);
    }
    if let Some(i) = command.find("CARGO_TARGET_DIR=") {
        return expand(
            shell_word(&command[i + "CARGO_TARGET_DIR=".len()..]),
            slot,
            home,
        );
    }
    let v = env.iter().find(|(k, _)| k == "CARGO_TARGET_DIR")?;
    expand(&v.1, slot, home)
}

/// `root` and each `root/<triple>` that holds a `debug/deps`.
fn target_dirs(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut subs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("debug").join("deps").is_dir())
            .collect();
        subs.sort();
        v.extend(subs);
    }
    v
}

/// What a job's build directories were prepared as: the lines for the job's output.
pub struct Plan<'a> {
    pub slot: &'a Path,
    pub home: &'a Path,
    /// Every command the job runs (build and run phases).
    pub commands: &'a [&'a str],
    pub env: &'a [(String, String)],
    /// Another job holds a slot of the same name (so the cache directory is in use).
    pub cache_in_use: bool,
    pub now_ms: u64,
}

/// The line a job's output carries for one build directory: its `deps` size before the job and
/// what was done, so a review can see how often a node's build is kept and how often it is
/// thrown away. `None` for a directory that is not there.
pub fn report_line(dir: &Path, before: Option<u64>, limit: u64, done: &Prepared) -> Option<String> {
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    let bound = limit / (1024 * 1024);
    match done {
        Prepared::Absent => None,
        Prepared::Pruned(n) => {
            let size = before.map_or("unknown".to_string(), |b| format!("{:.1} MB", mb(b)));
            Some(match *n {
                0 if before.is_some_and(|b| b > limit) => format!(
                    "build directory {}: deps listing {size} is over the {bound} MB limit but could not be renamed aside; kept",
                    dir.display()
                ),
                0 => format!(
                    "build directory {}: deps listing {size} (limit {bound} MB): nothing stale to prune; kept",
                    dir.display()
                ),
                n => format!(
                    "pruned {n} stale object files in {}: deps listing {size} before (limit {bound} MB); kept",
                    dir.display()
                ),
            })
        }
        Prepared::RenamedAside { size, aside } => Some(format!(
            "build directory {}: deps listing {:.1} MB is over the {bound} MB limit; renamed to {} and removed in the background",
            dir.display(),
            mb(*size),
            aside.display()
        )),
    }
}

/// Prepare the slot's `target` and the cache directory its job names, each as the coordinator
/// prepares its own ([`prepare_dir`]). Returns the notes for the job's output.
pub fn prepare_job(
    p: &Plan,
    limit: u64,
    size: &dyn Fn(&Path) -> Option<u64>,
    remove: &mut dyn FnMut(PathBuf),
) -> Vec<String> {
    let mut notes = vec![];
    // The slot is the job's own: whatever a restart left beside its build directories goes first.
    resume_removals(p.slot);
    let mut dirs = target_dirs(&p.slot.join("target"));
    let named = p
        .commands
        .iter()
        .find_map(|c| named_target_dir(c, p.env, p.slot, p.home))
        .or_else(|| named_target_dir("", p.env, p.slot, p.home));
    if let Some(n) = named {
        if n.starts_with(cache_root(p.home)) {
            if p.cache_in_use {
                notes.push(format!(
                    "build directory {}: another job holds a slot of this name; not pruned",
                    n.display()
                ));
            } else {
                if let Some(parent) = n.parent() {
                    resume_removals(parent);
                }
                dirs.extend(target_dirs(&n));
            }
        } else if !n.starts_with(p.slot.join("target")) {
            dirs.extend(target_dirs(&n));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for dir in dirs.into_iter().filter(|d| seen.insert(d.clone())) {
        let before = size(&dir);
        let done = prepare_dir(&dir, p.now_ms, limit, size, remove);
        notes.extend(report_line(&dir, before, limit, &done));
    }
    notes
}

/// [`prepare_job`] with the real size and removal.
pub fn prepare_job_now(p: &Plan) -> Vec<String> {
    prepare_job(
        p,
        DEPS_LIMIT_BYTES,
        &deps_size,
        &mut remove_aside_in_background,
    )
}

/// The `deps` size of each build directory of the slots under `work` (one `stat` each, never a
/// listing): `[{"slot", "dirs": [{"path", "deps_bytes", "over_limit"}]}]`.
pub fn status(work: &Path, home: &Path) -> Value {
    let mut out = vec![];
    for slot in slot_dirs(work) {
        let Some(name) = slot.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let mut dirs = target_dirs(&slot.join("target"));
        dirs.extend(target_dirs(&cache_root(home).join(&name)));
        let dirs: Vec<Value> = dirs
            .iter()
            .filter_map(|d| {
                deps_size(d).map(|b| {
                    json!({"path": d.display().to_string(), "deps_bytes": b,
                           "over_limit": b > DEPS_LIMIT_BYTES})
                })
            })
            .collect();
        out.push(json!({"slot": name, "dirs": dirs}));
    }
    Value::Array(out)
}

/// `work/<coordinator>/<project>/<project>-slot-<k>`.
fn slot_dirs(work: &Path) -> Vec<PathBuf> {
    let subdirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut v = vec![];
    for c in subdirs(work) {
        for p in subdirs(&c) {
            v.extend(subdirs(&p).into_iter().filter(|s| {
                s.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("-slot-"))
            }));
        }
    }
    v.sort();
    v
}

/// At node start: queue the removal of every `.removing-*` a restart left beside a slot's or a
/// cache directory's build directory.
pub fn resume_all(work: &Path, home: &Path) {
    for slot in slot_dirs(work) {
        resume_removals(&slot);
        resume_removals(&slot.join("target"));
    }
    resume_removals(&cache_root(home));
}

/// Doctor lines for the node's build directories: `(ok, detail)`, one per directory over the
/// limit and one summary.
pub fn doctor_lines(status: &Value) -> Vec<(bool, String)> {
    let mut over = vec![];
    let mut n = 0;
    for s in status.as_array().into_iter().flatten() {
        for d in s["dirs"].as_array().into_iter().flatten() {
            n += 1;
            if d["over_limit"] == true {
                over.push((
                    false,
                    format!(
                        "build directory {}: deps listing {:.1} MB is over the {} MB limit (renamed aside before the next job there)",
                        d["path"].as_str().unwrap_or("?"),
                        d["deps_bytes"].as_u64().unwrap_or(0) as f64 / (1024.0 * 1024.0),
                        DEPS_LIMIT_BYTES / (1024 * 1024)
                    ),
                ));
            }
        }
    }
    if over.is_empty() {
        over.push((
            true,
            format!("{n} build directories, all within the deps limit"),
        ));
    }
    over
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn touch(p: &Path, age_ms: u64, now: SystemTime) {
        fs::write(p, b"x").unwrap();
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_modified(now - Duration::from_millis(age_ms)).unwrap();
    }

    fn env() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let slot = t.path().join("work/c/p/p-slot-3");
        fs::create_dir_all(&slot).unwrap();
        fs::create_dir_all(&home).unwrap();
        (t, home, slot)
    }

    const H: u64 = 3_600_000;

    #[test]
    fn keeps_newest_set_and_the_rlib() {
        let (_t, home, slot) = env();
        let now = SystemTime::now();
        let ms = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let deps = slot.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        touch(&deps.join("foo-aaa.0.rcgu.o"), 5 * H, now);
        touch(&deps.join("foo-bbb.0.rcgu.o"), 2 * H, now);
        touch(&deps.join("libfoo-aaa.rlib"), 5 * H, now);
        let p = Plan {
            slot: &slot,
            home: &home,
            commands: &["cargo test"],
            env: &[],
            cache_in_use: false,
            now_ms: ms,
        };
        let notes = prepare_job(&p, u64::MAX, &deps_size, &mut |_| {});
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(!deps.join("foo-aaa.0.rcgu.o").exists());
        assert!(deps.join("foo-bbb.0.rcgu.o").exists());
        assert!(deps.join("libfoo-aaa.rlib").exists());
    }

    #[test]
    fn newest_set_in_grace_removes_nothing() {
        let (_t, home, slot) = env();
        let now = SystemTime::now();
        let ms = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let deps = slot.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        touch(&deps.join("foo-aaa.0.rcgu.o"), 5 * H, now);
        touch(&deps.join("foo-bbb.0.rcgu.o"), 1000, now);
        let p = Plan {
            slot: &slot,
            home: &home,
            commands: &[],
            env: &[],
            cache_in_use: false,
            now_ms: ms,
        };
        let notes = prepare_job(&p, u64::MAX, &deps_size, &mut |_| {});
        // Reported once, and nothing was removed.
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("nothing stale to prune"), "{notes:?}");
        assert!(deps.join("foo-aaa.0.rcgu.o").exists());
    }

    /// A full-workspace slot's 2.4 MB `deps` (the size the old 2 MB limit renamed away on 2026-12-15)
    /// is pruned and kept; the job's output says its size and how many were pruned.
    #[test]
    fn a_two_point_four_megabyte_slot_is_pruned_and_reported() {
        let (_t, home, slot) = env();
        let now = SystemTime::now();
        let ms = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let deps = slot.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        touch(&deps.join("foo-aaa.0.rcgu.o"), 5 * H, now);
        touch(&deps.join("foo-aaa.1.rcgu.o"), 5 * H, now);
        touch(&deps.join("foo-bbb.0.rcgu.o"), 2 * H, now);
        let p = Plan {
            slot: &slot,
            home: &home,
            commands: &[],
            env: &[],
            cache_in_use: false,
            now_ms: ms,
        };
        let notes = prepare_job(&p, DEPS_LIMIT_BYTES, &|_| Some(2_400_000), &mut |_| {
            panic!("a 2.4 MB directory is not removed")
        });
        assert!(deps.exists());
        assert!(deps.join("foo-bbb.0.rcgu.o").exists());
        assert!(!deps.join("foo-aaa.0.rcgu.o").exists());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("pruned 2 stale object files") && notes[0].contains("2.3 MB"),
            "{notes:?}"
        );
    }

    #[test]
    fn the_report_line_says_the_size_and_what_was_done() {
        let d = Path::new("/w/target");
        let l = DEPS_LIMIT_BYTES;
        assert_eq!(report_line(d, None, l, &Prepared::Absent), None);
        let kept = report_line(d, Some(2_400_000), l, &Prepared::Pruned(0)).unwrap();
        assert!(kept.contains("2.3 MB") && kept.contains("kept"), "{kept}");
        let pruned = report_line(d, Some(2_400_000), l, &Prepared::Pruned(7)).unwrap();
        assert!(pruned.starts_with("pruned 7 stale object files in /w/target"));
        let failed = report_line(d, Some(l + 1), l, &Prepared::Pruned(0)).unwrap();
        assert!(failed.contains("could not be renamed"), "{failed}");
        let aside = Prepared::RenamedAside {
            size: 25 * 1024 * 1024,
            aside: PathBuf::from("/w/.removing-target-1"),
        };
        let renamed = report_line(d, Some(25 * 1024 * 1024), l, &aside).unwrap();
        assert!(
            renamed.contains("25.0 MB") && renamed.contains("renamed to /w/.removing-target-1"),
            "{renamed}"
        );
    }

    #[test]
    fn oversized_deps_is_renamed_aside_not_listed() {
        let (_t, home, slot) = env();
        let deps = slot.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        fs::write(deps.join("x.rcgu.o"), b"x").unwrap();
        let p = Plan {
            slot: &slot,
            home: &home,
            commands: &[],
            env: &[],
            cache_in_use: false,
            now_ms: 7,
        };
        let mut removed = vec![];
        let notes = prepare_job(
            &p,
            DEPS_LIMIT_BYTES,
            &|_| Some(DEPS_LIMIT_BYTES + 1),
            &mut |a| removed.push(a),
        );
        assert!(!slot.join("target").exists());
        assert_eq!(removed.len(), 1);
        assert!(removed[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(".removing-"));
        assert!(notes[0].contains("renamed to"), "{notes:?}");
        assert!(removed[0].join("debug/deps/x.rcgu.o").exists());
    }

    #[test]
    fn target_dir_is_worked_out_from_command_and_env() {
        let (_t, home, slot) = env();
        let want = home.join(".cache/mason-target/p-slot-3");
        let cmd = r#"cargo test --workspace --target-dir "$HOME/.cache/mason-target/$(basename "$PWD")" -- x"#;
        assert_eq!(named_target_dir(cmd, &[], &slot, &home), Some(want.clone()));
        let cmd = "cargo test --target-dir=$HOME/.cache/mason-target/$(basename $PWD)";
        assert_eq!(named_target_dir(cmd, &[], &slot, &home), Some(want.clone()));
        let e = vec![("CARGO_TARGET_DIR".to_string(), want.display().to_string())];
        assert_eq!(
            named_target_dir("cargo test", &e, &slot, &home),
            Some(want.clone())
        );
        assert_eq!(named_target_dir("cargo test", &[], &slot, &home), None);
        // A directory elsewhere, or one this cannot work out, is not touched.
        assert_eq!(
            named_target_dir("cargo t --target-dir /etc", &[], &slot, &home),
            None
        );
        assert_eq!(
            named_target_dir("cargo t --target-dir $X/y", &[], &slot, &home),
            None
        );
    }

    #[test]
    fn cache_dir_is_prepared_unless_another_job_holds_the_name() {
        let (_t, home, slot) = env();
        let cache = home.join(".cache/mason-target/p-slot-3");
        fs::create_dir_all(cache.join("debug/deps")).unwrap();
        let cmd = r#"cargo test --target-dir "$HOME/.cache/mason-target/$(basename "$PWD")""#;
        let mut p = Plan {
            slot: &slot,
            home: &home,
            commands: &[cmd],
            env: &[],
            cache_in_use: true,
            now_ms: 7,
        };
        let big: &dyn Fn(&Path) -> Option<u64> = &|d| {
            d.join("debug/deps")
                .is_dir()
                .then_some(DEPS_LIMIT_BYTES + 1)
        };
        let notes = prepare_job(&p, DEPS_LIMIT_BYTES, big, &mut |_| {});
        assert!(
            cache.exists() && notes[0].contains("not pruned"),
            "{notes:?}"
        );
        p.cache_in_use = false;
        let notes = prepare_job(&p, DEPS_LIMIT_BYTES, big, &mut |_| {});
        assert!(
            !cache.exists() && notes[0].contains("renamed to"),
            "{notes:?}"
        );
    }

    #[test]
    fn status_reports_deps_size_per_directory() {
        let (t, home, slot) = env();
        fs::create_dir_all(slot.join("target/debug/deps")).unwrap();
        fs::create_dir_all(home.join(".cache/mason-target/p-slot-3/debug/deps")).unwrap();
        let v = status(&t.path().join("work"), &home);
        assert_eq!(v[0]["slot"], "p-slot-3");
        assert_eq!(v[0]["dirs"].as_array().unwrap().len(), 2);
        assert!(v[0]["dirs"][0]["deps_bytes"].is_u64());
        assert!(doctor_lines(&v)[0].0);
    }

    #[test]
    fn leftovers_are_queued_at_start() {
        let (t, home, slot) = env();
        let left = slot.join(".removing-target-1");
        fs::create_dir_all(left.join("debug")).unwrap();
        resume_all(&t.path().join("work"), &home);
        // The removal runs on a thread of its own.
        for _ in 0..500 {
            if !left.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!left.exists());
    }
}
