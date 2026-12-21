// SPDX-License-Identifier: GPL-3.0-or-later

//! Writing a version or build number into the files a train declares: a pattern edit of the
//! text, then a read-back check. Text in, text out; the daemon reads and writes the files.
//! A Cargo.toml edit also edits the lockfile's own entries, which a bump script that skips
//! `Cargo.lock` leaves stale (ReelVault's did).

use crate::config::FileRule;
use regex::Regex;
use std::collections::BTreeMap;

/// Multi-line and CRLF-aware: `^` and `$` meet `\r\n` as well as `\n`, so a file read byte for
/// byte matches an anchored pattern whatever its line endings.
fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(&format!("(?mR){pattern}")).map_err(|e| format!("bad pattern {pattern:?}: {e}"))
}

/// Every value `pattern`'s capture group matches in `text`.
pub fn read_capture(text: &str, pattern: &str) -> Result<Vec<String>, String> {
    let re = compile(pattern)?;
    Ok(re
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect())
}

/// `text` with the capture group of every match of `pattern` replaced by `value`, read back.
/// No match, or a read-back that differs, is an error.
pub fn write_capture(text: &str, pattern: &str, value: &str) -> Result<String, String> {
    let re = compile(pattern)?;
    let mut out = String::new();
    let mut at = 0;
    let mut n = 0;
    for c in re.captures_iter(text) {
        let Some(g) = c.get(1) else { continue };
        out.push_str(&text[at..g.start()]);
        out.push_str(value);
        at = g.end();
        n += 1;
    }
    if n == 0 {
        return Err(format!("the pattern {pattern:?} matches nothing"));
    }
    out.push_str(&text[at..]);
    let back = read_capture(&out, pattern)?;
    if back.len() != n || back.iter().any(|v| v != value) {
        return Err(format!(
            "after writing {value:?} the pattern {pattern:?} reads {back:?}"
        ));
    }
    Ok(out)
}

/// The `(name, version, has_source)` of each `[[package]]` of a lockfile, with the line
/// range of its version.
fn lock_entries(text: &str) -> Vec<(String, String, bool, usize)> {
    let mut out = vec![];
    let mut cur: Option<(String, String, bool, usize)> = None;
    for (i, l) in text.lines().enumerate() {
        let t = l.trim();
        if t == "[[package]]" {
            out.extend(cur.take());
            cur = Some((String::new(), String::new(), false, usize::MAX));
        } else if let Some(c) = cur.as_mut() {
            let q = |k: &str| {
                t.strip_prefix(k)
                    .and_then(|r| r.trim().strip_prefix('='))
                    .map(|r| r.trim().trim_matches('"').to_string())
            };
            if let Some(n) = q("name") {
                c.0 = n;
            } else if let Some(v) = q("version") {
                c.1 = v;
                c.3 = i;
            } else if q("source").is_some() {
                c.2 = true;
            }
        }
    }
    out.extend(cur);
    out
}

/// A lockfile with the version of every entry that has no `source` (a package of this
/// workspace) and is at `old` changed to `new`, read back. No such entry is an error.
pub fn write_cargo_lock(lock: &str, old: &str, new: &str) -> Result<String, String> {
    let entries = lock_entries(lock);
    let lines: Vec<&str> = lock.split('\n').collect();
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let mut changed = 0;
    for (_, v, source, line) in &entries {
        if !*source && v == old && *line != usize::MAX {
            out[*line] = lines[*line].replacen(old, new, 1);
            changed += 1;
        }
    }
    if changed == 0 {
        return Err(format!(
            "Cargo.lock has no workspace package at version {old}"
        ));
    }
    let out = out.join("\n");
    let back = lock_entries(&out);
    let count = |v: &str| back.iter().filter(|(_, x, s, _)| !*s && x == v).count();
    if old != new && (count(old) != 0 || count(new) < changed) {
        return Err(format!(
            "Cargo.lock read back with {} package(s) at {old} and {} at {new}",
            count(old),
            count(new)
        ));
    }
    Ok(out)
}

/// Write `value` through every rule into `files` (path to text), all or nothing: on an
/// error the caller has nothing to write. A `Cargo.toml` rule also updates the
/// `Cargo.lock` beside it when `files` holds one. Returns the changed files only.
pub fn apply(
    files: &BTreeMap<String, String>,
    rules: &[FileRule],
    value: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for r in rules {
        let cur = out
            .get(&r.path)
            .or_else(|| files.get(&r.path))
            .ok_or_else(|| format!("{} is not there to write", r.path))?
            .clone();
        let old = read_capture(&cur, &r.pattern)
            .map_err(|e| format!("{}: {e}", r.path))?
            .into_iter()
            .next();
        let next =
            write_capture(&cur, &r.pattern, value).map_err(|e| format!("{}: {e}", r.path))?;
        out.insert(r.path.clone(), next);
        if r.path == "Cargo.toml" || r.path.ends_with("/Cargo.toml") {
            let lock = format!("{}.lock", r.path.trim_end_matches(".toml"));
            let lock_cur = out.get(&lock).or_else(|| files.get(&lock)).cloned();
            if let (Some(lock_text), Some(old)) = (lock_cur, old) {
                let n = write_cargo_lock(&lock_text, &old, value)
                    .map_err(|e| format!("{lock}: {e}"))?;
                out.insert(lock, n);
            }
        }
    }
    Ok(out)
}
