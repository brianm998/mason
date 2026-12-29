// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflict prediction (#2822): a trial merge of two waiting tasks, or of a task and the base
//! tip, with `git merge-tree --write-tree` (no worktree, no index). Conflicted paths a known
//! resolver handles (`[resolve]`, `json_union`) are dropped; what is left is a predicted
//! conflict with its files. Results are cached by `(head_a, head_b, base_tip)`, so only new or
//! moved tasks are tried again.
//!
//! A pair is predicted on the base tip (#3888): each head is merged with the tip once
//! ([`Head`]), and two heads that are both clean against it are tried as those merged trees,
//! with the tip as their common ancestor. A head that conflicts with the base cannot be merged,
//! so its pairs are tried raw, and only a file both tasks' own changes touch counts: the rest is
//! the base's conflict, not the pair's.
//!
//! Nothing here runs in the batch-forming path: the daemon fills the cache in the background
//! and forming reads what is there. A pair with no entry is "no prediction".

use crate::git;
use crate::jsonunion::glob_match;
use crate::proc;
use crate::resolve::Resolvers;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The second head of an entry that is a task against the base tip.
pub const AGAINST_BASE: &str = "base";

/// The second head of the stored row that keeps a head's [`Head`].
pub const MERGED: &str = "merged";

/// The key stored predictions are saved under for `base_tip`. Versioned: rows written by an
/// older way of predicting (raw head against raw head) are never read as answers.
pub fn store_key(base_tip: &str) -> String {
    format!("2:{base_tip}")
}

/// One head merged with the base tip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// It merges: a commit of the merged tree whose only parent is the tip, and, once a pair
    /// needed them, the files it changes on the tip.
    Clean {
        commit: String,
        own: Option<BTreeSet<String>>,
    },
    /// It conflicts with the base: the files its own changes (from its merge base) touch.
    Conflicts { own: BTreeSet<String> },
}

impl Head {
    fn own(&self) -> Option<&BTreeSet<String>> {
        match self {
            Head::Clean { own, .. } => own.as_ref(),
            Head::Conflicts { own } => Some(own),
        }
    }

    /// As the files of a stored row.
    pub fn encode(&self) -> Vec<String> {
        match self {
            Head::Clean { commit, own } => {
                let mut v = vec!["clean".to_string(), commit.clone()];
                if let Some(own) = own {
                    v.push("own".into());
                    v.extend(own.iter().cloned());
                }
                v
            }
            Head::Conflicts { own } => std::iter::once("conflicts".to_string())
                .chain(own.iter().cloned())
                .collect(),
        }
    }

    pub fn decode(v: &[String]) -> Option<Head> {
        match v.first()?.as_str() {
            "clean" => Some(Head::Clean {
                commit: v.get(1)?.clone(),
                own: v.get(2).map(|_| v[3..].iter().cloned().collect()),
            }),
            "conflicts" => Some(Head::Conflicts {
                own: v[1..].iter().cloned().collect(),
            }),
            _ => None,
        }
    }
}

/// The paths a trial merge of `a` and `b` left conflicted, resolvers not considered.
/// `Err` when git could not say (not a conflict).
pub fn trial_merge(repo: &Path, a: &str, b: &str) -> Result<Vec<String>, String> {
    Ok(merge_tree(repo, a, b)?.1)
}

/// The merged tree of `a` and `b` and the paths it left conflicted.
pub(crate) fn merge_tree(repo: &Path, a: &str, b: &str) -> Result<(String, Vec<String>), String> {
    let mut cmd = git::command_in(repo);
    cmd.args(["merge-tree", "--write-tree", "--name-only", "-z", a, b])
        .current_dir(repo);
    let o = proc::output(&mut cmd, git::default_deadline()).map_err(|e| format!("{e:?}"))?;
    let tree = String::from_utf8_lossy(o.stdout.split(|b| *b == 0).next().unwrap_or_default())
        .trim()
        .to_string();
    match o.status.code() {
        Some(0) => Ok((tree, vec![])),
        Some(1) => Ok((tree, conflicted_paths(&o.stdout))),
        _ => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
    }
}

/// A commit of `tree` on `parents`, with a fixed identity and date so a repeat is the same object.
pub(crate) fn commit_tree(repo: &Path, tree: &str, parents: &[&str]) -> Result<String, String> {
    let mut cmd = git::command_in(repo);
    cmd.args(["commit-tree", tree]).current_dir(repo);
    for p in parents {
        cmd.args(["-p", p]);
    }
    cmd.args(["-m", "conflict prediction"]);
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "MASON")
            .env(format!("GIT_{who}_EMAIL"), "mason@localhost")
            .env(format!("GIT_{who}_DATE"), "@1000000000 +0000");
    }
    let o = proc::output(&mut cmd, git::default_deadline()).map_err(|e| format!("{e:?}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Merge `head` with the tip once: its conflicted paths and what pairs need of it.
fn prepare(repo: &Path, tip: &str, head: &str) -> Result<(Vec<String>, Head), String> {
    let (tree, conflicts) = merge_tree(repo, head, tip)?;
    let info = if conflicts.is_empty() {
        Head::Clean {
            commit: commit_tree(repo, &tree, &[tip])?,
            own: None,
        }
    } else {
        let range = format!("{tip}...{head}");
        let out = git::run(repo, &["diff", "--no-renames", "--name-only", "-z", &range])
            .map_err(|e| e.to_string())?;
        Head::Conflicts {
            own: out.split_terminator('\0').map(String::from).collect(),
        }
    };
    Ok((conflicts, info))
}

/// What each merged commit changes on its parent (the tip), in one git run.
fn changes_of(repo: &Path, commits: &[&str]) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--no-renames",
        "--no-show-signature",
        "--name-only",
        "-z",
        "--format=%x01%H",
    ];
    args.extend_from_slice(commits);
    let out = git::run(repo, &args).map_err(|e| e.to_string())?;
    Ok(out
        .split('\u{1}')
        .filter(|r| !r.is_empty())
        .map(|record| {
            let mut parts = record
                .split('\0')
                .map(|p| p.trim_start_matches('\n'))
                .filter(|p| !p.is_empty());
            let oid = parts.next().unwrap_or_default().trim().to_string();
            (oid, parts.map(String::from).collect())
        })
        .collect())
}

/// The conflicted paths of `merge-tree -z --name-only` output: the tree id, then each path, then
/// an empty entry and the messages.
fn conflicted_paths(out: &[u8]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for (i, part) in out.split(|b| *b == 0).enumerate() {
        if i == 0 {
            continue;
        }
        if part.is_empty() {
            break;
        }
        paths.insert(String::from_utf8_lossy(part).to_string());
    }
    paths.into_iter().collect()
}

fn handled(r: &Resolvers, json_union: &[String], path: &str) -> bool {
    [
        r.migrations.as_slice(),
        &r.sorted_lines,
        &r.append_lines,
        &r.sorted_rows,
        &r.token_lines,
        &r.generated_lists,
        json_union,
    ]
    .iter()
    .any(|g| g.iter().any(|p| glob_match(p, path)))
        || r.is_generated_file(path)
}

/// The conflicted `files` that no known resolver handles.
pub fn unresolvable(r: &Resolvers, json_union: &[String], files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|f| !handled(r, json_union, f))
        .cloned()
        .collect()
}

/// The predicted conflict of two heads: the files a trial merge leaves that no resolver handles.
pub fn predict(
    repo: &Path,
    a: &str,
    b: &str,
    r: &Resolvers,
    json_union: &[String],
) -> Result<Vec<String>, String> {
    Ok(unresolvable(r, json_union, &trial_merge(repo, a, b)?))
}

/// An entry's key, the heads ordered so `(a, b)` and `(b, a)` are one.
pub type Key = (String, String, String);

pub fn key(a: &str, b: &str, base_tip: &str) -> Key {
    if a <= b {
        (a.into(), b.into(), base_tip.into())
    } else {
        (b.into(), a.into(), base_tip.into())
    }
}

/// The cache of predictions: key to the predicted conflicting files (empty: no conflict).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cache {
    map: BTreeMap<Key, Vec<String>>,
    /// Each head merged with a base tip, by `(head, base_tip)`.
    heads: BTreeMap<(String, String), Head>,
}

impl Cache {
    pub fn get(&self, a: &str, b: &str, base_tip: &str) -> Option<&Vec<String>> {
        self.map.get(&key(a, b, base_tip))
    }

    pub fn put(&mut self, a: &str, b: &str, base_tip: &str, files: Vec<String>) {
        self.map.insert(key(a, b, base_tip), files);
    }

    /// Every entry.
    pub fn entries(&self) -> impl Iterator<Item = (&Key, &Vec<String>)> {
        self.map.iter()
    }

    /// The [`Head`]s known for `base_tip`, by head.
    pub fn heads(&self, base_tip: &str) -> BTreeMap<String, Head> {
        self.heads
            .iter()
            .filter(|((_, base), _)| base == base_tip)
            .map(|((h, _), info)| (h.clone(), info.clone()))
            .collect()
    }

    pub fn put_head(&mut self, head: &str, base_tip: &str, info: Head) {
        self.heads.insert((head.into(), base_tip.into()), info);
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Entries under `old_base` become entries under `new_base`, except those the base change
    /// may have altered: a pair whose heads' own files (`files_of`, by head) meet `touched`.
    /// Returns the number carried over.
    pub fn carry(
        &mut self,
        old_base: &str,
        new_base: &str,
        touched: &BTreeSet<String>,
        files_of: &dyn Fn(&str) -> BTreeSet<String>,
    ) -> usize {
        let mut carried = vec![];
        for ((a, b, base), files) in &self.map {
            if base != old_base {
                continue;
            }
            let hit = |h: &str| h != AGAINST_BASE && !files_of(h).is_disjoint(touched);
            // A task against the base always depends on it: only pairs carry.
            if a == AGAINST_BASE || b == AGAINST_BASE || hit(a) || hit(b) {
                continue;
            }
            carried.push((a.clone(), b.clone(), files.clone()));
        }
        let n = carried.len();
        for (a, b, f) in carried {
            self.map.insert(key(&a, &b, new_base), f);
        }
        n
    }

    /// Drop entries not under `base_tip` that name no head in `live`.
    pub fn retain_live(&mut self, base_tip: &str, live: &BTreeSet<String>) {
        self.map.retain(|(a, b, base), _| {
            base == base_tip
                && (a == AGAINST_BASE || live.contains(a))
                && (b == AGAINST_BASE || live.contains(b))
        });
        self.heads
            .retain(|(head, base), _| base == base_tip && live.contains(head));
    }
}

/// The pairs of `heads` (and each head against the base) the cache has no answer for.
pub fn missing(cache: &Cache, heads: &[String], base_tip: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    for (i, a) in heads.iter().enumerate() {
        if cache.get(a, AGAINST_BASE, base_tip).is_none() {
            out.push((a.clone(), AGAINST_BASE.to_string()));
        }
        for b in &heads[i + 1..] {
            if cache.get(a, b, base_tip).is_none() {
                out.push((a.clone(), b.clone()));
            }
        }
    }
    out
}

/// `f` over `items`, at most `jobs` at once; the answers in the items' order.
fn parallel<T: Sync, R: Send>(items: &[T], jobs: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(vec![]);
    std::thread::scope(|sc| {
        for _ in 0..jobs.max(1).min(items.len()) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some(item) = items.get(i) else { break };
                let r = f(item);
                out.lock().unwrap_or_else(|e| e.into_inner()).push((i, r));
            });
        }
    });
    let mut out = out.into_inner().unwrap_or_else(|e| e.into_inner());
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, r)| r).collect()
}

/// Fill the cache for `pairs` with at most `jobs` git processes at once. `base_tip` is the
/// commit a pair against the base is tried with, and the one every pair is predicted on. Pairs
/// that git cannot try are left out.
pub fn run_pairs(
    repo: &Path,
    base_tip: &str,
    pairs: &[(String, String)],
    r: &Resolvers,
    json_union: &[String],
    jobs: usize,
) -> Vec<(String, String, Vec<String>)> {
    run_pairs_with(
        repo,
        base_tip,
        pairs,
        r,
        json_union,
        jobs,
        &mut BTreeMap::new(),
    )
}

/// [`run_pairs`] with the heads already merged with `base_tip` in `heads`: those are not merged
/// again, and the ones merged or completed here are added to it.
pub fn run_pairs_with(
    repo: &Path,
    base_tip: &str,
    pairs: &[(String, String)],
    r: &Resolvers,
    json_union: &[String],
    jobs: usize,
    heads: &mut BTreeMap<String, Head>,
) -> Vec<(String, String, Vec<String>)> {
    // Every head asked about against the base, and every head of a pair not merged yet.
    let mut need = BTreeSet::new();
    for (a, b) in pairs {
        if b == AGAINST_BASE {
            need.insert(a.as_str());
        } else {
            need.extend(
                [a, b]
                    .into_iter()
                    .filter(|h| !heads.contains_key(*h))
                    .map(String::as_str),
            );
        }
    }
    let need: Vec<&str> = need.into_iter().collect();
    let mut against = BTreeMap::new();
    let prepared = parallel(&need, jobs, |h| prepare(repo, base_tip, h));
    for (h, done) in need.iter().zip(prepared) {
        if let Ok((conflicts, info)) = done {
            against.insert(*h, unresolvable(r, json_union, &conflicts));
            heads.entry((*h).to_string()).or_insert(info);
        }
    }

    // A pair with a head that conflicts with the base also needs what the clean one changes.
    let conflicting = |h: &String| matches!(heads.get(h), Some(Head::Conflicts { .. }));
    let mut wanted = BTreeSet::new();
    for (a, b) in pairs.iter().filter(|(_, b)| b != AGAINST_BASE) {
        for (stale, other) in [(a, b), (b, a)] {
            if conflicting(stale) {
                if let Some(Head::Clean { commit, own: None }) = heads.get(other) {
                    wanted.insert(commit.clone());
                }
            }
        }
    }
    if !wanted.is_empty() {
        let commits: Vec<&str> = wanted.iter().map(String::as_str).collect();
        if let Ok(changes) = changes_of(repo, &commits) {
            for info in heads.values_mut() {
                if let Head::Clean { commit, own } = info {
                    if let Some(c) = changes.get(commit) {
                        *own = Some(c.clone());
                    }
                }
            }
        }
    }

    let done = parallel(pairs, jobs, |(a, b)| {
        if b == AGAINST_BASE {
            return against.get(a.as_str()).cloned();
        }
        match (heads.get(a)?, heads.get(b)?) {
            (Head::Clean { commit: ca, .. }, Head::Clean { commit: cb, .. }) => {
                predict(repo, ca, cb, r, json_union).ok()
            }
            (ha, hb) => {
                let mut files = predict(repo, a, b, r, json_union).ok()?;
                if !files.is_empty() {
                    let (oa, ob) = (ha.own()?, hb.own()?);
                    files.retain(|f| oa.contains(f) && ob.contains(f));
                }
                Some(files)
            }
        }
    });
    pairs
        .iter()
        .zip(done)
        .filter_map(|((a, b), files)| Some((a.clone(), b.clone(), files?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_tables_use_the_configured_resolver() {
        let r = Resolvers {
            sorted_rows: vec!["docs/*.tsv".into()],
            token_lines: vec![],
            ..Default::default()
        };
        assert_eq!(
            unresolvable(&r, &[], &["docs/census.tsv".into(), "code".into()]),
            ["code"]
        );
    }

    #[test]
    fn paths_are_read_up_to_the_empty_entry() {
        let out = b"treeid\0a/b.rs\0c.rs\0\0Auto-merging a/b.rs\0CONFLICT (content)\0";
        assert_eq!(conflicted_paths(out), vec!["a/b.rs", "c.rs"]);
        assert!(conflicted_paths(b"treeid\0\0").is_empty());
    }

    #[test]
    fn a_pair_is_one_key_either_way() {
        assert_eq!(key("b", "a", "t"), key("a", "b", "t"));
    }

    #[test]
    fn carry_keeps_pairs_the_base_change_did_not_touch() {
        let mut c = Cache::default();
        c.put("h1", "h2", "old", vec![]);
        c.put("h1", "h3", "old", vec!["x".into()]);
        c.put("h1", AGAINST_BASE, "old", vec![]);
        let touched: BTreeSet<String> = ["f3".to_string()].into();
        let files = |h: &str| -> BTreeSet<String> { [format!("f{}", &h[1..])].into() };
        assert_eq!(c.carry("old", "new", &touched, &files), 1);
        assert!(c.get("h1", "h2", "new").is_some());
        assert!(c.get("h1", "h3", "new").is_none());
        assert!(c.get("h1", AGAINST_BASE, "new").is_none());
    }

    #[test]
    fn missing_lists_pairs_and_bases_without_an_answer() {
        let mut c = Cache::default();
        c.put("a", "b", "t", vec![]);
        c.put("a", AGAINST_BASE, "t", vec![]);
        let heads = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            missing(&c, &heads, "t"),
            vec![("b".to_string(), AGAINST_BASE.to_string())]
        );
    }

    fn sh(cwd: &Path, args: &[&str]) -> String {
        git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A commit on a new branch off `from`, with these files.
    fn branch(r: &Path, name: &str, from: &str, files: &[(&str, &str)]) -> String {
        sh(r, &["checkout", "-q", "-b", name, from]);
        for (n, body) in files {
            std::fs::write(r.join(n), body).unwrap();
        }
        sh(r, &["add", "-A"]);
        sh(r, &["commit", "-q", "-m", name]);
        sh(r, &["rev-parse", "HEAD"])
    }

    const CODE: &str = "fn f() {\n    1\n}\n";

    fn repo() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        sh(r, &["init", "-q", "-b", "main"]);
        sh(r, &["config", "user.email", "t@example.com"]);
        sh(r, &["config", "user.name", "t"]);
        std::fs::write(r.join("code.rs"), CODE).unwrap();
        std::fs::write(r.join("other.rs"), "x\n").unwrap();
        sh(r, &["add", "-A"]);
        sh(r, &["commit", "-q", "-m", "base"]);
        let base = sh(r, &["rev-parse", "HEAD"]);
        (d, base)
    }

    fn code(n: u8) -> String {
        CODE.replace('1', &n.to_string())
    }

    /// Every pair of `heads` and each against `tip`, asked twice so stored heads are reused.
    fn all(r: &Path, tip: &str, heads: &[&String]) -> Cache {
        let heads: Vec<String> = heads.iter().map(|h| (*h).clone()).collect();
        let mut cache = Cache::default();
        let todo = missing(&cache, &heads, tip);
        let mut merged = BTreeMap::new();
        let none = Resolvers::default();
        let done = run_pairs_with(r, tip, &todo, &none, &[], 2, &mut merged);
        let reused = run_pairs_with(r, tip, &todo, &none, &[], 2, &mut merged.clone());
        assert_eq!(done, reused);
        for h in merged.values() {
            assert_eq!(Head::decode(&h.encode()).as_ref(), Some(h));
        }
        for (a, b, f) in done {
            cache.put(&a, &b, tip, f);
        }
        cache
    }

    #[test]
    fn a_stale_head_does_not_conflict_with_a_head_that_only_has_newer_base() {
        let (d, base) = repo();
        let r = d.path();
        let stale = branch(r, "stale", &base, &[("code.rs", &code(2))]);
        let tip = branch(r, "develop", &base, &[("code.rs", &code(9))]);
        let new = branch(r, "new", &tip, &[("other.rs", "y\n")]);
        let c = all(r, &tip, &[&stale, &new]);
        assert_eq!(c.get(&stale, &new, &tip), Some(&vec![]));
        assert_eq!(
            c.get(&stale, AGAINST_BASE, &tip),
            Some(&vec!["code.rs".to_string()])
        );
        assert_eq!(c.get(&new, AGAINST_BASE, &tip), Some(&vec![]));
    }

    #[test]
    fn two_heads_that_change_the_same_lines_still_conflict_on_the_tip() {
        let (d, base) = repo();
        let r = d.path();
        let a = branch(r, "a", &base, &[("code.rs", &code(2))]);
        let b = branch(r, "b", &base, &[("code.rs", &code(3))]);
        let moved = branch(r, "moved", &base, &[("new.rs", "n\n")]);
        let file = Some(vec!["code.rs".to_string()]);
        // Both clean against the tip.
        assert_eq!(all(r, &moved, &[&a, &b]).get(&a, &b, &moved), file.as_ref());
        // Both stale against a tip that changed the same lines.
        let tip = branch(r, "develop", &base, &[("code.rs", &code(9))]);
        assert_eq!(all(r, &tip, &[&a, &b]).get(&a, &b, &tip), file.as_ref());
        // One stale, one cut from the tip and changing that file itself.
        let new = branch(r, "new", &tip, &[("code.rs", &code(4))]);
        assert_eq!(all(r, &tip, &[&a, &new]).get(&a, &new, &tip), file.as_ref());
    }
}
