// SPDX-License-Identifier: GPL-3.0-or-later

//! Git reads at a base ref, kept by the commit the ref names. A commit's content never
//! changes, so `git show <ref>:<path>` is asked once per (repo, commit, path): the pollers
//! read the commit from the ref files (no process) and ask git only when it has moved.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Entries kept: a few paths for every project's current tip.
const KEPT: usize = 128;

type Key = (PathBuf, String, String);

static SHOWN: Mutex<Vec<(Key, Option<String>)>> = Mutex::new(Vec::new());

thread_local! {
    static GIT_READS: Cell<usize> = const { Cell::new(0) };
}

/// Git processes `show` started on this thread (read by tests).
pub fn git_reads() -> usize {
    GIT_READS.with(Cell::get)
}

/// `git show <ref>:<path>` for the commit `refname` names now; `None` when the commit has no
/// such file or git failed. A failed git call is never remembered. When the ref files cannot say
/// the commit, git is asked every time.
pub fn show(repo: &Path, refname: &str, path: &str) -> Option<String> {
    let spec = format!("{refname}:{path}");
    let ask = || {
        GIT_READS.with(|c| c.set(c.get() + 1));
        // One git run: `show` of a path the base does not have fails, which is the `None` the
        // `cat-file -e` run before it used to give.
        mason_landing::git::run(repo, &["show", &spec]).ok()
    };
    let Some(tip) = crate::file_hold::read_ref(repo, refname) else {
        return ask();
    };
    let key = (repo.to_path_buf(), tip, path.to_string());
    {
        let g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, t)) = g.iter().find(|(k, _)| *k == key) {
            return t.clone();
        }
    }
    let text = ask();
    // `None` may be a missing file (stable at this commit) or a failed git call (not): only a
    // text is kept.
    if text.is_some() {
        let mut g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|(k, _)| !(k.0 == key.0 && k.2 == key.2));
        if g.len() >= KEPT {
            g.remove(0);
        }
        g.push((key, text.clone()));
    }
    text
}
