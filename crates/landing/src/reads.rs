// SPDX-License-Identifier: GPL-3.0-or-later
//! Questions [`crate::git::run`] can answer without starting git, or need ask only once: every
//! process launch costs kernel time, and many of the daemon's launches were such reads.
//!
//! Two kinds of answer, and nothing else:
//!
//! - **What a name is now** (`rev-parse`, `show-ref --verify`, `--git-dir`): read from the ref
//!   files on every call, never remembered.
//! - **What a commit holds** (`show`, `ls-tree`, `merge-base`, `rev-list`, the file names of a
//!   `diff`): a commit never changes, so an answer about full commit ids is kept. A name in the
//!   question is read from the ref files first, and git is then asked about the id.
//!
//! Anything unusual (an abbreviated id, `~` or `@`, a tag object, a broken or symlinked ref,
//! reftable, a shallow, grafted or replaced history, a missing name, a `MASON_GIT` override)
//! goes to git with the arguments as given, so git words every such answer itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::git::{discover, read_capped, Found, GitError, Small, CONFIG_MAX};

/// Runs git with these arguments.
pub(crate) type Ask<'a> = dyn FnMut(&[&str]) -> Result<Vec<u8>, GitError> + 'a;

/// The largest `packed-refs` read here.
const PACKED_MAX: u64 = 64 << 20;
/// Commits remembered with their trees; the map is emptied when full.
const COMMITS_MAX: usize = 4096;
/// Answers remembered, their total size and the largest one; the map is emptied when full.
const ANSWERS_MAX: usize = 4096;
const ANSWER_BYTES_MAX: usize = 32 << 20;
const ANSWER_MAX: usize = 1 << 20;

struct Repo {
    common: PathBuf,
    gitdir: PathBuf,
}

/// What a ref name says.
#[derive(Debug, PartialEq, Eq)]
enum Ref {
    Oid(String),
    Symbolic(String),
    Missing,
    /// Git decides.
    Unsure,
}

/// `args` in `cwd`: answered here when that is certain to be what git would say, else by `ask`.
/// The caller has already vetted the repository's config.
pub(crate) fn answer(cwd: &Path, args: &[&str], ask: &mut Ask) -> Result<Vec<u8>, GitError> {
    // A git named by the owner (or a test's stand-in) is asked everything.
    if std::env::var_os("MASON_GIT").is_some_and(|v| !v.is_empty()) {
        return ask(args);
    }
    let known = match args {
        ["rev-parse", rest @ ..] => {
            dir_question(cwd, rest).or_else(|| rev_parse(cwd, rest, ask).map(Ok))
        }
        ["show-ref", "--verify", "--quiet", name] => show_ref(cwd, args, name),
        ["show" | "ls-tree" | "merge-base" | "rev-list" | "diff", ..] => {
            commit_read(cwd, args, ask)
        }
        _ => None,
    };
    known.unwrap_or_else(|| ask(args))
}

fn line(s: &str) -> Vec<u8> {
    format!("{s}\n").into_bytes()
}

fn open(cwd: &Path) -> Option<Repo> {
    let Found::Repo(common, gitdir) = discover(cwd) else {
        return None;
    };
    if common.join("reftable").exists() {
        return None;
    }
    Some(Repo { common, gitdir })
}

fn is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A name made only of what every ref name may hold: no revision syntax, nothing that could
/// leave the ref directories.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
        && !name.contains("..")
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
        })
}

fn loose(path: &Path) -> Ref {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => return Ref::Missing,
        Ok(m) if m.is_file() => {}
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return Ref::Missing,
        _ => return Ref::Unsure,
    }
    let bytes = match read_capped(path, CONFIG_MAX) {
        // Deleted since the look above: git deletes from `packed-refs` first.
        Small::Missing => return Ref::Missing,
        Small::Bytes(b) => b,
        Small::Other => return Ref::Unsure,
    };
    let Some(text) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|t| t.strip_suffix('\n'))
    else {
        return Ref::Unsure;
    };
    if let Some(to) = text.strip_prefix("ref: ") {
        return Ref::Symbolic(to.to_string());
    }
    if is_oid(text) && text.bytes().any(|b| b != b'0') {
        return Ref::Oid(text.to_ascii_lowercase());
    }
    Ref::Unsure
}

/// `name` in `packed-refs`, read afresh: git rewrites it by renaming a new file into place.
fn packed(repo: &Repo, name: &str) -> Ref {
    let bytes = match read_capped(&repo.common.join("packed-refs"), PACKED_MAX) {
        Small::Missing => return Ref::Missing,
        Small::Bytes(b) => b,
        Small::Other => return Ref::Unsure,
    };
    for l in bytes.split(|b| *b == b'\n') {
        if l.first().is_some_and(|b| matches!(b, b'#' | b'^')) {
            continue;
        }
        let Some(space) = l.iter().position(|b| *b == b' ') else {
            continue;
        };
        if &l[space + 1..] == name.as_bytes() {
            return match std::str::from_utf8(&l[..space]) {
                Ok(oid) if is_oid(oid) => Ref::Oid(oid.to_ascii_lowercase()),
                _ => Ref::Unsure,
            };
        }
    }
    Ref::Missing
}

/// The ref with exactly this full name (or `HEAD`). The loose file is looked at before
/// `packed-refs`: git packs a ref by writing `packed-refs` and only then removing the file.
fn lookup(repo: &Repo, full: &str) -> Ref {
    let own = full == "HEAD"
        || ["refs/bisect/", "refs/worktree/", "refs/rewritten/"]
            .iter()
            .any(|p| full.starts_with(p));
    let dir = if own { &repo.gitdir } else { &repo.common };
    match loose(&dir.join(full)) {
        Ref::Missing if !own => packed(repo, full),
        found => found,
    }
}

/// [`lookup`], following symbolic refs. A symbolic ref that leads nowhere is git's to explain.
fn follow(repo: &Repo, full: &str) -> Ref {
    let mut found = lookup(repo, full);
    for _ in 0..4 {
        let Ref::Symbolic(to) = found else {
            return found;
        };
        if !to.starts_with("refs/") || !plain_name(&to) {
            return Ref::Unsure;
        }
        found = match lookup(repo, &to) {
            Ref::Missing => return Ref::Unsure,
            next => next,
        };
    }
    Ref::Unsure
}

/// What `name` is now, by git's own order of places to look.
fn resolve(repo: &Repo, name: &str) -> Ref {
    if name == "HEAD" {
        return match follow(repo, name) {
            Ref::Oid(o) => Ref::Oid(o),
            _ => Ref::Unsure,
        };
    }
    if !plain_name(name)
        || is_oid(name)
        || name.starts_with("worktrees/")
        || name.starts_with("main-worktree/")
    {
        return Ref::Unsure;
    }
    if name.starts_with("refs/") {
        return match follow(repo, name) {
            Ref::Oid(o) => Ref::Oid(o),
            _ => Ref::Unsure,
        };
    }
    // `ORIG_HEAD`, `FETCH_HEAD` and their like come first for git.
    if repo.gitdir.join(name).is_file() || repo.common.join(name).is_file() {
        return Ref::Unsure;
    }
    for full in [
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/heads/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ] {
        match follow(repo, &full) {
            Ref::Missing => {}
            found => return found,
        }
    }
    Ref::Missing
}

/// Is the history the one the objects spell? A shallow clone deepens, and grafts and replace
/// refs change what a commit id answers.
fn plain_history(repo: &Repo) -> bool {
    let replaced = std::fs::read_dir(repo.common.join("refs/replace")).map_or_else(
        |e| e.kind() != std::io::ErrorKind::NotFound,
        |mut d| d.next().is_some(),
    );
    let packed_replaced = match read_capped(&repo.common.join("packed-refs"), PACKED_MAX) {
        Small::Missing => false,
        Small::Bytes(b) => b.windows(13).any(|w| w == b"refs/replace/"),
        Small::Other => true,
    };
    !replaced
        && !packed_replaced
        && !repo.common.join("shallow").exists()
        && !repo.common.join("info/grafts").exists()
        && std::env::var_os("GIT_REPLACE_REF_BASE").is_none()
}

/// The tree of a commit; none for an id that names another kind of object. Neither ever changes.
type Commits = HashMap<(PathBuf, String), Option<String>>;
static COMMITS: Mutex<Option<Commits>> = Mutex::new(None);

/// Has git already said that `oid` is a commit that is there?
fn proven(repo: &Repo, oid: &str) -> bool {
    let key = (repo.common.clone(), oid.to_string());
    let g = COMMITS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()
        .is_some_and(|m| matches!(m.get(&key), Some(Some(_))))
}

/// The tree of the commit `oid`; none when `oid` is not a commit git can read. Asked of git
/// once: it is also the proof that the id names a commit that is there.
fn tree_of(repo: &Repo, oid: &str, ask: &mut Ask) -> Option<String> {
    let key = (repo.common.clone(), oid.to_string());
    if let Some(tree) = COMMITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&key).cloned())
    {
        return tree;
    }
    let commit = format!("{oid}^{{commit}}");
    let tree = format!("{oid}^{{tree}}");
    let out = ask(&["rev-parse", &commit, &tree]).ok()?;
    let out = String::from_utf8(out).ok()?;
    let mut lines = out.lines();
    let (c, t) = (lines.next()?, lines.next()?);
    if !is_oid(t) {
        return None;
    }
    // A tag object peels to another id: remembered as "not a commit".
    let tree = (c == oid).then(|| t.to_string());
    let mut g = COMMITS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(Default::default);
    if m.len() >= COMMITS_MAX {
        m.clear();
    }
    m.insert(key, tree.clone());
    tree
}

/// Would git also read `name` as a file of `cwd` and refuse to guess?
fn also_a_file(cwd: &Path, name: &str) -> bool {
    std::fs::symlink_metadata(cwd.join(name)).is_ok()
}

/// `rev-parse [--verify] [--quiet] <name>[^{commit}|^{tree}]`.
fn rev_parse(cwd: &Path, rest: &[&str], ask: &mut Ask) -> Option<Vec<u8>> {
    let (spec, flags) = rest.split_last()?;
    if !flags
        .iter()
        .all(|f| matches!(*f, "--verify" | "--quiet" | "-q"))
    {
        return None;
    }
    let verify = flags.contains(&"--verify");
    let (name, peel) = match (spec.strip_suffix("^{commit}"), spec.strip_suffix("^{tree}")) {
        (Some(n), _) => (n, Some("commit")),
        (_, Some(n)) => (n, Some("tree")),
        _ => (*spec, None),
    };
    let repo = open(cwd)?;
    let oid = if is_oid(name) {
        // Whether a given id is there is git's to say; only its tree never changes.
        if peel != Some("tree") {
            return None;
        }
        name.to_ascii_lowercase()
    } else {
        if !verify && also_a_file(cwd, spec) {
            return None;
        }
        match resolve(&repo, name) {
            Ref::Oid(o) => o,
            _ => return None,
        }
    };
    let Some(peel) = peel else {
        return Some(line(&oid));
    };
    if !plain_history(&repo) {
        return None;
    }
    let tree = tree_of(&repo, &oid, ask)?;
    Some(line(if peel == "tree" { &tree } else { &oid }))
}

/// `rev-parse --git-dir`, `--git-common-dir` and `--git-path <file>` at the top of a work tree,
/// spelled as git spells them there.
fn dir_question(cwd: &Path, rest: &[&str]) -> Option<Result<Vec<u8>, GitError>> {
    let (flag, file) = match rest {
        [f @ ("--git-dir" | "--git-common-dir")] => (*f, None),
        ["--git-path", f @ ("index.lock" | "HEAD.lock" | "info/exclude")] => {
            ("--git-path", Some(*f))
        }
        _ => return None,
    };
    let dot = cwd.join(".git");
    let meta = std::fs::metadata(&dot).ok()?;
    let repo = open(cwd)?;
    // The `.git` here must be the one discovery read, not one above it.
    if meta.is_dir() {
        if std::fs::canonicalize(&dot).ok()? != repo.gitdir || repo.gitdir != repo.common {
            return None;
        }
        return Some(Ok(line(&match file {
            Some(f) => format!(".git/{f}"),
            None => ".git".to_string(),
        })));
    }
    let Small::Bytes(b) = read_capped(&dot, CONFIG_MAX) else {
        return None;
    };
    let named = std::str::from_utf8(&b)
        .ok()?
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\n', '\r']);
    // A worktree of a repository, named in full: the only `.git` file git made this way.
    if !Path::new(named).is_absolute()
        || std::fs::canonicalize(named).ok()? != repo.gitdir
        || Path::new(named) != repo.gitdir
        || repo.gitdir == repo.common
    {
        return None;
    }
    let path = match (flag, file) {
        ("--git-dir", _) => repo.gitdir.clone(),
        ("--git-common-dir", _) => repo.common.clone(),
        (_, Some(f @ "info/exclude")) => repo.common.join(f),
        (_, Some(f)) => repo.gitdir.join(f),
        _ => return None,
    };
    Some(Ok(line(path.to_str()?)))
}

fn show_ref(cwd: &Path, args: &[&str], name: &str) -> Option<Result<Vec<u8>, GitError>> {
    if !name.starts_with("refs/") || !plain_name(name) {
        return None;
    }
    match follow(&open(cwd)?, name) {
        Ref::Oid(_) => Some(Ok(vec![])),
        Ref::Missing => Some(Err(failure(args, 1, String::new()))),
        _ => None,
    }
}

fn failure(args: &[&str], code: i32, stderr: String) -> GitError {
    GitError {
        args: args.iter().map(|s| s.to_string()).collect(),
        code: Some(code),
        stderr,
        timed_out: false,
    }
}

/// Where the revisions are in the arguments of a command whose answer the commits fix: the
/// index of each, and how much of that argument is revision. None for any other form.
fn revisions(args: &[&str]) -> Option<Vec<usize>> {
    let (sub, rest) = args.split_first()?;
    let end = rest.iter().position(|a| *a == "--").unwrap_or(rest.len());
    let head = &rest[..end];
    let flags: &[&str] = match *sub {
        "show" => &[],
        "ls-tree" => &[
            "-r",
            "-l",
            "-z",
            "-t",
            "-d",
            "--full-tree",
            "--name-only",
            "--name-status",
            "--full-name",
        ],
        "merge-base" => &["--is-ancestor"],
        "rev-list" => &[
            "--count",
            "--merges",
            "--first-parent",
            "--parents",
            "--reverse",
        ],
        // Only which files differ: a patch also depends on the attributes of the work tree.
        "diff" => &["--name-only", "--name-status", "-z", "--no-renames"],
        _ => return None,
    };
    let mut at = vec![];
    for (i, a) in head.iter().enumerate() {
        if a.starts_with('-') {
            if !flags.contains(a) {
                return None;
            }
        } else {
            at.push(i + 1);
        }
    }
    let ranged = |i: &usize| args[*i].contains("..");
    let fits = match *sub {
        "show" => rest.len() == 1 && at.len() == 1 && args[1].contains(':'),
        "ls-tree" => at.len() == 1,
        "merge-base" => at.len() == 2 && end == rest.len(),
        "rev-list" => at.len() == 1 && ranged(&at[0]) && end == rest.len(),
        _ => {
            (head.contains(&"--name-only") || head.contains(&"--name-status"))
                && ((at.len() == 1 && ranged(&at[0])) || (at.len() == 2 && !at.iter().any(ranged)))
        }
    };
    fits.then_some(at)
}

/// The id a revision in a question stands for: itself, or what the ref files say it names now.
/// Git peels the id as it would have peeled the name, and fails on one that is not there, which
/// sends the question back as the caller asked it.
fn id_of(cwd: &Path, repo: &Repo, name: &str) -> Option<String> {
    if is_oid(name) {
        return Some(name.to_string());
    }
    if also_a_file(cwd, name) {
        return None;
    }
    match resolve(repo, name) {
        Ref::Oid(oid) => Some(oid),
        _ => None,
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    cwd: PathBuf,
    common: PathBuf,
    /// The bytes of the repository's config files: some change how git answers.
    config: [Vec<u8>; 2],
    args: Vec<String>,
}

/// An answer: git's output, or the exit code and words of a "no".
type Kept = Result<Vec<u8>, (i32, String)>;

#[derive(Default)]
struct Answers {
    map: HashMap<Key, Kept>,
    bytes: usize,
}

static ANSWERS: Mutex<Option<Answers>> = Mutex::new(None);

fn kept(key: &Key) -> Option<Kept> {
    let g = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()?.map.get(key).cloned()
}

fn keep(key: Key, answer: Kept) {
    let size = key.config[0].len()
        + key.config[1].len()
        + match &answer {
            Ok(b) => b.len(),
            Err((_, e)) => e.len(),
        };
    if size > ANSWER_MAX {
        return;
    }
    let mut g = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    let a = g.get_or_insert_with(Default::default);
    if a.map.len() >= ANSWERS_MAX || a.bytes + size > ANSWER_BYTES_MAX {
        a.map.clear();
        a.bytes = 0;
    }
    a.bytes += size;
    a.map.insert(key, answer);
}

fn commit_read(cwd: &Path, args: &[&str], ask: &mut Ask) -> Option<Result<Vec<u8>, GitError>> {
    let at = revisions(args)?;
    let repo = open(cwd)?;
    if !plain_history(&repo) {
        return None;
    }
    let sub = args[0];
    // A submodule's `ignore` in the work tree's `.gitmodules` changes which files are listed.
    if sub == "diff" && cwd.ancestors().any(|d| d.join(".gitmodules").exists()) {
        return None;
    }
    let mut asked: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    // Each name replaced, as (id, name), to word an error as git would have.
    let mut named: Vec<(String, String)> = vec![];
    for i in at {
        let arg = args[i];
        let (spec, tail) = match arg.split_once(':') {
            Some((rev, path)) if sub == "show" => (rev, format!(":{path}")),
            _ => (arg, String::new()),
        };
        let (parts, dots): (Vec<&str>, &str) = if let Some((a, b)) = spec.split_once("...") {
            (vec![a, b], "...")
        } else if let Some((a, b)) = spec.split_once("..") {
            (vec![a, b], "..")
        } else {
            (vec![spec], "")
        };
        let mut ids = vec![];
        for p in parts {
            let id = id_of(cwd, &repo, p)?;
            if id != p {
                named.push((id.clone(), p.to_string()));
            }
            ids.push(id);
        }
        asked[i] = format!("{}{tail}", ids.join(dots));
    }
    let config = |path: PathBuf| match read_capped(&path, CONFIG_MAX) {
        Small::Missing => Some(vec![]),
        Small::Bytes(b) => Some(b),
        Small::Other => None,
    };
    let key = Key {
        cwd: cwd.to_path_buf(),
        common: repo.common.clone(),
        config: [
            config(repo.common.join("config"))?,
            config(repo.gitdir.join("config.worktree"))?,
        ],
        args: asked,
    };
    let worded = |code: i32, stderr: &str| {
        let text = named
            .iter()
            .fold(stderr.to_string(), |t, (id, name)| t.replace(id, name));
        failure(args, code, text)
    };
    if let Some(known) = kept(&key) {
        return Some(known.map_err(|(code, stderr)| worded(code, &stderr)));
    }
    // Git says "path does not exist" for a commit it does not have yet, too. Such a "no" is
    // one about the commit only if the commit was there before git was asked.
    let shown = (sub == "show")
        .then(|| key.args[1].split_once(':').map(|(id, _)| id.to_string()))
        .flatten();
    let there = shown.as_ref().is_some_and(|id| proven(&repo, id));
    let resolved: Vec<&str> = key.args.iter().map(String::as_str).collect();
    let got = ask(&resolved);
    match got {
        // A directory's listing is headed by the revision as asked.
        Ok(out) if sub == "show" && out.starts_with(b"tree ") => None,
        Ok(out) => {
            keep(key.clone(), Ok(out.clone()));
            Some(Ok(out))
        }
        Err(e) => {
            let Some(code) = e.code else {
                return Some(Err(e));
            };
            let no = (args.get(1) == Some(&"--is-ancestor") && code == 1)
                || (sub == "show"
                    && (e.stderr.contains("' does not exist in '")
                        || e.stderr.contains("' exists on disk, but not in '")));
            if !no {
                // Not an answer about the commits: ask as the caller did.
                return None;
            }
            match &shown {
                // Not remembered this time; prove the commit, so that the next one can be.
                Some(id) if !there => {
                    tree_of(&repo, id, ask);
                }
                _ => keep(key.clone(), Err((code, e.stderr.clone()))),
            }
            Some(Err(worded(code, &e.stderr)))
        }
    }
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod tests;
