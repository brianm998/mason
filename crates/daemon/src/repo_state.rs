// SPDX-License-Identifier: GPL-3.0-or-later

//! One owner of each repository's git state (s3318, decision 3071). A [`RepoState`] holds the
//! repository's refs (read from the ref files and `packed-refs`, no process), a commit graph
//! (id and parents, built by one `git rev-list --all --parents` and extended with
//! `rev-list new --not old`), the commits known to be missing, and a ref generation.
//!
//! Questions that the graph or the refs can answer (`rev_parse` of a branch or a full id,
//! `branch_exists`, `commit_exists`, `is_ancestor`, `merge_base`, `first_parent_walk`) start no
//! git process once the graph holds the refs' tips. Before every answer a cheap check of the ref
//! files (their modified times, lengths and inodes, and `packed-refs`) notices a change made
//! outside MASON; a change made through [`RepoState::git`] invalidates at once. Writes and
//! anything that needs a working tree stay git commands, run through the service one at a time
//! per repository. Git processes the service itself starts are counted (`spawns`).
//!
//! Anything this module cannot answer exactly (an abbreviated id, a tag, a revision
//! expression, a SHA-256 repository) goes to git, as before.

use mason_landing::git::{self, GitError};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

type Key = [u8; 20];

fn key_of(s: &str) -> Option<Key> {
    let b = s.trim().as_bytes();
    if b.len() != 40 {
        return None;
    }
    let mut out = [0u8; 20];
    for (i, o) in out.iter_mut().enumerate() {
        let h = (b[2 * i] as char).to_digit(16)?;
        let l = (b[2 * i + 1] as char).to_digit(16)?;
        *o = (h * 16 + l) as u8;
    }
    Some(out)
}

fn hex(k: &Key) -> String {
    k.iter().map(|b| format!("{b:02x}")).collect()
}

/// More tips than this are excluded by rebuilding the whole graph instead of `--not <tips>`.
const MAX_EXCLUDED: usize = 3000;

struct Node {
    parents: Vec<Key>,
    /// Longest path to a root: an ancestor always has a smaller number than its descendant.
    depth: u32,
}

type Stamp = (Option<SystemTime>, u64, u64);

#[derive(Default)]
struct Inner {
    /// Full ref name to the object it names (symbolic refs left out).
    refs: HashMap<String, Key>,
    /// What the ref files looked like when `refs` was read; `None` forces a reread.
    stamp: Option<Vec<(PathBuf, Stamp)>>,
    generation: u64,
    graph: HashMap<Key, Node>,
    /// Ref values already folded into the graph (a tag object, say, never enters it).
    tips_done: HashSet<Key>,
    /// Commits `cat-file` said are absent, until the refs change.
    missing: HashSet<Key>,
    /// The graph was built (by `--all`) at least once.
    built: bool,
}

pub struct RepoState {
    /// Where git runs (the work tree, or the repository for a bare one).
    root: PathBuf,
    /// The repository's own directory: holds `HEAD` for this work tree.
    git_dir: PathBuf,
    /// The directory shared by all work trees: holds `refs/` and `packed-refs`.
    common_dir: PathBuf,
    inner: Mutex<Inner>,
    /// Writes through [`RepoState::git`] go one at a time.
    writes: Mutex<()>,
    spawns: AtomicU64,
}

static REPOS: Mutex<Vec<(PathBuf, Arc<RepoState>)>> = Mutex::new(Vec::new());

/// The service of the repository at `path` (a work tree root or a bare repository), made on
/// first use. `None` when the path holds no repository this module can read.
pub fn for_repo(path: &Path) -> Option<Arc<RepoState>> {
    let mut r = REPOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, s)) = r.iter().find(|(p, _)| p == path) {
        return Some(s.clone());
    }
    let s = Arc::new(RepoState::open(path)?);
    r.push((path.to_path_buf(), s.clone()));
    Some(s)
}

fn read_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot = root.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else if dot.is_file() {
        let t = std::fs::read_to_string(&dot).ok()?;
        let p = t.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(p);
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    } else if root.join("HEAD").is_file() && root.join("refs").is_dir() {
        root.to_path_buf()
    } else {
        return None;
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(t) => {
            let p = PathBuf::from(t.trim());
            if p.is_absolute() {
                p
            } else {
                git_dir.join(p)
            }
        }
        Err(_) => git_dir.clone(),
    };
    Some((git_dir, common))
}

impl RepoState {
    /// A service for a repository that is not shared through [`for_repo`] (tests).
    pub fn open(root: &Path) -> Option<RepoState> {
        let (git_dir, common_dir) = read_dirs(root)?;
        Some(RepoState {
            root: root.to_path_buf(),
            git_dir,
            common_dir,
            inner: Mutex::new(Inner::default()),
            writes: Mutex::new(()),
            spawns: AtomicU64::new(0),
        })
    }

    /// Git processes this service has started.
    pub fn spawns(&self) -> u64 {
        self.spawns.load(Ordering::Relaxed)
    }

    /// Raised whenever the refs were seen to change.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[track_caller]
    fn spawn(&self, args: &[&str]) -> Result<String, GitError> {
        self.spawns.fetch_add(1, Ordering::Relaxed);
        git::run(&self.root, args)
    }

    /// Run a git command that may move refs or add objects (or needs the work tree), one at a
    /// time for this repository, and drop what is held about the refs afterwards.
    #[track_caller]
    pub fn git(&self, args: &[&str]) -> Result<String, GitError> {
        let _w = self.writes.lock().unwrap_or_else(|e| e.into_inner());
        self.spawns.fetch_add(1, Ordering::Relaxed);
        let out = git::run(&self.root, args);
        self.invalidate();
        out
    }

    /// The refs changed (or may have): reread them on the next question.
    pub fn invalidate(&self) {
        let mut g = self.lock();
        g.stamp = None;
    }

    // ---- refs ----

    fn stamps(&self) -> Vec<(PathBuf, Stamp)> {
        fn stamp(p: &Path) -> Stamp {
            match std::fs::metadata(p) {
                Ok(m) => {
                    #[cfg(unix)]
                    let ino = {
                        use std::os::unix::fs::MetadataExt;
                        m.ino()
                    };
                    #[cfg(not(unix))]
                    let ino = 0;
                    (m.modified().ok(), m.len(), ino)
                }
                Err(_) => (None, 0, 0),
            }
        }
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Stamp)>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            let mut ents: Vec<_> = rd.flatten().collect();
            ents.sort_by_key(|e| e.file_name());
            for e in ents {
                let p = e.path();
                if p.is_dir() {
                    out.push((p.clone(), stamp(&p)));
                    walk(&p, out);
                } else if p.extension().is_none_or(|x| x != "lock") {
                    out.push((p.clone(), stamp(&p)));
                }
            }
        }
        let mut v = vec![
            (self.git_dir.join("HEAD"), stamp(&self.git_dir.join("HEAD"))),
            (
                self.common_dir.join("packed-refs"),
                stamp(&self.common_dir.join("packed-refs")),
            ),
        ];
        walk(&self.common_dir.join("refs"), &mut v);
        v
    }

    fn read_refs(&self) -> HashMap<String, Key> {
        let mut refs = HashMap::new();
        if let Ok(t) = std::fs::read_to_string(self.common_dir.join("packed-refs")) {
            for l in t.lines() {
                if l.starts_with(['#', '^']) {
                    continue;
                }
                if let Some((id, name)) = l.split_once(' ') {
                    if let Some(k) = key_of(id) {
                        refs.insert(name.trim().to_string(), k);
                    }
                }
            }
        }
        // Loose refs win over packed ones.
        fn walk(base: &Path, rel: &str, refs: &mut HashMap<String, Key>) {
            let Ok(rd) = std::fs::read_dir(base) else {
                return;
            };
            for e in rd.flatten() {
                let name = format!("{rel}/{}", e.file_name().to_string_lossy());
                let p = e.path();
                if p.is_dir() {
                    walk(&p, &name, refs);
                } else if !name.ends_with(".lock") {
                    if let Ok(t) = std::fs::read_to_string(&p) {
                        match key_of(&t) {
                            Some(k) => {
                                refs.insert(name, k);
                            }
                            None => {
                                // Symbolic or odd: not held here.
                                refs.remove(&name);
                            }
                        }
                    }
                }
            }
        }
        walk(&self.common_dir.join("refs"), "refs", &mut refs);
        refs
    }

    /// Notice a change of the ref files; true when the refs were reread.
    fn refresh(&self, g: &mut Inner) {
        let now = self.stamps();
        if g.stamp.as_ref() == Some(&now) {
            return;
        }
        g.refs = self.read_refs();
        g.stamp = Some(now);
        g.generation += 1;
        g.missing.clear();
    }

    fn head(&self) -> Option<String> {
        let t = std::fs::read_to_string(self.git_dir.join("HEAD")).ok()?;
        Some(t.trim().to_string())
    }

    fn resolve_ref(&self, g: &Inner, name: &str) -> Option<Option<Key>> {
        if name == "HEAD" {
            let h = self.head()?;
            if let Some(target) = h.strip_prefix("ref:") {
                return Some(g.refs.get(target.trim()).copied());
            }
            return key_of(&h).map(Some);
        }
        let cands: Vec<String> = if name.starts_with("refs/") {
            vec![name.to_string()]
        } else {
            vec![format!("refs/heads/{name}"), format!("refs/remotes/{name}")]
        };
        // A name that could also be a tag, or an abbreviated id, is git's to resolve.
        if !name.starts_with("refs/") && g.refs.contains_key(&format!("refs/tags/{name}")) {
            return None;
        }
        Some(cands.iter().find_map(|c| g.refs.get(c).copied()))
    }

    /// The commit a branch, remote-tracking branch, `HEAD` or full id names, with no process.
    /// `None` when the name is missing or not something this service can resolve.
    pub fn rev_parse(&self, rev: &str) -> Option<String> {
        let rev = rev.strip_suffix("^{commit}").unwrap_or(rev);
        if let Some(k) = key_of(rev) {
            return Some(hex(&k));
        }
        let mut g = self.lock();
        self.refresh(&mut g);
        match self.resolve_ref(&g, rev) {
            Some(Some(k)) => Some(hex(&k)),
            Some(None) => None,
            None => {
                drop(g);
                self.spawn(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{rev}^{{commit}}"),
                ])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| key_of(s).is_some())
            }
        }
    }

    /// Whether a local branch (`refs/heads/<name>`) exists.
    pub fn branch_exists(&self, name: &str) -> bool {
        let mut g = self.lock();
        self.refresh(&mut g);
        g.refs.contains_key(&format!("refs/heads/{name}"))
    }

    // ---- graph ----

    /// Fold new ref tips into the graph.
    fn sync(&self, g: &mut Inner) {
        self.refresh(g);
        let new: Vec<Key> = g
            .refs
            .values()
            .filter(|k| !g.tips_done.contains(*k))
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if new.is_empty() && g.built {
            return;
        }
        let excluded: Vec<Key> = g
            .tips_done
            .iter()
            .filter(|k| g.graph.contains_key(*k))
            .copied()
            .collect();
        let whole = !g.built || excluded.len() > MAX_EXCLUDED;
        let mut args: Vec<String> = vec!["rev-list".into(), "--parents".into()];
        if whole {
            args.push("--all".into());
        } else {
            args.extend(new.iter().map(hex));
            args.push("--not".into());
            args.extend(excluded.iter().map(hex));
        }
        let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if let Ok(out) = self.spawn(&a) {
            if whole {
                g.graph.clear();
            }
            absorb(g, &out);
            g.built = true;
            let refs: Vec<Key> = g.refs.values().copied().collect();
            g.tips_done.extend(refs);
        }
        // On failure nothing is marked done: the next question asks again.
    }

    /// Make sure `c` is in the graph if it exists; false when it is absent.
    fn know(&self, g: &mut Inner, c: &Key) -> bool {
        self.sync(g);
        if g.graph.contains_key(c) {
            return true;
        }
        if g.missing.contains(c) {
            return false;
        }
        let id = hex(c);
        if self
            .spawn(&["cat-file", "-e", &format!("{id}^{{commit}}")])
            .is_err()
        {
            g.missing.insert(*c);
            return false;
        }
        let excluded: Vec<Key> = g
            .tips_done
            .iter()
            .filter(|k| g.graph.contains_key(*k))
            .take(MAX_EXCLUDED)
            .copied()
            .collect();
        let mut args = vec!["rev-list".to_string(), "--parents".into(), id];
        if !excluded.is_empty() {
            args.push("--not".into());
            args.extend(excluded.iter().map(hex));
        }
        let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        match self.spawn(&a) {
            Ok(out) => {
                absorb(g, &out);
                g.graph.contains_key(c)
            }
            Err(_) => false,
        }
    }

    /// Whether the commit `id` (a full name) exists.
    pub fn commit_exists(&self, id: &str) -> bool {
        let Some(k) = key_of(id) else {
            return self
                .spawn(&["cat-file", "-e", &format!("{id}^{{commit}}")])
                .is_ok();
        };
        let mut g = self.lock();
        self.know(&mut g, &k)
    }

    /// Whether `a` is an ancestor of `b` (or the same commit), as `git merge-base
    /// --is-ancestor`. Names that are not full ids go to git.
    pub fn is_ancestor(&self, a: &str, b: &str) -> bool {
        let (Some(ka), Some(kb)) = (key_of(a), key_of(b)) else {
            return self.spawn(&["merge-base", "--is-ancestor", a, b]).is_ok();
        };
        let mut g = self.lock();
        if !self.know(&mut g, &ka) || !self.know(&mut g, &kb) {
            return false;
        }
        reaches(&g.graph, &kb, &ka)
    }

    /// The merge base of two commits (full ids). Git decides when several are equally good.
    pub fn merge_base(&self, a: &str, b: &str) -> Option<String> {
        let (Some(ka), Some(kb)) = (key_of(a), key_of(b)) else {
            return self
                .spawn(&["merge-base", a, b])
                .ok()
                .map(|s| s.trim().to_string());
        };
        let mut g = self.lock();
        if !self.know(&mut g, &ka) || !self.know(&mut g, &kb) {
            return None;
        }
        let anc_a = ancestors(&g.graph, &ka);
        // Common ancestors, not descending below one already found.
        let mut found: Vec<Key> = Vec::new();
        let mut seen: HashSet<Key> = HashSet::new();
        let mut stack = vec![kb];
        while let Some(c) = stack.pop() {
            if !seen.insert(c) {
                continue;
            }
            if anc_a.contains(&c) {
                found.push(c);
                continue;
            }
            if let Some(n) = g.graph.get(&c) {
                stack.extend(n.parents.iter().copied());
            }
        }
        let best: Vec<Key> = found
            .iter()
            .filter(|c| !found.iter().any(|o| o != *c && reaches(&g.graph, o, c)))
            .copied()
            .collect();
        if best.len() == 1 {
            return Some(hex(&best[0]));
        }
        drop(g);
        self.spawn(&["merge-base", a, b])
            .ok()
            .map(|s| s.trim().to_string())
    }

    /// Up to `limit` commits from `tip` along first parents, newest first (`git log
    /// --first-parent --format=%H`).
    pub fn first_parent_walk(&self, tip: &str, limit: usize) -> Vec<String> {
        let Some(k) = key_of(tip) else {
            return Vec::new();
        };
        let mut g = self.lock();
        if !self.know(&mut g, &k) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut cur = k;
        while out.len() < limit {
            out.push(hex(&cur));
            match g.graph.get(&cur).and_then(|n| n.parents.first()) {
                Some(p) => cur = *p,
                None => break,
            }
        }
        out
    }
}

/// Depth not yet worked out.
const UNSET: u32 = u32::MAX;

/// Add the lines of `rev-list --parents` output (`id parent...`) to the graph.
fn absorb(g: &mut Inner, out: &str) {
    let mut fresh: Vec<Key> = Vec::new();
    for l in out.lines() {
        let mut it = l.split_whitespace();
        let Some(id) = it.next().and_then(key_of) else {
            continue;
        };
        let parents: Vec<Key> = it.filter_map(key_of).collect();
        if g.graph
            .insert(
                id,
                Node {
                    parents,
                    depth: UNSET,
                },
            )
            .is_none()
        {
            fresh.push(id);
        }
    }
    // Depths: parents first, iteratively (histories are far deeper than the stack). A parent
    // outside the graph counts as a root.
    for start in fresh {
        let mut stack = vec![start];
        while let Some(&c) = stack.last() {
            let Some(n) = g.graph.get(&c) else {
                stack.pop();
                continue;
            };
            if n.depth != UNSET {
                stack.pop();
                continue;
            }
            let todo: Vec<Key> = n
                .parents
                .iter()
                .filter(|p| g.graph.get(*p).is_some_and(|pn| pn.depth == UNSET))
                .copied()
                .collect();
            if todo.is_empty() {
                let d = n
                    .parents
                    .iter()
                    .map(|p| g.graph.get(p).map_or(0, |pn| pn.depth + 1))
                    .max()
                    .unwrap_or(0);
                if let Some(n) = g.graph.get_mut(&c) {
                    n.depth = d;
                }
                stack.pop();
            } else {
                stack.extend(todo);
            }
        }
    }
}

/// Whether `from` reaches `target` through parents (or is it). Commits shallower than the
/// target cannot lead to it, so the walk stops there.
fn reaches(graph: &HashMap<Key, Node>, from: &Key, target: &Key) -> bool {
    if from == target {
        return true;
    }
    let Some(t) = graph.get(target) else {
        return false;
    };
    let floor = t.depth;
    let mut seen: HashSet<Key> = HashSet::new();
    let mut stack = vec![*from];
    while let Some(c) = stack.pop() {
        if &c == target {
            return true;
        }
        if !seen.insert(c) {
            continue;
        }
        if let Some(n) = graph.get(&c) {
            if n.depth > floor {
                stack.extend(n.parents.iter().copied());
            }
        }
    }
    false
}

fn ancestors(graph: &HashMap<Key, Node>, from: &Key) -> HashSet<Key> {
    let mut seen = HashSet::new();
    let mut stack = vec![*from];
    while let Some(c) = stack.pop() {
        if !seen.insert(c) {
            continue;
        }
        if let Some(n) = graph.get(&c) {
            stack.extend(n.parents.iter().copied());
        }
    }
    seen
}

// ---- budget ----

/// Git processes per minute, over all callers, that an idle daemon (nothing landing, no step
/// running) stays well under.
pub const DEFAULT_SPAWN_BUDGET: usize = 30;

/// Git processes per minute above which the owner is alerted: a busy daemon stays under it
/// (decision 4381).
pub const ALERT_SPAWN_BUDGET: usize = 200;

/// How long after the daemon starts, with its caches empty, no rate alert is looked for.
pub const STARTUP_GRACE: Duration = Duration::from_secs(5 * 60);

/// HTTP requests per minute, over all callers, above which the rate counts as too high. Only
/// those that cost something count: an answer "not modified" (304) uses no GitHub quota.
pub const DEFAULT_HTTP_BUDGET: usize = 20;

/// Consecutive looks over the budget before an alert is raised (one look is a 5-second pass).
const SUSTAINED_LOOKS: u32 = 3;

/// Watches a rate per call site or caller (`git::spawns_per_minute`,
/// `http::charged_per_minute`) against a budget and raises one alert per episode over it, naming
/// the one with most.
pub struct Budget {
    over: u32,
    raised: bool,
    /// What is counted, in the alert's words ("git is started"), and what it is counted by.
    what: &'static str,
    by: &'static str,
    /// The alert's text while the episode lasts.
    standing: Option<String>,
}

impl Default for Budget {
    fn default() -> Self {
        Budget::of("git is started", "call site")
    }
}

impl Budget {
    /// The budget of the HTTP requests that cost something.
    pub fn http() -> Budget {
        Budget::of("HTTP requests that use quota are made", "caller")
    }

    pub fn of(what: &'static str, by: &'static str) -> Budget {
        Budget {
            over: 0,
            raised: false,
            what,
            by,
            standing: None,
        }
    }

    /// The alert's text while the episode it was raised for lasts.
    pub fn standing(&self) -> Option<&str> {
        self.standing.as_deref()
    }

    /// [`Budget::look`] by a daemon that has run for `uptime`: a look within [`STARTUP_GRACE`]
    /// raises nothing and counts toward no episode.
    pub fn look_after(
        &mut self,
        uptime: Duration,
        rates: &[(String, usize)],
        budget: usize,
    ) -> Option<String> {
        if uptime < STARTUP_GRACE {
            return None;
        }
        self.look(rates, budget)
    }

    /// Look at `rates` (call site and spawns in the last minute, most first). `Some(text)` on
    /// the look that makes the excess sustained; then `None` until the rate is back under,
    /// while [`Budget::standing`] follows the latest rates.
    pub fn look(&mut self, rates: &[(String, usize)], budget: usize) -> Option<String> {
        let total: usize = rates.iter().map(|(_, n)| n).sum();
        if total <= budget {
            self.over = 0;
            self.raised = false;
            self.standing = None;
            return None;
        }
        self.over = self.over.saturating_add(1);
        if self.over < SUSTAINED_LOOKS {
            return None;
        }
        let top = rates.iter().max_by_key(|(_, n)| *n)?;
        let text = format!(
            "{} {total} times a minute (budget {budget}); the top {} is {} with {}",
            self.what, self.by, top.0, top.1
        );
        self.standing = Some(text.clone());
        let first = !std::mem::replace(&mut self.raised, true);
        first.then_some(text)
    }
}

static BUDGET: Mutex<Option<Budget>> = Mutex::new(None);
static HTTP_BUDGET: Mutex<Option<Budget>> = Mutex::new(None);

/// The owner alerts for the spawn and request budgets: (key, kind, text). Called from the alert
/// pass (`attention::alerts_now`); an alert stands as long as its episode over the budget does.
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let uptime = d.started.elapsed();
    let git_rates = git::spawns_per_minute();
    {
        let mut g = BUDGET.lock().unwrap_or_else(|e| e.into_inner());
        let b = g.get_or_insert_with(Budget::default);
        b.look_after(uptime, &git_rates, ALERT_SPAWN_BUDGET);
        if let Some(t) = b.standing() {
            out.push(("git-spawn-budget".into(), "notice".into(), t.to_string()));
        }
    }
    let http_rates = mason_adapter_api::http::charged_per_minute();
    let mut g = HTTP_BUDGET.lock().unwrap_or_else(|e| e.into_inner());
    let b = g.get_or_insert_with(Budget::http);
    b.look_after(uptime, &http_rates, DEFAULT_HTTP_BUDGET);
    if let Some(t) = b.standing() {
        out.push(("http-call-budget".into(), "notice".into(), t.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(s: &str, n: usize) -> (String, usize) {
        (s.to_string(), n)
    }

    #[test]
    fn key_round_trips_and_rejects_short_names() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(hex(&key_of(id).unwrap()), id);
        assert!(key_of("abc").is_none());
        assert!(key_of(&"g".repeat(40)).is_none());
    }

    #[test]
    fn depth_orders_a_chain_and_reaches_prunes() {
        let k = |n: u8| {
            let mut a = [0u8; 20];
            a[0] = n;
            a
        };
        let mut g = Inner::default();
        // 3 -> 2 -> 1, 4 -> 1
        let out = [
            format!("{} {}", hex(&k(3)), hex(&k(2))),
            format!("{} {}", hex(&k(2)), hex(&k(1))),
            format!("{} {}", hex(&k(4)), hex(&k(1))),
            hex(&k(1)),
        ]
        .join("\n");
        absorb(&mut g, &out);
        assert!(reaches(&g.graph, &k(3), &k(1)));
        assert!(reaches(&g.graph, &k(3), &k(3)));
        assert!(!reaches(&g.graph, &k(4), &k(2)));
        assert!(!reaches(&g.graph, &k(1), &k(3)));
        assert!(g.graph[&k(3)].depth > g.graph[&k(2)].depth);
    }

    #[test]
    fn the_budget_alert_is_raised_once_per_episode() {
        let mut b = Budget::default();
        let hot = [site("a.rs:1", 25), site("b.rs:2", 20)];
        assert!(b.look(&hot, 30).is_none());
        assert!(b.look(&hot, 30).is_none());
        let text = b.look(&hot, 30).expect("sustained");
        assert!(text.contains("a.rs:1"), "{text}");
        assert!(b.look(&hot, 30).is_none());
        assert!(b.look(&[site("c.rs:3", 70)], 30).is_none());
        let now = b.standing().expect("still standing");
        assert!(
            now.contains("70 times") && now.contains("c.rs:3 with 70"),
            "{now}"
        );
        assert!(b.look(&[site("a.rs:1", 5)], 30).is_none());
        assert!(b.look(&hot, 30).is_none());

        // Looks during start-up raise nothing and count toward no episode.
        let mut b = Budget::default();
        let early = STARTUP_GRACE - Duration::from_secs(1);
        for _ in 0..10 {
            assert!(b.look_after(early, &hot, 30).is_none());
        }
        assert!(b.standing().is_none());
        assert!(b.look_after(STARTUP_GRACE, &hot, 30).is_none());
        assert!(b.look_after(STARTUP_GRACE, &hot, 30).is_none());
        assert!(b.look_after(STARTUP_GRACE, &hot, 30).is_some());
    }

    #[test]
    fn alerts_are_reached_from_the_alert_pass() {
        // `alerts` was written and never called; the alert pass must reach it.
        let attention = include_str!("attention.rs");
        assert!(
            attention.contains("crate::repo_state::alerts("),
            "attention::alerts_now does not call repo_state::alerts"
        );
        assert_eq!(DEFAULT_SPAWN_BUDGET, 30);
        assert_eq!(ALERT_SPAWN_BUDGET, 200);
        assert_eq!(DEFAULT_HTTP_BUDGET, 20);
        // An episode's alert stands until the rate is back under the budget.
        let mut b = Budget::http();
        let hot = [site("ci-watch", 40)];
        b.look(&hot, 20);
        b.look(&hot, 20);
        b.look(&hot, 20);
        assert_eq!(
            b.standing(),
            Some(
                "HTTP requests that use quota are made 40 times a minute (budget 20); \
                 the top caller is ci-watch with 40"
            )
        );
        b.look(&hot, 20);
        assert!(b.standing().is_some());
        b.look(&[site("ci-watch", 3)], 20);
        assert!(b.standing().is_none());
    }
}
