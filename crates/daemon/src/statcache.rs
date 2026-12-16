// SPDX-License-Identifier: GPL-3.0-or-later

//! A value derived from a file, kept until the file changes. The 5-second alert pass and every
//! monitor view read a few large files (the coverage maps, 5 and 31 MB, and `.git/packed-refs`)
//! only to take one field or one line out of them; decoding them each time was a steady load on
//! masond. The key is what `stat` says: modified time (nanoseconds where the file system has
//! them), length and inode. Files here are written to a temporary name and renamed into place
//! (git does the same for `packed-refs`), so a rewrite always brings a new inode, and a rewrite
//! in place still changes the time or the length. The file is stat-ed before it is read, so a
//! change in between leaves a key older than the contents and the next call reads again: a
//! stale answer is never kept for a newer key.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

type Key = (Option<SystemTime>, u64, u64);

pub struct StatCache<T> {
    map: Mutex<HashMap<PathBuf, (Key, Arc<T>)>>,
    loads: AtomicUsize,
}

impl<T> Default for StatCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

fn key_of(path: &Path) -> Option<Key> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok(), m.len(), inode(&m)))
}

#[cfg(unix)]
fn inode(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    m.ino()
}

/// Windows has no stable inode in `std`; the key is then the time and the length alone.
#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> u64 {
    0
}

impl<T> StatCache<T> {
    pub fn new() -> Self {
        StatCache {
            map: Mutex::new(HashMap::new()),
            loads: AtomicUsize::new(0),
        }
    }

    /// How many times `load` ran (a test hook).
    pub fn loads(&self) -> usize {
        self.loads.load(Ordering::Relaxed)
    }

    /// The value for `path`: kept while the file's key is unchanged, else made by `load`. `None`
    /// when the file cannot be stat-ed (nothing is kept for it).
    pub fn get(&self, path: &Path, load: impl FnOnce(&Path) -> T) -> Option<Arc<T>> {
        let Some(key) = key_of(path) else {
            self.map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(path);
            return None;
        };
        if let Some((k, v)) = self.map.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
            if *k == key {
                return Some(v.clone());
            }
        }
        self.loads.fetch_add(1, Ordering::Relaxed);
        let v = Arc::new(load(path));
        let mut g = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() >= 64 {
            g.clear();
        }
        g.insert(path.to_path_buf(), (key, v.clone()));
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_kept_until_the_file_is_replaced_even_at_the_same_size() {
        let dir = std::env::temp_dir().join(format!("statcache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("f");
        std::fs::write(&f, "aaaa").unwrap();
        let c: StatCache<String> = StatCache::new();
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        assert_eq!(*c.get(&f, read).unwrap(), "aaaa");
        assert_eq!(*c.get(&f, read).unwrap(), "aaaa");
        assert_eq!(c.loads(), 1);
        // Rewritten by rename, as git and the map writers do: same length, new inode.
        let tmp = dir.join("f.tmp");
        std::fs::write(&tmp, "bbbb").unwrap();
        std::fs::rename(&tmp, &f).unwrap();
        assert_eq!(*c.get(&f, read).unwrap(), "bbbb");
        assert_eq!(c.loads(), 2);
        std::fs::remove_file(&f).unwrap();
        assert!(c.get(&f, read).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
