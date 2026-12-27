// SPDX-License-Identifier: GPL-3.0-or-later
//! Starting repositories made once with git and then written out as files for each test.
//!
//! A [`Snapshot`] is the files of a few directories of a scratch root, held in memory, so
//! every test writes its own copy: nothing on disk is shared, and nothing is left behind.
//! The snapshot's root path, wherever a file spells it (a clone's `origin` URL, reflogs,
//! `FETCH_HEAD`), is replaced with the copy's root. Git objects are compressed and the
//! index names files relative to the work tree, so neither holds it. A copied index has
//! the old files' inodes and times, so git reads each file again once before it trusts it.
//!
//! Commits in a copy have the id and date of the snapshot's, so no test may rely on two
//! worlds' commits differing. A snapshot is used for [`FRESH`] only, which keeps "just
//! committed" true.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRESH: Duration = Duration::from_secs(60);

#[derive(PartialEq, Eq)]
enum Entry {
    Dir,
    File { bytes: Vec<u8>, mode: u32 },
}

pub struct Snapshot {
    /// Tells snapshots apart, for a cache of what was built on top of one.
    pub id: u64,
    made: Instant,
    /// The root the files were read under, as they spell it.
    root: Vec<u8>,
    entries: BTreeMap<PathBuf, Entry>,
}

impl Snapshot {
    /// Read `dirs` (and all below them) of the scratch root `root`.
    pub fn read(root: &Path, dirs: &[&str]) -> Snapshot {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Snapshot {
            id: NEXT.fetch_add(1, Ordering::SeqCst),
            made: Instant::now(),
            root: root.as_os_str().as_encoded_bytes().to_vec(),
            entries: read_tree(root, dirs),
        }
    }

    fn rooted(&self, bytes: &[u8], root: &Path) -> Vec<u8> {
        replace(bytes, &self.root, root.as_os_str().as_encoded_bytes())
    }

    /// Write the files under `root`, over whatever is there.
    pub fn write(&self, root: &Path) {
        for (rel, entry) in &self.entries {
            let path = root.join(rel);
            match entry {
                Entry::Dir => std::fs::create_dir_all(&path).unwrap(),
                Entry::File { bytes, mode } => {
                    let bytes = self.rooted(bytes, root);
                    if std::fs::read(&path).is_ok_and(|old| old == bytes) {
                        continue;
                    }
                    // Git's objects are read-only: replace, do not write into.
                    let _ = std::fs::remove_file(&path);
                    std::fs::write(&path, bytes).unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(*mode))
                        .unwrap();
                }
            }
        }
    }

    /// Is `root`'s directory `dir` exactly what [`Snapshot::write`] left there?
    pub fn unchanged(&self, root: &Path, dir: &str) -> bool {
        let now = read_tree(root, &[dir]);
        let then = self.entries.iter().filter(|(p, _)| p.starts_with(dir));
        then.clone().count() == now.len()
            && then.into_iter().all(|(p, e)| match (e, now.get(p)) {
                (Entry::Dir, Some(Entry::Dir)) => true,
                (Entry::File { bytes, mode }, Some(Entry::File { bytes: b, mode: m })) => {
                    mode == m && self.rooted(bytes, root) == *b
                }
                _ => false,
            })
    }
}

fn read_tree(root: &Path, dirs: &[&str]) -> BTreeMap<PathBuf, Entry> {
    let mut out = BTreeMap::new();
    let mut todo: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    while let Some(rel) = todo.pop() {
        let path = root.join(&rel);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            for e in std::fs::read_dir(&path).unwrap() {
                let name = e.unwrap().file_name();
                // `git init`'s example hooks do nothing, and every world wrote 28 of them.
                if !name.as_encoded_bytes().ends_with(b".sample") {
                    todo.push(rel.join(name));
                }
            }
            out.insert(rel, Entry::Dir);
        } else {
            assert!(meta.is_file(), "{} is not a plain file", path.display());
            let entry = Entry::File {
                bytes: std::fs::read(&path).unwrap(),
                mode: meta.permissions().mode() & 0o777,
            };
            out.insert(rel, entry);
        }
    }
    out
}

fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Snapshots by what they were built from.
#[derive(Default)]
pub struct Cache(Mutex<Option<HashMap<String, Arc<Snapshot>>>>);

impl Cache {
    pub const fn new() -> Cache {
        Cache(Mutex::new(None))
    }

    pub fn get(&self, key: &str) -> Option<Arc<Snapshot>> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let found = map.as_ref()?.get(key)?;
        (found.made.elapsed() < FRESH).then(|| found.clone())
    }

    pub fn put(&self, key: &str, snapshot: Snapshot) -> Arc<Snapshot> {
        let snapshot = Arc::new(snapshot);
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(key.to_string(), snapshot.clone());
        snapshot
    }
}

/// The object id `name` (a full ref name) points at in the repository whose git directory
/// is `git_dir`, read from its ref files. `None` when the files do not plainly say.
pub fn read_ref(git_dir: &Path, name: &str) -> Option<String> {
    refs(git_dir)?.remove(name)
}

/// Every ref of the git directory `git_dir`, loose over packed; symbolic ones keep their
/// `ref: ...` text.
pub fn refs(git_dir: &Path) -> Option<BTreeMap<String, String>> {
    if !git_dir.join("refs").is_dir() {
        return None;
    }
    let mut out = BTreeMap::new();
    let packed = std::fs::read_to_string(git_dir.join("packed-refs")).unwrap_or_default();
    for line in packed.lines().filter(|l| !l.starts_with(['#', '^'])) {
        let (id, name) = line.split_once(' ')?;
        out.insert(name.to_string(), id.to_string());
    }
    let mut todo = vec![String::from("refs")];
    while let Some(rel) = todo.pop() {
        let path = git_dir.join(&rel);
        if path.is_dir() {
            for e in std::fs::read_dir(path).ok()? {
                todo.push(format!("{rel}/{}", e.ok()?.file_name().to_str()?));
            }
        } else if !rel.ends_with(".lock") {
            let text = std::fs::read_to_string(path).ok()?;
            out.insert(rel, text.trim_end().to_string());
        }
    }
    Some(out)
}

/// Would `git fetch --prune origin` in `repo` leave every ref as it is? True only for the
/// plain clone of `origin` whose tracking refs already are `origin`'s branches, and only
/// when `origin` has nothing but branches (a fetch would follow tags).
pub fn fetched_already(repo: &Path, origin: &Path) -> bool {
    let config = std::fs::read_to_string(repo.join(".git/config")).unwrap_or_default();
    let url = format!("\turl = {}\n", origin.display());
    let spec = "\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
    if !config.contains(&url) || !config.contains(spec) || config.matches("[remote ").count() != 1 {
        return false;
    }
    let (Some(theirs), Some(ours)) = (refs(origin), refs(&repo.join(".git"))) else {
        return false;
    };
    let tracked: BTreeMap<String, String> = ours
        .iter()
        .filter_map(|(name, id)| {
            let branch = name.strip_prefix("refs/remotes/origin/")?;
            (branch != "HEAD").then(|| (format!("refs/heads/{branch}"), id.clone()))
        })
        .collect();
    ours.contains_key("refs/remotes/origin/HEAD") && !theirs.is_empty() && tracked == theirs
}
