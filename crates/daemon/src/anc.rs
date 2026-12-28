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
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Key = [u8; 20];

/// How many tips keep their ancestor set (about a megabyte each in a repository of tens of
/// thousands of commits, so up to roughly 128 MB).
const KEEP: usize = 128;

/// Answers kept per generation (ancestry never changes), per (repo, ancestor, tip). When the
/// current generation is full it becomes the old one and the old one is dropped, so a sweep
/// over more pairs than one generation holds still finds most of what it asked last time
/// (an old hit moves back to the current generation). An entry is about 64 bytes, so the two
/// generations take at most about 40 MB.
const MEMO_MAX: usize = 300_000;

/// Most earlier tips tried as the base of a new tip's set before listing its whole history.
const BASE_TRIES: usize = 3;

/// Repository paths by small id, so a memo key is two commit names and a `u16`.
static REPOS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn repo_id(repo: &Path) -> Option<u16> {
    let mut r = REPOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = r.iter().position(|p| p == repo) {
        return Some(i as u16);
    }
    if r.len() >= u16::MAX as usize {
        return None;
    }
    r.push(repo.to_path_buf());
    Some((r.len() - 1) as u16)
}

type MemoKey = (u16, Key, Key);

/// A map in two generations: lookups see both, inserts go to the current one.
struct Gens<K, V> {
    cur: HashMap<K, V>,
    old: HashMap<K, V>,
    max: usize,
}

impl<K: std::hash::Hash + Eq + Clone, V: Copy> Gens<K, V> {
    fn new(max: usize) -> Self {
        Gens {
            cur: HashMap::new(),
            old: HashMap::new(),
            max,
        }
    }

    fn get(&mut self, k: &K) -> Option<V> {
        if let Some(v) = self.cur.get(k) {
            return Some(*v);
        }
        let v = *self.old.get(k)?;
        self.put(k.clone(), v);
        Some(v)
    }

    fn put(&mut self, k: K, v: V) {
        if self.cur.len() >= self.max {
            self.old = std::mem::take(&mut self.cur);
        }
        self.cur.insert(k, v);
    }
}

/// Answers that cannot change: `true` always; `false` only when the ancestor commit exists
/// (a commit git lacks today may arrive later).
static MEMO: Mutex<Option<Gens<MemoKey, bool>>> = Mutex::new(None);

/// Commits known to exist, per repo, so a `false` answer about them can be kept.
static EXISTS: Mutex<Option<Gens<(u16, Key), ()>>> = Mutex::new(None);

fn memo_get(k: &MemoKey) -> Option<bool> {
    MEMO.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|m| m.get(k))
}

fn memo_put(k: MemoKey, v: bool) {
    MEMO.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Gens::new(MEMO_MAX))
        .put(k, v);
}

// Git processes started here (read by tests); per thread, so tests running side by side do
// not count each other's git.
thread_local! {
    static GIT_CALLS: Cell<usize> = const { Cell::new(0) };
}

#[track_caller]
fn git_run(repo: &Path, args: &[&str]) -> Result<String, git::GitError> {
    GIT_CALLS.with(|c| c.set(c.get() + 1));
    git::run(repo, args)
}

#[track_caller]
fn git_is_ancestor(repo: &Path, a: &str, b: &str) -> bool {
    GIT_CALLS.with(|c| c.set(c.get() + 1));
    git::is_ancestor(repo, a, b)
}

/// How long a "this commit is missing" answer is believed when no ref change was seen: a backstop
/// for refs changed outside MASON.
const MISSING_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// Most missing commits kept; the set is cleared when it fills.
const MISSING_MAX: usize = 100_000;

/// Commits git lacked, per repo, with the repository's ref generation and the time it was seen.
type MissingMap = HashMap<(u16, Key), (u64, std::time::Instant)>;
static MISSING: Mutex<Option<MissingMap>> = Mutex::new(None);

fn is_missing(repo: &Path, rid: Option<u16>, k: Key) -> bool {
    let Some(r) = rid else { return false };
    let generation = git::ref_generation(repo);
    let mut g = MISSING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = g.as_mut() else { return false };
    match m.get(&(r, k)) {
        Some((gen_, at)) if *gen_ == generation && at.elapsed() < MISSING_TTL => true,
        Some(_) => {
            m.remove(&(r, k));
            false
        }
        None => false,
    }
}

fn note_missing(repo: &Path, rid: Option<u16>, k: Key) {
    let Some(r) = rid else { return };
    let generation = git::ref_generation(repo);
    let mut g = MISSING.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() >= MISSING_MAX {
        m.clear();
    }
    m.insert((r, k), (generation, std::time::Instant::now()));
}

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
    let (Some(ka), Some(kb)) = (key(a), key(b)) else {
        return git_is_ancestor(repo, a, b);
    };
    let rid = repo_id(repo);
    let mk = rid.map(|r| (r, ka, kb));
    if let Some(v) = mk.as_ref().and_then(memo_get) {
        return v;
    }
    if is_missing(repo, rid, ka) || is_missing(repo, rid, kb) {
        return false;
    }
    let Some(set) = ancestors(repo, b) else {
        // `rev-list` failed: `b` is not here. Remember it until the refs change.
        note_missing(repo, rid, kb);
        return false;
    };
    let ans = set.contains(&ka);
    if let Some(mk) = mk {
        if ans || commit_exists(repo, rid, a, ka) {
            memo_put(mk, ans);
        }
    } else if !ans {
        commit_exists(repo, rid, a, ka);
    }
    ans
}

/// The kept ancestor set of `tip`, if there is one; never starts git.
fn cached_set(repo: &Path, tip: &str) -> Option<Arc<HashSet<Key>>> {
    let tip = tip.to_ascii_lowercase();
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|e| e.repo == repo && e.tip == tip)
        .map(|e| e.set.clone())
}

/// Asks "is `a` an ancestor of this tip?" for many tips, in the caller's order, and gives the
/// answers git would give with fewer questions. If `a` is not an ancestor of tip `g`, it is not
/// an ancestor of any commit inside `g`'s history either, so a later tip found in the ancestor
/// set of an earlier `false` tip is answered `false` without asking. Greens recorded for a
/// suite are mostly tips of one line of history, so one `false` answers nearly all of them.
pub struct AncProbe<'a> {
    repo: &'a Path,
    a: &'a str,
    /// Ancestor sets of the tips that answered `false`, held for the life of the probe.
    falses: Vec<Arc<HashSet<Key>>>,
}

impl<'a> AncProbe<'a> {
    pub fn new(repo: &'a Path, a: &'a str) -> Self {
        AncProbe {
            repo,
            a,
            falses: Vec::new(),
        }
    }

    /// Whether `a` is an ancestor of `tip`, as [`is_ancestor`].
    pub fn is_ancestor_of(&mut self, tip: &str) -> bool {
        let Some(kt) = key(tip) else {
            return is_ancestor(self.repo, self.a, tip);
        };
        if self.falses.iter().any(|s| s.contains(&kt)) {
            return false;
        }
        let ans = is_ancestor(self.repo, self.a, tip);
        if !ans && key(self.a).is_some() {
            if let Some(set) = cached_set(self.repo, tip) {
                self.falses.push(set);
            }
        }
        ans
    }
}

/// The index of the first tip, in the order given, that has `a` as an ancestor (or is `a`):
/// the same answer as asking [`is_ancestor`] of each tip in turn, with fewer questions.
pub fn first_descendant<'a>(
    repo: &Path,
    a: &str,
    tips: impl IntoIterator<Item = &'a str>,
) -> Option<usize> {
    let mut probe = AncProbe::new(repo, a);
    tips.into_iter().position(|t| probe.is_ancestor_of(t))
}

/// Whether `a` is a commit this repository has (kept once known).
fn commit_exists(repo: &Path, rid: Option<u16>, a: &str, ka: Key) -> bool {
    let id = rid.map(|r| (r, ka));
    if let Some(id) = &id {
        if EXISTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|s| s.get(id).is_some())
        {
            return true;
        }
    }
    let held = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|e| e.repo == repo && e.set.contains(&ka));
    if !held && git_run(repo, &["cat-file", "-e", &format!("{a}^{{commit}}")]).is_err() {
        note_missing(repo, rid, ka);
        return false;
    }
    if let Some(id) = id {
        EXISTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| Gens::new(MEMO_MAX))
            .put(id, ());
    }
    true
}

/// Every ancestor of `tip` and `tip` itself, kept; `None` when git cannot list them.
fn ancestors(repo: &Path, tip: &str) -> Option<Arc<HashSet<Key>>> {
    let tip = tip.to_ascii_lowercase();
    let cands: Vec<(String, Arc<HashSet<Key>>)> = {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = c.iter().position(|e| e.repo == repo && e.tip == tip) {
            let e = c.remove(i);
            let set = e.set.clone();
            c.push(e);
            return Some(set);
        }
        let kt = key(&tip)?;
        let mut v: Vec<_> = c
            .iter()
            .filter(|e| e.repo == repo)
            .map(|e| (e.tip.clone(), e.set.clone()))
            .collect();
        // A cached set holding `tip` bounds its history: a base must lie inside it.
        let above: Option<Arc<HashSet<Key>>> = v
            .iter()
            .filter(|(_, s)| s.contains(&kt))
            .map(|(_, s)| s.clone())
            .min_by_key(|s| s.len());
        if let Some(above) = above {
            v.retain(|(t, _)| key(t).is_some_and(|k| above.contains(&k) && k != kt));
        }
        // Largest history first: the fewest commits left to list.
        v.sort_by_key(|(_, s)| std::cmp::Reverse(s.len()));
        v
    };
    // The nearest earlier tip this one descends from: list just what is new. Otherwise list
    // the whole history.
    let mut base = None;
    let rid = repo_id(repo);
    let kt = key(&tip)?;
    for (old, old_set) in cands.into_iter().take(BASE_TRIES) {
        // An answer already kept (both commits exist: `old` has a set, `tip` is being listed)
        // saves the git call; a new one is kept for the next time.
        let mk = rid.zip(key(&old)).map(|(r, ko)| (r, ko, kt));
        let known = mk.as_ref().and_then(memo_get);
        let yes = match known {
            Some(v) => v,
            None => {
                let v = git_is_ancestor(repo, &old, &tip);
                if let Some(mk) = mk {
                    if v {
                        memo_put(mk, true);
                    }
                }
                v
            }
        };
        if yes {
            base = Some((old, old_set));
            break;
        }
    }
    let set = match base {
        Some((old, old_set)) => {
            let out = git_run(repo, &["rev-list", &tip, &format!("^{old}")]).ok()?;
            let mut set = (*old_set).clone();
            add_lines(&mut set, &out)?;
            set
        }
        None => {
            let out = git_run(repo, &["rev-list", &tip]).ok()?;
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
fn git_calls() -> usize {
    GIT_CALLS.with(Cell::get)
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
    fn a_missing_tip_is_asked_of_git_once_until_the_refs_change() {
        let t = repo();
        let a = commit(t.path(), "a");
        let missing = "1".repeat(40);
        let before = git_calls();
        assert!(!is_ancestor(t.path(), &a, &missing));
        let first = git_calls() - before;
        assert!(first >= 1);
        assert!(!is_ancestor(t.path(), &a, &missing));
        assert_eq!(git_calls() - before, first, "second question started git");
        git::bump_ref_generation(t.path());
        assert!(!is_ancestor(t.path(), &a, &missing));
        assert!(
            git_calls() - before > first,
            "no new question after refs changed"
        );
    }

    #[test]
    fn a_missing_ancestor_is_remembered_as_not_an_ancestor() {
        let t = repo();
        let a = commit(t.path(), "a");
        let missing = "2".repeat(40);
        assert!(is_ancestor(t.path(), &a, &a)); // the tip's set is now kept
        let before = git_calls();
        assert!(!is_ancestor(t.path(), &missing, &a));
        assert_eq!(git_calls() - before, 1, "one cat-file");
        assert!(!is_ancestor(t.path(), &missing, &a));
        assert_eq!(git_calls() - before, 1, "cat-file ran again");
    }

    #[test]
    fn a_commit_that_arrives_after_a_ref_change_is_found() {
        let src = repo();
        let a = commit(src.path(), "a");
        let dst = tempfile::tempdir().unwrap();
        g(dst.path(), &["init", "-q", "-b", "main"]);
        g(
            dst.path(),
            &["fetch", "-q", src.path().to_str().unwrap(), "main"],
        );
        let b = commit(src.path(), "b");
        assert!(!is_ancestor(dst.path(), &a, &b), "b is not in dst yet");
        g(
            dst.path(),
            &["fetch", "-q", src.path().to_str().unwrap(), "main"],
        );
        git::bump_ref_generation(dst.path());
        assert!(is_ancestor(dst.path(), &a, &b));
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

    #[test]
    fn memo_matches_git_and_repeats_without_git() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        g(t.path(), &["checkout", "-q", "-b", "side", &a]);
        let s = commit(t.path(), "s");
        g(t.path(), &["checkout", "-q", "main"]);
        g(t.path(), &["merge", "-q", "--no-ff", "-m", "m", "side"]);
        let m = g(t.path(), &["rev-parse", "HEAD"]);
        let c = commit(t.path(), "c");
        let none = "0".repeat(40);
        let all = [&a, &b, &s, &m, &c, &none];
        let first: Vec<bool> = all
            .iter()
            .flat_map(|x| all.iter().map(move |y| (x, y)))
            .map(|(x, y)| is_ancestor(t.path(), x, y))
            .collect();
        for ((x, y), got) in all
            .iter()
            .flat_map(|x| all.iter().map(move |y| (x, y)))
            .zip(&first)
        {
            assert_eq!(*got, git::is_ancestor(t.path(), x, y), "{x} {y}");
        }
        // Merge side branch: s is under m and c, not under b.
        assert!(is_ancestor(t.path(), &s, &m) && is_ancestor(t.path(), &s, &c));
        assert!(!is_ancestor(t.path(), &s, &b));
        let before = git_calls();
        let again: Vec<bool> = all
            .iter()
            .flat_map(|x| all.iter().map(move |y| (x, y)))
            .filter(|(x, y)| **x != &none && **y != &none)
            .map(|(x, y)| is_ancestor(t.path(), x, y))
            .collect();
        assert_eq!(again.len(), 25);
        assert_eq!(git_calls(), before, "repeat sweep started git");
    }

    #[test]
    fn many_tips_are_answered_from_nearer_cached_tips() {
        let t = repo();
        let mut tips = vec![commit(t.path(), "c0")];
        for i in 1..10 {
            tips.push(commit(t.path(), &format!("c{i}")));
        }
        // Newest first: every later tip is older than the cached ones, then a sweep repeats.
        for tip in tips.iter().rev() {
            for a in &tips {
                let want = git::is_ancestor(t.path(), a, tip);
                assert_eq!(is_ancestor(t.path(), a, tip), want);
            }
        }
        let before = git_calls();
        for tip in &tips {
            for a in &tips {
                is_ancestor(t.path(), a, tip);
            }
        }
        assert_eq!(git_calls(), before);
    }

    #[test]
    fn a_tip_off_the_newest_reuses_a_nearer_cached_one() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        assert!(is_ancestor(t.path(), &a, &b));
        g(t.path(), &["checkout", "-q", "-b", "other", &a]);
        let x = commit(t.path(), "x");
        // The newest cached tip is `x`'s sibling line: cache `x` last.
        assert!(is_ancestor(t.path(), &a, &x));
        assert!(!is_ancestor(t.path(), &b, &x));
        // `y` descends from `b` (older cached), not from the newest cached tip `x`.
        g(t.path(), &["checkout", "-q", "main"]);
        let y = commit(t.path(), "y");
        let before = git_calls();
        assert!(is_ancestor(t.path(), &b, &y));
        assert!(!is_ancestor(t.path(), &x, &y));
        // Only the new commit was listed, not the whole history: no bare `rev-list y`.
        let set = ancestors(t.path(), &y).unwrap();
        assert_eq!(set.len(), 3);
        assert!(git_calls() > before);
        assert!(set.contains(&key(&a).unwrap()) && set.contains(&key(&b).unwrap()));
    }

    #[test]
    fn two_generations_keep_the_recent_half_and_promote_old_hits() {
        let mut g: Gens<u32, bool> = Gens::new(3);
        for k in 0..3 {
            g.put(k, true);
        }
        g.put(3, false); // 0..3 become the old generation
        assert_eq!(g.get(&1), Some(true)); // old hit, promoted
        assert_eq!(g.get(&3), Some(false));
        assert_eq!(g.get(&9), None);
        g.put(4, true);
        g.put(5, true); // the current generation fills and rotates: 3, 1, 4 are now old
        assert_eq!(g.get(&1), Some(true));
        assert_eq!(g.get(&0), None, "two rotations later it is gone");
    }

    #[test]
    fn a_second_pass_over_more_pairs_than_the_old_cap_starts_no_git() {
        let t = repo();
        // 520 commits in a line by fast-import (one git process).
        let n = 520usize;
        let mut stream = String::new();
        for i in 0..n {
            stream.push_str(&format!(
                "commit refs/heads/main\nmark :{}\ncommitter t <t@t> {} +0000\ndata 1\nx\n",
                i + 1,
                i + 1
            ));
            if i > 0 {
                stream.push_str(&format!("from :{i}\n"));
            }
            stream.push('\n');
        }
        let mut child = Command::new("git")
            .current_dir(t.path())
            .args(["fast-import", "--quiet"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), stream.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        let shas: Vec<String> = g(t.path(), &["rev-list", "--reverse", "main"])
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(shas.len(), n);
        assert!(n * n > 200_000);
        let pass = |t: &Path| -> usize {
            let mut yes = 0;
            for tip in &shas {
                for a in &shas {
                    yes += usize::from(is_ancestor(t, a, tip));
                }
            }
            yes
        };
        let first = pass(t.path());
        assert_eq!(first, n * (n + 1) / 2);
        let before = git_calls();
        assert_eq!(pass(t.path()), first);
        assert_eq!(git_calls(), before, "second pass started git");
    }

    #[test]
    fn first_descendant_matches_asking_each_tip() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        g(t.path(), &["checkout", "-q", "-b", "side", &a]);
        let s = commit(t.path(), "s");
        g(t.path(), &["checkout", "-q", "main"]);
        let c = commit(t.path(), "c");
        let d = commit(t.path(), "d");
        let none = "0".repeat(40);
        let tips: Vec<&str> = vec![&s, &none, "main~3", &d, &c, "main", &b];
        for x in [&a, &b, &c, &d, &s, &none] {
            for start in 0..tips.len() {
                let sl = &tips[start..];
                let want = sl.iter().position(|y| git::is_ancestor(t.path(), x, y));
                let got = first_descendant(t.path(), x, sl.iter().copied());
                assert_eq!(got, want, "{x} from {start}");
            }
        }
        // A missing `a` is under nothing.
        assert_eq!(
            first_descendant(t.path(), &none, tips.iter().copied()),
            None
        );
        // No tips.
        assert_eq!(first_descendant(t.path(), &a, std::iter::empty()), None);
    }

    #[test]
    fn tips_inside_a_false_tip_are_not_asked_about() {
        let t = repo();
        let base = commit(t.path(), "base");
        let mut line = vec![base];
        for i in 0..40 {
            line.push(commit(t.path(), &format!("c{i}")));
        }
        // `x` sits on a side branch from the first commit: under none of the line's tips.
        g(t.path(), &["checkout", "-q", "-b", "side", &line[0]]);
        let x = commit(t.path(), "x");
        // Newest first, as greens are.
        let tips: Vec<&str> = line.iter().rev().map(String::as_str).collect();
        let before = git_calls();
        assert_eq!(first_descendant(t.path(), &x, tips.iter().copied()), None);
        let asked = git_calls() - before;
        assert!(
            asked <= 3,
            "git started {asked} times for {} tips",
            tips.len()
        );
        // The answer for the whole line is the same as git's.
        assert!(tips.iter().all(|y| !git::is_ancestor(t.path(), &x, y)));
        // Contained tips are skipped, yet a later tip that holds `a` is still found.
        let tips2 = [line[40].as_str(), line[20].as_str()];
        assert_eq!(
            first_descendant(t.path(), &line[30], tips2.iter().copied()),
            Some(0)
        );
        assert_eq!(
            first_descendant(t.path(), &line[30], tips2[1..].iter().copied()),
            None
        );
    }

    #[test]
    fn a_probe_answers_one_tip_at_a_time_like_is_ancestor() {
        let t = repo();
        let a = commit(t.path(), "a");
        let b = commit(t.path(), "b");
        let c = commit(t.path(), "c");
        let mut p = AncProbe::new(t.path(), &b);
        assert!(!p.is_ancestor_of(&a));
        assert!(p.is_ancestor_of(&c));
        assert!(p.is_ancestor_of(&b));
        assert!(!p.is_ancestor_of(&a));
        assert!(p.is_ancestor_of("main"));
    }
}
