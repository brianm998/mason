// SPDX-License-Identifier: GPL-3.0-or-later

//! Ancestry answers for settling debts (s2700, decision 2475). Settling asks whether a task's
//! commit is an ancestor of each of many recorded greens: one `git merge-base --is-ancestor`
//! per pair took half an hour with hundreds of debts after every restart. Here one
//! `git rev-list` per commit names all of its ancestors, kept as a set, so every later question
//! about that commit is a lookup. A commit's ancestors never change, so a set stays right
//! for ever; a newer tip is built from an older one it descends from (`rev-list new ^old`
//! lists only what is new). Which commits are ancestors is exactly what git says: only how
//! often git is asked changes. Anything not a full commit name, or a failed `rev-list`, goes
//! to `git merge-base --is-ancestor` as before.

use mason_landing::git;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Key = [u8; 20];

/// How many tips keep their ancestor set (about a megabyte each in a repository of tens of
/// thousands of commits).
const KEEP: usize = 24;

struct Entry {
    repo: PathBuf,
    tip: String,
    set: Arc<HashSet<Key>>,
}

/// Oldest first; a use moves the entry to the end.
static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn key(s: &str) -> Option<Key> {
    if s.len() != 40 {
        return None;
    }
    let b = s.as_bytes();
    let mut out = [0u8; 20];
    for (i, o) in out.iter_mut().enumerate() {
        let hi = (b[2 * i] as char).to_digit(16)?;
        let lo = (b[2 * i + 1] as char).to_digit(16)?;
        *o = (hi * 16 + lo) as u8;
    }
    Some(out)
}

/// Whether `a` is an ancestor of `b` (or the same commit), as `git merge-base --is-ancestor`.
pub fn is_ancestor(repo: &Path, a: &str, b: &str) -> bool {
    let (Some(ka), Some(_)) = (key(a), key(b)) else {
        return git::is_ancestor(repo, a, b);
    };
    match ancestors(repo, b) {
        Some(set) => set.contains(&ka),
        None => git::is_ancestor(repo, a, b),
    }
}

/// Every ancestor of `tip` and `tip` itself, kept; `None` when git cannot list them.
fn ancestors(repo: &Path, tip: &str) -> Option<Arc<HashSet<Key>>> {
    let tip = tip.to_ascii_lowercase();
    let newest = {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = c.iter().position(|e| e.repo == repo && e.tip == tip) {
            let e = c.remove(i);
            let set = e.set.clone();
            c.push(e);
            return Some(set);
        }
        c.iter()
            .rev()
            .find(|e| e.repo == repo)
            .map(|e| (e.tip.clone(), e.set.clone()))
    };
    // The newest earlier tip this one descends from (the base only moves forward): list just
    // what is new. Otherwise list the whole history.
    let set = match newest {
        Some((old, old_set)) if git::is_ancestor(repo, &old, &tip) => {
            let out = git::run(repo, &["rev-list", &tip, &format!("^{old}")]).ok()?;
            let mut set = (*old_set).clone();
            add_lines(&mut set, &out)?;
            set
        }
        _ => {
            let out = git::run(repo, &["rev-list", &tip]).ok()?;
            let mut set = HashSet::new();
            add_lines(&mut set, &out)?;
            set
        }
    };
    let set = Arc::new(set);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.retain(|e| !(e.repo == repo && e.tip == tip));
    if c.len() >= KEEP {
        c.remove(0);
    }
    c.push(Entry {
        repo: repo.to_path_buf(),
        tip,
        set: set.clone(),
    });
    Some(set)
}

fn add_lines(set: &mut HashSet<Key>, out: &str) -> Option<()> {
    for l in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
        set.insert(key(l)?);
    }
    Some(())
}

#[cfg(test)]
fn cached(repo: &Path, tip: &str) -> bool {
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|e| e.repo == repo && e.tip == tip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn g(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn commit(dir: &Path, msg: &str) -> String {
        g(dir, &["commit", "--allow-empty", "-qm", msg]);
        g(dir, &["rev-parse", "HEAD"])
    }

    fn repo() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        g(t.path(), &["init", "-q", "-b", "main"]);
        t
    }

    #[test]
    fn ancestors_and_others_of_a_tip() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        g(t.path(), &["checkout", "-q", "-b", "side", &a]);
        let s = commit(t.path(), "s");
        g(t.path(), &["checkout", "-q", "main"]);
        let c = commit(t.path(), "c");
        assert!(is_ancestor(t.path(), &a, &c));
        assert!(is_ancestor(t.path(), &b, &c));
        assert!(is_ancestor(t.path(), &c, &c));
        assert!(!is_ancestor(t.path(), &c, &b));
        assert!(!is_ancestor(t.path(), &s, &c));
        assert!(is_ancestor(t.path(), &a, &s));
        // A commit git does not have, and a name that is not a full commit name.
        let none = "0".repeat(40);
        assert!(!is_ancestor(t.path(), &none, &c));
        assert!(is_ancestor(t.path(), "main~1", "main"));
        assert!(!is_ancestor(t.path(), "main", "main~1"));
    }

    #[test]
    fn a_moved_tip_keeps_the_earlier_answers_and_adds_the_new_commits() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        assert!(is_ancestor(t.path(), &a, &b));
        assert!(cached(t.path(), &b));
        let c = commit(t.path(), "c");
        let d = commit(t.path(), "d");
        // The new tip is answered, including what only the old tip knew and what is new.
        assert!(is_ancestor(t.path(), &a, &d));
        assert!(is_ancestor(t.path(), &c, &d));
        assert!(!is_ancestor(t.path(), &d, &b));
        assert!(cached(t.path(), &b) && cached(t.path(), &d));
        let new = ancestors(t.path(), &d).unwrap();
        let old = ancestors(t.path(), &b).unwrap();
        assert!(old.len() < new.len() && old.is_subset(&new));
        // A tip that does not descend from the newest one (history rewritten) is listed whole.
        g(t.path(), &["checkout", "-q", "-b", "other", &a]);
        let e = commit(t.path(), "e");
        assert!(is_ancestor(t.path(), &a, &e));
        assert!(!is_ancestor(t.path(), &b, &e));
    }
}
