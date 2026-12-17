// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflict prediction (#2822): a trial merge of two waiting tasks, or of a task and the base
//! tip, with `git merge-tree --write-tree` (no worktree, no index). Conflicted paths a known
//! resolver handles (`[resolve]`, `json_union`) are dropped; what is left is a predicted
//! conflict with its files. Results are cached by `(head_a, head_b, base_tip)`, so only new or
//! moved tasks are tried again.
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

/// The paths a trial merge of `a` and `b` left conflicted, resolvers not considered.
/// `Err` when git could not say (not a conflict).
pub fn trial_merge(repo: &Path, a: &str, b: &str) -> Result<Vec<String>, String> {
    let mut cmd = git::command_in(repo);
    cmd.args(["merge-tree", "--write-tree", "--name-only", "-z", a, b])
        .current_dir(repo);
    let o = proc::output(&mut cmd, git::default_deadline()).map_err(|e| format!("{e:?}"))?;
    match o.status.code() {
        Some(0) => Ok(vec![]),
        Some(1) => Ok(conflicted_paths(&o.stdout)),
        _ => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
    }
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

/// Fill the cache for `pairs` with at most `jobs` git processes at once. `base_tip` is the
/// commit a pair against the base is tried with. Pairs that git cannot try are left out.
pub fn run_pairs(
    repo: &Path,
    base_tip: &str,
    pairs: &[(String, String)],
    r: &Resolvers,
    json_union: &[String],
    jobs: usize,
) -> Vec<(String, String, Vec<String>)> {
    let jobs = jobs.max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(vec![]);
    std::thread::scope(|sc| {
        for _ in 0..jobs.min(pairs.len()) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((a, b)) = pairs.get(i) else { break };
                let other = if b == AGAINST_BASE { base_tip } else { b };
                if let Ok(files) = predict(repo, a, other, r, json_union) {
                    out.lock().unwrap_or_else(|e| e.into_inner()).push((
                        a.clone(),
                        b.clone(),
                        files,
                    ));
                }
            });
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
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
}
